# 装配、启动与关闭

> 文档状态：评审中 · 最后复核：2026-12-23

> 说明 embedded server 的公共入口、服务注册、线程与分派规则、启动与关闭顺序，以及日志。

**负责人**：ylgd0915

**相关文档**：[server 阶段设计](README.md) · [跨模块接口](interfaces.md) · [core Bus](../../../crates/mdctrl-core/bus.md) · [长期启动与关闭设计](../../../crates/mdctrl-server/README.md#启动与关闭) · [长期日志设计](../../../crates/mdctrl-server/logging.md)

**目录**

- [1 源码文件](#1-源码文件)
- [2 公共入口](#2-公共入口)
- [3 启动](#3-启动)
- [4 线程与通道](#4-线程与通道)
- [5 分派](#5-分派)
- [6 服务、原语目录与事件](#6-服务原语目录与事件)
- [7 错误投影](#7-错误投影)
- [8 关闭](#8-关闭)
- [9 日志](#9-日志)
- [10 实现顺序与验证](#10-实现顺序与验证)

本文的 Rust 代码均为拟议类型，用来固定字段与语义，实现时可以调整可见性和派生。

## 1 源码文件

```text
src/lib.rs               再导出公共入口
src/dispatch/
  mod.rs                 ServerCore、CoreMessage
  context.rs             DispatchContext、CancelToken、JobTicket
  output.rs              QueryOutput、QueryTask、PathReady
  worker.rs              WorkerMessage、WorkerInbox、内部命令
  event.rs               ServerEvent、EventSink
  error.rs               ServerError、ReportError、report_to_error_info
src/assembly/
  mod.rs                 start_embedded、init_workspace
  options.rs             ServerOptions、StartupMode、InitOptions、InitReport、InitItem
  start.rs               启动阶段与逆序回收
  runtime.rs             分派循环、等待表、排空
  route.rs               协议原语与 Bus 消息的互相转换、回复编码
  services.rs            产品服务的构造与已实现原语清单
  pipeline.rs            读取、解析、历史、发布的串接
  catalog.rs             原语目录、ServiceSpec、一致性检查
  subscriptions.rs       后续任务队列、定时器、路径信号与事件出口
  threads.rs             线程登记与停止
  shutdown.rs            ServerHandle 与关闭阶段
src/logging/
  mod.rs layer.rs writer.rs rotate.rs redact.rs
```

## 2 公共入口

crate 根导出 `init_workspace`、`start_embedded`、`ServerHandle`、选项与报告类型、错误投影函数，以及由 transport 定义的 `EmbeddedClient`、`ServerMessage` 和 `ClientError`。导出边界和“可服务即可握手”的语义已在 [#18](https://github.com/Field-888/mdctrl/issues/18#issuecomment-7882773718) 确认，字段由本文细化，与 clients 设计中的草案一致。

```rust
#[derive(Clone, Debug)]
pub struct InitOptions {
    /// Explicit workspace directory. Takes precedence over `cwd`.
    pub root_hint: Option<PathBuf>,
    pub cwd: PathBuf,
}

#[derive(Clone, Debug)]
pub struct ServerOptions {
    pub root_hint: Option<PathBuf>,
    /// Start point of the upward root search.
    pub cwd: PathBuf,
    pub mode: StartupMode,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum StartupMode {
    /// Reading and search. Completes local state and runs background work.
    #[default]
    Full,
    /// Reports existing state only. See section 3.3.
    Inspect,
}

#[derive(Clone, Debug)]
pub struct InitReport {
    pub state: WorkspaceState,
    pub workspace_id: WorkspaceId,
    pub schema_version: WorkspaceSchemaVersion,
    pub created: Vec<InitItem>,
    pub skipped: Vec<InitItem>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InitItem {
    LocalStateDir,
    LocalConfig,
    MetaFile,
    SharedConfig,
    GitIgnore,
}

pub fn init_workspace(options: InitOptions) -> Result<InitReport, ErrorReport>;

pub fn start_embedded(
    options: ServerOptions,
) -> Result<(ServerHandle, EmbeddedClient), ErrorReport>;

impl ServerHandle {
    pub fn workspace_id(&self) -> &WorkspaceId;
    pub fn shutdown(self) -> Result<(), ErrorReport>;
}

pub fn report_to_error_info(report: ErrorReport) -> ErrorInfo;
```

| 项 | 约定 |
| --- | --- |
| `root_hint` | init 时是要创建工作区的目录，start 时是查找起点。两者都先规范化为绝对路径，目录不存在返回 `workspace.not_found` |
| `cwd` | 没有 `root_hint` 时使用。CLI 打开工作区外的文件时，可以把它设为该文件的父目录 |
| `InitReport` | 只描述本次做了什么，不含绝对路径。CLI 负责转换成文本或 JSON，字段值使用 `snake_case` |
| `mode` | 默认 `Full`。`Inspect` 供 `mdctrl status` 使用，见[第 3.3 节](#33-只读检查模式)。它是新增的公共字段，待跨模块确认 |
| `ServerHandle` | 持有工作区锁、分派入口、线程登记和 transport 句柄。它是工作区的唯一所有者 |
| `EmbeddedClient` | 由 transport 实现，只持有通道。关闭或丢弃它只结束会话，不停止 server，也不释放工作区锁 |
| `shutdown` | 正常退出必须调用，返回后锁是否已释放见[第 8.2 节](#82-超时与异常)。`Drop` 执行同一流程作为保护，失败时只能写日志 |

`ServerHandle` 内部以 `Option<RunningServer>` 保存资源。`shutdown(self)` 与 `Drop` 都调用同一个 `close_running`，它先用 `Option::take` 取走资源再执行[关闭流程](#8-关闭)，因此流程最多执行一次：调用过 `shutdown` 后，随之发生的 `Drop` 看到 `None`，直接返回。

```rust
pub struct ServerHandle {
    workspace_id: WorkspaceId,
    running: Option<RunningServer>,
}
```

调用方的退出顺序固定为：恢复终端，关闭 client，调用 `ServerHandle::shutdown`，再根据结果决定退出码。先关闭 client 可以让会话内的请求和手动 Job 及早取消。漏掉这一步时，`shutdown` 会代为结束会话，结果相同。

`init_workspace` 在调用线程上同步执行，结束时释放锁，不创建 Bus、线程和会话。步骤见[工作区初始化](workspace.md#3-初始化)。

## 3 启动

### 3.1 顺序

```mermaid
sequenceDiagram
  participant C as 调用线程
  participant D as 分派线程
  participant B as 后台线程
  participant T as transport
  C->>C: 1 发现根，取得独占锁
  C->>C: 2 预检本地状态，加载配置，按需补全后写 server.json
  C->>B: 3 启动日志线程
  C->>C: 4 打开 history.db 与 index.db
  C->>T: 5 创建 transport 并接上事件出口
  C->>D: 6 启动分派线程并移交 ServiceContext
  D->>D: 7 构造 Bus，注册服务，核对原语目录
  D->>B: 8 启动 history、index、io、parse、query 线程
  D->>B: 9 启动监听线程
  D->>B: 10 启动初扫，由它建立监听，失败则轮询
  D-->>C: 11 Ready
  C-->>C: 返回 EmbeddedClient（Handshaking）
```

transport 在分派线程启动之前创建。此时分派队列为空，`attach_events` 不会因为工作线程先占满队列而失败，服务启动过程中产生的事件也不会漏掉。client 仍然在收到 `Ready` 之后才交给调用方。

`start_embedded` 在第 11 步后返回，不等待初扫和索引。此时已经满足握手条件：根可服务、持久状态已恢复、处理器已注册、监听或轮询已经安排。监听由扫描线程在初扫中[逐个目录建立](workspace.md#61-监听范围)，能否建立不影响启动。

| 阶段 | 失败时的结果 |
| --- | --- |
| 1 根与锁 | `workspace.not_found`、`workspace.locked`、`workspace.not_writable` |
| 2 配置与状态 | 按[工作区状态表](workspace.md#32-启动时的状态判断)预检。配置错误返回 `workspace.config_invalid` 或 `workspace.config_forbidden`，补全失败返回 `workspace.not_writable`。仅 `server.json` 写入失败时继续启动 |
| 3 日志 | 不影响启动，见[第 9 节](#9-日志) |
| 4 历史库 | 按[历史库打开规则](history.md#3-打开与损坏处理)处理。标识不符、版本过新或多个待安装库时返回 `workspace.state_invalid`。损坏时隔离并新建空库，暂时不可写时以 `Lagged` 状态继续启动 |
| 4 索引库 | 任何失败都不影响启动，状态为 `Missing` 或 `Error`，随后自动重建 |
| 5 transport | 返回其错误并回收全部资源 |
| 6～8 分派、注册与工作线程 | 线程创建失败或目录不一致时返回 `internal` 并回收已启动的线程 |
| 9 监听 | 线程创建失败时返回 `internal` 并回收资源。监听建立失败时改用轮询，不影响启动 |
| 10～11 初扫与就绪通知 | 无法调度初扫或就绪通道断开时返回 `internal` 并回收资源。扫描中的枚举失败由 `ScanSummary` 报告 |

### 3.2 逆序回收

取得锁之后立即创建 `ServerHandle`，后续资源逐项登记到它持有的 `RunningServer`。任何一步失败时直接丢弃句柄，由[关闭流程](#8-关闭)按相反顺序回收，因此启动失败与正常关闭只有一份回收代码。

```rust
pub(crate) struct ServiceContext {
    pub mode: StartupMode,
    pub host: Host,                    // file system, clock, config assembly, log
    pub workspace: Workspace,          // the lock and server.json stay with the caller
    pub config: ConfigStore,
    pub links: ServiceLinks,           // follow-ups, timers, path signals, event outlet
    pub threads: Threads,
    pub inbox: WorkerInbox,
    // display name and lock information for `workspace.status`
}
```

锁守卫始终留在调用线程，最后才释放。Bus 不满足 `Send`，所以必须在分派线程上构造。分派线程在发送 `Ready` 前失败时，先把错误交回调用线程，再等待自己启动的线程结束；调用线程等全部线程退出后才释放锁并返回错误。

服务随 Bus 一起释放。工作线程以输入通道关闭作为停止信号，服务不需要另外的停止接口。

`start_embedded` 在接触磁盘之前先核对目录中的原语是否都有产品实现，缺少时返回 `internal` 并在日志中列出名称。服务全部接入前，它始终在这一步返回，不会启动只有部分功能的 server。

### 3.3 只读检查模式

`mdctrl status` 只报告现状，不能因为启动了 server 就补全工作区、建立索引或补记历史。`StartupMode::Inspect` 沿用同一套会话和消息，只裁掉有持久副作用的步骤：

| 步骤 | `Full` | `Inspect` |
| --- | --- | --- |
| 根与锁 | 按需创建 `.mdctrl/` 和 `lock` | `.mdctrl/` 与 `meta.toml` 必须已经存在，否则返回 `workspace.not_initialized`，不创建任何文件。随后正常取锁，写 `server.json`，退出时删除 |
| 配置 | 读取并监听变化 | 只读取一次 |
| 历史库 | 打开、恢复、递增启动序号、补记 | 不打开，不启动历史线程 |
| 索引库 | 打开、恢复切换、自动构建与更新 | 以只读方式打开并读取元数据，随后关闭。不修复、不改名、不删除文件，不启动索引线程 |
| 扫描 | 枚举并读取内容，持续监听 | 只枚举一次，得到文档数和失败区域，不读取正文，不监听 |
| 原语 | 9 个控制原语与 12 个服务原语 | 9 个控制原语，以及 `workspace.status`、`index.status`。其余服务原语不进入目录，返回 `protocol.unsupported_primitive` |

因此 `Inspect` 只写锁文件、`server.json` 和日志，不改动用户文档、共享配置、`meta.toml`、历史库与索引库。只读打开 WAL 模式的索引库时，SQLite 可能创建 `-shm` 与 `-wal` 文件，它们属于临时运行状态。

各种现状的返回结果如下：

| 现状 | 结果 |
| --- | --- |
| 找不到工作区 | `start_embedded` 返回 `workspace.not_found` |
| 有标记但没有 `meta.toml` | `start_embedded` 返回 `workspace.not_initialized`，提示运行 `mdctrl init` |
| 有历史库却没有 `meta.toml`，或元数据损坏 | `workspace.state_invalid`，与 `Full` 相同 |
| 工作区被其他进程占用 | `workspace.locked`，与 `Full` 相同 |
| 没有 `index.db`，或只有未完成切换的候选库 | `index.status` 的 `state` 为 `missing`，`index_version` 为 0，没有 `task` |
| `index.db` 无法读取或结构版本不支持 | `state` 为 `error`，`last_error` 说明原因，文件保持不变。不执行耗时的完整性检查，所以局部损坏可能仍报告为 `stale` |
| `index.db` 可读 | `state` 为 `stale`，返回库中记录的版本、文档数和覆盖。`stale` 表示尚未与当前文件核对，不表示已经发现差异 |
| 历史库缺失、损坏或曾经滞后 | 不检查，`workspace.status` 不带 `history.lagged` 警告 |

枚举完成前 `scan_summary.state` 为 `scanning`，完成后为 `ready` 或 `incomplete`。`documents` 是按扫描规则枚举到的文件数，不排除随后可能无法读取的文件。

没有采用的两种做法：把检查做成会话外的同步函数，会让 `status` 绕开协议另立一套输出模型；保留完整启动而只改写“只读”的定义，则会在用户只想查看状态时建库和补记历史，与[长期命令约定](../../../crates/mdctrl-cli/commands.md)矛盾。

## 4 线程与通道

| 线程 | 数量 | 工作 | 输入队列 |
| --- | --- | --- | --- |
| `mdctrl-dispatch` | 1 | 持有 Bus、已发布清单、路径状态、定时器 | `CoreMessage`，容量 1024 |
| `mdctrl-scan` | 1 | 枚举目录、应用忽略规则、对账 | 容量 4 |
| `mdctrl-io` | 2 | 读取文件、计算指纹、校验边界 | 交互与后台两级，后台在途上限 256 个且合计不超过 64 MiB |
| `mdctrl-parse-N` | 1–4 | 解析、构建 DocModel、抽取元数据 | 交互与后台两级，后台在途上限 64 个 |
| `mdctrl-query` | 2 | 布局、切片、SQLite 只读查询 | 容量 64 |
| `mdctrl-watch` | 1 | 接收系统事件，按路径合并 | 路径集合上限 8192，超出记为溢出 |
| `mdctrl-history` | 1 | 独占 `history.db` 写连接 | 共享队列，见[观察事务](history.md#41-输入与结果) |
| `mdctrl-index` | 1 | 独占 `index.db` 写连接 | 容量 256，脏路径按集合合并 |
| `mdctrl-log` | 1 | 写日志文件 | 容量 4096 |

解析线程数为 `available_parallelism − 1`，限制在 1 到 4。其余数值是初始常量，集中定义在 `assembly/threads.rs`，联调后可按实测调整。

死锁由一条规则排除：**分派线程从不阻塞在发送上，其他线程可以阻塞在向分派线程的发送上。** 分派线程使用 `try_send`，目标队列满时把任务留在本地待发区，收到该线程的完成消息后再补发。工作线程之间不直接通信。

索引线程等待模型时阻塞的是自己，分派线程不等待索引线程，所以不会形成环。

待发区不是无界队列。每一类任务都有自然的上限或合并键，达到上限时采用固定的处理：

| 目标 | 待发内容 | 上限与合并 | 达到上限时 |
| --- | --- | --- | --- |
| `mdctrl-query` | 查询任务 | 每个任务对应一个在途请求，合计不超过 `max_inflight_requests`（64） | 不会超过，多出的请求在 transport 已被拒绝 |
| `mdctrl-io`、`mdctrl-parse` | 路径 | 按路径合并，只保留最新目标，后台部分受上表的在途上限约束 | 路径留在路径状态表中等待，条目数不超过清单文档数 |
| `mdctrl-history` | 观察 | 按[滞后队列](history.md#5-滞后与补记)的 4096 条上限 | 标记为需要全量对账，不丢弃“有变化”这一事实 |
| `mdctrl-index` | 脏路径 | 按路径保留发布序号最大的目标，完整快照保留其截点 | 集合大小不超过清单文档数 |
| `mdctrl-scan` | 对账请求 | 合并为一次待执行的完整对账 | 不会超过一条 |
| 后续任务队列 | 内部命令 | 按命令种类与路径合并，最多 8192 条 | 清空路径类命令，改为登记一次完整对账 |

transport 侧的事件积压由每会话事件队列的上限处理，与这里的任务队列分开计算。

## 5 分派

### 5.1 消息循环

```rust
pub(crate) enum CoreMessage {
    Request(RequestMessage),
    CancelRequest { session_id: SessionId, request_id: RequestId },
    CloseSession(SessionId),
    AttachEvents(Box<dyn EventSink>),
    Worker(WorkerMessage),
    /// Stop serving and wait for the other threads, at most until the given time.
    Shutdown(Instant),
}

fn run(mut runtime: Runtime) {
    while runtime.is_running() {
        match runtime.inbox.recv_timeout(runtime.timers.until_next()) {
            Ok(message) => runtime.handle(message),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => runtime.begin_drain(),
        }
        runtime.fire_due_timers();
        runtime.run_follow_ups();
        runtime.log_bus_diagnostics();
    }
}
```

`WorkerMessage` 携带扫描批次、读取结果、解析结果、历史提交结果与对账通知、索引事件、模型请求与线程停止通知。每条消息都带有启动任务时的输入版本，由状态所有者复核后才采用。

`run_follow_ups` 逐条取出后续任务并作为新的 Bus 命令分派。执行中产生的新任务排到队尾，单轮最多处理 256 条，剩余的留到下一轮，避免长时间不接收请求。

### 5.2 查询不等待

Bus 的查询处理器必须同步返回，而 `document.view` 可能要等解析，检索要读 SQLite。因此处理器返回的是一个计划：

```rust
pub(crate) enum QueryOutput<T> {
    /// Answered from the published snapshot.
    Ready(Answer<T>),
    /// Runs on a query thread with captured immutable inputs.
    Run(QueryTask<T>),
    /// Parked until the path is stable and, if requested, its model is loaded.
    WaitForPath { path: DocumentPath, need_model: bool, resume: Resume<T> },
}

pub(crate) struct Answer<T> {
    pub value: T,
    pub warnings: Vec<Warning>,
}

pub(crate) type QueryTask<T> =
    Box<dyn FnOnce(&QueryContext) -> Result<Answer<T>, ErrorReport> + Send>;

pub(crate) type Resume<T> =
    Box<dyn FnOnce(PathReady) -> Result<QueryTask<T>, ErrorReport>>;
```

- `Ready` 用于 `document.list`、`document.metadata`、`workspace.status` 和 `index.status`。
- `Run` 用于检索、查找与链接图。
- `WaitForPath` 用于 `document.view` 和 `document.outline`，也用于初扫尚未到达的路径上的 `document.metadata`。请求保存在分派线程的等待表中，不占用任何线程。路径稳定后由分派线程调用 `resume`，得到的任务再交给查询线程。流水线用 [`PathReady`](document-model.md#72-请求处理) 通知分派线程，其中含路径、查找结果与 `is_model_settled`。文档已删除或解析失败、不会再有模型时，`is_model_settled` 同样为 `true`，否则等待模型的请求只能等到超时。

`QueryContext` 提供截止时间、取消标记和 SQLite 中断句柄的登记位置，索引连接由 `IndexHandle` 借出。任务在开始前、布局前后和每条 SQL 之间检查两者。正在执行的 SQL 由分派线程的定时器通过 SQLite 中断句柄打断。到期返回 `runtime.timeout`，取消返回 `runtime.cancelled`。

### 5.3 命令

命令处理器只做两类事情：修改分派线程持有的状态，或者把工作放进其他线程的队列。Job 命令登记任务后立即返回 `Accepted`。

| 内部命令 | 发起时机 | 处理 |
| --- | --- | --- |
| `workspace.reconcile` | 内部队列溢出、索引需要文档清单 | 合并为一次待执行的对账 |
| `workspace.poll` | 距上次扫描[一个轮询或对账间隔](workspace.md#64-轮询) | 同上 |
| `workspace.watch_hints` | 监听线程每 50 ms 一批 | 文档进入防抖，其余安排对账或重新加载配置 |
| `workspace.read_hinted` | 防抖结束 | 读取提示涉及的文档 |
| `workspace.rescan` | 目录或规则变化后的等待结束 | 合并为一次待执行的对账 |
| `workspace.read_all` | 短时间内再次溢出，等待结束 | 执行一次读取全部文档的对账 |
| `workspace.configure` | 配置文件变化 150 ms 后 | 由扫描线程读取配置，结果以 `workspace.config_read` 送回 |
| `workspace.publish_late` | 历史 1 s 内没有答复 | 以 `lagged` 发布等待中的文档 |
| `workspace.compare_history` | 历史线程要求[全量对账](history.md#51-恢复后的对账) | 比较一批路径，重新提交有差异的观察 |
| `workspace.demand` | 请求等待尚未发布的文档或已淘汰的模型 | 提升该路径的读取与解析，必要时安排读取 |
| `history.observe_view` | `document.view` 成功 | 更新最近观察，按路径合并 |
| `history.report` | 历史线程处理完一批观察 | 发布等待中的文档，发布 `history.changed` |
| `history.replay_lagged` | 历史库不可用、补记队列非空或需要对账时，按[重试规则](history.md#5-滞后与补记)定时触发 | 请求历史线程补记 |
| `index.start_update` | 第一条变化后 [200 ms 到 1 s](index.md#42-批次) | 通知索引线程开始写入 |
| `index.retry_update`、`index.retry_build` | 更新或建库失败后的等待结束 | 通知索引线程继续，或登记新的建库任务 |
| `index.report` | 索引线程提交、失败或发现损坏 | 发布 `index.updated` 或 `index.failed`，安排重试 |

文档发布、扫描结束与配置变化通过内部事件 `workspace.news` 送到 index，由它直接写入索引线程的队列。

观察不经过 `FollowUpQueue`：队列溢出时会丢弃命令，而观察不能丢失。流水线在发布前直接调用历史端的 `observe`。

### 5.4 ServerCore

transport 只看到 `ServerCore`，不接触 Bus 和领域模块：

```rust
#[derive(Clone)]
pub(crate) struct ServerCore { /* inbox sender, catalog, ids */ }

impl ServerCore {
    pub(crate) fn catalog(&self) -> Arc<PrimitiveRegistry>;
    pub(crate) fn workspace_info(&self) -> WorkspaceInfo;
    pub(crate) fn limits(&self) -> RuntimeLimits;
    pub(crate) fn next_job_id(&self) -> JobId;
    pub(crate) fn attach_events(&self, sink: Box<dyn EventSink>) -> Result<(), DispatchError>;
    /// Never blocks. The reply always arrives through `sink` after `Ok(())`.
    pub(crate) fn dispatch(
        &self,
        request: WireRequest,
        context: DispatchContext,
        sink: Box<dyn ReplySink>,
    ) -> Result<(), DispatchError>;
    pub(crate) fn cancel(&self, session_id: SessionId, request_id: RequestId);
    pub(crate) fn close_session(&self, session_id: SessionId);
}

pub(crate) struct DispatchContext {
    pub session_id: SessionId,
    pub request_id: RequestId,
    pub principal: Principal,
    pub deadline: Instant,
    /// Present only for `Execution::Job` primitives.
    pub job: Option<JobTicket>,
}

pub(crate) trait ReplySink: Send {
    fn complete(self: Box<Self>, reply: Reply<Value>);
}

pub(crate) enum DispatchError {
    Overloaded,
    Closed,
}
```

`dispatch` 在返回 `Ok(())` 后恰好调用一次 `complete`。请求被取消、超时或进入关闭时也会调用，内容为对应错误。`RequestMessage` 被丢弃时，其守卫以 `internal` 完成回复，避免 client 一直等待。

transport 与 server 核心的分工如下，每项工作只在一处完成：

| 工作 | 负责方 |
| --- | --- |
| 信封字段、会话状态、在途请求、幂等键、在途数量 | transport |
| 主体与能力授权 | policy，在 `dispatch` 之前 |
| 服务原语载荷的解码与 `Validate`、路径前缀与边界校验 | `Route` 与各服务 |
| 回复的编码、`max_message_bytes` 检查 | `Route` |
| `ErrorReport` 到 `ErrorInfo` 的投影 | `dispatch/error.rs`，transport 直接使用已投影的 `Reply` |
| 领域事件的载荷编码与 scope | 发布事件的服务 |
| 按订阅过滤、排队、合并、溢出处理，`runtime.*` 原语与事件 | transport |

**截止时间**。transport 收到请求时计算一次 `deadline = 收到时刻 + min(timeout_ms, 300 s)`，未指定 `timeout_ms` 时取 30 s，写入 `DispatchContext`。此后只有分派线程依据它计时，返回 `runtime.timeout`；transport 不设计时器，也不改写已收到的回复。client 的本地等待、CLI 命令总时限和 `shutdown` 上限是另外三个独立的时限，见[超时的分工](interfaces.md#42-clients)。

查询只要过了截止时间就返回 `runtime.timeout`，无论时间花在哪里：处理器本身、查询线程、分派队列，还是等待文档与执行 `resume`。已经进入等待表的请求只有一个完成入口，它在回复前检查截止时间，不论结果来自查询线程、`resume` 返回的错误还是其中的 panic。唤醒每个请求之前也单独检查，因为同一轮中前一个 `resume` 可能已经耗尽后一个请求的时间。过期的请求不再继续，原本的内部错误只写入日志。查询任务通过 `QueryContext` 使用与分派线程相同的时钟。取消与结果同时到达时，以先处理的一项为准，另一项丢弃。

Job 命令在执行前检查截止时间：已经到期就返回 `runtime.timeout` 且不登记任务，一旦登记就立即返回 `Accepted`。因此收到 `runtime.timeout` 可以确定任务没有启动。

**失败回复的大小与内容**。失败回复同样受单条消息上限约束，按完整的序列化结果计算。超过时依次去掉 `details.related`、去掉全部 `details` 并截短 `message`，仍放不下才改为 `protocol.limit_exceeded`；这一形式大小固定，不再检查。缩短会记入日志，错误码尽量保留。

`message` 与 `details` 中的绝对路径都替换为 `<path>`，包括 `file:` URL、嵌套的相关错误，以及被误写成配置键名的路径。`details.path` 是合法的工作区相对路径时原样保留。

### 5.5 异常

单篇文档解析中的 panic 在解析线程捕获，按解析失败处理。由 `WorkerPool` 执行的扫描与读取任务通过 `report_end` 结束：全部工作（包括事后核对根目录）都在捕获范围内，panic 后的结束消息只由内存中的信息构造，每个任务恰好送回一条。任务中的 panic 不会结束线程，所以排队的任务不会丢失，占用的读取空间也会归还。

历史或索引线程 panic 后该线程标记为失效：历史进入持续 `Lagged`，索引进入 `Error`，阅读继续。查询处理器与查询任务中的 panic 不会改变状态，只使该请求返回 `internal`。命令中的 panic 会使分派线程退出：内存状态已不可信，通道随之关闭，在途请求以 `internal` 结束，不尝试继续服务。

## 6 服务、原语目录与事件

### 6.1 逻辑服务

`ServiceId` 唯一，命令与查询的键必须以所属 `ServiceId` 加 `.` 开头。index 模块分别以 `index` 和 `search` 注册两组原语。下表最后一列列出各服务命名空间内需要送往 `EventSink` 的事件，跨服务订阅见第 6.2 节。

| `ServiceId` | 所在模块 | 查询 | 命令 | 对外事件 |
| --- | --- | --- | --- | --- |
| `workspace` | workspace | `workspace.status` | `workspace.reconcile`、`workspace.demand` | `workspace.config_changed`、`workspace.scan_updated` |
| `document` | document | `document.list`、`document.metadata`、`document.outline`、`document.view`、`document.links`、`document.backlinks` | — | `document.changed` |
| `history` | history | — | `history.observe_view`、`history.report`、`history.replay_lagged` | `history.changed` |
| `index` | index | `index.status` | `index.update`、`index.rebuild` | `index.updated`、`index.failed` |
| `search` | index | `search.query`、`search.find` | — | — |

`search` 服务与 `index` 服务持有同一个 `IndexHandle`，读取同一份已发布快照。

### 6.2 事件订阅与转交

按 [P4](interfaces.md#6-服务端决策与协作分工)，不同服务可以订阅同一 topic。每个服务对同一 topic 只注册一次，重复注册返回 `DuplicateEvent`。处理器按注册顺序执行，后续命令在事件分派结束后调度。

index 直接订阅 `document.changed`、`workspace.scan_updated` 和 `workspace.config_changed`。事件所属服务负责向 `EventSink` 投递，workspace 还负责将配置变化通知日志队列。

接收方只允许两种动作：把后续任务放进 `FollowUpQueue`，或把 `ServerEvent` 交给 `EventSink`。接收方拿不到 Bus，所以无法递归分派。发布不受命名空间限制，workspace 可以合法发布 `document.changed`。

| 事件 | 发布方 | 转交给 |
| --- | --- | --- |
| `workspace.config_changed` | workspace | 索引、日志、`EventSink` |
| `workspace.scan_updated` | workspace | 索引、`EventSink` |
| `document.changed` | workspace | 索引、`EventSink` |
| `history.changed` | history | `EventSink` |
| `index.updated`、`index.failed` | index | `EventSink` |

`document.changed` 在文档发布后产生。历史观察在发布前已经提交给历史线程，history 不再订阅该事件写入观察。

### 6.3 EventSink

```rust
pub(crate) trait EventSink: Send {
    /// Must not block and must not call back into `ServerCore`.
    fn publish(&self, event: ServerEvent);
}

pub(crate) struct ServerEvent {
    pub topic: EventTopic,
    pub scope: EventScope,
    pub payload: Value,
}
```

`ServerEvent` 的载荷已经是 protocol DTO 的编码结果，topic 与 scope 也已确定。transport 只把它包装成 `WireEvent`，不解释载荷、不再转换。它还负责按订阅过滤、合并和排队，以及 `runtime.*` 事件。事件在状态提交后才发布，顺序与提交顺序一致。attach 之前产生的事件直接丢弃，client 在订阅后读取当前快照即可。

### 6.4 原语目录与路由

启动时由每个服务提供 `ServiceSpec`，其中包含服务标识、路由和注册函数。描述符只来自 protocol 的域模块，不在服务中重复声明：

```rust
pub(crate) trait Route {
    fn call(
        &self,
        bus: &mut Bus,
        message: &mut RequestMessage,
        encoder: Encoder,
    ) -> Result<Dispatched, ErrorReport>;
    /// True for queries, whose panic leaves the server state intact.
    fn is_read_only(&self) -> bool;
}

pub(crate) struct ProtocolQuery<P: Primitive> {
    id: QueryId,
    pub payload: P::Request,
    pub context: RequestScope,
}

impl<P: Primitive + 'static> BusQuery for ProtocolQuery<P> {
    type Output = QueryOutput<P::Reply>;
    fn id(&self) -> QueryId {
        self.id.clone()
    }
}
```

`Route` 由泛型 `QueryRoute<P>` 和 `JobRoute<P>` 实现，完成解码、分派和编码。编码时校验载荷，序列化后超过 `max_message_bytes` 返回 `protocol.limit_exceeded`。

启动检查要求下面三个集合一致，不一致时启动失败并在错误中列出差异：

1. protocol 域模块 `descriptors()` 中属于 MVP1 的 12 个服务原语；
2. 路由表的键；
3. 各服务注册到 Bus 的协议键，由注册包装记录。

同一检查还要求路由种类与描述符的 `execution` 一致：`Unary` 使用查询路由，`Job` 使用命令路由。

`Inspect` 模式下，三个集合都只包含 `workspace.status` 与 `index.status`，检查规则不变。

这三个集合只描述服务原语。目录另外包含 9 个 `runtime.*` 控制原语，两种模式下都全部可用：

| 集合 | `Full` | `Inspect` |
| --- | --- | --- |
| `PrimitiveRegistry`，即 `ServerCore::catalog`、`runtime.catalog` 与 `Welcome.primitives` | 9 + 12 | 9 + 2 |
| 路由表的键 | 12 | 2 |
| Bus 的协议键 | 12 | 2 |

控制原语没有路由，由 transport 直接处理，它们的描述符供 `runtime.catalog` 和 policy 使用。transport 若把它们送进 `dispatch`，返回 `protocol.unsupported_primitive`。

MVP1 的 12 个服务原语是 `workspace.status`、六个 `document.*`、两个 `search.*` 和三个 `index.*`。不在目录中的原语，列为握手必需项时握手失败，握手后直接调用时该请求失败，错误码都是 `protocol.unsupported_primitive`。

## 7 错误投影

```rust
#[derive(Debug, thiserror::Error)]
pub(crate) enum ServerError {
    #[error("request timed out")]
    Timeout,
    #[error("request was cancelled")]
    Cancelled,
    #[error("session is closed")]
    SessionClosed,
    #[error("index is unavailable")]
    IndexUnavailable { state: IndexState },
    #[error("an index task is already running")]
    IndexBusy { kind: IndexTaskKind, job_id: JobId },
    #[error("index task failed: {reason}")]
    IndexFailed { reason: String },
    #[error("limit exceeded: {kind:?}")]
    LimitExceeded { kind: LimitKind },
    #[error("invalid message: {reason}")]
    InvalidMessage { reason: String },
    #[error("internal error")]
    Internal { #[source] source: BoxedSource },
}
```

`ServerError` 实现 `CoreError`，错误码依次为 `runtime.timeout`、`runtime.cancelled`、`runtime.session_closed`、`index.unavailable`、`index.busy`、`index.failed`、`protocol.limit_exceeded`、`protocol.invalid_message` 和 `internal`。领域错误继续使用 core 的 `WorkspaceError`、`DocumentError` 与 `HistoryError`。

处理器调用 core 时会得到 `ErrorReport`，而 Bus 只接受 `BusError`。`ReportError(ErrorReport)` 实现 `CoreError`，`code()` 与 `details()` 取第一条，其余条目写入 `details.related`，再用 `BusError::handler` 包装。这样经过 Bus 后信息不丢失。

`report_to_error_info` 是唯一的投影实现，transport 和 CLI 都使用它：

| 字段 | 来源 |
| --- | --- |
| `code` | 第一条错误的 `code()` |
| `message` | 英文 `Display` 文本，先经脱敏替换绝对路径 |
| `retryable` | `dispatch/error.rs` 中按 protocol 错误表编写的函数，未列出的错误码为 `false`。transport 为 `runtime.*` 和 `protocol.*` 错误构造 `ErrorInfo` 时使用同一函数 |
| `details` | 第一条错误的 `details()`，其余错误按顺序进入 `related` |
| `hint` | 少数可操作的错误提供，例如 `workspace.not_found` 提示运行 `mdctrl init` |

`source` 链只进日志。警告与错误相互独立，成功和失败的回复都可以携带 `warnings`。

## 8 关闭

### 8.1 顺序

```mermaid
sequenceDiagram
  participant H as ServerHandle
  participant T as transport
  participant D as 分派线程
  participant B as 后台线程
  H->>T: 停止接入，发送 runtime.session_closing
  H->>D: Shutdown
  D->>D: 拒绝新请求，以错误结束等待中的请求
  D->>B: 取消扫描、解析、查询与索引任务
  B-->>D: 各线程到达安全点后报告停止
  D->>B: 历史线程提交已接受的观察后停止
  D-->>H: 分派线程退出，Bus 释放
  H->>T: 关闭通道，client 此后得到 Disconnected
  H->>H: 删除 server.json，排空日志并等待日志线程
  H->>H: 最后释放工作区锁
```

- server.json 先改为 `draining`，成功关闭后删除。
- 分派线程在排空期间继续接收工作线程的消息，直到所有线程都报告停止。否则阻塞在发送上的线程无法退出。
- 等待中的请求返回 `runtime.session_closed`，已完成但未发出的回复由 transport 尽力投递。
- 写数据库的线程依次完成当前事务、关闭连接、报告停止。索引任务在安全点取消，不安装候选库。
- `WorkerPool` 中尚未开始的任务直接丢弃，不再送回结束消息，线程完成当前任务后退出。必须完成的写入不能只放在这个队列里。
- 正在运行的解析无法中断，但大小和节点数有上限，等待即可。

### 8.2 超时与异常

`shutdown` 的总等待上限为 30 s，从调用时起算，与请求超时、client 本地等待和 CLI 命令总时限相互独立。transport 的停止也计入其中，`ServerHandle` 把同一个截止时刻传给每一步。

能否释放锁只取决于一个条件：全部可能写入工作区的线程是否已经退出。它与 `shutdown` 是否返回错误无关：

| 结果 | 返回 | 锁 |
| --- | --- | --- |
| 全部线程按时退出，清理成功 | `Ok(())` | 返回前释放 |
| 全部线程已退出，但有清理步骤失败，如删除 `server.json`、写出日志、关闭数据库时报错，或有线程因 panic 退出 | `internal`，`details.stage` 为首个失败的步骤 | 继续执行其余清理，返回前释放 |
| 到期仍有线程未退出 | `internal`，`details.threads` 列出线程名 | 不释放，锁文件句柄转为进程生命周期持有，进程退出时由系统释放 |

到期时记录未停止的线程名和当前任务类型，不关闭该线程使用的数据库，也不删除 `server.json`。取消信号不能证明线程已经停止写入，所以不能提前释放锁。释放时显式解锁，不能只关闭文件：同一进程的其他线程正在创建子进程时，子进程会短暂共享已打开的锁文件，仅关闭会让紧接着的启动误报 `workspace.locked`。遗留的 `server.json` 不影响下次启动，见[server.json](workspace.md#23-serverjson)。

`Drop` 执行同一流程，锁的处理也相同，区别只是错误无法返回，只写入日志。调用方不能把 `shutdown` 返回错误理解为锁一定未释放，也不能在 `internal` 之后假定可以在同一进程内重新启动。

| 情形 | 处理 |
| --- | --- |
| client 关闭或被丢弃 | transport 调用 `close_session`，该会话的请求与 Job 取消。server 不进入排空，自动任务继续，锁保留到 `shutdown` |
| 没有先关闭 client 就调用 `shutdown` | transport 停止接入并发送 `runtime.session_closing`，会话随排空结束。之后再关闭 client 直接返回成功 |
| 启动中途失败 | 每个资源一经建立就交给内部的 `ServerHandle`。丢弃它即执行同样的关闭流程，逆序回收并释放锁，调用方得不到 `ServerHandle` 与 `EmbeddedClient` |
| CLI 提前返回或 panic | `ServerHandle::drop` 执行同样的关闭流程，锁按上表处理 |
| 分派线程异常退出 | 调用方从通道断开得知。`shutdown` 等待其余线程停止，再按上表处理锁 |
| 进程被终止 | 操作系统释放锁，下次启动按各库的恢复规则处理 |

## 9 日志

文件名、轮转大小、保留天数、字段与脱敏规则直接采用[长期日志设计](../../../crates/mdctrl-server/logging.md)。本节只写 MVP1 的实现方式，以及与长期设计不同的一处：panic 只记录位置。

```rust
/// Handle that every part of a server reports to. Cheap to clone.
pub(crate) struct Log { /* subscriber of this server, request or job span */ }
impl Log {
    pub(crate) fn start(&self, clock: Arc<dyn Clock>) -> LogHandle;
    pub(crate) fn error(&self, message: &str);          // also warn, info, debug
    pub(crate) fn failed(&self, what: &str, report: &ErrorReport);
    pub(crate) fn for_request(&self, ..) -> Log;        // also for_job, for_path
    pub(crate) fn reload(&self, config: &LoggingConfig);
}

/// Owner of the thread and the file. Dropping it without `open` discards the buffer.
pub(crate) struct LogHandle { /* log, queue, thread */ }
impl LogHandle {
    pub(crate) fn open(&self, place: LogPlace, config: &LoggingConfig);
    pub(crate) fn stop(self, deadline: Instant) -> LogEnd;  // Written, Failed, Stuck
}
```

- 每个 server 有自己的 `tracing` 订阅者，`Log` 只在写事件时把它设为当前线程的订阅者。不安装全局订阅者：同一进程可以同时运行多个 server 而不混写，宿主自己的订阅者也不受影响。代价是 server 的代码必须经 `Log` 写日志，直接使用 `tracing::info!` 的事件会交给宿主。
- 取锁前的事件进入 256 条的内存缓冲。取锁成功后 `open` 按配置的级别写出缓冲，失败时句柄被丢弃，缓冲随之丢弃。因此不会有两个进程同时写同一个日志文件。
- 事件在投递前完成脱敏和格式化，队列里只有可以写入文件的行。脱敏在生成行的唯一入口对全部文本字段执行：工作区内的绝对路径改为相对路径，其他绝对路径改为 `<outside-workspace>`，常见密钥格式、名称像密钥的键值、URL 中的凭据与邮箱改为占位符，控制字符与改变书写方向的字符转义，每个字段最多 4 KiB。`path` 来自 `DocumentPath`，只转义和截短。没有登记的字段不写入。
- 队列满时丢弃新事件并计数，恢复后写一条 `logging.dropped`。磁盘不可写时停止写入，每 60 s 重试一次。日志故障不改变请求结果。`logs/` 不存在时不写日志，也不算失败，因为 `Inspect` 不创建目录。
- 每批写入前核对工作区与锁没有被替换，当前文件仍在原位。`server.log` 是符号链接或有其他硬链接时不写，避免改动工作区外的文件。上次进程留下的半行先补上换行。
- `target` 由调用位置得出，只有 crate 内的模块路径，不含构建机上的目录。
- 日志线程 `mdctrl-log` 单独登记。其他线程全部结束、`server.json` 删除后才停止它，然后释放锁，所以关闭过程中的错误也能写入。截止时间已经用完时仍给它 1 s。它没有按时结束时按[第 8.2 节](#82-超时与异常)处理锁；结束时仍有内容写不出去，返回 `internal`，`details.stage` 为 `logging`。
- panic hook 每个进程安装一次，只记录 server 线程的 panic 位置，然后交给原来的 hook。message 不写入日志：标准库在字符串切片等错误中会引用原文，可能带出文档正文。
- server 在任何情况下都不写 stdout 和 stderr，终端属于 TUI 和 CLI。

## 10 实现顺序与验证

1. `dispatch` 契约类型与错误投影，用固定错误值测试每个错误码的 `retryable` 和 `related`。
2. `assembly/catalog.rs`、`subscriptions.rs` 与测试服务。验证跨命名空间的命令和查询被拒绝、同一事件只投递一次、处理器不递归分派、三方目录不一致时启动失败。
3. 分派循环与线程登记，用可控的假工作线程验证 `WaitForPath` 唤醒、超时、取消和满队列补发。
4. 启动与关闭。按第 3 节逐项注入故障。启动失败时验证逆序回收与锁释放，降级启动时验证握手、降级状态及正常关闭后的锁释放。
5. 日志，最后接入真实的领域服务。

用例见[测试设计](testing.md#3-用例)中的 `A` 组。
