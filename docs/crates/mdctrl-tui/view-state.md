# 视图状态

> 文档状态：已确认 · 最后复核：2026-12-17

> client 的状态边界：所有“看起来怎样”与交互中的状态都属于 TUI，所有“文档是什么”的状态都属于 server。

**相关文档**：[mdctrl-tui](README.md) · [事件循环](event-loop.md) · [窗格布局](layout.md) · [架构](../../architecture.md#7-状态所有权) · [protocol view](../mdctrl-protocol/domain/view.md) · [protocol document](../mdctrl-protocol/domain/document.md) · [protocol runtime](../mdctrl-protocol/runtime.md) · [render view](../mdctrl-render/view.md)

## 1 目的

本文定义 `mdctrl-tui` 的视图状态模型、状态迁移与不变量。视图状态与交互状态决定界面如何呈现、按键如何解释以及请求如何标识，不决定文档内容。

- **视图状态**：当前 View、`DocumentVersion`、实际 `Viewport`、`ViewGeneration`、缓存与失效标记，由 server 响应驱动；
- **交互状态**：焦点、窗格布局、输入模式、输入缓冲、选择、覆盖层与编辑草稿，由 client 独占。

client 独占编辑缓冲、未保存修改、焦点、滚动、选择、窗格、终端 Cell Grid 与请求代次；server 持有工作区、文档、历史、索引、布局与媒体状态。文档内容、版本号与写入结果以 server 为准，交互状态不写入 server，直到通过 `write.propose` 提交。

## 2 状态分层

视图状态分为五层，外层持有内层，禁止反向引用：

| 层 | 内容 | 生命周期 |
| --- | --- | --- |
| 会话 | 连接、工作区标识、终端能力、协商后的限制 | 进程 |
| 文档视图 | 当前文档、版本、视口、代次、滚动、View 缓存 | 打开到关闭 |
| 窗格 | 焦点、可见性、尺寸、面板栈 | 进程 |
| 交互 | 输入缓冲、模式、选择、覆盖层、编辑草稿 | 短时 |
| 导航 | 历史栈、跳转目标 | 进程 |

## 3 结构草案

以下类型表达设计意图，字段名在实现时按 crate 约定调整：

```rust
struct ViewSession {
    workspace: WorkspaceId,
    connection: ConnectionState,
    terminal: TerminalProfile,
    limits: RuntimeLimits,
    panes: PaneState,
    document: Option<DocumentViewState>,
    navigation: NavigationStack,
    overlay: Option<Overlay>,
    mode: InputMode,
}

struct DocumentViewState {
    path: DocumentPath,
    version: DocumentVersion,
    viewport: Viewport,
    generation: ViewGeneration,
    scroll: ScrollState,
    selection: Option<Selection>,
    cursor: Option<SourcePosition>,
    cache: ViewCache,
}

struct PaneState {
    layout: PaneLayout,
    focus: PaneId,
    visibility: PaneVisibility,
}

enum InputMode {
    Normal,
    Search,
    Command,
    Health,
    Confirm,
}
```

规则：

- `DocumentViewState` 只保存引用、版本与索引，不保存文档正文；
- `version` 来自 server 的 `View.version`，用于判断 View 是否过期；
- `viewport` 以 server 返回的 `View.viewport` 为准，`start_line` 是 0-based 布局行起点，宽度以 Cell 为单位；
- `generation` 由 client 维护，在请求元数据中发送，server 在响应元数据回传；首版每次返回完整 View，不保存增量补丁；
- `cache` 保存当前视口与有限相邻视口，按文档版本、宽度与代次失效；
- `mode` 与 `overlay` 分离：模式决定按键语义，覆盖层决定显示层级；
- 交互状态（输入缓冲、选择、编辑草稿）属于 client；编辑草稿在 MVP3 后保存时以 `base_fingerprint` 提交 `write.propose`，未提交前不改变 server 文档状态。

## 4 状态迁移

```mermaid
stateDiagram-v2
  [*] --> Browsing
  Browsing --> Searching: 打开搜索
  Searching --> Browsing: 取消或完成
  Searching --> Browsing: 跳转
  Browsing --> Health: 打开健康面板
  Health --> Browsing: 关闭或跳转
  Browsing --> Command: 命令面板
  Command --> Browsing: 取消或执行
  Browsing --> Exiting: 退出确认
  Exiting --> [*]
```

迁移规则：

- 同一时刻只有一个输入模式生效；
- 模式切换不丢失文档视图状态；
- 跳转先写入导航栈，再更新当前文档；
- 退出前若有未提交输入，先确认；
- 连接断开进入降级状态，保留当前视图并允许重连。

## 5 与 server 视图对齐

| 场景 | TUI 行为 |
| --- | --- |
| 收到新 View | 校验路径、文档版本、`viewport` 与请求代次，更新版本、视口与缓存并重绘 |
| 收到失效事件 | 标记版本过期，清空受影响的相邻视口 |
| 收到 `media.ready` / `media.failed` | 按 `resource_id` 与 `document_version` 匹配当前 View；命中时替换区域，未知资源 ID 或版本不符时重新请求 View |
| 收到 `index.updated` / `health.updated` | 重新查询受影响的派生结果，并按需重新请求 View 更新链接与行内诊断 |
| 本地滚动 | 命中缓存则立即绘制，未命中则请求 View |
| 视口尺寸或主题变化 | 重新计算窗格或更新 `theme_mode`，递增代次，丢弃旧尺寸或旧主题的 View 缓存并重新请求 |
| 文档被外部修改 | 由 `document.changed` 触发，保留滚动位置并请求新版本；`history_state = lagged` 不阻塞刷新 |
| 写入成功 | 使用返回的新版本更新状态，不乐观修改正文 |

每个文档视图维护 `generation` 代次：打开文档、视口尺寸变化、主题模式变化与收到失效事件时递增。请求对应 protocol `DocumentViewRequest`，字段包括 `path`、`viewport`、可选 `version`、`theme_mode`、`source_position?`、`source_span?`，并在 `RequestMeta` 中携带 `generation`。`source_position` 与 `source_span` 最多提供一个，同时提供返回 `protocol.invalid_message`。

| 模式 | `version` 字段 | 接受条件 |
| --- | --- | --- |
| `latest` | 省略 | 首次加载或失效后使用；接受 server 当前版本 |
| `exact` | 当前 `DocumentVersion` | 视口分页与相邻预取；server 只比较 `DocumentFingerprint`，不匹配返回 `document.version_mismatch` |

`source_position` 用于诊断、搜索结果或链接跳转；`source_span` 使用 1-based 源码行列且结束端开后。TUI 不自行把源码位置换算为布局行；server 按当前宽度和 `SourceIndex` 选择实际 `start_line`，TUI 以 `View.viewport.start_line` 为准。

响应处理：

- 先匹配路径、请求标识与 `ResponseMeta.generation`，过期响应直接丢弃；
- `latest` 响应到达时原子更新文档版本、实际视口与缓存；版本变化时清空选择、按源位置夹紧滚动；
- `exact` 请求返回 `document.version_mismatch` 时，错误详情携带当前版本；TUI 据此发起一次 `latest` 请求，不把错误响应当作新 View；
- 宽度不匹配的响应丢弃，按当前窗格宽度重新请求；
- 同一代次最多重试一次，仍失败则保留旧画面并显示错误。

## 6 不变量

- 视图状态不包含文档正文，只包含引用、版本与派生布局；交互状态只保存当前输入与编辑草稿；
- 任何时刻 `focus` 指向可见且存在的窗格；
- `scroll` 始终落在 `View.total_lines` 对应的有效行范围内，`viewport` 使用 server 返回的实际视口；
- 选择范围在同一文档版本内有效，版本变化后清空；
- 导航栈最多保留固定深度，超限丢弃最旧项；
- 覆盖层关闭后键盘焦点回到进入前的窗格；
- 渲染路径不产生协议请求，协议请求由动作发起；
- 请求 `generation` 在打开、resize、主题变化与失效后单调推进。

## 7 持久化

持久化的只有跨会话仍有意义的偏好：

| 数据 | 位置 | 说明 |
| --- | --- | --- |
| 键位覆盖 | 本机客户端配置 | 不进入工作区 |
| 主题选择 | 本机客户端配置 | 颜色能力不同，按终端区分 |
| 窗格可见性 | 本机客户端配置 | 恢复上次布局 |
| 最近打开文档 | 本机客户端配置 | 仅路径，不含正文 |
| 滚动、选择与编辑草稿 | 不持久化 | 每次打开重新定位；未提交修改不随意外写 |

工作区级共享状态不写入客户端配置；`mdctrl.toml` 与 `.mdctrl/` 由 server 管理。`mdctrl.toml` 是共享配置，`.mdctrl/` 是本地状态目录；根发现同时接受两者作为根标记。

## 8 并发与一致性

- 视图状态只在事件循环线程内修改，避免锁；
- 协议响应通过 channel 投递，按请求标识与 `ResponseMeta.generation` 关联；
- 媒体事件按 `document_version` 与 `resource_id` 过滤；本地图片内容变化可能不改变文档版本，资源 ID 未命中当前 View 时重新请求 View；
- 索引事件按 `IndexVersion` 与查询会话标识处理，不按当前文档版本判断新旧；
- 收到 `index.updated` / `health.updated` 后重新查询受影响的派生内容（反链、健康、搜索结果），旧查询结果按 `IndexVersion` 或会话标识丢弃；
- 收到 `runtime.resync_required` 后按 scope 重新查询当前状态与 Job，保留订阅关系；
- 断线重连后版本可能跳变，直接丢弃旧缓存并全量请求；
- 取消请求后到达的响应按请求标识忽略；`Reply.warnings` 中的 `history.lagged` 不使缓存失效。

## 9 与其他文档的关系

窗格尺寸与焦点顺序见[窗格布局](layout.md)；状态如何被事件驱动见[事件循环](event-loop.md)；View 如何被消费见[栅格化](rasterization.md)。
