---
date: 2026-12-24
model: DeepSeek V4.1 Flash
harness: GitHub Copilot (VS Code)
issue: "#27"
contributor: silkage15
branch: feat/1-clients
---

# clients 任务 5：TUI 基础框架

## 范围

- 加入已批准依赖：`ratatui 0.30.2`（`default-features = false`，启用
  `crossterm`）、`crossterm 0.29.0`、`unicode-width 0.2.3`、
  `unicode-segmentation 1.14.0`；开发依赖 `insta`、`proptest`。
- 实现 `mdctrl-tui` 的终端探测/恢复、同步事件循环、模式与键位映射、
  `TextInput`、三栏响应式布局、主题与颜色降级、Cell Grid、View 栅格化、
  `sanitize` 与宽字符/字素处理。
- 保留 `run`、`run_with_terminal`、`TuiOptions`、`TuiOutcome`、`TuiError` 与
  `Backend` 既有公共签名；`TerminalIo` 增加带默认实现的
  `poll`/`draw`/`set_cursor`/`capabilities` 方法，兼容只实现旧三方法的测试终端。
- 更新 CLI 公共契约测试中的终端调用，使用内存终端验证 `Offline` 返回
  `ServerClosed`，避免测试操作真实终端。

## 主要模块

- `src/event.rs`：初始订阅 → 快照查询顺序、后端消息每帧上限、输入优先、
  搜索去抖 150 ms、toast 过期、resize、会话结束与中断退出路径。
- `src/input.rs`：`InputMode`、`Action`、默认键位与重复绑定检测、
  字素感知 `TextInput`、粘贴不作为快捷键。
- `src/pane/mod.rs`：120/80/60/40 列断点、24–32/28–36 侧栏范围、文档最小 40 列、
  状态栏高度规则、隐藏焦点覆盖层与焦点回退。
- `src/raster/`：`Cell`/`CellGrid`/`CellStyle`、View 消费（信任 server
  `display_width`）、诊断/高亮/选中链接叠加、`covered_range`、宽度与显示安全。
- `src/theme.rs`：语义 token 映射、TrueColor/Ansi256/Ansi16/Mono 降级、NO_COLOR、
  light/dark 主题。
- `src/terminal.rs`：crossterm 原始模式/备用屏/括号粘贴、恢复与 panic hook、
  能力探测与像素尺寸探测失败回退。
- `src/testkit.rs`：可记录绘制帧/光标/事件的内存终端与脚本后端。

## 测试与检查

- `cargo check --workspace`
- `cargo fmt --all --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo test --workspace`（TUI 65 项通过，含输入映射、布局快照、宽度属性、
  `sanitize` 属性、无 TTY 事件循环、订阅顺序、搜索去抖与终端恢复测试）
- `cargo doc --workspace --no-deps`

## 依赖与体积基线

- 许可证：`ratatui` MIT、`crossterm` MIT、`unicode-width` MIT/Apache-2.0、
  `unicode-segmentation` MIT/Apache-2.0、`insta` Apache-2.0、`proptest`
  MIT/Apache-2.0。
- `signal-hook` 未作为直接依赖加入；crossterm 0.29.0 传递依赖
  `signal-hook 0.3.18`，与 `signal-hook-mio 0.2.5` 共用同一节点。
- 本地 `cargo build --release -p mdctrl-cli` 产物 `target/release/mdctrl` 为
  333 KiB；正常依赖树约 144 个节点（`cargo tree -p mdctrl-cli --edges normal`
  行数）。环境未安装 `cargo-bloat`，主要贡献未细拆。

## 待确认

- `TerminalIo` 新方法与 `CellGrid`/布局/主题等公共类型属于任务 5 预期的接口扩展，
  需在 #27 与 CLI/测试负责人确认。
- `signal-hook` 直接依赖仍未获人工确认，本任务未加入。
- 文件树/大纲/反链/元数据与索引面板的数据流为后续任务 6–8，本任务仅保留占位与
  基础状态。
