# 搜索、健康与跳转

> 文档状态：已确认 · 最后复核：2026-12-17

> 三个界面共享一套会话模型：先得到候选集合，再选中，再跳转；数据始终来自 server。

> 阶段边界：文件名查找、全文搜索、反链与跳转属于 MVP1；健康面板与健康结果展示属于 MVP2，MVP1 只保留入口占位。

**相关文档**：[mdctrl-tui](README.md) · [视图状态](view-state.md) · [事件循环](event-loop.md) · [mdctrl-cli](../mdctrl-cli/README.md) · [protocol search](../mdctrl-protocol/domain/search.md) · [protocol health](../mdctrl-protocol/domain/health.md) · [protocol index](../mdctrl-protocol/domain/index.md) · [protocol document](../mdctrl-protocol/domain/document.md)

## 1 职责划分

| 能力 | 数据来源 | TUI 职责 |
| --- | --- | --- |
| 文件名查找 | `search.find`（index 的路径索引） | 输入、去抖请求、展示、跳转 |
| 文件树浏览 | `document.list`（workspace 文档清单） | 展示已知文件、处理 `scan_complete` 提示 |
| 全文搜索 | `search.query`（index service） | 发送请求、展示命中、片段与上下文 |
| 健康检查 | `health.check`（health service） | 展示问题、过滤、覆盖范围与跳转 |
| 反链与大纲 | `document.backlinks` / `document.outline`（index 与 render） | 展示、跳转 |
| 跳转 | `document.view` 的 `source_span` / `source_position` 与 `anchor` | 维护导航栈与定位，不计算布局行 |

TUI 不实现分词、评分与健康规则。结果字段与排序以 [protocol search](../mdctrl-protocol/domain/search.md)、[protocol health](../mdctrl-protocol/domain/health.md) 与 [protocol document](../mdctrl-protocol/domain/document.md) 为准；模糊匹配若在 client 侧完成，只作为对 server 结果集的再过滤，不改变权威结果。

## 2 搜索会话模型

```rust
struct SearchSession {
    kind: SearchKind,
    query: String,
    results: Vec<SearchHit>,
    selected: usize,
    index_version: Option<IndexVersion>,
    page: PageInfo,
    loading: bool,
    error: Option<SearchError>,
}

enum SearchKind {
    FileName,
    FullText,
    Backlink,
}
```

规则：

- 输入变化触发去抖请求，避免每次按键都调用原语；
- 查询带会话标识与可选路径前缀；`path?` 是工作区相对目录或路径前缀，不是 glob；
- `SearchQueryReply` 与 `SearchFindReply` 携带 `IndexVersion` 与 `PageInfo`；`index.updated` 到达后重新查询，旧结果可按 `IndexVersion` 判断过期；
- 结果按 server 稳定顺序展示，选中项在结果更新后尽量保持；
- 无结果时显示空状态与可执行提示；
- 搜索会话关闭后清空结果，不常驻内存。

## 3 文件名查找

- 输入路径片段或文件名，调用 `search.find(pattern, path?, page)` 返回 `FindHit`；
- 结果展示相对工作区根的路径、标题与可选得分，保持 server 返回顺序；
- 默认限制返回数量，`PageInfo.truncated` 标记截断，超出时提示继续输入或翻页；
- 目录与文件使用不同图标或标记；
- 回车打开选中项，`Tab` 预览，`Esc` 关闭；
- `search.find` 依赖可读索引；索引缺失或损坏时返回 `index.unavailable`，TUI 提示并保留通过 `document.list` 浏览已知文件树的路径；
- 浏览器文件树由 `document.list` 提供，列表的 `scan_complete` 与 `scan_updated_at` 用于提示覆盖有限。

## 4 全文搜索

- 通过 `search.query(query, path?, page)` 请求；返回 `SearchHit { path, title?, score, snippet }`；
- `SearchSnippet` 包含 `text`、`source_span` 与 `highlights`；源码列按 Unicode 标量计数且区间结束端开后，client 不改写源码区间；
- 结果按文档分组，支持展开与折叠；
- 中文查询依赖 server 的分词与索引，client 不假设词边界；
- 展示命中数量、`IndexVersion` 与 `PageInfo.truncated`；结果数量或查询长度超出限制时返回 `protocol.limit_exceeded`；
- 打开命中时把 `highlights` 的源码区间传给 `document.view.source_span`；`highlights` 为空时不带 `source_span`，从文档起点打开；
- server 根据当前宽度与 `SourceIndex` 返回包含命中的实际视口，client 接受 `View.viewport.start_line`；
- 保留搜索会话以便返回；搜索过程中显示进度，允许取消。

## 5 健康界面

健康数据包含四类问题：断链、孤儿文档、过期文档、缺失元数据。

| 列 | 内容 |
| --- | --- |
| 严重度 | `error`、`warning`、`info` |
| 规则 | `broken-link`、`orphan`、`stale`、`missing-metadata` |
| 位置 | `path` 与可选 `source_span`（1-based 源码行列，结束端开后） |
| 消息 | 可读描述与稳定 `rule` |
| 操作 | 跳转、忽略（后续阶段） |

交互规则：

- `health.check(paths?, rules?, severity?, page)` 的 `severity` 只过滤 `findings` 展示；`summary` 始终基于完整路径与规则结果；
- `coverage.complete` 表示本次检查是否覆盖请求范围；`coverage.unchecked` 列出 `{ path?, rule?, reason: CoverageReason }`，`CoverageReason` 的 wire 取值使用 `permission_denied`、`read_failed`、`rule_unavailable`、`history_lagged`、`index_unavailable`（Rust 枚举变体为 PascalCase）；
- `index_coverage` 表示索引数据质量，与本次检查 `coverage` 分开；`index_coverage.complete = false` 不自动等于本次检查不完整，空状态以 `coverage.complete` 与 `summary.findings` 为准；`git_available` 表示 `stale` 是否使用 Git 时间；
- 选中项显示详情、`related` 与稳定 `id`；
- 跳转打开目标文档并高亮位置；带 `source_span` 的 finding 直接传给 `document.view.source_span`，没有源码位置时打开文档顶部；
- 刷新由显式动作或 `health.updated` / `index.updated` 事件触发，不自动轮询；
- TUI 据报告选择空状态：
  - 完整检查且 `findings` 总数为零：显示“未发现问题”、检查范围与已检查文档数；
  - 过滤后当前页为空但完整汇总非零：显示“当前筛选无结果”，保留完整汇总与过滤条件；
  - `coverage.complete = false`：显示“检查未完成”与未检查范围，不显示“未发现问题”。

## 6 跳转与导航栈

```rust
struct NavigationStack {
    entries: Vec<Location>,
    index: usize,
}

struct Location {
    path: DocumentPath,
    source_position: Option<SourcePosition>,
    source_span: Option<SourceSpan>,
    scroll: ScrollState,
}
```

规则：

- 跳转前把当前位置压入栈；
- 前进与后退在栈内移动，不重复压栈；
- 目标文档加载失败时保留当前视图并提示；
- 锚点无法解析时打开文档顶部并提示；
- 源码定位使用 1-based 行号与列号；`source_position` 与 `source_span` 互斥，由 `document.view` 返回实际视口；
- 文档版本变化后，按源位置重新请求 View，不保证精确到字符；
- 导航栈深度有限，超出丢弃最旧项。

## 7 键位建议

| 场景 | 键位 |
| --- | --- |
| 打开文件名查找 | `Ctrl+P` 或 `f` |
| 全文搜索 | `/` |
| 下一个/上一个命中 | `n` / `N` |
| 打开健康面板 | `h` 或 `Ctrl+H` |
| 跳转 | `Enter` |
| 预览 | `Tab` |
| 返回 | `Ctrl+O` |
| 前进 | `Ctrl+I` |
| 关闭 | `Esc` |

键位可由用户覆盖；表内为默认值，冲突在启动时检测并提示。

## 8 与 CLI 的一致性

TUI 的健康与搜索语义必须与 CLI 对齐：

- 相同的 `SearchQueryReply`、`SearchFindReply`、`HealthReport` 字段与 `IndexVersion`；
- 相同的健康规则、严重度、排序、覆盖与截断语义；
- 相同的空状态与错误分类；
- CLI 信封是客户端输出层，字段来源于协议类型，不定义第二套健康或搜索模型。

对应命令与输出格式见[CLI 数据命令](../mdctrl-cli/data-commands.md)。

## 9 错误与边界

- server 连接失败：提示重连，不使用“建立索引”文案；
- 索引缺失或损坏（`state=missing` 或 `error`，查询返回 `index.unavailable`）：`search.query` 与 `search.find` 不可用；文件树通过 `document.list` 继续浏览已知文件，并提供建立索引入口；
- 首次构建进行中（`state=missing`、`task.kind=building`）：展示构建进度，不提供重复建立入口；文件树可用；
- 带旧索引重建（`state=ready` 或 `stale`、`task.kind=rebuilding`）：继续展示旧结果并标记索引滞后；文件树可用；重建结束后按 `index.updated` / `index.failed` 刷新；
- 已有索引任务（`index.busy`）：提示当前任务与 `job_id`，不排队等待；
- 查询超时或 `runtime.timeout`：保留旧结果并提示，不阻塞输入；
- 结果过大或 `protocol.limit_exceeded`：分页或缩小视口/范围，提示调整查询；
- 路径越界（`path.rejected`）：拒绝跳转并提示工作区边界；
- 文档已删除（`document.not_found`）：从结果中移除并提示；版本不匹配（`document.version_mismatch`）时重新查询或按 `latest` 打开；
- 搜索与健康结果过期：按 `IndexVersion` 或请求会话丢弃旧结果，不覆盖新结果。

## 10 测试关注点

- 搜索会话的状态迁移与去抖行为；
- 过期响应与 `IndexVersion` 不一致结果丢弃；
- 完整无发现、过滤后为空、覆盖不完整三种空状态；
- `index.unavailable` 与连接失败的差异化提示，文件树仍可通过 `document.list` 使用；
- 索引重建期间展示旧结果并标记滞后；首次构建、带旧库重建、失败回退；
- 空结果、超时、`index.busy` 与 `protocol.limit_exceeded` 展示；
- `HealthReport` 的 `coverage` / `index_coverage` / `git_available` 展示与过滤；
- 健康过滤与 `source_span` 跳转定位；
- 导航栈前进/后退边界；
- 中文查询在两字与多字场景下的展示；搜索命中打开时 `source_span` / 空 `highlights` 分支。
