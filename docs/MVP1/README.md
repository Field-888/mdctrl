# MVP1 基础阅读与检索

> 文档状态：已确认 · 最后复核：2026-12-27

> 在真实仓库中找到文档、读懂内容，并沿链接继续阅读。

**阶段 manager**：ylgd0915

**相关文档**：[阶段设计编写规范](design/README.md) · [开发计划](../devPlan.md#41-mvp1-基础阅读与检索) · [开发模式](../devMode.md) · [架构](../architecture.md) · [技术选型](../techStack.md) · [贡献指南](../../CONTRIBUTING.md)

**目录**

- [1 阶段目标](#1-阶段目标)
- [2 功能范围](#2-功能范围)
  - [2.1 本阶段实现](#21-本阶段实现)
  - [2.2 本阶段不实现](#22-本阶段不实现)
- [3 模块协作与人员分工](#3-模块协作与人员分工)
- [4 文档组织](#4-文档组织)
- [5 开发与协作流程](#5-开发与协作流程)
- [6 验收标准](#6-验收标准)
- [7 阶段总结](#7-阶段总结)

## 1 阶段目标

MVP0 完成了长期技术文档与工程脚手架，MVP1 在此基础上实现第一条可用的端到端路径：**找—读—跳转**。

```text
mdctrl init → mdctrl open <path>
  → 找：文件树、文件名查找、全文检索
  → 读：正文、大纲、元数据
  → 跳转：正文链接、反链、检索命中，按导航栈返回
```

阶段结束时交付：

- 可从源码构建的 `mdctrl`，能在含 Markdown 的仓库中初始化工作区并打开 TUI；
- TUI 只读阅读界面，支持文件树、正文、大纲、反链、查找、检索与跳转；
- CLI 命令 `init`、`open`、`search`、`find`、`status`；
- 对应的测试、CI 与阶段文档。

用户应当能用两字或更长的中文关键词找到文档并直接到达命中位置，在 40～120 列的终端中正常阅读中文、表格与代码，也能在脚本中使用检索命令的 JSON 输出。

## 2 功能范围

范围以[开发计划 4.1 节](../devPlan.md#41-mvp1-基础阅读与检索)为准，调整需三人协商确认。

### 2.1 本阶段实现

| 功能 | 实现程度 |
| --- | --- |
| 工作区 | 根发现、幂等初始化、独占锁、忽略规则、路径边界校验；扫描生成文件树，并提示扫描是否完整 |
| 运行形态 | 只交付 embedded：进程内通道、握手、会话与事件订阅。工作区已被占用时返回 `workspace.locked` |
| Markdown 阅读 | GFM、表格、引用、callout；frontmatter 解析为元数据，不进入正文 |
| 代码块 | 基础样式，保留缩进、空白与语言标识，处理 Tab、宽字符与超宽行 |
| 公式与 Mermaid | 显示源码或占位 |
| 主题与终端适配 | 语义样式 token、颜色降级、CJK 与宽字符对齐、全角标点断行、窄终端收起窗格 |
| 全文检索 | 支持中文两字与多字查询，按原文匹配，返回片段与高亮位置 |
| 文件名查找 | 按路径原文模糊匹配，结果顺序稳定 |
| 索引 | 自动建库与增量更新。TUI 可通过 `index.update`、`index.rebuild` 手动更新与重建，显示进度和结果；已有任务时提示 `index.busy`。重建失败时保留可读的旧索引，没有索引时文件树仍可浏览 |
| 链接与跳转 | 正文链接与锚点、反链、大纲、导航栈。检索命中定位到高亮处，没有高亮时从文档起点打开；反链定位到来源文档的引用处 |
| 文件监听 | 对增删改事件防抖合并，更新文件树、文档快照、历史观察、索引与链接图，TUI 只读刷新。监听失败时全量对账并定期轮询 |
| 基础历史 | 在 `history.db` 持久化首次发现、最近观察、最近变化、内容指纹与基础 Observation；同指纹重复查看不新增变化。写入失败时标记 `Lagged`，不影响阅读和索引，恢复后按序去重补记 |
| CLI | `open <path>` 启动 TUI；`search`、`find`、`status` 支持文本与 `--json` 输出；退出码遵循 [CLI 约定](../crates/mdctrl-cli/README.md#32-退出码) |

### 2.2 本阶段不实现

| 能力 | 安排 |
| --- | --- |
| daemon、IPC、`mdctrl serve` 与多客户端连接 | 延后，MVP2 启动前重新评估 |
| CLI `index` 命令 | MVP2 |
| 公式、Mermaid 与图片的实际渲染 | MVP2 |
| 健康检查、Git 元数据、Agent 与 MCP | MVP2；TUI 只保留健康入口占位 |
| 编辑、写入审批、编辑状态的热重载与冲突处理 | MVP3 |
| 插件 | MVP4 |
| 历史查询、历史树展示、撤销与版本恢复 | 暂不开放 |
| 代码语法高亮 | 后续按需安排 |
| 拼音匹配 | 后续按需安排。保留 `pinyin` 配置，默认关闭；显式启用时提示暂不支持，并继续按原文检索 |

## 3 模块协作与人员分工

| 成员 | 方向 | 负责范围 |
| --- | --- | --- |
| Field-888 | foundation | `mdctrl-protocol`、`mdctrl-core`、`mdctrl-render`；server 内 `media` 占位 |
| ylgd0915 | server | 阶段 manager；server 组合根与 `workspace`、`document`、`model`、`view`、`history`、`index` 等模块 |
| silkage15 | clients | `mdctrl-tui`、`mdctrl-cli`；server 内 `transport` 与 `policy`；CI |

每位成员负责自己方向的设计、实现、测试与文档。`mdctrl-server` 由三人共同开发，写入范围按[模块目录](../crates/mdctrl-server/modules.md#模块目录)划分。

```mermaid
flowchart LR
  subgraph clients["clients · silkage15"]
    UI["CLI / TUI"]
    T["transport / policy"]
  end
  subgraph server["server · ylgd0915"]
    S["workspace / document / view<br/>history / index"]
    M["model"]
  end
  subgraph foundation["foundation · Field-888"]
    R["render"]
    P["protocol / core"]
  end
  UI <-->|"请求、响应与事件"| T
  T <-->|"core Bus"| S
  S --> M
  M -->|"解析与布局"| R
  clients -.类型.-> P
  server -.类型.-> P
```

server 生成布局并返回 View，client 负责栅格化。检索高亮、链接与跳转使用同一套源码位置，布局与栅格化使用同一套字符宽度规则；这两项由相关成员在设计时共同确认。

模块行为以 [crate 文档](../README.md#5-crate-文档)为准，MVP1 的具体接口与实现由各方向的阶段设计说明。

## 4 文档组织

```text
docs/MVP1/
  README.md        阶段规划与总结（ylgd0915）
  interfaces.md    跨模块接口汇总（ylgd0915，设计完成后建立）
  testing.md       测试计划、结果与证据（ylgd0915 汇总，设计完成后建立）
  design/
    README.md      阶段设计编写规范与入口（ylgd0915）
    foundation/    Field-888 的阶段设计
    server/        ylgd0915 的阶段设计
    clients/       silkage15 的阶段设计
```

三名成员独立编写各自的阶段设计，目录内的文件组织由负责人决定。三份设计完成后，由阶段 manager 汇总 `interfaces.md` 与 `testing.md`。

## 5 开发与协作流程

```text
总体规划 → 三人并行设计 → 统一汇总与接口确认 → 开发任务拆分
  → 编码与持续集成 → 测试验收 → 阶段总结
```

本阶段不设截止日期。编码顺序与集成轮次在三份设计完成后，根据任务和依赖共同商定。

分支、提交、Issue、PR 与本地检查遵循[贡献指南](../../CONTRIBUTING.md)和[开发模式](../devMode.md)。MVP1 另有以下约定，与上述文档不一致时以此为准：

- 公共集成分支为 `mvp/1-reading-search`。成员使用自己的工作分支，通过 PR 合入。
- 成员维护自己任务的 Issue。任务进度、技术风险、方案讨论与待决事项都在 Issue 或 PR 中跟踪。
- 成员自行检查、自测并对自己的工作负责。CI 通过后可自行合并，不强制交叉审批。
- 跨模块接口由提供方与使用方协商确认，并在 Issue 或 PR 中留下结论。
- 重大架构与阶段范围调整由三人协商。
- 新增 crate、依赖或修改协议、公共 API 前，按 [AGENTS.md](../../AGENTS.md) 取得人工确认。
- Agent session 归档为可选，选择归档时遵守贡献指南的脱敏要求。
- 阶段验收通过后，MVP1 分支由仓库拥有者 Field-888 合入 `main`。

## 6 验收标准

各模块负责人先完成自测，阶段末由非主责成员交叉验收。第 1 项由 silkage15 一人演示并留下证据，其他人不需要到场：

| 验收项 | 通过标准 | 验收人 |
| --- | --- | --- |
| 完整用户路径 | 在真实仓库中完成“找—读—跳转”演示 | silkage15 演示，ylgd0915 核对证据 |
| 工作区与扫描 | 重复初始化不改变已有配置与标识；争锁、忽略规则、路径越界与扫描不完整均有正确处理 | Field-888 |
| 基础历史 | 重启后观察记录仍在；历史写入失败时可继续阅读，恢复后补记不重复 | Field-888 |
| 中文检索 | 两字与多字查询能召回预期文档并定位到命中处；启用 `pinyin` 时给出提示并按原文检索 | Field-888 |
| 文件名查找 | 模糊匹配结果稳定，能打开选中的文档 | Field-888 |
| 索引与文件变化 | 文件增删改后，文件树、正文、索引与链接图同步更新；增量与重建结果一致；重建失败、任务冲突与监听失败按预期降级 | Field-888 |
| 链接与跳转 | 正文链接、锚点、反链、大纲与检索命中定位正确，导航栈可返回 | Field-888 |
| CLI | `init` 幂等，`open <path>` 启动 TUI，缺少路径或与 `--json` 同用时退出码为 2。`search`、`find`、`status` 的文本输出、JSON 输出与退出码符合[命令约定](../crates/mdctrl-cli/commands.md) | Field-888 |
| TUI | 阅读、搜索、只读刷新、索引任务与错误提示可用，退出后终端状态恢复 | Field-888 |
| Markdown 阅读 | GFM、表格、代码、引用、callout、frontmatter 显示正确；公式与 Mermaid 显示源码或占位；畸形输入不崩溃 | ylgd0915 |
| 主题、CJK 与窄终端 | 中文、全角标点、emoji 与组合字符对齐；120、80、60、40 列下可读；颜色降级后可读 | ylgd0915 |
| 测试、CI 与文档 | 单元、契约、快照、集成与 CLI 测试通过；CI 通过；文档与实现一致 | ylgd0915 汇总 |

验收语料固定为 mdctrl 仓库 MVP0 完成时的提交 `ef59ab8`，使用独立的干净副本，由待验收版本的 `mdctrl` 打开。空文档、畸形 Markdown、断链、超长代码与特殊 Unicode 字符使用额外夹具。

代表性演示流程：

1. 运行 `mdctrl init` 与 `mdctrl open docs/README.md`，等待索引就绪。
2. 分别通过文件树、文件名查找和中文检索打开 `docs/devPlan.md`，检查正文与命中位置。
3. 沿正文链接打开 `docs/devMode.md`，从反链回到引用处，再用导航栈后退。
4. 将终端逐步缩窄到 40 列，检查布局后退出。
5. 运行 `mdctrl search 中文检索 --json`、`mdctrl find devPlan` 与 `mdctrl status`，核对输出。

全部验收项通过且阻断级缺陷关闭后，阶段完成。详细测试步骤、环境、程序与语料的提交号及结果记录在 `testing.md`。

## 7 阶段总结

### 7.1 验收结果

12 项验收全部通过，没有未关闭的阻断级缺陷。验收版本为 `90d1945`，语料为 `ef59ab8`，环境为 WSL2 中的 Ubuntu 24.04。

- **用户路径**：“找—读—跳转”在 120、80、60、40 列下走通，记录见 [#46](https://github.com/Field-888/mdctrl/issues/46)。
- **测试**：全 workspace 1100 项通过，7 项跳过，原因与补测结果见[用例结果](testing.md#123-用例结果)。[CI](https://github.com/Field-888/mdctrl/actions/runs/51946568320) 与 Rust 1.92 检查通过。
- **中文检索**：召回与定位达到门槛，前十精确率 0.9876，热查询 p95 为 9.2 ms，冷查询 p95 为 10.7 ms。

逐项结论与证据见[阶段验收结论](testing.md#125-阶段验收结论)，验收记录在 [#46](https://github.com/Field-888/mdctrl/issues/46)、[#47](https://github.com/Field-888/mdctrl/issues/47) 与 [#48](https://github.com/Field-888/mdctrl/issues/48)。

### 7.2 已知限制

- 工作区同一时间只能由一个进程使用。`mdctrl open` 运行时，其他命令返回 `workspace.locked`。
- 公式、Mermaid 与图片显示源码或替代文本。
- 拼音检索不可用，启用 `pinyin` 时给出提示并按原文检索。
- 验收只覆盖 WSL2 中的 Ubuntu 24.04，没有在 Ubuntu 自带终端中测试。

其余不在本阶段的能力见[第 2.2 节](#22-本阶段不实现)。

### 7.3 遗留问题

以下各项不影响阶段完成：

| 问题 | 后续处理 |
| --- | --- |
| 浅色主题已实现，设置 `COLORFGBG='0;15'` 后可用。终端没有提供该变量时使用深色主题，在浅色背景下正文不清楚 | 待优化：在使用说明中写明设置方法，补上 OSC 11 自动查询 |
| 中文输入法没有手工测试记录 | 补测 |
| 大型工作区的加载、大文档解析与 TUI 帧时间没有性能数据 | 建立基线，见[性能与资源](testing.md#102-其他性能与资源) |
| 部分长期文档与实现不一致 | 按 [DIFF-08、DIFF-09](interfaces.md#84-设计歧义与文档差异) 同步架构、技术选型与 crate 文档，并更新仍写着“脚手架阶段”的说明 |

### 7.4 对 MVP2 的输入

- 启动前重新评估 daemon、IPC 与多客户端连接是否纳入。
- 媒体渲染从 `server/src/media/` 的文本占位接手，健康面板从 TUI 的入口占位接手。
- CLI `index` 命令从 MVP1 延后到 MVP2。
- 更换分词器、解析库或布局规则时，用同一份固定语料和查询集回归。
- 跨方向联调尽早使用真实程序。本阶段的多处界面缺陷在替身测试中没有出现，到真实终端联调时才发现。
