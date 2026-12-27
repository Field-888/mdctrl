---
date: 2026-12-26
model: DeepSeek V4.1 Flash
harness: GitHub Copilot (VS Code)
issue: "#30"
contributor: silkage15
branch: feat/1-clients
---

# clients：阶段二 `open` 接通与真实会话复核

## 变更

- 将最新 `mvp/1-reading-search`（`9521ef9`，含 render #35 修复）以 merge commit
  `45db267` 合入 `feat/1-clients`。按 #27 指示只手工解决
  `crates/mdctrl-cli/src/app.rs` 与 `docs/MVP1/handoff.md` 两处冲突：
  - `app.rs` 的空工作区启动失败断言使用负责人给出的 `workspace.not_initialized`
    检查；
  - `handoff.md` 的 server 行与状态沿用 MVP 版本，clients 状态、依赖表与后续事项
    合并 `feat/1-clients` 内容。
- 实现 `mdctrl open <path> [--pane nav|document|context]`：
  - 词法校验文档路径后，以 `StartupMode::Full` 启动真实 server，并在握手时声明
    MVP1 全部 12 个服务原语；
  - 按 `--pane` 设置初始焦点，传递 `--no-color`/`NO_COLOR` 与中断标志给 TUI；
  - 通过 `CliBackend` 运行 `mdctrl_tui::run`，退出码按设计映射：正常退出 0、
    终端错误 1、服务端关闭 4、被中断 130；`finish` 失败返回 1（中断保持 130）；
  - 无论 TUI 成功或失败都关闭会话并释放工作区锁。
- 移除 `cli/src/lib.rs` 的 `open` 占位实现与无用的 `ServerSession` 临时
  dead_code 标注；`ServerSession::client` 调整为 crate 内可见以支持真实会话测试。
- 修正并扩充 CLI 测试：
  - 无工作区的 `status`/`search` 失败断言改为真实 server 的
    `workspace.not_found` 与退出码 3；
  - 入口/二进制一致性测试不再逐字节比较含时间戳与 pid 的 `status --json`，
    改为分别校验成功与去除易变字段后的结构一致；
  - 新增真实进程测试：小语料首次索引与 `search`/`find`（JSON 与人类输出、
    前缀规范化）、文档修改后新索引版本可见（E-17 真实增量路径）；
  - 新增 `open` 真实进程测试：无 TTY 时退出 1 并释放锁、缺失工作区退出 3、
    锁冲突时 `search`/`open` 退出 3（E-07）；
  - 新增 `commands/open.rs` 真实 server + `CliBackend` 请求响应与 TUI
    `run_with_terminal` 中断冒烟测试，并验证 `finish` 后锁可重新获取。
- 更新 `docs/MVP1/handoff.md`：记录 `open` 与真实 server 联调已完成、CLI 不再有
  占位实现，保留任务 6/7 与任务 9/10 的后续收敛项。

## 测试与检查

- `cargo fmt --all --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo test --workspace`（1032 passed，6 ignored，0 failed）
- `cargo test -p mdctrl-cli --test cli`（11 项通过）
- `cargo doc --workspace --no-deps`
- `cargo +1.92.0 check --workspace`

## 备注

- 已核对 #27 中要求确认的 server 提交：`707e492` 清理 dispatch/transport 多余
  dead_code 标注与 `79902d0` 将 `cli/tests/public_contract.rs` 启动失败断言从
  `internal` 改为 `workspace.not_found` 均与真实入口行为一致。
- E-16 的构建失败、超过 30 s 总时限与索引落后情形继续由 `cli/src/wait.rs` 的脚本
  化会话测试覆盖；真实进程测试覆盖小语料首次检索。
- E-17 的脚本化版本序列与 2 s 核对时限由 `cli/src/wait.rs` 覆盖，另由真实进程测试
  覆盖文档修改后的增量版本；带屏障的契约层与端到端用例仍按阶段安排由 server 侧
  配合验证。
- 任务 6/7 的完整 `JumpCheck`、元数据命中切换与多片段折行链接分组等细节、任务
  9/10 的最终性能与验收收敛不在本次 PR 内，见 #27。
