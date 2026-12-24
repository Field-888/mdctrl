# clients 跨模块接口

> 文档状态：评审中 · 最后复核：2026-12-23

> 本文件列出 clients 方向提供给其他模块的接口，以及从 protocol、core、render 与 server 需要的接口。

**负责人**：silkage15

**相关文档**：[clients 设计入口](README.md) · [transport 与 policy](transport-policy.md) · [TUI 设计](tui.md) · [CLI 设计](cli.md) · [protocol 实现](../../../crates/mdctrl-protocol/implementation.md) · [core Bus](../../../crates/mdctrl-core/bus.md) · [core 错误](../../../crates/mdctrl-core/error.md) · [server 模块](../../../crates/mdctrl-server/modules.md) · [server transport](../../../crates/mdctrl-server/transport.md) · [架构](../../../architecture.md)

## 1 提供的接口

### 1.1 `mdctrl-server::transport` / `policy`

[#18](https://github.com/Field-888/mdctrl/issues/18) 已确认方案一：`mdctrl-server` crate 根导出 `init_workspace`、`start_embedded`、`ServerHandle` 与 `EmbeddedClient`。其中前三者由 server 实现，定义见 [server 公共入口](../server/assembly.md#2-公共入口)；`EmbeddedClient` 与 policy 由 clients 实现。

| 接口 | 提供方 → 使用方 | 输入 | 输出与错误 |
| --- | --- | --- | --- |
| `EmbeddedClient::hello(Hello) -> Result<Welcome, ClientError>` | transport → CLI | Hello | Welcome 或协议/会话错误，不等待 |
| `EmbeddedClient::request<P: Primitive>(P::Request, RequestMeta) -> Result<RequestId, ClientError>` | transport → CLI/TUI 适配器 | 服务或控制原语的 typed 请求与元数据 | 分配 RequestId 并占用请求槽，取走回复时释放；不阻塞。会话、信封或请求槽检查未通过时返回 `ClientError::Protocol` |
| `EmbeddedClient::request_wait<P: Primitive>(P::Request, RequestMeta, Duration) -> Result<Reply<P::Reply>, ClientError>` | transport → CLI | typed 请求、本地等待超时 | 合法 `Reply<T>`（含 `ok=false` 与 warnings，服务端 `runtime.timeout` 也是 `Ok(reply)`）或本地等待到期、断开、提交被拒的 `ClientError` |
| `EmbeddedClient::poll(Duration) -> Result<Option<ServerMessage>, ClientError>` | transport → CLI/TUI 适配器 | 超时 | Response/Event/Closed 或超时 |
| `EmbeddedClient::{cancel,subscribe,unsubscribe,job_status,job_cancel}` | transport → CLI | 控制原语载荷 | 协议回复/错误，不等待；`job_status`/`job_cancel` 仅本会话手动 Job，自动任务返回 `runtime.job_not_found` |
| `EmbeddedClient::close(self)` | transport → CLI | 无 | 结束会话，取消本会话的请求与手动 Job；不停止 server，不释放锁 |
| `ServerMessage`、`ClientError` | transport → CLI | — | 唯一定义在 `transport`，由 crate 根导出。新增导出，待跨模块确认 |
| `transport::start(ServerCore)`、`TransportHandle::{begin_drain, stop}` | transport → assembly | `ServerCore`、关闭截止时刻 | crate 内接口，见 [server 接口约定](../server/interfaces.md#42-clients) |
| `PolicyChecker::authorize(&SessionContext, &PrimitiveDescriptor) -> Result<(), PolicyError>` | policy → transport | 会话与描述符 | crate 内接口，允许或 `permission.denied` 原因 |
| `PolicyChecker::visible_descriptors(&SessionContext) -> Vec<&PrimitiveDescriptor>` | policy → transport/诊断 | 会话 | crate 内接口，当前主体可见的原语集合 |

### 1.2 `mdctrl-tui`

| 接口 | 提供方 → 使用方 | 输入 | 输出与错误 |
| --- | --- | --- | --- |
| `mdctrl_tui::run(&mut dyn Backend, TuiOptions) -> Result<TuiOutcome, TuiError>` | TUI → CLI | 后端适配器、初始路径/主题/颜色选项 | 正常/服务关闭/终端错误 |
| `mdctrl_tui::run_with_terminal(&mut dyn Backend, &mut dyn TerminalIo, TuiOptions)` | TUI → 测试/嵌入 | 显式终端 IO | 同上，便于无 TTY 测试 |
| `Backend` trait（`send`/`poll`/`cancel`/`close`） | TUI → CLI 适配器 | `UiRequest`、超时 | `RequestId`、`BackendMessage`、`BackendError` |
| `UiRequest` / `BackendMessage` / `UiResponse` / `BackendEvent` | TUI → CLI 适配器 | protocol DTO | 类型化请求/响应/事件；不进入 wire |

完整类型见 [tui.md](tui.md#3-公共入口与-backend-接口)。

### 1.3 `mdctrl-cli`

| 接口 | 提供方 → 使用方 | 输入 | 输出与错误 |
| --- | --- | --- | --- |
| `mdctrl` 可执行文件 | 用户/CI → CLI | 命令与全局选项 | stdout/stderr/退出码 |
| `mdctrl_cli::run(args, &mut CliIo) -> ExitCode` | 测试/二进制入口 → CLI | 参数、输出/错误 writer、cwd/env | ExitCode；便于 `assert_cmd` 与单元测试 |
| CLI JSON 信封 `{schema_version, command, ok, data, error, warnings}` | 脚本/CI → CLI | 各命令 `data` | 字段与退出码契约见 [cli.md](cli.md#3-输出信封与退出码) |
| `CliBackend` | CLI → TUI | `Backend` trait | 将 `UiRequest` 映射到 embedded client 协议调用 |

## 2 MVP1 原语与事件清单

### 2.1 控制原语

| 原语 | 客户端用途 | 关键类型 | 错误/约束 |
| --- | --- | --- | --- |
| `runtime.hello` | 握手、协商、获取会话/限制 | `Hello`, `Welcome`, `Hello`/`Welcome` 集合字段 | `protocol.version_mismatch`、`protocol.unsupported_primitive`、`protocol.unsupported_capability`、`runtime.handshake_required`、`runtime.handshake_timeout` |
| `runtime.subscribe` | 订阅 session/workspace/document/job 事件 | `Subscribe`, `Subscribed` | `protocol.invalid_message`、`permission.denied` |
| `runtime.unsubscribe` | 切换文档/释放 Job 订阅 | `Unsubscribe`, `Unsubscribed` | `runtime.subscription_not_found` |
| `runtime.cancel` | 取消尚未得到回复的请求 | `CancelRequest`, `CancelResult` | `runtime.request_not_found`，含回复已产生但未取走的情形。`runtime.cancelled` 是原请求的回复，不由本原语返回 |
| `runtime.job.status` | 查询本会话手动索引 Job 当前状态 | `JobStatusRequest`, `JobInfo` | 未知 Job 或自动任务 Job 返回 `runtime.job_not_found` |
| `runtime.job.cancel` | 取消本会话手动索引 Job | `JobCancelRequest`, `JobInfo` | 未知 Job 或自动任务 Job 返回 `runtime.job_not_found` |

另有 `runtime.ping`、`runtime.status` 与 `runtime.catalog`，MVP1 的 client 不主动使用。九个控制
原语在完整模式与只读检查模式下都可用，并出现在 `Welcome.primitives` 与 `runtime.catalog` 中。

`runtime.hello` 的 `Hello` 字段与集合顺序、`Welcome.limits` 以 protocol 实现为准；
MVP1 必需原语见 [interfaces 原语表](#22-服务原语)。

### 2.2 服务原语

| 原语 | access/execution | 请求/响应类型 | MVP1 客户端用途 | 主要错误 |
| --- | --- | --- | --- | --- |
| `workspace.status` | Read/Unary | `WorkspaceStatus` | CLI `status`、TUI 状态栏/扫描覆盖 | `internal`。`workspace.*` 错误只在启动时出现 |
| `document.list` | Read/Unary | `DocumentListRequest` / `DocumentListReply` | 文件树、扫描完整性 | `path.rejected`、`protocol.limit_exceeded`、`internal` |
| `document.view` | Read/Unary | `DocumentViewRequest` / `View` | TUI 文档阅读、滚动、定位 | `document.not_found`、`document.unreadable`、`document.state_unknown`、`document.version_mismatch`、`path.rejected`、`protocol.invalid_message`、`runtime.timeout` |
| `document.metadata` | Read/Unary | 路径请求 / `DocumentMetadata` | TUI 元数据面板 | `document.not_found`、`document.unreadable`、`document.state_unknown`、`path.rejected` |
| `document.outline` | Read/Unary | 路径请求 / `DocumentOutline` | 大纲与锚点定位 | `document.not_found`、`document.unreadable`、`document.state_unknown`、`path.rejected`、`runtime.timeout` |
| `document.links` | Read/Unary | 路径请求 / `DocumentLinks` | 链接列表/解析结果（可选）；`ViewLink` 主路径 | `index.unavailable`、`document.not_found`、`path.rejected`、`protocol.limit_exceeded` |
| `document.backlinks` | Read/Unary | 路径请求 / `DocumentBacklinks` | 反链面板 | `index.unavailable`、`document.not_found`、`path.rejected`、`protocol.limit_exceeded` |
| `search.query` | Read/Unary | `SearchQueryRequest` / `SearchQueryReply` | TUI 全文检索、CLI `search` | `index.unavailable`、`path.rejected`、`protocol.limit_exceeded` |
| `search.find` | Read/Unary | `SearchFindRequest` / `SearchFindReply` | TUI 文件名查找、CLI `find` | `index.unavailable`、`path.rejected`、`protocol.limit_exceeded` |
| `index.status` | Read/Unary | `IndexStatusRequest` / `IndexStatus` | TUI 索引面板、CLI `status`；自动/手动任务进度均来自这里 | `internal` |
| `index.update` | Write/Job | `IndexUpdateRequest` / `Accepted { job_id }` | TUI 索引面板更新；仅本会话手动 Job 进入 Job 表 | `index.busy`、`path.rejected`、`index.failed` |
| `index.rebuild` | Write/Job | `IndexRebuildRequest` / `Accepted { job_id }` | TUI 索引面板重建；仅本会话手动 Job 进入 Job 表 | `index.busy`、`index.failed` |

除表中列出的错误外，所有服务原语都可能返回 `permission.denied`、`runtime.timeout`、`runtime.cancelled`、`runtime.overloaded` 与 `internal`。没有索引时 `index.update` 执行首次构建，因此两个 Job 原语不返回 `index.unavailable`。

`document.list`、`search.query` 与 `search.find` 的路径前缀是字符串前缀，类型为 `Option<String>`：`docs` 同时匹配 `docs/a.md` 与 `docs-old/a.md`，`docs/` 只匹配目录 `docs`。client 发送前用 protocol 的 `validate_path_prefix` 校验，不自动补上或去掉末尾的 `/`，规范化规则见 [CLI 命令](cli.md#24-mdctrl-search-query)。

回复中的文本字段保留原文，可能含有终端控制字符。client 在显示前统一替换，JSON 输出不替换，见[不可信文本的显示](tui-rendering.md#44-不可信文本的显示)。`document.list` 的 `scan_updated_at` 与 `workspace.scan_updated` 的 `updated_at` 在同一次 server 运行内可以比较先后，用法见[文件树的加载与刷新](tui-interaction.md#32-加载与刷新)。

显式启用 `index.pinyin` 时，`search.query`、`search.find` 与 `workspace.status` 的成功回复可携带
`index.pinyin_unsupported` 警告（常量由 protocol `domain::index::warnings` 导出）；服务端仍按原文匹配，clients 只按通用 warning 展示，不改变 `ok` 或退出码。

请求/响应的精确字段以 [protocol domain 文档](../../../crates/mdctrl-protocol/domain.md) 与
[protocol 实现](../../../crates/mdctrl-protocol/implementation.md#8-服务原语域模块)
为准。`document.*` 的部分只读请求在 protocol 当前以 `DocumentPath` + `PageRequest`
表达；实现时直接使用 protocol 模块导出的请求类型，不在 client 复制 DTO。

### 2.3 事件与 Job 结果

| 事件/类型 | Scope | 客户端使用 |
| --- | --- | --- |
| `document.changed` | `Document(path)` | 当前文档失效；`history_state=lagged` 时显示滞后提示。只投递已订阅的路径，不用于刷新文件树 |
| `workspace.scan_updated` | `Workspace` | 可见路径集合变化（含数量不变的改名，250 ms 合并）后刷新文件树、分页与扫描覆盖提示 |
| `workspace.config_changed` | `Workspace` | MVP1 刷新状态/提示（不修改本地主题/键位） |
| `index.updated` / `index.failed` | `Workspace` | 刷新搜索/反链/索引状态/View 诊断；自动任务完成也更新 `index.status` |
| `history.changed` | `Workspace` | MVP1 clients 不订阅 |
| `runtime.job.*` | `Job(job_id)` | 仅本会话手动索引任务进度与终态；自动任务只通过 `index.status.task` 展示 |
| `runtime.resync_required` | `Session` | 按载荷列出的 scopes 重新查询当前状态 |
| `runtime.session_closing` | `Session` | 退出/提示服务关闭 |
| `IndexJobResult` | Job 终态结果 | TUI 索引面板显示更新/跳过/错误/覆盖；CLI 不在 MVP1 直接暴露 `index` 命令 |

MVP1 无 `media.*` 事件；`View.media` 固定为空数组，媒体内容由 server 降级为普通
`LineKind::Text` 行与 `Span`，clients 按普通 View 行显示，不依赖媒体描述符或事件。

`RuntimeLimits` 从 `Welcome.limits` 读取：`max_message_bytes`、`max_inflight_requests`、
`max_event_queue`、`max_results`、`max_view_lines`。客户端不硬编码上限，只使用协议公布
值；`protocol.limit_exceeded` 时按 [tui.md](tui.md#8-错误处理与降级) 降级。

## 3 需要的接口与依赖

### 3.1 protocol / core / render

| 提供方 | 需要的内容 | 使用位置 | 约束 |
| --- | --- | --- | --- |
| `mdctrl-protocol` | 基础值：`DocumentPath`、`DocumentVersion`、`Viewport`、`SourcePosition`、`SourceSpan`、`IndexVersion`、`ViewGeneration`、`PageRequest`/`PageInfo`、`ErrorCode`/`ErrorInfo`/`Warning`、`Reply<T>`、`Request`/`Response`/`Event`、`RequestMeta`/`ResponseMeta` | TUI/CLI/transport | 复用类型，不复制字段；JSON wire 枚举按 `snake_case`（见 [#19](https://github.com/Field-888/mdctrl/issues/19)） |
| `mdctrl-protocol` | 域 DTO：document/view/search/index/workspace/runtime 的请求、回复、事件、错误常量；`Primitive`/`JobPrimitive`、`PrimitiveRegistry`、`codec`、`validate` | transport/policy、CLI 适配器、TUI `Backend` 类型 | 不修改 wire 语义；域间流程按 [protocol domain](../../../crates/mdctrl-protocol/domain.md) |
| `mdctrl-core` | `ErrorReport`、`CoreError`、错误码映射；`Bus` 的 dispatch/事件订阅类型 | `mdctrl-server::transport` 投影与分派 | transport 只通过 assembly 使用 Bus，不直接依赖具体服务模块 |
| `mdctrl-render` | 无直接依赖；client 消费 server 投影后的 protocol `View` | TUI 栅格化 | client 不依赖 render 内部类型；宽度/源码映射以 server View 为准 |
| `mdctrl-protocol` | `TerminalProfile`、`ClientInfo`、`Hello`/`Welcome`、`RuntimeLimits`、`EventScope`、事件与 Job DTO | 握手、订阅、Job | 字段与校验规则以 protocol implementation 为准 |

### 3.2 server / foundation 需要提供的接口

| 需要 | 提供方 | 用途 | 状态 |
| --- | --- | --- | --- |
| 根发现、锁、初始化/迁移、服务注册与监听就绪 | `mdctrl-server` assembly/workspace | `init_workspace`、`start_embedded` 及 `ServerHandle` | 已确认（[#18](https://github.com/Field-888/mdctrl/issues/18)）；字段与生命周期见 [server 装配设计](../server/assembly.md) |
| `ServerOptions.mode` 与 `StartupMode` | `mdctrl-server` assembly | `mdctrl status` 的只读检查 | 新增公共类型，待跨模块确认 |
| `ServerCore`：按原语 ID 分派、取消、关闭会话、分配 JobId | `mdctrl-server` dispatch | transport 映射协议请求，回复已投影为 `Reply<Value>` | 内部契约，见 [server 接口约定](../server/interfaces.md#22-transport-与-policy-使用的内部契约) |
| `EventSink` 与 `ServerEvent`：`document.changed`、`workspace.*`、`index.*`、`history.changed` | `mdctrl-server` dispatch | 按订阅过滤并投递；载荷与 scope 已由发布事件的服务编码 | 内部契约。`runtime.job.*` 由 transport 自己产生，不来自该接口 |
| 索引 Job 启动/取消/状态与 `IndexJobResult` 执行语义 | `mdctrl-server` index 服务 | `index.update`/`index.rebuild` 手动 Job 与自动任务 | 由 server index 实现；transport 只管理本会话手动 Job 表与协议事件，自动任务仅经 `index.status` 可见 |
| `ErrorReport → ErrorInfo` 投影 | `mdctrl-server` error/assembly 或 `core` 错误映射 | CLI 启动/初始化错误、transport Reply | 已确认由 server 统一投影；CLI 只映射输出/退出码 |
| `index.pinyin_unsupported` 警告码与触发语义 | `mdctrl-protocol`（`domain::index::warnings`）、`mdctrl-server` | 搜索、查找与状态查询 | 已按 #23 P5 确认；clients 通用展示，不作为错误 |
| 文档/搜索/索引协议处理器与服务注册 | `mdctrl-server` services（`document`、`view`、`index`、`model`） | 通过 `PrimitiveRegistry` 与 Bus 对外提供 | 依赖 server 阶段设计 #15/#22 |
| 共享宽度/字素簇规则与测试夹具 | `mdctrl-render`/foundation | TUI 本地 UI 宽度与 View 校验一致 | 与 Field-888 确认 ambiguous-width 策略 |
| 版本/依赖/CI 工具链 | workspace / CI | `cargo fmt/clippy/test/doc` 与文档链接检查 | 依赖已确认（[#17](https://github.com/Field-888/mdctrl/issues/17)）；`signal-hook 0.3` 已确认接入 `mdctrl-cli`（2026-12-24），见 [CLI 信号处理](cli.md#45-信号处理) |

## 4 接口协商与兼容规则

- 新增/修改公共接口、依赖或协议语义前，按 [AGENTS.md](../../../../AGENTS.md) 取得
  人工确认；#17/#18 已确认方案一，#23 的 clients 项 P1/P2/P5/P7/P9 已确认，结论见第 5 节。
  尚待确认的补充列在 [README](README.md#51-待确认事项)。
- client 只依赖 protocol 类型与 server 入口，不直接依赖 server 私有模块；TUI 不依赖
  server。
- 事件 topic 与 `ErrorCode` 分属不同命名空间；解耦处理，不把事件名当错误码。
- 枚举 wire 值以 `protocol implementation.md` 的 `snake_case` 为准（[#19](https://github.com/Field-888/mdctrl/issues/19)
  已确认方案一）；Rust 变体与内部类型描述保留 PascalCase。
- 任一接口变更需同步本文件、[transport-policy.md](transport-policy.md)、
  [tui.md](tui.md) 或 [cli.md](cli.md)，并补充契约测试。

## 5 跨方向确认结果

clients 方向已确认 [#23](https://github.com/Field-888/mdctrl/issues/23) 中的
P1、P2、P5、P7、P9，结论已写回设计文档：

| 编号 | clients 确认结论 | 设计落点 |
| --- | --- | --- |
| P1 | 同意按依赖表分批引入基础依赖；clients 直接依赖维持 #17 结论，不直接依赖 `libsimple`。`libsimple` 仅在 SV-09 独立验证通过并获人工确认后加入 workspace；MVP1 平台基线为 Ubuntu-24.04 LTS，SV-09 验证以该平台为准，三平台构建不作为 MVP1 门禁；若回退 FTS5 `trigram`/短查询扫描，clients 协议不变。任务 1 继续记录包含嵌入 server 的 CLI release/`cargo bloat` 基线。 | [README](README.md#41-依赖与体积影响) · [tasks](tasks.md#1-实现前提) |
| P2 | 同意 `EmbeddedClient::request_wait` 返回 `Result<Reply<P::Reply>, ClientError>`；合法回复（含 `ok=false`、warnings、服务端 `runtime.timeout`）返回 `Ok(reply)`，本地等待超时或断开返回 `Err(ClientError)`。CLI 保留服务端错误/警告，本地等待超时合成客户端 `ErrorInfo` 并映射退出码 4。 | [transport-policy](transport-policy.md#51-客户端会话-api) · [cli](cli.md#44-错误与资源处理) |
| P5 | 同意显式启用 `index.pinyin` 时由 server 在 `search.query`、`search.find`、`workspace.status` 返回 `index.pinyin_unsupported` 警告（code 由 protocol 导出），仍按原文匹配；CLI/TUI 按通用 warning 展示，不视为错误，不改变退出码。 | [cli](cli.md#32-cli-信封) · [tui](tui.md#8-错误处理与降级) · [transport-policy](transport-policy.md#81-错误边界) |
| P7 | 同意可见路径集合变化即发布 `workspace.scan_updated`（数量不变的改名也触发），250 ms 内合并；TUI 重新读取文件清单，保留仍存在路径的展开/选中状态，分页期间 `scan_updated_at` 变化从第一页重读。 | [tui-interaction](tui-interaction.md#32-加载与刷新) · [tui](tui.md#62-事件处理表) |
| P9 | 同意所有任务共用 JobId 分配器，但只有本会话手动 `index.update`/`index.rebuild` 的 `Accepted` 进入会话 Job 表；自动任务只通过 `index.status` 展示进度，不发送 `runtime.job.*`，查询/取消返回 `runtime.job_not_found`；仅本会话已接受且仍可取消的手动 Job 显示取消入口。 | [transport-policy](transport-policy.md#53-job-表) · [tui-interaction](tui-interaction.md#7-索引更新重建与-job-状态) |

另按 foundation 阶段设计（PR #24）对齐：MVP1 平台基线为 Ubuntu-24.04 LTS；媒体内容
在 server 侧降级为普通 `ViewLine`/`Span`，`View.media = []` 且无媒体事件；MVP1 实际
订阅 scope 为 `Session`、`Workspace`、`Document(path)`、`Job(job_id)`，索引领域事件
使用 `Workspace` scope，`Index`/`Health`/`Agent`/`Plugin` scope 保留但不订阅。
