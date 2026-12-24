---
date: 2026-12-24
model: DeepSeek V4.1 Flash
harness: GitHub Copilot (VS Code)
issue: "#30"
contributor: silkage15
branch: feat/1-clients
---

# clients：接入 signal-hook 与 CLI 信号注册

## 变更

- 按 `silkage15` 指示接入 `signal-hook 0.3`：workspace 统一声明
  `signal-hook = { version = "0.3", default-features = false }`，
  `mdctrl-cli` 作为直接依赖使用。
- 新增 `crates/mdctrl-cli/src/signal.rs`：
  - `install_signals() -> io::Result<Arc<AtomicBool>>`；
  - 对 `SIGINT`/`SIGTERM` 先注册 `flag::register_conditional_shutdown(signal,
    130, flag)`，再注册 `flag::register(signal, flag)`；
  - 首个信号置位中断标志，第二个信号立即以 130 退出。
- `crates/mdctrl-cli/src/main.rs` 在构造 `CliIo` 前安装信号处理器，并把返回的
  标志写入 `CliIo.interrupt`；安装失败时向 stderr 输出诊断并返回退出码 1。
- `crates/mdctrl-cli/src/lib.rs` 从 crate 根导出 `install_signals`，内部 `signal` 模块保持私有。
- 同步更新 `docs/MVP1/design/clients/{README,cli,interfaces,tasks}.md` 中
  `signal-hook` 的确认状态与依赖说明。
- 依赖树核实：`signal-hook v0.3.18` 为单节点，`mdctrl-cli` 与
  `crossterm 0.29.0` 共用；没有新增重复版本。release 二进制由 333 KiB 增至
  341 KiB（+8 KiB）。

## 测试与检查

- `mdctrl-cli` 新增 `signal::tests::the_first_sigint_sets_the_interrupt_flag`：
  安装处理器并 `raise(SIGINT)`，验证首个信号只置位标志而不退出。
- `cargo fmt --all --check`
- `cargo check --workspace`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo test --workspace`
- `cargo doc --workspace --no-deps`

## 备注

- 当前 CLI 仅支持帮助/版本；`init` 保持默认信号行为及启动 server 命令中的
  精确安装位置随任务 4 的命令流程一起收敛。
- 子进程发送真实 SIGINT/SIGTERM 与第二次信号立即退出的集成测试随任务 4/8
  命令流程补充；本单元测试仅验证首个信号置位标志。
