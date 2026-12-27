---
date: 2026-12-24
model: DeepSeek V4.1 Flash
harness: GitHub Copilot (VS Code)
issue: "#30"
contributor: silkage15
branch: feat/1-clients
---

# clients：CLI search/find 查询、索引等待与核对

## 变更

- 新增 `crates/mdctrl-cli/src/wait.rs`：
  - 定义 `CommandSession`，为 `ServerSession` 提供带截止时刻的 typed `wait` 与
    `max_results`；
  - 实现 30 s 命令总时限、500 ms 收尾余量、2 s 核对窗口、100/200/400/500 ms 两阶段退避、
    最多 5 次版本核对重查；
  - 首次查询前预算不足返回本地等待超时（`runtime.timeout` + `origin=client_wait`）；
  - `index.unavailable` 时查询 `index.status`，在可读/无任务时重查；等待超过 1 s 发出一次
    `BuildingIndex` 通知；超时补全 `mdctrl open <path>` 提示；构建失败时把
    `index.status.last_error` 附到 `details.last_error`；
  - 已有成功结果后的状态/重查失败保留最后一次成功结果并标记 `latest=false`；
  - 所有等待、请求前后与核对阶段检查中断标志，外部中断返回 130 且不被成功结果掩盖。
- 新增 `crates/mdctrl-cli/src/commands/search.rs` 与 `find.rs`：
  - 解析阶段后再次规范化 `--path`，按 `search.query`/`search.find` 构造
    `PageRequest { offset: 0, limit }`；
  - 握手后按 `Welcome.limits.max_results` 校验 `--limit`，超限返回用法错误（退出码 2），
    不发送查询请求；
  - 调用共享等待/核对逻辑；关闭会话后再输出，成功结果支持 JSON 信封与人类可读摘要；
  - 非最新结果在 stderr 显示索引更新提示，`--quiet` 抑制提示与构建通知。
- 更新 `crates/mdctrl-cli/src/output/human.rs`：新增 `write_search`/`write_find`，
  输出相对路径、源码行号、标题/摘要并保留 server 顺序，末尾显示结果数、截断与
  `IndexVersion`；所有外部文本经 `sanitize`。
- 更新 `crates/mdctrl-cli/src/lib.rs`：接入 search/find 执行分派；握手后用法错误在
  `--json` 模式仍只写 stderr，不输出 JSON 信封。
- `ServerSession`/`EmbeddedClientAdapter` 增加 `max_results()` 访问握手协商后的
  `Welcome.limits.max_results`。
- `open` 仍保留任务 8 生命周期占位；`search`/`find` 已从占位替换为完整查询流程。

## 测试与检查

- `wait.rs` 脚本化会话测试覆盖：立即可读并核对、首次构建等待与通知、版本变化重查、
  核对失败保留成功结果、超时提示、构建失败附带 `last_error`、状态查询失败、服务端超时保留、
  warnings 保留、find 共用逻辑、起始预算不足、中断、客户端等待超时、成功回复后的中断。
- `commands/search.rs`/`find.rs` 测试请求前缀/分页与握手后 limit 超限。
- `output/human.rs` 测试 search/find 输出顺序、行号、截断摘要与显示安全。
- `lib.rs` 测试 JSON 模式下的握手后用法错误输出。
- `cargo fmt --all --check`
- `cargo clippy -p mdctrl-cli --all-targets -- -D warnings`
- `cargo test -p mdctrl-cli --all-targets`（60 单元 + 7 CLI 集成 + 3 公共契约 + 4 信号进程）

## 备注

- 当前 server 的 `start_embedded` 仍为占位实现，无法验证真实 `search.query`/
  `search.find` 端到端链路；脚本化 `CommandSession` 已覆盖等待/核对/中断/错误映射，
  待 SV-11/SV-12 合并后补充真实进程用例（E-07、E-16、E-17）。
- 人类输出的终端高亮与窄终端宽度对齐留待后续输出收敛；JSON 字段直接使用协议回复。
- `open` 依赖任务 6/7 与真实会话，仍按任务 8 后续处理。
