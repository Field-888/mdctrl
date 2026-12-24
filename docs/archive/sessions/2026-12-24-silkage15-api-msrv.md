---
date: 2026-12-24
model: DeepSeek V4.1 Flash
harness: GitHub Copilot (VS Code)
issue: "#30"
contributor: silkage15
branch: feat/1-clients
---

# clients：公共 API 范围、信号进程测试与 Rust 1.92 验证

## 公共 API 收缩

- `mdctrl-tui` 内部模块（`input`、`pane`、`raster`、`state`、`terminal`、`theme`）
  改为私有；crate 根仅保留原有公共接口和实际跨 crate/契约测试使用的新增项：
  - `TuiError`、`TuiOptions`、`TuiOutcome`、`run`、`run_with_terminal`；
  - `Backend`、`BackendError`、`BackendEvent`、`BackendMessage`、
    `BackendReply`、`JobEvent`、`UiRequest`、`UiResponse`；
  - `PaneId`、`TerminalIo`、`TerminalCapabilities`、`ColorChoice`、`ThemeName`。
- `mdctrl-cli` 的 `signal` 模块改为私有，从 crate 根导出 `install_signals()`；
  `main.rs` 与信号测试均使用根导出。
- 任务 5 新增的布局/栅格/主题/输入等类型继续作为 `mdctrl-tui` 内部实现，不再作为
  跨 crate 公共 API。

## 信号处理验证

- 新增 `crates/mdctrl-cli/tests/signal_process.rs` 子进程探针：
  - 首次 `SIGINT`、`SIGTERM` 只置位中断标志并允许子进程正常退出；
  - 第二次 `SIGINT`、`SIGTERM` 立即以退出码 130 结束子进程。
- 探针以忽略测试方式由父测试启动，避免信号处理器影响测试主进程。

## Rust 1.92 验证

- 安装 `1.92.0` minimal 工具链后执行：
  - `cargo +1.92.0 check --workspace --all-targets`：通过；有一条
    `unfulfilled_lint_expectations` 警告来自共享的
    `crates/mdctrl-server/src/dispatch/event.rs:7`（`ServerEvent` 的
    `expect(dead_code)`），非本次 API 收缩引入；
  - `cargo +1.92.0 test --workspace`：全部通过。

## 常规检查

- `cargo fmt --all --check`
- `cargo check --workspace --all-targets`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo test --workspace`
- `cargo doc --workspace --no-deps`
