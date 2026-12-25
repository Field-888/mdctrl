# MVP1 接口骨架交接说明

> 说明公共接口骨架中哪些已经实现、哪些是临时实现，以及三个方向从哪里接手。接口约定以 [interfaces.md](interfaces.md) 和各方向设计为准，本文不修改设计，也不代表任何任务或验收已经通过。

## 1 接手位置

| 负责人 | 目录 | 第一项工作 |
| --- | --- | --- |
| Field-888 | `mdctrl-protocol`、`mdctrl-core`、`mdctrl-render`、`mdctrl-server/src/media/` | 按 FD-01～FD-07 的测试要求复核 protocol 与 core，然后做 FD-08，接入 comrak |
| ylgd0915 | `mdctrl-server/src/` 下的 `dispatch/`、`assembly/`、`util/` 与各业务模块 | SV-01～SV-08、SV-10～SV-14、SV-17 已实现。索引的批次写入尚无调用方。下一项是 SV-15，实现增量更新与索引任务 |
| silkage15 | `mdctrl-server/src/transport/`、`policy/`，`mdctrl-tui`，`mdctrl-cli`，CI | clients 任务 2、3 的会话、请求表、取消与事件投递已实现，后续见 [clients 任务](design/clients/tasks.md) |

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
| FC-03、FC-04、FC-06 | `protocol/src/domain/view.rs`、`base/range.rs`、`domain/search.rs` | 类型已实现，尚无栅格化与跳转 | 消费方测试尚未覆盖 |
| FC-05、FC-07 | 无 | 未实现，属 FD-10 与 clients 4、5 | 尚未覆盖 |
| SC-01 | `server/src/assembly/start.rs`、`options.rs`，`workspace/` | 实现 | `server/tests/public_api.rs`、`cli/tests/public_contract.rs`、`server/src/workspace/tests.rs` |
| SC-02、SC-03 | `server/src/assembly/start.rs`，目录在 `catalog.rs` | 部分，`Inspect` 已可从公共入口启动，`Full` 仍返回 `internal`，见第 3 节 | `server/tests/public_api.rs`、`server/src/assembly/session_tests.rs`、`workspace_tests.rs`、`catalog.rs` |
| SC-04、SX-08 | `server/src/assembly/shutdown.rs`、`transport/mod.rs`、`logging/` | 实现，包括线程、`server.json`、日志与工作区锁 | `server/src/logging/tests.rs`、`server/src/assembly/session_tests.rs`、`tests.rs`、`workspace_tests.rs`、`transport/tests.rs` |
| SC-05 | `server/src/transport/` | 实现 | `transport/tests.rs`、`server/src/assembly/session_tests.rs` |
| SC-06、SC-07、SC-09 | `server/src/transport/embedded.rs`、`endpoint.rs` | 实现 | `transport/tests.rs`、`server/src/assembly/session_tests.rs`、`cli/tests/public_contract.rs` |
| SC-08、SX-04 | `server/src/policy/mod.rs` | 实现，已由会话调用 | 同文件，`server/src/assembly/session_tests.rs` |
| SC-10 | `server/src/dispatch/error.rs` | 实现 | 同文件 |
| SC-11 | `server/src/workspace/service.rs` | 实现，包括配置重载失败的说明，以及 `history.lagged` 与 `index.pinyin_unsupported` 警告 | `server/src/assembly/session_tests.rs`、`workspace_tests.rs` |
| SC-12 | `server/src/document/`，监听与对账在 `server/src/workspace/` | 实现 | 同上，`server/src/assembly/watch_tests.rs` |
| SC-13 | `server/src/document/`、`model/`、`view/`、`history/`、`assembly/pipeline.rs` | 实现。目标的模型不在缓存、索引也没有同一内容时，跨文档锚点不核验 | 同上，`server/src/assembly/pipeline_tests.rs`、`view_tests.rs`、`history_tests.rs`、`server/src/view/tests.rs`、`server/src/history/` |
| SC-14 | DTO 与描述符在 `protocol/src/domain/`，服务在 `server/src/document/`，链接图在 `server/src/index/links.rs` | 实现。索引建成后的变化要等 SV-15 才会反映到出链与反链 | 协议往返测试，`server/src/assembly/workspace_tests.rs`、`link_tests.rs`、`server/src/index/links_tests.rs` |
| SC-15 | `server/src/index/` 的 `search.rs`、`query.rs`、`snippet.rs`、`find.rs` | 实现 | `server/src/index/search_tests.rs`、`find_tests.rs`、`server/src/assembly/search_tests.rs` |
| SC-16 | `server/src/index/` | 部分，首次建库、失败重试与 `index.status` 已实现，增量与手动任务见 SV-15、SV-16 | `server/src/index/`、`server/src/assembly/index_tests.rs`、`session_tests.rs` |
| SC-17 | `cli/src/error.rs`、`tui/src/backend.rs` | 签名，退出码未实现 | `cli/src/app.rs` |
| SX-01 | `server/src/transport/mod.rs` 的 `start` | 实现 | `transport/tests.rs`，用内存 `ServerCore`；`server/src/assembly/session_tests.rs`，用真实分派线程 |
| SX-02 | `server/src/dispatch/core.rs`、`context.rs`，分派线程在 `assembly/runtime.rs` | 实现，已由会话调用 | 同上，`server/src/assembly/tests.rs` |
| SX-03 | `server/src/assembly/catalog.rs`、`route.rs` | 实现 | `server/src/assembly/catalog.rs`、`tests.rs` |
| SX-05、SX-06 | `server/src/dispatch/event.rs`、`context.rs` | 实现。Job 的运行、进度与终态由 SV-15 接入 | `transport/tests.rs`、`server/src/assembly/session_tests.rs` |

`Backend` 与 TUI 入口在 `tui/src/backend.rs`、`app.rs`。`CliBackend` 在 `cli/src/tui_backend.rs`，请求、回复与事件的映射已实现，只用脚本化会话测试过。

测试替身：`server/src/dispatch/testing.rs` 提供内存 `ServerCore` 与回复、事件、Job 记录器，`tui/src/testkit.rs` 提供脚本化后端与内存终端。`server/src/assembly/session_tests.rs` 使用真实 transport、分派线程与工作区锁，尚未实现的业务服务由测试服务代替。以上都只在单元测试中编译，使用替身的用例通过不代表真实联调通过。

## 3 临时实现

除 `start_embedded` 外，代码中用 `Placeholder` 标出：

| 位置 | 当前行为 | 替换任务 |
| --- | --- | --- |
| `render/src/source/text.rs` | 只解码数字实体和少量命名实体，其余按原文保留 | FD-08 |
| `render/src/parse/mod.rs` | 检查大小与源码后返回 `ParserFailure` | FD-08 |
| `render/src/doc_model/mod.rs` | 只接受无内容的文档 | FD-09 |
| `render/src/layout/mod.rs` | 只接受无内容的模型 | FD-10 |
| `server/src/assembly/start.rs` | 目录中的原语全部有实现之前，以 `Full` 启动的 `start_embedded` 返回 `internal`，不访问文件，不启动线程 | SV-16 |
| `tui/src/app.rs` | 除中断外返回 `TuiError::Terminal` | clients 5 |
| `cli/src/lib.rs` | 五个命令按未知参数处理，退出码为 1 | clients 4、8 |

SV-15 接入增量时，除更新本身外还要补上以下几项，并各加一个用例：

- **抽取规则变化后的旧库**：打开时只把旧行标为过期，内容不重新抽取。没有链接数据的旧 `index.db` 能正常打开，但出链与反链为空，直到全部文档重新抽取。用例从 `EXTRACT_VERSION` 较小的库启动，核对追平后的出链与反链。
- **资源复查**：建库时短暂无法读取的图片或附件按不存在处理，链接记为 `Unresolved`。对账时要[全部复查一次](design/server/search-links.md#52-写入与重解析)，用例核对目录恢复后链接变回 `Resource`。
- **非文档文件的提示**：`server/src/workspace/watch.rs` 归类时丢弃图片、附件等文件的变化。SV-15 需要把它们传给索引，复查指向这些文件的链接。
- **`index.weights.*` 的热加载**：配置重载已经更新 `ConfigStore` 并发布事件，但没有通知索引，新权重要到重新建库才生效。`index.tokenizer` 同理，由 SV-16 接入。

接通后会用到、目前没有生产调用方的内部项带有 `expect(dead_code)`，并注明任务。接通后编译器会提示这些标注已多余，此时删除。`policy` 的 `SessionContext` 使用 `allow`，需要手动删除。

## 4 待确认与后续补充

需要双方确认：

- **Job 失败事件**：[tui-interaction](design/clients/tui-interaction.md) 要求收到 `runtime.job.failed` 时显示 `ErrorInfo`，但 [protocol 5.6](design/foundation/protocol.md#56-index) 没有为 Job 载荷定义错误字段。当前六个 `runtime.job.*` 事件都只携带 `JobInfo`，没有增加字段，错误详情从 `index.failed` 或 `IndexStatus.last_error` 取得。由 Field-888 与 silkage15 确认。
- **事件 topic 前缀**：core 长期文档与 P4 不一致，代码按 P4 实现。

由各方向补充：

- clients 5：`TerminalIo` 目前只有进入、恢复与尺寸，输入与绘制方法随终端依赖一起加入。`ThemeName` 暂为 `Light` 与 `Dark`。
- clients 4：server 不导出 `ErrorReport`，CLI 不能在函数签名中写出它，须在 `map_err` 中直接调用 `report_to_error_info`。

embedded 握手与请求、事件、会话关闭与锁已用真实 transport 联调，包括 E-04、E-12、E-14 与 A-15 的 server 部分。索引任务的 Job 事件、CLI 与终端界面尚未与真实 server 联调。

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

`libsimple` 使 release 程序增大约 866 KB，其余依赖对体积的影响尚未测量。其余已批准的依赖由使用它们的任务加入，见 [interfaces.md 第 8.2 节](interfaces.md#82-接口与依赖决策)。
