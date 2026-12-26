# MVP1 接口骨架交接说明

> 说明公共接口骨架中哪些已经实现、哪些是临时实现，以及三个方向从哪里接手。接口约定以 [interfaces.md](interfaces.md) 和各方向设计为准，本文不修改设计，也不代表任何任务或验收已经通过。

## 1 接手位置

| 负责人 | 目录 | 第一项工作 |
| --- | --- | --- |
| Field-888 | `mdctrl-protocol`、`mdctrl-core`、`mdctrl-render`、`mdctrl-server/src/media/` | 按 FD-01～FD-07 的测试要求复核 protocol 与 core，然后做 FD-08，接入 comrak |
| ylgd0915 | `mdctrl-server/src/` 下的 `dispatch/`、`assembly/`、`util/` 与各业务模块 | SV-01～SV-08、SV-10～SV-17 已实现。SV-18 已完成历史故障恢复与检索复测，clients 已合入，下一步做四种宽度的真实界面联调与 E 组复测 |
| silkage15 | `mdctrl-server/src/transport/`、`policy/`，`mdctrl-tui`，`mdctrl-cli`，CI | clients 第二轮任务 4、6、7、8 已接入真实 server 联调；任务 6/7 收尾与任务 9/10 已在 `feat/1-clients` 完成，待联调反馈 |

以下文件由多方使用，修改前先与受影响的一方确认，并单独提交：

- 根 `Cargo.toml`：新增依赖先取得批准。`Cargo.lock` 出现冲突时由 Cargo 重新生成。
- `mdctrl-server/src/lib.rs`：公共 API 只在这里导出。`dispatch`、`transport` 与 `policy` 不公开。
- `mdctrl-server/src/dispatch/`：transport 与分派线程共用类型的唯一定义处，修改需要 ylgd0915 与 silkage15 共同确认。

## 2 接口映射

“实现”表示行为已完成，“部分”表示只有一部分行为可用，“签名”表示类型与签名已确定、调用会明确失败或尚无调用方。测试路径省略 `crates/mdctrl-` 前缀。

| 编号 | 定义 | 状态 | 测试 |
| --- | --- | --- | --- |
| FS-01、FS-02、FS-04 | `protocol/src/base/`、`ids.rs`、`value.rs`、`validate.rs`、`runtime/` | 实现 | `protocol/tests/contract.rs` 与单元测试 |
| FS-03 | `protocol/src/registry.rs`、`codec.rs`、`domain/` | 实现 | 同上，`server/src/assembly/catalog.rs` |
| FS-05 | `core/src/workspace/` | 实现 | `core/tests/domain.rs`、`config.rs` |
| FS-06、FS-07、FS-09 | `core/src/document/`、`history/`、`error.rs` | 实现 | `core/tests/domain.rs` |
| FS-08 | `core/src/bus/` | 实现 | `core/tests/bus.rs` |
| FS-10 | `render/src/parse/`、`doc_model/` | 签名 | `render/tests/pipeline.rs`、`server/src/media/mod.rs` |
| FS-11 | `render/src/source/` | 部分，命名实体见 FD-08 | `render/tests/source.rs` |
| FS-12 | `render/src/layout/`、`view/` | 视口投影与反查已实现，布局为签名 | `render/tests/pipeline.rs`、`server/src/media/mod.rs` |
| FS-13 | `render/src/keys.rs` | 实现 | `server/src/media/mod.rs` |
| FS-14、SX-07 | `server/src/media/mod.rs` | 实现文本占位，降级诊断随 FD-10 | 同文件 |
| FC-01、FC-02 | `protocol/src/runtime/`、`domain/`、`base/error.rs` | 实现 | `cli/src/tui_backend.rs`、`tui/src/backend.rs` |
| FC-03、FC-04、FC-06 | `protocol/src/domain/view.rs`、`base/range.rs`、`domain/search.rs` | 实现：TUI 栅格化、显示安全、检索/反链跳转完整核对、元数据命中切换与链接分组已实现 | `tui/src/raster/`、`tui/src/state/jump.rs`、`tui/src/links.rs`、`tui/src/event.rs` |
| FC-05、FC-07 | 无 | 实现（clients 4、5） | `tui/src/raster/width.rs`、`tui/src/event.rs`、`cli/src/output/sanitize.rs` |
| SC-01 | `server/src/assembly/start.rs`、`options.rs`，`workspace/` | 实现 | `server/tests/public_api.rs`、`cli/tests/public_contract.rs`、`server/src/workspace/tests.rs` |
| SC-02、SC-03 | `server/src/assembly/start.rs`，目录在 `catalog.rs` | 实现，`Full` 与 `Inspect` 都可从公共入口启动 | `server/tests/public_api.rs`、`server/src/assembly/session_tests.rs`、`workspace_tests.rs`、`catalog.rs` |
| SC-04、SX-08 | `server/src/assembly/shutdown.rs`、`transport/mod.rs`、`logging/` | 实现，包括线程、`server.json`、日志与工作区锁 | `server/src/logging/tests.rs`、`server/src/assembly/session_tests.rs`、`tests.rs`、`workspace_tests.rs`、`transport/tests.rs` |
| SC-05 | `server/src/transport/` | 实现 | `transport/tests.rs`、`server/src/assembly/session_tests.rs` |
| SC-06、SC-07、SC-09 | `server/src/transport/embedded.rs`、`endpoint.rs` | 实现 | `transport/tests.rs`、`server/src/assembly/session_tests.rs`、`cli/tests/public_contract.rs` |
| SC-08、SX-04 | `server/src/policy/mod.rs` | 实现，已由会话调用 | 同文件，`server/src/assembly/session_tests.rs` |
| SC-10 | `server/src/dispatch/error.rs` | 实现 | 同文件 |
| SC-11 | `server/src/workspace/service.rs` | 实现，包括配置重载失败的说明，以及 `history.lagged` 与 `index.pinyin_unsupported` 警告 | `server/src/assembly/session_tests.rs`、`workspace_tests.rs` |
| SC-12 | `server/src/document/`，监听与对账在 `server/src/workspace/` | 实现 | 同上，`server/src/assembly/watch_tests.rs` |
| SC-13 | `server/src/document/`、`model/`、`view/`、`history/`、`assembly/pipeline.rs` | 实现。目标的模型不在缓存、索引也没有同一内容时，跨文档锚点不核验 | 同上，`server/src/assembly/pipeline_tests.rs`、`view_tests.rs`、`history_tests.rs`、`server/src/view/tests.rs`、`server/src/history/` |
| SC-14 | DTO 与描述符在 `protocol/src/domain/`，服务在 `server/src/document/`，链接图在 `server/src/index/links.rs` | 实现 | 协议往返测试，`server/src/assembly/workspace_tests.rs`、`link_tests.rs`、`update_tests.rs`、`server/src/index/links_tests.rs` |
| SC-15 | `server/src/index/` 的 `search.rs`、`query.rs`、`snippet.rs`、`find.rs` | 实现 | `server/src/index/search_tests.rs`、`find_tests.rs`、`server/src/assembly/search_tests.rs` |
| SC-16 | `server/src/index/` | 实现 | `server/src/index/`、`server/src/assembly/index_tests.rs`、`update_tests.rs`、`rebuild_tests.rs`、`failure_tests.rs`、`session_tests.rs` |
| SC-17 | `cli/src/error.rs`、`tui/src/backend.rs` | 实现；`CliBackend` 已由脚本化与真实 server 会话测试覆盖 | `cli/src/error.rs`、`cli/tests/cli.rs`、`cli/src/commands/open.rs`、`tui/src/backend.rs` |
| SX-01 | `server/src/transport/mod.rs` 的 `start` | 实现 | `transport/tests.rs`，用内存 `ServerCore`；`server/src/assembly/session_tests.rs`，用真实分派线程 |
| SX-02 | `server/src/dispatch/core.rs`、`context.rs`，分派线程在 `assembly/runtime.rs` | 实现，已由会话调用 | 同上，`server/src/assembly/tests.rs` |
| SX-03 | `server/src/assembly/catalog.rs`、`route.rs` | 实现 | `server/src/assembly/catalog.rs`、`tests.rs` |
| SX-05、SX-06 | `server/src/dispatch/event.rs`、`context.rs` | 实现，Job 的运行、进度、取消与终态已由 `index.update` 与 `index.rebuild` 使用 | `transport/tests.rs`、`server/src/assembly/session_tests.rs` |

`Backend` 与 TUI 入口在 `tui/src/backend.rs`、`app.rs`。`CliBackend` 在 `cli/src/tui_backend.rs`，请求、回复与事件的映射已实现，并由 `cli/src/commands/open.rs` 的真实 server 会话测试与 `cli/tests/cli.rs` 的真实进程测试复核。

测试替身：`server/src/dispatch/testing.rs` 提供内存 `ServerCore` 与回复、事件、Job 记录器，`tui/src/testkit.rs` 提供脚本化后端与内存终端。`server/src/assembly/session_tests.rs` 使用真实 transport、分派线程与工作区锁，部分用例以测试服务代替业务服务。以上都只在单元测试中编译，使用替身的用例通过不代表真实联调通过。

## 3 临时实现

代码中用 `Placeholder` 标出：

| 位置 | 当前行为 | 替换任务 |
| --- | --- | --- |
| `render/src/source/text.rs` | 只解码数字实体和少量命名实体，其余按原文保留 | FD-08 |
| `render/src/parse/mod.rs` | 检查大小与源码后返回 `ParserFailure` | FD-08 |
| `render/src/doc_model/mod.rs` | 只接受无内容的文档 | FD-09 |
| `render/src/layout/mod.rs` | 只接受无内容的模型 | FD-10 |

CLI 已无占位实现；`init`/`status`/`search`/`find`/`open` 均已接入真实 server。clients 相关的 `ServerSession` 临时项已清理；`mdctrl-tui` 的 `input`/`pane`/`raster`/`theme` 与 `server/src/policy/mod.rs` 仍有少量 `allow(dead_code)`，用于仅供单元测试或后续任务使用的内部项，接通后按编译器提示清理。

## 4 待确认与后续补充

需要双方确认：

- **Job 失败事件（已确认）**：`runtime.job.failed` 保持只携带 `JobInfo`，不扩展协议字段；失败详情从 `index.failed` 或 `IndexStatus.last_error` 获取，无法确认错误归属当前任务时 TUI 只提示任务失败。Field-888 在 #33 描述中确认，silkage15 与 ylgd0915 一致，详见 [interfaces.md 8.4](interfaces.md#84-设计歧义与文档差异)。
- **事件 topic 前缀**：core 长期文档与 P4 不一致，代码按 P4 实现。

由各方向补充：

- clients 4/5：`TerminalIo` 的 `poll`/`draw`/`set_cursor`/`capabilities`、主题、输入与栅格化已随 `c45cab8` 合入；CLI 通过 `report_to_error_info` 映射服务端错误，不依赖 `ErrorReport` 公开导出。
  - clients 6/7/8：任务 8 的 CLI `open` 与 TUI 真实 server 联调已接通，真实会话与进程级测试见 `cli/src/commands/open.rs`、`cli/tests/cli.rs`；任务 6/7 收尾已完成：完整 `JumpCheck` 区间核对、元数据命中切换、反链目标核对、链接分组与边缘翻页、50,000 篇截断与文件树重启上限，见 `tui/src/state/jump.rs`、`tui/src/links.rs`、`tui/src/event.rs`；GAP-01 `open` 伪终端中断/挂断与 GAP-03 配置热加载回归测试已补齐，见 `cli/tests/open_hang.rs`、`tui/src/event.rs`。
- clients 9/10：只读 DocumentView/Search 在 `runtime.timeout`/`runtime.overloaded`/`busy` 下保留旧内容并延迟重试一次，`protocol.limit_exceeded` 缩小搜索分页后重试；`history.lagged` 警告显示期间每 5 s 查询 `workspace.status` 并在恢复后清除；补齐 resize 50 ms 合并、40～120 列与颜色矩阵、媒体降级文本与健康占位测试；新增 `scripts/check_docs.py`（含 `--self-test`）、CI 文档检查/版本 smoke/MSRV 1.92 独立 job，release 体积基线 12,008,048 B（约 11.45 MiB）。
- clients 10：固定语料用例已决定纳入 CI，工作流使用完整历史 checkout，并单独运行 `the_fixed_corpus`（ignored）用例，见 `.github/workflows/ci.yml`。

embedded 握手与请求、事件、会话关闭与锁已用真实 transport 联调，包括 E-04、E-12、E-14 与 A-15 的 server 部分。`index.update` 与 `index.rebuild` 的 Job 事件、取消与溢出后的重新同步也已联调，包括 E-03、E-13 的 server 部分与 E-15 乙。`start_embedded` 的 `Inspect` 与 `Full` 模式均已开放；CLI 全部命令与 TUI `CliBackend` 已接入真实 server，进程测试覆盖真实工作区的 `init`、`status`、`search`、`find`、`open`、锁冲突与锁释放。

## 5 依赖

| 依赖 | 用途 | 许可证 |
| --- | --- | --- |
| `serde` 1 | 协议类型序列化 | MIT OR Apache-2.0 |
| `serde_json` 1 | JSON codec | MIT OR Apache-2.0 |
| `thiserror` 2 | 库错误类型 | MIT OR Apache-2.0 |
| `ignore` 0.4 | 扫描目录与匹配忽略规则 | Unlicense OR MIT |
| `rusqlite` 0.44，`bundled`、`hooks` | 历史库与索引库，随程序静态编译 SQLite，构建需要 C 编译器。`hooks` 用于中断超时的查询 | MIT |
| `libsimple` 0.10.3，不带默认 feature | 索引的中文分词，构建需要 `patch`、`cmake`、`make` 和 C++14 编译器，运行时链接 libstdc++ | MIT |
| `notify` 8.2 | 文件监听 | CC0-1.0 |
| `nucleo-matcher` 0.3，只开 `unicode-casefold`、`unicode-normalization` | 文件名模糊匹配 | MPL-2.0，发行时保留声明 |
| `sha2` 0.11 | 内容指纹与 WorkspaceId | MIT OR Apache-2.0 |
| `toml` 1.2 | 读取配置与 `meta.toml` | MIT OR Apache-2.0 |
| `tracing` 0.1、`tracing-subscriber` 0.3 | 日志 | MIT |
| `ratatui` 0.30 | 终端后端与缓冲区适配 | MIT |
| `crossterm` 0.29 | 终端原始模式、输入事件与恢复 | MIT |
| `unicode-width` 0.2 | 本地 UI 文本宽度与 Cell 计算 | MIT OR Apache-2.0 |
| `unicode-segmentation` 1 | 字素簇切分与组合字符处理 | MIT OR Apache-2.0 |
| `signal-hook` 0.3 | SIGINT/SIGTERM 处理与有序关闭 | MIT OR Apache-2.0 |

开发依赖：`insta`（Apache-2.0）、`proptest`（MIT OR Apache-2.0），仅用于测试构建。`libsimple` 使 release 程序增大约 866 KB；clients 第一轮记录 release 体积基线为 341 KiB；合并 server 依赖后，任务 9/10 在 Ubuntu 24.04 LTS（WSL2，Rust 1.100.1）复测 `target/release/mdctrl` 为 12,008,048 B（约 11.45 MiB）。其余已批准的依赖由使用它们的任务加入，见 [interfaces.md 第 8.2 节](interfaces.md#82-接口与依赖决策)。
