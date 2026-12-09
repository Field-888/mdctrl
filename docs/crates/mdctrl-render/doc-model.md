# mdctrl-render 文档模型

> 文档状态：已确认 · 最后复核：2026-12-09

> doc-model 把位置句柄 AST 转换成宽度无关、可直接布局的语义模型，并完成文本、元数据、大纲、链接、媒体与脚注抽取。

## 1 定位

doc-model 位于 parse 与 layout 之间。parse 负责 Markdown 语法，产出位置句柄 AST；doc-model 把语法结构转换成块树、行内片段与抽取结果；layout 在 doc-model 上计算宽度、断行与视口。

doc-model 的输出供四类消费者使用：

- layout 读取块树与行内片段，生成布局行；
- index 读取标题、正文、链接与大纲；
- media 读取公式、Mermaid 与图片节点；
- server 读取元数据、诊断与协议投影所需的字段。

doc-model 是纯函数管线的一段，输入 `ParseOutput`，输出不可变 `DocModel`。构建由 server 在 parse 完成后调用，结果按文档版本缓存；宽度变化触发布局，视口高度只切片，主题由 client 处理，三者都不重建 doc-model。

## 2 位置句柄与源码共享

render 的单一源码原则见 [README 的“单一源码与位置句柄”](README.md#3-单一源码与位置句柄)。doc-model 按同一原则处理源码：

- `DocModel` 持有 `Arc<SourceMap>`，与 `ParseOutput` 共享同一份源码；
- `DocBlock`、`DocSpan`、`DocLink`、`MediaNode` 保存 `ByteSpan` 与属性；
- 正文不复制进 `DocBlock` 或 `DocSpan`；
- layout 通过 `SourceMap` 与文本 helper 读取、归一化文本；
- `RenderView` 才携带渲染文本与 `SourceSpan`。

| 层 | 源码 | 文本 |
| --- | --- | --- |
| parse | `SourceMap` 一份 | AST 节点只存 `ByteSpan` |
| doc-model | 共享 `Arc<SourceMap>` | 节点只存 `ByteSpan` 与属性 |
| layout | 使用 `SourceMap` | 按需读取、归一化并计算宽度 |
| RenderView | 最终输出 | 渲染文本与 `SourceSpan` |

标题、标签、生命周期、锚点与大纲标题属于语义属性，体积小且在协议与元数据中直接使用，doc-model 在构建时物化这些字段。正文、链接目标、媒体源码与替代文本使用源码区间，由需要它们的阶段读取。

这样处理让 Markdown 文件保持唯一事实来源，AST 与 doc-model 不携带正文副本；宽度变化只重跑 layout，源码位置始终指向原始文件。`DocModel` 持有源码句柄后，`ParseOutput` 的 AST 可以释放，源码只保留一份。

## 3 DocModel 结构

```text
DocModel {
  source_map: Arc<SourceMap>,
  blocks: [DocBlock],
  footnotes: [FootnoteBlock],
  metadata: DocMetadata,
  outline: [OutlineNode],
  links: [DocLink],
  media: [MediaNode],
  diagnostics: [DocDiagnostic],
}
```

| 字段 | 内容 |
| --- | --- |
| `source_map` | 原始源码与行起点，供 layout 读取文本和转换位置 |
| `blocks` | 主文档块树，保持源码顺序 |
| `footnotes` | 脚注定义与编号 |
| `metadata` | 标题、标签、生命周期与 frontmatter |
| `outline` | 标题大纲、锚点与块引用 |
| `links` | 文档内链接的原始目标与语法形式 |
| `media` | 公式、Mermaid 与图片节点 |
| `diagnostics` | parse 诊断与 doc-model 抽取诊断 |

`DocModel` 在构建完成后保持不可变。块、媒体与链接使用局部 ID：

```text
BlockId(u32)
MediaId(u32)
LinkId(u32)
```

`BlockId` 在文档版本内稳定，供 `RenderView` 的 `block_id`、选择、复制与后续编辑定位使用；server 投影时把 `BlockId(u32)` 转为 protocol 的字符串 `BlockId`。`MediaId` 与 `LinkId` 只在 render 内部使用，不进入 wire；server 投影时把 `MediaId` 映射为 `ResourceId`，把 `LinkId` 对应的链接投影为协议链接。

```mermaid
flowchart TB
  DocModel["DocModel"]
  DocModel --> SourceMap["Arc&lt;SourceMap&gt;"]
  DocModel --> Blocks["blocks<br/>DocBlock 树"]
  DocModel --> Footnotes["footnotes"]
  DocModel --> Metadata["metadata"]
  DocModel --> Outline["outline"]
  DocModel --> Links["links"]
  DocModel --> Media["media"]
  DocModel --> Diagnostics["diagnostics"]
```

doc-model 不携带文档版本字段；server 在缓存与投影时关联 `DocumentVersion`。同一个 `DocModel` 可以被不同宽度、视口与主题的 layout 复用。

## 4 块模型

块模型保留文档结构，不引入宽度与布局位置：

```text
DocBlock {
  id: BlockId,
  span: ByteSpan,
  kind: BlockKind,
  content: BlockContent,
}

BlockContent {
  Blocks([DocBlock]),
  Inlines([InlineItem]),
  Text(ByteSpan),
  None,
}
```

`BlockKind` 覆盖：

| 块类型 | 内容 |
| --- | --- |
| `Paragraph`、`Heading { level }` | 行内片段 |
| `BlockQuote` | 子块 |
| `List { ordered, start, tight }` | 列表项 |
| `ListItem { task }` | 子块或行内片段 |
| `Code { language }` | 代码文本区间 |
| `Table { alignments }` | 表格行 |
| `TableRow` | 表格单元 |
| `TableCell` | 行内片段 |
| `Rule` | 无内容 |
| `Callout { kind, title }` | 子块 |
| `Media { media: MediaId }` | 公式、Mermaid、图片等媒体块 |
| `Html` | 原始 HTML 区间 |
| `FootnoteDefinition { label }` | 脚注定义子块 |

列表、引用、callout 与脚注定义保留嵌套结构；段落、标题与表格单元使用行内片段；代码块与 HTML 块使用 `BlockContent::Text` 保存源码区间；公式、Mermaid 与图片使用 `Media` 块与 `MediaNode`。Mermaid 的源码区间指向代码块内容。

frontmatter 与链接引用定义不进入 `blocks`。frontmatter 在构建元数据时消费，链接引用定义进入定义表，由 doc-model 解析引用；脚注定义收集到 `footnotes`，由 layout 在文档末尾生成脚注区。

`BlockId` 按文档顺序分配，块树保持源码顺序。块模型采用嵌套结构，因为布局需要列表缩进、引用嵌套、表格行列与 callout 结构；压平成行会丢失这些信息。块节点保存 `ByteSpan`，layout 可以从源码读取代码、数学与 HTML 内容。

## 5 行内模型

行内结构在 doc-model 中扁平化为带样式标志的片段：

```text
InlineItem {
  span: ByteSpan,
  kind: InlineKind,
}

InlineKind {
  Span(DocSpan),
  Break { hard },
  Media { media: MediaId, link? },
  FootnoteRef { label, number },
  Html { raw_span },
}

DocSpan {
  span: ByteSpan,
  style: TextStyle,
  link: Option<LinkId>,
}

TextStyle {
  emphasis,
  strong,
  strikethrough,
  code,
}
```

`DocSpan` 只保存源码区间、样式标志与链接引用，不保存正文。layout 通过 `SourceMap` 读取区间，并使用文本 helper 解码实体、反斜杠转义与代码跨度空白。

行内扁平化规则：

- 进入强调、加粗、删除线或代码时压入样式栈；
- 进入链接时创建 `DocLink`，分配 `LinkId`，压入链接栈；
- 样式或链接变化时切分当前文本片段；
- 相邻且样式、链接相同的片段合并；
- 换行、媒体、脚注引用与 HTML 在片段序列中单独占位；
- 图片与数学通过 `MediaId` 引用 `media` 列表；
- 脚注引用保存标签与编号；
- HTML 行内保存源码区间。

这样设计让 layout 直接消费文本片段，不需要递归处理嵌套强调、链接与代码。样式以标志组合，标题中的粗体链接、引用中的代码都可以表达为同一片段上的多个标志。CJK 宽度、断行与表格在 layout 中按片段处理，doc-model 保持宽度无关。

doc-model 用 `TextStyle` 表达组合标志；protocol 的 `View.Span` 使用基础 `style_token` 加 `emphasis`、`strong`、`strikethrough`、`code` 修饰字段。server 投影时保留组合，不把样式压成单一 token。

## 6 元数据与抽取

```text
DocMetadata {
  title?,
  tags: TagSet,
  lifecycle: DocumentLifecycle,
  frontmatter: Map<String, Value>,
  frontmatter_span?,
}
```

`DocMetadata` 保存文档级语义：

- `title` 优先取 frontmatter 的标题字段，其次取首个标题；
- `tags` 使用 core 的 `TagSet`，区分内置标签与自定义标签；
- `lifecycle` 使用 core 的 `DocumentLifecycle`，frontmatter 非法或缺失时取 `Unknown`；
- `frontmatter` 使用 protocol 的 `Value`，保留原始键值；
- `frontmatter_span` 指向 frontmatter 块，用于诊断与跳转。

frontmatter 的 YAML/TOML 解析在 doc-model 内完成，输出 protocol `Value`。doc-model 提取候选标题、原始标签与生命周期字段，并调用 core 提供的 `TagSet` 分类与生命周期校验函数；分类规则归 core，注册表校验与未注册标签诊断归 server。`DocMetadata` 是 render 内部模型，protocol 的 `DocumentMetadata` 是“摘要 + frontmatter”载荷；二者都不是 core 的 `DocumentMetadata` 领域模型。server 把 `TagSet` 投影为“内置在前、自定义在后”的扁平 `tags` 列表；生命周期只读取，写入通过 `write.propose`，不新增 lifecycle set 原语。

将元数据放在 doc-model 的原因：标题、标签与生命周期属于文档模型，layout、index 与 server 不需要各自解析 frontmatter；core 已有 `TagSet` 与 `DocumentLifecycle`，render 复用这些类型，避免两套语义；server 掌握工作区配置，负责注册表校验与协议投影。

## 7 链接、大纲、脚注与媒体

### 7.1 链接

```text
DocLink {
  target: ByteSpan,
  anchor?: ByteSpan,
  syntax,          // Inline | Reference | Autolink | Wiki | Image
  source_span: ByteSpan,
}
```

`InlineKind::Span` 的 `link` 字段引用 `LinkId`。doc-model 提取原始目标、锚点、语法形式与源码位置；最终 `Document`、`Resource`、`External`、`Unresolved` 分类由 server 与 index 结合工作区完成。

render 保持纯函数，不访问文件系统与工作区。链接分类依赖目标是否存在、是否越界、是否是 Markdown 文件，这些信息在 server 与 index；doc-model 只提供原始链接值与引用关系。ViewLink 与 DocumentLink 共享同一份原始链接数据。

### 7.2 大纲与锚点

```text
OutlineNode {
  level,
  title,
  anchor,
  block_id,
  span: ByteSpan,
}
```

标题进入大纲，doc-model 生成锚点。锚点规则与链接解析共用：

- 标题文本归一化；
- ASCII 小写，空白转 `-`；
- 去掉不适合锚点的标点；
- 保留 CJK 与其他 Unicode 字母；
- 同名标题追加序号；
- 空标题使用固定占位。

锚点生成放在 doc-model，index 与 server 使用同一结果，避免标题锚点与链接解析出现两套规则。`block_id` 让大纲跳转直接定位到块，不依赖布局行号。

### 7.3 脚注

`FootnoteDefinition` 从主块树收集到 `footnotes`，按引用出现顺序编号。`FootnoteRef` 保存编号与标签；缺失定义产生诊断。layout 在文档末尾生成脚注区，编号与引用顺序一致。

脚注定义不进入主块树，避免正文布局被定义位置打断。定义块保留子块结构，脚注区可以包含段落、列表与代码。

### 7.4 媒体

```text
MediaNode {
  id: MediaId,
  kind: Formula | Mermaid | Image,
  source?: ByteSpan,
  target?: ByteSpan,
  alt?: ByteSpan,
  span: ByteSpan,
}
```

数学公式保存源码区间；Mermaid 保存代码块源码区间；图片保存目标与替代文本区间。doc-model 只识别与描述媒体，不读取文件、不生成资源。

layout 在块或行内片段中预留 `LayoutMedia`，media 服务生成资源，server 映射为 `ResourceId`。媒体节点与源码区间绑定，资源生成或缓存变化不需要重新解析 Markdown。

## 8 构建流程

doc-model 在 parse 完成后构建，由 server 调用，构建是纯函数执行，结果按文档版本缓存。构建不依赖宽度、视口与主题。

### 8.1 构建器状态

```text
DocModelBuilder {
  source: Arc<SourceMap>,
  blocks: Vec<DocBlock>,
  block_stack: Vec<BlockFrame>,
  inline_style: StyleStack,
  inline_link: LinkStack,
  outline: Vec<OutlineNode>,
  links: Vec<DocLink>,
  media: Vec<MediaNode>,
  footnotes: Vec<FootnoteBlock>,
  diagnostics: Vec<DocDiagnostic>,
  anchor_counts: Map<String, usize>,
  footnote_numbers: Map<String, usize>,
  link_definitions: Map<String, LinkDefinition>,
  footnote_definitions: Map<String, FootnoteDefinition>,
}
```

构建器持有源码句柄、块栈、行内样式栈、链接栈与各类收集器。`block_stack` 负责容器块进出；`inline_style` 与 `inline_link` 负责行内切分；各收集器保存大纲、链接、媒体、脚注与诊断。

### 8.2 阶段

```mermaid
flowchart TB
  Parse["ParseOutput"] --> Definitions["引用定义 / 脚注定义预扫描"]
  Definitions --> Frontmatter["frontmatter 解析"]
  Frontmatter --> Blocks["块树构建"]
  Blocks --> Inline["行内扁平化"]
  Inline --> Extract["链接 / 媒体 / 脚注收集"]
  Extract --> Finalize["锚点 / 编号 / 诊断收口"]
  Finalize --> DocModel["DocModel"]
```

**引用定义预扫描**：引用定义可以出现在文档任意位置，引用可以出现在定义之前。构建先扫描 AST 中的 `LinkReferenceDefinition` 与 `FootnoteDefinition`，建立定义表。同名链接定义按首次出现生效，后续定义产生诊断；脚注定义按标签登记，重复定义产生诊断。预扫描只读取标签与区间，不物化正文。

**frontmatter**：读取 `Frontmatter` 节点，解析 YAML/TOML 为 protocol `Value`，生成 `DocMetadata`。标题优先取 frontmatter，其次取首个标题；标签与生命周期通过 core 的分类/校验函数生成 `TagSet` 与 `DocumentLifecycle`；frontmatter 格式错误产生 render 诊断，生命周期非法由 core 归一化为 `Unknown`。frontmatter 不进入主块树。

**块树**：按 AST 块顺序递归构建 `DocBlock`，维护 `block_stack`。进入容器块时压栈，退出时出栈；每个块分配 `BlockId`，按文档顺序递增。列表、引用、callout、表格与脚注定义保留嵌套；段落、标题与表格单元进入行内构建；代码、数学与 HTML 保存源码区间。脚注定义收集到 `footnotes`，链接引用定义不进入主块树。

**行内扁平化**：遍历行内节点，维护样式栈与链接栈。进入强调、加粗、删除线、代码时压入样式；进入链接时创建 `DocLink`，分配 `LinkId`，压入链接栈；图片与数学创建 `MediaNode`，分配 `MediaId`；脚注引用分配编号并记录标签；文本节点按当前样式与链接生成 `DocSpan`。相邻且样式、链接相同的片段合并；样式或链接变化、换行、媒体、脚注、HTML 处切分片段。`DocSpan` 只保存 `ByteSpan`、`TextStyle` 与 `LinkId`。

**抽取与收口**：标题生成 `OutlineNode`，标题文本通过 helper 物化，锚点按规则生成并去重；引用链接通过定义表解析目标区间，缺失定义产生诊断；脚注引用与定义完成编号，缺失定义产生诊断；合并 parse 诊断与构建诊断；冻结 `blocks`、`footnotes`、`metadata`、`outline`、`links`、`media` 与 `diagnostics`。

完整构建遍历 AST 一次；预扫描只读取定义标签与区间，不进入块与行内构建。宽度、断行、表格列宽与媒体占位留给 layout。正文不物化；标题、标签、锚点等语义属性在构建时物化。构建完成后，`DocModel` 持有 `Arc<SourceMap>`，parse AST 可以释放。

## 9 文本、布局与 View

layout 通过 `SourceMap` 读取 `DocSpan.span`，使用文本 helper 解码实体、反斜杠转义与代码跨度空白。普通文本按 UTF-8 切片；`style.code` 为真的片段使用代码跨度规则处理首尾空格与换行；链接目标、媒体源码与替代文本按需读取。

layout 内部按 `ByteSpan` 缓存规范化文本，避免同一布局过程中重复处理同一片段。宽度变化时重新执行 layout，复用 doc-model 与源码，不重新解析 Markdown。行内片段、块结构与样式标志保持不变；断行、缩进、表格列宽、代码块与媒体占位在 layout 中计算。

`RenderView` 的 `RenderSpan` 才携带 `text` 与 `SourceSpan`。`SourceSpan` 由 layout 从 `SourceMap` 生成；坐标单位以 [parse.md](parse.md#42-行列单位) 与 protocol base 的定义为准，终端显示宽度由 layout 单独计算。

doc-model 使用 `TextStyle` 表达强调、加粗、删除线、代码与链接组合。protocol 的 `View.Span` 使用基础 `style_token` 与修饰字段承载这些组合；server 负责展开，doc-model 的样式标志模型保持不变。

## 10 与 layout、index、server 的分工

| 内容 | doc-model | layout | view | index | server |
| --- | --- | --- | --- | --- | --- |
| 块树、行内片段、样式属性 | 生成 | 消费 | 投影 | 使用文本与标题 | — |
| 元数据、标签、生命周期 | 提取 | — | 输出 | 使用标签 | 校验与投影 |
| 大纲与锚点 | 生成 | 使用 | 输出 | 使用 | — |
| 链接原始值 | 提取 | 渲染链接 | 保留 `LinkId` | 构建链接图 | 分类与解析 |
| 媒体节点 | 识别 | 预留占位 | 输出描述符 | — | media 生成资源 |
| 宽度、断行、布局位置 | — | 计算 | 输出 | — | — |
| 缓存与调度 | — | — | — | 共享 `DocModel` | 持有缓存 |

layout 只处理宽度、断行、表格、代码、媒体占位与布局位置；view 把布局结果投影为 `RenderView`；index 从 `DocModel` 读取标题、文本、链接与大纲；server 持有缓存、调度、链接分类与协议投影。

index 与 layout 使用 doc-model 的产物，不重复解析 Markdown。media 服务读取媒体节点生成资源，server 把 `MediaId` 映射为 `ResourceId`。client 只通过 protocol 接收 View，不接触 doc-model 类型。

## 11 缓存与失效

`DocModelKey` 包含文档版本、parser 版本与解析选项版本。`DocModel` 通过 `Arc<SourceMap>` 共享源码；parse AST 在构建完成后释放，缓存保留源码句柄、块树、行内片段与抽取结果。

`DocLayoutKey` 为 `DocModelKey + width`。宽度变化重跑 layout；视口高度只切片，主题由 client 处理，媒体就绪只替换预留区域，三者都不重跑 layout。工作区标签注册表变化由 server 重新校验元数据，文档内容不变时复用 `DocModel`；parser 或解析选项变化使 `ParseOutput` 与 `DocModel` 一并失效。

缓存由 server 持有，render 保持纯函数。解析调度、文档版本、缓存淘汰与视图就绪事件属于 server 运行时。

## 12 诊断与限制

```text
DocDiagnostic {
  code,
  severity,      // error | warning | info
  message,
  span?,
  related?,
}
```

诊断来源：

- parse 诊断透传；
- frontmatter 格式解析失败；
- 标题锚点重复；
- 脚注引用缺失；
- 媒体节点不支持。

标签未注册由 server 结合 `[tags].custom` 诊断；标签冲突与生命周期非法由 core 归一化，不产生 render 语义诊断。

内容问题以诊断返回，doc-model 继续生成可用模型。DocModel 构建只在内部不变量破坏时返回 fatal 错误，例如块栈不平衡或 `BlockId` 冲突；解析大小、节点数与深度限制由 parse 处理，doc-model 继承解析结果。

HTML 块与行内 HTML 保留源码区间；layout 默认按原始文本布局，使用代码或次要样式，不支持时使用占位并产生诊断。render 不执行脚本、不加载外部资源。诊断与文档版本绑定，旧版本诊断不覆盖新版本状态。
