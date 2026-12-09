# mdctrl-render 布局

> 文档状态：已确认 · 最后复核：2026-12-09

> layout 把宽度无关的 DocModel 转换成按终端宽度排布好的 DocLayout，为 view 提供可切片的布局行。

## 1 定位

layout 是 render 管线中引入终端宽度的阶段。输入 `DocModel`、共享的 `Arc<SourceMap>`、布局宽度与 `MediaMetrics`，输出 `DocLayout`。`MediaMetrics` 由 server/media 提供，包含图片固有像素尺寸与媒体类型；缺失时 layout 使用固定占位。layout 负责断行、缩进、块间距、表格列宽、代码换行、媒体占位与源码位置映射。

layout 是纯函数阶段，不持有文档版本、协议字段与终端颜色。宽度确定时，同一 `DocModel` 产生同一 `DocLayout`；宽度变化产生新的布局。view 从 `DocLayout` 中取当前视口，client 把 view 栅格化为终端 Cell。

```mermaid
flowchart LR
  DocModel["DocModel<br/>ByteSpan + 属性"] --> Layout["layout<br/>宽度 / 断行 / 块布局"]
  SourceMap["Arc&lt;SourceMap&gt;"] --> Layout
  Layout --> DocLayout["DocLayout<br/>lines / media / diagnostics / source index"]
  DocLayout --> View["view(viewport)"]
  View --> RenderView["RenderView<br/>当前视口"]
```

layout 响应终端宽度，不截断正文内容。文本、代码与长片段通过换行或硬断保留；表格在窄宽度下转为堆叠布局；媒体按宽度缩放或在无法显示时回退到替代文本与源码。装饰、边框与内边距在窄宽度下先压缩或省略。

## 2 DocLayout 结构

### 2.1 DocLayout

```text
DocLayout {
  width,
  lines: [LayoutLine],
  total_lines,
  media: [LayoutMedia],
  diagnostics: [LayoutDiagnostic],
  source_index: SourceIndex,
}
```

| 字段 | 内容 |
| --- | --- |
| `width` | 本次布局使用的终端宽度 |
| `lines` | 按宽度排布后的全部布局行 |
| `total_lines` | 布局总行数，供滚动条与视口计算 |
| `media` | 媒体占位、行列与源码位置 |
| `diagnostics` | 布局调整与物理限制诊断 |
| `source_index` | 源码位置与布局行的双向映射 |

`DocLayout` 按宽度缓存，view 不重新生成布局。滚动、翻页与视口高度变化只切片 `lines`；宽度变化重新生成 `DocLayout`。

### 2.2 LayoutLine 与 LayoutSpan

```text
LayoutLine {
  block_id: BlockId,
  kind: LineKind,
  display_width,
  source_span?,
  spans: [LayoutSpan],
  media?: MediaId,
}

LineKind {
  Text,
  Code,
  TableRow,
  Rule,
  Media,
  Blank,
}

LayoutSpan {
  text: String,
  display_width,
  style: ResolvedStyle,
  link?: LinkId,
  source_span?,
}
```

`LayoutLine` 表示一行终端布局结果：

- `block_id` 来自 doc-model，同一块的续行共享该 ID；
- `kind` 区分正文、代码、表格行、分隔线、媒体与空行；
- `display_width` 是终端列宽；
- `source_span` 指向该行覆盖的 Markdown 源码区间；
- `spans` 是按样式与链接切分后的行内片段；
- `media` 指向该行的媒体占位。

`LayoutSpan` 保存渲染文本、显示宽度、样式、链接与源码位置。`text` 是 layout 物化后的渲染文本，view 复制到 `RenderSpan.text`，server 再投影为 `View.Span.text`。`display_width` 由 layout 按 Unicode 显示宽度计算，client 按该值布置 Cell。

### 2.3 LayoutMedia

```text
LayoutMedia {
  media_id: MediaId,
  columns,
  rows,
  source_span,
}
```

`LayoutMedia` 表达媒体预留区域。`columns` 与 `rows` 是终端 Cell 尺寸；`media_id` 与 doc-model 的媒体节点对应；`source_span` 指向公式、Mermaid 或图片的源码区间。媒体资源就绪后，view 输出媒体描述，client 调用 `media.read` 后在预留区域内替换内容，不重新布局。

### 2.4 SourceIndex

```text
SourceIndex {
  line_starts: [SourcePosition],
  line_spans: [SourceSpan],
  span_lines: [LineRange],
}

LineRange {
  start,
  end,
}
```

`SourceIndex` 保存源码位置到布局行的映射，提供：

- `line_for_source(position) -> line`：返回包含源码位置的布局行；
- `source_range_for_line(line) -> SourceSpan`：返回布局行覆盖的源码范围；
- `lines_for_source(span) -> LineRange`：返回源码区间覆盖的布局行范围。

`SourceIndex` 由 layout 在断行时同步构建，续行、硬断、缩进与表格堆叠都写入对应源码位置。view 与 server 使用同一索引完成搜索定位、诊断、跳转与编辑定位。

## 3 响应式布局

### 3.1 可渲染宽度

layout 以终端宽度为输入。所有布局行在可渲染宽度内完成排布，`display_width` 不超过 `width`。可渲染宽度小于单个字素簇显示宽度时，layout 进入物理限制处理。

宽度变化触发布局重建，视口高度变化只切片 `DocLayout.lines`。同一宽度下，主题、媒体资源与视口位置不改变布局。

### 3.2 内容保留与结构变换

layout 优先保留正文内容，装饰与间距在窄宽度下先压缩或省略：

| 内容 | 布局行为 |
| --- | --- |
| 段落、标题 | 按宽度断行 |
| 长 URL、长单词、长标识符 | 字素簇边界硬断 |
| 列表、引用、callout | 压缩标记宽度与缩进 |
| 代码块 | 超宽行软换行，续行保持代码缩进 |
| 表格 | 列宽压缩、单元格换行，必要时转堆叠/键值布局 |
| 媒体 | 按宽度缩放，无法显示时回退替代文本或源码 |
| 分隔线、边框 | 收缩或省略装饰 |

正文、代码、表格单元格与媒体替代文本不截断。长片段通过硬断保留全部字符；表格通过堆叠布局保留全部列；媒体通过缩放或回退保留信息。

### 3.3 极窄终端

宽度小于单个字素簇显示宽度时，终端无法在不替换内容的情况下显示该字素。layout 在这种宽度下：

- 优先压缩装饰、缩进与前缀；
- 将内容硬断到可用列；
- 无法容纳的单字素使用占位；
- 产生 `layout.physical_limit` 诊断。

物理限制诊断携带源码位置与可用宽度。layout 不做静默截断；占位与诊断共同说明内容无法完整显示。

## 4 行构建与断行

### 4.1 字素簇与显示宽度

layout 以字素簇为单位处理文本，使用 Unicode 显示宽度计算列宽。CJK 字符、全角标点、组合字符、emoji 与零宽连接符序列按终端显示宽度展开；零宽字符并入前一字素簇；Tab 按固定 tab stop 展开；不可打印控制字符替换为可见占位并记录诊断。

源码列与显示列分开；源码列单位以 [parse.md](parse.md#42-行列单位) 与 protocol base 的定义为准，显示列使用终端 Cell 宽度。CJK 字符与全角标点在两种列中的宽度不同，layout 只负责显示列。

### 4.2 断行、硬断与续行

断行机会包括：

- 空白；
- CJK 字符之间；
- 标点前后的合法断点；
- 列表、引用与表格单元格的边界。

全角收尾标点不离行首，起始标点不离行尾。连续标点整体移动，不拆分字素簇。长 URL、长单词与长标识符在字素簇边界硬断，硬断位置写入 `SourceIndex` 并产生 `layout.hard_break` 诊断。

代码块与表格单元格的续行保持对应缩进。续行共享原 `block_id`，`source_span` 指向原源码区间的一段。空行生成 `LineKind::Blank`，`display_width` 为零，view 投影为空文本行。

## 5 块布局

### 5.1 段落与标题

段落按行内片段断行，首行与续行共享 `block_id`。标题按层级使用标题样式，块前后保留间距。空标题、只有空白的段落与超长标题继续生成布局行，不中断文档。

块间距以空行表达，连续空行合并为单个空行。段首与段尾不附加多余空行。

### 5.2 列表

列表项包含标记、缩进与内容：

- 标记宽度参与首行缩进；
- 续行与内容起点对齐，形成悬挂缩进；
- 有序列表编号宽度按当前层最大编号计算；
- 嵌套列表逐层增加缩进；
- 任务列表在标记后附加勾选状态。

列表项内部的段落、代码块与子列表继续递归布局，列表项与子块的 `BlockId` 保持各自身份。窄宽度下优先压缩缩进与标记宽度，内容继续换行。

### 5.3 引用与 callout

引用块使用前缀与缩进，内部段落、列表、代码块与嵌套引用继续递归布局。callout 使用类型、标题与缩进，标题独占一行，正文按内部块布局。

窄宽度下引用前缀与 callout 缩进先压缩；标题与正文保持在可渲染宽度内。

### 5.4 代码块

代码块保留原始空白、缩进与换行，使用代码样式输出。超宽代码行在字素簇边界软换行，续行附加代码块缩进。不可断代码 token 硬断并产生诊断。

代码块不进行语法高亮。`ResolvedStyle.token` 使用代码 token，client 主题负责颜色与修饰。Tab 在代码块内展开，控制字符替换为占位。

### 5.5 表格

表格布局分为列宽计算与行输出：

1. 计算每列最小宽度，取表头与单元格中最长的不可断片段；
2. 按终端宽度分配剩余空间，优先满足最小宽度；
3. 单元格内容按列宽换行，行高取该行最高单元格；
4. 对齐方式按表头定义；
5. 最小宽度总和超过可用宽度时，转为堆叠/键值布局。

堆叠布局把每一行转为一组字段与值：列标题作为字段名，单元格内容换行显示。表格行、单元格与列标题保留 `BlockId`、源码位置与表头样式。布局诊断记录 `layout.table_stacked`。

表格不横向滚动。宽表格通过列宽压缩、单元格换行与堆叠布局保持内容完整。

### 5.6 媒体

媒体块与行内媒体由 doc-model 的 `MediaNode` 生成 `LayoutMedia`。layout 按媒体类型与可用宽度预留行列：

- 公式与 Mermaid 使用固定预留高度，按宽度缩放；
- 图片按可用宽度与 `MediaMetrics` 提供的原始比例预留；
- 资源无法缩放或终端不支持媒体时，使用 view/media 提供的 `MediaFallback`；
- 回退内容按普通文本换行，仍保留原始源码位置。

媒体区域与 `BlockId`、`MediaId`、源码位置绑定。资源就绪后，client 调用 `media.read` 并在预留区域内替换内容，不重新布局。

### 5.7 分隔线、脚注与 HTML

分隔线生成一行横向字符，宽度取当前布局宽度。脚注定义在主文档后生成脚注区，按引用编号排序，脚注编号与引用顺序一致。

HTML 块与行内 HTML 按原始文本布局，使用代码或次要样式展示。layout 不执行脚本，不加载外部资源。

## 6 样式与链接

```text
ResolvedStyle {
  token,
  emphasis,
  strong,
  strikethrough,
  code,
}
```

layout 结合块上下文与 `DocModel` 的 `TextStyle` 生成 `ResolvedStyle`。标题层级、引用、列表标记、代码、链接与表格表头分别映射到对应样式。

view 把 `ResolvedStyle` 投影为 `RenderStyle`；server 再投影为 protocol `View` 的 `style_token` 与修饰字段（见 [view.md](../mdctrl-protocol/domain/view.md#4-样式-token-与主题)）。layout 保持标志组合，不把组合样式压成单一颜色或单一 token。

`LayoutSpan.link` 保留 `LinkId`。layout 只负责链接文本的断行与源码位置，链接目标分类、`DocumentLink` 与 `ViewLink` 由 server/index 完成。

## 7 源码位置与搜索定位

`LayoutLine.source_span` 与 `LayoutSpan.source_span` 覆盖源码区间。续行、硬断、缩进与表格堆叠后的布局行都写入 `SourceIndex`：

- 搜索命中提供源码位置，layout 返回包含命中的布局行；
- server 根据布局行计算 `document.view` 的视口起点；
- 诊断位置、跳转目标与编辑定位使用同一索引；
- 窄终端折行不破坏源码位置映射。

搜索命中可能覆盖多个布局行；`lines_for_source` 返回连续行区间，server 选择视口起点并保证命中行在视口内。

## 8 媒体占位与替换

### 8.1 占位与缩放

`LayoutMedia` 在布局阶段确定行列。公式、Mermaid 与图片使用不同预留策略，媒体资源未就绪时使用占位。资源按可用宽度缩放；原始比例与预留区域不一致时按预留区域缩放或裁剪。

媒体无法生成、终端不支持媒体或资源过大时，layout 使用 view/media 提供的 `MediaFallback`。回退内容按普通文本换行，并保留媒体源码位置。

### 8.2 就绪替换与诊断

媒体资源就绪后，client 调用 `media.read` 获取资源，并按 `MediaId`/`ResourceId` 在预留区域替换内容，不重新执行 layout。资源替换不改变行数、块位置与源码索引。

布局诊断覆盖：

- `layout.media_scaled`：媒体按宽度缩放；
- `layout.media_clipped`：媒体按预留区域裁剪；
- `layout.media_fallback`：媒体回退到替代文本或源码；
- `layout.media_unsupported`：终端或资源不支持媒体显示。

## 9 诊断与限制

```text
LayoutDiagnostic {
  code,
  severity,
  message,
  span?,
  related?,
}
```

layout 诊断与 `DocModel` 诊断在 view 中合并。诊断覆盖：

- 长片段硬断；
- 代码行换行；
- 表格列宽压缩与堆叠布局；
- 媒体缩放、裁剪与回退；
- 装饰压缩与省略；
- 不可打印字符替换；
- 物理限制。

诊断保留源码位置，client 按位置展示。诊断只说明布局调整，不表示正文内容丢失。

物理限制由 `layout.physical_limit` 表达，触发条件为可渲染宽度小于单个字素簇显示宽度。layout 使用占位与诊断呈现，不静默截断。

## 10 缓存与调度

`DocLayout` 缓存键为：

```text
DocLayoutKey {
  doc_model_key,     // 文档版本 + parser 版本 + 解析选项版本
  width,
}
```

`DocLayout` 按宽度缓存：

- 滚动、翻页与视口高度变化只切片 `lines`；
- 主题变化不触发布局；
- 媒体就绪只替换预留区域；
- 宽度变化重新生成 `DocLayout`；
- `DocModel` 版本或解析选项变化使布局缓存失效。

server 持有 `DocLayout` 缓存，render 保持纯函数。首版按整篇文档生成 `DocLayout`；按块懒布局作为后续优化，并保留全量布局作为回退路径。

## 11 与 view 的分工

view 从 `DocLayout.lines` 取 `viewport.start_line` 与高度对应的行：

```text
lines = doc_layout.lines[viewport.start_line .. viewport.start_line + viewport.height]
```

view 补充 `document`、`version`、`viewport`，把 `LayoutLine` 投影为 `RenderLine`，把 `LayoutSpan` 投影为 `RenderSpan`，把 `LayoutMedia` 投影为 `RenderMedia`，合并 `DocModel` 与 `LayoutDiagnostic` 后输出 `RenderView`。server 再把 `RenderView` 投影为 protocol `View`。

view 不重新断行，不改变表格结构，不缩放媒体，不调整缩进。宽度变化由 layout 重新生成 `DocLayout`；view 只消费布局结果。client 负责把 server 输出的 `View` 文本、样式、媒体与布局位置栅格化为终端 Cell。
