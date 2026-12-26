---
date: 2026-12-26
model: DeepSeek V4.1 Flash
harness: GitHub Copilot (VS Code)
issue: "#27"
contributor: silkage15
branch: fix/1-tui-index-status
---

# clients：修复索引未就绪时状态栏被后台反链错误占满

## 变更

- `handle_document_backlinks` 收到 `index.unavailable` 时不再写入全局
  `status_message`，错误仍记录在反链上下文面板中显示，后台请求不再覆盖状态栏。
- 40 列窄终端在索引缺失/构建期间仍保留路径、模式和 `idx:missing` 状态，不再被
  `index.unavailable: ...` 占满整行；索引恢复可用后的错误清理逻辑保持不变。
- 新增事件级回归用例：索引 `Missing` 且存在自动 `Building` 任务时模拟反链返回
  `index.unavailable`，确认反链面板记录错误、状态栏保留 `docs/a.md` 与
  `idx:missing` 且不显示 `index.unavailable`。
- 同步 `tui-rendering.md` 与 `tui-interaction.md` 的状态栏/反链不可用说明。

## 测试与检查

- `cargo fmt --all --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo test --workspace`（1098 passed，7 ignored，0 failed；`mdctrl-tui` 单元测试
  141 项）
- `cargo doc --workspace --no-deps`
- `cargo +1.92.0 check --workspace`
- `python3 scripts/check_docs.py --self-test` 与 `python3 scripts/check_docs.py`
  （110 篇）

## 备注

- 仅修改 `mdctrl-tui` 的反链错误处理、单元测试和两处设计说明；未修改协议、公共
  API、依赖或 server 行为。
