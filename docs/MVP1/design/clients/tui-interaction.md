# TUI 交互方案

> 文档状态：评审中 · 最后复核：2026-12-23

> MVP1 的交互围绕“找—读—跳转”：文件树与搜索找文档，文档面板读内容，大纲、反链、链接与导航栈负责跳转。

**负责人**：silkage15

**相关文档**：[clients 设计入口](README.md) · [TUI 事件循环](tui.md) · [TUI 布局与渲染](tui-rendering.md) · [protocol document](../../../crates/mdctrl-protocol/domain/document.md) · [protocol search](../../../crates/mdctrl-protocol/domain/search.md) · [protocol index](../../../crates/mdctrl-protocol/domain/index.md) · [protocol health](../../../crates/mdctrl-protocol/domain/health.md) · [mdctrl-tui 搜索、健康与跳转](../../../crates/mdctrl-tui/search-health.md) · [mdctrl-cli 命令](../../../crates/mdctrl-cli/commands.md)

## 1 范围与状态划分

MVP1 TUI 为只读界面，不提供编辑、保存、写入审批或健康检查。全部状态保存在 [`ViewSession`](tui.md#71-状态模型) 中，本文只定义其中与交互有关的部分：

```rust
pub enum InputMode {
    Normal,
    Search(SearchKind),
    /// Navigation or context pane shown as an overlay in narrow layouts.
    Panel(PaneId),
    IndexPanel,
    Health,
    Help,
    Confirm(ConfirmKind),
}

pub enum ConfirmKind {
    RebuildIndex,
    /// Quitting would cancel a running manual index job.
    QuitWithJob,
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
- 所有打开/跳转/查询通过 `Backend` 发送 protocol 请求，不读取工作区文件；目录展开、
  链接选择和页签切换只改变本地状态。
- 不显示绝对路径、密钥或工作区外路径；状态栏显示工作区相对 `DocumentPath`。

## 2 键位与模式

### 2.1 默认键位

键位可通过本机配置覆盖；启动时检测冲突并提示。MVP1 默认值：

| 模式 | 焦点 | 键位 | 动作 |
| --- | --- | --- | --- |
| Normal | 任意 | `j` / `Down`、`k` / `Up` | 列表下移/上移一项，文档滚动一行 |
| Normal | 任意 | `Ctrl+D` / `Ctrl+U`、`PageDown` / `PageUp` | 当前窗格翻页 |
| Normal | 任意 | `g` / `G` | 当前窗格首项/末项，文档首行/末行 |
| Normal | 任意 | `Tab` / `Shift+Tab` | 切换焦点窗格 |
| Normal | 任意 | `1` / `2` / `3` | 聚焦导航/文档/上下文，窄布局中打开对应覆盖层 |
| Normal | 任意 | `o` / `b` / `m` | 显示大纲/反链/元数据并把焦点移到上下文窗格，窄布局中打开覆盖层 |
| Normal | 任意 | `Ctrl+O` 或 `[`、`]` | 导航栈后退、前进 |
| Normal | 任意 | `/` | 全文搜索（`Search(FullText)`） |
| Normal | 任意 | `f` / `Ctrl+P` | 文件名查找（`Search(FileName)`） |
| Normal | 任意 | `i` | 打开索引面板 |
| Normal | 任意 | `H` | 健康入口占位 |
| Normal | 任意 | `?` | 帮助覆盖层 |
| Normal | 任意 | `q` / `Ctrl+C` | 退出。有本会话的索引任务在运行时先确认 |
| Normal | 文件树 | `l` / `Right`、`h` / `Left` | 展开目录；折叠目录，已折叠或选中文档时移到上级目录 |
| Normal | 文件树 | `Enter` | 打开文档，或展开/折叠目录 |
| Normal | 文档 | `n` / `p` | 选择下一个/上一个链接 |
| Normal | 文档 | `Enter` | 激活选中的链接，没有选中时不动作 |
| Normal | 上下文 | `Enter` | 跳转到选中的大纲节点或反链 |
| Panel | 覆盖层中的窗格 | 与 Normal 中该窗格的键位相同，另有 `Esc` | 打开目标后覆盖层自动关闭；`Esc` 关闭 |
| Search | 输入框 | 可打印字符、`Backspace`、`Delete`、`Left` / `Right` | 编辑查询输入 |
| Search | 输入框 | `Up` / `Down`、`PageDown` / `PageUp` | 选择结果、结果翻页 |
| Search | 输入框 | `Enter` | 打开选中结果（跳转到命中/路径） |
| Search | 输入框 | `Tab` | 预览选中结果（不压栈） |
| Search | 输入框 | `Esc` | 取消并保留原文档 |
| IndexPanel | 面板 | `u`、`r`、`c`、`Esc` | 更新、重建（需确认）、取消本会话任务、关闭 |
| Confirm | 对话框 | `y` / `Enter`、`n` / `Esc` | 确认、取消 |
| Help、Health | 覆盖层 | `j` / `k`、`Esc` | 滚动、关闭 |

键位的取舍：

- 多数终端不能区分 `Tab` 与 `Ctrl+I`，也不能区分 `Backspace` 与 `Ctrl+H`。因此前进使用 `]`，健康入口使用 `H`，不绑定 `Ctrl+I` 与 `Ctrl+H`。`[` 与 `]` 是普通可打印字符，各终端都能可靠上报。
- `h` 只用于折叠目录，健康入口使用大写 `H`。大写键以字符判断，不依赖 `Shift` 修饰标记，因为各终端的上报方式不同。
- `n` 在 Confirm 中表示取消，在文档中选择链接，两者处于不同模式。`p` 与 `Ctrl+P` 是不同的按键。
- 输入框优先接收所有可打印字符，`/`、`[`、`q`、`?` 等在其中只是文本。
- 帮助覆盖层的内容由 `KeyMap` 生成，不单独维护文字，因此与实际键位始终一致。

### 2.2 输入处理规则

- 查询输入使用 `TextInput`，按字素簇处理光标、删除与组合字符；不把粘贴内容当作快捷
  键序列。
- 文件树/上下文窗格的 `Enter` 打开选中项；文档窗格 `Enter` 激活用 `n`/`p` 选中的链接，
  见[位置与栈](#61-位置与栈)。
- `Esc` 关闭当前覆盖层或取消输入，在 Normal 模式清除链接选择，不退出程序。
- `Ctrl+C` 在 Normal 模式等同 `q`，在其他模式等同 `Esc`，只关闭当前一层。
- raw 模式下 `Ctrl+C` 是普通按键而不是信号；外部发送的 SIGINT 与 SIGTERM 见 [CLI 信号处理](cli.md#45-信号处理)。
- 键位先按模式、再按焦点窗格查找，未绑定的键忽略。同一模式和焦点下的重复绑定在启动时报告，并保留默认值。
- Normal 模式方向键在文档窗格仅做垂直滚动；MVP1 不实现文档水平滚动。
- 窗口 resize 不改变模式，只有 `Panel` 例外：变宽后它对应的窗格恢复显示，覆盖层关闭，
  焦点移到该窗格。变窄后若焦点窗格被隐藏，焦点回退到文档窗格。

## 3 文件树

### 3.1 数据模型

```rust
pub struct FileTreeState {
    /// Tree on screen. Replaced as a whole when a load finishes.
    pub roots: Vec<TreeNode>,
    pub selected: Option<TreeKey>,
    pub expanded: BTreeSet<DirKey>,
    pub scan_complete: bool,
    pub scan_updated_at: Option<Timestamp>,
    /// Largest `updated_at` seen in `workspace.scan_updated`.
    pub latest_event: Option<Timestamp>,
    pub truncated: bool,                  // more than MAX_TREE_DOCUMENTS
    pub load: Option<TreeLoad>,
    pub current_summary: Option<DocumentSummary>, // latest accepted for the open path
    /// Load again even if no newer event was seen.
    pub refresh_pending: bool,
    pub error: Option<ErrorInfo>,
}

/// Directory path relative to the root, without a trailing slash.
/// Not a `DocumentPath`, which always names a Markdown document.
pub struct DirKey(String);

pub enum TreeKey {
    Dir(DirKey),
    Document(DocumentPath),
}

pub struct TreeNode {
    pub name: String,
    pub key: TreeKey,
    pub document: Option<DocumentSummary>, // None for directories
    pub children: Vec<TreeNode>,
}

pub struct TreeLoad {
    pub request: RequestId,
    pub offset: usize,
    pub scan_updated_at: Option<Timestamp>, // from the first page
    pub restarts: u8,
    pub documents: Vec<DocumentSummary>,
}
```

目录由文档路径的层级推导，不访问文件系统，也不向 server 探测目录是否存在。

### 3.2 加载与刷新

文件树读取完整的文档清单后在本地构建，目录展开和折叠不发送请求。每项保留摘要，显示路径、标题和状态，不含正文。

| 步骤 | 规则 |
| --- | --- |
| 分页 | `document.list(prefix = None, page)`，`limit` 取 `Welcome.limits.max_results`。取得一页后再请求下一页，同一时刻最多一个在途请求 |
| 后台构建 | 结果累积在 `TreeLoad` 中，全部取完后一次替换显示的树。首次加载还没有旧树，因此逐页显示 |
| 版本变化 | 某页的 `scan_updated_at` 与第一页不同时，丢弃已取的页，从第一页重新开始，不拼接两个版本 |
| 重试上限 | 一次加载最多重新开始 3 次。仍不稳定时放弃本次加载，保留旧树；没有旧树时显示最后一次取得的部分，并标明“正在更新”。同时设置 `refresh_pending`，至少 1 s 后再试 |
| 数量上限 | 最多载入 50 000 篇。超过时停止翻页，在树顶部提示总数，并建议用 `f` 查找 |
| 取消 | 退出、断线或收到 `runtime.resync_required` 时取消在途请求。已过期的回复按 `RequestId` 丢弃 |

server 端的列表通常在 250 ms 窗口结束时替换，扫描完成时可提前替换，因此重试主要发生在扫描期间，版本仍可分配且工作区停止变化后即可收敛，见[清单与状态](../server/workspace.md#8-已发布清单与状态)。

刷新由 `workspace.scan_updated` 触发，它覆盖新增、删除、改名和忽略规则变化，包括文档总数不变的改名。同一次 server 运行内 `scan_updated_at` 严格递增，可以比较先后，但不表示变化发生的时间：

- 收到事件时，`latest_event` 取它与 `updated_at` 的较大者。`latest_event` 大于已显示的 `scan_updated_at` 时需要刷新；不大于时说明显示的清单已经包含该变化，忽略事件。例如加载期间到达的事件，其变化可能已在取得的清单中。
- 需要刷新且没有加载在进行时立即开始；已有加载时等它完成，再用新的 `scan_updated_at` 重新比较，仍然落后才再加载一次。
- 收到 `runtime.resync_required` 时事件可能已丢失，设置 `refresh_pending`，无论比较结果如何都重新加载一次。
- `Timestamp` 上限也是有效版本，收到同值事件仍忽略。按[版本耗尽提议](../server/workspace.md#8-已发布清单与状态)，`document.list` 返回 `internal` 时终止本次加载，清除待重试标记，丢弃未完成的分页，保留上次完整树并标明过期。首次加载时撤下部分树，显示错误。不要仅凭 `internal` 推断原因。重新连接时清空版本与缓存，从第一页开始。
- `scan_complete = false` 期间两次加载的开始时间至少相隔 1 s，最后一次事件一定会被处理。
- 每帧最多处理一页，构建和替换不影响输入。`scan_complete = false` 时在树顶部显示“扫描尚未完成”。

替换时按 `TreeKey` 恢复展开和选中状态。选中项已不存在时，退到最近的上级目录。当前打开的文档若已从清单中消失，由文档窗格重新请求 View 后显示空态，不由文件树判断。
只修改内容不会触发文件树刷新：

| 变化 | 文件树 |
| --- | --- |
| 当前文档的正文 | 不变，不发送 `document.list` |
| 当前文档的标题或状态 | `document.changed` 后用元数据更新摘要，读取失败时标记状态，不为此请求清单。扫描覆盖变化由扫描事件处理 |
| 其他文档的标题或状态 | 没有通知，随下一次因成员变化或重新同步而进行的加载更新，不保证时限 |
| 新增、删除、改名、忽略规则 | 由 `workspace.scan_updated` 触发重新加载 |

**分页与元数据并发**。清单的摘要可能比实时元数据晚 250 ms 才更新。树的成员只由清单决定，标题按同一 server、同一路径的文档修订号合并，不能用清单时间戳判断正文的新旧。

1. 只接受当前路径、当前请求和当前代次的 `document.metadata` 回复。将 `summary` 记入 `current_summary`，同步更新已显示和已收集的同路径节点。节点尚未载入时只记摘要。切换文档时清空当前摘要。
2. 每页加入、首次逐页显示和最终替换前，都将该页节点与同路径的已显示节点、当前摘要比较。有版本者优先于无版本者，`version.revision` 较大者提供标题、状态及其余摘要字段。旧元数据晚到时也遵守此规则。分页重试保留当前摘要。
3. 状态可在修订号不变时变化。修订号相同或都缺失且状态冲突时，先按新清单显示，替换后对当前路径再查一次元数据，以该次有效回复校正状态，不递归刷新。路径不在清单或超出载入上限时不补建节点。

50 000 篇、每页 1000 项时共 50 次顺序请求。每项以约 200 字节估算，树与加载中的副本合计约 20 MB，实际数值在实现后测量。

### 3.3 操作

- 选中文档按 `Enter` 打开：构造 `DocumentViewRequest`（`latest`、当前文档视口宽高、
  `theme_mode`），递增 generation；
- `l`/`Right` 与 `h`/`Left` 展开和折叠目录，不发送请求，不改变已打开文档；
- 树面板只请求 `document.list`，不自行扫描文件系统。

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
- 大纲面板按 `level` 缩进展示；选中节点 `Enter` 以大纲的 `version` 发送 `exact` 请求并跳转
  到 `source_span`；跳转前压入导航栈；
- `document.changed` 使大纲失效并重新请求；`document.version_mismatch` 时按最新版本
  重取；大纲不可用不影响正文阅读。

### 4.3 反链

- 打开文档后请求 `document.backlinks(path, page)`；返回 `DocumentBacklinks { backlinks,
  page, index_version }`；每个 `Backlink { source, source_span, anchor? }`；
- 反链面板展示 `source` 与源码位置；`Enter` 打开来源文档并传入 `source_span`，server
  返回包含引用位置的实际视口，随后按[跳转后的核对](#62-跳转后的核对)确认；
- 索引缺失/损坏（`index.unavailable`）时面板显示不可用提示，正文阅读仍可用；该
  后台错误不写入状态栏，窄终端仍保留路径与 `idx` 状态；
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
- server 返回的 `View.viewport.start_line` 是按当前文档定位的实际视口，索引滞后时可能看不到命中。TUI 保存并在文档
  面板打开，保留搜索会话与选中项以便返回；高亮前按[跳转后的核对](#62-跳转后的核对)确认；
- `snippet.text` 是 `source_span` 对应源码的原样切片，可能含有 Markdown 标记。显示时
  从 `source_span.start` 起逐个标量推进行列，把 `highlights` 换算为片段内的位置，再按
  [不可信文本的显示](tui-rendering.md#44-不可信文本的显示)替换控制字符、扩展到完整的字素簇并截断。
  片段可能含有 ESC、C1 或双向控制符，不能直接写入终端；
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
  历史；后退（`Ctrl+O` 或 `[`）与前进（`]`）在栈内移动，不重复压栈；
- 目标文档加载失败时保留当前文档并提示 `ErrorInfo`；不写入失败位置；
- 锚点跳转：大纲节点直接使用 `OutlineNode.source_span`；仅给出 `anchor` 时先请求目标
  文档 `document.outline`，找到同 `anchor` 的 `OutlineNode` 后取 `source_span`；找不到时
  打开文档起点并提示“锚点未找到”；
- 链接按 `ViewLink.kind` 处理：

| `kind` | `Enter` 的结果 |
| --- | --- |
| `Document` | 打开 `resolved_path`，带 `anchor` 时按上条规则定位 |
| `Resource` | 在状态栏显示目标路径，提示终端内不支持打开。图片和其他文件不是 Markdown 文档，请求 `document.view` 会得到 `path.rejected` |
| `External` | 在状态栏显示替换控制字符后的完整地址，供用户自行复制。不访问网络，不启动外部程序，不输出 OSC 8 超链接 |
| `Unresolved` | 提示目标不存在 |

- 跳转使用 `source_span` 时 `source_position` 必须为 `None`（协议约束，二者互斥）；
- 计划中的锚点跳转若在目标文档中无法定位，不把错误状态写入导航栈。

**选择链接**。`n`/`p` 按行、列次序在当前视口的链接间移动，选中项反色显示并在状态栏给出目标。一个链接折成多行或因强调标记分成多个片段时，相邻片段的 `ViewLink` 相同且源码区间相接，算作一个链接。到达视口边缘后继续按键，滚动一页再选择下一个，到文档首尾时停止。滚动使选中项离开视口、文档版本变化或 resize 后清除选择。同一行有多个链接时可以依次选中，不受行数限制。

### 6.2 跳转后的核对

坐标的来源决定定位是否可靠，见 [server 的说明](../server/view.md#43-各类跳转)：

| 来源 | 请求方式 | 收到 View 后 |
| --- | --- | --- |
| 大纲、锚点 | `exact`，带 `DocumentOutline.version` | 直接显示。返回 `document.version_mismatch` 时重新取大纲，按 `anchor` 再定位一次，仍失败则以 `latest` 打开文档起点 |
| 检索命中 | `latest` | 以 `SearchSnippet` 的原文为依据，按下面的规则核对 `highlights` 覆盖的片段 |
| 反链 | `latest` | 检查该区间内的片段是否带有链接，且 `resolved_path` 为跳转前的文档；渲染器在软换行处插入的无链接空白片段不计为失配 |

```rust
pub enum JumpCheck {
    None,
    /// The whole snippet: decoded spans need the source around the hit.
    Snippet {
        snippet: SearchSnippet,
        version: Option<DocumentVersion>,
        verified: Vec<SourceSpan>, // merged, disjoint source ranges
        mismatch: bool,
    },
    LinkTo(DocumentPath),
}

pub enum JumpVerdict {
    Match,
    Mismatch,
    Unknown,
}
```

**检索命中的核对**。对视口中每个与 `highlights` 相交的 `Span`，从 `snippet.text` 取出相同坐标的原文，再与 `Span.text` 比较：

| `Span` 的情形 | 比较方法 | 结果 |
| --- | --- | --- |
| 逐字片段，即 `source_span` 在同一源码行且列数等于标量数 | 取命中覆盖的部分，两侧都替换控制字符，并把 Tab 视为空格，再逐标量比较 | 相同为 `Match`，否则 `Mismatch` |
| 单元片段，如实体、转义、Tab、行结束符 | 取该片段 `source_span` 覆盖的全部原文，按下面的规则解码后与 `Span.text` 比较 | 相同为 `Match`，不同为 `Mismatch`，不能解码为 `Unknown` |
| 所需的原文超出 `snippet.source_span` | 没有依据 | `Unknown` |

解码只覆盖不需要额外数据的写法：反斜杠加 ASCII 标点取该标点；十进制与十六进制数字实体取对应字符；`&amp;`、`&lt;`、`&gt;`、`&quot;`、`&apos;`、`&nbsp;` 取对应字符；Tab 对应一个或多个空格；以行结束符开头的单元对应一个空格；其余标量保持不变，最后替换控制字符。原文含有其他命名实体时为 `Unknown`，不为此引入完整的实体表。

**媒体降级与折行空白**。命中落在带 `layout.media_fallback` 或 `layout.media_unsupported` 诊断源码区间的片段（例如公式的降级文本）时，显示文字不再代表原文，跳过这些片段并保持 `Unknown`，不判为 `Mismatch`。布局在折行处可能省略片段间的一个空白；相邻已验证区间之间的原文切片全为空白时视为可接受间隔，不要求该空白本身有片段。

**汇总以完整覆盖为准**。没有 `highlights` 时跳过核对，不显示正文高亮。其余情况按下列顺序判断：

1. 任一片段为 `Mismatch`，本次跳转的整体结果就是 `Mismatch`，即使其他片段尚未进入视口也不再高亮。
2. 对每个比较成功的片段，仅记录它与各命中区间的交集。按源码行和标量列合并重叠或相接的右开区间，不能用显示宽度或扩展后的字素簇范围补足覆盖。无法解码的片段不计入覆盖。
3. 只有每个非空命中区间都被已验证区间的并集完整覆盖，且没有无法核对的部分，才得到 `Match`。区间之间的 Markdown 标记无需覆盖。其余情况为 `Unknown`，包括只看到相同前缀、一个区间完全缺失或命中跨页尚未看完。整组通过后才把区间交给渲染器。

请求的视图尚未返回时不核对，此时显示的旧视图不能说明命中位置。

正常滚动时只为同一次跳转、同一路径和同一 `DocumentVersion` 累积已验证区间，不保留额外正文，也不主动请求后续页。按 `RequestId` 与视图代次丢弃迟到回复。文档版本变化时清空核对记录，从新视口重新核对；切换路径、改选命中或替换检索结果时丢弃旧跳转记录。

| 结果 | 行为 |
| --- | --- |
| `Match` | 显示高亮 |
| `Mismatch` | 保留 server 给出的视口，不显示高亮，提示“位置可能已变化” |
| `Unknown` | 同上，提示“无法确认命中位置” |

后两种情况都在 `index.updated` 后刷新来源列表，不在 client 搜索正文来猜测新位置。例如索引时原文为 `a &gt; b`，之后改成 `a &lt; b`：区间与列数完全相同，但原文解码得到 `>`，View 显示 `<`，结果为 `Mismatch`。

核对只能证明该处显示的正是命中的文字，不能证明文档没有改动。文档改动后，同一坐标恰好又是相同文字时仍会高亮，这对用户没有误导。

**元数据命中**。若 `start_line` 为 0，且全部命中区间的终点都不晚于首个带源码坐标的片段起点，或已确认整篇文档没有布局行，可检查同一路径、同一版本的 `DocumentMetadata.frontmatter`。它非空时切换到元数据页签，提示“命中可能位于元数据”，窄布局下提示按 `m` 查看。此时不显示正文高亮，也不声称原键仍存在。元数据缺失、版本不符或只有当前页没有源码坐标时，仍按正文核对结果处理。

**元数据页签不抢占**。仅在首次进入该元数据命中状态时自动切换页签；用户随后切到其他页签时，同一命中的后续核对不会再次切回或重复提示。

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
2. `u` 调用 `index.update(paths: None)`；`r` 先进入确认覆盖层，确认后调用
   `index.rebuild()`；`c` 仅在当前 `job_id` 属于 `manual_jobs` 且状态为
   `Queued`/`Running` 时调用 `runtime.job.cancel`，自动任务不显示取消入口。
3. 收到 `Accepted { job_id }` 后写入 `manual_jobs`，订阅 `Job(job_id)`，在 `Subscribed`
   返回后查询一次 `runtime.job.status`，再与事件按[次序规则](transport-policy.md#53-job-表)
   合并。任务可能在订阅前就已完成，不能只等待事件。到达终态后退订，重新调用
   `index.status`，并在 `index.updated` / `index.failed` 到达时刷新状态、搜索与反链。
4. 索引缺失：`state=missing`、`task.kind=building` 时显示首次构建进度；该任务通常为
   server 自动任务，只从 `index.status` 展示进度，不显示取消入口；`state=error` 时没有
   任务，显示 `last_error` 并提示按 `u` 重试；文件树通过 `document.list` 继续可用，搜索/反链显示不可用。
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
   `manual_jobs` 中未到终态的手动 Job 的 `runtime.job.status`；未知手动 Job 从
   `manual_jobs` 清除，自动任务不调用 `runtime.job.status`。
8. 重复提交：每次按 `u` 或确认重建时生成一个新的 `idempotency_key`。请求在本地等待到期
   而没有回复时，用同一个键重试一次；返回 `runtime.request_in_progress` 时 1 s 后再试，
   最多 5 次。收到 `Accepted` 或不可重试的错误后，该键不再使用。`index.busy` 与服务端
   `runtime.timeout` 表示任务没有启动，由用户决定是否再次操作。

### 7.3 事件与终态

| 事件 | 处理 |
| --- | --- |
| `runtime.job.queued` | 任务已排队，显示 `Queued` |
| `runtime.job.progress` | 更新 `done`/`total`/`message`，节流重绘 |
| `runtime.job.cancelling` | 显示取消中，禁用重复操作 |
| `runtime.job.completed` | 读取 `JobInfo.result`（`IndexJobResult`），刷新索引状态/搜索/反链 |
| `runtime.job.failed` | 只提示任务失败并保留旧索引语义；失败详情从 `index.failed` 或 `IndexStatus.last_error` 获取，无法确认归属当前任务时只提示任务失败，刷新状态 |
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
- 健康入口：`H` 打开占位覆盖层，显示“健康检查将在 MVP2 提供”，不发送
  `health.check`。
- 所有外部文本（文档、路径、搜索结果、错误消息）按不可信内容处理，不直接拼接为终端
  控制序列或命令；先按[不可信文本的显示](tui-rendering.md#44-不可信文本的显示)替换控制字符，
  终端输出只通过栅格化器写入。

## 9 测试重点

- 文件树：分页、扫描覆盖不完整、展开/折叠不发送请求、刷新后保持选择、删除当前文档、
  数量不变的改名触发刷新、`scan_updated_at` 变化重置分页、连续变化 3 次后停止重试并
  在 1 s 后恢复、超过 50 000 篇的提示、加载期间输入响应；事件值小于、等于、大于已显示的
  `scan_updated_at` 时分别忽略、忽略、刷新，加载期间到达的事件最多再触发一次加载；
  `runtime.resync_required` 总是重新加载；只改正文或当前文档标题时没有 `document.list` 请求；
  新元数据先于旧页返回或在重试前返回时标题不回退，较新的清单不被旧摘要覆盖，删除后不恢复节点；
  上限版本仍可分页，下一次更新导致 `internal` 时撤下残页，重连后重置比较基准；
- 阅读：滚动/翻页、缓存、`max_view_lines`、诊断标记、媒体降级文本；
- 大纲/反链：定位跳转、索引缺失降级、`IndexVersion` 过期；
- 键位：表中每一行；输入框接收 `/`、`[`、`q`、`n`；60 列与 40 列下 `o`/`b`/`m`/`1`/`3`
  打开覆盖层，`Esc` 与 `Ctrl+C` 只关闭一层；
- 链接：同一行三个链接依次选中、折行链接算一个、视口边缘翻页、四种 `kind` 的行为；
- 跳转核对：索引落后时命中与反链都不显示错误高亮；元数据命中切换页签，frontmatter 已删除
  时不切换；大纲版本失配后重新定位；含组合字符的高亮；命中公式降级文本为 `Unknown`；折行省略的空白不阻碍 `Match`；反链软换行空白不触发 `Mismatch`；实体与转义换成等长的其他实体、转义或
  普通文字时为 `Mismatch`，未收录的命名实体与片段截断处为 `Unknown`，多个区间中一个不一致时
  全部不高亮；“中文检索”只剩“中文”、第二段消失或跨页未读完时为 `Unknown`；同版本翻页补齐后才高亮，
  不跨版本拼接验证结果；`**中文**检索` 的两个区间均核对成功时无需覆盖中间的 `**`；
- 显示安全：摘要、标题、路径、外部地址、元数据与错误消息含 ESC 序列、C1、双向控制符时，
  `CellGrid` 中只出现 `U+FFFD`，摘要高亮不错位；
- 搜索：去抖、过期响应丢弃、空结果/截断/错误、`highlights` 首个区间跳转、空
  `highlights` 从起点打开、`find` 无坐标行为、`index.pinyin_unsupported` 警告不影响结果；
- 导航栈：压栈/后退/前进、失败不压栈、锚点解析、版本变化后的行为；
- 索引面板：首次构建（自动）、手动更新、重建确认、进度、失败回退、`index.busy`、
  自动任务无取消入口、仅本会话可取消手动 Job 可取消、`runtime.job_not_found` 与
  `runtime.resync_required`；任务在订阅前完成、终态之后收到旧进度事件、本地超时后以同一
  幂等键重试只产生一个任务；
- 空态与错误文案：覆盖不完整、无结果、索引不可用、文档删除。

布局与视觉规则见 [tui-rendering.md](tui-rendering.md)；测试环境与 CI 见
[ci-testing.md](ci-testing.md)。
