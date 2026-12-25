# 索引、任务与重建

> 文档状态：评审中 · 最后复核：2026-12-24

> 说明 `index.db` 的结构、增量更新、索引任务、重建切换与中断恢复。检索和链接规则见[检索与链接图](search-links.md)。

**负责人**：ylgd0915

**相关文档**：[server 阶段设计](README.md) · [检索与链接图](search-links.md) · [文档与模型](document-model.md) · [长期索引设计](../../../crates/mdctrl-server/index.md) · [protocol 索引](../../../crates/mdctrl-protocol/domain/index.md)

**目录**

- [1 范围与源码](#1-范围与源码)
- [2 表结构](#2-表结构)
- [3 连接与读快照](#3-连接与读快照)
- [4 增量更新](#4-增量更新)
- [5 任务与状态](#5-任务与状态)
- [6 重建与切换](#6-重建与切换)
- [7 配置变化](#7-配置变化)
- [8 异常与恢复](#8-异常与恢复)
- [9 实现顺序与验证](#9-实现顺序与验证)

## 1 范围与源码

索引库位于 `.mdctrl/cache/index.db`，保存全文、源码映射、锚点和链接图，可以随时重建。索引缺失或损坏不影响文件树、阅读和历史。

```text
src/index/
  mod.rs          IndexHandle、IndexSnapshot
  service.rs      index 服务，变化编号、定时与任务登记
  search.rs       search 服务，复用 IndexHandle
  schema.rs       建表、user_version
  rows.rs         文档行、源码映射、覆盖缺口与路径表的读写
  open.rs         打开、核验、中断恢复
  gate.rs         读者登记与换库闸门
  writer.rs       写入线程与它的消息
  target.rs       索引目标与完成判定
  backlog.rs      脏集合、清单对账与目录级缺口
  update.rs       增量更新：判定、抽取、提交
  job.rs          任务、会话 Job 与停止检查
  task.rs         已发布的状态、任务互斥与进度
  rebuild.rs      候选库构建与核验
  switch.rs       切换记录与文件替换
  extract.rs      从 DocModel 抽取各字段
  text.rs         字段文本、清理与源码映射
  frontmatter.rs  frontmatter 字段定位
  query.rs        全文检索
  snippet.rs      片段与高亮
  find.rs         文件名查找
  links.rs        链接图写入、解析与查询
  batch.rs        一个批次的文档变化与受影响的边
```

## 2 表结构

```sql
CREATE TABLE index_meta (
  key   TEXT PRIMARY KEY NOT NULL,
  value TEXT NOT NULL
) STRICT, WITHOUT ROWID;

CREATE TABLE documents (
  doc_id           INTEGER PRIMARY KEY,
  path             TEXT NOT NULL UNIQUE,
  fingerprint      TEXT,
  title            TEXT,
  size             INTEGER,
  source           TEXT,
  indexed_at       INTEGER NOT NULL,
  stale            INTEGER NOT NULL DEFAULT 0 CHECK (stale IN (0, 1))
) STRICT;

CREATE TABLE coverage_gaps (
  path        TEXT PRIMARY KEY NOT NULL,
  reason      TEXT NOT NULL CHECK (reason IN
    ('PermissionDenied', 'ReadFailed', 'RuleUnavailable', 'HistoryLagged', 'IndexUnavailable')),
  observed_at INTEGER NOT NULL
) STRICT, WITHOUT ROWID;

CREATE VIRTUAL TABLE fts USING fts5(
  path, title, headings, body, meta,
  tokenize = 'simple 0'
);

CREATE TABLE text_segments (
  doc_id         INTEGER NOT NULL REFERENCES documents(doc_id) ON DELETE CASCADE,
  field          TEXT NOT NULL CHECK (field IN ('title', 'headings', 'body', 'meta')),
  seq            INTEGER NOT NULL,
  text_start     INTEGER NOT NULL,
  text_end       INTEGER NOT NULL,
  src_start_line INTEGER NOT NULL,
  src_start_col  INTEGER NOT NULL,
  src_end_line   INTEGER NOT NULL,
  src_end_col    INTEGER NOT NULL,
  linear         INTEGER NOT NULL CHECK (linear IN (0, 1)),
  PRIMARY KEY (doc_id, field, seq)
) STRICT, WITHOUT ROWID;

CREATE TABLE anchors (
  doc_id   INTEGER NOT NULL REFERENCES documents(doc_id) ON DELETE CASCADE,
  anchor   TEXT NOT NULL,
  block_id INTEGER NOT NULL,
  line     INTEGER NOT NULL,
  PRIMARY KEY (doc_id, anchor)
) STRICT, WITHOUT ROWID;

CREATE TABLE links (
  link_id        INTEGER PRIMARY KEY,
  src_doc_id     INTEGER NOT NULL REFERENCES documents(doc_id) ON DELETE CASCADE,
  seq            INTEGER NOT NULL,
  kind           TEXT NOT NULL CHECK (kind IN
    ('Document', 'Resource', 'External', 'Unresolved')),
  raw_target     TEXT NOT NULL,
  target_path    TEXT,
  target_anchor  TEXT,
  anchor_ok      INTEGER CHECK (anchor_ok IN (0, 1)),
  src_start_line INTEGER NOT NULL,
  src_start_col  INTEGER NOT NULL,
  src_end_line   INTEGER NOT NULL,
  src_end_col    INTEGER NOT NULL
) STRICT;
CREATE INDEX links_by_target ON links(target_path, kind);
CREATE UNIQUE INDEX links_by_source ON links(src_doc_id, seq);
```

| 项 | 说明 |
| --- | --- |
| `index_meta` | `index_version`、`built_at`、`updated_at`、`tokenizer`、`weights`、`extract_key`、`coverage_complete`、`last_error` |
| `documents.fingerprint` | 用当前抽取规则处理过的内容的指纹。为空表示该行需要重新抽取，或路径已知但没有可索引的内容，例如不可读或解析失败的新文档。后一类文档仍可按文件名找到，也可以作为链接目标，它们的 `source` 也为空 |
| `documents.source` | 抽取所用的源码，去掉 BOM 并把 CRLF 规范为 LF，行列坐标不变。片段从这里截取，见[片段与高亮](search-links.md#33-片段与高亮)。只在读取当前页的命中时访问。没有可索引内容时为空。库体积因此约增加一份源码的大小，计入 [SV-09](search-links.md#63-参照与指标) 的体积测量 |
| `fts.rowid` | 等于 `doc_id`，每次提交时与 `documents` 一一对应。新路径按[链接图写入顺序](search-links.md#52-写入与重解析)在同一事务内补齐两张表 |
| `schema` 版本 | `PRAGMA user_version = 1`，不符时直接重建，不做迁移 |
| 连接参数 | `foreign_keys = ON`，`synchronous = NORMAL`，日志模式与历史库相同 |

与[长期表结构](../../../crates/mdctrl-server/index.md#表与约束)相比，不建 `pinyin` 列，`model_key` 由库级的 `extract_key` 代替，`source` 列为新增。索引可以重建，以后增加列只需提升 `user_version`。

## 3 连接与读快照

```rust
impl IndexHandle {
    /// Runs `f` inside one read transaction of the active database.
    pub(crate) fn read<T>(
        &self,
        context: &QueryContext,
        f: impl FnOnce(&IndexSnapshot<'_>) -> Result<T, ErrorReport>,
    ) -> Result<T, ErrorReport>;

    /// Returns `None` instead of waiting while a switch is in progress.
    pub(crate) fn try_read<T>(
        &self,
        context: &QueryContext,
        f: impl FnOnce(&IndexSnapshot<'_>) -> Result<T, ErrorReport>,
    ) -> Option<Result<T, ErrorReport>>;

    pub(crate) fn status(&self) -> IndexStatus;
}

pub(crate) struct IndexSnapshot<'a> {
    transaction: Transaction<'a>,
    pub version: IndexVersion,
    pub weights: IndexWeights,
    /// Paths and titles of exactly this version, for `search.find`.
    pub paths: Arc<PathTable>,
}
```

- 写入线程独占唯一的写连接，写事务使用 `BEGIN IMMEDIATE`。
- 只读连接由 `gate.rs` 的连接池持有，数量与查询线程相同，请求期间借出。切换时写入线程可以把空闲连接一并关闭，否则 Windows 上无法改名。
- `libsimple` 以自动扩展注册，对整个进程的所有新连接生效，而且打开连接时就会读取数据库。因此只在打开索引连接期间注册，打开后立即取消，历史库的连接不受影响。打开连接的过程用进程内的锁串行执行。
- 工作区所在的磁盘不支持共享内存时，索引改用 `DELETE` 日志模式。其他系统可能留下 WAL 模式的索引库，扩展又会在设置独占模式之前读库，所以 Unix 上用 SQLite 自带的 `unix-excl` VFS 打开。Windows 网络盘没有对应的 VFS，遇到这种库时按不可用处理并重建。
- 打开连接时 `busy_timeout` 尚未生效。多个连接同时打开同一个 WAL 库时可能返回 `SQLITE_BUSY_RECOVERY`。因此先打开写连接，读取一次并保持打开，再打开只读连接。启动与换库后都按此顺序执行。
- 查询先取得已发布的 `Arc<PathTable>`，再开启读事务读取版本与权重。版本一致才构造 `IndexSnapshot` 并调用 `f`，直到回复所需的命中、映射与覆盖全部读完，始终保留同一个事务和路径表。
- 若版本不一致，结束本次读事务、归还连接并退出读者登记，重新获取路径表并开启新事务。每次重试都检查取消和截止时间。`try_read` 遇到不一致直接返回 `None`。重试只发生在调用 `f` 之前。
- 写入线程在每次提交或换库成功后发布同版本的 `PathTable`，随后才通知订阅者。仅权重变化时可以复用路径数据，版本号仍随提交更新。
- 没有可读库时，`read` 返回 `index.unavailable`，`details.state` 给出当前状态。
- `gate.rs` 记录正在读取的请求数。切换时先阻止新读者，再等待已有读者结束。View 使用 `try_read`，切换期间或没有空闲连接时放弃锚点核验而不是等待。

## 4 增量更新

### 4.1 输入

```rust
pub(super) enum IndexMessage {
    Changed { number: u64, path: DocumentPath, target: IndexTarget },
    /// Files that are no documents may have appeared or disappeared, at or below these paths.
    Files(BTreeSet<DocumentPath>),
    /// A scan has ended. The index has to match this list.
    Reconcile(Cut),
    ScanFailed,
    /// The changes so far can be written.
    Start { is_retry: bool },
    /// Build or update that is registered on the status board.
    Task(Box<Task>),
    Weights(IndexWeights),
    /// The database is damaged. Close and remove it.
    Discard,
    Model { request: u64, answer: ModelAnswer },
    Stop,
}

/// The workspace at one moment. Changes up to `through` are contained.
pub(super) struct Cut {
    pub through: u64,
    pub snapshot: WorkspaceSnapshot,
    pub workspace: Arc<WorkspaceHandle>,
}

pub(super) enum IndexTarget {
    Readable(DocumentFingerprint),
    /// Keep the old row and mark it stale.
    Unavailable(CoverageReason),
    Removed,
}
```

分派线程订阅工作区的内部事件 `workspace.news`：文档发布了新观察时发送 `Changed`，[非文档文件的提示](workspace.md#62-先监听再扫描)产生 `Files`，权重变化产生 `Weights`。扫描完成产生 `Reconcile`，把清单中的每个路径和库中的每一行换算为目标，按[第 4.4 节](#44-路径的完成判定)判定，尚未落实的进入脏集合。启动后第一次对账完成前，已有索引的状态为 `stale`，但可以立即查询。

分派线程按工作区状态发布次序分配内部序号。单条 `Changed` 带上对应的 `number`，取得完整快照时同时记录其已包含的最大序号 `through`。序号只在本次运行内有效，与索引提交版本、分页时间戳无关。自动建库、重建和无库时的手动更新也在冻结快照时记录截点。

索引线程按路径保留序号最大的变化。索引线程在路径处理完毕后仍保留其序号，拒绝重复或迟到的变化，直到完整快照覆盖该序号。只接收截点更新的完整快照，忽略 `number <= through` 的变化。对账时先从快照生成目标，再用截点之后的变化覆盖同一路径，最后才按第 4.4 节判断是否还需要写入。手动更新同样携带完整清单并先对账，限定路径时只处理指定的文档，其余变化留给之后的自动增量。

分派线程为变化编号的同时在状态中登记该序号，索引线程只有处理到这个序号才能发布 `ready`。因此变化一旦发布，就不会再读到比它旧的 `ready`。

有可读库时，server 每次启动都会自动追平：扫描完成后的 `Reconcile` 找出与当前文件不同的文档，按批更新，全部完成后 `state` 从 `stale` 变为 `ready`。能否追平取决于进程运行多久：

| 进程退出的时刻 | 结果 |
| --- | --- |
| 扫描、对账或第一批尚未完成 | 本次没有进展，库保持原样，下次重新扫描 |
| 已提交若干批 | 这些批次永久有效，下次判定为已落实，只处理剩余部分 |
| 首次建库完成前 | 候选库丢弃，下次从头构建 |

因此短时间运行的 CLI 命令不保证每次都推进索引。扫描本身就超过命令停留时间的大工作区，只用 CLI 可能一直停在旧版本，需要用 `mdctrl open` 保持运行到 `ready`。

### 4.2 批次

```mermaid
flowchart TB
  S["脏集合"] --> T["取一批：最多 64 篇或 32 MiB 源码"]
  T --> M["按指纹请求 DocModel"]
  M --> E["抽取文本、映射、锚点、链接"]
  E --> D["处理期间到达的命令，丢弃已过期的材料"]
  D --> W["一个事务：替换文档行、重解析受影响链接、更新覆盖、版本加一"]
  W -->|"提交成功"| P["发布新快照与 index.updated"]
  W -->|"失败"| K["回滚，路径留在脏集合"]
```

1. 第一条变化到达后等待 200 ms，没有新变化就开始，连续变化时最迟 1 s 开始。文档变化本身已经过防抖，这里只合并多文件改动。扫描完成引起的对账和手动更新不等待。
2. 通过 `ModelRequester` 请求指定指纹的模型。分派线程先查缓存，没有时以后台优先级读取和解析。文件内容已经不同，则返回 `Superseded`，该路径搁置，等待新的 `Changed`，没有等到时按[第 8 节](#8-异常与恢复)的间隔重试。索引线程最多同时等待 8 个模型，等待期间可以响应停止。
3. 提交前处理命令队列，复核每条路径的目标和序号。目标已被新变化或新快照替换时丢弃旧材料，不能凭指纹相同清除后到的任务。
4. 在同一事务中按[链接重解析规则](search-links.md#52-写入与重解析)登记新路径、更新文档与 FTS 行、替换抽取材料并重算受影响的边。已有路径更新时沿用原 `doc_id`。
5. 提交成功后替换 `PathTable`，发布 `index.updated`。队列非空时 `state` 为 `stale`。对账后没有需要写入的内容时版本不变，`state` 从 `stale` 变为 `ready` 时同样发布一次。
6. 工作区所在的磁盘不支持共享内存时，读者与写事务互斥。提交前先阻止新读者并等待已有读者，最多 1 s，提交后放行。

写完之后仍不符合目标的路径说明程序有缺陷，记录日志并搁置，不会反复提交。

对账时还要复查全部链接指向的文件。复查耗时与链接数量有关，所以两次复查的间隔不小于上次耗时的 20 倍，提前到来的复查推迟到间隔之后的下一次更新。手动更新总是立即复查。

`history_state = lagged` 的文档照常处理。

### 4.3 保留与移除

| 清单中的状态 | 索引动作 | 覆盖 |
| --- | --- | --- |
| `Present`，抽取成功 | 写入新内容 | 清除该路径缺口 |
| `Present`，解析失败 | 保留旧内容并标 `stale`，没有旧内容时只写路径 | 缺口原因 `read_failed` |
| `Unreadable`、`Unknown` | 同上 | 缺口原因来自清单 |
| `Deleted` 或被规则排除 | 移除 | 清除该路径缺口 |

目录级缺口采用扫描的 `failed_regions`。按路径段边界匹配旧库中的文档，即使本轮清单没有列出它们，也要保留缺口内的旧条目并标记 `stale`。已确认删除或被规则排除的条目仍移除。目录恢复后逐项复查，内容未变且可读时判定为 `MarkOnly`，清除过期标记与缺口。`coverage.complete` 仅在没有任何缺口时为 `true`。队列为空但存在缺口时，`state` 仍为 `ready`，缺口通过覆盖信息表达。

### 4.4 路径的完成判定

内容指纹相同不代表索引已经正确：旧条目可能仍标记过期，覆盖缺口可能没有清除，已删除的文档可能还在库中。增量、`Reconcile` 与[重建后的追平](#61-构建候选库)都用同一个函数判断某条路径是否已经落实：

```rust
pub(crate) enum PathVerdict {
    /// Content, marks and coverage all match the target.
    Settled,
    /// Content matches. Only `stale` or the coverage gap must change.
    MarkOnly,
    /// Extract, insert a placeholder or remove.
    Apply,
}

/// `row` and `gap` are read from the database that will be written.
pub(crate) fn judge(
    target: &IndexTarget,
    row: Option<&DocumentRow>,
    gap: Option<CoverageReason>,
) -> PathVerdict;
```

| 目标 | `Settled` 的条件 | `MarkOnly` | `Apply` |
| --- | --- | --- | --- |
| `Readable` | 行存在，指纹相同，`stale = 0`，该路径没有缺口 | 指纹相同，但标记过期或有缺口 | 行不存在或指纹不同，包括指纹为空 |
| `Unavailable` | 行存在，`stale = 1`，缺口原因相同 | 行存在，标记或原因不同 | 行不存在，写入 `stale = 1` 的占位行与缺口 |
| `Removed` | 行与缺口都不存在 | 只剩缺口 | 行存在，按移除处理 |

- 只有 `Settled` 才能把路径移出脏集合。`MarkOnly` 在小事务中更新标记与覆盖，不请求模型，提交后同样按一批计算版本。
- 文档行、FTS 行和相关的边始终在同一事务内更新，所以判定不必单独检查 FTS 与链接。
- 解析失败的可读文档按 `Unavailable(ReadFailed)` 判定，否则指纹永远对不上，路径会一直留在脏集合。索引线程记住失败内容的指纹，内容变化或重新启动后才重新尝试。
- 目录级缺口只由 `Reconcile` 依据 `failed_regions` 更新，单个路径的判定不清除它。

抽取规则改变时，旧行的指纹不能再作为依据。打开时发现 `extract_key` 不同，先在一个事务中把全部 `documents.fingerprint` 置空、`stale` 置 1，并写入新的 `extract_key`。原有文本仍可检索，之后重新抽取的行才带有指纹，进程中途退出也不会重复处理或漏掉旧行。

## 5 任务与状态

### 5.1 状态

`IndexState` 描述数据，`IndexTask` 描述正在进行的工作，两者独立。

| `state` | 条件 |
| --- | --- |
| `missing` | 没有可读库，`index_version` 为 0 |
| `ready` | 有可读库，已与当前清单对账，脏集合为空 |
| `stale` | 有可读库，但尚未对账、脏集合非空，或者配置要求重建 |
| `error` | 没有可读库，且最近一次构建失败 |

有旧库可读时，任务失败不会把状态改为 `error`，只记录 `last_error`。`last_error` 在下一次任务成功后清除，client 据此判断最近一次失败是否已经恢复。

`index.status` 只读取内存中已发布的状态，不访问数据库，也不排队，client 可以在任务期间定期查询。`state`、`index_version` 与 `coverage` 作为一个整体替换，不会读到不同时刻的组合。每次提交后先发布 `PathTable`，再发布状态，最后发送事件，因此：

- 一次检索返回版本 N，随后读到 `ready` 且版本也是 N，说明该结果就是对账完成的那个版本；
- 读到 `ready` 但版本不是 N，说明检索之后又提交了新版本，之前的结果已经过时，重新检索得到的版本不低于状态中的版本；
- 只看 `state` 不看版本，无法区分以上两种情况。

任务存在的条件有以下保证，使 client 能判断继续等待是否有意义：

| 观察到的状态 | 含义 | client 可以怎样做 |
| --- | --- | --- |
| `missing`，有 `task` | 首次建库正在进行，包括等待扫描 | 等待。没有可读库时，`start_embedded` 返回前就已登记该任务，不会出现短暂的空档 |
| `stale`，有或没有 `task` | 有旧结果可用，正在或即将追平 | 使用旧结果，需要最新结果时等待 `ready` |
| `error`，没有 `task` | 构建失败，等待自动重试 | 停止等待，显示 `last_error` |
| `ready` | 已与清单对账 | — |

[只读检查模式](assembly.md#33-只读检查模式)不运行索引线程，状态在启动时一次读出且没有 `task`：可读的库报告为 `stale`，无法打开的库报告为 `error`，文件保持不变，没有库时为 `missing`。

### 5.2 任务的来源与互斥

| 任务 | `kind` | 归属 | JobId 来源 |
| --- | --- | --- | --- |
| 首次建库、配置引起的重建、启动时发现库不可用 | `building` 或 `rebuilding` | server | `IdSource` |
| 自动增量 | `updating` | server | `IdSource` |
| `index.update` | `updating`，没有库时为 `building` | 发起会话 | `JobTicket` |
| `index.rebuild` | `rebuilding`，没有库时为 `building` | 发起会话 | `JobTicket` |

按 [P9](interfaces.md#6-服务端决策与协作分工)，所有任务共用一个 `IdSource`。手动任务的标识由 transport 调用 `ServerCore::next_job_id` 取得，通过 `JobTicket` 交给 index。自动任务由 server 分配标识，只通过 `index.status` 报告进度，不进入会话 Job 表，也不发送 `runtime.job.*` 事件。

客户端只为本会话收到过 `Accepted` 且仍可取消的 Job 显示取消入口。单凭 `index.status` 或 `index.busy` 中的 `job_id` 无法判定归属。transport 对自动任务的 `runtime.job.status` 和 `runtime.job.cancel` 均返回 `runtime.job_not_found`，自动任务继续执行。

互斥规则：

- 任意时刻最多一个任务。
- 已有任务时，包括自动建库和自动增量，新的手动请求都返回 `index.busy`，`details` 携带当前 `kind` 与 `job_id`。该错误可以重试，自动增量通常很快结束。
- 自动增量只在处理批次时算作任务，脏集合为空即结束，不会长期占用。
- 自动任务遇到正在运行的手动任务时不另起任务，变化留在脏集合。手动更新只处理开始时已知的变化，之后到达的由自动增量处理，因此连续编辑时手动更新也能结束。
- 手动请求重复到达时，带有相同幂等键的由 transport 返回第一次的回复，不会到达 index；没有幂等键的按上述规则返回 `index.busy`。两种情况都不会并行执行两个任务。请求返回 `runtime.timeout` 时任务一定没有启动，见[截止时间](assembly.md#54-servercore)。

### 5.3 会话与关闭

| 事件 | server 自有任务 | 手动任务 |
| --- | --- | --- |
| 尚未握手 | 正常运行 | 不存在 |
| `runtime.job.cancel` | 不可取消 | 在安全点停止 |
| 会话关闭 | 继续 | 取消 |
| server 关闭 | 在安全点停止 | 同左 |

安全点位于两个批次之间、两篇文档的抽取之间、等待模型时、两次切换尝试之间，以及写入切换记录之前。切换记录写入后不再响应取消，直到切换完成或回退。增量任务取消后，已提交的批次保留，未处理的路径留在脏集合，由自动增量继续处理。取消只结束这个 Job，不会让索引停在旧版本。重建取消后删除候选库。

### 5.4 进度与结果

`progress.done` 与 `total` 以文档数计，`phase` 依次为 `scanning`、`extracting`、`verifying`、`switching`。首次建库要等扫描结束才能确定清单，在此之前 `phase` 为 `scanning` 且没有 `total`。

`IndexJobResult` 的 `updated` 为写入的文档数，`skipped` 为指纹相同的文档数，`errors` 为无法索引的文档数，移除的文档不计数。个别文档失败不影响任务成功。`index.update` 指定的路径不在清单和索引中时计入 `errors`，路径不合法时整个请求返回 `path.rejected`。

没有可读库时由 server 自动构建。构建失败后按 1、5、15 min 的间隔重试，之后保持 15 min，期间可以手动重建。分词器变化引起的重建按同样的间隔重试，期间旧库继续服务。除此之外，已有可读库时手动重建失败不自动重试。重试期间 `state` 保持 `error` 并带有新的 `task`。扫描以 `error` 结束时不建库，按构建失败处理，重试前先重新扫描，以免用空清单建出“没有文档”的索引。索引线程因缺陷退出后，本次运行不再重试。

## 6 重建与切换

### 6.1 构建候选库

1. 冻结清单快照及其截点、抽取键和分词器，在 `cache/tmp/index-{T}.db` 建立候选库，`index_version` 为 0。
2. 按路径顺序分批抽取和写入。候选库使用 `synchronous = OFF`，中断后直接丢弃，完成时统一刷新。
3. 批次之间处理命令，不修改候选库，也不更新活动库的内容，权重除外：

| 命令 | 重建期间的处理 |
| --- | --- |
| `Changed` | 只保留当前截点之后、每条路径最新的变化。即使候选库已满足该目标，也保留到合并完成 |
| `Reconcile` | 保留截点最新的完整快照及其 `failed_regions`，丢弃它已经覆盖的变化，保留截点之后的变化。此时不与活动库或候选库比较 |
| `Files` | 合并保留，切换后重新解析指向这些路径的边 |
| 权重变化 | 立即在活动库上提交并发布新版本 |
| 分词器变化 | 候选库作废，在下一个安全点丢弃，用新分词器从第 1 步重新构建，任务标识不变。恢复为原值时不需要重来。写入切换记录之后到达的，在切换完成后另起一次重建 |

4. 按第 4.3 节合并清单和旧库中的路径，包含本轮未枚举到的失败区域内的旧条目。对需要保留的每条路径，复制旧文本、源码映射、锚点和出链材料，按候选库的 `doc_id` 重建关联，标记 `stale` 并写入覆盖缺口。没有旧材料时只保留已知路径及其 FTS 占位行。分词器变化时用原文本重新建词项，无法可靠转换则中止重建，保留活动库。最后按候选库的完整文档集合重新解析链接。
5. 核验候选库：`PRAGMA integrity_check`，FTS5 的 `integrity-check` 命令，`documents` 与 `fts` 行数一致，外键检查，指向文档的链接都有对应的文档，再抽样检索若干文档。反链只查询 `links` 的索引，该索引与表是否一致由 `integrity_check` 核对。
6. 关闭候选库。每次切换前写入最终版本与当前权重并刷新到磁盘，确认没有日志伴随文件。

构建期间所有查询继续使用活动库。

冻结清单之后内容又变化的文档不阻塞构建：复制旧库中的材料并标记 `stale`，旧库没有该文档时写入只有路径的占位行。完成后 `state` 为 `stale`，由增量更新补上。

分词器变化引起的自动重建遇到其他任务时，每隔 1 s 再登记一次。开始之前分词器已恢复为原值时不重建。登记之后、开始之前收到的完整快照不与活动库比较，留给候选库使用。

切换成功后以新库为准，失败或取消时仍以原活动库为准。有可读库时先保持 `stale`，按以下顺序追平。无可读库则沿用第 5 节的建库失败处理。

1. 从冻结快照与重建期间收到的完整快照中选出截点最新的一份。遍历快照、库内文档、缺口和待处理路径的并集，按第 4.3 节得出每条路径的目标，包括删除、规则排除和无法枚举的区域。
2. 用 `number > through` 的最新变化覆盖对应路径的目标。合并完成前不得因库中内容相同而移除变化。目录级缺口仍取自所选快照。
3. 对最终目标调用一次 [`judge`](#44-路径的完成判定)。只清除本次核对的 `Settled` 项，`MarkOnly` 和 `Apply` 在事务成功且目标未被替换后清除。追平期间的新命令继续按第 4 节处理。
4. 处理资源提示，复核链接与覆盖。没有待处理的变化、对账或重建要求时才发布 `ready`。

例如候选库已有可读的 A，快照 12 记录 A 暂时不可读，变化 13 又恢复为原内容。先用 13 覆盖 12，再比较候选库，A 已满足目标。若先删除 13 再应用 12，就会把已恢复的 A 错标为过期。

### 6.2 切换

```mermaid
sequenceDiagram
  participant W as 写入线程
  participant G as 读闸门
  participant F as 文件
  W->>W: 写入最终版本与当前权重
  W->>F: 切换记录 prepared
  W->>G: 阻止新读者，等待已有读者
  W->>F: 写回 WAL，关闭活动库的全部连接
  W->>F: index.db 改名为备份
  W->>F: 候选库改名为 index.db
  W->>W: 重新打开并核对版本与抽样查询
  W->>F: 切换记录 completed
  W->>W: 发布同版本的 PathTable
  W->>G: 放行读者
  W->>W: 发布 index.updated
  W->>F: 删除备份与切换记录
```

改名前执行 `wal_checkpoint(TRUNCATE)`，并确认 `-wal` 和 `-shm` 已经消失。备份、恢复与删除都连同这些伴随文件一起处理，防止旧日志套用到新库。

最终版本为当时活动库的版本加一。没有活动库时，取本次启动中发布过的最大版本加一，从未发布过则为 1。版本只在写入线程的串行点分配，候选库写入的版本在切换记录变为 `completed` 之前不会对外出现。

等待已有读者最多 10 s。超时则放行读者，保留候选库，5 s 后重试，3 次失败后任务失败。新读者在切换期间短暂等待，不返回错误。任何一步失败都关闭已打开的连接，按[第 6.3 节](#63-启动恢复)的规则恢复，重新打开后再放行。写入 `completed` 时报错、但记录已经落盘的，按切换成功处理。

阅读不使用闸门，切换期间照常返回。检索与阅读共用查询线程，等待闸门的检索占满全部查询线程时，阅读要排到它们之后。只有一次检索持续数秒、同时又有新的检索到达才会出现这种情况。

```json
{
  "phase": "prepared",
  "active_version": 13,
  "candidate": "tmp/index-1765353600000.db",
  "candidate_version": 14,
  "backup": "tmp/index-backup-13.db",
  "updated_at": "2026-12-20T08:00:00.000Z"
}
```

切换记录为 `cache/index.switch.json`，用临时文件加原子替换写入。首次建库没有旧库，省略 `backup`，`active_version` 为 0。`backup` 的名称必须与 `active_version` 相符，否则按无法解析处理，避免按记录改动其他文件。清理时最后删除记录，清理失败留给下一次切换或启动。

### 6.3 启动恢复

| 磁盘证据 | 动作 |
| --- | --- |
| 没有切换记录 | 打开 `index.db`，删除 `tmp/` 中遗留的候选库 |
| `prepared`，备份存在 | 删除现有 `index.db`，把备份改回，删除候选库和记录 |
| `prepared`，备份不存在，`active_version` 大于 0 | 改名尚未开始，保留 `index.db`，删除候选库和记录 |
| `prepared`，`active_version` 为 0 | 尚未发布过任何版本，删除 `index.db` 与候选库，按缺失处理 |
| `completed` | 打开 `index.db`，删除备份和记录 |
| 记录无法解析 | 优先核验 `index.db`，不可用时从版本最高的备份开始尝试，都不可用则按缺失处理 |

只读检查按同一张表找出应使用的库，但不改动文件。

打开后核对 `user_version`、表结构与 `tokenizer`，耗时与库的大小无关。schema 不符或文件已经无法读取时按缺失处理并自动构建。只有分词器不符且旧库仍可查询时，继续提供服务并调度重建。

`quick_check` 会读完整个库，还会对保存的全文重新分词核对，4200 篇、286 MB 的库约需 2 s，因此不放在启动过程中。索引线程启动后先执行一次，期间旧库正常提供检索，关闭时可以中断。发现损坏时按[第 8 节](#8-异常与恢复)处理。

## 7 配置变化

| 键 | 动作 | 版本 |
| --- | --- | --- |
| `index.weights.*` | 活动库上的小事务更新 `weights` | 加一，立即生效 |
| `index.tokenizer` | 自动重建，期间旧库继续服务 | 切换后加一 |
| `index.pinyin` | 不改变索引，只影响警告 | 不变 |
| `index.include_ignored`、`workspace.*` | 等待对账结果，按增量处理 | 每批加一 |
| 抽取规则或 parser 版本变化 | 打开时发现 `extract_key` 不同，使全部行的指纹失效，见[第 4.4 节](#44-路径的完成判定) | 每批加一 |

权重保存在库内，查询使用所在版本的权重，所以同一 `IndexVersion` 的排序始终不变。

## 8 异常与恢复

| 故障 | 行为 |
| --- | --- |
| 增量事务失败 | 回滚，旧版本继续服务。发布 `index.failed`，按 1、5、30 s 重试，之后保持 30 s |
| 磁盘写满 | 同上。重建时删除候选库并使任务失败 |
| 活动库在运行中损坏，由完整性检查或任一次检索发现 | 停止读取，状态转为 `missing` 并登记构建任务，关闭并删除该库，自动构建。索引可以重建，不保留损坏的文件。发现损坏的那次检索返回 `index.unavailable`。新库的版本在原版本上加一，不重复使用 |
| 单篇文档抽取失败 | 记录缺口，其他文档继续 |
| 分词器扩展加载失败 | 没有可用的默认分词器，状态为 `error`，阅读不受影响，不自动改用其他分词器 |
| 重建期间活动库损坏 | 重建任务失败，按活动库损坏处理，另建新库 |
| 索引线程退出 | 状态为 `error`，查询返回 `index.unavailable`，重启后恢复 |
| 检索时没有索引 | 返回 `index.unavailable`，`details.state` 为 `missing` 或 `error`，自动构建继续。`hint` 提示用 `mdctrl open` 完成首次建库 |
| 进程在首次建库完成前退出 | 取消构建并删除候选库，下次启动重新构建 |

后两行影响从未建过索引的工作区。CLI 在命令总时限内等待首次建库，规则由 clients 设计规定；工作区较大、在时限内无法完成时，需要用 `mdctrl open` 保持进程运行直到建库完成。已有索引时，`search` 和 `find` 在启动后立即可用，结果来自上次的版本。能否在命令停留期间追平取决于扫描与更新的耗时，见[第 4.1 节](#41-输入)。

## 9 实现顺序与验证

1. `schema.rs`、`open.rs`、`gate.rs`。`rusqlite` 获批后可用 `trigram` 测试读写流程，实际建库使用 SV-09 确认的 `libsimple`。测试并发打开只读连接时不出现 `SQLITE_BUSY_RECOVERY`。
2. `extract.rs` 与 `writer.rs`，实现首次建库和全文检索。
3. 增量更新与链接重解析。性质测试：对随机的增删改序列，增量结果与全量重建在排除 `doc_id`、`link_id`、时间和版本后逐行相同。
4. `task.rs` 的互斥与取消。
5. `rebuild.rs`、`switch.rs`，在每个文件操作前后注入进程退出，核对恢复表。
6. 配置变化和异常路径。

用例见[测试设计](testing.md#3-用例)中的 `I` 组。
