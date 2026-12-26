# clients 测试方案与 CI

> 文档状态：评审中 · 最后复核：2026-12-23

> MVP1 的客户端测试在无 TTY、无外部渲染器、无网络的 CI 环境中覆盖 transport/policy、TUI 与 CLI 的主要路径、边界与异常场景。

**负责人**：silkage15

**测试执行人**：silkage15（阶段末由 Field-888、ylgd0915 按 [MVP1 验收标准](../../README.md#6-验收标准) 核对）

**相关文档**：[clients 设计入口](README.md) · [TUI 设计](tui.md) · [TUI 交互](tui-interaction.md) · [TUI 渲染](tui-rendering.md) · [CLI 设计](cli.md) · [transport 与 policy](transport-policy.md) · [贡献指南](../../../../CONTRIBUTING.md#5-本地检查) · [技术选型](../../../techStack.md#12-构建测试发布与供应链) · [MVP1 总体规划](../../README.md)

## 1 CI 范围与环境

### 1.1 运行环境

| 项目 | 约定 |
| --- | --- |
| Runner | `ubuntu-24.04`（Ubuntu-24.04 LTS），stable Rust（MSRV 1.92）；不要求 Windows/macOS 专用行为 |
| 终端 | 无真实 TTY；TUI 使用 `TestBackend`/内存 `TerminalIo`，不依赖 terminfo 实机 |
| 外部工具 | 不需要 Node、MathJax、Mermaid CLI、Git 服务、网络或外部编辑器 |
| 语料 | 临时工作区 + 固定测试夹具；不读取用户主目录；fixture 不含个人路径 |
| 时间 | 测试时钟可注入；去抖/超时用可控时间，不在 CI 等待真实秒数 |
| 工作区 | `tempfile` 创建；每个用例独立工作区，结束后清理；锁与临时文件不泄漏 |
| 快照 | `insta` 固定快照；CI 禁止自动接受新快照；变更需在 PR 说明原因 |
| 环境变量 | 清理 `NO_COLOR`、`TERM`、`COLORTERM` 等；用例显式设置 |

### 1.2 现有检查与 MVP1 新增检查

现有 [CI workflow](../../../../.github/workflows/ci.yml) 已运行：

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo doc --workspace --no-deps
```

MVP1 实施阶段新增/强化的检查（已在对应任务 PR 中实现）：

| 检查 | 命令/方式 | 目的 | 失败处理 |
| --- | --- | --- | --- |
| 客户端单元/契约/集成测试 | `cargo test --workspace`（目标 crate 的 `#[test]`、`tests/`） | 覆盖 TUI、CLI、transport/policy | 阻断 |
| CLI 进程级契约 | `cargo test -p mdctrl-cli --test cli`（`assert_cmd`） | 校验真实二进制参数、stdout/stderr、退出码 | 阻断 |
| 文档链接与格式检查 | `python3 scripts/check_docs.py` 与 `--self-test`（纯标准库） | 校验 `docs/**/*.md` 相对链接、锚点、代码围栏、UTF-8/空白与 JSON 围栏 | 阻断 |
| 版本 smoke | `cargo run -p mdctrl-cli -- --version` | 确认二进制可构建并输出版本 | 阻断 |
| MSRV 检查 | `cargo +1.92.0 check --workspace`（独立 `msrv` job） | 保持 AGENTS/MSRV 约束 | 阻断（若 CI 工具链支持） |
| `insta` 快照策略 | CI 环境 `INSTA_UPDATE=no` | 禁止 CI 自动写入快照 | 阻断 |
| 文档示例/JSON 校验 | 由 `cargo test` 中契约测试与 `check_docs.py` 共同覆盖 | 防止 `--json` 示例漂移 | 阻断 |

说明：

- 不新增外部文档链接服务/网络检查；`check_docs.py` 只检查仓库内相对路径与锚点。
- TUI 真实终端矩阵不进入 CI，按第 4 节手工验证；颜色/宽度/字素簇规则由 headless 快照覆盖。
- CI 不运行 daemon、IPC、插件、Agent/MCP 或外部媒体工具测试（MVP1 非目标）。
- 新增脚本只使用 Python 标准库，避免新的 CI 工具依赖；脚本自身需要单元测试或夹具。

## 2 测试层次

| 层次 | 目标 | 工具/位置 | 主要用例 |
| --- | --- | --- | --- |
| 单元 | 解析、映射、状态、布局、栅格化、退出码 | 各 crate 单元测试 / `cargo test` | 见第 3 节 |
| 契约 | protocol/transport/TUI/CLI 接口语义 | `tests/` + 夹具，不启动真实 TTY | 握手、View 消费、CLI 信封、错误映射 |
| 快照 | Cell Grid、布局、帮助文本、人类/JSON 输出 | `insta` + `TestBackend`/`CliIo` | 120/80/60/40 列、主题、CJK、错误页面 |
| 属性 | 宽度/截断/路径/退出码映射 | `proptest` | 字素簇、截断、路径解析、参数组合 |
| 集成 | 事件循环 + mock backend；CLI + embedded server | 内存通道/`assert_cmd` + 临时工作区 | 打开/搜索/跳转/索引 Job/文件变化 |
| 手工 | 真实终端、输入法、颜色、窄终端矩阵 | 手工清单 + `testing.md` 记录 | 见第 4 节 |

## 3 测试矩阵

### 3.1 transport / policy

| 测试目标 | 场景与输入 | 预期结果/验收 |
| --- | --- | --- |
| 握手协商 | 正常 Hello/Welcome；major 不同；minor 不同；wire schema 不符 | 正常进入 Active；错误码 `protocol.version_mismatch`/对应错误；连接关闭 |
| 原语与能力协商 | required 原语缺失、optional 缺失、required capability 缺失 | required 失败并关闭；optional 降级；缺失项可诊断 |
| 会话状态 | 握手前请求、重复 hello、关闭后请求 | `runtime.handshake_required`/`protocol.invalid_message`/`runtime.session_closed` |
| TerminalProfile/limits | 不同 width/height/color_depth/image_protocol/theme_mode；limits 裁剪 | Welcome 返回一致 limits；client 按 limits 裁剪；超限返回 `protocol.limit_exceeded` |
| 原语目录 | 完整模式与只读检查模式各握手一次，再读取 `runtime.catalog` | 分别为 9+12 与 9+2 个原语，`Welcome.primitives` 与目录的 ID 相同 |
| 请求关联 | 并行请求、乱序响应、重复 RequestId | 按 RequestId 匹配；冲突错误；响应 generation 回传 |
| 请求槽与慢消费者 | 槽上限为 4，提交 4 个普通、Job 与控制请求，等全部回复到达但不读取，再提交；随后逐条取走 | 第 5 个请求立即返回 `runtime.overloaded`，待取回复不超过 4 条；每取走一条释放一个槽，与原语种类无关 |
| 完整回复 | 带 warning 成功回复、`ok=false` 业务错误、服务端 `runtime.timeout` | 均保持 `Ok(reply)`，保留 server `ErrorInfo` 与 warnings，不转为 `Err` |
| 超时与取消 | 本地等待超时、到期瞬间回复到达、通道断开；cancel 在途、回复已到达未取走、已取走、未知 ID | 本地等待/断开返回 `Err(ClientError)`，迟到响应丢弃并释放槽。cancel 在途时返回 `CancelResult`，原请求得到 `runtime.cancelled` 或正常结果；其余三种返回 `runtime.request_not_found` |
| 幂等键 | 重复请求执行中、成功后重试、可重试错误后重试 | `runtime.request_in_progress`/相同 `job_id`/重新执行；容量淘汰语义 |
| Job 订阅竞态 | 任务在 `Accepted` 前、订阅前、订阅后完成；终态后到达旧进度 | client 都得到终态且不倒退，见 [Job 表](transport-policy.md#53-job-表) |
| Job（手动/自动） | 手动 `index.update`/`rebuild` Accepted、进度、完成、失败、取消、未知 Job；自动任务仅经 `index.status.task` | 手动 Job 进会话表且事件/`runtime.job.status` 一致；自动任务无 Job 表、无 `runtime.job.*`，查询/取消返回 `runtime.job_not_found`；终态结果可解码 |
| 订阅/事件 | `Session`/`Workspace`/`Document`/`Job` scope、topic 过滤、同 scope 顺序、事件合并、队列溢出 | 只投递匹配事件；`Session` scope 接收 `resync_required`/`session_closing`；无 `media.*` 事件；溢出保留订阅，任务 3 执行甲，SV-14 和 SV-15 都接入后联调乙，步骤与断言见 [E-15](../server/testing.md#38-e-组跨方向契约与联调) |
| policy | User 允许/未知原语/能力缺失/非 User/未授权 scope | 允许或 `protocol.unsupported_primitive`/`permission.denied`；非 User 对 12 个服务原语全部被拒绝 |
| 错误投影与警告 | `ErrorReport` 多错误、`history.lagged`、`index.pinyin_unsupported` | primary `ErrorInfo` + `details.related`；warnings 独立，pinyin 警告不改变结果 |
| 关闭/排空 | client close 后 server 仍运行；shutdown、分派线程退出、重复关闭、事件溢出后关闭 | close 不释放锁；shutdown 发送 `runtime.session_closing`，溢出时也不丢失；等待中的调用得到 `Disconnected`。锁的结果见 [A-10](../server/testing.md#31-a-组装配与生命周期) |
| 并发 | 分派线程持续发布事件，同时 client 请求、轮询、关闭 | 无死锁；`publish` 不等待 client |

### 3.2 TUI

| 测试目标 | 场景与输入 | 预期结果/验收 |
| --- | --- | --- |
| 事件循环 | 输入/响应/事件乱序、帧预算、消息洪峰 | 输入优先；状态一致；每帧合并绘制；退出恢复 |
| 输入解析 | [键位表](tui-interaction.md#21-默认键位)的每一行、粘贴、组合键、resize、未知序列 | 动作映射正确；同一模式和焦点下无冲突；粘贴不触发快捷键；未知事件忽略 |
| 跳转核对 | 索引落后时的检索命中与反链、元数据命中、大纲版本失配；实体、转义与 Tab 换成等长的其他内容；未收录的命名实体；命中超出片段、末尾被删、多区间缺一段、跨页补齐、翻页时版本变化 | [判定表](tui-interaction.md#62-跳转后的核对)的每一行得到规定结果；所有区间在同一版本核对完整才高亮，缺失部分不误判为一致；提示准确；重新查询后定位正确 |
| 显示安全 | 摘要、标题、路径、外部地址、元数据、错误消息分别含 ESC 序列、BEL、`U+007F`、`U+009B`、`U+202E`、孤立 CR、LF、`U+2028` | `CellGrid` 不含控制字符，替换结果与 render 的夹具一致，高亮不错位，打开文档时仍使用原路径 |
| 链接选择 | 同一行多个链接、折行链接、四种 `kind` | 每个链接都能选中；只有 `Document` 打开文档 |
| 视图状态 | latest/exact、generation、宽度不匹配、版本变化 | 过期响应丢弃；`document.version_mismatch` 重试；滚动/选择夹紧 |
| 事件刷新 | `document.changed`、`workspace.scan_updated`、`index.updated`/`failed`、`runtime.resync_required` | 对应区域失效/重查；文档版本与索引版本独立；resync 不重放 |
| 文件树 | 分页、展开/折叠、扫描覆盖不完整、删除当前文档、数量不变改名触发 `workspace.scan_updated`、分页期间 `scan_updated_at` 变化、清单持续变化、超过 50 000 篇；事件值小于、等于、大于已显示值；只改正文、只改当前文档标题；新元数据先于旧页或晚于更新页到达、首次逐页显示与重试、同修订状态冲突、版本耗尽；resync | 树结构正确；提示覆盖有限；选择回退；改名后刷新；分页从第一页重读且最多重试 3 次；只有事件值更大或 resync 时重新加载；只改内容时没有 `document.list` 请求，当前文档的标题就地更新；旧页不回退标题，旧回复不复活已删除节点，状态冲突只补查一次，版本耗尽后不拼接残页；输入不受影响 |
| 阅读与锚点 | 大纲、反链、链接跳转、目标失败/锚点缺失 | 跳转正确；失败保留当前视图；导航栈正确 |
| 搜索/查找 | 去抖、空结果、截断、错误、`highlights` 为空/多个、`index.pinyin_unsupported` 警告 | 结果顺序保持；按 source_span 跳转；索引不可用区分为错误；警告不影响结果与失败状态 |
| 索引面板 | 首次构建（自动）、手动更新/重建确认、失败保留旧索引、busy、自动任务无取消入口、已接受手动 Job 取消、`runtime.job_not_found` | 自动任务进度来自 `index.status.task`；仅本会话接受且可取消的手动 Job 显示取消入口；错误提示可操作；不重复提交 |
| 布局 | 120/100/80/60/40 列、3/5 行高度、焦点隐藏 | 断点/最小尺寸/焦点回退不变量成立 |
| View 消费/栅格 | ViewLine/Span、空白行、未知 token、`display_width`、诊断 | 按 server 宽度铺格；不重排；fallback 正确 |
| CJK/Unicode | 中文、全角标点、emoji、组合字符、ZWJ、tab、截断 | 对齐/截断不拆字素；无越界 Cell |
| 主题/终端能力 | TrueColor/256/16/Mono、NO_COLOR、OSC11 失败、主题切换 | 颜色降级；修饰保留；切换请求 View；不依赖颜色表达状态 |
| 媒体降级 | 公式/Mermaid/图片作为普通 `LineKind::Text` 行与 `Span` 显示 | `View.media=[]`、无 `media_id`、无媒体事件；不触发额外请求或改变布局 |
| 错误/恢复 | 后端断开、session closing、终端错误、panic hook | 终端恢复；错误提示；退出码由 CLI 映射 |
| 快照 | 固定尺寸/主题/内容组合 | Cell Grid/布局快照匹配；变更说明原因 |

### 3.3 CLI

| 测试目标 | 场景与输入 | 预期结果/验收 |
| --- | --- | --- |
| 参数解析 | 全局选项前后、`--`、未知命令/选项、缺/多参数、`open --json`、`--json-stream` | 用法错误退出码 2；无 JSON 信封；stderr 清晰 |
| `init` | 空目录、已有配置、已有 `.mdctrl`、嵌套根、schema 错误、写失败 | 幂等保留已有字节；创建/跳过项正确；错误码/退出码正确 |
| `open` | 正常 TUI launch、缺少路径、非法路径、`--pane` 非法、锁冲突、会话断开、终端错误 | 参数错误 2；路径/工作区错误 3；会话断开 4；终端错误 1；锁释放 |
| `search` | 中文两字/多字、空结果、`--path` 前缀、limit 边界、索引缺失、`index.pinyin_unsupported` 警告 | 结果/字段与协议一致；空结果 0；`index.unavailable` 4；顺序保持；警告不改变 `ok` 与退出码 |
| `find` | 模糊路径、分页截断、`--path`、索引缺失、`index.pinyin_unsupported` 警告 | 结果顺序；空结果 0；索引不可用 4；警告不改变 `ok` 与退出码 |
| 索引等待 | 全新工作区、构建失败、超出 30 s、索引落后；回复与状态之间提交新版本；版本持续领先；重新查询或状态查询失败 | 与 [cli.md](cli.md#24-mdctrl-search-query) 的结果表一致；总时限不因重试延长；核对阶段所有请求与退避合计最多 2 s，受 30 s 总时限约束，版本不同时在预算内重查，最多 5 次；失败时输出最后一次成功的结果并提示 |
| 显示安全 | 同 TUI 的输入，人类可读输出、stderr 与 `--json` | stdout 与 stderr 的文本不含控制字符，每个结果占一行；JSON 解码后为原文 |
| 信号 | 等待期间、TUI 运行中置位中断标志；依赖获批后发送真实信号 | 终端恢复、锁释放、退出码 130；第二次信号立即退出 |
| `status` | 未初始化、正常、索引状态 `missing`/`error`、workspace 错误、`index.pinyin_unsupported` 警告 | 工作区/索引字段完整；错误码/退出码正确；执行前后工作区文件不变，不建立索引库与历史库；警告保留且不改变退出码 |
| JSON 信封 | 成功、协议错误、warnings（含 `index.pinyin_unsupported`）、TTY/非 TTY、`--quiet`/`--verbose` | 单对象、字段稳定；stdout/stderr 分离；warnings 不改变退出码 |
| 退出码映射 | 工作区/数据/协议/内部/中断/用法 | 与 [cli.md](cli.md#33-退出码) 映射一致 |
| 生命周期与超时 | 服务端 `runtime.timeout`、本地等待超时、断线、SIGPIPE、锁释放、无临时文件残留；`client.close` 失败、清理步骤失败、线程超时 | 首次成功前，服务端超时保留 `Ok(reply)` 的 error/warnings 与退出码 4；本地等待超时 `Err(ClientError::Timeout)` 合成带 `details.origin="client_wait"` 的 `ErrorInfo`/退出码 4；不泄漏临时目录；锁与退出码符合 [`finish` 的情形表](cli.md#43-执行流程)，只有线程超时时锁保留到进程退出 |
| 进程集成 | `assert_cmd` + 临时工作区：`init → search/find/status`；`open` TUI 通过 fake terminal/脚本 | 真实二进制行为与单元契约一致 |

### 3.4 跨模块契约

- **手写夹具**：TUI `Backend` 测试使用内存后端，响应/事件由固定 protocol DTO 构造；不依赖真实 server 实现。
- **embedded 集成**：CLI 测试启动真实 embedded server，使用临时工作区与少量 Markdown 夹具；断言协议响应、输出与退出码。
- **协议夹具复用**：与 protocol/foundation 共享枚举/View/search 夹具；不复制不同版本的 DTO 定义。
- **跨方向契约**：三个方向共同依赖的契约及其用例、失败判定和落地任务见 [server 测试设计](../server/testing.md#39-跨方向契约的归属)，编号相同，不在此重复定义。
- **接口确认**：枚举 wire 值按 [#19](https://github.com/Field-888/mdctrl/issues/19) 结论固化；[#23](https://github.com/Field-888/mdctrl/issues/23) 的 clients 项 P1/P2/P5/P7/P9 纳入契约与集成测试。
- **foundation 对齐**：MVP1 媒体按普通 `ViewLine` 降级文本处理（`View.media = []`、无 `media.*` 事件）；订阅 scope 使用 `Session`/`Workspace`/`Document`/`Job`，不订阅 `Index`/媒体 scope；平台基线为 Ubuntu-24.04 LTS。

## 4 手工验证矩阵

| 维度 | 取值 |
| --- | --- |
| 终端 | Ubuntu-24.04 LTS 终端、tmux |
| 宽度 | 120、100、80、60、40 列 |
| 颜色 | TrueColor、256、16、无色；`NO_COLOR` |
| 背景 | 深色、浅色、未知（OSC11 超时） |
| 输入 | 中文输入法、粘贴、组合键、resize、Ctrl+C |
| 内容 | GFM 段落/标题/列表/引用/表格/代码、frontmatter、公式/Mermaid/图片降级文本、断链/诊断 |
| 搜索 | 中文两字/多字、长查询、无结果、截断、索引缺失/重建中 |
| 索引 | 首次构建、更新、重建、取消、失败后旧索引回退 |

手工步骤按 [MVP1 代表性演示流程](../../README.md#6-验收标准) 执行：使用 `ef59ab8`
的干净副本，`mdctrl init`、`mdctrl open docs/README.md`，分别通过文件树、文件名查找、
中文检索打开 `docs/devPlan.md`，沿链接到 `docs/devMode.md`，反链与导航栈返回，缩窄
到 40 列后退出，最后运行 `mdctrl search`、`find`、`status` 的文本/JSON 输出。结果、
环境与程序版本记录到阶段 `testing.md`（由阶段 manager 汇总）。

## 5 验收标准与证据

| 验收项 | 通过标准 | 证据 |
| --- | --- | --- |
| 客户端端到端 | 完成“找—读—跳转”演示 | CLI 集成测试 + TUI mock 集成 + 手工记录 |
| 工作区初始化 | `init` 幂等；已有配置/标识不变；锁与路径错误可处理 | CLI 集成测试、fixture |
| 中文搜索与查找 | 两字/多字召回与定位；`find` 稳定顺序；显式启用 `pinyin` 返回 `index.pinyin_unsupported` 警告且不影响退出码 | 协议夹具 + CLI/TUI 集成测试 |
| 索引与刷新 | 文件增删改刷新；增量/重建一致；失败保留旧索引；busy/监听失败降级 | transport/Job 测试 + CLI/TUI 集成 |
| 链接/大纲/反链/导航 | 正文链接、锚点、反链、大纲与命中定位；导航栈可返回 | TUI 交互契约/集成测试 |
| 布局与 CJK | 40–120 列可读；中文/全角/emoji/组合字符对齐；颜色降级 | TUI 快照 + 手工矩阵 |
| CLI | 命令、参数、JSON、退出码符合 [cli.md](cli.md) | `assert_cmd` 契约测试 + 快照 |
| CI 与文档 | fmt/clippy/test/doc、文档链接检查、MSRV 通过；阶段设计/测试记录一致 | CI 日志、`testing.md` |

## 6 测试数据与夹具

- **最小工作区**：`mdctrl.toml` + 两篇互链 Markdown；用于 `init`/`status`/`open`。
- **中文与特殊 Unicode**：中文两字/多字、CJK 标点、emoji、组合附加符、ZWJ、全角字母、
  长路径、长代码行、表格。
- **控制字符**：与 foundation 的 K-06、server 的 F11 使用相同的字符集合，不另行定义替换结果。
- **链接与锚点**：正文链接、heading anchor、反链、断链、未解析链接、空文档、仅
  frontmatter 文档、畸形 Markdown。
- **索引/扫描**：首次缺库、可读旧库、重建中、重建失败、覆盖缺口（不可读目录由测试
  server/服务夹具模拟）、`index.busy`。
- **CLI 输出**：固定 help/人类输出/JSON 快照；时间/版本/ID 归一化；错误路径夹具。
- **协议夹具**：与 protocol implementation 用例共享类型形状，禁止复制一份不一致的
  枚举定义；枚举 wire 值使用 `snake_case`。

## 7 失败处理与报告

- 测试失败时保留 stderr、退出码、快照 diff 与最小复现；不打印密钥、绝对个人路径或
  完整文档内容到 CI 日志；
- 快照更新必须人工审阅并在 PR 说明原因；CI 设置 `INSTA_UPDATE=no`；
- 临时工作区/锁/日志在测试结束清理；泄漏文件导致失败；
- 阶段末记录测试命令、环境、提交号与结果到 `docs/MVP1/testing.md`；阻断级缺陷关闭
  前不进入阶段完成。

## 8 任务对应

测试任务按 [tasks.md](tasks.md#2-开发任务拆分) 分阶段实现；每个任务 PR 必须包含对应
单元/契约测试，跨模块接口在任务完成前补齐契约测试。
