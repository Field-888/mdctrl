# 传输、会话与策略设计

> 文档状态：评审中 · 最后复核：2026-12-23

> MVP1 的 embedded server 与 client 通过进程内的 typed 通道通信；transport 负责握手、会话、请求与事件，policy 负责原语与能力边界。

**负责人**：silkage15

**相关文档**：[clients 设计入口](README.md) · [跨模块接口](interfaces.md) · [server 传输与会话](../../../crates/mdctrl-server/transport.md) · [protocol 运行时](../../../crates/mdctrl-protocol/runtime.md) · [protocol 实现](../../../crates/mdctrl-protocol/implementation.md) · [server 模块划分](../../../crates/mdctrl-server/modules.md) · [架构](../../../architecture.md#8-协议边界)

## 1 范围与边界

MVP1 只交付 embedded 形态：server 与 client 同进程，通过标准库同步原语实现的有界队列
交换协议消息，不包含 daemon、本地 IPC、`mdctrl serve` 与多客户端连接。

职责划分：

| 模块 | 负责 | 不负责 |
| --- | --- | --- |
| `mdctrl-server::transport` | 进程内通道、握手与会话、请求表、幂等键、手动 Job 表、订阅与事件队列、`runtime.*` 原语与事件 | 服务原语载荷的解码与校验、`ErrorReport` 投影、领域事件的转换、请求超时的计时、工作区锁 |
| `mdctrl-server::policy` | principal、原语描述符可见性、能力与 policy 校验、`permission.denied` 判定 | 身份认证、工作区权限配置读取、路径规范化 |
| `mdctrl-server::assembly` | 构造 Bus、workspace、index、model 等服务；通过 `ServerCore` 向 transport 提供分派与已编码的事件；启动/关闭顺序与锁 | 协议会话细节 |
| `mdctrl-cli::client` | 启动/持有 embedded server，构造 `ClientSession`，完成握手，向 TUI 注入 `Backend` 适配器 | 协议状态机实现、原语业务语义 |

与 server 核心的逐项分工见 [server 装配设计](../server/assembly.md#54-servercore)，每项工作只在一处完成。

MVP1 不实现 `runtime.catalog` / `runtime.status` 的完整 CLI 展示，但 transport 仍按
协议支持控制原语；管理类服务原语（plugin、agent、write）不进入 MVP1 的必需原语集。

## 2 模块与文件组织

```text
crates/mdctrl-server/src/
  transport/
    mod.rs          start、TransportHandle、EmbeddedClient、ServerMessage、ClientError
    embedded.rs     会话端点：共享状态、待取队列、唤醒与关闭
    session.rs      Session、SessionState、Hello/Welcome 协商
    request.rs      RequestTable、在途请求、取消、幂等键
    job.rs          JobTable、JobState、进度、取消与结果，实现 JobSink
    subscription.rs SubscriptionTable、scope/topic 匹配
    event.rs        ServerEvent → WireEvent、每会话有界队列、合并与 resync，实现 EventSink
    error.rs        构造 runtime.* 与 protocol.* 的 ErrorInfo
  policy/
    mod.rs          PolicyChecker、SessionContext、PolicyError
    principal.rs    principal 解析与 MVP1 允许的主体
    capability.rs   server/client capability 集与 MVP1 必需能力
    authorize.rs    原语描述符与事件订阅的授权判断
```

模块依赖方向：

```text
assembly ──> transport ──> policy ──> protocol
                 │
                 ├──> dispatch（ServerCore、EventSink、JobSink、错误投影）
                 └──> protocol registry / codec / validate
```

- transport 不接触 Bus，也不持有 workspace、index、model 等模块句柄；只调用 assembly 构造的 `ServerCore`，并实现 `dispatch` 中的 `EventSink`、`ReplySink` 与 `JobSink`。
- policy 只读取 `PrimitiveRegistry` 与 `SessionContext`，不修改状态。
- `EmbeddedClient`、`ServerMessage` 与 `ClientError` 只在 `transport` 模块定义一次，由 `mdctrl-server` crate 根导出，因为 `EmbeddedClient` 的公共方法返回后两者。其余类型保持 `pub(crate)`。CLI 使用 crate 根导出并适配 TUI 的 `Backend`，TUI 保持仅依赖 protocol。

## 3 启动与嵌入式通道

### 3.1 已确认的 server 入口

[Issue #18](https://github.com/Field-888/mdctrl/issues/18) 已确认方案一：`mdctrl-server` crate 根导出 `init_workspace`、`start_embedded`、`ServerHandle` 与 `EmbeddedClient`。选项、报告与句柄的完整定义以 [server 公共入口](../server/assembly.md#2-公共入口)为准，此处不重复。clients 依赖的约定如下：

| 入口 | clients 依赖的行为 |
| --- | --- |
| `init_workspace(InitOptions)` | `mdctrl init` 的会话前入口，不属于服务原语，不创建会话，返回时已释放锁 |
| `start_embedded(ServerOptions)` | 完成根发现、锁、状态补全、服务注册与监听就绪后返回 `ServerHandle` 与处于 `Handshaking` 的 `EmbeddedClient`，不等待初扫与索引构建 |
| `ServerOptions.mode` | `StartupMode::Full` 用于 `open`、`search`、`find`；`StartupMode::Inspect` 用于 `status`，只提供 `workspace.status` 与 `index.status`，见[只读检查模式](../server/assembly.md#33-只读检查模式)。这是待跨模块确认的新增公共类型 |
| `ServerHandle::shutdown(self)` | 唯一的整机关闭入口。返回 `Ok` 时锁已释放；返回错误时，只有线程超时才继续持有锁，见[超时与异常](../server/assembly.md#82-超时与异常)。`Drop` 执行同一流程，但错误只能写日志，正常退出路径必须显式调用 |
| `report_to_error_info(ErrorReport)` | 启动与初始化错误的唯一投影函数。CLI 按 `ErrorInfo` 映射输出与退出码，不解析英文 message |

transport 与 assembly 之间的内部签名是 `transport::start(core: ServerCore) -> Result<(TransportHandle, EmbeddedClient), ErrorReport>`，以及 `TransportHandle::{begin_drain, stop}`，见 [server 接口约定](../server/interfaces.md#42-clients)。

### 3.2 进程内通道

`EmbeddedClient` 与 `TransportHandle` 共享一个会话端点。端点由一把互斥锁和一个条件变量保护，不需要自己的线程：

```rust
/// Defined once in `transport`, re-exported from the crate root.
#[derive(Clone, Debug)]
pub enum ServerMessage {
    Response(WireResponse),
    Event(WireEvent),
    /// Last message of a session that the server ended.
    Closed { reason: Option<ErrorInfo> },
}

struct Endpoint {
    core: ServerCore,
    policy: PolicyChecker,
    shared: Mutex<Shared>,
    ready: Condvar,
}

struct Shared {
    session: Session,
    requests: RequestTable,
    jobs: JobTable,
    subscriptions: SubscriptionTable,
    responses: VecDeque<WireResponse>,
    events: EventQueue,
}
```

| 方向 | 过程 | 上限 |
| --- | --- | --- |
| client → server | 在调用线程上完成会话、在途、幂等与授权检查，再调用 `ServerCore::dispatch` 放入分派线程的有界队列。`runtime.*` 原语直接在此处理 | 请求槽不超过 `max_inflight_requests`，分派队列满返回 `runtime.overloaded` |
| server → client | `ReplySink`、`EventSink` 与 `JobSink` 的实现把结果放入 `responses` 或 `events` 并唤醒 client，由 `poll` 或 `request_wait` 取出 | 回复取走后才释放请求槽，所以 `responses` 不超过 `max_inflight_requests`；事件数受 `max_event_queue` 约束 |

- 持锁期间只做内存操作，不调用 `ServerCore`，也不等待。因此分派线程发布事件或回复时不会阻塞，也不会形成锁环。
- 没有为 transport 另设线程和请求队列，因为分派线程的输入队列已经是有界队列，再加一级只会多一处需要关闭和排空的状态。请求和回复仍以 `WireRequest`、`WireResponse` 表达，将来的 IPC 端点可以替换 `embedded.rs` 而不影响会话逻辑。
- client → server 使用 protocol `codec::encode_request` 转换为 `WireRequest`，载荷由 server 的 `Route` 解码；server → client 用 `codec::decode_response` 解码，事件按 topic 解码为对应 DTO。embedded 不经过 JSON 字节，`Value` 只作为通用载荷容器。
- 大对象受 `RuntimeLimits.max_message_bytes` 限制，由 `Route` 在编码回复时检查，超出返回 `protocol.limit_exceeded`，由 client 缩小视口或结果数量重试。
- daemon IPC 的 framing 不在 MVP1 范围内，不引入 framing 依赖。

## 4 会话与握手

### 4.1 会话状态与结构

```rust
enum SessionState {
    Handshaking,
    Active,
    Draining,
    Closed,
}

struct Session {
    state: SessionState,
    created_at: Instant,
    /// Present after a successful `runtime.hello`.
    context: Option<SessionContext>,   // defined in policy, see section 7.1
    /// Same IDs as the server catalog, control primitives included.
    primitives: BTreeSet<PrimitiveId>,
    terminal: Option<TerminalProfile>,
    limits: RuntimeLimits,
}
```

身份与能力只保存在 `policy::SessionContext`，会话状态和协商结果只保存在 `Session`，两者不重复定义字段。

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
   - `required_primitives` 为当前命令实际使用的原语，`open` 为 MVP1 全部服务原语，其余
     命令见 [cli.md](cli.md#43-执行流程)。`status` 使用的只读检查模式只提供两个原语，多列
     会导致握手失败；
   - `optional_primitives` 为缺少时可以降级的原语，MVP1 默认为空；
   - `required_server_capabilities` / `optional_server_capabilities` 与
     `client_capabilities` 按协议声明；MVP1 默认集合为空，保留扩展位；
   - `terminal` 来自终端探测或 CLI 默认 `TerminalProfile`。
3. server 在 `Handshaking` 状态只接受 `runtime.hello`；其他请求返回
   `runtime.handshake_required`。会话创建超过 10 s 后才到达的 `runtime.hello` 返回
   `runtime.handshake_timeout` 并关闭会话。该判断在收到请求时进行，不设后台定时器；
   从未握手的 client 不占用其他资源，随 `shutdown` 一起回收。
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
   client_capabilities, limits }`。`primitives` 是 server 目录的全部 ID，不按 `Hello` 中列出的
   原语裁剪：完整模式为 9 个控制原语与 12 个服务原语，只读检查模式为 9 个控制原语与
   `workspace.status`、`index.status`，与 `runtime.catalog` 的结果相同。
6. client 校验 `Welcome` 的工作区、principal、原语与 limits，进入 `Active`，并按
   [第 6 节](#6-订阅与事件投递) 建立订阅。重复 `runtime.hello` 返回
   `protocol.invalid_message`。

`ClientInfo`、`TerminalProfile`、`Hello`、`Welcome` 的具体字段以
[protocol implementation](../../../crates/mdctrl-protocol/implementation.md#7-运行时载荷模块)
为准。Client 在 Welcome 之后按 `RuntimeLimits` 裁剪后续请求，不假设默认上限。

### 4.3 会话关闭与重连

会话与 server 的生命周期相互独立。会话结束只清理会话资源，工作区锁和自动任务由 `ServerHandle` 持有。

| 触发 | transport 的处理 | server 的处理 |
| --- | --- | --- |
| client 调用 `close` 或被丢弃 | 会话进入 `Closed`，清空请求表、订阅与待取队列，调用 `ServerCore::close_session` | 取消该会话的在途请求与手动 Job。自动任务继续，锁保留 |
| `ServerHandle::shutdown` | `begin_drain`：进入 `Draining`，新请求返回 `runtime.session_closed`，发送 `runtime.session_closing`，尽力投递已完成的回复；`stop`：进入 `Closed` | 按[关闭顺序](../server/assembly.md#8-关闭)取消任务、等待线程并释放锁 |
| 分派线程异常退出 | `EventSink` 随该线程析构，端点由此得知。在途请求由 server 的守卫以 `internal` 完成，随后投递 `Closed { reason }` | `shutdown` 等待其余线程，锁按[超时与异常](../server/assembly.md#82-超时与异常)处理 |

- `Closed` 只在 server 主动结束会话时投递一次，之后 `poll` 返回 `Err(ClientError::Disconnected)`。`stop` 执行后不再投递任何消息，直接返回 `Disconnected`。
- 会话已由 server 关闭时，`close` 直接返回成功。
- 重新连接使用新的 `SessionId` 与 `RequestId` 命名空间，必须重新握手、重新订阅并读取快照。embedded 下一个 `ServerHandle` 只提供一个 client，不支持会话内重连。

## 5 请求、取消、超时与 Job

### 5.1 客户端会话 API

```rust
pub struct EmbeddedClient { /* Arc<Endpoint>, next request id */ }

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

/// Defined once in `transport`, re-exported from the crate root.
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    /// The server refused a control call, or a message failed validation.
    #[error("{}: {}", .0.code, .0.message)]
    Protocol(ErrorInfo),
    #[error("the session is closed")]
    Disconnected,
    /// The local wait expired. The server may still be working.
    #[error("timed out waiting for the server")]
    Timeout,
    #[error("invalid client state: {0}")]
    InvalidState(&'static str),
}
```

| 方法 | 是否等待 | 行为 |
| --- | --- | --- |
| `hello`、`cancel`、`subscribe`、`unsubscribe`、`job_status`、`job_cancel` | 否 | 控制原语在调用线程上由端点直接处理并返回结果，因此不需要超时参数。`ok=false` 转换为 `ClientError::Protocol` |
| `request` | 否 | 分配会话内 `RequestId`、编码并提交，回复由 `poll` 取得。`P` 可以是服务原语，也可以是控制原语，后者的回复同样进入待取队列并占用请求槽。会话状态、信封或请求槽检查未通过时立即返回 `Protocol`，不排队，也不产生回复 |
| `request_wait` | 是 | 从调用开始按单调时钟计时，提交后只用剩余预算等待匹配的回复，供 CLI 一次性命令使用。编码、提交和重复唤醒都不重置时限。它只从 `responses` 中取走 ID 匹配的一条，其他回复与事件留在原队列，由之后的 `poll` 按原顺序返回 |
| `poll` | 最多 `timeout` | 返回下一条消息。零超时即非阻塞，TUI 每帧以零超时或帧预算调用 |

- 收到合法 `Response` 时 `request_wait` 一律返回 `Ok(Reply<T>)`，包括 `ok=false`、业务错误、`Reply.warnings` 与服务端 `runtime.timeout`；只有本地等待到期、会话断开或未取得合法回复时才返回 `Err(ClientError)`。
- 本地等待到期时，`request_wait` 在同一次加锁中检查请求的状态：回复已经到达就正常返回它；否则把请求标记为 `Abandoned` 并取消一次，返回 `Timeout`。之后到达的回复由端点丢弃，同时释放请求槽。`ClientError::Timeout` 仅表示本地等待到期，不能与服务端 `Reply.error.code = runtime.timeout` 混同。本地等待应长于 `RequestMeta.timeout_ms`，使正常情况下由服务端给出超时回复。
- 取消是尽力而为，最终以原请求响应或 Job 终态为准。
- `Protocol` 保留 `code`、`retryable` 与 `details`，供 TUI/CLI 分层处理。
- TUI 的 `Backend` 适配器对所有操作都使用 `request` 与 `poll`，使回复以统一方式到达事件循环。

### 5.2 请求表与关联

```rust
struct InFlightRequest {
    primitive: PrimitiveId,
    idempotency_key: Option<String>,
    state: SlotState,
}

enum SlotState {
    /// Accepted by the endpoint, no reply yet.
    Dispatched,
    /// The reply is in `responses`, not taken by the client yet.
    Completed,
    /// `request_wait` gave up. The reply will be dropped on arrival.
    Abandoned,
}

struct RequestTable {
    inflight: HashMap<RequestId, InFlightRequest>,
    idempotency: HashMap<(PrimitiveId, String), IdempotencyEntry>,
    max_inflight: usize,
}

enum IdempotencyEntry {
    InProgress(RequestId),
    Done(Reply<Value>),
}
```

**请求槽**。`inflight` 的每一项是一个请求槽，占用与释放只有一套规则，对普通请求、Job 请求和经 `request` 发送的控制原语都相同：

| 当前状态 | 触发 | 结果 |
| --- | --- | --- |
| — | 通过第 1～3 步 | 登记为 `Dispatched`，占用一个槽 |
| `Dispatched` | 回复到达 | 放入 `responses`，变为 `Completed`，仍占用槽 |
| `Dispatched` | `request_wait` 的本地等待到期 | 变为 `Abandoned`，仍占用槽 |
| `Completed` | client 用 `poll` 或 `request_wait` 取走回复 | 释放 |
| `Abandoned` | 回复到达 | 丢弃回复并释放 |
| 任意 | 会话关闭 | 全部释放，之后到达的回复丢弃 |

这样 `responses` 的长度等于 `Completed` 的数量，始终不超过 `max_inflight_requests`。client 停止读取时，新请求得到 `runtime.overloaded`，未取走的回复不会无限增长。server 对每个已分派的请求恰好回复一次，最迟在截止时间，所以 `Abandoned` 的槽一定会释放。`EmbeddedClient` 的 `cancel`、`subscribe`、`job_cancel` 等直接方法不占用槽，在槽已满时仍可调用。

每个会话持有自己的请求表，因此键中不含 `SessionId`。处理顺序如下。第 1～3 步失败时没有登记请求，由 `request` 或 `request_wait` 直接返回 `Err(ClientError::Protocol)`；第 4～6 步失败时请求已经登记，错误作为该请求的回复放入 `responses`：

1. 检查会话状态：`Handshaking` 返回 `runtime.handshake_required`，`Draining` 与 `Closed` 返回 `runtime.session_closed`。
2. 校验信封与 `RequestMeta`，失败返回 `protocol.invalid_message`。载荷的解码与 `Validate` 由 server 的 `Route` 完成，这里不重复。
3. 仍占用槽的重复 `RequestId` 返回 `runtime.request_id_conflict`，原请求继续；槽数达到 `max_inflight_requests` 返回 `runtime.overloaded`。通过后登记请求。
4. 查找原语描述符并通过 `PolicyChecker::authorize`；未知原语返回 `protocol.unsupported_primitive`，无权限返回 `permission.denied`。
5. 带 `idempotency_key` 时按[下面的规则](#幂等键)处理。
6. 计算截止时间。`runtime.*` 控制原语在本地处理，服务原语在释放锁之后调用 `ServerCore::dispatch`。它返回 `Overloaded` 或 `Closed` 时，分别以 `runtime.overloaded` 与 `runtime.session_closed` 作为回复，并删除处理中的幂等键记录。
7. `ReplySink::complete` 把已投影的 `Reply` 原样放入 `responses`，client 取走后释放请求槽。Job 原语的回复是 `Accepted { job_id }`，它与其他回复一样在取走时释放槽，任务本身由 Job 表继续跟踪。
8. `runtime.cancel` 仅作用于本会话中 `Dispatched` 的请求，受理时返回 `CancelResult`。原请求随后以 `runtime.cancelled` 或正常结果结束，以原请求的回复为准；`runtime.cancelled` 只出现在原请求的回复中，不是 `runtime.cancel` 自己的错误。ID 未知，或回复已经产生（无论是否取走），返回 `runtime.request_not_found`。

截止时间按 [server 的规则](../server/assembly.md#54-servercore)计算一次并写入 `DispatchContext`，只由分派线程计时。transport 不设请求定时器：每个已分派的请求恰好得到一次回复，超时也由这次回复表达，因此不会出现两个 `runtime.timeout`，也不需要丢弃迟到的结果。收到 `runtime.timeout` 的 Job 请求一定没有启动任务。

#### 幂等键

| 同一原语、同一键再次到达 | 结果 |
| --- | --- |
| 前一次仍在处理 | `runtime.request_in_progress`，client 稍后用同一键重试 |
| 前一次已得到成功回复或不可重试的错误 | 返回保存的 `Reply`。Job 原语因此得到相同的 `job_id`，不会启动第二个任务 |
| 前一次得到可重试的错误，如 `index.busy`、`runtime.timeout`、`runtime.overloaded` | 不保存，按新请求执行 |

- 键在会话内有效，会话关闭时清空。保留最近 64 条已完成记录，处理中的记录不淘汰。
- 载荷不参与比较，client 必须为每次不同的操作生成新键。
- MVP1 只有 `index.update` 与 `index.rebuild` 需要幂等键。TUI 为每次用户操作生成一个键，因本地等待到期而重试时沿用它，见[索引任务](tui-interaction.md#7-索引更新重建与-job-状态)。查询没有副作用，不带键。

`Response` 通过 `ResponseMeta.generation` 回传 `RequestMeta.generation`；`Response`
的 `id` 与 `primitive` 必须与请求一致，client 校验不一致即丢弃并记录诊断。响应可以
乱序到达，client 始终按 `RequestId` 关联。

### 5.3 Job 表

```rust
enum JobState { Queued, Running, Cancelling, Succeeded, Failed, Cancelled }

struct JobRecord {
    job_id: JobId,
    primitive: PrimitiveId,
    state: JobState,
    progress: JobProgress,
    result: Option<Value>,
    cancel_requested: bool,
    created_at: Instant,
}

struct JobTable {
    jobs: HashMap<JobId, JobRecord>,
    max_terminal_records: usize,
}
```

- `index.update` / `index.rebuild` 是 MVP1 的会话 Job 原语。请求槽在 client 取走
  `Accepted { job_id }` 时释放，见[请求槽](#52-请求表与关联)；任务运行期间不占用请求槽，
  由 Job 表独立管理。按 #23 P9，只有本会话手动任务进入 Job 表；
  自动建库与自动增量由 server 持有，共用同一 JobId 分配器，但不登记到会话 Job 表，
  也不发送 `runtime.job.*` 事件；其进度只通过 `index.status.task` 展示。
- Job 状态迁移：`Queued → Running → Succeeded | Failed`；取消请求进入 `Cancelling`，
  安全点后变为 `Cancelled`，竞态以 server 实际终态为准。
- 事件 topic 为 `runtime.job.queued`、`runtime.job.progress`、`runtime.job.cancelling`、
  `runtime.job.completed`、`runtime.job.failed`、`runtime.job.cancelled`，scope 为
  `Job(job_id)`，仅覆盖手动 Job。进度事件只保留最新一条。
- `runtime.job.status` 返回 `JobInfo`；`runtime.job.cancel` 请求取消；未知 Job、自动任务
  的 JobId 或已淘汰记录返回 `runtime.job_not_found`，自动任务继续执行。
- Job 结果通过 `codec::decode_job_result::<P>(job)` 解码为 `IndexJobResult`；终态
  记录保留最近 64 个，淘汰后查询返回未知 Job。
- 会话关闭仅取消运行中的手动 Job；自动任务由 server 持有并继续执行；已完成的手动终态
  结果随会话释放。

登记顺序保证 `Accepted` 总是先于该 Job 的事件：

1. 调用 `ServerCore::next_job_id`，建立暂存记录，连同 `JobSink` 放入 `JobTicket` 后分派。
2. 任务可能在回复之前就开始甚至完成，`JobSink` 的调用只更新暂存记录，不产生事件。
3. `Accepted` 到达端点时，暂存记录转为正式记录并开始发布事件，即使原请求已是 `Abandoned`。index 拒绝时删除暂存记录。

`Accepted` 因本地等待到期而被丢弃时任务仍在运行，client 用同一幂等键重试即可得到相同的 `job_id`。

client 只有在收到 `Accepted` 后才知道 `job_id`，订阅 `Job(job_id)` 之前的事件不会投递给它。小工作区的更新可能在订阅建立前就完成，因此只靠事件会一直停在“运行中”。client 必须按以下顺序处理：

```mermaid
sequenceDiagram
  participant U as client
  participant T as transport
  participant I as index
  U->>T: index.update
  T->>I: dispatch（JobTicket）
  I-->>T: Accepted
  I-->>T: running、finish（可能已完成）
  T-->>U: Accepted { job_id }
  U->>T: runtime.subscribe [Job(job_id)]
  T-->>U: Subscribed
  U->>T: runtime.job.status
  T-->>U: JobInfo（当前状态或终态）
  T-->>U: runtime.job.* （订阅之后的变化）
```

`JobInfo` 与事件合并时按状态的先后次序 `Queued < Running < Cancelling < 终态` 处理：只接受不低于当前次序的状态，同为 `Running` 时采用 `done` 较大的进度，终态不可更改。这样重复或迟到的事件不会使状态倒退。到达终态后退订该 scope。

## 6 订阅与事件投递

### 6.1 订阅结构

```rust
struct Subscription {
    id: SubscriptionId,
    scopes: Vec<EventScope>,
    topics: Option<Vec<EventTopic>>,
}

struct SubscriptionTable {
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
- TUI 对 `Workspace` 的订阅用 `topics` 列出所需事件，不包含 `history.changed`。首次扫描时
  每篇文档都可能产生该事件，订阅后只会占满事件队列。
- TUI 在打开/切换文档时更新 `Document(path)` 订阅；文件树变化由
  `workspace.scan_updated` 覆盖，见 [tui.md](tui.md#6-订阅与事件分发)。

### 6.2 事件过滤与队列

server 核心通过 `EventSink::publish(ServerEvent)` 交出事件，其中 topic、scope 和载荷都已按 protocol 编码。transport 只做过滤、合并与排队，再包装为 `WireEvent`，不解释或改写载荷。

| 类别 | 事件 | 队列中的处理 |
| --- | --- | --- |
| 可合并的状态 | `document.changed`、`workspace.scan_updated`、`index.updated` | topic 与 scope 相同时删除旧的一条，新的排到队尾 |
| 进度 | `runtime.job.progress` | 同一 Job 只保留最新一条 |
| 逐条保留 | `workspace.config_changed`、`index.failed`、`history.changed`、其余 `runtime.job.*` | 不合并 |
| 控制 | `runtime.resync_required` | 以标记形式保存，不占用队列容量，总是最先投递 |
| 控制 | `runtime.session_closing` | 以标记形式保存，不占用队列容量，溢出时不丢弃，在其余事件之后投递 |

处理流程：

1. 按订阅表过滤 scope 与 topic，没有匹配的事件直接丢弃，不进入队列。同一事件匹配多个订阅时只投递一次。
2. 队列上限为 `Welcome.limits.max_event_queue`。合并后仍然放不下时，清空队列，触发溢出的事件本身也不入队，它与队列中全部事件的 scope 去重后并入 `resync_required` 标记，之后的事件正常入队；订阅保持有效，不重放旧事件。标记被取走之前再次溢出只扩大 scope 列表，不产生第二条。
3. 队列按提交顺序投递，因此同一 scope 内的次序不变。回复与事件分开排队，`poll` 先返回控制标记，再返回回复，最后返回事件。回复中的快照可能比随后到达的事件更新，client 按版本或状态次序合并，不假设二者的先后。
4. client 收到 `runtime.resync_required` 后按 `scopes` 重新查询当前状态，保留原订阅关系，具体行为见 [tui.md](tui.md#6-订阅与事件分发)。终态事件也可能被丢弃，所以有手动 Job 在跟踪时必须查询 `runtime.job.status`。
5. 未知事件 topic 在 client 解码层忽略并记录诊断，不进入领域状态；事件 topic 与错误码分属不同命名空间，不能当作错误码处理。

MVP1 相关事件与 scope：

| Topic | Scope | 客户端用途 |
| --- | --- | --- |
| `document.changed` | `Document(path)` | 当前文档失效、刷新 View/大纲/反链；`history_state=lagged` 作为警告 |
| `workspace.scan_updated` | `Workspace` | 可见路径集合变化（含数量不变的改名，250 ms 合并）后刷新文件树、分页、扫描覆盖提示与状态栏 |
| `workspace.config_changed` | `Workspace` | MVP1 仅刷新状态/提示；config 查询不在必需集 |
| `index.updated` / `index.failed` | `Workspace` | 刷新搜索/反链/索引状态与 View 诊断；自动任务完成也更新 `index.status` |
| `history.changed` | `Workspace` | MVP1 clients 不订阅；滞后提示的恢复见 [tui.md](tui.md#62-事件处理表) |
| `runtime.job.*` | `Job(job_id)` | 仅本会话手动索引任务进度、终态与失败提示；自动任务见 `index.status.task` |
| `runtime.resync_required` | `Session` | 按载荷列出的 scopes 重新同步客户端状态 |
| `runtime.session_closing` | `Session` | 退出或显示服务关闭提示 |

MVP1 无 `media.*` 事件；`View.media` 固定为空数组，公式/Mermaid/图片由 server 降级为
普通 `LineKind::Text` 行与 `Span`，client 按普通 View 行显示。

scope 匹配使用协议 `EventScope` 的精确语义：`Document(path)` 只匹配该路径，
`Workspace`/`Index`/`Session` 无 id，`Job(job_id)` 只匹配该 Job。订阅不自动扩展到
其他文档路径，TUI 必须在切换文档时显式更新订阅。

`workspace.scan_updated` 沿用现有载荷，client 不按文档数是否变化决定刷新。收到事件后重新读取
文件清单；分页期间 `scan_updated_at` 变化时丢弃已取的页并从第一页重读，重试上限见
[文件树的加载与刷新](tui-interaction.md#32-加载与刷新)。

## 7 Policy 设计

### 7.1 主体与能力

```rust
/// The only definition. `transport::Session` holds one after the handshake.
pub(crate) struct SessionContext {
    pub session_id: SessionId,
    pub workspace_id: WorkspaceId,
    pub principal: Principal,          // embedded client is Principal::User
    pub client_kind: ClientKind,       // Tui | Cli, from ClientInfo
    pub server_capabilities: BTreeSet<CapabilityId>,
    pub client_capabilities: BTreeSet<CapabilityId>,
}

pub(crate) enum PolicyError {
    UnknownPrimitive { id: PrimitiveId },
    PrincipalDenied { principal: Principal, primitive: PrimitiveId },
    CapabilityDenied { capability: CapabilityId, primitive: PrimitiveId },
    /// Not produced in MVP1: no primitive declares an ownership policy.
    OwnershipDenied { primitive: PrimitiveId },
    /// Not produced in MVP1: no primitive requires approval.
    ApprovalDenied { primitive: PrimitiveId },
}
```

MVP1 的 embedded 会话由 `Principal::User` 接入；`ClientKind::Tui` 与 `ClientKind::Cli`
都由 CLI 进程建立。`Principal::Agent`、`Mcp`、`Plugin` 在 MVP1 不建立客户端会话；policy
对非 `User` 主体拒绝普通客户端原语，避免绕过后续 host 边界。

两类能力分别协商，不能取两者的交集：

| 集合 | 含义 | `Welcome` 返回 |
| --- | --- | --- |
| `server_capabilities` | server 提供给 client 使用的能力 | server 支持的完整集合。缺少 `required_server_capabilities` 中任一项时握手失败，缺少 optional 项时 client 自行降级 |
| `client_capabilities` | client 声明自己具备、server 可以依赖的能力 | server 认识并接受的部分，不认识的忽略 |

MVP1 两个集合均为空，字段仍按协议协商，后续媒体或插件能力可以加入而不改变会话结构。

### 7.2 授权接口与规则

```rust
pub(crate) struct PolicyChecker {
    registry: Arc<PrimitiveRegistry>,
}

impl PolicyChecker {
    pub(crate) fn new(registry: Arc<PrimitiveRegistry>) -> Self;
    pub(crate) fn authorize(
        &self,
        session: &SessionContext,
        descriptor: &PrimitiveDescriptor,
    ) -> Result<(), PolicyError>;
    pub(crate) fn visible_descriptors<'a>(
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
的原语。MVP1 的会话主体只有 User，所有描述符都允许 User，因此结果等于整个目录，包括控制
原语。MVP1 的路由仍按请求中的原语 ID 查目录，不依赖目录顺序。

### 7.3 MVP1 授权结果

| 原语 | Principal | 访问 | 结果 |
| --- | --- | --- | --- |
| `runtime.hello` / `ping` / `status` / `catalog` / `subscribe` / `unsubscribe` / `cancel` / `job.*` | User | 控制 | 允许（受会话状态约束） |
| `workspace.status` | User | Read | 允许 |
| `document.list` / `metadata` / `outline` / `view` / `links` / `backlinks` | User | Read | 允许；`document.view` 写观察不在 policy 层 |
| `search.query` / `search.find` | User | Read | 允许 |
| `index.status` | User | Read | 允许 |
| `index.update` / `index.rebuild` | User | Write / Job | 允许；业务状态与 `index.busy` 由 index 服务判断 |
| 以上 12 个服务原语 | User 以外 | — | 全部返回 `permission.denied`，不进入 `dispatch` |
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

`ErrorReport` 到 `ErrorInfo` 的投影只有 `dispatch/error.rs` 中的 `report_to_error_info` 一份实现，`ReplySink` 收到的已经是投影后的 `Reply`。transport 的 `error.rs` 只为自己产生的错误构造回复：

```rust
pub(crate) fn runtime_error<T>(code: ErrorCode, details: Option<Value>) -> Reply<T>;
pub(crate) fn protocol_error<T>(error: ProtocolError) -> Reply<T>;
pub(crate) fn policy_error<T>(error: PolicyError) -> Reply<T>;
```

三者都通过 `dispatch/error.rs` 的同一函数确定 `retryable`。`Reply<T>` 的不变量（`ok=true`
时 `error=None`，`ok=false` 时 `error=Some`）在构造时校验，不手工拼装非法组合。

### 8.2 限制与降级

| 限制 | 传入方式 | transport/client 行为 |
| --- | --- | --- |
| `max_message_bytes` | `Welcome.limits` | 发送前裁剪/拒绝；超出映射 `protocol.limit_exceeded` |
| `max_inflight_requests` | `Welcome.limits` | 按请求槽计数，含已回复但未取走的请求；超出时立即返回 `runtime.overloaded`，client 先取走回复再退避重试 |
| `max_event_queue` | `Welcome.limits` | server 合并/溢出发 `runtime.resync_required`；client 重查 |
| `max_results` | `Welcome.limits` | client 限制 `PageRequest.limit`；超限 `protocol.limit_exceeded` |
| `max_view_lines` | `Welcome.limits` | TUI 限制 `viewport.height`；响应超限缩小高度重试 |
| 握手超时 | server 配置 | `runtime.handshake_timeout` 并关闭连接 |

## 9 生命周期与关闭

```text
start_embedded
  → 锁 / 恢复 / 注册服务 / 监听就绪
  → 后台初扫与索引构建
  → transport::start：端点处于 Handshaking，返回 EmbeddedClient
  → runtime.hello（不等待初扫与索引）→ Welcome → Active
  → 请求 / Job / 订阅
  → EmbeddedClient::close：会话结束，server 继续
  → ServerHandle::shutdown
       begin_drain：拒绝新请求，runtime.session_closing
       取消任务，等待各线程停止
       stop：端点 Closed，client 得到 Disconnected
       线程全部退出后释放工作区锁
```

`stop` 没有需要等待的线程，只切换状态、清空队列并唤醒等待中的 `poll` 与 `request_wait`。
锁由 `ServerHandle` 最后释放，transport 没有释放锁的途径。错误退出路径由 CLI 的 RAII guard
触发同一流程，见 [CLI 资源处理](cli.md#44-错误与资源处理)。

## 10 测试重点

- 握手：版本 major/minor、required/optional 原语与能力、TerminalProfile、重复
  hello、握手超时；
- 请求槽：上限设为 4，client 连续提交且不读取，全部回复到达后第 5 个请求仍得到
  `runtime.overloaded`，`responses` 长度不超过 4；每取走一条可以再提交一个。Job 的
  `Accepted` 未取走时同样占用槽。`Abandoned` 的请求在回复到达后释放槽，不出现在 `poll` 中；
  到期与回复同时发生时，要么返回回复，要么返回 `Timeout`，槽都只释放一次；
- 会话：重复 RequestId、乱序响应、generation 回传、超时；取消在途请求、回复已到达未取走、
  已取走、未知 ID 四种情形；`request_wait` 对带 warning/业务错误/服务端超时的合法回复保持 `Ok(reply)`，
  本地等待超时与断开返回 `Err(ClientError)`；等待期间到达的事件之后仍可由 `poll` 取得；
- 幂等键：处理中、已成功、可重试错误三种情形，以及不同会话使用相同键；
- Job：`JobSink` 在 `Accepted` 之前调用 `finish`、订阅前完成、订阅后完成；进度合并、
  取消、失败、会话关闭取消手动 Job、终态保留与淘汰；自动任务不进入 Job 表、无
  `runtime.job.*` 事件、`runtime.job.status` / `runtime.job.cancel` 返回
  `runtime.job_not_found`；
- 订阅/事件：scope/topic 过滤、同 scope 顺序、合并规则；用互不合并的事件触发溢出，核对溢出
  前后的队列长度、`runtime.resync_required` 最先到达且只有一条、`scopes` 含触发溢出的事件，
  随后关闭时 `runtime.session_closing` 仍能取得；`workspace.scan_updated` 覆盖数量不变改名
  与分页 `scan_updated_at` 变化；
- 锁：发布事件与 client 调用并发执行时不出现死锁，分派线程的 `publish` 不等待 client；
- 警告：`index.pinyin_unsupported` 在搜索、查找、状态的正常回复中独立保留；
- policy：User 允许列表、未知原语、能力缺失、非 User 主体、事件订阅过滤；
- 错误：`ErrorReport` 多错误投影、warnings 独立、协议错误码映射；
- 目录：两种启动方式下 `Welcome.primitives` 与 `runtime.catalog` 的 ID 相同；
- 关闭：client 关闭后 server 与自动任务继续、`shutdown` 唤醒等待中的 `request_wait`、
  重复关闭、先 `shutdown` 后 `close`、分派线程异常退出。

测试层次与环境见 [ci-testing.md](ci-testing.md)。
