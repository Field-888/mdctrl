---
date: 2026-12-24
model: DeepSeek V4.1 Flash
harness: GitHub Copilot (VS Code)
issue: "#30"
contributor: silkage15
branch: feat/1-clients
---

# clients：TUI 搜索、查找与索引面板

## 变更

- 新增 `crates/mdctrl-tui/src/state/search.rs`：
  - `SearchSession` 维护查询类型、页码偏移、结果页、选择、加载/错误、IndexVersion、
    过期与索引恢复重试标记；
  - `SearchHitRow` 保留路径、标题、摘要文本、`source_span` 与 `highlights`，
    `jump_span()` 取首个高亮区间；
  - 支持全文/文件名响应转换、错误分类（索引不可用/繁忙、瞬时超时/重载保留旧结果）、
    选择移动、上一页/下一页偏移、索引更新后失效与重试标记清理。
- 新增 `crates/mdctrl-tui/src/state/index.rs`：
  - `IndexPanelState` 保存最新 `IndexStatus`、仅本会话接受的手动 Job、最近结果与错
误；
  - 取消资格只认可本会话手动且状态为 `Queued`/`Running` 的索引 Job；自动任务不进
入手动
    Job 表，也不提供取消入口；
  - 终态手动 Job 保留展示与归属，限制历史条目数量，并解码 `JobInfo.result` 为
    `IndexJobResult`。
- `ViewSession` 以 `search: Option<SearchSession>` 与 `index: IndexPanelState` 替
换旧的
  扁平搜索/索引字段。
- 扩展 `crates/mdctrl-tui/src/event.rs`：
  - 搜索输入 150 ms 去抖；输入变化立即提升查询序号并取消挂起请求；只接受当前序号
的响应；
  - 全文/文件名分页请求，PageDown/PageUp 按已返回行数计算偏移，响应替换当前页；
    空查询清空结果；
  - 搜索预览不压栈、确认打开压栈并关闭覆盖层；全文命中以首个 `highlights` 作为
    `DocumentViewRequest.source_span`，无高亮或 find 命中从起点打开；搜索结果与选择
    保留；
  - `index.unavailable` 显示不可用提示并保留原文档/文件树；索引恢复 Ready/Stale 且
    无任务时自动重试当前查询；`index.busy` 显示现有任务；超时/重载保留旧结果；
    索引更新时丢弃旧结果并重新查询，索引失败时保留旧结果并标过期；
  - 搜索覆盖层渲染查询光标、路径/标题/行号、按源坐标映射的摘要高亮分段、截断/
    旧结果/警告/错误与分页页脚，全部外部文本脱敏截断；
  - 索引面板打开/状态事件触发 `index.status`；自动任务按面板打开 500 ms、否则 2 s
    轮询进度并在任务消失时停止；
  - `u` 更新、`r` 确认重建、`c` 仅取消本会话可取消手动 Job；Accepted 后写入本地
    Job、订阅 `Job(job_id)`、收到 `Subscribed` 再查询一次 `runtime.job.status`；
    终态退订并刷新状态，忽略终态后的迟到进度事件；
  - `runtime.job_not_found` 清除手动 Job 记录并刷新状态；`resync_required` 查询
    未终态手动 Job 与 `index.status`，不查询自动任务 JobId；
  - 每次更新/重建生成新幂等键；本地等待超时（`BackendError::Protocol(timeout)`）
    用同键重试一次；`runtime.request_in_progress` 1 s 后同键重试最多 5 次；
    `index.busy`/服务端超时不自动重试；
  - 索引面板渲染状态、版本、文档数、覆盖率、自动/手动任务进度、错误、最近结果与
    手动 Job，自动任务与无取消资格场景不显示取消入口。
- 新增任务 7 单元测试覆盖去抖/过期响应、首个高亮跳转、空高亮与 find 起点、不可用
  重试、拼音警告、分页/取消、摘要高亮坐标映射、自动建库无取消入口、手动更新到终态、
  重建确认与失败回退、`index.busy`、resync/job_not_found、本地超时同键重试、
  `request_in_progress` 重试与索引更新失效重查。

## 测试与检查

- `cargo fmt --all --check`
- `cargo check --workspace --all-targets`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo test --workspace`（mdctrl-tui 99 单元）
- `cargo doc --workspace --no-deps`
- `cargo +1.92.0 check --workspace --all-targets`（仅沿用 mdctrl-server 未满足
  expect 的既有 warning）

## 备注

- 本提交完成任务 7 的搜索/查找覆盖层与索引面板；检索命中完整 `JumpCheck` 正文核对
  与元数据命中切换仍按任务 6 备注留待后续收敛；
- 当前 server 仍为占位实现，任务 7 通过脚本化 `Backend` 验证。
