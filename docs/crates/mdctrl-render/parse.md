# mdctrl-render 解析前端

> 文档状态：已确认 · 最后复核：2026-12-09

> parse 把 Markdown 源码转换成位置句柄 AST，为 doc-model 提供语法结构、源码区间与解析诊断。

## 1 定位

parse 是 render 管线的语法前端。它接收 Markdown 源码与解析选项，输出 `ParseOutput`：`SourceMap`、`NodeKind` AST 与解析诊断。parse 负责块与行内语法、源码位置与语法扩展；frontmatter 解析、媒体识别、大纲、样式与布局由 doc-model 与 layout 完成，链接分类由 server/index 完成。

parse 是纯函数管线的一段。源码与选项确定时，输出确定；文件读取、文档版本、解析缓存、调度与持久化由 server 持有。`comrak` 是唯一 parser 实现，`comrak` 的 AST 与选项留在 parse 内部，doc-model 只接触 render 自己的 `NodeKind`。

```mermaid
flowchart LR
  Source["Markdown 源码"] --> Parse["parse<br/>语法前端"]
  Parse --> Output["ParseOutput<br/>SourceMap / AST / 诊断"]
  Output --> DocModel["doc-model<br/>语义与抽取"]
  DocModel --> Layout["layout"]
  Layout --> View["view"]
  DocModel --> Index["index"]
  DocModel --> Media["media"]
```

parse 的输出足够让 doc-model 完成语义映射，同时保持语法前端轻量。`ParseOutput` 在解析后保持不可变，供 doc-model 构建使用；DocModel 构建完成后释放 AST，缓存保留 `SourceMap` 与诊断。

## 2 位置句柄与源码共享

parse 的 AST 是一棵位置句柄树。源码只保留一份，节点保存结构、源码区间与少量属性；文本、链接目标、代码信息、frontmatter 原文、公式与 HTML 通过区间访问。render 的单一源码原则见 [README](README.md#3-单一源码与位置句柄)：parse 构建 `SourceMap`，doc-model 共享同一份源码句柄，正文由 layout 按需读取，标题、标签、生命周期等语义属性由 doc-model 物化。

```text
ParseOutput {
  source_map: Arc<SourceMap>,
  ast: Ast,
  diagnostics: [ParseDiagnostic],
}

SourceMap {
  source: Arc<str>,
  line_starts: [u32],
}

Ast {
  nodes: Vec<Node>,
  root: NodeId,
}

Node {
  kind: NodeKind,
  span: ByteSpan,
  children: [NodeId],
}

ByteSpan {
  start: u32,
  end: u32,
}
```

`SourceMap` 持有原始源码与行起点，`ByteSpan` 使用原始源码的字节偏移，`NodeId` 是节点数组下标。子节点通过 `NodeId` 引用，节点数组顺序由解析过程决定，节点之间的结构关系由 `children` 表达。

```mermaid
flowchart TB
  Source["Arc&lt;str&gt;<br/>原始源码"] --> SourceMap["SourceMap<br/>行起点 / 区间转换"]
  SourceMap --> Ast["Ast<br/>Vec&lt;Node&gt;"]
  Ast --> Node["Node<br/>kind + ByteSpan + child NodeId"]
  Node --> Content["Text / Link / Code / Frontmatter<br/>通过 ByteSpan 读取"]
```

`ParseOutput` 拥有源码、节点与诊断；`SourceMap` 与 `Ast` 在解析完成后保持不可变。doc-model 构建期间可以共享 `Arc<str>` 与节点数组；构建完成后释放 AST，缓存只保留 `SourceMap` 与诊断。

节点约定：

- 每个节点的 `span` 位于原始源码范围内；
- 子节点的源码顺序与 `children` 顺序一致；
- 根节点为 `Document`；
- 合成节点的 `span` 可以为零宽；
- AST 不包含块 ID、样式 token、显示宽度与布局位置。

## 3 AST 模型

`NodeKind` 是唯一的语法节点集合。块节点描述文档结构，行内节点描述段落内部结构；doc-model 只依赖这套节点，不接触 `comrak` 类型。

### 3.1 节点分类

| 类别 | 节点 |
| --- | --- |
| 文档 | `Document`、`Frontmatter` |
| 块 | `Paragraph`、`Heading`、`BlockQuote`、`List`、`ListItem`、`CodeBlock`、`Table`、`TableRow`、`TableCell`、`ThematicBreak`、`LinkReferenceDefinition`、`FootnoteDefinition`、`Callout`、`MathBlock`、`HtmlBlock` |
| 行内 | `Text`、`SoftBreak`、`HardBreak`、`Emphasis`、`Strong`、`Strikethrough`、`Code`、`Link`、`Image`、`Autolink`、`WikiLink`、`MathInline`、`FootnoteReference`、`HtmlInline` |

### 3.2 块节点

块节点表达文档的顶层与嵌套结构：

- `Document` 持有顶层块序列；
- `Paragraph`、`Heading`、`BlockQuote` 持有行内子节点或块子节点；
- `List` 持有 `ListItem`，记录有序性、起始编号与紧凑列表属性；
- `ListItem` 携带任务列表勾选状态；
- `CodeBlock` 保存 fenced/indented 形式与 info string 区间；
- `Table` 保存对齐方式，`TableRow` 与 `TableCell` 组织表格结构；
- `ThematicBreak` 表达分隔线；
- `LinkReferenceDefinition` 保存引用标签、目标与标题区间；
- `FootnoteDefinition` 保存脚注标签与块子节点；
- `Callout` 保存类型、标题区间与块子节点；
- `MathBlock` 保存公式源码区间；
- `HtmlBlock` 保存原始 HTML 区间。

Mermaid 使用带 `mermaid` info string 的 `CodeBlock`。parse 负责识别代码块与 info string，媒体分类由 doc-model 完成。

### 3.3 行内节点

行内节点表达段落内部结构：

- `Text` 保存源码区间，正文由 layout 通过文本 helper 从 `SourceMap` 读取；标题、大纲等语义文本由 doc-model 物化；
- `SoftBreak` 与 `HardBreak` 表达换行；
- `Emphasis`、`Strong`、`Strikethrough` 持有行内子节点；
- `Code` 保存代码跨度区间；
- `Link` 与 `Image` 保存目标、标题与替代文本区间；
- `Autolink` 保存目标区间；
- `WikiLink` 保存原始目标区间；
- `MathInline` 保存公式源码区间；
- `FootnoteReference` 保存脚注标签区间；
- `HtmlInline` 保存原始 HTML 区间。

链接与图片的目标分为内联目标与引用目标：

```text
LinkTarget {
  Inline { target: ByteSpan, title?: ByteSpan },
  Reference { label: ByteSpan, title?: ByteSpan },
}
```

内联目标直接指向源码中的目标文本；引用目标指向引用标签，由 doc-model 结合 `LinkReferenceDefinition` 解析。parse 保留原始结构，不进行工作区路径解析与链接分类。

### 3.4 容器与子节点

块容器与行内容器通过 `children` 组织子节点。`Document` 的子节点是顶层块；`BlockQuote`、`ListItem`、`FootnoteDefinition`、`Callout` 可以包含嵌套块；`Paragraph`、`Heading`、`TableCell` 主要包含行内节点。

子节点顺序与源码顺序一致。表格按行与单元格展开，列表按列表项展开，脚注定义按定义块展开。parse 不重排节点，也不把块结构压平成行。

### 3.5 源码区间

每个节点的 `span` 覆盖它在源码中的语法范围。容器节点的 span 从起始标记延伸到结束标记，子节点 span 位于容器范围之内。软换行、硬换行等合成节点使用零宽区间，位置落在换行处。

`Text` 节点只保存区间；实体、转义与换行归一化由文本 helper 处理。`Code`、`Link`、`Image`、`Math` 与 `Html` 同样保存区间；链接目标与媒体区间由 doc-model 读取，正文由 layout 读取。

## 4 源码位置与文本规范化

parse 内部统一使用字节区间；protocol 使用行列表示源码位置。两者之间的转换由 `SourceMap` 完成，doc-model 保存 `ByteSpan`，layout 与 view 在输出阶段使用行列。

### 4.1 SourceMap

`SourceMap` 保存原始源码与行起点：

```text
SourceMap {
  source: Arc<str>,
  line_starts: [u32],
}
```

`SourceMap` 提供以下操作：

- 按 `ByteSpan` 切片，返回原始源码片段；
- 字节偏移转 1-based 行号与列号；
- 行列转字节偏移；
- 查询所在行与行范围；
- 在文本规范化改变长度时，提供原始位置映射。

行起点通过 binary search 查找，避免每次转换扫描全文。`SourceMap` 与 `Ast` 共享同一份源码，缓存命中时不需要复制文本。

### 4.2 行列单位

`SourcePosition` 的行号、列号与区间端点语义由 protocol [base.md](../mdctrl-protocol/base.md#5-时间范围与大小) 定义，render 不在内部另立坐标单位。对 render 而言，CJK 字符与全角标点在源码列中各计 1 列；终端显示宽度由 layout 单独计算。

源码列与显示列不同。源码列服务于诊断、跳转、编辑与链接定位；显示列服务于终端 Cell 布局。两者在 view 中分别表达，避免把 CJK 的显示宽度混入源码坐标。

CRLF 按一个换行处理，LF 按一个换行处理；BOM 在源码开头保留原始字节，行列转换时作为文件头处理；Tab 在源码列中计 1 列，显示时由 layout 展开。空行、超长行与零宽区间沿用同一套转换规则。

### 4.3 文本规范化 helper

parse 提供无状态文本 helper，doc-model 在抽取标题与大纲时调用，layout 在渲染正文时调用。helper 负责把源码区间转换成可渲染文本，并保留必要的源码映射。

| 内容 | 处理 |
| --- | --- |
| 普通文本 | 解码实体、反斜杠转义，归一化换行 |
| 代码跨度 | 折叠换行、处理首尾空格与连续空格 |
| 链接目标与标题 | 解码转义与实体 |
| 代码 info string | 解码转义，保留语言标识 |
| frontmatter | 保留原文，由 doc-model 解析 YAML/TOML |
| 数学公式 | 保留原文，作为媒体源码 |
| HTML | 保留原文；doc-model 选择展示模式，layout 生成对应文本 |

文本 helper 返回物化文本；当归一化改变长度时，同时提供源码位置映射，供搜索高亮、诊断与编辑定位使用。正文由 layout 按需物化；标题、大纲、锚点等语义文本由 doc-model 在抽取时物化。

### 4.4 特殊输入

parse 接收合法的 UTF-8 源码。非 UTF-8 内容由 server 在读取阶段拒绝并生成文档读取诊断。CRLF、BOM、Tab、空行、超长行与零宽区间在 `SourceMap` 中保持原始字节，转换时按统一规则处理。

源码位置始终指向原始文件。文本 helper 的归一化结果只影响渲染文本，不改变 `ByteSpan` 与 `SourceMap` 的原始坐标。

## 5 语法与扩展

parse 覆盖 CommonMark、GFM 与项目扩展。所有语法都归一化为 `NodeKind`，doc-model 不需要区分原始 parser 的节点类型。

### 5.1 CommonMark 与 GFM

| 语法 | 输出 |
| --- | --- |
| 段落、标题、引用 | `Paragraph`、`Heading`、`BlockQuote` |
| 有序列表、无序列表、任务列表 | `List`、`ListItem` |
| 缩进代码、围栏代码 | `CodeBlock` |
| 表格 | `Table`、`TableRow`、`TableCell` |
| 分隔线 | `ThematicBreak` |
| 强调、加粗、删除线 | `Emphasis`、`Strong`、`Strikethrough` |
| 行内代码 | `Code` |
| 链接、图片、自动链接 | `Link`、`Image`、`Autolink` |
| 脚注定义与引用 | `FootnoteDefinition`、`FootnoteReference` |
| HTML 块与行内 HTML | `HtmlBlock`、`HtmlInline` |

### 5.2 项目扩展

| 语法 | 输出 |
| --- | --- |
| frontmatter | `Frontmatter`，保存原文与格式 |
| callout | `Callout`，保存类型、标题与子节点 |
| 数学公式 | `MathInline`、`MathBlock`，保存公式源码 |
| Mermaid | 带 `mermaid` info string 的 `CodeBlock` |
| wiki 链接 | `WikiLink`，保存原始目标 |
| 图片 | `Image`，保存目标、替代文本与标题 |

未支持语法降级为文本节点与解析诊断。parse 保持文档其余部分可用，不因局部语法失败中断整篇解析。

### 5.3 引用定义与脚注

链接引用定义与脚注定义是全局结构。parse 在 AST 中保留 `LinkReferenceDefinition` 与 `FootnoteDefinition`，doc-model 读取定义并解析引用。

- `LinkReferenceDefinition` 保存标签、目标与标题区间；同名定义按首次出现生效，后续定义产生诊断。
- `Link` 与 `Image` 的 `LinkTarget::Reference` 保存引用标签，doc-model 通过定义表解析目标。
- `FootnoteDefinition` 保存脚注标签与块子节点；`FootnoteReference` 保存引用标签，doc-model 负责编号与渲染顺序。
- 缺失引用产生解析诊断，doc-model 保留原始标签并生成降级显示。

parse 不渲染引用定义，也不把定义表压进行内节点；定义与引用在 doc-model 中汇合。

### 5.4 HTML 与原始内容

`HtmlBlock` 与 `HtmlInline` 保存原始 HTML 区间。parse 不执行脚本，不加载外部资源，也不把 HTML 转换成文本。展示策略由 doc-model 与 layout 决定：可以按原文显示、转义显示或作为诊断内容处理。

HTML 与普通文本、代码、公式在 AST 中保持区分。源码区间与文本 helper 保留原始内容；doc-model 选择展示模式，layout 在不重新解析的情况下生成对应文本。

### 5.5 comrak 适配

parse 只实现一个 parser：`comrak`。适配层在 parse 内部完成，`comrak` 的 AST 与选项不进入 doc-model。

```mermaid
flowchart LR
  Source["Markdown 源码"] --> Comrak["comrak<br/>语法解析"]
  Comrak --> Adapter["适配层<br/>NodeKind / ByteSpan"]
  Adapter --> Ast["位置句柄 AST"]
  Adapter --> Diagnostics["解析诊断"]
```

适配规则：

- `comrak` 默认 features 关闭，按项目语法启用扩展；
- `comrak` 的 sourcepos 转换为 `ByteSpan`；
- `comrak` 的块与行内节点映射为 `NodeKind`；
- 未覆盖的语法转为文本节点与诊断；
- 解析完成后释放 `comrak` AST，只保留 `ParseOutput`。

`comrak` 无法满足项目语法或稳定性要求时，由 render owner 提出替换 parser 适配层；`NodeKind`、`SourceMap`、`ParseOutput` 与 doc-model 保持不变。

## 6 与 doc-model、index、server 的分工

parse 只产出语法结构与源码位置。doc-model 把 AST 转换成 `DocModel`，完成 frontmatter 解析、标题与大纲、链接目标提取、媒体识别与样式角色分配；链接分类由 server/index 完成，正文文本由 layout 按需物化。

```mermaid
flowchart LR
  ParseOutput["ParseOutput"] --> DocModel["DocModel"]
  DocModel --> Layout["layout"]
  DocModel --> Index["index"]
  DocModel --> Media["media"]
  Server["server"] --> Cache["调度器 / 缓存"]
  Cache --> SourceMap["SourceMap + 诊断"]
  Cache --> DocModel
```

| 内容 | parse | doc-model | index | layout | server |
| --- | --- | --- | --- | --- | --- |
| 块与行内语法 | 生成 `NodeKind` | 转换为布局模型 | — | — | — |
| 源码位置 | `ByteSpan` 与 `SourceMap` | 保存 `ByteSpan`；共享 `SourceMap` | 使用提取结果 | 映射布局位置；view 输出 `SourceSpan` | — |
| frontmatter | 保存原文与格式 | 解析为元数据 | 使用元数据 | — | — |
| 标题、大纲、锚点 | 提供 Heading 节点 | 生成大纲与锚点 | 使用链接图 | 使用布局 | — |
| 链接 | 保存目标与定义 | 提取链接值 | 构建链接图 | 渲染链接 | 分类与解析 |
| 图片与媒体 | 识别语法节点 | 生成媒体节点 | — | 预留占位 | media 生成资源 |
| 解析缓存与调度 | — | — | 共享 `DocModel` | 复用 `DocModel` | `ParseScheduler` 与缓存 |
| 协议载荷 | — | — | — | — | 投影 View 与诊断 |

index 与 layout 使用 doc-model 的产物，不重复解析 Markdown。server 持有调度器、`SourceMap`/诊断缓存与 `DocModel` 缓存；AST 在 DocModel 构建后释放。client 只通过 protocol 接收 View。

## 7 解析契约与调度边界

parse 整篇执行：一次调用处理整篇 Markdown，不按 View 请求或按键重新解析。输入为源码与解析选项，输出为不可变 `ParseOutput`。

- 打开文档、保存/写入、外部保存、配置或 parser 版本变化时，server 决定何时重新解析。
- 宽度、视口、主题变化只触发 layout，不进入 parse。
- parse 不持有缓存、不调度线程；解析结果由 server 调度与缓存。
- 同一文档只保留一个 pending 版本；后到版本覆盖先前版本。内容指纹相同不触发解析。
- 解析结果携带文档版本；server 完成时与当前版本比较，过期结果丢弃。
- 解析失败保留上一份可用结果与诊断；内容问题走诊断，fatal `ParseError` 走错误。
- 首版整篇解析；按块局部解析作为后续优化，保留全文解析回退路径。

调度状态机、消抖窗口、缓存键、并发限制与视图就绪事件由 server 文档定义。

## 8 诊断与限制

```text
ParseDiagnostic {
  code,
  severity,   // error | warning | info
  message,
  span?,
}
```

诊断覆盖未支持语法、非法 frontmatter、引用缺失、重复定义、节点或深度超限与未知扩展。解析错误以诊断返回，AST 继续生成可用节点；整篇文档不因局部语法错误中断。

| 类别 | 典型情况 | 处理 |
| --- | --- | --- |
| 语法诊断 | 未支持语法、非法 callout、非法公式 | 文本降级与诊断 |
| 引用诊断 | 缺失引用、重复定义、非法脚注 | 保留原始标签，doc-model 降级显示 |
| 输入诊断 | 超长行、超深嵌套、节点超限 | 诊断或 fatal `ParseError` |
| frontmatter 诊断 | 非法格式、缺失结束标记 | 保留原文，doc-model 解析失败 |

fatal `ParseError` 覆盖输入超过大小限制、节点或深度超限与 parser 内部失败。解析限制包括最大字节数、最大节点数与最大嵌套深度；具体阈值由 server 配置公布，render 定义类别并携带位置。

HTML 的展示模式由 doc-model 选择，layout 生成对应文本；parse 保留原文与源码区间，不执行脚本，不加载外部资源。诊断与版本绑定，过期的解析诊断不覆盖新版本状态。
