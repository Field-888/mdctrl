# MVP1 clients 阶段设计

> 文档状态：评审中 · 最后复核：2026-12-23

> 在 MVP1 中交付 embedded 形态的 TUI、CLI、server 内 transport/policy 与 CI，完成“找—读—跳转”的只读客户端路径。

**负责人**：silkage15

**相关文档**：[MVP1 总体规划](../../README.md) · [MVP1 设计规范](../README.md) · [mdctrl-tui 技术文档](../../../crates/mdctrl-tui/README.md) · [mdctrl-cli 技术文档](../../../crates/mdctrl-cli/README.md) · [server transport](../../../crates/mdctrl-server/transport.md) · [架构](../../../architecture.md) · [技术选型](../../../techStack.md) · [跨模块接口](interfaces.md)

**目录**

- [1 阶段目标与范围](#1-阶段目标与范围)
- [2 模块与职责边界](#2-模块与职责边界)
- [3 文件索引](#3-文件索引)
- [4 依赖与实现约定](#4-依赖与实现约定)
- [5 跨模块依赖与风险](#5-跨模块依赖与风险)
- [6 验收对应](#6-验收对应)

## 1 阶段目标与范围

MVP1 的客户端目标是把 server 提供的工作区、文档 View、搜索与索引能力组织成可用的
终端阅读路径：

```text
mdctrl init → mdctrl open <path>
  → 文件树 / 文件名查找 / 全文检索
  → 阅读正文、大纲、反链
  → 正文链接、检索命中与导航栈
```

本方向实现范围：

- **embedded 运行时**：进程内 typed 通道、握手、会话、请求关联、取消、Job、订阅与事件投递；
- **policy**：principal、原语目录与能力校验，阻止未授权原语与越权事件订阅；
- **TUI**：同步事件循环、输入处理、视图状态、请求代次与失效刷新；
- **TUI 交互**：文件树、文档阅读、大纲、反链、文件名查找、全文检索、跳转与导航栈；
- **TUI 布局与渲染**：三栏布局、状态栏、窗格切换、窄终端响应式、View 消费、Cell Grid 栅格化、主题、颜色降级、终端能力、CJK 与特殊 Unicode；
- **索引操作**：TUI 内的 `index.update` / `index.rebuild` 入口、Job 状态、失败与降级；
- **CLI**：`init`、`open`、`search`、`find`、`status` 的参数、执行流程、文本与 JSON 输出、退出码；
- **CI 与测试**：MVP1 的检查范围、测试环境、新增检查、测试方案与验收证据。

本阶段非目标：

- daemon、本地 IPC、`mdctrl serve` 与多客户端连接；
- CLI `index`、`check`、`health`、`mcp`、`plugin` 等命令；
- 公式、Mermaid 与图片的实际渲染（MVP1 将源码/替代文本作为普通 View 行显示）；
- 健康检查面板与健康规则（TUI 只保留入口占位）；
- 编辑、写入审批、撤销、历史树展示与版本恢复；
- 插件宿主、Agent 与 MCP；
- 代码语法高亮与拼音匹配（保留配置占位，不实现匹配）。

功能边界的权威来源是 [MVP1 总体规划第 2 节](../../README.md#2-功能范围)。本设计只补
充客户端如何落实这些边界，不扩展阶段范围。

## 2 模块与职责边界

| 模块 | 职责 | 不负责 | 主要文档 |
| --- | --- | --- | --- |
| `mdctrl-tui` | 终端交互、视图状态、布局与栅格化、搜索/查找/索引界面 | 文档解析、布局生成、索引与规则、文件读写 | [tui.md](tui.md) · [tui-interaction.md](tui-interaction.md) · [tui-rendering.md](tui-rendering.md) |
| `mdctrl-cli` | 二进制入口、参数解析、一次性命令、embedded server 生命周期、输出与退出码 | 业务规则、索引算法、文档状态 | [cli.md](cli.md) |
| `mdctrl-server::transport` | embedded 通道、握手、会话、请求/取消/Job、订阅与事件队列 | 领域状态、索引、文档解析、权限策略内容、错误投影、请求计时、工作区锁 | [transport-policy.md](transport-policy.md) |
| `mdctrl-server::policy` | principal、能力目录、原语与事件订阅的权限判断 | 身份认证、配置存储、路径校验 | [transport-policy.md](transport-policy.md) |
| CI / 测试支撑 | GitHub Actions 检查、文档链接校验、headless TUI/CLI 测试矩阵 | 产品业务实现 | [ci-testing.md](ci-testing.md) |

依赖方向遵循 [架构第 12 节](../../../architecture.md#12-模块与-crate)：

```text
mdctrl-protocol
  ↑           ↑
mdctrl-tui   mdctrl-server（transport / policy + domain services）
  ↑           ↑
mdctrl-cli ──┘
```

- `mdctrl-tui` 只依赖 `mdctrl-protocol`；它通过自身定义的 `Backend` 接口接收请求发送与
  消息轮询能力，不依赖 `mdctrl-server`。
- `mdctrl-server` 的 `transport` 与 `policy` 模块只负责协议运行时与权限；领域状态与
  能力由 server 内 `workspace`、`document`、`view`、`index`、`model`、`history`
  等模块通过 core Bus 提供。
- `mdctrl-cli` 依赖 `mdctrl-protocol`、`mdctrl-server` 与 `mdctrl-tui`，负责启动
  embedded server、构造 `Backend` 适配器并把终端交给 TUI。
- server 的 `init` 与启动流程由组合根/workspace 提供；CLI 在会话建立前调用初始化入口，
  不把 `init` 建模为服务原语。

## 3 文件索引

| 文件 | 内容 |
| --- | --- |
| [README.md](README.md) | 阶段目标、范围、非目标、模块边界、文件索引与验收对应 |
| [transport-policy.md](transport-policy.md) | embedded 通道、握手、会话、请求/Job、订阅与事件投递、policy、关闭 |
| [tui.md](tui.md) | TUI 模块组织、同步事件循环、输入处理、视图状态、请求代次、失效刷新与错误处理 |
| [tui-interaction.md](tui-interaction.md) | 文件树、阅读、大纲、反链、搜索/查找、跳转、导航栈、索引操作与键位 |
| [tui-rendering.md](tui-rendering.md) | 窗格布局、响应式、View 消费、Cell Grid、主题、颜色降级、终端能力与 Unicode |
| [cli.md](cli.md) | CLI 命令定义、执行流程、文本/JSON 输出、错误映射、退出码与模块组织 |
| [interfaces.md](interfaces.md) | 本方向提供/需要的跨模块接口、原语清单、事件与错误映射 |
| [ci-testing.md](ci-testing.md) | CI 检查范围、测试环境、新增检查、测试方案与验收标准 |
| [tasks.md](tasks.md) | 后续开发任务拆分、建议顺序、依赖与风险跟踪 |

## 4 依赖与实现约定

### 4.1 依赖与体积影响

[#17](https://github.com/Field-888/mdctrl/issues/17) 已确认方案一：所列依赖符合
现有技术选型与测试设计。依赖版本与 feature 由 workspace 统一管理，测试依赖仅作为
`dev-dependencies` 引入；`unicode-width`、`unicode-segmentation` 与 render 侧保持
一致；MVP1 不引入异步运行时，CLI 参数解析使用标准库实现。

server 侧依赖选型与引入顺序按 [#23](https://github.com/Field-888/mdctrl/issues/23) P1
确认：clients 直接依赖维持 #17 结论，不直接依赖 `libsimple`、`rusqlite` 等 server
依赖；`libsimple` 仅在 SV-09 独立验证离线运行、召回与体积，MVP1 平台基线为
Ubuntu-24.04 LTS，验证以该平台为准，三平台构建不作为 MVP1 门禁；验证通过并获人工
确认后才加入 workspace；若回退 FTS5 `trigram`/短查询扫描，clients 协议不变。
`mdctrl-cli` 嵌入 server，其 release 体积基线包含 server 依赖，仍在任务 1 记录。

| 依赖 | 用途 | 许可 | 使用位置 | 体积影响 | 状态 |
| --- | --- | --- | --- | --- | --- |
| `ratatui` | 终端后端与缓冲区适配；布局与 Cell Grid 自研 | MIT | `mdctrl-tui` | 主要编译体积来源之一；启用默认 feature 前做裁剪评估，任务 1 记录 release 二进制增量与 `cargo bloat` 基线 | 已确认（#17） |
| `crossterm` | 终端原始模式、输入事件、能力探测与恢复 | MIT | `mdctrl-tui` | 轻量；与 ratatui 共用特性评估，不引入异步运行时 | 已确认（#17） |
| `unicode-width` | 本地 UI 文本宽度与 Cell 计算；文档宽度以 server `display_width` 为准 | MIT/Apache-2.0 | `mdctrl-tui`、测试 | 小，纯宽度数据；与 render 共用同一版本 | 已确认（#17） |
| `unicode-segmentation` | 字素簇切分、组合字符与 ZWJ 处理 | MIT/Apache-2.0 | `mdctrl-tui`、测试 | 小，纯算法实现；与 render 共用同一版本 | 已确认（#17） |
| `serde`、`serde_json` | CLI 信封 JSON 与测试夹具；复用 workspace 版本 | MIT/Apache-2.0 | `mdctrl-cli`、测试 | 复用 workspace/foundation 已有依赖，不新增重复版本；体积影响由 foundation 统一评估 | 已确认（#17） |
| `thiserror` | 库错误类型 | MIT/Apache-2.0 | `mdctrl-tui`、`mdctrl-cli`、`mdctrl-server` | 小，过程宏仅编译期；复用 workspace | 已确认（#17） |
| `anyhow` | 二进制入口错误汇总 | MIT/Apache-2.0 | `mdctrl-cli` 的 `main.rs` | 小；仅二进制入口使用 | 已确认（#17） |
| `signal-hook` 0.3 | 接收 SIGINT/SIGTERM，恢复终端并有序关闭 | MIT/Apache-2.0 | `mdctrl-cli` | crossterm 0.29 已使用同一版本 `0.3.18`，未新增依赖节点；workspace 统一声明 `default-features = false`（与 crossterm 的 feature 合并） | 已确认并接入（2026-12-24，#27 记录），见 [cli.md](cli.md#45-信号处理) |
| `insta` | TUI/CLI 快照测试 | Apache-2.0 | dev-dependencies | 仅测试构建，不进入发布二进制 | 已确认（#17） |
| `proptest` | 宽度、截断与解析属性测试 | MIT/Apache-2.0 | dev-dependencies | 仅测试构建，不进入发布二进制 | 已确认（#17） |
| `assert_cmd` | CLI 进程级测试 | MIT/Apache-2.0 | `mdctrl-cli` dev-dependencies | 仅测试构建，不进入发布二进制 | 已确认（#17） |
| `tempfile` | 测试工作区与临时目录 | MIT/Apache-2.0 | dev-dependencies | 仅测试构建，不进入发布二进制 | 已确认（#17） |

体积验证方案：

- 任务 1 记录各目标 release 构建的二进制大小与 `cargo bloat` 主要贡献，形成基线；
- TUI 依赖启用最小必需 feature，优先裁剪未使用的终端/后端特性；
- 测试依赖只放 `dev-dependencies`，不进入发布产物；
- 后续 PR 若造成明显体积回归，需在 PR 中说明原因与裁剪结果。

实现约定：

- 不引入异步运行时；TUI 渲染、输入与状态转换保持同步，embedded 传输与 server 使用标
  准库的线程、锁与有界队列；
- CLI 参数解析先用标准库实现，覆盖 MVP1 五个命令；若后续命令面扩大再评估解析库；
- 新依赖通过 workspace 统一声明版本与 feature，避免各自锁定；
- 所有依赖变更说明用途、许可证、体积影响与回退方案。

### 4.2 通用约束

- server 生成布局与 View，client 只做窗格布局与栅格化；client 不重新断行或改变显示
  宽度；
- 路径使用工作区相对 `DocumentPath`；绝对路径、密钥与个人路径不进入客户端输出；
- 错误使用 protocol `ErrorInfo`/`ErrorCode`；CLI 只在客户端层映射文案与退出码；
- 文档与代码保持 UTF-8、LF、末尾换行与无尾随空白；
- 关键行为与错误路径都需要测试；详情见 [ci-testing.md](ci-testing.md)。

## 5 跨模块依赖与风险

跨模块接口见 [interfaces.md](interfaces.md)。需要其他成员确认或追踪的事项：

| 事项 | 影响 | 跟踪 |
| --- | --- | --- |
| 新增依赖确认 | TUI/CLI 与测试的构建依赖 | [#17](https://github.com/Field-888/mdctrl/issues/17) 已确认方案一，本表已补充体积影响说明；server 侧依赖按 [#23](https://github.com/Field-888/mdctrl/issues/23) P1 确认，`libsimple` 独立验证通过后才加入 workspace |
| server 嵌入式启动入口、Bus/事件句柄与生命周期 | `mdctrl-cli` 与 `mdctrl-server` 的公共边界 | [#18](https://github.com/Field-888/mdctrl/issues/18) 已确认方案一，按 `mdctrl-server` 根导出 `EmbeddedClient` 调整；字段与生命周期见 [server 装配设计](../server/assembly.md) |
| 跨模块接口与技术决策（P1～P9） | CLI/TUI 契约、文件树刷新、拼音警告与自动任务展示 | [#23](https://github.com/Field-888/mdctrl/issues/23) 已确认 clients 项 P1/P2/P5/P7/P9；结论见 [interfaces.md](interfaces.md#5-跨方向确认结果) |
| 枚举 wire 值 | CLI JSON、快照与文档一致性 | [#19](https://github.com/Field-888/mdctrl/issues/19) 已确认方案一：wire 值保持 `snake_case` |
| `EventScope::Document` 仅覆盖单个文档路径；TUI 切换文档时需更新订阅 | 当前文档刷新与事件覆盖 | TUI 切换文档时更新订阅；按 [#23](https://github.com/Field-888/mdctrl/issues/23) P7，`workspace.scan_updated` 覆盖数量不变改名，见 [tui-interaction.md](tui-interaction.md#32-加载与刷新) |
| foundation 的媒体降级与事件 scope 约定（PR #24） | 媒体展示与订阅范围 | 已按 foundation 设计对齐：`View.media=[]`，媒体按普通 `LineKind::Text` 显示，无 `media.*` 事件；MVP1 订阅 `Session`/`Workspace`/`Document`/`Job` scope |
| 终端 ambiguous-width 字符与中文宽度 | 本地标签与预览对齐 | 与 foundation 宽度夹具共同确认，见 [tui-rendering.md](tui-rendering.md) |

### 5.1 待确认事项

以下补充已写入设计供评审，在对应任务开始编码前仍需确认：

| 事项 | 类型 | 影响范围 | 设计位置 |
| --- | --- | --- | --- |
| `ServerOptions.mode` 与 `StartupMode`；只读检查模式的目录与 `Welcome.primitives` 为 9 个控制原语加 2 个服务原语 | 新增公共 API 与握手内容 | `mdctrl status` 的只读行为 | [server 装配设计](../server/assembly.md#33-只读检查模式) |
| 从 `mdctrl-server` 根导出 `ServerMessage`、`ClientError` | 新增公共 API | `EmbeddedClient` 的调用方 | [transport-policy.md](transport-policy.md#51-客户端会话-api) |
| `TuiOptions.interrupt`、`TuiOutcome::Interrupted`、索引请求的 `idempotency_key` | `mdctrl-tui` 公共 API | CLI 与 TUI 之间 | [tui.md](tui.md#3-公共入口与-backend-接口) |
| 路径前缀使用 `Option<String>` 与 `validate_path_prefix`；`SearchSnippet.text` 为源码原样切片；`scan_updated_at` 严格递增且同一次运行内可比较先后；文本字段保留原文，由 client 在显示前替换控制字符 | protocol 类型与字段语义 | 搜索、查找、文件树、高亮、终端安全 | [server 接口约定](../server/interfaces.md#41-foundation) |

## 6 验收对应

| Issue #16 验收项 | 设计落点 |
| --- | --- |
| `clients/README.md` 目标、范围、非目标、模块职责与文件索引 | 本文 |
| transport 与 policy 覆盖 embedded 通道、握手、会话、权限、订阅与事件投递 | [transport-policy.md](transport-policy.md) |
| TUI 事件循环、输入处理、视图状态、请求代次与失效刷新 | [tui.md](tui.md) |
| 文件树、阅读、大纲、反链、搜索结果与导航栈交互 | [tui-interaction.md](tui-interaction.md) |
| 三栏布局、状态栏、窗格切换与窄终端响应式 | [tui-rendering.md](tui-rendering.md) |
| View 消费、Cell Grid、主题、颜色降级与终端能力 | [tui-rendering.md](tui-rendering.md) |
| CJK、宽字符、全角标点与特殊 Unicode | [tui-rendering.md](tui-rendering.md) |
| 文件名查找、全文检索、命中与链接跳转 | [tui-interaction.md](tui-interaction.md) |
| 索引建立、更新、重建入口、Job、失败与降级 | [tui-interaction.md](tui-interaction.md) |
| CLI `init`、`open`、`search`、`find`、`status` | [cli.md](cli.md) |
| CI 检查范围、测试环境与新增检查 | [ci-testing.md](ci-testing.md) |
| 跨模块接口与我方提供/需要接口 | [interfaces.md](interfaces.md) |
| Rust 文件组织、类型、函数、流程与异常 | [transport-policy.md](transport-policy.md) · [tui.md](tui.md) · [cli.md](cli.md) |
| 依赖、风险与待确认事项 | 本文第 4、5 节 · [tasks.md](tasks.md) |
| 测试方案、验收标准与任务拆分 | [ci-testing.md](ci-testing.md) · [tasks.md](tasks.md) |

## 7 设计规范自查

按 [MVP1 设计规范第 6 节](../README.md#6-提交要求) 自查：

- [x] 本方向负责的功能均有设计说明，非目标明确；
- [x] 实现方案足以指导后续编码（类型、函数、流程、错误语义与文件组织）；
- [x] 提供与需要的接口明确，提案接口已用 Issue 跟踪；
- [x] 测试方案、验收标准与任务拆分覆盖 MVP1 验收标准；
- [x] 枚举 wire 值按 [#19](https://github.com/Field-888/mdctrl/issues/19) 统一；
- [ ] 与 crate 长期文档一致。键位、ZWJ 宽度等处以本设计为准，长期文档尚未同步；
- [ ] [待确认事项](#51-待确认事项)已全部确认；
- [x] #17 所列依赖已确认并补充体积影响说明 [#17](https://github.com/Field-888/mdctrl/issues/17)；server 嵌入式入口与跨模块接口已确认 [#18](https://github.com/Field-888/mdctrl/issues/18)；枚举 wire 值已确认 [#19](https://github.com/Field-888/mdctrl/issues/19)；跨方向决策 P1/P2/P5/P7/P9 已确认并落写设计 [#23](https://github.com/Field-888/mdctrl/issues/23)；
- [x] 已按 foundation 阶段设计（PR #24）对齐媒体降级、订阅 scope 与 Ubuntu-24.04 LTS 平台基线；
- [x] 文档链接、格式与 `docs/MVP1/design/README.md` 的 clients 设计入口已更新；文档状态为 `评审中`。
