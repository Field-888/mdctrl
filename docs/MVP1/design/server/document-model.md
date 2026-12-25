# 文档观察、解析与查询

> 文档状态：评审中 · 最后复核：2026-12-23

> 说明一次读取如何变成可见的文档版本，以及解析调度、缓存和 `document.*` 查询的读取规则。

**负责人**：ylgd0915

**相关文档**：[server 阶段设计](README.md) · [工作区](workspace.md) · [视图](view.md) · [历史](history.md) · [长期观察设计](../../../crates/mdctrl-server/workspace.md#从文件字节到同一份观察) · [core 文档模型](../../../crates/mdctrl-core/document.md)

**目录**

- [1 源码文件](#1-源码文件)
- [2 版本与状态](#2-版本与状态)
- [3 核心类型](#3-核心类型)
- [4 发布时序](#4-发布时序)
- [5 解析调度](#5-解析调度)
- [6 缓存与限制](#6-缓存与限制)
- [7 查询](#7-查询)
- [8 时序推演](#8-时序推演)
- [9 实现顺序与验证](#9-实现顺序与验证)

## 1 源码文件

```text
src/model/
  mod.rs          ModelCache 与对外类型
  debounce.rs     按路径防抖
  slot.rs         PathSlot 状态机
  pool.rs         解析线程池与两级队列
  cache.rs        DocModel 与 DocLayout 缓存
  limits.rs       ParseOptions 与限制常量
src/document/
  mod.rs
  service.rs      document 服务与六个查询
  list.rs         清单分页
  project.rs      Document 到协议 DTO 的投影
src/assembly/
  pipeline.rs     读取、解析、历史、发布的串接
```

`debounce.rs` 和 `slot.rs` 是纯状态机，不读时钟、不做 I/O，时间由参数传入。读取在 workspace，提交在 history，`pipeline.rs` 在分派线程上把它们串起来，因此 model、history 和 workspace 之间没有循环依赖。

## 2 版本与状态

| 概念 | 定义 |
| --- | --- |
| 内容指纹 | 原始字节的 SHA-256，格式为 `sha256:` 加 64 位十六进制，含 BOM 与换行差异。跨重启可比较 |
| 修订号 | `DocumentRevision`，server 启动后从 1 开始的全局单调计数。只在发布新内容时分配，重启后重新计数 |
| 已发布观察 | 最近完成发布的 `DocumentObservation`。清单、元数据、View、exact 比较和索引都以它为准 |
| 当前目标 | 最近一次被接受的读取结果，可能尚未解析或发布 |
| 比较基准 | 正在提交的观察，没有时为已发布观察。用来判断新读取的内容是否有变化 |
| 路径稳定 | 当前目标就是已发布观察，且没有正在提交的观察 |

同一内容重复读取沿用原修订号。文件变为不可读、状态未知或被删除时，保留最后一次可读的版本、大小和元数据。

## 3 核心类型

```rust
pub(crate) enum Gap { Unreadable(UnreadableReason), Unknown, Deleted }

pub(crate) enum Observed { Content(SourceBytes), Gap(Gap) }

/// Finding of a read or a scan.
pub(crate) struct Seen { observed: Observed, at: Timestamp, source: ObservationSource }

pub(crate) struct PathSlot {
    /// Only the latest scheduled read can replace the target.
    pending_read: Option<u64>,
    /// Latest accepted finding: a content without a model, or a complete candidate that waits
    /// until the observation before is published.
    target: Option<Target>,
    running: Option<ParseRun>,
    /// Sent to history and awaiting its result. Never withdrawn.
    committing: Option<Committing>,
    /// A request waits for the document.
    is_wanted: bool,
    /// The document left the workspace while history was working on it.
    is_forgotten: bool,
}

pub(crate) struct ParsedDocument {
    pub model: Result<Arc<DocModel>, ParseFailure>,
    pub metadata: DocumentMetadata,       // core type
    pub fingerprint: DocumentFingerprint,
}

pub(crate) enum Step {
    None,
    /// Same state: refresh the observation time only.
    Touch(Seen),
    Parse(SourceBytes),
    /// Another content is being parsed. Take the job back if it has not started.
    Supersede { run_id: u64 },
    /// Make the observation and hand it to history.
    Commit(Candidate),
    /// Parsed only because the model was evicted.
    Loaded(Seen, ParsedDocument),
    /// There is no such document, and there was none before.
    Absent,
}
```

每次调用返回下一步 `Step`，由 `pipeline.rs` 执行。执行结果再交回 `PathSlot`，直到返回 `None`。

`PathSlot` 只在路径有未完成工作时存在。路径稳定且没有待返回的有效读取时才移除槽。每条路径最多有一个正在运行的解析和一个待解析目标。

## 4 发布时序

### 4.1 三个步骤

```mermaid
sequenceDiagram
  participant IO as io 线程
  participant D as 分派线程
  participant P as 解析线程
  participant H as 历史线程
  participant X as 索引与订阅者
  IO->>D: 读取代次与结果
  Note over D: ① 核对代次，改写当前目标，与比较基准比较
  D->>P: 内容不同，提交解析
  P-->>D: DocModel 与元数据
  Note over D: ② 复核仍为当前目标，分配修订号，形成观察，安装模型
  D->>H: 同一份观察与编号
  H-->>D: synced 或 lagged
  Note over D: ③ 更新清单
  D->>X: document.changed
```

**① 接受读取结果。** 分派线程为每次实际调度的读取分配本次启动内唯一、递增的 `generation`，在入队前通过 `begin_read` 登记为该路径的 `pending_read`。初扫、对账、监听、交互请求和索引补取共用这一规则。合并到已有读取的请求沿用原代次。

结果返回时先按路径查找已有的槽。槽已移除、代次不匹配或路径已被新规则排除时丢弃结果，不重建槽、不改目标、不更新观察时间。缺失确认、错误和 `Unstable` 也经过同一检查。只有当前代次能清除 `pending_read`，其中 `Unstable` 安排重试。初扫等待的是路径的首次发布，读取被替代时由新代次接续。扫描的差分与缺失确认同样包含已读取、尚未发布的文档，否则解析期间删除的文件之后仍会发布。有效结果改写当前目标后，再决定动作：

| 读取结果 | 动作 |
| --- | --- |
| 内容与比较基准相同，且基准状态为 `Present` | 只更新观察时间。正在运行的解析失去资格，待解析目标撤销 |
| 内容与正在运行的解析相同 | 沿用该解析 |
| 内容不同，缓存中有同键模型 | 跳过解析，直接进入 ② |
| 内容不同，缓存中没有 | 成为待解析目标，替换旧的待解析目标 |
| 内容与最后可读版本相同，但当前状态为不可读、未知或已删除 | 沿用原版本和元数据，直接形成恢复观察 |
| 不可读、缺失或未知，且与当前状态不同 | 直接形成状态观察 |
| 与当前状态相同的状态结果 | 只更新观察时间 |

**② 复核并形成观察。** 解析结果带有 `run_id` 和指纹，两者都与当前目标一致才采用，否则丢弃并启动待解析目标。通过后分配修订号，生成一份 `DocumentObservation`，把模型放入缓存，再交给历史端。历史端可以立即返回结果，也可以稍后带编号返回，编号不符的结果不采用。

从这一刻起观察不再撤销，并成为新的比较基准。此后读到的新内容可以先解析，但要等它发布后才能进入 ②。这保证历史提交过的内容一定会发布，顺序也一致。

**③ 发布。** 收到历史结果后更新清单，唤醒等待的请求，再发布 `document.changed`。读者在这之前始终看到完整的旧版本，在这之后同时看到新版本、新元数据和新模型。

### 4.2 历史结果

| 历史线程的结果 | 发布时的 `history_state` |
| --- | --- |
| 事务已提交 | `synced` |
| 写入失败，观察进入补记队列 | `lagged` |
| 观察无法记录，如该路径的历史自相矛盾 | `lagged`，不再等待，也不触发警告 |
| 1 s 内没有结果，包括历史队列已满、命令仍在待发 | 先按 `lagged` 发布。之后提交成功时更新清单中的状态，由 `history.changed` 通知，不重复发布 `document.changed` |

### 4.3 是否发布 `document.changed`

| 本次启动中的情况 | `reason` |
| --- | --- |
| 内容变化 | `modified` |
| 变为不可读、确认删除 | `unreadable`、`deleted` |
| 从不可读或删除恢复 | `restored` |
| 首次发布，历史库中没有该路径 | `created` |
| 首次发布，历史库记录的内容不同或状态不同 | 按历史返回的变化类型 |
| 首次发布，内容与历史库一致，或历史状态为 `lagged` | 不发布。此前没有读者见过该文档，清单变化由 `workspace.scan_updated` 通知 |
| 进入或离开 `Unknown`，内容未变 | 不发布，同上 |

索引不依赖这条事件判断首次内容，扫描完成时会用清单快照整体对账。

### 4.4 离线期间的删除

历史库在启动时提供已记录路径及其状态。初扫完成后，历史中状态不是 `Deleted`、但没有被枚举到的路径，如果所在区域枚举成功，就执行[缺失确认](workspace.md#53-差分)并形成 `Deleted` 观察。`observed_at` 为本次确认的时间，不推测实际删除时刻。文件存在但被规则排除时不写历史。

所在区域枚举失败时不下结论，路径放入 `UnresolvedPaths`。这些路径不在清单中，区域恢复后的普通差分看不到它们，因此每次区域枚举成功都要取出其中属于该区域的路径，按同样规则判断。

启动时历史库不可用则没有已知路径可供比较。数据库恢复后由[历史对账](history.md#51-恢复后的对账)补做这一步，规则相同，删除不会因为数据库晚恢复而漏记。

## 5 解析调度

### 5.1 防抖

```rust
pub(crate) struct PathDebouncer {
    quiet: Duration,       // 150 ms
    max_delay: Duration,   // 1 s
    pending: BTreeMap<DocumentPath, Window>,
}

impl PathDebouncer {
    pub(crate) fn hint(&mut self, path: DocumentPath, now: Instant);
    pub(crate) fn take_due(&mut self, now: Instant) -> Vec<DocumentPath>;
    pub(crate) fn next_deadline(&self) -> Option<Instant>;
}
```

只有监听提示经过防抖。用户打开文档、扫描和对账都直接读取。

### 5.2 线程池

```rust
pub(crate) enum Priority { Interactive, Background }

pub(crate) struct ParsePool { /* queues, workers */ }

impl ParsePool {
    pub(crate) fn submit(&self, job: ParseJob, priority: Priority);
    pub(crate) fn promote(&self, path: &DocumentPath);
    /// Returns whether the job was removed before a thread started it.
    pub(crate) fn cancel_queued(&self, path: &DocumentPath, run_id: u64) -> bool;
}
```

- 线程数为可用并行度减 1，限制在 1 到 4。先取交互队列；多于一个线程时，后台任务最多占用线程数减 1。
- 用户请求的文档进入交互队列，已在后台排队的会被提升。初扫、对账和索引补取使用后台队列。
- 一个任务依次执行 `parse`、`build_doc_model` 和元数据转换。元数据直接取自 `DocModel.metadata`，其中标题、标签和生命周期已由 render 调用 core 规则处理，server 只做字段搬运。
- 等待解析的内容达到 64 篇或 64 MiB 时，暂停后台读取。用户请求的读取不受此限制。
- 运行中的解析不能中断，耗时由[限制](#62-解析限制)约束。
- 单次解析用 `catch_unwind` 包裹，panic 转为 `ParseFailure::Internal`。

### 5.3 解析失败

致命失败时仍然形成 `Present` 观察：版本是新内容的指纹，元数据为空，生命周期为 `Unknown`，`ParseState` 记录原因。旧模型不会被当作新版本使用。之后打开该文档：

| 原因 | `document.view` 与 `document.outline` |
| --- | --- |
| 节点数、嵌套深度超限 | `document.unreadable`，`details.reason` 为 `parse_limit` |
| parser 内部失败 | `internal` |

带诊断但没有致命错误的文档正常显示，诊断随 View 返回。

## 6 缓存与限制

### 6.1 缓存

```rust
impl ModelCache {
    pub(crate) fn get(&self, key: &DocModelKey) -> Option<Arc<DocModel>>;
    pub(crate) fn insert(&self, key: DocModelKey, model: &Arc<DocModel>);
    pub(crate) fn layout(&self, key: &DocLayoutKey, model: &DocModel)
        -> Result<Arc<DocLayout>, ErrorReport>;
}
```

| 缓存 | 容量 | 估算方式 | 淘汰 |
| --- | --- | --- | --- |
| DocModel | 128 MiB | 源码字节数乘以固定系数，初值为 6，由实测校准 | LRU。仍被查询或索引引用的条目跳过 |
| DocLayout | 64 MiB | 行数与文本字节的加权和 | LRU，每个模型最多保留 4 种宽度。模型淘汰时一并移除 |

- [P8](interfaces.md#6-服务端决策与协作分工) 将模型键限定为指纹、parser 版本和解析选项版本。server 直接使用 render 提供的 `DocModelKey` 和 `DocLayoutKey`。布局键在模型键上增加 `width`。缓存实例、并发调度和淘汰由 server 管理。
- 缓存仅保存与路径和修订号无关的模型及布局。同一内容改回旧版或出现在其他路径时可以复用。若解析选项、parser 版本或内容指纹变化则重新解析，只有宽度变化时重新布局。
- 缓存由一个 `Mutex` 保护，持锁时只做查找和登记，布局在锁外计算。两个请求同时计算同一布局时，后完成的采用已有条目。
- 大于容量的单个条目可以使用，但不保留。

### 6.2 解析限制

| 限制 | 值 | 超出时 |
| --- | --- | --- |
| 单文档大小 | 8 MiB | 读取阶段判为 `Unreadable`，原因为 `size_limit` |
| AST 节点数 | 1,000,000 | 致命失败 |
| 块嵌套深度 | 超过 64 产生诊断，超过 128 致命 | 诊断或失败 |
| 单行字节数 | 64 KiB | 诊断 |
| frontmatter | 64 KiB | 元数据为空并附诊断，正文照常显示 |

数值与[长期设计](../../../crates/mdctrl-server/workspace.md#解析限制)一致，集中在 `limits.rs`。修改任一值都要递增 `ParseOptionsVersion`。

## 7 查询

### 7.1 读取规则

| 原语 | 数据来源 | 是否等待 |
| --- | --- | --- |
| `document.list` | [已发布列表](workspace.md#8-已发布清单与状态)，最多滞后 250 ms | 不等待 |
| `document.metadata` | 已发布观察。`Unreadable` 与 `Unknown` 的文档返回当前状态和最后可读的元数据 | 已有观察且状态不是 `Deleted` 时不等待。否则读取一次，仍不存在时返回 `document.not_found` |
| `document.outline` | 已发布版本的 DocModel | 等待路径稳定且模型可用 |
| `document.view` | 已发布版本的 DocModel 与布局 | 同上 |
| `document.links`、`document.backlinks` | 索引快照 | 不等待，见[链接图](search-links.md#5-链接图) |

`document.view` 必须等待稳定，因为旧版本的模型可能已经淘汰，而磁盘上已没有旧内容可供重建。统一等待使结果不依赖缓存状态。`document.outline` 使用同样的规则，保证大纲中的坐标可以直接用于随后的 View。

### 7.2 请求处理

等待的请求由分派线程的等待表保存，见 [assembly 第 5.2 节](assembly.md#52-查询不等待)。路径有结果时，流水线发出 `PathReady`：

```rust
pub(crate) struct PathReady {
    pub path: DocumentPath,
    pub found: Found,
    /// Whether the published state is the last accepted one, so that no other model will come.
    pub is_model_settled: bool,
}

pub(crate) enum Found {
    Document { document: Arc<PublishedDocument>, model: Option<Arc<DocModel>> },
    /// No document was ever seen there.
    Missing,
    Unknown,
    Rejected,
}
```

查询处理器不修改状态。需要读取或模型时，它把内部命令 `workspace.demand` 放入 `FollowUpQueue`，由该命令提升优先级、安排读取，路径已经稳定时立即发出 `PathReady`。队列溢出时该命令可能被丢弃，请求按截止时间超时，由 client 重试。

没有文档时，`Missing` 返回 `document.not_found`，`Unknown` 返回 `document.state_unknown`，`Rejected` 返回 `path.rejected`。请求中的未知路径读到 `Unknown` 时不建立清单条目。

`document.view` 的流程：

1. 校验路径、视口和互斥的定位参数。
2. 清单中没有该路径时，以交互优先级读取一次。初扫可能还没到达，监听提示也可能还在防抖。读取结果为缺失且从未有过记录时，直接返回 `document.not_found`，不产生观察。
3. 路径不稳定时，把目标提升到交互队列并登记等待。
4. 路径稳定后检查状态：`Deleted` 返回 `document.not_found`，`Unreadable` 返回 `document.unreadable`，`Unknown` 返回 `document.state_unknown`。
5. 带 `version` 时只比较指纹，不同则返回 `document.version_mismatch`，详情为已发布的完整版本。
6. 模型已被淘汰时重新读取并解析。读到的内容已经变化，就按 ① 处理为新目标并继续等待。
7. 把模型和清单快照交给查询线程，生成 View。索引句柄由 SV-13 加入。
8. 成功后调度 `history.observe_view`，更新最近观察时间。处理器本身不修改任何状态，由查询线程在 View 生成后发出该命令。清单中的观察时间不变，因为扫描用它判断文件是否需要重新读取。

等待受请求截止时间约束，到期返回 `runtime.timeout`，解析继续进行，完成后下次请求直接命中。文件持续变化时请求可能一直等到超时，client 收到 `document.changed` 后重试即可。

| 请求 | 路径稳定 | 路径不稳定 |
| --- | --- | --- |
| metadata | 返回已发布版本 | 返回已发布版本，标题和版本属于同一观察 |
| latest View | 返回已发布版本 | 等待新版本发布 |
| exact View，指纹等于已发布版本 | 返回该版本 | 等待，新版本发布后返回失配 |
| exact View，指纹不同 | 立即返回失配 | 等待，发布后再比较 |

### 7.3 协议投影

- `document.list` 包含 `Present`、`Unreadable` 和 `Unknown`，按路径字节序排列，给出 `total`、`scan_complete` 与 `scan_updated_at`。
- `tags` 内置标签在前。大小和时间未知时省略字段，不填 0。
- 大纲坐标由 `SourceMap::position` 从字节区间换算。`block_id` 投影为 `b{n}`，只在同一文档版本内有效。
- 元数据为空的文档返回空 `frontmatter`，不返回错误。

## 8 时序推演

### 8.1 连续保存 A → B → C

| 时刻 | 事件 | 当前目标 | 已发布 | 说明 |
| --- | --- | --- | --- | --- |
| 1 | 读到 B | B | A | 开始解析 B |
| 2 | 读到 C | C | A | C 待解析，B 失去资格 |
| 3 | B 解析完成 | C | A | `run_id` 匹配但指纹不是当前目标，丢弃 B，开始解析 C |
| 4 | C 解析完成 | C | A | 形成观察并提交历史 |
| 5 | 历史返回 | C | C | 发布一次 `document.changed` |

历史只有 A 和 C。B 没有被发布过，不补记。若 B 在读到 C 之前已进入 ②，它会先完整发布，历史为 A、B、C。

### 8.2 A → B → A

| 情形 | 结果 |
| --- | --- |
| B 尚未形成观察时改回 A | A 等于比较基准，只更新观察时间。B 完成后丢弃。没有事件，也没有新的 change |
| B 正在提交时改回 A | 比较基准是 B，A 是新内容。B 先发布，随后 A 以更大的修订号发布，历史为 A、B、A |
| B 已发布后改回 A | 同样是新内容。缓存中仍有 A 的模型时跳过解析。历史为 A、B、A |

### 8.3 其他情形

| 情形 | 结果 |
| --- | --- |
| 初扫读取 B 暂停，监听读取 C 先返回，B 后到 | 只接受 C。即使 C 已发布、槽已移除，B 也不能成为新目标 |
| 同一内容重复读取或重复查看 | 合并更新最近观察时间，没有新的修订号、change 和事件 |
| 模型被淘汰后查看 | 重新读取并解析，内容未变时不产生观察 |
| 变为不可读后恢复，内容相同 | `unreadable` 与 `restored` 各发布一次，版本不变 |
| 删除后重建相同内容 | `deleted` 与 `restored` 各一次，历史增加两个节点 |
| 查看期间文件变化 | 已取得模型的请求按旧版本完成，client 随后收到 `document.changed` |
| 历史库拒写 | 发布照常，`history_state` 为 `lagged`，索引照常更新 |

### 8.4 一致性保证

同一份 `DocumentObservation` 交给清单和历史，同一个 `ParsedDocument` 提供元数据和模型，索引按指纹向缓存请求模型。因此任意一次回复中的版本、标题、坐标和诊断都来自同一内容。跨回复的一致性由 client 通过版本判断，`document.metadata` 与随后的 `document.view` 可能属于不同版本。

## 9 实现顺序与验证

1. `slot.rs` 与 `debounce.rs`。用表驱动测试覆盖第 8 节的全部时序，不需要线程。
2. `pool.rs` 与 `cache.rs`，用可控的解析函数验证优先级、并发上限和淘汰。
3. `pipeline.rs`，历史端先用立即返回 `synced` 的实现。
4. `document` 服务的 list、metadata、outline 和等待队列。
5. 接入 View、历史和索引。

用例见[测试设计](testing.md#3-用例)中的 `D` 组。
