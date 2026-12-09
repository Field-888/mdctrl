# mdctrl-render 视图

> 文档状态：已确认 · 最后复核：2026-12-09

> view 把 DocLayout 的完整布局行投影为当前视口的 RenderView，供 server 投影为 protocol View。

## 1 定位

view 是 render 管线的最后阶段。输入 `DocModel`、`DocLayout`、文档身份与视口，输出 `RenderView`。view 只做视口切片与行、片段、媒体、诊断的投影；断行、缩进、表格列宽、代码换行与媒体缩放由 layout 完成。

view 是纯函数阶段，不持有缓存，不读取文件，不调用 media 或 index。view 原样消费 `DocLayout` 的行模型，不重新断行，不改变表格结构，不缩放媒体，不处理终端颜色。

```mermaid
flowchart LR
  DocModel["DocModel"] --> View["view"]
  DocLayout["DocLayout"] --> View
  Viewport["document / version / viewport"] --> View
  View --> RenderView["RenderView"]
  RenderView --> Server["server 投影"]
  Server --> ProtocolView["protocol View"]
```

`RenderView` 是 render 内部结构。server 在投影阶段补充协议字段、媒体资源、最终链接分类与样式 token；client 只消费最终 `View`。

## 2 ViewInput 与 RenderView

### 2.1 ViewInput

```text
ViewInput {
  document: DocumentPath,
  version: DocumentVersion,
  viewport: Viewport,
  doc_model: &DocModel,
  layout: &DocLayout,
}
```

`ViewInput` 同时携带 `DocModel` 与 `DocLayout`：

- `DocLayout` 提供当前宽度下的布局行、媒体占位与源码索引；
- `DocModel` 提供媒体类型、替代文本、链接与锚点等语义；
- `document`、`version` 与 `viewport` 来自 server；
- `viewport.width` 与 `DocLayout.width` 一致时进入投影。

`document` 与 `version` 用于标识当前视图归属。`viewport` 表达当前视口的起始布局行、高度与宽度。`DocLayout` 由 layout 按宽度生成，view 只在它的行数组上切片。

### 2.2 RenderView

```text
RenderView {
  document,
  version,
  viewport,
  total_lines,
  lines: [RenderLine],
  media: [RenderMedia],
  diagnostics: [RenderDiagnostic],
}
```

| 字段 | 内容 |
| --- | --- |
| `document` | 当前文档路径 |
| `version` | 当前文档版本 |
| `viewport` | 本次投影使用的视口；由 server 定位后传入 |
| `total_lines` | `DocLayout` 的总行数 |
| `lines` | 当前视口的布局行 |
| `media` | 当前视口内的媒体描述 |
| `diagnostics` | 当前视口相关的诊断 |

`RenderView` 只包含当前视口内容。`total_lines` 来自 `DocLayout`，`viewport` 保持 `ViewInput.viewport`；server 负责把客户端请求定位为实际视口。媒体与诊断按视口收集，避免把整篇文档的附加信息放入每次响应。

## 3 视口切片

`Viewport` 使用 protocol base 的 `{start_line, height, width}`，字段含义以 [base.md](../mdctrl-protocol/base.md#5-时间范围与大小) 与 [protocol view.md](../mdctrl-protocol/domain/view.md#1-定位) 为准；render 不在内部重新定义坐标单位。view 只使用 `start_line` 与 `height` 切片，`width` 必须与 `DocLayout.width` 一致。

view 的切片范围：

```text
start_line .. min(start_line + height, total_lines)
```

切片规则：

- `start_line` 超出 `total_lines` 时，`lines` 返回空列表，`total_lines` 保持不变；
- `height` 为 0 时，`lines` 返回空列表；
- `height` 超过剩余行数时，切片到文档末尾；
- view 只读取 `DocLayout.lines`，不生成额外行，不调整块高度；
- `viewport` 保持 `ViewInput.viewport`，`total_lines` 来自 `DocLayout`。

RenderView 不表达水平偏移；布局行由 layout 按宽度生成，view 只做垂直切片。`viewport.width` 与 `DocLayout.width` 不一致时，view 返回 `ViewError::WidthMismatch`。不同宽度对应不同 `DocLayout`，由 server 重新布局后再次调用 view。

滚动与翻页只改变 `start_line`。主题变化由 client 处理，媒体就绪只更新媒体描述，两者都不触发布局或 view 切片。

## 4 行与片段投影

### 4.1 RenderLine

```text
RenderLine {
  block_id,
  kind,
  display_width,
  source_span?,
  media_id?,
  spans: [RenderSpan],
}
```

`LayoutLine` 投影为 `RenderLine`：

- `block_id` 原样保留，同一块的续行共享该 ID；
- `kind` 继承 `LayoutLine.kind`；
- `LineKind::Blank` 投影为空文本行，`kind` 使用 `Text`，`spans` 为空；
- `display_width` 原样复制；
- `source_span` 原样复制；
- `media_id` 原样复制；
- `spans` 按 `LayoutLine.spans` 顺序投影。

`RenderLine` 保留布局行的终端列宽与源码位置。view 不在行一级重新排列片段，也不合并相邻行。

### 4.2 RenderSpan

```text
RenderSpan {
  text,
  display_width,
  style: RenderStyle,
  link?: LinkId,
  anchor?,
  source_span?,
}
```

`LayoutSpan` 投影为 `RenderSpan`：

- `text` 原样复制，view 不改写文本；
- `display_width` 原样复制，view 不重新计算宽度；
- `style` 由 `ResolvedStyle` 投影为 `RenderStyle`；
- `link` 保留 `LinkId`，链接目标分类由 server/index 完成；
- `anchor` 来自标题块的锚点映射；
- `source_span` 原样复制，用于搜索、诊断与跳转。

`RenderSpan` 的文本与布局行的源码位置共同构成可定位的渲染片段。片段顺序与布局行一致，view 不插入额外片段。

## 5 样式、链接与锚点

```text
RenderStyle {
  token,
  emphasis,
  strong,
  strikethrough,
  code,
}
```

layout 输出的 `ResolvedStyle` 在 view 中保持为 `RenderStyle`。view 保留强调、加粗、删除线、代码与基础 token 的组合，不把组合样式压成单一颜色或单一 token。

protocol 的 [view.md](../mdctrl-protocol/domain/view.md#4-样式-token-与主题) 采用“基础 `style_token` + `emphasis` / `strong` / `strikethrough` / `code` 修饰字段”；server 投影时保留 render 的组合样式，client 先应用 token 再应用修饰。view 只保留 render 的样式信息，不负责协议字段展开。

`RenderSpan.link` 保存 `LinkId`。view 不判断链接目标是文档、资源、外部 URL 还是未解析状态；server/index 使用 `DocModel.links` 完成分类并生成 `ViewLink`。

标题锚点由 `DocModel.outline` 提供。view 建立 `block_id → anchor` 映射，把锚点写入标题行的 `RenderSpan.anchor`。正文内部锚点由 `SourceSpan` 与片段锚点表达。

## 6 媒体描述符

```text
RenderMedia {
  media_id,
  kind,
  reserved,
  source_span?,
  alt?,
  fallback?,
}
```

view 从当前视口的 `LayoutLine.media_id` 收集可见媒体，结合 `LayoutMedia` 与 `DocModel.media` 生成 `RenderMedia`：

- `media_id` 来自 layout；
- `kind` 来自 `DocModel` 的媒体节点；
- `reserved` 来自 `LayoutMedia.columns` 与 `rows`；
- `source_span` 来自媒体节点或布局行；
- `alt` 来自 `DocModel` 的媒体节点，view 通过 `SourceMap` 读取对应区间并物化为文本；
- `fallback` 由 server/media 根据媒体状态与 kind 注入，view 只复制。

`DocLayout` 中的媒体占位可能多于当前视口可见媒体；view 只返回 `lines` 引用到的媒体，按首次出现顺序去重。媒体描述不改变行数、块位置与源码索引。

server 在投影时把 `media_id` 映射为 `ResourceId`，补充 `state`、实际尺寸与媒体状态。媒体就绪后，client 调用 `media.read` 并在预留区域替换内容，view 的切片结果保持不变。

## 7 诊断

```text
RenderDiagnostic {
  severity,
  code,
  message,
  source_span?,
  related?,
}
```

view 合并两类诊断：

- `DocModel` 的 parse 与抽取诊断，使用 `SourceMap` 把 `ByteSpan` 转为 `SourceSpan`；
- `DocLayout` 的布局诊断，已经携带 `SourceSpan`。

诊断过滤规则：

- 带源码位置的诊断进入其布局行落在当前视口内的结果；
- 没有源码位置的文档级诊断在当前视口包含文档起始行时返回；
- workspace 级 health findings 由 health 域提供，不进入 `RenderView`。

view 只合并与定位诊断，不改变诊断严重度与消息。server 把 `RenderDiagnostic` 投影为 protocol `ViewDiagnostic`，client 按源码位置展示。

## 8 与 protocol View 的映射

`RenderView` 到 protocol `View` 的字段映射以 [protocol view.md](../mdctrl-protocol/domain/view.md#2-view-结构) 为准。render 侧只需保证：

- `RenderLine` 保留 `block_id`、`display_width`、`source_span`、`media_id` 与片段顺序；
- `RenderSpan` 的 `text`、`display_width`、`source_span`、`anchor` 与 `LinkId` 不被改写；
- `RenderStyle` 保留 token 与修饰标志，由 server 展开为 `style_token` 与修饰字段；
- `RenderMedia` 保留 `media_id`、`kind`、`reserved`、`source_span`、`alt` 与 `fallback`；
- `RenderDiagnostic` 保留严重度、code、message 与源码位置。

server 将 `document`、`version`、`viewport` 原样复制到 protocol View，并完成 `BlockId` 字符串化、`MediaId` → `ResourceId`、`LinkId` → `ViewLink` 与诊断合并。

## 9 缓存与错误

view 是低成本投影，按请求生成即可。server 可以按 `DocLayout` 与视口缓存 `RenderView`；缓存不属于 view 阶段。

view 的错误：

```text
ViewError {
  WidthMismatch,
  InvalidViewport,
}
```

`WidthMismatch` 在 `viewport.width` 与 `DocLayout.width` 不一致时返回，由 server 重新布局。`InvalidViewport` 在视口参数非法时返回；对于越界 `start_line` 与零高度，view 返回空行列表，不视为错误。

view 不处理文档读取、解析、布局与媒体生成错误。这些错误已经进入 `DocModel` 或 `DocLayout` 诊断，或由 server 在投影阶段处理。
