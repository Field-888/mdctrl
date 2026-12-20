# clients 跨模块接口

> 文档状态：评审中 · 最后复核：2026-12-18

> 本文件列出 clients 方向提供给其他模块的接口，以及从 protocol、core、render 与 server 需要的接口。

**负责人**：silkage15

**相关文档**：[clients 设计入口](README.md) · [transport 与 policy](transport-policy.md) · [TUI 设计](tui.md) · [CLI 设计](cli.md) · [protocol 实现](../../../crates/mdctrl-protocol/implementation.md) · [core Bus](../../../crates/mdctrl-core/bus.md) · [core 错误](../../../crates/mdctrl-core/error.md) · [server 模块](../../../crates/mdctrl-server/modules.md) · [server transport](../../../crates/mdctrl-server/transport.md) · [架构](../../../architecture.md)

## 1 提供的接口

### 1.1 `mdctrl-server::transport` / `policy`

以下为 clients 负责实现的 crate 内公共契约。[#18](https://github.com/Field-888/mdctrl/issues/18)
已确认方案一：`mdctrl-server` crate 根导出 `init_workspace`、`start_embedded`、
`ServerHandle` 与 `EmbeddedClient`（定义在 `transport` 模块）；assembly 提供服务装配、
启动/关闭并注入 Bus 分派与事件订阅；server 侧细节由 #15 最终明确。

| 接口 | 提供方 → 使用方 | 输入 | 输出与错误 |
| --- | --- | --- | --- |
| `init_workspace(InitOptions) -> Result<InitReport, ErrorReport>` | server 入口 → CLI | 根提示与 cwd | 初始化/迁移结果；工作区/IO 错误 |
| `start_embedded(ServerOptions) -> Result<(ServerHandle, EmbeddedClient), ErrorReport>` | `mdctrl-server` 根 → CLI | 根提示、cwd | 持有锁的 server 句柄与 Handshaking 客户端；不等待初扫/索引完成；启动/锁/状态错误 |
| `ServerHandle::shutdown(self) -> Result<(), ErrorReport>` | server → CLI | 无 | 排空、关闭、join、释锁；错误不静默吞掉 |
| `EmbeddedClient::hello(Hello) -> Result<Welcome, ClientError>` | transport → CLI/TUI 适配器 | Hello | Welcome 或协议/会话错误 |
| `EmbeddedClient::request<P: Primitive>(P::Request, RequestMeta) -> Result<RequestId, ClientError>` | transport → CLI/TUI 适配器 | typed 请求与元数据 | 分配 RequestId；不阻塞 |
| `EmbeddedClient::request_wait<P: Primitive>(P::Request, RequestMeta, Duration) -> Result<P::Reply, ClientError>` | transport → CLI | typed 请求、超时 | `Reply<T>` 或断开/超时错误 |
| `EmbeddedClient::poll(Duration) -> Result<Option<ServerMessage>, ClientError>` | transport → CLI/TUI 适配器 | 超时 | Response/Event/Closed 或超时 |
| `EmbeddedClient::{cancel,subscribe,unsubscribe,job_status,job_cancel,close}` | transport → CLI/TUI 适配器 | 控制原语载荷 | 协议回复/错误；关闭释放资源 |
| `PolicyChecker::authorize(&SessionContext, &PrimitiveDescriptor) -> Result<(), PolicyError>` | policy → transport | 会话与描述符 | 允许或 `permission.denied` 原因 |
| `PolicyChecker::visible_descriptors(&SessionContext) -> Vec<&PrimitiveDescriptor>` | policy → transport/诊断 | 会话 | 当前主体可见的原语集合 |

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
| `runtime.subscribe` | 订阅 workspace/index/document/job 事件 | `Subscribe`, `Subscribed` | `protocol.invalid_message`、`permission.denied` |
| `runtime.unsubscribe` | 切换文档/释放 Job 订阅 | `Unsubscribe`, `Unsubscribed` | `runtime.subscription_not_found` |
| `runtime.cancel` | 取消在途 Unary 查询 | `CancelRequest`, `CancelResult` | `runtime.request_not_found`、`runtime.cancelled` |
| `runtime.job.status` | 查询索引 Job 当前状态 | `JobStatusRequest`, `JobInfo` | `runtime.job_not_found` |
| `runtime.job.cancel` | 取消索引 Job | `JobCancelRequest`, `JobInfo` | `runtime.job_not_found` |

`runtime.hello` 的 `Hello` 字段与集合顺序、`Welcome.limits` 以 protocol 实现为准；
MVP1 必需原语见 [interfaces 原语表](#22-服务原语)。

### 2.2 服务原语

| 原语 | access/execution | 请求/响应类型 | MVP1 客户端用途 | 主要错误 |
| --- | --- | --- | --- | --- |
| `workspace.status` | Read/Unary | `WorkspaceStatus` | CLI `status`、TUI 状态栏/扫描覆盖 | `workspace.*`、`permission.denied` |
| `document.list` | Read/Unary | `DocumentListRequest` / `DocumentListReply` | 文件树、目录展开、扫描完整性 | `path.rejected`、`workspace.*` |
| `document.view` | Read/Unary | `DocumentViewRequest` / `View` | TUI 文档阅读、滚动、定位 | `document.not_found`、`document.unreadable`、`document.state_unknown`、`document.version_mismatch`、`path.rejected` |
| `document.metadata` | Read/Unary | 路径请求 / `DocumentMetadata` | TUI 元数据面板 | `document.not_found`、`path.rejected` |
| `document.outline` | Read/Unary | 路径请求 / `DocumentOutline` | 大纲与锚点定位 | `document.not_found`、`path.rejected` |
| `document.links` | Read/Unary | 路径请求 / `DocumentLinks` | 链接列表/解析结果（可选）；`ViewLink` 主路径 | `index.unavailable`、`path.rejected` |
| `document.backlinks` | Read/Unary | 路径请求 / `DocumentBacklinks` | 反链面板 | `index.unavailable`、`path.rejected` |
| `search.query` | Read/Unary | `SearchQueryRequest` / `SearchQueryReply` | TUI 全文检索、CLI `search` | `index.unavailable`、`path.rejected`、`protocol.limit_exceeded` |
| `search.find` | Read/Unary | `SearchFindRequest` / `SearchFindReply` | TUI 文件名查找、CLI `find` | `index.unavailable`、`path.rejected`、`protocol.limit_exceeded` |
| `index.status` | Read/Unary | `IndexStatusRequest` / `IndexStatus` | TUI 索引面板、CLI `status` | `permission.denied`、`internal` |
| `index.update` | Write/Job | `IndexUpdateRequest` / `Accepted { job_id }` | TUI 索引面板更新 | `index.busy`、`index.unavailable`、`index.failed` |
| `index.rebuild` | Write/Job | `IndexRebuildRequest` / `Accepted { job_id }` | TUI 索引面板重建 | `index.busy`、`index.unavailable`、`index.failed` |

请求/响应的精确字段以 [protocol domain 文档](../../../crates/mdctrl-protocol/domain.md) 与
[protocol 实现](../../../crates/mdctrl-protocol/implementation.md#8-服务原语域模块)
为准。`document.*` 的部分只读请求在 protocol 当前以 `DocumentPath` + `PageRequest`
表达；实现时直接使用 protocol 模块导出的请求类型，不在 client 复制 DTO。

### 2.3 事件与 Job 结果

| 事件/类型 | Scope | 客户端使用 |
| --- | --- | --- |
| `document.changed` | `Document(path)` | 当前文档失效、文件树路径刷新、`history.lagged` 警告 |
| `workspace.scan_updated` | `Workspace` | 文件树刷新、扫描覆盖提示 |
| `workspace.config_changed` | `Workspace` | MVP1 刷新状态/提示（不修改本地主题/键位） |
| `index.updated` / `index.failed` | `Workspace` | 刷新搜索/反链/索引状态/View 诊断 |
| `runtime.job.*` | `Job(job_id)` | 索引任务进度与终态 |
| `runtime.resync_required` | 运行时控制事件（载荷列出受影响 scopes） | 按 scope 重新查询当前状态 |
| `runtime.session_closing` | `Session` | 退出/提示服务关闭 |
| `media.ready` / `media.failed` | `Document(path)` | MVP1 只保留占位/降级记录，不调用 `media.read` |
| `IndexJobResult` | Job 终态结果 | TUI 索引面板显示更新/跳过/错误/覆盖；CLI 不在 MVP1 直接暴露 `index` 命令 |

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
| 根发现、锁、初始化/迁移、服务注册与监听就绪 | `mdctrl-server` assembly/workspace | `init_workspace`、`start_embedded` 及 `ServerHandle` | 已确认（[#18](https://github.com/Field-888/mdctrl/issues/18)）；具体接口与生命周期由 #15 明确 |
| Bus 分派句柄：按原语 ID 调用服务处理器、返回 `ErrorReport`/结果 | `mdctrl-server` assembly + core Bus | transport 映射协议请求 | 已确认由 assembly 注入；初扫/索引可与握手并行 |
| BusEvent → transport 事件来源：订阅 `document.changed`、`workspace.scan_updated`、`index.updated`、`index.failed`、`runtime.job.*` 等 | `mdctrl-server` assembly | event projection/订阅投递 | 已确认由 assembly 提供事件订阅能力（#18） |
| 索引 Job 启动/取消/状态与 `IndexJobResult` 执行语义 | `mdctrl-server` index 服务 | `index.update`/`index.rebuild` Job | 由 server index 实现，transport 只管理 Job 表与协议事件 |
| `ErrorReport → ErrorInfo` 投影 | `mdctrl-server` error/assembly 或 `core` 错误映射 | CLI 启动/初始化错误、transport Reply | 已确认由 server 统一投影；CLI 只映射输出/退出码 |
| 文档/搜索/索引协议处理器与服务注册 | `mdctrl-server` services（`document`、`view`、`index`、`model`） | 通过 `PrimitiveRegistry` 与 Bus 对外提供 | 依赖 server 阶段设计 #15 |
| 共享宽度/字素簇规则与测试夹具 | `mdctrl-render`/foundation | TUI 本地 UI 宽度与 View 校验一致 | 与 Field-888 确认 ambiguous-width 策略 |
| 版本/依赖/CI 工具链 | workspace / CI | `cargo fmt/clippy/test/doc` 与文档链接检查 | 依赖已确认 [#17](https://github.com/Field-888/mdctrl/issues/17)

## 4 接口协商与兼容规则

- 新增/修改公共接口、依赖或协议语义前，按 [AGENTS.md](../../../../AGENTS.md) 取得
  人工确认；#17/#18 已确认方案一，server 入口细节以 #15 最终接口为准。
- client 只依赖 protocol 类型与 server 入口，不直接依赖 server 私有模块；TUI 不依赖
  server。
- 事件 topic 与 `ErrorCode` 分属不同命名空间；解耦处理，不把事件名当错误码。
- 枚举 wire 值以 `protocol implementation.md` 的 `snake_case` 为准（[#19](https://github.com/Field-888/mdctrl/issues/19)
  已确认方案一）；Rust 变体与内部类型描述保留 PascalCase，既有 CLI/TUI 文档中的序列化
  示例与字段取值表由单独 PR 修正。
- 任一接口变更需同步本文件、[transport-policy.md](transport-policy.md)、
  [tui.md](tui.md) 或 [cli.md](cli.md)，并补充契约测试。
