# 传输、会话与策略设计

> 文档状态：评审中 · 最后复核：2026-12-23

> MVP1 的 embedded server 与 client 通过进程内 typed channel 通信；transport 负责握手、会话、请求与事件，policy 负责原语与能力边界。

**负责人**：silkage15

**相关文档**：[clients 设计入口](README.md) · [跨模块接口](interfaces.md) · [server 传输与会话](../../../crates/mdctrl-server/transport.md) · [protocol 运行时](../../../crates/mdctrl-protocol/runtime.md) · [protocol 实现](../../../crates/mdctrl-protocol/implementation.md) · [server 模块划分](../../../crates/mdctrl-server/modules.md) · [架构](../../../architecture.md#8-协议边界)

## 1 范围与边界

MVP1 只交付 embedded 形态：server 与 client 同进程，通过标准库线程与有界 channel
交换协议消息，不包含 daemon、本地 IPC、`mdctrl serve` 与多客户端连接。

职责划分：

| 模块 | 负责 | 不负责 |
| --- | --- | --- |
| `mdctrl-server::transport` | 进程内通道、握手与会话、请求表、取消/超时、Job 表、订阅与事件队列、错误投影、关闭排空 | 文档解析、索引、历史、业务规则、权限规则内容 |
| `mdctrl-server::policy` | principal、原语描述符可见性、能力与 policy 校验、`permission.denied` 判定 | 身份认证、工作区权限配置读取、路径规范化 |
| `mdctrl-server::assembly` | 构造 Bus、workspace、index、model 等服务；向 transport 提供分派与事件来源；启动/关闭顺序与锁 | 协议会话细节 |
| `mdctrl-cli::client` | 启动/持有 embedded server，构造 `ClientSession`，完成握手，向 TUI 注入 `Backend` 适配器 | 协议状态机实现、原语业务语义 |

MVP1 不实现 `runtime.catalog` / `runtime.status` 的完整 CLI 展示，但 transport 仍按
协议支持控制原语；管理类服务原语（plugin、agent、write）不进入 MVP1 的必需原语集。

## 2 模块与文件组织

```text
crates/mdctrl-server/src/
  transport/
    mod.rs          EmbeddedServer、EmbeddedClient、ClientMessage/ServerMessage 与对外入口
    embedded.rs     有界进程内 channel、客户端/服务端句柄、关闭与 join
    session.rs      SessionId、SessionState、Hello/Welcome 协商、会话表
    request.rs      RequestTable、在途请求、取消、超时、幂等键
    job.rs          JobTable、JobState、进度、取消与结果
    subscription.rs SubscriptionTable、scope/topic 匹配
    event.rs        BusEvent → 协议 Event 投影、每会话有界队列、合并与 resync
    error.rs        ErrorReport / ProtocolError → ErrorInfo 与 Reply
  policy/
    mod.rs          PolicyChecker、SessionContext、PolicyError
    principal.rs    principal 解析与 MVP1 允许的主体
    capability.rs   server/client capability 集与 MVP1 必需能力
    authorize.rs    原语描述符与事件订阅的授权判断
```

模块依赖方向：

```text
assembly ──> transport ──> policy ──> protocol
                 │              ↑
                 ├──> core Bus ─┘
                 └──> protocol registry / codec / validate
```

- transport 不直接持有 workspace、index、model 等模块句柄；只调用 assembly 提供的
  `ServerCore`/Bus 分派接口与事件来源。
- policy 只读取 `PrimitiveRegistry` 与 `SessionContext`，不修改状态。
- 客户端侧 `EmbeddedClient` 定义在 `transport` 模块，并由 `mdctrl-server` crate 根导出；
  `start_embedded`、`init_workspace` 与 `ServerHandle` 同样由 crate 根导出。CLI 使用
  crate 根导出并适配 TUI 的 `Backend`，TUI 保持仅依赖 protocol。

## 3 启动与嵌入式通道

### 3.1 已确认的 server 入口

[Issue #18](https://github.com/Field-888/mdctrl/issues/18) 已确认方案一：`mdctrl-server`
crate 根导出 `init_workspace`、`start_embedded`、`ServerHandle` 与 `EmbeddedClient`
（`EmbeddedClient` 定义在 `transport` 模块）。assembly 负责服务装配、启动与关闭，
向 transport 提供 Bus 分派与事件订阅能力；transport 负责协议事件投影、会话管理与 Job
生命周期；policy 负责权限校验；错误投影由 server 统一提供。server 侧具体接口与生命
周期将在 #15 中细化，编码前与 #15 最终接口对齐。

```rust
pub struct ServerOptions {
    pub root_hint: Option<PathBuf>, // --workspace；省略时从 cwd 向上查找
    pub cwd: PathBuf,
}

pub struct InitOptions {
    pub root_hint: Option<PathBuf>,
    pub cwd: PathBuf,
}

pub struct InitReport {
    pub state: WorkspaceState,       // wire 值：ready / local_only / ...
    pub workspace_id: WorkspaceId,
    pub schema_version: WorkspaceSchemaVersion,
    pub created: Vec<InitItem>,
    pub skipped: Vec<InitItem>,
}

pub enum InitItem {
    LocalStateDir,
    LocalConfig,
    MetaFile,
    SharedConfig,
    GitIgnore,
}

pub struct ServerHandle { /* owns lock, workers, transport endpoint */ }

impl ServerHandle {
    pub fn workspace_id(&self) -> &WorkspaceId;
    pub fn shutdown(self) -> Result<(), ErrorReport>;
}

pub fn init_workspace(options: InitOptions) -> Result<InitReport, ErrorReport>;
pub fn start_embedded(options: ServerOptions)
    -> Result<(ServerHandle, EmbeddedClient), ErrorReport>;
```

约定：

- `start_embedded` 只接受可服务的根；根发现、锁、状态补全、迁移、服务注册与监听就绪后
  即可返回 `ServerHandle` 与处于 `Handshaking` 的 `EmbeddedClient`，不等待初始扫描与
  索引构建完成；初扫与索引在后台运行，`document.list` 以 `scan_complete` 表示覆盖，
  索引未就绪的查询返回 `index.unavailable`。
- `init_workspace` 是 `mdctrl init` 的会话前入口，不属于服务原语，不创建会话，不发送
  `Request`。
- `ServerHandle::shutdown` 进入 Draining、发送 `runtime.session_closing`、取消会话
  Job、关闭连接并等待线程与锁释放；`Drop` 不能静默吞掉错误，正常退出路径必须显式调
  用。
- 错误由 server 统一投影为 `ErrorInfo`；CLI 按 `ErrorInfo` 映射输出与退出码，不解析
  英文 message。
- #18 已确认方案一；本节的字段与命名以 #15 的最终 server 接口为准，不改变已确认的
  导出边界与服务就绪语义。

### 3.2 进程内 channel

embedded 通道使用两个有界队列：

```rust
enum ClientMessage {
    Request(WireRequest),
    Close,
}

enum ServerMessage {
    Response(WireResponse),
    Event(WireEvent),
    Closed { reason: Option<ErrorInfo> },
}
```

- client → server 的 `Request` 使用 protocol `codec::encode_request`/`decode_request`
  做类型化 DTO 与 `WireRequest` 的转换；embedded 不经过 JSON 字节，`Value` 只在
  typed channel 内作为通用载荷容器。
- server → client 的 `Response` 使用 `codec::encode_response`/`decode_response`；事件
  由事件投影层编码为 `WireEvent`，客户端按 topic 解码为对应事件 DTO。
- 所有发送使用 `try_send`/有界发送并显式处理满队列；client 超限时返回
  `runtime.overloaded` 或本地 `BackendError::Busy`，不无限堆积。
- 通道关闭、线程退出与 `Closed` 消息共同表达断线；server 侧与 client 侧都必须在
  状态转换中处理，不能把 `RecvError` 当作正常响应。
- 大对象（大 View、Job 结果或查询结果）受 `RuntimeLimits.max_message_bytes` 限制；
  超出时返回 `protocol.limit_exceeded`，由 client 缩小视口或结果数量重试。
- daemon IPC 的 framing 留给后续阶段；MVP1 只保留 `embedded.rs` 的 typed 实现，不
  引入 framing 依赖。

## 4 会话与握手

### 4.1 会话状态与结构

```rust
pub struct SessionId(/* protocol newtype */);

pub enum SessionState {
    Handshaking,
    Active,
    Draining,
    Closed,
}

pub struct SessionContext {
    pub session_id: SessionId,
    pub workspace_id: WorkspaceId,
    pub principal: Principal,          // embedded client 为 Principal::User
    pub client_kind: ClientKind,       // Tui | Cli，由 ClientInfo 确定
    pub server_capabilities: BTreeSet<CapabilityId>,
    pub client_capabilities: BTreeSet<CapabilityId>,
    pub negotiated_primitives: BTreeSet<PrimitiveId>,
    pub terminal: TerminalProfile,
    pub limits: RuntimeLimits,
    pub state: SessionState,
}
```

会话绑定工作区、client 类型、principal 与协商结果；同一时间一个 embedded server 只
有一个本地 client 会话。会话关闭后不把会话状态持久化；重新连接必须重新握手、重新
订阅并刷新 View。

### 4.2 `runtime.hello` 流程

1. `start_embedded` 完成根发现、锁、状态恢复、Bus 服务注册与监听就绪；初始扫描与索引
   构建在后台启动，transport 在服务可服务后即可接受握手，不等待它们完成。
2. client 构造 `Hello`：
   - `protocol` 为当前 `ProtocolVersion`；
   - `wire_schema_version` 为当前 wire 版本；
   - `client` 为 `ClientInfo { kind, name, version }`；
   - `required_primitives` 为 MVP1 必需原语集（见 [interfaces.md](interfaces.md#2-mvp1-原语与事件清单)）；
   - `optional_primitives` 为本阶段可降级的原语（如 `index.rebuild` 可列入 optional，
     但 MVP1 TUI 需要它，默认放入 required）；
   - `required_server_capabilities` / `optional_server_capabilities` 与
     `client_capabilities` 按协议声明；MVP1 默认集合为空，保留扩展位；
   - `terminal` 来自终端探测或 CLI 默认 `TerminalProfile`。
3. server 在 `Handshaking` 状态只接受 `runtime.hello`；其他请求返回
   `runtime.handshake_required`。握手超时返回 `runtime.handshake_timeout` 并关闭连
   接。
4. server 校验：
   - `ProtocolVersion` major 相等，minor 取双方较低值；major 不同返回
     `protocol.version_mismatch`；
   - `WireSchemaVersion`（MVP1 embedded 使用 typed 值，但校验同版本语义）；
   - required 原语全部在 server 目录中，否则 `protocol.unsupported_primitive` 并列出
     缺失项；optional 缺失时记录为不可用；
   - required server capability 缺失返回 `protocol.unsupported_capability`；optional
     或 client capability 缺失时记录降级结果；
   - policy 确认会话 principal 与能力可进入 MVP1；失败返回 `permission.denied` 并
     关闭；
   - 工作区状态由启动流程处理：`SharedOnly` 已补全、`Migrating` 已完成迁移；
     `LocalOnly` 直接进入会话；`Error`/`workspace.not_found`/
     `workspace.not_initialized` 由启动入口返回错误。
5. server 生成 `SessionId`、保存会话，返回 `Welcome { protocol, wire_schema_version,
   session_id, server, workspace, principal, primitives, server_capabilities,
   client_capabilities, limits }`。
6. client 校验 `Welcome` 的工作区、principal、原语与 limits，进入 `Active`，并按
   [第 6 节](#6-订阅与事件投递) 建立订阅。重复 `runtime.hello` 返回
   `protocol.invalid_message`。

`ClientInfo`、`TerminalProfile`、`Hello`、`Welcome` 的具体字段以
[protocol implementation](../../../crates/mdctrl-protocol/implementation.md#7-运行时载荷模块)
为准。Client 在 Welcome 之后按 `RuntimeLimits` 裁剪后续请求，不假设默认上限。

### 4.3 会话关闭与重连

- 正常关闭：`ServerHandle::shutdown` 进入 `Draining`，取消未完成 Job，停止接受新请
  求，发送 `runtime.session_closing`，等待在途请求结束或取消，再关闭通道并等待线程。
- client 主动关闭：发送 `Close`，server 取消该会话的在途请求与 Job，清理订阅和请求
  表，释放锁；embedded 下 server 整体退出。
- 非预期通道断开：client 展示 `runtime.session_closed`/后端错误并退出或由上层重连；
  server 清理会话，不留下孤儿订阅或 Job。
- 重连（后续 daemon）使用新 `SessionId` 与新的 `RequestId` 命名空间；旧请求 ID 随
  旧会话失效。

## 5 请求、取消、超时与 Job

### 5.1 客户端会话 API

```rust
pub struct EmbeddedClient { /* channel, local state, sequence */ }

impl EmbeddedClient {
    pub fn hello(&mut self, hello: Hello) -> Result<Welcome, ClientError>;
    pub fn request<P: Primitive>(
        &mut self,
        payload: P::Request,
        meta: RequestMeta,
    ) -> Result<RequestId, ClientError>;
    pub fn request_wait<P: Primitive>(
        &mut self,
        payload: P::Request,
        meta: RequestMeta,
        timeout: Duration,
    ) -> Result<Reply<P::Reply>, ClientError>;
    pub fn poll(&mut self, timeout: Duration) -> Result<Option<ServerMessage>, ClientError>;
    pub fn cancel(&mut self, id: RequestId) -> Result<(), ClientError>;
    pub fn subscribe(
        &mut self,
        scopes: Vec<EventScope>,
        topics: Option<Vec<EventTopic>>,
    ) -> Result<SubscriptionId, ClientError>;
    pub fn unsubscribe(&mut self, id: SubscriptionId) -> Result<(), ClientError>;
    pub fn job_status(&mut self, id: JobId) -> Result<JobInfo, ClientError>;
    pub fn job_cancel(&mut self, id: JobId) -> Result<JobInfo, ClientError>;
    pub fn close(self) -> Result<(), ClientError>;
}
```

- `request` 只负责分配会话内 `RequestId`、编码并发送，不阻塞事件循环；TUI 用它发送
  非阻塞请求，并通过 `poll` 接收响应/事件。
- `request_wait` 供 CLI 一次性命令使用；内部等待匹配的 `Response`，同时保存未匹配
  事件到本地待处理队列，避免丢失。收到合法 `Response` 时一律返回 `Ok(Reply<T>)`，
  包括 `ok=false`、业务错误、`Reply.warnings` 与服务端 `runtime.timeout`；只有本地等待
  到期、通道断开或未取得合法回复时才返回 `Err(ClientError)`。
- `poll` 非阻塞或带超时返回下一条服务端消息；TUI 每帧以零超时或帧预算调用。
- `cancel` 发送 `runtime.cancel`；Job 使用 `job_cancel`。取消是尽力而为，最终以原请求
  响应或 Job 终态为准。
- `ClientError` 区分 `Protocol(ErrorInfo)`、`Disconnected`、`Timeout` 与
  `InvalidState`；`Timeout` 仅表示本地等待到期，不能与服务端
  `Reply.error.code = runtime.timeout` 混同；protocol 错误保留 `code` 与 `retryable`，
  供 TUI/CLI 分层处理。

### 5.2 请求表与关联

```rust
struct InFlightRequest {
    session_id: SessionId,
    request_id: RequestId,
    primitive: PrimitiveId,
    deadline: Instant,
    cancelled: bool,
    idempotency_key: Option<String>,
}

pub struct RequestTable {
    inflight: HashMap<(SessionId, RequestId), InFlightRequest>,
    idempotency: HashMap<(SessionId, PrimitiveId, String), IdempotencyEntry>,
    max_inflight: usize,
}
```

server 处理顺序：

1. 仅接受 `Active` 会话请求；`Handshaking` 返回 `runtime.handshake_required`。
2. 校验 `Request` 信封与 payload（`Validate`）、`RequestMeta.idempotency_key` 与消息
   大小；失败映射为 `protocol.invalid_message` / `protocol.limit_exceeded`。
3. 按 `(SessionId, RequestId)` 检查在途冲突：重复 ID 返回
   `runtime.request_id_conflict`，原请求继续；达到 `max_inflight_requests` 返回
   `runtime.overloaded`。
4. 若带 `idempotency_key`：已有执行中返回 `runtime.request_in_progress`；已有完成结
   果则返回缓存 `Reply`；记录按容量淘汰。
5. 查找原语描述符并通过 `PolicyChecker::authorize`；未知原语返回
   `protocol.unsupported_primitive`，无权限返回 `permission.denied`。
6. 分派：`runtime.*` 控制原语由 transport 直接处理或调用 Job 表；服务原语经
   `ServerCore::dispatch` 映射到 core Bus。dispatch 结果经 `error::to_reply` 投影为
   `Reply<T>`。
7. 记录/释放请求槽：Unary 请求在响应发出后释放；Job 在返回 `Accepted { job_id }`
   后释放请求槽，由 Job 表继续跟踪。
8. 用时超过 `RequestMeta.timeout_ms` 或默认超时：server 仍以合法 `Reply` 返回
   `ok=false` 与 `runtime.timeout`；请求后续结果丢弃并记录诊断，已进入提交阶段的写入
   按服务规则收尾（MVP1 只读路径不涉及写入）。client 收到后保留为 `Ok(reply)`。
9. 客户端 `runtime.cancel`：仅作用于本会话在途 `RequestId`；受理返回 `CancelResult`，
   最终原请求以 `runtime.cancelled` 或正常结果结束；未知/已完成返回
   `runtime.request_not_found`。

`Response` 通过 `ResponseMeta.generation` 回传 `RequestMeta.generation`；`Response`
的 `id` 与 `primitive` 必须与请求一致，client 校验不一致即丢弃并记录诊断。响应可以
乱序到达，client 始终按 `RequestId` 关联。

### 5.3 Job 表

```rust
enum JobState { Queued, Running, Cancelling, Succeeded, Failed, Cancelled }

struct JobRecord {
    job_id: JobId,
    session_id: SessionId,
    primitive: PrimitiveId,
    state: JobState,
    progress: JobProgress,
    result: Option<Value>,
    cancel_requested: bool,
    created_at: Instant,
}

pub struct JobTable {
    jobs: HashMap<JobId, JobRecord>,
    max_terminal_records: usize,
}
```

- `index.update` / `index.rebuild` 是 MVP1 的会话 Job 原语；服务原语返回
  `Accepted { job_id }` 后立即释放请求槽。按 #23 P9，只有本会话手动任务进入 Job 表；
  自动建库与自动增量由 server 持有，共用同一 JobId 分配器，但不登记到会话 Job 表，
  也不发送 `runtime.job.*` 事件；其进度只通过 `index.status.task` 展示。
- Job 状态迁移：`Queued → Running → Succeeded | Failed`；取消请求进入 `Cancelling`，
  安全点后变为 `Cancelled`，竞态以 server 实际终态为准。
- 进度事件由 Job 表节流并合并，最新进度保留；事件 topic 为 `runtime.job.queued`、
  `runtime.job.progress`、`runtime.job.cancelling`、`runtime.job.completed`、
  `runtime.job.failed`、`runtime.job.cancelled`，scope 为 `Job(job_id)`，仅覆盖手动 Job。
- `runtime.job.status` 返回 `JobInfo`；`runtime.job.cancel` 请求取消；未知 Job、自动任务
  的 JobId 或已淘汰记录返回 `runtime.job_not_found`，自动任务继续执行。
- Job 结果通过 `codec::decode_job_result::<P>(job)` 解码为 `IndexJobResult`；终态
  记录保留最近 64 个，淘汰后查询返回未知 Job。
- 会话关闭仅取消运行中的手动 Job；自动任务由 server 持有并继续执行；已完成的手动终态
  结果随会话释放。

## 6 订阅与事件投递

### 6.1 订阅结构

```rust
struct Subscription {
    id: SubscriptionId,
    scopes: Vec<EventScope>,
    topics: Option<Vec<EventTopic>>,
}

pub struct SubscriptionTable {
    subscriptions: HashMap<SubscriptionId, Subscription>,
}
```

- `runtime.subscribe(scopes, topics?)` 校验 scope 列表非空、元素合法；返回
  `Subscribed { subscription_id, scopes, topics }`。未知订阅的
  `runtime.unsubscribe` 返回 `runtime.subscription_not_found`。
- 一个会话可持有多个订阅；每个订阅独立保存 scope 与 topic 过滤。
- MVP1 实际订阅范围：`Session`、`Workspace`、`Document(path)`、`Job(job_id)`；`Session`
  接收 `runtime.session_closing` 与 `runtime.resync_required`，索引领域事件使用
  `Workspace` scope；`Index`/`Health`/`Agent`/`Plugin` 保留在 wire 枚举中，MVP1 不订阅。
- TUI 在打开/切换文档时更新 `Document(path)` 订阅；文件树变化由
  `workspace.scan_updated` 覆盖，见 [tui.md](tui.md#6-订阅与事件分发)。

### 6.2 事件投影与队列

```rust
enum EventClass {
    State,      // document.changed, workspace.scan_updated, index.updated, ...
    Progress,   // runtime.job.progress
    Lifecycle,  // runtime.session_closing, runtime.job.completed
    Control,    // runtime.resync_required
}
```

处理流程：

1. assembly 将 core BusEvent 交给 transport 的事件来源；transport 将事件转换为对应
   协议事件 DTO（topic、scope、payload），并保持 `scope` 内序。
2. 对每个会话，按订阅表过滤 scope 与 topic；只投递匹配事件，不把其他会话或未订阅的
   文档事件泄露给当前会话。
3. 每会话有界队列（上限为 `Welcome.limits.max_event_queue`）：
   - 同 scope 可合并的状态事件保留最新；
   - 进度事件只保留最新；
   - 生命周期事件尽力投递；
   - 队列溢出时清空该会话积压事件，优先发送 `runtime.resync_required { scopes }`，
     保留订阅，不重放旧事件；resync 发送失败则关闭会话。
4. client 收到 `runtime.resync_required` 后按 scopes 重新查询当前状态（View、
     `index.status`、当前 Job 等），保留原订阅关系；具体客户端行为见
     [tui.md](tui.md#6-订阅与事件分发)。
5. 未知事件 topic 在 client 解码层忽略并记录诊断，不进入领域状态；事件 topic 与错误
   码分属不同命名空间，不能当作错误码处理。

MVP1 相关事件与 scope：

| Topic | Scope | 客户端用途 |
| --- | --- | --- |
| `document.changed` | `Document(path)` | 当前文档失效、刷新 View/大纲/反链；`history_state=lagged` 作为警告 |
| `workspace.scan_updated` | `Workspace` | 可见路径集合变化（含数量不变的改名，250 ms 合并）后刷新文件树、分页、扫描覆盖提示与状态栏 |
| `workspace.config_changed` | `Workspace` | MVP1 仅刷新状态/提示；config 查询不在必需集 |
| `index.updated` / `index.failed` | `Workspace` | 刷新搜索/反链/索引状态与 View 诊断；自动任务完成也更新 `index.status` |
| `history.changed` | `Workspace` | MVP1 clients 不使用，忽略且不触发 UI 刷新 |
| `runtime.job.*` | `Job(job_id)` | 仅本会话手动索引任务进度、终态与失败提示；自动任务见 `index.status.task` |
| `runtime.resync_required` | `Session` | 按载荷列出的 scopes 重新同步客户端状态 |
| `runtime.session_closing` | `Session` | 退出或显示服务关闭提示 |

MVP1 无 `media.*` 事件；`View.media` 固定为空数组，公式/Mermaid/图片由 server 降级为
普通 `LineKind::Text` 行与 `Span`，client 按普通 View 行显示。

scope 匹配使用协议 `EventScope` 的精确语义：`Document(path)` 只匹配该路径，
`Workspace`/`Index`/`Session` 无 id，`Job(job_id)` 只匹配该 Job。订阅不自动扩展到
其他文档路径，TUI 必须在切换文档时显式更新订阅。

`workspace.scan_updated` 沿用现有载荷，client 不按文档数是否变化决定刷新；收到事件即
重读当前可见前缀与根页。分页请求若遇到 `scan_updated_at` 变化，丢弃旧页并从第一页
重读。

## 7 Policy 设计

### 7.1 主体与能力

```rust
pub struct SessionContext {
    pub session_id: SessionId,
    pub workspace_id: WorkspaceId,
    pub principal: Principal,
    pub client_kind: ClientKind,
    pub server_capabilities: BTreeSet<CapabilityId>,
    pub client_capabilities: BTreeSet<CapabilityId>,
}

pub struct CapabilitySet {
    pub server: BTreeSet<CapabilityId>,
    pub client: BTreeSet<CapabilityId>,
}

pub enum PolicyError {
    UnknownPrimitive { id: PrimitiveId },
    PrincipalDenied { principal: Principal, primitive: PrimitiveId },
    CapabilityDenied { capability: CapabilityId, primitive: PrimitiveId },
    OwnershipDenied { primitive: PrimitiveId },
    ApprovalDenied { primitive: PrimitiveId },
}
```

MVP1 的 embedded 会话由 `Principal::User` 接入；`ClientKind::Tui` 与 `ClientKind::Cli`
都由 CLI 进程建立。`Principal::Agent`、`Mcp`、`Plugin` 在 MVP1 不建立客户端会话；policy
对非 `User` 主体拒绝普通客户端原语，避免绕过后续 host 边界。

能力分为 server capabilities 与 client capabilities；`Hello`/`Welcome` 声明并返回双
方交集。MVP1 的 `server_capabilities` 与 `client_capabilities` 默认为空集合；能力字
段仍按协议协商，后续媒体/插件能力可以加入而不改变 session 结构。

### 7.2 授权接口与规则

```rust
pub struct PolicyChecker {
    registry: Arc<PrimitiveRegistry>,
}

impl PolicyChecker {
    pub fn new(registry: Arc<PrimitiveRegistry>) -> Self;
    pub fn authorize(
        &self,
        session: &SessionContext,
        descriptor: &PrimitiveDescriptor,
    ) -> Result<(), PolicyError>;
    pub fn visible_descriptors<'a>(
        &'a self,
        session: &SessionContext,
    ) -> Vec<&'a PrimitiveDescriptor>;
}
```

`authorize` 检查顺序：

1. 原语存在于 `PrimitiveRegistry`；不存在返回 `UnknownPrimitive`（transport 映射为
   `protocol.unsupported_primitive`）。
2. `descriptor.policy.principals` 包含会话 principal；MVP1 仅允许 `User`。
3. `descriptor.policy.capabilities` 中的每个能力都在会话已授予的 server capabilities
   中；缺少时返回 `CapabilityDenied`（映射为 `permission.denied`）。
4. `ApprovalPolicy::UserApproval` 与 `OwnershipPolicy` 在 MVP1 的写原语不开放；若
   后续开放，必须由 write 服务与实际 principal 再校验，policy 只做前置判断。
5. 控制原语（`runtime.*`）不要求 service capability，但仍要求会话处于可调用状态，
   由 transport 的 session 状态机控制。

`visible_descriptors` 用于握手/诊断与目录过滤：只返回当前会话 principal 与能力可见
的原语。MVP1 的路由仍按请求中的原语 ID 查目录，不依赖目录顺序。

### 7.3 MVP1 授权结果

| 原语 | Principal | 访问 | 结果 |
| --- | --- | --- | --- |
| `runtime.hello` / `ping` / `status` / `catalog` / `subscribe` / `unsubscribe` / `cancel` / `job.*` | User | 控制 | 允许（受会话状态约束） |
| `workspace.status` | User | Read | 允许 |
| `document.list` / `metadata` / `outline` / `view` / `links` / `backlinks` | User | Read | 允许；`document.view` 写观察不在 policy 层 |
| `search.query` / `search.find` | User | Read | 允许 |
| `index.status` | User | Read | 允许 |
| `index.update` / `index.rebuild` | User | Write / Job | 允许；业务状态与 `index.busy` 由 index 服务判断 |
| 其他域原语 | 任意 | — | MVP1 目录不注册或 policy 拒绝 |

事件订阅也经过 policy：订阅 scope/topic 必须合法且属于当前会话可读域；MVP1 的本地
User 可订阅上述事件，跨工作区或未注册 topic 不进入投递队列。路径越界、符号链接与
文件访问边界仍由 server workspace 在业务层校验，policy 不替代路径校验。

## 8 错误、限制与异常投影

### 8.1 错误边界

- protocol 解码/校验错误 → `protocol.invalid_message`；未知原语 →
  `protocol.unsupported_primitive`；消息/查询/值超限 → `protocol.limit_exceeded`；
- 握手/会话/超时/取消/Job 错误 → `runtime.*`；
- Bus/领域错误 → 保留 `ErrorReport` 第一条的 `ErrorInfo`，其余按顺序进入
  `details.related`；`retryable` 按 protocol 错误码定义；
- policy 拒绝 → `permission.denied`；
- 事件处理器/投影失败记本地诊断，不回滚已提交业务结果，不改变已发送的成功响应；事件
  发送失败关闭会话；
- `Reply.warnings`（例如 `history.lagged`、`index.pinyin_unsupported`）独立于 `ok` 与
  `error`，不转换为 `ErrorInfo`；`index.pinyin_unsupported` 由 protocol
  `domain::index::warnings` 导出，显式启用 `index.pinyin` 时随 `search.query`、
  `search.find`、`workspace.status` 的正常回复返回，仍按原文匹配。

`error.rs` 提供：

```rust
pub fn protocol_error_to_reply<T>(error: ProtocolError) -> Reply<T>;
pub fn report_to_reply<T>(report: ErrorReport) -> Reply<T>;
pub fn report_to_error_info(report: ErrorReport) -> ErrorInfo;
```

`Reply<T>` 的不变量（`ok=true` 时 `error=None`，`ok=false` 时 `error=Some`）在构造
时校验；不要手工拼装非法组合。

### 8.2 限制与降级

| 限制 | 传入方式 | transport/client 行为 |
| --- | --- | --- |
| `max_message_bytes` | `Welcome.limits` | 发送前裁剪/拒绝；超出映射 `protocol.limit_exceeded` |
| `max_inflight_requests` | `Welcome.limits` | client 排队/退避；server 超出返回 `runtime.overloaded` |
| `max_event_queue` | `Welcome.limits` | server 合并/溢出发 `runtime.resync_required`；client 重查 |
| `max_results` | `Welcome.limits` | client 限制 `PageRequest.limit`；超限 `protocol.limit_exceeded` |
| `max_view_lines` | `Welcome.limits` | TUI 限制 `viewport.height`；响应超限缩小高度重试 |
| 握手超时 | server 配置 | `runtime.handshake_timeout` 并关闭连接 |

## 9 生命周期与关闭

```text
start_embedded
  → lock / recover / register services / listen ready
  → background initial scan + index build
  → EmbeddedServer(SessionState::Handshaking) + EmbeddedClient
  → client runtime.hello（不等待初扫/索引完成）
  → Welcome → Active
  → requests / jobs / subscriptions
  → client close 或 ServerHandle::shutdown
  → Draining → cancel jobs → runtime.session_closing
  → close channel → join worker threads → release lock
```

关闭顺序不可交换：先停止接入与新请求，再取消/交接任务，最后 join 线程并释放锁。错误
退出路径由 `CLI`/`TUI` 的 RAII guard 触发同一 shutdown 流程；测试覆盖异常断开、握手
失败、队列溢出、Job 取消和重复关闭。

## 10 测试重点

- 握手：版本 major/minor、required/optional 原语与能力、TerminalProfile、重复
  hello、握手超时；
- 会话：in-flight 限制、重复 RequestId、乱序响应、generation 回传、超时、取消竞
  态、幂等键；`request_wait` 对带 warning/业务错误/服务端超时的合法回复保持
  `Ok(reply)`，本地等待超时与断开返回 `Err(ClientError)`；
- Job：Accepted 释放请求槽、进度节流、取消、失败、会话关闭取消手动 Job、终态保留与
  淘汰；自动任务不进入 Job 表、无 `runtime.job.*` 事件、`runtime.job.status` /
  `runtime.job.cancel` 返回 `runtime.job_not_found`；
- 订阅/事件：scope/topic 过滤、同 scope 顺序、进度合并、队列溢出
  `runtime.resync_required`、重连重新订阅；`workspace.scan_updated` 覆盖数量不变改名与
  分页 `scan_updated_at` 变化；
- 警告：`index.pinyin_unsupported` 在搜索、查找、状态的正常回复中独立保留；
- policy：User 允许列表、未知原语、能力缺失、非 User 主体、事件订阅过滤；
- 错误：`ErrorReport` 多错误投影、warnings 独立、协议错误码映射；
- 关闭：Draining、连接关闭、线程 join、锁释放与异常路径。

测试层次与环境见 [ci-testing.md](ci-testing.md)。
