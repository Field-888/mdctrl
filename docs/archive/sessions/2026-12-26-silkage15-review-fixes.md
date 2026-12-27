---
date: 2026-12-26
model: DeepSeek V4.1 Flash
harness: GitHub Copilot (VS Code)
issue: "#27"
contributor: silkage15
branch: fix/1-tui-jump-status
---

# clients：修复状态栏提示、跳转核对与反链高亮细节

## 变更

- **状态栏：最新提示优先，窄列不被截断**
  - `ViewSession::add_toast` 清除旧的 `status_message`；`set_status` 与
    `set_error` 清除旧 toast，状态消息与 toast 互斥且只显示最新一条。
  - `draw_status` 改为基于完整宽度构造状态行：提示消息优先占用宽度，40 列下先保
    证当前提示完整可见，再用剩余宽度裁剪左侧路径/模式等信息；提示本身超宽时按字素
    簇截断。
  - 新增 40 列事件级回归用例：旧状态消息不遮挡新 toast，新状态消息清除 toasts 并
    显示。
- **跳转核对：公式降级、折行空白与反链软换行**
  - `SnippetJump::observe` 跳过与 `layout.media_fallback` 或
    `layout.media_unsupported` 诊断源码区间相交的片段，命中公式降级文本时保持
    `Unknown`，不再误报 `Mismatch`。
  - `covered_by` 允许已验证区间之间未被片段覆盖的源码间隔为纯空白（折行处被省略的
    空格），命中仍为 `Match` 并高亮。
  - `LinkJump::observe` 忽略渲染器在软换行处插入的无链接空白片段，反链不再误报
    “位置可能已变化”。
- **元数据页签：不覆盖用户选择**
  - `apply_jump_observation` 仅在 `metadata_changed` 为真（首次进入该元数据命中）
    时切换到元数据页签；用户手动切到其他页签后，同一命中的后续观测不会切回或重复
    提示。
- **反链/跳转高亮样式**
  - 跳转高亮改为在强调色上叠加粗体与反色，与普通链接（链接 token 下划线）和选中
    链接（反色与下划线）区分；单色与 `NO_COLOR` 下仍可凭修饰符区分。
  - 新增栅格输出断言：跳转高亮单元格带粗体与反色，普通链接只带下划线。
- 同步 `docs/MVP1/design/clients/tui-rendering.md` 状态栏与样式规则，以及
  `tui-interaction.md` 跳转核对、元数据页签和测试重点说明。

## 测试与检查

- `cargo fmt --all --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo test --workspace`（1072 passed，7 ignored，0 failed；`mdctrl-tui` 单元测试
  130 项）
- `cargo doc --workspace --no-deps`
- `cargo +1.92.0 check --workspace`
- `python3 scripts/check_docs.py --self-test` 与 `python3 scripts/check_docs.py`
  （108 篇）

## 备注

- 仅修改 `mdctrl-tui` 的视图状态、事件循环及单元测试；未修改协议、公共 API、依赖
  或 server 行为，保持 `#![forbid(unsafe_code)]` 与同步渲染路径。
