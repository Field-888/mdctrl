# MVP1 server 阶段设计

> 文档状态：评审中 · 最后复核：2026-12-24

> 在 MVP1 中实现 embedded server 的工作区、文档、视图、历史与索引，为“找—读—跳转”提供数据和状态。

**负责人**：ylgd0915

**相关文档**：[MVP1 总体规划](../../README.md) · [设计编写规范](../README.md) · [server 长期设计](../../../crates/mdctrl-server/README.md) · [server 模块划分](../../../crates/mdctrl-server/modules.md) · [架构](../../../architecture.md) · [技术选型](../../../techStack.md)

**目录**

- [1 目标与范围](#1-目标与范围)
- [2 模块与状态所有权](#2-模块与状态所有权)
- [3 源码组织](#3-源码组织)
- [4 文档索引](#4-文档索引)
- [5 关键决策](#5-关键决策)
- [6 依赖选型与引入顺序](#6-依赖选型与引入顺序)
- [7 风险与协作边界](#7-风险与协作边界)

## 1 目标与范围

### 1.1 用户路径

server 在 MVP1 支撑的路径如下，每一步都对应本目录中的一篇设计：

```text
mdctrl init        建立工作区标识与本地目录                     workspace.md
mdctrl open        持锁、装配服务、开放握手，后台初扫           assembly.md
文件树与阅读       清单、元数据、大纲、按宽度布局的 View        document-model.md、view.md
检索与查找         中文全文检索、文件名模糊查找                 index.md、search-links.md
跳转               链接、锚点、反链、命中定位                   view.md、search-links.md
文件变化           监听、防抖、对账，刷新清单、历史与索引       workspace.md、history.md
```

### 1.2 本阶段实现

| 领域 | 实现内容 | 相对长期设计的取舍 |
| --- | --- | --- |
| 装配 | `init_workspace`、`start_embedded`（完整启动与只读检查）、`ServerHandle::shutdown`，服务注册、后台线程、有序关闭 | 只有 embedded，不建立 IPC 端点 |
| 工作区 | 根发现、幂等初始化、独占锁、配置读取与热加载、扫描、监听、轮询、路径安全 | 不提供 `workspace.config.get/set`，配置由用户直接编辑文件 |
| 文档 | 受控读取、版本、发布、解析调度、模型与布局缓存，六个 `document.*` 查询 | 没有 ServerWrite 来源 |
| 视图 | DocLayout 切片与 `View` 投影，链接分类，源码定位 | 媒体一律显示源码或替代文本，没有健康诊断输入 |
| 历史 | 基础 Observation 节点与 change 的持久化、滞后与补记 | 只建最小表，不开放 `history.*` 查询 |
| 索引 | 自动建库、增量、重建与切换，全文检索、文件名查找、链接图 | 分词不使用词典，不实现拼音 |
| 日志 | 本地日志文件、脱敏、轮转 | 与长期设计一致 |

### 1.3 非目标

daemon、IPC、`mdctrl serve`、多客户端、CLI `index` 命令、拼音匹配、编辑写入与审批、撤销与版本恢复、历史查询与历史树、Git 集成、健康检查、Agent 与 MCP、插件、图片与公式及 Mermaid 的实际渲染、代码语法高亮。

这些能力在源码中不建空模块。需要为它们留出的兼容点只有三处：持久库带 schema 版本，`server.json` 按长期格式写入，原语目录由描述符驱动。

## 2 模块与状态所有权

```mermaid
flowchart TB
  CLI["CLI / TUI"] <-->|"EmbeddedClient"| T["transport / policy"]
  T -->|"ServerCore"| D["dispatch 契约"]
  D --> L["分派线程：Bus 与观察流水线"]
  subgraph domain["领域模块"]
    W["workspace"]
    M["model"]
    DOC["document"]
    V["view"]
    H["history"]
    I["index"]
  end
  L --> W & M & DOC & H & I
  DOC --> V
  W -->|"读取结果"| L
  M -->|"DocModel"| L
  H -->|"提交结果"| L
  I -->|"索引事件"| L
  M --> R["mdctrl-render"]
  V --> R
  W & H & DOC --> C["mdctrl-core"]
```

图中的箭头表示调用与结果回传。Rust 模块的依赖方向仍按[模块划分](../../../crates/mdctrl-server/modules.md#模块之间的两种交互)保持单向，跨模块的串接只发生在 `assembly`。

| 模块 | 持有的状态 | 修改者 |
| --- | --- | --- |
| `assembly` | Bus、服务注册、线程登记、启动与关闭阶段 | 启动线程与分派线程 |
| `dispatch` | 无状态，只定义 transport 与 server 之间的契约类型 | — |
| `workspace` | 锁、配置快照、已发布清单、扫描覆盖、监听状态 | 分派线程 |
| `model` | 每条路径的读取代次、当前目标与解析槽，DocModel 与 DocLayout 缓存 | 槽由分派线程修改，缓存内部加锁 |
| `document` | 等待路径稳定的 View 请求 | 分派线程 |
| `view` | 无 | — |
| `history` | `history.db` 写连接、按路径装载的 `History`、补记队列 | 历史写入线程 |
| `index` | `index.db` 写连接、脏路径、任务、已发布读快照 | 索引写入线程 |
| `logging` | 投递队列、当前日志文件 | 日志线程 |
| `transport`、`policy` | 会话、请求、Job 与订阅 | 由 clients 方向设计 |
| `media` | 本阶段只有占位 | 由 foundation 方向设计 |

文档正文的事实来源是工作区文件。索引可以随时重建。历史不可重建，因此两者使用独立的库和写入线程。焦点、滚动、导航栈与 Cell Grid 属于 client，server 不保存。

## 3 源码组织

```text
crates/mdctrl-server/src/
  lib.rs          mod 声明与对外入口的再导出
  dispatch/       ServerCore、DispatchContext、事件与 Job 端口、错误投影
  assembly/       启动、原语目录、服务注册、分派循环、观察流水线、关闭
  workspace/      根、初始化、锁、配置、扫描、监听、路径与文件读取、已发布清单
  model/          防抖、解析槽、解析线程池、模型与布局缓存、元数据抽取
  document/       document.* 查询、等待队列、元数据与大纲投影
  view/           视口选择、链接分类、RenderView 到 View 的投影
  history/        history.db、写入线程、补记
  index/          index.db、写入线程、重建与切换、检索、查找、链接图
  logging/        日志层、写出线程、轮转、脱敏
  util/           时钟、标识、原子替换、SHA-256、行列换算
  transport/      由 clients 方向实现
  policy/         由 clients 方向实现
  media/          由 foundation 方向实现
```

`dispatch` 是对长期模块目录的补充。transport 需要调用 server 核心，assembly 又需要构造 transport，把两者共用的类型放进独立模块后，`assembly → transport → dispatch` 保持单向。各模块的文件清单写在对应设计的开头。

## 4 文档索引

| 文档 | 内容 |
| --- | --- |
| [`assembly.md`](assembly.md) | 公共入口、启动与关闭、线程、分派、日志 |
| [`interfaces.md`](interfaces.md) | 对外提供、需要他人提供和 crate 内部的接口 |
| [`workspace.md`](workspace.md) | 根、初始化、锁、配置、扫描、监听、路径安全 |
| [`document-model.md`](document-model.md) | 读取、版本、发布时序、解析调度与缓存、`document.*` 查询 |
| [`view.md`](view.md) | 布局、视口、定位、链接与投影 |
| [`history.md`](history.md) | 历史库、观察事务、滞后与补记 |
| [`index.md`](index.md) | 索引库、增量、任务、重建与切换 |
| [`search-links.md`](search-links.md) | 中文检索、文件名查找、链接图、中文检索验证方案 |
| [`testing.md`](testing.md) | 测试用例与验收标准 |
| [`tasks.md`](tasks.md) | 开发任务与依赖 |

## 5 关键决策

| 决策 | 理由 | 详见 |
| --- | --- | --- |
| core Bus 只在一个分派线程上使用，处理器不等待其他线程 | Bus 是同步单线程模型。等待解析的请求挂起后由结果消息唤醒，避免结果回不来 | [`assembly.md`](assembly.md) |
| 命令与查询按命名空间注册，事件允许跨服务订阅 | 各服务直接订阅所需事件，同一服务对同一 topic 只能订阅一次 | [事件订阅与转交](assembly.md#62-事件订阅与转交) |
| 解析完成到发布之间等待历史提交，最长 1 s | 正常情况下事件能如实携带 `synced`，历史库变慢时按 `lagged` 发布，阅读不受阻 | [`document-model.md`](document-model.md)、[`history.md`](history.md) |
| View 的链接目标由工作区清单判断，索引只补充跨文档锚点 | 没有索引也能阅读和跳转 | [`view.md`](view.md) |
| 首次建库和自动增量由 server 持有，不进入会话的 Job 表 | 会话关闭或尚未握手时任务仍有明确归属 | [`index.md`](index.md) |
| 中文检索首选 `libsimple` 的 `simple` 分词器，不带词典，由 server 生成查询表达式 | 以逐字短语匹配支持两字词与词内子串，构建和召回效果由 SV-09 验证 | [中文检索验证方案](search-links.md#6-中文检索验证方案) |
| frontmatter 的字段坐标由索引模块从原始文本抽取并核验 | render 只提供整段 `frontmatter_span`，按字符串首次出现猜坐标会出错 | [`search-links.md`](search-links.md) |
| `ServerHandle` 是工作区锁的唯一所有者，关闭 client 不影响 server | 会话与进程级资源的生命周期分开，任何退出路径都只释放一次锁 | [关闭](assembly.md#8-关闭) |
| `mdctrl status` 使用只读检查模式 | 查看状态不应建库、补全工作区或补记历史 | [只读检查模式](assembly.md#33-只读检查模式) |
| `launch_seq` 表示一次进程运行，重连沿用原值 | 提交结果不明时才能用原来的键核验，不会重复记录 | [启动序号与重连](history.md#31-启动序号与重连) |
| 检索片段从索引保存的源码中原样截取 | client 只凭协议字段就能准确换算高亮，代价是索引库约增加一份源码 | [片段与高亮](search-links.md#33-片段与高亮) |
| 索引路径只有内容、标记与缺口都与目标一致才算完成 | 只比较指纹会留下过期标记和覆盖缺口，增量与重建需要同一标准 | [完成判定](index.md#44-路径的完成判定) |
| 能否释放锁只看写入线程是否全部退出 | 清理失败不影响数据安全，线程仍在运行时释放锁则可能出现两个写入者 | [超时与异常](assembly.md#82-超时与异常) |
| 文件树读取整体替换的列表，`scan_updated_at` 严格递增 | 初扫期间分页可以收敛，同毫秒更新和时钟回拨时仍能区分清单与先后 | [清单与状态](workspace.md#8-已发布清单与状态) |

### 5.1 待确认的接口补充

以下内容涉及公共 API 或协议语义，已写入设计供评审，在对应任务开始编码前仍需跨模块确认。P1～P9 的结论不受影响。

| 补充 | 影响范围 | 设计位置 |
| --- | --- | --- |
| `ServerOptions.mode` 与 `StartupMode`；`Inspect` 的目录为 9 个控制原语加 2 个服务原语 | server 公共 API 与 `Catalog`、`Welcome.primitives` 的内容，CLI 的 `status` | [`assembly.md`](assembly.md#33-只读检查模式) |
| 从 crate 根导出 `ServerMessage`、`ClientError` | server 公共 API，CLI | [`interfaces.md`](interfaces.md#21-cli-使用的公共入口) |
| 前缀字段类型与 `validate_path_prefix`、`scan_updated_at` 严格递增且同一次运行内可比较先后、文本字段保留原文并由 client 处理控制字符、`SearchSnippet.text` 为源码切片 | protocol 类型与字段语义，由 foundation 阶段设计定义 | [`interfaces.md`](interfaces.md#41-foundation) |

## 6 依赖选型与引入顺序

按 [#23](https://github.com/Field-888/mdctrl/issues/23) 的 [P1 决策](interfaces.md#6-服务端决策与协作分工)，MVP1 只在 **Ubuntu 24.04 LTS** 上构建和验收。Windows 与 WSL 的兼容性说明和初测记录供参考，不作为通过条件。

基础依赖按模块分批引入，复用 workspace 统一管理的版本和 feature。`libsimple` 先在 SV-09 的独立工程中验证，记录干净环境构建、离线运行、召回、构建耗时与二进制增量。验证失败时按[回退方案](search-links.md#64-回退)评估 `trigram` 与短查询扫描。

下表记录 server 的选型。新增依赖及公共配置变更仍按 [AGENTS.md](../../../../AGENTS.md) 取得人工确认。版本与许可证于 2026-12-20 查自 crates.io。[SV-09](search-links.md#6-中文检索验证方案) 已在独立工程中通过，接入 workspace 时仍需在相同工具链和 release 配置下复测构建时间和二进制体积。

| 依赖 | 用途与模块 | 建议版本与 features | 许可证 | 构建与平台 | 替代方案 | 引入顺序 |
| --- | --- | --- | --- | --- | --- | --- |
| `rusqlite` | history 与 index 的 SQLite | `0.44`，`bundled` | MIT | 需要 C 编译器。静态编译 SQLite，避免系统库版本差异 | 系统 SQLite，无法保证 FTS5 | 基础依赖 |
| `libsimple` | 中文分词，index | `0.10.3`，`default-features = false` | MIT | 构建脚本调用 `patch`、`cmake`、`make` 和 C++14 编译器，Windows 需要另备工具。要求 `rusqlite <=0.44`。运行时依赖 `libstdc++` 与 `libgcc_s` | FTS5 `trigram`，见第 7 节 | 已于 2026-12-24 批准，随 SV-10 引入 |
| `notify` | 文件监听，workspace | `8.2` | CC0-1.0 | 纯 Rust 绑定系统接口。`9.0` 于 2026-12-19 发布，本阶段不采用 | 仅轮询 | 基础依赖 |
| `ignore` | 扫描与忽略规则，workspace | `0.4` | Unlicense OR MIT | 纯 Rust | 自行实现 gitignore，成本高 | 基础依赖 |
| `toml` | 读取配置，workspace | `1.2` | MIT OR Apache-2.0 | 纯 Rust | 无 | 基础依赖 |
| `sha2` | 文档与配置指纹，util | `0.11` | MIT OR Apache-2.0 | 纯 Rust，依赖少 | `blake3`，需要 C 编译器 | 基础依赖 |
| `nucleo-matcher` | 文件名模糊匹配，index | `0.3`，只开 `unicode-casefold`、`unicode-normalization` | MPL-2.0 | 纯 Rust，只用匹配器，不引入 `nucleo` 的线程池。`0.3.1` 不开 `unicode-normalization` 时无法编译，匹配时不使用归一 | 自写子序列匹配 | 基础依赖 |
| `tracing` | 日志入口，全部模块 | `0.1` | MIT | 纯 Rust | 无 | 基础依赖 |
| `tracing-subscriber` | 日志层注册，logging | `0.3`，只开 `std`、`registry` | MIT | 不使用 `tracing-appender`，轮转自行实现 | 自写 `Subscriber` | 基础依赖 |
| `serde`、`serde_json`、`thiserror` | 载荷、`server.json`、错误类型 | 沿用 workspace 版本 | MIT OR Apache-2.0 | 纯 Rust | 无 | 基础依赖，复用 workspace 版本 |
| `tempfile` | 测试目录，dev | 沿用 workspace 版本 | MIT OR Apache-2.0 | 纯 Rust | 无 | 基础依赖，仅测试 |

用标准库解决、不新增依赖的部分：

- 独占锁使用 `std::fs::File::try_lock`，Rust 1.89 起稳定，低于项目的 MSRV 1.92。
- 有界通道使用 `std::sync::mpsc::sync_channel`，带优先级的工作队列用 `Mutex` 与 `Condvar` 实现。
- LRU 缓存、防抖、标识生成与原子替换自行实现，代码量小且需要确定性测试。
- 不引入异步运行时，也不引入 `crossbeam`、`uuid` 或时间库。

## 7 风险与协作边界

| 风险 | 影响 | 处理 |
| --- | --- | --- |
| `libsimple` 在 Ubuntu 24.04 LTS 上无法稳定构建 | 中文检索没有默认方案 | 在 SV-09 中比较回退方案，确认默认分词器后再集成，运行时不自动切换 |
| 监听在网络盘和 WSL 挂载盘上不可靠 | 文件变化漏报 | 定期对账，监听失败时改用轮询 |
| 大文档的解析与高亮耗时 | 阅读或检索变慢 | 交互任务优先，限制文档大小，每个请求有超时 |
| 历史库损坏 | 历史丢失 | 隔离原库，新建空库并在日志中记录，阅读不受影响 |
| 历史持续拒写 | 补记队列满后可能丢失中间观察 | [按路径合并，必要时全量对账](history.md#5-滞后与补记)，追上最新状态前保持 `lagged` |
| 三个方向并行改动 `mdctrl-server` | 合并冲突 | 按第 3 节的目录划分写入范围，共用类型只放在 `dispatch` |

协作边界：

- 协议 DTO 只在 `mdctrl-protocol` 定义，领域规则只在 `mdctrl-core` 定义，解析、布局与宽度规则只在 `mdctrl-render` 定义。各接口的提供方、协作决策与验证见[服务端决策与协作分工](interfaces.md#6-服务端决策与协作分工)。
- transport 负责会话、请求表、Job 表与事件投递，policy 负责授权。server 核心不感知订阅关系。
- 错误由 `dispatch` 统一投影为 `ErrorInfo`，CLI 只决定文本与退出码。
