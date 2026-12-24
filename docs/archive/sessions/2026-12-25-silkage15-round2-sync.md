---
date: 2026-12-25
model: DeepSeek V4.1 Flash
harness: GitHub Copilot (VS Code)
issue: "#30"
contributor: silkage15
branch: feat/1-clients
---

# clients：第二轮同步、init 测试修正与文档收敛

## 变更

- 将最新 `mvp/1-reading-search`（含 foundation #33、server #31、clients 第一轮 #32）
  合入 `feat/1-clients`，保留第二轮提交在分支顶部。
- 按 #27 负责人反馈修正 `crates/mdctrl-cli/tests/cli.rs`：
  - `init` 失败路径改用不存在的 `--workspace` 目录断言 `workspace.not_found`
    与退出码 3，保留 `status`/`search` 的 `internal` 失败覆盖；
  - 新增 `init_creates_workspace_and_repeats_idempotently`，覆盖 JSON/普通文本正常
    初始化、首次创建与重复执行差异、`workspace_id` 稳定性；
  - 二进制/库入口一致性测试先初始化一次再比较状态化命令，首次创建差异由独立测试
    覆盖。
- Job 失败详情结论写回：
  - `docs/MVP1/interfaces.md` 第 8.4 节新增 DIFF-15：`runtime.job.failed` 只携带
    `JobInfo`，失败详情从 `index.failed` 或 `IndexStatus.last_error` 获取，无法
    确认归属当前任务时 TUI 只提示任务失败；
  - `docs/MVP1/design/clients/tui-interaction.md` 同步更新 `runtime.job.failed`
    的显示行。
- 更新 `docs/MVP1/handoff.md` 中 clients 负责的状态：接手位置、接口状态、临时实现、
  已确认结论、后续补充、依赖许可证与体积基线。
- 审阅 `feat/1-server` 提交 `2a965b6`（`Endpoint::server_ended` 在 Draining 状态不
  再投递 `Closed` 并补测试）与 `a528492`（仅测试编译的 `set_principal`，供 E-04
  切换主体），未发现阻塞问题。
- 决定将固定语料用例纳入 CI：`.github/workflows/ci.yml` 使用 `fetch-depth: 0`，
  并在 `cargo test --workspace` 之后单独运行
  `cargo test -p mdctrl-server --lib the_fixed_corpus -- --ignored`。
  当前分支尚未合入该 server 测试，命令会运行 0 个用例；server 后续合入后自动生效。

## 测试与检查

- `cargo fmt --all --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo test --workspace`
- `cargo test -p mdctrl-cli --test cli`（8 项通过）
- `cargo test -p mdctrl-server --lib the_fixed_corpus -- --ignored`（当前分支 0 项）
- `cargo doc --workspace --no-deps`

## 备注

- 按负责人要求，`start_embedded` 仍返回 `internal`；CLI `status`/`search`/`find`
  与 TUI 成功路径继续使用脚本化/占位验证，待 SV-10/SV-16 开放后补真实联调。
- 任务 8 的 CLI `open` 仍为占位实现；任务 6/7 的完整 `JumpCheck`、元数据命中切换
  等细节留待后续收敛。
