---
date: 2026-12-24
model: DeepSeek V4.1 Flash
harness: GitHub Copilot (VS Code)
issue: "#30"
contributor: silkage15
branch: feat/1-clients
---

# clients：CLI 基础与 init/status

## 变更

- 新增 `crates/mdctrl-cli/src/cli.rs`：标准库手写参数解析与帮助/版本文本。
  - 支持 `init`、`open`、`search`、`find`、`status` 与 `--help`/`--version`；
  - 全局选项可放在命令前后，支持 `--opt=value`、`--`、`-h`/`-V`；
  - 解析 `--workspace`、`--json`、`--no-color`、`--quiet`、`--verbose`、
    `--json-stream`、`--pane`、`--limit`、`--path`；
  - 拒绝 `open --json`、`--json`/`--json-stream` 冲突、MVP1 未支持的
    `--json-stream`、非法 `--pane`/`--limit`、未知命令/选项和参数个数错误；
  - 帮助文本包含 MVP1 标记、目标分支与命令选项摘要。
- 新增 `crates/mdctrl-cli/src/path.rs`：
  - `--path` 去掉开头 `./`，保留末尾 `/` 的语义，省略/空串/`.`/`./` 变为 `None`；
  - 通过 protocol `validate_path_prefix` 校验，拒绝反斜杠、绝对路径、`..` 等；
  - `open` 路径先走 `DocumentPath` 词法校验，失败返回 `path.rejected`（退出码 3）。
- 重构 `crates/mdctrl-cli/src/error.rs`：
  - `CliFailure` 区分用法错误、协议/工作区/数据/运行时失败、中断与输出 IO 错误；
  - 退出码映射：用法 2、工作区/路径/权限 3、数据不可用 4、其他运行时 1、中断 130；
  - 保留 server `ErrorInfo` 与 warnings；`Err(ClientError::Timeout)` 合成
    `runtime.timeout`（`retryable=true`、`details.origin="client_wait"`）；
    `Disconnected` 映射为 `runtime.session_closed`，`InvalidState` 映射为 `internal`。
- 新增 `crates/mdctrl-cli/src/output/{mod,human,error,sanitize}.rs`：
  - 实现 `schema_version=1` 的 JSON 信封与单对象输出；
  - 人类输出键值对、错误 `error[<code>]: <message>`、可选 `hint` 与 warning stderr；
  - 输出前按 TUI 规则替换 C0/C1/DEL、CR/LF、U+2028/U+2029、bidi 控制字符并展开 tab；
  - `--quiet` 抑制非错误提示，JSON 保留字段原文。
- 新增 `crates/mdctrl-cli/src/commands/{mod,init,status}.rs`：
  - `init` 调用 `mdctrl_server::init_workspace(InitOptions { root_hint, cwd })`，
    输出 `InitData`（`state`、`workspace_id`、`schema_version`、`created`、`skipped`）；
  - `status` 使用 `StartupMode::Inspect`，握手要求 `workspace.status` 与 `index.status`，
    30 s 命令总时限、50 ms 轮询扫描状态最多 5 s，收集回复 warnings 后关闭会话再输出；
  - `open`/`search`/`find` 在任务 8 实现，当前保留完整解析与路径词法校验后返回
    `internal` 占位错误。
- 更新 `crates/mdctrl-cli/src/{app,client,lib,main}.rs`：
  - `ServerSession` 增加 `cli_hello` 与带截止时刻的 `wait`；`finish` 失败按设计映射为
    `internal`/退出码 1；
  - `run` 接入解析/执行/输出/退出码分派，保留 `CliIo`/`CliEnv`/`install_signals` 公共接口；
  - `main` 增加 panic hook 捕获，输出通用诊断并返回 1，不打印 panic 负载。
- `crates/mdctrl-cli/Cargo.toml` 增加 workspace 统一版本的 `serde` 与 `serde_json` 直接依赖；
  未新增 workspace 之外依赖。

## 测试与检查

- `mdctrl-cli` 单元测试：参数解析、路径规范化、退出码/超时错误映射、信封结构、
  sanitize、human init/status 输出、status 数据序列化、中断早退。
- `crates/mdctrl-cli/tests/cli.rs` 更新为进程与入口点测试：帮助/版本、用法错误、
  词法路径错误与 JSON 错误信封、命令失败输出、中断 130、二进制与注入入口一致性、
  BrokenPipe 与其他写错误。
- `cargo fmt --all --check`
- `cargo check --workspace --all-targets`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo test --workspace`（mdctrl-cli 38 单元 + 7 CLI 集成 + 3 公共契约 + 4 信号进程）
- `cargo doc --workspace --no-deps`
- `cargo +1.92.0 check --workspace --all-targets`
- `cargo +1.92.0 test -p mdctrl-cli --all-targets`
  （1.92 下 `mdctrl-server` 既有 `expect(dead_code)` 未满足警告，与本次改动无关）

## 备注

- 当前 server `init_workspace` 与 `start_embedded` 仍为占位实现（返回 `internal`），
  因此 `init` 幂等/嵌套根、`status` 真实字段与拼音警告、`finish` 锁释放情形尚无法做
  成功路径集成测试；CLI 侧调用与映射已按设计接入，待 server SV-02/SV-03/SV-04/SV-10
  合并后补充端到端测试。
- `open`/`search`/`find` 执行流程属于任务 8；当前只验证解析、路径词法失败与占位错误。
- 后续任务：任务 6 TUI 文件树/文档阅读、任务 7 搜索/索引面板、任务 8 CLI 查询/open。
