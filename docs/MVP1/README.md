# MVP1 基础阅读与检索

> 文档状态：已确认 · 最后复核：2026-12-18

> 在真实仓库中找到文档并读懂基础内容：MVP1 交付“找—读—跳转”的端到端路径，同时建立协议、kernel、render、workspace、index、TUI 与 CLI 的基础。

**阶段 manager**：ylgd0915

**相关文档**：[阶段设计索引与编写规范](design/README.md) · [开发计划](../devPlan.md#41-mvp1-基础阅读与检索) · [开发模式](../devMode.md) · [架构](../architecture.md) · [技术选型](../techStack.md) · [产品愿景](../vision.md) · [贡献指南](../../CONTRIBUTING.md) · [AGENTS.md](../../AGENTS.md)

**目录**

- [1 阶段背景与定位](#1-阶段背景与定位)
  - [1.1 MVP0 已完成的工作](#11-mvp0-已完成的工作)
  - [1.2 当前起点](#12-当前起点)
  - [1.3 MVP1 在开发计划中的位置](#13-mvp1-在开发计划中的位置)
- [2 阶段总体目标](#2-阶段总体目标)
  - [2.1 交付物](#21-交付物)
  - [2.2 使用场景](#22-使用场景)
  - [2.3 端到端用户路径](#23-端到端用户路径)
  - [2.4 目标演示](#24-目标演示)
- [3 功能范围与阶段边界](#3-功能范围与阶段边界)
  - [3.1 本阶段能力与基本程度](#31-本阶段能力与基本程度)
  - [3.2 非目标与后续承接](#32-非目标与后续承接)
  - [3.3 范围的确认方式](#33-范围的确认方式)
- [4 总体技术路径与模块协作](#4-总体技术路径与模块协作)
  - [4.1 MVP1 运行时结构](#41-mvp1-运行时结构)
  - [4.2 四条主链路](#42-四条主链路)
  - [4.3 预计使用的协议原语与事件](#43-预计使用的协议原语与事件)
  - [4.4 实现起点与依赖](#44-实现起点与依赖)
- [5 团队分工与职责边界](#5-团队分工与职责边界)
  - [5.1 角色](#51-角色)
  - [5.2 三个设计方向](#52-三个设计方向)
  - [5.3 跨模块协作矩阵](#53-跨模块协作矩阵)
  - [5.4 各成员交付物](#54-各成员交付物)
- [6 阶段文档组织](#6-阶段文档组织)
- [7 阶段工作流程](#7-阶段工作流程)
- [8 GitHub 协作方式](#8-github-协作方式)
  - [8.1 分支](#81-分支)
  - [8.2 Issue](#82-issue)
  - [8.3 Pull Request 与自行合并](#83-pull-request-与自行合并)
  - [8.4 CI](#84-ci)
  - [8.5 合入 main](#85-合入-main)
  - [8.6 Agent session](#86-agent-session)
- [9 阶段验收目标与完成定义](#9-阶段验收目标与完成定义)
  - [9.1 阶段级验收项](#91-阶段级验收项)
  - [9.2 任务完成定义](#92-任务完成定义)
  - [9.3 阶段完成定义](#93-阶段完成定义)
- [10 风险与阶段决策](#10-风险与阶段决策)
  - [10.1 已确认的决策](#101-已确认的决策)
  - [10.2 主要风险](#102-主要风险)
  - [10.3 待决事项的处理结论](#103-待决事项的处理结论)
- [11 后续工作与阶段总结](#11-后续工作与阶段总结)
  - [11.1 成员的下一步](#111-成员的下一步)
  - [11.2 阶段总结](#112-阶段总结)

## 1 阶段背景与定位

### 1.1 MVP0 已完成的工作

MVP0 完成了文档基线与协作基础，没有功能代码。

| 类别 | 成果 | 位置 |
| --- | --- | --- |
| 基线文档 | 愿景、架构、技术选型、开发模式、开发计划 | `docs/*.md` |
| crate 技术文档 | 六个 crate 的长期设计；protocol、core、render 另有 `implementation.md`，给出 Rust 模块布局、类型与公共 API | `docs/crates/<crate>/` |
| 工程脚手架 | Rust workspace、六个 crate、`rust-toolchain.toml`、rustfmt/clippy 配置 | 仓库根目录、`crates/` |
| 协作基础 | 贡献指南、AGENTS.md、Issue/PR 模板、CI（fmt、clippy、test、doc） | `CONTRIBUTING.md`、`.github/` |

MVP0 的工作通过 Issue #2、#3、#4（三个方向的 crate 文档）、#7（protocol 评审共识）、#9、#10（按 foundation 定稿同步 server 与 clients 文档）组织，经 PR #6、#11、#12 合入 `main`；PR #8 只用于收集 protocol 评审意见，不合并。三个方向分别使用 `docs/1-foundation`、`docs/1-server`、`docs/1-clients` 分支，foundation 先定稿，server 与 clients 再按定稿同步。MVP1 沿用“foundation 定契约、其他方向对齐”的顺序，但在设计阶段就并行起草，见第 7 节。

### 1.2 当前起点

| 项 | 现状 |
| --- | --- |
| 代码 | `mdctrl-cli` 已实现 `--version` 与 `--help`，其余五个 crate 只有模块说明 |
| 依赖 | workspace 包含六个成员，`[workspace.dependencies]` 声明了其中五个内部 crate（不含 `mdctrl-cli`），尚无第三方依赖 |
| 版本 | `[workspace.package].version = "0.1.0"`，已对应 MVP1 的 `0.1.x` |
| 分支 | `mvp/1-reading-search` 已在远端建立，与 `main` 指向同一提交 |
| 里程碑 | GitHub 已有 `mdctrl-MVP1 基础阅读与检索` milestone，尚未关联 Issue |
| crate 文档状态 | 六个 crate 的技术文档均已确认。CLI、TUI 和 server 文档还标明了部分能力的交付阶段，MVP1 的交付取舍见[第 10.3 节](#103-待决事项的处理结论) |

MVP1 从现有脚手架开始实现阅读与检索。新增依赖由负责人在阶段设计中提出，引入前须经人工确认（见 [AGENTS.md](../../AGENTS.md) 第 2 节）。

### 1.3 MVP1 在开发计划中的位置

```text
MVP1 基础阅读与检索            ← 本阶段
  ├── MVP2 深度阅读与审阅
  │     └── MVP3 编辑与写作
  └── MVP4 扩展与自动化
MVP1～MVP4
  └── MVP5 内部可用
```

MVP1 是五个 MVP 中范围最宽的一个，后续阶段都建立在它之上：

| MVP1 建立的基础 | 后续使用方 |
| --- | --- |
| protocol 消息、原语注册表、握手与 `Reply` | 全部阶段；MVP4 插件与 MVP2 MCP 复用同一套原语 |
| core 的 Workspace、Document、History 模型与 Bus | MVP2 健康与 Agent、MVP3 写入与历史更新、MVP4 命令总线 |
| render 的 parse → DocModel → layout → RenderView 管线 | MVP2 公式与 Mermaid 在占位基础上升级；MVP3 渲染态编辑依赖源码位置映射 |
| server 组合根、workspace、索引与链接图 | MVP2 health 读取索引与链接图；MVP3 写入后使索引失效 |
| TUI 事件循环、栅格化、三栏布局 | MVP2 健康面板与媒体、MVP3 编辑态与 diff |
| CLI 命令管线、输出信封与退出码 | MVP2 `check`、`index`、`mcp`；MVP4 自动化输出 |

## 2 阶段总体目标

### 2.1 交付物

MVP1 结束时，团队得到：

1. 一个可从源码构建的 `mdctrl` 二进制，默认以 embedded 形态运行，能在任意含 Markdown 的仓库中初始化工作区并打开 TUI；
2. TUI 只读阅读界面：文件树、文档正文、大纲、反链、文件名查找、全文搜索与跳转；
3. CLI 提供 `init`、`open <path>`、`search`、`find` 和 `status`。`open` 启动 TUI，不接受 `--json`。`search`、`find` 和 `status` 支持人类可读输出与 `--json`；
4. 支撑以上能力的 protocol、core、render、server 实现，以及单元、契约、快照、集成与 CLI 测试；
5. 通过的 CI，以及与实现一致的 `docs/MVP1/` 阶段文档。

### 2.2 使用场景

| 场景 | 用户 | 期望体验 |
| --- | --- | --- |
| 在陌生仓库里找设计文档 | 新加入项目的开发者 | 在已初始化的仓库运行 `mdctrl open README.md`，进入 TUI 后通过文件树或文件名查找定位设计文档 |
| 只记得中文关键词 | 熟悉项目的维护者 | 输入“索引”“审批”等两字词或更长的词，得到带片段与高亮的命中，选中后直接跳到命中位置 |
| 顺着文档网络阅读 | 读设计文档的开发者 | 在正文中跟随相对链接或锚点；在侧栏看到哪些文档链接到当前文档，并沿反链继续阅读；按导航栈返回 |
| 在窄窗口或分屏中阅读 | 使用 tmux 或分屏的开发者 | 中文、全角标点、表格与代码块在 40～120 列之间都对齐、不乱码，窗格按断点收起 |
| 在脚本中检索 | CI 脚本或 agent | `mdctrl search <query> --json` 输出稳定字段与明确退出码 |

### 2.3 端到端用户路径

```mermaid
flowchart LR
  Start["mdctrl init → mdctrl open README.md"] --> Find
  subgraph Find["找"]
    Tree["文件树<br/>document.list"]
    FindName["文件名查找<br/>search.find"]
    Query["全文检索<br/>search.query"]
  end
  Find --> Read
  subgraph Read["读"]
    View["正文 View<br/>document.view"]
    Outline["大纲 / 元数据"]
  end
  Read --> Jump
  subgraph Jump["跳转"]
    Link["正文链接 / 锚点"]
    Backlink["反链<br/>document.backlinks"]
    Hit["全文命中<br/>有高亮时定位"]
  end
  Jump --> Read
  Jump --> Back["导航栈返回"]
  Back --> Read
```

跳转前，TUI 将当前位置压入导航栈，再按目标文档路径请求 `document.view`。有目标源码位置时附带定位信息，具体规则见[第 4.2 节](#42-四条主链路)。

### 2.4 目标演示

使用 [Q8](#103-待决事项的处理结论) 指定的 mdctrl 仓库副本演示。用待验收版本构建的 `mdctrl` 运行以下步骤，仓库副本只提供测试文档。

1. 在未初始化的真实仓库运行 `mdctrl init`，检查创建项。再次运行，确认已有配置与工作区标识保持不变。
2. 运行 `mdctrl open docs/README.md` 启动 embedded 服务。索引构建期间通过文件树浏览，待初扫完成、首版索引可读后退出 TUI。运行只读的 `mdctrl status`，核对工作区、扫描摘要与索引状态。
3. 运行 `mdctrl find devPlan`，确认结果包含 `docs/devPlan.md`。分别执行 `mdctrl search 检索` 和 `mdctrl search 中文检索 --json`，核对命中、结果顺序与 JSON 字段。
4. 再次运行 `mdctrl open docs/README.md`。可用宽度达到 120 列时，左侧显示文件树，中间显示正文，右侧显示大纲与反链，底部显示状态栏。
5. 从文件树打开 `docs/devPlan.md`，检查标题、列表、表格和代码块。用配套夹具补测引用、callout、frontmatter、公式和 Mermaid 的显示。
6. 在 TUI 中依次搜索“检索”和“中文检索”，选择 `docs/devPlan.md` 的命中，确认视口包含第 4.1 节的对应文字。回到文首，沿“开发模式”链接打开 `docs/devMode.md`，从反链返回 `docs/devPlan.md` 的引用处，再用导航栈后退。
7. 把终端从 120 列缩到 80、60、40 列，窗格按断点收起，中文与表格保持对齐，文档窗格无水平滚动。
8. 退出 TUI，终端状态恢复。

## 3 功能范围与阶段边界

### 3.1 本阶段能力与基本程度

范围逐项对应 [devPlan 4.1](../devPlan.md#41-mvp1-基础阅读与检索)，不增不减。“基本程度”从已确认的 crate 文档归纳，具体实现由阶段设计确定。

| # | devPlan 范围项 | MVP1 需要达到的基本程度 | 主要依据 | 主责方向 |
| --- | --- | --- | --- | --- |
| S1 | 工作区扫描、文件树、路径与忽略规则 | 根发现、`.mdctrl/` 初始化与锁、`ignore` 规则扫描、路径边界校验；文件树来自 `document.list` 并提示扫描是否完整 | [server workspace](../crates/mdctrl-server/workspace.md)、[core workspace](../crates/mdctrl-core/workspace.md) | server |
| S2 | 协议、kernel、文档模型、基础布局、TUI 阅读 | MVP1 所需原语的消息、载荷与错误；core 领域模型与 Bus；render 四段管线；server 投影 View；TUI 栅格化并滚动阅读 | [protocol](../crates/mdctrl-protocol/README.md)、[core](../crates/mdctrl-core/README.md)、[render](../crates/mdctrl-render/README.md)、[tui](../crates/mdctrl-tui/README.md) | foundation、server、clients |
| S3 | GFM、表格、代码、引用、callout、frontmatter | GFM 常用语法、表格与窄宽度堆叠、代码块保留空白和语言标识，使用统一样式（Q5）、引用与 callout、frontmatter 解析为元数据且不进入正文布局 | [render parse](../crates/mdctrl-render/parse.md)、[layout](../crates/mdctrl-render/layout.md) | foundation |
| S4 | 主题、CJK、宽字符与终端宽度 | server 提供语义样式 token，client 映射主题与颜色降级；字素簇与显示宽度、全角标点断行、窄终端断点 | [render layout](../crates/mdctrl-render/layout.md)、[tui theme-cjk](../crates/mdctrl-tui/theme-cjk.md)、[tui layout](../crates/mdctrl-tui/layout.md) | foundation、clients |
| S5 | 模糊文件名查找、全文索引、中文检索 | 自动构建和增量更新 `index.db`，TUI 支持手动更新与重建；`search.find` 模糊匹配；`search.query` 支持中文两字与多字查询，返回片段、高亮源码区间与 `IndexVersion`。仅匹配原文，不启用拼音（Q6） | [server index](../crates/mdctrl-server/index.md)、[protocol search](../crates/mdctrl-protocol/domain/search.md) | server、clients |
| S6 | 链接、反链与跳转 | 正文链接按目标路径与可选锚点打开，反链返回来源文档中的引用处，大纲和全文命中按可用的源码位置定位。TUI 维护导航栈 | [protocol document](../crates/mdctrl-protocol/domain/document.md)、[tui search-health](../crates/mdctrl-tui/search-health.md) | server、clients |
| S7 | CLI 打开与基础输出 | `init` 显式初始化，`open <path>` 打开 TUI，`search`、`find`、`status` 提供文本和 JSON 输出。各命令遵循 CLI 退出码约定 | [cli](../crates/mdctrl-cli/README.md)、[commands](../crates/mdctrl-cli/commands.md)、[output](../crates/mdctrl-cli/output.md) | clients |
| S8 | 公式与 Mermaid 显示源码或占位 | render 识别并预留区域，server 投影占位与 fallback，client 显示占位；不生成媒体资源 | [server media](../crates/mdctrl-server/media.md)、[render layout](../crates/mdctrl-render/layout.md) | foundation、clients |

阶段设计还需覆盖以下支撑能力。交付边界与验收对应关系见[第 10.3 节](#103-待决事项的处理结论)。

| 能力 | 现有规定 | 处理 |
| --- | --- | --- |
| 基础文档历史 | 打开文档形成观察，变更事件携带 `history_state` | server 持久化观察并处理失败补记，foundation 提供领域模型（Q2） |
| embedded 传输与握手 | 会话通过 `runtime.hello` 握手后才能调用服务原语 | 仅交付 embedded，由 clients（transport）与 server（组合根）共同设计（Q1） |
| `mdctrl init` | 架构 6.4 与 CLI 文档：会话建立前的初始化入口，CLI 文档标为 MVP1 | 属于 S1/S7 |
| 文件监听与增量更新 | 文件变化使文档、索引及链接图失效 | server 监听、对账并增量更新，TUI 按事件刷新只读视图（Q4） |

### 3.2 非目标与后续承接

| 不在 MVP1 的能力 | 承接阶段 | MVP1 需要预留的部分 |
| --- | --- | --- |
| 公式、Mermaid 与终端图片的实际渲染，媒体缓存 | MVP2 | 占位、`MediaDescriptor` 与 fallback 投影；TUI 占位显示 |
| 健康检查、健康面板、`check` 命令 | MVP2 | TUI 健康入口占位；index 的链接图与覆盖信息 |
| `index` 与 `mcp` CLI 命令 | MVP2 | `status` 读取 `index.status`，TUI 可发起索引更新和重建（Q3） |
| daemon、`mdctrl serve` 与多客户端 IPC | MVP2 启动前重新评估 | 保留共享的消息语义和工作区独占锁（Q1） |
| 代码语法高亮、拼音匹配 | 后续按需安排 | 保留语言标识、代码样式与 `pinyin` 配置，见 Q5、Q6 |
| Git 元数据 | MVP2 | 历史层在 Git 缺失时独立工作 |
| Agent、provider、MCP | MVP2 | 无 |
| 渲染态编辑、外部编辑器、编辑态热重载、写入审批、撤销、溯源 | MVP3 | 只读刷新见 Q4。只读路径不调用 `write.*`；源码位置映射保持可用于编辑 |
| 插件宿主、命令总线对外扩展、插件管理命令 | MVP4 | Bus 与原语注册表按长期设计实现 |
| 打包、安装、用户手册、性能基线 | MVP5 | 无 |

### 3.3 范围的确认方式

- 第 3.1 节的范围项是阶段设计与验收的唯一范围来源；如发现缺项或需调整范围，先在 Design Issue 记录原因，三人确认后同步本节与第 10.3 节。
- 已确认 crate 文档中标为后续阶段的能力，MVP1 不实现；文档未标阶段、但 MVP1 主路径需要的能力，由负责人在阶段设计中给出 MVP1 子集，并在“非目标”中写明未实现的部分。

## 4 总体技术路径与模块协作

本节只建立阶段级的共同认知。结构与语义以[架构](../architecture.md)和 crate 文档为准。

### 4.1 MVP1 运行时结构

```mermaid
flowchart TB
  subgraph Client["client（silkage15）"]
    CLI["mdctrl-cli<br/>参数、命令、输出、退出码"]
    TUI["mdctrl-tui<br/>事件循环、视图状态、栅格化"]
  end
  subgraph Server["mdctrl-server"]
    Transport["transport + policy<br/>embedded 通道、握手、会话（silkage15）"]
    Assembly["assembly 组合根（ylgd0915）"]
    Bus["core Bus（field）"]
    WS["workspace<br/>根、锁、扫描、路径"]
    Model["model<br/>DocModel / DocLayout 缓存"]
    Doc["document + view<br/>查询与 View 装配"]
    Hist["history<br/>基础观察"]
    Index["index<br/>FTS、路径、链接图"]
    Media["media 占位（field）"]
  end
  Render["mdctrl-render<br/>parse → DocModel → layout → RenderView（field）"]
  Protocol["mdctrl-protocol（field）"]
  CLI --> TUI
  CLI --> Transport
  TUI --> Transport
  Transport --> Bus
  Assembly -.装配.-> Transport
  Assembly -.装配.-> Bus
  Bus --> WS
  Bus --> Doc
  Bus --> Index
  Bus --> Hist
  Doc --> Model
  Doc --> Index
  Doc --> Media
  Model --> Render
  Index --> Model
  Client -.类型.-> Protocol
  Server -.类型.-> Protocol
```

未标注负责人的 server 模块由 ylgd0915 负责。MVP1 不装配 health、git、agent、MCP 与 plugin 模块。

### 4.2 四条主链路

| 链路 | 过程 | 参与模块 | 长期设计 |
| --- | --- | --- | --- |
| 启动与初始化 | CLI 解析参数 → server 发现根并取得锁 → 持锁完成必要的补全或迁移、加载配置 → 组合根装配 → 建立监听缓冲或启用降级校准，启动初扫 → 开放 embedded 通道 → `runtime.hello` / Welcome。初扫完成后重放缓冲、追赶索引。显式 `init` 单独在会话建立前持锁执行 | cli、server workspace/assembly、transport、protocol runtime | [根发现、锁与初始化](../crates/mdctrl-server/workspace.md#根发现锁与初始化)、[server 启动与关闭](../crates/mdctrl-server/README.md#启动与关闭)、[transport](../crates/mdctrl-server/transport.md) |
| 打开与阅读 | `document.view` 接收路径、视口和可选的源码定位 → workspace 读快照 → model 取或建 DocModel/DocLayout → render 切视口 → view 装配 protocol View → TUI 栅格化 | tui、server document/view/model、render、protocol view | [架构 13.1](../architecture.md#131-打开并阅读文档)、[View 装配](../crates/mdctrl-server/README.md#view-装配与缓存) |
| 找文件与全文检索 | 从索引读快照查询。`search.find` 返回路径、可选标题和可选得分，`search.query` 返回带片段和高亮信息的命中。两者均携带 `IndexVersion` | tui、cli、server index、protocol search | [server index](../crates/mdctrl-server/index.md)、[protocol search](../crates/mdctrl-protocol/domain/search.md) |
| 链接、反链与跳转 | `document.links` 与 `document.backlinks` 查询带版本的链接图。TUI 确定目标文档和可选定位信息，server 用 `SourceIndex` 选择实际视口 | tui、server document/index、render layout | [链接值](../crates/mdctrl-core/document.md#6-链接值)、[命中定位](../crates/mdctrl-server/index.md#命中定位)、[跳转与导航栈](../crates/mdctrl-tui/search-health.md#6-跳转与导航栈) |

`document.view` 的 `source_position` 与 `source_span` 均可省略，最多传一个。定位信息必须属于本次打开的文档。

| 入口 | 目标与定位规则 |
| --- | --- |
| 文件名查找 | 按匹配的路径打开，不传正文坐标。 |
| 全文检索 | 将所选 `snippet.highlights` 区间作为 `source_span`。高亮为空时，从文档起点打开。 |
| 正文中的文档链接 | 对 `Document` 使用 `resolved_path` 打开目标，按可选锚点定位标题。链接的 `source_span` 属于来源文档。`Unresolved` 没有已解析的目标路径，不能用来源坐标跳转。 |
| 反链 | 打开 `Backlink.source` 指向的来源文档，用该反链的 `source_span` 定位到引用处。 |
| 大纲 | 使用当前文档中所选标题的源码区间定位。 |

四条链路共享两个一致性约束：

- **源码位置**：render 产生的 `SourceSpan`、index 的高亮区间、TUI 传回的跳转位置使用同一套行列定义；
- **版本**：View 携带 `DocumentVersion`，搜索与反链结果携带 `IndexVersion`，client 依据版本与 `generation` 判断结果是否过期，收到失效事件后重新请求。

### 4.3 预计使用的协议原语与事件

下表从 crate 文档归纳，作为阶段设计的起点；最终清单由各方向设计确认后汇总到 `interfaces.md`。

| 类别 | 原语或事件 | 使用方 | 说明 |
| --- | --- | --- | --- |
| 会话前入口 | `init`（非服务原语） | CLI、TUI | 由 server 执行初始化或迁移 |
| 控制原语 | `runtime.hello`、`runtime.subscribe`、`runtime.unsubscribe`、`runtime.cancel` | CLI、TUI | 会话、订阅与在途请求取消 |
| workspace | `workspace.status` | CLI `status`、TUI 状态栏 | 配置读写原语不在 MVP1 主路径 |
| document | `document.list`、`document.view`、`document.outline`、`document.metadata`、`document.links`、`document.backlinks` | TUI；CLI `open` 经 TUI 使用 | 文件树、阅读、大纲、frontmatter、链接与反链 |
| search | `search.query`、`search.find` | TUI、CLI `search` / `find` | 中文查询、分页、`IndexVersion` |
| 索引状态 | `index.status` | CLI `status`、TUI | 只读查询数据可用性与当前任务 |
| 索引操作 | `index.update`、`index.rebuild` | TUI（User） | 返回 `Accepted { job_id }`，已有任务时返回 `index.busy`（Q3） |
| 索引 Job | `runtime.job.status`、`runtime.job.progress`、`runtime.job.completed`、`runtime.job.failed` | TUI | 显示进度和终态，事件遗漏时按 `job_id` 查询。成功结果为 `IndexJobResult` |
| 事件 | `document.changed`、`workspace.scan_updated`、`index.updated`、`index.failed`、`runtime.resync_required` | TUI | 按事件更新文件树、文档、搜索结果与反链（Q4） |
| 基础历史 | `document.changed.history_state` | server、TUI | 通过变更事件表达同步状态，MVP1 不对外开放 `history.*` 查询（Q2） |

### 4.4 实现起点与依赖

- crate 依赖方向保持 [AGENTS.md](../../AGENTS.md) 第 2 节的单向无环结构；不新增 crate 是默认前提，确需新增时按待确认事项处理。
- 默认技术选型见[技术选型结论](../techStack.md#14-选型结论)。MVP1 预计首次引入解析、终端、存储、检索、扫描、序列化、错误处理与测试工具等第三方依赖；每一项都由提出方在阶段设计中说明用途、许可证与体积影响，经人工确认后再写入 `Cargo.toml`。
- 异步运行时不在 MVP1 主路径：渲染与输入路径保持同步，核心路径使用线程与 channel。

## 5 团队分工与职责边界

### 5.1 角色

| 角色 | MVP1 承担者 | 职责 |
| --- | --- | --- |
| 阶段 manager | ylgd0915 | 本文与 `design/README.md`；设计汇总；`interfaces.md` 与 `testing.md`；接口协调；开发计划与 Issue；集成节奏；阶段验收与总结 |
| 方向负责人 / 任务 owner | Field-888、ylgd0915、silkage15 | 各自方向的阶段设计、实现、自查、自测、文档与 Agent 指导；对自己的设计与代码质量负责 |
| 测试执行人 | 任务 owner 自测，阶段末由非主责成员交叉验收 | 分工见 [Q7](#103-待决事项的处理结论)，执行人将结果与证据写入 `testing.md` |
| 接口提供方 / 使用方 | 按第 5.3 节 | 跨模块接口由双方协商确认，确认记录留在 Issue 或 PR |

文档中的 `field` 指 Field-888。

### 5.2 三个设计方向

| 方向 | 负责人 | 主责范围 | 设计目录 |
| --- | --- | --- | --- |
| foundation | Field-888 | `mdctrl-protocol`、`mdctrl-core`、`mdctrl-render`；server 内 media 模块的 MVP1 占位；协议与基础接口协调 | `design/foundation/` |
| server | ylgd0915 | `mdctrl-server` 组合根与除 transport、policy、plugin、media 外的模块：workspace、model、document、view、history、index、logging | `design/server/` |
| clients | silkage15 | `mdctrl-tui`、`mdctrl-cli`；server 内 transport 与 policy 模块；CI | `design/clients/` |

分工依据 [devPlan 6.1](../devPlan.md#61-crate-主责) 与 [server 模块划分](../crates/mdctrl-server/modules.md#模块目录)。`mdctrl-server` 一个 crate 内有三位负责人，按模块目录划分写入范围；同一模块同一时间只有一个写入者。

### 5.3 跨模块协作矩阵

| 接口或模块 | 主责 | 协作 | 需要协商的内容 |
| --- | --- | --- | --- |
| protocol 中 MVP1 原语的类型与载荷 | Field-888 | ylgd0915（server 投影）、silkage15（client 消费） | 原语清单、载荷字段、错误码、事件、`Welcome.limits` |
| core Workspace / Document / History 模型与 Bus | Field-888 | ylgd0915（workspace、history 领域语义与使用） | MVP1 需要的 core 公共 API 子集；history 观察模型与 Q2 的边界 |
| render 管线公共 API | Field-888 | ylgd0915（model 缓存与调度）、silkage15（View 消费） | `ParseOptions`、`MediaMetrics`、缓存键、诊断；样式 token 集合 |
| RenderView → protocol View 装配 | ylgd0915 | Field-888（render 输出与 protocol View 定义） | `BlockId`、`LinkId`、`MediaId`、样式与诊断的投影规则 |
| media 占位 | Field-888 | ylgd0915（view 装配）、silkage15（占位显示） | MVP1 只投影占位与 fallback 时的最小实现与关闭方式 |
| 组合根与 transport 接入 | ylgd0915（assembly） | silkage15（transport、policy） | 启动顺序、注册时机、会话与关闭交接、embedded 通道的公共入口 |
| CLI / TUI 启动 server | silkage15 | ylgd0915 | `mdctrl-server` 对 CLI 暴露的启动与初始化入口（属于公共 API，需人工确认） |
| 搜索、反链与跳转界面 | silkage15 | ylgd0915（search、index 语义）、Field-888（`SourceSpan` 定义） | 结果字段、分页、高亮区间、过期判断 |
| CJK 宽度与断行 | Field-888（render layout） | silkage15（栅格化） | 宽度函数与 Unicode 数据版本、emoji 与歧义宽度、`display_width` 的使用 |
| 主题 | silkage15（主题映射） | Field-888（样式 token） | token 集合与未知 token 回退 |
| CLI `status` / `search` / `find` 的数据 | silkage15 | ylgd0915 | 字段来源、排序、`IndexVersion` 与退出码映射 |
| CI | silkage15 | 全员 | MVP1 需要的检查项与测试环境（如中文检索依赖的构建条件） |

### 5.4 各成员交付物

| 成员 | 设计阶段交付物 | 实现阶段交付物 |
| --- | --- | --- |
| Field-888 | `design/foundation/` | protocol、core、render 的 MVP1 实现与测试；media 占位；相关 crate 文档同步 |
| ylgd0915 | `design/server/`；本文、`design/README.md`；汇总后的 `interfaces.md`、`testing.md` 与开发计划 | server 组合根及负责模块的实现与测试；阶段验收与总结 |
| silkage15 | `design/clients/` | TUI、CLI、transport、policy 的实现与测试；CI 维护 |

## 6 阶段文档组织

```text
docs/MVP1/
  README.md          阶段规划与阶段总结（已建立）
  design/
    README.md        设计索引与编写规范（已建立）
    foundation/      Field-888 的阶段设计（计划）
    server/          ylgd0915 的阶段设计（计划）
    clients/         silkage15 的阶段设计（计划）
  interfaces.md      跨模块接口汇总（计划，设计汇总后建立）
  testing.md         测试计划、执行人与证据（计划，设计汇总后建立）
```

| 文档 | 负责人 | 内容 | 维护关系 |
| --- | --- | --- | --- |
| `README.md` | 阶段 manager | 范围、分工、流程、验收、风险、决策记录、阶段总结 | 维护阶段范围与决策记录 |
| `design/README.md` | 阶段 manager | 设计文件索引、统一编写要求、接口/测试/任务模板 | 设计写法的唯一来源 |
| `design/foundation/` 等三个目录 | 各方向负责人 | 方向内的具体设计、提供与需要的接口、测试、任务拆分、待确认问题 | 内部文件划分由负责人决定 |
| `interfaces.md` | 阶段 manager | 从三份设计汇总的跨模块接口与协商结论 | 接口细节以设计文档与 crate 文档为准，本文件记录汇总与确认状态 |
| `testing.md` | 阶段 manager 汇总，测试执行人记录 | 测试计划、执行人、命令、环境、结果与证据 | 验收项以本文第 9 节为准 |

规则：

- 阶段文档只写 MVP1 特有内容，稳定设计链接 crate 文档；
- 阶段设计发现 crate 文档缺失或冲突时，在设计中记录“长期文档变更需求”，确认后由 crate 负责人另行修改 crate 文档；
- 目录与文件建立后，同步更新 `design/README.md` 的索引与 `docs/README.md` 的导航。

## 7 阶段工作流程

```mermaid
flowchart LR
  P1["1 总体规划"] --> P2["2 并行设计"]
  P2 --> P3["3 设计汇总"]
  P3 --> P4["4 接口与依赖确认"]
  P4 --> P5["5 开发任务拆分"]
  P5 --> P6["6 编码与持续集成"]
  P6 --> P7["7 测试与验收"]
  P7 --> P8["8 阶段总结"]
  P3 -.发现冲突.-> P2
  P7 -.问题回到设计或接口.-> P4
```

| 步骤 | 入口 | 主要工作 | 出口 | 产出 | 负责 |
| --- | --- | --- | --- | --- | --- |
| 1 总体规划（当前） | MVP0 文档已合入 `main` | 编写本文与 `design/README.md`；建立或确认 MVP1 分支；发布三个设计任务 Issue | 两份文档合入 MVP1 分支；三个 Issue 已发布 | 本文、设计规范、设计 Issue | 阶段 manager |
| 2 并行设计 | 第 1 步完成 | 各方向按设计规范独立编写设计；接口问题用 Design Issue 提出 | 三份设计完成自查并合入 MVP1 分支 | `design/` 下三个目录 | 各方向负责人 |
| 3 设计汇总 | 三份设计全部合入 | 一致性、覆盖、接口双向匹配、依赖、冲突与遗漏检查 | 问题清单已列出并分配 | 汇总意见（Issue 或 PR 评论） | 阶段 manager |
| 4 接口与依赖确认 | 汇总问题清单 | 提供方与使用方协商接口；三人商议范围、重大架构、依赖与新增问题 | 接口与依赖确认；新增问题有结论或明确延后 | `interfaces.md`、`testing.md`；本文第 10 节更新 | 阶段 manager 组织，全员 |
| 5 开发任务拆分 | 接口确认 | 合并、去重、补漏各方向任务；整理依赖；商定编码顺序与集成方式 | 任务清单与集成计划经三人确认 | 开发计划、开发 Task Issue | 阶段 manager |
| 6 编码与持续集成 | 任务 Issue 已建立 | 小 PR 合入 MVP1 分支；CI 持续通过；接口变化回到第 4 步 | 全部任务达到完成定义 | 代码、测试、文档 | 任务 owner |
| 7 测试与验收 | 主要任务完成 | 端到端演示、手工矩阵、证据记录、缺陷修复 | 第 9 节验收项通过，阻断缺陷关闭 | `testing.md` 中的结果与证据 | 指定的非主责成员、阶段 manager |
| 8 阶段总结 | 验收通过 | 阶段会议、阶段总结、MVP 分支向 `main` 发起 PR | 仓库拥有者合入 `main` | [阶段总结](#112-阶段总结) | 阶段 manager |

编码阶段采用独立推进、分轮次集成还是其他组织方式，在第 5 步根据任务规模、依赖与风险商定，本文不预设。

## 8 GitHub 协作方式

### 8.1 分支

| 分支 | 用途 | 规则 |
| --- | --- | --- |
| `main` | 稳定分支 | 只接受 MVP 分支的 PR，由仓库拥有者合并 |
| `mvp/1-reading-search` | MVP1 公共集成分支 | 承载本阶段全部设计与实现；成员分支的 PR 都以它为目标 |
| 成员分支 | 单个设计或任务 | 命名 `<type>/1-<topic>`，例如 `docs/1-server-design`、`feat/1-tui-tree`、`test/1-search-corpus`；从最新的 MVP1 分支创建；合并后删除 |
| 共享分支 | 多人协作的接口或夹具 | 命名 `shared/1-<topic>`，参与者在 Issue 中登记 |

MVP0 的 `docs/1-foundation`、`docs/1-server`、`docs/1-clients` 已合入 `main`，MVP1 的设计分支使用新名称，避免与已合并历史混淆。

### 8.2 Issue

- 所有 MVP1 Issue 归入 `mdctrl-MVP1 基础阅读与检索` milestone，标题以 `[MVP1]` 开头，使用 `area/*` 与 `type/*` 标签。
- 设计阶段：阶段 manager 为三个方向各建一个设计任务 Issue（Task 模板），关联本文与 `design/README.md`。
- 跨方向的接口或范围问题使用 Design 模板，标明提供方、使用方与结论落点；结论写回对应设计文档。
- 开发阶段：开发 Task Issue 在第 5 步由阶段 manager 根据三份设计的任务拆分统一建立，一个任务一个 Issue。
- Issue 模板中的“Agent session”字段可填“无”。

### 8.3 Pull Request 与自行合并

从 MVP1 开始，成员分支向 MVP 分支合并采用以下规则：

- PR 目标分支为 `mvp/1-reading-search`，合并方式为 squash merge；
- 作者完成自查与自测，运行 [AGENTS.md](../../AGENTS.md) 第 1 节的检查；
- CI 通过后，作者可以自行合并，不要求其他成员交叉审批；
- 阶段设计 PR 可列出待协商的接口提议，供三份设计合入后统一核对。实际变更跨模块接口前，提供方与使用方须在 Issue 或 PR 中记录确认结论；
- 涉及新增 crate、新增依赖、协议或公共 API 变更的 PR，需要先在对应 Issue 中取得人工确认；
- 阶段范围调整与重大架构决策由三人商议，不通过单个 PR 决定；
- PR 模板中“至少一名非作者评审”一项按新规则不再强制，可注明“按 MVP1 规则自行合并”。

### 8.4 CI

- 每个 PR 通过现有 CI：`cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、`cargo doc --workspace --no-deps`。
- 快照测试在 CI 中禁止自动接受；快照变化在 PR 中说明原因。
- MVP1 是否增加检查项（如 MSRV 构建、依赖许可证审计、文档链接检查、中文检索所需的构建条件）由 clients 方向在设计中提出，经三人确认后加入。

### 8.5 合入 main

MVP1 验收通过、阶段总结完成后，阶段 manager 从 `mvp/1-reading-search` 向 `main` 发起 PR，由仓库拥有者（Field-888）以 merge commit 合入，保留阶段历史。成员不直接推送 `main`，不强制推送，不重写历史。

### 8.6 Agent session

Agent session 的导出与归档不再是强制要求。成员可以自行保留开发记录；选择归档时，仍按[贡献指南](../../CONTRIBUTING.md#10-agent-coding-留痕)的命名与脱敏要求提交。session 缺失不影响任务完成与 PR 合并。

## 9 阶段验收目标与完成定义

### 9.1 阶段级验收项

验收项依据 [devPlan 4.1](../devPlan.md#41-mvp1-基础阅读与检索)。详细测试用例由各方向在阶段设计中提出，汇总到 `testing.md` 时逐条对应以下编号。

| 编号 | 验收项 | 要求 | 证据 |
| --- | --- | --- | --- |
| A1 | 真实仓库“找—读—跳转” | 按第 2.4 节在固定版本的 mdctrl 副本中完成演示，按 Q7 交叉验收 | 演示记录、命令、环境与两个提交号 |
| A2 | 中文检索 | 两字与多字中文查询可用，显式开启拼音时验证提示与原文检索；有固定语料与查询集，记录召回、前十精确率、命中定位与延迟；未达标时的回退方案已执行并复测 | 查询集结果、测试报告 |
| A3 | 基础 Markdown 阅读 | GFM、表格、代码块缩进与统一样式、引用、callout、frontmatter 呈现稳定；公式与 Mermaid 显示源码或占位；畸形输入不崩溃 | render 与 TUI 快照、夹具 |
| A4 | 主题、CJK 与窄终端 | 中文、全角标点、emoji、组合字符对齐；120/80/60/40 列断点正确；颜色降级可读 | 宽度属性测试、Cell Grid 快照、手工矩阵记录 |
| A5 | 工作区、文件树与历史 | 验证初始化幂等、争锁失败、忽略规则与越界拒绝。重启后核对观察记录，模拟历史拒写与恢复补记。验证文件增删改、扫描覆盖与监听失败后的对账 | server 集成测试、CLI 测试、故障恢复记录 |
| A6 | 文件名查找 | 原文模糊匹配返回稳定顺序，打开选中项。用拼音与路径原文不重合的样例验证不按拼音召回 | 契约与集成测试 |
| A7 | 索引、链接、反链与跳转 | 自动增量与全量重建结果一致。验证手动更新、重建、并发拒绝、失败恢复、出链与反链、大纲定位、窄屏中文命中定位及无高亮时从文档起点打开 | index 测试、跳转集成测试 |
| A8 | CLI 基本可用 | 验证 `init` 幂等、`open <path>` 启动 TUI、`open` 缺少路径或与 `--json` 同用时返回用法错误（退出码 2），以及 `search`、`find`、`status` 的文本、JSON 和退出码 | CLI 进程测试、输出快照 |
| A9 | TUI 基本可用 | 验证 embedded 握手、阅读、滚动、搜索、大纲与导航栈、文件变化后刷新、索引任务进度与错误提示、退出后终端恢复 | 测试后端集成测试、手工记录 |
| A10 | 测试与 CI | 快照、索引与 CLI 测试通过；CI 在 MVP1 分支持续通过 | CI 记录 |
| A11 | 阶段文档 | `README.md`、`design/`、`interfaces.md`、`testing.md` 与实现一致；受影响的 crate 文档已同步 | 文档 PR |

验收按 [Q7、Q8](#103-待决事项的处理结论) 分工并固定语料。阶段 manager 将 A1～A11 对应的测试编号、执行人和证据汇总到 `testing.md`。

### 9.2 任务完成定义

一个开发任务完成需要：

- 代码符合阶段设计与验收标准；
- 单元、契约与必要的集成测试通过；
- 跨模块接口已经提供方与使用方确认；
- 文档与行为同步；
- CI 通过；
- 作者已完成自查，PR 已合入 MVP1 分支。

### 9.3 阶段完成定义

- 全部任务达到完成定义；
- 第 9.1 节验收项通过，证据记录在 `testing.md`；
- 阻断级缺陷关闭；
- 阶段会议完成，[阶段总结](#112-阶段总结)与下一阶段输入明确；
- MVP1 分支经仓库拥有者合入 `main`。

## 10 风险与阶段决策

### 10.1 已确认的决策

| 编号 | 决策 |
| --- | --- |
| D1 | MVP1 范围完全遵循 devPlan 4.1，不缩减、不扩大 |
| D2 | 不设截止日期、工期与每周任务量；以入口与出口条件推进 |
| D3 | MVP1 仅交付 embedded，daemon 与 `mdctrl serve` 延后，见 Q1 |
| D4 | 阶段设计按 foundation、server、clients 分目录维护，各目录内部结构由负责人决定 |
| D5 | 各成员在阶段设计中自行提出开发任务；阶段 manager 在三份设计完成后统一汇总 |
| D6 | 取消强制交叉审批；CI 通过并自查后可自行合并到 MVP 分支；跨模块接口仍由双方确认；范围与重大架构三人商议；MVP 分支合入 `main` 由仓库拥有者负责。适用于 MVP1 及之后的 MVP |
| D7 | Agent session 归档改为可选 |
| D8 | 编码节奏与集成方式在三份设计完成后商定 |

### 10.2 主要风险

| 编号 | 风险 | 影响 | 应对 |
| --- | --- | --- | --- |
| R1 | 跨模块接口不一致：三人并行设计，protocol 载荷、render 公共 API、server 句柄、TUI 消费可能各自假设 | 集成返工 | 设计规范要求双向列出“提供/需要”接口；汇总时逐条匹配；接口变化先改设计再改代码 |
| R2 | 中文检索未经验证：`libsimple` 的两字查询、auto-extension 注册、词典打包与离线加载均为“待微型验证”；加载 C 扩展可能涉及 `unsafe` 与构建环境差异 | A2 无法达标，或 CI 构建失败 | server 设计优先安排验证任务；保留 `tantivy-jieba` 与 trigram + 查询扩展的回退；实验结论写回 techStack |
| R3 | CJK 宽度不一致：server 按 Unicode 数据计算 `display_width`，TUI 文档写明 emoji“按终端实测”，二者可能不同 | 表格错位、截断错误 | foundation 与 clients 协商唯一的宽度规则与数据版本；建立共享宽度夹具 |
| R4 | 源码位置与渲染位置映射：搜索高亮依赖去标记文本到源码的映射，跳转依赖 `SourceIndex`；frontmatter、空文档等边界已有规定但实现复杂 | 跳转错位 | 用 server index 文档中的示例作为契约测试；窄终端中文命中作为必测场景 |
| R5 | 历史写入失败或重复补记 | 阻塞阅读或生成重复的历史变化 | 按 Q2 验证历史滞后期间可读、恢复后按序补记且不重复推进版本 |
| R6 | [CLI 命令表](../crates/mdctrl-cli/README.md#22-命令) 将 `serve` 列在 MVP1，与 Q1 排期不同 | 帮助、设计与验收范围不一致 | clients 按 Q1 编写阶段设计，协调同步 CLI 文档，复用既有消息语义 |
| R7 | 依赖首次引入：workspace 尚无第三方依赖，MVP1 需要的依赖数量多，每项都需人工确认 | 确认集中阻塞编码 | 依赖需求在设计阶段集中列出，并在第 4 步统一确认 |
| R8 | `mdctrl-server` 多人写入：同一 crate 内有三位负责人的模块，组合根需要注册所有模块 | 合并冲突、启动顺序不一致 | 按模块目录划分写入范围；组合根注册点在设计阶段约定 |
| R9 | 范围宽、全部从零实现：devPlan 指出 MVP1 范围最宽 | 进度不可控 | 设计阶段明确每项的 MVP1 子集与非目标；任务按可独立测试的粒度拆分 |
| R10 | 平台差异：目标平台为 Linux/WSL，CI 只在 Ubuntu 上运行；文件监听在 WSL 上的行为、Windows 盘上的 SQLite 日志模式均待验证 | 本地与 CI 结果不一致 | 在设计中列出平台假设；手工矩阵包含 WSL |

### 10.3 待决事项的处理结论

下表记录阶段规划时八项待决事项的处理结论，保留原编号，便于各方向引用。跨模块接口仍由提供方与使用方确认。

| 编号 | 原待决事项 | 处理结论 | 对应验收 |
| --- | --- | --- | --- |
| Q1 | 运行形态 | 只交付 embedded 通道、握手、消息收发与工作区独占锁。争锁失败且无可接入端点时返回 `workspace.locked`。daemon、`mdctrl serve`、IPC 端点和多客户端连接延后，在 MVP2 启动前重新评估。 | A5、A8、A9 |
| Q2 | 基础历史 | 在 `history.db` 持久化首次发现、最近观察、最近变化、指纹与基础 Observation。成功查看计入观察，同指纹重复查看不新增变化。写入失败时报告 `Lagged`，阅读和索引继续使用当前文档，恢复后按序去重补记。暂不开放历史查询、历史树展示、Git 封装、撤销及文档版本恢复。 | A5 |
| Q3 | 索引管理 | server 自动建库并增量更新。TUI 通过 `index.update` 发起更新或缺库时的首次构建，通过 `index.rebuild` 全量重建。按[索引协议](../crates/mdctrl-protocol/domain/index.md)显示进度、结果与失败信息，遇到 `index.busy` 提示已有任务。重建失败时保留可读旧库，无库时仍可浏览文件树。CLI `index` 命令留到 MVP2。 | A7、A9 |
| Q4 | 外部文件变化 | 对新增、修改和删除事件做防抖与合并，重新核对文件，更新文档快照、历史观察、全文索引和链接图。TUI 按事件重新获取文件树、当前 View、搜索结果和反链。监听失败时全量对账并定期轮询。编辑缓冲、冲突处理和编辑态热重载留到 MVP3。 | A5、A7、A9 |
| Q5 | 代码块显示 | 保留语言标识、缩进和空白，按布局规则处理 Tab、宽字符和超宽行。TUI 映射统一代码样式，暂不引入 `syntect` 或 `two-face` 做语法着色。搜索命中高亮照常提供。 | A3、A4 |
| Q6 | 拼音匹配 | 全文和文件名查找均按原文匹配，不生成拼音索引或拼音路径。保留 `pinyin` 配置，默认关闭。显式启用时提示本阶段不支持拼音，继续原文检索，保留原配置。 | A2、A6 |
| Q7 | 阶段验收分工 | silkage15 主持 A1 演示，Field-888 验证客户端行为，ylgd0915 核对正文布局，两人共同记录 A1 验收结果。Field-888 执行 A2、A5～A9，ylgd0915 执行 A3、A4 并汇总 A10、A11 证据。各模块负责人仍需自测。 | A1～A11 |
| Q8 | 验收仓库与夹具 | 使用 `Field-888/mdctrl` 在 MVP0 完成时的干净副本（提交 `ef59ab8`）作为固定语料。另用夹具覆盖空文档、畸形 Markdown、断链、超长代码和特殊 Unicode 字符。在 `testing.md` 分别记录语料提交与待验收程序提交。 | A1～A9 |

三份设计汇总时，按 Q1～Q8 核对任务、接口和测试覆盖，新增分歧记入对应的 Design Issue。

## 11 后续工作与阶段总结

### 11.1 成员的下一步

本文与 `design/README.md` 合入 MVP1 分支后：

1. 阶段 manager 为三个方向各发布一个设计任务 Issue；
2. 每位负责人阅读本文第 3、5、10 节与[设计规范](design/README.md)，从最新的 `mvp/1-reading-search` 创建设计分支；
3. 按设计规范编写各自目录，优先写清对其他方向提供与需要的接口，尽早用 Design Issue 提出接口问题；
4. 按第 10.3 节 Q1～Q8 编写涉及本方向的设计、任务与验收用例，注明对应编号；
5. 完成自查后向 MVP1 分支发起 PR，CI 通过后自行合并，并在设计 Issue 中通知阶段 manager；
6. 三份设计全部合入后，进入第 7 节第 3 步。

### 11.2 阶段总结

阶段结束后由阶段 manager 填写，保持一页以内：

- 端到端演示结果与证据链接；
- 验收项结果（对应第 9.1 节编号）；
- 第 10.3 节各项结论的落实情况与调整记录；
- 遗留问题与已知限制；
- 对 MVP2 的输入。

当前阶段处于第 7 节第 1 步，尚无总结内容。
