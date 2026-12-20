# 测试

> 文档状态：已确认 · 最后复核：2026-12-17

> TUI 的可测试性来自三件事：纯函数栅格化、可注入的协议通道、可记录输出的测试后端。

> 本文是 MVP0 的测试计划；对应功能与测试在后续 MVP 实现，不在本次文档任务范围内。

**相关文档**：[mdctrl-tui](README.md) · [栅格化](rasterization.md) · [事件循环](event-loop.md) · [protocol view](../mdctrl-protocol/domain/view.md) · [protocol search](../mdctrl-protocol/domain/search.md) · [protocol health](../mdctrl-protocol/domain/health.md) · [protocol index](../mdctrl-protocol/domain/index.md) · [protocol runtime](../mdctrl-protocol/runtime.md) · [贡献指南](../../../CONTRIBUTING.md#5-本地检查)

## 1 测试层次

| 层次 | 对象 | 工具 |
| --- | --- | --- |
| 单元 | 键位映射、宽度计算、状态迁移、布局计算 | `cargo test` |
| 属性 | 宽度计算、截断与字素簇边界 | `proptest` |
| 快照 | Cell Grid、窗格布局、主题映射 | `insta` + 测试后端 |
| 契约 | View 消费、协议消息处理 | 固定夹具 |
| 集成 | 事件循环 + 模拟 server | 内存通道 |
| 手工 | 真实终端能力、图片协议、背景探测 | 终端矩阵 |

## 2 测试后端

- 使用 `ratatui` 的 `TestBackend` 或等价的可记录后端；
- 后端暴露缓冲区快照，断言 Cell 内容、样式与光标位置；
- 测试不依赖真实 TTY，不读写用户终端状态；
- 终端能力作为显式参数注入，不在测试中探测环境；
- 时间与超时通过可注入时钟控制，避免真实等待。

## 3 夹具

| 夹具 | 用途 |
| --- | --- |
| View 最小样例 | `document`、`version`、`viewport`、`total_lines`、`ViewLine` 与 `Span` |
| View 复杂样例 | 表格、代码块、引用、callout |
| View 宽字符样例 | 中文、全角标点、emoji、组合字符与 server `display_width` |
| View 样式样例 | 基础 `style_token`、`emphasis` / `strong` / `strikethrough` / `code` 叠加、未知 token |
| View 诊断样例 | 带 `source_span` 的断链、过期、缺失元数据与 `ViewDiagnostic` |
| View 媒体样例 | `pending` / `ready` / `failed`、`reserved` / `actual` / `fallback` |
| 事件序列 | 输入、resize、`document.changed`、`media.ready` / `media.failed`、`index.updated` / `health.updated`、`runtime.resync_required`、断线、重连 |

夹具以 protocol 定稿字段的结构化数据保存，不依赖 server 实现；字段变化时先更新夹具再更新断言。

## 4 单元与属性测试

- 键位映射：每个模式的默认键位与冲突检测；
- 状态迁移：模式切换、覆盖层回退、导航栈边界；
- 布局计算：断点切换、最小宽度、焦点转移；
- 宽度计算：对随机字符串断言总宽度等于逐字素宽度之和；
- 截断：断言不拆分字素簇、省略符不超宽；
- 滚动：断言视口始终落在有效范围。

属性测试的失败用例保存为回归夹具。

## 5 快照测试

- 快照覆盖固定终端尺寸与能力组合；
- 快照文件随代码评审，变更说明原因；
- 快照只包含 Cell Grid 的稳定表示，不含转义序列细节；
- 主题快照按 token 映射验证，不依赖终端配色；
- 宽字符快照检查对齐与截断位置。

快照更新使用 `cargo insta review`；CI 中禁止自动接受快照。

## 6 契约测试

- 给定 View 与视口，断言栅格化结果符合预期；
- `DocumentViewRequest` 的 latest / exact 分支、`DocumentVersion` 指纹比较与 `document.version_mismatch` 重试；
- `ResponseMeta.generation`、路径、版本与视口不匹配的过期响应丢弃；
- `View.viewport.start_line` 以 server 实际视口为准；视口宽度不匹配触发重新请求；
- `source_position` 与 `source_span` 跳转不重叠同时提供，`protocol.invalid_message` 被正确处理；
- `style_token` 与修饰字段叠加顺序；未识别 token 回退 `text` 并产生诊断；
- 空白行、`View.total_lines` 与视口切片边界；
- `media.ready` / `media.failed` 按 `document_version` 与 `resource_id` 匹配；`media.read` 分块读取与 `media.not_found` 重取；
- `Reply.warnings` 中的 `history.lagged` 不使 View 失效；
- `runtime.resync_required` 按 scope 重新查询并保留订阅；
- 事件乱序到达不影响最终状态。

## 7 集成测试

- 使用内存通道模拟 server，驱动完整事件循环；
- 输入序列 → 动作 → 请求 → 响应 → 绘制，逐帧断言；
- 握手与工作区状态：`ready`、`shared_only` 自动补全、`local_only`、`migrating`、`workspace.not_initialized` 与 `workspace.locked`；
- 覆盖打开、滚动、搜索、健康、跳转、退出；
- 断线重连与 `runtime.resync_required` 重新同步路径；
- 媒体就绪后的固定占位替换与局部重绘；
- 其他文档新增指向当前文档的反链：索引版本变化但当前文档版本不变时，反链面板仍刷新；
- 两批索引通知倒序到达时，旧结果不覆盖新结果；
- 健康覆盖不完整时显示未检查范围，不显示“未发现问题”；`index_coverage` 不完整但本次检查完整时仍可显示“未发现问题”；
- 搜索连接失败、索引缺失（`index.unavailable`）与 `index.busy` 分别提示；索引缺失时 `search.find` 不可用，但文件树通过 `document.list` 继续可用；
- 首次构建、带旧库重建、重建失败与会话重新查询索引状态的迁移。

集成测试不启动真实进程，保证在 CI 中稳定运行。

## 8 手工验证矩阵

| 维度 | 取值 |
| --- | --- |
| 终端 | Linux 终端、WSL、tmux |
| 宽度 | 120、80、60、40 列 |
| 颜色 | truecolor、256、16、无色 |
| 背景 | 深色、浅色、未知 |
| 输入法 | 中文输入、粘贴、组合键 |
| 图片 | `kitty`、`sixel`、`iterm2`、`half_block`、`none` |
| 终端像素信息 | 提供 `cell_width_px` / `cell_height_px`、缺失、未知 |

手工验证记录环境、命令、结果与截图路径，不提交截图到仓库。

## 9 CI 命令

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo doc --workspace --no-deps
```

CI 使用 stable 工具链；TUI 测试在无 TTY 环境执行，全部走测试后端。

## 10 验收对应

| Issue 验收项 | 对应测试 |
| --- | --- |
| 视图状态与 server 边界 | 契约测试、状态迁移测试、`generation` 与失效测试 |
| 事件循环与输入 | 键位表驱动测试、握手/resync 集成测试 |
| 三栏布局与面板 | 布局快照、断点快照、无水平滚动验证 |
| View 消费与栅格化 | Cell Grid 快照、样式修饰与媒体契约、降级矩阵 |
| 搜索、健康与跳转 | 集成测试、`IndexVersion` / `coverage` / `source_span` 测试、导航栈测试 |
| 主题、CJK、窄终端 | 宽度属性测试、主题快照、手工矩阵 |
