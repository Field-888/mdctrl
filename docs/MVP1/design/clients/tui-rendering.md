# TUI 布局、栅格化与终端适配

> 文档状态：评审中 · 最后复核：2026-12-23

> 窗格布局与栅格化由 client 负责；文档布局、断行、显示宽度与语义样式由 server 的 DocLayout/View 提供。

**负责人**：silkage15

**相关文档**：[clients 设计入口](README.md) · [TUI 事件循环](tui.md) · [TUI 交互](tui-interaction.md) · [protocol View](../../../crates/mdctrl-protocol/domain/view.md) · [protocol media](../../../crates/mdctrl-protocol/domain/media.md) · [render layout](../../../crates/mdctrl-render/layout.md) · [render view](../../../crates/mdctrl-render/view.md) · [mdctrl-tui 栅格化](../../../crates/mdctrl-tui/rasterization.md) · [mdctrl-tui 主题与 CJK](../../../crates/mdctrl-tui/theme-cjk.md) · [架构渲染架构](../../../architecture.md#9-渲染架构) · [技术选型](../../../techStack.md#5-终端渲染与-tui)

## 1 边界与管线

```text
server: 源文本 → parse → DocModel → layout（按宽度）→ RenderView → protocol View
client: View → 行/片段模型 → 样式解析 → Cell Grid → dirty diff → 终端输出
       窗格布局（Nav / Document / Context / Status）只决定摆放矩形
```

- client 不重新断行、不改变表格列宽、不计算文档行显示宽度；`ViewLine.display_width`、
  `Span.display_width` 是布局依据。
- client 负责窗格布局、状态栏、面板/覆盖层、Cell Grid、主题映射、终端能力与局部截断。
- 首版每次请求返回完整 `View`；`view.incremental` 不参与 MVP1 协商；没有水平偏移。
- 媒体在 MVP1 由 server 降级为普通 `LineKind::Text` 行与 `Span`（公式/Mermaid 源码、
  图片替代文本与目标）；client 按普通 View 行栅格化，不调用 `media.read`，不进行图片协议编码。

## 2 窗格布局

### 2.1 结构

```rust
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

pub enum LayoutMode {
    ThreePane,   // width >= 120
    TwoPane,     // 80 <= width < 120
    SinglePane,  // 60 <= width < 80
    Tiny,        // width < 60
}

pub struct PaneLayout {
    pub mode: LayoutMode,
    pub file_tree: Option<Rect>,
    pub document: Rect,
    pub context: Option<Rect>,
    pub status: Option<Rect>,
    pub overlay: Option<Rect>,
    pub visible_tabs: Vec<PaneId>,
}

pub fn compute_layout(
    area: Rect,
    focus: PaneId,
    context_tab: ContextTab,
    bounds: LayoutBounds,
) -> PaneLayout;
```

`LayoutBounds` 定义最小尺寸与默认列宽：

| 项目 | 默认/约束 |
| --- | --- |
| 导航窗格 | 24–32 列，默认 28；窄布局收起 |
| 上下文窗格 | 28–36 列，默认 32；窄布局改为覆盖层/页签 |
| 文档窗格 | 自适应；正常布局宽度不小于 40 列 |
| 状态栏 | 1 行（警告/进度以状态栏覆盖层或 toast 显示） |
| 边框 | 单线字符，计入窗格；焦点使用强调样式 |
| 高度 | 可用高度小于 5 行时隐藏状态栏；小于 3 行仅显示最小提示 |

### 2.2 响应式断点

| 可用宽度 | 模式 | 布局策略 |
| --- | --- | --- |
| `>= 120` | `ThreePane` | 导航 + 文档 + 上下文三栏；状态栏底部 |
| `80–119` | `TwoPane` | 导航 + 文档；上下文以 `3`/`o`/`b`/`m` 打开覆盖层 |
| `60–79` | `SinglePane` | 单栏文档；导航以 `1`、上下文以 `3`/`o`/`b`/`m` 打开覆盖层；状态栏保留路径、模式、连接 |
| `< 60` | `Tiny` | 只保留文档/提示与压缩状态栏；隐藏次要信息；仍以实际宽度请求 View。覆盖层占满内容区，键位与 `SinglePane` 相同 |

断点与规则：

- 文档窗格宽度取 `area.width` 减去可见侧栏/边框；宽度变化递增文档 `ViewGeneration`，
  丢弃旧宽度 View 缓存并按新宽度请求 `document.view`；
- 文档窗格高度取内容区高度，请求时裁剪到 `Welcome.limits.max_view_lines`；超出时
  分批/缩小高度重试；
- 焦点所在窗格被隐藏时，焦点转移到文档窗格；恢复宽度时还原可见性与展开状态；
- 覆盖层不改变底层布局尺寸，只影响绘制与输入；同一时刻最多一个覆盖层；
- 覆盖层完全遮住下层内容，跨在边框上的宽字符整个清除；
- 可用宽度小于 1 或高度小于 1 时暂停绘制，等待 resize；布局计算结果必须满足：矩形
  不重叠、不越出终端、文档窗格存在（只要 area 非空）、焦点落在可见窗格或覆盖层。

### 2.3 焦点与窗格切换

- `Tab` / `Shift+Tab` 在可见窗格间循环移动焦点；`1`/`2`/`3` 直接聚焦导航/文档/上
  下文窗格；窗格不可见时打开对应的 `Panel` 覆盖层，焦点进入覆盖层，关闭后回到进入前
  窗格，见[键位表](tui-interaction.md#21-默认键位)；
- 关闭/隐藏当前焦点窗格后，焦点转移到文档窗格；窗口恢复时还原可见性与上次展开状态；
- 切换焦点不改变文档版本或递增 generation；只有窗格宽度变化改变文档 `Viewport.width`
  时才递增 generation 并请求新 View；
- 鼠标在 MVP1 不切换焦点；所有窗格切换均可由键盘完成，窄终端不依赖鼠标。

### 2.4 状态栏与提示

状态栏内容（从左到右，按宽度裁剪）：

```text
<path>  <line>/<total_lines>  <mode>  v<version?>  idx:<index-state>  [warn]  [conn]
```

- 路径显示工作区相对 `DocumentPath`，超宽时保留文件名与父级后缀，截断在字素簇边界；
- `warn` 显示 `history.lagged`、扫描覆盖不完整、索引失败等可操作提示；索引与覆盖的详情
  在索引面板（`i`）中查看；
- 进度（索引 Job）在状态栏右侧显示 `done/total`，不阻塞输入；
- 只显示最新一条提示：新 toast 清除旧的状态消息，新的状态消息或错误清除旧 toast，
  旧消息不能遮挡新提示；
- 后台反链请求遇到 `index.unavailable` 时只在上下文面板显示，不写入状态栏，40 列下
  仍保留路径与 `idx` 状态；
- 索引恢复可用（`ready` 或 `stale`）后，清除 `index.unavailable` 消息；
- 选中链接时清除旧提示并显示链接目标，之后的新提示优先显示，取消选中后目标消失；
- 窄宽度下优先保证当前提示完整可见，再用剩余宽度裁剪左侧基础信息；提示本身超宽时按字素簇截断；
- 颜色只用于辅助，符号/文字必须能独立表达状态。

## 3 View 消费

### 3.1 输入 View 结构

以 [protocol view](../../../crates/mdctrl-protocol/domain/view.md#2-view-结构)
为准：

| 字段 | client 使用 |
| --- | --- |
| `document` | 校验当前文档与缓存键 |
| `version` | 版本校验、缓存失效、状态栏显示 |
| `viewport` | 实际视口；`start_line` 以 server 返回为准，`width` 匹配文档窗格 |
| `total_lines` | 滚动范围与行号显示 |
| `lines: [ViewLine]` | 当前视口中的布局行 |
| `media: [MediaDescriptor]` | MVP1 固定为空数组；媒体内容在普通行中降级显示 |
| `diagnostics: [ViewDiagnostic]` | 行内诊断标记与详情 |

`ViewLine` 使用 `block_id`、`kind`、`display_width`、`source_span?`、`media_id?` 与
`spans`；MVP1 所有 `media_id` 为空，`LineKind::Media` 保留但不生成；`Span` 使用
`text`、`style_token`、`emphasis?`、`strong?`、`strikethrough?`、`code?`、
`display_width`、`source_span?`、`anchor?`、`link?`。
空白行 `spans` 为空、`display_width = 0`；`ViewLink` 的 `kind` 为
`Document`/`Resource`/`External`/`Unresolved`。

### 3.2 消费规则

- 校验 `View.document`、`version`、`viewport.width` 与请求上下文；不匹配丢弃并按当前
  布局重新请求；
- 以 `View.viewport.start_line` 作为实际滚动起点；请求的 `start_line` 只作为期望值；
- 不把 `View` 行拼接成全文；每帧只栅格化当前可见 View；缓存当前与有限相邻 View，
  按 `(DocumentPath, DocumentVersion, width, generation)` 失效；
- 文档换行、硬断、表格堆叠、缩进、引用/代码样式由 server 决定；client 只按
  `display_width` 铺格；
- `ViewDiagnostic` 用 `source_span` 定位到行内片段；无法定位到当前行时只在状态栏/详情
  中显示；
- 媒体在 MVP1 由 server 降级为普通 `LineKind::Text` 行与 `Span`；client 按普通
  `ViewLine` 栅格化，不消费 `View.media` 描述符或 `media.*` 事件，也不读取外部资源。

## 4 Cell Grid 与栅格化

### 4.1 类型

```rust
pub struct Cell {
    pub grapheme: String,       // 一个字素簇；空字符串表示空白/continuation
    pub style: CellStyle,
    pub width: u8,              // 1 或 2
    pub continuation: bool,     // 宽字符的第二格
}

pub struct CellGrid {
    pub width: u16,
    pub height: u16,
    pub cells: Vec<Cell>,
}

pub struct CellStyle {
    pub fg: Option<ThemeColor>,
    pub bg: Option<ThemeColor>,
    pub modifiers: Modifiers,   // bold/italic/underline/strikethrough/reverse
}

pub struct RenderInput<'a> {
    pub view: &'a View,
    pub area: Rect,
    pub theme: &'a Theme,
    pub caps: &'a TerminalCapabilities,
    pub diagnostics: &'a [ViewDiagnostic],
    pub highlights: &'a [SourceSpan],          // verified jump target
    pub selected_link: Option<SourceSpan>,
}
```

### 4.2 管线

```text
for each visible ViewLine:
  map spans to grapheme cells (uses server display_width, validates sum)
  apply style_token → apply modifiers → apply highlight/selected link/diagnostic overlay
  write to CellGrid; wide glyph writes continuation cell
mark dirty rows; convert CellGrid to ratatui Buffer / backend output
```

规则：

- 一个 Cell 保存一个字素簇，不拆组合字符；宽字符占两个 Cell，后一格为 continuation；
- `CellGrid` 每帧完整表示当前画面；未写入区域填空白；宽字符变窄或布局变化时清除旧
  continuation；
- 文档行按 server `display_width` 与字素簇写入；每个 grapheme 的显示宽度与 span 剩余
  宽度不匹配时记录诊断并安全回退，不越界写入；不重新计算文档宽度；
- 行输出不改变客户端坐标系：Cell 坐标唯一对应终端列/行，光标按 Cell 移动并跳过
  continuation；
- 脏行 diff 只跳过未变化行；resize、主题切换、CellGrid 重建时全量重绘；
- 所有“本地 UI 文本”（标题、状态栏、按钮、帮助、错误）由 client 自己按
  `unicode-width`/字素簇断行或截断，截断在字素簇边界并追加 `…`；不与文档 View 的
  断行规则混用。其中来自外部的内容先按[第 4.4 节](#44-不可信文本的显示)处理。

### 4.3 源码区间到单元格的映射

跳转高亮、诊断标记和链接选择都以源码区间表示，需要换算为单元格。以下四种单位不能互换：

| 单位 | 用于 |
| --- | --- |
| UTF-8 字节偏移 | Rust 字符串切片，只在单个字符串内部使用 |
| Unicode 标量 | `SourcePosition.column`，从 1 开始，区间右开 |
| 扩展字素簇 | `Cell` 的内容、光标与截断 |
| 终端列 | `display_width` 与 `Cell` 坐标 |

```rust
/// Grapheme-aligned byte range of `span.text` covered by `target`.
fn covered_range(span: &Span, target: &SourceSpan) -> Option<Range<usize>>;
```

1. 片段没有 `source_span`，或与目标区间不相交时，返回 `None`。
2. `source_span` 位于同一源码行，且列数等于 `text` 的标量数时，片段中第 `i` 个标量对应 `start.column + i`，据此取出相交的标量。
3. 否则片段是一个不可再分的单元，如解码后的实体或展开的 Tab，返回整个片段。
4. 把结果向两侧扩展到完整的字素簇，再按每个字素簇的宽度写入单元格。

第 2 步的判断依赖 render 的切分规则：片段要么与源码逐个标量相同，要么恰好是一个转换单元，server 投影时不合并片段，见 [server 视图设计](../server/view.md#43-各类跳转)。没有遵守该规则的文本不能这样判断。`SearchSnippet` 不使用此函数，它的 `text` 就是源码切片，直接从 `source_span.start` 推进行列。

高亮跨越强调标记时会得到多个区间，逐个处理，标记本身不在 View 中，因此显示为连续的文字。

`covered_range` 只负责坐标换算，不判断内容是否仍与检索时相同。区间相交而文字已改变时它同样返回结果，因此检索命中必须先通过[跳转后的核对](tui-interaction.md#62-跳转后的核对)，再把区间交给 `RenderInput.highlights`。

### 4.4 不可信文本的显示

文档、文件名和错误消息都可能含有终端控制字符。protocol 按原文传递它们，只有 `Span.text` 已由 server 布局时替换。其余文本由 client 在显示前替换，规则与 render 相同：

| 字符 | 显示为 |
| --- | --- |
| C0（`U+0000`～`U+001F`，不含 Tab、LF 与 CR LF）、孤立的 CR、`U+007F`、C1（`U+0080`～`U+009F`） | 每个标量一个 `U+FFFD` |
| 双向嵌入、覆盖与隔离控制符（`U+202A`～`U+202E`、`U+2066`～`U+2069`） | 每个标量一个 `U+FFFD` |
| LF、CR LF、`U+2028`、`U+2029` | 一个空格，CR LF 合为一个 |
| Tab | 展开到 4 列的下一个 tab stop |

适用范围是全部未经布局的外部文本：

| 来源 | 显示位置 |
| --- | --- |
| `DocumentPath`、目录名、`title` | 文件树、状态栏、搜索与查找结果、反链、导航提示 |
| `SearchSnippet.text` | 搜索结果摘要 |
| `DocumentMetadata` 的标签、`owner`、`frontmatter` 键与值 | 元数据页签 |
| 大纲标题、`ViewLink` 与 `DocumentLink` 的目标，包括 `External` 地址 | 大纲、状态栏 |
| `ErrorInfo.message` 与 `hint`、`Warning`、`ViewDiagnostic`、`last_error` | 提示、索引面板、空态 |
| 用户输入与粘贴内容 | 输入框 |

处理顺序固定，先后颠倒会使高亮错位或漏掉由组合产生的宽度变化：

1. 以原文的标量为单位计算高亮标记；
2. 按上表替换，标记随标量一起移动；
3. 切分扩展字素簇，簇内任一标量带标记则整个簇高亮；
4. 展开 Tab，计算每个字素簇的宽度；
5. 在字素簇边界截断并加 `…`。

```rust
/// Replaces terminal control characters. Idempotent, never allocates for clean text.
fn sanitize(text: &str) -> Cow<'_, str>;
```

只替换显示用的副本。打开文档、发送请求和比较路径都使用原文。栅格化写入 `Cell` 前对 `Span.text` 再执行一次相同的检查，正常情况下没有变化；一旦发现控制字符，说明 server 的输出不符合约定，替换后记录诊断。标题栏、OSC 等终端序列中不放入任何外部文本。

`mdctrl-cli` 的人类可读输出使用同样的规则。两个 crate 各有一份小函数，与 render 共用同一组测试夹具来保证一致，不为此增加公共 API。

## 5 样式、主题与颜色降级

### 5.1 View 样式映射

View 的 `style_token` 集合与语义以 [protocol view](../../../crates/mdctrl-protocol/domain/view.md#4-样式-token-与主题)
为准：

| 类别 | token/字段 | client 映射 |
| --- | --- | --- |
| 基础角色 | `text`、`muted`、`accent`、`link`、`code`、`heading1`–`heading6`、`quote`、`table_header`、`marker`、`success`/`warning`/`danger`、`diagnostic_error`/`diagnostic_warning`/`diagnostic_info` | 主题表 → 前景/背景/修饰 |
| 修饰字段 | `emphasis`、`strong`、`strikethrough`、`code` | 在基础 token 上叠加 |
| client UI | `selection`、`border`、`border_focus`、`status_*` | 仅在窗格/覆盖层/状态栏使用，不属于 View token |

- 先应用 `style_token`，再叠加修饰字段；`code` 修饰是行内代码，代码块由
  `style_token=code` 表达；链接样式由 `ViewLink` 表达；
- 跳转与反链高亮在目标片段样式上叠加粗体与反色；普通链接使用链接 token 的下划线，
  选中链接使用反色与下划线，因此在单色与 `NO_COLOR` 下仍可区分；
- 未知 `style_token` 回退到 `text` 并记录诊断，不关闭应用；
- 主题文件只定义 token → 样式规则，不携带转义序列；支持预设、单 token 覆盖、明暗自动
  选择与高对比；禁止在主题中写死终端控制序列。

### 5.2 终端能力

```rust
pub struct TerminalCapabilities {
    pub width: u32,
    pub height: u32,
    pub cell_width_px: Option<u32>,
    pub cell_height_px: Option<u32>,
    pub color_depth: ColorDepth,       // Mono | Ansi16 | Ansi256 | TrueColor
    pub image_protocol: ImageProtocol, // None | HalfBlock | Kitty | Sixel | ITerm2
    pub theme_mode: ThemeMode,         // Light | Dark | Unknown
    pub sync_output: bool,
    pub mouse: bool,
}
```

探测与使用：

- 进入 raw/alternate screen 前/后探测 `TERM`、`COLORTERM`、颜色能力、OSC 11 背景色与
  终端尺寸；探测失败不阻塞启动，使用保守默认值并记录诊断；
- 将初始值转换为 protocol `TerminalProfile` 发送到 `runtime.hello`；resize/主题变化
  时更新本地能力并重新请求 View；
- 颜色降级：`TrueColor` → `Ansi256` → `Ansi16` → `Mono`；16 色保留错误/警告区分；
  `NO_COLOR` 与 `--no-color` 禁用颜色但保留粗体/反色/下划线等修饰；单色下不仅依赖
  颜色表达状态；
- 同步输出可用时整帧包裹同步区间；不可用时逐帧输出；
- `cell_width_px`/`cell_height_px` 仅在终端提供时上报；未知时省略，由 server 使用默认
  尺寸；client 不假设像素尺寸；
- `image_protocol` 仍在 MVP1 的 `TerminalProfile` 中上报，但媒体已降级为普通文本行，不参与
  图片协议编码或资源读取。

### 5.3 主题切换

- 启动时选择预设/自动明暗；背景色变化或用户切换主题更新 `theme_mode`，触发新的
  `document.view` 请求（`RequestMeta.generation` 递增）；server 可复用普通文本布局，
  MVP1 不涉及媒体 `ResourceId` 或媒体事件；
- client 只重绘，不修改 server 返回的 token；
- 主题切换在失败/超时时保留旧主题并提示，不阻塞阅读。

## 6 CJK、宽字符与特殊 Unicode

### 6.1 宽度规则

| 内容 | 文档 View | 本地 UI 文本 |
| --- | --- | --- |
| ASCII 可见字符 | server `display_width` | `unicode-width` 1 |
| CJK 汉字、假名、谚文 | server `display_width`（通常 2） | `unicode-width` 2 |
| 全角标点/全角字母 | server `display_width`（通常 2） | 2 |
| emoji、肤色、旗帜 | server `display_width` | 整个字素簇为 2 |
| 组合附加符 | 并入所在字素簇 | 不单独占位，`e` 加组合重音为 1 |
| ZWJ 序列 | 不拆分字素簇 | 整个字素簇为 2，不按首字符或逐个标量求和 |
| ambiguous-width 字符 | server `display_width`，按 1 计算 | 默认 1，本机配置可改为 2 |
| 制表符 | server 在布局中处理 | 本地标签按 4 列 tab stop 展开 |

- 文档宽度只信任 server `ViewLine/Span.display_width`；client 不按 UTF-8 字节或标量
  重新计算文档列宽；
- 本地 UI 文本使用与 render 相同的算法：用 `unicode-segmentation` 切分扩展字素簇，
  对整个字素簇字符串调用 `UnicodeWidthStr::width`，行宽为各字素簇宽度之和，不对整行
  一次求宽。两侧使用同一主版本的依赖和同一份宽度夹具，因此结果一致；
- `Cell.width` 只能为 1 或 2。单独出现的零宽字符并入前一格，位于行首时不输出；宽度
  大于 2 的字素簇按 2 处理并记录诊断；
- ambiguous-width 的覆盖只影响本地 UI 文本。文档行始终使用 server 的宽度，否则会与
  布局不一致；
- 截断只发生在字素簇边界，追加省略符后重新计算宽度；文档正文不截断，超宽时由
  server 按宽度断行/硬断；窗口宽度不匹配时重新请求 View，而不是在 client 裁切文档；
- 全角标点避头尾、长 URL/标识符硬断、表格堆叠由 server layout 执行；client 不改变
  换行点；
- 物理限制（可渲染宽度小于单字素簇）由 server 输出占位/诊断，client 按普通 Cell
  渲染，不拆分字素簇。

### 6.2 终端差异

- 终端字体、行高与像素尺寸不作为布局输入；`cell_*_px` 仅作为可选能力上报；
- 终端不支持某类字符宽度时使用保守占位/诊断，保持 Cell Grid 不越界；
- 测试覆盖 Ubuntu-24.04 LTS 终端、tmux（手工）与无 TTY 的测试后端（CI）。

## 7 性能预算

| 场景 | 目标/策略 |
| --- | --- |
| 普通滚动 | 只栅格化当前可见 View 与少量相邻缓存 |
| 大文档 | 不持有整篇 Cell Grid；只保留当前视口及有限相邻 View |
| CJK 密集 | 字素簇宽度缓存、主题查表、避免逐字符重复计算 |
| resize 去抖 | 连续 resize 合并为最终尺寸请求；丢弃旧宽度结果 |
| 主题切换 | 复用本地 View 缓存（若版本/宽度一致）并请求新 `theme_mode` View；全量重绘 |
| 索引/事件洪峰 | 每帧处理上限与事件合并；不阻塞输入与绘制 |
| 搜索 | 输入去抖 150 ms；旧请求结果按 `query_id`/`IndexVersion` 丢弃 |

## 8 测试矩阵与快照

| 维度 | 取值 |
| --- | --- |
| 宽度 | 120、100、80、60、40 列 |
| 高度 | 正常、5 行边界、3 行极小、1 行 |
| 颜色 | `TrueColor`、`Ansi256`、`Ansi16`、`Mono`；`NO_COLOR` |
| 背景/主题 | 深色、浅色、未知、切换 |
| 文本 | ASCII、中文、全角标点、emoji、组合字符、ZWJ、制表符、ESC 序列、C1、双向控制符 |
| 内容 | 段落、标题、列表、引用、代码块、表格、媒体降级文本、诊断 |
| 终端 | 测试后端/无 TTY（CI）、Ubuntu-24.04 LTS 终端/tmux（手工） |

快照覆盖：三栏/两栏/单栏/Tiny 布局、状态栏、长路径截断、CJK 对齐、表格堆叠、代码块、
链接选中/跳转高亮、诊断标记、主题/颜色降级、索引进度提示。快照只比较 Cell Grid 稳定
表示，不包含转义序列细节；`insta` 快照变更需在 PR 说明原因。

宽度与映射另有属性测试：任意字符串经栅格化后，各单元格宽度之和等于 `display_width`；任意区间的 `covered_range` 都落在字素簇边界上。用例包含实体、转义、Tab、行内代码中的换行、组合字符、ZWJ 序列，以及跨强调标记的高亮。`sanitize` 另测：任意字符串处理后不含第 4.4 节表中的字符，执行两次与一次相同；片段中高亮之前有控制字符时，高亮仍落在原来的文字上。

测试层次与 CI 命令见 [ci-testing.md](ci-testing.md)。
