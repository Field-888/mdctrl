# MVP1 render 阶段设计

> 文档状态：评审中 · 最后复核：2026-12-23

**维护人**：Field-888

**参与**：ylgd0915（server 解析调度、缓存与 View 投影对接） · silkage15（View 消费、CJK 与终端栅格化）

**相关文档**：[foundation 阶段设计](README.md) · [protocol 阶段设计](protocol.md) · [core 阶段设计](core.md) · [MVP1 总体规划](../../README.md) · [MVP1 设计编写规范](../README.md) · [render 技术文档](../../../crates/mdctrl-render/README.md) · [render 实现](../../../crates/mdctrl-render/implementation.md) · [架构](../../../architecture.md) · [技术选型](../../../techStack.md)

**目录**

- [1 定位与管线](#1-定位与管线)
- [2 模块组织与依赖](#2-模块组织与依赖)
- [3 源码、位置与文本模型](#3-源码位置与文本模型)
- [4 parse 解析前端](#4-parse-解析前端)
- [5 DocModel 语义模型](#5-docmodel-语义模型)
- [6 layout 布局](#6-layout-布局)
- [7 view 视口投影](#7-view-视口投影)
- [8 缓存键、并发与错误](#8-缓存键并发与错误)
- [9 协作约定与验证](#9-协作约定与验证)

## 1 定位与管线

`mdctrl-render` 是 MVP1 的同步、确定、无副作用解析与布局库。它接收 Markdown 源文本、解析选项、布局宽度、视口和媒体指标，产出 `DocModel`、`DocLayout` 与 `RenderView`。文件读取、文档版本分配、缓存与调度、链接解析证据与最终 `LinkKind` 分类、媒体资源生成和 protocol 投影由 server/index 与 core 协作完成；终端颜色映射与 Cell 栅格化由 client 持有。render 只依赖 `mdctrl-core` 的元数据、标签与生命周期规则，以及 `mdctrl-protocol` 的基础值与 View 投影输入，不依赖 protocol 的 domain DTO，不实现 serde，也不读取文件、网络、系统时钟或环境变量。

```mermaid
flowchart LR
  Source["Markdown 源文本 + ParseOptions"] --> Parse["parse<br/>SourceMap + AST"]
  Parse --> Model["build_doc_model<br/>DocModel"]
  Model --> Layout["layout<br/>width + MediaMetrics"]
  Layout --> RenderView["render_view<br/>RenderView"]
  RenderView --> Server["server<br/>缓存、版本、链接解析证据、View 投影"]
  Server --> View["protocol View"]
  View --> Client["client<br/>主题与 Cell 栅格化"]
```

MVP1 的管线固定为四段，每段只消费上一段的结果：

| 阶段 | 输入 | 输出 | 归属与约束 |
| --- | --- | --- | --- |
| `parse` | `Arc<str>` 源码、`ParseOptions` | `ParseOutput`（`SourceMap`、AST、诊断） | 纯语法解析；comrak AST 在 parse 内转换完成后释放，render AST 随 `ParseOutput` 交给 `build_doc_model`，在 `build_doc_model` 返回前释放 |
| `build_doc_model` | `ParseOutput` | `DocModel` | 语义模型、元数据、大纲、锚点、原始链接、媒体节点与诊断；冻结后不可变 |
| `layout` | `&DocModel`、宽度、`MediaMetrics` | `DocLayout` | 按宽度生成布局行、源码索引与布局诊断；媒体在 MVP1 降级为普通文本行 |
| `render_view` | `ViewInput<'_>`（内含 `&DocModel`、`&DocLayout`、路径、版本与视口） | `RenderView` | 只做视口切片与投影；验证宽度一致，诊断按视口过滤 |

render 的纯函数管线保持确定性：相同源码、解析选项、宽度、媒体指标与视口得到相同的 `ParseOutput`、`DocModel`、`DocLayout` 与 `RenderView`。缓存键、缓存淘汰、解析线程池、文档版本、链接解析证据与协议投影由 server 负责，链接最终 `LinkKind` 由 core 的 `DocumentLink::classify` 完成，render 仅提供结果类型和缓存键类型。

## 2 模块组织与依赖

MVP1 的 `mdctrl-render` 按管线阶段组织模块，模块内部按模型、构建、布局和投影拆分。`comrak` 只在 `parse::adapter` 内出现，内部构建器、断行器、表格分配器和文本映射细节保持私有。

```text
crates/mdctrl-render/src/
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
    source_index.rs
    diagnostic.rs
  view/
    mod.rs
    model.rs
    projection.rs
    error.rs
```

MVP1 的媒体降级逻辑并入 `layout` 的文本行构建与块布局中，不单独建立 `layout/media.rs`；后续媒体阶段加入占位、缩放与资源描述时再拆分独立媒体模块。

| 模块 | 职责 | 主要公开类型 |
| --- | --- | --- |
| `error.rs` | 跨阶段错误与严重度 | `SourceError`、`Severity` 及阶段错误类型 |
| `keys.rs` | parser 版本与缓存键 | `ParserVersion`、`PARSER_VERSION`、`ParseOptionsVersion`、`DocModelKey`、`DocLayoutKey` |
| `source` | 源码所有权、字节区间与位置转换 | `ByteSpan`、`SourceMap`、`MaterializedText`、`TextSourceMap` 与文本 helper |
| `parse` | 解析选项、AST、comrak 适配与解析错误 | `ExtensionSet`、`ParseLimits`、`ParseOptions`、`ParseOutput`、`Ast`、`NodeKind`、`NodeAttributes`、`LinkTarget`、`ParseDiagnostic`、`ParseError` |
| `doc_model` | 语义模型、构建、元数据、锚点与诊断 | `DocModel`、`BlockId`、`MediaId`、`LinkId`、`DocBlock`、`InlineItem`、`DocMetadata`、`OutlineNode`、`DocLink`、`MediaNode`、`DocDiagnostic`、`DocModelError` |
| `layout` | 布局模型、宽度、断行、表格与源码索引 | `MediaMetrics`、`MediaMetric`、`MediaFallback`、`DocLayout`、`LayoutLine`、`LayoutSpan`、`SourceIndex`、`ResolvedStyle`、`LayoutDiagnostic` |
| `view` | 视口切片与行/片段投影 | `ViewInput`、`RenderView`、`RenderLine`、`RenderLineKind`、`RenderSpan`、`RenderStyle`、`RenderDiagnostic`、`ViewError` |

模块依赖保持单向：`source` 依赖 `error` 与 protocol 位置类型；`parse` 依赖 `error`、`source` 与 `comrak`；`doc_model` 依赖 `error`、`source`、`parse`、core 的 `TagSet`/`DocumentLifecycle`、protocol 的 `Value`/`Timestamp`/`AnchorId` 与 YAML/TOML 解析库；render 只提取原始链接目标与锚点区间，不依赖 core 的链接分类类型；`layout` 依赖 `error`、`source`、`doc_model`、protocol 位置类型与 Unicode 字素簇/显示宽度库；`view` 依赖 `error`、`source`、`doc_model`、`layout` 与 protocol 的 `DocumentPath`/`DocumentVersion`/`Viewport`/`SourceSpan`/`AnchorId`。`keys` 依赖 protocol 的 `DocumentFingerprint` 与标准库，不依赖 `doc_model` 或 `parse`。

依赖选型按 workspace 统一版本与 feature 管理，设计阶段列出候选与约束，实施前按 `AGENTS.md` 完成人工确认并锁定版本：

| 依赖 | 用途 | 版本 / feature | 许可证 | 体积 / 平台影响 | 回退 |
| --- | --- | --- | --- | --- | --- |
| `comrak` | Markdown 解析前端 | 0.59 系列（桌面核查基线 0.59.0）；关闭默认 features，按 `ExtensionSet` 启用扩展 | BSD-2-Clause | 编译体积中等，纯 Rust，Ubuntu-24.04 LTS 可用 | 保留 `NodeKind` 适配层，切换 `markdown`/`pulldown-cmark` 或自建解析适配 |
| `unicode-width`、`unicode-segmentation` | 字素簇切分与终端显示宽度 | 与 clients 使用相同主版本，由 workspace 统一锁定 | MIT OR Apache-2.0 | 小，纯算法/宽度数据 | 固定宽度表与简化字素簇策略 |
| YAML/TOML 解析库 | frontmatter 解析为 protocol `Value` | TOML 拟纳入 workspace 统一版本的 `toml` 1.2 系列；YAML 在实施前从 `serde_yaml_ng`/`serde_yml` 等 MIT/Apache 维护实现中选定并人工确认 | MIT OR Apache-2.0（候选） | 解析库体积中等，纯 Rust；只出现在 `doc_model::metadata` 内部 | 仅解析 TOML frontmatter，YAML 解析失败转为诊断并保留原文 |
| `thiserror` | 阶段错误定义 | 复用 workspace 统一版本 | MIT OR Apache-2.0 | 编译期宏开销小，运行时无额外依赖 | 手工实现 `Display`/`Error` |
| 测试依赖（`proptest`、`insta` 等） | 宽度、断行、解析与快照测试 | 仅 `dev-dependencies`，复用 workspace 版本 | MIT OR Apache-2.0 / Apache-2.0 | 不进入发布产物 | 标准测试与手写快照辅助 |

`lib.rs` 导出各阶段入口、模型/诊断类型、文本 helper、`MediaMetrics` 与缓存键；内部 builder、comrak 适配、断行与表格分配实现不进入公共 API。render 不向公共 API 暴露 serde 类型、外部 parser 类型或第三方解析库错误。

## 3 源码、位置与文本模型

render 的位置体系围绕 `SourceMap` 建立。`ByteSpan` 是原始源码字节的半开区间 `[start, end)`，构造时校验 `start <= end`；`SourceMap` 持有唯一的 `Arc<str>` 源码与行起点，提供切片、字节偏移与 1-based 行列转换、行范围查询。`SourceMap` 构造时检查源码长度可由 `u32` 表示并扫描 LF 建立行起点；CRLF 以 LF 作为行结束标记，按一个换行处理；开头 UTF-8 BOM 保留在原源码中，`content_start` 指向 BOM 之后的 Markdown 内容起点，BOM 不参与可定位内容与列计数。

源码列与终端显示列严格分离：`SourcePosition` 的行号与列号从 1 开始，列按 Unicode 标量计数，CJK、全角标点在源码列中各计 1 列，Tab 按 1 个源码列计；`display_width` 由 layout 按字素簇和 Unicode 显示宽度计算。搜索命中、诊断、跳转和编辑定位使用源码位置，终端排布使用显示宽度。

```mermaid
flowchart LR
  Bytes["ByteSpan<br/>原始源码字节 0-based"] --> Position["SourcePosition / SourceSpan<br/>1-based 标量列，结束端开后"]
  Position --> SourceMap["SourceMap<br/>offset / position / line_range"]
  Bytes --> LayoutLine["布局行<br/>start_line 0-based"]
  LayoutLine --> SourceIndex["SourceIndex<br/>源码位置 ↔ 布局行"]
  LayoutLine --> Viewport["Viewport.start_line<br/>由 server 根据源码定位选择"]
  LayoutLine --> Width["display_width<br/>以终端 Cell 计"]
  Width --> Cells["client Cell Grid"]
```

parser、doc-model 和索引内部使用 `ByteSpan`；layout 在断行、缩进、硬断、表格堆叠时同步建立 `SourceIndex`，用于 `line_for_source`、`source_range_for_line` 与 `lines_for_source`；view 输出 `SourceSpan`；server 用 `SourceIndex` 选择实际视口起点；client 以 `display_width` 栅格化。这样源码位置在所有阶段保持可回溯，窄终端折行也不会丢失原始定位。

文本处理集中在无状态 helper 中，接收 `&SourceMap` 与 `ByteSpan`，返回 `MaterializedText { text, source_map }`；`normalize_label` 是例外，接收 `&str` 并返回归一化后的 `String`。归一化改变长度或逐字符映射时生成 `TextSourceMap` 记录规范化字节边界到源码字节偏移的对应关系，否则 `source_map` 为 `None`。

| helper | 行为 |
| --- | --- |
| `plain_text` | 解码 HTML 实体与反斜杠转义，把 CRLF/LF 归一化为 LF |
| `code_span_text` | 行结束符折叠为空格，处理行内代码首尾空格，保留内部连续空格 |
| `link_target_text` | 解码转义与实体，保留链接目标文本 |
| `info_string_text` | 解码转义并保留 info string，语言标识取首个空白分隔 token |
| `raw_text` | 保留 HTML、公式与 frontmatter 原文，不做语义解码 |
| `normalize_label` | 折叠空白、去除首尾空白并按 Unicode 小写归一化，用于链接/脚注引用匹配 |

`link_target_text` 是 server 取得链接目标文本的唯一入口，签名为：

```rust
pub fn link_target_text(source: &SourceMap, span: ByteSpan) -> Result<MaterializedText, SourceError>;
```

`DocLink` 只保存字节区间，离开对应的 `SourceMap` 就无法还原文本。server 在仍持有 `Arc<DocModel>` 时，用 `DocModel.source_map` 物化 `target` 与 `anchor`，并把 `source_span` 换算为 `SourceSpan`；此后的分类、索引写入和投影只传递物化结果，不再传递脱离模型的 `DocLink`。`SourceError` 表示模型与源码不匹配，server 按内部缺陷记录，并把该链接当作无效目标，不影响同一文档的其他链接。

helper 不缓存、不访问文件或全局状态；调用方可以在单次构建或布局中缓存结果。超出源码范围或落在非 UTF-8 字符边界的区间返回 `SourceError`，由阶段错误类型传播或转为诊断，不在库内静默吞掉。

## 4 parse 解析前端

parse 接收 `Arc<str>` 源码与 `ParseOptions`，输出不可变 `ParseOutput { source_map, ast, diagnostics }`。`ParseOptions` 由 `ExtensionSet` 与 `ParseLimits` 组成：

```rust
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

pub struct ParseLimits {
    pub max_source_bytes: usize,
    pub max_nodes: usize,
    pub max_depth: usize,
}

pub struct ParseOptions {
    pub extensions: ExtensionSet,
    pub limits: ParseLimits,
}

pub fn parse(source: Arc<str>, options: &ParseOptions) -> Result<ParseOutput, ParseError>;
```

`ExtensionSet::default` 启用 CommonMark、GFM 与项目扩展。server 根据工作区配置和 `ParseOptionsVersion` 传入具体选项；关闭的扩展由 adapter 按普通文本或未支持节点降级并产生诊断，文档其余部分仍可解析。`ParseOutput` 不携带文档版本，版本与缓存由 server 绑定。

AST 使用 arena 与 `AstNodeId` 组织，根节点固定为 `Document`，节点只保存 `NodeKind`、`ByteSpan`、子节点索引与必要属性区间；文本、目标、代码、公式、HTML 与 frontmatter 原文通过 `ByteSpan` 访问 `SourceMap`。语法覆盖包括：

| 类别 | 节点 / 扩展 |
| --- | --- |
| CommonMark / GFM | 标题、段落、引用、列表、任务列表、代码块、表格、分隔线、强调、加粗、删除线、行内代码、链接、图片、自动链接、脚注、HTML |
| 项目扩展 | frontmatter（YAML/TOML）、callout、数学公式、Mermaid 代码块、wiki 链接 |
| 引用与定义 | `LinkReferenceDefinition`、`FootnoteDefinition` 与对应引用的目标、标签和属性区间 |

parse 只实现一个 parser：`comrak`。`parse::adapter` 是唯一引用 `comrak` 的模块，关闭默认 features，把 CommonMark/GFM/扩展配置转换为 `NodeKind`、`ByteSpan` 与属性区间；`comrak` sourcepos 经单一转换 helper 转为原始字节区间，并处理 CJK、CRLF、BOM 与字符边界。`comrak` 把不与 LF 相连的 CR 也当作行结束符，而 `SourceMap` 只按 LF 分行，因此 helper 按 `comrak` 的分行规则维护自己的行起点表，换算出字节偏移后再交给 `SourceMap`，不直接使用 `comrak` 的行号。`comrak` 在少数合法输入上给出不准确的位置，由 adapter 修正，规则见 [implementation.md](../../../crates/mdctrl-render/implementation.md)。callout、wiki 链接等 `comrak` 不直接提供的扩展由 adapter 在 AST 与源码区间上按确定性规则识别，识别失败时降级为普通文本节点并追加 `parse.*` 诊断。适配过程使用显式栈统计节点数与嵌套深度，超过 `max_nodes`、`max_depth` 或源大小限制返回 fatal `ParseError`；`comrak` AST 在转换完成后释放，只保留 render 自己的 AST。

不可恢复错误由 `ParseError` 表达：

| 错误 / 诊断 | 触发条件 | 处理 |
| --- | --- | --- |
| `ParseError::InputTooLarge` | 源码超过 `max_source_bytes` | 返回错误，不生成半成品 AST |
| `ParseError::NodeLimitExceeded` | AST 节点数超过 `max_nodes` | 返回 fatal 错误，携带触发位置 |
| `ParseError::DepthLimitExceeded` | 嵌套深度超过 `max_depth` | 返回 fatal 错误，携带触发位置 |
| `ParseError::ParserFailure` | parser 内部失败、sourcepos 转换失败 | 返回 fatal 错误，不生成半成品 AST |
| `ParseError::Source` | `SourceMap`/`SourceError` | 传播位置或源码错误 |
| `parse.*` 诊断 | 未支持语法、非法扩展、重复/缺失引用、超长行、嵌套深度超过 64、frontmatter 定界符或格式标记错误 | 生成诊断，AST 与可用节点继续产出 |

`ParseLimits` 的公共字段保持 `max_source_bytes`、`max_nodes` 与 `max_depth`；server 传入的 MVP1 取值为单文档 8 MiB、AST 节点 1,000,000 与硬深度 128。深度警告阈值 64 与单行长度阈值 64 KiB 由 render 内部常量处理，分别产生深度/超长行诊断；frontmatter 的 64 KiB 上限由 `doc_model::metadata` 的 `MAX_METADATA_BYTES` 控制并产生 `doc_model.*` 诊断。server 传入的解析选项或限制配置发生变化时递增 `ParseOptionsVersion` 并触发重新解析；解析器、适配语义或 render 内部阈值常量变化时更新 `ParserVersion` 并触发重新解析。`SourceMap` 只保存原始源码，诊断携带 `ByteSpan`，由后续阶段或 server 转换为 `SourceSpan`。

## 5 DocModel 语义模型

`DocModel` 是宽度无关的不可变语义模型：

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

pub fn build_doc_model(parse: ParseOutput) -> Result<DocModel, DocModelError>;
```

`BlockId(u32)` 按块树前序遍历从 0 分配；`MediaId(u32)` 与 `LinkId(u32)` 按首次遇到顺序分配并分别索引 `media` 与 `links`。`DocBlock` 保存 `id`、`span`、`BlockKind` 与 `BlockContent`；容器块使用 `Blocks`，段落、标题与表格单元格使用 `Inlines`，代码块与 HTML 使用源码区间，媒体使用 `Media { media }`。行内内容扁平化为 `InlineItem` 序列，`DocSpan` 只保存 `span`、`TextStyle` 与可选 `link: LinkId`，正文文本通过 `SourceMap` 与文本 helper 按需物化。

```mermaid
flowchart TB
  P["ParseOutput"] --> Defs["定义预扫描<br/>链接引用定义 / 脚注定义"]
  Defs --> FM["frontmatter 解析<br/>YAML / TOML → protocol Value"]
  FM --> Blocks["块树构建<br/>BlockId 前序分配"]
  Blocks --> Inline["行内扁平化<br/>样式栈 / 链接栈 / MediaId / LinkId"]
  Inline --> Extract["抽取与收口<br/>大纲 / 锚点 / 脚注编号 / 链接 / 媒体 / 诊断"]
  Extract --> Model["DocModel（不可变冻结）"]
  FM -.->|"非法或超限"| MetaDiag["空元数据 + doc_model.* 诊断<br/>正文继续解析"]
  Extract -.->|"内部不变量破坏"| ModelErr["DocModelError"]
```

构建流程按以下顺序执行：

1. **定义预扫描**：迭代 AST 建立链接引用定义表与脚注定义表；标签使用 `normalize_label` 匹配，同名链接定义按首次出现生效，重复定义不覆盖原定义并保留诊断；预扫描只读取标签与区间，不物化正文。
2. **frontmatter 解析**：读取 `Frontmatter` 节点，按 `FrontmatterFormat` 使用 YAML 或 TOML 解析为 protocol `Value` 对象。根不是对象、格式非法或超过 `MAX_METADATA_BYTES`（64 KiB）时产生 `doc_model.*` 诊断，`frontmatter` 置空并保留 `frontmatter_span`；单个字段值无法转换为合法 `Value` 时记录诊断并省略该字段。frontmatter 在构建元数据时消费，不进入主块树。
3. **元数据与 core 规则**：从 frontmatter 读取标题、原始标签与生命周期字段，调用 core 的 `TagSet::classify` 与 `DocumentLifecycle::normalize` 得到归一化语义；标题优先取非空 frontmatter 标题，其次取首个标题的纯文本。`DocMetadata` 为 `{ title, tags, lifecycle, frontmatter, frontmatter_span? }`，`frontmatter_span` 为可选 `ByteSpan`；`TagSet::classify` 返回的 `ignored_builtin` 由调用方即时使用，不写入 `DocMetadata`，server 基于 `DocMetadata.frontmatter` 的原始标签生成多内置标签诊断（文档级 `ViewDiagnostic`，code 为 `document.tag_conflict`）。未注册自定义标签的诊断依赖 server 消费 `[tags].custom` 注册表，进入后续阶段时再启用。
4. **块树构建**：显式栈遍历 AST，为块树前序节点分配 `BlockId`；列表、引用、callout、表格、脚注定义通过栈维护嵌套；代码块保存语言与源码区间；Mermaid 代码块与 MathBlock 转为 `MediaKind::Mermaid`/`Formula` 的 `MediaNode` 与 `BlockKind::Media`；仅含单个图片节点的段落折叠为 `BlockKind::Media`，其余图片保留在行内；frontmatter 与链接引用定义不进入主块树；顶层脚注定义收集到 `footnotes`。
5. **行内扁平化**：遍历段落、标题与表格单元的行内节点，维护样式栈与链接栈；强调、加粗、删除线与代码组合为 `TextStyle`；可解析的链接创建 `DocLink` 并分配 `LinkId`，引用定义缺失时保留原文标签并降级为普通文本；图片、行内公式创建 `MediaNode`；脚注引用按首次出现顺序编号；文本节点按当前样式与链接生成或合并 `DocSpan`。
6. **抽取与收口**：标题生成 `OutlineNode` 与文档内唯一锚点，重复锚点追加后缀并产生 `doc_model.duplicate_anchor` 诊断；链接引用解析为原始目标/锚点区间；脚注引用与定义编号对齐；收集媒体与诊断，合并 parse 诊断；检查 `BlockId`、`MediaId`、`LinkId` 索引不变量；释放 AST，冻结 `DocModel`。

### 5.1 元数据、锚点与脚注

`DocMetadata` 中 `tags` 使用 core `TagSet`（`builtin: Option<BuiltinTag>` 与 `custom: Vec<String>`），`lifecycle` 使用 core `DocumentLifecycle`；`frontmatter` 保留 protocol `Value` 原始键值，`frontmatter_span: Option<ByteSpan>` 指向 frontmatter 块，缺失 frontmatter 或无法定位时为 `None`，对应 server 诊断按无位置文档级诊断处理。`title` 为物化后的字符串，始终按“非空 frontmatter 标题优先，其次首个标题纯文本”取值；frontmatter 缺失或非法时，tags、lifecycle 与 frontmatter 分别取空标签、`Unknown` 生命周期与空 map，标题仍按同一优先级回退到首个标题，只有文档没有标题时标题才为空，正文仍正常解析。

锚点由 `doc_model::anchor` 统一生成：标题文本先经文本 helper 物化为纯文本，折叠空白并去除首尾空白；空白转 `-`，ASCII 字母转小写，去掉不适合锚点的标点，保留 CJK、其他 Unicode 字母、数字、`-` 与 `_`，合并连续 `-` 并去除首尾 `-`，空标题使用占位 `section`。文档级集合用于去重，候选冲突依次尝试 `-2`、`-3` 等后缀；结果写入 `OutlineNode.anchor` 与标题行锚点，index 与 server 复用同一结果，不重新生成锚点。

脚注引用按首次出现顺序编号；缺失定义的引用仍占用编号并以原文标签降级显示，同时产生诊断。所有脚注定义保留在 `footnotes` 中，未被引用的定义 `number = None`；被引用定义按编号排序，由 layout 在主文档末尾生成脚注区。脚注定义内部的块保持原有嵌套结构。

### 5.2 链接与媒体节点

`DocLink` 保存 `target`、可选 `anchor`、`syntax`（`Inline`、`Reference`、`Autolink`、`Wiki`、`Image`）、`source_span`；`target` 指向原始目标区间，`anchor` 指向 `#fragment` 中 `#` 之后的区间。两个区间都属于 `DocModel.source_map`，物化方式见[第 3 节](#3-源码位置与文本模型)。render 提取原始链接值与语法形式，不解析工作区路径、不访问文件系统、不判断目标存在性；最终 `LinkKind` 分类由 server/index 提供解析证据后交由 core 的 `DocumentLink::classify` 完成。

`MediaNode` 保存 `id`、`kind`（`Formula`、`Mermaid`、`Image`）、`source: Option<ByteSpan>`、`target: Option<ByteSpan>`、`alt: Option<ByteSpan>` 与 `span: ByteSpan`。公式与 Mermaid 的 `source` 指向内容区间；图片的 `target` 指向解析后的目标区间，`alt` 指向替代文本区间。render 只识别、描述媒体并绑定源码位置，不读取图片、不加载远程资源、不生成公式或图表资源；MVP1 媒体在 layout 阶段转为普通文本行，后续媒体阶段的资源生成与占位扩展在 `MediaNode` 上继续构建。

内容问题以 `DocDiagnostic { code, severity, message, span: Option<ByteSpan>, related: Vec<ByteSpan> }` 返回并继续生成可用模型，只有内部不变量（块栈不平衡、块内容与 kind 不匹配、ID 索引冲突、属性缺失、内部脚注编号与引用索引不变量破坏 `InvalidFootnoteReference`）才返回 `DocModelError`；缺失定义的脚注在内容上降级并产生诊断，内部编号与引用不变量破坏才返回错误。`SourceError` 通过 `DocModelError::Source` 传播。

## 6 layout 布局

layout 输入 `&DocModel`、渲染宽度与 `MediaMetrics`，输出 `DocLayout`：

```rust
pub fn layout(
    model: &DocModel,
    width: u32,
    media: &MediaMetrics,
) -> Result<DocLayout, LayoutError>;
```

`width == 0` 返回 `LayoutError::ZeroWidth`，由 server/view 作为非法视口处理；只有合法正宽度才进入字素簇与物理限制布局。`MediaMetrics` 保留媒体尺寸与降级信息，供后续阶段扩展；MVP1 server 对每个 `MediaNode` 提供 `displayable = false` 且不填 `fallback`，layout 按媒体类型生成普通文本降级行。`DocLayout` 的字段为带宽度的布局行、`total_lines`、诊断与 `SourceIndex`。

```rust
pub struct PixelSize {
    pub width: u32,
    pub height: u32,
}

pub struct CellMetrics {
    pub width_px: u32,
    pub height_px: u32,
}

pub enum MediaFallback {
    Text(String),
    Source(String),
}

pub struct MediaMetric {
    pub kind: MediaKind,
    pub intrinsic: Option<PixelSize>,
    pub displayable: bool,
    pub fallback: Option<MediaFallback>,
}

pub struct MediaMetrics {
    pub cell: Option<CellMetrics>,
    pub entries: BTreeMap<MediaId, MediaMetric>,
}

pub struct DocLayout {
    pub width: u32,
    pub lines: Vec<LayoutLine>,
    pub total_lines: u32,
    pub diagnostics: Vec<LayoutDiagnostic>,
    pub source_index: SourceIndex,
}

pub struct LayoutLine {
    pub block_id: BlockId,
    pub kind: LineKind,
    pub display_width: u32,
    pub source_span: Option<SourceSpan>,
    pub spans: Vec<LayoutSpan>,
}

pub struct LayoutSpan {
    pub text: String,
    pub display_width: u32,
    pub style: ResolvedStyle,
    pub link: Option<LinkId>,
    pub source_span: Option<SourceSpan>,
}
```

`LineKind` 使用 `Text`、`Code`、`TableRow`、`Rule` 与 `Blank`；MVP1 不产出媒体占位行，媒体降级内容作为 `Text` 行排布。`ResolvedStyle` 保存基础语义角色与 `emphasis`/`strong`/`strikethrough`/`code` 修饰，server 投影到 protocol `View` 的 `style_token` 与修饰字段；layout 不把组合样式压成单一颜色或单一 token。

```mermaid
flowchart TB
  In["DocModel + width + MediaMetrics"] --> Width["计算可渲染宽度"]
  Width --> Dispatch{"按块类型分派"}
  Dispatch --> Text["段落 / 标题<br/>片段 → 字素簇 → 避头尾 → 断行"]
  Dispatch --> Indent["列表 / 引用 / callout<br/>标记与缩进"]
  Dispatch --> Code["代码块<br/>保留空白，超宽软换行 / 硬断"]
  Dispatch --> Table["表格<br/>列宽分配 → 单元格换行 → 超宽堆叠"]
  Dispatch --> Media["媒体<br/>公式/Mermaid 源码；图片 alt + 目标"]
  Dispatch --> Foot["脚注<br/>按引用编号追加"]
  Text & Indent & Code & Table & Media & Foot --> Lines["LayoutLine / LayoutSpan<br/>SourceIndex 同步建立"]
  Lines --> Out["DocLayout"]
  Width -->|"合法正宽度下，压缩后仍小于单字素"| Limit["占位 + layout.physical_limit 诊断"]
```

### 6.1 宽度、字素簇与断行

layout 以扩展字素簇为单位计算宽度：用 `unicode-segmentation` 切分，再对整个字素簇字符串调用 `UnicodeWidthStr::width`（非 CJK 版本），不对其中的标量逐个求和，也不只取首个标量的宽度。行宽是各字素簇宽度之和，不对整行字符串一次求宽，避免跨字素簇的连写规则使行宽与片段宽度之和不一致。client 栅格化本地文本时使用同一算法和同一主版本的依赖。

| 内容 | 宽度 |
| --- | --- |
| ASCII 可见字符 | 1 |
| CJK 字符、全角标点 | 2 |
| 组合附加符 | 并入所在字素簇，不单独占位；`e` 加组合重音为 1 |
| emoji、肤色、旗帜、ZWJ 家庭序列 | 整个字素簇为 2 |
| 单独出现的零宽字符 | 0，并入相邻片段 |
| ambiguous-width 字符 | 1 |

ambiguous-width 字符默认按非 CJK（宽度 1）处理；MVP1 render 不读取终端能力或配置覆盖显示宽度，文档布局的 `display_width` 只由该规则计算，clients 可在不改变文档行布局的前提下覆盖本地 UI 显示策略。Tab 按固定 tab stop 展开，源码中的 Tab 仍计 1 个源码列。

**控制字符**。文档内容不可信，终端会执行其中的转义序列，因此 layout 输出的文本不含下列字符：

| 字符 | 处理 |
| --- | --- |
| C0（`U+0000`～`U+001F`，不含作为行结束符的 CR、LF 和 Tab）、`U+007F`、C1（`U+0080`～`U+009F`） | 每个标量换为一个 `U+FFFD`，宽度 1 |
| 双向嵌入、覆盖与隔离控制符（`U+202A`～`U+202E`、`U+2066`～`U+2069`） | 同上。它们不可见，却能改变相邻文字的显示顺序，使显示内容与源码不符 |
| 未被解析为行结束符的孤立 CR | 同上 |
| `U+2028`、`U+2029` | 换为一个空格 |

替换作用于解码之后的文本，`&#27;` 与直接写入的 ESC 得到相同结果；先替换，再切分字素簇和计算宽度。前三类记录 `layout.control_character` 诊断。ZWJ、变体选择符与组合附加符不在此列，仍按字素簇处理。clients 对不经过 layout 的文本使用同一张表。

断行机会包括空白、CJK 字符之间、合法的标点边界以及列表、引用、表格单元格的边界。全角收尾标点不能出现在行首，起始标点不能出现在行尾，连续标点整体移动，不拆分字素簇。长 URL、长单词、长标识符在字素簇边界硬断并产生 `layout.hard_break` 诊断。可渲染宽度小于单个字素簇宽度时，layout 先压缩装饰、缩进与前缀，仍无法容纳时以 `U+FFFD` 占位且占位宽度不超过可用列，产生 `layout.physical_limit` 诊断；正文不静默截断。

### 6.2 块布局规则

| 块类型 | 布局规则 | 诊断 |
| --- | --- | --- |
| 段落、标题 | 行内片段按宽度断行；标题按层级使用标题角色；首行与续行共享 `block_id` | 硬断、物理限制 |
| 列表 | 标记宽度参与首行缩进；续行悬挂缩进；有序编号按当前层最大编号宽度；任务项附加勾选标记；窄宽度先压缩缩进与标记 | 装饰压缩 |
| 引用、callout | 前缀与缩进后递归布局内部块；callout 标题独占一行；窄宽度先压缩前缀与缩进 | 装饰压缩 |
| 代码块 | 保留原始空白与缩进，超宽行在字素簇边界软换行，续行保持代码块缩进；不可断 token 硬断；控制字符按统一规则替换 | `layout.hard_break`、`layout.code_wrap`、`layout.control_character` |
| 表格 | 计算每列最小宽度，按可用宽度分配；列宽压缩到自然宽度以下时产生诊断，按表头对齐方式对齐；单元格换行，行高取最高单元格；最小宽度总和超过可用宽度时转为堆叠/键值布局，保留全部列与源码位置 | `layout.table_compressed`、`layout.table_stacked` |
| 媒体 | 公式与 Mermaid 输出原始源码文本行；图片输出替代文本与目标文本行；无法生成默认文本时使用固定占位文本；作为普通文本断行，保留 `MediaNode` 的 `SourceSpan` | `layout.media_fallback`（MVP1 固定降级） |
| 分隔线、脚注、HTML | 分隔线生成一行规则线，极窄时收缩或省略装饰；脚注区按编号排序追加；HTML 按原文以代码或次要角色显示 | `layout.decoration_omitted`、`layout.control_character`、物理限制 |

块间距用空行表达，连续空行合并为单个 `LineKind::Blank` 行；段落与标题首尾不附加多余空行。代码块与 HTML 不执行脚本、不加载外部资源。表格不横向滚动；窄宽度下优先保留内容完整，装饰与边框先收缩。

### 6.3 媒体降级、样式与源码索引

MVP1 的媒体降级规则如下：

| 媒体类型 | 显示内容 | 结构 |
| --- | --- | --- |
| 公式、Mermaid | 原始公式源码或 Mermaid 源码 | 普通文本行，保留源码位置，可被搜索与定位 |
| 图片 | 替代文本与目标文本 | 普通文本行，不读取图片文件或网络 |
| 输出 | `DocLayout` 不含媒体占位；`RenderView` 不携带媒体描述；server 将 protocol `View.media` 固定为空数组 | 不分配 `ResourceId`，不发布 `media.*` 事件 |

layout 结合块上下文与 `DocSpan.style` 生成 `ResolvedStyle`：标题层级、引用、列表标记、代码、链接与表头分别映射到语义角色；`LayoutSpan.link` 保留 `LinkId`，不解析链接目标。`SourceIndex` 在行生成时同步记录每行覆盖的源码区间、每段的源码位置与续行映射；续行、硬断、缩进与表格堆叠都写入映射，搜索命中、诊断、大纲与反链跳转都通过同一索引定位。

**片段与源码的对应**。`LayoutSpan` 的文本不一定等于源码：实体与转义会被解码，Tab 会展开，列表标记由布局生成。client 需要在片段内部定位高亮时，只能依据 `text` 与 `source_span` 判断能否逐字换算，因此 layout 生成片段时遵守固定的切分规则，每个片段属于且仅属于下列一类：

| 类别 | 内容 | `source_span` |
| --- | --- | --- |
| 逐字片段 | `text` 与 `source_span` 覆盖的源码逐个 Unicode 标量相同 | 位于同一源码行 |
| 单元片段 | 恰好对应一个不可再分的转换单元：一个实体、一个反斜杠转义、一个 Tab、一个折叠为空格的行结束符（连同其后被块语法消耗的前缀）、一个按[第 6.1 节](#61-宽度字素簇与断行)替换的字符、一处物理限制占位，或含有上述单元的一个字素簇 | 覆盖该单元的全部源码 |
| 生成片段 | 没有源码对应的内容，如列表标记的替换符号、边框、缩进和引用前缀 | `None` |

转换单元不与前后的逐字文本合并。例如 `a&amp;b` 生成 `a`、`&`、`b` 三个片段，中间一个的 `source_span` 覆盖 5 列。切分只影响片段边界，断行、避头尾和宽度仍按完整的字素簇流计算，不因片段变多而改变。

由此可以得到一个确定的判定：`source_span` 位于同一源码行，且列数等于 `text` 的标量数时，片段中第 `i` 个标量对应 `start.column + i`。逐字片段按定义满足这一点。单元片段中，实体、转义和含有它们的字素簇解码后必然变短，展开为多个空格的 Tab 会变长，行结束符跨行，都不会满足条件；宽度为 1 的 Tab、单个被替换的字符等只有一个标量，即使满足条件也只有唯一的对应位置。该判定的正确性来自切分规则，不能用于没有遵守该规则的文本。

不满足条件的片段只能整体对应 `source_span`，高亮落在其中时覆盖整个片段。

layout 诊断与 `DocModel` 诊断在 view 中合并，诊断携带源码位置或相关位置，用于 client 标记和定位。诊断只描述布局调整、降级或物理限制，正文内容通过换行、硬断、堆叠或文本降级保留；媒体降级与布局调整在 MVP1 固定产生上述结果。

## 7 view 视口投影

view 是渲染管线的最后一段，只消费 `DocModel`、`DocLayout` 与 `ViewInput`，按视口切片并投影为 `RenderView`。它不重新断行、不改变表格结构、不缩放媒体、不计算终端颜色，也不读取文件、不调用 media/index。

```rust
pub struct ViewInput<'a> {
    pub document: DocumentPath,
    pub version: DocumentVersion,
    pub viewport: Viewport,
    pub doc_model: &'a DocModel,
    pub layout: &'a DocLayout,
}
```

`DocLayout` 提供当前宽度下的完整布局行与源码索引，`DocModel` 提供标题锚点等语义信息，`document`、`version` 与 `viewport` 来自 server。`render_view` 的签名为 `pub fn render_view(input: ViewInput<'_>) -> Result<RenderView, ViewError>`。输入校验先检查 `viewport.width == 0` 并返回 `ViewError::InvalidViewport`，再检查 `viewport.width` 与 `DocLayout.width` 不一致并返回 `ViewError::WidthMismatch`，由 server 重新布局后再次调用；layout 侧的宽度 0 由 `LayoutError::ZeroWidth` 处理，合法正宽度才进入物理限制布局。

视口切片规则如下：

- 切片范围是 `start_line .. min(start_line.saturating_add(height), total_lines)`；
- `start_line` 超出 `total_lines` 时返回空行列表并保留 `total_lines`；
- `height` 为 0 时返回空行列表，`height` 超过剩余行数时切到文档末尾；
- `viewport` 原样保留，view 不生成额外行，也不调整块高度；
- 滚动与翻页只改变 `start_line`，宽度变化由 server 生成新的 `DocLayout`。

`RenderView` 包含 `document`、`version`、`viewport`、`total_lines`、`lines` 与 `diagnostics`，MVP1 不携带媒体描述；server 投影 protocol `View` 时把 `media` 固定为空数组。`RenderLine` 由 `LayoutLine` 复制 `block_id`、`display_width`、`source_span` 与 `spans`，其 `kind` 使用 render 的 `RenderLineKind`（`Text`、`Code`、`TableRow`、`Rule`，并保留 `Media` 变体但 MVP1 不产出）；`LayoutLine.kind` 的 `LineKind::Blank` 在 `render_view` 中归一化为 `RenderLineKind::Text`、`spans = []`、`display_width = 0`，其余取值原样对应。server 投影 protocol `View` 时 `RenderLineKind` 与 protocol `LineKind` 的同名取值一一投影，protocol 的 `Media` 变体保留但 MVP1 不生成。`RenderSpan` 保留文本、显示宽度、`RenderStyle`、可选 `LinkId`、可选 `AnchorId` 与 `source_span`，view 不改写文本、不重新计算宽度，也不合并或拆分片段，[片段与源码的对应](#63-媒体降级样式与源码索引)原样成立；server 投影为 protocol `Span` 时同样逐个对应。`RenderStyle` 与 layout 的 `ResolvedStyle` 字段一致，由 view 从 `ResolvedStyle` 投影得到，包含 `token`、`emphasis`、`strong`、`strikethrough` 与 `code`；server 把 `token` 展开为 protocol `style_token` 并保留修饰字段组合。标题锚点由 `DocModel.outline` 的 `BlockId → AnchorId` 映射提供，只写入标题行的标题片段。

`RenderDiagnostic` 包含 `severity`、`code`、`message`、可选 `source_span` 与 `related: Vec<SourceSpan>`。诊断按视口过滤：带源码位置的诊断在对应布局行落入当前视口时返回，带位置诊断映射不到布局行时按文档级诊断处理；`DocModel` 诊断位置转换失败时按无位置诊断处理；没有源码位置的文档级诊断在当前视口包含文档起始行时返回；workspace 级健康发现保留在 health 域，不进入 `RenderView`。view 保留诊断严重度、代码、消息与位置，server 将其转换为 protocol `ViewDiagnostic`。

`RenderView` 到 protocol `View` 的投影由 server 完成，字段对应关系如下：

| render | protocol | 处理 |
| --- | --- | --- |
| `RenderView.document` / `version` / `viewport` | `View.document` / `version` / `viewport` | server 复制并校验 |
| `RenderView.total_lines` / `lines` | `View.total_lines` / `lines` | 行级投影，保留 `display_width` 与源码区间 |
| `RenderLine.block_id` | `ViewLine.block_id` | server 将 `BlockId(n)` 转为字符串 `b{n}` |
| `RenderStyle` | `style_token` 与修饰字段 | server 展开，保留组合样式 |
| `RenderSpan.link` | `ViewLink` | server/index 提供解析证据，core 的 `DocumentLink::classify` 完成 `LinkKind` 分类，server 投影 `ViewLink` |
| `RenderSpan.anchor` | `Span.anchor` | 原样保留 |
| `RenderDiagnostic` | `ViewDiagnostic` | server 合并健康诊断（后续阶段）并投影 |
| 无媒体描述 | `View.media` | MVP1 固定为空数组 |

`ViewError` 包含 `WidthMismatch` 与 `InvalidViewport`：`InvalidViewport` 对应 `viewport.width == 0` 或非法视口参数，`WidthMismatch` 对应正宽度与 `DocLayout.width` 不一致；越界 `start_line` 与零高度返回空行而不报错。文档读取、解析与布局错误已经进入 `DocModel`/`DocLayout` 诊断或由 server 处理，view 只返回投影自身的视口/宽度错误。

## 8 缓存键、并发与错误

render 定义缓存键类型，server 持有缓存实例、容量、淘汰与调度。`ParserVersion(pub &'static str)` 由 render 通过 `PARSER_VERSION` 提供；parser 或适配语义改变时更新该常量。`ParseOptionsVersion(pub u64)` 由 server 根据解析选项与限制配置计算并传入，render 只保存和比较，不计算配置哈希。P8 将 `DocModelKey` 从包含 `DocumentVersion` 改为包含内容指纹、parser 版本与解析选项版本：

```rust
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct ParserVersion(pub &'static str);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct ParseOptionsVersion(pub u64);

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct DocModelKey {
    pub fingerprint: DocumentFingerprint,
    pub parser_version: ParserVersion,
    pub parse_options_version: ParseOptionsVersion,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct DocLayoutKey {
    pub doc_model_key: DocModelKey,
    pub width: u32,
}
```

`DocModel` 只保存源码内容、块树/行内结构、元数据、大纲、原始链接目标、媒体节点与诊断，不包含路径解析后的 `resolved_path`、文档修订号或文档版本；相对链接的目标解析由 server/index 在请求阶段结合 `DocumentPath` 完成，因此相同内容在不同路径或不同修订号下可以共享同一 `DocModel`。`BlockId`、`MediaId`、`LinkId` 只依赖源码与解析选项的顺序分配，不依赖路径或版本。server 在取出模型后为当前文档版本与路径补充投影所需的 `DocumentVersion`、`DocumentPath` 与 `LinkId → ViewLink`；`MediaId → ResourceId` 的资源映射留待后续媒体阶段，MVP1 将媒体降级为普通文本行并且不生成媒体资源。

```mermaid
flowchart LR
  FP["DocumentFingerprint"] --> MK["DocModelKey"]
  PV["ParserVersion"] --> MK
  OV["ParseOptionsVersion"] --> MK
  MK --> ModelCache["DocModel 缓存"]
  MK --> LK["DocLayoutKey"]
  W["width"] --> LK
  LK --> LayoutCache["DocLayout 缓存"]
  View["start_line / height"] --> Slice["RenderView 视口切片"]
  ModelCache --> Slice
  LayoutCache --> Slice
```

| 变化 | 失效对象 | 说明 |
| --- | --- | --- |
| 内容指纹变化 | `DocModel` 与 `DocLayout` | 重新 parse、build 与 layout |
| `ParserVersion` 变化 | `DocModel` 与 `DocLayout` | 重新 parse、build 与 layout |
| 解析选项或限制变化 | `DocModel` 与 `DocLayout` | server 更新 `ParseOptionsVersion`，重新 parse/build/layout |
| `width` 变化 | 仅 `DocLayout` | 复用 `DocModel`，按新宽度 layout |
| `start_line`/`height` 变化 | 仅新视口切片 | 不重新布局 |
| 主题模式/终端配色变化 | 无 render 缓存失效 | 由 client 主题映射处理；MVP1 无媒体资源依赖 |
| 后续媒体阶段资源就绪 | 无 `DocModel`/`DocLayout` 失效 | 后续媒体阶段在固定预留区域替换展示 |

`SourceMap`、`DocModel` 与 `DocLayout` 必须满足 `Send + Sync`，以便 server 在解析线程构建后以 `Arc` 共享给查询与布局线程；实现中以编译期断言校验：

```rust
fn assert_send_sync<T: Send + Sync>() {}
assert_send_sync::<SourceMap>();
assert_send_sync::<DocModel>();
assert_send_sync::<DocLayout>();
```

`DocModel` 与 `DocLayout` 构建完成后保持不可变；`DocModel` 持有 `Arc<SourceMap>`，parse AST 在 `build_doc_model` 返回前释放；`DocLayout` 不持有可变的 `SourceMap` 或 `DocModel` 写句柄。layout 内部可在单次调用内按 `ByteSpan` 缓存规范化文本，跨调用缓存由 server 管理。

错误按阶段分层：`SourceError` 表示源码范围或字符边界错误；`ParseError` 表示输入/节点/深度超限、parser 失败与源码错误；`DocModelError` 表示构建内部不变量破坏或源码错误；`LayoutError` 表示布局不变量或宽度输入错误；`ViewError` 表示视口宽度不匹配或非法视口。可恢复的内容问题统一以诊断返回，fatal 错误使对应阶段不返回半成品结果；server 负责把诊断绑定到文档版本并把错误映射为 protocol `ErrorInfo`。

## 9 协作约定与验证

render 与 core、protocol、server、clients 的职责边界如下：

| 调用方 | 使用内容 | 职责与约束 |
| --- | --- | --- |
| core | `TagSet`、`DocumentLifecycle` | render 调用 core 的纯规则形成归一化元数据；`ignored_builtin` 不写入 `DocMetadata`，由 server 从 `frontmatter` 原始值生成诊断；链接原始值由 render 提取，解析证据与 `DocumentLink::classify` 由 server/index 与 core 完成 |
| protocol | 基础值（`DocumentPath`、`DocumentVersion`、`Viewport`、`SourcePosition`、`SourceSpan`、`AnchorId`、`Value`、`Timestamp`） | render 复用基础值，不依赖 protocol domain DTO，不实现 serde |
| server | `parse`、`build_doc_model`、`layout`、`render_view`、缓存键、诊断与阶段错误 | server 决定何时解析、持有缓存与 `MediaMetrics`、分配版本、提供链接解析证据并完成 protocol View 投影（`LinkKind` 由 core 分类）；MVP1 `MediaMetrics` 的媒体项 `displayable = false` |
| clients | 最终 protocol `View` 与宽度语料约定 | client 只按 `display_width` 栅格化、映射语义 token 与终端能力；遵循同一 CJK/歧义宽度规则（ambiguous-width 默认非 CJK/宽度 1）与语料类别，测试夹具由各方向自行维护，不接触 render 内部类型 |

MVP1 的互操作约束集中在三处：`DocModelKey` 使用 `DocumentFingerprint + ParserVersion + ParseOptionsVersion`，server 用同一键缓存并在路径/修订号变化时复用模型；`DocModel`、`DocLayout`、`SourceMap` 满足 `Send + Sync` 并通过编译期断言；layout 产出的 `display_width`、`SourceIndex`、`LineKind` 与诊断位置，以及 `doc_model` 产出的锚点，与 server 的 View 投影和 clients 栅格化使用同一组规则。宽度与断行规则使用同一组语料类别：40、60、80、100、120 列（端到端验收取其中的 40、60、80、120 四种，100 列由各方向的宽度测试覆盖）、CJK、全角标点、组合字符、emoji、Tab、CRLF、BOM 与 ambiguous-width 字符；foundation 内部测试夹具由 testing.md 定义并只服务 foundation 测试，clients 与 server 按同一规则各自维护测试夹具。

长期字段语义、完整类型与实现约束见 [render 技术文档](../../../crates/mdctrl-render/README.md) 和 [render 实现](../../../crates/mdctrl-render/implementation.md)；协议字段与 View 投影输入见 [protocol 阶段设计](protocol.md)；元数据与链接分类规则见 [core 阶段设计](core.md)。测试范围、夹具、命令与验收对应由 `testing.md` 统一维护，跨模块接口清单由 `interfaces.md` 汇总，本文只保留 MVP1 的模块边界、阶段模型、布局规则与协作约定。
