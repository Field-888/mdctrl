# mdctrl-render 实现

> 文档状态：已确认 · 最后复核：2026-12-17

> 本文定义 mdctrl-render 的源代码组织、解析适配、DocModel、布局、视图投影、缓存键与错误处理。行为语义以 render 设计文档为权威来源；server 负责文档版本、缓存持有、媒体资源与协议投影。

## 1 定位与实现边界

mdctrl-render 是同步、确定、无副作用的解析与布局库，管线固定为：

```text
Markdown 源码
  -> parse
  -> ParseOutput（SourceMap + 位置句柄 AST + 解析诊断）
  -> build_doc_model
  -> DocModel（不可变语义模型）
  -> layout
  -> DocLayout（按宽度生成的布局行）
  -> render_view
  -> RenderView（当前视口）
  -> server 投影为 protocol View
```

| 内容 | 归属 |
| --- | --- |
| Markdown 语法适配、位置句柄 AST、解析诊断 | render |
| 块树、行内片段、元数据提取、大纲、锚点、链接原始值、媒体节点 | render |
| 宽度、字素簇、断行、表格、代码、媒体占位、源码索引 | render |
| 视口切片、RenderView、样式与诊断投影 | render |
| 文件读取、文档版本、缓存、解析与布局调度、媒体资源生成 | server |
| 文件系统链接解析、链接分类、最终协议 View 与媒体描述符 | server / index |
| 终端颜色、Cell 栅格化、交互状态 | client |

实现约定：

- render 内部只依赖 `mdctrl-core` 与 `mdctrl-protocol`；core 提供 `TagSet`、`DocumentLifecycle` 等语义类型与归一化函数。
- 复用 protocol 基础值 `DocumentPath`、`DocumentVersion`、`Viewport`、`SourcePosition`、`SourceSpan`、`AnchorId`、`Timestamp` 与 `Value`；render 不依赖 protocol 的 domain DTO，不重复定义这些基础值。
- `BlockId(u32)`、`MediaId`、`LinkId`、`Severity`、`StyleToken`、`MediaFallback` 与 `MediaExtent` 是 render 内部类型；它们与 protocol 同名类型的映射由 server 在协议投影阶段完成。
- 外部依赖限定为 `thiserror`、`comrak`、Unicode 字素簇/显示宽度库与 doc-model 使用的 YAML/TOML 解析库；依赖经 workspace 统一管理，不引入 `anyhow` 或异步运行时。render 公开类型不实现 serde；解析库的类型与适配封装在 `doc_model/metadata.rs` 内部，不向公共 API 暴露。`comrak` 只出现在 `parse::adapter` 内部；`NodeKind`、`ParseOutput`、`DocModel`、`DocLayout` 与 `RenderView` 不暴露 parser 类型。
- 所有阶段同步、确定；不读取文件、不读系统时钟、不访问环境变量、不启动线程、不使用全局可变状态。
- crate 顶层使用 `#![forbid(unsafe_code)]`；库错误使用 `thiserror`；生产代码不使用 `unwrap`、`expect` 与 `anyhow`。
- `DocModel` 与 `DocLayout` 构建后保持不可变；parse AST 在 `build_doc_model` 返回前释放。
- render 类型不实现 serde；协议载荷、持久化与跨进程传输由 server 负责。

## 2 crate 模块布局与依赖方向

```text
src/
  lib.rs
  error.rs
  keys.rs
  source/
    mod.rs
    map.rs
    span.rs
    text.rs
  parse/
    mod.rs
    options.rs
    ast.rs
    adapter.rs
    diagnostic.rs
  doc_model/
    mod.rs
    model.rs
    builder.rs
    metadata.rs
    anchor.rs
    diagnostic.rs
  layout/
    mod.rs
    model.rs
    width.rs
    text.rs
    line_break.rs
    table.rs
    media.rs
    source_index.rs
    diagnostic.rs
  view/
    mod.rs
    model.rs
    projection.rs
    error.rs
```

| 模块 | 职责 |
| --- | --- |
| `error.rs` | `SourceError`、`Severity` 与跨阶段基础定义 |
| `keys.rs` | `ParserVersion`、`ParseOptionsVersion`、`DocModelKey`、`DocLayoutKey` |
| `source` | `ByteSpan`、`SourceMap`、源码切片、行列转换与文本规范化 helper |
| `parse` | `ParseOptions`、`ParseOutput`、位置句柄 AST、`comrak` 适配与解析诊断 |
| `doc_model` | `DocModel` 模型、构建器、元数据/标签/生命周期抽取、锚点与抽取诊断 |
| `layout` | `DocLayout`、宽度与字素簇、断行、块布局、表格、媒体、源码索引与布局诊断 |
| `view` | `ViewInput`、`RenderView`、`RenderLine`/`RenderSpan`/`RenderMedia`/`RenderDiagnostic` 与视口切片 |

依赖方向：

- `source` 只依赖 `error` 与标准库。
- `parse` 依赖 `error`、`source` 与 `comrak`；不依赖 protocol 类型。
- `doc_model` 依赖 `error`、`source`、`parse`、core 的 `TagSet`/`DocumentLifecycle`、protocol 的 `Value`/`Timestamp`/`AnchorId` 与 YAML/TOML 解析库。
- `layout` 依赖 `error`、`source`、`doc_model`、protocol 的 `SourcePosition`/`SourceSpan` 与 Unicode 字素簇/显示宽度库。
- `view` 依赖 `error`、`source`、`doc_model`、`layout` 与 protocol 的 `DocumentPath`/`DocumentVersion`/`Viewport`/`SourceSpan`/`AnchorId`。
- `keys` 只依赖 protocol 的 `DocumentVersion` 与标准库；`lib.rs` 负责公开导出。模块之间不允许反向依赖，`view` 不修改 `DocLayout` 或 `DocModel`。

公开路径：

- crate root 导出 `parse`、`build_doc_model`、`layout`、`render_view`、错误类型、`Severity`、位置/文本 helper、模型/诊断类型、`MediaMetrics` 与缓存键类型。
- 内部构建器、`comrak` adapter、断行器、表格分配器、文本映射内部表示与布局缓冲区保持私有。

## 3 源码、位置与文本实现

### 3.1 `ByteSpan`

```rust
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct ByteSpan {
    start: u32,
    end: u32,
}

impl ByteSpan {
    pub fn new(start: u32, end: u32) -> Result<Self, SourceError>;
    pub fn start(self) -> u32;
    pub fn end(self) -> u32;
    pub fn len(self) -> u32;
    pub fn is_empty(self) -> bool;
}
```

- 构造校验 `start <= end`；区间为原始源码字节半开区间 `[start, end)`，零宽区间表示软换行等合成位置。
- `SourceMap` 在切片和行列转换时再次检查范围与 UTF-8 字符边界；`ByteSpan` 不携带源码所有权。

### 3.2 `SourceMap`

```rust
pub struct SourceMap {
    source: Arc<str>,
    line_starts: Vec<u32>,
    content_start: u32,
}

impl SourceMap {
    pub fn new(source: Arc<str>) -> Result<Self, SourceError>;
    pub fn as_str(&self) -> &str;
    pub fn slice(&self, span: ByteSpan) -> Result<&str, SourceError>;
    pub fn position(&self, offset: u32) -> Result<SourcePosition, SourceError>;
    pub fn offset(&self, position: SourcePosition) -> Result<u32, SourceError>;
    pub fn line_range(&self, line: u32) -> Option<ByteSpan>;
    pub fn line_count(&self) -> u32;
}
```

实现规则：

- 构造时检查源码长度可由 `u32` 表示，并扫描 LF 建立行起点；行起点记录每行首字节，末尾换行产生一个空末行，空源码也有一行。CRLF 以 LF 作为行结束标记，按一个换行处理；`\r\n` 与 `\n` 都属于行终止符，不计入行文本列。
- 开头 UTF-8 BOM（`EF BB BF`）保留在原始 `Arc<str>` 中，`content_start` 为 3，否则为 0；`line_starts[0]` 等于 `content_start`。BOM 作为文件头，不属于可定位的 Markdown 内容：`position`/`offset`/`slice`/`line_range` 的可寻址字节范围是 `content_start..=len`，落在 BOM 区间的偏移返回 `SourceError::OutOfBounds`；`as_str` 仍返回包含 BOM 的完整源码。
- 列按 Unicode 标量计数，1-based；CJK 与全角标点在源码列中各计 1 列；Tab 按 1 个源码列计。`position` 要求偏移位于 UTF-8 字符边界；行文本内的偏移映射为所在行与标量列，行终止符起点映射为该行末列（即行内容之后一列），下一行起点映射为下一行第 1 列。`offset` 要求行号在 `1..=line_count`，列号在 `1..=行标量数 + 1`；第 `行标量数 + 1` 列返回行内容结束偏移（即行终止符起点，空末行返回源码末尾）。
- `position` 与 `offset` 通过行起点二分定位行，通过每 128 字节一项的字符计数表换算列，避免整篇扫描，也不从行首逐个数列，因此超长单行的布局耗时随长度线性增长；不满足范围、边界或位置约束时返回 `SourceError::OutOfBounds`、`NotCharBoundary` 或 `InvalidPosition`。
- `line_range` 参数为 1-based 行号，返回该行不含行终止符（CRLF 同时排除 `\r\n`）的字节半开区间；空行返回位于行首的零宽区间；越界行返回 `None`。
- `slice` 接受位于内容区域、范围有序且两端都在 UTF-8 字符边界的 `ByteSpan`，返回原始源码片段。
- `SourceMap` 被 `ParseOutput` 与 `DocModel` 通过 `Arc` 共享，缓存命中或重新布局不复制源码。

### 3.3 文本规范化 helper

```rust
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TextSourceMap {
    offsets: Vec<u32>,
}

impl TextSourceMap {
    pub fn source_offset(&self, normalized_offset: usize) -> Option<u32>;
    pub fn source_span(&self, normalized_start: usize, normalized_end: usize) -> Option<ByteSpan>;
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MaterializedText {
    pub text: String,
    pub source_map: Option<TextSourceMap>,
}

pub fn plain_text(source: &SourceMap, span: ByteSpan) -> Result<MaterializedText, SourceError>;
pub fn code_span_text(source: &SourceMap, span: ByteSpan) -> Result<MaterializedText, SourceError>;
pub fn link_target_text(source: &SourceMap, span: ByteSpan) -> Result<MaterializedText, SourceError>;
pub fn info_string_text(source: &SourceMap, span: ByteSpan) -> Result<MaterializedText, SourceError>;
pub fn raw_text(source: &SourceMap, span: ByteSpan) -> Result<MaterializedText, SourceError>;
pub fn normalize_label(raw: &str) -> String;
```

文本 helper 定义在 `source::text`，为无状态纯函数，接收 `&SourceMap` 与 `ByteSpan`，按内容类别返回 `MaterializedText`：

| helper | 处理 |
| --- | --- |
| `plain_text` | 解码 HTML 实体与反斜杠转义，归一化 CRLF/LF 行结束符为 LF |
| `code_span_text` | 行结束符折叠为空格；同时存在首尾空格且并非全空格时各去掉一个，内部连续空格保留 |
| `link_target_text` | 解码转义与实体，保留目标文本 |
| `info_string_text` | 解码转义，保留 info string；语言标识取首个空白分隔 token 原文 |
| `raw_text` | 保留原始 HTML、公式与 frontmatter 内容，不做语义解码 |
| `normalize_label` | 折叠空白并去除首尾空白，按 Unicode 小写归一化，供链接/脚注引用与定义匹配 |

- `TextSourceMap` 的 `offsets` 长度等于规范化文本字节数加 1，每个 UTF-8 字符边界对应一个源码字节偏移，单调不减；首项对应源码区间起点，末项对应源码区间终点。`source_offset` 仅接受规范化文本字符边界；`source_span` 将规范化字节半开区间映射为源码 `ByteSpan`。只有归一化改变长度或字符映射时才生成 `TextSourceMap`；长度与逐字符映射均未改变时为 `None`。
- 文本 helper 不持有缓存；调用方在单次构建或布局中可自行缓存结果。helper 返回 `SourceError`，由调用阶段转换为阶段错误，不在库内吞掉越界或非字符边界区间。
- 反斜杠转义、实体解码、标签归一化与代码跨度规则由 helper 内部集中实现，不在 `doc_model` 或 `layout` 重复。

## 4 Parse 实现

### 4.1 选项与输出

```rust
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExtensionSet {
    pub frontmatter: bool,
    pub tables: bool,
    pub tasklist: bool,
    pub strikethrough: bool,
    pub autolink: bool,
    pub footnotes: bool,
    pub callouts: bool,
    pub math: bool,
    pub mermaid: bool,
    pub wikilinks: bool,
    pub images: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParseLimits {
    pub max_source_bytes: usize,
    pub max_nodes: usize,
    pub max_depth: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParseOptions {
    pub extensions: ExtensionSet,
    pub limits: ParseLimits,
}

pub struct ParseOutput {
    pub source_map: Arc<SourceMap>,
    pub ast: Ast,
    pub diagnostics: Vec<ParseDiagnostic>,
}

pub fn parse(
    source: Arc<str>,
    options: &ParseOptions,
) -> Result<ParseOutput, ParseError>;
```

- `ExtensionSet::default` 启用设计文档列出的全部扩展；具体开关由 server 配置传入 `ParseOptions`。关闭的扩展不由 adapter 识别，对应语法按普通文本或未支持节点降级并生成诊断，不导致整篇解析失败。
- `parse` 在解析前检查 `source.len() > limits.max_source_bytes`，超限返回 `ParseError::InputTooLarge { size, limit }`；`SourceMap::new` 的 `SourceError` 通过 `ParseError::Source` 传播。
- `ParseOutput` 不携带文档版本；版本由 server 在缓存与后续阶段关联。parse 不缓存、不调度线程；同一源码与选项产生同一 AST 与诊断。

### 4.2 位置句柄 AST

```rust
pub type AstNodeId = u32;

pub struct Ast {
    pub nodes: Vec<AstNode>,
    pub root: AstNodeId,
}

pub struct AstNode {
    pub kind: NodeKind,
    pub span: ByteSpan,
    pub children: Vec<AstNodeId>,
    pub attributes: NodeAttributes,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NodeKind {
    Document,
    Frontmatter,
    Paragraph,
    Heading,
    BlockQuote,
    List,
    ListItem,
    CodeBlock,
    Table,
    TableRow,
    TableCell,
    ThematicBreak,
    LinkReferenceDefinition,
    FootnoteDefinition,
    Callout,
    MathBlock,
    HtmlBlock,
    Text,
    SoftBreak,
    HardBreak,
    Emphasis,
    Strong,
    Strikethrough,
    Code,
    Link,
    Image,
    Autolink,
    WikiLink,
    MathInline,
    FootnoteReference,
    HtmlInline,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LinkTarget {
    Inline {
        target: ByteSpan,
        title: Option<ByteSpan>,
    },
    Reference {
        label: ByteSpan,
        title: Option<ByteSpan>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TableAlignment {
    None,
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrontmatterFormat {
    Yaml,
    Toml,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ListAttributes {
    pub ordered: bool,
    pub start: u32,
    pub tight: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CodeAttributes {
    pub content: ByteSpan,
    pub fenced: bool,
    pub info: Option<ByteSpan>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TableAttributes {
    pub alignments: Vec<TableAlignment>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LinkAttributes {
    pub target: LinkTarget,
    pub alt: Option<ByteSpan>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CalloutAttributes {
    pub kind: ByteSpan,
    pub title: Option<ByteSpan>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrontmatterAttributes {
    pub format: FrontmatterFormat,
    pub content: ByteSpan,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReferenceAttributes {
    pub label: ByteSpan,
    pub target: ByteSpan,
    pub title: Option<ByteSpan>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MathAttributes {
    pub content: ByteSpan,
}

#[derive(Clone, Debug, Eq, PartialEq, Default)]
pub struct NodeAttributes {
    pub level: Option<u8>,
    pub list: Option<ListAttributes>,
    pub task: Option<bool>,
    pub code: Option<CodeAttributes>,
    pub table: Option<TableAttributes>,
    pub link: Option<LinkAttributes>,
    pub reference: Option<ReferenceAttributes>,
    pub footnote_label: Option<ByteSpan>,
    pub callout: Option<CalloutAttributes>,
    pub frontmatter: Option<FrontmatterAttributes>,
    pub math: Option<MathAttributes>,
}
```

`NodeKind` 是唯一语法节点集合：

- 文档节点：`Document`、`Frontmatter`。
- 块节点：`Paragraph`、`Heading`、`BlockQuote`、`List`、`ListItem`、`CodeBlock`、`Table`、`TableRow`、`TableCell`、`ThematicBreak`、`LinkReferenceDefinition`、`FootnoteDefinition`、`Callout`、`MathBlock`、`HtmlBlock`。
- 行内节点：`Text`、`SoftBreak`、`HardBreak`、`Emphasis`、`Strong`、`Strikethrough`、`Code`、`Link`、`Image`、`Autolink`、`WikiLink`、`MathInline`、`FootnoteReference`、`HtmlInline`。

实现规则：

- AST 使用 arena + `AstNodeId` 组织，`root` 指向唯一的 `Document` 节点；节点只保存 `NodeKind`、`ByteSpan`、子节点索引与必要属性区间；文本、目标、代码、HTML、公式与 frontmatter 原文通过 `ByteSpan` 访问 `SourceMap`。
- 节点子序列与源码顺序一致；块容器与行内容器通过 `children` 表达，parse 不压平块结构、不重排节点。容器节点 `span` 覆盖语法范围，子节点 `span` 位于容器范围内；`Text` 节点的 `span` 直接覆盖文本内容，软换行、硬换行使用落于换行处的零宽区间。
- 属性与节点种类一一对应，未使用的属性字段为 `None`：
  - `Heading` 的 `level` 位于 `1..=6`；
  - `List` 使用 `list`，`ListItem` 的 `task` 为 `Some(true/false)` 表示任务项勾选状态，非任务项为 `None`；
  - `CodeBlock` 使用 `code` 保存内容区间、是否 fenced 与 info string 区间；`Code` 行内代码使用 `code` 保存去掉反引号后的内容区间，`fenced = false`、`info = None`；
  - `Table` 使用 `table` 保存各列对齐方式，缺少的对齐项补 `TableAlignment::None`；
  - `Link`、`Image`、`Autolink`、`WikiLink` 使用 `link`；图片的 `alt` 指向替代文本区间，`Link` 与 `Image` 的标题区间位于 `LinkTarget`；
  - `LinkReferenceDefinition` 使用 `reference` 保存标签、目标与标题区间；
  - `FootnoteDefinition` 与 `FootnoteReference` 使用 `footnote_label`；
  - `Callout` 使用 `callout` 保存类型与可选标题区间；
  - `MathBlock`、`MathInline` 使用 `math` 保存去掉定界符后的公式内容区间；
  - `Frontmatter` 使用 `frontmatter` 保存格式与正文区间，节点 `span` 覆盖包括定界符的完整范围；
  - `HtmlBlock`、`HtmlInline` 直接以 `span` 保存原始 HTML 区间。
- 链接 `LinkTarget` 区分内联目标与引用目标；引用目标由 doc-model 解析，parse 不查文件、不分类链接。
- `Mermaid` 使用带 `mermaid` info string 的 `CodeBlock`，媒体分类由 doc-model 完成；HTML 保存原始区间，不执行脚本或资源加载。
- arena 结构使 AST 释放不依赖递归析构；适配与构建遍历使用显式栈并检查深度。根 `Document` 节点的 `span` 覆盖 `content_start..len`，不包含文件名 BOM。

### 4.3 `comrak` 适配

`parse::adapter` 是唯一引用 `comrak` 的模块：

- 使用 `comrak` 但不启用默认 features；关闭 CLI、语法高亮与无关扩展。`comrak` 通过扩展配置原生支持的 CommonMark、GFM 与项目扩展（表格、任务列表、删除线、自动链接、脚注、frontmatter、数学等）按 `ExtensionSet` 逐个启用；不把 `comrak` 配置结构带出 adapter。
- 对 `comrak` 不直接提供的项目扩展（如 callout 与 wiki 链接），adapter 在 `comrak` AST 与源码区间上按确定性规则识别并生成对应 `NodeKind` 与属性区间；识别失败或越界的语法降级为普通文本节点并追加 `parse.*` 诊断，不中断整篇解析。
- `comrak` sourcepos（1-based 行/列，结束端为包含式）由 adapter 的单一转换 helper 转为 `ByteSpan`：按锁定 `comrak` 版本的列语义定位行内字节偏移（`comrak` 的列以 UTF-8 字节计数时直接换算并校验字符边界），结束位置前进一个完整 Unicode 标量得到开后字节端；对外 `SourceMap` 坐标仍按 Unicode 标量列解释，因此自动兼容 CJK、CRLF 与 BOM；BOM 存在时第一行第 1 列映射到 `content_start`。sourcepos 越界、落在非字符边界或转换失败属于 parser 内部失败，返回 `ParseError::ParserFailure`，不生成半成品。
- 锁定版本的 `comrak` 在下列合法输入上给出的 sourcepos 不准确，由 adapter 修正，不当作内部失败：
  - 块级节点的结束位置超出所在行时收到行尾，例如列表中用 Tab 缩进的 HTML 块；表格行缺少的单元格使用行尾的零宽区间。
  - wiki 链接不跨行。`comrak` 接受跨行的 `[[…]]`，但会算错它与段落余下部分的位置，因此按普通文本处理，并追加 `parse.invalid_wikilink` 诊断。
  - 容器内段落的续行以 Tab 缩进，而容器只用掉 Tab 的一部分列时，`comrak` 会把其余列计入列号。
  - 后两种情况与引用定义一样，先在等长的副本中替换相关字节，再重新解析；字节偏移不变，文本仍取自原始源码。续行减少缩进后可能成为其他块时（例如以 `# ` 或 `1.` 开头）不替换。
- fenced 代码块是否闭合以 `comrak` 的结果为准，闭合围栏所在行就是节点的最后一行，不限制它前面的缩进，因为缩进可能属于外层容器。
- 没有闭合围栏的代码块到所在容器结束为止，位于顶层时到文档末尾。`comrak` 在列表项中遇到空行时会把这类代码块的结束位置报得过早，因此按它收集的正文行数确定最后一行，并相应延长外层容器的区间。内容包括最后一行的行结束符。
- `comrak` 节点映射到 `NodeKind`；未覆盖节点降级为 `Text` 节点并追加 `parse.unsupported_syntax` 诊断。adapter 从源码区间计算代码块、公式、frontmatter 等内容区间，不复制 `comrak` 的 literal 正文。
- 适配过程中迭代遍历 `comrak` AST，统计节点数与嵌套深度：`max_nodes` 限制 arena 节点总数（含根节点），`max_depth` 限制根到叶子的最大边数（根深度为 0）；超过限制返回 fatal `ParseError::NodeLimitExceeded`/`DepthLimitExceeded`，携带触发限制节点的 `span`，不生成半成品 `ParseOutput`。
- 转换完成后立即释放 `comrak` AST；只复制位置、属性区间与必要的枚举值。
- parser 内部失败返回 `ParseError::ParserFailure`；局部语法失败保留可用节点与诊断。

### 4.4 解析诊断与 fatal 错误

`Severity` 定义在 `error.rs`，此处与 `ParseDiagnostic` 一并列出；parse、doc-model、layout 与 view 共用该类型，server 投影到 protocol `Severity`。

```rust
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Severity {
    Error,
    Warning,
    Info,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParseDiagnostic {
    pub code: String,
    pub severity: Severity,
    pub message: String,
    pub span: Option<ByteSpan>,
}

#[derive(Debug, thiserror::Error)]
pub enum ParseError {
    #[error("source too large: {size} bytes exceeds limit {limit}")]
    InputTooLarge { size: usize, limit: usize },
    #[error("node limit exceeded: {limit}")]
    NodeLimitExceeded { limit: usize, span: Option<ByteSpan> },
    #[error("depth limit exceeded: {limit}")]
    DepthLimitExceeded { limit: usize, span: Option<ByteSpan> },
    #[error("parser failure: {message}")]
    ParserFailure { message: String, span: Option<ByteSpan> },
    #[error(transparent)]
    Source(#[from] SourceError),
}
```

- 可恢复问题使用诊断：未支持语法降级、非法 callout/公式、缺失引用、重复链接/脚注定义、非法脚注引用、超长行与 frontmatter 定界符/格式标记错误等。
- 定义与引用的重复/缺失在 parse 阶段基于完整 AST 扫描并生成 `parse.*` 诊断；doc-model 构建时只消费首定义生效表并不重复生成同义诊断，合并后的 `DocModel.diagnostics` 保留这些诊断。
- fatal `ParseError` 覆盖大小/节点/深度超限、源码区间错误与 parser 内部失败；fatal 不生成可用 AST。
- 诊断 code 使用 `parse.<condition>` 形式并在 `parse/diagnostic.rs` 集中定义；message 使用英文。诊断与文档版本在 server 关联；render 不保存跨版本诊断。

## 5 DocModel 实现

### 5.1 模型

```rust
pub struct DocModel {
    pub source_map: Arc<SourceMap>,
    pub blocks: Vec<DocBlock>,
    pub footnotes: Vec<FootnoteBlock>,
    pub metadata: DocMetadata,
    pub outline: Vec<OutlineNode>,
    pub links: Vec<DocLink>,
    pub media: Vec<MediaNode>,
    pub diagnostics: Vec<DocDiagnostic>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct BlockId(pub u32);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct MediaId(pub u32);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct LinkId(pub u32);

pub struct DocBlock {
    pub id: BlockId,
    pub span: ByteSpan,
    pub kind: BlockKind,
    pub content: BlockContent,
}

pub enum BlockContent {
    Blocks(Vec<DocBlock>),
    Inlines(Vec<InlineItem>),
    Text(ByteSpan),
    None,
}

pub enum BlockKind {
    Paragraph,
    Heading { level: u8 },
    BlockQuote,
    List { ordered: bool, start: u32, tight: bool },
    ListItem { task: Option<bool> },
    Code { language: Option<String> },
    Table { alignments: Vec<TableAlignment> },
    TableRow,
    TableCell,
    Rule,
    Callout { kind: String, title: Option<String> },
    Media { media: MediaId },
    Html,
    FootnoteDefinition { label: String },
}
```

`BlockKind` 与 `BlockContent` 的对应关系：

| 变体 | 内容形态 |
| --- | --- |
| `Paragraph` | `Inlines` |
| `Heading { level }` | `Inlines` |
| `BlockQuote` | `Blocks` |
| `List { ordered, start, tight }` | `Blocks`（`ListItem`） |
| `ListItem { task }` | `Blocks`；仅当降级 AST 直接提供行内节点时为 `Inlines` |
| `Code { language }` | `Text(ByteSpan)`，区间为代码内容 |
| `Table { alignments }` | `Blocks`（`TableRow`） |
| `TableRow` | `Blocks`（`TableCell`） |
| `TableCell` | `Inlines` |
| `Rule` | `None` |
| `Callout { kind, title }` | `Blocks` |
| `Media { media }` | `None` |
| `Html` | `Text(ByteSpan)` |
| `FootnoteDefinition { label }` | `Blocks`；顶层定义提升到 `footnotes`，不出现在主 `blocks` |

`TableAlignment` 复用 `parse::ast` 中的定义并由 crate root 重导出。`List.start` 对无序列表约定为 1；`BlockKind::Heading` 与 `OutlineNode` 的标题层级只允许 `1..=6`。

行内模型：

```rust
pub struct InlineItem {
    pub span: ByteSpan,
    pub kind: InlineKind,
}

pub enum InlineKind {
    Span(DocSpan),
    Break { hard: bool },
    Media { media: MediaId, link: Option<LinkId> },
    FootnoteRef { label: String, number: u32 },
    Html { raw_span: ByteSpan },
}

pub struct DocSpan {
    pub span: ByteSpan,
    pub style: TextStyle,
    pub link: Option<LinkId>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Default)]
pub struct TextStyle {
    pub emphasis: bool,
    pub strong: bool,
    pub strikethrough: bool,
    pub code: bool,
}
```

- `DocSpan` 只保存源码区间、样式标志与链接引用，不保存正文；layout 通过 `SourceMap` 读取并按文本 helper 规范化。`style.code` 为真时使用 `code_span_text`，否则使用 `plain_text`。
- 行内样式变化或链接变化时切分文本片段，相邻且样式、链接相同且源码区间相邻的 `DocSpan` 合并；换行、媒体、脚注与 HTML 单独占位，不与相邻文本合并。
- `InlineItem.span` 覆盖该项的完整源码范围；`Break` 为零宽区间；`Media` 覆盖图片或行内公式语法；`FootnoteRef` 覆盖 `[^label]` 引用；`Html` 的 `raw_span` 与项目 `span` 指向原始 HTML 区间。
- `MediaId` 与 `LinkId` 从 0 开始按首次遇到顺序分配，且满足 `MediaId(n)` 索引 `model.media[n]`、`LinkId(n)` 索引 `model.links[n]`；`BlockId` 按块树前序遍历顺序从 0 开始分配。最终化阶段检查这些索引不变量；server 投影 `BlockId` 字符串、`MediaId → ResourceId`、`LinkId → ViewLink`。
- 图片生成 `MediaNode` 与一条 `syntax: Image` 的 `DocLink`（有可解析目标时）；`InlineKind::Media.link` 保存包裹图片的外层 `Link` 的 `LinkId`，无外层链接时为 `None`。行内公式的 `link` 始终为 `None`。
- 脚注引用 `label` 保留经文本 helper 解码的原始标签文本，匹配时使用统一 `normalize_label`（空白折叠与 Unicode 小写归一化）；`number` 按首次引用出现顺序从 1 递增，缺失定义也保留编号并显示降级内容。

抽取与辅助类型：

```rust
pub struct DocMetadata {
    pub title: Option<String>,
    pub tags: TagSet,
    pub lifecycle: DocumentLifecycle,
    pub frontmatter: BTreeMap<String, Value>,
    pub frontmatter_span: Option<ByteSpan>,
}

pub struct OutlineNode {
    pub level: u8,
    pub title: String,
    pub anchor: AnchorId,
    pub block_id: BlockId,
    pub span: ByteSpan,
}

pub struct DocLink {
    pub target: ByteSpan,
    pub anchor: Option<ByteSpan>,
    pub syntax: LinkSyntax,
    pub source_span: ByteSpan,
}

pub enum LinkSyntax {
    Inline,
    Reference,
    Autolink,
    Wiki,
    Image,
}

pub struct MediaNode {
    pub id: MediaId,
    pub kind: MediaKind,
    pub source: Option<ByteSpan>,
    pub target: Option<ByteSpan>,
    pub alt: Option<ByteSpan>,
    pub span: ByteSpan,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum MediaKind {
    Formula,
    Mermaid,
    Image,
}

pub struct FootnoteBlock {
    pub label: String,
    pub number: Option<u32>,
    pub blocks: Vec<DocBlock>,
    pub span: ByteSpan,
}

pub struct DocDiagnostic {
    pub code: String,
    pub severity: Severity,
    pub message: String,
    pub span: Option<ByteSpan>,
    pub related: Vec<ByteSpan>,
}
```

- `OutlineNode.title` 是物化后的纯文本标题（换行折叠为空格并去除首尾空白）；`anchor` 使用 protocol 的 `AnchorId`，由 render 生成后通过 protocol 构造校验，非空且不含控制字符。
- `DocLink.target` 指向原始目标文本（不含尖括号；引用链接指向定义目标区间）；`anchor` 指向 `#fragment` 中 `#` 之后的片段区间；`source_span` 指向引用该链接或目标的语法使用处，引用链接的目标定义位置通过 `target` 体现。缺失定义的引用链接不创建 `DocLink`，其行内内容按普通文本降级并保留原文标签区间。
- `MediaNode.source` 指向公式源码或 Mermaid 代码内容；图片的 `target` 指向解析后的目标区间（引用图缺失定义时为 `None`）；`alt` 指向图片替代文本区间；`span` 指向整个媒体语法范围。
- `FootnoteBlock.label` 保存定义标签的解码文本，`number` 为引用编号或 `None`；`footnotes` 按定义源码顺序保存所有定义。

### 5.2 构建入口与流程

```rust
pub fn build_doc_model(parse: ParseOutput) -> Result<DocModel, DocModelError>;
```

`build_doc_model` 消费 `ParseOutput`，在单一线性构建流程内完成以下阶段：

1. **定义预扫描**：迭代 AST 建立 `LinkReferenceDefinition` 与 `FootnoteDefinition` 表；标签使用统一的 `normalize_label`，同名链接定义按首次出现生效，后续定义不覆盖；脚注定义按标签登记，重复定义不覆盖。预扫描只读取标签与区间，不物化正文；重复与缺失诊断已由 parse 生成并合并。
2. **frontmatter 解析**：读取 `Frontmatter` 节点，检查正文区间长度不超过 `doc_model/metadata.rs` 定义的 `MAX_METADATA_BYTES`；按 `FrontmatterFormat` 使用 YAML 或 TOML 解析为 protocol `Value` 对象。超限、格式非法或根不是对象时产生 `doc_model.*` 诊断，`frontmatter` 置空并保留 `frontmatter_span`，原文仍由 `SourceMap` 保存；单个字段值无法转换为合法 `Value` 时产生诊断并省略该字段。frontmatter 不进入主块树。
3. **元数据抽取**：从 frontmatter 读取候选标题、原始标签与生命周期字段，调用 core 的 `TagSet::classify(&raw_tags)` 与 `DocumentLifecycle::normalize(state, reviewed_at, owner)`；标题优先取非空 frontmatter 标题，其次取首个标题的纯文本（在标题构建时物化后回填）；保留 `frontmatter` 原值与 `frontmatter_span`。frontmatter 缺失或非法时 metadata 使用空标题、空标签、`Unknown` 生命周期与空 map。
4. **块树构建**：显式栈遍历 AST，按块树前序顺序分配 `BlockId` 并构建 `DocBlock`。列表、引用、callout、表格、脚注定义维护容器栈；代码块、HTML 与 MathBlock 保留源码区间；代码语言通过 `info_string_text` 取首个 token 物化为 `Option<String>`；callout 的 `kind` 与可选 `title` 通过 `plain_text` 物化为字符串；Mermaid 代码块与 MathBlock 创建 `MediaKind::Mermaid`/`Formula` 的 `MediaNode` 并生成 `BlockKind::Media`；仅含单个图片节点的段落折叠为 `BlockKind::Media`（`Image`），同时为图片创建 `MediaNode` 与可解析目标的 `DocLink`，其余图片保留在行内。frontmatter 与链接引用定义不进入主块树；顶层脚注定义提升到 `footnotes`。
5. **行内扁平化**：遍历段落、标题与表格单元格的行内 AST，维护样式栈与链接栈；进入强调、强、删除线和代码时组合 `TextStyle`；进入 `Link` 时解析目标，可解析则创建 `DocLink` 并分配 `LinkId`、将当前链接压栈，缺失定义时不创建 `DocLink` 并按普通文本降级；`Autolink`、`WikiLink` 创建 `DocLink`；图片与行内公式创建 `MediaNode`（图片同时创建可解析目标的 `DocLink`）；脚注引用按首次出现顺序编号；文本节点切分 `DocSpan` 并合并相邻相同样式/链接片段。标题同时物化纯文本用于大纲、锚点与标题回退。
6. **抽取与收口**：标题生成 `OutlineNode` 与唯一锚点并追加 `doc_model.duplicate_anchor` 诊断；引用链接解析定义表并生成目标/锚点区间；脚注引用关联定义并给已引用定义写入 `number`，未被引用的定义保持 `None`；收集媒体、链接与诊断；合并 parse 诊断与构建诊断；删除 AST。
7. **不可变冻结**：返回 `DocModel`，其后续不可修改；`DocModel` 只持有 `Arc<SourceMap>`、块树、行内片段、抽取结果与诊断。

构建约束：

- `block_stack`、`inline_style`、`inline_link` 与各收集器构成私有 `DocModelBuilder`；收口阶段检查不变量，例如块栈不平衡、`BlockId` 冲突、块内容与种类不匹配、AST 属性缺失或脚注编号引用缺失返回 `DocModelError`。
- 内容问题以 `DocDiagnostic` 返回并继续生成可用模型；只有内部不变量破坏才返回 `Err(DocModelError)`。`SourceMap`/helper 返回的 `SourceError` 通过 `DocModelError::Source` 传播。
- 正文文本不在 `DocBlock`/`InlineItem` 中物化；标题、大纲标题、标签、生命周期、frontmatter、callout 种类/标题、代码语言、锚点等语义属性在构建时物化。
- `DocModelBuilder` 不读取工作区配置、不执行标签注册表校验、不分类链接、不读取文件。

### 5.3 元数据、锚点、脚注、链接与媒体

- **标题与元数据**：frontmatter 键名常量集中在 `doc_model/metadata.rs`。当前约定 `title` 读取字符串；`tags` 读取字符串或字符串数组；`lifecycle` 读取状态字符串，`reviewed_at` 读取可构造为 protocol `Timestamp` 的规范 RFC 3339 UTC 字符串，`owner` 读取字符串。字段类型不符或 `reviewed_at` 非法时产生 `doc_model.metadata_invalid` 诊断并忽略该字段；`reviewed_at` 合法值交给 core 按原值保留。`TagSet::classify` 返回的 `ignored_builtin` 不写入 `DocMetadata`，server 可基于保留在 `frontmatter` 中的原始值生成标签冲突诊断；未注册标签诊断由 server 结合 `[tags].custom` 生成，render 不生成标签注册表诊断。
- **锚点**：规则集中在 `doc_model/anchor.rs`：
  - 标题文本先经 `plain_text`/`code_span_text` 物化为纯文本，换行与折叠空白转为空格并去除首尾空白；
  - 空白转 `-`；ASCII 字母转小写；删除不适合锚点的标点；保留 CJK 与其他 Unicode 字母、数字、`-` 与 `_`；
  - 连续 `-` 合并并去除首尾 `-`；结果为空时使用固定占位 `section`；
  - 使用文档级已占用集合去重：候选冲突时依次尝试 `-2`、`-3` 等后缀直到未占用，保证与已有标题（包括本身带后缀的标题）不冲突；追加后缀时产生 `doc_model.duplicate_anchor` 诊断；
  - `OutlineNode` 保存 title、level、anchor、block_id 与源码 span；index/server 复用同一结果，不重新生成锚点。
- **脚注**：`FootnoteRef.number` 按第一次引用顺序分配，缺失定义也占用编号并保留原始标签；缺失定义产生诊断，行内以 `[^label]` 原文降级显示，不生成脚注区条目。`FootnoteDefinition` 的 blocks 被收集到 `footnotes`，被引用定义获得对应 `number`，未被引用的定义 `number = None` 且仍保留在 `footnotes`；layout 仅输出 `number = Some` 的定义并按编号排序。
- **链接**：引用链接通过定义表将 `Reference` 转为目标与标题区间；缺失定义保留原文标签降级显示，不创建 `DocLink`。`DocLink.anchor` 保存 `#fragment` 中片段文本的区间（不含 `#`，用于纯锚点链接与文档链接片段）；`target` 保存完整目标区间（含片段）；`source_span` 指向使用位置。最终 `Document`/`Resource`/`External`/`Unresolved` 分类由 server/index 完成。
- **媒体**：
  - 行内与块数学公式生成 `MediaKind::Formula`，Mermaid 代码块生成 `MediaKind::Mermaid`，图片生成 `MediaKind::Image`。
  - `MediaNode.source` 指向公式内容或 Mermaid 代码内容；`target` 指向图片目标区间（引用图片缺失定义时为 `None`）；`alt` 指向图片替代文本区间；`span` 指向整个媒体语法范围。
  - `MediaId` 按首次遇到顺序分配并索引 `media`；重复引用同一图片路径仍为独立节点，资源去重由 server/media 完成。
  - doc-model 不读取图片尺寸、不加载远程资源、不生成公式或图表资源；图片无法识别或媒体节点无法分类时产生 `doc_model.media_unsupported` 诊断并降级为文本。
- **HTML**：块与行内 HTML 保留原始区间，默认以原文展示，由 layout 应用代码或次要样式；不执行脚本、不转义为正文、不加载资源。无法表示的 HTML 字符按控制字符或物理限制规则使用占位并产生 layout 诊断。

## 6 Layout 实现

### 6.1 输入与 `MediaMetrics`

```rust
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PixelSize {
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CellMetrics {
    pub width_px: u32,
    pub height_px: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MediaFallback {
    Text(String),
    Source(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MediaMetric {
    pub kind: MediaKind,
    pub intrinsic: Option<PixelSize>,
    pub displayable: bool,
    pub fallback: Option<MediaFallback>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MediaMetrics {
    pub cell: Option<CellMetrics>,
    pub entries: BTreeMap<MediaId, MediaMetric>,
}

pub fn layout(
    model: &DocModel,
    width: u32,
    media: &MediaMetrics,
) -> Result<DocLayout, LayoutError>;
```

- `width` 为终端 Cell 宽度；`width == 0` 返回 `LayoutError::ZeroWidth`，由 server/view 处理为非法视口或重新布局。
- `MediaMetrics` 由 server/media 填充，按 `MediaId` 提供媒体的类型、固有像素尺寸、是否可显示与 fallback；缺失条目或尺寸时 layout 使用固定占位。`MediaMetric.kind` 应与 `DocModel.media` 中的节点类型一致；不一致时产生 `layout.media_unsupported` 诊断并按不可显示条目处理，走 fallback 文本路径。
- `cell` 给出终端 Cell 像素尺寸，用于把图片固有像素换算为预留行数；缺失或宽高为 0 时使用 `layout/media.rs` 中的固定 Cell 尺寸常量。`PixelSize` 宽高为 0 视为无效尺寸，按缺失尺寸处理。
- `MediaFallback` 在 render 内部定义，server 投影到 protocol View 的对应类型。fallback 选择链固定为：server/media 将降级内容填入 `MediaMetrics`/`MediaMetric.fallback`，layout 将其解析为普通文本行或写入 `LayoutMedia.fallback`，view 复制到 `RenderMedia.fallback`。
- `MediaMetric.displayable = false` 或媒体无法显示时，metric 的 `fallback` 优先作为回退文本；缺失时 layout 按媒体类型生成默认回退：`Formula`/`Mermaid` 取 `MediaFallback::Source` 原始源码，`Image` 取替代文本与目标的文本组合（`MediaFallback::Text`），仍无法生成时使用固定占位文本。回退内容按普通文本布局并保留来源 `block_id` 与源码位置，不登记媒体预留区。

### 6.2 布局模型

```rust
pub struct DocLayout {
    pub width: u32,
    pub lines: Vec<LayoutLine>,
    pub total_lines: u32,
    pub media: Vec<LayoutMedia>,
    pub diagnostics: Vec<LayoutDiagnostic>,
    pub source_index: SourceIndex,
}

pub struct LayoutLine {
    pub block_id: BlockId,
    pub kind: LineKind,
    pub display_width: u32,
    pub source_span: Option<SourceSpan>,
    pub spans: Vec<LayoutSpan>,
    pub media: Option<MediaId>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum LineKind {
    Text,
    Code,
    TableRow,
    Rule,
    Media,
    Blank,
}

pub struct LayoutSpan {
    pub text: String,
    pub display_width: u32,
    pub style: ResolvedStyle,
    pub link: Option<LinkId>,
    pub source_span: Option<SourceSpan>,
}

pub struct ResolvedStyle {
    pub token: StyleToken,
    pub emphasis: bool,
    pub strong: bool,
    pub strikethrough: bool,
    pub code: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum StyleToken {
    Text,
    Muted,
    Accent,
    Link,
    Code,
    Heading(u8),
    Quote,
    TableHeader,
    Marker,
    Success,
    Warning,
    Danger,
    DiagnosticError,
    DiagnosticWarning,
    DiagnosticInfo,
}

pub struct LayoutMedia {
    pub media_id: MediaId,
    pub columns: u32,
    pub rows: u32,
    pub source_span: SourceSpan,
    pub fallback: Option<MediaFallback>,
}

pub struct LayoutDiagnostic {
    pub code: String,
    pub severity: Severity,
    pub message: String,
    pub span: Option<SourceSpan>,
    pub related: Vec<SourceSpan>,
}
```

- `LayoutSpan.text` 是布局阶段物化的渲染文本；`display_width` 由布局按 Unicode 显示宽度计算；view 复制两个字段而不重算。
- `SourceSpan` 使用 protocol 基础位置类型，由 `SourceMap` 在布局输出阶段转换；内部处理仍使用 `ByteSpan`。转换失败通过 `LayoutError::Source` 传播。
- `LayoutLine.display_width` 始终不超过 `DocLayout.width`；`DocLayout.total_lines` 等于 `lines.len()` 且不大于 `u32::MAX`，否则返回 `LayoutError::LineCountOverflow`。
- `LineKind::Media` 行的 `media = Some(media_id)`、`spans` 为空；其他行的 `media = None`。`LineKind::Blank`、`display_width = 0`、空 spans；view 投影为空文本行。
- `LayoutMedia` 表达媒体预留区域；`fallback` 保持从 `MediaMetrics` 解析出的最终降级内容（未提供时为 `None`），供 view 复制与 server 投影。`LayoutMedia.source_span` 为对应 `MediaNode.span` 转换后的源码区间。
- `StyleToken` 到 protocol `style_token` 的映射由 server 完成：`Heading(level)` 映射为 `heading{level}`（level 限定 `1..=6`），其余变体按 snake_case 名称映射（`TableHeader → table_header`，诊断 token 同理）。`ResolvedStyle.token` 承载基础语义角色，`ResolvedStyle.code` 仅表示行内代码修饰；代码块由 `StyleToken::Code` 表达且行内 `code` 修饰为 `false`。各块上下文到基础 token 的优先级为：代码块 `Code`、标题 `Heading(level)`、表头 `TableHeader`、引用 `Quote`、列表标记 `Marker`、普通链接 `Link`、其余 `Text`；链接、强调、加粗、删除线与行内代码修饰叠加在所选基础 token 上，不压成单一颜色。

### 6.3 宽度、字素簇与断行

- 文本按 Unicode 扩展字素簇分割，字素簇是断行、硬断与宽度计算的最小原子；显示宽度按完整字素簇计算，CJK、全角标点、组合字符、emoji、ZWJ 序列与零宽字符按终端列宽处理，不按标量逐个累加。零宽字符并入前一字素簇，位于文本开头时并入后一字素簇。
- Tab 展开到固定 tab stop（由 `layout/width.rs` 的常量定义，不随终端变化）；不可打印控制字符替换为 `U+FFFD` 并生成 `layout.control_character` 诊断。源码 Tab 在 `SourceMap` 中仍计 1 个源码列。
- 断行机会：
  - 空白字符处；
  - CJK 字符之间；
  - 合法标点前后；
  - 列表、引用、表格单元格的边界。
- 断行采用确定性的贪心策略：在宽度内取最大可容纳前缀；全角收尾标点不离行首，起始标点不离行尾；连续标点整体移动，不拆字素簇。
- 长 URL、长单词、长标识符等没有断行机会的片段在字素簇边界硬断，并生成 `layout.hard_break` 诊断；续行沿用当前块的缩进或前缀，硬断位置同步写入 `SourceIndex`。
- 极窄宽度：先压缩装饰、缩进与前缀以保证内容列；单个字素簇显示宽度仍大于可用宽度时用 `U+FFFD` 占位并生成 `layout.physical_limit` 诊断，占位宽度不超过可用列；不静默截断其他内容。
- 源码列与显示列分离：源码位置由 `TextSourceMap`/`SourceMap` 回溯到原子的源码区间；显示宽度只用于终端 Cell 排布。布局行与 `LayoutSpan` 的 `source_span` 按原子映射源区间生成，纯装饰前缀可为 `None`。

### 6.4 行构建与块布局

内部布局流程使用私有的行构建器（`RowBuffer`）与块布局状态：

1. 将 `DocSpan` 通过 `SourceMap` 物化为文本，按字素簇切成带 `display_width`、源码位置、样式与链接的原子片段；单次 layout 调用内按 `ByteSpan` 缓存规范化文本。
2. 根据块类型与嵌套上下文写入前缀、缩进和样式，按宽度填充当前行，遇到断行机会或溢出时生成新 `LayoutLine`。
3. 每行同步写入 `block_id`、`kind`、`display_width`、`source_span`（行覆盖的源码区间）、spans 与 `media` 引用；续行共享原 `block_id`，续行的 `source_span` 指向该行实际覆盖的源码子区间。
4. 布局诊断与实际位置同步记录到 `LayoutDiagnostic`；`SourceIndex` 同步写入行起点、行区间与源码行范围。

块规则：

- **段落与标题**：按行内片段断行；标题层级映射 `Heading(level)` 样式；空标题、空白段落和超长标题继续生成布局行。块间距以空行表达，连续空行合并为单行，段首段尾不附加多余空行；块间空行的 `block_id` 取前一个块，`source_span` 为 `None`。
- **列表**：标记参与首行缩进，续行按内容起点悬挂缩进；有序编号宽度按同级最大编号（由 `start` 与本级数量计算，使用受检算术）计算；嵌套列表逐层缩进；任务列表在标记后附加 `[x]`/`[ ]` 勾选状态，非任务项不附加；窄宽度先压缩标记与缩进。
- **引用与 callout**：引用使用前缀与缩进；callout 生成类型/标题行（使用 `Callout.kind` 与可选 `title`），标题独占一行并按内部块布局；窄宽度先压缩装饰。
- **代码块**：保留原始空白、缩进与换行，使用 `StyleToken::Code`；超宽代码行按字素簇软换行并产生 `layout.code_wrap` 诊断，续行保持代码块缩进；不可断 token 硬断并产生 `layout.hard_break` 诊断；不进行语法高亮；Tab 展开、控制字符按统一规则处理；内容末尾的单个换行符不产生额外空行。
- **表格**：
  1. 计算每列最小宽度，取表头与单元格中最长的不可断片段，并计入列间最小分隔宽度；
  2. 先满足各列最小宽度，再把剩余宽度按各列内容自然宽度与最小宽度的差值比例分配，余数按列序分配；列宽压缩到自然宽度以下时产生 `layout.table_compressed` 诊断；
  3. 单元格内容按列宽换行，行高取该行最高单元格，续行保持单元格缩进；
  4. 按表头对齐方式在列宽内进行左/中/右对齐；
  5. 最小宽度总和（含分隔宽度）超过可用宽度时转为堆叠/键值布局，列标题作为字段名，记录 `layout.table_stacked` 诊断；
  6. 堆叠布局按表格行分组，每列输出字段标签行与值行：字段标签使用对应表头 `TableCell` 文本、`StyleToken::TableHeader`、表头单元格 `BlockId` 与源码 span；值行使用数据 `TableCell` 的 `BlockId`、源码 span 与行内样式并按可用宽度换行；
  7. 正常表格行 `LayoutLine.block_id` 使用 `TableRow` 的 `BlockId`，`LayoutSpan.source_span` 保留各 `TableCell.span`，表头 spans 使用 `StyleToken::TableHeader`；
  8. 不横向滚动，不截断单元格内容；表格堆叠后的所有行写入 `SourceIndex`。
- **分隔线**：生成一行横向字符，`LineKind::Rule`，宽度取当前布局宽度；极窄宽度下收缩或省略装饰并记录 `layout.decoration_omitted` 诊断。
- **脚注**：主文档后生成脚注区，仅输出 `FootnoteBlock.number` 为 `Some` 的定义，按编号升序排序，脚注内容使用其 `blocks` 递归布局。
- **HTML**：块与行内 HTML 以原始文本布局，使用 `StyleToken::Code` 或 `StyleToken::Muted`；不加载资源、不执行脚本；无法表示的字符按控制字符或物理限制规则使用占位并产生诊断。
- **空行**：生成 `LineKind::Blank`、`display_width = 0`、空 spans 与 `source_span = None`；块内空段落可保留其 `block_id` 与源码 span，块间空行使用前一块 `BlockId`；view 投影为空文本行。

### 6.5 媒体布局

媒体布局由 `layout::media` 实现，消费 `MediaNode`、`MediaMetrics` 与当前可用宽度：

- **可显示媒体预留**：`MediaMetric` 存在且 `displayable = true`（或条目缺失时按固定占位处理）时生成媒体预留区域：
  - 预留区域宽度不超过可用宽度且至少 1 列，行数至少 1；每行生成 `LineKind::Media`、`media = Some(media_id)`、空 spans 与 `display_width = columns`；所有预留行共享所属块的 `block_id` 与 `source_span = LayoutMedia.source_span`；登记一条 `LayoutMedia`。
  - `LayoutMedia.fallback` 复制 `MediaMetric.fallback`；`columns`/`rows` 为最终预留 Cell 尺寸；`layout.media` 按布局中媒体出现顺序排列。
- **按类型的预留尺寸**：
  - 公式与 Mermaid：使用固定预留高度常量并按可用宽度缩放列数；行内公式使用较小的固定占位高度/列数常量，Mermaid 使用块级固定高度；
  - 图片：`intrinsic` 与 `cell` 均有效时按 `ceil(width_px / cell_width_px)` 与 `ceil(height_px / cell_height_px)` 计算自然预留列/行并保持原始比例；自然列数超过可用宽度时按比例缩小到可用宽度（行数取整且至少 1）并产生 `layout.media_scaled` 诊断；`intrinsic` 缺失或 `cell` 缺失/无效时使用固定占位常量；仅当不可缩放（固定占位）的列数超过可用宽度而被裁剪时产生 `layout.media_clipped` 诊断；
  - 所有固定常量集中在 `layout/media.rs`，不依赖终端或环境。
- **不可显示与回退**：
  - `displayable = false`、媒体无法显示或类型不匹配时，不登记 `LayoutMedia`、不生成 `LineKind::Media` 行，也不在 view 生成 `RenderMedia`；使用 6.1 的 fallback 解析规则按普通文本布局，保留来源 `block_id`、`StyleToken` 上下文与源码位置，并产生 `layout.media_fallback` 诊断（类型不匹配时同时产生 `layout.media_unsupported`）；
  - 块级媒体的回退内容作为普通文本块在当前位置输出；行内媒体（如行内公式）的回退内容作为行内文本插入当前行内流，随段落正常断行；
  - 无法生成任何回退文本时使用固定占位文本（按媒体类型区分），同样保留源码位置与 `block_id`。
- **行内可显示媒体**：由于媒体行要求空 spans 且 `LayoutLine.media` 为单值，行内可显示媒体在当前位置结束当前文本行，按块内位置输出独立媒体预留行，随后从新的文本行继续后续行内片段；预留行仍使用包含该媒体的块 `block_id`。
- **源码区间**：预留行与回退行都映射到 `MediaNode.span` 的源码区间；媒体源码位置写入 `SourceIndex`。
- **诊断触发**：`layout.media_scaled`（按宽度缩放）、`layout.media_clipped`（不可缩放预留被裁剪）、`layout.media_fallback`（使用回退文本）、`layout.media_unsupported`（类型不匹配或媒体类型无法表示，走回退文本路径）。媒体就绪只由 server 更新 View 描述，不重新布局。

### 6.6 `SourceIndex`

```rust
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct LineRange {
    pub start: u32,
    pub end: u32,
}

pub struct SourceIndex {
    pub line_starts: Vec<Option<SourcePosition>>,
    pub line_spans: Vec<Option<SourceSpan>>,
    pub span_lines: Vec<Option<LineRange>>,
}

impl SourceIndex {
    pub fn line_for_source(&self, position: SourcePosition) -> Option<u32>;
    pub fn source_range_for_line(&self, line: u32) -> Option<SourceSpan>;
    pub fn lines_for_source(&self, span: SourceSpan) -> Option<LineRange>;
}
```

- `LineRange` 是 0-based 布局行半开区间 `[start, end)`。
- `line_starts`、`line_spans` 与 `DocLayout.lines` 等长：`line_starts[i]` 是该布局行源码区间起点，`line_spans[i]` 是该行覆盖的源码区间；`LayoutLine.source_span` 为 `None` 的空行与纯装饰行的两个槽位均为 `None`（块间空行即属此类）。`source_range_for_line(line)` 按 0-based 布局行索引返回 `line_spans[line]`，越界返回 `None`。
- `span_lines` 长度等于源码 `line_count()`，以 0-based 源行下标（`SourcePosition.line - 1`）存储覆盖该源码行的布局行范围；无布局行覆盖的源行（如 frontmatter、引用定义）为 `None`。范围表示该源行触及的最小布局行起点到最大布局行终点（半开）。
- `SourceIndex` 由 layout 在断行时同步构建；续行、硬断、缩进、表格堆叠与媒体占位/回退都写入对应映射。`line_starts` 与 `line_spans` 来源一致，布局行生成时同时更新 `span_lines`。
- `line_for_source(position)` 按 `(line, column)` 顺序查找包含该位置的首个布局行：非空行区间按半开区间 `start <= position < end` 判定，零宽区间按位置相等判定；多个行区间匹配时返回索引最小者，无匹配返回 `None`。
- `lines_for_source(span)`：零宽 span 通过 `line_for_source(span.start)` 返回单行范围 `[line, line + 1)`；非零 span 先确定覆盖的源行范围（结束位置位于后一行第 1 列时排除该末行），合并这些源行 `span_lines` 中的非空布局行范围；没有任何布局行覆盖时返回 `None`。返回的连续行范围供 server 定位搜索命中并选择视口起点。
- 索引只包含经 `SourceMap` 校验的有效源码位置与区间，不包含越界位置；所有映射在 layout 成功返回前完成。

## 7 View 实现

### 7.1 输入与输出模型

```rust
pub struct ViewInput<'a> {
    pub document: DocumentPath,
    pub version: DocumentVersion,
    pub viewport: Viewport,
    pub doc_model: &'a DocModel,
    pub layout: &'a DocLayout,
}

pub struct RenderView {
    pub document: DocumentPath,
    pub version: DocumentVersion,
    pub viewport: Viewport,
    pub total_lines: u32,
    pub lines: Vec<RenderLine>,
    pub media: Vec<RenderMedia>,
    pub diagnostics: Vec<RenderDiagnostic>,
}

pub struct RenderLine {
    pub block_id: BlockId,
    pub kind: RenderLineKind,
    pub display_width: u32,
    pub source_span: Option<SourceSpan>,
    pub media_id: Option<MediaId>,
    pub spans: Vec<RenderSpan>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum RenderLineKind {
    Text,
    Code,
    TableRow,
    Rule,
    Media,
}

pub struct RenderSpan {
    pub text: String,
    pub display_width: u32,
    pub style: RenderStyle,
    pub link: Option<LinkId>,
    pub anchor: Option<AnchorId>,
    pub source_span: Option<SourceSpan>,
}

pub struct RenderStyle {
    pub token: StyleToken,
    pub emphasis: bool,
    pub strong: bool,
    pub strikethrough: bool,
    pub code: bool,
}

pub struct RenderMedia {
    pub media_id: MediaId,
    pub kind: MediaKind,
    pub reserved: MediaExtent,
    pub source_span: Option<SourceSpan>,
    pub alt: Option<String>,
    pub fallback: Option<MediaFallback>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct MediaExtent {
    pub columns: u32,
    pub rows: u32,
}

pub struct RenderDiagnostic {
    pub severity: Severity,
    pub code: String,
    pub message: String,
    pub source_span: Option<SourceSpan>,
    pub related: Vec<SourceSpan>,
}

pub fn render_view(input: ViewInput<'_>) -> Result<RenderView, ViewError>;
```

- `RenderStyle` 与 `ResolvedStyle` 字段一致，保留 token 与修饰标志组合；server 将 `StyleToken` 展开为 protocol `style_token` 与修饰字段，不把组合压成单一颜色。
- `RenderLineKind` 不包含 `Blank`；layout 的 `LineKind::Blank` 投影为 `kind = Text`、`spans` 为空、`display_width = 0` 的空行。
- `RenderSpan.anchor` 来自 `DocModel.outline` 的 `block_id → AnchorId` 映射，仅标题块片段携带；正文链接继续保留 `LinkId`，由 server/index 生成 `ViewLink`。
- `RenderMedia.alt` 通过 `DocModel.media` 的 `alt` 区间与 `SourceMap` 物化为文本；`fallback` 从 layout 的 `LayoutMedia.fallback` 复制，其来源是 server/media 提供的 `MediaMetrics`；`source_span` 复制 `LayoutMedia.source_span`；`kind` 来自 `DocModel.media`。server 可在协议投影时补充媒体 `state` 与 `actual`，不改变 `reserved`。

### 7.2 视口切片与投影

```rust
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ViewError {
    #[error("viewport width does not match layout width")]
    WidthMismatch,
    #[error("viewport width is zero")]
    InvalidViewport,
}
```

- 参数校验顺序：
  1. `viewport.width == 0` 返回 `ViewError::InvalidViewport`；
  2. `viewport.width != layout.width` 返回 `ViewError::WidthMismatch`；
  3. `start_line` 与 `height` 为无符号值；越界 `start_line` 与 `height = 0` 不是错误。
- 切片范围：`start_line .. min(start_line.saturating_add(height), total_lines)`；`start_line >= total_lines` 或 `height = 0` 时返回空行列表，`total_lines` 保持不变。
- 行投影：
  - 原样复制 `block_id`、`kind`、`display_width`、`source_span` 与 `media_id`；
  - `LineKind::Blank` 按空文本行映射；其他行按 `LayoutLine.spans` 顺序投影 `RenderSpan`；
  - `RenderSpan.text`、`display_width`、`source_span`、`style` 与 `link` 原样复制，不改写内容；
  - 标题行内片段按 `block_id` 映射补充 `anchor`。
- 媒体投影：
  - 遍历当前视口行收集带 `media_id` 的行，按首次出现顺序去重；
  - 对每个可见媒体查找 `DocLayout.media` 中对应 `LayoutMedia`，生成 `RenderMedia`；
  - `kind` 从 `DocModel.media` 查找；`reserved` 由 `LayoutMedia.columns/rows` 构成 `MediaExtent`；`source_span` 来自 `LayoutMedia.source_span`；`alt` 从 `DocModel.media.alt` 物化；`fallback` 从 `LayoutMedia.fallback` 复制；
  - 视口外的媒体不进入 `RenderMedia`；已按 fallback 普通文本布局的媒体没有 media 行，因此不产生 `RenderMedia`。
  - `ViewInput` 约定 `doc_model` 与 `layout` 来自同一文档模型与宽度；违反配对导致查找缺失时不 panic，跳过对应条目。
- 诊断投影：
  - 合并 `DocModel` 诊断与 `LayoutDiagnostic`；`DocModel` 诊断通过 `SourceMap` 将 `ByteSpan` 转为 `SourceSpan`，转换失败时按无位置诊断处理；
  - 带源码位置的诊断按 `SourceIndex.line_for_source` 映射到布局行，布局行索引落在切片范围 `[start, end)` 内时返回；映射不到布局行的带位置诊断按文档级诊断处理；
  - 无位置的文档级诊断仅在 `viewport.start_line == 0`（视口包含文档起始行）时返回；
  - workspace 级 findings 不进入 `RenderView`；诊断严重度、code、message 与 `related` 位置原样保留。
- 视口切片只读现有布局行；不重新断行、不重新计算宽度、不缩放媒体、不改变表格结构；`RenderView` 按请求生成，缓存由 server 持有。

## 8 缓存键、所有权与确定性

### 8.1 缓存键

```rust
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct ParserVersion(pub &'static str);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct ParseOptionsVersion(pub u64);

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct DocModelKey {
    pub document_version: DocumentVersion,
    pub parser_version: ParserVersion,
    pub parse_options_version: ParseOptionsVersion,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct DocLayoutKey {
    pub doc_model_key: DocModelKey,
    pub width: u32,
}
```

- `ParserVersion` 由 render 定义常量 `PARSER_VERSION`；parser 或适配层语义改变时更新，不在运行时动态变化。
- `ParseOptionsVersion` 由 server 按解析选项配置提供并传入缓存键；render 不计算配置哈希，只保存和比较。
- `DocModelKey` 包含文档版本、parser 版本与解析选项版本；`DocLayoutKey` 追加布局宽度。
- 缓存键由 server 使用；parser/解析选项/文档版本变化使 `ParseOutput`/`DocModel` 失效；宽度变化使 `DocLayout` 失效；视口、主题、媒体就绪不触发布局。
- render 提供纯函数与键类型，不提供全局缓存、缓存淘汰或调度状态机。

### 8.2 所有权与内存

- `SourceMap` 以 `Arc` 在 `ParseOutput`、`DocModel`、布局与视图输入之间共享；AST 与 `DocModel` 不复制源码正文。
- `build_doc_model` 消费 `ParseOutput`，返回前释放 AST；`DocModel` 持有 `Arc<SourceMap>`、块树、行内片段、抽取结果与诊断。
- layout 在单次调用内可按 `ByteSpan` 缓存规范化文本，避免重复解码/规范化；该缓存不跨调用存活。
- `LayoutSpan.text` 是布局阶段物化的渲染文本；`RenderView` 复制当前视口片段。
- `DocModel`、`DocLayout` 与 `RenderView` 的构建结果不借用输入中的可变状态；`ViewInput` 只借用 `DocModel`/`DocLayout`。
- 相同源码、相同 `ParseOptions`、相同 `MediaMetrics`、相同宽度与视口产生相同 `ParseOutput`、`DocModel`、`DocLayout` 与 `RenderView`。

## 9 错误、可见性与实现约束

### 9.1 错误与诊断边界

```rust
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum SourceError {
    #[error("source too large: {size} bytes")]
    TooLarge { size: usize },
    #[error("invalid byte span: {start}..{end}")]
    InvalidSpan { start: u32, end: u32 },
    #[error("invalid source position: {line}:{column}")]
    InvalidPosition { line: u32, column: u32 },
    #[error("offset out of bounds: {offset}")]
    OutOfBounds { offset: u32 },
    #[error("offset is not a UTF-8 character boundary: {offset}")]
    NotCharBoundary { offset: u32 },
}

#[derive(Debug, thiserror::Error)]
pub enum DocModelError {
    #[error("unbalanced block stack")]
    UnbalancedBlockStack,
    #[error("duplicate block id: {id:?}")]
    DuplicateBlockId { id: BlockId },
    #[error("invalid content for block: {block:?}")]
    InvalidBlockContent { block: BlockId },
    #[error("invalid footnote reference: {label}")]
    InvalidFootnoteReference { label: String },
    #[error("invalid AST node: {node}")]
    InvalidAstNode { node: AstNodeId },
    #[error(transparent)]
    Source(#[from] SourceError),
}

#[derive(Debug, thiserror::Error)]
pub enum LayoutError {
    #[error("layout width must be greater than zero")]
    ZeroWidth,
    #[error("layout line count exceeds u32")]
    LineCountOverflow,
    #[error("invalid block tree at block: {block:?}")]
    InvalidBlockTree { block: BlockId },
    #[error(transparent)]
    Source(#[from] SourceError),
}

#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    #[error(transparent)]
    Parse(#[from] ParseError),
    #[error(transparent)]
    DocModel(#[from] DocModelError),
    #[error(transparent)]
    Layout(#[from] LayoutError),
    #[error(transparent)]
    View(#[from] ViewError),
}
```

- 内容级问题不返回阶段错误，统一进入对应诊断列表；fatal 错误只在输入/内部不变量无法继续时返回。
- 阶段错误归属：`parse` 返回 `ParseError`，`build_doc_model` 返回 `DocModelError`，`layout` 返回 `LayoutError`，`render_view` 返回 `ViewError`；`RenderError` 仅作为调用方组合四阶段错误时的汇总类型，不改变各阶段签名。
- 诊断归属：parse 生成语法、限制与定义/引用类诊断；doc-model 生成 frontmatter、元数据、锚点、媒体分类诊断并继承 parse 诊断；layout 生成布局调整与媒体诊断；view 不新增诊断，只按视口过滤并合并 `DocModel` 与 `LayoutDiagnostic`。`ParseError`、`DocModelError`、`LayoutError`、`ViewError` 只属于 render；server 将诊断转为协议 View 诊断，将 fatal 错误转为服务错误。
- 诊断 code 在各自模块集中定义，message 使用英文；Diagnostic 保留 `related` 位置与原始严重度；workspace 级 findings 由 health 提供，不进入 render。

### 9.2 公开导出与约束

- 公开导出：`parse`、`build_doc_model`、`layout`、`render_view`、`SourceMap`、`ByteSpan`、文本 helper 与 `MaterializedText`/`TextSourceMap`、`ParseOptions`、`ExtensionSet`、`ParseLimits`、`ParseOutput`、AST 节点与属性类型、`DocModel` 及相关块/行内/抽取/诊断类型、`DocLayout` 及相关布局类型、`ViewInput`、`RenderView` 及相关视图类型、`MediaMetrics`/`MediaMetric`/`PixelSize`/`CellMetrics`/`MediaFallback`、错误与 `Severity`、`ParserVersion`/`PARSER_VERSION`/`ParseOptionsVersion`/`DocModelKey`/`DocLayoutKey`。
- 内部 `comrak` 适配器、构建器状态、断行/表格/媒体分配辅助、文本映射内部表示与 `RowBuffer` 保持私有。
- 不实现文件 I/O、持久化、缓存持有、线程调度、终端颜色、Cell 栅格化、协议 DTO 与 serde。
- server 负责把 `BlockId` 投影为协议字符串、把 `MediaId` 映射为 `ResourceId`、把 `LinkId` 映射为 `ViewLink`、把 `StyleToken`/`Severity`/`MediaFallback`/`MediaExtent` 映射为协议类型、把 `DocModel` 媒体与 `MediaMetrics` 关联到媒体服务，并把 `RenderView` 投影为 protocol View。
