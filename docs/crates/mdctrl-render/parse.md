# mdctrl-render 解析前端

> 文档状态：草案 · 最后复核：2026-12-09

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

parse 的输出足够让 doc-model 完成语义映射，同时保持语法前端轻量。`ParseOutput` 在解析后保持不可变，可以被 doc-model 与缓存共享。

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

`ParseOutput` 拥有源码、节点与诊断；`SourceMap` 与 `Ast` 在解析完成后保持不可变。缓存可以共享 `Arc<str>` 与节点数组，避免复制整篇文档。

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

`Text` 节点只保存区间；实体、转义与换行归一化由文本 helper 处理。`Code`、`Link`、`Image`、`Math` 与 `Html` 同样保存区间，具体内容由 doc-model 或后续阶段读取。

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
| HTML | 保留原文，由后续阶段决定展示方式 |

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

HTML 与普通文本、代码、公式在 AST 中保持区分。源码区间与文本 helper 保留原始内容，后续阶段可以在不重新解析的情况下选择展示方式。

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

`comrak` 无法满足项目需求时，再替换 parse 内部实现；`NodeKind`、`SourceMap`、`ParseOutput` 与 doc-model 保持不变。

## 6 与 doc-model、index、server 的分工

parse 只产出语法结构与源码位置。doc-model 把 AST 转换成 `DocModel`，完成 frontmatter 解析、标题与大纲、链接目标提取、媒体识别与样式角色分配；链接分类由 server/index 完成，正文文本由 layout 按需物化。

```mermaid
flowchart LR
  ParseOutput["ParseOutput"] --> DocModel["DocModel"]
  DocModel --> Layout["layout"]
  DocModel --> Index["index"]
  DocModel --> Media["media"]
  Server["server"] --> Cache["ParseScheduler / Cache"]
  Cache --> ParseOutput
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

index 与 layout 使用 doc-model 的产物，不重复解析 Markdown。server 持有 `ParseScheduler`、`ParseOutput` 与 `DocModel` 缓存；client 只通过 protocol 接收 View。

## 7 解析调度与消抖

parse 整篇执行，不按 View 请求重新解析，也不按每次编辑按键解析。保存或写入更新文档版本，parse 由调度器在合适时机执行。

### 7.1 触发源

- 打开文档：没有缓存时立即预解析；有缓存时直接使用。
- 保存或写入提交：更新文档版本，进入待解析状态。
- 外部编辑器保存：监听事件进入待解析状态。
- 配置、parser 版本或解析选项变化：失效缓存并重新调度。
- 宽度、视口、主题变化：只触发 layout，不进入 parse 调度。
- agent 写入：携带 run 上下文时可按 run 结束调度；没有上下文时按普通保存处理。

### 7.2 状态机

```mermaid
stateDiagram-v2
  [*] --> Idle
  Idle --> Dirty: 版本变化
  Dirty --> Dirty: 新版本到达
  Dirty --> Scheduled: 静默期结束或达到最大等待
  Scheduled --> Parsing: 开始解析
  Parsing --> Ready: 当前版本结果提交
  Parsing --> Dirty: 结果过期且仍有 pending
  Ready --> Dirty: 新版本到达
```

| 状态 | 事件 | 动作 |
| --- | --- | --- |
| `Idle` | 文档版本变化 | 记录 pending 版本，进入 `Dirty`，启动静默计时 |
| `Dirty` | 新版本到达 | 更新 pending 为最新版本，重置静默计时 |
| `Dirty` | 静默期结束或达到最大等待 | 进入 `Scheduled`，排入解析队列 |
| `Scheduled` | 开始解析 | 进入 `Parsing`，记录解析版本 |
| `Parsing` | 新版本到达 | 更新 pending，当前结果标记为过期 |
| `Parsing` | 解析完成且版本为当前版本 | 写入缓存，进入 `Ready` |
| `Parsing` | 解析完成但版本已过期 | 丢弃结果，按 pending 重新调度 |
| `Ready` | 新版本到达 | 回到 `Dirty`，开启下一轮 |

每个文档独立维护状态。全局调度器限制并发解析数量，可见文档优先；隐藏文档使用更长静默期，或延迟到再次打开时解析。首次打开且没有缓存时直接解析，不进入静默等待。

### 7.3 消抖窗口与合并

新版本到达时重置静默计时；静默期结束后进入调度。从首次变更起计算最大等待，持续变更达到最大等待时也调度一次，避免长期不解析。同一文档两次解析启动之间保留最小间隔，避免解析占满 CPU。

同一文档只保留一个 pending 版本；后到版本覆盖先前版本。内容指纹相同的保存直接清除 pending，不触发解析。可见文档优先进入队列，隐藏文档排后或按需解析。

```mermaid
sequenceDiagram
  participant D as 文档
  participant S as 调度器
  participant P as parse
  D->>S: 版本 v1
  D->>S: 版本 v2
  D->>S: 版本 v3
  Note over S: 静默期内只保留 v3
  S->>P: parse(v3)
  D->>S: 版本 v4
  P-->>S: v3 结果
  S-->>S: v3 已过期，丢弃
  S->>P: parse(v4)
  P-->>S: v4 结果
  S-->>D: ready / invalidate
```

### 7.4 缓存与结果接纳

`ParseKey` 包含文档版本、parser 版本与解析选项版本。缓存保存当前版本的 `ParseOutput` 与 `DocModel`，保留上一版本用于过渡。

解析结果携带文档版本。完成时与当前版本比较：

- 版本相同：写入缓存；
- 版本不同：丢弃结果，不覆盖当前缓存。

`comrak` 解析不可中途取消。新版本到达时让当前解析完成并丢弃结果，再调度最新版本。解析成功后提交缓存；解析失败保留上一份缓存与诊断。

### 7.5 View 与失效

View 请求优先使用当前版本缓存。没有当前版本时返回上一版本，并标记为 stale。解析完成并提交后，server 发布视图失效或就绪事件，client 重新请求 View。

首次打开且没有可用缓存时，View 等待解析完成或显示准备状态。宽度、视口与主题变化复用 `DocModel`，只重跑 layout。

### 7.6 失败与恢复

解析失败保留上一份可用缓存，记录诊断，等待下一次文档变化或显式刷新。连续失败按退避间隔重试，避免失败循环占满调度器。

诊断与文档版本绑定，旧版本诊断不覆盖新版本状态。文档关闭或长时间不可见时，清理 pending 状态与临时结果。

### 7.7 首版范围

首版整篇解析，采用消抖、合并、latest-wins 与 stale-while-revalidate。顶层块级局部解析作为后续优化；接入时保留全文解析作为回退路径。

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

fatal `ParseError` 覆盖输入超过大小限制、节点或深度超限与 parser 内部失败。解析限制包括最大字节数、最大节点数与最大嵌套深度；具体阈值由实现决定，诊断携带类别与位置。

HTML 由后续阶段决定转义、文本化或展示；parse 保留原文与源码区间，不执行脚本，不加载外部资源。诊断与版本绑定，过期的解析诊断不覆盖新版本状态。
