# 跨模块接口

> 文档状态：评审中 · 最后复核：2026-12-23

> 列出 server 方向提供的接口、需要其他方向提供的接口，以及 crate 内部的关键接口。

**负责人**：ylgd0915

**相关文档**：[server 阶段设计](README.md) · [装配与分派](assembly.md) · [protocol 实现](../../../crates/mdctrl-protocol/implementation.md) · [core 实现](../../../crates/mdctrl-core/implementation.md) · [render 实现](../../../crates/mdctrl-render/implementation.md) · [server 模块划分](../../../crates/mdctrl-server/modules.md)

**目录**

- [1 约定](#1-约定)
- [2 提供给 clients 的接口](#2-提供给-clients-的接口)
- [3 服务原语](#3-服务原语)
- [4 需要其他方向提供的接口](#4-需要其他方向提供的接口)
- [5 crate 内部接口](#5-crate-内部接口)
- [6 服务端决策与协作分工](#6-服务端决策与协作分工)

## 1 约定

“状态”一栏的取值：

| 取值 | 含义 |
| --- | --- |
| 已确认 | Issue 中已有结论，或长期文档已确认 |
| 协议 | 由 `mdctrl-protocol` 定义，本文只说明 server 的行为 |
| 内部 | `pub(crate)` 接口，由使用双方在设计评审中对齐 |

固定枚举的 wire 值使用 `snake_case`，Rust 变体使用 PascalCase，依据 [#19](https://github.com/Field-888/mdctrl/issues/19)。文中的 DTO 名称都指 protocol 类型，server 不另外定义。

## 2 提供给 clients 的接口

### 2.1 CLI 使用的公共入口

| 接口与用途 | 输入 | 输出与错误 | 前置条件与生命周期 | 状态 |
| --- | --- | --- | --- | --- |
| `init_workspace`：创建或补全工作区 | `InitOptions` | `InitReport`；`workspace.*`、`path.rejected` | 会话前调用，返回时已释放锁 | 已确认（[#18](https://github.com/Field-888/mdctrl/issues/18)），字段见[公共入口](assembly.md#2-公共入口) |
| `start_embedded`：启动服务 | `ServerOptions` | `ServerHandle` 与处于 Handshaking 的 `EmbeddedClient`；`workspace.*` | 不等待初扫与索引。`Full` 按[状态表](workspace.md#32-启动时的状态判断)补全，`Inspect` 要求工作区已初始化 | 已确认，同上 |
| `StartupMode`：选择完整启动或只读检查 | `ServerOptions.mode` | — | `Inspect` 不建库、不补全、不补记，见[只读检查模式](assembly.md#33-只读检查模式) | 新增公共类型，待跨模块确认 |
| `ServerHandle::shutdown`：关闭服务 | 无 | 线程全部退出时锁已释放，清理失败仍返回 `internal`；线程超时返回 `internal`，锁保留到进程退出，见[超时与异常](assembly.md#82-超时与异常) | 按值消费句柄，`Drop` 执行同一流程且不会重复执行 | 已确认，同上 |
| `EmbeddedClient`：会话客户端 | 由 transport 定义 | 由 transport 定义 | 关闭它只结束会话，不停止 server，不释放锁 | 已确认由 transport 实现、crate 根导出 |
| `ServerMessage`、`ClientError`：client 收到的消息与本地错误 | 由 transport 定义 | — | `EmbeddedClient` 的公共方法使用它们，必须能在 crate 外命名 | 新增导出，待跨模块确认 |
| `report_to_error_info`：错误投影 | `ErrorReport` | `ErrorInfo` | 按值接收报告，无状态 | server 负责投影已确认。签名沿用 clients 草案，公共 API 定稿前由双方确认 |

上表列出的入口与类型是 `mdctrl-server` 在 MVP1 的全部公共 API，其余类型保持 `pub(crate)`。使用方只有 `mdctrl-cli`，`mdctrl-tui` 仍然只依赖 protocol。

### 2.2 transport 与 policy 使用的内部契约

全部定义在 `dispatch` 模块，签名见[装配设计](assembly.md#54-servercore)。

| 接口与用途 | 使用方 | 行为约束 | 状态 |
| --- | --- | --- | --- |
| `ServerCore::dispatch`：执行服务原语 | transport | 不阻塞。返回 `Ok` 后恰好回调一次 `ReplySink`。队列满返回 `Overloaded`，对应 `runtime.overloaded` | 内部 |
| `ServerCore::cancel`：取消请求 | transport | 尽力而为，最终结果仍经 `ReplySink` 返回 | 内部 |
| `ServerCore::close_session`：会话结束 | transport | 取消该会话的等待请求与 Job | 内部 |
| `ServerCore::attach_events`：接入事件 | transport | 启动时调用一次。`EventSink::publish` 不得阻塞或回调 `ServerCore` | 内部 |
| `ServerCore::catalog`：原语目录 | transport、policy | 启动后不变。包含 9 个控制原语与本次启动可用的服务原语，`Full` 为 12 个，`Inspect` 为 2 个。transport 用它填写 `Welcome.primitives` | 内部 |
| `ServerCore::workspace_info`、`limits` | transport | 填写 `Welcome` | 内部 |
| `ServerCore::next_job_id` | transport | JobId 由同一来源分配，自动索引任务不会与会话 Job 重号 | 内部 |
| `JobTicket`、`JobSink`：Job 进度与终态 | transport | 见下文 | 内部 |

Job 的分工：transport 持有 `JobRecord` 和 `runtime.job.*` 事件，index 持有执行、互斥、取消与结果。

```rust
pub(crate) struct JobTicket {
    pub job_id: JobId,
    pub cancel: CancelToken,
    pub sink: Arc<dyn JobSink>,
}

pub(crate) trait JobSink: Send + Sync {
    fn running(&self);
    fn progress(&self, progress: JobProgress);
    fn finish(&self, outcome: JobOutcome);
}

pub(crate) enum JobOutcome {
    Succeeded(Value),
    Failed(ErrorInfo),
    Cancelled,
}
```

1. transport 调用 `ServerCore::next_job_id` 取得 JobId，登记暂存记录，再调用 `dispatch`。自动任务使用同一个 `IdSource`，不登记会话 Job。
2. index 接受任务时回复 `Accepted`，拒绝时回复 `index.busy` 或其他错误。transport 收到拒绝后删除暂存记录，不发布 Job 事件。
3. 执行可能在回复送达前就开始，所以 `JobSink` 的调用可能早于 `Accepted`。transport 先把它们记在暂存记录里，`Accepted` 发出后再发布事件。
4. `finish` 恰好调用一次。取消请求只设置 `CancelToken`，终态以 `finish` 为准。

### 2.3 控制原语

下列原语由 transport 直接处理，不经过 `ServerCore::dispatch` 和 Bus：`runtime.hello`、`runtime.ping`、`runtime.status`、`runtime.catalog`、`runtime.subscribe`、`runtime.unsubscribe`、`runtime.cancel`、`runtime.job.status`、`runtime.job.cancel`。policy 在分派服务原语之前授权。路径越界和符号链接检查属于业务校验，由 server 执行。

## 3 服务原语

### 3.1 查询与命令

| 原语 | 请求 → 回复 | 读取的数据 | 等待 | 主要错误 | 设计 |
| --- | --- | --- | --- | --- | --- |
| `workspace.status` | 空 → `WorkspaceStatus` | 已发布清单、扫描摘要、配置摘要 | 否 | `internal` | [workspace](workspace.md#8-已发布清单与状态) |
| `document.list` | `DocumentListRequest` → `DocumentListReply` | 已发布清单 | 否 | `path.rejected`、`protocol.limit_exceeded`、`internal` | [文档查询](document-model.md#7-查询) |
| `document.metadata` | 路径 → `DocumentMetadata` | 已发布观察 | 初扫未到达该路径时等待 | `document.*`、`path.rejected` | 同上 |
| `document.outline` | 路径 → `DocumentOutline` | 已发布版本的模型 | 等待路径稳定 | 同上，另有 `runtime.timeout` | 同上 |
| `document.view` | `DocumentViewRequest` → `View` | 已发布版本的模型与布局 | 等待路径稳定 | 同上，另有 `document.version_mismatch`、`protocol.invalid_message` | [视图](view.md) |
| `document.links` | 路径与分页 → `DocumentLinks` | 索引快照 | 否 | `index.unavailable`、`document.not_found`、`protocol.limit_exceeded` | [链接图](search-links.md#5-链接图) |
| `document.backlinks` | 路径与分页 → `DocumentBacklinks` | 索引快照 | 否 | 同上 | 同上 |
| `search.query` | `SearchQueryRequest` → `SearchQueryReply` | 索引快照 | 否 | `index.unavailable`、`path.rejected`、`protocol.limit_exceeded` | [全文检索](search-links.md#3-全文检索) |
| `search.find` | `SearchFindRequest` → `SearchFindReply` | 索引快照的路径集合 | 否 | 同上 | [文件名查找](search-links.md#4-文件名查找) |
| `index.status` | 空 → `IndexStatus` | 索引线程发布的状态 | 否 | `internal` | [任务与状态](index.md#5-任务与状态) |
| `index.update` | `IndexUpdateRequest` → `Accepted` | — | Job | `index.busy`、`path.rejected`、`index.failed` | 同上 |
| `index.rebuild` | 空 → `Accepted` | — | Job | `index.busy`、`index.failed` | [重建与切换](index.md#6-重建与切换) |

`index.update` 在没有索引库时执行全量构建，因此两个 Job 原语都不返回 `index.unavailable`。

分页统一按以下规则处理：`limit` 大于 1000 返回 `protocol.limit_exceeded`，`limit` 为 0 返回空页并给出 `truncated`。`path` 与 `prefix` 按字节前缀匹配，空串视为省略。末尾的 `/` 有意义：`docs/` 只匹配该目录，`docs` 还会匹配 `docs-old/a.md` 和 `docs.md`。server 不替 client 补上或去掉它。前缀最多允许末尾有一个 `/`，其余部分按 `DocumentPath` 规则校验，不合法时返回 `path.rejected`。

除表中列出的错误外，所有原语都可能返回 `permission.denied`、`runtime.timeout`、`runtime.cancelled` 与 `internal`，表中的 `runtime.timeout` 只标出会等待路径稳定的原语。

### 3.2 事件

| topic | scope | 发布时机 | MVP1 的补充说明 |
| --- | --- | --- | --- |
| `document.changed` | `document(path)` | 新观察发布后 | 本次启动中首次出现、且内容与历史记录一致的文档不发布，见[发布规则](document-model.md#43-是否发布-documentchanged) |
| `workspace.scan_updated` | `workspace` | 扫描完成、状态或覆盖变化、清单成员变化 | 从首次变化起最多合并 250 ms，文档数不变的改名也触发（P7） |
| `workspace.config_changed` | `workspace` | 配置热加载生效后 | `sections` 只列出有变化的分区 |
| `index.updated` | `workspace` | 索引批次提交、重建切换完成、权重变化、对账后变为 `ready` | 最后一种情况版本可以不变 |
| `index.failed` | `workspace` | 构建、更新或重建失败 | 自动任务没有会话 Job，`job_id` 填 server 分配的标识 |
| `history.changed` | `workspace` | 新节点或 change 提交 | clients 在 MVP1 不使用 |

文件树依赖 `workspace.scan_updated` 刷新，而 `document.changed` 只投递给订阅了该路径的 client。监听发现新文件或确认删除时，清单成员已经变化，因此也要发布前者，否则文件树不会更新。

### 3.3 警告

| `Warning.code` | 出现在 | 含义 |
| --- | --- | --- |
| `history.lagged` | `workspace.status` | 有观察尚未写入历史库 |
| `index.pinyin_unsupported` | `search.query`、`search.find`、`workspace.status` | 显式开启 `index.pinyin` 时仍按原文匹配，警告不改变成功状态和退出码（P5） |

配置中的未知键和疑似凭据通过 `WorkspaceStatus.config_summary.warnings` 返回。

### 3.4 目录、授权与处理器的一致性

| 检查 | 时机 | 结果 |
| --- | --- | --- |
| 服务原语的描述符、路由、Bus 注册三方一致 | 启动时 | 不一致则启动失败。控制原语不参与，见[原语目录](assembly.md#64-原语目录与路由) |
| 描述符 `policy` 与授权结果一致 | 契约测试 | MVP1 的描述符都只允许 User。12 个服务原语对 User 全部允许，对其他主体全部返回 `permission.denied` |
| `Execution::Job` 的原语都带 `JobTicket` | 分派时 | 缺失返回 `internal` |
| 描述符声明的事件都有发布点 | 契约测试 | 按 3.2 节逐项触发 |

## 4 需要其他方向提供的接口

### 4.1 foundation

| 需要的内容 | 提供方 | server 的用法 | 缺少时的处理 | 状态 |
| --- | --- | --- | --- | --- |
| 基础值、域 DTO、描述符、`codec`、`Validate` | protocol | 全部原语 | 先做不依赖协议类型的根发现、锁与状态机，对应 [#14](https://github.com/Field-888/mdctrl/issues/14) | 长期设计已确认，阶段设计在 [#24](https://github.com/Field-888/mdctrl/pull/24) 评审 |
| `validate_path_prefix` 与 `Option<String>` 前缀字段 | protocol | `document.list`、`search.*` 的前缀校验 | 用同等规则的内部函数代替 | 待跨模块确认（[#24](https://github.com/Field-888/mdctrl/pull/24)） |
| 控制字符替换：layout 输出不含终端控制字符，协议的其他文本字段保留原文 | render、protocol | View 直接投影，其余字段不改写，由 client 显示时处理 | 用固定片段验证投影 | 待跨模块确认（[#24](https://github.com/Field-888/mdctrl/pull/24)） |
| `link_target_text`、`SourceMap` | render | 物化链接目标与锚点 | 用固定模型验证目标解析 | 阶段设计在 #24 评审 |
| `Timestamp::{from_unix_millis, unix_millis}` | protocol | 观察时间、事件、数据库列 | 用固定时间夹具开发，持久化接入前对齐转换接口 | 已确认（P6） |
| `Workspace::classify`、`validate_document_path`、`assemble_config` | core | 启动、路径、配置 | 无法开始 | 已确认 |
| `Document::{from_observation, observe, summary, check_exact_version}` | core | 已发布清单 | 无法开始 | 已确认 |
| `TagSet::classify`、`DocumentLifecycle::normalize`、`DocumentLink::classify` | core | 元数据与链接 | 无法开始 | 已确认 |
| `History::new()` 与 `Default` | core | 构造空聚合后重放已存的 change | 可先建表，重放依赖构造入口 | 已确认（P3） |
| `Bus` 与注册契约 | core | 只对命令与查询检查服务前缀，允许跨服务订阅 | 用测试服务验证注册和分派 | 已确认（P4） |
| `parse`、`build_doc_model`、`layout`、`render_view` | render | 模型、布局、View | 无法开始 | 已确认 |
| `DocModelKey`、`DocLayoutKey` | render | 模型按内容指纹、parser 版本、解析选项版本复用，布局键另含宽度 | 用固定模型验证状态机 | 已确认（P8） |
| `DocModel`、`DocLayout`、`SourceMap` 满足 `Send + Sync` | render | 跨线程共享 `Arc` | 必须满足，用编译期断言检查 | 已确认（[#24](https://github.com/Field-888/mdctrl/pull/24)） |
| 宽度与断行规则 | render | 按相同规则维护 server 的定位测试夹具 | 使用固定宽度与语料 | 已确认（[#24](https://github.com/Field-888/mdctrl/pull/24)） |
| `media` 占位 | server 内 media | 只使用类型转发构造不可显示的 `MediaMetrics`，不调用运行时媒体服务，见[媒体处理](view.md#6-媒体与诊断) | — | 与 #24 的媒体边界一致 |

### 4.2 clients

| 需要的内容 | 用法 | 约束 | 状态 |
| --- | --- | --- | --- |
| `transport::start` | `start_embedded` 最后一步 | 接上 `EventSink`，返回处于 Handshaking 的 client | 内部 |
| `TransportHandle::{begin_drain, stop}` | 关闭流程 | 只由 `ServerHandle` 持有和调用，不提供释放锁的途径 | 内部 |
| policy 授权 | 在 `dispatch` 之前完成 | server 核心不重复判断 principal | 已确认 |
| 请求截止时间 | `DispatchContext.deadline` | transport 只计算一次，不自行计时，见[装配设计](assembly.md#54-servercore) | 内部 |
| `EmbeddedClient::request_wait<P>` | CLI 获取完整响应 | `Result<Reply<P::Reply>, ClientError>`，保留业务错误和警告 | 已确认（P2） |
| 会话 Job 登记与取消 | 将 `index.status` 与本会话的 `Accepted` 记录比对 | 仅本会话已接受且仍可取消的 Job 显示取消入口 | 已确认（P9） |

transport 向 assembly 提供的内部签名为：

```rust
pub(crate) fn start(core: ServerCore) -> Result<(TransportHandle, EmbeddedClient), ErrorReport>;

impl TransportHandle {
    /// Stops accepting requests and queues `runtime.session_closing`. Idempotent.
    pub(crate) fn begin_drain(&self);
    /// Closes the channel and joins transport threads, if any, before `deadline`.
    pub(crate) fn stop(self, deadline: Instant) -> Result<(), ErrorReport>;
}
```

`start` 失败时由 transport 回收自己的资源，再由装配中的 `ServerHandle` 在丢弃时回收其余部分。`stop` 之后 client 端只会得到 `Disconnected`。

涉及时间的四种上限互不替代：

| 时限 | 计时方 | 数值 | 到期结果 |
| --- | --- | --- | --- |
| 服务端请求超时 | server 分派线程 | `timeout_ms`，默认 30 s，上限 300 s | `Ok(reply)`，错误码 `runtime.timeout` |
| client 本地等待 | `EmbeddedClient::request_wait` | 由调用方给出，应大于服务端超时 | `Err(ClientError::Timeout)` |
| CLI 检索与查找总时限 | CLI | 30 s。首次成功后核对最多 2 s，受总时限约束。请求按当前阶段剩余时间换算前两项 | 首次成功前退出码 4，核对超时保留已有结果并提示，退出码 0 |
| 关闭上限 | `ServerHandle::shutdown` | 30 s，单独计算 | `internal`，有线程未退出，锁保留到进程退出 |

两种请求超时由 P2 的返回值区分。服务端返回 `runtime.timeout` 时保留完整的 `Ok(reply)`，调用方可读取 `error()` 和 `warnings()`。本地等待到期或通道断开且未收到合法回复时，返回 `Err(ClientError)`。CLI 保留服务端的错误与警告。尚未取得成功结果且本地等待超时时，CLI 将 `ClientError::Timeout` 映射为 `runtime.timeout`，设置 `retryable=true` 和 `details.origin="client_wait"`，退出码为 4。警告不改变退出码。

## 5 crate 内部接口

| 接口 | 提供方 → 使用方 | 用途 | 线程 | 设计 |
| --- | --- | --- | --- | --- |
| `WorkspaceHandle::snapshot` | workspace → document、view、index | 已发布清单、覆盖与配置的不可变快照 | 分派线程创建，`Arc` 可传给任意线程 | [清单](workspace.md#8-已发布清单与状态) |
| `WorkspaceHandle::resolve`、`read` | workspace → assembly、index | 路径边界校验与受控读取 | io | [路径与读取](workspace.md#7-路径与受控读取) |
| `Fs` | workspace → 测试 | 文件系统替身 | 任意 | 同上 |
| `PathSlots` | model → assembly | 每路径的当前目标与解析槽 | 分派线程 | [状态机](document-model.md#4-发布时序) |
| `ModelCache` | model → document、view、index | DocModel 与 DocLayout 缓存 | 任意 | [缓存](document-model.md#6-缓存与限制) |
| `ModelRequester` | assembly → index | 索引线程请求指定指纹的模型 | 索引线程阻塞等待 | [索引输入](index.md#4-增量更新) |
| `ViewAssembler::assemble` | view → document | 生成 protocol `View` | query | [视图](view.md#2-调用流程) |
| `HistoryHandle::observe` | history → assembly | 提交观察，结果经消息返回 | 分派线程发送 | [历史](history.md#4-观察事务) |
| `IndexHandle::{read, try_read, status, submit}` | index → document、view、search 服务 | 读快照、状态、任务提交 | 任意 | [索引](index.md#3-连接与读快照) |
| `Clock`、`IdSource` | util → 全部 | 可替换的时间与标识 | 任意 | 测试注入固定值 |

P6 使用有符号 `i64` 表示自 Unix 纪元起的毫秒数。`Timestamp::from_unix_millis` 校验时间范围，`unix_millis` 返回精确毫秒值。有效范围为 `0001-01-01T00:00:00.000Z` 至 `9999-12-31T23:59:59.999Z`。越界返回 `ValidationError::Invalid`，非法文本也必须拒绝。协议仍传输带 `Z` 后缀、精确到毫秒的 RFC 3339 字符串。`Clock` 只提供当前时间，server 不再另写一套解析和格式化规则。

长期设计中 `ViewAssembler` 接收 `&IndexReader` 与 `&HealthFindings`。MVP1 改为可选的读取上下文，没有索引或健康检查时也能生成 View，见[链接与锚点](view.md#5-链接与锚点)。

## 6 服务端决策与协作分工

三方已在 [#23](https://github.com/Field-888/mdctrl/issues/23) 确认 P1～P9 的设计，分别见 [foundation #24](https://github.com/Field-888/mdctrl/pull/24)、[server #22](https://github.com/Field-888/mdctrl/pull/22) 和 [clients #20](https://github.com/Field-888/mdctrl/pull/20)。实施时，新增依赖、协议或公共 API 变更仍按 [AGENTS.md](../../../../AGENTS.md) 取得人工确认。

| 编号 | server 采用的方案 | 协作与实施边界 | 验证 |
| --- | --- | --- | --- |
| P1 | 按[依赖选型](README.md#6-依赖选型与引入顺序)分批引入。MVP1 以 Ubuntu 24.04 LTS 为唯一验收平台，在独立工程验证 `libsimple` | 团队按用途确认依赖。仅在 SV-09 验证通过且依赖获批后将 `libsimple` 加入 workspace | SV-09 验证报告 |
| P2 | `request_wait` 返回 `Result<Reply<P::Reply>, ClientError>` | clients 负责 transport 与 CLI。收到合法回复一律返回 `Ok(reply)`，包括 `ok=false`。未取得合法回复时才返回 `Err` | E-12 |
| P3 | 空聚合由 `History::default()` 构造，`History::new()` 调用它 | foundation 提供两个等价入口。server 通过 [observe 重放](history.md#43-恢复聚合)恢复历史 | H-03、H-15 |
| P4 | 前缀约束命令与查询，事件允许不同服务订阅同一 topic | server [直接订阅事件](assembly.md#62-事件订阅与转交)，core 对同一服务重复订阅同一 topic 返回 `DuplicateEvent` | A-04、A-05 |
| P5 | 显式启用拼音时返回 `index.pinyin_unsupported`，仍按原文匹配 | foundation 在 protocol 的 `domain::index::warnings` 导出警告码。clients 按通用警告显示 | S-18、E-12 |
| P6 | UTC 毫秒与 `Timestamp` 的转换统一放在 protocol | foundation 提供双向转换，core 与 server 共用。保留既有 wire 格式 | A-16 |
| P7 | 清单成员变化即触发 [workspace.scan_updated](workspace.md#8-已发布清单与状态)，250 ms 内合并 | server 发送最新摘要，clients 刷新文件树。改名后文档数不变也通知，沿用现有载荷 | W-23 |
| P8 | [模型缓存键](document-model.md#61-缓存)去掉修订号，版本与路径随请求投影 | render 提供 `DocModelKey`，`DocLayoutKey` 另含宽度。server 按当前路径解析相对链接 | D-22 |
| P9 | 自动任务与手动任务共用 JobId 分配器，只有手动任务进入会话 Job 表 | server 提供[任务状态](index.md#52-任务的来源与互斥)，clients 按本会话的 `Accepted` 记录决定取消入口。无需新增协议字段 | I-22、E-13 |

[开发任务](tasks.md#5-外部前置条件)列出各项依赖影响的工作。用例编号对应[测试与验收](testing.md#3-用例)。
