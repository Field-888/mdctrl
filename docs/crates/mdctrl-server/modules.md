# 模块划分与内部接口

> 文档状态：已确认 · 最后复核：2026-12-10

本篇定义 `mdctrl-server` crate 内部的模块、每个模块持有的状态、向 core Bus 注册的处理器，以及模块之间允许的直接调用。这里的接口都是 crate 内部接口（`pub(crate)`），不属于公共 API，可以随实现调整，调整时同步修改本篇。crate 对外的启动入口不在本篇范围。[core Bus](../mdctrl-core/bus.md) · [模块与状态所有权](README.md#模块与状态所有权)

## 模块目录

```text
crates/mdctrl-server/src/
  lib.rs          crate 根，只做 mod 声明与对外入口的再导出
  assembly/       组合根：启动顺序、注册、关闭、后台任务登记
  transport/      握手、会话、请求/幂等/Job 表、订阅与事件队列、endpoint
  policy/         principal、能力与权限校验，原语目录
  workspace/      根发现、锁、配置、扫描、监听、路径校验、文件读写、server.json
  model/          读取防抖、解析调度、DocModel/DocLayout 缓存
  document/       document.* 查询、元数据与大纲投影
  view/           RenderView → protocol View 装配
  history/        history.db 连接与写入者线程、观察事务、history.* 查询
  write/          提案、WriteGate、写入意图、撤销缓存、write.* 原语
  index/          index.db、索引写入者、重建与切换、search.* 与链接图查询
  health/         health.check 与 health.updated
  git/            Git 出站采集
  media/          媒体生成、产物缓存、关注计数、media.read
  agent/          Agent 工作流与 provider 调用
  mcp/            MCP host
  plugin/         插件宿主
  logging/        日志线程、轮转、脱敏
  util/           时钟、ID 生成、原子文件替换等无状态工具
```

| 模块 | 负责人 | 设计文档 |
| --- | --- | --- |
| transport、policy | silkage15 | [传输与会话](transport.md) |
| plugin | silkage15 | [插件宿主](plugin.md) |
| media | field | [媒体](media.md) |
| 其余模块 | ylgd0915 | 各自对应的设计文档 |

## 模块之间的两种交互

| 交互 | 用途 | 规则 |
| --- | --- | --- |
| core Bus | 协议服务原语、跨模块的后续动作、状态变化通知 | 改变其他模块持有的状态只能发 BusCommand。BusEvent 只做通知，订阅者把后续工作排入自己的队列，由 server 在本轮分派结束后调度，不在处理器内部再分派命令。 |
| crate 内句柄 | 只读快照、共享缓存、在一个命令内部必须同步完成的步骤 | 句柄由 assembly 在构造时注入，只给需要它的模块。句柄只暴露本篇列出的方法；模块的其他类型保持模块私有。 |

`runtime.*` 控制原语由 transport 直接处理，不经过 Bus。其余协议原语由 transport 解码、policy 校验后映射为同名的 BusCommand 或 BusQuery；内部命令使用下文列出的独立标识，不出现在原语目录中。[Bus 标识](../mdctrl-core/bus.md#2-内部消息模型)

模块依赖保持单向：

```mermaid
flowchart TB
  assembly --> transport & policy & agent & mcp & plugin
  transport --> policy
  agent & mcp & plugin --> policy
  view --> model & media & index & health
  document --> workspace & model & index & view
  write --> workspace & history
  index --> workspace & model
  health --> index & workspace & history
  media --> workspace & model
  model --> workspace
  history --> workspace
  git --> workspace
```

图中箭头表示“持有对方的句柄”。agent、mcp、plugin 访问工作区一律经 policy 再进入 Bus，不持有领域模块的句柄。logging 与 util 被所有模块使用，图中省略。

## 各模块的 Bus 注册

### 协议原语

| 模块 | BusQuery | BusCommand |
| --- | --- | --- |
| workspace | `workspace.status`、`workspace.config.get` | `workspace.config.set` |
| document | `document.list`、`document.metadata`、`document.outline`、`document.view`、`document.links`、`document.backlinks` | — |
| index | `index.status`、`search.query`、`search.find` | `index.update`、`index.rebuild`（Job） |
| history | `history.summary`、`history.tree`、`history.node`、`history.changes`、`history.provenance` | — |
| health | `health.check` | — |
| write | `write.get`、`write.list` | `write.propose`、`write.approve`、`write.reject`、`write.withdraw`、`write.undo` |
| media | `media.read` | — |
| agent | `agent.get` | `agent.run`（Job） |
| plugin | `plugin.list`、`plugin.doctor` | `plugin.install`、`plugin.remove`、`plugin.enable`、`plugin.disable`；动态注册 `plugin.<id>.*` |

`document.view` 是查询，成功查看后需要记录的历史观察由 document 在查询返回后提交 `history.observe_view`，保持查询处理器只读。

### 内部命令

| CommandId | 处理模块 | 发起方 | 作用 |
| --- | --- | --- | --- |
| `workspace.reconcile` | workspace | 监听溢出、git 分支切换、定时对账 | 以磁盘为准重新枚举并发布差异 |
| `history.observe` | history | workspace | 提交一次 External／Initial 观察 |
| `history.observe_view` | history | document | 记录最近查看 |
| `history.replay_lagged` | history | history 自身定时器 | 历史库恢复可写后补记滞后观察 |
| `history.ingest_git` | history | git | 写入 Git 锚点与 Commit 封装节点 |
| `index.enqueue` | index | index 自身订阅 | 把路径并入脏队列（订阅者不能直接改队列以外的状态） |
| `write.expire` | write | write 自身定时器 | 把到期的 Pending 提案转为 Expired |
| `media.retain`、`media.release` | media | view、transport | 增减产物的关注计数 |

### BusEvent

| EventTopic | 发布模块 | 订阅模块 | 协议事件 |
| --- | --- | --- | --- |
| `workspace.config_changed` | workspace | model、index、health、media、git、agent、plugin | `workspace.config_changed` |
| `workspace.scan_updated` | workspace | index、health | `workspace.scan_updated` |
| `document.changed` | workspace | model、index、media、write（撤销可用性） | `document.changed` |
| `history.changed` | history | — | `history.changed` |
| `index.updated`、`index.failed` | index | health、document | 同名 |
| `health.updated` | health | — | `health.updated` |
| `proposal.changed` | write | — | `proposal.changed` |
| `media.ready`、`media.failed` | media | — | 同名 |
| `agent.progress` | agent | — | `agent.progress` |
| `plugin.status` | plugin | — | `plugin.status` |
| `session.closed` | transport | write、media、agent | 无（内部） |

transport 为每个对外事件额外注册一个投影订阅者，把 BusEvent 转为协议 Event 后按订阅 scope 放入各会话队列。`session.closed` 不投影。

## crate 内句柄

以下签名用 Rust 伪代码表达语义，错误类型统一为模块错误，经 `ErrorReport` 投影。

### workspace

```text
WorkspaceHandle {
  snapshot() -> Arc<WorkspaceSnapshot>          // 清单、覆盖、配置、每路径当前版本
  resolve(&DocumentPath) -> Result<ResolvedPath> // 词法 + 文件系统校验，含文件身份
  read(&ResolvedPath) -> Result<SourceBytes>     // 原始字节 + 指纹，受 8 MiB 限制
  file_ops() -> &FileOps                         // 只注入给 write
}

FileOps {
  prepare_temp(&ResolvedPath, bytes) -> Result<TempFile>
  verify_target(&ResolvedPath, expected: Option<Fingerprint>) -> Result<TargetCheck>
  place(TempFile, PlaceMode) -> PlaceOutcome     // Replace | CreateNew，结果含不确定证据
  reread(&ResolvedPath) -> Result<SourceBytes>
}
```

`WorkspaceSnapshot` 不可变，查询在同一份快照上完成。`FileOps` 不做权限判断，调用方必须已持有该路径的 WriteGate。

### model

```text
ModelCache {
  request(&ResolvedPath, &SourceBytes, Priority) -> ModelTicket   // 登记解析目标；Interactive | Background
  get(&DocModelKey) -> Option<Arc<DocModel>>
  layout(&DocModelKey, width) -> Result<Arc<DocLayout>>
}

ModelTicket {
  wait(deadline) -> Result<Arc<DocModel>>   // 超时不取消解析
}
```

持有 `Arc<DocModel>` 即保持条目不被淘汰。[解析调度与限制](workspace.md#解析调度与限制)

### history

```text
HistoryStore {
  reader() -> HistoryReader                       // 只读连接，给查询与 health
  with_tx<R>(FnOnce(&mut StoreTx) -> Result<R>) -> Result<R>   // 在写入者线程上执行
  state() -> HistoryState                         // Synced | Lagged
}

StoreTx {
  history() -> HistoryTables                      // nodes、changes、provenance 等
  write_tables() -> WriteTables                   // write_ops、write_archives
}
```

history.db 只有一个写入者线程，所有写事务经 `with_tx` 进入该线程。`write_tables()` 只对注入了 `WriteTablesKey` 的调用方可用，assembly 只把它交给 write；这样写入意图的结算与观察、change、溯源可以在同一事务里提交。[history.db 表结构](history.md#historydb-表结构)

### index

```text
IndexHandle {
  reader() -> IndexReader     // 绑定一个已发布版本的读快照
  status() -> IndexStatus
}

IndexReader {
  version() -> IndexVersion
  links(&DocumentPath) / backlinks(&DocumentPath)
  query(&SearchQuery, PageRequest) / find(&FindQuery, PageRequest)
  coverage() -> IndexCoverage
}
```

一次请求只取一次 `reader()`，结果中的行、排序权重、覆盖与 `IndexVersion` 来自同一快照。[配置变化与版本](index.md#配置变化与版本)

### media 与 view

```text
MediaHandle {
  describe(&MediaNode, &DocModelKey, MediaMetrics) -> MediaDescriptor   // 不阻塞，缺产物时排队生成
}

ViewAssembler {
  assemble(&DocModelKey, &DocLayout, Viewport, &IndexReader, &HealthFindings) -> Result<View>
}
```

### 只给 assembly 的句柄

`Registrar`、后台任务登记 `TaskSet` 与关闭信号只由 assembly 持有。plugin 的动态注册通过 assembly 交给它的受限注册句柄完成，只能注册 `plugin.<id>.*` 命名空间。

## 测试替身

`util` 定义 `Clock` 与 `IdSource` 两个 trait，workspace 的文件操作通过 `Fs` trait 访问磁盘。单元测试注入固定时钟、确定性 ID 和内存文件系统；集成测试使用真实文件系统与临时目录。其他模块的测试通过构造真实的 `WorkspaceHandle`、`HistoryStore`（临时目录中的 history.db）完成，不为它们再定义 mock trait。

## 实现验证

- 用一个测试扫描各模块源码中的 `use crate::...`，确认没有出现依赖图以外的方向。
- 在事件处理器内调用 Bus 分派时测试应失败（debug 构建下断言），保证后续动作都经过调度。
- 对每个协议原语，原语目录、policy 能力表与 Bus 注册三处一致；缺少任何一处时启动失败。
