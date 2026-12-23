# MVP1 media 阶段设计

> 文档状态：评审中 · 最后复核：2026-12-23

**维护人**：Field-888

**参与**：ylgd0915（server View 装配与协议投影） · silkage15（clients View 消费与终端布局）

**相关文档**：[foundation 阶段设计](README.md) · [protocol 阶段设计](protocol.md) · [core 阶段设计](core.md) · [render 阶段设计](render.md) · [MVP1 总体规划](../../README.md) · [MVP1 设计编写规范](../README.md) · [server media 设计](../../../crates/mdctrl-server/media.md) · [protocol media 域](../../../crates/mdctrl-protocol/domain/media.md) · [protocol view 域](../../../crates/mdctrl-protocol/domain/view.md)

**目录**

- [1 定位与范围](#1-定位与范围)
- [2 MVP1 媒体链路与模块边界](#2-mvp1-媒体链路与模块边界)
- [3 媒体节点、MediaMetrics 与降级规则](#3-媒体节点mediametrics-与降级规则)
- [4 View 与协议投影约定](#4-view-与协议投影约定)
- [5 clients 展示边界](#5-clients-展示边界)
- [6 后续阶段扩展边界](#6-后续阶段扩展边界)
- [7 协作与验证](#7-协作与验证)

## 1 定位与范围

media 在 MVP1 的定位是**媒体识别后的占位指标与文本降级边界**。render 在 `DocModel` 中识别公式、Mermaid 与图片节点；server 的 View 装配为每个媒体节点构造不可显示的 `MediaMetrics`；render 的 layout 把这些节点排成带源码位置的普通文本行；server 投影 protocol `View` 时保持媒体字段的空形状；client 按普通布局行显示。资源生成、外部渲染器、媒体缓存、`media.read` 与媒体状态事件由后续媒体阶段接入，`media.md` 负责固定 MVP1 的职责边界与扩展接口。

```mermaid
flowchart LR
  Node["render::DocModel<br/>MediaNode（Formula / Mermaid / Image）"] --> Metrics["server::view<br/>MediaMetrics（displayable = false，fallback = None）"]
  Metrics --> Layout["render::layout<br/>DocLayout：普通文本降级行"]
  Layout --> ViewSlice["render_view<br/>ViewInput → RenderView"]
  ViewSlice --> RenderView["RenderView<br/>无媒体描述"]
  RenderView --> Projection["server View 装配<br/>protocol View：media = []，无 media_id"]
  Projection --> Client["client<br/>普通布局行显示"]
  Metrics -.->|"后续媒体阶段"| Future["layout / view / server 投影扩展<br/>LayoutMedia / RenderMedia / MediaDescriptor / ResourceId"]
```

| 参与方 | MVP1 职责 | 后续阶段职责 |
| --- | --- | --- |
| `mdctrl-render` | 识别 `MediaNode`；保存源码/目标/替代文本区间；在 layout 中把媒体降级为普通文本行并保留 `SourceSpan` | 图片尺寸、媒体预留区、`LayoutMedia`/`RenderMedia` 与缩放 |
| `mdctrl-server` 的 View 装配 | 按占位契约构造 `MediaMetrics`；调用 layout 与 render_view；把 `RenderView` 投影为 `View`；固定 `View.media = []` | 查询媒体状态，映射 `ResourceId` 与 `MediaDescriptor` |
| server 内 `media`（MVP1 占位模块） | 在 server 源码结构中保留 `src/media/` 占位位置，转发 render 定义的 `MediaMetrics` 类型并提供 `MediaMetrics` 占位构造契约；不启动运行时服务 | 媒体生成、线程、缓存、`media.read`、事件与渲染器进程 |
| `mdctrl-protocol` | 保留 view 域的媒体描述与 `ResourceId` 类型形状；`View.media` 在 MVP1 为空 | 注册 `media.read`、媒体事件、`domain::media` 与 `Binary`/Base64 |
| `clients` | 按普通 `ViewLine`/`Span` 显示降级文本，沿用现有样式与宽度 | 消费媒体描述符与事件、终端图片协议替换 |

## 2 MVP1 媒体链路与模块边界

MVP1 的媒体链路全部由同步纯函数和 server 的 View 装配组成。render 的 `build_doc_model` 在 `DocModel.media` 中保存识别出的媒体节点，节点通过 `MediaId` 与 `BlockKind::Media` 或行内 `InlineKind::Media` 关联；媒体节点只保存源码区间与属性，不携带资源。render 的媒体降级逻辑位于 `layout` 的文本行构建与块布局中，不单独建立 `layout/media.rs`。

`MediaMetrics` 类型由 render layout 定义。MVP1 在 server 源码结构中保留 `src/media/` 占位位置，其职责限于转发 `MediaMetrics` 类型并提供占位构造契约，不启动运行时服务、线程、任务队列、缓存或外部进程。server 的 View 装配在调用 `layout` 前创建 `MediaMetrics` 实例，为每个 `MediaNode` 生成一条 `MediaMetric`，并保持 `MediaMetrics.cell = None`；render layout 消费该实例。后续媒体阶段由 `src/media/` 接管资源生成、缓存、读取与事件，View 装配继续通过同一 `MediaMetrics` 接口调用 layout。

protocol 侧的媒体类型位于 `domain::view`，MVP1 实现这些类型以稳定 `View` 的 wire 形状，但不注册 `media.read`，不发布 `media.ready`/`media.failed`，不引入 `domain::media`、`Binary` 与 Base64。媒体降级内容在 clients 侧只表现为普通 `LineKind::Text` 行上的 `Span`，与现有段落、代码和表格共用同一套栅格化规则。

| 链路步骤 | 输入 | 输出 | 归属 | 副作用 |
| --- | --- | --- | --- | --- |
| 媒体识别 | Markdown AST | `DocModel.media` 中的 `MediaNode` | render `build_doc_model` | 无 |
| 占位指标构造 | `DocModel.media` | `MediaMetrics`（全部不可显示） | server View 装配 | 无 |
| 文本降级布局 | `DocModel`、宽度、`MediaMetrics` | `DocLayout`：带 `SourceSpan` 的普通 `LayoutLine` | render `layout` | 无 |
| 视口切片 | `ViewInput`（含 `DocModel`、`DocLayout`、路径、版本、视口） | `RenderView`（无媒体描述） | render `render_view` | 无 |
| 协议投影 | `RenderView` | protocol `View`（`media = []`，无 `media_id`） | server View 装配 | 无 |
| 终端显示 | `View` 的普通行与片段 | 终端 Cell | clients | 无网络、无文件访问 |

## 3 媒体节点、MediaMetrics 与降级规则

`MediaNode` 的三类 `MediaKind` 与内容约定如下：公式与 Mermaid 的 `source: Option<ByteSpan>` 指向公式或代码内容区间；图片的 `target: Option<ByteSpan>` 指向解析后的图片目标区间，`alt: Option<ByteSpan>` 指向替代文本区间；每个节点都保存整个媒体语法的 `span: ByteSpan`。`MediaId` 按首次遇到顺序分配并索引 `DocModel.media`；同一图片路径在文档中被多次引用时产生多个独立 `MediaNode`，资源去重属于后续媒体阶段的缓存职责。

MVP1 的 server View 装配按以下伪代码构造指标，`MediaMetrics.cell` 保持 `None`，每个 `MediaMetric` 的 `intrinsic` 与 `fallback` 均为 `None`：

```text
MediaMetrics {
  cell: None,
  entries: {
    node.id => MediaMetric {
      kind: node.kind,
      intrinsic: None,
      displayable: false,
      fallback: None,
    } for node in doc_model.media
  }
}
```

layout 对每个媒体节点按以下顺序决定显示文本：若 `MediaMetric.fallback` 存在则使用该降级内容；MVP1 的指标不提供 fallback，因此按类型生成默认文本——公式与 Mermaid 使用原始源码，图片使用替代文本与目标文本；若媒体节点内容缺失或无法生成默认文本，使用固定占位文本。降级内容按普通文本参与当前容器的布局：块级媒体作为普通文本块排布，行内媒体作为行内文本插入当前行内流并随段落断行。降级行保留原媒体节点的 `block_id`、`MediaNode.span` 对应的源码位置、所属块的样式上下文，并产生 `layout.media_fallback` 诊断。

| 媒体类型 | 节点内容 | MVP1 显示文本 | 布局形态 |
| --- | --- | --- | --- |
| `Formula` | 公式源码区间 `source` | 原始公式源码 | 块级或行内普通文本；保留源码位置 |
| `Mermaid` | Mermaid 代码区间 `source` | 原始 Mermaid 源码 | 块级普通文本；保留源码位置 |
| `Image` | 替代文本 `alt` 与目标 `target` | 替代文本加目标文本 | 块级或行内普通文本；不访问图片路径或网络 |

降级文本与其他正文一样参与断行、全角标点避头尾、样式解析与 `SourceIndex` 建立，因此搜索命中、诊断、大纲与源码定位仍可映射到媒体源码区间。媒体节点的失败诊断以文本降级表达，不阻塞所在文档其余内容的解析与布局；MVP1 不产生媒体资源状态，也不进入后续阶段才有的媒体失败事件流。

## 4 View 与协议投影约定

`RenderView` 在 MVP1 不携带媒体描述字段，`DocLayout` 也不生成媒体预留区或媒体行；protocol 的 `LineKind::Media` 与 render 的 `RenderLineKind::Media` 变体保留以稳定类型形状，MVP1 均不产出。server 将 `RenderView` 投影为 protocol `View` 时固定设置 `View.media = []`，所有 `ViewLine.media_id` 保持 `None`；MVP1 的投影不产生 `LineKind::Media` 行。文本降级行以普通 `LineKind::Text` 与带 `SourceSpan` 的 `Span` 进入 View，clients 按普通行栅格化。

protocol 的 `domain::view` 保留 `MediaDescriptor`、`MediaKind`、`MediaState`、`MediaExtent` 与 `MediaFallback` 类型，`ResourceId` 作为 view 媒体标识类型保留在 base 的标识集合中，用于维持长期 wire 形状与后续媒体阶段扩展。MVP1 的 `View.media` 为空数组，因此不填充描述符、不分配 `ResourceId`、不产生 `Pending`/`Ready`/`Failed` 状态；协议目录中不注册 `media.read` 与 `media.*` 事件，也不引入 `Binary`/`Base64` 载荷。

| 字段 / 类型 | MVP1 约定 | 后续媒体阶段 |
| --- | --- | --- |
| `View.media` | 固定为空数组 | 由 View 装配填充 `MediaDescriptor` |
| `ViewLine.media_id` | 所有行为空 | 媒体预留行引用对应媒体描述 |
| `LineKind::Media` | 保留枚举取值，MVP1 不生成 | 用于媒体预留行 |
| `MediaDescriptor` / `MediaExtent` / `MediaFallback` | 类型保留，MVP1 不产出实例 | 描述资源状态、尺寸与降级 |
| `ResourceId` | 类型保留，不分配 | 标识媒体产物 |
| `media.read` / `media.*` 事件 | MVP1 不注册、不发布 | 资源分块读取与就绪/失败通知 |

媒体降级行保留 `MediaNode.span` 的源码映射，server 投影时将其转换为 protocol `SourceSpan`，`SourceIndex` 同步记录媒体行与源码的对应关系。搜索命中与诊断落在媒体源码区间时，`document.view` 通过现有源码定位逻辑选择包含降级文本的视口，无需额外媒体坐标字段。

## 5 clients 展示边界

clients 在 MVP1 只按普通 `ViewLine`、`LineKind::Text` 与 `Span` 处理媒体降级内容，沿用主题 token、修饰字段、显示宽度和 Cell 栅格化。媒体降级文本与普通正文共享样式映射与断行结果，终端颜色、背景或宽度能力只影响普通文本的样式和显示宽度，不触发任何媒体资源生成动作。

MVP1 客户端路径不消费 `MediaDescriptor`，不订阅 `media.ready`/`media.failed`，不调用 `media.read`，也不进入终端图片协议编码。后续媒体阶段接入媒体描述符、资源读取与半块/Kitty/Sixel/ITerm2 等终端能力时，客户端在现有 `View` 消费路径上增加媒体区域替换；当前普通文本路径继续作为无图片能力和媒体失败时的可读降级路径。

## 6 后续阶段扩展边界

后续媒体阶段沿现有类型与调用边界扩展：

- **render**：`MediaMetric.displayable = true` 时，layout 生成 `LayoutMedia` 预留区与 `LineKind::Media` 行；`MediaMetrics` 提供固有尺寸、Cell 尺寸与 fallback；view 生成 `RenderMedia` 并与视口媒体描述符对齐。
- **server View 装配**：将 `MediaId` 与当前文档引用、终端参数和媒体状态关联，映射为 `ResourceId`，填充 `MediaDescriptor` 的 `state`、`reserved`、`actual` 与 `fallback`。
- **server `media` 模块**：在 `server/src/media/` 中实现媒体生成、外部渲染器进程管理、产物缓存、依赖跟踪、`media.read` 分块读取与 `media.ready`/`media.failed` 事件；View 装配在出现 `Pending` 或 `Ready` 描述符时查询该模块。
- **protocol**：启用 `domain::media`、`media.read`、媒体事件与 `Binary`/Base64；`View.media` 与 `ViewLine.media_id` 按媒体状态填充。
- **clients**：消费 `MediaDescriptor` 与媒体事件，按终端图片协议在预留区域替换显示；媒体资源不可用时使用 `MediaFallback` 回到文本路径。

| 后续能力 | 引入模块 | 依赖的 MVP1 边界 |
| --- | --- | --- |
| 媒体预留与缩放 | render layout / view | `MediaNode`、`MediaMetrics`、`SourceIndex` |
| 媒体资源描述与 `ResourceId` | server View 装配 / protocol view | `View.media` 空数组约定、媒体类型 |
| 生成、缓存、读取与事件 | server `media` / protocol `domain::media` | `MediaDescriptor`、`MediaExtent`、`MediaFallback`、`Binary` |
| 终端图片显示与替换 | clients | 普通布局行降级路径、`ViewGeneration` 与媒体描述符 |

## 7 协作与验证

MVP1 的媒体协作接口保持三点：render 通过 `MediaNode` 与 `MediaMetrics` 契约表达媒体节点及布局输入；server View 装配负责构造不可显示的指标并把 `View.media` 固定为空数组；clients 按普通文本行消费媒体降级内容。协议 view 域保留媒体类型形状，`media.md` 记录 MVP1 不启用资源生成的边界，与 [render 阶段设计](render.md)、[protocol 阶段设计](protocol.md) 和 [server media 设计](../../../crates/mdctrl-server/media.md) 保持一致。

| 协作方 | 提供的契约 | MVP1 约束 |
| --- | --- | --- |
| render | `MediaNode`、`MediaMetrics` 输入、普通文本降级行、`SourceIndex` | 不读取文件或网络；不产生媒体资源 |
| server View 装配 | `MediaMetrics` 占位构造、`View.media = []`、`ViewLine.media_id = None` | 不启动媒体线程、缓存或渲染器 |
| protocol | view 域媒体类型与 `ResourceId` 类型形状 | 不注册 `media.read`、不发布 `media.*`、不引入 `Binary` |
| clients | 普通 `View` 行显示与样式映射 | 不消费媒体描述符、不依赖媒体事件、不进入图片协议 |

媒体相关的测试场景、夹具体系、命令与验收对应由 `testing.md` 统一维护；跨模块接口清单由 `interfaces.md` 汇总；长期资源生成、缓存、媒体读取与终端图片能力的完整设计见 server、protocol、render 的长期文档。本文只维护 MVP1 的媒体占位指标、文本降级与扩展边界。
