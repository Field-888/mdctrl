# MVP1 protocol 阶段设计

> 文档状态：评审中 · 最后复核：2026-12-23

**维护人**：Field-888

**参与**：ylgd0915（server 对接、领域语义确认） · silkage15（clients 契约与 View 消费）

**相关文档**：[foundation 阶段设计](README.md) · [MVP1 总体规划](../../README.md) · [MVP1 设计编写规范](../README.md) · [protocol 技术文档](../../../crates/mdctrl-protocol/README.md) · [protocol 实现](../../../crates/mdctrl-protocol/implementation.md) · [架构](../../../architecture.md) · [技术选型](../../../techStack.md)

**目录**

- [1 定位与范围](#1-定位与范围)
- [2 模块组织与依赖](#2-模块组织与依赖)
- [3 基础值模型](#3-基础值模型)
- [4 消息、运行时与握手](#4-消息运行时与握手)
- [5 服务原语与领域载荷](#5-服务原语与领域载荷)
- [6 描述符、注册表与类型化编解码](#6-描述符注册表与类型化编解码)
- [7 序列化、校验与兼容规则](#7-序列化校验与兼容规则)

## 1 定位与范围

`mdctrl-protocol` 是 client 与 server 之间、以及外部端口接入 server 时共同使用的 wire 契约。它为 MVP1 提供一套确定的 Rust 类型：标识与基础值、消息信封、运行时控制载荷、12 个服务原语的请求/回复、事件、错误与警告、原语描述符和类型化编解码。protocol 只持有这些定义与无状态校验函数；会话状态、请求表、Job 执行、订阅队列、权限判断、路径文件系统校验和持久化由 server 实现，客户端交互状态与终端栅格化由 clients 实现，领域模型与渲染管线由 core、render 提供。

```mermaid
flowchart LR
  TUI["mdctrl-tui"] -->|"Request / Response / Event"| Server["mdctrl-server"]
  CLI["mdctrl-cli"] -->|"Request / Response / Event"| Server
  Server -->|"类型、注册表、codec、校验"| Protocol["mdctrl-protocol"]
  TUI -.->|"共享 DTO 与基础值"| Protocol
  CLI -.->|"共享 DTO 与基础值"| Protocol
  Server --> Core["mdctrl-core"]
  Server --> Render["mdctrl-render"]
```

字段语义的权威来源是 [protocol 基础值](../../../crates/mdctrl-protocol/base.md)、[运行时](../../../crates/mdctrl-protocol/runtime.md)、[服务原语](../../../crates/mdctrl-protocol/domain.md) 与各 `domain/*.md`；长期 Rust 组织方式见 [protocol 实现](../../../crates/mdctrl-protocol/implementation.md)。本文确定 MVP1 实际交付的协议子集、类型布局、校验规则和阶段特有的契约；server 的行为流程见 server 阶段设计，测试与验收由 `testing.md` 统一维护。

### 1.1 MVP1 协议范围

MVP1 的协议面围绕 embedded 只读阅读与检索组织，包含控制原语、服务原语和事件三部分。

| 类别 | 内容 |
| --- | --- |
| 控制原语 | `runtime.hello`、`runtime.ping`、`runtime.status`、`runtime.catalog`、`runtime.subscribe`、`runtime.unsubscribe`、`runtime.cancel`、`runtime.job.status`、`runtime.job.cancel` |
| 服务原语 | `workspace.status`、`document.list`、`document.metadata`、`document.outline`、`document.view`、`document.links`、`document.backlinks`、`search.query`、`search.find`、`index.status`、`index.update`、`index.rebuild` |
| 领域事件 | `document.changed`、`workspace.scan_updated`、`workspace.config_changed`、`index.updated`、`index.failed`、`history.changed` |
| 运行时事件 | `runtime.session_closing`、`runtime.resync_required`、`runtime.job.queued`、`runtime.job.progress`、`runtime.job.cancelling`、`runtime.job.completed`、`runtime.job.failed`、`runtime.job.cancelled` |
| 领域模块 | `common`、`workspace`、`document`、`view`、`search`、`index`，以及最小 `history` |

MVP1 的配置面采用只读模式：`workspace.status` 返回配置摘要，`workspace.config_changed` 通知配置变化，配置修改由用户直接编辑 `mdctrl.toml` 或本地配置文件完成，因此本阶段不设 `workspace.config.get` 与 `workspace.config.set` 原语。历史面只承载文档变化和事务结果所需的 `HistoryState`、`history.changed` 事件与 `history.lagged` 警告，完整历史查询与历史树 DTO 进入后续阶段。媒体面保留 `View.media` 字段，MVP1 中 server 固定返回空数组，render 把公式、Mermaid 与图片降级为普通布局行，因此协议不设 `media.read`、`media.*` 事件，也不引入 `Binary`/Base64。

写入、健康检查、Agent、MCP 与插件等能力保留在长期 protocol 文档中，在各自阶段进入协议目录。`EventScope` 沿用长期枚举，包含 `session`、`workspace`、`document`、`index`、`health`、`job`、`agent` 与 `plugin`；MVP1 的订阅和事件投递实际使用 `session`、`workspace`、`document` 与 `job` 四类，`index`、`health`、`agent`、`plugin` 保留在 wire 枚举中，待后续阶段启用；MVP1 的索引领域事件使用 `workspace` scope。

### 1.2 阶段约定

以下约定贯穿全文，子章节只引用、不重复：

- 协议版本在 MVP1 使用 **0.1**，MVP1 发布后调整为 **1.0**；`WireSchemaVersion` 按消息信封结构独立维护。
- 固定枚举的 Rust 变体使用 PascalCase，wire 值统一为 `snake_case`。
- 协议描述符、注册表与 codec 只承载契约和校验，运行时的会话、权限、Job、订阅和错误投影由 server 承担。
- 所有公开 DTO、值类型与标识类型实现 `Clone`、`Debug`；适合比较的 wire 值实现 `PartialEq`/`Eq`；`Value` 只实现 `PartialEq`。
- 公共 API 不暴露 `serde_json` 类型、内部 serde 访问器或第三方错误类型；错误使用 `thiserror`，生产代码不使用 `unwrap`/`expect`，crate 顶层禁止 `unsafe`。

## 2 模块组织与依赖

### 2.1 源码模块布局

MVP1 的 `mdctrl-protocol` 按基础值、运行时、MVP1 领域模块、注册表和编解码分层组织。长期设计中尚未进入 MVP1 的域模块和 `base::binary` 不在本阶段建立文件，避免出现无人引用的空模块。

```text
crates/mdctrl-protocol/src/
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
  registry.rs
  codec.rs
  validate.rs
```

| 模块 | 职责 | MVP1 内容 |
| --- | --- | --- |
| `error.rs` | 无状态校验基础 | `Validate`、`ValidationError`、`LimitKind` |
| `ids.rs` | 通用 ID 与开放字符串标识 | ID newtype、`PrimitiveId`、`EventTopic`、`CapabilityId`、`ErrorCode` 及常量辅助 |
| `value.rs` | 协议自有 JSON 值 | `Value`、有限浮点与 JSON 安全整数规则 |
| `base` | 所有消息共享的基础值 | 路径、版本、时间、范围、`Reply`、`ErrorInfo`、`Warning`、`ProtocolError`、基础枚举与错误码常量 |
| `runtime` | 运行时控制面 | 消息信封、握手、控制原语、订阅、Job、运行时事件与错误常量 |
| `domain` | MVP1 服务域 | `common` 共享枚举、workspace/document/view/search/index 载荷及最小 history 事件与警告 |
| `registry` | 原语声明与目录 | 描述符、策略、`Primitive`/`JobPrimitive`、`PrimitiveRegistry`、静态描述符集合 |
| `codec` | 类型化与 wire 编解码 | JSON/Value 编解码、请求/回复/Job 结果编解码 |
| `validate` | 上下文限制校验 | `ValueLimits`、消息大小、结果数量与值深度/长度检查，以及路径前缀校验 |

`lib.rs` 负责模块声明与再导出。crate root 公开基础值、信封、`Reply`、错误与校验类型、原语 trait 和注册表；域载荷通过 `domain::workspace`、`domain::document`、`domain::view` 等模块访问，不提供全 crate 的 glob 前导。内部辅助类型、serde 访问器和校验实现细节保持私有或 `pub(crate)`。

### 2.2 依赖方向与公共边界

protocol 内部依赖保持单向无环：`error` 位于最底层，`ids` 与 `value` 只依赖 `error` 和 serde；`base` 组合前三者；`validate`、`runtime` 与 `registry` 基于 `base`；`domain` 组合这些模块；`codec` 依赖基础、运行时与注册表但不反向依赖具体域模块。

```mermaid
flowchart TB
  E["error.rs<br/>Validate / ValidationError / LimitKind"]
  IDS["ids.rs"]
  VAL["value.rs"]
  BASE["base"]
  V["validate"]
  RT["runtime"]
  REG["registry"]
  DOM["domain<br/>common + MVP1 域"]
  COD["codec"]

  E --> IDS
  E --> VAL
  E --> BASE
  IDS --> BASE
  VAL --> BASE
  E --> V
  VAL --> V
  BASE --> V
  E --> RT
  IDS --> RT
  VAL --> RT
  BASE --> RT
  E --> REG
  IDS --> REG
  BASE --> REG
  E --> DOM
  IDS --> DOM
  VAL --> DOM
  BASE --> DOM
  RT --> DOM
  REG --> DOM
  E --> COD
  IDS --> COD
  VAL --> COD
  BASE --> COD
  RT --> COD
  REG --> COD
```

图中箭头表示被依赖方指向使用方（基础模块 → 上层模块）。域间只保留 MVP1 需要的共享引用：`view` 的媒体与样式类型供协议自身和后续阶段复用，`document` 使用 `domain::common` 的 `HistoryState` 与 `LinkKind`，`document.view` 的回复引用 `domain::view::View`，形成 `document → view` 的单向引用，不构成环；`history` 提供最小事件类型、topic 常量与警告常量。`codec` 不依赖具体域，具体原语通过泛型 `Primitive` 关联类型使用 codec。

`mdctrl-protocol` 不依赖 `mdctrl-core`、`mdctrl-render`、`mdctrl-server` 或任何客户端 crate，也不引入异步运行时、文件系统、网络或时钟操作。client 与 server 共享同一套类型，避免在两侧各维护一份 DTO。

| 依赖 | 用途 | 版本与 feature | 许可证 | 体积 / 平台影响 | 回退 |
| --- | --- | --- | --- | --- | --- |
| `serde` | DTO 与基础值的 `Serialize`/`Deserialize` 派生 | 复用 workspace 统一版本；只启用所需 derive 能力 | MIT OR Apache-2.0 | 过程宏只增加编译期开销，运行时体积小；纯 Rust | 手工实现 serde trait 或统一改用无派生编解码 |
| `serde_json` | wire JSON 编解码与测试夹具 | 复用 workspace 统一版本；不引入额外 feature | MIT OR Apache-2.0 | 体积中等，纯 Rust，Ubuntu-24.04 LTS 可用 | 自建受限 JSON 编解码器或切回行分隔 JSON 方案 |
| `thiserror` | 协议错误与校验错误类型派生 | 复用 workspace 统一版本；过程宏仅编译期 | MIT OR Apache-2.0 | 编译期开销小，运行时无额外依赖；纯 Rust | 手工实现 `Display`/`Error` |

依赖版本由 workspace 统一声明并在实施前锁定；P6 时间转换不新增时间库，沿用标准库与纯日期算法。上述依赖在实施前按 `AGENTS.md` 完成人工确认，当前设计不提前修改 `Cargo.toml`。

## 3 基础值模型

### 3.1 标识、路径与开放字符串

标识统一为独立 newtype，内部保存字符串，字段私有，提供 `new`、`TryFrom<String>`、`FromStr`、`Display`、`AsRef<str>` 与 `Borrow<str>`，序列化为 JSON 字符串，反序列化经过同一校验。通用 ID 非空、长度 1..=128 字节且为 ASCII。`RequestId` 由 client 生成并在会话内唯一，其余服务端 ID 由 server 生成；protocol 只校验词法，不检查所有者语义。

| 分类 | 类型 | MVP1 用途 |
| --- | --- | --- |
| 请求与会话 | `RequestId`、`SessionId`、`JobId`、`SubscriptionId` | 请求关联、会话、Job 与订阅句柄 |
| 工作区与文档 | `WorkspaceId`、`DocumentPath`、`DocumentFingerprint`、`DocumentRevision`、`DocumentVersion`、`AnchorId`、`BlockId` | 工作区身份、文档身份与版本、大纲和链接锚点 |
| 索引与视图 | `IndexVersion`、`ViewGeneration`、`ResourceId` | 搜索结果版本、视图代次与媒体类型形状；MVP1 保留 `ResourceId` 类型但不分配 |
| 配置 | `ConfigFingerprint` | 配置层内容身份 |
| 历史 | `HistoryNodeId`、`ChangeId`、`ProvenanceId` | 与 core History 模型共用的事件与溯源句柄 |
| 完整 `EventScope` 所需 | `RunId`、`PluginId` | 保持长期事件 scope 的 wire 形状稳定 |
| 开放字符串 | `PrimitiveId`、`EventTopic`、`CapabilityId`、`ErrorCode`、`StyleToken` | 原语、事件、能力、错误与样式 token |

`PrimitiveId` 与 `EventTopic` 使用点分隔的非空 ASCII 段，段内为小写字母、数字、下划线或连字符（`runtime.*` 归控制原语，其余为服务原语）；`CapabilityId` 使用 `area.feature` 两段式，段内为小写字母、数字与下划线；`ErrorCode` 允许 `internal` 或 `domain.condition`（段内小写字母、数字与下划线）；`StyleToken` 接受未知的非空 ASCII 字符串且拒绝控制字符，由客户端对未知值回退到 `text`。这些开放字符串类型内置常量由私有宏在编译期校验字面量后生成。

`DocumentPath` 是工作区相对 UTF-8 路径，使用 `/` 分隔，长度不超过 `MAX_PATH_BYTES`（4096 字节），拒绝前导 `/`、空段、`.`、`..`、NUL、盘符与 UNC 前缀，并拒绝大小写无关的 `.mdctrl` 或 `.git` 路径段。protocol 只执行词法校验，符号链接、真实路径与文件存在性由 server 的 workspace 校验完成。`AnchorId` 与 `BlockId` 是 wire 字符串标识，允许 Unicode 字母与 CJK，校验非空、无控制字符；锚生成的规则由 render 定义，protocol 不重写。

### 3.2 版本与指纹

| 类型 | 表示与约束 | 所有者 / MVP1 说明 |
| --- | --- | --- |
| `ProtocolVersion` | `{ major: u16, minor: u16 }` | MVP1 使用 `0.1`，MVP1 发布后改为 `1.0`；握手按 major/minor 协商 |
| `WireSchemaVersion` | `u32` newtype，提供 `CURRENT` | 消息信封结构版本，独立于协议语义版本 |
| `WorkspaceSchemaVersion` | `u32` newtype | server 持久状态 schema 版本 |
| `DocumentRevision` | `u64` newtype | server 生命周期内单调递增的展示与排序序号 |
| `DocumentFingerprint` / `ConfigFingerprint` | 非空不透明 UTF-8 字符串 | 内容身份；只做相等比较，不解释哈希算法 |
| `DocumentVersion` | `{ fingerprint, revision }` | exact 匹配只比较 `DocumentFingerprint` |
| `IndexVersion` | `u64` newtype | 索引提交或切换后递增；索引缺失时可为 `0` |
| `ViewGeneration` | `u64` newtype | client 维护，server 在响应中回传，按不透明值处理 |

`DocumentFingerprint` 与修订号承担不同职责：指纹标识内容，用于 exact 请求、缓存和上下文版本；修订号用于同一 server 生命周期内的排序和显示，不跨重启比较。索引版本只标注索引派生结果，视图有效性由文档版本与 `ViewGeneration` 决定。

### 3.3 时间、范围与通用值

`Timestamp` 是规范化的 RFC 3339 UTC 字符串，统一使用 `Z` 后缀并精确到毫秒。MVP1 在 protocol 上新增两个公共方法，供 core 与 server 共用：

```rust
impl Timestamp {
    pub fn from_unix_millis(millis: i64) -> Result<Self, ValidationError>;
    pub fn unix_millis(&self) -> Result<i64, ValidationError>;
}
```

`from_unix_millis` 接受有符号 UTC 毫秒值，支持 1970 年之前的负值；可表示范围与四位年份的 RFC 3339 UTC 时间一致，即 `0001-01-01T00:00:00.000Z` 至 `9999-12-31T23:59:59.999Z`。超出范围返回 `ValidationError::Invalid { message }`，格式化结果总是带 `Z` 与三位毫秒。`unix_millis` 完成反向转换，往返转换保持原毫秒值不变。转换由 protocol 内置公历（proleptic Gregorian）纯计算完成，仅依赖标准库，不引入额外时间库；wire 上的表示保持 RFC 3339 UTC 毫秒字符串。

时间语义区分观察时间与发生时间：`observed_at` 由 server 生成，表示观察到变化的时间；`occurred_at` 来自外部来源。`DurationMs` 与 `ByteSize` 是非负 `u64` newtype；`SourcePosition` 的行号与列号均为 1-based，列按 Unicode 标量计数；`SourceSpan` 使用半开区间（结束端不包含）；`Viewport.start_line` 为 0-based 布局行起点，宽度以终端 Cell 为单位；`PageRequest` 使用从零开始的 `offset`/`limit`，`PageInfo` 用 `truncated` 与可选 `total` 表达分页结果。`CoverageReason` 使用 `PermissionDenied`、`ReadFailed`、`RuleUnavailable`、`HistoryLagged` 与 `IndexUnavailable`，供扫描、索引与后续健康覆盖共用。

`Value` 是 protocol 自有的开放 JSON 值，枚举公开但字段数值受限：整数位于 `-(2^53 - 1)..=(2^53 - 1)`，浮点必须为有限值，对象使用 `BTreeMap` 保证序列化顺序确定。`ValueLimits` 记录最大嵌套深度、字符串字节数与集合长度，由 server 提供生效值并通过 `validate::check_value` 检查。

MVP1 不定义 `Binary` 与 `base::binary`：当前全部原语载荷均可由 JSON 值、字符串与结构化 DTO 表达，媒体资源读取进入后续阶段后再引入二进制与 Base64 支持。

## 4 消息、运行时与握手

### 4.1 消息信封与事件范围

client 与 server 通过三类消息交互，类型化形式用于 crate 内部与 embedded typed channel，wire 边界使用 `Value` 作为载荷别名：

```rust
pub struct Request<P> {
    pub id: RequestId,
    pub primitive: PrimitiveId,
    pub meta: Option<RequestMeta>,
    pub payload: P,
}

pub struct Response<P> {
    pub id: RequestId,
    pub primitive: PrimitiveId,
    pub meta: Option<ResponseMeta>,
    pub reply: Reply<P>,
}

pub struct Event<P> {
    pub topic: EventTopic,
    pub scope: EventScope,
    pub payload: P,
}

pub type WireRequest = Request<Value>;
pub type WireResponse = Response<Value>;
pub type WireEvent = Event<Value>;
```

`RequestMeta` 包含三个可选字段：`generation: ViewGeneration`、`timeout_ms: DurationMs` 与 `idempotency_key: String`；`ResponseMeta` 回传可选的 `generation`。`idempotency_key` 存在时必须非空且不含控制字符，由 `Validate` 检查。`RequestId` 与 `(SessionId, RequestId)` 的关联、在途冲突、超时、取消与幂等表由 server 维护；protocol 校验信封字段、载荷类型与元数据格式。响应与请求的 `id`、`primitive` 不一致时由 server/client 视为消息错误并记录诊断。

`EventScope` 保留完整长期枚举：

```rust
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

MVP1 实际使用 `Session`、`Workspace`、`Document(path)` 与 `Job(job_id)` scope；`Index`、`Health`、`Agent`、`Plugin` 变体保留在 wire 枚举中以维持事件形状稳定，订阅校验由 server 的 policy 执行。每个 `EventScope` 使用 `{ kind, id? }` 的邻接标签 JSON 形状；事件信封仍为 `{ topic, scope, payload }`。未知 scope kind 按 `protocol.invalid_message` 拒绝，未知事件 topic 在事件分发层忽略，不进入领域状态。

`Reply<T>` 维护成功与失败的不变量：`ok=true` 时 `error` 为空，`ok=false` 时 `error` 必须存在；`warnings` 与成功、失败正交，不参与 `ok` 判断。`ErrorInfo` 包含稳定 `code`、英文 `message`、`retryable`、可选 `details` 与 `hint`；`Warning` 包含 `code`、`message` 与可选 `details`。错误码使用 `domain.condition`，事件 topic 使用 `domain.event`，两者分属独立命名空间。`history.lagged` 与 `index.pinyin_unsupported` 作为 `Warning.code` 使用，不进入错误族。

`retryable` 按错误码定义：`protocol.*` 与参数/版本/权限类错误为 `false`，`runtime.timeout`、`runtime.overloaded`、`runtime.handshake_timeout`、`runtime.request_in_progress`、`runtime.session_closed`、`workspace.locked`、`document.state_unknown`、`index.busy` 等瞬时问题为 `true`，其余业务错误默认 `false`；未知开放错误码按 `false` 处理。`ErrorInfo.details` 为开放 JSON 对象，稳定字段包括 `document.unreadable.details.reason`（如 `parse_limit`）、`workspace.not_writable.details.area`、`index.unavailable.details.state`、`index.busy.details.{kind, job_id}`；多错误投影时 primary 为 `Reply.error`，其余条目按顺序进入 `details.related`，每个条目与 `ErrorInfo` 同构（`code`、`message`、`retryable`、可选 `details`、可选 `hint`）。各域错误码的 `retryable` 取值与长期 protocol 错误表一致。

### 4.2 握手、能力与运行时限制

握手由 `runtime.hello` 完成。`Hello` 携带协议版本、wire schema 版本、客户端信息、required/optional 原语集合、required/optional server capability、client capability 与 `TerminalProfile`；`Welcome` 返回协议版本、wire schema 版本、`SessionId`、`ServerInfo`、`WorkspaceInfo`、principal、已协商原语、双侧 capability 与 `RuntimeLimits`。`ClientInfo` 包含 `ClientKind`、名称与版本；`WorkspaceInfo` 包含 `WorkspaceId`、`WorkspaceSchemaVersion` 与展示名；展示名由 server 从工作区根目录名派生并与 `workspace.status.display_name` 使用同一值，协议不在 wire 中暴露工作区绝对路径。

```mermaid
sequenceDiagram
  participant C as Client
  participant S as Server
  C->>S: Request runtime.hello(Hello)
  S-->>C: Response Reply(Welcome)
  C->>S: Request runtime.subscribe(Subscribe)
  S-->>C: Response Reply(Subscribed)
  C->>S: Request document.view(DocumentViewRequest)
  S-->>C: Response Reply(View)
  C->>S: Request index.update(IndexUpdateRequest)
  S-->>C: Response Reply(Accepted)
  S-->>C: Event runtime.job.progress
  S-->>C: Event runtime.job.completed
```

`TerminalProfile` 包含宽高、可选单元格像素尺寸、`ColorDepth`（`Mono`、`Ansi16`、`Ansi256`、`TrueColor`）、`ImageProtocol`（`None`、`HalfBlock`、`Kitty`、`Sixel`、`ITerm2`）与 `ThemeMode`（`Light`、`Dark`、`Unknown`）。`RuntimeLimits` 包含 `max_message_bytes`、`max_inflight_requests`、`max_event_queue`、`max_results` 与 `max_view_lines`；具体数值由 server 在启动配置中确定，protocol 只定义字段和语义，client 按 `Welcome` 中公布的限额裁剪请求。

版本协商按 major 与 minor 进行：major 一致时双方使用较低的 minor，major 不同时返回 `protocol.version_mismatch`。`WireSchemaVersion` 在 daemon transport 的握手信封校验，不匹配返回 `protocol.version_mismatch` 并关闭会话；embedded 使用 typed 值不做信封字节解码，但仍按同一版本语义比较 `Hello` 与 `Welcome` 的 wire schema 版本，不匹配同样拒绝握手。原语协商区分 required 与 optional：`Hello` 声明 required/optional `PrimitiveId`，MVP1 客户端只需声明所用的服务原语，9 个控制原语由 runtime 固定提供，也可按同一规则列入；`Welcome.primitives` 返回 server 当前可用的全部原语 ID，与 `Catalog` 的 ID 集合相同，包含控制原语，不随 `Hello` 的声明裁剪；required 缺失返回 `protocol.unsupported_primitive` 并列出缺失项，optional 缺失时使用降级路径。server capability 区分 required 与 optional，required 缺失返回 `protocol.unsupported_capability`；client capability 为单一集合，缺失时双方走降级路径。`Welcome.server_capabilities` 返回 server 支持的 server capability 集合，`Welcome.client_capabilities` 返回已确认的 client capability 集合，不把协商结果简化为双方字段的简单交集。MVP1 的 server capability 与 client capability 默认集合均为空，12 个服务原语由 embedded User 会话直接调用；`Hello` 与 `Welcome` 的能力字段仍完整协商，`workspace.read`、`workspace.propose`、`workspace.undo` 等能力在 Agent、Plugin 与写入阶段启用。`Hello` 与 `Welcome` 的重复项、重复握手、握手超时与握手前请求由 server 校验：重复握手返回 `protocol.invalid_message`，握手前请求返回 `runtime.handshake_required`，握手超时返回 `runtime.handshake_timeout`。

### 4.3 控制原语

控制原语以会话为作用域，使用 `runtime.*` 命名空间，由 transport 直接处理。其描述符的 `kind` 为 `Control`；`runtime.subscribe` 使用 `Subscription` 执行方式，其余控制原语使用 `Unary`。空请求载荷使用空结构体并序列化为 `{}`。

| 原语 | 请求 | 回复 | 主要错误 |
| --- | --- | --- | --- |
| `runtime.hello` | `Hello` | `Welcome` | `protocol.invalid_message`、`protocol.version_mismatch`、`protocol.unsupported_primitive`、`protocol.unsupported_capability`、`runtime.handshake_timeout`、`permission.denied`，以及握手工作区错误 `workspace.not_found`、`workspace.not_initialized`、`workspace.schema_unsupported`、`workspace.schema_migration_failed`、`workspace.state_invalid` |
| `runtime.ping` | 空载荷 | `Pong { server_time }` | `runtime.session_closed` |
| `runtime.status` | 空载荷 | `ServerStatus` | `runtime.session_closed` |
| `runtime.catalog` | 空载荷 | `Catalog` | `runtime.session_closed` |
| `runtime.subscribe` | `Subscribe` | `Subscribed` | `protocol.invalid_message`、`permission.denied` |
| `runtime.unsubscribe` | `Unsubscribe` | `Unsubscribed` | `runtime.subscription_not_found` |
| `runtime.cancel` | `CancelRequest` | `CancelResult` | `runtime.request_not_found` |
| `runtime.job.status` | `JobStatusRequest` | `JobInfo` | `runtime.job_not_found` |
| `runtime.job.cancel` | `JobCancelRequest` | `JobInfo` | `runtime.job_not_found` |

`Pong` 返回 server 时间；`ServerStatus` 包含协议版本、`ServerInfo`、运行时长、会话数、限制与 server capability；`Catalog` 返回按 `PrimitiveId` 排序的原语描述符和 server capability。`Subscribe` 携带 scope 列表与可选 topic 过滤，返回 `subscription_id`；`Unsubscribe` 只关闭对应订阅。`CancelRequest`/`CancelResult` 使用 `RequestId`，表示取消请求已受理，原请求最终结果仍由原 `RequestId` 返回；未知的请求，以及回复已经产生的请求，返回 `runtime.request_not_found`。取消与正常完成同时发生时，client 以原请求实际返回的回复为准，它可能是成功结果，也可能是 `runtime.cancelled`。被取消的**原请求**最终返回 `runtime.cancelled`，`runtime.cancel` 自身不返回 `runtime.cancelled`。`JobStatusRequest` 与 `JobCancelRequest` 使用 `JobId` 并返回 `JobInfo`。

### 4.4 运行时错误与会话控制

MVP1 的运行时错误由 `runtime.*` 与通用 `protocol.*` 共同覆盖。握手前除 `runtime.hello` 外的请求返回 `runtime.handshake_required`；重复 `runtime.hello` 返回 `protocol.invalid_message`；握手超时返回 `runtime.handshake_timeout`；`runtime.hello` 的版本、原语与能力不匹配分别返回 `protocol.version_mismatch`、`protocol.unsupported_primitive`、`protocol.unsupported_capability`。`runtime.hello` 只接受可服务的工作区：`Ready` 与 `LocalOnly` 建立会话；`SharedOnly` 与 `Migrating` 由 server 在开始握手前完成补全或迁移，迁移失败返回 `workspace.schema_migration_failed`，server 以只读方式启动时不执行补全与迁移，改为返回 `workspace.not_initialized`；`Error` 按原因返回 `workspace.schema_unsupported` 或 `workspace.state_invalid`；未找到根标记返回 `workspace.not_found`，根标记存在但初始化未完成返回 `workspace.not_initialized`；以上失败均关闭会话。embedded 形态下 `start_embedded` 在返回 client 前执行同一工作区预检，上述 `workspace.*` 错误也可能由启动入口直接返回；协议层 `runtime.hello` 保留相同错误集合与关闭会话语义，供未预检会话或其他 transport 使用。握手阶段主体策略拒绝返回 `permission.denied` 并关闭会话。`mdctrl init` 是会话建立前的显式初始化入口，不属于服务原语。

| 运行时错误 | 典型场景 | retryable |
| --- | --- | --- |
| `runtime.handshake_required` | 握手前发送其他请求 | false |
| `runtime.handshake_timeout` | 握手超时 | true |
| `runtime.session_closed` | 会话已关闭 | true |
| `runtime.cancelled` | 在途请求被取消后其原请求的最终结果；取消 Job 以 Job 终态 `Cancelled` 表达 | false |
| `runtime.timeout` | server 处理请求超过 `timeout_ms` 或 server 默认超时。client 本地等待到期不是 server 回复，由 client 自行表达 | true |
| `runtime.request_id_conflict` | 同会话 in-flight 请求复用 `RequestId` | false |
| `runtime.request_in_progress` | 同一会话内，幂等键对应的请求尚未产生回复；client 应稍后以同一幂等键重试，不得换用新键 | true |
| `runtime.request_not_found` | 取消未知的请求，或回复已经产生的请求，无论 client 是否取走 | false |
| `runtime.job_not_found` | 查询或取消未知/自动任务 Job | false |
| `runtime.subscription_not_found` | 结束未知订阅 | false |
| `runtime.overloaded` | 未取走回复的请求达到 `max_inflight_requests`，或 server 的分派队列已满 | true |

`runtime.resync_required` 与 `runtime.session_closing` 使用 `Session` scope；`runtime.resync_required` 的载荷字段固定为 `{ scopes }`，并在事件队列溢出或投递异常时优先发送。客户端必须建立 `Session` scope 订阅以接收会话生命周期与控制事件；收到 `resync_required` 后按 `scopes` 重新查询当前快照并保留原订阅，发送失败时 server 关闭会话。Job 事件使用 `Job(job_id)` scope；`Index` scope 在 MVP1 保留，但当前索引领域事件使用 `Workspace` scope。

### 4.5 Job 类型与运行时事件

Job 状态使用 `JobState`：`Queued`、`Running`、`Cancelling`、`Succeeded`、`Failed` 与 `Cancelled`。`JobProgress` 包含 `done`、可选 `total` 与可选 `message`；`JobInfo` 包含 `job_id`、发起原语的 `primitive`、`state`、`progress` 与可选 `result: Value`。`index.update` 与 `index.rebuild` 的 `Reply` 为 `Accepted { job_id }`，最终结果通过 `JobInfo.result` 按 `JobPrimitive::Result` 解码为 `IndexJobResult`。`Job` 的创建、进度、取消和终态由 server 的 transport/index 设计执行。

运行时事件 topic 为 `runtime.session_closing`、`runtime.resync_required` 及六个 `runtime.job.*` 事件。`runtime.resync_required` 携带受影响 scope 列表；`runtime.session_closing` 使用 session scope；Job 事件使用 `Job(job_id)` scope。运行时事件载荷定义在 `runtime::job` 与 `runtime::control` 中，不增加长期设计之外的字段。

## 5 服务原语与领域载荷

MVP1 的 12 个服务原语来自四个域：workspace 1 个、document 6 个、search 2 个、index 3 个。view 域提供 `View` 及样式、媒体与诊断载荷，最小 history 域提供事件与警告；两者不声明服务原语描述符。workspace、document、search、index 各自导出请求、回复、事件、错误常量、topic/警告常量与静态描述符；具体字段语义与长期 protocol 文档保持一致，本节列出 MVP1 实际承载的类型、原语结果形状和阶段内需要固定下来的约束。

### 5.1 服务域关系

```mermaid
flowchart LR
  WS["workspace.status"] --> W["WorkspaceStatus / ScanSummary"]
  DOC["document.*"] --> D["DocumentSummary / Metadata / Outline"]
  DOC --> V["View"]
  DOC --> L["DocumentLinks / Backlinks"]
  IDX["index.*"] --> I["IndexStatus / IndexJobResult / IndexVersion"]
  L --> I
  SR["search.query / search.find"] --> I
  EV["document.changed"] --> HS["HistoryState"]
  EV --> V
  WE["workspace.scan_updated"] --> W
  IE["index.updated / index.failed"] --> I
```

MVP1 领域事件的 `EventScope` 映射为：`document.changed` 使用 `Document(path)`；`workspace.config_changed`、`workspace.scan_updated`、`index.updated`、`index.failed` 与 `history.changed` 使用 `Workspace`；运行时 Job 事件使用 `Job(job_id)`，会话生命周期事件使用 `Session`。字段与触发语义以各域长期文档和阶段协定为准。

### 5.2 workspace

workspace 域只提供 `workspace.status` 一个读原语，返回工作区身份、状态、配置摘要、扫描摘要与可选锁信息。`WorkspaceStatus` 包含 `workspace_id`、`schema_version`、`state`、`display_name`、`config_summary`、`scan_summary` 与可选 `lock`；`display_name` 由 server 从工作区根目录名派生，与 `Welcome.workspace` 使用同一值。`WorkspaceState` 使用 `Ready`、`SharedOnly`、`LocalOnly`、`Migrating`、`Error`，与 core 的状态分类一致；`ScanState` 使用 `Scanning`、`Ready`、`Incomplete`、`Error`；`ScanFailedRegion` 由路径与 `CoverageReason` 组成；`LockMode` 使用 `Embedded`、`Daemon`；`LockInfo` 包含进程、模式、启动时间与协议版本。`workspace.status` 的 `Reply.warnings` 承载 `history.lagged` 等不阻断查询的警告；显式启用 `index.pinyin` 时也承载 `index.pinyin_unsupported`。

`WorkspaceStatus.config_summary` 使用 `ConfigSummary { sections: Vec<String>, warnings: Vec<ConfigWarning> }`；`sections` 取 core 配置模型的分区名，`warnings` 保留结构化信息：`ConfigWarning { layer: ConfigLayerKind, key_path: String, kind: ConfigWarningKind, message: Option<String> }`，其中 `ConfigLayerKind` 取 `Shared` 或 `Local`。`ConfigWarningKind` 取 `UnknownKey`、`SuspectedCredential` 或 `ReloadFailed`：前两项与 core 的 `ConfigWarning` 一一对应，`message` 为空；`ReloadFailed` 用于 server 在配置热加载失败并继续使用旧配置时，把失败原因放入 `message`，此时 `key_path` 为空串。配置内容的完整结构由 core 配置模型维护，wire 只投影摘要与警告。`workspace.scan_updated` 事件 payload 为 `ScanSummary` 的摘要部分：`complete`、`documents`、`failed_regions` 与 `updated_at`，在扫描完成、覆盖变化与可见路径集合变化时发布；数量不变的改名同样触发该事件。`updated_at` 与 `document.list` 返回的 `scan_updated_at` 使用同一个递增序列，事件发布时对应的清单已经可以读取，递增规则与可用的比较方式见第 5.3 节。250 ms 合并窗口与投递异常后的重新同步由 server 运行时处理，跨模块约定见 `interfaces.md`。

`workspace.config_changed` 在配置热加载生效后发布，字段为 `{ layer, sections, changed_paths, effective_at }`。一次事件对应一个发生变化的配置层；共享层与本地层同时变化时按层分别发布。`sections` 只列出该层实际变化的分区，`changed_paths` 为该层变化键的点分隔路径列表，无法逐键识别时保持空数组，`effective_at` 为该层生效时间。workspace 域的错误常量覆盖 `workspace.not_found`、`workspace.not_initialized`、`workspace.locked`、`workspace.config_invalid`、`workspace.config_conflict`、`workspace.config_forbidden`、`workspace.schema_unsupported`、`workspace.schema_migration_failed`、`workspace.state_invalid`、`workspace.not_writable`、`path.rejected`、`permission.denied` 与 `internal`；其中本阶段不触发的错误码保留常量定义，便于 server 共用错误投影。

### 5.3 document

document 域提供六个只读原语，覆盖文件树、元数据、大纲、正文视口、出链与反链：

| 原语 | 请求类型 | 回复类型 | 说明 |
| --- | --- | --- | --- |
| `document.list` | `DocumentListRequest` | `DocumentListReply` | 按目录前缀分页返回摘要、扫描完整性与 `scan_updated_at` |
| `document.metadata` | `DocumentMetadataRequest` | `DocumentMetadata` | 返回摘要与原始 frontmatter |
| `document.outline` | `DocumentOutlineRequest` | `DocumentOutline` | 返回大纲节点、锚点、块 ID 与源码区间 |
| `document.view` | `DocumentViewRequest` | `View` | 返回当前视口语义快照 |
| `document.links` | `DocumentLinksRequest` | `DocumentLinks` | 按源码顺序分页返回出链 |
| `document.backlinks` | `DocumentBacklinksRequest` | `DocumentBacklinks` | 按来源路径与源码顺序分页返回反链 |

`DocumentListRequest { prefix: Option<String>, page: PageRequest }` 的 `prefix` 表示工作区相对目录或路径前缀，不是 glob；省略或空串表示从工作区根开始。前缀字段使用 `String` 而不是 `DocumentPath`，因为 `docs/` 带有末尾分隔符，不是合法的文档路径。匹配按 UTF-8 字节前缀进行，末尾是否带 `/` 决定范围，协议各层都不得替请求方补上或去掉它：

| 前缀 | 含义 | 命中示例 |
| --- | --- | --- |
| `docs/` | 目录前缀，只匹配该目录下的文档 | `docs/README.md`、`docs/MVP1/README.md` |
| `docs` | 路径字符串前缀 | 上述两项，以及 `docs-old/a.md`、`docs.md` |
| `docs/dev` | 目录内的名称前缀 | `docs/devMode.md`、`docs/devPlan.md` |

前缀校验集中在 `validate` 模块的 `validate_path_prefix`，`document.list`、`search.query` 与 `search.find` 共用：

```rust
pub fn validate_path_prefix(prefix: &str) -> Result<(), ValidationError>;
```

空串直接通过；非空前缀去掉至多一个末尾 `/` 后，其余部分必须满足 `DocumentPath` 的词法规则，因此 `/docs`、`docs//`、`../docs`、`.git/` 都不合法。DTO 的 `Validate` 不检查前缀，否则失败会被归为 `protocol.invalid_message`；server 在处理请求时调用该函数，并把失败投影为 `path.rejected`。CLI 使用同一函数在发送前快速失败。

`DocumentListReply` 包含 `documents`、`page`、`scan_complete` 与 `scan_updated_at`。`scan_updated_at` 标识本页取自哪一份清单：同一 server 生命周期内，清单成员、文档摘要或扫描摘要每次对外更新都取严格更大的时间值。它通常等于更新时刻的 UTC 毫秒；同一毫秒内再次更新或系统时钟回拨时，取上一次的值加 1 ms，因此可能短暂领先于系统时钟。client 可以这样使用它：

| 用法 | 是否允许 | 含义 |
| --- | --- | --- |
| 比较两页的值是否相等 | 允许 | 相等表示来自同一份清单，不等时从第一页重读 |
| 与 `workspace.scan_updated` 的 `updated_at` 比较先后 | 允许，限同一会话内收到的值 | 值较大的清单较新。列表的值不小于事件的值时，该事件的变化已经包含在列表中 |
| 跨 server 启动比较 | 不允许 | 新的 server 不延续上一次的取值，重新连接后以新会话的第一次回复为起点 |
| 当作变化发生的时间 | 不允许 | 只用于排序，界面不得把它显示为修改时间 |

比较先后时使用 `Timestamp::unix_millis`；规范化字符串定长且统一为 UTC，按字节比较的结果与之相同。

上限 `9999-12-31T23:59:59.999Z` 仍是有效版本，只能分配给一份清单。若下一次更新已无更大的可表示值，server 不得复用该值或回绕。此后本次运行的 `document.list` 返回已有的 `internal` 错误，client 放弃未完成的分页。重新连接后从第一页建立新的基准。

`DocumentMetadataRequest { path }` 返回的 protocol `DocumentMetadata { summary, frontmatter }` 是“摘要 + frontmatter”载荷，不是 core 的 `DocumentMetadata` 领域模型（title、tags、lifecycle、frontmatter）。MVP1 在 protocol 中固定四个路径与分页请求载荷：`DocumentMetadataRequest { path: DocumentPath }`、`DocumentOutlineRequest { path: DocumentPath }`、`DocumentLinksRequest { path: DocumentPath, page: PageRequest }` 与 `DocumentBacklinksRequest { path: DocumentPath, page: PageRequest }`。它们作为 MVP1 新增的公共 DTO，把长期文档中对 `document.metadata`、`document.outline`、`document.links` 与 `document.backlinks` 的路径/分页描述落成具体类型，供 server 投影与 clients 调用共用；设计评审确认后同步补充到 protocol 长期实现文档的域类型清单。

`DocumentLinks` 包含 `links: Vec<DocumentLink>`、`page: PageInfo` 与 `index_version: IndexVersion`；`DocumentLink` 包含 `target: String`、`kind: LinkKind`、可选 `anchor`、`source_span` 与可选 `resolved_path`。`DocumentBacklinks` 包含 `backlinks: Vec<Backlink>`、`page: PageInfo` 与 `index_version`；`Backlink` 包含 `source`、`source_span` 与可选 `anchor`。`PageInfo.total` 为可选字段。`DocumentState` 使用 `Present`、`Unreadable`、`Unknown`、`Deleted`；`DocumentLifecycleState` 使用 `Draft`、`Review`、`Confirmed`、`Archived`、`Unknown`；`DocumentLifecycle` 包含状态、可选复核时间与可选 owner；`DocumentSummary` 的标签按内置在前、自定义在后的字符串数组投影。`DocumentViewRequest` 包含 `path`、`viewport`，以及均可选的 `version`、`theme_mode`、`source_position` 与 `source_span`；其中 `source_position` 与 `source_span` 最多出现一个，同时出现由 `Validate` 拒绝。

`DocumentChangedEvent` 包含路径、可选版本、状态、原因、`history_state` 与变化时间；`DocumentChangedReason` 使用 `Created`、`Modified`、`Deleted`、`Unreadable`、`Restored` 与 `Merged`。`HistoryState` 与 `LinkKind` 位于 `domain::common`，供 document、view 与历史事件共用。document 域错误包括 `document.not_found`、`document.unreadable`、`document.state_unknown`、`document.version_mismatch`、`path.rejected`、`permission.denied`、`protocol.limit_exceeded` 与 `internal`，链接查询同时使用 `index.unavailable`。

### 5.4 view

view 域定义 `document.view` 的 `View` 载荷及被其他载荷引用的样式、媒体与诊断类型。`View` 包含 `document`、`version`、`viewport`、`total_lines`、`lines`、`media` 与 `diagnostics`；`ViewLine` 包含 `block_id`、`kind`、`display_width`、可选 `source_span`、可选 `media_id` 与 `spans`；`LineKind` 使用 `Text`、`Code`、`TableRow`、`Rule`、`Media`；`Span` 包含文本、`style_token`、行内修饰、显示宽度、可选源码区间、可选锚点与链接。`Span.text` 与 `Span.source_span` 能否逐字对应，按 [render 的切分规则](render.md#63-媒体降级样式与源码索引)判定：区间位于同一源码行且列数等于文本的标量数时逐字对应，否则只能整体对应。

`StyleToken` 是开放字符串，已知常量覆盖 `text`、`muted`、`accent`、`link`、`code`、`heading1`–`heading6`、`quote`、`table_header`、`marker`、`success`、`warning`、`danger`、`diagnostic_error`、`diagnostic_warning` 与 `diagnostic_info`，由 `domain::view::tokens` 导出。`ViewLink` 包含原始目标、`LinkKind`、可选锚点与可选解析路径；`ViewDiagnostic` 包含共享 `Severity`、稳定 `code`、消息、可选源码区间与相关区间。多内置标签冲突由 server 依据 `DocMetadata.frontmatter` 中保留的原始标签生成文档级 `ViewDiagnostic`，稳定 code 为 `document.tag_conflict`、严重度为 warning；位置取可选的 `DocMetadata.frontmatter_span` 转换后的源码区间，字段缺失或无法定位时按无位置文档级诊断仅在起始页返回。server 投影时 render 的 `RenderLineKind` 与 protocol `LineKind` 同名取值一一对应，`Blank` 已在 `render_view` 归一化为 `Text` 空行，protocol `Media` 变体保留但 MVP1 不生成。render 的 `doc_model.metadata_invalid` 等元数据诊断按现有诊断链路与 server 生成诊断合并投影。

`MediaDescriptor`、`MediaKind`、`MediaState`、`MediaExtent` 与 `MediaFallback` 保留在 view 域类型中，用于维持 `View.media` 的 wire 形状。MVP1 的媒体内容由 render 生成为带源码位置的普通文本布局行，`View.media` 固定为空数组，所有 `ViewLine.media_id` 均为空；`LineKind` 保留 `Media` 变体以稳定 wire 形状，MVP1 的 `document.view` 投影不生成该行类型。clients 对媒体内容按普通布局行显示，不依赖媒体就绪事件；`ResourceId` 资源分配、媒体状态以及 `media.ready`/`media.failed` 事件留待后续媒体阶段启用。

### 5.5 search

search 域定义 `search.query` 与 `search.find` 两个只读原语。`SearchQueryRequest { query: String, path: Option<String>, page: PageRequest }` 包含查询串、可选路径前缀与分页；`SearchQueryReply` 包含 `hits`、`page` 与 `index_version`；`SearchHit` 包含路径、可选标题、得分与 `SearchSnippet`；`SearchSnippet { text: String, source_span: SourceSpan, highlights: Vec<SourceSpan> }` 的 `text` 是 `source_span` 所覆盖源码的原样切片，不解码实体与转义，不去除 Markdown 标记，也不加省略号；唯一的变化是 CRLF 规范为 LF。因此 client 从 `source_span.start` 起逐个标量推进，遇到 LF 换到下一行第 1 列，就能把每个 `highlights` 区间准确换算到 `text` 中的位置，不需要读取文件。例如源码第 3 行为 `owner: 张三` 时，`text` 为 `owner: 张三`，`source_span` 为 `3:1`–`3:10`，`highlights` 为 `3:8`–`3:10`，对应 `text` 的第 8、9 个标量。`highlights` 中的每个区间都落在 `source_span` 之内；只命中路径时为空。`SearchFindRequest { pattern: String, path: Option<String>, page: PageRequest }` 包含匹配模式、可选路径前缀与分页；`SearchFindReply` 包含 `hits`、`page` 与 `index_version`；`FindHit` 返回路径、可选标题与可选得分。`path` 与 `document.list` 的 `prefix` 使用同一前缀规则和 `validate_path_prefix`（见[第 5.3 节](#53-document)）：省略或空串表示整个工作区，`docs` 与 `docs/` 含义不同，非法前缀返回 `path.rejected`。查询串与结果数量上限由 base 限制类别和 server 生效值校验，越界返回 `protocol.limit_exceeded`。

`domain::index::warnings` 导出 `index.pinyin_unsupported` 警告码常量。显式启用 `index.pinyin` 时，`search.query`、`search.find` 与 `workspace.status` 在正常回复的 `warnings` 中携带该警告，仍按原文匹配，结果、`ok` 与退出码保持不变。search 域错误包括 `index.unavailable`、`path.rejected`、`permission.denied`、`protocol.limit_exceeded` 与 `internal`。

### 5.6 index

index 域定义 `index.status`、`index.update` 与 `index.rebuild`。`IndexStatusRequest` 为空载荷；`IndexUpdateRequest` 包含可选的确切文档路径列表 `paths`；`IndexRebuildRequest` 为空载荷。`index.status` 返回 `IndexState`、可选 `IndexTask`、`index_version`、文档数、更新时间、`IndexCoverage` 与可选 `last_error`。`IndexState` 使用 `Missing`、`Ready`、`Stale`、`Error`；`IndexTaskKind` 使用 `Building`、`Updating`、`Rebuilding`；`IndexTask { kind, job_id, progress: { done, total?, phase? } }`，其中 `progress.phase` 为可选阶段字符串，独立于 runtime 的 `JobProgress { done, total?, message? }`；`IndexCoverage` 包含 `complete`、`failed_regions` 与 `updated_at`。

`index.update` 与 `index.rebuild` 使用 `Job` 执行方式，回复为 `Accepted { job_id }`，`JobPrimitive::Result` 为 `IndexJobResult`。`IndexJobResult` 的字段为 `{ state, index_version, updated, skipped, errors, coverage }`；失败原因通过 `JobState`、`index.failed` 事件与 `index.status.last_error` 表达。`index` 域的 `topics` 导出 `index.updated` 与 `index.failed`；`IndexUpdatedEvent` 包含 `index_version`、`state`、`coverage` 与 `updated_at`，`IndexFailedEvent` 包含可选 `job_id` 与 `ErrorInfo`。自动索引任务使用 server 分配的 `JobId` 标识，且与手动任务共享同一标识来源；会话 Job 表只保存本会话手动发起的任务。自动任务不发送 `runtime.job.*` 事件，`runtime.job.status` 与 `runtime.job.cancel` 对自动任务返回 `runtime.job_not_found`，其进度通过 `index.status.task` 展示；手动任务的进度与终态通过 `runtime.job.*` 投递并由 clients 维护取消入口。

index 域错误包括 `index.unavailable`、`index.busy`、`index.failed`、`path.rejected`、`permission.denied` 与 `internal`。`index.unavailable` 只用于 search 与 `document.links`/`document.backlinks` 等索引查询在索引缺失或不可用时；`index.update` 与 `index.rebuild` 在索引缺失时仍进入建库或重建路径，错误集合为 `index.busy`、`index.failed`（`index.update` 另含 `path.rejected`，两者另含通用错误），不返回 `index.unavailable`；`index.status` 以成功回复中的 `IndexState::Missing` 或 `IndexState::Error` 表达索引缺失或损坏，不以 `index.unavailable` 错误回复。

### 5.7 history 最小集

history 域在 MVP1 承载 server 历史事件与警告所需的 wire 类型。`HistoryState` 位于 `domain::common`，取 `Synced` 与 `Lagged`，被 `DocumentChangedEvent.history_state` 使用。`HistoryChangedReason` 使用 `Node`、`Change`、`Integrate`、`Ref`、`Provenance` 与 `Identity`，MVP1 server 实际发布 `Node` 与 `Change` 两种原因；`HistoryChangedEvent` 包含 `reason`、可选 `path`、可选 `node_id`、可选列表 `absorbed_node_ids` 与 `archived_node_ids`、可选 `provenance_id`、可选 `identity_from` 与 `identity_to`，以及必填的 `observed_at`。`HistoryChangedEvent` 与 `HistoryChangedReason` 在 `domain::history` 中定义，`history.changed` 的 topic 常量由 `domain::history::topics` 导出，`history.lagged` 警告码由 `domain::history::warnings` 导出。

MVP1 的 history 协议面只保留 `HistoryState`、`history.changed` 与 `history.lagged`；`history.summary`、`history.tree`、`history.node`、`history.changes`、`history.provenance` 等查询原语及其请求/回复 DTO 由长期 protocol 文档定义，进入后续阶段实现。`history.*` 错误码（`history.not_found`、`history.node_not_found`、`history.provenance_not_found`、`history.unavailable`）作为长期错误常量保留在协议定义中，其中查询与溯源错误在 MVP1 的最小观察路径中不产生；server 历史库的最小观察、滞后补记、持久化失败与 `history.changed` 发布时机由 server 阶段设计定义。MVP1 无历史查询原语，`history.lagged` 警告由 `workspace.status` 的 `Reply.warnings` 承载；`document.changed` 只以 `history_state = Lagged` 表达滞后，不携带 `Warning` 数组。

## 6 描述符、注册表与类型化编解码

### 6.1 原语描述符与策略

`PrimitiveDescriptor` 描述原语的身份、kind、access、execution、输入/输出类型名、错误、事件、policy、限制、引入版本与弃用信息。`PrimitiveKind` 使用 `Control`、`Service`；`Access` 使用 `Read`、`Write`；`Execution` 使用 `Unary`、`Job`、`Subscription`。`Policy` 包含允许的 principal 列表、能力标识列表、审批策略与归属策略；`ApprovalPolicy` 使用 `None`、`UserApproval`；`OwnershipPolicy` 使用 `None`、`ProposalOwner`、`RunOwner`。描述符中的 `Policy` 是声明数据，实际授权由 server 的 policy 模块按会话与描述符执行。

MVP1 的 12 个服务原语描述符统一声明 `principals: [User]`、`capabilities: []`，审批与归属策略均为 `None`。embedded 会话的 `Welcome.server_capabilities` 与 `Welcome.client_capabilities` 默认为空，User 会话据此可调用全部 12 个原语；非 User 主体由 server policy 拒绝，能力校验路径保留给后续 Agent、Plugin 与写入阶段。workspace、document、search、index 四个服务域各自导出静态描述符集合，view 与 history 不导出服务原语描述符：

| 原语 | access | execution | 请求 → 回复 | 主要业务错误（另含通用 `permission.denied`、`protocol.limit_exceeded`、`internal`）与事件 |
| --- | --- | --- | --- | --- |
| `workspace.status` | `Read` | `Unary` | 空 → `WorkspaceStatus` | workspace 错误；`workspace.config_changed`、`workspace.scan_updated` 由 workspace 事件发布 |
| `document.list` | `Read` | `Unary` | `DocumentListRequest` → `DocumentListReply` | `path.rejected`、`protocol.limit_exceeded`、`internal` |
| `document.metadata` | `Read` | `Unary` | `DocumentMetadataRequest` → `DocumentMetadata` | `document.*`、`path.rejected` |
| `document.outline` | `Read` | `Unary` | `DocumentOutlineRequest` → `DocumentOutline` | `document.*`、`path.rejected` |
| `document.view` | `Read` | `Unary` | `DocumentViewRequest` → `View` | `document.*`、`path.rejected`、`protocol.invalid_message` |
| `document.links` | `Read` | `Unary` | `DocumentLinksRequest` → `DocumentLinks` | `index.unavailable`、`document.not_found`、`path.rejected`、`protocol.limit_exceeded` |
| `document.backlinks` | `Read` | `Unary` | `DocumentBacklinksRequest` → `DocumentBacklinks` | `index.unavailable`、`document.not_found`、`path.rejected`、`protocol.limit_exceeded` |
| `search.query` | `Read` | `Unary` | `SearchQueryRequest` → `SearchQueryReply` | `index.unavailable`、`path.rejected`、`protocol.limit_exceeded` |
| `search.find` | `Read` | `Unary` | `SearchFindRequest` → `SearchFindReply` | `index.unavailable`、`path.rejected`、`protocol.limit_exceeded` |
| `index.status` | `Read` | `Unary` | 空 → `IndexStatus` | `internal` |
| `index.update` | `Write` | `Job` | `IndexUpdateRequest` → `Accepted`，结果 `IndexJobResult` | `index.busy`、`index.failed`、`path.rejected` |
| `index.rebuild` | `Write` | `Job` | `IndexRebuildRequest` → `Accepted`，结果 `IndexJobResult` | `index.busy`、`index.failed` |

可能等待文档发布或解析结果的文档请求可另返回 `runtime.timeout`，被取消时原请求返回 `runtime.cancelled`；其他运行时错误见第 4.4 节。

控制原语描述符由 `runtime` 模块声明，`kind` 均为 `Control`：`runtime.subscribe` 使用 `Subscription` 执行方式，其余八个控制原语（`runtime.hello`、`ping`、`status`、`catalog`、`unsubscribe`、`cancel`、`job.status`、`job.cancel`）使用 `Unary`。控制描述符不携带 `access`，不要求 capability，其 policy 声明允许的会话主体；订阅事件通过协议的 `EventScope` 投递，具体会话状态约束由 transport 执行。

描述符中的 `input`/`output` 使用非空 ASCII 类型名，空载荷省略该字段；`errors`、`events`、`limits` 列表元素使用常量并去重，静态描述符值使用 `LazyLock<PrimitiveDescriptor>` 构造（含 `Vec` 字段）；`since` 使用当前 `ProtocolVersion`（`0.1`）。`PrimitiveDescriptor::validate()` 检查 kind 与命名空间一致性、Service 必须带 access 而 Control 带 `None`、Control 不能使用 `Job`、policy 字段合法与列表无重复；`PrimitiveRegistry` 在注册时检查 ID 唯一并按 `PrimitiveId` 排序保存。

### 6.2 原语 trait、注册表与启动校验

每个内置原语由一个单元标记类型实现 `Primitive`，关联 `Request`、`Reply` 与 `descriptor()`；Job 原语同时实现 `JobPrimitive`，其 `Reply` 为 `Accepted`，`Result` 为 `IndexJobResult`。`Primitive` 与 `JobPrimitive` 定义在 `registry` 模块，描述符返回 `'static` 引用，不持有运行时状态。插件动态命令不在 MVP1 目录中，后续阶段复用 `PrimitiveDescriptor` 与 `PluginCommandRequest`/`PluginCommandResult` 时再注册。

`PrimitiveRegistry` 由 server 启动时构造：收集 `runtime` 与 workspace、document、search、index 四个域中 MVP1 原语的静态描述符集合，逐个 `register`；完整启动时注册表包含 9 个控制描述符与 12 个服务描述符，`Catalog` 按 ID 排序输出这些描述符。长期文档中的 `workspace.config.get`/`workspace.config.set`、write、history 查询、health、media、agent、plugin 描述符由各自阶段启用，当前保留在长期文档中；server 收到这些原语 ID 时按未知原语返回 `protocol.unsupported_primitive`。server 以只读方式启动时可以只提供其中一部分服务原语，控制原语始终全部提供。MVP1 的两种目录如下：

| 启动方式 | 控制原语 | 服务原语 | 目录合计 |
| --- | --- | --- | --- |
| 完整启动 | 9 | 12 | 21 |
| 只读检查 | 9 | 2：`workspace.status`、`index.status` | 11 |

`PrimitiveRegistry` 只收录当前可用的原语，`Catalog` 与 `Welcome.primitives` 都由它导出，三者的 ID 集合相同。目录之外的原语在握手中被列为 required 时握手失败，在请求中出现时该请求失败，错误码都是 `protocol.unsupported_primitive`。server 启动时还需要核对服务原语描述符、路由表与 Bus 注册集合一致；控制原语由 transport 直接处理，不进入路由表与 Bus。具体流程由 server 的 assembly 设计承担。

### 6.3 类型化编解码

`codec` 提供通用 JSON 编解码与类型化原语编解码：

```rust
pub fn encode_json<T: Serialize>(value: &T) -> Result<Vec<u8>, ProtocolError>;
pub fn decode_json<T: DeserializeOwned + Validate>(input: &[u8]) -> Result<T, ProtocolError>;

pub fn encode_value<T: Serialize>(value: &T) -> Result<Value, ProtocolError>;
pub fn decode_value<T: DeserializeOwned + Validate>(value: &Value) -> Result<T, ProtocolError>;

pub fn encode_request<P: Primitive>(request: Request<P::Request>) -> Result<WireRequest, ProtocolError>;
pub fn decode_request<P: Primitive>(wire: &WireRequest) -> Result<Request<P::Request>, ProtocolError>;
pub fn encode_response<P: Primitive>(response: Response<P::Reply>) -> Result<WireResponse, ProtocolError>;
pub fn decode_response<P: Primitive>(wire: &WireResponse) -> Result<Response<P::Reply>, ProtocolError>;
pub fn encode_job_result<P: JobPrimitive>(result: P::Result) -> Result<Value, ProtocolError>;
pub fn decode_job_result<P: JobPrimitive>(job: &JobInfo) -> Result<P::Result, ProtocolError>;
```

类型化编解码校验信封中的 `primitive` 与 `P::descriptor().id` 一致，校验载荷并保留 `Reply` 的 `ok`、`data`、`error`、`warnings` 与信封元数据。`decode_job_result` 根据 `JobInfo.primitive` 匹配 `P` 并读取 `result`，结果缺失或类型不符返回 `protocol.invalid_message`。JSON 编解码只接受单个完整 JSON 值，拒绝尾随数据与注释，编码输出 UTF-8、无 BOM、无尾随换行的字节。embedded typed channel 直接传递类型化 DTO 与 `Value`，不经过 JSON 字节，但共享同一套字段类型、校验和语义。

## 7 序列化、校验与兼容规则

### 7.1 序列化与 wire 约定

协议 wire 使用 JSON；字段名、固定枚举值统一使用 `snake_case`，枚举变体在 Rust 中使用 PascalCase，必要时用显式 `rename` 固定特殊名称（如 `iterm2`）。可选字段为 `None` 时省略，读取时缺省值与 `null` 都视为 `None`；`Reply.warnings`、列表字段与必需的空集合字段保持数组形状。对象忽略未知字段，非可选字段缺失或类型不符按 `protocol.invalid_message` 拒绝。

定义 `Unknown` 的兼容枚举（例如 `DocumentState`、`DocumentLifecycleState`、`ThemeMode`）在反序列化时把未识别的 wire 值映射为 `Unknown`；未定义 `Unknown` 的固定枚举拒绝未知字符串。开放字符串类型 `PrimitiveId`、`EventTopic`、`CapabilityId`、`ErrorCode` 与 `StyleToken` 通过构造校验接受扩展值，其中 `StyleToken` 遇到未知 token 由客户端回退到 `text` 并记录诊断，不使整个 View 解码失败。`Value` 的反序列化检查数值范围与合法 JSON 结构；嵌套深度、字符串字节数与集合长度由 server 提供 `ValueLimits` 并经 `validate::check_value` 校验。`ProtocolError` 保留底层错误源，同时只把稳定错误码与可公开的 `details` 投影到 `ErrorInfo`。

**文本字段的原文与显示**。协议按原文传递文本。以下字段来自工作区文件或系统错误，可能含有终端控制字符，server 不替换，client 在写入终端前处理：`SearchSnippet.text`，各类 `title`、标签、`owner` 与 `frontmatter` 字符串，`DocumentPath`，`DocumentLink.target` 与 `ViewLink` 的原始目标，`ErrorInfo`、`Warning`、诊断和 `last_error` 中的消息。在协议层替换会让片段不再等于源码切片，也会让路径无法用于后续请求。`Span.text` 是例外，它是布局结果，已由 [render](render.md#61-宽度字素簇与断行) 完成替换。JSON 编码会转义 C0 控制字符，其余字符保持原样，机器消费方得到的始终是原文。链接目标过长时例外，由 server 截短，见 [search-links](../server/search-links.md#53-查询)。

显示时的替换规则与 render 相同：控制字符逐个标量换为 `U+FFFD`，行分隔符换为空格。替换前后的标量数不变，因此依据原文换算出的高亮位置仍然有效。

兼容演进通过新增可选字段、原语、错误码、事件 topic 与能力标识完成；删除字段、改变字段语义或改变枚举 wire 含义需要提升 `ProtocolVersion` major。`WireSchemaVersion` 用于信封结构的破坏性变化，`WorkspaceSchemaVersion` 用于 server 本地状态迁移；`DocumentFingerprint`、`IndexVersion` 与 `ViewGeneration` 按各自所有者定义的版本语义使用。

### 7.2 校验责任

校验分为四层，protocol 与 server 的职责边界如下：

| 层次 | 执行位置 | 内容 |
| --- | --- | --- |
| 类型级 | 类型构造器与自定义 serde | 标识、开放字符串、`DocumentPath`、`Timestamp`、`SourcePosition`/`SourceSpan`、`Value` 数值、`Reply` 不变量 |
| 跨字段 | DTO 的 `Validate` 实现与 `codec` | `DocumentViewRequest` 的位置/区间互斥、分页字段、可选字段组合、请求与回复的信封一致性 |
| 描述符 | `PrimitiveDescriptor::validate` 与 `PrimitiveRegistry` | kind/namespace、access/execution、policy、错误/事件/限制去重、ID 唯一 |
| 上下文限制与运行时 | server 传输、policy、services | 消息大小、查询长度、结果数量、值深度与长度、权限、路径真实边界、版本匹配、状态机、会话与 Job 生命周期 |

`Validate` 只处理与本机无关的结构和跨字段不变量；需要 server 生效上限的检查由 server 传入 `RuntimeLimits` 或 `ValueLimits` 调用 `validate` 辅助完成。`MAX_PATH_BYTES` 作为协议固定常量（4096 字节）直接在 `DocumentPath` 构造时执行。`MAX_QUERY_CHARS`、`MAX_RESULTS`、`MAX_MESSAGE_BYTES`、`MAX_METADATA_BYTES` 与 `MAX_RESOURCE_BYTES` 等类别以 `LimitKind` 表达；`RuntimeLimits` 在握手中公布消息大小、并发请求、事件队列、结果数量与视图行数上限，其余类别由 server 设计定义固定上限或按配置推导，并由对应服务在请求处理前执行检查。

### 7.3 与其他文档的分工

协议类型与字段语义的完整定义见 [protocol 基础值](../../../crates/mdctrl-protocol/base.md)、[运行时](../../../crates/mdctrl-protocol/runtime.md)、[服务原语](../../../crates/mdctrl-protocol/domain.md) 及对应 `domain/*.md`；MVP1 的 Rust 类型与模块结构以 [protocol 实现](../../../crates/mdctrl-protocol/implementation.md) 为长期依据，由本文记录阶段裁剪。会话、握手校验、授权、Job 执行、事件队列与错误投影的运行时流程见 server 的 transport/policy/assembly 设计与 [mdctrl-server 技术文档](../../../crates/mdctrl-server/README.md)；协议相关测试范围、夹具与验收对应由 `testing.md` 统一维护，跨模块接口契约由 `interfaces.md` 汇总，本文只保留类型与校验规则本身。
