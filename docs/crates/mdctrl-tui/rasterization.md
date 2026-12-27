# 栅格化

> 文档状态：已确认 · 最后复核：2026-12-17

> View 是语义快照，Cell Grid 是终端事实：栅格化只做映射，不做重新排版。

**相关文档**：[mdctrl-tui](README.md) · [视图状态](view-state.md) · [主题与 CJK](theme-cjk.md) · [protocol view](../mdctrl-protocol/domain/view.md) · [protocol media](../mdctrl-protocol/domain/media.md) · [render view](../mdctrl-render/view.md) · [技术选型](../../techStack.md#5-终端渲染与-tui)

## 1 View 消费

View 由 server 生成，包含当前视口的结构化内容，字段以 [protocol view](../mdctrl-protocol/domain/view.md) 与 [render view](../mdctrl-render/view.md) 定稿为准：

| 字段 | 内容 | client 用途 |
| --- | --- | --- |
| `document` | `DocumentPath` | 校验归属与缓存键 |
| `version` | `DocumentVersion` | 判断版本与缓存失效 |
| `viewport` | server 实际使用的 `{ start_line, height, width }` | 匹配请求与窗格尺寸 |
| `total_lines` | 当前版本的布局行总数 | 滚动条与滚动范围 |
| `lines` | `[ViewLine]`，只包含当前视口布局行 | 生成 Cell 行 |
| `media` | `[MediaDescriptor]`，视口内媒体占位与状态 | 公式、Mermaid、图片与降级 |
| `diagnostics` | `[ViewDiagnostic]`，视口内诊断 | 标记与提示 |

`ViewLine` 提供 `block_id`、`kind`、`display_width`、`source_span?`、`media_id?` 与 `spans`。`Span` 提供 `text`、`style_token`、`emphasis?`、`strong?`、`strikethrough?`、`code?`、`display_width`、`source_span?`、`anchor?` 与 `link?`。`display_width` 由 server 按 Unicode 显示宽度计算，client 以它为准布置 Cell，不重新断行或计算文档宽度；空白布局行投影为空文本、空 `spans`、`display_width = 0`。`ViewLink` 的目标分类与 `MediaDescriptor.id` 的 `ResourceId` 映射由 server 完成。

client 的栅格化输入固定为：View、窗格矩形、终端能力、主题映射。输出是 Cell Grid 与光标位置。首版每次返回完整 View，不包含水平偏移或增量补丁；`view.incremental` 是否协商不影响当前消费流程。

规则：

- View 的路径必须匹配当前文档，请求代次必须匹配当前代次；
- 首次加载接受第一个响应，并原子建立版本与缓存；
- `latest` 请求接受 server 当前版本，版本变化时清空选择并夹紧滚动；
- `exact` 请求只接受同版本响应；返回 `document.version_mismatch` 时丢弃并按 `latest` 重新请求；请求模式定义见[视图状态](view-state.md#5-与-server-视图对齐)；
- View 的 `viewport.width` 必须匹配请求宽度，否则按[窗格布局](layout.md)重新请求；`viewport.start_line` 以响应为准；
- 只绘制 View 返回的完整行，不推测视口外内容；
- 源位置随 span 保留，用于选择、诊断与跳转；行内链接样式由 `ViewLink` 表达；
- 未识别的 `style_token` 回退到 `text` 并记录诊断。

## 2 Cell Grid

Cell Grid 是窗口大小的二维缓冲区：

```rust
struct Cell {
    grapheme: Grapheme,
    style: CellStyle,
    width: u8,        // 1 或 2
    continuation: bool,
}
```

规则：

- 一个 Cell 保存一个字素簇，不拆分组合字符；
- 宽字符占两个 Cell，后一格标记为 continuation；
- 每帧缓冲必须完整表示当前画面：未写入区域填空白，宽字符变窄时清除旧的 continuation Cell；
- 增量输出可以跳过未变化区域，但逻辑缓冲不得依赖上一帧残留内容；
- 样式只保存语义解析后的终端样式，不保存 token；
- 光标位置与 Cell 坐标一一对应。

## 3 栅格化步骤

```text
View
  → 行模型（ViewLine 的 Span 序列）
  → Cell 布局（按 span.display_width 与字素簇铺格）
  → 样式解析（token + 修饰字段 → 终端样式）
  → 写入 Cell Grid
  → 脏行 diff
  → 后端输出
```

每一步保持纯函数：相同的 View、尺寸、主题与能力产生相同的 Cell Grid，便于快照测试。文档行宽不重算；本地界面标签才由 client 按字素宽度计算。

## 4 宽字符与换行

- 文档行以 server `display_width` 为准，client 以字素簇为单位将文本铺入 Cell；
- 全角标点按宽度 2 处理；emoji 按终端显示宽度处理，优先使用宽度 2；零宽连接符序列不拆分；
- 文档断行、硬断、表格堆叠与标点避头尾由 server 完成，每行宽度不超过请求宽度，client 不重新排版；
- 响应行宽与请求宽度不匹配时，client 丢弃并按当前宽度重新请求 View，不自行截断文档内容；
- 本地界面标签（按钮、状态栏、面板标题）由 client 负责换行或截断，截断在字素簇边界并追加省略符，与文档 View 的断行规则分离；
- 终端宽度小于单个字素簇时，client 只渲染 server 的物理限制占位，不尝试截断或拆分该字素。

## 5 样式映射

View 提供基础语义 `style_token` 与正交修饰字段，client 映射为终端样式：

| 来源 | 取值 | 映射 |
| --- | --- | --- |
| `style_token` | `text`、`muted`、`accent`、`link`、`code`、`heading1`–`heading6`、`quote`、`table_header`、`marker`、`success` / `warning` / `danger`、`diagnostic_error` / `diagnostic_warning` / `diagnostic_info` | 基础前景、背景与终端修饰 |
| 修饰字段 | `emphasis`、`strong`、`strikethrough`、`code` | 与基础 token 叠加 |
| client UI token | `selection`、`border`、`border_focus` 等 | 仅用于窗格、选择与覆盖层，不属于 View token |

规则：

- client 先应用 `style_token`，再叠加 `emphasis`、`strong`、`strikethrough`、`code`；
- `code` 修饰表示行内代码，代码块由 `style_token = code` 表达；
- 链接样式由 `ViewLink` 表达，不新增复合 token；
- 未知 `style_token` 回退到 `text` 并记录诊断；
- 终端颜色、背景与降级映射见[主题与 CJK](theme-cjk.md)。

## 6 终端能力与降级

客户端在握手时通过 `TerminalProfile { width, height, cell_width_px?, cell_height_px?, color_depth, image_protocol, theme_mode }` 声明终端能力；View 请求可以更新宽度与 `theme_mode`。探测结果决定渲染路径：

| 能力 | 探测方式 | 降级 |
| --- | --- | --- |
| 颜色数 `color_depth` | `TERM`、`COLORTERM`、能力查询 | `true_color` → `ansi256` → `ansi16` → `mono` |
| 真彩色 | `COLORTERM=truecolor` 等 | 近似到调色板 |
| 背景色 / `theme_mode` | OSC 11 查询 | 超时使用未知或默认主题 |
| 同步输出 | 能力查询 | 逐帧刷新 |
| 鼠标 | 终端支持 | 仅键盘 |
| 图片协议 `image_protocol` | `kitty`、`sixel`、`iterm2`、`half_block` 探测 | `half_block` → `none` 占位文本 |
| 单元格像素尺寸 | 终端能力查询或用户配置 | 未知时省略，server 使用默认尺寸，client 按 Cell 缩放 |
| 备用屏幕 | 终端支持 | 主屏幕绘制并保存/恢复 |

探测失败不阻塞启动；使用保守默认值，并在诊断中记录探测结果。`terminal` 与 `limits` 以握手 Welcome 为准；若请求得到 `protocol.limit_exceeded`（例如超出 `max_view_lines`），减小视口高度或结果数量后重试。

## 7 增量刷新

本节指终端输出层的有差量重绘，不是 protocol `view.incremental`：

- 只输出脏行，未变化行跳过；
- 脏行按连续区间合并，减少转义序列；
- 光标移动与样式切换合并为一次输出；
- 同步输出可用时整帧包裹在同步区间内；
- 大范围变化（resize、主题切换）按全量重绘处理；
- 输出失败视为终端断开，进入退出路径。

## 8 媒体占位

- 公式、Mermaid 与图片先按 `MediaDescriptor.reserved` 绘制固定占位块；
- 资源就绪后按 `actual` 缩放到预留区域，不改变布局行；
- `media.ready` / `media.failed` 携带 `document_version`；client 先丢弃版本不符的事件；`resource_id` 命中当前 View 时通过 `media.read` 分块读取并替换对应区域，未知 ID 时重新请求 View；
- 资源失败或终端无图片协议时显示 `fallback`（文本近似、源码或 alt）；
- 缓存淘汰后 `media.read` 返回 `media.not_found`，client 重新请求 View 获取当前 `ResourceId`；
- 图片编码与缩放不在渲染线程阻塞输入，使用分块读取与预解码结果；`cell_width_px` / `cell_height_px` 用于 server 位图化，缺失时使用默认尺寸。

## 9 性能预算

| 场景 | 目标 |
| --- | --- |
| 普通滚动 | 每帧只栅格化可见行与相邻少量行 |
| 大文档 | 不持有完整 Cell Grid，仅窗口大小 |
| 宽字符密集 | 字素簇宽度缓存，避免重复计算 |
| 连续 resize | 去抖后只按最终尺寸请求一次 View |
| 媒体替换 | 只重绘局部区域 |

## 10 测试关注点

- Cell Grid 快照：CJK、emoji、组合字符、宽窄混合；
- 样式映射快照：`style_token` 与 `emphasis` / `strong` / `strikethrough` / `code` 组合；未知 token 回退；
- 降级矩阵：无颜色、无图片、无同步输出、无单元格像素尺寸；
- 增量刷新：脏行 diff 的输出序列，与协议 `view.incremental` 区分；
- 尺寸变化与 `generation`：重新请求、宽度不匹配丢弃与缓存失效；
- 媒体：`reserved` / `actual` / `fallback`、`media.ready` / `media.failed` 版本与 `resource_id` 匹配、`media.read` 分块读取。

测试后端与夹具见[测试](testing.md)。
