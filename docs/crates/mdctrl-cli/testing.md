# 测试

> 文档状态：已确认 · 最后复核：2026-12-17

> CLI 的契约是参数、输出与退出码：三者都必须被测试固定下来。

> 本文是 MVP0 的测试计划；对应功能与测试在后续 MVP 实现，不在本次文档任务范围内。

**相关文档**：[mdctrl-cli](README.md) · [命令组合](commands.md) · [输出](output.md) · [protocol base](../mdctrl-protocol/base.md) · [protocol health](../mdctrl-protocol/domain/health.md) · [protocol index](../mdctrl-protocol/domain/index.md) · [protocol workspace](../mdctrl-protocol/domain/workspace.md) · [贡献指南](../../../CONTRIBUTING.md#5-本地检查)

## 1 测试层次

| 层次 | 对象 | 工具 |
| --- | --- | --- |
| 单元 | 参数解析、错误映射、格式化 | `cargo test` |
| 快照 | 帮助文本、人类可读输出、JSON 信封 | `insta` |
| 属性 | 退出码映射、路径规范化 | `proptest` |
| 集成 | 真实进程 + embedded server | `assert_cmd` |
| 契约 | 数据命令字段与排序 | 固定夹具 |
| 示例 | 文档中的命令示例 | 脚本校验 |

## 2 进程级测试

- 使用 `assert_cmd` 启动真实二进制；
- 显式设置工作目录与 `--workspace`；
- 清理环境变量，尤其是颜色与工作区相关变量；
- 不依赖用户主目录与网络；
- 临时目录使用 `tempfile`，测试结束自动清理；
- 断言 stdout、stderr 与退出码三者。

```rust
Command::cargo_bin("mdctrl")
    .arg("--version")
    .assert()
    .success()
    .stdout(predicate::str::starts_with("mdctrl "));
```

## 3 快照测试

- 帮助文本按命令生成快照，防止文档漂移；
- 人类可读输出在固定宽度下快照；
- JSON 输出使用结构化快照，避免字段顺序噪声；
- 快照变更必须在 PR 中说明原因；
- 时间、路径与版本等易变字段在快照前归一化。

## 4 契约测试

- `check` 与 `index` 的 CLI 信封字段、类型与 `schema_version`；
- `check.data` 对齐 `HealthReport`：`scope`、`coverage`、`index_coverage`、`summary`、`findings`、`page`、`index_version`、`git_available`、`checked_at`；
- `findings` 字段对齐 `HealthFinding`：`id`、`rule`、`severity`、`path`、`source_span?`、`message`、`target?`、`related?`；
- 排序规则：严重度降序、路径升序、`source_span.start` 行号/列号升序、`id` 升序；
- `findings` 截断时 `summary` 计数完整；`--severity` 不改变 `summary` / `coverage`；
- `index.status` 的 `state` 枚举与可选 `task`；`index.update` / `index.rebuild` 的 Job 与 `IndexJobResult`；
- 错误对象的 `code`（protocol `ErrorInfo.code` 或 CLI 级 `check.incomplete`）与退出码对应；
- `Reply.warnings` 中的 `history.lagged` 保留在 `warnings`，不改变 `ok` 与退出码。

夹具以 JSON 文件保存，覆盖空结果、单条、多条、截断、部分检查与错误。

## 5 工作区夹具

| 夹具 | 用途 |
| --- | --- |
| 最小工作区 | `mdctrl.toml` + 两篇互链文档 |
| 仅共享配置 / 仅本地状态 | 分别覆盖 `WorkspaceState::SharedOnly` 自动补全与 `WorkspaceState::LocalOnly` 启动 |
| 嵌套工作区 | 子目录初始化生成新的嵌套根 |
| 健康问题工作区 | 断链、孤儿、过期、缺失元数据各一例，带 `source_span` 与 `id` |
| 不可读目录工作区 | 含一个可读、无发现的目录与一个权限拒绝的目录，用于部分检查与 `CoverageReason::PermissionDenied` |
| 历史滞后工作区 | 触发 `history_lagged` 原因与 `warnings: history.lagged` |
| 索引状态工作区 | 覆盖缺失、首次构建、带旧库重建、无旧库失败与并发任务 |
| 中文工作区 | 中英混排、全角标点、长文件名、源码列按 Unicode 标量计数 |
| 未初始化目录 | `workspace.not_initialized` 与提示 |
| 损坏配置 | `workspace.config_invalid` 等错误与退出码 |
| Git 与无 Git | `git_available` 与 `stale` 降级 |

夹具初始化后不依赖 Git；需要 Git 的用例在测试内创建仓库。

## 6 不变量测试

- 同一输入在 TTY 与非 TTY 下退出码一致；
- `--json` 时 stdout 是单个完整 JSON 文档；
- `--json-stream` 时每行都是完整 JSON，最后一行是 `summary` 或 `error`；
- `--quiet` 不改变退出码与结果字段；
- `--no-color` 不改变文本内容；
- 未知命令始终返回 2；
- `check` 覆盖不完整时默认返回 4，`ok=false`，`error.code=check.incomplete`，`data` 保留已检查部分与 `coverage.unchecked`；`--allow-partial` 时按发现严重度返回 0 或 5，`coverage.complete=false`；
- `--fail-on never` 只关闭严重度阈值，不把不完整检查变成成功；
- `--severity` 只过滤 `findings`；完整汇总与 `coverage` 不随过滤改变；
- 路径越界（`path.rejected`）返回 3，不读取越界文件；
- `index.update` / `index.rebuild` 在已有任务时返回 `index.busy` 与退出码 4；
- `warnings` 不改变 `ok` 与退出码；
- 中断返回 130，且不留下锁或临时文件。

## 7 集成测试

- 启动 embedded server 执行 `status`、`search`、`find`，并验证 `search.query` / `search.find` 的 `IndexVersion` 与路径前缀；
- 索引缺失时 `search` / `find` 返回 `index.unavailable` 与退出码 4；`document.list` 文件树不受影响；
- `index update` 返回 `Accepted` Job，等待完成后 `search` 能命中新增文档；
- `check` 在健康问题夹具上返回 5 与预期清单；`source_span`、`id`、`coverage`、`index_coverage` 字段正确；
- 一个目录可读无发现、另一个不可读时，默认返回 4，人类可读输出和 JSON 均列出未检查范围与 `permission_denied`；完整检查无发现时才返回 0；
- 完整发现两条 warning、只展示 error 时，列表为空但汇总仍为两条，并提示“当前筛选无结果”；
- `init` 连续执行两次，逐字节保留已有 `mdctrl.toml` 与 `workspace_id`；在已有工作区子目录中执行 init 生成嵌套根；`WorkspaceState::SharedOnly` 启动自动补全、`WorkspaceState::LocalOnly` 使用内置默认配置；
- `index status` 覆盖 `state=missing` + `task.kind=building`、`state=ready`/`stale` + `task.kind=rebuilding`、失败且旧库可用、`state=error` 无旧库等组合；
- `serve` 启动后 `status` 可连接，关闭后释放锁；`workspace.locked` 返回 3 并带可操作提示；
- 并发两个 `index rebuild`，其中一个返回 `index.busy` 与退出码 4；
- 断线场景返回 4 并输出可操作提示。

## 8 示例校验

- 文档中的命令示例在 CI 中执行最小子集；
- 示例使用的路径存在于夹具；
- 输出示例与快照保持同步；
- 不执行破坏性或需要网络的示例。

## 9 CI 命令

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo doc --workspace --no-deps
```

CLI 集成测试在无 TTY 环境运行；`open` 的 TUI 行为由 `mdctrl-tui` 的测试覆盖。

## 10 验收对应

| Issue 验收项 | 对应测试 |
| --- | --- |
| CLI 命令面 | 解析测试、帮助快照 |
| 输出与退出码 | 进程级测试、退出码表测试 |
| 命令组合 | 集成测试、冲突参数测试 |
| 结构化输出 | JSON 契约测试、字段稳定性快照 |
| check/index 数据命令 | 契约测试、健康夹具、索引 Job 与集成测试 |
