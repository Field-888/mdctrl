# 主题与 CJK

> 文档状态：已确认 · 最后复核：2026-12-17

> 主题是语义映射，CJK 是宽度事实：两者都在 client 收口，避免样式与排版散落。

**相关文档**：[mdctrl-tui](README.md) · [栅格化](rasterization.md) · [窗格布局](layout.md) · [protocol view](../mdctrl-protocol/domain/view.md) · [protocol media](../mdctrl-protocol/domain/media.md) · [技术选型](../../techStack.md#5-终端渲染与-tui)

## 1 主题模型

server 在 View 中提供语义 token，client 负责把 token 映射为终端样式。主题不携带具体颜色值，只定义 token 到样式的规则。View 的 `style_token` 以 [protocol view](../mdctrl-protocol/domain/view.md#4-样式-token-与主题) 为准：

| View `style_token` | 用途 | 示例默认 |
| --- | --- | --- |
| `text` | 正文 | 终端默认前景 |
| `muted` | 次要信息 | 暗灰 |
| `accent` | 强调与可交互元素 | 蓝/青 |
| `link` | 链接 | 蓝/青 |
| `code` | 行内代码与代码块 | 前景 + 背景 |
| `heading1`–`heading6` | 标题层级 | 加粗/主题色 |
| `quote` | 引用 | 次要色 |
| `table_header` | 表头 | 加粗/背景 |
| `marker` | 列表标记 | 次要色 |
| `success` / `warning` / `danger` | 状态 | 绿 / 黄 / 红 |
| `diagnostic_error` / `diagnostic_warning` / `diagnostic_info` | 诊断标记 | 错误 / 警告 / 信息色 |

Span 的 `emphasis`、`strong`、`strikethrough`、`code` 是与 `style_token` 正交的修饰字段；client 先应用 token，再叠加修饰。`code` 修饰表示行内代码，代码块由 `style_token = code` 表达；链接样式由 `ViewLink` 表达，不新增复合 token。

`selection`、`border`、`border_focus` 等属于 client UI token，只用于窗格、选择和覆盖层，不属于 View 的 `style_token`。

主题文件支持：

- 选择预设；
- 覆盖单个 token；
- 根据终端背景自动选择亮色或暗色主题；
- 禁止在主题中写死终端特定的转义序列。

## 2 主题选择与探测

```mermaid
flowchart LR
  Start[启动] --> Detect[探测颜色能力]
  Detect --> QueryBG[OSC 11 查询背景]
  QueryBG -->|成功| Pick[选择明/暗主题]
  QueryBG -->|超时| Default[使用默认主题]
  Pick --> Apply[应用映射]
  Default --> Apply
```

规则：

- 探测失败不阻塞启动；
- `NO_COLOR` 存在时禁用颜色，保留修饰；
- 终端背景变化通过事件或重启生效；
- 主题模式变化时更新 `theme_mode` 并重新请求 View；server 可复用普通文本布局，但媒体资源的 `ResourceId` 可能因主题变化而改变；
- client 收到新 View 后重绘，不自行改写 server 返回的样式 token；
- 对比度不足时给出警告，不强制修改用户选择。

## 3 颜色降级

| 能力 | 策略 |
| --- | --- |
| 真彩色 | 直接使用 RGB |
| 256 色 | 映射到最近调色板 |
| 16 色 | 映射到基础色，保留修饰 |
| 单色 | 仅使用粗体、反色与下划线 |

降级映射保持语义区分：错误与警告在 16 色下仍需可区分。映射表随主题提供，不依赖运行时的近似算法。

## 4 CJK 宽度

宽度计算以字素簇为单位，数据来源为 Unicode 宽度属性。

| 内容 | 宽度 |
| --- | --- |
| ASCII 可见字符 | 1 |
| CJK 汉字、假名、谚文 | 2 |
| 全角标点与全角字母 | 2 |
| emoji | 通常 2，按终端实测 |
| 组合附加符 | 0（并入前一字素簇） |
| 零宽连接符序列 | 整体按首字符宽度 |
| 制表符 | 按列对齐展开，不参与宽度估算 |

规则：

- 不按字节或 Unicode 标量拆分显示；
- 文档行由 server 按宽度断行并给出 `display_width`；client 不重排，按字素簇铺入 Cell；
- 响应行宽与请求宽度不匹配时，client 整体丢弃并重新请求 View，不自行裁切文档内容；
- 本地界面标签截断在字素簇边界，追加省略符后重新计算宽度；
- 表格、代码块与边框的文档布局由 server 按显示宽度生成，client 不按字符数重排；
- 光标移动以 Cell 为准，跳过 continuation 单元。

## 5 全角标点与断行

- 行首禁止出现收尾标点（`，。、；：！？）】》`）；
- 行尾禁止出现起始标点（`（【《「`）；
- 连续标点整体移动，不拆分；
- 以上避头尾规则由 server 在文档布局阶段执行，不依赖 client；
- 中英文混排按 server 提供的换行点处理；
- client 不重新断行，只处理视口截断与宽度不匹配后的重新请求。

## 6 窄终端

| 宽度 | 策略 |
| --- | --- |
| ≥ 80 列 | 完整显示代码块、表格与状态栏 |
| 60–79 列 | 表格由 server 堆叠/换行布局，状态栏压缩 |
| 40–59 列 | server 压缩装饰与缩进，client 隐藏次要 UI 列，行号可选 |
| < 40 列 | 只显示正文与提示，禁用侧栏，按 server 极窄布局渲染 |

窄终端下：

- 保持字符完整优先于信息密度；
- 文档内容由 server 按当前宽度换行或硬断，client 不使用水平滚动，也不自行折行；
- View 不表达水平偏移；窗口变窄时重新请求对应宽度的 View；
- 状态栏只保留路径、模式与连接状态；
- 覆盖层宽度不超过终端宽度减去边距。

## 7 无障碍与可读性

- 不仅依赖颜色表达状态，同时使用符号或文本；
- 选中状态使用反色或背景，不只改变前景；
- 支持高对比主题；
- 终端可提供单元格像素尺寸时通过 `TerminalProfile.cell_width_px` / `cell_height_px` 传给 server；缺失时使用 server 默认尺寸，client 按 Cell 缩放，不自行假设像素尺寸；
- 闪烁与动画默认关闭，可通过配置开启。

## 8 性能

- 字素簇宽度缓存按字符内容键控，用于本地界面文本与 Cell 铺设；
- 主题映射在启动时编译为查表结构；
- 样式切换合并，减少转义序列；
- 大段 CJK 文本直接使用 server `display_width`，避免逐字符重复计算；
- 主题切换重新请求带新 `theme_mode` 的 View，server 可复用 DocModel / DocLayout，client 只重绘。

## 9 测试矩阵

| 维度 | 取值 |
| --- | --- |
| 宽度 | 120、100、80、60、40 |
| 颜色 | truecolor、256、16、无色 |
| 背景 | 深色、浅色、未知 |
| 文本 | ASCII、中文、全角标点、emoji、组合字符 |
| 样式 | `style_token`、四类修饰字段、未知 token 回退 |
| 终端 | Linux 终端、WSL、常见复用器 |

快照覆盖：三栏布局、窄终端、表格堆叠、代码块、选中与诊断标记、修饰字段叠加。手工验证覆盖真实终端中的图片协议、单元格像素尺寸与背景探测。

## 10 与其他文档的关系

主题映射的执行位置见[栅格化](rasterization.md)；窗格宽度与断点见[窗格布局](layout.md)；技术选择依据见[技术选型](../../techStack.md#5-终端渲染与-tui)。
