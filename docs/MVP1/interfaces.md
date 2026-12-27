# MVP1 跨模块接口与协作约定

> 文档状态：已确认 · 最后复核：2026-12-27

> 汇总 foundation、server、clients 三个方向之间的接口、协作规则与阶段决策，说明谁提供、谁使用、何时可以开始开发、如何联调。

**维护人**：ylgd0915（阶段 Manager）

**参与**：Field-888（foundation） · ylgd0915（server） · silkage15（clients）

**相关文档**：[MVP1 总体规划](README.md) · [MVP1 测试计划与阶段验收](testing.md) · [设计编写规范](design/README.md) · [架构](../architecture.md) · [技术选型](../techStack.md) · [AGENTS.md](../../AGENTS.md)

**目录**

- [1 定位与维护原则](#1-定位与维护原则)
- [2 总体架构与依赖关系](#2-总体架构与依赖关系)
- [3 模块所有权与协作边界](#3-模块所有权与协作边界)
- [4 跨模块接口总表](#4-跨模块接口总表)
- [5 协议原语、事件与能力总览](#5-协议原语事件与能力总览)
- [6 关键跨模块执行流程](#6-关键跨模块执行流程)
- [7 跨模块必须保持一致的规则](#7-跨模块必须保持一致的规则)
- [8 阶段决策与技术验证](#8-阶段决策与技术验证)
- [9 开发依赖与接口交付顺序](#9-开发依赖与接口交付顺序)

## 1 定位与维护原则

### 1.1 本文维护的内容

本文只维护跨方向必须共同理解的内容：模块归属、接口索引、协作流程、一致性规则、阶段决策和跨方向交付关系。类型字段、函数签名、算法与单方向的内部步骤在原设计中维护，本文用链接引用。验证方法、执行时机与证据由 [testing.md](testing.md) 维护。

截至复核日期，MVP1 的业务功能均已实现并通过[阶段验收](testing.md#125-阶段验收结论)。

### 1.2 各方向接口文档

| 方向 | 接口文档 | 维护人 | 在该文档中维护的内容 |
| --- | --- | --- | --- |
| foundation | [foundation/interfaces.md](design/foundation/interfaces.md) | Field-888 | protocol、core、render、media 对外提供的类型与函数，以及 foundation 需要的运行时输入 |
| server | [server/interfaces.md](design/server/interfaces.md) | ylgd0915 | 公共入口、`dispatch` 契约、服务原语与事件的行为、错误与时限 |
| clients | [clients/interfaces.md](design/clients/interfaces.md) | silkage15 | transport、policy、TUI、CLI 的接口，以及 client 使用原语与事件的方式 |

阶段设计说明 MVP1 实现的子集，长期行为由 [crate 文档](../README.md#5-crate-文档)维护。阶段设计与长期文档不一致，且阶段结论已经三方确认时，MVP1 按阶段结论实现，长期文档随后同步。目前已知的差异见[第 8.4 节](#84-设计歧义与文档差异)。

### 1.3 状态用语

| 状态 | 含义 | 能否据此编码 |
| --- | --- | --- |
| 已确认 | 设计已经复审并取得相应人工批准，依据见第 8 节 | 按批准范围实施，跨方向接口按第 1.4 节在 Issue 或 PR 中记录双方结论 |
| 待验证 | 仍需实验或测量 | 按第 8.3 节执行，SV-09 使用独立工程 |
| 已实现并验证 | 代码已合并，且 [testing.md](testing.md#12-测试结果与证据记录) 中有通过的执行记录 | 第 4 节的接口均已实现，并随 MVP1 阶段验收通过 |

文档状态表示设计评审进度。代码合并、技术验证与阶段验收分别记录。

### 1.4 变更与确认

1. 发起方在 Issue 或 PR 中写明变更内容、原因、影响的接口与任务。
2. 提供方与使用方确认，并在同一处留下结论。
3. 涉及新增 crate、依赖，或修改协议、公共 API 的，按 [AGENTS.md](../../AGENTS.md) 取得人工确认。
4. 重大架构与阶段范围调整由三人协商。
5. 提供方更新原设计，阶段 Manager 更新本文和 [testing.md](testing.md)。

| 责任 | 提供方 | 使用方 |
| --- | --- | --- |
| 定义 | 维护类型、行为、错误与线程约束 | 不复制类型，不依赖未写明的行为 |
| 变更 | 变更前通知全部使用方 | 确认影响，更新自己的设计与测试 |
| 测试 | 验证输出符合约定，提供可复用的样例 | 用同样的输入验证自己一侧 |

### 1.5 冲突处理

本文汇总时按下列依据判断不一致的内容：

1. Issue 或 PR 中已确认的结论优先，例如 [#23](https://github.com/Field-888/mdctrl/issues/23)。
2. MVP1 的具体接口与实现看阶段设计，以该行为的提供方为主，并核对使用方的描述。
3. 阶段设计没有涉及的模块行为，以[长期 crate 文档](../README.md#5-crate-文档)为准。

依据不足时，登记到[第 8.4 节](#84-设计歧义与文档差异)，由列出的成员确认，确认前不写成既定事实。

## 2 总体架构与依赖关系

### 2.1 编译依赖

箭头表示“依赖”。图中列出六个 crate 之间的全部内部依赖，以 [AGENTS.md](../../AGENTS.md) 第 2 节为准。

```mermaid
flowchart TB
  cli["mdctrl-cli"]
  tui["mdctrl-tui"]
  server["mdctrl-server"]
  render["mdctrl-render"]
  core["mdctrl-core"]
  protocol["mdctrl-protocol"]
  cli --> server
  cli --> tui
  cli --> protocol
  tui --> protocol
  server --> core
  server --> render
  server --> protocol
  render --> core
  render --> protocol
  core --> protocol
```

`mdctrl-tui` 不依赖 `mdctrl-server`，它通过自己定义的 `Backend` trait 发送请求，由 `mdctrl-cli` 中的 `CliBackend` 用 `EmbeddedClient` 实现。

### 2.2 运行时关系

实线是函数调用或消息，虚线是类型引用。所有模块都在同一个进程内。

```mermaid
flowchart LR
  subgraph clients_ui["clients：mdctrl-cli、mdctrl-tui"]
    CLI["CLI 命令"]
    TUI["TUI"]
    BE["CliBackend"]
  end
  subgraph server_proc["mdctrl-server"]
    TR["transport"]
    PO["policy"]
    DI["dispatch / assembly"]
    SV["workspace · document · view<br/>history · index"]
    MO["model"]
    ME["media 占位"]
  end
  subgraph pure["foundation：同步纯函数"]
    CO["mdctrl-core"]
    RE["mdctrl-render"]
  end
  PR["mdctrl-protocol"]
  CLI -->|"EmbeddedClient"| TR
  TUI -->|"Backend"| BE
  BE -->|"EmbeddedClient"| TR
  TR -->|"授权"| PO
  TR -->|"ServerCore"| DI
  DI -->|"EventSink、ReplySink、JobSink"| TR
  DI -->|"Bus"| SV
  SV --> MO
  SV --> ME
  SV --> CO
  SV --> RE
  MO --> RE
  TR -.-> PR
  TUI -.-> PR
  DI -.-> PR
  CO -.-> PR
  RE -.-> PR
```

### 2.3 职责与状态

| 模块 | 职责 | 持有的状态 |
| --- | --- | --- |
| protocol | wire 契约：基础值、DTO、描述符、codec、校验 | 无 |
| core | 领域规则：工作区分类、观察合并、历史转换、链接分类、Bus | 无，实例由 server 持有 |
| render | 解析、DocModel、布局、视口投影、宽度规则 | 无，结果由 server 缓存 |
| server 业务模块 | 工作区、文档、历史、索引与布局 | 上述全部运行时状态和数据库 |
| transport、policy | 会话、请求表、会话 Job 表、订阅、授权 | 会话级状态 |
| tui、cli | 栅格化、交互、输出、退出码 | 视图状态与交互状态 |

server 生成布局并返回 `View`，client 只按 `display_width` 栅格化，不重新断行。

### 2.4 运行形态

embedded 是 MVP1 唯一实现的运行形态，client 与 server 在同一进程内用 typed 通道通信，不经过字节编码。daemon、IPC 与多会话接入属于后续阶段，消息语义为它们保留，MVP1 不实现也不测试，见 [transport 的范围](design/clients/transport-policy.md#1-范围与边界)。

## 3 模块所有权与协作边界

### 3.1 模块归属

| 模块 | crate | 维护方向与负责人 | 提供的能力 | 使用方 | 状态所有权 | 设计 |
| --- | --- | --- | --- | --- | --- | --- |
| protocol | `mdctrl-protocol` | foundation · Field-888 | 基础值、DTO、描述符、codec | 全部 | 无 | [protocol.md](design/foundation/protocol.md) |
| core | `mdctrl-core` | foundation · Field-888 | 领域值、规则、Bus | server、render | 实例归 server | [core.md](design/foundation/core.md) |
| render | `mdctrl-render` | foundation · Field-888 | 解析、布局、RenderView | server | 缓存归 server | [render.md](design/foundation/render.md) |
| `media` 占位 | `mdctrl-server` | foundation · Field-888 | 不可显示的 `MediaMetrics` 构造契约 | `view` | 无 | [media.md](design/foundation/media.md) |
| `assembly`、`dispatch` | `mdctrl-server` | server · ylgd0915 | 启动、分派、关闭、错误投影 | transport、CLI | 线程、锁、句柄 | [assembly.md](design/server/assembly.md) |
| `workspace` | `mdctrl-server` | server · ylgd0915 | 根与锁、配置、扫描、监听、清单 | 其他业务模块 | 清单、配置、锁 | [workspace.md](design/server/workspace.md) |
| `document`、`model` | `mdctrl-server` | server · ylgd0915 | 观察、发布、解析调度、缓存、文档查询 | `view`、`index` | 每路径状态机、模型缓存 | [document-model.md](design/server/document-model.md) |
| `view` | `mdctrl-server` | server · ylgd0915 | `View` 装配与定位 | `document` | 无，读快照 | [view.md](design/server/view.md) |
| `history` | `mdctrl-server` | server · ylgd0915 | 观察落盘、补记与对账 | assembly | `history.db`、补记队列 | [history.md](design/server/history.md) |
| `index` | `mdctrl-server` | server · ylgd0915 | 建库、检索、查找、链接图、重建 | `document`、`view`、检索服务 | `index.db`、索引任务 | [index.md](design/server/index.md)、[search-links.md](design/server/search-links.md) |
| `transport` | `mdctrl-server` | clients · silkage15 | 会话、请求关联、Job 表、事件投递 | assembly、CLI | 会话、请求槽、订阅 | [transport-policy.md](design/clients/transport-policy.md) |
| `policy` | `mdctrl-server` | clients · silkage15 | 主体与授权 | transport | 无 | [policy 设计](design/clients/transport-policy.md#7-policy-设计) |
| tui | `mdctrl-tui` | clients · silkage15 | 事件循环、栅格化、交互 | CLI | 视图状态 | [tui.md](design/clients/tui.md) |
| cli | `mdctrl-cli` | clients · silkage15 | 命令、输出、退出码、`CliBackend` | 用户 | 单次命令状态 | [cli.md](design/clients/cli.md) |

CI 由 silkage15 维护。日志模块随 `assembly` 归 server。

### 3.2 mdctrl-server 的共同开发规则

`mdctrl-server` 由三个方向共同写入，按目录划分写入范围：

| 目录 | 写入方向 | 其他方向的使用方式 |
| --- | --- | --- |
| `src/media/` | foundation | server 的 View 装配只调用占位构造 |
| `src/transport/`、`src/policy/` | clients | server 只通过 `transport::start` 与 `TransportHandle` 使用 |
| `src/dispatch` | server，修改前需 clients 确认 | transport 与核心之间唯一的共用类型位置 |
| 其余目录 | server | transport 不直接调用具体业务模块 |
| `Cargo.toml`、crate 根与模块骨架 | 各方向维护所需声明，共享修改在 PR 中协调 | SV-01、clients 任务 1 与 FD-12 都会修改 |

职责容易重叠的地方按下表处理：

| 事项 | 负责 | 不负责 |
| --- | --- | --- |
| 授权 | policy 在分派前完成 | server 核心不重复判断主体 |
| 路径越界与符号链接 | server 的业务校验 | policy 与 transport 不检查 |
| 载荷解码与编码 | server 的 `Route` | transport 不解释服务载荷 |
| 错误投影 | server 统一投影一次 | transport 与 CLI 不再次改写错误码 |
| Job 记录与 `runtime.job.*` 事件 | transport | index 只经 `JobSink` 报告 |
| Job 的执行、互斥、取消与结果 | index | transport 不判断任务能否并行 |
| 领域事件的产生 | server 业务模块 | transport 过滤、合并与投递，另行产生运行时事件 |
| 锁的释放 | `ServerHandle::shutdown` 或 `Drop` | 关闭 client 不释放锁 |

### 3.3 必须由双方确认的接口

| 接口 | 确认方 |
| --- | --- |
| protocol 的 DTO、字段语义、错误码与警告码 | foundation、server、clients |
| 宽度规则、布局片段切分、控制字符替换表 | foundation、server、clients |
| core 与 render 的公共函数、`MediaMetrics` 占位契约 | foundation、server |
| `dispatch` 模块的全部类型，`transport::start` 与 `TransportHandle` | server、clients |
| `mdctrl-server` crate 根导出的公共 API | server、clients |
| 原语目录、授权结果、事件的 topic 与 scope | foundation、server、clients |

## 4 跨模块接口总表

### 4.1 读表约定

- `FS`、`FC`、`SC`、`SX` 开头的标记只用于本文与 [testing.md](testing.md) 之间的引用，不是任务或用例编号。
- 每个领域分为两张表：前一张说明契约，后一张用于追踪任务、测试与来源。
- “线程”一列说明调用发生在哪里，以及是否允许阻塞。
- 用例编号含义见 [testing.md 第 3 节](testing.md#3-各方向测试设计索引)。`FD`、`SV` 与“clients 任务”分别指[三个方向的任务](#9-开发依赖与接口交付顺序)。
- 只在一个方向内部使用的接口不列入。

### 4.2 Foundation → Server

契约：

| 标记 | 能力 | 输入 → 输出 | 调用方式与线程 | 主要错误与异常 |
| --- | --- | --- | --- | --- |
| FS-01 | 基础值、标识、版本、时间与校验 | 原始值 → 校验后的类型 | 同步纯函数，任意线程 | `ValidationError` |
| FS-02 | 消息信封、请求、回复、事件与 Job 载荷 | 类型化载荷 → `Request`、`Reply`、`Event` | 数据类型 | 非法 `Reply` 组合被拒绝 |
| FS-03 | 服务原语描述符、注册表与 codec | 描述符集合 → `PrimitiveRegistry`、`Catalog`；载荷 ↔ `Value` | 启动时串行构建，之后只读 | `ProtocolError`，目录不一致时启动失败 |
| FS-04 | 路径前缀校验 `validate_path_prefix` | 前缀字符串 → 通过或错误 | 同步纯函数，server 与 CLI 都调用 | server 投影为 `path.rejected` |
| FS-05 | Workspace 分类、路径词法校验、配置组装 | 标记、schema、配置层 → 状态、`DocumentPath`、`ConfigAssembly` | 启动线程与分派线程 | `ErrorReport` |
| FS-06 | Document 观察合并、元数据与链接分类 | 观察、原始标签、`LinkResolution` → `Document`、摘要、`DocumentLink` | 分派、解析、查询、索引线程 | `ErrorReport` |
| FS-07 | History 转换与重放 | 观察、上下文、ID 来源 → `ObservationOutcome` | 历史线程 | 转换本身不失败，落盘失败由 server 表达为 `lagged` |
| FS-08 | Bus 注册与分派 | `Service`、命令、查询、事件 → 输出、`BusDiagnostic` | 只在分派线程，`Bus` 不满足 `Send` | `DuplicateEvent` 等 `ErrorReport` |
| FS-09 | 错误模型 | 模块错误 → `ErrorReport` | 值类型 | server 取首条为 primary，其余放入 `details.related` |
| FS-10 | Markdown 解析与 DocModel | 源码、`ParseOptions` → `ParseOutput` → `DocModel` | 解析线程，不可中断 | `ParseError`、`DocModelError`；内容问题只产生诊断 |
| FS-11 | 源码映射与链接文本物化 | `SourceMap`、`ByteSpan` → 行列、`MaterializedText` | 任意线程，经 `Arc` 共享 | `SourceError` |
| FS-12 | 布局与 RenderView | `DocModel`、宽度、`MediaMetrics`、视口 → `DocLayout`、`RenderView` | 查询线程 | `LayoutError`、`ViewError` |
| FS-13 | 缓存键 | 指纹、parser 版本、选项版本、宽度 → `DocModelKey`、`DocLayoutKey` | 值类型 | 无 |
| FS-14 | 媒体占位与降级 | `DocModel.media` → 不可显示的 `MediaMetrics` | View 装配内调用 | 降级为文本行与 `layout.media_fallback` 诊断 |

追踪：

| 标记 | 状态所有权 | 依赖任务 | 契约测试 | 设计 |
| --- | --- | --- | --- | --- |
| FS-01 | 无 | FD-01 → SV-01 | A-16、E-01，foundation 4.1 | [protocol 3](design/foundation/protocol.md#3-基础值模型) |
| FS-02 | 无 | FD-02 → SV-01 | E-01、E-02 | [protocol 4](design/foundation/protocol.md#4-消息运行时与握手) |
| FS-03 | 目录归 server | FD-02、FD-03 → SV-01、SV-03 | A-03、A-18、E-01 | [protocol 6](design/foundation/protocol.md#6-描述符注册表与类型化编解码) |
| FS-04 | 无 | FD-01、FD-03 → SV-04、SV-11、SV-12 | D-20、S-09，foundation 4.1 | [protocol 5.3](design/foundation/protocol.md#53-document) |
| FS-05 | server workspace | FD-04 → SV-02 | W-06、W-07、W-20 | [core 4](design/foundation/core.md#4-workspace) |
| FS-06 | server document | FD-05 → SV-04、SV-05、SV-06 | K-03、V-10、V-14、D-20 | [core 5](design/foundation/core.md#5-document) |
| FS-07 | server history | FD-06 → SV-07 | H-03、H-15 | [core 6](design/foundation/core.md#6-history) |
| FS-08 | server assembly | FD-07 → SV-03 | A-04、A-05 | [core 7](design/foundation/core.md#7-bus) |
| FS-09 | 无 | FD-04 → SV-01 | A-13、E-14 | [core 3](design/foundation/core.md#3-错误模型) |
| FS-10 | server model 缓存 | FD-08、FD-09 → SV-05 | K-02、D-14、D-15、V-14 | [render 4](design/foundation/render.md#4-parse-解析前端)、[5](design/foundation/render.md#5-docmodel-语义模型) |
| FS-11 | server model 缓存 | FD-08、FD-09 → SV-06、SV-10 | K-01、K-03、S-06、S-20 | [render 3](design/foundation/render.md#3-源码位置与文本模型) |
| FS-12 | server model 缓存 | FD-10、FD-11 → SV-06 | K-04、K-05、V-01、V-02、V-15、E-05 | [render 6](design/foundation/render.md#6-layout-布局)、[7](design/foundation/render.md#7-view-视口投影) |
| FS-13 | server model 缓存 | FD-09 → SV-05、SV-06 | D-22 | [render 8](design/foundation/render.md#8-缓存键并发与错误) |
| FS-14 | 无 | FD-12 → SV-06 | V-11，foundation 4.4 | [media 3](design/foundation/media.md#3-媒体节点mediametrics-与降级规则) |

### 4.3 Foundation → Clients

clients 只直接消费 protocol 类型和 server 投影后的 `View`，不引用 core 与 render 的内部类型。

契约：

| 标记 | 能力 | 输入 → 输出 | 使用位置 | 约束与异常 |
| --- | --- | --- | --- | --- |
| FC-01 | 协议类型与消息结构 | DTO、`Reply<T>`、`Event` | transport、CLI、TUI | 枚举为 `snake_case`，不复制 DTO |
| FC-02 | 错误码与警告码 | `ErrorInfo`、`Warning` | CLI 退出码、TUI 提示 | 只按 `code` 与 `retryable` 分支，警告不改变成功状态 |
| FC-03 | `View`、`ViewLine`、`Span` | 视口快照 → Cell Grid | TUI 栅格化 | `display_width` 是文档行宽的唯一依据，未知 token 回退 `text` |
| FC-04 | `SourcePosition` 与 `SourceSpan` | 行与 Unicode 标量列 | 跳转、高亮、大纲 | 见[第 7.4 节](#74-坐标片段与显示) |
| FC-05 | 字素簇与字符宽度 | 扩展字素簇 → 列数 | 栅格化、本地 UI | 两侧用相同规则与同一主版本的宽度依赖 |
| FC-06 | 检索片段与高亮坐标 | `SearchSnippet`、`highlights` → 可显示的高亮 | 检索面板、跳转核对 | `text` 是源码切片，可逐标量换算 |
| FC-07 | 控制字符的显示边界 | 协议文本 → 可安全显示的文本 | TUI 与 CLI 的人类可读输出 | `Span.text` 已替换，其余由 client 替换，JSON 不替换 |

追踪：

| 标记 | 依赖任务 | 契约测试 | 设计 |
| --- | --- | --- | --- |
| FC-01 | FD-02、FD-03 → clients 2、4～7 | E-01，foundation 4.1 | [protocol 4](design/foundation/protocol.md#4-消息运行时与握手)、[5](design/foundation/protocol.md#5-服务原语与领域载荷) |
| FC-02 | FD-01～FD-03 → clients 2、4 | E-12、S-18 | [protocol 4.4](design/foundation/protocol.md#44-运行时错误与会话控制) |
| FC-03 | FD-03、FD-11 → clients 5、6 | E-05，[View 消费/栅格](design/clients/ci-testing.md#32-tui) | [protocol 5.4](design/foundation/protocol.md#54-view)、[tui-rendering 3](design/clients/tui-rendering.md#3-view-消费) |
| FC-04 | FD-01、FD-08 → clients 6、7 | K-01、V-15、S-06 | [protocol 3.3](design/foundation/protocol.md#33-时间范围与通用值)、[view 3](design/server/view.md#3-坐标) |
| FC-05 | FD-10 → clients 5 | K-05、E-05 | [render 6.1](design/foundation/render.md#61-宽度字素簇与断行)、[tui-rendering 6](design/clients/tui-rendering.md#6-cjk宽字符与特殊-unicode) |
| FC-06 | FD-03、FD-10 → clients 7 | K-01、K-04、S-07、S-19 | [protocol 5.5](design/foundation/protocol.md#55-search)、[tui-interaction 6.2](design/clients/tui-interaction.md#62-跳转后的核对) |
| FC-07 | FD-10 → clients 4、5 | K-06、S-21 | [protocol 7.1](design/foundation/protocol.md#71-序列化与-wire-约定)、[tui-rendering 4.4](design/clients/tui-rendering.md#44-不可信文本的显示) |

前缀、片段、高亮与控制字符的共同约定见[第 8.2 节](#82-接口与依赖决策)。

### 4.4 Server ↔ Clients

#### 4.4.1 运行时

契约：

| 标记 | 能力 | 提供 → 使用 | 输入 → 输出 | 调用方式与线程 | 主要错误与异常 |
| --- | --- | --- | --- | --- | --- |
| SC-01 | 工作区初始化 `init_workspace` | server → CLI | `InitOptions` → `InitReport` | 调用线程同步执行，返回时已释放锁 | `workspace.*`、`path.rejected` |
| SC-02 | 启动 `start_embedded` | server → CLI | `ServerOptions` → `ServerHandle`、`EmbeddedClient` | 同步，不等待初扫与索引 | `workspace.*`、`internal`，失败时逆序回收 |
| SC-03 | 只读检查 `StartupMode::Inspect` | server → CLI `status` | `ServerOptions.mode` → 只读会话 | 同上，不建库、不补全、不补记 | `workspace.not_initialized` |
| SC-04 | 关闭 `ServerHandle::shutdown` | server → CLI | 消费句柄 → `Result` | 同步，上限 30 s | `internal`，锁的结果见[第 7.7 节](#77-关闭与锁) |
| SC-05 | 握手、会话与关闭 | transport → CLI、`CliBackend` | `Hello` → `Welcome` | typed 通道，握手上限 10 s | `protocol.version_mismatch`、`runtime.handshake_*`、`runtime.session_closed` |
| SC-06 | 请求、回复与取消 | transport → CLI、`CliBackend` | 类型化请求 → `Reply` | `request` 不等待，`request_wait` 阻塞到本地时限 | `runtime.overloaded`、`ClientError` |
| SC-07 | 订阅与事件 | transport → `CliBackend`、TUI | scope、topic → `Event` | `poll` 取出，队列有界 | `runtime.resync_required` |
| SC-08 | 授权 | policy → transport | 主体、原语、scope → 允许或拒绝 | 分派前同步判断 | `permission.denied` |
| SC-09 | Job 生命周期 | transport 与 index → TUI | `Accepted`、`JobInfo`、`runtime.job.*` | 事件与 `runtime.job.status` | `runtime.job_not_found` |
| SC-10 | 错误投影 `report_to_error_info` | server → CLI | `ErrorReport` → `ErrorInfo` | 纯函数 | 无 |

追踪：

| 标记 | 状态所有权 | 依赖任务 | 契约测试 | 设计 |
| --- | --- | --- | --- | --- |
| SC-01 | server workspace | SV-02 → clients 4 | W-01～W-06、E-06 | [workspace 3](design/server/workspace.md#3-初始化)、[cli 2.2](design/clients/cli.md#22-init) |
| SC-02 | `ServerHandle` | SV-03、clients 2 | A-01、A-02 | [assembly 2](design/server/assembly.md#2-公共入口)、[3](design/server/assembly.md#3-启动) |
| SC-03 | `ServerHandle` | SV-03、SV-04、SV-10 → clients 4 | A-17、A-18、E-06 | [assembly 3.3](design/server/assembly.md#33-只读检查模式) |
| SC-04 | `ServerHandle` | SV-03 → clients 4 | A-09～A-11、E-11 | [assembly 8](design/server/assembly.md#8-关闭) |
| SC-05 | transport | SV-01、FD-02 → clients 2 | A-15、[握手协商、会话状态](design/clients/ci-testing.md#31-transport--policy) | [transport 4](design/clients/transport-policy.md#4-会话与握手) |
| SC-06 | transport 请求表 | clients 2 | E-12、A-07、[请求关联、请求槽、超时与取消](design/clients/ci-testing.md#31-transport--policy) | [transport 5](design/clients/transport-policy.md#5-请求取消超时与-job) |
| SC-07 | transport 事件队列 | clients 3 | E-02、E-15 | [transport 6](design/clients/transport-policy.md#6-订阅与事件投递) |
| SC-08 | 无 | clients 2 | E-04 | [transport 7](design/clients/transport-policy.md#7-policy-设计) |
| SC-09 | Job 表归 transport，执行归 index | clients 2、3，SV-15、SV-16 | E-03、E-13、I-22 | [transport 5.3](design/clients/transport-policy.md#53-job-表)、[index 5.2](design/server/index.md#52-任务的来源与互斥) |
| SC-10 | 无 | SV-01 → clients 4 | A-13、E-14 | [assembly 7](design/server/assembly.md#7-错误投影) |

#### 4.4.2 业务能力

下列能力都通过服务原语调用，请求与回复类型见[第 5.2 节](#52-服务原语)。除列出的错误外，都可能返回 `permission.denied`、`runtime.timeout`、`runtime.cancelled`、`runtime.overloaded` 与 `internal`。

| 标记 | 能力 | 使用方 | 核心行为 | 是否等待 | 主要错误与降级 |
| --- | --- | --- | --- | --- | --- |
| SC-11 | 工作区状态 | CLI `status`、TUI 状态栏 | 扫描、配置摘要与警告 | 否 | `Full` 可报 `history.lagged`，两种模式均可报 `index.pinyin_unsupported` |
| SC-12 | 文件清单 | TUI 文件树 | 按前缀分页，附带清单版本 | 否 | `path.rejected`、`protocol.limit_exceeded`，版本耗尽时 `internal` |
| SC-13 | 文档读取、元数据与 View | TUI 阅读 | 已发布版本的内容与布局 | 等待路径稳定，元数据只等首次观察 | `document.*`、`path.rejected`、`document.version_mismatch` |
| SC-14 | 大纲、出链与反链 | TUI 面板、导航 | 大纲取自模型，出链与反链取自索引快照 | 大纲等待路径稳定 | `index.unavailable`、`document.not_found` |
| SC-15 | 全文检索与文件名查找 | CLI `search`、`find`，TUI | 均返回分页和索引版本。`query` 附片段与高亮，`find` 只给路径、可选标题与得分 | 否 | `index.unavailable`，拼音只给出警告 |
| SC-16 | 索引状态、更新与重建 | TUI 索引面板，CLI 等待逻辑 | 状态整体发布，更新与重建为 Job | 状态不等待 | `index.busy`、`index.failed`，失败时旧库继续服务 |
| SC-17 | CLI 与 TUI 的错误处理 | CLI、TUI | 按错误码映射退出码与提示 | — | 见[退出码](design/clients/cli.md#33-退出码)与[TUI 降级](design/clients/tui.md#8-错误处理与降级) |

| 标记 | 状态所有权 | 依赖任务 | 契约测试 | 设计 |
| --- | --- | --- | --- | --- |
| SC-11 | server workspace | SV-04，配合 SV-08 的历史警告与 SV-10 的索引状态，SV-11 验证拼音降级 → clients 4、6 | A-17、S-18、W-20 | [workspace 8](design/server/workspace.md#8-已发布清单与状态) |
| SC-12 | server workspace | SV-04、SV-14 → clients 6 | D-20、W-23～W-25、E-09 | [workspace 8](design/server/workspace.md#8-已发布清单与状态)、[tui-interaction 3](design/clients/tui-interaction.md#3-文件树) |
| SC-13 | server document、model | SV-05、SV-06 → clients 6 | D-06～D-13、V-01～V-09、E-08 | [document-model 7](design/server/document-model.md#7-查询)、[view](design/server/view.md) |
| SC-14 | server model、index | SV-06、SV-13 → clients 6 | S-12～S-17、S-19、E-08 | [search-links 5](design/server/search-links.md#5-链接图)、[tui-interaction 6](design/clients/tui-interaction.md#6-跳转与导航栈) |
| SC-15 | server index | SV-11、SV-12 → clients 7、8 | S-01～S-11、E-16、E-17 | [search-links 3](design/server/search-links.md#3-全文检索)、[cli 2.4](design/clients/cli.md#24-mdctrl-search-query) |
| SC-16 | server index | SV-10、SV-15、SV-16 → clients 7、8 | I-06～I-09、I-24、I-29、E-13 | [index 5](design/server/index.md#5-任务与状态)、[tui-interaction 7](design/clients/tui-interaction.md#7-索引更新重建与-job-状态) |
| SC-17 | clients | clients 4、6～9 | E-07、E-11、E-12、E-16 | [cli 4.4](design/clients/cli.md#44-错误与资源处理) |

### 4.5 server 内部跨方向接口

契约：

| 标记 | 能力 | 提供 → 使用 | 输入 → 输出 | 线程边界 | 约束与异常 |
| --- | --- | --- | --- | --- | --- |
| SX-01 | 组合根装配 transport | clients → server | `ServerCore` → `TransportHandle`、`EmbeddedClient` | 启动最后一步，调用线程 | 失败时各自回收自己的资源 |
| SX-02 | 分派与取消 `ServerCore` | server → clients | 请求与 `DispatchContext` → `ReplySink` 回调 | 不阻塞，入队后由分派线程处理 | 返回 `Ok` 后恰好回调一次，队列满返回 `Overloaded` |
| SX-03 | 服务注册与路由核对 | server，描述符来自 protocol | 描述符、路由、Bus 注册 | 启动时在分派线程 | 三方不一致则启动失败 |
| SX-04 | 权限校验 | clients → server | 主体与描述符 `policy` | client 调用线程 | 拒绝时不进入 `dispatch` |
| SX-05 | 事件投递 `EventSink` | clients → server | `ServerEvent` → 会话队列 | 分派线程调用 | 不得阻塞，不得回调 `ServerCore` |
| SX-06 | Job 协作 `JobTicket`、`JobSink` | clients 实现，index 调用 | JobId、取消标记 → 进度与终态 | index 线程回调 | `finish` 恰好一次，可以早于 `Accepted` |
| SX-07 | server 与 media | foundation → server view | `DocModel.media` → `MediaMetrics` | 查询线程 | 不读文件，不访问网络 |
| SX-08 | 关闭协作 `begin_drain`、`stop` | clients → server | 截止时刻 → `Result` | `ServerHandle` 持有并调用 | 不提供释放锁的途径 |

追踪：

| 标记 | 资源所有者 | 依赖任务 | 契约测试 | 设计 |
| --- | --- | --- | --- | --- |
| SX-01 | `ServerHandle` 持有 `TransportHandle` | SV-03、clients 2 | E-14、A-02 | [server 接口 4.2](design/server/interfaces.md#42-clients) |
| SX-02 | 分派线程持有等待表 | SV-01、SV-03、clients 2 | E-14、A-07 | [assembly 5.4](design/server/assembly.md#54-servercore) |
| SX-03 | 分派线程持有 Bus | SV-03 | A-03、A-18 | [assembly 6.4](design/server/assembly.md#64-原语目录与路由) |
| SX-04 | 无 | clients 2 | E-04 | [transport 7.2](design/clients/transport-policy.md#72-授权接口与规则) |
| SX-05 | 会话事件队列归 transport | clients 3，SV-14、SV-15 | E-02、E-15 | [assembly 6.3](design/server/assembly.md#63-eventsink)、[transport 6.2](design/clients/transport-policy.md#62-事件过滤与队列) |
| SX-06 | 会话 Job 表归 transport，任务归 index | clients 2、3，SV-15 | E-03、I-22 | [server 接口 2.2](design/server/interfaces.md#22-transport-与-policy-使用的内部契约) |
| SX-07 | 无 | FD-12、SV-06 | V-11 | [view 6.1](design/server/view.md#61-媒体)、[media 2](design/foundation/media.md#2-mvp1-媒体链路与模块边界) |
| SX-08 | 工作区锁归 `ServerHandle` | SV-03、clients 2 | A-09～A-11、A-15 | [assembly 8](design/server/assembly.md#8-关闭)、[transport 9](design/clients/transport-policy.md#9-生命周期与关闭) |

线程、队列与句柄的完整清单见[线程与通道](design/server/assembly.md#4-线程与通道)。跨方向只需记住三条：Bus 只存在于分派线程；进入 transport 的回调不能阻塞分派线程；数据库写连接由各自的写线程独占。

## 5 协议原语、事件与能力总览

### 5.1 控制原语

共 9 个，提供方为 transport，直接处理，不进入 Bus 与 `ServerCore::dispatch`。协议定义见 [protocol 第 4.3 节](design/foundation/protocol.md#43-控制原语)，client 用法见 [clients 第 2.1 节](design/clients/interfaces.md#21-控制原语)。

| 原语 | 请求 → 回复 | 执行方式 | 消费方 | 主要错误 |
| --- | --- | --- | --- | --- |
| `runtime.hello` | `Hello` → `Welcome` | Unary | CLI、`CliBackend` | `protocol.version_mismatch`、`protocol.unsupported_primitive`、`protocol.unsupported_capability`、`runtime.handshake_timeout`、`protocol.invalid_message`、`permission.denied` |
| `runtime.ping` | 空 → `Pong` | Unary | MVP1 不主动使用 | `runtime.session_closed` |
| `runtime.status` | 空 → `ServerStatus` | Unary | MVP1 不主动使用 | `runtime.session_closed` |
| `runtime.catalog` | 空 → `Catalog` | Unary | MVP1 不主动使用 | `runtime.session_closed` |
| `runtime.subscribe` | `Subscribe` → `Subscribed` | Subscription | TUI | `protocol.invalid_message`、`permission.denied` |
| `runtime.unsubscribe` | `Unsubscribe` → `Unsubscribed` | Unary | TUI | `runtime.subscription_not_found` |
| `runtime.cancel` | `CancelRequest` → `CancelResult` | Unary | TUI、CLI | `runtime.request_not_found` |
| `runtime.job.status` | `JobStatusRequest` → `JobInfo` | Unary | TUI | `runtime.job_not_found` |
| `runtime.job.cancel` | `JobCancelRequest` → `JobInfo` | Unary | TUI | `runtime.job_not_found` |

embedded 在返回 client 前完成工作区预检，`workspace.*` 由启动入口返回。协议为其他 transport 保留握手工作区错误，见 [protocol 4.4](design/foundation/protocol.md#44-运行时错误与会话控制)。

`runtime.status` 返回 server 自身的状态，与业务原语 `workspace.status`、CLI 命令 `mdctrl status` 不同。

### 5.2 服务原语

共 12 个，经 policy 授权后进入 `ServerCore::dispatch`。

| 原语 | 请求 → 回复 | 权限与执行 | 提供模块 | MVP1 消费方 | 协议定义 |
| --- | --- | --- | --- | --- | --- |
| `workspace.status` | 空 → `WorkspaceStatus` | Read / Unary | `workspace` | CLI `status`、TUI | [5.2](design/foundation/protocol.md#52-workspace) |
| `document.list` | `DocumentListRequest` → `DocumentListReply` | Read / Unary | `document` | TUI 文件树 | [5.3](design/foundation/protocol.md#53-document) |
| `document.metadata` | `DocumentMetadataRequest` → `DocumentMetadata` | Read / Unary | `document` | TUI 元数据 | [5.3](design/foundation/protocol.md#53-document) |
| `document.outline` | `DocumentOutlineRequest` → `DocumentOutline` | Read / Unary | `document` | TUI 大纲 | [5.3](design/foundation/protocol.md#53-document) |
| `document.view` | `DocumentViewRequest` → `View` | Read / Unary | `document`、`view` | TUI 阅读 | [5.4](design/foundation/protocol.md#54-view) |
| `document.links` | `DocumentLinksRequest` → `DocumentLinks` | Read / Unary | `document` 注册，读取 `index` 快照 | 可选，正文链接主要取自 `ViewLink` | [5.3](design/foundation/protocol.md#53-document) |
| `document.backlinks` | `DocumentBacklinksRequest` → `DocumentBacklinks` | Read / Unary | `document` 注册，读取 `index` 快照 | TUI 反链 | [5.3](design/foundation/protocol.md#53-document) |
| `search.query` | `SearchQueryRequest` → `SearchQueryReply` | Read / Unary | `index` | CLI `search`、TUI | [5.5](design/foundation/protocol.md#55-search) |
| `search.find` | `SearchFindRequest` → `SearchFindReply` | Read / Unary | `index` | CLI `find`、TUI | [5.5](design/foundation/protocol.md#55-search) |
| `index.status` | `IndexStatusRequest`（空）→ `IndexStatus` | Read / Unary | `index` | CLI、TUI | [5.6](design/foundation/protocol.md#56-index) |
| `index.update` | `IndexUpdateRequest` → `Accepted`，结果 `IndexJobResult` | Write / Job | `index` | TUI 索引面板 | [5.6](design/foundation/protocol.md#56-index) |
| `index.rebuild` | `IndexRebuildRequest`（空）→ `Accepted`，结果 `IndexJobResult` | Write / Job | `index` | TUI 索引面板 | [5.6](design/foundation/protocol.md#56-index) |

各原语读取的数据与主要错误见 [server 第 3.1 节](design/server/interfaces.md#31-查询与命令)和 [clients 第 2.2 节](design/clients/interfaces.md#22-服务原语)。四个 `document.*` 路径与分页请求类型（`metadata`、`outline`、`links`、`backlinks`）见 [TBC-01](#82-接口与依赖决策)。

`IndexJobResult` 只表示任务的统计结果。`index.update` 在没有索引库时执行首次构建，因此两个 Job 原语都不返回 `index.unavailable`。

### 5.3 启动方式与目录

| 启动方式 | 使用命令 | 控制原语 | 服务原语 | 状态 |
| --- | --- | --- | --- | --- |
| `Full` | `open`、`search`、`find` | 9 | 12 | 目录共 21 个 |
| `Inspect` | `status` | 9 | 2：`workspace.status`、`index.status` | 目录共 11 个，见 [TBC-07](#82-接口与依赖决策)、[TBC-08](#82-接口与依赖决策) |

`Welcome.primitives` 与 `runtime.catalog` 的 ID 集合相同，不随 `Hello` 的声明裁剪。`init` 不建立会话，不使用目录。

### 5.4 执行、授权与能力协商

| 主题 | MVP1 的行为 |
| --- | --- |
| Unary | 一个请求对应一个回复 |
| Job | 先回复 `Accepted`，结果经 `Job(job_id)` 事件与 `runtime.job.status` 取得 |
| Subscription | 只有 `runtime.subscribe` 使用，事件持续投递到取消订阅或会话关闭 |
| 授权 | 描述符的 principals 只有 User。12 个服务原语对 User 全部允许，对其他主体全部返回 `permission.denied` |
| 能力 | 描述符的能力要求为空，client 与 server 两侧能力集都为空 |
| 原语协商 | required 缺失时握手失败，optional 缺失时 client 降级 |
| 限额 | `RuntimeLimits` 由 `Welcome` 公布，client 不硬编码 |

设计见[握手](design/foundation/protocol.md#42-握手能力与运行时限制)、[授权结果](design/clients/transport-policy.md#73-mvp1-授权结果)与[目录、授权与处理器的一致性](design/server/interfaces.md#34-目录授权与处理器的一致性)。

### 5.5 事件

| topic | scope | 产生方 | MVP1 使用方 | 队列处理 |
| --- | --- | --- | --- | --- |
| `document.changed` | `Document(path)` | server | TUI 当前文档 | 可合并 |
| `workspace.scan_updated` | `Workspace` | server | TUI 文件树 | 可合并 |
| `workspace.config_changed` | `Workspace` | server | TUI 状态栏 | 逐条保留 |
| `index.updated` | `Workspace` | server | TUI 检索、反链、索引面板 | 可合并 |
| `index.failed` | `Workspace` | server | TUI 索引面板 | 逐条保留 |
| `history.changed` | `Workspace` | server | clients 不订阅 | 逐条保留 |
| `runtime.job.queued`、`progress`、`cancelling`、`completed`、`failed`、`cancelled` | `Job(job_id)` | transport | TUI 手动任务 | 进度合并规则见 [transport 6.2](design/clients/transport-policy.md#62-事件过滤与队列) |
| `runtime.resync_required` | `Session` | transport | TUI | 溢出后优先投递，至多一条 |
| `runtime.session_closing` | `Session` | transport | TUI、CLI | 溢出时也不丢失 |

订阅按 scope 与可选 topic 过滤。进入 TUI 时必须订阅 `Session`，以接收重新同步与关闭通知。发布条件见 [server 第 3.2 节](design/server/interfaces.md#32-事件)，client 的处理见[事件处理表](design/clients/tui.md#62-事件处理表)。

### 5.6 错误与警告

| 类别 | 错误码 | 产生方 |
| --- | --- | --- |
| 协议 | `protocol.invalid_message`、`protocol.version_mismatch`、`protocol.unsupported_primitive`、`protocol.unsupported_capability`、`protocol.limit_exceeded` | transport、server `Route` |
| 运行时 | `runtime.handshake_required`、`runtime.handshake_timeout`、`runtime.session_closed`、`runtime.cancelled`、`runtime.timeout`、`runtime.overloaded`、`runtime.request_id_conflict`、`runtime.request_in_progress`、`runtime.request_not_found`、`runtime.job_not_found`、`runtime.subscription_not_found` | transport、server 分派 |
| 权限与路径 | `permission.denied`、`path.rejected` | policy、server |
| 工作区 | `workspace.not_found`、`workspace.not_initialized`、`workspace.locked`、`workspace.not_writable`、`workspace.config_invalid`、`workspace.config_forbidden`、`workspace.schema_unsupported`、`workspace.schema_migration_failed`、`workspace.state_invalid` | server，只在启动与初始化时出现 |
| 文档 | `document.not_found`、`document.unreadable`、`document.state_unknown`、`document.version_mismatch` | server |
| 索引 | `index.unavailable`、`index.busy`、`index.failed` | server |
| 内部 | `internal` | server、transport |

`Warning` 只有 `history.lagged` 与 `index.pinyin_unsupported`，与成功或失败相互独立，不改变退出码。`workspace.schema_migration_failed` 保留在协议中，MVP1 的 schema 从 1 开始，没有迁移流程，因此不会产生。错误的完整定义见 [protocol 第 4.4 节](design/foundation/protocol.md#44-运行时错误与会话控制)与各域小节。

### 5.7 不支持或仅保留的能力

| 能力 | MVP1 的处理 |
| --- | --- |
| `workspace.config.get`、`workspace.config.set`，写入、历史查询、`media.read`、agent 与 plugin 域原语 | 不进入目录，调用返回 `protocol.unsupported_primitive` |
| `Index`、`Health`、`Agent`、`Plugin` scope | 类型保留，不产生事件 |
| `View.media`、`ViewLine.media_id`、`LineKind::Media` | 形状保留，值固定为空，不生成媒体行 |
| `media.*` 事件 | 不产生 |
| 退出码 5、CLI `index` 命令、`--json-stream` | 退出码 5 保留给 MVP2 的 `check`，后两者在 MVP1 不提供 |
| 拼音检索 | 只给出警告，按原文匹配 |
| daemon、IPC | 后续阶段 |

## 6 关键跨模块执行流程

本节只画跨方向的消息，模块内部步骤见所列设计。流程对应的验收步骤见 [testing.md 第 7 节](testing.md#7-端到端验收流程)。

### 6.1 CLI 初始化与打开

```mermaid
sequenceDiagram
  participant U as 用户
  participant C as CLI
  participant S as server
  participant T as TUI
  U->>C: mdctrl init
  C->>S: init_workspace(InitOptions)
  S-->>C: InitReport（锁已释放）
  C-->>U: 创建与跳过的项目，退出码 0
  U->>C: mdctrl open docs/README.md
  C->>S: start_embedded(Full)
  S-->>C: ServerHandle、EmbeddedClient
  C->>S: runtime.hello
  S-->>C: Welcome
  C->>T: 以 CliBackend 启动 TUI
```

| 要点 | 说明 |
| --- | --- |
| 状态变化 | `init` 只创建缺少的内容，重复执行不改变已有配置与标识 |
| `open` 的参数 | 缺少路径或与 `--json` 同用时退出码为 2，不启动 server |
| 异常 | 工作区被占用返回 `workspace.locked`，不等待，退出码 3 |
| 设计 | [workspace 3](design/server/workspace.md#3-初始化)、[cli 2.3](design/clients/cli.md#23-open) |

### 6.2 server 启动、握手与会话

以下为 `Full` 的正常启动。`Inspect` 只枚举一次、只读索引元数据，跳过历史、监听、解析与索引任务，见[只读检查模式](design/server/assembly.md#33-只读检查模式)。

```mermaid
sequenceDiagram
  participant C as CLI
  participant A as assembly
  participant D as 分派线程
  participant T as transport
  C->>A: start_embedded(ServerOptions)
  A->>A: 发现根、取锁、预检与加载配置
  A->>A: 打开历史库与索引库
  A->>D: 启动分派线程
  D->>D: 注册服务并核对目录
  D->>D: 启动工作线程、监听与初扫
  D-->>A: Ready
  A->>T: transport::start(ServerCore)
  T-->>C: EmbeddedClient（Handshaking）
  C->>T: runtime.hello
  T-->>C: Welcome（会话 Active）
  opt open 进入 TUI
    C->>T: runtime.subscribe(Session)
    T-->>C: Subscribed
    C->>T: runtime.subscribe(Workspace, 所需 topics)
    T-->>C: Subscribed
  end
```

| 要点 | 说明 |
| --- | --- |
| 返回时机 | `start_embedded` 不等待初扫与索引完成，首次建库任务在返回前登记 |
| 历史库异常 | 暂时不可写时以 `lagged` 继续启动，损坏时按规则隔离重建。标识不符、版本过新或存在多个待安装库时返回 `workspace.state_invalid` 并回收资源 |
| 索引库不可用 | 状态为 `missing` 或 `error`，随后自动重建 |
| 监听失败 | 改用轮询，不影响启动 |
| 握手失败 | 会话关闭，CLI 仍需执行 `shutdown` |
| 设计 | [assembly 3](design/server/assembly.md#3-启动)、[transport 4.2](design/clients/transport-policy.md#42-runtimehello-流程) |

### 6.3 扫描、观察与发布

```mermaid
sequenceDiagram
  participant W as workspace
  participant D as 分派线程
  participant P as 解析线程
  participant H as 历史线程
  participant X as index 与订阅者
  W->>D: 路径与读取结果（带读取代次）
  D->>D: ① 核对代次，更新目标
  D->>P: 解析（render）
  P-->>D: DocModel 与元数据
  D->>D: ② 复核目标，分配修订号，形成观察
  D->>H: observe
  H-->>D: synced 或 lagged
  D->>D: ③ 更新清单，唤醒等待的请求
  D->>X: 索引变化、document.changed
  D->>X: 窗口结束时 workspace.scan_updated
```

| 要点 | 说明 |
| --- | --- |
| 发布顺序 | 历史结果先于发布。1 s 内没有结果时先以 `lagged` 发布 |
| 事件例外 | 首次发布时与历史一致或历史处于 `lagged`，以及内容未变时进入或离开 `Unknown`，均不发送 `document.changed`。首次索引以扫描完成后的清单对账为准 |
| 异常 | 读取与解析失败形成状态观察或失败原因，不影响其他文档 |
| 设计 | [document-model 4](design/server/document-model.md#4-发布时序)、[workspace 5](design/server/workspace.md#5-扫描) |

### 6.4 打开文档、布局与栅格化

```mermaid
sequenceDiagram
  participant T as TUI
  participant B as CliBackend / transport
  participant S as document / view
  participant R as render
  T->>B: document.view(path, viewport) + RequestMeta.generation
  B->>S: dispatch
  S->>S: 等待路径稳定，取已发布版本
  S->>R: layout(DocModel, 宽度, MediaMetrics)
  R-->>S: DocLayout
  S->>R: render_view(ViewInput)
  R-->>S: RenderView
  S-->>B: View（media 为空）
  B-->>T: Reply(View)
  T->>T: 代次与版本仍有效时按 display_width 栅格化
```

| 要点 | 说明 |
| --- | --- |
| 索引 | 阅读不依赖索引，没有索引时仍可打开文档 |
| `exact` 请求 | 请求指纹与当前已发布指纹不同时返回 `document.version_mismatch`，client 重新取大纲或以 `latest` 打开 |
| 过大的结果 | 返回 `protocol.limit_exceeded`，client 缩小高度重试 |
| 宽度变化 | client 丢弃旧宽度的结果，重新请求 |
| 设计 | [view 2](design/server/view.md#2-调用流程)、[tui-rendering 4](design/clients/tui-rendering.md#4-cell-grid-与栅格化) |

### 6.5 中文检索、展示与命中跳转

```mermaid
sequenceDiagram
  participant T as TUI
  participant I as index
  participant V as document / view
  T->>I: search.query（去抖后）
  I-->>T: SearchQueryReply（片段、highlights、index_version）
  T->>T: 替换控制字符后显示片段
  alt highlights 为空
    T->>V: document.view(latest, start_line = 0)，省略定位参数
    V-->>T: View
    T->>T: 从头阅读，跳过正文高亮
  else highlights 非空
    T->>V: document.view(latest, source_span = highlights[0])
    V-->>T: View
    T->>T: 用片段原文逐区间核对
    alt 全部区间完整核对
      T->>T: 显示高亮
    else 不一致或无法确认
      T->>T: 保留视口，不高亮并提示
    end
  end
```

| 要点 | 说明 |
| --- | --- |
| 索引不可用 | 返回 `index.unavailable`，client 不得显示为“没有结果” |
| CLI | 没有跳转步骤，等待与核对规则见[第 7.5 节](#75-请求时限与任务) |
| 元数据命中 | 视口从第 0 行开始且全部命中在首个有源码坐标的片段之前，或已确认全文无布局行时，核对同路径、同版本的 `frontmatter`。非空才提示可能命中元数据，宽屏切换页签，窄屏提示按 `m`。不高亮正文 |
| 设计 | [search-links 3](design/server/search-links.md#3-全文检索)、[跳转后的核对](design/clients/tui-interaction.md#62-跳转后的核对) |

### 6.6 外部变化、历史、索引与刷新

```mermaid
sequenceDiagram
  participant F as 文件系统
  participant W as workspace
  participant D as 分派线程
  participant H as history
  participant I as index
  participant T as TUI
  F->>W: 监听事件或轮询发现变化
  W->>D: 重新读取的结果
  D->>H: observe
  H-->>D: synced 或 lagged
  D-->>T: document.changed（只投递给订阅该路径的会话）
  opt 可见路径集合或扫描覆盖变化
    D-->>T: workspace.scan_updated（最多合并 250 ms）
  end
  D->>I: 变化的路径与截点
  I->>I: 合并后提交批次，发布状态
  I-->>T: index.updated
  T->>D: 重新请求 View、元数据，必要时重读清单
  T->>I: 刷新反链与检索来源
```

| 要点 | 说明 |
| --- | --- |
| 只改正文 | 不发布 `workspace.scan_updated`，文件树不重新请求清单 |
| 历史拒写 | 文档照常发布，状态为 `lagged`，恢复后补记，不重复发布 `document.changed` |
| 索引失败 | 发布 `index.failed`，旧库继续服务 |
| 监听失败 | 轮询间隔取 10 s 与上次枚举耗时 20 倍中的较大值，并每 60 s 尝试重建监听 |
| 设计 | [workspace 6](design/server/workspace.md#6-监听对账与轮询)、[history 5](design/server/history.md#5-滞后与补记)、[index 4](design/server/index.md#4-增量更新) |

### 6.7 手动索引 Job

```mermaid
sequenceDiagram
  participant T as TUI
  participant R as transport
  participant I as index
  T->>R: index.update 或 index.rebuild（带幂等键）
  R->>R: 取得 JobId，登记暂存记录
  R->>I: dispatch（带 JobTicket）
  alt 已有任务
    I-->>R: index.busy
    R-->>T: index.busy，删除暂存记录
  else 接受
    I-->>R: Accepted
    R-->>T: Accepted(job_id)
    T->>R: subscribe Job(job_id)
    R-->>T: Subscribed
    T->>R: runtime.job.status
    I->>R: JobSink running、progress
    R-->>T: runtime.job.progress
    opt 用户取消
      T->>R: runtime.job.cancel
      R->>I: 设置 CancelToken
    end
    I->>R: finish（恰好一次）
    R-->>T: 终态事件
  end
```

| 要点 | 说明 |
| --- | --- |
| 快速完成 | `finish` 可以早于 `Accepted`，transport 先记录，`Accepted` 之后再发布 |
| 订阅竞态 | client 收到 `Subscribed` 后再查一次 `runtime.job.status`，终态不倒退 |
| 取消 | 重建到达切换安全点后不可取消，终态以 `finish` 为准 |
| 会话关闭 | 该会话的手动 Job 收到取消请求，已过切换安全点的重建按实际终态处理，自动任务继续 |
| 设计 | [transport 5.3](design/clients/transport-policy.md#53-job-表)、[index 6](design/server/index.md#6-重建与切换) |

### 6.8 事件溢出与重新同步

```mermaid
sequenceDiagram
  participant S as server
  participant Q as 会话事件队列
  participant T as TUI
  S->>Q: 事件持续到达，client 未读取
  Q->>Q: 先合并，仍放不下则清空
  Q->>Q: 登记唯一的 resync 标记与受影响的 scopes
  S->>Q: 之后的事件正常入队
  T->>Q: poll
  Q-->>T: runtime.resync_required(scopes)
  T->>S: 按 scopes 重新查询快照与 Job 状态
  S-->>T: 当前状态
  Q-->>T: 溢出之后的事件
```

| 要点 | 说明 |
| --- | --- |
| 触发溢出的事件 | 不入队，它的 scope 也计入标记 |
| 订阅 | 保持有效，旧事件不重放 |
| Job 终态丢失 | 用 `runtime.job.status` 找回 |
| 异常 | 标记也无法投递时 server 关闭会话 |
| 设计 | [transport 6.2](design/clients/transport-policy.md#62-事件过滤与队列) |

### 6.9 关闭与锁释放

```mermaid
sequenceDiagram
  participant T as TUI
  participant C as CLI
  participant H as ServerHandle
  participant R as transport
  participant D as 分派与工作线程
  T->>T: 恢复终端
  T-->>C: TuiOutcome
  C->>R: 关闭 client（只结束会话）
  R->>D: close_session，取消该会话的请求与 Job
  C->>H: shutdown
  H->>R: begin_drain
  H->>D: Shutdown
  D-->>H: 各线程在安全点退出
  H->>R: stop(deadline)
  H->>H: 清理 server.json 与日志，最后释放锁
  H-->>C: Ok 或 internal
  C->>C: 输出结果与退出码
```

| 要点 | 说明 |
| --- | --- |
| 关闭 client | 不停止 server，不释放锁 |
| 线程超时 | 返回 `internal`，锁保留到进程退出 |
| 清理失败 | 返回 `internal`，但线程已全部退出，锁已释放 |
| 提前返回或 panic | `ServerHandle::drop` 执行同一流程 |
| 设计 | [assembly 8](design/server/assembly.md#8-关闭)、[cli 4.3](design/clients/cli.md#43-执行流程) |

## 7 跨模块必须保持一致的规则

每条规则列出各方向的责任、来源与用例。数值以来源为准，修改时先改来源。

### 7.1 版本、指纹与缓存

| 规则 | foundation | server | clients | 来源与用例 |
| --- | --- | --- | --- | --- |
| 内容指纹按原始字节计算，包含 BOM 与换行差异。`exact` 只比较指纹，修订号不同也可匹配 | 定义类型与比较 | 计算 | 不计算 | [protocol 3.2](design/foundation/protocol.md#32-版本与指纹)，D-05、W-14 |
| `DocumentRevision` 是同一路径在 server 内的递增修订号，用于判断先后 | 定义类型 | 形成观察时分配 | 只在同一会话内比较，合并摘要时丢弃较旧的 | [document-model 2](design/server/document-model.md#2-版本与状态)，D-01～D-04 |
| `DocumentVersion` 由指纹与修订号组成，标明 View、大纲与元数据属于哪个版本 | 定义类型 | 绑定到每个回复 | 用它判断结果是否过期 | D-08、D-13 |
| `DocModelKey` 由指纹、parser 版本与解析选项版本组成，`DocLayoutKey` 另含宽度，两者都不含路径与修订号（P8） | 提供类型 | 持有缓存，路径与版本随请求投影 | 不感知 | [render 8](design/foundation/render.md#8-缓存键并发与错误)，D-22 |

### 7.2 观察、发布与历史

| 规则 | server | clients | 来源与用例 |
| --- | --- | --- | --- |
| 观察形成后不撤销，等待历史结果后再发布，最长等待 1 s | 按顺序执行三个步骤 | 只看到完整的旧版本或新版本 | [document-model 4](design/server/document-model.md#4-发布时序)，D-07 |
| 历史拒写不影响阅读，留在队列中的输入按原顺序和原时间幂等补记 | 有界队列与幂等键 | 显示 `history.lagged`，不当作错误 | [history 5](design/server/history.md#5-滞后与补记)，H-06、H-07、H-16 |
| 启动时历史库不可用、运行中换库或补记队列溢出后，都要与已知路径对账 | 空队列也按 1、2、5、10、30 s 退避重开，`ReconcileDone` 前保持 `lagged` | 警告消失后清除提示 | [history 5.1](design/server/history.md#51-恢复后的对账)，H-18、H-19、H-20 |
| 补记队列最多 4096 条。溢出或进程退出后只保证对账追上当前状态 | 溢出时按路径合并，待核验输入不合并。重启后通过磁盘与历史库对账，以重新观察的时间记账，不补造丢失的中间版本 | 不推断所有中间版本均已保留 | [恢复限制](design/server/history.md#6-重启与覆盖限制)，H-08、H-09、H-14 |
| 进程关闭期间的删除，只有在所在区域枚举成功并完成缺失确认后才写入 | 执行缺失确认 | 无 | H-18、D-19 |

foundation 只提供 `History` 的纯转换与重放（P3），不参与落盘与重试。

### 7.3 索引版本、任务与重建

| 规则 | server | clients | 来源与用例 |
| --- | --- | --- | --- |
| `state`、`index_version` 与 `coverage` 整体发布。检索版本等于状态版本且状态为 `ready`，结果才是最新 | 提交后依次发布 `PathTable`、状态、事件 | CLI 按版本与状态共同判断 | [index 5.1](design/server/index.md#51-状态)，I-24、I-29、E-17 |
| `stale` 表示有旧结果可用，不等于失败。有旧库时任务失败不进入 `error` | 只记录 `last_error` | 分别提示“可能不是最新”与“不可用” | I-09、I-14 |
| 重建先冻结快照并记下截点。追平时取截点最新的完整快照，再用截点之后的变化覆盖，最后统一判定 | 合并完成前不移除任何变化 | 重建期间继续使用旧库 | [index 6.1](design/server/index.md#61-构建候选库)，I-23、I-26、I-27、I-30 |
| 切换失败或取消时回到原库，版本不变 | 切换记录与备份恢复 | 显示失败，保留现有结果 | [index 6.2](design/server/index.md#62-切换)，I-08～I-10、I-13 |
| 自动任务与手动 Job 共用 JobId 来源，但只有本会话中被服务端接受的手动任务进入会话 Job 表（P9） | 自动任务只经 `index.status` 报告 | 只对本会话已接受且可取消的任务显示取消入口 | [index 5.2](design/server/index.md#52-任务的来源与互斥)，I-22、E-13 |
| 任意时刻最多一个索引任务，手动请求遇到任何任务都返回 `index.busy` | 携带当前任务的 `kind` 与 `job_id` | 可以重试，不据此判断归属 | I-06、I-07 |

### 7.4 坐标、片段与显示

| 规则 | foundation | server | clients | 来源与用例 |
| --- | --- | --- | --- | --- |
| `SourceSpan` 的行与列都从 1 起，列以 Unicode 标量计，区间左闭右开，用 `[行:列, 行:列)` 表示 | 定义并提供换算 | 所有接口使用同一坐标 | 不用字节或显示列代替 | [view 3](design/server/view.md#3-坐标)，K-01、V-15 |
| `Span` 分为逐字片段、单元片段和无源码的生成片段 | 转换单元单独切分，生成片段的 `source_span` 为 `None` | 按原片段逐个投影 | 逐字片段可按标量取子区间，单元片段整体映射，生成片段不参与源码核对 | [render 6.3](design/foundation/render.md#63-媒体降级样式与源码索引)，K-04、V-15 |
| 换算到终端列时，标量区间先扩展到完整字素簇，再累加宽度。对整个字素簇求宽 | 提供宽度规则 | `display_width` 为准 | 使用相同规则，不拆分字素簇 | [tui-rendering 4.3](design/clients/tui-rendering.md#43-源码区间到单元格的映射)，K-05、E-05 |
| 检索命中须在同一文档版本下，所有区间都被已验证区间完整覆盖才高亮 | 片段为源码原样切片 | 给出 `highlights` 与片段 | 不一致优先于无法确认，跨页时累积，版本变化则清空 | [tui-interaction 6.2](design/clients/tui-interaction.md#62-跳转后的核对)，S-19、E-09 |
| 实体与转义按显示文字核对，不按源码长度推断。无法解码的写法视为无法确认 | 整体对应的片段给出完整区间 | 高亮区间覆盖源码写法 | 只解码规则列出的写法，Tab 对应一个或多个空格 | S-06、S-19 |
| `Span.text` 不含终端控制字符，其他文本字段保留原文 | layout 替换，提供替换表 | 不改写字段 | 显示前替换，JSON 输出不替换 | [render 6.1](design/foundation/render.md#61-宽度字素簇与断行)，K-06、S-21 |

同一行内，源码列数等于片段标量数时可以按标量偏移定位。只占一个标量的转换单元也有唯一位置，例如展开为一个空格的 Tab 或替换后的控制字符，此时显示文字可能不同。检索片段取自同一索引快照中已去除开头 BOM、将 CRLF 归一为 LF 的源码。用 `SearchSnippet.source_span` 换算偏移，用 `highlights[0]` 定位，见 [TBC-04～TBC-06](#82-接口与依赖决策)。

### 7.5 请求、时限与任务

| 时限 | 数值 | 到期结果 | 负责方向 |
| --- | --- | --- | --- |
| 服务端请求超时 | 默认 30 s，上限 300 s | `Ok(reply)`，错误码 `runtime.timeout` | server |
| client 本地等待 | 由调用方给出 | `Err(ClientError::Timeout)` | clients |
| CLI 检索总时限 | 30 s，包含启动、握手、查询与等待 | 首次成功前退出码 4 | clients |
| CLI 结果核对 | 首次成功后最多 2 s，受总时限约束，重查最多 5 次 | 输出最后一次成功的结果，stderr 提示，退出码 0 | clients |
| 关闭 | 30 s，单独计算 | `internal`，锁按[第 7.7 节](#77-关闭与锁)处理 | server |

| 规则 | server | clients | 来源与用例 |
| --- | --- | --- | --- |
| 收到合法回复一律返回 `Ok(reply)`，包括业务错误与服务端超时（P2） | 保留错误与警告 | CLI 在尚无成功结果时将本地超时映射为 `runtime.timeout`，附 `details.origin="client_wait"`，退出码 4 | [server 接口 4.2](design/server/interfaces.md#42-clients)，E-12 |
| 已有成功结果后，核对阶段的超时与失败不改变退出码。外部中断与关闭失败仍然生效 | 无 | 按[结果表](design/clients/cli.md#24-mdctrl-search-query)处理 | E-16、E-17 |
| 请求槽从提交占用到回复被取走。放弃等待的请求在回复到达时释放，不再交付 | 每个已分派请求恰好回复一次 | 先取走回复再退避重试 | [transport 5.2](design/clients/transport-policy.md#52-请求表与关联)，A-07 |
| `runtime.cancel` 只对尚未产生回复的请求有效，原请求的回复决定最终结果 | 尽力取消 | 以原 `RequestId` 的回复为准 | [protocol 4.3](design/foundation/protocol.md#43-控制原语)，A-07 |
| 服务端回复 `runtime.timeout` 或 `index.busy` | 本次请求未启动任务 | 不自动重提，用户再次操作时生成新键 | A-07、I-06 |
| 本地等待到期，未取得回复 | 任务可能已经启动，transport 仍按 `Accepted` 登记 | 原操作以同一原语和同一幂等键重试一次。若返回 `runtime.request_in_progress`，每隔 1 s 用原键再试，最多 5 次 | [TUI 索引操作](design/clients/tui-interaction.md#72-操作流程)，I-07 |
| 已有 `Accepted` | 同一会话内尚未淘汰的成功记录返回原 `job_id` | 订阅后查状态，禁止把同一操作换键重发 | [幂等键](design/clients/transport-policy.md#幂等键)，E-03 |

上述本地重试由 TUI 的请求计时器驱动。TUI 使用非阻塞的 `request` 与 `poll`，CLI 单次查询才使用 `request_wait`。即使 CLI 将本地等待到期映射为 `runtime.timeout`，带 `details.origin="client_wait"` 的错误也不能作为未启动任务的依据。

### 7.6 清单、事件与重新同步

| 规则 | foundation | server | clients | 来源与用例 |
| --- | --- | --- | --- | --- |
| `scan_updated_at` 标识一份清单，与 `workspace.scan_updated.updated_at` 同属一个严格递增的序列。只在同一次运行内比较，不表示发生时间 | 定义字段语义与比较方法 | 同一毫秒或时钟回拨时加 1 ms | 相等才拼接分页，不等则从第一页重读，最多 3 次 | [workspace 8](design/server/workspace.md#8-已发布清单与状态)，W-24 |
| 首次达到上限时仍可分页。下一次需要替换清单却无法分配更大值时，`document.list` 返回 `internal`，其他查询照常 | 上限值有效 | 保留原快照并停止提供列表 | 放弃未完成的分页，不拼接残页 | W-25 |
| 可见路径集合、扫描状态或失败区域变化时发布 `workspace.scan_updated`，从首次变化起最多合并 250 ms（P7） | 沿用现有载荷 | 先替换清单，再发送事件 | 事件值大于已显示的值才重新加载 | W-23 |
| 只有正文或标题变化时，清单取得新版本但不发布 `workspace.scan_updated` | 无 | 按上述规则 | 用元数据就地更新当前文档的节点，不请求清单 | E-09 |
| 新元数据与旧分页可能乱序到达 | 无 | 摘要携带版本 | 按修订号合并，旧页不回退标题，旧回复不恢复已删除的节点 | [tui-interaction 3.2](design/clients/tui-interaction.md#32-加载与刷新)，E-09 |
| 先订阅，再读取快照 | 无 | 事件在状态发布之后发送 | 按此顺序执行，避免漏掉中间变化 | [tui 6.1](design/clients/tui.md#61-订阅策略) |
| 溢出时清空队列并给出唯一的重新同步标记，订阅保持 | 定义载荷 | 发布不阻塞 | transport 负责队列，TUI 按 `scopes` 重查 | E-15 |

### 7.7 关闭与锁

| 规则 | server | clients | 来源与用例 |
| --- | --- | --- | --- |
| 锁能否释放只取决于可能写入工作区的线程是否已全部退出 | 清理失败仍释放锁，线程超时则保留到进程退出 | 不根据错误推断锁的状态，不在同一进程内重新启动 | [assembly 8.2](design/server/assembly.md#82-超时与异常)，A-10 |
| 关闭 client 只结束会话 | 自动任务继续 | 之后必须调用 `shutdown` | A-15 |
| 退出顺序为恢复终端、关闭 client、`shutdown`、输出退出码 | `Drop` 兜底且不重复执行 | 按顺序执行，成功信封在关闭成功之后输出 | [cli 4.3](design/clients/cli.md#43-执行流程)，A-11、E-11 |

### 7.8 媒体

| 规则 | foundation | server | clients | 来源与用例 |
| --- | --- | --- | --- | --- |
| 公式与 Mermaid 显示源码，图片显示 alt 与目标 | layout 降级为文本行 | 构造不可显示的指标 | 按普通行显示 | [media 3](design/foundation/media.md#3-媒体节点mediametrics-与降级规则)，V-11 |
| `View.media` 为空数组，`media_id` 为空 | 定义形状 | 固定投影 | 不请求媒体，不依赖媒体事件 | [media 4](design/foundation/media.md#4-view-与协议投影约定)，V-11 |

## 8 阶段决策与技术验证

### 8.1 已确认的跨模块决策

P1～P9 已由三方在 [#23](https://github.com/Field-888/mdctrl/issues/23) 确认，汇总见 [2026-12-23 的结论评论](https://github.com/Field-888/mdctrl/issues/23#issuecomment-7986334972)。各项均已实现，并随 [MVP1 阶段验收](testing.md#125-阶段验收结论)通过。

| 编号 | 结论 | 提供方 → 使用方 | 影响任务 | 验证 |
| --- | --- | --- | --- | --- |
| P1 | 依赖分批引入。`libsimple` 先在 Ubuntu 24.04 LTS 的独立工程验证，通过且获人工批准后才接入。失败时评估 `trigram` 与短查询扫描。MVP1 只在 Ubuntu 24.04 LTS 验收 | server → 全部 | SV-09、SV-10，clients 1 | SV-09 报告 |
| P2 | `request_wait` 返回 `Result<Reply<P::Reply>, ClientError>`，合法回复一律为 `Ok` | clients → CLI，server 配合 | clients 2、4、8 | E-12 |
| P3 | `History::new()` 等价于 `Default`，server 用 `observe` 重放恢复历史 | foundation → server | FD-06、SV-07 | H-03、H-15 |
| P4 | 命令与查询保留服务前缀，不同服务可以订阅同一 topic，同一服务重复订阅返回 `DuplicateEvent` | foundation → server | FD-07、SV-03 | A-04、A-05 |
| P5 | 显式启用拼音时，`search.query`、`search.find` 与 `workspace.status` 携带 `index.pinyin_unsupported`，仍按原文匹配 | foundation、server → clients | FD-03、SV-11、SV-12，clients 4、7、8 | S-18、E-12 |
| P6 | `Timestamp::from_unix_millis` 与 `unix_millis` 由 protocol 提供，wire 格式不变 | foundation → server | FD-01、SV-01、SV-07、SV-10 | A-16 |
| P7 | 可见路径集合变化即触发 `workspace.scan_updated`，从首次变化起最多合并 250 ms | server → clients | SV-14，clients 3、6 | W-23 |
| P8 | `DocModelKey` 由内容指纹、parser 版本与解析选项版本组成，`DocLayoutKey` 另含宽度 | foundation → server | FD-09、SV-05、SV-06 | D-22 |
| P9 | 所有任务共用 JobId 分配器，只有本会话中被服务端接受的手动任务进入会话 Job 表 | server、clients 共同 | SV-03、SV-15，clients 2、7 | I-22、E-13 |

其他已确认的结论：

| 结论 | 来源 | 影响 |
| --- | --- | --- |
| clients 的依赖按方案一引入 | [#17](https://github.com/Field-888/mdctrl/issues/17) | clients 1 |
| `init_workspace`、`start_embedded`、`ServerHandle` 与 `EmbeddedClient` 的入口形式 | [#18](https://github.com/Field-888/mdctrl/issues/18) | SV-02、SV-03，clients 2、4 |
| 协议枚举的 wire 值使用 `snake_case` | [#19](https://github.com/Field-888/mdctrl/issues/19) | FD-01～FD-03 |

### 8.2 接口与依赖决策

TBC-01～14 已于 2026-12-23 获人工批准，复审结论为**已确认**。保留原编号便于追踪，01～07 对应 [foundation 的七项补充](design/foundation/README.md#61-待确认的接口补充)。本次批准独立于 #23。提供方与使用方仍按[协作约定](README.md#5-开发与协作流程)在 Issue 或 PR 中记录双方结论，并维护各自的设计。

| 编号 | 已确认的方案 | 提供方 → 使用方 | 设计依据 |
| --- | --- | --- | --- |
| TBC-01 | 新增 `DocumentMetadataRequest`、`DocumentOutlineRequest`、`DocumentLinksRequest`、`DocumentBacklinksRequest` | foundation → server、clients | [protocol 5.3](design/foundation/protocol.md#53-document) |
| TBC-02 | 三个前缀字段使用 `Option<String>`，新增 `validate_path_prefix` | foundation → server、clients | [protocol 5.3](design/foundation/protocol.md#53-document) |
| TBC-03 | `scan_updated_at` 与 `updated_at` 属于同一严格递增序列，只在同一次运行内比较。耗尽后 `document.list` 返回 `internal` | foundation 定义，server 实现 → clients | [protocol 5.3](design/foundation/protocol.md#53-document)、[workspace 8](design/server/workspace.md#8-已发布清单与状态) |
| TBC-04 | `SearchSnippet.text` 取去除开头 BOM、CRLF 转 LF 后的源码切片，保留行内标记与实体 | foundation 定义，server 生成 → clients | [protocol 5.5](design/foundation/protocol.md#55-search) |
| TBC-05 | `Span.text` 由 layout 替换控制字符，其余文本字段保留原文，由 client 显示时替换。`U+FFFD` 的替换范围包含 C1 与双向控制符 | foundation → server、clients | [protocol 7.1](design/foundation/protocol.md#71-序列化与-wire-约定)、[render 6.1](design/foundation/render.md#61-宽度字素簇与断行) |
| TBC-06 | 布局片段的切分规则，`Span` 数量可能增加，字段不变 | foundation → server、clients | [render 6.3](design/foundation/render.md#63-媒体降级样式与源码索引) |
| TBC-07 | 只读检查的目录为 9 个控制原语加 2 个服务原语，`Welcome.primitives` 与 `Catalog` 的 ID 集合相同 | foundation 定义，server 与 transport 实现 → CLI | [protocol 6.2](design/foundation/protocol.md#62-原语-trait注册表与启动校验) |
| TBC-08 | 新增 `ServerOptions.mode` 与 `StartupMode` | server → CLI | [server README 5.1](design/server/README.md#51-待确认的接口补充)、[clients README 5.1](design/clients/README.md#51-待确认事项) |
| TBC-09 | 从 `mdctrl-server` 根导出 `ServerMessage`、`ClientError` | clients 实现，server 导出 → CLI | 同上 |
| TBC-10 | server 根导出 `pub fn report_to_error_info(report: ErrorReport) -> ErrorInfo`，按值投影一次 | server → CLI | [server 接口 2.1](design/server/interfaces.md#21-cli-使用的公共入口) |
| TBC-11 | `TuiOptions.interrupt`、`TuiOutcome::Interrupted`、索引请求的 `idempotency_key` | tui → cli | [clients README 5.1](design/clients/README.md#51-待确认事项) |
| TBC-12 | CLI 使用 `signal-hook` 0.3 处理外部中断与 `open` 挂断，验证与 crossterm 的版本复用 | clients | [cli 4.5](design/clients/cli.md#45-信号处理) |
| TBC-13 | 按 server 依赖表的版本和 feature 分批引入基础依赖，排除 `libsimple` 及回退候选 | server | [server README 6](design/server/README.md#6-依赖选型与引入顺序) |
| TBC-14 | 按 FD 任务复用基础依赖，TOML 采用 `toml` 1.2，YAML 采用 `serde-saphyr` 1.x | foundation → server、clients | [foundation README 7.1](design/foundation/README.md#71-依赖与平台)、[FD-09](design/foundation/tasks.md#fd-09-docmodel) |

`libsimple` 单独执行 P1。`signal-hook` 用途、许可证和体积预期见 [CLI 信号处理](design/clients/cli.md#45-信号处理)。[serde-saphyr](https://docs.rs/crate/serde-saphyr/1.0.0)（MIT OR Apache-2.0）仅供 render 解析 YAML frontmatter，复用 Serde，引入解析器和相关传递依赖。保持 64 KiB 上限并限制解析深度与展开量，禁用外部文件包含。解析失败时保留区间并给出诊断。FD-09 用 K-02、F6 与畸形输入验证，在 Rust 1.92 上检查构建并记录 release 体积增量。替换依赖需重新确认。

各项实施检查点如下。

| 编号 | 影响范围 | 落实时机 | 受影响的任务 |
| --- | --- | --- | --- |
| TBC-01 | protocol 公共类型 | FD-03 编码前 | FD-03、SV-01 第二次合并、SV-05、SV-06、SV-13，clients 6 |
| TBC-02 | DTO 字段类型与公共函数 | FD-01 编写 `validate` 前 | FD-01、FD-03、SV-04、SV-11、SV-12，clients 6～8 |
| TBC-03 | 分页与刷新的正确性 | FD-03 编码前 | FD-03、SV-04、SV-14，clients 6 |
| TBC-04 | 片段显示与跳转核对 | FD-03 编码前 | FD-03、SV-11，clients 7、8 |
| TBC-05 | 终端安全，协议字段语义 | FD-03 编码前，替换表最迟在 FD-10 前 | FD-03、FD-10、SV-11，clients 4、5 |
| TBC-06 | 高亮映射 | FD-10 编码前 | FD-10、SV-06、SV-11，clients 6、7 |
| TBC-07 | 握手内容与目录 | FD-02 编码前 | FD-02、SV-03、SV-04、SV-10，clients 2、4 |
| TBC-08 | `mdctrl status` 的只读行为 | SV-03 编码前 | SV-03、SV-04、SV-10，clients 4 |
| TBC-09 | server 公共 API | clients 2 编码前 | SV-03，clients 2、4、8 |
| TBC-10 | server 公共 API | SV-01 第一次合并前 | SV-01，clients 4 |
| TBC-11 | tui 公共 API | clients 5 编码前，`idempotency_key` 最迟在任务 7 前 | clients 5、7、8 |
| TBC-12 | 外部信号到达时的终端恢复 | clients 4 的信号部分编码前 | clients 1、4、8，E-11 |
| TBC-13 | `Cargo.toml` 与体积 | 各任务首次引入依赖前 | SV-01、SV-02、SV-04、SV-07、SV-10、SV-12、SV-14、SV-17 |
| TBC-14 | 基础值、错误、解析与显示宽度 | FD-01 引入 `serde`、`serde_json`、`thiserror`，FD-04 复用错误库，FD-08 引入 `comrak` 0.59 并关闭默认特性，FD-09 接入 YAML/TOML，FD-10 与 clients 共用 `unicode-width`、`unicode-segmentation` | FD-01、FD-04、FD-08～FD-10、SV-05，clients 5 |

### 8.3 待技术验证事项

| 编号 | 事项 | 目前掌握的情况 | 验证方式与完成时机 | 负责人 | 受影响的任务 |
| --- | --- | --- | --- | --- | --- |
| TV-01 | `libsimple` 的构建、离线加载与中文召回 | 已在 Ubuntu 24.04 LTS 上通过，见[验证报告](https://github.com/Field-888/mdctrl/issues/29#issuecomment-8027730573)。2026-12-24 批准接入，随 SV-10 引入 | [SV-09](design/server/search-links.md#6-中文检索验证方案)，已完成 | ylgd0915 | SV-10～SV-13、SV-15、SV-16 |
| TV-02 | 分词方案的回退 | P1 确定先评估 `trigram` 与短查询扫描，`tantivy` 只在性能或体积触发条件满足时评估 | [回退方案](design/server/search-links.md#64-回退)，TV-01 不通过时启动 | ylgd0915 | SV-10、SV-11 |
| TV-03 | 检索性能与精确率目标 | 性能目标已校准为热查询 p95 50 ms、冷查询 p95 100 ms，实测达到，见[测试方案](testing.md#101-中文检索)。前十精确率 0.9876，高于初始目标 0.8。都不是验收门槛 | SV-09 初测，SV-18 已复测性能，精确率随阶段验收标注，已完成 | ylgd0915 | SV-11、SV-18 |
| TV-04 | `signal-hook` 在 MSRV 1.92 上的构建，以及与 crossterm 共用同一版本 | 已在 Rust 1.92 上通过检查，与 crossterm 共用同一版本，见[技术验证结果](testing.md#124-技术验证结果) | clients 任务 1 核实，已完成 | silkage15 | clients 4 |
| TV-05 | CLI release 体积与依赖影响 | 基线为 12,008,048 B（约 11.45 MiB），没有运行 `cargo bloat` | clients 任务 1 建立基线，已完成 | silkage15 | clients 1、9 |
| TV-06 | 真实终端对 emoji 与 ambiguous-width 字符的显示 | 已在 Windows Terminal 中核对，对齐正确，旗帜 emoji 没有显示为图案。Ubuntu 自带终端未测 | [手工矩阵](design/clients/ci-testing.md#4-手工验证矩阵) | silkage15，Field-888 配合 | clients 5、9 |

验证方法、指标与来源见 [testing.md 第 10 节](testing.md#10-性能与技术验证)。

### 8.4 设计歧义与文档差异

下表记录原设计之间的差异与本阶段执行方式。涉及分段交付的任务沿用原编号，原设计中的整体验收要求由最后一段补齐。

| 编号 | 位置与问题 | 影响 | 处理 | 涉及成员 |
| --- | --- | --- | --- | --- |
| DIFF-01 | [SV-06](design/server/tasks.md#sv-06-view-装配与定位) 的完成条件要求“TUI 能显示 `docs/devPlan.md` 并滚动”，而 clients 任务 6 以 SV-06、SV-13、SV-14 为前置，真实连接又需要任务 8 的 `CliBackend` | 按字面执行时 SV-06 与 clients 6 相互等待 | SV-06 用 `EmbeddedClient` 验证视口与滚动。clients 6 的阅读段与任务 8 的最小 `open` 适配接通后完成 TUI 演示，才通过里程碑 1 | ylgd0915、silkage15 |
| DIFF-02 | clients 任务 6 把反链（SV-13）与刷新（SV-14）列为整体前置，文件树与阅读只需要 SV-05、SV-06 | 基础阅读联调被推迟到索引与监听之后 | 任务 6 先合并阅读，SV-13 后补反链，SV-14 后补刷新，后两段可并行 | silkage15 |
| DIFF-03 | clients 6、7 需要真实 `CliBackend` | 全部留到任务 8 会推迟联调 | 将任务 8 的最小 `open` 与适配器提前到任务 4 基础段及任务 6 阅读段之后。随功能扩展适配器，补测 E-09、E-13、S-19，进入 SV-18 前完成真实联调 | ylgd0915、silkage15 |
| DIFF-04 | E-13 包含“手动重建”，却列在 SV-15，`index.rebuild` 由 SV-16 实现 | SV-15 无法执行完整用例 | SV-15 用 `index.update` 验证归属，SV-16 完成后补齐重建 | ylgd0915 |
| DIFF-05 | E-11 的终端关闭缺少可重复步骤 | 物理终端消失后无法观察回显 | 沿用 [CLI 生命周期](../crates/mdctrl-cli/commands.md#5-信号与生命周期)。`open` 收到 SIGHUP 时走外部中断清理，退出码 130。保留伪终端检测恢复，真实挂断单独检查进程退出与锁，见 [GAP-01](testing.md#54-覆盖缺口) | ylgd0915、silkage15 |
| DIFF-06 | `workspace.status` 的错误：protocol 写工作区错误，server 与 clients 写 `internal` | 错误断言不一致 | 按 server 与 clients 执行：工作区错误只在启动时出现。protocol 的工作区错误集合保留给预检与兼容场景 | Field-888 |
| DIFF-07 | server 第 3.1 节的通用错误未列 `runtime.overloaded`，clients 已列出 | 阅读时可能遗漏 | 按 clients 与 `ServerCore::dispatch` 的约定执行，队列满时会返回该错误 | ylgd0915 |
| DIFF-08 | [架构](../architecture.md)等长期文档仍写 `DocModelKey` 含文档版本 | 与 P8 不一致 | 以 P8 为准，长期文档待同步 | Field-888 |
| DIFF-09 | [技术选型](../techStack.md)中 `rusqlite`、`libsimple` 的版本，`nucleo` 与 `nucleo-matcher`、`fd-lock` 与标准库文件锁、词典查询与回退次序，与 server 阶段设计不同 | 选错依赖或回退顺序 | 基础依赖按 TBC-13 与 server 第 6 节执行。`libsimple` 按 P1 单独验证和报批。长期文档待同步 | ylgd0915 |
| DIFF-10 | protocol 提到握手前完成 `Migrating` 迁移，server 在 MVP1 没有迁移流程 | 可能误以为需要实现迁移 | 按 server 执行：错误码保留，MVP1 不产生 | Field-888、ylgd0915 |
| DIFF-11 | K 组语料由 FD-12 集中提供，clients 任务 5 等可能更早需要 | 夹具可能重复 | clients 先用手工夹具，FD-12 合并后换成同一组输入 | Field-888、silkage15 |
| DIFF-12 | [clients 的 CI 约定](design/clients/ci-testing.md#11-运行环境)为 `ubuntu-24.04`，原工作流使用 `ubuntu-latest`，也没有 MSRV 检查 | CI 环境可能与验收平台不同 | 已由 clients 任务 10 处理：工作流固定为 `ubuntu-24.04`，并增加 Rust 1.92 检查 | silkage15 |
| DIFF-13 | [开发模式](../devMode.md)要求非作者评审，MVP1 约定不强制交叉审批 | 合并流程理解不一 | 以 [MVP1 协作约定](README.md#5-开发与协作流程)为准，接口变更仍需双方确认 | 三人 |
| DIFF-14 | V-15 与 K-04 对单标量转换的断言不同 | 合法 Tab 和控制字符替换可能误判 | 两者按[片段规则](#74-坐标片段与显示)验证唯一位置与转换结果，生成片段无源码区间 | Field-888、ylgd0915、silkage15 |
| DIFF-15 | [tui-interaction](design/clients/tui-interaction.md) 要求收到 `runtime.job.failed` 时显示 `ErrorInfo`，但 [protocol 5.6](design/foundation/protocol.md#56-index) 的 Job 事件只携带 `JobInfo`，没有错误字段 | 无法从 Job 事件直接取得失败原因 | 已确认：`runtime.job.failed` 保持只携带 `JobInfo`，不扩展协议字段；失败详情从 `index.failed` 或 `IndexStatus.last_error` 获取，无法确认错误归属当前任务时 TUI 只提示任务失败 | Field-888、ylgd0915、silkage15 |

## 9 开发依赖与接口交付顺序

完整任务见 [foundation](design/foundation/tasks.md#3-任务总表)、[server](design/server/tasks.md#3-任务总表) 与 [clients](design/clients/tasks.md#2-开发任务拆分)。编码顺序在三份设计完成后由三人商定，本节只列跨方向的交付关系。

### 9.1 跨方向交付图

箭头表示“完成后可供使用”。`SV-01a` 与 `SV-01b` 指 SV-01 的第一次与第二次合并，`CL-n` 是 clients 任务 n 的简写，均只用于本图。

```mermaid
flowchart LR
  FD0102["FD-01、FD-02"] --> SV01a["SV-01a<br/>dispatch 契约"]
  FD04["FD-04"] --> SV01a
  FD04 --> SV02["SV-02"]
  FD03["FD-03"] --> SV01b["SV-01b<br/>12 个原语"]
  SV01a --> SV01b
  SV01a --> SV02
  SV01a --> CL2["CL-2 会话"]
  CL1["CL-1"] --> CL2
  CL2 --> SV03["SV-03 分派与装配"]
  SV02 --> SV03
  SV01b --> SV03
  FD07["FD-07"] --> SV03
  SV03 --> SV04["SV-04"]
  FD05["FD-05"] --> SV04
  SV04 --> SV05["SV-05"]
  FD0809["FD-08、FD-09"] --> SV05
  SV05 --> SV06["SV-06"]
  FD1012["FD-10～FD-12"] --> SV06
  SV05 --> SV07["SV-07"]
  FD06["FD-06"] --> SV07
  SV07 --> SV08["SV-08"]
  SV09["SV-09 检索验证"] --> SV10["SV-10"]
  SV05 --> SV10
  CL2 --> CL3["CL-3 事件"]
  CL3 --> SV14["SV-14"]
  SV06 --> SV14
  SV10 --> SV11["SV-11 全文检索"]
  SV10 --> SV12["SV-12 文件名查找"]
  SV10 --> SV13["SV-13 链接图"]
  SV06 --> SV11
  SV06 --> SV13
  SV11 --> SV15["SV-15"]
  SV13 --> SV15
  CL3 --> SV15
  SV15 --> SV16["SV-16"]
  CL1 --> CL5["CL-5 TUI 框架"]
  FD03 --> CL5
  SV03 --> CL4a["CL-4 基础与 init"]
  CL3 --> CL4a
  CL4a --> CL4b["CL-4 status"]
  SV10 --> CL4b
  CL5 --> CL6a["CL-6 阅读"]
  CL3 --> CL6a
  SV06 --> CL6a
  CL6a --> CL8a["CL-8 最小 open 与适配器"]
  CL4a --> CL8a
  CL8a --> M1["里程碑 1"]
  CL6a --> CL6b["CL-6 反链"]
  SV13 --> CL6b
  CL6a --> CL6c["CL-6 刷新"]
  SV14 --> CL6c
  CL6b --> CL7["CL-7 检索与索引面板"]
  CL6c --> CL7
  SV12 --> CL7
  SV16 --> CL7
  CL4b --> CL8b["CL-8 search 与 find"]
  SV11 --> CL8b
  SV12 --> CL8b
  CL8b --> CL8["CL-8 完整联调"]
  CL8a --> CL8
  CL7 --> CL8
  M1 --> SV18["SV-18 端到端"]
  CL8 --> SV18
  SV08 --> SV18
  SV14 --> SV18
  SV16 --> SV18
  SV17["SV-17"] --> SV18
  SV03 --> SV17
```

小写后缀仅表示同一任务的交付段。CL-4 基础段可以先交付，CL-8 的 `search` 与 `find` 不依赖 TUI，E-17 真实增量另需 SV-15。图中省略传递依赖，CL-9 和 CL-10 按 [clients 任务表](design/clients/tasks.md#2-开发任务拆分)完成回归与验收。

### 9.2 关键交付

| 交付物 | 解除阻塞的工作 | 未交付时可以先做 |
| --- | --- | --- |
| FD-01、FD-02、FD-04 | SV-01 第一次合并、SV-02、clients 2 | 目录结构、锁、参数解析 |
| FD-03 | SV-01 第二次合并、SV-03、SV-04、SV-10、clients 4～7 | 用测试原语验证分派与会话 |
| SV-01 第一次合并 | clients 2 | 依赖与模块骨架 |
| clients 2 | SV-03 合并联调（E-04、E-12、E-14、A-15） | server 用内存替身验证装配 |
| FD-08、FD-09 | SV-05、SV-10、SV-13 | 用固定模型验证状态机 |
| FD-10～FD-12 | SV-06、clients 5 与 6 的真实夹具 | 手工构造的 `View` 与宽度夹具 |
| SV-05、SV-06 | clients 6 的阅读部分 | 内存 `Backend` |
| SV-09 与依赖批准 | SV-10 及之后的检索任务 | 历史、监听与 TUI 阅读 |
| clients 3 | SV-14、SV-15 的事件投递 | 用收集事件的 `EventSink` 替身 |
| SV-11、SV-12 | clients 7，以及 clients 8 的 `search`、`find` | 脚本化后端 |
| SV-15 | 索引面板的真实更新任务、E-17 的真实增量与 CLI 联调 | 脚本化 Job 事件与版本序列 |
| SV-16 | 索引面板的真实重建任务、E-13 的重建部分 | 用更新任务先验证归属与取消入口 |

FD-01～FD-04 是三个方向共同的起点。里程碑 1 的基础阅读还依赖 FD-08 与 FD-09。YAML 解析库已按 TBC-14 选定，FD-09 负责验证解析行为。

### 9.3 可以并行的工作

- foundation 的 core 与 render 两条线，在 FD-05 与 FD-08 之后汇合到 FD-09。
- SV-09 在仓库外的独立工程进行，不依赖任何任务，应尽早完成。
- clients 5 只依赖 FD-03 与已确认的依赖，可与 server 的里程碑 1 并行。
- 里程碑 1 之后，历史（SV-07、SV-08）、检索（SV-10～SV-13）与监听（SV-14）的写入目录不重叠，可以并行。
- clients 8 的 `search` 与 `find` 可以早于 TUI 合并，尽早验证完整的检索链路。

### 9.4 替身与真实联调

| 接口 | 可用的替身 | 必须使用真实模块的联调 | 最早时机 |
| --- | --- | --- | --- |
| `ServerCore` | 内存实现，SV-01 提供 | 装配、授权、关闭 | SV-03 与 clients 2 合并时 |
| `EventSink` | 收集事件的测试实现 | 溢出与重新同步（E-15 乙） | SV-14 与 SV-15 均完成后 |
| `JobSink` | 测试 Job | 进度、取消与结果 | SV-15，重建为 SV-16 |
| `Backend` | 内存后端与脚本化后端 | TUI 阅读、刷新、检索与跳转 | clients 8 的 `CliBackend` 接通后 |
| `View` | 手工构造 | 宽度与高亮（E-05、S-19） | SV-06、SV-11 之后 |
| `Fs`、`Clock`、`IdSource` | 可注入实现 | 真实监听与轮询 | SV-14 |
| 历史结果 | 固定返回 `lagged` | 历史拒写时的完整路径（H-06、I-05） | SV-18 |

各用例的切换时机见 [testing.md 第 4.7 节](testing.md#47-替身与真实模块)。

### 9.5 依赖检查结论

| 检查 | 结论 |
| --- | --- |
| 编译依赖 | 与 AGENTS.md 一致，无环 |
| 任务前置关系 | 按任务表列出的前置，没有循环 |
| SV-03 与 clients 2 | 双方互相需要，但都以 SV-01 第一次合并的契约和替身开发，合并后才联调，不构成循环等待 |
| SV-06 与 clients 6 | SV-06 在 `EmbeddedClient` 验证后交付。里程碑 1 另验 TUI，见 DIFF-01 |
| clients 6、7 与 8 | 提前交付最小适配器，按功能补齐界面联调，见 DIFF-03 |
| SV-14 与 SV-15 | 互不为前置。E-15 乙由后完成的一方执行 |
| E-13 与 SV-16 | SV-15 验证更新，SV-16 补重建，clients 7 验证界面，见 DIFF-04 |
