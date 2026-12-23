# TUI 交互方案

> 文档状态：评审中 · 最后复核：2026-12-23

> MVP1 的交互围绕“找—读—跳转”：文件树与搜索找文档，文档面板读内容，大纲、反链、链接与导航栈负责跳转。

**负责人**：silkage15

**相关文档**：[clients 设计入口](README.md) · [TUI 事件循环](tui.md) · [TUI 布局与渲染](tui-rendering.md) · [protocol document](../../../crates/mdctrl-protocol/domain/document.md) · [protocol search](../../../crates/mdctrl-protocol/domain/search.md) · [protocol index](../../../crates/mdctrl-protocol/domain/index.md) · [protocol health](../../../crates/mdctrl-protocol/domain/health.md) · [mdctrl-tui 搜索、健康与跳转](../../../crates/mdctrl-tui/search-health.md) · [mdctrl-cli 命令](../../../crates/mdctrl-cli/commands.md)

## 1 范围与状态划分

MVP1 TUI 为只读界面，不提供编辑、保存、写入审批或健康检查。交互状态如下：

```rust
pub struct InteractionState {
    pub mode: InputMode,
    pub focus: PaneId,
    pub file_tree: FileTreeState,
    pub context: ContextState,
    pub search: Option<SearchSession>,
    pub navigation: NavigationStack,
    pub index_panel: IndexPanelState,
    pub overlay: Option<Overlay>,
    pub toasts: Vec<Toast>,
}

pub enum InputMode {
    Normal,
    Search(SearchKind),
    IndexPanel,
    Help,
    Confirm(ConfirmKind),
}

pub enum PaneId {
    FileTree,
    Document,
    Context,
    Status,
}

pub enum ContextTab {
    Outline,
    Backlinks,
    Metadata,
}
```

约束：

- 同一时刻只有一个 `mode`；覆盖层与模式一一对应；关闭覆盖层回到进入前的焦点。
- 选择、输入缓冲、覆盖层、导航栈属于交互状态，不写入 server；文档版本与 View 属于
  视图状态。
- 所有打开/跳转/查询通过 `Backend` 发送 protocol 请求，不读取工作区文件。
- 不显示绝对路径、密钥或工作区外路径；状态栏显示工作区相对 `DocumentPath`。

## 2 键位与模式

### 2.1 默认键位

键位可通过本机配置覆盖；启动时检测冲突并提示。MVP1 默认值：

| 模式 | 键位 | 动作 |
| --- | --- | --- |
| Normal | `j` / `Down`、`k` / `Up` | 当前窗格下移/上移 |
| Normal | `Ctrl+D` / `Ctrl+U`、`PageDown` / `PageUp` | 文档翻页 |
| Normal | `g` / `G` | 文档首行/末行 |
| Normal | `Tab` / `Shift+Tab` | 切换焦点窗格 |
| Normal | `1` / `2` / `3` | 直接聚焦导航/文档/上下文（可见时） |
| Normal | `Enter` | 打开文件树选中项；文档中激活当前链接 |
| Normal | `/` | 全文搜索（`Search(FullText)`） |
| Normal | `f` / `Ctrl+P` | 文件名查找（`Search(FileName)`） |
| Normal | `i` | 打开索引面板 |
| Normal | `h` / `Ctrl+H` | 健康入口占位 |
| Normal | `Ctrl+O` / `Ctrl+I` | 导航栈后退/前进 |
| Normal | `?` | 帮助覆盖层 |
| Normal | `q` / `Ctrl+C` | 退出（有未完成确认时进入 `Confirm`） |
| `Search(FileName)` / `Search(FullText)` 输入 | 可打印字符、`Backspace`、`Delete` | 编辑查询输入 |
| `Search(FileName)` / `Search(FullText)` 输入 | `Up` / `Down` | 选择上一条/下一条结果 |
| `Search(FileName)` / `Search(FullText)` 输入 | `Enter` | 打开选中结果（跳转到命中/路径） |
| `Search(FileName)` / `Search(FullText)` 输入 | `Tab` | 预览选中结果（文档/路径预览，不压栈） |
| `Search(FileName)` / `Search(FullText)` 输入 | `PageDown` / `PageUp` | 结果翻页 |
| `Search(FileName)` / `Search(FullText)` 输入 | `Esc` | 取消并保留原文档 |
| IndexPanel | `j` / `k`、`u`、`r`、`c`、`Esc` | 选择/更新/重建确认/取消 Job/关闭 |
| Confirm | `y` / `n`、`Enter`、`Esc` | 确认/取消 |
| Help | `j` / `k`、`Esc` | 滚动/关闭 |

### 2.2 输入处理规则

- 查询输入使用 `TextInput`，按字素簇处理光标、删除与组合字符；不把粘贴内容当作快捷
  键序列。
- `Esc` 在输入未完成时取消当前模式，不退出程序；`Ctrl+C` 始终是取消当前模式/退出确
  认的显式路径。
- 文件树/上下文窗格的 `Enter` 打开选中项；文档窗格 `Enter` 优先激活光标所在链接/高
  亮，否则不动作。
- Normal 模式方向键在文档窗格仅做垂直滚动；MVP1 不实现文档水平滚动。
- 窗口 resize 不改变模式；布局重算后若焦点窗格被隐藏，焦点回退到文档窗格。

## 3 文件树

### 3.1 数据模型

```rust
pub struct FileTreeState {
    pub roots: Vec<TreeNode>,             // 顶层节点，按 server 返回顺序
    pub selected: Option<DocumentPath>,
    pub expanded: BTreeSet<DocumentPath>,
    pub loading: bool,
    pub scan_complete: bool,
    pub scan_updated_at: Option<Timestamp>,
    pub error: Option<ErrorInfo>,
    pub prefix_pages: HashMap<Option<DocumentPath>, PageInfo>,
}

pub struct TreeNode {
    pub path: DocumentPath,
    pub title: Option<String>,
    pub state: DocumentState,
    pub is_dir: bool,                     // 由路径前缀/列表分组推导，不访问文件系统
    pub children: Vec<TreeNode>,
}
```

### 3.2 加载与刷新

- 启动时调用 `document.list(prefix = None, page = { offset: 0, limit: FILES_LIMIT })`，
  返回 `DocumentListReply { documents, page, scan_complete, scan_updated_at }`；
- 目录展开调用 `document.list(prefix = Some(dir), page)`；按 `PageInfo` 加载更多页，结果
  按路径稳定排序/分组；
- `TreeNode.is_dir` 由返回的路径层级构建；不向 server 发送目录存在性探测；
- `scan_complete = false` 时在文件树顶部显示“扫描覆盖有限”提示，仍展示已知文档；
- `workspace.scan_updated` 在可见路径集合变化时到达（新增、删除、改名、忽略规则；即使
  文档总数不变，改名也触发；server 在 250 ms 内合并）。收到后重新拉取当前可见前缀和
  根页；保留仍存在路径的展开/选中状态，路径消失时选择回退到最近可见父级/文档；
- `document.list` 分页过程中若 `scan_updated_at` 变化，丢弃旧页并从第一页重读，不跨
  扫描版本拼接页；
- `document.changed` 到达时对相关路径标记过期或更新；文档删除后从树中移除并清空当前
  文档（若打开的是被删文档）。

### 3.3 操作

- 选中文档按 `Enter` 打开：构造 `DocumentViewRequest`（`latest`、当前文档视口宽高、
  `theme_mode`），递增 generation；
- `Right`/`Left`（或 `l`/`h`）展开/折叠目录；折叠不改变已打开文档；
- 树面板只请求 `document.list`，不自行扫描文件系统；`workspace.scan_updated` 事件是
  刷新唯一入口（启动初读除外）。

## 4 文档阅读、大纲与反链

### 4.1 文档阅读

- 文档面板消费 `View`；不解析 Markdown，不计算行宽、断行或表格布局；
- 首次打开请求 `DocumentViewRequest { path, viewport, version: None, theme_mode }`；
  返回 `View { document, version, viewport, total_lines, lines, media, diagnostics }`；
  MVP1 `View.media` 固定为空数组。
- 滚动只改变 `viewport.start_line`；当前视口缓存命中时立即重绘，未命中时按缓存视口
  请求 `exact`（同版本）或 `latest`（失效后）；`max_view_lines` 限制单次高度；
- 状态栏显示路径、当前布局行/`total_lines`、模式、文档版本（可简写）、索引状态与
  连接状态；不显示 server 绝对路径；
- 行内诊断 `ViewDiagnostic` 在对应 `source_span` 显示标记/下划线，详情浮层显示
  `severity`、`code`、`message`；workspace 级健康结果不在 MVP1 TUI 展示；
- 媒体在 MVP1 已由 server 降级为普通 `LineKind::Text` 行与 `Span`（公式/Mermaid 源码、
  图片替代文本与目标）；client 按普通文本行栅格化，不消费 `View.media`，不调用
  `media.read`，不依赖媒体事件或图片协议渲染。

### 4.2 大纲

- 打开文档后请求 `document.outline(path)`，返回 `DocumentOutline { version, nodes }`；
  `OutlineNode { level, title, anchor, block_id?, source_span }`；
- 大纲面板按 `level` 缩进展示；选中节点 `Enter` 跳转到 `source_span`（或由
  `anchor` 解析到节点位置）；跳转前压入导航栈；
- `document.changed` 使大纲失效并重新请求；`document.version_mismatch` 时按最新版本
  重取；大纲不可用不影响正文阅读。

### 4.3 反链

- 打开文档后请求 `document.backlinks(path, page)`；返回 `DocumentBacklinks { backlinks,
  page, index_version }`；每个 `Backlink { source, source_span, anchor? }`；
- 反链面板展示 `source` 与源码位置；`Enter` 打开来源文档并传入 `source_span`，server
  返回包含引用位置的实际视口；
- 索引缺失/损坏（`index.unavailable`）时面板显示不可用提示，正文阅读仍可用；
- `index.updated` 到达后按 `IndexVersion` 重新查询反链；旧查询结果丢弃；索引重建期间
  可显示旧结果并标“索引滞后”。

## 5 搜索与文件名查找

### 5.1 会话模型

```rust
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct QueryId(u64);

pub struct SearchSession {
    pub kind: SearchKind,
    pub query: String,
    pub query_id: QueryId,
    pub page_offset: usize,
    pub response: Option<SearchResponse>,
    pub selected: usize,
    pub loading: bool,
    pub error: Option<ErrorInfo>,
    pub index_version: Option<IndexVersion>,
}

pub enum SearchKind {
    FileName,
    FullText,
}


pub enum SearchResponse {
    Query(SearchQueryReply),
    Find(SearchFindReply),
}
```

- `search.query` 与 `search.find` 的 `Reply.warnings`（如显式启用拼音时的
  `index.pinyin_unsupported`）通过通用 warning 提示展示，不影响结果列表与选中项，也
  不视为错误。

### 5.2 文件名查找

- 打开 `Search(FileName)` 模式，输入变化去抖 150 ms 后调用 `search.find(pattern, path: None,
  page)`；`SearchFindRequest.pattern` 是文件名/路径片段；
- 结果 `FindHit { path, title?, score? }` 保持 server 返回顺序；展示相对工作区路径与
  可选标题；不自行重排或做模糊匹配；
- 选中结果 `Enter`：打开 `path` 的 `latest` View，从文档起点开始（`find` 无正文命中
  坐标）；
- `PageInfo.truncated = true` 时显示截断提示，支持 `PageDown` 加载下一页；
- `index.unavailable` 时显示“索引不可用，无法查找”；文件树仍可通过 `document.list`
  浏览并打开已扫描文件；不把查找错误显示为连接断开。

### 5.3 全文检索

- 打开 `Search(FullText)` 模式，输入变化去抖后调用 `search.query(query, path: None,
  page)`；查询按纯文本传递，词边界与分词由 server 处理；
- 结果 `SearchHit { path, title?, score, snippet }`，`snippet.text` 展示摘要，
  `snippet.highlights` 标出高亮；`SearchSnippet.source_span` 是片段源码范围，`highlights`
  为 1-based Unicode 标量列、结束端开后区间；
- 打开命中：取 `highlights` 中第一个源码区间作为 `DocumentViewRequest.source_span`
  传入；`highlights` 为空时不传 `source_span`，从文档起点打开（例如仅命中 `path`
  的派生字段）；不自行计算布局行；
- server 返回的 `View.viewport.start_line` 是包含命中的实际视口，TUI 保存并在文档
  面板打开，保留搜索会话与选中项以便返回；
- 结果按 `IndexVersion` 标记；`index.updated` 后丢弃旧结果并重新查询；`PageInfo`
  游标/页大小受 `limits.max_results` 约束；不跨版本拼接分页结果；
- 中文两字与多字查询均直接交给 server；TUI 不做词边界假设或客户端模糊匹配；
- 查询超时/`runtime.overloaded`：保留旧结果并提示，输入不被阻塞；连续输入时取消或
  忽略旧请求结果，只接受当前 `query_id` 的响应。

## 6 跳转与导航栈

### 6.1 位置与栈

```rust
pub struct Location {
    pub path: DocumentPath,
    pub anchor: Option<AnchorId>,
    pub source_position: Option<SourcePosition>,
    pub source_span: Option<SourceSpan>,
    pub start_line: usize,
    pub total_lines: Option<usize>,
}

pub struct NavigationStack {
    pub entries: Vec<Location>,
    pub index: usize,
    pub max_depth: usize,
}

pub enum JumpTarget {
    Path(DocumentPath),
    PathWithSourceSpan { path: DocumentPath, span: SourceSpan },
    Outline { path: DocumentPath, node: OutlineNode },
    Link { path: DocumentPath, anchor: Option<AnchorId> },
    Backlink { source: DocumentPath, span: SourceSpan },
}
```

规则：

- 跳转前把当前位置（含当前 `path`、源码位置/span、滚动起点）写入当前项并截断前进
  历史；`Ctrl+O`/`Ctrl+I` 在栈内移动，不重复压栈；
- 目标文档加载失败时保留当前文档并提示 `ErrorInfo`；不写入失败位置；
- 锚点跳转：优先将 `OutlineNode.source_span` 或 `Backlink.source_span` 作为
  `source_span`；仅给出 `anchor` 时先请求目标文档 `document.outline`，找到同
  `anchor` 的 `OutlineNode` 后取 `source_span`；找不到时打开文档起点并提示“锚点未
  找到”；
- `ViewLink` 跳转：`Document`/`Resource` 且有 `resolved_path` 时打开目标路径；
  `External` 不离开终端、仅显示目标；`Unresolved` 显示不可解析提示；带 `anchor`
  按上条规则解析；
- 跳转使用 `source_span` 时 `source_position` 必须为 `None`（协议约束，二者互斥）；
- server 返回 `document.version_mismatch` 时按 `latest` 重试一次；仍失败保留当前
  视图；
- 计划中的锚点跳转若在目标文档中无法定位，不把错误状态写入导航栈。

## 7 索引更新、重建与 Job 状态

### 7.1 入口与状态

MVP1 的 CLI 不提供 `index` 命令（MVP2），索引操作入口位于 TUI 的 `IndexPanel`：

```rust
pub struct IndexPanelState {
    pub status: Option<IndexStatus>,                  // 自动/手动当前任务进度的来源
    pub manual_jobs: HashMap<JobId, IndexTaskView>,   // 仅本会话 Accepted 的手动 Job
    pub confirming_rebuild: bool,
    pub loading: bool,
    pub error: Option<ErrorInfo>,
    pub last_result: Option<IndexJobResult>,
}

pub struct IndexTaskView {
    pub job_id: JobId,
    pub kind: IndexTaskKind,              // Rust: Building | Updating | Rebuilding；wire: building | updating | rebuilding
    pub state: JobState,                  // Queued | Running | Cancelling | ...
    pub progress: JobProgress,
    pub started_at: Instant,
}
```

- `status.task` 是当前任务进度的唯一来源：自动建库/自动增量与手动任务都通过它展示；
  自动任务不在 `manual_jobs`，不订阅 `Job` scope，也不发送 `runtime.job.*` 事件。
- `manual_jobs` 只在收到本会话 `index.update`/`index.rebuild` 的 `Accepted` 后插入，用于
  消费 Job 事件、展示终态与判定归属。只有 `job_id` 在 `manual_jobs` 且状态为
  `Queued`/`Running` 时才显示取消入口；`index.status.task.job_id` 或 `index.busy` 的
  `details.job_id` 不能单独作为取消依据。

### 7.2 操作流程

1. 启动或打开面板时调用 `index.status`；展示 `state`、可选 `task`、`index_version`、
   `documents`、`coverage` 与 `last_error`；`task` 可能是自动任务或手动任务。
2. `u` 调用 `index.update(paths: None)`；返回 `Accepted { job_id }` 后写入 `manual_jobs`
   并订阅 `Job(job_id)`；`r` 先进入确认覆盖层，确认后调用 `index.rebuild()`；`c` 仅在
   当前 `job_id` 属于 `manual_jobs` 且状态为 `Queued`/`Running` 时调用
   `runtime.job.cancel`，自动任务不显示取消入口。
3. 收到 `runtime.job.progress` 更新对应手动 Job 的 `progress`；
   `runtime.job.completed` / `failed` / `cancelled` 更新手动 Job 终态；随后重新调用
   `index.status`，并在 `index.updated` / `index.failed` 到达时刷新状态、搜索与反链。
4. 索引缺失：`state=missing`、`task.kind=building` 时显示首次构建进度；该任务通常为
   server 自动任务，只从 `index.status` 展示进度，不显示取消入口；没有任务时提示按 `u`
   建立索引；文件树通过 `document.list` 继续可用，搜索/反链显示不可用。
5. 重建：旧索引可读时继续展示旧搜索结果/反链并标“索引滞后”；`index.rebuild` 期间
   不重复提交；成功切换后刷新 `IndexVersion` 与结果；失败保留旧索引/旧结果，显示
   `last_error` 与 `index.failed`。
6. 错误处理：
   - `index.busy`：显示已有任务的 `kind` 与 `job_id`，不排队、不重复提交；仅当
     `job_id` 在本会话 `manual_jobs` 中且可取消时显示取消入口，自动任务只展示进度；
   - `index.failed`：显示失败原因；有旧索引时继续阅读与旧结果，无旧索引时搜索不可
     用；
   - `index.unavailable`：搜索/反链面板显示不可用，阅读与文件树可用；
   - `protocol.limit_exceeded`：提示结果/请求超限并调整分页；
   - `runtime.job_not_found`：若为已淘汰或会话变更的手动 Job，清除对应 `manual_jobs`
     记录并刷新 `index.status`；若来自自动任务 JobId，仅刷新 `index.status`，保留其
     `task` 进度，不把自动任务当失败。
7. `runtime.resync_required` 到达时：重新查询 `index.status`（保留自动任务进度）与
   `manual_jobs` 中各手动 Job 的 `runtime.job.status`；未知手动 Job 从 `manual_jobs`
   清除，自动任务不调用 `runtime.job.status`。

### 7.3 事件与终态

| 事件 | 处理 |
| --- | --- |
| `runtime.job.queued` | 任务已排队，显示 `Queued` |
| `runtime.job.progress` | 更新 `done`/`total`/`message`，节流重绘 |
| `runtime.job.cancelling` | 显示取消中，禁用重复操作 |
| `runtime.job.completed` | 读取 `JobInfo.result`（`IndexJobResult`），刷新索引状态/搜索/反链 |
| `runtime.job.failed` | 显示 `ErrorInfo`，保留旧索引语义，刷新状态 |
| `runtime.job.cancelled` | 提示已取消，刷新状态并允许再次操作 |
| `index.updated` / `index.failed` | 更新 `IndexStatus`，使搜索/反链过期，必要时重取当前 View；自动任务完成也通过这里收敛 |

`runtime.job.*` 只对 `manual_jobs` 中的本会话手动任务生效；自动任务不会收到这些事件，
其进度只由 `index.status.task` 更新。

## 8 只读刷新与空状态

- 文档被外部修改：`document.changed` 触发当前 View 刷新，保留滚动位置和源位置；版本
  变化导致旧选择/高亮失效时提示并清除；`history_state=lagged` 仅显示警告，不阻止阅读。
- 文件新增/删除/重命名：`workspace.scan_updated`（含数量不变的改名）触发文件树刷新；
  `document.changed` 用于正文变化；当前文档删除显示空态，不静默重用旧正文。
- 反链/搜索结果过期：按 `IndexVersion` 重新查询，旧结果不覆盖新结果；索引不可用/重建
  时展示明确差异，不把“索引不可用”误报为“无结果”。
- 空态文案：
  - 无文件：“工作区没有可显示的 Markdown 文档”；
  - 无搜索结果：“没有匹配结果”；索引缺失则“索引不可用”；
  - 无大纲/反链：“当前文档没有大纲/反链”，索引不可用时显示不可用；
  - 文档为空：显示空文档提示，仍保留路径与状态栏。
- 健康入口：`h` 打开占位覆盖层，显示“健康检查将在 MVP2 提供”，不发送
  `health.check`。
- 所有外部文本（文档、路径、搜索结果、错误消息）按不可信内容处理，不直接拼接为终端
  控制序列或命令；终端输出只通过栅格化器写入。

## 9 测试重点

- 文件树：分页、扫描覆盖不完整、展开/折叠、刷新后保持选择、删除当前文档、数量不变
  的改名触发刷新、`scan_updated_at` 变化重置分页；
- 阅读：滚动/翻页、缓存、`max_view_lines`、诊断标记、媒体降级文本；
- 大纲/反链：定位跳转、索引缺失降级、`IndexVersion` 过期；
- 搜索：去抖、过期响应丢弃、空结果/截断/错误、`highlights` 首个区间跳转、空
  `highlights` 从起点打开、`find` 无坐标行为、`index.pinyin_unsupported` 警告不影响结果；
- 导航栈：压栈/后退/前进、失败不压栈、锚点解析、版本变化后的行为；
- 索引面板：首次构建（自动）、手动更新、重建确认、进度、失败回退、`index.busy`、
  自动任务无取消入口、仅本会话可取消手动 Job 可取消、`runtime.job_not_found` 与
  `runtime.resync_required`；
- 空态与错误文案：覆盖不完整、无结果、索引不可用、文档删除。

布局与视觉规则见 [tui-rendering.md](tui-rendering.md)；测试环境与 CI 见
[ci-testing.md](ci-testing.md)。
