# mdctrl-core 实现

> 文档状态：已确认 · 最后复核：2026-12-17

> 本文定义 mdctrl-core 的源代码组织、领域值、公共 API、状态转换、错误模型与 Bus 控制模型。领域语义以 core 设计文档为权威来源；server 负责 I/O、持久化、ID 生成与协议投影。

## 1 定位与实现边界

mdctrl-core 是领域基础库。它用 Rust 值类型表达 Workspace、Document、History 与 Bus 控制模型，用纯函数实现状态转换，用 trait 描述服务注册与分派。调用方持有实例并决定何时调用、何时持久化。

| 内容 | 归属 |
| --- | --- |
| 领域值、状态模型、不变量与纯状态转换 | core |
| 配置模型、组装规则、路径词法校验与标签/生命周期归一化 | core |
| ErrorReport、模块错误、错误码映射与错误上下文 | core |
| Bus 注册表、类型化分派、事件顺序与注册契约 | core |
| 文件系统、扫描、监听、锁、时钟、ID 生成、持久化与 Git 调用 | server |
| 协议请求/回复/事件 DTO、wire 编解码与投影 | server / protocol |
| 日志、用户文案、退出码与重试决策 | server / client |

实现约定：

- core 只依赖 `mdctrl-protocol` 的基础值；不依赖 server、render 或 client。
- 方法同步、确定，不读取系统时钟、环境变量或文件系统；不启动线程，不引入异步运行时。
- 不定义全局可变状态与进程级单例；每次调用只使用输入值和调用方持有的实例。
- crate 顶层使用 `#![forbid(unsafe_code)]`；生产代码不使用 `unwrap` 与 `expect`；错误使用 `thiserror`，不使用 `anyhow`。
- 公开可失败操作统一返回 `Result<T, ErrorReport>`；模块错误枚举实现 `CoreError`，在公开 API 边界转换为 `ErrorReport`。Bus 的 `Service` 注册契约与 handler trait 是明确例外，返回 `BusError`。
- 聚合状态类型（`Workspace`、`Document`、`History`、`HistoryTree`、`HistoryNode`）字段保持私有并通过只读访问器暴露；可传递的领域值、输入与输出结构可以公开字段。core 类型不实现 serde，持久化与 wire 映射由 server 完成。

## 2 crate 模块布局与依赖方向

```text
src/
  lib.rs
  error.rs
  workspace/
    mod.rs
    error.rs
    model.rs
    root.rs
    state.rs
    path.rs
    config.rs
  document/
    mod.rs
    error.rs
    model.rs
    observation.rs
    state.rs
    metadata.rs
    lifecycle.rs
    tag.rs
    link.rs
    summary.rs
  history/
    mod.rs
    error.rs
    model.rs
    node.rs
    change.rs
    series.rs
    view.rs
    git.rs
    provenance.rs
    identity.rs
    query.rs
  bus/
    mod.rs
    ids.rs
    message.rs
    service.rs
    handler.rs
    registry.rs
    bus.rs
    error.rs
```

| 模块 | 职责 |
| --- | --- |
| `error` | `CoreError`、`ErrorReport`、错误上下文辅助；无领域依赖 |
| `workspace` | `Workspace`、根标记、状态分类、路径规则、配置层、有效配置与 `WorkspaceError` |
| `document` | `Document`、观察、状态、元数据、生命周期、标签、链接、摘要与 `DocumentError` |
| `history` | `History`、观察 DAG、节点/change、series、Git 整合、溯源、身份关联、查询与 `HistoryError` |
| `bus` | Bus 内部标识、命令/查询/事件、处理器 trait、`Service`、注册表、分派与 `BusError` |

依赖方向：

- `error` 只依赖 protocol 的 `ErrorCode` 与 `Value`。
- `workspace` 依赖 `error` 与 protocol 基础值；`document` 依赖 `error`、`workspace` 与 protocol 基础值；`history` 依赖 `error`、`workspace` 配置、`document` 的观察模型（`DocumentObservation`、`ObservationSource`、`DocumentState`）与 protocol 基础值。
- `bus` 依赖 `error` 与 protocol 基础值（仅 `ErrorCode`、`Value`），不依赖具体领域模型或域服务实现；具体命令/查询/事件类型由 server 或领域模块定义并实现 Bus trait。
- `lib.rs` 负责公开导出；内部辅助类型、聚合的可变字段与注册表存储保持私有。

## 3 与 protocol 的类型关系

core 只直接复用 protocol 的基础值：

- 标识：`WorkspaceId`、`DocumentPath`、`HistoryNodeId`、`ChangeId`、`ProvenanceId`、`ProposalId`、`RunId`、`PluginId` 等。
- 版本与指纹：`WorkspaceSchemaVersion`、`DocumentVersion`、`DocumentFingerprint`、`ConfigFingerprint`、`IndexVersion`、`ProtocolVersion`。
- 时间与范围：`Timestamp`、`DurationMs`、`ByteSize`、`SourceSpan`、`PageRequest`、`PageInfo`。
- 错误、身份与通用值：`ErrorCode`、`Value`、`AnchorId`、`BlockId`、`Principal`。

领域类型与 protocol 载荷分开定义：

- core 定义 `WorkspaceState`、`DocumentState`、`DocumentLifecycle`、`DocumentLink`、`TagSet`、`HistoryNode` 等语义模型。
- protocol 定义对应的 wire 枚举、请求、回复与事件载荷；同名类型分属不同 crate。
- server 负责组合、投影和字段裁剪；core 不构造 protocol 的请求/回复/事件 DTO，不实现 serde。
- core 不依赖 protocol 的 runtime 与 domain 模块；需要使用错误码与 details 时只使用 protocol 的基础类型。

## 4 错误模型

### 4.1 `CoreError` 与 `ErrorReport`

```rust
pub trait CoreError: std::error::Error + Send + Sync {
    fn code(&self) -> ErrorCode;
    fn details(&self) -> Option<Value>;
}

pub struct ErrorReport {
    entries: Vec<Box<dyn CoreError>>,
}
```

`ErrorReport` 的公开接口：

```rust
impl ErrorReport {
    pub fn new<E: CoreError + 'static>(error: E) -> Self;
    pub fn push<E: CoreError + 'static>(&mut self, error: E);
    pub fn len(&self) -> usize;
    pub fn primary(&self) -> &(dyn CoreError + 'static);
    pub fn entries(&self) -> impl Iterator<Item = &(dyn CoreError + 'static)> + '_;
}
```

实现规则：

- `ErrorReport` 始终至少包含一条错误；私有字段、`new` 初始化与只追加的 `push` 共同维护非空不变量，不提供空构造、`Default` 或清空方法。
- 条目以 `Box<dyn CoreError>` 存储，保留具体错误类型、`code()`、`details()` 与 `source` 链；`ErrorReport` 不实现 `Clone`，可手动实现 `Debug` 遍历条目，不实现 `std::error::Error`。
- 条目按产生顺序保存，第一条作为 server 投影时的 primary；`primary` 在维护不变量的前提下返回第一条的 trait object 引用；`push` 只追加。
- `ErrorReport` 不保存 message、hint、日志字段、退出码或重试决策；不实现全局收集器或错误总线。
- `CoreError::code()` 返回稳定错误码；`details()` 返回 protocol `Value`，不包含绝对路径、凭据、环境变量或进程句柄。
- `source` 链通过 `Error` trait 保留在条目对象中；进入日志与诊断由 server 负责。
- 公开 API 在模块边界把模块错误转换为 `ErrorReport`；单错误场景条目数为 1。`new` 与 `push` 接受 `'static` 错误值并保存为 trait object，因此报告不借用调用方的临时数据。

### 4.2 模块错误

每个模块定义 `thiserror` 错误枚举并实现 `CoreError`：

| 错误类型 | 主要变体 | 错误码与上下文 |
| --- | --- | --- |
| `WorkspaceError` | `NotFound`、`NotInitialized`、`Locked { holder: LockHolder }`、`ConfigInvalid { layer: Option<ConfigLayerKind>, key_path: Option<String>, reason: String }`、`ConfigConflict { base, current }`、`ConfigForbidden { layer, key_path, reason }`、`SchemaUnsupported { found, supported }`、`SchemaMigrationFailed { from, to, source }`、`StateInvalid { reason }`、`NotWritable { area }`、`PathRejected { path: Option<String>, reason }` | `workspace.not_found`、`workspace.not_initialized`、`workspace.locked`、`workspace.config_invalid`、`workspace.config_conflict`、`workspace.config_forbidden`、`workspace.schema_unsupported`、`workspace.schema_migration_failed`、`workspace.state_invalid`、`workspace.not_writable`、`path.rejected` |
| `DocumentError` | `NotFound { path }`、`Unreadable { path, reason }`、`StateUnknown { path }`、`VersionMismatch { expected: DocumentVersion, current: Option<DocumentVersion> }` | `document.not_found`、`document.unreadable`、`document.state_unknown`、`document.version_mismatch` |
| `HistoryError` | `NotFound { path }`、`NodeNotFound { node_id }`、`ProvenanceNotFound { provenance_id }`、`Unavailable { reason, source }` | `history.not_found`、`history.node_not_found`、`history.provenance_not_found`、`history.unavailable` |
| `BusError` | `DuplicateCommand`、`DuplicateQuery`、`DuplicateEvent`、`NamespaceConflict`、`UnknownCommand`、`UnknownQuery`、`HandlerFailed`、`TypeMismatch`、`InvalidId`、`InvalidRegistration`、`RegistrationClosed` | 内部错误；不定义对外 `bus.*` 错误码 |

`LockHolder` 是 core 的可投影错误上下文值，包含 `pid: u32`、`mode: LockMode`（`Embedded`/`Daemon`）、`started_at: Timestamp` 与 `protocol_version: ProtocolVersion`；不包含本机端点、进程句柄或私有地址。`HistoryError::Unavailable` 的可选来源以 `#[source]` 保留在错误链中，不进入公开 details，用于 server 的历史存储访问失败映射，core 内存聚合本身不访问存储。`ConfigInvalid` 的层与键路径在 details 中按存在性输出；`DocumentError::VersionMismatch` 仅在当前版本存在时携带 `current`。`thiserror` 的 `#[source]` 字段需要实现 `std::error::Error` 的具体类型或透明源包装，不能直接使用裸 `Box<dyn CoreError>` 或 `Box<dyn Error>`；需要装箱时使用 core 内部实现 `Error` 的源包装（委托 `Display`、`Debug` 与 `source`）。

上下文规则：

- 路径上下文使用工作区相对路径；`path.rejected` 的原始输入若为绝对路径或越界路径，`PathRejected.path` 省略或只保存可公开的相对片段，不把完整绝对路径写入 `details`。
- 版本、指纹、节点与溯源上下文使用 protocol 基础类型对应的 `Value` 表示；配置上下文包含可用时的层与点分隔键路径，不包含凭据值。
- `WorkspaceError::Locked` 使用 `LockHolder` 的可投影字段，不包含本机端点、进程句柄或私有地址。
- `details` 由各错误变体的 `details()` 构造为 `Value::Object`；键名与值类型稳定，避免在每个调用点临时拼接。
- `HistoryError::Unavailable` 可包装底层来源；来源只保存在 `Error` source 链与诊断中，不进入 wire 的公开 details。
- `BusError::HandlerFailed { source }` 以透明源包装保存处理器 `CoreError`（包装内部持有 `Box<dyn CoreError>` 并实现 `std::error::Error`），并提供 `BusError::handler<E: CoreError + 'static>(error: E)` 构造辅助；处理器用该辅助包装领域错误，`Error::source()` 返回内部错误，`code()`/`details()` 委托内部错误。其他 Bus 内部变体提供标识字段供诊断，不进入 protocol 错误族。

### 4.3 Bus 错误

- `BusError` 实现 `CoreError`：`HandlerFailed` 委托内部源错误的 `code` 与 `details`，保留原始 `CoreError` 与其 source 链，不统一降级为 `internal`；注册、命名空间、未知 ID、类型不匹配、非法 ID 与无效注册等内部错误映射为 `internal`。
- Bus dispatch 在外部边界把 `BusError` 转为 `ErrorReport`；`HandlerFailed` 作为单个条目进入报告时，其 `code()`、`details()` 与 `source()` 均指向原始处理器错误。事件处理器的诊断不进入命令返回值。
- `BusError` 不暴露额外的 protocol 错误码，server 将其转为启动失败、插件诊断或 `internal`；`InvalidId` 与 `InvalidRegistration` 只用于 Bus 内部装配与注销校验，不产生新的 protocol code。

## 5 Workspace 实现

### 5.1 模型

```rust
pub struct Workspace {
    id: WorkspaceId,
    schema_version: WorkspaceSchemaVersion,
    root: WorkspaceRoot,
    state: WorkspaceState,
    config: EffectiveConfig,
}

pub struct WorkspaceRoot {
    path: PathBuf,
}

pub struct RootMarkers {
    pub has_shared_config: bool,
    pub has_local_state: bool,
}

pub enum WorkspaceState {
    Ready,
    SharedOnly,
    LocalOnly,
    Migrating,
    Error,
}
```

构造入口：

```rust
impl WorkspaceRoot {
    pub fn new(path: PathBuf) -> Result<Self, ErrorReport>;
    pub fn path(&self) -> &Path;
}

impl Workspace {
    pub fn new(
        id: WorkspaceId,
        schema_version: WorkspaceSchemaVersion,
        root: WorkspaceRoot,
        state: WorkspaceState,
        config: EffectiveConfig,
        markers: RootMarkers,
        observed_schema: Option<WorkspaceSchemaVersion>,
    ) -> Result<Self, ErrorReport>;
}
```

- `WorkspaceRoot.path` 保存 server 规范化后的绝对路径，仅用于 core/server 内部；core 不执行路径规范化，只做非空与绝对路径的词法校验。
- `Workspace` 的字段通过 `id`、`schema_version`、`root`、`state`、`config` 只读访问器访问。
- 构造时检查根路径为非空绝对路径、状态与标记/schema 一致、`EffectiveConfig` 的层顺序与唯一性合法；`Ready` 要求双标记且 observed 与 `schema_version` 相等，`Migrating` 要求双标记且 observed 较旧，`SharedOnly` 只允许共享标记，`LocalOnly` 只允许本地标记，`Error` 用于 schema 较新或加载阶段已确认的状态损坏（允许双标记且 observed 缺失或较新）。
- 构造器在根路径或状态不变量被违反时返回 `ErrorReport`（`workspace.state_invalid` 等）；合法的 `WorkspaceState::Error` 仍可构造为 `Ok(Workspace)` 以便保留诊断信息，由 server 在加载/握手阶段返回 `workspace.schema_unsupported` 或 `workspace.state_invalid`。物理元数据读取与损坏判定由 server 在调用构造器前完成。

### 5.2 根与状态分类

```rust
impl Workspace {
    pub fn classify(
        markers: RootMarkers,
        observed_schema: Option<WorkspaceSchemaVersion>,
        supported_schema: WorkspaceSchemaVersion,
    ) -> Result<WorkspaceState, ErrorReport>;
}
```

分类规则：

| 标记 | schema 比较 | 结果 |
| --- | --- | --- |
| 两个标记都存在 | `Some(observed)` 与 `supported_schema` 相等 | `Ready` |
| 两个标记都存在 | `Some(observed)` 小于 `supported_schema` | `Migrating` |
| 两个标记都存在 | `Some(observed)` 大于 `supported_schema` | `Error` |
| 两个标记都存在 | `None` | `Err(workspace.state_invalid)` |
| 只有 `mdctrl.toml` | 不比较 | `SharedOnly` |
| 只有 `.mdctrl/` | 不比较 | `LocalOnly` |
| 两个标记都不存在 | 不比较 | `Err(workspace.not_found)` |

- 支持的 schema 由 server 在加载时传入；core 不维护第二份 schema 常量。
- 根发现、标记读取、状态文件损坏判定与物理目录权限由 server 完成；core 只做纯标记/版本分类，不读取文件。`classify` 的 `Error` 状态是 schema 较新的纯分类结果，server 在加载时同时返回 `workspace.schema_unsupported`；状态文件缺失或损坏由 Workspace 加载阶段判定，不依赖 `classify`。
- 两个标记同时存在时调用方必须提供可比较的 `observed_schema`；`None` 属于输入不一致，返回 `workspace.state_invalid` 而不猜测版本。
- `SharedOnly`、`LocalOnly`、`Migrating` 的转换动作由 server 驱动；core 不执行创建目录、迁移和写盘。

### 5.3 路径校验

```rust
pub fn validate_document_path(input: &str) -> Result<DocumentPath, ErrorReport>;
```

- 使用 protocol `DocumentPath` 的词法构造入口并转换为 `WorkspaceError::PathRejected`；core 不重复维护另一套路径语法。
- 拒绝条件沿用 protocol `DocumentPath`：前导 `/`、空段、`.`、`..`、NUL、盘符、UNC、大小写无关的 `.mdctrl`/`.git` 段与超过 `MAX_PATH_BYTES` 的路径；不访问文件系统。
- server 在读取、写入、链接解析与媒体访问前继续执行规范化、符号链接解析与工作区边界检查。
- 配置 glob 的校验由内部辅助函数 `validate_glob_pattern` 完成：拒绝绝对路径、NUL 与 `..` 段；glob 匹配由 server 扫描器完成。

### 5.4 配置模型

```rust
pub enum ConfigLayerKind {
    Shared,
    Local,
}

pub struct ConfigLayer {
    pub kind: ConfigLayerKind,
    pub fingerprint: ConfigFingerprint,
    pub values: BTreeMap<String, Value>,
}

pub struct ConfigOverrides {
    pub values: BTreeMap<String, Value>,
}

pub struct EffectiveConfig {
    pub workspace: WorkspaceConfig,
    pub tags: TagsConfig,
    pub history: HistoryConfig,
    pub index: IndexConfig,
    pub health: HealthConfig,
    pub media: MediaConfig,
    pub plugins: PluginsConfig,
    pub agent: AgentConfig,
    pub git: GitConfig,
    pub logging: LoggingConfig,
    pub layers: Vec<ConfigLayer>,
}

pub struct ConfigAssembly {
    pub config: EffectiveConfig,
    pub warnings: Vec<ConfigWarning>,
}

pub struct ConfigWarning {
    pub layer: ConfigLayerKind,
    pub key_path: String,
    pub kind: ConfigWarningKind,
}

pub enum ConfigWarningKind {
    UnknownKey,
    SuspectedCredential,
}
```

组装入口：

```rust
pub fn assemble_config(
    layers: &[ConfigLayer],
    overrides: &ConfigOverrides,
) -> Result<ConfigAssembly, ErrorReport>;
```

- 优先级从低到高为内置默认、共享层、本地层、启动参数覆盖。`ConfigLayer.values` 与 `ConfigOverrides.values` 使用与 TOML 表同形的嵌套 `Value::Object`；点分隔键路径用于错误与警告。
- 输入层必须 `Shared`、`Local` 各至多一份；重复层返回 `workspace.config_invalid`。组装按共享层在前、本地层在后的优先级执行，与输入数组顺序无关。
- 内置默认由 core 的各配置分区类型提供；默认值以 core 的 workspace 文档为准。
- 各分区字段与层约束按下表映射为类型化结构；时长使用 `DurationMs`，大小使用 `ByteSize`，权重为有限 `f64`，枚举字段在解析失败时返回 `workspace.config_invalid`。

| 分区 | 字段与允许层 |
| --- | --- |
| `[workspace]` | `include`、`exclude`、`follow_symlinks`，均为共享 |
| `[tags]` | `custom: Vec<String>`，共享 |
| `[history]` | `series.{idle_ms, span_ms, max_changes}`、`retention.{max_age_days, max_nodes}`，共享 |
| `[index]` | `tokenizer`、`pinyin`、`weights.{title, body, path}`、`include_ignored`，共享 |
| `[health]` | `rules`、`required_metadata`、`stale.{period_days, source, review_field, review_header_pattern}`、`entry_documents`，共享 |
| `[media]` | `renderer.{mathjax, typst, mermaid}` 本地；`timeout_ms`、`concurrency`、`cache.max_bytes`、`image.{max_bytes, max_pixels}`、`remote_images` 共享 |
| `[plugins]` | `declarations`、`lock` 共享；`capabilities` 本地 |
| `[agent]` | `provider.{endpoint, model, timeout_ms}`、`remote_egress.confirmed` 本地；`context.max_bytes`、`workflow.{max_tool_rounds, max_run_ms}` 共享 |
| `[git]` | `executable`、`refresh_interval_ms`、`show_author_email`，本地 |
| `[logging]` | `level`、`format`，本地 |

- 各分区类型（`WorkspaceConfig`、`TagsConfig`、`HistoryConfig` 等）为公开字段值结构，字段名与工作区文档的键表对应，嵌套组使用子结构；`Default` 实现提供内置默认值，core 不另行复制一份默认常量表。
- 配置值由 `Value` 承载后由 core 做类型与值域转换；`[tags].custom`、健康规则、插件声明/锁/能力、agent provider、Git 与日志字段保持各自原始语义，不引入第二套键名。
- 未知键保留在 `ConfigLayer.values` 中，忽略其对 `EffectiveConfig` 的影响并生成 `ConfigWarningKind::UnknownKey`；类型错误与非法取值返回 `workspace.config_invalid`，上下文按可用信息包含层与点分隔键路径，不包含凭据值。
- 本地层包含共享语义键时返回 `workspace.config_forbidden`；写入路径把凭据引用或疑似凭据写入共享层时同样返回 `workspace.config_forbidden`。共享层读取时出现疑似凭据值不阻断加载，生成 `ConfigWarningKind::SuspectedCredential`。疑似凭据判定使用配置模型内固定的键名模式（如 `*_secret`、`*_token`、`*_password`、`api_key` 等），不读取或推断值本身的敏感性。
- 启动参数覆盖只包含已声明键，类型与值域错误返回 `workspace.config_invalid`；未知覆盖键也按 `workspace.config_invalid` 处理，因为覆盖不是文件层且没有 `ConfigLayerKind`。
- `ConfigLayer` 的指纹只保存与比较，core 不计算指纹；冲突判断使用 `ConfigFingerprint` 相等比较。
- `EffectiveConfig.layers` 只保留参与组装的共享层与本地层，按优先级顺序（共享在前、本地在后）排列，省略缺失层；内置默认与启动参数覆盖不作为 `ConfigLayer` 进入该列表。
- 配置层只携带解析后的配置值与未知扩展键；core 不写回文件、不解析 TOML、不监听配置变化。

配置写入辅助：

```rust
pub fn validate_config_layer(
    layer: ConfigLayerKind,
    values: &BTreeMap<String, Value>,
) -> Result<(), ErrorReport>;
```

- 该函数执行层约束与写入前的键/值校验（包括键名模式与类型转换），未知键保留并放行；server 在原子替换前调用。
- 全局重载校验与警告生成由 `assemble_config` 完成；写入后重载失败的回滚由 server 负责。
- 分区刷新由 server 根据配置变更触发；core 只提供配置值与有效值。

## 6 Document 实现

### 6.1 文档模型

```rust
pub struct Document {
    path: DocumentPath,
    state: DocumentState,
    version: Option<DocumentVersion>,
    size: Option<ByteSize>,
    modified_at: Option<Timestamp>,
    metadata: DocumentMetadata,
}

pub enum DocumentState {
    Present,
    Unreadable,
    Unknown,
    Deleted,
}

pub struct DocumentMetadata {
    pub title: Option<String>,
    pub tags: TagSet,
    pub lifecycle: DocumentLifecycle,
    pub frontmatter: BTreeMap<String, Value>,
}

pub struct DocumentLifecycle {
    pub state: DocumentLifecycleState,
    pub reviewed_at: Option<Timestamp>,
    pub owner: Option<String>,
}

pub enum DocumentLifecycleState {
    Draft,
    Review,
    Confirmed,
    Archived,
    Unknown,
}

pub struct TagSet {
    pub builtin: Option<BuiltinTag>,
    pub custom: Vec<String>,
}

pub enum BuiltinTag {
    Overview,
    Design,
    Guide,
    Reference,
    Operations,
    Policy,
    Release,
    Note,
}

pub struct DocumentLink {
    pub target: String,
    pub kind: LinkKind,
    pub anchor: Option<AnchorId>,
    pub source_span: SourceSpan,
    pub resolved_path: Option<DocumentPath>,
}
```

- `Document` 的字段通过只读访问器读取；`DocumentMetadata`、`DocumentLink` 等组件值按值传递。`title` 由 render/server 按候选标题规则归一化后传入，core 按原值保存；`frontmatter` 保留原始键值。
- `Document` 不保存观察历史、`source` 或 `observed_at`；这些字段进入 history 输入。

### 6.2 观察与状态转换

```rust
pub struct DocumentObservation {
    pub path: DocumentPath,
    pub state: DocumentState,
    pub version: Option<DocumentVersion>,
    pub size: Option<ByteSize>,
    pub modified_at: Option<Timestamp>,
    pub metadata: Option<DocumentMetadata>,
    pub observed_at: Timestamp,
    pub source: ObservationSource,
}

pub enum ObservationSource {
    InitialScan,
    Reconcile,
    Watch,
    ServerWrite,
    Git,
}

impl Document {
    pub fn from_observation(observation: &DocumentObservation) -> Self;
    pub fn observe(&mut self, observation: &DocumentObservation);
    pub fn summary(&self) -> DocumentSummary;
}
```

状态转换：

| 当前状态 | 观察状态 | 新状态 |
| --- | --- | --- |
| 任意（含初始） | `Present` | `Present` |
| 任意（含初始） | `Unreadable` | `Unreadable` |
| 任意（含初始） | `Unknown` | `Unknown` |
| 任意（含初始） | `Deleted` | `Deleted` |

文档的 `state` 总是与最近一次观察一致，任意当前状态都可以通过新的观察进入上述四种状态之一；差异只体现在版本、大小、修改时间和元数据是否保留。

观察合并实现：

- 观察状态为 `Present` 时替换版本、大小、修改时间与元数据；`version`、`size`、`modified_at`、`metadata` 以观察值覆盖，观察中缺失的字段清空为 `None`，`metadata` 缺失时清空为默认元数据（空标题、空标签、`Unknown` 生命周期、空 frontmatter），避免保留过期快照。
- 观察状态为 `Unreadable`、`Unknown` 或 `Deleted` 时只改变 `state`，保留上一次可读的 `version`、`size`、`modified_at` 与 `metadata`。
- 初始观察为非 `Present` 时建立对应状态，`version`、`size`、`modified_at` 为 `None`，元数据使用默认值；即使观察携带了非空字段也不采用，因为尚未可读。
- `observe` 不改变 `path`，也不比较或重新解析路径；调用方保证观察与文档实例绑定同一 `DocumentPath`，路径不匹配属于 server 调用错误。
- `from_observation` 与 `observe` 不返回错误，读取失败、缺失等语义已经由观察的 `state` 表达。
- `source` 与 `observed_at` 出现在观察输入中，供 History 与 server 使用；`Document` 不额外保存。

版本检查辅助：

```rust
impl Document {
    pub fn check_exact_version(
        &self,
        expected: &DocumentVersion,
    ) -> Result<(), ErrorReport>;
}
```

- 仅比较 `DocumentFingerprint`，不比较 `DocumentRevision`；失败返回 `DocumentError::VersionMismatch` 并转换为单条目 `ErrorReport`，`expected` 为期望版本，`current` 为当前完整版本；当前没有可读版本时 `current` 为 `None`，不把缺失版本误判为匹配。

### 6.3 标签与生命周期

```rust
pub struct TagClassification {
    pub tags: TagSet,
    pub ignored_builtin: Vec<BuiltinTag>,
}

impl TagSet {
    pub fn classify(raw: &[String]) -> TagClassification;
}

impl DocumentLifecycle {
    pub fn normalize(
        state: Option<&str>,
        reviewed_at: Option<Timestamp>,
        owner: Option<String>,
    ) -> Self;
}
```

- 标签分类：
  - 输入标签先去首尾空白；内置名称固定为 `overview`、`design`、`guide`、`reference`、`operations`、`policy`、`release`、`note`，按 ASCII 大小写无关匹配并映射为固定的 `BuiltinTag`。
  - 一篇文档最多一个内置标签；出现多个内置标签时采用第一个，其余每个内置标签出现项记录在 `ignored_builtin`，由 server 生成诊断。
  - 自定义标签转小写并按 kebab-case 归一化：空白与下划线转为 `-`，合并连续 `-` 并去掉首尾 `-`，不自动改写其他字符；归一化后为空的项丢弃。自定义标签去重并保留首次出现顺序，不能复用内置名称；未注册标签仍保留在 `custom`，注册表校验与诊断由 server 完成。
- 生命周期归一化：
  - 识别 `Draft`、`Review`、`Confirmed`、`Archived`（ASCII 大小写无关匹配，先去首尾空白）；缺失、空值或非法值归一化为 `Unknown`，不使文档无效。
  - `reviewed_at` 与 `owner` 按输入原值保留，不做格式改写；时间格式解析与校验由 render/server 提供已校验的规范 `Timestamp`。
  - 生命周期只读；写入修改由 write 域提交新内容与 frontmatter，core 不提供单独的 setter。

### 6.4 链接分类

```rust
pub enum LinkKind {
    Document,
    Resource,
    External,
    Unresolved,
}

pub enum ResolvedTarget {
    External,
    Document,
    Resource,
    Directory,
    Missing,
    Internal,
    OutsideWorkspace,
    Invalid,
}

pub struct LinkResolution {
    pub target: ResolvedTarget,
    pub resolved_path: Option<DocumentPath>,
    pub anchor_exists: bool,
}

impl DocumentLink {
    pub fn classify(
        raw_target: String,
        anchor: Option<AnchorId>,
        source_span: SourceSpan,
        resolution: LinkResolution,
    ) -> Self;
}
```

分类顺序与结果：

- `ResolvedTarget::External`：`LinkKind::External`，不保留 `resolved_path` 与 `anchor`，原始目标（含片段）保留在 `target`。
- `ResolvedTarget::Document` 且 `resolved_path` 存在：`anchor` 为 `Some` 时要求 `anchor_exists` 为真；锚点存在或 `anchor` 为 `None` 时返回 `Document` 并保留 `resolved_path`/`anchor`；锚点缺失时返回 `Unresolved`，清空 `resolved_path` 与 `anchor`。
- `ResolvedTarget::Resource` 且 `resolved_path` 存在：返回 `Resource`，保留 `resolved_path`，不保留 `anchor`（片段仍在 `target`）。
- `ResolvedTarget::Document` 或 `Resource` 缺少 `resolved_path`，以及 `Directory`、`Missing`、`Internal`、`OutsideWorkspace`、`Invalid`：返回 `Unresolved`，只保留原始 `target` 与 `source_span`。
- 纯锚点链接由 server/index 解析为当前文档路径与锚点存在性；wiki 链接使用同一输入规则。调用方在目标带 `#fragment` 时传入对应的 `anchor: Some(..)`，即使锚点不存在也保留请求的 `AnchorId` 以便 `anchor_exists = false` 判定。
- 锚点生成规则属于 render；core 只消费 `anchor` 与 `anchor_exists`，不解析 `target` 或重新生成标题锚点。

### 6.5 摘要与错误

```rust
pub struct DocumentSummary {
    pub path: DocumentPath,
    pub title: Option<String>,
    pub state: DocumentState,
    pub version: Option<DocumentVersion>,
    pub size: Option<ByteSize>,
    pub modified_at: Option<Timestamp>,
    pub lifecycle: DocumentLifecycle,
    pub tags: TagSet,
}
```

- `Document::summary()` 从当前文档生成摘要；`Deleted` 文档仍保留摘要用于历史与诊断，`size` 与 `modified_at` 未知时保持 `None`。
- `DocumentError` 覆盖文档缺失、不可读、覆盖未知与版本不匹配；文件读取与存在性判断在 server 中产生对应错误，core 的纯辅助操作只产生 `version_mismatch`。

## 7 History 实现

### 7.1 聚合与标识

```rust
pub struct History {
    trees: BTreeMap<DocumentPath, HistoryTree>,
    identity_links: Vec<IdentityLink>,
    provenance: BTreeMap<ProvenanceId, Provenance>,
}

pub struct HistoryTree {
    path: DocumentPath,
    nodes: Vec<HistoryNode>,
    current: HistoryHead,
    heads: Vec<HistoryHead>,
    refs: Vec<GitRef>,
    first_seen_at: Timestamp,
    last_observed_at: Timestamp,
    last_changed_at: Timestamp,
    // 内部维护最近节点索引与当前活动 Modified series 指针，不进入 wire 模型
}

pub struct HistoryHead {
    pub reference: Option<String>,
    pub node_id: Option<HistoryNodeId>,
    pub state: DocumentState,
    pub version: Option<DocumentVersion>,
    pub git: Option<GitAnchor>,
}
```

- `HistoryTree` 按 `DocumentPath` 索引，树内 `path` 与键一致；节点数组保存 Observation 与 Commit 两类节点，按创建/导入顺序追加，DAG 关系由 `parent_ids` 表达，不要求数组顺序等于时间排序。
- `HistoryHead.state` 复用 `DocumentState` 的四个值；Observation 节点只使用 `Present`、`Unreadable`、`Deleted`，`Unknown` 只出现在 head。`Unknown` 覆盖 `head.state` 时保留 `node_id`、`version` 与节点/change 列表；恢复时依据当前 head 所指节点或最近 Observation 节点的状态判定 `Restored`/`Modified`。
- `first_seen_at` 记录树首次建立时间；`last_observed_at` 记录最近一次有效观察时间（覆盖缺口也更新；Git 初始导入基线按 7.4 取最新提交时间）；`last_changed_at` 记录最近一次新建节点或 change 的 `observed_at`，无 change 时回退为首次观察时间。三者由树内部维护，供摘要查询使用。
- `HistoryNodeId`、`ChangeId` 与 `ProvenanceId` 由 server 生成；core 不生成领域 ID，只通过输入接收，并假定来源返回的标识在聚合内唯一。
- 删除文档后保留树与摘要；同一路径重新出现时在原树上追加节点。

标识来源：

```rust
pub trait HistoryIdSource {
    fn next_node_id(&mut self) -> HistoryNodeId;
    fn next_change_id(&mut self) -> ChangeId;
}
```

- `observe` 与 `integrate_git` 在需要创建节点或 change 时调用调用方提供的来源；不创建节点/change 时不消耗 ID。
- `HistoryIdSource` 只覆盖 History 创建节点与 change 所需的标识；`ProvenanceId` 由 server 在写入/撤销路径生成并随 `Provenance` 输入，不经过该 trait。
- 来源的实现由 server 负责；core 只保存和比较返回的不透明标识，不自行构造标识。

### 7.2 节点与 change

```rust
pub enum HistoryNodeRole {
    Observation,
    Commit,
}

pub enum HistoryNodeKind {
    Created,
    Modified,
    Deleted,
    Unreadable,
    Restored,
    Merged,
}

pub enum HistoryNodeStatus {
    Active,
    Absorbed,
    Abandoned,
    Archived,
}

pub enum HistoryNodeStatusReason {
    Committed,
    Superseded,
    BranchSwitch,
    Discarded,
    Rewritten,
}

pub struct HistoryNode {
    id: HistoryNodeId,
    path: DocumentPath,
    role: HistoryNodeRole,
    kind: Option<HistoryNodeKind>,
    state: Option<DocumentState>,
    version: Option<DocumentVersion>,
    parent_ids: Vec<HistoryNodeId>,
    started_at: Timestamp,
    ended_at: Option<Timestamp>,
    change_count: u32,
    status: HistoryNodeStatus,
    status_reason: Option<HistoryNodeStatusReason>,
    absorbed_by: Option<HistoryNodeId>,
    absorbed_node_ids: Option<Vec<HistoryNodeId>>,
    git: Option<GitAnchor>,
    changes: Vec<HistoryChange>,
}

pub struct HistoryChange {
    pub id: ChangeId,
    pub node_id: HistoryNodeId,
    pub path: DocumentPath,
    pub kind: HistoryNodeKind,
    pub observed_at: Timestamp,
    pub version: Option<DocumentVersion>,
    pub size: Option<ByteSize>,
    pub source: ObservationSource,
    pub provenance_id: Option<ProvenanceId>,
}
```

- Observation 节点保存 `kind`、`state`、`version` 与 `changes`：`kind`、`state` 必有，`changes` 非空且每条 change 的 `node_id`、`path`、`kind` 与节点对齐；非 `Modified` 节点恰有一条 change，`Modified` series 可有多条。`version` 取该节点内最后一次可读 change 的版本，没有可读 change 时为 `None`。
- Commit 封装节点 `role = Commit`，不保存 `kind`、`state`、`version` 与自身 `changes`（字段为 `None`/空），只通过 `absorbed_node_ids` 引用被封装节点；`absorbed_node_ids` 非空、无重复且只引用同树 Observation 节点，按时间顺序保存。
- `change_count` 对 Observation 节点等于其 `changes` 数量；对 Commit 节点等于 `absorbed_node_ids` 所指 Observation 节点的 change 总数，且每个 Observation 只被一个 Commit 封装一次。
- `HistoryNode` 的构造与更新只在 History 内部模块可见，字段私有并提供只读访问器；外部通过查询结果读取副本或只读视图。
- `status` 与 `status_reason` 配对：`Active` 时原因为 `None` 且 `absorbed_by` 为 `None`；`Absorbed` 时为 `Committed` 且 `absorbed_by` 指向封装它的 Commit；`Abandoned` 时为 `Superseded`、`BranchSwitch` 或 `Discarded`；`Archived` 时为 `Rewritten`。只有 Observation 节点设置 `absorbed_by`，只有 Commit 节点设置 `absorbed_node_ids`。
- `started_at` 为节点或 series 的开始观察时间；`source = Git` 的历史导入节点按 7.4 的时间语义取提交时间（不是实时观察时间）。`ended_at` 对 `Modified` 节点（含单条 change 的 series）记录最后一条 change 的 `observed_at`，在创建或追加时更新；其余单 change Observation 节点与 Commit 封装节点保持 `None`。
- Commit 封装节点自身不新增 change；节点详情通过 `absorbed_node_ids` 按时间顺序展开 changes，并返回被封装节点列表。
- `parent_ids`：Observation 链内指向上一 Observation，链起点指向上一 Commit；Commit 封装节点指向 Git 父提交对应的 Commit 封装节点（无对应父节点时为上一 Commit 封装节点）；合并提交可以有多个父节点且父节点去重。

### 7.3 series 与观察更新

```rust
pub struct SeriesPolicy {
    pub idle_ms: DurationMs,
    pub span_ms: DurationMs,
    pub max_changes: u32,
}

pub struct ObservationContext<'a> {
    pub series: &'a SeriesPolicy,
    pub provenance_id: Option<&'a ProvenanceId>,
}

pub struct ObservationOutcome {
    pub node_id: Option<HistoryNodeId>,
    pub change_id: Option<ChangeId>,
    pub created_node: bool,
    pub appended_change: bool,
    pub head: HistoryHead,
}

impl History {
    pub fn observe(
        &mut self,
        observation: &DocumentObservation,
        context: &ObservationContext<'_>,
        ids: &mut dyn HistoryIdSource,
    ) -> ObservationOutcome;
}
```

`observe` 在内存中总能完成，不返回错误；server 写入历史记录失败时另行映射 `history.unavailable` 与 `history.lagged`。时间窗口比较在 `history/series.rs` 中以规范化 `Timestamp` 的 UTC 毫秒序号做纯计算，差值出现负值（时钟回拨）时饱和为 0，不读取系统时钟、不引入额外时间依赖。更新规则：

- 路径尚无 `HistoryTree` 时创建树：`first_seen_at` 与 `last_observed_at` 取本次 `observed_at`，`last_changed_at` 先取同值，`current.reference` 与 `current.git` 为 `None`，节点、heads 与 refs 为空。
- 每次 `observe` 都更新 `last_observed_at`；只有新建节点或 change 时更新 `last_changed_at`。`ObservationOutcome` 返回本次创建的节点/change 标识、是否新建节点/追加 change 与更新后的 head；无节点或 change 变化时标识为空、两个布尔值为 `false`。
- 判定变化前先取当前已知状态：`current.node_id` 指向 Observation 节点时取其 `state`，指向 Commit 封装节点时取最后被封装 Observation 的 `state`；`head.state = Unknown` 时使用同一基础节点状态而不是把 `Unknown` 当作可读性状态。当前可读版本取 `current.version`（覆盖缺口与非 Present 观察不会清空它）。
- 首次可读且没有基础观察节点：建立 `Created` Observation 节点与一条 `Created` change，`state = Present`；节点 `started_at` 与 change 的 `observed_at` 取观察值，`version` 与 `size` 取观察值，`source` 取观察来源，change 的 `provenance_id` 按来源规则写入。
- 观察为 `Present` 且基础状态为 `Unreadable`/`Deleted`：结束当前 series，建立 `Restored` 节点与一条 `Restored` change，状态恢复 `Present`，版本/大小取观察值；链起点按父节点规则指向上一 Commit，否则父节点为上一 Observation。
- 观察为 `Present` 且基础状态为 `Present` 或 `Unknown`（基础节点可读）：
  - 观察版本与当前可读版本都存在的指纹相同时，不新增节点或 change；若 `head.state` 仍为 `Unknown` 则恢复为 `Present`，并用观察版本更新 `current.version`。`Present` 观察缺少版本或指纹不同视为内容变化，避免吞掉观察。
  - 指纹不同时建立或追加 `Modified` series：只有 `current.node_id` 指向状态为 `Active`、`absorbed_by = None` 的 `Modified` Observation 节点，且本次观察满足 `change_count < max_changes`、`observed_at` 与上一 change 的空闲差不大于 `idle_ms`、与节点 `started_at` 的跨度不大于 `span_ms` 时，才向该节点追加一条 `Modified` change；否则新建 `Modified` 节点（含一条 `Modified` change），父节点为当前 head 节点或上一 Observation，链起点指向上一 Commit。追加时更新 `ended_at`、`change_count` 与 `version`，仅消耗一个 change ID；新建时 `started_at = ended_at = observed_at`，消耗一个节点 ID 与一个 change ID。
- 观察为 `Unreadable` 或 `Deleted`：结束当前 `Modified` series；若基础状态与观察状态相同（重复的不可读/缺失观察）不新建节点或 change，仅更新 `last_observed_at` 与 head 状态；否则建立对应 `Unreadable`/`Deleted` 节点与一条同 kind change，状态置为对应值。首次观察就是 `Unreadable`/`Deleted` 时同样建立无父节点的节点与 change；change 的 `version`/`size` 取观察中的可选值，`current.version` 在观察未携带版本时保留上一次可读版本（首次为 `None`）。
- 观察为 `Unknown`（覆盖缺口）：不建立节点或 change，不替换 `current.node_id` 与 `current.version`，只把 `current.state` 置为 `Unknown` 并更新 `last_observed_at`；节点与 change 列表保持不变。
- 新 Observation 节点的 `parent_ids` 为单元素：[当前 head 指向的 Observation 节点] 或 [链起点对应的上一 Commit 封装节点]；无任何基础节点时为空。新建节点成功后把 `current.node_id` 指向新节点，保留已有 `reference`，清空 `git` 锚点等待 Git 整合重新填充；`state` 与 `version` 按上述规则更新。
- `change.provenance_id` 仅在 `observation.source == ServerWrite` 时取 `context.provenance_id`；其他来源忽略该字段并保存为 `None`。`History` 不生成或补写 `Provenance` 记录。
- 新建节点或 change 的标识请求顺序固定：先取节点 ID（如有），再取 change ID；追加 series 不取节点 ID。`observe` 不持久化、不发布事件；server 根据 `ObservationOutcome` 生成写入意图与 `history.changed`。

### 7.4 Git 整合

```rust
pub enum GitFileChange {
    Added,
    Modified,
    Deleted,
}

pub struct GitSnapshot {
    pub head: GitHead,
    pub refs: Vec<GitRef>,
    pub commits: Vec<GitCommit>,
    pub worktree_state: WorktreeState,
    pub initial_import: bool,
    pub truncated: bool,
}

pub struct GitHead {
    pub reference: Option<String>,
    pub commit: String,
}

pub struct GitCommit {
    pub id: String,
    pub parents: Vec<String>,
    pub author_name: Option<String>,
    pub committed_at: Timestamp,
    pub file_change: Option<GitFileChange>,
}

pub struct GitRef {
    pub name: String,
    pub kind: GitRefKind,
    pub commit: String,
    pub node_id: Option<HistoryNodeId>,
}

pub enum GitRefKind {
    Branch,
    Tag,
    Detached,
}

pub enum WorktreeState {
    Clean,
    Dirty,
    Unknown,
}

pub struct GitAnchor {
    pub commit: Option<String>,
    pub parent_commits: Option<Vec<String>>,
    pub author_name: Option<String>,
    pub committed_at: Option<Timestamp>,
    pub branch: Option<String>,
    pub worktree_state: Option<WorktreeState>,
}
```

`GitSnapshot` 及其子类型只是 `history` 模块的内部输入模型，不是 protocol DTO、不实现 serde、不进入 wire 或持久化记录；`GitAnchor` 与 `GitRef` 的对外载荷由 server 按设计文档投影。`GitFileChange`、`file_change`、`initial_import` 与 `truncated` 是该内部输入上的补充字段，用于让 core 在不调用 Git 的前提下区分改变文件的提交、初始导入与遍历截断；它们不改变设计文档中“`GitSnapshot` 是 server 为当前文档准备的观察值”的语义，也不要求 core 接触文件内容或 Git 命令。`GitSnapshot.commits` 按 `committed_at` 从旧到新排列，包含当前文档相关提交以及解析 refs/HEAD 祖先所需的提交（不改变文件的提交使用 `file_change = None`）。若后续设计文档扩充 `GitSnapshot` 字段，以设计文档为准并同步收敛这些内部补充字段。

时间语义：实时观察路径（`InitialScan`、`Reconcile`、`Watch`、`ServerWrite`）的 `DocumentObservation.observed_at` 始终是 server 观察时间；`GitAnchor.committed_at` 与 `GitCommit.committed_at` 始终是 Git 提交时间。Git 导入没有独立的 server 实时观察时间，而 `HistoryChange` 只有 `observed_at` 字段、没有单独的 `occurred_at`；因此 `source = Git` 的历史导入 change 用 `committed_at` 作为其历史时间点（以及对应节点 `started_at`、初始导入的 `last_changed_at`/`last_observed_at` 基线），以保持提交顺序、避免把导入时刻误作文档变更时间，并让 health 的 `stale` 在回退到 history 最近变更时仍反映真实内容时间。该取舍只适用于 Git 历史导入，不用于实时观察路径，也不改变 `git_refreshed_at` 表示 server Git 快照刷新时间的语义；health 选择 Git 时间来源时仍读取 `GitAnchor.committed_at`，不把导入时刻或刷新时间当作提交时间。

整合入口：

```rust
pub struct GitIntegrationOutcome {
    pub created_node_ids: Vec<HistoryNodeId>,
    pub absorbed_node_ids: Vec<HistoryNodeId>,
    pub abandoned_node_ids: Vec<HistoryNodeId>,
    pub archived_node_ids: Vec<HistoryNodeId>,
    pub changed_refs: Vec<GitRef>,
    pub current: HistoryHead,
    pub truncated: bool,
}

impl History {
    pub fn integrate_git(
        &mut self,
        path: &DocumentPath,
        snapshot: &GitSnapshot,
        ids: &mut dyn HistoryIdSource,
    ) -> Result<GitIntegrationOutcome, ErrorReport>;
}
```

实现规则：

- 路径在历史中不存在时：`initial_import = true` 且快照含该文件提交则建立树（`first_seen_at` 取最早提交时间，`last_observed_at` 取最新提交时间，`last_changed_at` 取最近一次文件变更提交时间；这些是 Git 历史导入基线的提交时间，不是 server 实时观察时间），否则返回 `history.not_found`。`initial_import` 只用于尚无任何节点的空路径；已有 Commit 封装节点的树按增量规则整合，已有本地 Observation 链且没有 Commit 封装节点时也必须按增量整合。
- 按输入顺序处理 `snapshot.commits`，不重新排序；`commit.id` 作为幂等键。树内已有对应 Commit 封装节点（`role = Commit` 且 `git.commit = Some(id)`）时只更新锚点与引用，不创建节点、不消耗 ID。
- 初始导入中改变文件的提交：为每个提交建立一个 Observation 节点（含一条 `source = Git` 的 change）再建立对应的 Commit 封装节点，`absorbed_node_ids = [observation]`、`change_count` 等于该 Observation 的 change 数；同一提交对同一文件的多次变化合并为一条 Observation/change。Observation 的 `started_at` 与 change 的 `observed_at` 按本节时间语义取 `committed_at` 作为历史时间点，`version`/`size` 为 `None`，`state` 按节点 kind：`Deleted` 为 `Deleted`，`Created`/`Modified`/`Restored`/`Merged` 为 `Present`。kind 规则：首次引入文件为 `Created`，删除为 `Deleted`，删除后重新引入为 `Restored`，多父合并引入内容为 `Merged`，其余为 `Modified`。
- 增量整合中改变文件的提交：若当前工作区链上存在未封装的 Active Observation 节点，建立 Commit 封装节点并按时间顺序吸收整条链（`absorbed_node_ids`、`change_count` 汇总），把链上节点标记 `Absorbed/Committed` 并设置 `absorbed_by`；若链为空，或 `file_change = Deleted` 而链尾状态不是 `Deleted`，则按状态转换与 `file_change` 补建一个 `source = Git` 的 Observation（`Added`/`Modified`/`Deleted` 结合前态得到 `Created`/`Restored`/`Modified`/`Merged`/`Deleted`，`version`/`size` 为 `None`，`observed_at` 按本节时间语义取提交时间）后再封装，保证提交不丢失文件变化记录。提交不改变文件（`file_change = None`）时不建立封装节点，只更新 refs 与 current 到最近的 Commit 封装节点。Git 导入产生节点或 change 时按本节时间语义同步更新 `last_changed_at` 为对应提交时间；删除提交补建 `Deleted` Observation 时，与已有工作区链一同封装，保留链上已有 change。
- Commit 封装节点的 `parent_ids` 对每个 `GitCommit.parents` 沿 `snapshot.commits` 的父链向上查找最近的 Commit 封装节点并去重；全部映射为空时退回上一 Commit 封装节点（线性增量或截断窗口）。Observation 链起点的 `parent_ids` 指向上一 Commit 封装节点，链内后续 Observation 指向上一 Observation。新 Commit 封装节点的 `git` 锚点写入 `commit`、`parent_commits`、`author_name`、`committed_at`，可确定时写入 `branch`；`worktree_state` 只写入 current/heads 的锚点，历史提交锚点省略它。
- 合并提交（`parents.len() > 1`）：Commit 封装节点使用多个 `parent_ids` 指向对应父 Commit 封装节点；被吸收的当前工作区链与合并内容合入产生的 Observation 链标记 `Absorbed/Committed`，不属于合并结果的旧 Observation 链标记 `Abandoned/Superseded`。合并提交有文件内容变化但当前链为空或未覆盖结果时，补建 `kind = Merged`、`state = Present` 的 Git Observation 并纳入吸收。
- refs/heads/current 更新：每个 `GitRef` 的 `commit` 按 `commit id -> Commit 封装节点` 映射，并在 `snapshot.commits` 的父提交关系中向上查找最近的 Commit 封装节点；找不到时 `node_id = None`，不引用不存在的节点。`snapshot.refs` 的输入 `node_id` 不被信任并由 core 重建；detached HEAD 以 `GitRefKind::Detached` 记录（`name = "HEAD"`）。`changed_refs` 返回相对树内旧 refs 新增或变化的引用，`refs` 以本次快照为准整体替换。
- `heads` 为每个分支与 detached HEAD 生成 `HistoryHead`，`reference` 为引用名，`node_id` 为映射节点，`state`/`version` 取映射节点最后被封装 Observation 的状态/版本；无法映射节点时 `node_id = None`、`version = None`，`state` 回退为同名旧 head 的状态或 `Unknown`。`current` 表示工作区当前位置：`worktree_state = Dirty` 时指向当前活动 Observation 链的最新节点并使用 HEAD 锚点，`Clean` 且 HEAD 对应 Commit 封装节点时指向该封装节点（未提交观察链应已被提交吸收），没有可映射节点时保持当前活动链或 `node_id = None`。`current.reference` 取 `snapshot.head.reference`，`current.git` 写入 HEAD 提交、分支与 `worktree_state`。
- 分支切换、detached HEAD：检测到 HEAD 的引用或提交变化且不是本次新增提交时，把原当前工作区 Observation 链标记 `Abandoned/BranchSwitch`，`current` 移到目标分支或 detached HEAD 对应节点。工作区从 `Dirty` 回到 `Clean` 且 HEAD 未变化时，丢弃的当前链标记 `Abandoned/Discarded`，`current` 回到 HEAD 对应节点；`worktree_state = Unknown` 时保留当前链与已有锚点，不判定丢弃。
- rebase、amend、force-push：refs 更新后，失去全部引用且不属于 current 工作区链的 Active Commit 封装节点及其不可达 Observation 链标记 `Archived/Rewritten`；仍被引用或属于 current 链的节点保持 `Active`。已被封装为 `Absorbed` 的子节点不因父 Commit 归档而改写状态。
- 初始导入遍历上限由 server Git 适配器执行并在截断时设置 `snapshot.truncated = true`；core 保留已导入部分并把 `GitIntegrationOutcome.truncated` 置为 `true`，不报错、不再二次截断。`GitSnapshot` 是内部输入，不持久化。Git 不可用时 server 不调用 `integrate_git`，已有树与锚点保持原样；core 不执行任何 Git 调用。
- `GitAnchor` 只保留作者姓名、提交与时间字段，不保存邮箱。更新后的 `refs`、`current`、`heads` 必须只引用本树中存在的节点；`current.node_id = None` 允许出现在尚无节点或无法对应的引用位置。

### 7.5 溯源与身份关联

```rust
pub enum ProvenanceOperation {
    Write,
    Undo,
}

pub enum ProvenanceStatus {
    Applied,
    Abandoned,
    NeedsReview,
}

pub struct ProvenanceContext {
    pub path: DocumentPath,
    pub version: DocumentVersion,
}

pub struct Provenance {
    pub id: ProvenanceId,
    pub operation: ProvenanceOperation,
    pub node_id: Option<HistoryNodeId>,
    pub principal: Principal,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub plugin_id: Option<PluginId>,
    pub plugin_version: Option<String>,
    pub plugin_command: Option<String>,
    pub proposal_id: Option<ProposalId>,
    pub undo_of: Option<ProposalId>,
    pub run_id: Option<RunId>,
    pub context: Vec<ProvenanceContext>,
    pub approved_by: Option<String>,
    pub created_at: Timestamp,
    pub base_fingerprint: Option<DocumentFingerprint>,
    pub new_fingerprint: Option<DocumentFingerprint>,
    pub status: ProvenanceStatus,
}

pub enum IdentityLinkKind {
    Candidate,
    Confirmed,
}

pub enum IdentityEvidence {
    SameFingerprint,
    ServerRename,
    StableId,
    UserConfirmed,
    FsRename,
}

pub struct IdentityLink {
    pub from: DocumentPath,
    pub to: DocumentPath,
    pub kind: IdentityLinkKind,
    pub evidence: Vec<IdentityEvidence>,
    pub created_at: Timestamp,
}
```

```rust
impl History {
    pub fn record_provenance(&mut self, provenance: Provenance);
    pub fn record_identity_link(&mut self, link: IdentityLink);
}
```

- `record_provenance` 按 `ProvenanceId` 写入或覆盖溯源表；重复 ID 按幂等更新处理，允许状态从 `NeedsReview` 等更新为 `Applied`/`Abandoned`，节点的 `change.provenance_id` 不因此自动改写。完整校验与持久化由 server 负责。
- `record_identity_link` 以 `(from, to)` 为键追加或更新关联：已存在时合并 `evidence`（保序去重）并按 `Confirmed` 优先更新 `kind`，保留原 `created_at`；不同 `(from, to)` 形成独立候选，不自动选择或删除其他候选。历史树本身不迁移或改写。
- 只有 `ServerWrite` 来源的 change 由 `observe` 关联 `provenance_id`；普通写入记录 `Write` 与 `proposal_id`，撤销记录 `Undo` 与 `undo_of` 并由 server 生成新的 `ProvenanceId`，不复用原写入 ID。`Provenance.node_id` 由 server 根据 `ObservationOutcome.node_id` 填写。
- 身份关联按路径为单位；`SameFingerprint` 只用于候选，`ServerRename`、`UserConfirmed` 与 `FsRename` 可以支持确认关联；`StableId` 保留为兼容枚举值，当前不产生。
- `HistorySummary` 返回以当前路径为 `from` 或 `to` 的关联，保持 `identity_links` 的写入顺序；查询不修改聚合。

### 7.6 查询

```rust
pub enum HistoryView {
    Active,
    Audit,
}

pub struct HistoryQueryContext {
    pub git_refreshed_at: Option<Timestamp>,
}

pub struct HistorySummary {
    pub path: DocumentPath,
    pub current: HistoryHead,
    pub heads: Vec<HistoryHead>,
    pub first_seen_at: Timestamp,
    pub last_observed_at: Timestamp,
    pub last_changed_at: Timestamp,
    pub last_node_id: Option<HistoryNodeId>,
    pub identity_links: Vec<IdentityLink>,
    pub git_refreshed_at: Option<Timestamp>,
}

pub struct HistoryCursor {
    pub node_id: HistoryNodeId,
}

pub struct HistoryTreeQuery {
    pub path: DocumentPath,
    pub view: HistoryView,
    pub reference: Option<String>,
    pub depth: Option<usize>,
    pub limit: Option<usize>,
    pub cursor: Option<HistoryCursor>,
}

pub struct HistoryTreeWindow {
    pub nodes: Vec<HistoryNode>,
    pub refs: Vec<GitRef>,
    pub current: HistoryHead,
    pub heads: Vec<HistoryHead>,
    pub truncated: bool,
    pub cursor: Option<HistoryCursor>,
    pub git_refreshed_at: Option<Timestamp>,
}

pub struct HistoryNodeDetail {
    pub node: HistoryNode,
    pub changes: Vec<HistoryChange>,
    pub absorbed_nodes: Vec<HistoryNode>,
}

pub struct HistoryChangesQuery {
    pub path: Option<DocumentPath>,
    pub since: Option<Timestamp>,
    pub view: HistoryView,
    pub page: PageRequest,
}

pub struct HistoryChangesPage {
    pub changes: Vec<HistoryChange>,
    pub page: PageInfo,
}

impl History {
    pub fn summary(
        &self,
        path: &DocumentPath,
        context: &HistoryQueryContext,
    ) -> Result<HistorySummary, ErrorReport>;

    pub fn tree_window(
        &self,
        query: &HistoryTreeQuery,
        context: &HistoryQueryContext,
    ) -> Result<HistoryTreeWindow, ErrorReport>;

    pub fn node_detail(
        &self,
        node_id: &HistoryNodeId,
    ) -> Result<HistoryNodeDetail, ErrorReport>;

    pub fn changes(
        &self,
        query: &HistoryChangesQuery,
    ) -> Result<HistoryChangesPage, ErrorReport>;

    pub fn provenance(
        &self,
        provenance_id: &ProvenanceId,
    ) -> Result<Provenance, ErrorReport>;
}
```

查询实现：

- `HistorySummary` 从指定路径的树计算路径、`current`、分支 `heads`、首次发现时间、最近观察时间、最近变更时间、最近节点 ID（按节点存储顺序的最后一个节点；无节点时省略）、以当前路径为 `from` 或 `to` 的身份关联与可选 `git_refreshed_at`。已删除文档保留树与摘要；路径不存在返回 `history.not_found`。
- `HistoryTreeWindow` 按 `Active` 或 `Audit` 过滤节点：`Active` 只保留 Active 的 Commit 封装节点与当前未提交的 Observation 链，`Audit` 返回全部节点与状态；`reference` 匹配 `heads`/`refs` 中的名字并作为遍历起点（未命中时返回空节点窗口，不报错），沿 `parent_ids` 限制 `depth`，`limit` 限制返回数量；结果按树内存储顺序排列。请求中的 `cursor.node_id` 表示上一页最后返回的节点，下一页从该节点之后继续，节点不存在时返回 `history.node_not_found`；`truncated` 标记窗口外仍有节点，且仅此时在响应中给出指向本页最后节点的 `cursor` 供继续加载。
- `HistoryNodeDetail` 按节点 ID 在全部树内查找（包括隐藏/已归档节点）；Observation 节点返回自身 changes；Commit 封装节点按 `absorbed_node_ids` 展开 changes，并以时间顺序返回 `absorbed_nodes`；节点缺失返回 `history.node_not_found`。
- `HistoryChangesPage` 支持按路径与 `since`（包含下界）过滤，按 `observed_at` 降序、`ChangeId` 降序排序，使用 `PageRequest`/`PageInfo` 分页；`path = Some(p)` 且路径从未出现时返回 `history.not_found`，`path = None` 时聚合工作区全部树，无历史时返回空页。`Active` 视图包含 Active Commit 封装节点所封装 Observation 节点与当前活动 Observation 链的 changes（排除 Abandoned/Archived 以及与隐藏节点关联的 changes）；`Audit` 包含全部节点与隐藏节点。
- `summary`/`tree_window` 的路径在历史中从未出现时返回 `history.not_found`；节点或溯源缺失分别返回 `history.node_not_found`、`history.provenance_not_found`。
- 时间过滤与排序使用与 series 相同的 UTC 毫秒纯比较辅助，不读取系统时钟。查询只读内存聚合；`git_refreshed_at` 由 server 的 Git 快照状态经 `HistoryQueryContext` 传入，Git 不可用时为空。查询不触发 Git 调用或持久化。

## 8 Bus 实现

### 8.1 内部标识与消息

```rust
pub struct CommandId(String);
pub struct QueryId(String);
pub struct EventTopic(String);
pub struct ServiceId(String);

impl CommandId {
    pub fn new(value: impl Into<String>) -> Result<Self, BusError>;
}
// QueryId、EventTopic、ServiceId 提供相同的构造校验接口
```

- 四个类型只用于 core 内部契约，字段私有，与 protocol 的 `PrimitiveId`、`EventTopic`、`ErrorCode` 分离；转换与映射由 server 完成。
- 标识值为点分隔的非空 ASCII 段（段内使用小写字母、数字、下划线或连字符），例如 `document.view`、`history.observe`、`plugin.<id>.invoke`；构造校验失败返回 `BusError::InvalidId`。内部标识可以随代码调整，不承诺 wire 稳定性。
- `BusCommand`、`BusQuery`、`BusEvent` 是类型化 Rust 值，不经过序列化。

```rust
pub trait BusCommand {
    type Output: 'static;
    fn id(&self) -> CommandId;
}

pub trait BusQuery {
    type Output: 'static;
    fn id(&self) -> QueryId;
}

pub trait BusEvent {
    fn topic(&self) -> EventTopic;
}

pub trait CommandHandler<C: BusCommand> {
    fn handle(&mut self, command: C) -> Result<C::Output, BusError>;
}

pub trait QueryHandler<Q: BusQuery> {
    fn handle(&self, query: Q) -> Result<Q::Output, BusError>;
}

pub trait EventHandler<E: BusEvent> {
    fn handle(&self, event: &E);
}
```

- `Output: 'static` 是类型擦除存储与返回 `Box<dyn Any>` 的必要约束；`C`、`Q`、`E` 在注册与分派时还要求 `'static`。
- 命令处理器持有可变状态；查询处理器只读；事件处理器通知已提交的状态变化。
- handler trait 不返回值给 Bus 事件分派；事件处理器失败通过 Bus 诊断记录，不影响其他订阅者与命令结果。
- 可为闭包提供 blanket 实现：`FnMut(C) -> Result<C::Output, BusError>` 实现 `CommandHandler<C>`，`Fn(Q) -> Result<Q::Output, BusError>` 实现 `QueryHandler<Q>`，`Fn(&E)` 实现 `EventHandler<E>`；闭包仍遵循相同的借用与错误契约。

### 8.2 Service 注册契约

```rust
pub trait Service {
    fn id(&self) -> ServiceId;
    fn register(&self, registrar: Registrar<'_>) -> Result<Registration, BusError>;
}
```

```rust
impl Registrar<'_> {
    pub fn register_command<C, H>(
        &mut self,
        id: CommandId,
        handler: H,
    ) -> Result<(), BusError>
    where
        C: BusCommand + 'static,
        H: CommandHandler<C> + 'static;

    pub fn register_query<Q, H>(
        &mut self,
        id: QueryId,
        handler: H,
    ) -> Result<(), BusError>
    where
        Q: BusQuery + 'static,
        H: QueryHandler<Q> + 'static;

    pub fn register_event<E, H>(
        &mut self,
        topic: EventTopic,
        handler: H,
    ) -> Result<(), BusError>
    where
        E: BusEvent + 'static,
        H: EventHandler<E> + 'static;

    pub fn publisher(&self) -> EventPublisher;
    pub fn finish(self) -> Registration;
}
```

- `Registrar` 在注册期间写出到本次注册的私有暂存区，并在校验时只读查阅已有注册表；它绑定单个 `ServiceId`，不直接改动已提交注册表。`Bus` 只有在 `service.register` 返回成功且 `Registration` 与本批次匹配后才一次性提交暂存项。
- 注册键必须显式传入：`BusCommand::id(&self)`、`BusQuery::id(&self)` 与 `BusEvent::topic(&self)` 是实例方法，注册时没有实例可供调用；同一命令/查询 Rust 类型也可以通过不同键注册（例如动态插件命令）。
- `Registration` 字段私有，保存本次注册的 `ServiceId`、处理器键与 Bus 私有注册所有权句柄（不进入 wire、不依赖全局计数器）；`finish()` 结束注册并返回注销句柄。`Service::register` 必须返回本次 Registrar `finish()` 的结果，Bus 校验归属不符时返回 `InvalidRegistration` 并丢弃暂存项。
- 命名空间校验：`ServiceId` 在活动注册中唯一（注销后可按同一 ID 重新注册）；每个 `CommandId`/`QueryId`/`EventTopic` 必须以 `ServiceId` 后跟 `.` 为前缀；重复 `ServiceId` 或处理器键落在当前 Service 命名空间之外返回 `NamespaceConflict`。同一 `CommandId`/`QueryId` 在已提交或本批次中重复注册返回 `DuplicateCommand`/`DuplicateQuery`；同一 `EventTopic` 允许不同 Service 各注册订阅者，但同一 Service 对同一 topic 重复注册返回 `DuplicateEvent`。
- 插件 host 在插件握手后以新的 `ServiceId`（例如 `plugin.<id>`）注册 `plugin.<id>.*` 处理器；插件停止时通过对应 `Registration` 注销，注销释放该 ServiceId 与命名空间。agent host 与 MCP host 使用既有命名空间，不额外创建共享命名空间。
- `Registrar` 绑定所属 Bus 与本次注册句柄；注册表关闭后创建 `Registrar` 或调用任何注册方法返回 `RegistrationClosed`。
- `publisher()` 返回与 Bus 共享事件队列的 `EventPublisher` 克隆，可在处理器构造或服务状态中保存，供状态提交后发布事件。

Bus 入口：

```rust
pub struct BusDiagnostic {
    pub topic: EventTopic,
    pub service_id: Option<ServiceId>,
    pub message: String,
}

impl EventPublisher {
    pub fn publish<E: BusEvent + 'static>(&self, event: E);
}

impl Bus {
    pub fn register_service(&mut self, service: &dyn Service) -> Result<Registration, ErrorReport>;
    pub fn unregister(&mut self, registration: Registration) -> Result<(), ErrorReport>;
    pub fn dispatch_command<C: BusCommand + 'static>(
        &mut self,
        command: C,
    ) -> Result<C::Output, ErrorReport>;
    pub fn dispatch_query<Q: BusQuery + 'static>(
        &self,
        query: Q,
    ) -> Result<Q::Output, ErrorReport>;
    pub fn flush_events(&mut self);
    pub fn take_diagnostics(&mut self) -> Vec<BusDiagnostic>;
    pub fn close(&mut self);
}
```

- `register_service` 查询/校验 `ServiceId` 与命名空间，构造绑定本次暂存的 `Registrar` 并调用 `service.register`；`BusError` 转为单条目 `ErrorReport`。注册失败、返回 `Err` 或返回不匹配的 `Registration` 时不提交任何暂存项，不留下半注册状态。
- `unregister` 按 `Registration` 的所有权句柄移除该次注册拥有的全部命令、查询处理器与事件订阅；其他注册的条目保持不变。重复注销、已释放或属于其他 Bus 的句柄返回 `InvalidRegistration`（转为内部错误 `ErrorReport`）。
- `close` 关闭注册表并拒绝新的 `register_service` 与 Registrar 注册（返回 `RegistrationClosed`）；已有注册的注销仍可执行，已注册处理器与已入队事件保持可用，由 server 停止接受新命令、等待在途处理后释放 Bus。
- `dispatch_command`、`dispatch_query`、`EventPublisher::publish` 的 `'static` 约束与关联输出约束一起保证类型擦除存储可安全 downcast；不满足时在编译期拒绝，而非运行时 panic。

### 8.3 分派、事件与并发规则

- Bus 使用类型擦除存储：内部以 `CommandId -> 注册项`、`QueryId -> 注册项` 与 `EventTopic -> Vec<订阅项>` 保存处理器，注册项持有 `TypeId`、所有权句柄与 `Box<dyn Erased*Handler>`；注册时以绑定 `C`/`Q`/`E` 的私有泛型适配器结构（例如 `CommandAdapter<C, H>`）实现对象安全的擦除 trait，避免未约束类型参数，适配器用 `Box<dyn Any>` 与 downcast 完成参数/输出转换，不使用 `unsafe`。公开分派入口保持 `C`/`Q`/`E` 静态类型。
- 分派时先按实例返回的 `command.id()`/`query.id()` 查找键，再用 `TypeId` 校验处理器类型；未知键返回 `UnknownCommand`/`UnknownQuery`，键存在但类型不匹配返回 `TypeMismatch`（均映射为 `internal`）。命令/查询实例的键必须与注册键一致；事件发布时使用 `event.topic()` 路由，没有订阅者的 topic 静默忽略。处理器返回 `BusError::HandlerFailed` 时由 dispatch 转为 `ErrorReport`，保留原始 `CoreError` 的 code、details 与 source。
- 命令由 server 串行调用；`Bus` 不内置锁、线程池或异步执行。`dispatch_command` 在执行处理器前记录事件队列长度：处理器返回成功时调用 `flush_events` 分派当前队列（含此前未刷新与本轮新增事件，按入队顺序）；返回 `Err` 时截断并丢弃本轮执行期间新入队的事件，不改变此前已入队事件。查询处理器只读、不发布事件；即使查询处理器持有 publisher，`dispatch_query(&self)` 也不刷新事件队列，事件留待后续命令或显式 `flush_events`。
- `EventPublisher` 是 `Clone` 的轻量句柄，`publish` 读取 `event.topic()` 并把 `(EventTopic, Box<dyn Any>)` 追加到与 Bus 共享的事件队列；发布只做内存入队，无 I/O 与失败返回。事件队列按 FIFO 保存；事件处理器内再次发布的事件排在当前批次之后，在下一次 `flush_events` 或后续命令后分派，避免递归分派。Boxed 事件保留其 `TypeId`，分派时与订阅项类型比较后 downcast 为 `&E`。
- `flush_events` 先取出当前队列快照再分派（分派期间不持有队列的可变借用）：按 topic 找到订阅项，按注册顺序同步调用 `EventHandler`。单个事件处理器 panic 通过 `catch_unwind(AssertUnwindSafe(..))` 捕获并生成 `BusDiagnostic`，类型不匹配的事件订阅项同样跳过并记录诊断；其他订阅者继续执行，事件错误不改变命令返回值。`take_diagnostics` 取走并清空诊断供 server 记录日志。
- 订阅项按全局注册序列插入，注销后移除；同一 topic 的不同 Service 订阅者保持注册先后顺序。`EventHandler` 只做通知，不应递归调用 `dispatch_command`；需要后续动作时，server 在事件分派完成后调度新的命令。
- 并发边界：Bus、Registrar 与 EventPublisher 在单线程内使用；注册存储由 Bus 独占，`EventPublisher` 通过单线程共享所有权持有事件队列（不要求 `Send`/`Sync`，不引入系统锁）。server 持有 Bus 并串行化命令，查询可基于 server 持有的快照并发安排，但进入同一 Bus 的调用由 server 外部顺序化。`Bus` 不提供全局可变状态或进程级单例。

## 9 实现约束与可见性

- 所有公开类型与操作提供英文文档注释；错误消息使用英文，不生成面向用户的本地化文案。
- 领域值类型实现 `Clone`、`Debug` 与必要的 `PartialEq`/`Eq`；`History` 聚合保持按值持有，不承诺轻量克隆；`ErrorReport`、`Bus`、`Registration` 与 handler 对象不实现 `Clone`。
- 不变量集中在构造器、状态转换函数与配置组装入口；所有改变聚合状态的方法保持内部字段合法，查询方法不修改状态。
- `ErrorReport`、模块错误与 Bus 错误不进入 protocol wire；server 负责 primary 选择、message/hint 补充、日志与协议映射。
- 公开导出：`Workspace` 及根/状态/路径/配置类型与 `WorkspaceError`/`LockHolder`/`LockMode`、`Document` 及观察/元数据/链接/标签/生命周期/摘要类型与 `DocumentError`、`History` 及节点/change/series/查询/Git/溯源/身份类型与 `HistoryError`、`CoreError`/`ErrorReport`、`Bus`/`Service`/`Registrar`/`Registration`/`EventPublisher`/handler traits、`BusError` 与 `BusDiagnostic`。
- core 不实现文件扫描、锁、持久化、Git 命令、配置解析器、协议编解码、协议事件订阅/过滤/背压/投影、权限执行或跨进程通信；server 通过组合这些值、调用纯操作并提供输入/ID/时间戳/注册句柄来完成运行时。core 的 Bus 事件 fan-out 只属于进程内 `EventHandler` 分派，不承担客户端订阅与事件传输。
- 公开 API 的错误类型保持统一：Workspace、Document 与 History 的可失败入口返回 `Result<T, ErrorReport>`；Bus 的 `Service::register`、`Registrar` 与 handler trait 返回 `BusError`，Bus 分派入口返回 `Result<T, ErrorReport>`。
