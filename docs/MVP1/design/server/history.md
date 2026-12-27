# 基础历史

> 文档状态：评审中 · 最后复核：2026-12-23

> 说明 MVP1 如何在 `history.db` 中保存文档观察，以及写入失败后的滞后与补记。

**负责人**：ylgd0915

**相关文档**：[server 阶段设计](README.md) · [文档发布时序](document-model.md#4-发布时序) · [长期历史设计](../../../crates/mdctrl-server/history.md) · [core 历史模型](../../../crates/mdctrl-core/history.md)

**目录**

- [1 范围与源码](#1-范围与源码)
- [2 表结构](#2-表结构)
- [3 打开与损坏处理](#3-打开与损坏处理)
- [4 观察事务](#4-观察事务)
- [5 滞后与补记](#5-滞后与补记)
- [6 重启与覆盖限制](#6-重启与覆盖限制)
- [7 后续迁移](#7-后续迁移)
- [8 实现顺序与验证](#8-实现顺序与验证)

## 1 范围与源码

MVP1 保存每篇文档的首次发现、最近观察、最近变化、内容指纹、删除与恢复，并把变化记录为 Observation 节点和 change。历史只写入，不提供查询原语，也不包含 Git、写入意图、溯源、身份关联和撤销。保留策略只清理被放弃或归档的节点，MVP1 不产生这两类节点，因此不执行清理。

```text
src/history/
  mod.rs        HistoryHandle、HistoryInput、HistoryAck
  service.rs    history 服务：三个内部命令与 history.changed
  schema.rs     建表语句与枚举文本
  open.rs       打开、检查、隔离与新建
  queue.rs      分派线程到历史线程的队列
  worker.rs     历史线程：批次、观察时间与重试
  writer.rs     事务与提交核验
  replay.rs     从 change 重放出 History 聚合
  lag.rs        补记队列
  ids.rs        节点与 change 标识
```

变化判定全部由 core 的 `History::observe` 完成，SQL 只保存它的结果，server 不另写一套转换规则。

## 2 表结构

只建当前需要的表。列名与[长期表结构](../../../crates/mdctrl-server/history.md#表与约束)一致，枚举列的取值范围一次写全，以后扩展时只需新增表和可空列，不必重建现有表。

```sql
CREATE TABLE history_meta (
  key   TEXT PRIMARY KEY NOT NULL,
  value TEXT NOT NULL
) STRICT, WITHOUT ROWID;

CREATE TABLE paths (
  seq              INTEGER PRIMARY KEY,
  path             TEXT NOT NULL UNIQUE,
  first_seen_at    INTEGER NOT NULL,
  last_observed_at INTEGER NOT NULL,
  last_changed_at  INTEGER NOT NULL,
  current_state    TEXT NOT NULL
    CHECK (current_state IN ('Present', 'Unreadable', 'Deleted', 'Unknown')),
  current_node     INTEGER REFERENCES nodes(seq),
  fingerprint      TEXT,
  revision         INTEGER,
  launch_seq       INTEGER
) STRICT;

CREATE TABLE nodes (
  seq            INTEGER PRIMARY KEY AUTOINCREMENT,
  id             TEXT NOT NULL UNIQUE,
  path           TEXT NOT NULL REFERENCES paths(path),
  role           TEXT NOT NULL CHECK (role IN ('Observation', 'Commit')),
  kind           TEXT CHECK (kind IN
    ('Created', 'Modified', 'Deleted', 'Unreadable', 'Restored', 'Merged')),
  state          TEXT CHECK (state IN ('Present', 'Unreadable', 'Deleted')),
  fingerprint    TEXT,
  revision       INTEGER,
  launch_seq     INTEGER,
  started_at     INTEGER NOT NULL,
  ended_at       INTEGER,
  last_change_at INTEGER NOT NULL,
  change_count   INTEGER NOT NULL CHECK (change_count > 0),
  status         TEXT NOT NULL DEFAULT 'Active'
    CHECK (status IN ('Active', 'Absorbed', 'Abandoned', 'Archived'))
) STRICT;
CREATE INDEX nodes_by_path ON nodes(path, status, started_at);

CREATE TABLE node_parents (
  child  INTEGER NOT NULL REFERENCES nodes(seq) ON DELETE CASCADE,
  parent INTEGER NOT NULL REFERENCES nodes(seq) ON DELETE RESTRICT,
  ord    INTEGER NOT NULL,
  PRIMARY KEY (child, parent)
) STRICT, WITHOUT ROWID;
CREATE INDEX node_parents_by_parent ON node_parents(parent);

CREATE TABLE changes (
  seq         INTEGER PRIMARY KEY AUTOINCREMENT,
  id          TEXT NOT NULL UNIQUE,
  node        INTEGER NOT NULL REFERENCES nodes(seq) ON DELETE CASCADE,
  path        TEXT NOT NULL REFERENCES paths(path),
  kind        TEXT NOT NULL CHECK (kind IN
    ('Created', 'Modified', 'Deleted', 'Unreadable', 'Restored', 'Merged')),
  observed_at INTEGER NOT NULL,
  fingerprint TEXT,
  revision    INTEGER,
  launch_seq  INTEGER,
  size        INTEGER,
  source      TEXT NOT NULL CHECK (source IN
    ('InitialScan', 'Reconcile', 'Watch', 'ServerWrite', 'Git'))
) STRICT;
CREATE INDEX changes_by_path ON changes(path, observed_at DESC, seq DESC);
CREATE INDEX changes_by_node ON changes(node);

CREATE TABLE applied_inputs (
  input_key  TEXT PRIMARY KEY NOT NULL,
  kind       TEXT NOT NULL,
  applied_at INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
```

| 约定 | 内容 |
| --- | --- |
| 时间 | SQLite `INTEGER` 保存有符号 UTC 毫秒。写入调用 `Timestamp::unix_millis`，重放调用 `Timestamp::from_unix_millis`。越界返回转换错误，不截断或替换为当前时间，见 [P6](interfaces.md#6-服务端决策与协作分工) |
| 版本 | `paths` 中的三列是最后可读版本。跨重启只比较 `fingerprint`，`revision` 只在同一 `launch_seq` 内有意义 |
| `history_meta` | `workspace_id`、`id_era`、`launch_seq`、`restored_from` |
| 标识 | 节点为 `hn{era}-{seq}`，change 为 `hc{era}-{seq}`，`era` 是毫秒时间加 8 位随机十六进制，新建库时生成。对外是不透明字符串 |
| 连接 | 一个写连接，`foreign_keys = ON`，`synchronous = FULL`。默认 WAL，网络文件系统和 WSL 挂载盘使用 DELETE。这类位置没有可靠的共享内存，而文件可能还是在本地盘上留下的 WAL 模式，因此第一次读取之前先设 `locking_mode = EXCLUSIVE`，转为 DELETE 后恢复 `NORMAL` |
| schema 版本 | `PRAGMA user_version = 1`，与 `meta.toml` 的 `schema_version` 相同 |

没有建立长期设计中的 `last_node`、`open_series`、`absorbed_by` 和 Git 相关列。前两列可以由现有数据推出，其余在对应功能加入时新增。

## 3 打开与损坏处理

```rust
pub(crate) enum HistoryDatabase {
    Ready { connection: Connection, binding: LaunchBinding, known: Vec<KnownPath> },
    /// No usable database for now. The reason is in the log.
    Unavailable,
}

/// Obtained once per process run and database, kept across reconnects.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct LaunchBinding {
    pub id_era: String,
    pub launch_seq: i64,
}

pub(crate) struct KnownPath {
    pub path: DocumentPath,
    pub state: DocumentState,
    /// Last readable content. `None` if it was never readable.
    pub fingerprint: Option<DocumentFingerprint>,
}
```

1. 按文件名处理上次中断的安装：删除 `history.db.prep-*`。存在唯一的 `history.db.ready-*` 时先检查它，再继续安装。
2. 打开 `history.db`，执行 `PRAGMA quick_check`，核对 `user_version`、各表的列与 `workspace_id`。
3. 按[启动序号的绑定规则](#31-启动序号与重连)取得 `launch_seq`，读取 `known` 列表。

| 情况 | 处理 |
| --- | --- |
| 文件不存在 | 新建。先在 `history.db.prep-{T}` 中建表并写入新的 `id_era`，检查后改名为 `history.db.ready-{T}`，再改名为 `history.db` |
| `quick_check` 失败、不是数据库、缺少表或列、元数据无效 | 连同 `-wal`、`-shm`、`-journal` 改名为 `history.db.corrupt-{T}`，再按上一行新建，`restored_from` 记为 `new`。日志以 `error` 级别记录历史缺失 |
| `user_version` 大于 1，或 `workspace_id` 不符 | `workspace.state_invalid`，启动失败，文件保持原样 |
| 存在多个 `ready` 文件 | 同上，不猜测使用哪一个 |
| 权限不足、磁盘满，无法打开也无法新建 | `Unavailable`，启动继续，全部观察进入补记队列 |

`quick_check` 不检查文本是否为有效的 UTF-8。`paths` 中无法读取的行不进入 `known`，记入错误日志；某篇文档的行无法读取时，只有该路径停止写入，见[第 4.3 节](#43-恢复聚合)。

运行中发现库内数据损坏时，历史线程记下该库的 `id_era`。重新打开时只隔离 `id_era` 相同的库，因此新库安装后若打开失败，下次重试不会把它也隔离。

MVP1 没有旧 schema，所以没有备份可供恢复。文件名与长期恢复顺序一致，以后加入备份时可以直接沿用。旧历史始终保留在 `corrupt` 文件中，不自动删除。

### 3.1 启动序号与重连

`launch_seq` 表示进程的一次运行，不表示打开数据库的次数。历史线程在内存中保存 `Option<LaunchBinding>`，进程启动时为空。每次打开数据库后按下表处理：

| 情形 | 判断 | 处理 |
| --- | --- | --- |
| 本次运行首次打开成功 | 内存中没有绑定 | 在一个事务内把 `launch_seq` 加一，并删除 `applied_inputs` 的全部旧行。提交成功后保存绑定。进程启动时若是 `Unavailable`，初扫没有用到已知路径，此时还要置 `reconcile_required` |
| 本次运行内重新连接 | 已有绑定，且库中 `id_era` 相同 | 沿用原 `launch_seq`，不递增，不删除 `applied_inputs` |
| 本次运行内换成了新库 | 已有绑定，但 `id_era` 不同（原库损坏后被隔离并新建） | 按首次打开重新取得绑定，并置 `reconcile_required`，由全量对账补上其他路径的当前状态 |

工作区锁保证旧进程已经退出，它留在内存中的待补观察也已消失，不会再有人用旧键重试，所以进程启动时可以安全地清除旧键。重新连接时则相反，刚才那次结果不明的提交正要靠这些键来核验，不能清除。

取得绑定的事务也可能提交结果不明。此时内存中还没有绑定，重新打开后再加一次即可，序号中间出现空缺不影响任何判断。

启动时数据库不可用并不妨碍接收观察：观察先取得内存中的序号，见[第 4.1 节](#41-输入与结果)，数据库恢复并取得绑定后再映射为持久键。

## 4 观察事务

### 4.1 输入与结果

```rust
/// Assigned once when the observation is accepted. Never reused or changed
/// during the process run, whether or not a database is available.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) struct InputSeq(u64);

pub(crate) struct HistoryInput {
    pub seq: InputSeq,
    pub path: DocumentPath,
    pub state: DocumentState,
    pub version: Option<DocumentVersion>,
    pub size: Option<ByteSize>,
    pub observed_at: Timestamp,
    pub source: ObservationSource,
}

pub(crate) struct HistoryAck {
    pub seq: InputSeq,
    pub path: DocumentPath,
    pub result: HistoryResult,
}

pub(crate) enum HistoryResult {
    /// Recorded. `None` when it repeats what was known.
    Committed(Option<Recorded>),
    Lagged,
    /// Never recorded, because of a defect that concerns this document only.
    Refused,
}

/// What `history.changed` and the first publication of a document need.
pub(crate) struct Recorded {
    pub kind: HistoryNodeKind,
    pub node_id: HistoryNodeId,
    pub is_new_node: bool,
    pub observed_at: Timestamp,
}
```

`HistoryInput` 来自已通过复核的 `DocumentObservation`，去掉元数据后入队。`Refused` 用于无法重放的路径和违反约束的输入，文档保持 `lagged`。

分派线程与历史线程共用一个由互斥锁保护的队列 `HistoryQueue`，不使用有界通道，因此分派线程从不等待空位，关闭时也不会因队列已满而阻塞。队列保存以下内容：

| 内容 | 来源 | 规则 |
| --- | --- | --- |
| 观察 | 发布流水线 | 按到达顺序取出，每次最多 64 条。与[补记队列](#5-滞后与补记)使用相同的 4096 条上限和溢出规则，未接受的观察立即得到 `Lagged` |
| 最近观察时间 | 重复读取和成功查看 | 按路径合并，不产生 change。观察全部取出后才交给线程，避免旧观察覆盖较新的时间 |
| 重试请求 | `history.replay_lagged` | 合并为一次尝试 |
| 对账轮次结束 | 分派线程提交完本轮观察 | 排在它之前的观察全部取出后才交给线程 |
| 停止标记 | 丢弃 `HistoryHandle` | 写完已接受的内容后结束线程 |

`series` 策略在启动线程时取自配置。配置重载后，新策略在队列中已有的观察全部取出后生效，见 [workspace 第 4.2 节](workspace.md#42-热加载)。

`InputSeq` 由分派线程在提交观察时从 1 递增分配，与数据库是否可用无关。写入时计算持久键 `input_key = "{launch_seq}-{n}"`，其中 `launch_seq` 来自当前绑定，`n` 是 `InputSeq`。同一次运行、同一个库中两者都不变，所以同一条观察无论重试多少次、重连多少次，得到的键都相同，不需要另外保存映射表。

### 4.2 写入流程

写入线程收到第一条 `Observe` 后，最多再等 20 ms 或收集到 64 条，合并成一个事务。初扫期间可以显著减少刷盘次数，平时单次保存只增加很短的延迟。

```mermaid
flowchart TB
  R["取一批输入"] --> V{"含待核验的输入？"}
  V -->|"否"| B["BEGIN IMMEDIATE"]
  V -->|"是"| Q["查询整批 input_key"]
  Q -->|"已落盘"| O
  Q -->|"未落盘"| B
  B --> K{"input_key 已存在？"}
  K -->|"是"| A["沿用已有结果"]
  K -->|"否"| S{"与 paths 行状态和指纹都相同？"}
  S -->|"是"| T["只更新 last_observed_at"]
  S -->|"否"| L["取得该路径的 History，执行 observe"]
  L --> W["写 nodes、node_parents、changes、paths"]
  T --> P["写 applied_inputs"]
  W --> P
  P --> C["COMMIT"]
  C -->|"成功"| O["返回 Committed，发布 history.changed"]
  C -->|"明确失败"| X["回滚，丢弃内存聚合，以待写进入补记"]
  C -->|"结果不明"| Y["丢弃内存聚合，以待核验进入补记"]
```

一次事务包含一条观察涉及的全部行，不会出现有节点而没有 change 的中间状态。`history.changed` 在提交后发布，`reason` 为 `node` 或 `change`，只更新观察时间时不发布。

`applied_inputs` 用来处理“提交报错但实际已落盘”的情况，每条观察处于以下状态之一：

| 状态 | 含义 | 下一步 |
| --- | --- | --- |
| 待写 | 还没有参与过 `COMMIT` | 正常写入 |
| 待核验 | `COMMIT` 返回错误或连接在提交时断开，结果不明 | 必须先查 `input_key`，不得直接重写 |
| 已确认 | `COMMIT` 成功，或核验时查到了 `input_key` | 返回 `Committed`，从补记队列移除 |

核验在新的读事务中进行，查询整批的键。一批在同一个事务里提交，所以要么全部存在，要么全部不存在：全部存在时按已提交处理，从库中读取结果并发布 `history.changed`；全部不存在时使用原来的键重写整批；只存在一部分说明库内数据不合规则，按损坏处理。连接本身已不可用时先重新打开，再核验。

`applied_inputs.kind` 保存该观察产生的 change 类型，没有产生 change 时为 `None`，所属路径已停止写入时为 `Refused`。核验据此从库中取回原来的结果。`Refused` 也必须写入键，否则同一批的其他观察落盘后，核验会误以为只落盘了一部分。

本次运行写入的键不在运行期间清理，只在下一次进程启动时随 `launch_seq` 递增一并删除。每条观察只占一行短文本，长时间运行也不会明显增大数据库。

### 4.3 恢复聚合

`History` 的字段私有，core 没有从存储装载的接口。server 为每条路径单独持有一个 `History`，需要时用 `observe` 按顺序重放该路径的 change：

```rust
pub(crate) fn rebuild(rows: &[StoredChange], head: &StoredPath) -> Result<History, RebuildError>;
```

1. 先调用 `History::new()` 建立空聚合，再按 `seq` 升序读取该路径的 change 与所属节点。
2. 每条 change 还原为观察。标识来源返回库中已有的节点和 change 标识。
3. 与上一条属于同一节点时，使用不受限的 `SeriesPolicy`，保证追加。属于新节点时使用 `max_changes = 0`，保证新建。
4. 逐条核对返回的节点标识、change 标识和是否新建。不一致说明库内数据不合规则，该路径停止写入并记录错误，其他路径不受影响。
5. `current_state` 为 `Unknown` 时，最后补一次 `Unknown` 观察。

按 [P3](interfaces.md#6-服务端决策与协作分工)，core 的 `History::new()` 调用 `Self::default()`，两者都产生没有路径、节点和 change 的空聚合。server 只用 `observe` 重放，无需单独的反序列化接口。

状态和指纹都没变的观察不需要装载聚合，初扫多数文档都走这条路径。装载结果按 LRU 保留 256 条路径。事务失败时丢弃涉及的聚合，下次从库中重放，避免内存比磁盘超前。

### 4.4 典型结果

| 输入 | 节点与 change |
| --- | --- |
| 首次发现 | 新 `Created` 节点，1 条 change |
| 指纹改变，仍在 series 边界内 | 向当前 `Modified` 节点追加 1 条 change |
| 指纹改变，超出空闲、跨度或数量上限 | 新 `Modified` 节点 |
| 同一指纹重复观察 | 无新增，更新最近观察时间 |
| 已发布的 A → B → A | 两条 `Modified` change。只与当前状态比较，不在全库查找相同指纹 |
| 变为不可读或确认删除 | 对应节点 1 个，重复时不追加 |
| 恢复可读，内容相同 | `Restored` 节点，1 条 change |
| `Unknown` | 只改 `current_state`，保留节点、版本和指纹 |

重启后 series 是否继续，由 core 根据最后一条 change 的时间判断，与是否重启无关。

## 5 滞后与补记

```rust
/// Bounded queue of observations.
pub(super) struct Waiting {
    entries: VecDeque<HistoryInput>,     // hard limit: 4096
    /// Observations at the front whose transaction may have taken effect.
    uncertain: usize,
    omitted: Omitted,
    /// An observation was refused. The later ones are as well, until the queue is empty.
    is_full: bool,
}

pub(super) struct Omitted {
    pub merged: u64,                     // replaced by a later observation
    pub deferred: u64,                   // left to reconciliation
}
```

每条观察都经过这个队列。数据库正常时，观察入队后随即写入，队列回到空，因此正常写入与补记走同一段代码。`reconcile_required`、失败次数和当前对账轮次由历史线程 `Worker` 保存。

完整启动时，分派线程根据打开结果设置第一次重试。只要历史库为 `Unavailable`、补记队列非空或 `reconcile_required` 已置位，任一条件成立就需要恢复。历史线程在每次处理后把下次重试时间或停止重试的决定通知分派线程。每次最多保留一个定时器和一个待处理的 `ReplayLagged`。已有对账轮次等待 `ReconcileDone` 时不重复发起对账，写入失败则结束该轮、保留标记并退避。只读检查模式不安排重试。

| 步骤 | 规则 |
| --- | --- |
| 进入 | 启动时库不可用就进入 `Lagged` 并安排重试，不等待第一条观察。事务因磁盘满、I/O 错误、只读或数据库不可用而失败时，按原顺序逐条入队，返回 `Lagged`。后续观察按到达顺序处理，容量不足时应用下述溢出规则 |
| 重试 | 由分派线程的定时器发送 `ReplayLagged`。数据库处于 `Unavailable` 时先重新打开或新建。间隔依次为 1、2、5、10、30 s，之后保持 30 s。收到新观察时也可以提前尝试，但两次尝试至少间隔 1 s |
| 补记 | 队首有待核验的批次时先核验。随后按批次提交，使用原来的 `seq`、`observed_at`、版本和来源，持久键因此不变。失败则停止，剩余顺序不变，已核验的结论不回退 |
| 溢出 | 4096 条为硬上限。加入下一条会超限时，按路径只保留最新输入，保留项之间的先后顺序不变。待核验的输入不参与合并，否则无法判断它是否已经落盘。若仍超限，保留原队列，置 `reconcile_required = true`，本条及其后的观察交由全量对账恢复，累计并记录合并与未入队数量 |
| 对账 | 有对账标记时先按序补完队列，再按[第 5.1 节](#51-恢复后的对账)做全量对账。写入失败时保留标记并退避重试 |
| 完成 | 数据库已可用、队列清空、没有未结束的对账轮次、对账产生的观察全部提交且没有新的对账标记时恢复为 `synced`，逐路径更新清单中的 `HistoryState`，按提交结果发布 `history.changed` |

补记不产生新的 `DocumentVersion`，也不发布 `document.changed`，因为文档在当时已经发布过。滞后期间阅读、清单和索引不受影响，`workspace.status` 携带 `history.lagged` 警告。

失败后的处理取决于原因：磁盘满、忙或被锁时保留连接；其他错误关闭连接，下次尝试时重新打开；库内数据损坏或核验发现一批只落盘一部分时，下次尝试先隔离原库再新建。提交阶段的任何错误都按结果不明处理。

历史线程 panic 后队列关闭，此后的观察立即得到 `Lagged`，直到下次启动。

约束冲突属于程序缺陷而不是暂时故障。整批失败且原因为约束冲突时，逐条重试以隔离出错的输入，该输入记入错误日志后放弃，不阻塞其他路径。

`Touch` 在内存中按路径合并，随下一个事务写出，没有其他写入时每 5 s 写一次。它只影响最近观察时间，丢失不影响变化记录，所以不进入补记队列。

### 5.1 恢复后的对账

补记队列只包含本次运行观察到的变化。进程关闭期间删除的文档从未进入清单，不会产生观察，只有把历史库的已知路径与清单比较才能发现。下列三种情况都置 `reconcile_required`，使用同一流程：

| 触发 | 只靠补记会遗漏的内容 |
| --- | --- |
| 进程启动时历史库为 `Unavailable`，之后首次取得绑定 | 关闭期间删除的文档 |
| 运行中换成新库 | 没有待补观察的其他路径 |
| 补记队列溢出 | 未入队的观察 |

```rust
/// Sent with the answers in `history.report`. Every notice replaces the timer and ends the round
/// before it.
pub(crate) enum HistoryNotice {
    RetryAt(Instant),
    /// Sent after the backlog is replayed.
    ReconcileNeeded { round: u64, known: Vec<KnownPath> },
    Synced,
    /// The history thread has ended because of a defect.
    Failed,
}
```

`UnresolvedPaths` 是发布流水线中的路径集合，保存历史中有记录、本次运行还没有结论的路径。路径形成观察或被排除后移出。

1. 历史线程取得绑定后按序补完队列（空队列直接继续），在一个读事务中取得全部已知路径，清除标记，以 `ReconcileNeeded` 交给分派线程。
2. 有扫描正在进行时（包括初扫），分派线程保留这份列表，完成后再继续。
3. 分派线程逐个处理“清单路径 ∪ 已知路径”，每次最多 256 个，中间照常处理其他消息。重新提交而未得到结果的观察达到 1024 条时暂停，避免对账自身使队列溢出。每条路径只计最新的一条，因为被较新观察合并掉的输入不会有结果：

| 路径的情况 | 处理 |
| --- | --- |
| 有观察正在提交 | 跳过，它的最新状态已经在历史队列中 |
| 在清单中，状态与指纹同已知值相同 | 无需写入 |
| 在清单中且状态不是 `Unknown`，状态、指纹有差异或历史库没有该路径 | 重新提交当前已发布的观察，保留原来的 `observed_at`，来源为 `Reconcile` |
| 在清单中，状态为 `Unknown` | 不写入，等所在区域恢复。最后可读的指纹与已知值相同时标为 `synced`，否则保持 `lagged`，但不再触发警告 |
| 不在清单中，已知状态为 `Deleted` | 无需写入 |
| 不在清单中，文件存在但被规则排除 | 不写历史 |
| 不在清单中，所在区域枚举失败 | 放入 `UnresolvedPaths`，该区域枚举成功后再判断 |
| 不在清单中，所在区域枚举成功 | 执行[缺失确认](workspace.md#53-差分)。确认后形成 `Deleted` 观察，`observed_at` 为确认时间；文件其实存在时按新路径读取 |

后三行由一次普通扫描完成：先把不在清单中、已知状态不是 `Deleted` 的路径都放入 `UnresolvedPaths`，比较结束后扫描一次工作区，扫描会对其中所在区域可读的路径执行缺失确认。没有这类路径时不扫描。

4. 分派线程在提交完本轮观察、上述扫描结束后发送 `ReconcileDone { round }`。历史线程忽略已失效轮次的完成通知。当前轮次写完排在它之前的全部输入，且标记没有被再次置位，才恢复为 `synced`；否则从第 1 步再做一轮。

同一条变化不会重复记录：重新提交的观察与库中状态和指纹相同时只更新观察时间；已确认的删除在清单中保留为 `Deleted`，下一轮不再确认；提交结果不明的输入沿用原来的键核验。`UnresolvedPaths` 不阻止恢复为 `synced`，因为没有证据表明这些文档发生了变化。它不落盘，重启后由历史库重新得出。

## 6 重启与覆盖限制

关闭时先尝试补记一次，再写出 `Touch` 并关闭连接。仍然失败时，日志记录未写入的数量。

补记队列与 `InputSeq` 只在内存中，进程退出后丢失，包括其中待核验的输入。新进程不需要知道它们是否落盘：库中的最后状态就是依据，与磁盘内容比较即可，不会重复记录。下次启动时，初扫把每篇文档的当前内容与库中最后状态比较：

- 内容相同，只更新观察时间；
- 内容不同，记录一次 change，`observed_at` 是本次观察的时间，来源为 `InitialScan`；
- 已经不存在，确认后记录 `Deleted`。

启动时历史库不可用的，这项比较推迟到恢复之后，由[第 5.1 节](#51-恢复后的对账)完成。

因此下列信息无法恢复，实现和界面都不应暗示可以：

- server 未运行期间的中间版本和准确保存时间；
- 两次读取之间、没有被读到的短暂内容；
- 滞后期间被合并、超出队列容量或随进程丢失的中间观察；
- server 运行中 `.mdctrl/history/` 被外部删除后写入的变化。使用 WAL 时 SQLite 在 Linux 上仍能写入已脱离目录的文件，不报告错误，因此不会标记滞后；使用 `DELETE` 日志模式时写入失败，按滞后处理。

文件修改时间和 Git 时间都不用来补造变化。系统时钟回拨时，保留实际记录的时间，顺序以 `seq` 为准。

## 7 后续迁移

| 以后的功能 | 需要的改动 |
| --- | --- |
| 历史查询 | 增加只读连接，无需改表 |
| 写入与溯源 | 新增 `write_ops`、`provenance`、`write_archives`，`changes` 增加可空列 `provenance` |
| Git | 新增 `path_refs`、`git_refs`，`nodes` 增加可空的锚点列与 `absorbed_by` |
| 身份关联 | 新增 `identity_links` |

[长期设计](../../../crates/mdctrl-server/history.md)中的 `launch_seq` 含义、键格式和“启动时清理旧键”都保持不变。本文补充的只是它没有写明的部分：重新连接不算启动，数据库不可用时先用内存序号。

这些改动都提升 `user_version` 和工作区 schema，在持锁后、开放服务前执行。迁移前用 SQLite 在线备份生成副本，失败时恢复。MVP1 只实现版本检查，不实现迁移框架。

## 8 实现顺序与验证

1. `schema.rs`、`open.rs`、`ids.rs`，覆盖新建、重开、损坏隔离和每个改名步骤后的中断。
2. `replay.rs`。核心测试是性质测试：对随机观察序列，“连续执行”与“每步都从库中重放后再执行”的最终行完全一致。
3. `writer.rs` 的批次、去重键与事务。
4. `lag.rs`，在开始事务、写入、提交三处注入失败，检查顺序、去重和恢复，再验证三种触发条件下的全量对账。
5. 接入发布流水线，验证历史拒写时阅读与索引不受影响。

用例见[测试设计](testing.md#3-用例)中的 `H` 组。
