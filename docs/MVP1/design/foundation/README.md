# MVP1 foundation 阶段设计

> 文档状态：评审中 · 最后复核：2026-12-23

**维护人**：Field-888

**参与**：ylgd0915（workspace、document、history 领域语义及 server 对接） · silkage15（View 消费、CJK 与终端栅格化）

**相关文档**：[MVP1 总体规划](../../README.md) · [MVP1 设计编写规范](../README.md) · [产品愿景](../../../vision.md) · [架构](../../../architecture.md) · [技术选型](../../../techStack.md) · [开发计划](../../../devPlan.md)

**目录**

- [1 定位与目标](#1-定位与目标)
- [2 范围与边界](#2-范围与边界)
- [3 模块职责与整体协作](#3-模块职责与整体协作)
- [4 设计原则](#4-设计原则)
- [5 文档地图与阅读路径](#5-文档地图与阅读路径)
- [6 跨模块接口与关键决策摘要](#6-跨模块接口与关键决策摘要)
- [7 依赖与验证摘要](#7-依赖与验证摘要)

## 1 定位与目标

foundation 是 MVP1 的语义与契约基础。它为 server 和 clients 提供三样东西：**统一的协议契约、确定的领域语义、可预测的 Markdown 解析与布局管线**。在“找—读—跳转”这条主路径中，文件扫描、监听、索引、持久化和会话调度由 server 负责，键盘交互、窗格布局与终端栅格化由 clients 负责，foundation 负责把“文档是什么、一段 Markdown 如何变成当前视口、这些结果如何通过协议表达”定义清楚。

```mermaid
flowchart LR
  subgraph Clients["clients"]
    TUI["mdctrl-tui"]
    CLI["mdctrl-cli"]
  end
  subgraph Server["mdctrl-server"]
    S["服务、调度与状态"]
    M["media（MVP1 占位）"]
  end
  subgraph Foundation["foundation"]
    P["mdctrl-protocol<br/>wire 契约"]
    C["mdctrl-core<br/>领域语义"]
    R["mdctrl-render<br/>解析与布局"]
  end
  TUI -->|"Request / Response / Event"| S
  CLI -->|"Request / Response / Event"| S
  S --> P
  S --> C
  S --> R
  S -.-> M
  R --> C
  R --> P
  C --> P
```

围绕 MVP1，foundation 要达成四类目标：

- **协议可实施**：把 MVP1 所需的控制原语、服务原语、载荷、错误、警告与事件固定为可编码、可校验、可测试的 Rust 类型和 wire 契约，使 TUI、CLI、server 使用同一套语义。
- **领域规则可复用**：用纯值类型与纯函数表达工作区、文档、历史和控制模型，使 server 可以在读取、观察、投影和重放时复用同一套规则，而不把领域判断散落在 I/O 代码中。
- **阅读结果稳定**：让同一份源码在相同解析选项、宽度和视口下得到相同模型、布局和视图；让中文、全角标点、组合字符与窄终端下的排版行为有统一规则和源码位置可回溯。
- **边界清晰**：明确 server 内 `media` 在 MVP1 只承担占位与降级边界，不把公式、Mermaid、图片的真实渲染能力或外部进程依赖带入第一阶段。

本设计服务于 [MVP1 总体规划](../../README.md) 定义的“找—读—跳转”路径，约束和取舍以[产品愿景](../../../vision.md)、[架构](../../../architecture.md) 与[技术选型](../../../techStack.md) 为依据。具体接口的实现状态与后续任务以 [Issue #14](https://github.com/Field-888/mdctrl/issues/14) 为准。

## 2 范围与边界

MVP1 的范围以[MVP1 总体规划第 2 节](../../README.md#2-功能范围)为准。foundation 只交付支撑只读阅读与检索的能力，不借机提前实现后续阶段的能力，也不为尚未进入范围的模块建立空壳。

### 2.1 本阶段实现

| 模块 | MVP1 实现内容 |
| --- | --- |
| `mdctrl-protocol` | 控制原语与 MVP1 服务原语的描述符、请求/回复、事件、错误与警告；基础值、消息信封、能力协商、原语注册表、编解码与校验 |
| `mdctrl-core` | Workspace 的根状态、路径规则与配置组装；Document 的状态、元数据、标签、生命周期与链接分类；History 的最小观察链与 `History::new` / `Default`；Bus 注册与同步分派；`CoreError` / `ErrorReport` 错误模型 |
| `mdctrl-render` | `parse`、`build_doc_model`、`layout`、`render_view` 纯函数管线；GFM、表格、代码、引用、callout、frontmatter、脚注与扩展节点识别；CJK、宽字符、全角标点避头尾与窄终端布局；源码位置映射、样式 token、媒体文本降级与诊断 |
| server 内 `media` 占位 | MVP1 不生成媒体资源、不启动渲染器、不读取图片内容；render 识别媒体节点并在 layout 中降级为普通文本行；server View 装配构造不可显示的 `MediaMetrics` 并固定 `View.media = []`；clients 按普通布局行显示。`server/src/media/` 仅作为 `MediaMetrics` 占位契约与类型转发的轻量模块 |

### 2.2 非目标

以下能力不在 MVP1 foundation 范围内，设计中不展开实现细节，也不为未来能力预建空模块；`server/src/media/` 作为当前媒体占位契约与类型转发模块属于本阶段的明确边界：

- daemon、本地 IPC、`mdctrl serve` 与多客户端连接；
- 编辑、写入提案、审批、撤销与编辑状态的热重载；
- 历史查询、历史树展示、版本恢复；
- Git 元数据、健康检查、Agent、MCP 与插件宿主；
- 数学公式、Mermaid 与图片的实际渲染、终端图片协议与媒体缓存；
- 代码语法高亮、拼音匹配；
- 新增 crate 拆分与异步运行时。

这些能力所需的长期边界已在各 crate 技术文档中定义。MVP1 保留的兼容点限于协议描述符与注册表、持久 schema 版本、配置模型、render 的可扩展解析选项以及 server `src/media/` 的 `MediaMetrics` 占位契约；`src/media/` 承担当前阶段媒体指标的契约与类型转发，后续阶段再扩展为运行时服务。其余能力不在本阶段建立空实现或占位命令。

## 3 模块职责与整体协作

### 3.1 模块职责

foundation 内各模块的职责按“协议只表达契约、core 只定义语义、render 只做解析与布局、media 只保留占位边界”划分。长期设计以 [mdctrl-protocol](../../../crates/mdctrl-protocol/README.md)、[mdctrl-core](../../../crates/mdctrl-core/README.md)、[mdctrl-render](../../../crates/mdctrl-render/README.md) 与 [server media 设计](../../../crates/mdctrl-server/media.md) 为准，本阶段设计只确定 MVP1 的实现子集与具体接口。

| 模块 | 负责 | 不负责 | 主要产物 |
| --- | --- | --- | --- |
| `mdctrl-protocol` | 原语与消息契约、基础值、DTO、错误码与警告码、事件、能力标识、编解码、描述符与校验 | 领域状态转换、文件 I/O、持久化、调度、权限决策、终端呈现 | 类型化 `Request` / `Response` / `Event`、`Reply<T>`、`PrimitiveDescriptor`、`PrimitiveRegistry`、`codec`、`Validate` |
| `mdctrl-core` | Workspace、Document、History、Bus 与 Error 的领域值、状态转换和不变量 | 文件系统、时钟、环境变量、线程、持久化、wire 编解码、ID 生成 | `Workspace`、`Document`、`History`、`Bus`、`CoreError`、`ErrorReport` 及纯转换函数 |
| `mdctrl-render` | Markdown 语法解析、语义模型、布局、视口切片、源码位置映射、诊断与样式角色 | 文件读取、文档版本、缓存调度、媒体生成、链接最终分类、终端颜色与 Cell 栅格化 | `ParseOutput`、`DocModel`、`DocLayout`、`RenderView`、`SourceMap`、`SourceIndex`、诊断与缓存键 |
| server 内 `media` 占位 | 保留媒体类型形状与空媒体投影约定；`src/media/` 转发 `MediaMetrics` 类型并提供不可显示指标构造契约 | 产出媒体描述符或 `ResourceId`、生成预留区、启动外部渲染进程；媒体文本降级由 render layout 完成，资源生成与读取留待后续媒体阶段 | MVP1 空媒体投影与文本降级边界 |

### 3.2 整体数据流

MVP1 的阅读主链路从 Markdown 源文本开始，到客户端在终端 Cell 网格中显示结束：

```mermaid
flowchart LR
  Source["Markdown 源文本"] --> Parse["parse<br/>SourceMap + 位置句柄 AST"]
  Parse --> Model["DocModel<br/>块、行内、元数据、大纲、原始链接、媒体节点"]
  Model --> Layout["layout<br/>宽度、断行、表格、代码、媒体文本降级"]
  Layout --> RenderView["RenderView<br/>当前视口行与片段"]
  RenderView --> View["protocol View<br/>server 投影文档、版本、视口、诊断"]
  View --> Cells["client 栅格化<br/>Cell Grid"]
  Model -.->|"抽取标题、大纲、正文、链接"| Derived["server 索引与检索"]
```

这条链路中有三个必须保持的边界：

- **源文本只保留一份**。`parse` 构建 `SourceMap`，AST 与 `DocModel` 保存 `ByteSpan` 与属性，`layout` 按需读取并物化渲染文本，`RenderView` 只携带当前视口的片段与源码区间。宽度变化只重跑布局，不重新解析 Markdown，源码位置始终能够回到原始文件。
- **布局由 server 生成，cell 由 client 布置**。`DocModel` 与宽度无关，`DocLayout` 按宽度生成，`RenderView` 按视口切片，server 把它们投影为 protocol `View`；client 按 `display_width` 栅格化，不重新断行，也不自行改变语义样式。
- **协议与领域模型分离**。protocol 的 DTO 只表达 wire 形状，core 的领域类型表达语义，render 不重新定义领域语义，server 负责把领域结果与渲染结果投影成 protocol 载荷并处理持久化、调度和错误映射。

### 3.3 依赖与协作规则

依赖方向遵循[架构第 12 节](../../../architecture.md#12-模块与-crate)：

```text
mdctrl-protocol（无内部依赖）
  ↑
mdctrl-core
  ↑
mdctrl-render
  ↑
mdctrl-server
```

- `mdctrl-protocol` 不依赖 core、render、server 或任何客户端，不执行业务判断，不读取文件、网络或时钟。
- `mdctrl-core` 只依赖 protocol 的基础值，不依赖 render、server 或客户端；不构造 protocol 的请求/回复 DTO，不实现 serde。
- `mdctrl-render` 依赖 core 与 protocol，但只消费领域语义与基础值；不依赖 protocol 的 domain DTO，不实现 serde，不访问文件系统或全局状态。
- `mdctrl-server` 组合 core、render 与 protocol，负责 I/O、持久化、调度、版本、缓存、协议投影和 `media` 占位边界；`mdctrl-tui` 只消费 protocol `View`，不依赖 render 内部类型。

同一模块同一时间保持一个协调的写入者；跨模块接口由提供方与使用方在设计评审中确认，变更同步到 `interfaces.md` 并回到相关 Issue 留痕。

## 4 设计原则

### 4.1 与产品愿景的呼应

foundation 的设计原则直接承接[产品愿景第 6 节](../../../vision.md#6-设计原则)，并结合 MVP1 的只读范围落成可执行的工程规则：

| 愿景原则 | foundation 的落实 |
| --- | --- |
| **一切皆 Markdown** | Markdown 源文件是唯一事实来源。`DocModel`、`DocLayout`、`RenderView` 与索引抽取结果都是从源文本派生的不可变结果，不承担持久化事实；缓存可以淘汰和重建，源码位置始终指向原始文件。 |
| **零迁移接入** | 直接解析仓库中已有的 Markdown：frontmatter 可选，缺失时仍能解析正文并生成 View；不要求改写路径、frontmatter 或文件格式。畸形输入通过诊断或降级结果继续呈现，不因个别语法问题要求迁移文档。 |
| **约定优先于配置** | 解析选项、GFM 扩展、frontmatter 处理、布局宽度规则、标签与生命周期归一化都提供确定的默认约定。core 给出配置模型与默认值，只有需要覆盖时才通过配置改变；未知配置不阻断阅读，非法值才显式报错。 |
| **排版纪律** | 间距、断行、缩进、表格列宽、代码换行、媒体文本降级与显示宽度规则集中在 render 中，client 只按 `display_width` 栅格化。主题只改变样式 token 到终端样式的映射，不改变布局节奏；CJK、全角标点避头尾与窄终端降级属于同一套排版规则。 |
| **单一命令总线** | 所有入口共享同一组 protocol 原语与消息语义。TUI、CLI、测试与未来扩展都通过 `Request` / `Response` / `Event` 和 `Reply<T>` 使用 read/search/index 能力，不在客户端或 foundation 内另开绕过协议的私有业务入口。 |
| **写入必须审批** | MVP1 是只读阶段，foundation 不提供任何直接修改工作区文件的能力；`document.view` 只读取已发布快照并记录观察，不改变文档内容。后续编辑能力必须进入 write 域的提案与审批路径，不能在 core 或 render 中增加隐式写入口。 |
| **能力不足时降级** | 公式、Mermaid 与图片在 MVP1 由 render layout 降级为普通文本行（源码或 alt 与目标）；解析问题优先产生带源码位置的诊断并保留可读结果，超过大小、深度或节点限制才返回 fatal `ParseError`；终端能力不足时由 clients 在语义 token 范围内降级样式，核心阅读路径始终可用。 |
| **协议式解耦** | protocol 先于界面实现，TUI 与 CLI 共享同一套原语、载荷和错误模型；server 生成布局并投影 View，client 只持有视图状态并栅格化。protocol、core、render 各自保持无环、单向依赖，新增前端无需重写领域逻辑。 |
| **扩展优先** | MVP1 不实现插件与 Agent，但保留可扩展边界：协议描述符与注册表支持后续原语和插件命令，render 的解析选项与节点模型为媒体扩展留出位置，样式使用语义 token 而非终端专属颜色。当前阶段只保留 `server/src/media/` 这一媒体占位契约模块，其余未来能力不预建空模块、不引入无调用方的抽象。 |

### 4.2 工程约束

在上述产品原则之外，foundation 的实现还遵守以下约束：

- **同步、确定、无副作用**：core 与 render 为同步纯函数库，不读取系统时钟、环境变量、文件或网络，不启动线程，不使用全局可变状态；相同输入必须得到相同输出。
- **错误边界清晰**：库错误使用 `thiserror`，公开可失败操作返回 `Result<T, ErrorReport>` 或明确的协议/校验错误；生产代码不使用 `unwrap` 与 `expect`；crate 顶层禁止 `unsafe`。render 对可恢复问题返回诊断，对超出硬限制或 parser 内部失败返回 fatal 错误。
- **不承担未约定的依赖**：不引入异步运行时；不把外部渲染器、Git 或网络客户端带入 foundation；新增依赖按 workspace 统一管理，并在对应设计中说明用途、版本、feature、许可证、体积影响与回退方案。
- **版本语义各司其职**：`DocumentFingerprint` 表达内容身份，用于 exact 匹配和写入基准；`DocumentRevision` 只用于 server 生命周期内的排序与展示；`DocModelKey` 由内容指纹、parser 版本与解析选项版本组成；`IndexVersion` 与 `ViewGeneration` 由各自所有者维护，不互相替代。
- **源码位置不可丢**：parse 与 doc-model 使用 `ByteSpan` 和共享 `SourceMap`，layout 生成 `SourceIndex` 与 `SourceSpan`；搜索命中、诊断、跳转与大纲定位都依赖这条位置链路。
- **平台基线明确**：MVP1 仅面向 **Ubuntu-24.04 LTS**，构建与验收以该环境为准；Windows、Linux、WSL 三平台构建不作为 MVP1 的门禁，长期跨平台兼容仍由各 crate 技术文档约束。
- **CJK 与宽度优先验证**：渲染与布局变更必须验证中文、全角标点、组合字符、emoji、Tab、超宽代码与 40–120 列终端；宽度规则由 render 统一提供（ambiguous-width 默认按非 CJK 宽度处理），clients 与测试遵循同一组语料类别与宽度预期，各方向测试夹具按该规则自行维护。

## 5 文档地图与阅读路径

### 5.1 内部文档索引

foundation 的阶段设计按主题拆分为以下子文档，均已按“逐份完成”的方式建立并保持评审中状态，后续在评审与实现过程中同步更新。

| 文档 | 内容 | 状态 |
| --- | --- | --- |
| [protocol.md](protocol.md) | MVP1 协议子集：控制原语与服务原语、消息与信封、基础值、载荷、错误与警告、事件、能力协商、描述符、注册表、编解码与校验 | 评审中 |
| [core.md](core.md) | Workspace、Document、History、Bus、Error 的 MVP1 实现子集：模型、状态转换、公共 API、配置与路径规则 | 评审中 |
| [render.md](render.md) | parse、DocModel、layout、RenderView、SourceMap/SourceIndex、GFM 与扩展、CJK/宽度/断行、媒体降级、缓存键与 `Send + Sync` 约束 | 评审中 |
| [media.md](media.md) | server 内 media 在 MVP1 的职责、占位与文本降级规则、与 render/view/client 的边界 | 评审中 |
| [interfaces.md](interfaces.md) | foundation 提供和需要的跨模块接口、线程与生命周期约束、错误边界 | 评审中 |
| [testing.md](testing.md) | foundation 内部测试层次、关键场景、夹具、快照与属性测试、跨模块契约用例、CI 命令与验收对应 | 评审中 |
| [tasks.md](tasks.md) | 开发任务 FD-01～FD-12、依赖关系、完成条件，以及与 server、clients 任务的衔接 | 评审中 |

### 5.2 阅读路径

| 目标 | 建议阅读顺序 |
| --- | --- |
| 了解 foundation 全局 | 本文 → `interfaces.md` → 各模块设计 |
| 实现 protocol | `protocol.md` → `interfaces.md` → [protocol 长期文档](../../../crates/mdctrl-protocol/README.md) |
| 实现 core | `core.md` → `protocol.md` → `interfaces.md` → [core 长期文档](../../../crates/mdctrl-core/README.md) |
| 实现 render | `render.md` → `core.md` → `protocol.md` → `media.md` → [render 长期文档](../../../crates/mdctrl-render/README.md) |
| 接入 server / clients | `interfaces.md` → 对应模块设计 → `testing.md` |
| 评审与验收 | 本文 → `interfaces.md` → 对应子文档 → `testing.md` |
| 安排开发 | `tasks.md` → 对应子文档 → `testing.md` |

### 5.3 文档关系

```mermaid
flowchart TB
  README["README.md<br/>阶段定位、范围与导航"]
  P["protocol.md"]
  C["core.md"]
  R["render.md"]
  M["media.md"]
  I["interfaces.md"]
  T["testing.md"]
  K["tasks.md"]

  README --> P
  README --> C
  README --> R
  README --> M
  README --> I
  README --> T
  README --> K
  C --> P
  R --> C
  R --> P
  M --> R
  I --> P
  I --> C
  I --> R
  I --> M
  T --> P
  T --> C
  T --> R
  T --> M
  T --> I
  K --> T
  K --> I
```

图中七份子文档均已建立并保持评审中状态。README 只保留总体定位、边界、原则和导航，不复制子文档中的字段表、类型定义、算法和测试用例；同一信息只在一个位置维护。

## 6 跨模块接口与关键决策摘要

[Issue #23](https://github.com/Field-888/mdctrl/issues/23) 中与 foundation 相关的确认项已在设计开始前取得初步确认。以下摘要记录结论与设计落点，便于在阅读子文档时对照；这些结论将在对应设计中验证，最终以设计评审结论和 Issue 回写为准，详细接口见 `interfaces.md`。

| 编号 | 初步确认结论 | 设计落点 |
| --- | --- | --- |
| P1 | 基础依赖分批引入并由 workspace 统一管理；`libsimple` 先独立验证，通过并获人工确认后再加入；MVP1 仅面向 Ubuntu-24.04 LTS，三平台构建不作为门禁；foundation 具体依赖清单见各模块设计，实施前按流程确认 | 本文第 7 节、各模块设计 |
| P3 | core 提供等价的 `History::new()` 与 `Default`，server 通过 `observe` 重放恢复，不另设恢复接口 | `core.md` |
| P4 | 命令与查询保留服务命名空间前缀约束；事件允许不同服务订阅同一 topic，同一服务重复订阅仍报错 | `core.md` |
| P5 | protocol 在 `domain::index::warnings` 导出 `index.pinyin_unsupported`；显式开启拼音时相关查询与 `workspace.status` 返回警告，仍按原文匹配，不影响成功状态与退出码 | `protocol.md` |
| P6 | MVP1 新增公共 API：`Timestamp::from_unix_millis` 与 `Timestamp::unix_millis`，使用有符号 UTC 毫秒，wire 仍为 RFC 3339 UTC 毫秒格式 | `protocol.md` |
| P7 | 可见路径集合变化时发布 `workspace.scan_updated`，数量不变的改名也触发；从首次变化起最多 250 ms 合并后发送最新摘要，投递异常由 resync 与重新查询快照兜底 | `interfaces.md` |
| P8 | MVP1 调整公共类型 `DocModelKey`，仅包含内容指纹、parser 版本与解析选项版本；`DocLayoutKey` 追加宽度；render 设计论证模型可安全跨路径复用 | `render.md` |

P2 与 P9 分别涉及 `request_wait` 的返回类型和自动任务的 Job 归属，由 server 与 clients 落实；protocol 只在[索引域](protocol.md#56-index)与[运行时错误](protocol.md#44-运行时错误与会话控制)中保留对应语义。

### 6.1 待确认的接口补充

以下内容补充了长期文档没有写明的类型或契约。它们不改变 wire 字段名、消息结构与已确认的 P1～P9，但涉及协议或公共 API，在对应任务开始编码前仍需跨模块确认，确认后再同步到长期文档。

| 补充 | 影响 | 设计位置 | 需要确认的方向 |
| --- | --- | --- | --- |
| 四个路径与分页请求 DTO | protocol 新增公共类型 | [protocol 第 5.3 节](protocol.md#53-document) | server、clients |
| 三个前缀字段使用 `Option<String>`，新增 `validate_path_prefix` | DTO 字段类型与一个公共函数 | [protocol 第 5.3 节](protocol.md#53-document) | server、clients |
| `scan_updated_at` 与 `workspace.scan_updated.updated_at` 使用同一个严格递增的序列 | 字段语义：同一会话内可比较相等与先后，不跨启动比较，不表示发生时间。版本耗尽时停止提供列表，沿用 `internal` | [protocol 第 5.3 节](protocol.md#53-document) | server、clients |
| `SearchSnippet.text` 为源码原样切片 | 字段语义 | [protocol 第 5.5 节](protocol.md#55-search) | server、clients |
| 文本字段保留原文，`Span.text` 由 layout 替换控制字符，其余由 client 在显示时替换 | 字段语义，`U+FFFD` 替换范围包含 C1 与双向控制符 | [protocol 第 7.1 节](protocol.md#71-序列化与-wire-约定)、[render 第 6.1 节](render.md#61-宽度字素簇与断行) | server、clients |
| 布局片段的切分规则 | `Span` 的数量可能增加，字段不变 | [render 第 6.3 节](render.md#63-媒体降级样式与源码索引) | server、clients |
| 只读检查时目录为 9 个控制原语加 2 个服务原语，`Welcome.primitives` 与 `Catalog` 的 ID 集合相同 | `Catalog` 与 `Welcome.primitives` 的内容 | [protocol 第 6.2 节](protocol.md#62-原语-trait注册表与启动校验) | server、clients |

foundation 侧跨模块接口以 `interfaces.md` 为汇总位置，阶段级跨方向接口由阶段 manager 汇总到 `docs/MVP1/interfaces.md`；接口验收对应由 `testing.md` 维护。每个接口说明提供方、使用方、输入、输出、错误与线程/生命周期约束；尚未关闭的协作事项保留在 Issue 中跟踪，不把未确认的接口写成既定事实。

## 7 依赖与验证摘要

### 7.1 依赖与平台

foundation 的新增依赖按[技术选型](../../../techStack.md)和 workspace 统一管理原则分批引入：

- 基础依赖先引入并复用 workspace 版本，各 crate 只启用所需 feature；新增依赖需说明用途、版本、feature、许可证、构建与平台影响及回退方案，并在实施前按流程取得人工确认。
- protocol 的序列化、校验与错误类型，core 的领域错误类型，render 的 Markdown 解析、Unicode 字素簇与显示宽度、frontmatter 解析等依赖在对应模块设计中列出确定清单；未写入设计清单的依赖不提前加入。
- `libsimple` 属于 server 索引方向，不属于 foundation 的直接依赖。其独立验证（SV-09）与回退方案由 server 设计跟踪，并按 MVP1 的 Ubuntu-24.04 LTS 平台基线执行。
- MVP1 不引入异步运行时、外部媒体渲染器或终端图片协议依赖；测试依赖只进入 `dev-dependencies`。

### 7.2 验证重点

详细测试方案、夹具和验收对应在 [testing.md](testing.md) 中维护。foundation 在 MVP1 的验证重点是：

- protocol 的值校验、serde 往返、原语描述符与注册表一致性、MVP1 原语编解码、错误与警告映射、foundation 内部模块与公共 API 契约测试；
- core 的状态转换、配置组装、路径校验、标签与生命周期归一化、链接分类、History 观察与 Bus 注册分派；
- render 的 GFM 与扩展语法、畸形输入、CJK/全角标点/组合字符/emoji、40–120 列布局、源码位置映射、确定性与快照/属性测试；
- 媒体占位指标、公式/Mermaid/图片普通文本降级与无副作用边界（客户端终端能力场景由 clients 测试维护）；
- `DocModel`、`DocLayout`、`SourceMap` 的 `Send + Sync` 编译期断言，`DocModelKey` 跨路径复用的设计验证，以及 `Timestamp` 毫秒转换的范围与往返测试。
