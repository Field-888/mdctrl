# MVP1 foundation 接口设计

> 文档状态：评审中 · 最后复核：2026-12-23

**维护人**：Field-888

**参与**：ylgd0915（Workspace、Document、History 与 server 对接） · silkage15（protocol/View 契约、clients 对接）

**相关文档**：[foundation 阶段设计](README.md) · [protocol 阶段设计](protocol.md) · [core 阶段设计](core.md) · [render 阶段设计](render.md) · [media 阶段设计](media.md) · [MVP1 总体规划](../../README.md) · [MVP1 设计编写规范](../README.md) · [架构](../../../architecture.md)

**目录**

- [1 定位与约定](#1-定位与约定)
- [2 接口总览](#2-接口总览)
- [3 foundation 提供给 server 的接口](#3-foundation-提供给-server-的接口)
- [4 foundation 提供给 clients 的接口](#4-foundation-提供给-clients-的接口)
- [5 foundation 需要 server 与 clients 提供的约定](#5-foundation-需要-server-与-clients-提供的约定)
- [6 线程、所有权与错误边界](#6-线程所有权与错误边界)
- [7 验证与文档分工](#7-验证与文档分工)

## 1 定位与约定

本文汇总 MVP1 foundation 方向对外提供的跨模块契约，以及 foundation 对其他方向输入与运行时约定的需求。阶段级的跨方向接口汇总仍由阶段 manager 维护在阶段目录的 `docs/MVP1/interfaces.md`；本文只维护 foundation 这一侧的接口目录、调用方向、输入输出摘要与约束，字段定义、类型细节、状态机和错误码全集链接到各模块阶段设计和长期技术文档。

接口表统一使用以下列：接口及其用途、提供方与使用方、输入、输出与错误行为、前置条件与约束、详细设计链接。接口按“foundation 提供”和“foundation 需要”分区，不按调用次数或实现文件堆叠。协议字段以 [protocol 阶段设计](protocol.md) 为准，领域转换以 [core 阶段设计](core.md) 为准，解析布局以 [render 阶段设计](render.md) 为准，媒体占位边界以 [media 阶段设计](media.md) 为准。

## 2 接口总览

```mermaid
flowchart LR
  subgraph Foundation["foundation crates"]
    P["mdctrl-protocol<br/>基础值、DTO、registry、codec"]
    C["mdctrl-core<br/>Workspace、Document、History、Bus、Error"]
    R["mdctrl-render<br/>parse、DocModel、layout、RenderView"]
  end
  subgraph ServerBox["mdctrl-server"]
    S["服务、状态、缓存与 View 装配"]
    M["src/media 占位<br/>MediaMetrics 契约"]
  end
  CL["clients（TUI / CLI）"]

  P -->|"契约类型、DTO、codec"| S
  P -->|"protocol 类型与 View"| CL
  S -->|"调用纯函数"| C
  S -->|"调用渲染管线"| R
  S -->|"占位指标构造"| M
  M -.->|"MediaMetrics 契约"| R
  C -->|"protocol 基础值"| P
  R -->|"元数据与标签/生命周期规则"| C
  R -->|"protocol 基础值"| P
  S -->|"View 投影"| CL
```

protocol 是 foundation 与其他方向共享的 wire 契约层；core 与 render 是 server 调用的同步纯函数库；server 内 `media` 在 MVP1 以占位契约参与 View 装配与布局输入；clients 只直接消费 protocol 类型与最终 `View`。各模块接口类别如下：

| 模块 | 提供给 server | 提供给 clients | 需要 server 提供 | 需要 clients 提供 |
| --- | --- | --- | --- | --- |
| protocol | 基础值、消息信封、域 DTO、事件、原语描述符、registry、codec、Validate | 基础值、消息信封、DTO、事件、`Reply`/`ErrorInfo`/`Warning` | 原语目录与路由一致性、会话与错误投影 | 按协商集使用原语、按 generation 处理响应 |
| core | Workspace、Document、History、Bus、Error 公共 API | 无直接接口；clients 使用 protocol 投影值 | 配置层、观察值、时间/ID、重放输入、路径与链接解析证据 | 无需直接提供 |
| render | parse、build_doc_model、layout、render_view、缓存键、诊断与错误 | 无直接接口；clients 消费 protocol View | 解析选项、宽度、视口、缓存调度、`MediaMetrics`、版本与路径投影 | 共同的宽度/CJK 规则与 terminal display 约定；夹具由各方向维护 |
| media（MVP1 占位） | `MediaMetrics` 占位契约、View 空媒体投影约定 | 无直接接口 | server View 装配构造占位指标并调用 render | 按普通 View 行显示降级内容 |

## 3 foundation 提供给 server 的接口

### 3.1 protocol

protocol 向 server 提供 wire 契约与全部 MVP1 原语的 Rust 类型：基础值、消息信封、运行时 handshake/control/Job 载荷、12 个服务原语的请求/回复、事件载荷、错误与警告常量、`PrimitiveDescriptor`、`Primitive`/`JobPrimitive`、`PrimitiveRegistry`、`codec` 与 `Validate`。server 负责把这些类型接入 transport、policy、assembly、services 与持久化层。

| 接口 | 提供方 → 使用方 | 输入 | 输出与错误 | 前置条件与约束 | 详细设计 |
| --- | --- | --- | --- | --- | --- |
| 基础值与消息信封 | protocol → server | 基础值、`Value`、请求/回复/事件载荷 | 类型化 `Request`/`Response`/`Event`、`Reply<T>`、`ErrorInfo`/`Warning` | 校验在构造与反序列化入口执行；`Reply` 维护 ok/error 不变量 | [protocol.md](protocol.md#3-基础值模型) |
| 运行时控制载荷 | protocol → server | `Hello`/`Welcome`、订阅、取消、Job 载荷 | 类型化控制原语 DTO | 版本、能力与原语协商由 server 执行 | [protocol.md](protocol.md#4-消息运行时与握手) |
| 12 个服务原语 DTO | protocol → server | 各域请求类型 | 各域回复/事件类型、错误与警告常量 | MVP1 只注册 12 个服务原语；非 MVP1 域返回 `protocol.unsupported_primitive` | [protocol.md](protocol.md#5-服务原语与领域载荷) |
| 描述符与注册表 | protocol → server | 静态描述符集合 | `PrimitiveRegistry`、`Catalog`、原语 trait | server 启动时收集 9 个控制描述符与本次启动可用的服务描述符（完整启动 12 个，只读检查 2 个），并校验目录一致 | [protocol.md](protocol.md#6-描述符注册表与类型化编解码) |
| 路径前缀校验 | protocol → server、clients | `document.list` 的 `prefix`，`search.query` 与 `search.find` 的 `path` | 通过或 `ValidationError`；server 投影为 `path.rejected` | 区分 `docs` 与 `docs/`，不改写输入；请求字段类型为 `Option<String>` | [protocol.md](protocol.md#53-document) |
| 编解码与校验 | protocol → server | 类型化请求、回复、事件与 Job 结果 | `WireRequest`/`WireResponse`/`WireEvent` 或 Job 结果 `Value`；失败返回 `ProtocolError` | codec 只做形状校验与编解码；会话、分派与权限由 server 执行 | [protocol.md](protocol.md#63-类型化编解码) |

### 3.2 core

core 向 server 提供同步纯函数与领域值。每个可失败入口返回 `Result<T, ErrorReport>`；server 持有 `Workspace`、`Document`、`History`、`Bus` 实例并注入配置、观察、时间、ID 与持久化数据。

| 接口 | 提供方 → 使用方 | 输入 | 输出与错误 | 前置条件与约束 | 详细设计 |
| --- | --- | --- | --- | --- | --- |
| `Workspace` 状态与构造 | core → server | `WorkspaceId`、schema、`WorkspaceRoot`、标记、`EffectiveConfig` | `Workspace` 或 `ErrorReport` | server 负责根发现、锁、盘面读取；core 校验不变量 | [core.md](core.md#41-模型根与状态分类) |
| `Workspace::classify` | core → server | `RootMarkers`、观察 schema、支持 schema | `WorkspaceState` 或 `ErrorReport` | 纯标记与版本分类；根发现与迁移动作在 server | [core.md](core.md#41-模型根与状态分类) |
| `validate_document_path` | core → server | 路径字符串 | `DocumentPath` 或 `ErrorReport` | 只做词法校验；符号链接、存在性与边界由 server 完成 | [core.md](core.md#42-路径与配置) |
| `assemble_config` | core → server | `ConfigLayer` 列表、`ConfigOverrides` | `ConfigAssembly { config, warnings }` 或 `ErrorReport` | server 解析 TOML、计算指纹；core 按优先级组装并校验层/值域 | [core.md](core.md#42-路径与配置) |
| Document 观察合并 | core → server | `DocumentObservation` | `Document`、`observe` 更新结果、`DocumentSummary` | 同路径观察由 server 保证；core 不读取文件 | [core.md](core.md#51-模型与观察合并) |
| `Document::summary` / `check_exact_version` | core → server | `Document`、期望 `DocumentVersion` | 摘要或 `ErrorReport` | exact 比较只使用 `DocumentFingerprint` | [core.md](core.md#51-模型与观察合并) |
| `TagSet::classify` / `DocumentLifecycle::normalize` | core → render、server | 原始标签、生命周期字段 | `TagClassification`、`DocumentLifecycle` | render 调用并形成 `DocMetadata`；`ignored_builtin` 不进入 `DocumentMetadata` | [core.md](core.md#52-元数据标签与生命周期) |
| `DocumentLink::classify` | core → server、index | 原始目标、锚点、源码区间、`LinkResolution { target: ResolvedTarget, resolved_path, anchor_exists }` | `DocumentLink` | 目标解析与文件存在性由 server/index 提供证据；锚点证据未知时传 `anchor_exists = true` 而不判定缺失 | [core.md](core.md#53-链接分类) |
| `History::new` / `Default` | core → server | 无 | 空 `History` 聚合 | `new()` 调用 `Default::default()`，不读取持久化数据 | [core.md](core.md#61-mvp1-最小观察模型) |
| `History::observe` | core → server | `DocumentObservation`、`ObservationContext`、`HistoryIdSource` | `ObservationOutcome` | 纯内存转换；ID 由调用方提供，不持久化、不发布事件 | [core.md](core.md#61-mvp1-最小观察模型) |
| `SeriesPolicy` / 重放输入 | core → server | 窗口参数、库中 change 行、既有节点/change ID | 观察转换所需策略与 ID 输入 | server 同一节点内用不受限策略、新节点用 `max_changes = 0` 重放 | [core.md](core.md#62-server-重放与持久化分工) |
| Bus 服务注册与分派 | core → server | `Service`、`BusCommand`/`BusQuery`/`BusEvent`、handler | `Registration`、输出或 `ErrorReport`、`BusDiagnostic` | server 串行协调注册/分派；事件允许跨服务订阅同一 topic | [core.md](core.md#7-bus) |
| 错误模型 | core → server | 模块错误 | `CoreError`、`ErrorReport` | server 取首条作为 primary，其余进入 `details.related` | [core.md](core.md#3-错误模型) |

### 3.3 render

render 向 server 提供解析、模型构建、布局、视口切片与缓存键。render 保持同步纯函数和不可变输出；解析调度、缓存持有与淘汰、文档版本绑定、链接解析证据与 protocol 投影由 server 完成，`LinkKind` 最终分类由 core 的 `DocumentLink::classify` 完成。

| 接口 | 提供方 → 使用方 | 输入 | 输出与错误 | 前置条件与约束 | 详细设计 |
| --- | --- | --- | --- | --- | --- |
| `parse` | render → server | `Arc<str>` 源码、`ParseOptions` | `ParseOutput` 或 `ParseError` | server 决定何时解析并绑定版本；fatal 错误不返回半成品 | [render.md](render.md#4-parse-解析前端) |
| `build_doc_model` | render → server | `ParseOutput` | `DocModel` 或 `DocModelError` | frontmatter 非法/局部语法问题产诊断并继续；内部不变量破坏才失败 | [render.md](render.md#5-docmodel-语义模型) |
| `layout` | render → server | `&DocModel`、宽度、`MediaMetrics` | `DocLayout` 或 `LayoutError` | server 提供宽度与媒体占位指标；render 不读取文件 | [render.md](render.md#6-layout-布局) |
| `render_view` | render → server | `ViewInput<'_>`（含 `DocModel`、`DocLayout`、路径、版本、视口） | `RenderView` 或 `ViewError` | 视口宽度必须与布局一致；不重排、不访问文件 | [render.md](render.md#7-view-视口投影) |
| `MediaMetrics` 类型契约 | render → server View 装配 | 类型定义（无运行输入） | `MediaMetrics`、`MediaMetric` 类型 | render 定义类型；server 构造实例，render layout 消费；MVP1 中 `MediaMetrics.cell = None`，每个 `MediaMetric` 的 `intrinsic = None`、`displayable = false`、`fallback = None` | [render.md](render.md#6-layout-布局) |
| 缓存键类型 | render → server | `DocumentFingerprint`、`ParserVersion`、`ParseOptionsVersion`、`width` | `DocModelKey`、`DocLayoutKey` | 键不包含路径与修订号；缓存实例、淘汰与失效调度由 server 持有 | [render.md](render.md#8-缓存键并发与错误) |
| 链接文本物化 | render → server view、index | `&SourceMap`、`DocLink.target`/`anchor` 的 `ByteSpan` | `MaterializedText` 或 `SourceError` | 必须使用同一 `DocModel` 的 `source_map`；server 在持有模型时完成物化，之后不再传递 `DocLink` | [render.md](render.md#3-源码位置与文本模型) |
| 诊断与阶段错误 | render → server | 解析/构建/布局/投影输入 | `ParseDiagnostic`、`DocDiagnostic`、`LayoutDiagnostic`、`RenderDiagnostic`、阶段错误 | render 只生成解析与布局诊断；server 绑定文档版本并投影为 protocol 诊断，另基于原始 frontmatter 生成 `document.tag_conflict` 文档级诊断 | [render.md](render.md#8-缓存键并发与错误) · [protocol.md](protocol.md#54-view) |
| 线程安全约束 | render → server | `Arc<SourceMap>`、`Arc<DocModel>`、`Arc<DocLayout>` | 可跨线程共享的不可变值 | `SourceMap`、`DocModel`、`DocLayout` 必须以编译期断言满足 `Send + Sync` | [render.md](render.md#8-缓存键并发与错误) |

### 3.4 media

MVP1 的 media 以占位契约参与 server View 装配与 render 布局；`MediaMetrics` 类型由 render 定义，server 源码结构中保留 `src/media/` 占位位置，负责转发该类型并提供占位构造契约，运行时服务、线程、缓存和渲染器进程留给后续媒体阶段。

| 接口 | 提供方 → 使用方 | 输入 | 输出与错误 | 前置条件与约束 | 详细设计 |
| --- | --- | --- | --- | --- | --- |
| `MediaMetrics` 占位构造契约 | server `src/media/` 占位 → server View 装配 | `DocModel.media` | server View 装配创建 `MediaMetrics` 实例：`cell = None`，每个 `MediaMetric` 的 `intrinsic = None`、`displayable = false`、`fallback = None` | 不访问图片文件、网络或渲染器；render layout 消费该实例 | [media.md](media.md#3-媒体节点mediametrics-与降级规则) |
| 媒体降级布局约定 | render layout → server | `MediaNode`、`MediaMetrics`、宽度 | 普通文本布局行与 `layout.media_fallback` 诊断 | 公式/Mermaid 输出源码，图片输出 alt+目标；保留源码位置 | [media.md](media.md#3-媒体节点mediametrics-与降级规则) |
| View 空媒体投影 | server View 装配 → server 投影 / clients | `RenderView`（无媒体描述） | protocol `View`，`media = []`、`ViewLine.media_id = None`、不生成 `LineKind::Media` | MVP1 不分配 `ResourceId`、不产生媒体状态、不注册 `media.read` | [media.md](media.md#4-view-与协议投影约定) |
| 后续媒体扩展边界 | 后续 media 模块 → render/server/protocol/clients | `MediaMetric.displayable = true`、媒体状态、终端能力 | `LayoutMedia`/`RenderMedia`/`MediaDescriptor`/`ResourceId`、`media.read`、媒体事件 | 进入后续媒体阶段后启用，MVP1 保持普通文本降级路径 | [media.md](media.md#6-后续阶段扩展边界) |

## 4 foundation 提供给 clients 的接口

clients 的 MVP1 接口由 protocol 类型与 server 投影后的 `View` 构成。clients 不直接依赖 core/render 内部类型，文档布局与源码定位由 server 提供，client 只按 `display_width` 栅格化并维护本地视图状态。

| 接口 | 提供方 → 使用方 | 输入 | 输出与错误 | 前置条件与约束 | 详细设计 |
| --- | --- | --- | --- | --- | --- |
| protocol 公共类型 | protocol → clients | 请求/回复/事件载荷、基础值 | 类型化 DTO、`Reply`、`ErrorInfo`、`Warning` | 枚举 wire 值为 `snake_case`；字段与校验由 protocol 定义 | [protocol.md](protocol.md#4-消息运行时与握手) |
| `View` 载荷 | server（源自 render）→ clients | 文档路径、版本、视口 | `View`、`ViewLine`、`Span`、`ViewDiagnostic` | 每次返回完整视口；`display_width` 是栅格化唯一宽度依据 | [protocol.md](protocol.md#54-view) · [render.md](render.md#7-view-视口投影) |
| 片段内高亮换算 | render 切分规则 → server 投影 → clients | `Span.text`、`Span.source_span`、目标 `SourceSpan` | 逐字对应时得到标量区间，否则只能整体对应 | 换算单位是 Unicode 标量，显示时扩展到完整字素簇；`SearchSnippet.text` 是源码切片，可直接按行列推进 | [render.md](render.md#63-媒体降级样式与源码索引) · [protocol.md](protocol.md#55-search) |
| 文本的显示边界 | render、protocol → clients | `Span.text` 与其他文本字段 | `Span.text` 不含终端控制字符；片段、标题、路径、链接目标与消息保留原文 | client 在写入终端前按同一张字符表替换未经 layout 的文本；机器可读输出不替换 | [render.md](render.md#61-宽度字素簇与断行) · [protocol.md](protocol.md#71-序列化与-wire-约定) |
| 样式 token 与 ViewLink | protocol → clients | `style_token`、修饰字段、`ViewLink` | 语义样式与链接目标分类 | 未知 token 回退 `text`；client 先应用 token 再叠加修饰 | [protocol.md](protocol.md#54-view) · [render.md](render.md#7-view-视口投影) |
| 媒体 View 形状 | protocol → clients | `View.media`、`ViewLine.media_id` | MVP1 固定为空数组与空值 | clients 按普通布局行显示媒体降级文本，不依赖媒体描述符或媒体事件 | [protocol.md](protocol.md#54-view) · [media.md](media.md#5-clients-展示边界) |
| 错误与警告形状 | protocol → clients | `ErrorInfo`、`Warning`、`Reply` | 稳定错误码、retryable、可读 message、warnings | CLI 退出码与文案由 clients 映射；warnings 不改变成功状态 | [protocol.md](protocol.md#41-消息信封与事件范围) |
| 宽度与 CJK 语料约定 | foundation / clients 共享测试约定 | 源码、宽度、字素簇与特殊字符 | 同一语料类别与宽度预期 | 双方对整个扩展字素簇求宽，行宽为各字素簇宽度之和，使用同一主版本的宽度依赖，并按同一语料类别各自维护测试夹具；ambiguous-width 默认按非 CJK（宽度 1）处理；文档行宽以 server `display_width` 为准，client 不重排文档 | [render.md](render.md#9-协作约定与验证) · [testing.md](testing.md#3-测试环境工具与夹具) |

## 5 foundation 需要 server 与 clients 提供的约定

### 5.1 需要 server 提供的运行时输入

foundation 的 core 与 render 保持纯函数与不可变领域值；运行所需的环境、状态和资源注入由 server 完成。

| 所需输入 / 约定 | 提供方 | 使用接口 | 约束 | 详细设计 |
| --- | --- | --- | --- | --- |
| 配置层与启动覆盖 | server → core | `assemble_config` | TOML 解析、指纹计算与热加载在 server；输入层按 `ConfigLayer` 提供 | [core.md](core.md#42-路径与配置) |
| 配置摘要与警告投影 | core → server View 装配 → protocol | `EffectiveConfig`、`ConfigAssembly.warnings` | server 生成 protocol `ConfigSummary`：`sections` 来自 core 配置分区，`warnings` 投影 core 的 `UnknownKey`/`SuspectedCredential`（`message = None`）；热加载失败由 server 追加 `layer = 失败层`、`key_path = ""`、`kind = ReloadFailed`、`message = Some(reason)`；core 与 protocol 的 `ConfigLayerKind`/`ConfigWarningKind` 分属类型域，由 server 显式映射，core 只产生组装阶段警告 | [protocol.md](protocol.md#52-workspace) · [core.md](core.md#42-路径与配置) |
| 文档观察与元数据 | server → core | `Document::from_observation`、`observe`、`summary` | 同一份 `DocumentObservation` 交给 Document 与 History；server 负责读取与解析调度，并从原始 frontmatter 生成 `document.tag_conflict` 文档级 `ViewDiagnostic` | [core.md](core.md#51-模型与观察合并) · [core.md](core.md#52-元数据标签与生命周期) |
| 时间、ID 与版本生成 | server → core/protocol | `HistoryIdSource`、`DocumentVersion`、`Timestamp`、`HistoryNodeId`/`ChangeId` | core 不读取时钟、不生成 ID；server 注入现有或新生成的标识 | [core.md](core.md#61-mvp1-最小观察模型) |
| 历史持久化与重放输入 | server → core/history | `History::observe`、`SeriesPolicy`、库中 change 行 | server 控制事务、重放顺序、已有 ID 回传与滞后补记 | [core.md](core.md#62-server-重放与持久化分工) |
| 解析选项与限制 | server → render | `parse`、`ParseOptions`、`ParseOptionsVersion` | server 决定扩展开关与限制配置并递增 options 版本；render 执行解析校验 | [render.md](render.md#4-parse-解析前端) |
| 布局与视口输入 | server → render | `layout`：`&DocModel`、宽度、`MediaMetrics`；`render_view`：`ViewInput<'_>` | MVP1 `MediaMetrics` 的 `cell = None`，每个 `MediaMetric` 给 `intrinsic = None`、`displayable = false`、`fallback = None` | [render.md](render.md#6-layout-布局) · [render.md](render.md#7-view-视口投影) |
| 缓存、调度与版本绑定 | server → render/protocol | `DocModelKey`、`DocLayoutKey`、`parse`/`layout`/`render_view` | server 持有缓存实例、淘汰与并发调度；版本与路径在投影阶段补充 | [render.md](render.md#8-缓存键并发与错误) |
| 链接解析证据 | server/index → core | `DocumentLink::classify` 的 `LinkResolution`（含 `ResolvedTarget`、可选 `resolved_path`、`anchor_exists`） | 目标存在性、锚点证据与越界判断由 server/index 提供；锚点证据未知时以 `anchor_exists = true` 保留目标；路径类型统一使用 `DocumentPath`；core 只分类 | [core.md](core.md#53-链接分类) |
| Bus 运行时机与事件投影 | server → core Bus | `register_service`、`dispatch_command`、`dispatch_query`、`flush_events` | server 串行分派命令、安排查询快照；Bus 不持有线程锁；命令/查询保留服务前缀，事件允许跨服务订阅同一 topic，同一服务重复订阅同一 topic 返回 `DuplicateEvent` | [core.md](core.md#73-分派事件刷新与并发边界) |
| 原语目录、警告与协议投影 | server → protocol | 12 服务原语 + 9 控制原语、描述符、错误/warning 投影 | 只读检查时服务原语为 2 个；server 启动时核对服务原语描述符、路由与 Bus 注册一致，控制原语不进入路由与 Bus；显式启用 `index.pinyin` 时 `search.query`、`search.find`、`workspace.status` 正常回复携带 `index.pinyin_unsupported`，仍按原文匹配且不改变结果与退出码；协议层只定义数据与映射 | [protocol.md](protocol.md#6-描述符注册表与类型化编解码) · [protocol.md](protocol.md#55-search) |
| 时间转换 | protocol → core/server | `Timestamp::from_unix_millis`、`Timestamp::unix_millis` | 有符号 UTC 毫秒与 RFC 3339 UTC 毫秒字符串双向转换；越界返回校验错误；core History series 与 server 历史库边界共用，wire 格式不变 | [protocol.md](protocol.md#33-时间范围与通用值) |
| 清单变化事件 | server workspace → clients/protocol 消费方 | 可见路径集合变化、扫描状态或覆盖变化、数量不变的改名 | `workspace.scan_updated`（现有 payload，不含额外字段）；从首次变化起最多 250 ms 合并后发送最新摘要；`updated_at` 与 `document.list` 的 `scan_updated_at` 使用同一个在 server 生命周期内严格递增的序列，client 用相等判断分页一致，用先后判断事件是否已包含在当前列表中，不跨启动比较，也不当作发生时间；投递队列溢出或事件丢失时由 `runtime.resync_required` 触发按 scope 重新查询当前快照，订阅保持；server 负责发布，clients 负责重新读取列表 | [protocol.md](protocol.md#52-workspace) · [protocol.md](protocol.md#45-job-类型与运行时事件) |
| 工作区展示名 | server → protocol 投影 | `WorkspaceRoot` 目录名、`WorkspaceInfo`/`WorkspaceStatus` | server 从规范化根目录名派生 `display_name`，不暴露绝对路径；`Welcome.workspace` 与 `workspace.status` 使用同一值，core 不保存 `display_name` | [protocol.md](protocol.md#42-握手能力与运行时限制) · [protocol.md](protocol.md#52-workspace) |
| media 占位与 View 装配 | server `src/media/` 占位与 View 装配 → render/protocol | `MediaMetrics`（View 装配创建实例，layout 消费）、`RenderView` → `View` | 固定空媒体投影与文本降级；MVP1 不调用运行时媒体服务 | [media.md](media.md#2-mvp1-媒体链路与模块边界) |

### 5.2 需要 clients 提供的契约

| 所需契约 | 提供方 | 使用接口 | 约束 | 详细设计 |
| --- | --- | --- | --- | --- |
| View 消费与栅格化 | clients → protocol/render 约定 | `View`、`ViewLine`、`Span` | 按 `display_width` 铺入 Cell；不重新断行或修改文档布局 | [render.md](render.md#7-view-视口投影) |
| 请求代次与失效处理 | clients → protocol | `RequestMeta.generation`、`ResponseMeta.generation`、事件 | 按请求 ID、版本与 generation 丢弃过期响应；事件触发重取 View | clients 阶段设计 |
| 事件订阅范围 | clients → protocol/server | `runtime.subscribe`、`EventScope`、主题过滤 | MVP1 实际使用 session/workspace/document/job（index 保留，索引领域事件使用 workspace）；客户端订阅 Session scope 接收生命周期与控制事件；不依赖媒体事件 | [protocol.md](protocol.md#44-运行时错误与会话控制) · [protocol.md](protocol.md#41-消息信封与事件范围) |
| 宽度与 CJK 语料 | clients ↔ foundation | 显示宽度规则与语料类别 | 对整个扩展字素簇求宽，ZWJ 序列不按首个标量计算；使用同一 CJK、全角标点、组合字符、emoji 与窄终端语料类别；ambiguous-width 默认按非 CJK（宽度 1）处理，本地 UI 可在不改变文档布局的前提下覆盖本地策略；测试夹具由各方向按规则自行维护 | [render.md](render.md#9-协作约定与验证) · [testing.md](testing.md#3-测试环境工具与夹具) |
| 主题与终端降级 | clients → protocol View | `style_token`、修饰字段、终端能力 | 颜色/背景/宽度降级仅影响样式与 Cell，不改变 server 布局 | [media.md](media.md#5-clients-展示边界) |
| 普通媒体行消费 | clients → protocol View | 文本降级行 | MVP1 媒体按普通布局行显示，不消费媒体描述符或媒体事件 | [media.md](media.md#5-clients-展示边界) |

## 6 线程、所有权与错误边界

core 与 render 在调用线程上同步执行，不持有锁、线程池、异步运行时或全局可变状态；server 负责把纯函数调用、配置/观察/时间/ID 输入、缓存与持久化组合成运行时。`Workspace`、`Document`、`History`、`Bus` 实例由 server 持有；`SourceMap`、`DocModel`、`DocLayout` 在构建后不可变，并通过 `Arc` 在 server 内部跨线程共享。

| 资源 / 契约 | 所有者 | 线程与生命周期约束 | 错误与诊断边界 |
| --- | --- | --- | --- |
| `SourceMap`、`DocModel`、`DocLayout` | server 持有缓存；由 render 纯函数构建 | 构建后不可变；必须满足 `Send + Sync`；通过 `Arc` 共享 | render 生成诊断；fatal 错误由阶段错误类型返回 server |
| `Workspace`、`Document`、`History`、`Bus` | server | core 只提供值类型与纯操作；server 串行化命令与历史写入 | 模块错误转为 `ErrorReport`；server 投影到 `ErrorInfo` |
| `HistoryIdSource`、`Timestamp`、配置层、观察输入 | server 注入 | core 不读取系统时钟/环境/文件；ID 由 server 生成或重放 | 历史转换无错误返回；MVP1 持久化失败对阅读路径以 `history_state = Lagged` 表达，`history.lagged` 由 `workspace.status` 的 `Reply.warnings` 承载；`HistoryError::Unavailable` 只保留给 server 内部历史存储边界与后续查询路径，不作为 MVP1 协议回复错误 |
| protocol 原语、描述符与注册表 | server 启动时组装与持有 | `PrimitiveRegistry` 由 server 串行构建；protocol 不持有运行时状态 | protocol 返回 `ProtocolError`/`ValidationError`；server 投影为 `Reply` 与 `ErrorInfo` |
| `View` 与投影 | server View 装配 | `RenderView` 无媒体描述；投影补充文档版本、路径与链接解析证据（`LinkKind` 由 core 分类） | server 负责把 render 诊断与错误映射为 protocol `ViewDiagnostic`/`ErrorInfo`，并合并 `document.tag_conflict` 文档级诊断 |
| 媒体占位 | server View 装配与 `src/media/` 占位 | MVP1 只构造不可显示指标；运行时服务与缓存留待后续阶段 | 媒体降级以普通文本行和 `layout.media_fallback` 诊断表达 |

错误链路保持单向：模块错误实现 `CoreError`，公开边界转换为 `ErrorReport`，server 取第一条作为 primary 并投影为 `ErrorInfo`，其余条目进入 `details.related`；protocol 的 `ProtocolError`/`ValidationError` 由 server 解码或校验边界转换，不进入 core 领域错误。`history.lagged` 与 `index.pinyin_unsupported` 作为 `Warning` 与成功/失败正交，不进入 `ErrorReport`，也不改变 `Reply.ok`；MVP1 无历史查询原语，`history.lagged` 由 `workspace.status` 的 `Reply.warnings` 承载。

## 7 验证与文档分工

接口契约测试的用例、夹具、执行命令与验收对应统一由 [testing.md](testing.md#45-跨模块契约) 维护，与 server、clients 任务的衔接见 [tasks.md](tasks.md#5-与-serverclients-的衔接)；本文不重复测试矩阵。各模块的字段、类型、状态转换、布局算法与边界规则分别由 [protocol.md](protocol.md)、[core.md](core.md)、[render.md](render.md)、[media.md](media.md) 及其长期技术文档定义；阶段级跨方向接口汇总由阶段 manager 在 `docs/MVP1/interfaces.md` 维护，本文只维护 foundation 侧接口目录、调用方向、线程/错误边界与跨模块约定。
