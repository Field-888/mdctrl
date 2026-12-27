# MVP1 core 阶段设计

> 文档状态：评审中 · 最后复核：2026-12-23

**维护人**：Field-888

**参与**：ylgd0915（Workspace、Document、History 与 server 对接） · silkage15（View、CJK 与客户侧契约）

**相关文档**：[foundation 阶段设计](README.md) · [protocol 阶段设计](protocol.md) · [MVP1 总体规划](../../README.md) · [MVP1 设计编写规范](../README.md) · [core 技术文档](../../../crates/mdctrl-core/README.md) · [core 实现](../../../crates/mdctrl-core/implementation.md) · [架构](../../../architecture.md) · [技术选型](../../../techStack.md)

**目录**

- [1 定位与范围](#1-定位与范围)
- [2 模块组织与依赖](#2-模块组织与依赖)
- [3 错误模型](#3-错误模型)
- [4 Workspace](#4-workspace)
- [5 Document](#5-document)
- [6 History](#6-history)
- [7 Bus](#7-bus)
- [8 协作约定与验证](#8-协作约定与验证)

## 1 定位与范围

`mdctrl-core` 是 MVP1 的领域基础库。它用值类型表达工作区、文档、历史和控制模型，用同步纯函数完成状态分类、路径校验、配置组装、文档观察合并、历史节点转换和 Bus 注册分派。core 不读取文件、不访问网络、不读取系统时钟与环境变量、不启动线程；它只依赖 `mdctrl-protocol` 的基础值，不构造 protocol 的请求、回复或事件 DTO，也不实现 serde。文件读取、持久化、锁、ID 与时间生成、配置 TOML 解析和协议投影都由 server 持有并调用 core 完成。

```mermaid
flowchart LR
  P["mdctrl-protocol 基础值<br/>DocumentPath / 版本 / Timestamp / Value / ErrorCode"]
  subgraph Core["mdctrl-core"]
    W["Workspace"]
    D["Document"]
    H["History"]
    B["Bus"]
    E["Error"]
  end
  R["mdctrl-render<br/>元数据、标签、生命周期"]
  S["mdctrl-server<br/>I/O、持久化、调度、ID、协议投影"]

  P --> W
  P --> D
  P --> H
  P --> B
  P --> E
  D --> R
  W --> S
  D --> S
  H --> S
  B --> S
  E --> S
```

图中箭头表示基础值提供关系与领域能力的使用方向；第 2 节的模块依赖图统一按“依赖方 → 被依赖方”绘制。

MVP1 的 core 范围包括四块领域能力与统一错误模型：

| 模块 | MVP1 实现内容 | 主要使用方 |
| --- | --- | --- |
| Workspace | 根标记与状态分类、路径词法校验、配置模型与组装、配置警告 | server 启动、配置加载、路径校验 |
| Document | 文档状态与观察合并、元数据、标签、生命周期、链接分类、摘要、exact 版本检查 | server 文档发布与投影；render 元数据与标签/生命周期规则 |
| History | 最小观察聚合、`History::new` / `Default`、Modified series、`observe` 与按既有 ID 重放 | server 基础历史写入与恢复 |
| Bus | 内部标识、命令/查询/事件注册、Service/Registrar/Registration、事件队列与同步分派 | server 组合根、服务注册与运行时分派 |
| Error | `CoreError`、`ErrorReport`、模块错误枚举与错误码映射 | server 错误投影、日志与 client 错误展示 |

Git 整合、Commit 封装、历史查询、历史保留策略、溯源、身份关联、配置写入辅助以及后续阶段才会使用的历史文件不进入 MVP1 的源码结构，相关类型在长期文档中保留，待对应阶段扩展时加入。MVP1 的 History 只定义 Observation 节点所需的字段，节点角色、kind 与 status 枚举保留长期取值，便于 server 历史表与未来阶段兼容。

## 2 模块组织与依赖

MVP1 的源码按领域职责分为错误、Workspace、Document、History 和 Bus 五个部分，模块内部再按模型、输入观察、状态转换和错误拆分。目录结构与长期设计保持同名，未进入本阶段的文件不提前建立。

```text
crates/mdctrl-core/src/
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

| 模块 | 职责 | 关键类型 |
| --- | --- | --- |
| `error` | 错误 trait、非空错误报告与错误上下文辅助 | `CoreError`、`ErrorReport` |
| `workspace` | 工作区值模型、根状态分类、路径规则、配置层与有效配置 | `Workspace`、`WorkspaceState`、`EffectiveConfig`、`ConfigWarning` |
| `document` | 文档当前快照、观察合并、元数据、标签、生命周期、链接分类与摘要 | `Document`、`DocumentObservation`、`TagSet`、`DocumentLink` |
| `history` | 文档观察链的节点、change、series 与观察转换 | `History`、`HistoryNode`、`HistoryChange`、`SeriesPolicy` |
| `bus` | 进程内命令、查询、事件和服务注册分派 | `Bus`、`Service`、`Registrar`、`Registration`、`EventPublisher` |

```mermaid
flowchart TB
  PB["protocol 基础值"]
  E["error"]
  W["workspace"]
  D["document"]
  H["history"]
  B["bus"]

  E --> PB
  W --> E
  W --> PB
  D --> E
  D --> W
  D --> PB
  H --> E
  H --> W
  H --> D
  H --> PB
  B --> E
  B --> PB
```

图中箭头由依赖方指向被依赖方。依赖保持单向无环：`error` 只依赖 protocol 基础值；`workspace` 依赖 `error` 与 protocol 基础值；`document` 依赖 `error`、`workspace` 及 protocol 基础值；`history` 依赖 `error`、`workspace` 配置、`document` 观察模型与 protocol 基础值；`bus` 只依赖 `error` 和 protocol 基础值。`lib.rs` 负责模块声明与公开导出，内部辅助类型和聚合的可变字段保持私有。

| 依赖 | 用途 | 版本与 feature | 许可证 | 体积 / 平台影响 | 回退 |
| --- | --- | --- | --- | --- | --- |
| `thiserror` | 模块错误枚举的 `Display`/`Error` 派生 | 复用 workspace 统一版本；过程宏仅编译期 | MIT OR Apache-2.0 | 编译期开销小，运行时无额外依赖；纯 Rust | 手工实现 `Display`/`Error` |

core 不引入 serde、异步运行时、时间库或文件/网络客户端；依赖版本由 workspace 统一管理，实施前按流程确认。`mdctrl-protocol` 作为内部路径依赖提供基础值，不进入额外外部依赖表。

公开导出按领域组织：crate root 导出 `CoreError`、`ErrorReport`、`Workspace`、`Document`、`History`、`Bus` 及其主要契约类型；各模块通过 `workspace::*`、`document::*`、`history::*`、`bus::*` 暴露模块错误和领域值。core 不导出 serde 辅助类型、protocol runtime/domain DTO 或仅供 server 使用的内部句柄。

## 3 错误模型

core 的统一错误路径如下：每个模块用 `thiserror` 定义具体错误枚举并实现 `CoreError`，公开可失败操作在模块边界将错误转换为 `ErrorReport`，server 再把报告投影为 `ErrorInfo`、日志与诊断。

```mermaid
flowchart LR
  WE["WorkspaceError"] --> CR["CoreError"]
  DE["DocumentError"] --> CR
  HE["HistoryError"] --> CR
  BE["BusError"] --> CR
  CR --> ER["ErrorReport<br/>至少一条，按产生顺序"]
  ER --> PROJ["server 错误投影"]
  PROJ --> INFO["ErrorInfo / details.related"]
  PROJ --> LOG["日志与诊断"]
```

`CoreError` 只暴露稳定错误码与可公开的结构化 `details`，错误文本使用英文，`source` 链由 `Error` trait 保留在 Rust 错误对象中。`ErrorReport` 私有保存条目列表并始终保持非空，公开接口为：

```rust
pub trait CoreError: std::error::Error + Send + Sync {
    fn code(&self) -> ErrorCode;
    fn details(&self) -> Option<Value>;
}

pub struct ErrorReport {
    entries: Vec<Box<dyn CoreError>>,
}

impl ErrorReport {
    pub fn new<E: CoreError + 'static>(error: E) -> Self;
    pub fn push<E: CoreError + 'static>(&mut self, error: E);
    pub fn len(&self) -> usize;
    pub fn primary(&self) -> &(dyn CoreError + 'static);
    pub fn entries(&self) -> impl Iterator<Item = &(dyn CoreError + 'static)> + '_;
}
```

`ErrorReport` 不实现 `Clone`、`Default` 或空构造，不保存 message、hint、日志字段、重试决策或退出码。第一个条目作为 server 投影的主错误，其余条目按顺序进入 `details.related`；单错误操作返回条目数为 1 的报告。`retryable` 由 protocol 错误码定义，core 不维护第二份重试表；`history.lagged` 作为 protocol 警告，不进入 `ErrorReport`。

| 错误类型 | MVP1 主要变体 | protocol 错误码 |
| --- | --- | --- |
| `WorkspaceError` | `NotFound`、`NotInitialized`、`Locked`、`ConfigInvalid`、`ConfigConflict`、`ConfigForbidden`、`SchemaUnsupported`、`SchemaMigrationFailed`、`StateInvalid`、`NotWritable`、`PathRejected` | `workspace.not_found`、`workspace.not_initialized`、`workspace.locked`、`workspace.config_invalid`、`workspace.config_conflict`、`workspace.config_forbidden`、`workspace.schema_unsupported`、`workspace.schema_migration_failed`、`workspace.state_invalid`、`workspace.not_writable`、`path.rejected` |
| `DocumentError` | `NotFound`、`Unreadable`、`StateUnknown`、`VersionMismatch` | `document.not_found`、`document.unreadable`、`document.state_unknown`、`document.version_mismatch` |
| `HistoryError` | `NotFound`、`NodeNotFound`、`ProvenanceNotFound`、`Unavailable` | `history.not_found`、`history.node_not_found`、`history.provenance_not_found`、`history.unavailable`；MVP1 观察路径不产生查询/溯源错误，`Unavailable` 只由 server 历史存储边界与后续查询路径使用，不进入 MVP1 协议回复 |
| `BusError` | `DuplicateCommand`、`DuplicateQuery`、`DuplicateEvent`、`NamespaceConflict`、`UnknownCommand`、`UnknownQuery`、`HandlerFailed`、`TypeMismatch`、`InvalidId`、`InvalidRegistration`、`RegistrationClosed` | `HandlerFailed` 保留原 `CoreError` 的码与 details；其余内部注册/分派错误映射为 `internal` |

错误上下文只包含工作区相对路径、版本、标识、配置层与点分隔键路径，不包含绝对外部路径、凭据、环境变量或进程句柄。`WorkspaceError::Locked` 使用可投影的 `LockHolder { pid, mode, started_at, protocol_version }`；`DocumentError::VersionMismatch` 在存在当前版本时携带 `current`；`HistoryError::Unavailable { reason, source }` 把底层来源保留在 source 链，不进入公开 details。`BusError::HandlerFailed` 通过透明源包装保留处理器错误，其 `code()` 与 `details()` 委托原始 `CoreError`，不会把领域错误降级为 `internal`。

## 4 Workspace

### 4.1 模型、根与状态分类

Workspace 表达工作区身份、根路径、状态、schema 版本与有效配置。core 中的 `WorkspaceRoot` 只保存由 server 规范化后的绝对路径并校验其为非空绝对路径；文件发现、标记读取、加锁、初始化和迁移由 server 执行，core 只接收输入并做分类与校验。`display_name` 不进入 core 的 `Workspace` 模型，由 server 从工作区根目录名派生并同时投影到 `WorkspaceInfo` 与 `WorkspaceStatus`，不暴露绝对路径。

```rust
pub struct Workspace {
    id: WorkspaceId,
    schema_version: WorkspaceSchemaVersion,
    root: WorkspaceRoot,
    state: WorkspaceState,
    config: EffectiveConfig,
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

`Workspace::new` 校验根路径、标记与 schema 的一致性，聚合字段只通过访问器读取。合法的 `WorkspaceState::Error` 可以构造成 `Ok(Workspace)` 供 server 保留诊断信息，由 server 在加载或握手阶段映射为 `workspace.schema_unsupported` 或 `workspace.state_invalid`。`Workspace::classify(markers, observed_schema, supported_schema)` 是纯函数，分类规则如下：

```mermaid
flowchart LR
  M["RootMarkers"] --> C{"Workspace::classify"}
  S["observed_schema / supported_schema"] --> C
  C -->|"双标记且 schema 相等"| Ready["Ready"]
  C -->|"双标记且 schema 较旧"| Migrating["Migrating"]
  C -->|"双标记且 schema 较新"| Error["Error"]
  C -->|"双标记但缺少 schema"| Invalid["workspace.state_invalid"]
  C -->|"仅共享标记"| Shared["SharedOnly"]
  C -->|"仅本地标记"| Local["LocalOnly"]
  C -->|"两个标记都缺失"| NotFound["workspace.not_found"]
```

server 从起点向上发现根后传入标记和 schema，再按分类结果执行本地状态补全、迁移或拒绝；`SharedOnly`、`LocalOnly` 和 `Migrating` 的物理转换由 server 驱动。`LockHolder` 与 `LockMode` 作为 `WorkspaceError::Locked` 和 `workspace.locked` 错误的上下文值，由 server 填入进程与实例信息。

### 4.2 路径与配置

`validate_document_path(input: &str) -> Result<DocumentPath, ErrorReport>` 复用 protocol `DocumentPath` 的词法构造，将构造失败转为 `WorkspaceError::PathRejected`。它拒绝绝对路径、前导 `/`、空段、`.`、`..`、NUL、盘符、UNC、大小写无关的 `.mdctrl`/`.git` 段以及超过 4096 字节的路径；符号链接解析、真实路径规范化、文件存在性和内层工作区边界由 server 完成。配置中的 glob 通过内部 `validate_glob_pattern` 做词法检查，glob 匹配本身由 server 扫描器执行。

配置模型保留长期设计的十个分区，`ConfigLayer` 保存解析后的 `Value` 表、层类型与 `ConfigFingerprint`，`ConfigOverrides` 保存启动参数覆盖。`assemble_config(layers, overrides)` 的优先级从低到高为内置默认、共享层、本地层、启动参数覆盖；core 不解析 TOML、不计算配置指纹、不写回文件，server 负责将 TOML 转成 `Value`、计算指纹和热加载。

```mermaid
flowchart LR
  Defaults["内置默认"] --> A["assemble_config(layers, overrides)"]
  Shared["Shared 层"] --> A
  Local["Local 层"] --> A
  Overrides["启动参数覆盖"] --> A
  A --> Eff["EffectiveConfig"]
  A --> W["ConfigWarning<br/>UnknownKey / SuspectedCredential"]
  A --> Err["ErrorReport<br/>workspace.config_invalid / workspace.config_forbidden"]
```

配置分区覆盖 `[workspace]`、`[tags]`、`[history]`、`[index]`、`[health]`、`[media]`、`[plugins]`、`[agent]`、`[git]` 与 `[logging]`。MVP1 server 实际消费工作区、历史、索引和日志相关分区；`[tags]`、`[health]`、`[media]`、`[plugins]`、`[agent]`、`[git]` 等其余分区由 core 按配置模型做类型、层约束和值域校验并保留在 `EffectiveConfig` 中，以兼容已有 `mdctrl.toml` 和后续阶段。每个分区有对应的公开字段结构体与 `Default` 内置默认值；字段命名与 core 的 [workspace 文档](../../../crates/mdctrl-core/workspace.md#7-配置模型) 保持一致。

| 配置行为 | 结果 |
| --- | --- |
| 共享层与本地层存在同名键 | 本地层按优先级覆盖共享层 |
| 本地层包含共享语义键 | `workspace.config_forbidden` |
| 类型或值域非法 | `workspace.config_invalid`，上下文包含层与键路径 |
| 未知键 | 保留原始值，在有效配置中忽略该键并生成 `ConfigWarningKind::UnknownKey` |
| 共享层出现疑似凭据值 | 不阻断加载，生成 `ConfigWarningKind::SuspectedCredential` |
| 启动参数包含未知覆盖键 | `workspace.config_invalid` |
| 重复提供同一配置层 | `workspace.config_invalid` |

`ConfigWarning` 与 `ConfigWarningKind` 的结构为：

```rust
pub enum ConfigLayerKind {
    Shared,
    Local,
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

`assemble_config` 返回 `ConfigAssembly { config, warnings }`；`EffectiveConfig.layers` 只保留参与组装的共享层与本地层，并按优先级排序，内置默认与启动参数覆盖不作为文件层进入该列表。配置写入辅助 `validate_config_layer` 在 MVP1 没有配置写入原语，保留在长期文档和后续配置写入路径中，不进入本阶段公共导出。server 由 `EffectiveConfig` 生成 protocol `ConfigSummary.sections`，并将 `ConfigAssembly.warnings` 投影为 `ConfigSummary.warnings`；热加载失败时，server 在 protocol 投影层追加 `layer = 失败配置层`、`key_path = ""`、`kind = ReloadFailed`、`message = Some(reason)` 的配置警告，core 自身只产生 `UnknownKey` 与 `SuspectedCredential`。

## 5 Document

### 5.1 模型与观察合并

Document 保存单篇文档的当前快照，不保存观察历史和来源时间。`DocumentObservation` 是 server 交给 core 的输入，同时也是 History 的输入；`from_observation` 建立初始状态，`observe` 应用后续观察并更新状态，`summary` 生成列表与搜索使用的摘要。

```rust
pub struct Document {
    path: DocumentPath,
    state: DocumentState,
    version: Option<DocumentVersion>,
    size: Option<ByteSize>,
    modified_at: Option<Timestamp>,
    metadata: DocumentMetadata,
}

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
```

同一份观察同时进入 Document 与 History，Document 更新当前快照，History 追加观察链：

```mermaid
flowchart LR
  Obs["DocumentObservation"]
  Obs -->|"Document::observe"| Doc["Document 当前快照"]
  Obs -->|"History::observe"| Hist["History 观察链"]
  Doc --> Sum["DocumentSummary"]
  Hist --> Out["ObservationOutcome<br/>节点/change/head"]
```

| 当前状态 | 观察状态 | 新状态 | 版本、大小、时间与元数据 |
| --- | --- | --- | --- |
| 任意（含初始） | `Present` | `Present` | 以观察值替换；缺失字段清空，元数据缺失时使用空默认值 |
| 任意（含初始） | `Unreadable` | `Unreadable` | 保留上一次可读的版本、大小、时间与元数据 |
| 任意（含初始） | `Unknown` | `Unknown` | 保留上一次可读的版本、大小、时间与元数据 |
| 任意（含初始） | `Deleted` | `Deleted` | 保留上一次可读的版本、大小、时间与元数据 |

`from_observation` 与 `observe` 不返回错误，读取失败、缺失与覆盖缺口已由观察状态表达；`observe` 不改变 `path`，调用方保证观察与文档实例属于同一路径。初始观察不是 `Present` 时建立对应状态，版本、大小与修改时间保持 `None`，元数据使用空默认值。`Document::summary()` 返回 `DocumentSummary { path, title, state, version, size, modified_at, lifecycle, tags }`，未知字段保持 `None`，server 投影时省略未知字段而不是填 0。`Document::check_exact_version(expected)` 只比较 `DocumentFingerprint`，不比较 `DocumentRevision`；失配时返回带 `expected` 与可选 `current` 的 `DocumentError::VersionMismatch`。

### 5.2 元数据、标签与生命周期

core 的 `DocumentMetadata` 包含 `title`、`tags`、`lifecycle` 与原始 `frontmatter: BTreeMap<String, Value>`，是领域模型；protocol 的同名 `DocumentMetadata` 是“摘要 + frontmatter”载荷，两者职责不同。`title` 由 render/server 按 frontmatter 标题优先、首个标题其次的规则归一化后传入；`frontmatter` 保留解析后的原始键值。`DocumentLifecycle` 包含 `state`、可选 `reviewed_at` 和可选 `owner`，`DocumentLifecycleState` 使用 `Draft`、`Review`、`Confirmed`、`Archived`、`Unknown`。`TagSet` 包含可选内置标签 `BuiltinTag` 与自定义标签列表 `Vec<String>`，内置标签为 `overview`、`design`、`guide`、`reference`、`operations`、`policy`、`release`、`note`。

`TagSet::classify(raw)` 接收 frontmatter 中的字符串标签，返回 `TagClassification { tags, ignored_builtin }`。标签先做首尾空白清理；内置标签按 ASCII 大小写无关匹配，多个内置标签取第一个，其余记入 `ignored_builtin` 供调用方即时使用；自定义标签转小写并归一化为 kebab-case，去重且保留首次出现顺序，不能复用内置名称，未注册自定义标签仍保留在列表中。`DocumentLifecycle::normalize(state, reviewed_at, owner)` 识别四种生命周期值，缺失或非法值归一化为 `Unknown`，复核时间与 owner 按输入保留。render 在构建 `DocMetadata` 时调用这两个纯函数并只保留归一化后的 `TagSet`、生命周期和元数据；`ignored_builtin` 不写入 `DocumentMetadata`，server 根据 `frontmatter` 中保留的原始标签值生成多内置标签诊断并组装 `DocumentObservation`。多内置标签诊断以文档级 `ViewDiagnostic` 投影，稳定 code 为 `document.tag_conflict`、严重度为 warning，位置取 render 的可选 `DocMetadata.frontmatter_span` 转换后的源码区间；字段缺失或无法定位时省略位置并按文档起始页返回。

### 5.3 链接分类

`DocumentLink` 表达文档中的链接值，字段为 `target`、`kind`、可选 `anchor`、`source_span` 与可选 `resolved_path`。`LinkKind` 使用 `Document`、`Resource`、`External` 与 `Unresolved`；server/index 负责将原始目标解析为 `ResolvedTarget` 和 `LinkResolution`，core 只做最终分类，不解析 URL、不检查文件系统、不生成标题锚点。分类接口与输入类型固定为：

```rust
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

server/index 在目标带 `#fragment` 时始终传入对应的 `anchor: Some(..)`，即使尚不确定锚点是否存在；`anchor_exists` 仅在取得目标文档大纲或等价锚点证据后填真实值，无法取得锚点材料时不得判定锚点缺失，按 `anchor_exists = true` 传入以保留目标，符合“文件存在而无当前锚点材料时不能判定锚点缺失”的边界。

```mermaid
flowchart TD
  In["LinkResolution + raw_target/anchor/source_span"] --> C{"DocumentLink::classify"}
  C -->|"External"| Ext["LinkKind::External"]
  C -->|"Document + 路径 + 锚点存在或无锚点"| Doc["LinkKind::Document"]
  C -->|"Document + 锚点缺失"| Unres1["LinkKind::Unresolved"]
  C -->|"Resource + 路径"| Res["LinkKind::Resource"]
  C -->|"目录、缺失、内部、越界或非法"| Unres2["LinkKind::Unresolved"]
  C -->|"Document/Resource 缺少 resolved_path"| Unres3["LinkKind::Unresolved"]
```

分类结果中，`Document` 保留解析路径和有效锚点；`Resource` 保留解析路径，不保留锚点；`External` 只保留原始目标与源码位置；`Unresolved` 清空解析目标并保留原始目标与源码位置。纯锚点、wiki 链接与带锚点目标由 server/index 统一提供解析证据，core 使用同一输入规则完成分类，保证 View 中的 `ViewLink` 与链接查询结果使用同一组 `LinkKind`。

## 6 History

### 6.1 MVP1 最小观察模型

MVP1 的 History 用于保存文档观察链，所有变化判定由纯函数 `History::observe` 完成，server 负责将结果写入 `history.db`。聚合以 `DocumentPath` 为键维护 `HistoryTree`，每个节点保存身份、角色、观察 kind、状态、版本、父节点、时间、change 数量与 `status` 字段；Observation 节点包含一条或多条 `HistoryChange`。MVP1 只产生 Observation 角色与 Active 状态的节点，节点角色、kind 与 status 枚举保留长期取值，与 server `history.db` 的枚举取值和后续阶段兼容。

```rust
pub struct History {
    trees: BTreeMap<DocumentPath, HistoryTree>,
}

pub struct HistoryTree {
    path: DocumentPath,
    nodes: Vec<HistoryNode>,
    current: HistoryHead,
    first_seen_at: Timestamp,
    last_observed_at: Timestamp,
    last_changed_at: Timestamp,
}

pub struct HistoryHead {
    pub node_id: Option<HistoryNodeId>,
    pub state: DocumentState,
    pub version: Option<DocumentVersion>,
}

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
}
```

`History` 提供 `new()` 与 `Default`，二者都返回没有路径、节点和 change 的空聚合，`new()` 调用 `Default::default()`。新树的 `current` 没有节点 ID，状态为 `Unknown`，版本为空，`first_seen_at`、`last_observed_at` 与 `last_changed_at` 由首次观察时间初始化；首次有效观察按无基础节点处理。`HistoryNode` 是聚合内部实体，字段保持私有并通过只读访问器暴露，构造与更新仅在 History 内部模块可见，以维护 Observation 节点的 `kind`、`state` 必有、`changes` 非空且与节点 kind 对齐等不变量；`HistoryHead`、`HistoryChange` 作为值对象保留公开字段。Commit 封装节点所需的 `absorbed_by`、`absorbed_node_ids`、Git 锚点、status_reason、溯源与身份关联字段属于后续阶段，MVP1 的 `HistoryNode` 和 `HistoryChange` 不包含这些字段；`ObservationContext.provenance_id` 沿用长期可选字段，MVP1 server 传入 `None`，change 也不保存溯源 ID。Git 整合、Commit 封装、Provenance 与 IdentityLink 及其转换留在长期文档，后续阶段扩展类型与表结构时补齐。

Observation 的时间与结构字段按以下规则更新：每次 `observe` 更新 `last_observed_at`；只有新建节点或 change 时更新 `last_changed_at`；新建节点时 `started_at` 取本次观察时间，新建 Modified 节点时 `ended_at` 与 `started_at` 相同；追加 Modified series 时更新该节点的 `ended_at`、`change_count` 与最后一次可读版本；非 Modified 单 change 节点的 `ended_at` 为 `None`；新建节点的 `parent_ids` 指向新建前的当前 head（MVP1 为上一 Observation 节点，链起点为空；后续阶段链起点指向上一 Commit 封装节点）。重放时 ID 请求顺序固定为“需要新建节点时先取节点 ID，再取 change ID；追加 series 只取 change ID”，不创建节点或 change 时保持 `None`。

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

pub trait HistoryIdSource {
    fn next_node_id(&mut self) -> HistoryNodeId;
    fn next_change_id(&mut self) -> ChangeId;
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

`observe` 是同步纯内存操作，不返回错误，不持久化，也不读取系统时钟；时间窗口计算统一使用 protocol `Timestamp::unix_millis` 转换后的 UTC 毫秒差，时钟回拨时差值饱和为 0。它按观察输入更新路径树与当前 head，只有新建节点或 change 时才向 `HistoryIdSource` 请求对应 ID；不创建节点或 change 时不消耗 ID。

```mermaid
flowchart TD
  A["observe(observation, context, ids)"] --> N["读取 current 指向的基础 Observation 节点状态<br/>（不把 head.state = Unknown 当作可读性状态）"]
  N --> B{"观察状态为 Unknown?"}
  B -->|"是"| B1["只更新 head.state，保留节点与 change"]
  B -->|"否"| C{"是否从 Unreadable / Deleted 恢复为 Present?"}
  C -->|"是"| C5["新建 Restored 节点 + change（优先于指纹比较）"]
  C -->|"否"| D0{"首次观察或状态变化?"}
  D0 -->|"首次可读"| C1["新建 Created 节点 + change"]
  D0 -->|"首次或状态变化为 Unreadable/Deleted"| C2["新建对应节点 + change"]
  D0 -->|"相同不可读或删除状态"| C3["不新增节点或 change"]
  D0 -->|"Present"| F{"与当前可读版本指纹相同?"}
  F -->|"不同或缺少版本"| D{"可追加当前 Active Modified series?"}
  D -->|"是"| D1["追加 Modified change"]
  D -->|"否"| D2["新建 Modified 节点 + change"]
  F -->|"相同"| C4["不新增；head.state 为 Unknown 时恢复为 Present 并更新当前版本"]
```

Modified series 的追加条件同时满足：当前 head 指向状态为 Active 且未被吸收的 Modified Observation 节点；当前节点 change 数小于 `max_changes`；本次观察与上一 change 的空闲间隔不超过 `idle_ms`；本次观察与节点开始时间的跨度不超过 `span_ms`。任一条件不满足时新建 Modified 节点。`Present` 观察缺少版本或指纹不同按内容变化处理，避免漏记；`Unreadable` 与 `Deleted` 重复相同状态不追加 change；`Unknown` 只改变 head 状态，不新建节点或 change。`Present` 与最后可读版本指纹相同时，若 `head.state` 仍为 `Unknown`，将其恢复为 `Present` 并用观察版本更新 `current.version`；从 `Unreadable`/`Deleted` 恢复为可读时，即使指纹与最后可读版本相同也必须建立 `Restored` 节点与 change。

### 6.2 server 重放与持久化分工

server 为每条路径持有 `History` 聚合，需要恢复时从 `history.db` 按 `seq` 升序读取该路径的 change 与所属节点，通过 `observe` 逐条重放。同一节点内使用不受限的 `SeriesPolicy`（`idle_ms`、`span_ms` 与 `max_changes` 均不构成限制）保证追加到既有节点，新节点使用 `max_changes = 0` 保证新建；core 不新增单独构造器，server 以各字段类型可表示的最大值表达不受限（`DurationMs` 最大值与 `max_changes = u32::MAX`）。`HistoryIdSource` 返回数据库中已有的节点和 change ID，server 每次核对 `ObservationOutcome` 的 ID 与新建标记，不一致时停止该路径写入并记录错误。

```mermaid
sequenceDiagram
  participant S as server 历史写入者
  participant H as History 聚合
  participant I as HistoryIdSource
  participant DB as history.db
  S->>H: History::new()
  loop 按 seq 升序读取 change
    S->>DB: 读取 change 与所属节点
    S->>I: 提供已有节点 / change ID
    S->>H: observe(observation, context, ids)
    H-->>S: ObservationOutcome
    S->>S: 核对 ID 与新建标记
  end
  S->>H: current_state = Unknown 时补一次 Unknown 观察
  H-->>S: 聚合可用于后续观察
```

事务、批处理、去重键、`Lagged` 补记队列、数据库打开/损坏恢复与节点 ID 生成由 server 执行，core 只提供观察转换结果和纯状态。MVP1 的 `history.changed` 事件由 server 根据 `ObservationOutcome` 发布；core 不发布事件，也不实现历史查询（含历史树查询/视图）、Git 整合、Commit 封装、溯源、身份关联和保留策略，这些能力在后续阶段复用现有节点/change 模型扩展。

## 7 Bus

### 7.1 消息、标识与处理器

Bus 是进程内的类型化控制模型，承载 `BusCommand`、`BusQuery` 与 `BusEvent`。内部标识 `CommandId`、`QueryId`、`EventTopic` 与 `ServiceId` 使用点分隔的非空 ASCII 段，与 protocol 的 `PrimitiveId`、`EventTopic` 分离，由 server 负责协议原语到 Bus 标识的映射。四个标识类型提供统一构造校验，非法值返回 `BusError::InvalidId`。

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

命令处理器持有可变状态，查询处理器只读，事件处理器接收已经提交的状态变化通知。`BusCommand`、`BusQuery` 与 `BusEvent` 都是类型化 Rust 值，不经过序列化。闭包可按函数签名实现对应 handler trait；handler 使用 `BusError` 汇报错误，Bus 分派入口再将其转换为 `ErrorReport`。

### 7.2 Service 注册与命名空间

```rust
pub trait Service {
    fn id(&self) -> ServiceId;
    fn register(&self, registrar: Registrar<'_>) -> Result<Registration, BusError>;
}
```

`Registrar` 绑定本次注册的服务和 Bus 私有暂存区，提供 `register_command`、`register_query`、`register_event`、`publisher` 和 `finish`。注册过程先将条目写入暂存区，`Bus::register_service` 校验通过并收到匹配的 `Registration` 后整体提交；校验失败时丢弃暂存条目，不留下半注册状态。`Registration` 保存服务 ID、处理器键和 Bus 私有所有权句柄，`Bus::unregister` 按该句柄移除本次注册拥有的全部命令、查询和事件订阅。

命名空间规则如下：每个 `ServiceId` 在活动注册中唯一，注销后可以按同一 ID 重新注册，重复注册返回 `NamespaceConflict`；每个 `CommandId` 与 `QueryId` 必须以所属服务 ID 加 `.` 为前缀，否则同样返回 `NamespaceConflict`；同一命令或查询 ID 重复注册返回 `DuplicateCommand`/`DuplicateQuery`。`EventTopic` 不受服务前缀约束，允许不同服务各注册一个订阅者，这是 MVP1 的跨服务事件订阅规则（P4）；同一服务对同一 topic 重复注册返回 `DuplicateEvent`，其他服务的订阅不受影响。Bus 关闭后拒绝新的 `register_service` 与 Registrar 注册并返回 `RegistrationClosed`。

### 7.3 分派、事件刷新与并发边界

```mermaid
sequenceDiagram
  participant A as server assembly
  participant S as Service
  participant B as Bus / Registrar
  participant H as Handler
  participant P as EventPublisher
  participant E as EventHandlers
  A->>B: register_service(service)
  B->>S: service.register(registrar)
  S->>B: 暂存命令 / 查询 / 订阅
  B-->>A: 整体提交 Registration
  A->>B: dispatch_command / dispatch_query
  B->>H: 按 ID 与 TypeId 调用
  H-->>B: 输出或 BusError
  H->>P: 提交后发布 BusEvent
  P->>B: 事件入队
  A->>B: flush_events()
  B->>E: 按 topic 与注册顺序调用
```

`Bus::dispatch_command` 按命令实例的 `id()` 查找唯一处理器，并用 `TypeId` 校验处理器的 Rust 类型；键不存在返回 `UnknownCommand`，类型不匹配返回 `TypeMismatch`。命令执行前 Bus 记录事件队列长度，处理器返回成功时刷新本轮及此前入队的事件；处理器返回错误时截断本轮新入队的事件，保留此前事件。查询通过 `dispatch_query(&self)` 读取只读处理器，不刷新事件队列；需要刷新时由 server 后续命令或显式 `flush_events` 完成。处理器返回 `BusError::HandlerFailed` 时，Bus 将内部源错误转换为保留原 code、details 与 source 链的 `ErrorReport`。

`EventPublisher` 是可克隆的轻量句柄，`publish` 按事件 `topic()` 将类型擦除的事件追加到共享 FIFO 队列，不执行 I/O 且不返回错误。`flush_events` 取出当前队列快照后按 topic 和订阅注册顺序调用事件处理器；事件处理器中再次发布的事件排到当前批次之后，避免递归分派。单个事件处理器的 panic 通过 `catch_unwind` 转为 `BusDiagnostic`，类型不匹配的订阅项同样记录诊断并跳过，其他订阅者继续执行；诊断由 server 通过 `take_diagnostics` 收集并写入日志。`BusDiagnostic` 的字段为 `{ topic: EventTopic, service_id: Option<ServiceId>, message: String }`。

Bus 不内置锁、线程池或异步运行时。server 持有 Bus 并在分派线程上串行调用命令，查询基于 server 持有的不可变快照安排并发；Bus 自身只维护单线程的注册表、事件队列与诊断队列。`Bus`、`Registrar` 与 `EventPublisher` 不要求 `Send`/`Sync`，跨线程调度与消息传递由 server 负责。

## 8 协作约定与验证

core 与 protocol 的边界是基础值共享：core 使用 `DocumentPath`、`WorkspaceId`、`WorkspaceSchemaVersion`、`DocumentVersion`、`DocumentFingerprint`、`ConfigFingerprint`、`Timestamp`、`DurationMs`、`ByteSize`、`SourceSpan`、`Value`、`ErrorCode`、`AnchorId`，以及 History 所需的 `HistoryNodeId`、`ChangeId`、`ProvenanceId` 与 `ProtocolVersion`。core 不构造 protocol 的请求、回复或事件 DTO，不实现 serde；server 负责将 core 领域值投影为 protocol 载荷，并把 core 的 `ErrorReport` 单向投影为 protocol 的 `ErrorInfo`，protocol 错误不进入 core 领域错误。

core 与 render 的接口集中在 Document 元数据规则（标签与生命周期）以及链接提取边界：render 调用 `TagSet::classify` 与 `DocumentLifecycle::normalize` 形成归一化元数据并返回 `DocMetadata`，server 据此组装 `DocumentObservation` 后同时交给 Document 与 History；`TagSet::classify` 返回的 `ignored_builtin` 由调用方即时使用，不进入 `DocumentMetadata`，server 从 `frontmatter` 原始标签生成冲突诊断。render 只提取原始链接目标与锚点，不依赖 core 的链接分类类型；server/index 产生 `LinkResolution`，core 的 `DocumentLink::classify` 完成 `LinkKind` 分类。标题优先级由 render/server 处理，core 保存归一化后的标题值。

core 与 server 的协作遵循“server 持有实例与资源、core 执行纯操作”的分工：

| 调用方 | 使用内容 | 约束 |
| --- | --- | --- |
| server 启动 / 配置 | `Workspace::classify`、`Workspace::new`、`validate_document_path`、`assemble_config`、`ConfigWarning` | server 读取磁盘、加锁、解析 TOML、计算指纹；core 不执行这些 I/O |
| server 文档发布 | `Document::from_observation`、`Document::observe`、`Document::summary`、`Document::check_exact_version`、`DocumentLink::classify` | 同一份 `DocumentObservation` 同时交给 Document 与 History；core 不读取文件 |
| server 历史写入与恢复 | `History::new`、`Default`、`History::observe`、`SeriesPolicy`、`ObservationContext`、`HistoryIdSource`、`ObservationOutcome` | 事务、补记、ID 生成和重放调度由 server 执行；core 只做观察转换 |
| server 组合根与分派 | `Bus`、`Service`、`Registrar`、`Registration`、`EventHandler`、`EventPublisher`、`BusDiagnostic` | server 串行分派命令、安排查询快照和线程；Bus 不持有线程与锁 |
| render 元数据构建 | `TagSet::classify`、`DocumentLifecycle::normalize` | render 负责 Markdown 抽取与元数据构建；core 负责领域归一化。render 只提取原始链接目标与锚点，链接解析证据与 `DocumentLink::classify` 由 server/index 与 core 完成 |

MVP1 的跨模块约束在 core 中落为以下接口规则：P3 的 `History::new()` 与 `Default` 提供空聚合并支持 `observe` 重放；P4 的 Bus 事件订阅允许跨服务共享 topic；P6 的 `Timestamp::unix_millis` 与 `from_unix_millis` 供 History series 和 server 数据库边界共用。协议字段与长期语义分别见 [protocol 阶段设计](protocol.md) 与 [core 技术文档](../../../crates/mdctrl-core/README.md)；完整模块 API 见 [core 实现](../../../crates/mdctrl-core/implementation.md)。测试范围、夹具、命令与验收对应由 `testing.md` 统一维护，跨模块接口清单由 `interfaces.md` 汇总，本文保留领域模型、状态转换与校验规则本身。
