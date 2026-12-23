# clients 开发任务拆分与风险

> 文档状态：评审中 · 最后复核：2026-12-23

> 将 clients 阶段设计拆成可独立实现、测试和验收的任务；依赖与待确认事项通过 Issue 跟踪。

**负责人**：silkage15

**相关文档**：[clients 设计入口](README.md) · [跨模块接口](interfaces.md) · [transport 与 policy](transport-policy.md) · [TUI 设计](tui.md) · [TUI 交互](tui-interaction.md) · [TUI 渲染](tui-rendering.md) · [CLI 设计](cli.md) · [CI 与测试](ci-testing.md) · [MVP1 总体规划](../../README.md) · [开发模式](../../../devMode.md)

## 1 实现前提

设计 Issue 已确认，编码前仍需完成：

1. 依赖方案 [#17](https://github.com/Field-888/mdctrl/issues/17) 已确认：按 workspace 统一版本与 feature 加入，测试依赖仅作为 `dev-dependencies`；
2. server 嵌入式入口与接口 [#18](https://github.com/Field-888/mdctrl/issues/18) 已确认：`mdctrl-server` 根导出 `EmbeddedClient` 等入口，字段与生命周期见 [server 装配设计](../server/assembly.md)；
3. 枚举 wire 值 [#19](https://github.com/Field-888/mdctrl/issues/19) 已确认：固定枚举 wire 使用 `snake_case`；
4. server/foundation 阶段设计接口按 #22/#23 确认；clients 已确认 P1/P2/P5/P7/P9，结论见 [interfaces.md](interfaces.md#5-跨方向确认结果)；
5. 不新增 crate；不改协议语义；初始扫描与索引在后台运行，握手不等待它们完成；MVP1 平台基线为 Ubuntu-24.04 LTS；`libsimple` 仅在 SV-09 独立验证通过并获人工确认后加入 workspace；
6. [README 第 5.1 节](README.md#51-待确认事项)的公共 API 与协议语义在使用它们的任务开始前确认；`signal-hook` 依赖已于 2026-12-24 确认并接入 `mdctrl-cli`。

## 2 开发任务拆分

| 顺序 | 任务与目标 | 实现范围 | 前置依赖 | 测试与验收 |
| --- | --- | --- | --- | --- |
| 1 | **依赖与模块骨架**：加入已批准依赖，建立 TUI/CLI/server transport/policy 模块与编译边界 | workspace `Cargo.toml`、各 crate `Cargo.toml`、`src/mod.rs` 骨架 | #17 已确认、#18 已确认 | `cargo check --workspace`；`cargo clippy --workspace --all-targets -- -D warnings`；依赖许可证与体积基线记录，核实 `signal-hook` 与 crossterm 共用同一版本 |
| 2 | **policy 与 embedded 会话**：实现 principal、能力目录、授权、握手、会话状态、请求关联/取消/幂等、会话端点与关闭、`request_wait` 完整回复与手动 Job 表 | `mdctrl-server/src/policy/*`、`transport/{embedded,session,request,job,error}.rs` | 1、SV-01 第一次合并的 `dispatch` 契约、FD-02、#23 P2/P9 | 用内存 `ServerCore` 替身测试握手/协商/目录/请求/Job/policy；请求槽与慢消费者、取消的四种情形；与 SV-03 合并时执行 E-04、E-12、E-14、A-15；`Ok(Reply)`/`Err(ClientError)` 与两类超时区分；`runtime.*` 错误映射 |
| 3 | **订阅与事件投递**：订阅表、`ServerEvent` 包装、scope/topic 过滤、有界队列、合并、溢出发 resync | `transport/{subscription,event}.rs`、`embedded.rs` | 2、#23 P7 | 事件过滤/顺序/合并/溢出/resync/关闭测试；E-03 的 transport 部分与 E-15 甲（内存队列）；`workspace.scan_updated` 数量不变改名与分页刷新测试；无事件泄漏 |
| 4 | **CLI 基础与 init/status**：手写参数解析、`CliIo`、JSON 信封/退出码、`init_workspace` 接入、`status` 查询、embedded client 启动/关闭 | `mdctrl-cli/src/{cli,app,client,error,output}/*`、`signal.rs`、`commands/{init,status}.rs` | 1–3、FD-03、SV-02、SV-03、#23 P2/P5。`status` 另需 SV-04（`workspace.status`）、SV-10（`index.status`）与 `StartupMode` 确认；信号注册依赖 `signal-hook` 已确认接入 | 参数/信封/退出码快照；`init` 幂等/嵌套根；`status` 只读、字段与拼音警告；中断标志与退出码 130；服务端/本地超时输出区分（E-12 的 CLI 部分）；`finish` 各情形的锁与退出码；输出的显示安全 |
| 5 | **TUI 基础框架**：终端探测与恢复、同步事件循环、输入解析/模式、Cell Grid/主题/CJK、三栏/响应式布局 | `mdctrl-tui/src/{app,event,input,terminal,theme,state,pane,raster,testkit}*` | 1（依赖已确认）、FD-03（View 与各域 DTO）。宽度与控制字符夹具来自 FD-10、FD-12，未完成时先用手工夹具 | 无 TTY 事件循环；输入映射；布局/主题/CJK/宽度属性与快照测试；`sanitize` 的属性测试与 K-06 |
| 6 | **TUI 文件树与文档阅读**：`document.list`、`document.view`、`document.outline`、`document.backlinks`、View 缓存、generation/失效刷新 | `state/{tree,view,context,navigation}.rs`、`pane/{file_tree,document,context,status}.rs` | 3、5、SV-05、SV-06、SV-13（反链）、SV-14（刷新）、#23 P7 | 打开/滚动/缓存/宽度变化/大纲/反链/链接选择/导航栈契约与集成测试；E-05、E-09；`scan_updated` 改名刷新与分页重读 |
| 7 | **TUI 搜索、查找与索引面板**：`search.query`/`search.find`、命中跳转、去抖/过期、`index.status/update/rebuild`、自动/手动任务展示与降级 | `state/{search,index}.rs`、`pane/overlay.rs`、事件分发 | 6、SV-11、SV-12、SV-15、SV-16、#23 P5/P9 | E-13、S-19 的界面部分；两字/多字搜索、高亮映射与跳转核对、截断、空结果、拼音警告、索引不可用/busy/重建失败、自动任务无取消入口、手动 Job 取消与 resync 测试 |
| 8 | **CLI open/search/find 与 TUI 适配**：`CliBackend` 实现 `Backend`，`open` 生命周期、`search`/`find` 查询与人类/JSON 输出 | `mdctrl-cli/src/tui_backend.rs`、`wait.rs`、`path.rs`、`commands/{open,search,find}.rs`、`output/human.rs` | `search`/`find`：4、SV-11、SV-12，E-17 的端到端部分另需 SV-15；`open`：4–7；#23 P2/P5 | E-07、E-16、E-17；`assert_cmd` 进程测试；冷启动等待、过期索引提示与前缀规范化；`open` 退出码/锁释放；搜索/查找 JSON 与分析输出快照；警告与超时区分 |
| 9 | **错误、降级与性能收敛**：统一错误映射、`protocol.limit_exceeded`/`runtime.overloaded` 退避、媒体降级文本、健康入口占位、窄终端/大文档性能 | 各模块错误路径、缓存/去抖/每帧上限、`testkit` | 2–8 | 错误/恢复测试；40/60/80/120 列与颜色矩阵；无泄漏/无 panic；性能基线记录 |
| 10 | **CI、文档与验收**：新增 `check_docs.py`、CI 步骤/快照策略、测试矩阵落地、阶段 `testing.md` 证据与演示 | `.github/workflows/ci.yml`、`scripts/check_docs.py`、tests、`docs/MVP1/testing.md`（阶段 manager 汇总） | 1–9 | fmt/clippy/test/doc、CLI/文档检查、MSRV CI 通过；按 [ci-testing.md](ci-testing.md#5-验收标准与证据) 完成验收 |

任务边界说明：

- 每个任务的测试与实现同 PR 提交；不把后续任务的失败路径留到阶段末；
- 任务 2/3 的 transport 与 policy 属于 `mdctrl-server`，但由 clients 主责。它们与 SV-03
  互相依赖：双方以 SV-01 固定的 `dispatch` 类型为界，各用内存替身开发，再合并联调；
- `SV-xx` 见 [server 任务拆分](../server/tasks.md#3-任务总表)，`FD-xx` 为 foundation 的开发
  任务。含 CLI 或 TUI 的跨方向用例随任务 4、6、7、8 执行，不推迟到任务 10；
- 任务 4 的 `init`、参数与信封不依赖 SV-04 与 SV-10，可以先合并，`status` 在两者完成后补上；
- `search` 与 `find` 不依赖 TUI，可以在任务 5～7 之前合并，尽早验证完整的检索链路；
- 任务 7 的索引操作只在 TUI 提供；CLI `index` 属于 MVP2，不提前实现；
- 任务 10 的 `testing.md` 汇总由阶段 manager 负责，本方向提供命令、环境、提交号与
  证据链接。

## 3 建议 PR 顺序

```text
PR-1  依赖与模块骨架、policy/transport 基础与握手
PR-2  订阅/事件/Job 与错误投影
PR-3  CLI 基础、init/status、信号、输出与退出码
PR-4  CLI search/find、冷启动等待与前缀规范化
PR-5  TUI 终端/事件循环/布局/栅格化与快照
PR-6  TUI 文档阅读、文件树、大纲/反链/导航
PR-7  TUI 搜索/索引面板与事件刷新
PR-8  CLI open 与 TUI 适配
PR-9  CI/文档检查、性能与验收收敛
```

PR 之间保持 `mvp/1-reading-search` 可构建；新增依赖按 #17 的确认结论与 workspace
feature 规则引入，不临时扩大依赖范围。

## 4 风险与待确认事项

| 风险/待确认 | 影响 | 缓解/跟踪 |
| --- | --- | --- |
| 新增依赖体积与 feature 影响 | TUI 二进制/构建体积 | [#17](https://github.com/Field-888/mdctrl/issues/17) 已确认；任务 1 建立 `cargo bloat`/release 基线并裁剪 feature |
| 新增公共 API 与协议语义尚未确认 | `status` 只读、前缀、高亮、文件树分页 | 列于 [README 第 5.1 节](README.md#51-待确认事项)，未确认前不开始对应任务 |
| `signal-hook` 接入与信号测试 | 外部信号到达时终端与锁的清理 | 已确认并接入 `signal-hook 0.3`（2026-12-24）；`install_signals` 注册 SIGINT/SIGTERM 与第二次信号立即退出，子进程真实信号测试随任务 4 命令流程补充 |
| 大工作区首次检索超过 30 s | CLI 无法一次完成首次建库 | 提示用 `mdctrl open` 建库；MVP1 不增加 `index` 命令 |
| `request_wait` 返回语义与两类超时混淆 | CLI 错误输出、脚本退出码 | [#23](https://github.com/Field-888/mdctrl/issues/23) P2 已确认：合法回复返回 `Ok(reply)`，本地等待超时/断开返回 `Err(ClientError)`；CLI 测试覆盖服务端超时与本地等待超时 |
| 拼音配置警告被误当错误 | 搜索/查找/status 失败或退出码变化 | [#23](https://github.com/Field-888/mdctrl/issues/23) P5 已确认：`index.pinyin_unsupported` 为通用 warning，仍按原文匹配，不改变 `ok`/退出码 |
| `EventScope::Document` 单路径订阅与文件树刷新 | 当前文档/树刷新遗漏 | TUI 在切换文档时更新订阅；[#23](https://github.com/Field-888/mdctrl/issues/23) P7 已确认：`workspace.scan_updated` 覆盖数量不变改名、250 ms 合并，TUI 重新读取清单，次数与间隔有上限 |
| 自动任务误入会话 Job 表或误显示取消入口 | 自动建库取消失败/误报错 | [#23](https://github.com/Field-888/mdctrl/issues/23) P9 已确认：自动任务只通过 `index.status` 展示进度，`runtime.job.status`/`cancel` 返回 `runtime.job_not_found`；仅本会话已接受且可取消的手动 Job 显示取消入口 |
| foundation PR #24 的媒体/订阅边界 | 媒体展示与订阅范围 | 已对齐：`View.media=[]`，媒体按普通 `LineKind::Text` 显示，无 `media.*` 事件；MVP1 订阅 `Session`/`Workspace`/`Document`/`Job` scope |
| 终端 ambiguous-width/emoji 宽度差异 | 本地 UI 对齐、CJK 测试不一致 | 与 foundation 共用宽度夹具；文档宽度始终用 server `display_width`；高风险字符提供测试与回退 |
| `max_view_lines=500` 与超大视口 | 大终端/小窗格请求被拒 | 按 `Welcome.limits` 裁剪视口高度；`protocol.limit_exceeded` 缩小高度重试 |
| 首次索引构建与打开文档时序 | 打开慢/搜索暂不可用 | 按路径打开不等索引；文件树可用；`index.unavailable`/`index.busy` 区分展示；测试覆盖 |
| 文件监听事件洪峰/乱序 | 刷新抖动、旧结果覆盖新结果 | 去抖、每帧消息上限、generation/版本丢弃；`runtime.resync_required` 重查 |
| TUI 终端恢复失败/panic | 终端损坏 | 统一 RAII 恢复、panic hook、信号路径、测试终端错误；手工矩阵 |
| 新增文档链接检查脚本 | CI 维护成本 | 使用 Python 标准库、仅检查相对链接/锚点；脚本带夹具测试 |
| 手工验收依赖真实终端 | 自动化覆盖不完全 | 自动化覆盖规则/快照/进程；真实终端按 [ci-testing.md](ci-testing.md#4-手工验证矩阵) 记录到 `testing.md` |

## 5 完成定义

- 第 2 节 10 个任务按顺序完成并在 `mvp/1-reading-search` 可构建、可测试；
- [clients 设计入口](README.md#6-验收对应) 与 [ci-testing.md](ci-testing.md#5-验收标准与证据)
  的验收项全部有测试/手工证据；
- 新增依赖、接口、wire 值与 #23 跨方向决策确认结果已写回设计/接口文档，Issue 关闭或明确延期；
- 阶段 `testing.md` 记录自动化命令、结果、提交号与手工验证证据；
- MVP1 验收演示“找—读—跳转”在干净副本 `ef59ab8` 上通过，无阻断级缺陷。
