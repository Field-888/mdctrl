# mdctrl-protocol 实现

> 文档状态：已确认 · 最后复核：2026-12-17

> 本文定义 mdctrl-protocol 的源代码组织、Rust 类型、公共 API、序列化规则、原语注册表与 wire 层编解码。字段语义与协议规则以设计文档为权威来源。

## 1 定位与实现边界

mdctrl-protocol 只实现 wire 契约。它提供 client、server、plugin 与 MCP 共用的消息、值模型、原语描述符与类型化编解码，不持有任何运行时状态。

| 内容 | 归属 |
| --- | --- |
| Rust 类型、标识与值模型、serde 映射 | protocol |
| 原语描述符、能力标识与描述符/注册表校验 | protocol |
| 请求、回复、事件的 wire 信封与类型化编解码 | protocol |
| 会话、请求表、Job 执行、订阅队列、流控与权限判断 | server |
| 策略执行、路径文件系统校验、持久化与事件发布 | server |
| 终端栅格化、退出码与用户文案 | client |

实现约定：

- crate 不依赖 `mdctrl-core`、`mdctrl-render` 或 `mdctrl-server`，不引入异步运行时、文件系统、网络与时钟操作。
- crate 开启 `#![forbid(unsafe_code)]`；公开方法不 panic，可失败操作统一返回 `Result<_, ProtocolError>` 或 `Result<_, ValidationError>`。
- 生产代码不使用 `unwrap` 与 `expect`；算术转换使用 `TryFrom` 或检查后的转换。
- 字段定义以 [base.md](base.md)、[runtime.md](runtime.md)、[domain.md](domain.md)、`domain/*.md` 与 [external.md](external.md) 为权威来源；本文不新增原语、事件或错误码，只固定 Rust 表达。
- `external.md` 不引入独立 wire 模块。plugin、MCP、Git、provider 与 media renderer 的适配位于 server 与各端口，复用本文定义的服务原语与领域类型。
- 公共 DTO 使用 `Serialize` 与 `Deserialize`；标识、路径、时间、值模型与带不变量的类型通过构造器、反序列化入口与 `Validate` 校验。
- Base64 编解码封装在 `base::binary` 内部，不向公共 API 暴露第三方类型。

## 2 crate 模块布局

```text
src/
  lib.rs
  error.rs
  ids.rs
  value.rs
  base/
    mod.rs
    path.rs
    version.rs
    time.rs
    range.rs
    error.rs
    reply.rs
    binary.rs
  runtime/
    mod.rs
    message.rs
    handshake.rs
    control.rs
    subscription.rs
    job.rs
    errors.rs
  domain/
    mod.rs
    common.rs
    workspace.rs
    document.rs
    view.rs
    search.rs
    index.rs
    history.rs
    health.rs
    write.rs
    media.rs
    agent.rs
    plugin.rs
  registry.rs
  codec.rs
  validate.rs
```

模块职责：

| 模块 | 内容 |
| --- | --- |
| `error.rs` | `Validate` trait、底层 `ValidationError` 与 `LimitKind`，无内部依赖 |
| `ids.rs` | 通用 ID、开放字符串标识（`PrimitiveId`、`EventTopic`、`CapabilityId`、`ErrorCode`）与开放字符串常量辅助 |
| `value.rs` | `Value` 与有限值/安全整数规则 |
| `base` | 路径、版本、时间、范围、`Reply`、`ErrorInfo`、`Warning`、`ProtocolError`、`Binary`、`protocol.*`/`internal` 错误码常量与 `PrimitiveKind`/`Access`/`Execution`/`ClientKind`/`Principal` 基础枚举 |
| `runtime` | 消息信封、握手、控制原语、订阅、Job、运行时事件与 `runtime::errors` 常量（含对 `protocol.*`/`internal` 的重导出） |
| `domain` | 各域服务原语载荷、域事件与域错误/事件常量 |
| `domain/common.rs` | 多个域共享的小型 wire 枚举：`HistoryState`、`LinkKind`、`Severity` |
| `registry` | 原语描述符、策略描述、`PrimitiveDescriptor::validate`、`Primitive`/`JobPrimitive` trait 与 `PrimitiveRegistry` |
| `codec` | JSON 编解码、类型化原语编解码与 Job 结果编解码 |
| `validate` | `ValueLimits`、跨字段校验辅助与限制检查函数，并重导出 `Validate` |

依赖方向：

- `error` 无内部依赖；`value`、`ids` 只依赖 `error` 与标准库/serde。
- `base` 依赖 `error`、`value` 与 `ids`；`base::error` 定义 wire 错误类型与 `protocol.*`/`internal` 错误码常量。
- `validate` 依赖 `error`、`value` 与 `base`；`runtime` 依赖 `error`、`value`、`ids` 与 `base`。
- `registry` 依赖 `error`、`ids` 与 `base`，不依赖 `validate`，也不反向依赖 `domain`；`Validate` trait 直接来自 `error`。各域模块依赖 `registry` 的描述符类型声明静态描述符。
- `domain` 依赖 `error`、`ids`、`value`、`base`、`runtime`、`registry` 与 `domain/common`。域间只允许必要的单向引用：`media -> view`、`plugin -> view`、`health -> index`；其余跨域共享值放在 `base` 或 `domain/common`，不形成模块环。
- `codec` 依赖 `error`、`value`、`ids`、`base`、`runtime` 与 `registry`；`lib.rs` 负责公开导出。

公开路径：

- crate root 导出基础值、消息信封、`Reply`、`ErrorInfo`、`Warning`、`ProtocolError`、`ValidationError`、`Validate`、`ValueLimits`、原语 trait 与注册表。
- `error.rs` 是 `Validate`/`ValidationError`/`LimitKind` 的定义处；`validate` 模块重导出 `Validate`，并提供 `check_value`、`check_message_size` 与 `check_result_count`。
- 域载荷通过 `domain::workspace`、`domain::document`、`domain::view` 等模块访问。
- 不提供 glob 前导；内部辅助类型、serde 访问器与错误实现细节保持私有或 `pub(crate)`。

## 3 标识与值类型

### 3.1 通用 ID

通用 ID 全部为独立 newtype，内部保存 `String`，字段私有：

```rust
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct WorkspaceId(String);
```

涉及 `RequestId`、`SessionId`、`WorkspaceId`、`JobId`、`SubscriptionId`、`ProposalId`、`HunkId`、`HistoryNodeId`、`ChangeId`、`ProvenanceId`、`RunId`、`ResourceId` 与 `PluginId`。ID 由内部宏生成，每个类型保留独立文档注释。

统一实现：

- `new(impl Into<String>) -> Result<Self, ValidationError>`、`TryFrom<String>` 与 `FromStr` 使用同一校验：非空、长度 1..=128 字节、ASCII；`FromStr::Err` 与 `TryFrom::Error` 使用 `ValidationError`。
- `Display`、`AsRef<str>` 与 `Borrow<str>`；不实现 `Deref<Target = str>`，避免把标识当作普通字符串传递。
- `Serialize` 为 JSON 字符串；`Deserialize` 经 `try_from` 走构造校验，非法字符串转为反序列化错误。
- 所有者语义不进入类型校验：`RequestId` 的会话内唯一性、`PluginId` 的格式与保留名冲突由 server 检查；`PluginId` 的通用长度/ASCII 校验由 protocol 完成。

### 3.2 开放字符串标识

`PrimitiveId`、`EventTopic`、`CapabilityId` 与 `ErrorCode` 使用带校验的开放字符串 newtype，并提供常量。内部保存 `Cow<'static, str>`，字段私有：运行时输入为 `Owned`，常量使用 `Borrowed<'static>`。统一提供 `new`、`TryFrom<String>`、`FromStr`、`Display`、`AsRef<str>` 与 `Borrow<str>`；serde 序列化为 JSON 字符串，反序列化经同一校验。新增错误码、事件或插件原语不要求改动枚举定义。

| 类型 | 校验与辅助 |
| --- | --- |
| `PrimitiveId` | 点分隔的非空 ASCII 段，段内使用小写字母、数字、下划线或连字符；`runtime.*` 为控制原语，其余为服务原语，`plugin.<plugin_id>.<command>` 为动态插件命令；提供 `plugin_command(&PluginId, &str) -> Result<Self, ValidationError>` 与 `is_control()` 辅助；`plugin_command` 校验 `PluginId` 与命令各为单个合法段后拼接 |
| `EventTopic` | 与 `PrimitiveId` 相同的点分隔段规则；`runtime.*` 事件与 `<domain>.*` 事件共用类型，按 topic 分派 |
| `CapabilityId` | 两段式 `area.feature`，两段均为合法的点分隔 ASCII 段；用于 server capability 与 client capability |
| `ErrorCode` | 字面量 `internal` 或两段式 `domain.condition`，段内使用小写字母、数字与下划线；`history.lagged` 在结构上合法，作为 `Warning.code` 使用 |

`AnchorId` 与 `BlockId` 是 wire 字符串标识，但不是 ASCII 标识：`AnchorId` 可包含 CJK 与 Unicode 字母，`BlockId` 为不透明字符串。两者校验非空、UTF-8、无控制字符，长度受消息大小与域限制约束，不重写渲染层的锚点生成规则。

常量组织：

- `base::error` 导出 `protocol.*` 与 `internal` 错误码常量；`runtime::errors` 导出 `runtime.*` 常量并重导出前者；常量类型为 `ErrorCode`。
- 每个域模块导出该域的 `errors` 与 `topics` 子模块；常量类型分别为 `ErrorCode` 与 `EventTopic`。`history.lagged` 作为警告码由 `domain::history::warnings` 导出，不进入错误族列表。
- 静态能力常量随声明侧的域模块或 `runtime` 模块导出；server capability 与 client capability 使用同一 `CapabilityId` 类型，归属由握手与描述符定义。
- 开放字符串常量由私有宏在编译期校验字面量后构造，失败时无法编译；运行时构造不绕过公开校验规则，也不使用 panic 初始化。

### 3.3 固定枚举

固定枚举表达取值集合稳定的协议分类。Rust 变体使用 PascalCase，wire 值统一使用 `snake_case` 字符串；`#[serde(rename_all = "snake_case")]` 或显式 `rename` 保证 wire 名称稳定。对 snake_case 转换不能得到预期名的变体使用显式 `rename`，例如 `ImageProtocol::ITerm2` 的 wire 名为 `iterm2`。

```rust
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    Read,
    Write,
}
```

实现规则：

- `PrimitiveKind`、`Access`、`Execution`、`ClientKind` 与 `Principal` 定义在 `base/mod.rs`，并由 crate root 重新导出。
- 各域状态、角色、原因与严重度枚举定义在所属域模块；跨域复用的 `Severity`、`LinkKind` 与 `HistoryState` 位于 `domain/common.rs`。
- 定义 `Unknown` 变体的兼容枚举（例如 `DocumentState`、`DocumentLifecycleState`、`HistoryHead` 状态、`WorktreeState` 与 `ThemeMode`）同时把 `Unknown` 作为业务值表达未知或覆盖缺口，并在反序列化时把未识别的 wire 字符串映射为 `Unknown`；`Unknown` 不被用于吞掉协议要求拒绝的其他非法输入。
- 未定义 `Unknown` 的固定枚举遇到未识别的 wire 字符串按 `protocol.invalid_message` 拒绝。需要保留未知扩展值的集合使用开放字符串 newtype，例如 `PrimitiveId`、`EventTopic`、`ErrorCode` 与 `StyleToken`。
- `StyleToken` 使用开放字符串 newtype，校验非空 ASCII 且无控制字符，不限制为已知集合；已知 token 常量由 `domain::view::tokens` 导出。反序列化不拒绝未知 token，client 对未知 token 回退到 `text` 并记录诊断，解码端不因未知 token 丢失整个 View。
- `PluginCapability` 是固定枚举，wire 值使用点分隔全名（`workspace.read` 等），与通用 `CapabilityId` 区分。

### 3.4 路径

`DocumentPath` 是工作区相对路径 newtype，内部保存 `String`，字段私有：

```rust
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct DocumentPath(String);
```

构造与反序列化共用校验：

- UTF-8，使用 `/` 分隔；长度不超过 `MAX_PATH_BYTES`（4096 字节）。
- 拒绝前导 `/`、空段、`.`、`..`、NUL、Windows 盘符与 UNC 前缀。
- 任一路径段按大小写无关比较为 `.mdctrl` 或 `.git` 时拒绝。
- 不解析符号链接、不访问文件系统，也不做目标存在性判断；这些检查由 server 结合工作区完成。
- 提供 `as_str()`、`segments()` 与 `parent()`/`file_name()` 等只读辅助；拼接与规范化继续走构造校验。

### 3.5 版本、时间与范围

| 类型 | 表示与约束 |
| --- | --- |
| `ProtocolVersion` | `major: u16` 与 `minor: u16`，wire 对象 `{ major, minor }`；握手比较由 server 使用该类型执行 |
| `WireSchemaVersion` | `u32` newtype；当前值为常量 `CURRENT` |
| `WorkspaceSchemaVersion` | `u32` newtype；具体版本由 server 定义并放进载荷 |
| `DocumentRevision` | `u64` newtype，单调序号由 server 分配 |
| `IndexVersion` | `u64` newtype，索引缺失时 wire 值可为 `0` |
| `ViewGeneration` | `u64` newtype；server 按不透明值回传 |
| `DocumentFingerprint` / `ConfigFingerprint` | 非空不透明 UTF-8 字符串 newtype，不做哈希算法解释，只支持相等比较 |
| `DocumentVersion` | `{ fingerprint: DocumentFingerprint, revision: DocumentRevision }`；提供按指纹比较的 `matches_fingerprint()` 辅助，exact 语义不比较 `revision` |
| `Timestamp` | 规范化的 RFC 3339 UTC 字符串，`Z` 后缀、毫秒精度；构造与解码校验格式，不做时区转换 |
| `DurationMs` / `ByteSize` | 非负 `u64` newtype，序列化为 JSON 数字；字段按域文档使用对应类型 |
| `SourcePosition` | 1-based `line` 与 `column`，`u32`；构造与解码校验两者均不为 0；列按 Unicode 标量计数 |
| `SourceSpan` | `{ start: SourcePosition, end: SourcePosition }`；构造与解码校验 `start <= end`，结束端为开后 |
| `Viewport` | `{ start_line: u32, height: u32, width: u32 }`；`start_line` 为 0-based 布局行，宽度以终端 Cell 为单位 |
| `PageRequest` | `{ offset: u32, limit: u32 }` |
| `PageInfo` | `{ truncated: bool, total: Option<u64> }` |
| `CoverageReason` | 固定枚举：`PermissionDenied`、`ReadFailed`、`RuleUnavailable`、`HistoryLagged`、`IndexUnavailable` |

### 3.6 通用值

`Value` 由 protocol 自有，不直接暴露 `serde_json::Value`：

```rust
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Integer(i64),
    Float(f64),
    String(String),
    Array(Vec<Value>),
    Object(BTreeMap<String, Value>),
}
```

实现规则：

- 整数限制在 JSON 安全范围 `-(2^53 - 1)..=(2^53 - 1)`；浮点必须为有限值，拒绝 NaN 与 Infinity。枚举变体公开，因此 `Serialize`、`Deserialize`、`Validate` 与 `check_value` 都检查数值规则，`Value::integer(i64)` 与 `Value::float(f64)` 提供带校验的构造辅助。
- 对象使用 `BTreeMap` 保存键，序列化顺序确定；协议比较不依赖对象键顺序。
- `Serialize` 输出普通 JSON 值；`Deserialize` 使用自定义 visitor 检查数值与嵌套结构。
- 值限制通过 `validate::check_value(value, &ValueLimits)` 执行；`ValueLimits` 包含最大深度、字符串字节数与集合长度，由 server 提供生效值。
- `Binary` 定义在 `base/binary.rs`，内部保存 `Vec<u8>`，JSON 序列化为标准 base64 字符串（带填充），embedded typed 通道直接传递原始字节。反序列化拒绝非法 base64；提供 `new`、`as_bytes`、`into_bytes` 与 `len` 等辅助。

## 4 `Reply`、错误与警告

### 4.1 `Reply<T>`

`Reply<T>` 是 wire 响应契约。字段保持私有以维护成功/失败不变量：

```rust
#[derive(Clone, Debug)]
pub struct Reply<T> {
    ok: bool,
    data: Option<T>,
    error: Option<ErrorInfo>,
    warnings: Vec<Warning>,
}
```

公开接口：

```rust
impl<T> Reply<T> {
    pub fn success(data: T) -> Self;
    pub fn failure(error: ErrorInfo) -> Self;
    pub fn with_warnings(self, warnings: Vec<Warning>) -> Self;
    pub fn is_ok(&self) -> bool;
    pub fn data(&self) -> Option<&T>;
    pub fn into_data(self) -> Option<T>;
    pub fn error(&self) -> Option<&ErrorInfo>;
    pub fn warnings(&self) -> &[Warning];
    pub fn validate(&self) -> Result<(), ValidationError>;
}
```

序列化与不变量：

- `ok` 始终输出；`data` 与 `error` 为 `None` 时省略，读取时缺省与 `null` 均表示 `None`；`warnings` 始终为数组，空数组保留。
- 不变量：`ok = true` 时 `error` 必须为空；`ok = false` 时 `error` 必须存在。`data` 可缺省，`warnings` 与成功、失败正交，不参与 `ok` 判断。
- 构造器不产生非法组合：`success` 设置 `data = Some`、`error = None`；`failure` 设置 `data = None`、`error = Some`。
- `base/reply.rs` 内定义私有 `ReplyWire<T>` 镜像 wire 字段（`ok`、`data?`、`error?`、`warnings`），`Reply<T>` 在其上实现 `Serialize`/`Deserialize`，公共 API 不暴露辅助类型；`Deserialize` 解码后立即执行与 `validate()` 相同的不变量检查，非法组合转为反序列化错误，codec 映射为 `protocol.invalid_message`。`validate()` 保留给跨层构造检查；`impl<T: Validate> Validate for Reply<T>` 校验不变量并在 `data` 为 `Some` 时校验内层载荷。

### 4.2 错误与警告

```rust
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ErrorInfo {
    pub code: ErrorCode,
    pub message: String,
    pub retryable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Warning {
    pub code: ErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}
```

- `ErrorCode` 的 `retryable` 语义由错误码定义；protocol 不另建第二份重试表，`ErrorInfo.retryable` 按契约填充。
- 多错误在 `details` 中使用 `related` 数组：第一条为 primary `ErrorInfo`，其余条目与 `ErrorInfo` 同构；`base::error` 提供读写辅助，不改变 details 的 `Value` 表示。
- `history.lagged` 是 `Warning.code` 的合法值，不属于错误族。
- 错误码常量按 `protocol`、`runtime`、`workspace`、`path`、`document`、`history`、`write`、`index`、`health`、`agent`、`permission`、`plugin`、`provider`、`media` 与 `internal` 分组导出；`internal` 使用单独允许的错误码形式。

### 4.3 protocol 内部错误

`error.rs` 无内部依赖，定义 `Validate` trait 与底层校验错误：

```rust
pub trait Validate {
    fn validate(&self) -> Result<(), ValidationError>;
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LimitKind {
    MessageBytes,
    PathBytes,
    QueryChars,
    ResultCount,
    MetadataBytes,
    ResourceBytes,
    ViewLines,
    ValueDepth,
    ValueStringBytes,
    ValueCollectionLen,
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ValidationError {
    #[error("{message}")]
    Invalid { message: String },
    #[error("limit exceeded: {kind:?}")]
    LimitExceeded { kind: LimitKind },
}
```

`LimitKind` 使用 `snake_case` 序列化，出现在描述符 `limits` 中。`base/error.rs` 定义 `ErrorInfo`、`Warning`、`ProtocolError` 与 `protocol.*`/`internal` 错误码常量；`runtime::errors` 只定义 `runtime.*` 常量并重导出协议级常量与 `internal`，不重复定义错误类型。`ProtocolError` 定义如下：

```rust
#[derive(Debug, thiserror::Error)]
pub enum ProtocolError {
    #[error("invalid message: {message}")]
    InvalidMessage { message: String },
    #[error("unsupported primitive: {primitive}")]
    UnsupportedPrimitive { primitive: PrimitiveId },
    #[error("limit exceeded: {kind:?}")]
    LimitExceeded { kind: LimitKind },
    #[error("serialization failed: {source}")]
    Serialization {
        #[source]
        source: Box<dyn std::error::Error + Send + Sync + 'static>,
    },
    #[error(transparent)]
    Validation(#[from] ValidationError),
}
```

- `ValidationError` 用于类型构造、值校验与跨字段校验；不携带 wire 的 `message`、`retryable` 或 `hint`。
- `ProtocolError::code()` 将错误映射为 `ErrorCode`：`InvalidMessage`、`Serialization` 与 `Validation(ValidationError::Invalid { .. })` 映射为 `protocol.invalid_message`；`UnsupportedPrimitive` 映射为 `protocol.unsupported_primitive`；`LimitExceeded` 与 `Validation(ValidationError::LimitExceeded { .. })` 映射为 `protocol.limit_exceeded`。
- `ProtocolError::into_error_info()` 生成英文技术信息与稳定错误码，`retryable` 对上述协议错误均为 `false`；protocol 不生成用户文案、日志或 CLI 退出码。
- 内部错误通过 `#[source]` 保留底层原因，`ErrorInfo.details` 只包含可公开的结构化信息。

## 5 消息信封与 serde 实现

### 5.1 信封类型

```rust
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request<P> {
    pub id: RequestId,
    pub primitive: PrimitiveId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<RequestMeta>,
    pub payload: P,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Response<P> {
    pub id: RequestId,
    pub primitive: PrimitiveId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<ResponseMeta>,
    pub reply: Reply<P>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Event<P> {
    pub topic: EventTopic,
    pub scope: EventScope,
    pub payload: P,
}
```

- 类型化形式用于 crate 内部与 embedded typed channel；wire 边界使用别名：

```rust
pub type WireRequest = Request<Value>;
pub type WireResponse = Response<Value>;
pub type WireEvent = Event<Value>;
```

- `RequestMeta` 包含 `generation: Option<ViewGeneration>`、`timeout_ms: Option<DurationMs>` 与 `idempotency_key: Option<String>`；可选字段为 `None` 时省略，读取时缺省与 `null` 均映射为 `None`。`idempotency_key` 存在时由 `Validate` 校验非空且无控制字符。`ResponseMeta` 只包含 `generation: Option<ViewGeneration>`。
- `Request`/`Response`/`Event`、`RequestMeta` 与 `ResponseMeta` 实现 `Validate`：信封委托载荷与 `Reply` 校验，元数据校验自身可选字段约束。
- 非可选字段缺失或类型不符按 `protocol.invalid_message` 拒绝；对象忽略未知字段；载荷中不出现注释，解析拒绝尾随数据。
- 所有字段名与枚举值保持 `snake_case`；`Event<P>` 的 `payload` 使用具体事件类型；`WireEvent` 的 `payload` 为 `Value`，由事件 topic 对应类型在 server 事件分发层解码。

### 5.2 事件范围

`EventScope` 表达 `EventScope { kind, id? }` 的 wire 形状：

```rust
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum EventScope {
    Session,
    Workspace,
    Document(DocumentPath),
    Index,
    Health,
    Job(JobId),
    Agent(RunId),
    Plugin(PluginId),
}
```

- serde 邻接标签直接生成 `{ "kind": "...", "id": "..." }` 形状；无 id 的变体（`session`、`workspace`、`index`、`health`）省略 `id`，带 id 的变体使用对应的强类型 `DocumentPath`、`JobId`、`RunId` 或 `PluginId`。
- wire 形状保持 `kind` 与 `id` 两个字段；不引入自定义外部标签结构。
- 未知 scope kind 按 `protocol.invalid_message` 拒绝；未知事件 topic 在事件分发层忽略，不进入领域状态。

### 5.3 编解码入口

`codec` 模块提供通用 JSON 编解码与类型化原语编解码，不实现分帧、连接或会话关联：

```rust
pub fn encode_json<T: Serialize>(value: &T) -> Result<Vec<u8>, ProtocolError>;
pub fn decode_json<T: DeserializeOwned + Validate>(input: &[u8]) -> Result<T, ProtocolError>;

pub fn encode_value<T: Serialize>(value: &T) -> Result<Value, ProtocolError>;
pub fn decode_value<T: DeserializeOwned + Validate>(value: &Value) -> Result<T, ProtocolError>;
```

- `encode_json` 输出 UTF-8、无 BOM、无尾随换行的 JSON 字节；`decode_json` 只接受单个完整 JSON 值，拒绝尾随数据与注释。JSON 由 `serde_json` 处理：编码失败包装为 `ProtocolError::Serialization`，解析失败或类型不符转换为 `ProtocolError::InvalidMessage`，`Validate` 失败保留为 `ProtocolError::Validation`；不向公共 API 暴露 `serde_json` 类型。
- `decode_json`/`decode_value` 要求目标类型实现 `Validate`，在反序列化后调用一次；不存在“存在时调用”的特化分支。
- 消息大小、查询长度与结果数量由 server 在传输与服务层调用 `validate` 辅助检查；codec 不持有全局上限，也不在编码时静默截断。
- serde 负责字段名、枚举字符串与可选字段；需要值域约束的字段（ID、`DocumentPath`、`Timestamp`、`SourcePosition`、`SourceSpan`、`Value` 数值）在类型自身的 `Serialize`/`Deserialize` 中校验。
- embedded typed 通道直接传递类型化 DTO，不再经 JSON 中转；两条路径共享字段类型与语义。

## 6 原语描述符、注册表与 wire 分派

### 6.1 描述符

```rust
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PrimitiveDescriptor {
    pub id: PrimitiveId,
    pub kind: PrimitiveKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<Access>,
    pub execution: Execution,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<PayloadType>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<PayloadType>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<ErrorCode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<EventTopic>,
    pub policy: Policy,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limits: Vec<LimitKind>,
    pub since: ProtocolVersion,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deprecated: Option<Deprecation>,
}
```

- `PayloadType` 是非空 ASCII 类型名 newtype；空载荷使用 `()` 对应省略的 `input`/`output`，不写出 `null`。
- `Policy` 描述 principal 集合、所需能力、审批与归属约束：

```rust
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Policy {
    pub principals: Vec<Principal>,
    pub capabilities: Vec<CapabilityId>,
    pub approval: ApprovalPolicy,
    pub ownership: OwnershipPolicy,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalPolicy {
    None,
    UserApproval,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnershipPolicy {
    None,
    ProposalOwner,
    RunOwner,
}
```

- `Policy` 是描述性元数据，不执行权限判断；server 在调用前按会话、能力与归属检查。
- `limits` 只列出该原语涉及的 `LimitKind`；生效数值由 `RuntimeLimits` 与 server 配置提供。
- `Deprecation` 派生 `Serialize`/`Deserialize`，包含 `since: ProtocolVersion`、`replacement: Option<PrimitiveId>` 与 `message: Option<String>`，可选字段为 `None` 时省略；不改变旧原语仍可调用的语义。
- 静态描述符在域模块中以 `static ...: LazyLock<PrimitiveDescriptor>` 构造（含 `Vec` 字段，不能用 `const`），避免重复分配，并保持 ID、输入输出类型名与错误/事件列表一致。
- `PrimitiveDescriptor::validate(&self) -> Result<(), ValidationError>` 执行第 9 节的无状态描述符校验：字段形状、命名空间与 kind/access/execution 一致性、策略字段、重复项以及动态插件描述符形式。

### 6.2 原语注册表

`registry.rs` 定义 `PrimitiveRegistry`，内部按 `PrimitiveId` 有序保存描述符：

```rust
#[derive(Clone, Debug, Default)]
pub struct PrimitiveRegistry {
    entries: BTreeMap<PrimitiveId, PrimitiveDescriptor>,
}

impl PrimitiveRegistry {
    pub fn new() -> Self;

    pub fn register(
        &mut self,
        descriptor: PrimitiveDescriptor,
    ) -> Result<(), ValidationError>;

    pub fn unregister(
        &mut self,
        id: &PrimitiveId,
    ) -> Option<PrimitiveDescriptor>;

    pub fn get(
        &self,
        id: &PrimitiveId,
    ) -> Option<&PrimitiveDescriptor>;

    pub fn descriptors(
        &self,
    ) -> impl Iterator<Item = &PrimitiveDescriptor> + '_;

    pub fn catalog(&self) -> Vec<PrimitiveDescriptor>;
}
```

- `new` 返回空注册表；`descriptors` 按键序只读迭代，`catalog` 克隆按键序排列的描述符用于 `Catalog.primitives`。
- `register` 先调用 `descriptor.validate()`，再拒绝已存在的 `id`（返回 `ValidationError::Invalid`），通过后插入；`unregister` 移除并返回描述符，未知 ID 返回 `None`；`get` 只读查询。
- 职责划分：`PrimitiveDescriptor::validate()` 只做与注册表状态无关的字段与动态插件描述符校验；`PrimitiveRegistry` 只额外负责 ID 唯一性、存储与有序目录；`PluginId` 格式/保留名、插件生命周期、manifest 与授权由 server 负责。
- 静态描述符不自动进入注册表：提供原语的模块（`runtime` 与各 `domain::*`）导出只读描述符集合（例如 `pub fn descriptors() -> &'static [&'static PrimitiveDescriptor]`）；server 启动时收集这些集合逐个调用 `register`，插件命令在插件进入 `Ready` 时由 server 构造描述符并调用 `register`，停用或移除时调用 `unregister`。
- `PrimitiveRegistry` 不持有全局静态可变状态；注册、注销与目录生成由 server 串行协调，协议层不提供进程级单例。

### 6.3 原语 trait 与静态类型映射

```rust
pub trait Primitive {
    type Request: Serialize + DeserializeOwned + Validate + 'static;
    type Reply: Serialize + DeserializeOwned + Validate + 'static;

    fn descriptor() -> &'static PrimitiveDescriptor;
}

pub trait JobPrimitive: Primitive {
    type Result: Serialize + DeserializeOwned + Validate + 'static;
}
```

- 每个内置原语由一个单元类型实现 `Primitive`，关联请求/回复 DTO，并通过 `descriptor()` 关联静态描述符；标记类型与关联 DTO 随所属域模块公开。
- `Job` 原语的 `Primitive::Reply` 是 `Accepted`（Job 启动回复），`JobPrimitive::Result` 是最终结果；`index.update` 与 `index.rebuild` 关联 `IndexJobResult`，`agent.run` 关联 `AgentRun`。
- 插件动态命令没有逐命令的静态 Rust 标记类型，统一使用 `PluginCommandRequest` 与 `PluginCommandResult` 作为请求/回复 DTO，自定义载荷字段使用 `Value`；其描述符以 `plugin.<plugin_id>.<command>` 动态注册。generic codec 可配合这两个 DTO 编解码。
- `Primitive` 与 `JobPrimitive` 定义在 `registry.rs`，`descriptor()` 返回静态描述符引用，不持有运行时状态。

### 6.4 类型化 wire 编解码

```rust
pub fn encode_request<P: Primitive>(
    request: Request<P::Request>,
) -> Result<WireRequest, ProtocolError>;

pub fn decode_request<P: Primitive>(
    wire: &WireRequest,
) -> Result<Request<P::Request>, ProtocolError>;

pub fn encode_response<P: Primitive>(
    response: Response<P::Reply>,
) -> Result<WireResponse, ProtocolError>;

pub fn decode_response<P: Primitive>(
    wire: &WireResponse,
) -> Result<Response<P::Reply>, ProtocolError>;

pub fn encode_job_result<P: JobPrimitive>(
    result: P::Result,
) -> Result<Value, ProtocolError>;

pub fn decode_job_result<P: JobPrimitive>(
    job: &JobInfo,
) -> Result<P::Result, ProtocolError>;
```

实现规则：

- `encode_request`/`decode_request` 校验信封 `primitive` 与 `P::descriptor().id` 一致；请求载荷经 `Value` 编码/解码，并在编码前或解码后调用 `Validate`。
- `encode_response`/`decode_response` 校验信封原语一致，并在 `Reply<P::Reply>` 与 `Reply<Value>` 之间映射 `data`、`ok`、`error` 与 `warnings`，保留信封 `id`、`meta` 与 `primitive`；`Reply` 不变量由类型自身维护。
- `decode_job_result` 校验 `job.primitive` 与 `P::descriptor().id` 一致并读取 `job.result`，结果为 `None` 时返回 `invalid_message`；`encode_job_result` 校验结果后编码为 `Value`。
- 解码失败统一映射：原语不一致、类型错误或缺失结果载荷为 `invalid_message`，超过限制为 `limit_exceeded`；非本原语的未知 ID 由 server 查注册表后返回 `unsupported_primitive`。
- Job 结果载荷使用 `Value` 承载并按 `JobInfo.primitive` 解码，避免为异构结果引入全局无类型枚举；`JobInfo` 的状态转换与结果生命周期由 server 管理。

### 6.5 原语与 Job 类型

- 握手与目录控制原语：`runtime.hello`、`runtime.ping`、`runtime.status`、`runtime.catalog`、`runtime.subscribe`、`runtime.unsubscribe`、`runtime.cancel`、`runtime.job.status`、`runtime.job.cancel`。
- `runtime.hello` 的请求 `Hello` 与回复 `Welcome` 属于唯一在握手阶段可调用的原语；描述符为 `Control` / `Unary`。
- `runtime.subscribe` / `runtime.unsubscribe` 管理订阅；`runtime.cancel` 取消进行中的请求；`runtime.job.status` / `runtime.job.cancel` 管理 Job。
- 服务原语按域在对应模块声明描述符。`Execution::Job` 的回复统一为 `Accepted { job_id }`，最终结果通过 `JobInfo` 与 `JobInfo.result` 读取；`Execution::Subscription` 只表示该原语通过 runtime 订阅投递事件，不新增协议消息类型。
- 插件管理原语使用保留的 `plugin.list`、`plugin.install`、`plugin.remove`、`plugin.doctor`、`plugin.enable`、`plugin.disable` 描述符；插件命令描述符由 server 动态注册与注销。

## 7 运行时载荷模块

### 7.1 握手

`runtime::handshake` 定义：

- `Hello { protocol: ProtocolVersion, wire_schema_version: WireSchemaVersion, client: ClientInfo, required_primitives: Vec<PrimitiveId>, optional_primitives: Vec<PrimitiveId>, required_server_capabilities: Vec<CapabilityId>, optional_server_capabilities: Vec<CapabilityId>, client_capabilities: Vec<CapabilityId>, terminal: TerminalProfile }`。
- `Welcome { protocol: ProtocolVersion, wire_schema_version: WireSchemaVersion, session_id: SessionId, server: ServerInfo, workspace: WorkspaceInfo, principal: Principal, primitives: Vec<PrimitiveId>, server_capabilities: Vec<CapabilityId>, client_capabilities: Vec<CapabilityId>, limits: RuntimeLimits }`。
- `ClientInfo { kind: ClientKind, name: String, version: String }`、`ServerInfo { name: String, version: String }`、`WorkspaceInfo { workspace_id: WorkspaceId, schema_version: WorkspaceSchemaVersion, display_name: String }`。
- `TerminalProfile { width: u32, height: u32, cell_width_px: Option<u32>, cell_height_px: Option<u32>, color_depth: ColorDepth, image_protocol: ImageProtocol, theme_mode: ThemeMode }`，配套枚举 `ColorDepth`（`Mono`、`Ansi16`、`Ansi256`、`TrueColor`）、`ImageProtocol`（`None`、`HalfBlock`、`Kitty`、`Sixel`、`ITerm2`）与 `ThemeMode`（`Light`、`Dark`、`Unknown`）。
- `RuntimeLimits { max_message_bytes: ByteSize, max_inflight_requests: u32, max_event_queue: u32, max_results: u32, max_view_lines: u32 }`；具体生效值由 server 填写。

握手载荷的集合字段保留协议顺序；重复项、协商与不兼容判断由 server 执行。`Hello` 与 `Welcome` 的空集合以 JSON 数组表示。`ThemeMode::Unknown` 按兼容枚举规则处理未知 wire 值。

### 7.2 控制原语

`runtime::control` 定义：

- `Pong { server_time: Timestamp }`。
- `ServerStatus { protocol_version: ProtocolVersion, server: ServerInfo, uptime_ms: DurationMs, session_count: u32, limits: RuntimeLimits, server_capabilities: Vec<CapabilityId> }`。
- `Catalog { primitives: Vec<PrimitiveDescriptor>, server_capabilities: Vec<CapabilityId> }`。
- `Subscribe { scopes: Vec<EventScope>, topics: Option<Vec<EventTopic>> }`、`Subscribed { subscription_id: SubscriptionId, scopes: Vec<EventScope>, topics: Vec<EventTopic> }`、`Unsubscribe { subscription_id: SubscriptionId }`、`Unsubscribed { subscription_id: SubscriptionId }`。
- `CancelRequest { request_id: RequestId }`、`CancelResult { request_id: RequestId }`。
- `JobStatusRequest { job_id: JobId }`、`JobCancelRequest { job_id: JobId }`。
- `Accepted { job_id: JobId }` 作为 Job 启动回复。

`Catalog.primitives` 由 `PrimitiveRegistry` 按 `PrimitiveId` 排序输出；动态插件原语在注册后进入目录，注销后从目录移除。空请求载荷使用空结构体并序列化为 `{}`。

### 7.3 Job 与运行时事件

`runtime::job` 定义：

- `JobState`：`Queued`、`Running`、`Cancelling`、`Succeeded`、`Failed`、`Cancelled`。
- `JobProgress { done: u64, total: Option<u64>, message: Option<String> }`；`done` 与 `total` 使用无符号整数，`message` 为可选说明。
- `JobInfo { job_id: JobId, primitive: PrimitiveId, state: JobState, progress: JobProgress, result: Option<Value> }`；`result` 通过 `codec::decode_job_result::<P>(job)` 按 `primitive` 解码。
- 运行时事件 topic 常量：`runtime.session_closing`、`runtime.resync_required`、`runtime.job.queued`、`runtime.job.progress`、`runtime.job.cancelling`、`runtime.job.completed`、`runtime.job.failed`、`runtime.job.cancelled`。
- 事件载荷类型在 `runtime::job` 与 `runtime::control` 中定义；`runtime.resync_required` 携带受影响 scope 列表，`runtime.session_closing` 与 Job 生命周期事件使用各自事件 DTO，不新增设计文档之外的字段。

`runtime::errors` 导出 [runtime.md](runtime.md) 运行时错误表中的 `runtime.*` 常量并重导出 `protocol.*` 与 `internal`；`internal` 与各域错误码共享 `ErrorCode` 类型。

## 8 服务原语域模块

各域模块实现请求、回复、事件、辅助枚举、描述符与静态错误/事件/能力常量；字段语义保持设计文档定义，不重复定义底层基础值。

| 模块 | 主要类型与共享关系 |
| --- | --- |
| `domain::workspace` | `WorkspaceState`、`WorkspaceStatus`、`ScanSummary`、`ScanState`、`ScanFailedRegion`、`LockInfo`、`LockMode`、`ConfigView`、`ConfigLayer`、`ConfigLayerView`、`ConfigSetRequest`、`ConfigChange`、`ConfigChangeOp`、`ConfigSetResult`、`WorkspaceConfigChangedEvent`、`WorkspaceScanUpdatedEvent`；使用 `ConfigFingerprint`、`CoverageReason`、`Timestamp` |
| `domain::document` | `DocumentState`、`DocumentLifecycleState`、`DocumentLifecycle`、`DocumentSummary`、`DocumentMetadata`、`DocumentListRequest`、`DocumentListReply`、`DocumentViewRequest`、`DocumentOutline`、`OutlineNode`、`DocumentLink`、`DocumentLinks`、`DocumentBacklinks`、`Backlink`、`DocumentChangedEvent`、`DocumentChangedReason`；使用共享 `LinkKind` 与 `HistoryState` |
| `domain::view` | `View`、`ViewLine`、`LineKind`、`Span`、`ViewLink`、`StyleToken`、`MediaDescriptor`、`MediaKind`、`MediaState`、`MediaExtent`、`MediaFallback`、`ViewDiagnostic`；`ViewDiagnostic.severity` 使用共享 `Severity`，样式、媒体与诊断类型被 media、plugin 与 server 投影复用；`StyleToken` 为开放字符串类型 |
| `domain::search` | `SearchQueryRequest`、`SearchQueryReply`、`SearchFindRequest`、`SearchFindReply`、`SearchHit`、`SearchSnippet`、`FindHit`；使用 `DocumentPath`、`IndexVersion` 与分页类型 |
| `domain::index` | `IndexState`、`IndexTaskKind`、`IndexStatus`、`IndexTask`、`IndexCoverage`、`IndexJobResult`、`IndexStatusRequest`、`IndexUpdateRequest`、`IndexRebuildRequest`、`IndexUpdatedEvent`、`IndexFailedEvent`；Job 原语结果关联 `IndexJobResult` |
| `domain::history` | `DocHistoryTree`、`DocHistoryNode`、`HistoryHead`、`HistoryNodeRole`、`HistoryNodeKind`、`HistoryNodeStatus`、`HistoryNodeStatusReason`、`HistoryChange`、`HistoryChangeSource`、`GitAnchor`、`GitRef`、`GitRefKind`、`WorktreeState`、`Provenance`、`ProvenanceOperation`、`ProvenanceStatus`、`ProvenanceContext`、`IdentityLink`、`IdentityLinkKind`、`IdentityEvidence`、`HistoryView`、`HistorySummaryRequest`、`HistorySummary`、`HistoryTreeRequest`、`HistoryTreeReply`、`HistoryNodeRequest`、`HistoryNodeDetail`、`HistoryChangesRequest`、`HistoryChangesReply`、`HistoryProvenanceRequest`、`HistoryChangedEvent`、`HistoryChangedReason`；`HistoryState` 由 `domain/common` 定义并在此重导出 |
| `domain::health` | `HealthCheckRequest`、`HealthReport`、`HealthScope`、`HealthCoverage`、`HealthUnchecked`、`HealthSummary`、`HealthFinding`、`HealthRuleId`、`HealthUpdatedEvent`；`Severity` 来自共享类型，`IndexCoverage` 引用 `domain::index::IndexCoverage`；`HealthRuleId` 为开放字符串 newtype（非空小写 ASCII 段，允许连字符），提供四条规则常量，未知规则由 server 返回 `health.rule_not_found` |
| `domain::write` | `WriteProposeRequest`、`WriteApproveRequest`、`WriteRejectRequest`、`WriteWithdrawRequest`、`WriteUndoRequest`、`WriteGetRequest`、`WriteListRequest`、`WriteListReply`、`Proposal`、`ProposalKind`、`ProposalStatus`、`ProposalConflict`、`ConflictReason`、`ProposalSummary`、`DiffHunk`、`DiffLine`、`DiffLineKind`、`ProposalChangedEvent`；`UndoEntry` 属于 server 内存模型，不定义 protocol 类型 |
| `domain::media` | `MediaReadRequest`、`MediaReadReply`、`MediaReadyEvent`、`MediaFailedEvent`；复用 view 域的 `MediaDescriptor`、`MediaExtent`、`MediaFallback` 与 `MediaKind`，字节载荷使用 `Binary` |
| `domain::agent` | `AgentRunRequest`、`AgentGetRequest`、`AgentWorkflow`、`AgentRun`、`AgentProgress`、`AgentProgressPhase`、`AgentReference`、`AgentReport`、`AgentProgressEvent`；`state` 复用 `JobState`，`error` 使用 `ErrorInfo`，Job 结果关联 `AgentRun` |
| `domain::plugin` | `PluginManifest`、`PluginContribution`、`PluginContributionKind`、`PluginCapability`、`PluginState`、`PluginCommandRequest`、`PluginCommandResult`、`PluginView`、`PluginBlock`、`PluginBlockKind`、`PluginSpan`、`PluginStatusEvent`、`PluginSummary`、`PluginListReply`、`PluginInstallRequest`、`PluginRemoveRequest`、`PluginDoctorRequest`、`PluginDoctorReport`；插件视图链接与 `PluginSpan` 样式复用 view 域类型 |

各域实现约束：

- 请求与回复类型按原语组织；同一原语的可选字段使用 `Option<T>` 并省略 `None`。空载荷使用空结构体并序列化为 `{}`。
- 所有域共享 `DocumentPath`、`DocumentVersion`、`DocumentFingerprint`、`IndexVersion`、`SourcePosition`、`SourceSpan`、`PageRequest`、`PageInfo`、`Timestamp`、`ErrorInfo`、`Value` 与 `Binary`，不在域内复制基础类型。
- `domain::view` 的 `StyleToken` 已知 token 常量覆盖 `text`、`muted`、`accent`、`link`、`code`、`heading1`–`heading6`、`quote`、`table_header`、`marker`、`success`、`warning`、`danger`、`diagnostic_error`、`diagnostic_warning` 与 `diagnostic_info`。
- `MediaFallback` 的代数联合使用外部标签的 snake_case 表示：`{"text": "..."}` 与 `{"source": "..."}`；其他带载荷且未在域文档定义显式 wire 形状的联合类型遵循同一约定。
- `Provenance` 仅在 history 域定义；write、agent 与 plugin 的 DTO 只引用 `ProvenanceId`，或把 `provider`、`model`、`plugin_*`、`run_id`、`context` 等字段交给 history 的 `Provenance` 承载，不重复定义溯源结构。
- `Write` 域的提案创建、审批、拒绝、撤回、撤销与查询回复复用 `Proposal`；`write.get` 返回完整 `Proposal`，`write.list` 返回 `ProposalSummary` 与分页信息。
- `AgentRun.state` 与 `JobState` 使用同一枚举类型，`AgentRun.error` 与 `MediaFailedEvent.error` 使用 `ErrorInfo`。
- 插件管理原语与命令原语共享 `PrimitiveDescriptor`；插件命令描述符的 `input`/`output` 类型名为 `PluginCommandRequest`/`PluginCommandResult`，其自定义载荷使用 `Value`。
- `PluginCapability` 的五项固定值与 `CapabilityId` 的开放能力标识不混用。
- 各域只负责自己的 DTO 与描述符；权限、状态转换、资源存在性、索引/历史一致性与事件发布由 server 实现。

## 9 校验实现

`Validate` trait 定义在无内部依赖的 `error.rs`（见 4.3）；`validate.rs` 重导出 `Validate` 并提供带上下文的限制检查：

```rust
pub use crate::error::Validate;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ValueLimits {
    pub max_depth: u32,
    pub max_string_bytes: ByteSize,
    pub max_collection_len: u32,
}

pub fn check_value(value: &Value, limits: &ValueLimits) -> Result<(), ValidationError>;
pub fn check_message_size(bytes: usize, max: ByteSize) -> Result<(), ValidationError>;
pub fn check_result_count(count: usize, max: u32) -> Result<(), ValidationError>;
```

`Validate` 是无上下文的结构与跨字段校验，只检查类型不变量和 wire 形状；需要 server 生效上限的检查由 server 调用 `check_value`、`check_message_size` 与 `check_result_count` 完成。`check_value` 检查嵌套深度、字符串与对象键的字节数、数组与对象元素数量，并映射到对应的 `LimitKind`。`error.rs` 不依赖 `base`/`value`/`validate`，因此 `base` 中的 `Reply`、`Value` 等类型可以直接实现 `Validate`，不会形成模块环。

校验层次：

1. **类型级校验**：ID、开放字符串、`DocumentPath`、`Timestamp`、`SourcePosition`、`SourceSpan`、`Value` 数值、`Binary` 与 `Reply` 在构造/反序列化入口检查不变量；`DocumentVersion` 使用已校验的组件类型。`Value` 因枚举变体公开，其 `Serialize` 与 `Validate` 也拒绝非法数值。
2. **跨字段校验**：请求、回复、事件与元数据 DTO 实现 `Validate`，只检查设计文档明确规定的 wire 约束：
   - `DocumentViewRequest` 的 `source_position` 与 `source_span` 最多提供一个；
   - `ConfigSetRequest` 中同一路径只出现一次，`ConfigChange` 的 `Set` 携带 `value`、`Unset` 省略 `value`；
   - `WriteApproveRequest.hunks` 存在时非空；
   - `AgentRunRequest` 的 `Analyze` 与 `Review` 至少提供一个目标文档；
   - `RequestMeta` 的 `idempotency_key` 非空且无控制字符；
   - `Subscribe` 的 scope 列表与 topic 列表保持结构完整，重复项检查由 server 执行；
   - `Hello`/`Welcome` 的集合字段重复项、协商与不兼容由 server 校验，protocol 不重新定义协商。
3. **描述符校验**：`PrimitiveDescriptor::validate()` 负责无状态字段校验：`kind` 与命名空间一致（`runtime.*` 为 `Control`，其余为 `Service`）、`Service` 必须有 `access`、`Control` 不携带 `access`、`Control` 不允许 `Job` 执行方式、`Policy` 字段合法（`principals` 与 `capabilities` 无重复，`Service` 的 `principals` 非空）、`errors`/`events`/`limits` 不重复；插件动态原语还校验 `plugin.<plugin_id>.<command>` 三段形式，并要求 `input`/`output` 类型名为 `PluginCommandRequest`/`PluginCommandResult`。`PrimitiveRegistry::register` 在调用 `validate()` 后负责 ID 唯一性检查、存储与目录状态；`unregister` 返回被移除的描述符或 `None`。
4. **限制校验**：`LimitKind` 覆盖消息大小、路径、查询串、结果数量、元数据、媒体资源、视图行数与 `Value` 限制等类别；`MAX_PATH_BYTES` 由 protocol 固定为 4096，并在 `DocumentPath` 构造中强制执行，其余生效上限来自握手 `RuntimeLimits`、`ValueLimits` 或 server 配置。校验失败映射为 `protocol.limit_exceeded`。
5. **不承担的校验**：会话握手阶段、权限与能力、路径规范化与符号链接、资源存在性、文档版本匹配、提案状态机、历史 DAG 角色组合与索引一致性由 server 判断；protocol 只校验 wire 形状与类型不变量。

`Validate` 为所有 DTO 提供实现；不需要跨字段规则的 DTO 使用返回 `Ok(())` 的空实现，含嵌套 DTO 的类型委托子类型校验，不使用过程宏派生。codec 在解码后调用一次；server 在构造响应前也可调用同一入口，避免重复定义不同规则。`Validate` trait 的定义位于 `error.rs`，各模块通过 `crate::error::Validate` 或 `validate` 模块的重导出使用它。

## 10 公共接口与可见性

| 调用方 | 使用的 protocol 入口 |
| --- | --- |
| server | `domain::*` 载荷、`runtime::*` 载荷、`WireRequest`/`WireResponse`/`WireEvent`、`PrimitiveRegistry`、`codec`、`validate`、原语 trait 与错误映射 |
| client | 基础值、消息类型、域载荷、事件类型、`ErrorCode`、`ErrorInfo`、`Warning` 与 `Reply` |
| plugin / MCP 适配 | 服务原语 DTO、`PluginCommandRequest`/`PluginCommandResult`、`PluginView`、`Event` 与错误类型 |
| 内部模块 | 仅使用基础模块与 `domain/common` 的共享类型以及必要的单向域引用 |

实现约定：

- DTO 结构体字段公开以便构造与投影；维护不变量的类型（ID、开放字符串、`DocumentPath`、`Timestamp`、`SourcePosition`/`SourceSpan`、`Reply`、`Binary`）通过校验构造器与自定义反序列化创建；`Value` 使用公开枚举变体并提供带校验构造辅助。
- 所有公开 DTO、值与标识类型实现 `Clone` 与 `Debug`；适合比较的 wire 值实现 `PartialEq`/`Eq`；`Value` 实现 `PartialEq`，不实现 `Eq` 与 `Hash`。错误类型实现 `Debug`、`Display` 与 `std::error::Error`；`ValidationError` 可比较，`ProtocolError` 因持有错误源不要求 `Clone`/`Eq`。
- `serde` 属性集中在类型定义与其私有辅助模块；跨 crate 不暴露 serde 的内部访问器或 `serde_json` 类型。
- `PrimitiveRegistry` 的 API 与职责见 6.2：内部使用 `BTreeMap<PrimitiveId, PrimitiveDescriptor>`，目录顺序按 `PrimitiveId` 排序；注册、注销和目录生成由 server 串行协调，protocol 不提供全局静态可变注册表。
- protocol 不实现请求处理器、会话表、Job 状态机、订阅过滤、权限策略、持久化或 transport framing；这些实现消费本文定义的类型与接口，不反向把运行时实现放进 protocol。
