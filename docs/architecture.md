# mdctrl 架构

> 文档状态：已确认 · 最后复核：2026-12-09

> mdctrl 的架构从一个判断开始：文档状态需要一个唯一所有者，交互方式可以有很多种。

**相关文档**：[产品愿景](vision.md) · [技术选型](techStack.md) · [开发模式](devMode.md) · [开发计划](devPlan.md) · [protocol](crates/mdctrl-protocol/README.md) · [core](crates/mdctrl-core/README.md) · [render](crates/mdctrl-render/README.md)

**目录**

- [1 目的与范围](#1-目的与范围)
- [2 架构总览](#2-架构总览)
- [3 核心概念](#3-核心概念)
- [4 系统上下文](#4-系统上下文)
- [5 服务器组成](#5-服务器组成)
  - [5.1 kernel](#51-kernel)
  - [5.2 services](#52-services)
  - [5.3 hosts](#53-hosts)
  - [5.4 server](#54-server)
- [6 工作区与文档历史](#6-工作区与文档历史)
  - [6.1 `mdctrl.toml`](#61-mdctrltoml)
  - [6.2 `.mdctrl`](#62-mdctrl)
  - [6.3 文档历史](#63-文档历史)
  - [6.4 初始化与工作区生命周期](#64-初始化与工作区生命周期)
- [7 状态所有权](#7-状态所有权)
  - [7.1 写入路径](#71-写入路径)
  - [7.2 主题与配置](#72-主题与配置)
- [8 协议边界](#8-协议边界)
  - [8.1 请求与订阅](#81-请求与订阅)
  - [8.2 视图](#82-视图)
  - [8.3 传输](#83-传输)
- [9 渲染架构](#9-渲染架构)
  - [9.1 渲染管线](#91-渲染管线)
  - [9.2 主题、媒体与缓存](#92-主题媒体与缓存)
- [10 插件架构](#10-插件架构)
- [11 Agent 与 MCP](#11-agent-与-mcp)
- [12 模块与 crate](#12-模块与-crate)
- [13 关键流程](#13-关键流程)
  - [13.1 打开并阅读文档](#131-打开并阅读文档)
  - [13.2 编辑、审批与写入](#132-编辑审批与写入)
  - [13.3 搜索、体检与 agent](#133-搜索体检与-agent)
- [14 部署形态](#14-部署形态)
- [15 基本约束与安全](#15-基本约束与安全)
- [16 架构决策](#16-架构决策)

## 1 目的与范围

本文描述 mdctrl 的运行时结构、状态边界、协议语义、模块职责与关键流程。它面向维护者与贡献者，作为实现与评审的架构基线。

产品方向由 `vision.md` 承接；技术栈、协议编码、存储格式与具体依赖由 `techStack.md` 与各 crate 技术文档承接；开发分工、阶段排期与任务拆分由 `devPlan.md` 承接。协议、core 与 render 的字段、状态机与管线细节以对应 crate 文档为准，本文只保留架构层结论与链接。

架构语言使用 **kernel** 指代最小核心；实现上，kernel 落在 `mdctrl-core`。

## 2 架构总览

mdctrl 采用**模块化单体 + 协议化 C/S**的结构。server 拥有文档状态，client 通过原语请求读取 View、提交写入与订阅事件；kernel、services 与 hosts 在 server 内部协作。

默认形态是 **embedded**：server 与 client 运行在同一进程内，通过协议通道通信。可选形态是 **daemon**：server 独立运行，多个 client 通过本地 IPC 连接。两种形态共享同一套协议语义，差异集中在传输层。

插件以独立进程接入，agent 通过内置宿主或 MCP 接入。整体结构保持“一个状态所有者，多种交互入口”。

| 形态 | 进程结构 | 适用场景 |
| --- | --- | --- |
| embedded | server + client 同进程 | 日常终端使用，启动快，状态集中 |
| daemon | server 独立，client 连接 | 多客户端、后台索引、未来 GUI/Web |
| plugin | 插件独立进程 | 扩展能力、故障隔离 |
| remote | server 与 client 跨机器 | 远期远程访问与协作 |

## 3 核心概念

**kernel** 是最小核心，实现落在 `mdctrl-core`。kernel 在 server 内提供领域模型与总线，具体职责见 5.1。

**server** 是运行时容器与状态所有者，组合 kernel、services、hosts 与传输层。

**client** 是交互端，当前包括 TUI 与 CLI。client 持有视图状态，通过控制原语与服务原语发送请求、接收响应与事件。

**service** 是内置能力提供者，向 kernel 的 Bus 注册命令处理器、查询处理器与事件订阅，由 server 统一调度。

**host** 是外部进程或协议的宿主，把外部能力转换成统一的服务调用、事件与 View 语义。

**workspace store** 是工作区状态的存储边界，细节见第 6 节。

**document history** 是文档历史，细节见 6.3。

**控制原语 / 服务原语** 是协议中的两类原语；**Request / Response / Event** 是承载调用的消息，View 是 `document.view` 的响应载荷。细节见第 8 节。

## 4 系统上下文

mdctrl 位于开发者、维护者、agent 与仓库工具之间。终端开发者与维护者通过 TUI 或 CLI 使用 mdctrl；外部 agent 通过 MCP 接入；Git、编辑器与 CI 作为外部系统参与文档生命周期。

```mermaid
flowchart LR
  Dev[终端开发者] --> TUI[TUI client]
  Maint[项目维护者] --> TUI
  ExtAgent[外部 agent] --> MCP[MCP 适配]
  TUI --> Server[mdctrl server]
  CLI[CLI client] --> Server
  MCP --> Server
  Server --> Repo[工作区文档]
  Server --> Shared[mdctrl.toml]
  Server --> Local[.mdctrl 本地状态]
  Server --> Git[Git]
  Server --> Plugins[插件进程]
  Server --> Providers[模型提供方]
  Editor[编辑器] --> Repo
  CI[CI] --> CLI
```

server 是文档状态的汇聚点；client 是交互入口；Git、编辑器与 CI 保留各自的职责。`mdctrl.toml` 保存团队共享配置，`.mdctrl` 保存本地状态。

## 5 服务器组成

server 由 kernel、services、hosts 与传输层组成。kernel 提供领域模型与总线；services 提供内置能力；hosts 管理外部进程与协议；传输层连接 client。

### 5.1 kernel

kernel 负责：

- 工作区模型、根目录语义、状态分类与配置模型；
- 文档身份、状态、元数据、标签、生命周期与链接值；
- 文档历史 DAG、Observation 与 Commit 封装节点、溯源、身份关联与 Git 锚点；
- BusCommand、BusQuery、BusEvent 与服务注册；
- ErrorReport、模块错误与错误码映射。

kernel 以文档与 Bus 为中心，终端、网络、持久化与调度细节位于 server 外层。

### 5.2 services

services 是内置能力提供者：

| service | 职责 |
| --- | --- |
| render | 解析 Markdown，生成 DocModel、DocLayout 与 RenderView |
| index | 消费 DocModel 抽取结果，维护全文索引与链接图 |
| health | 断链、过期、孤儿、缺失元数据与检查覆盖 |
| git | 读取文档相关的 Git 元数据与工作区状态 |
| media | 公式、Mermaid 与图片资源的生成、缓存、读取与降级 |

service 向 kernel 的 Bus 注册 BusCommand、BusQuery 与 BusEvent；server 负责组合与调度。

### 5.3 hosts

hosts 管理外部能力：

- plugin host：启动插件进程、握手、注册命令、管理权限与生命周期；
- agent host：管理内置 agent、provider 与工作流；
- MCP host：把文档查询能力暴露给外部 agent。

host 把外部协议转换成统一的命令、事件与视图语义。

### 5.4 server

server 是组合根：

- 加载 `mdctrl.toml` 与 `.mdctrl`；
- 初始化 kernel、services 与 hosts；
- 管理传输、会话与生命周期；
- 把 client 原语请求映射为 Bus 命令或查询，分发到对应 service 或 host；
- 把领域结果与 RenderView 投影为 Reply 与 protocol View，把状态变化投影为事件。

```mermaid
flowchart TB
  subgraph Clients[clients]
    TUI[TUI client]
    CLI[CLI client]
  end
  subgraph Server[server]
    Transport[transport]
    Kernel[kernel]
    WS[workspace store]
    HS[history service]
    Render[render service]
    Index[index service]
    Health[health service]
    Git[Git adapter]
    Media[media service]
    PH[plugin host]
    AH[agent host]
    MH[MCP host]
  end
  TUI --> Transport
  CLI --> Transport
  Transport --> Kernel
  Kernel --- WS
  WS --- HS
  Kernel --- Render
  Kernel --- Index
  Kernel --- Health
  Kernel --- Git
  Kernel --- Media
  Kernel --- PH
  Kernel --- AH
  Kernel --- MH
```

## 6 工作区与文档历史

工作区是 mdctrl 的状态落点。每个工作区由 `mdctrl.toml` 与 `.mdctrl` 共同描述。

### 6.1 `mdctrl.toml`

`mdctrl.toml` 位于仓库根目录，保存团队共享配置：

- 工作区级设置与标签注册表；
- 插件声明与锁；
- 文档历史、索引与健康策略；
- 团队约定的共享选项。

`mdctrl.toml` 提交到 Git，团队成员共享同一份配置。

### 6.2 `.mdctrl`

`.mdctrl` 位于仓库根目录，保存本地状态，整个目录加入 `.gitignore`。目录布局、文件角色与持久化分类以 core 的 [workspace.md](crates/mdctrl-core/workspace.md#5-mdctrl-结构) 为准；架构层只保留以下类别：

- `meta.toml`：`WorkspaceId` 与 `WorkspaceSchemaVersion`；
- `server.json`：当前 server 的运行时信息与 daemon 端点；
- `lock`：工作区锁；
- `history/`：持久文档历史与溯源；
- `cache/`：可重建的索引、媒体缓存与临时文件；
- `sessions/`：本地会话状态；
- `config/local.toml`：本机配置与凭据引用；
- `logs/`：结构化日志。

`mdctrl.toml` 与 `.mdctrl/` 都是工作区根标记；从起点目录向上查找最近的含任一标记的目录，嵌套工作区以最近的根为准。文档扫描跳过 `.mdctrl/` 与 `.git/`。

### 6.3 文档历史

文档历史（history）保存文档的本地观察链：

- 文档路径与内容指纹；
- Observation 节点、Modified series 与 change；
- Commit 封装节点、Active 与 Audit 视图；
- 首次发现、最近观察、最近变更；
- 写入与撤销溯源、身份关联与 Git 锚点。

文档历史保存元数据与观察链，正文以工作区文件为准。`cache` 保存索引与派生数据，可以随时重建；`history` 持久保存观察记录。历史暂时拒写时，文档快照仍更新，`document.changed` 携带 `history_state = Lagged`；恢复补记只发布 `history.changed`。

Git 作为可选信息源：

| 信息 | Git 可用 | Git 缺失 |
| --- | --- | --- |
| 路径与内容指纹 | 工作区文件 | 工作区文件 |
| 首次发现、最近观察、最近变更 | 文档历史 | 文档历史 |
| 提交、作者、提交时间 | Git | 文档历史记录观察时间 |
| 工作区状态、分支、引用 | Git | 文档历史记录变更前后指纹 |
| 生命周期元数据 | frontmatter + 文档历史 | frontmatter + 文档历史 |

Git 可用时，文档历史在启动、文件变化与分支切换后刷新 Git 元数据；Git 缺失时，文档历史独立记录文件变化。Git 适配器把提交、引用与工作区状态补充到文档历史；内容差异由 server 内部适配器提供给 Agent 运行上下文，不进入 wire。正文与索引继续以工作区文件为基础。

### 6.4 初始化与工作区生命周期

`mdctrl init` 是 CLI/TUI 在会话建立前调用的初始化入口，由 server 执行：

1. 确定显式初始化目标；在已有工作区的子目录中初始化时，以该子目录为新的嵌套根，父工作区保持不变；
2. 创建 `.mdctrl` 目录布局、本地配置与 `meta.toml`，写入 `workspace_id` 与 `schema_version`；
3. 确保仓库忽略 `.mdctrl/`；
4. 缺少共享配置时创建 `mdctrl.toml`；已有文件保留原内容；
5. schema 较旧时备份并迁移；schema 较新时返回 `workspace.schema_unsupported`。

`mdctrl init` 重复执行时保持幂等。`SharedOnly` 由 server 在开始接受握手前补全本地状态；`LocalOnly` 使用内置默认配置启动；`Migrating` 在握手前完成迁移。每个工作区一个 server 实例，通过 `.mdctrl/lock` 避免并发写入；embedded 与 daemon 共享同一把锁。

## 7 状态所有权

server 与 client 的状态边界保持清晰：

| 状态 | 所有者 |
| --- | --- |
| 工作区、文档、文档历史 | server |
| 索引、健康结果、缓存 | server |
| 工作区会话 | server |
| 视图状态：焦点、滚动、选择、输入组合 | client |
| 终端 Cell 与终端能力 | client |
| 共享配置 `mdctrl.toml` | server 读取 |
| 键位、主题选择、视图布局 | client |

server 持有每个 client 的工作区会话；client 持有本端视图会话。文档内容、版本号与写入结果由 server 统一管理。

### 7.1 写入路径

写入遵循统一路径：

1. client、Agent 或 Plugin 携带 `base_fingerprint` 提交编辑提案；
2. server 校验路径、权限与当前指纹；
3. server 生成差异；
4. User 确认接受、拒绝或局部采纳；
5. server 原子写入并更新文档快照与版本；
6. server 发布 `document.changed(history_state)`，写入历史与 `Provenance`，发布 `proposal.changed`；
7. index 与 health 失效，所有 client 重新读取 View。

owner 可以在撤销窗口内调用 `write.undo`；策略主体还需要 `workspace.undo`，且只能撤销自己发起的提案。

### 7.2 主题与配置

server 在视图中提供语义 token，client 把 token 映射到终端颜色与样式。主题选择、键位与视图布局由 client 管理；工作区设置、插件声明、文档历史策略由 server 管理。配置层、优先级与键语义由 core 定义，server 负责解析、写入与协议投影。

## 8 协议边界

client 与 server 通过统一协议通信。协议由两类原语与三类消息组成：

| 类型 | 方向 | 用途 |
| --- | --- | --- |
| 控制原语 | client → server | 握手、会话、订阅、取消与 Job |
| 服务原语 | client → server | 文档、视图、搜索、健康、写入、插件等业务能力 |
| `Request` / `Response` | client ↔ server | 原语调用与 `Reply` 结果 |
| `Event` | server → client | 文档、索引、健康、插件、Agent 与 Job 状态变化 |
| `View` | server → client | `document.view` 的响应载荷 |

### 8.1 请求与订阅

请求带唯一标识，响应与请求关联；client 可以订阅事件主题，server 在状态变化时推送事件。协议握手包含版本、原语与能力协商：server capabilities 与 client capabilities 分侧声明，双方据此选择可用能力与降级路径。

### 8.2 视图

View 是当前视口的文档语义快照，包含：

- `document`、`DocumentVersion` 与 `viewport`；
- `total_lines`、`ViewLine` 与 `Span`；
- 语义样式 token 与修饰字段；
- 视口内的媒体描述与诊断。

server 生成布局并返回 `View`，client 按 `display_width` 栅格化为终端 Cell。client 请求时携带视口尺寸、终端能力与可选源码定位；server 返回包含定位点的实际视口。首版每次返回完整 View，不提供水平偏移与增量补丁；文档变化时 server 发布失效事件，client 重新请求。

### 8.3 传输

传输层保持抽象：

- embedded 模式使用进程内通道；
- daemon 模式使用本地 IPC；
- remote 模式使用远程连接；
- 插件使用独立的结构化消息通道。

四种传输共享同一套消息语义。协议编码与传输实现由技术文档承接。

## 9 渲染架构

渲染遵循“server 产出布局，client 负责终端”的边界：

```text
源文本 → parse → DocModel → layout → RenderView → server 投影 View → client 栅格化
```

### 9.1 渲染管线

- `mdctrl-core` 定义 Workspace、Document、History、TagSet、Lifecycle、DocumentLink 等稳定领域类型；
- `mdctrl-render` 负责 parse、DocModel、layout 与 RenderView；parse 与 doc-model 共享 `SourceMap` 与 `ByteSpan`，layout 生成 `SourceSpan`、`LayoutSpan.text` 与 `SourceIndex`；
- server 把 RenderView 投影为 protocol View，补充 `document`、`version`、`viewport`，并完成链接分类、媒体资源描述与诊断合并；
- client 把 View 栅格化为终端 Cell；
- 文档模型保留源位置，服务搜索定位、诊断、跳转与编辑定位。

```mermaid
flowchart LR
  Source[源文本] --> Parse[parse]
  Parse --> DocModel[DocModel]
  DocModel --> Layout[layout]
  Layout --> RenderView[RenderView]
  RenderView --> View[protocol View]
  View --> Raster[Client 栅格化]
  Raster --> Cells[Cell Grid]
  Media[media service] --> View
  History[history] --> View
```

### 9.2 主题、媒体与缓存

主题以语义 token 表达：前景、背景、强调、代码配色与状态色。client 把 token 映射到终端颜色与样式，终端背景变化时切换主题。

数学公式、Mermaid 与图片由 render 识别并预留布局，media service 后台生成、缓存与降级。视图先显示占位，资源就绪后 client 调用 `media.read` 替换预留区域；终端能力不足时使用 `MediaFallback`。

`DocModelKey` 由文档版本、parser 版本与解析选项版本组成；`DocLayoutKey = DocModelKey + width`。视口高度只切片，主题、媒体就绪与滚动不重新布局。server 缓存 DocModel 与 DocLayout，client 缓存当前与相邻 View。

## 10 插件架构

插件分为两级：

- 内置 service 通过统一注册与命令接口接入，位于 server 进程内；
- 外部插件以独立进程运行，通过结构化消息协议接入。

外部插件由 plugin host 管理：

- manifest 描述身份、版本、入口、能力与权限；
- 握手后注册命令、视图与导出器；
- host 管理安装、列表、移除、诊断与故障隔离；
- 插件异常影响单个进程，server 继续工作；
- 插件返回结构化有限节点集的 `PluginView`，由 host 转换成标准 View/Layout，client 统一栅格化；插件不返回 ANSI 序列或终端 Cell。

```mermaid
sequenceDiagram
  participant C as Client
  participant S as Server
  participant H as Plugin Host
  participant P as Plugin Process
  S->>H: start plugin
  H->>P: handshake
  P-->>H: manifest and capabilities
  P-->>H: register commands
  C->>S: invoke command
  S->>H: dispatch
  H->>P: request
  P-->>H: structured view
  H-->>S: standard view
  S-->>C: view event
```

插件权限采用能力声明与宿主强制：

| 能力 | 含义 |
| --- | --- |
| workspace.read | 读取工作区文档视图与只读查询 |
| workspace.propose | 调用 `write.propose` 提交写入提案 |
| workspace.undo | 撤销自己发起的已执行提案；默认不授予 |
| command.invoke | 调用命令总线 |
| network.access | 访问网络 |

写入提案统一进入审批路径；插件能力在 manifest 中声明，host 在调用时校验。热路径留在 server 内，扩展能力走进程边界；官方能力与插件共享同一套扩展语义。

## 11 Agent 与 MCP

agent host 位于 server 内，内置 agent 通过命令总线工作，读取文档、历史、索引与健康状态，写入统一进入审批路径。

agent 围绕三套工作流：

- 写文档：从代码、上下文与已有文档形成初稿，经人审阅后落盘；
- 分析文档：理解结构、内容与健康状态，给出摘要与改进建议；
- 审阅文档：发现不一致、过期、链接与表达问题，形成修改建议。

每次写入保留来源、模型、运行 id 与上下文版本等溯源信息。agent 可以读取当前文档、反链、文档历史与 Git 元数据，形成上下文；Git 上下文限定为提交、作者、工作区状态与锚点，内容差异由 server 内部适配器提供，不进入 wire。

Agent 的 Analyze/Review 工作流需要 `workspace.read`，Write 工作流需要 `workspace.propose`；提案保持 `Pending`，由 User 审批。

MCP host 把文档、搜索、健康与反链映射为只读查询，外部 agent 使用 `Principal = Mcp`。MCP 当前只读，写入未开放；开放后沿用 write 的提案、审批与归属规则。

provider 抽象把模型调用与工作流解耦；凭据保存在本地配置或系统凭据存储，`mdctrl.toml` 保存共享项目设置。

## 12 模块与 crate

逻辑模块按变化轴划分：

| 模块 | 职责 |
| --- | --- |
| workspace | 工作区根、状态、`mdctrl.toml`、`.mdctrl`、路径与配置语义 |
| document | 文档身份、状态、元数据、标签、生命周期与链接值 |
| history | 观察链、Commit 封装、溯源、身份关联与 Git 锚点 |
| render | parse、DocModel、layout、RenderView 与源码位置 |
| index | 全文索引、链接图与查询 |
| health | 文档健康规则 |
| git | Git 元数据适配 |
| media | 数学公式、Mermaid 与图片资源 |
| plugin | manifest、进程协议、权限与生命周期 |
| agent | provider、工作流、审批与 MCP |
| clients | TUI 与 CLI |

初始 crate：

| crate | 职责 |
| --- | --- |
| `mdctrl-protocol` | 原语、消息、载荷、事件、View、错误码与序列化 |
| `mdctrl-core` | kernel：Workspace、Document、History、Bus、Error 与领域语义 |
| `mdctrl-render` | parse、DocModel、layout、RenderView 与源码位置 |
| `mdctrl-server` | 组合根、workspace store、持久化、services、hosts 与传输 |
| `mdctrl-tui` | 终端客户端 |
| `mdctrl-cli` | CLI 客户端与二进制入口 |

依赖方向：

| crate | 依赖 |
| --- | --- |
| `mdctrl-protocol` | 无 |
| `mdctrl-core` | `mdctrl-protocol` |
| `mdctrl-render` | `mdctrl-core`、`mdctrl-protocol` |
| `mdctrl-server` | `mdctrl-core`、`mdctrl-render`、`mdctrl-protocol` |
| `mdctrl-tui` | `mdctrl-protocol` |
| `mdctrl-cli` | `mdctrl-protocol`、`mdctrl-server`、`mdctrl-tui` |

依赖方向保持单向，依赖图保持无环。index、health、git、media、plugin、agent、MCP 先作为 `mdctrl-server` 内部模块；边界稳定后再拆 crate。

## 13 关键流程

### 13.1 打开并阅读文档

client 发送 `document.view` 与视口信息；server 读取文档快照、记录观察、生成布局与 View；client 栅格化并显示。

```mermaid
sequenceDiagram
  participant C as Client
  participant S as Server
  participant W as Workspace Store
  participant H as History
  participant R as Render
  C->>S: document.view(path, viewport, source_span?)
  S->>W: resolve document
  W-->>S: document snapshot
  S->>H: record observation
  S->>R: parse, doc-model, layout, view
  R-->>S: RenderView
  S-->>C: View(actual viewport)
  C->>C: rasterize
```

### 13.2 编辑、审批与写入

client、Agent 或 Plugin 携带基准指纹提交提案；server 生成差异；User 审批后原子写入，更新文档快照、历史与事件。

```mermaid
sequenceDiagram
  participant C as Client
  participant S as Server
  participant W as Workspace Store
  participant H as History
  C->>S: write.propose(base_fingerprint, content)
  S->>W: read fingerprint
  S->>S: validate and build diff
  S-->>C: Proposal + diff
  C->>S: write.approve(proposal_id, hunks?)
  S->>W: atomic write and update snapshot
  S-->>C: document.changed(history_state)
  S->>H: record change + provenance
  S-->>C: proposal.changed
```

### 13.3 搜索、体检与 agent

搜索由 client 调用 `search.query` / `search.find`，index 返回命中与 `IndexVersion`；打开命中时 client 把 `source_span` 传给 `document.view`，由 server 返回包含命中的视口。健康检查由 `health.check` 返回 findings 与 `coverage`。Agent 通过只读原语装配上下文、通过 `write.propose` 生成提案并进入审批路径。三条路径共享同一套状态与事件。

## 14 部署形态

| 形态 | server | client | 连接 |
| --- | --- | --- | --- |
| embedded | 进程内 | TUI 或 CLI | 进程内通道 |
| daemon | 独立进程 | 多个 TUI/CLI | 本地 IPC |
| plugin | 独立进程 | server 管理 | 结构化消息 |
| remote | 独立进程 | 远程 client | 远程连接 |

client 优先连接现有 server；当前工作区没有 server 时，client 启动 embedded server。每个工作区一个 server，通过 `.mdctrl/lock` 保证单写入者；`.mdctrl/server.json` 记录持有者信息与 daemon 端点，用于诊断与发现。

daemon 由 `mdctrl serve` 显式启动；多 client 各自持有视图会话，共享文档状态；写入带版本检查，事件广播到所有 client。空闲退出作为后续选项。

插件与 agent 以独立进程运行，由 host 管理生命周期。remote 形态复用同一套协议，传输实现由技术文档承接。

## 15 基本约束与安全

mdctrl 的“open”体现在少量基本约束与大量可选配置：

- Markdown 文件是事实来源；
- server 拥有工作区、文档、文档历史、索引与会话；
- client 通过协议操作状态；
- protocol 只定义 wire 契约，core 定义领域语义，render 负责解析与布局，server 负责执行、持久化与投影；
- 写入经过审批，使用内容指纹作为基准；
- 工作区边界与路径安全；
- 协议版本、原语与 server/client 能力协商；
- 插件能力声明与宿主强制；`workspace.undo` 默认不授予，只能撤销自己的提案；
- MCP 当前只读，写入未开放；
- `mdctrl.toml` 保存共享项目设置，凭据保存在本地配置或系统凭据存储；
- 主题、键位、编辑器、外部渲染器、插件与服务组合交给用户。

媒体资源先显示占位，就绪后替换；插件异常隔离在单个进程；Git 缺失时文档历史继续记录本地变化。三类行为共同保证核心阅读路径稳定。

## 16 架构决策

| 决策 | 结论 |
| --- | --- |
| C/S 形态 | 模块化单体，协议化 C/S；embedded 默认，daemon 可选 |
| 状态所有权 | server 拥有工作区、文档、历史、索引与会话；client 拥有视图状态 |
| 协议边界 | protocol 只定义原语、消息、载荷与错误；core 定义领域语义；server 执行与投影；client 管理信封、退出码与栅格化 |
| 视图粒度 | 视口语义快照 + 失效事件；首版每次返回完整 View，无水平偏移与增量补丁 |
| 主题 | server 提供语义 token，client 映射到终端 |
| 插件视图 | 结构化有限节点集的 PluginView，由 host 转换成标准 View/Layout，client 统一栅格化 |
| 多客户端 | 每工作区一个 server，每 client 一个会话；文档状态共享；写入带指纹版本检查 |
| 文档模型 | core 定义领域类型；render 负责 parse/DocModel/layout/RenderView；index/health 消费派生结果 |
| 写入 | 提案使用 `base_fingerprint`；审批后原子写入；owner 在窗口内撤销，策略主体需 `workspace.undo` |
| Git | Git 可选；文档历史是基础层；Git 可用时补充提交、引用与工作区状态 |
| 工作区 | `mdctrl.toml` 共享配置；`.mdctrl` 本地状态并自动忽略；`meta.toml` 保存 ID/schema；`mdctrl init` 显式初始化 |
| 媒体 | render 识别与预留；media 生成、缓存、读取与降级；server 投影；client 编码显示 |
| 插件权限 | 能力声明 + host 强制；`workspace.undo` 默认不授予；写入进入审批路径 |
| daemon | 每工作区一个 server；`mdctrl serve` 显式启动；空闲退出后续评估 |
| 配置 | core 定义层、优先级与键语义；server 解析、写入与投影；client 管理键位、主题选择与视图布局 |
| crate | 初始 6 个 crate；services 先作为 server 内部模块 |

架构层决策到此收敛。协议编码、存储格式、具体传输实现、索引算法、插件 manifest 格式、provider 接口与 crate 拆分时机，由 `techStack.md` 与各 crate 技术文档承接。
