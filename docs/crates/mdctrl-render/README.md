# mdctrl-render 技术文档

> 文档状态：已确认 · 最后复核：2026-12-09

> render 负责把 Markdown 源文本转换成可布局的文档模型与视口视图，是 mdctrl 解析与渲染管线的实现。

## 1 定位

render 是 mdctrl 的解析与布局库。它接收源码、布局宽度、视口与解析选项，产出文档模型、布局行、渲染视图、抽取结果与诊断。render 以纯函数管线组织，相同输入与选项得到相同输出；运行时会话、文档读取、版本与持久化由 server 持有，媒体资源由 server 内的 media 服务持有。

render 使用 core 的 Document 语义与 protocol 的基础值、`View` 值模型（样式 token 等）。core 定义文档身份、状态、元数据、标签、生命周期与链接值；render 负责解析 Markdown 并把这些语义组织成可布局结构，不重新定义领域语义或 wire 映射。server 在运行时组合 render 的输出，client 负责终端栅格化与主题映射。

## 2 渲染管线

渲染管线分为 parse、doc-model、layout、view 四段，前一段的输出是后一段的输入。

```mermaid
flowchart LR
  Source["源文本"] --> Parse["parse"]
  Parse --> DocModel["doc-model"]
  DocModel --> Layout["layout"]
  Layout --> View["view"]
  DocModel --> Extract["metadata / outline / links"]
  View --> Server["server 投影"]
  Server --> Client["client 栅格化"]
```

parse 读取 Markdown 源文本，产出归一化 AST。AST 保留源码位置，覆盖 CommonMark、GFM 与项目扩展语法，包括 frontmatter、表格、任务列表、脚注、callout、数学公式、Mermaid、wiki 链接与图片。

doc-model 把 AST 转换为 `DocModel`。`DocModel` 在宽度确定之前建立，描述块与行内结构、语义角色与媒体节点；标题、frontmatter、标签、生命周期字段、大纲、链接目标与锚点从这一层抽取。

layout 接收 `DocModel`、终端宽度与视口，产出布局行、缩进、断行、表格列宽、代码块与媒体占位。布局使用 Unicode 显示宽度处理 CJK、全角标点、组合字符与 emoji，并建立源码位置到布局位置的映射。

view 从布局结果生成当前视口的 `RenderView`。`RenderView` 包含总行数、行与片段、样式、媒体描述与诊断，供 server 投影为 protocol `View`。

## 3 单一源码与位置句柄

Markdown 文件是 render 的唯一事实来源。render 流程保留一份 `SourceMap`，parse AST 与 doc-model 节点保存 `ByteSpan` 与属性，正文不复制进节点；layout 通过 `SourceMap` 读取、归一化文本并把渲染文本写入 `LayoutSpan.text`；`RenderView` 只携带当前视口的片段与 `SourceSpan`。

| 层 | 源码 | 文本 |
| --- | --- | --- |
| parse | `SourceMap` 一份 | AST 节点只存 `ByteSpan` |
| doc-model | 共享 `Arc<SourceMap>` | 节点只存 `ByteSpan` 与属性 |
| layout | 使用 `SourceMap` | 物化 `LayoutSpan.text`、归一化并计算宽度 |
| RenderView | 最终输出 | 当前视口片段与 `SourceSpan` |

parse 负责构建 `SourceMap`，doc-model 共享同一份源码句柄，layout 在布局时物化正文。标题、标签、生命周期、锚点与大纲标题作为语义属性在 doc-model 中物化。这样源码只保留一份，文本不在 AST 与 doc-model 中重复，宽度变化不需要重新解析 Markdown，源码位置始终可回溯。

## 4 输入、输出与协作

server 向 render 提供源文本、文档路径与版本、解析选项、布局宽度、视口与 `MediaMetrics`。render 返回 `RenderView`、抽取结果与诊断。

`RenderView` 包含当前视口的布局行、片段、`total_lines`、媒体占位与诊断。抽取结果包含标题、frontmatter、标签、生命周期字段、大纲、链接目标与锚点。可恢复的解析与布局问题以诊断返回，文档继续生成可用结果；超过大小/节点/深度限制或 parser 内部失败返回 fatal `ParseError`，不生成可用结果。

server 把 `RenderView` 投影为 protocol `View`，并补充媒体资源描述、最终链接分类，并把 `RenderStyle` 映射为 `style_token` 与修饰字段；media 服务生成资源并发布就绪事件；client 消费 View、映射样式 token 并栅格化为终端 Cell。

| 内容 | 归属 |
| --- | --- |
| Markdown 解析、`DocModel`、布局、`RenderView` | render |
| Document 身份、状态、元数据语义、生命周期、链接值 | core |
| protocol View、样式 token、值类型与 wire 投影 | protocol |
| 文档读取、版本、历史与协议投影 | server |
| 媒体资源生成、缓存、读取与降级 | media 服务 |
| 终端栅格化、主题映射、Cell Grid | client |

protocol 文档入口见 [mdctrl-protocol](../mdctrl-protocol/README.md)，core 文档入口见 [mdctrl-core](../mdctrl-core/README.md)。

## 5 文档地图与阅读路径

| 文档 | 内容 |
| --- | --- |
| [parse.md](parse.md) | 解析前端、归一化 AST、源码位置与解析诊断 |
| [doc-model.md](doc-model.md) | 位置句柄、`DocModel` 结构、块与行内模型、抽取与构建流程 |
| [layout.md](layout.md) | 响应式宽度、断行、表格、代码、媒体、视口与源码位置映射 |
| [view.md](view.md) | `RenderView`、行与片段、样式与媒体、诊断与 protocol 投影 |
| implementation.md（延后） | crate 布局、公共 API、parser 适配、布局缓存、性能与测试 |

阅读路径：

- 实现 parser：`parse` → `doc-model`
- 实现 layout：`doc-model` → `layout` → `view`
- 实现 server 投影：`view` → [protocol view.md](../mdctrl-protocol/domain/view.md)
- 评审 render：`parse` → `doc-model` → `layout` → `view`

## 6 跨篇约定

**源码位置**：parse 与 doc-model 使用 `ByteSpan` 和共享的 `SourceMap`；layout 把源码位置映射到布局行；`RenderView` 输出 protocol `SourceSpan`。源码位置支撑搜索命中、诊断、跳转与编辑定位；布局列由终端 Cell 栅格化处理，不进入 `SourceIndex`。

**宽度与 CJK**：`DocModel` 在宽度确定之前建立；layout 使用 Unicode 显示宽度计算断行、缩进、表格与代码块；`RenderView` 输出 `display_width`，client 按该值布置 Cell。全角标点、组合字符、emoji 与窄终端由 layout 统一处理。

**样式 token**：`DocModel` 分配标题层级、引用、列表标记、代码、链接等语义角色；layout 生成 `ResolvedStyle`，view 生成 `RenderStyle`，server 投影为 protocol `View` 的 `style_token` 与修饰字段（见 [protocol view.md](../mdctrl-protocol/domain/view.md)）；client 主题负责 token 到终端颜色与修饰的映射。

**媒体占位**：`DocModel` 识别公式、Mermaid 与图片节点；layout 预留 `LayoutMedia`；view 输出 `RenderMedia`；server 投影为 `MediaDescriptor`。媒体资源由 media 服务生成，就绪事件到达后 client 按资源标识替换占位区域。

**诊断**：parse、doc-model 的 frontmatter/标签/生命周期/锚点/脚注/媒体抽取，以及 layout 产生诊断；`RenderView` 汇总当前视口的行内诊断，workspace 级 findings 由 health 提供。诊断保留源码位置，供 client 标记与跳转。

**确定性**：相同源文本、解析选项、布局宽度与视口产生相同布局与视图。`DocModelKey` 由文档版本、parser 版本与解析选项版本组成；`DocLayoutKey` 为 `DocModelKey + width`。视口切片、主题映射与媒体就绪不触发布局，缓存由 server 管理。
