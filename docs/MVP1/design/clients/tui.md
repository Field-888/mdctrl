# TUI 事件循环与状态设计

> 文档状态：评审中 · 最后复核：2026-12-23

> TUI 只持有视图与交互状态：同步事件循环驱动输入、后端消息与重绘，文档内容与布局始终来自 server。

**负责人**：silkage15

**相关文档**：[clients 设计入口](README.md) · [TUI 交互](tui-interaction.md) · [TUI 布局与渲染](tui-rendering.md) · [transport 与 policy](transport-policy.md) · [cross-module 接口](interfaces.md) · [mdctrl-tui 技术文档](../../../crates/mdctrl-tui/README.md) · [mdctrl-tui 事件循环](../../../crates/mdctrl-tui/event-loop.md) · [mdctrl-tui 视图状态](../../../crates/mdctrl-tui/view-state.md) · [protocol View](../../../crates/mdctrl-protocol/domain/view.md) · [protocol runtime](../../../crates/mdctrl-protocol/runtime.md)

## 1 范围与边界

MVP1 的 `mdctrl-tui` 是只读终端客户端：

- 负责输入解析、事件循环、视图/交互状态、窗格布局、View 消费与 Cell Grid 栅格化；
- 通过 `Backend` trait 发送 typed 请求并轮询响应/事件，不直接依赖 `mdctrl-server`；
- 不解析 Markdown、不重新断行、不读取/写入工作区文件、不实现索引或健康规则；
- 不包含编辑/保存、插件、Agent/MCP、健康检查面板与媒体实际渲染（见 [MVP1 总体规划](../../README.md#2-功能范围)）。

TUI 的请求使用 protocol 类型；`mdctrl-cli` 负责把 `mdctrl-server` crate 根导出的
`EmbeddedClient` 适配为 `mdctrl_tui::Backend`（见 [cli.md](cli.md#5-embedded-client-与-tui-适配)）；
TUI 保持仅依赖 protocol。

## 2 模块与文件组织

```text
crates/mdctrl-tui/src/
  lib.rs            crate 入口：TuiOptions、TuiOutcome、run/run_with_terminal
  backend.rs        Backend trait、UiRequest、BackendMessage、BackendError
  app.rs            启动/退出、终端生命周期、信号与 panic hook
  event.rs          事件循环、定时器、脏标记合并、帧调度
  input.rs          crossterm 事件解析、KeyMap、TextInput、Action
  state/
    mod.rs          ViewSession、模式与状态迁移
    view.rs         DocumentViewState、ViewCache、ViewGeneration、PendingView
    tree.rs         FileTreeState、TreeNode、展开/选择
    context.rs      OutlineState、BacklinksState、MetadataState
    search.rs       SearchSession、SearchKind、查询去抖与分页
    navigation.rs   NavigationStack、Location、跳转解析
    index.rs        IndexTaskView、IndexPanelState
  pane/
    mod.rs          三栏/两栏/单栏布局与焦点
    file_tree.rs    文件树面板
    document.rs     文档面板、滚动、链接/诊断绘制
    context.rs      大纲/反链/元数据面板
    status.rs       状态栏与提示
    overlay.rs      搜索/查找/索引/帮助/确认覆盖层
  raster/
    mod.rs          View → 行模型 → CellGrid 管线
    grid.rs         Cell、CellGrid、脏行 diff
    style.rs        style_token + 修饰字段 → CellStyle
    width.rs        字素簇、宽度、截断与 CJK 规则
  theme.rs          主题 token、颜色降级、OSC 11/NO_COLOR
  terminal.rs       crossterm 终端探测、raw/alternate screen、输入轮询
  testkit.rs        无 TTY 测试后端、事件脚本与快照辅助
```

- `state/` 不调用终端，不持有 `ratatui` 类型；`pane/` 依赖 `state/` 与 `raster/`；
  `raster/` 只依赖 protocol View 与 `theme`；`terminal.rs` 封装 crossterm。
- 所有状态只在事件循环线程修改；后端消息通过 channel 进入循环，避免锁与并发状态。
- 不引入异步运行时；渲染、输入、状态转换保持同步，嵌入式 server 在独立线程运行。

## 3 公共入口与 Backend 接口

```rust
pub struct TuiOptions {
    pub initial_path: Option<DocumentPath>,
    pub initial_pane: Option<PaneId>,
    pub color: ColorChoice,               // Auto | Always | Never
    pub theme: Option<ThemeName>,
    /// Set by the CLI signal handler. Checked once per loop iteration.
    pub interrupt: Arc<AtomicBool>,
}

pub enum TuiOutcome {
    Exited,
    ServerClosed,
    Interrupted,
}

pub fn run(
    backend: &mut dyn Backend,
    options: TuiOptions,
) -> Result<TuiOutcome, TuiError>;

pub fn run_with_terminal(
    backend: &mut dyn Backend,
    terminal: &mut dyn TerminalIo,
    options: TuiOptions,
) -> Result<TuiOutcome, TuiError>;
```

`Backend` 是 TUI 与 CLI/server 的唯一连接面，所有 request/response 使用 protocol DTO：

```rust
pub trait Backend {
    fn send(&mut self, request: UiRequest) -> Result<RequestId, BackendError>;
    fn poll(&mut self, timeout: Duration) -> Result<Option<BackendMessage>, BackendError>;
    fn cancel(&mut self, id: RequestId) -> Result<(), BackendError>;
    fn close(&mut self) -> Result<(), BackendError>;
}

pub enum UiRequest {
    DocumentView { request: DocumentViewRequest, generation: ViewGeneration },
    DocumentList { request: DocumentListRequest },
    DocumentMetadata { path: DocumentPath },
    DocumentOutline { path: DocumentPath },
    DocumentLinks { path: DocumentPath, page: PageRequest },
    DocumentBacklinks { path: DocumentPath, page: PageRequest },
    SearchQuery { request: SearchQueryRequest },
    SearchFind { request: SearchFindRequest },
    WorkspaceStatus,
    IndexStatus,
    IndexUpdate { paths: Option<Vec<DocumentPath>>, idempotency_key: String },
    IndexRebuild { idempotency_key: String },
    JobStatus { job_id: JobId },
    JobCancel { job_id: JobId },
    Subscribe { scopes: Vec<EventScope>, topics: Option<Vec<EventTopic>> },
    Unsubscribe { subscription_id: SubscriptionId },
}

pub enum BackendMessage {
    Response {
        id: RequestId,
        generation: Option<ViewGeneration>,
        response: UiResponse,
    },
    Event(BackendEvent),
    Closed { error: Option<ErrorInfo> },
}

pub enum UiResponse {
    DocumentView(BackendReply<View>),
    DocumentList(BackendReply<DocumentListReply>),
    DocumentMetadata(BackendReply<DocumentMetadata>),
    DocumentOutline(BackendReply<DocumentOutline>),
    DocumentLinks(BackendReply<DocumentLinks>),
    DocumentBacklinks(BackendReply<DocumentBacklinks>),
    SearchQuery(BackendReply<SearchQueryReply>),
    SearchFind(BackendReply<SearchFindReply>),
    WorkspaceStatus(BackendReply<WorkspaceStatus>),
    IndexStatus(BackendReply<IndexStatus>),
    JobAccepted(BackendReply<Accepted>),
    JobInfo(BackendReply<JobInfo>),
    Subscribed(BackendReply<Subscribed>),
    Unsubscribed(BackendReply<Unsubscribed>),
}

pub struct BackendReply<T> {
    pub data: Option<T>,
    pub error: Option<ErrorInfo>,
    pub warnings: Vec<Warning>,
}

pub enum BackendEvent {
    DocumentChanged(DocumentChangedEvent),
    WorkspaceScanUpdated(WorkspaceScanUpdatedEvent),
    WorkspaceConfigChanged(WorkspaceConfigChangedEvent),
    IndexUpdated(IndexUpdatedEvent),
    IndexFailed(IndexFailedEvent),
    Job(JobEvent),                       // runtime.job.* 类型化载荷
    ResyncRequired { scopes: Vec<EventScope> },
    SessionClosing,
}

pub enum BackendError {
    Protocol(ErrorInfo),
    Disconnected,
    Busy,
    InvalidState,
}
```

- `UiRequest`/`BackendMessage` 是 TUI 内部边界，不进入 wire；CLI 适配器把它们映射为
  protocol 请求与响应/事件。
- `BackendReply` 保留 `Reply.data`、`Reply.error`、`Reply.warnings`；`error` 存在时
  `data` 可以为空，`warnings` 独立于成功/失败（如 `history.lagged`、
  `index.pinyin_unsupported`）；警告按通用提示显示，不改变操作结果。
- `RequestId` 由后端/会话生成并返回；TUI 在本地 `pending` 表保存请求上下文（查询
  令牌、generation、路径、视口等）。`generation` 只在 document.view 响应用于校验。
- `Backend::send` 不阻塞；`poll` 非阻塞或等待至多 `timeout`；`cancel` 尽力取消；
  `close` 取消在途查询并停止收发，不关闭 server。`BackendError::Busy` 可在 in-flight
  达到上限时返回，TUI 退避或丢弃可取消的查询。
- `idempotency_key` 由 TUI 为每次用户操作生成，适配器写入 `RequestMeta`，规则见
  [索引操作流程](tui-interaction.md#72-操作流程)。

## 4 事件循环

### 4.1 循环结构

```text
run_backend:
  terminal.enter_alternate_screen/raw_mode/restore_guard
  install panic hook
  runtime.subscribe([Session])
  runtime.subscribe([Workspace], topics)
  after both Subscribed, or on failure, send snapshot queries:
    workspace.status
    index.status
    document.list(prefix = None, page = { offset: 0, limit: FILES_LIMIT })
    if initial_path: open_document(initial_path)
  loop:
    timeout = next_deadline(now, debounce, frame_budget)
    terminal_events = terminal.poll(timeout)          // crossterm Event
    backend_messages = drain_backend(Duration::ZERO)  // poll until None
    actions = map_input(terminal_events, backend_messages)
    dispatch(actions)                                 // 只改 state / 发请求
    fire_due_timers(now)                              // 去抖、超时、重试
    if state.dirty.any():
        render_frame(&state, terminal, theme)
        state.dirty.clear()
    if state.exit_requested || backend_closed || options.interrupt:
        break
  terminal.restore()
```

规则：

- 事件循环线程独占 `ViewSession`；`Backend` 与 `TerminalIo` 均为 `&mut` 注入；测试可
  传入内存后端与假终端。
- 输入优先：有终端输入时使用零超时；空闲时按帧预算（约 16–33 ms）等待，避免忙等；
  同帧内合并多次状态变化只绘制一次。
- `drain_backend` 每帧最多处理 `MAX_MESSAGES_PER_FRAME` 条消息，保证输入不被事件洪峰
  饿死；剩余消息在下一帧继续；`runtime.resync_required` 优先处理。
- 重绘由 `DirtyFlags`（文档、侧栏、状态栏、覆盖层、全屏）驱动；事件回调只修改状态，
  不直接写终端。
- `render_frame` 是纯视图计算 + `CellGrid` 输出；渲染失败转 `TuiError::Terminal`，进入
  统一恢复路径。
- 退出路径统一：用户退出、`runtime.session_closing`、后端断开、致命错误、外部信号
  （SIGINT/SIGTERM）都恢复终端状态并返回明确结果；信号由 CLI 注册，TUI 只检查
  `interrupt` 标志，返回 `Interrupted`；panic hook 尝试恢复终端后重新抛出或转诊断，不吞掉
  panic。

### 4.2 定时器与去抖

| 定时器 | 触发 | 行为 |
| --- | --- | --- |
| 搜索/查找去抖 | 输入变化 | 150 ms 后发送新查询；输入继续变化则重置 |
| 查询超时提示 | 请求超时阈值 | 只读查询可按策略重试一次；索引操作只以同一幂等键重试 |
| 状态查询 | 有索引任务或滞后警告 | 间隔与停止条件见[第 6.2 节](#62-事件处理表) |
| 文件树刷新 | 有待处理的清单变化 | 扫描期间至少间隔 1 s，见[加载与刷新](tui-interaction.md#32-加载与刷新) |
| 状态提示 | Toast | 3 s 后自动消失；错误保留到用户关闭 |
| 帧预算 | 每帧 | 驱动动画/进度刷新。有事件可用时不轮询 |

## 5 输入处理

### 5.1 解析管线

```text
crossterm Event
  → KeyEvent / Resize / Paste / Focus
  → InputMode 判定
  → KeyMap / TextInput
  → Action
  → dispatch
```

- 使用 crossterm 的 `KeyEvent`（含 `KeyModifiers`、`KeyCode::Char`、`KeyKind`），区
  分按下/重复/释放；MVP1 只处理按下与重复。
- 粘贴：启用 bracketed paste；粘贴内容作为文本插入输入缓冲，不触发快捷键。
- 输入法/组合字符：输入事件按 UTF-8 字符进入 `TextInput`；不在按键层拆分组合字符，
  使用字素簇显示光标与删除。
- 未知转义序列、终端差异与无效 UTF-8：忽略单个事件并记录调试日志，不改变状态。
- 终端 resize 作为独立事件更新 `TerminalProfile`、重新计算布局并递增文档代次；不在
  输入流中丢弃。
- 鼠标在 MVP1 不提供导航语义；可探测但不响应，保持键盘优先。焦点事件只记录，不改变
  业务状态。

### 5.2 输入模式与动作

| 模式 | 生效范围 | 主要动作 |
| --- | --- | --- |
| `Normal` | 全局/窗格 | 焦点切换、滚动、打开、搜索、查找、索引面板、健康占位、帮助、退出 |
| `Search(FileName)` | 查找覆盖层 | 输入、删除、选择文件结果、确认打开、取消 |
| `Search(FullText)` | 搜索覆盖层 | 输入、删除、上下选择结果、翻页、确认跳转、取消 |
| `Panel(PaneId)` | 窄布局中以覆盖层显示的文件树或上下文窗格 | 与该窗格在 `Normal` 中的动作相同，另有关闭 |
| `Health` | 健康占位覆盖层 | 滚动、关闭 |
| `IndexPanel` | 索引面板 | `update`、`rebuild` 确认、取消 Job、刷新状态、关闭 |
| `Help` | 帮助覆盖层 | 滚动、关闭 |
| `Confirm` | 确认覆盖层 | 确认/取消（重建索引、退出确认等） |

```rust
enum Action {
    FocusNext,
    FocusPrev,
    FocusPane(PaneId),
    Scroll { pane: PaneId, delta: LineDelta },
    MoveSelection(SelectionDelta),        // tree, outline, backlinks
    ExpandTreeDir,
    CollapseTreeDir,
    OpenSelected,                         // document, directory, node or backlink
    ShowContextTab(ContextTab),
    SelectLink(LinkDirection),            // Next | Previous
    ActivateLink,
    StartSearch(SearchKind),
    SearchInput(TextInputEvent),
    SearchSelect(SelectionDelta),
    SearchPreview,
    SearchPage(PageDirection),
    SearchConfirm,
    SearchCancel,
    OpenIndexPanel,
    IndexUpdate,
    IndexRebuildRequest,
    IndexCancelJob,
    OpenHealthPlaceholder,
    OpenHelp,
    NavigateBack,
    NavigateForward,
    Confirm(bool),
    Quit,
    CloseOverlay,
    Resize,
}
```

- `KeyMap` 按模式映射 `KeyStroke -> Action`；默认键位见
  [tui-interaction.md](tui-interaction.md#2-键位与模式)。
- 输入处理函数是纯函数（除 `TextInput` 状态），便于表驱动测试。
- 所有动作在 `dispatch` 中检查当前模式与前置条件；非法动作忽略并记录调试信息，不
  发网络请求。

## 6 订阅与事件分发

### 6.1 订阅策略

TUI 在握手完成后建立第一组订阅：

- `Session` scope：接收 `runtime.session_closing` 与 `runtime.resync_required` 等
  会话生命周期/控制事件；
- `Workspace` scope：用 `topics` 限定为 `workspace.scan_updated`、
  `workspace.config_changed`、`index.updated` 与 `index.failed`。不订阅
  `history.changed`，首次扫描时它的数量与文档数相同，只会占满事件队列；
- `Document(path)` scope：只针对当前打开的文档订阅 `document.changed`；
- `Job(job_id)` scope：仅在收到本会话手动 `index.update`/`index.rebuild` 的 `Accepted`
  后订阅；自动任务不在会话 Job 表，只通过 `index.status.task` 展示进度，不订阅 Job
  scope，也不收到 `runtime.job.*` 事件。

MVP1 实际订阅 scope 为 `Session`/`Workspace`/`Document`/`Job`；`Index`/`Health`/`Agent`/
`Plugin` 保留在 wire 枚举中，不订阅；无 `media.*` 事件。

会话保存订阅 ID：

```rust
struct Subscriptions {
    session: Option<SubscriptionId>,
    workspace: Option<SubscriptionId>,
    document: Option<(DocumentPath, SubscriptionId)>,
    jobs: HashMap<JobId, SubscriptionId>,
}
```

所有订阅都遵循“先订阅，收到 `Subscribed` 后再取快照”的顺序。反过来做时，快照与订阅之间的变化不会通知任何人。打开/切换文档时先为新文档建立订阅，再取消旧文档订阅；旧文档的迟到事件按路径过滤。切换得很快时，只保留最后一个文档的订阅，之前尚未确认的订阅在确认后立即取消。

订阅失败不阻塞阅读：直接取快照，显示连接/能力提示，之后随用户操作重新查询。

### 6.2 事件处理表

| 事件 | 客户端动作 |
| --- | --- |
| `document.changed` | 只会收到当前文档的事件：标记版本过期、递增 `ViewGeneration`、请求 `latest` View、刷新大纲/反链/元数据；`history_state=lagged` 显示警告但不阻塞阅读。路径与当前文档不同的迟到事件直接忽略 |
| `workspace.scan_updated` | 重新读取文件清单，见[文件树的加载与刷新](tui-interaction.md#32-加载与刷新)；更新扫描覆盖提示，并查询一次 `index.status` |
| `workspace.config_changed` | 刷新 `workspace.status` 缓存与状态栏提示；不修改本地主题/键位 |
| `index.updated` | 查询 `index.status`；标记搜索结果/反链过期，按需重新查询。当前文档的正文不变，View 只在含有断链或跨文档锚点时重新请求 |
| `index.failed` | 更新索引状态与 `last_error`；保留旧索引/旧结果，显示失败提示 |
| `runtime.job.*` | 仅更新本会话手动 Job，按[合并规则](transport-policy.md#53-job-表)处理；到达终态后退订并查询 `index.status`，按结果刷新搜索/反链 |
| `runtime.resync_required` | 按 scopes 重新查询：`workspace.status`、`index.status`、当前 View、文件树，以及每个未到终态的手动 Job 的 `runtime.job.status`；保留订阅关系，不重放旧事件 |
| `runtime.session_closing` | 停止新请求，提示服务关闭，走终端恢复并返回 `ServerClosed` |
| 未知 topic | 忽略并记录诊断，不影响已有状态 |

有两类状态没有对应的事件，需要定期查询，都只在必要时进行，且同一时刻最多一个在途请求：

| 状态 | 条件 | 间隔 | 停止 |
| --- | --- | --- | --- |
| 自动索引任务的进度 | `index.status.task` 存在 | 索引面板打开时 500 ms，否则 2 s | 任务消失。之后由 `index.updated`、`index.failed`、`workspace.scan_updated`、新的手动任务或打开面板重新触发一次查询 |
| 历史滞后的恢复 | 正在显示 `history.lagged` 警告 | 5 s 查询 `workspace.status` | 回复不再携带该警告，此时清除提示 |

事件不保证跨 scope 全序；同一 scope 内顺序由 server 保证。TUI 不根据事件时间戳推断
新旧，而以 `DocumentVersion`、`IndexVersion`、`RequestId` 与 generation 判断。

### 6.2 事件处理表

| 事件 | 客户端动作 |
| --- | --- |
| `document.changed` | 若是当前文档：标记版本过期、递增 `ViewGeneration`、请求 `latest` View、刷新大纲/反链/链接；`history_state=lagged` 显示警告但不阻塞阅读。若是其他路径：刷新文件树/当前搜索结果的过期标记 |
| `workspace.scan_updated` | 可见路径集合变化（含数量不变的改名，250 ms 合并）后刷新文件树（`document.list`）、分页与扫描覆盖提示；不按文档数判断是否刷新 |
| `workspace.config_changed` | 刷新 `workspace.status` 缓存与状态栏提示；不修改本地主题/键位 |
| `index.updated` | 更新 `IndexStatus` 缓存；标记搜索结果/反链过期，按需重新查询；自动任务完成也通过此处收敛；更新 View 的行内诊断/链接可重新请求当前 View |
| `index.failed` | 更新索引状态与 `last_error`；保留旧索引/旧结果，显示失败提示 |
| `history.changed` | MVP1 不使用，忽略且不触发 UI 刷新 |
| `runtime.job.*` | 仅更新本会话手动 Job 的进度、终态；`completed/failed/cancelled` 后查询 `index.status`，按结果刷新搜索/反链 |
| `runtime.resync_required` | 按 scopes 重新查询：`workspace.status`、`index.status`、当前 View、文件树与当前手动 Job（自动任务由 `index.status` 收敛）；保留订阅关系，不重放旧事件 |
| `runtime.session_closing` | 停止新请求，提示服务关闭，走终端恢复并返回 `ServerClosed` |
| 未知 topic | 忽略并记录诊断，不影响已有状态 |

事件不保证跨 scope 全序；同一 scope 内顺序由 server 保证。TUI 不根据事件时间戳推断
新旧，而以 `DocumentVersion`、`IndexVersion`、`RequestId` 与 generation 判断。

### 6.3 失效刷新与竞态

1. 事件到达只标记失效并安排请求，不在事件处理函数中绘制；
2. 同一文档的多次失效合并为一次 `latest` 请求；已有同代次在途请求时等待响应或
   递增代次丢弃旧响应；
3. 事件与响应乱序时，按路径、请求 ID、`ResponseMeta.generation` 与 `View.viewport`
   校验，丢弃不匹配结果；
4. 文档被删除/不可读：保留现有内容或显示空态，显示 `document.not_found` /
   `document.unreadable` / `document.state_unknown`，不崩溃；
5. 索引事件不影响文档正文版本；反链/搜索按 `IndexVersion` 独立过期，不能因为文档
   版本未变而忽略索引刷新。

## 7 视图状态与请求代次

### 7.1 状态模型

```rust
pub struct ViewSession {
    pub session: SessionSnapshot,             // workspace_id, principal, limits, capabilities
    pub terminal: TerminalProfile,
    pub theme: ThemeName,
    pub subscriptions: Subscriptions,         // session / workspace / document / job 订阅 ID
    pub panes: PaneState,                     // 布局、焦点、可见性
    pub document: Option<DocumentViewState>,
    pub tree: FileTreeState,
    pub context: ContextState,                // 大纲、反链、元数据
    pub search: Option<SearchSession>,
    pub navigation: NavigationStack,
    pub index: IndexPanelState,
    pub overlay: Option<Overlay>,
    pub mode: InputMode,
    pub toasts: Vec<Toast>,
    pub dirty: DirtyFlags,
}

pub struct DocumentViewState {
    pub path: DocumentPath,
    pub version: Option<DocumentVersion>,
    pub viewport: Viewport,                   // 最近一次请求的视口
    pub requested_start_line: usize,
    pub actual_start_line: usize,             // 以 View.viewport.start_line 为准
    pub generation: ViewGeneration,
    pub total_lines: usize,
    pub view: Option<View>,                   // 当前视口完整 View
    pub pending: Option<PendingView>,
    pub cache: ViewCache,                     // 当前/相邻视口，有限条目
    pub scroll: ScrollState,
    pub cursor_source: Option<SourcePosition>,
    pub selected_link: Option<SourceSpan>,    // start of the selected link group
    pub jump: Option<JumpCheck>,              // verified when the View arrives
    pub diagnostics_visible: bool,
    pub stale: bool,
}
```

- **视图状态**：文档版本、视口、View、缓存、generation、stale 标记，由后端响应与事件
  驱动；
- **交互状态**：焦点、模式、选择、输入缓冲、覆盖层、导航栈，由 client 独占；
- TUI 不保存文档正文副本；`View` 只保留当前/相邻视口的完整行，缓存按版本/宽度/
  generation 失效。编辑草稿在 MVP1 不存在。

### 7.2 请求代次

`ViewGeneration` 由 client 维护并在 `RequestMeta.generation` 发送，server 在
`ResponseMeta.generation` 回传；`View` 本身不携带 generation。

| 情况 | 行为 |
| --- | --- |
| 打开文档 | 分配初始 generation，请求 `latest` View |
| 切换文档 | 旧文档 pending 响应丢弃；新文档新建 generation |
| 窗口/窗格 resize | 重新计算文档窗格宽度与高度，递增 generation，丢弃旧宽度缓存 |
| 主题变化 | 更新 `theme_mode`，递增 generation，重新请求 View（server 可复用文本布局） |
| 文档/索引/健康失效 | 递增 generation，按需请求 `latest` View |
| 本地滚动未命中缓存 | 不递增 generation，用同版本 `exact` 请求新的视口。连续滚动时只有最后一次请求的 `RequestId` 有效，先前的取消，回复丢弃 |

请求构造：

```rust
DocumentViewRequest {
    path,
    viewport: Viewport { start_line, height: min(height, limits.max_view_lines), width },
    version: mode.version(),                   // latest: None；exact: Some(current)
    theme_mode: Some(theme.mode()),
    source_position: None,                     // 与 source_span 互斥
    source_span: jump_span,
}
```

`width` 或 `height` 为 0 时不发送请求，等待下一次 resize。

`latest` / `exact` 语义：

- `latest`：省略 `version`，接受 server 当前文档版本；版本变化时清空选择、按源码
  位置夹紧滚动，更新 `version`；
- `exact`：携带当前 `DocumentVersion`，server 只比较 `DocumentFingerprint`；返回
  `document.version_mismatch` 时读取错误详情中的当前版本，丢弃旧结果并按 `latest`
  重新请求；
- 响应必须同时满足路径、请求 ID、`ResponseMeta.generation` 与请求视口宽度一致；
  宽度不匹配则丢弃并按当前布局重新请求；
- `View.viewport.start_line` 以 server 返回值为准；用于搜索/链接跳转时 server 选择
  包含目标的实际视口，client 不自行计算布局行。

### 7.3 不变量

- `DocumentViewState` 不保存源码正文，只保存协议 View 与索引；
- `actual_start_line` 永远来自最近一次接受的 `View.viewport.start_line`；
- `pending` 最多一个同文档 View 请求；新的失效可使旧请求过期但保留请求 ID 关联；
- 滚动范围以 `View.total_lines` 为准，不超出当前版本总行数；
- 任何时刻只有一个可见覆盖层与一个输入模式；
- 选择/跳转高亮只在同一文档版本内有效，文档版本变化时清除或按源码位置重建；
- 渲染路径不发送请求，协议请求只由动作或事件处理函数发起。

## 8 错误处理与降级

| 场景 | TUI 行为 | 退出/恢复 |
| --- | --- | --- |
| 后端断开 / `BackendMessage::Closed` | 保留当前画面并显示连接断开；停止新请求 | 退出 TUI，CLI 返回运行时错误 |
| `runtime.session_closing` | 显示服务关闭提示，取消在途可取消请求 | 恢复终端并返回 `ServerClosed` |
| `workspace.locked` / 工作区错误 | 启动阶段直接显示可操作提示（由 CLI 预检/启动返回） | 退出，CLI 映射 3 |
| `document.not_found` / `unreadable` | 文档面板空态与路径提示；可返回树 | 继续运行 |
| `document.version_mismatch` | exact 请求失败后按 `latest` 重取一次；再次失败则保留旧 View 并提示 | 继续运行 |
| `protocol.limit_exceeded` | 缩小 viewport 高度/结果 limit 或提示缩小查询；View 缩小高度重试 | 继续运行 |
| `index.unavailable` | 搜索/反链面板按 `index.status` 区分“正在建立索引”（附进度）与“索引不可用”（附 `last_error`）；构建完成后自动重试当前查询；文件树、阅读与导航仍可用 | 继续运行 |
| `index.busy` | 索引面板显示当前任务与 `job_id`，不重复提交；提示稍后重试 | 继续运行 |
| `runtime.job_not_found` | 自动任务 JobId 不经 `runtime.job.*` 查询；若本地已接受的手动 Job 记录失效，则清除记录并重查 `index.status`，保留自动任务进度 | 继续运行 |
| `index.failed` | 保留旧索引/旧搜索结果，显示失败与 `last_error` | 继续运行 |
| `runtime.timeout` / `runtime.overloaded` | 只读查询退避一次；保留旧 View/结果；不自动重试重建 | 继续运行 |
| `path.rejected` | 拒绝跳转/打开，提示工作区边界 | 继续运行 |
| 终端探测/绘制失败 | 尝试恢复终端；记录诊断 | 返回 `TuiError::Terminal` |
| 渲染 panic | panic hook 恢复终端后输出诊断，避免终端损坏 | 非零退出 |

错误码与退出码映射由 CLI 负责；TUI 不自行把业务/协议错误转换成 CLI 退出码。
`BackendReply.warnings` 按通用 warning 处理：`history.lagged` 显示为可关闭警告，不使
搜索/View 失败；显式启用 `index.pinyin` 时 `search.query`、`search.find` 与
`workspace.status` 的 `index.pinyin_unsupported` 只作提示，仍展示原文匹配结果，不视为
错误，也不改变操作结果或退出码。自动任务只通过 `index.status.task` 展示进度，不显示
取消入口；仅本会话已接受且状态仍可取消的手动 Job 显示取消入口。

## 9 测试重点

- 事件循环：输入优先、帧合并、去抖、消息洪峰、退出清理；
- 输入：各模式与焦点下的键位、重复绑定检测、粘贴、组合键、resize、未知序列；`Tab` 与
  `Ctrl+I`、`Backspace` 与 `Ctrl+H` 以相同按键事件到达时行为一致；
- 信号：运行中置位 `interrupt`，一帧内恢复终端并返回 `Interrupted`；
- 状态：模式切换、覆盖层回退、导航栈边界、缓存失效；
- 请求代次：latest/exact、generation、宽度不匹配、版本变化、错误重试；
- 订阅/事件：`Session` scope 接收 `resync_required`/`session_closing`，文档切换订阅、
  乱序、索引/文档事件独立过期；`workspace.scan_updated` 数量不变改名刷新；自动任务
  无 `runtime.job.*`；不订阅 `Index`/媒体 scope 与 `history.changed`；订阅确认前不发送
  快照查询；
- 定期查询：只在条件成立时进行、不重叠，任务结束或滞后恢复后停止；
- 警告/Job：`index.pinyin_unsupported` 提示不阻塞；自动任务仅 `index.status` 进度，手动
  Job 取消入口条件；
- 错误：每类错误码的降级与终端恢复；panic hook；无 TTY 测试后端。

布局、栅格化、交互与 CI 测试分别见 [tui-rendering.md](tui-rendering.md)、
[tui-interaction.md](tui-interaction.md) 与 [ci-testing.md](ci-testing.md)。
