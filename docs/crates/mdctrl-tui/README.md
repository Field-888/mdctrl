# mdctrl-tui 技术文档

> 文档状态：已确认 · 最后复核：2026-12-17

> 终端客户端持有视图会话：它不解析文档，只消费 server 生成的 View，并把语义样式栅格化为终端 Cell。

**关联 Issue**：[#4 建立 clients crate 技术文档](https://github.com/Field-888/mdctrl/issues/4) · [#10 按 foundation 定稿更新 clients crate 文档](https://github.com/Field-888/mdctrl/issues/10)

**相关文档**：[架构](../../architecture.md) · [protocol](../mdctrl-protocol/README.md) · [core](../mdctrl-core/README.md) · [render](../mdctrl-render/README.md) · [技术选型](../../techStack.md) · [开发模式](../../devMode.md) · [开发计划](../../devPlan.md) · [mdctrl-cli](../mdctrl-cli/README.md)

**目录**

- [1 定位与职责](#1-定位与职责)
- [2 与 server 的边界](#2-与-server-的边界)
- [3 运行形态与启动](#3-运行形态与启动)
- [4 模块划分](#4-模块划分)
- [5 消息与数据流](#5-消息与数据流)
- [6 关键流程](#6-关键流程)
- [7 非目标](#7-非目标)
- [8 文件索引](#8-文件索引)
- [9 演进边界](#9-演进边界)

## 1 定位与职责

`mdctrl-tui` 是 mdctrl 的交互终端客户端，负责把 server 的文档视图转换成可读、可导航、可操作的终端界面。

它承担四类职责：

- **视图会话**：维护焦点、滚动、选择、输入组合与窗格布局等本端状态；
- **输入处理**：把终端事件转换为动作，区分本地动作与发往 server 的控制原语 / 服务原语请求；
- **栅格化**：消费 `document.view` 返回的 View，把语义样式转换为终端 Cell 与终端样式；
- **终端适配**：探测终端能力，处理颜色、宽度、CJK、窄终端与图片协议降级。

它不承担文档解析、布局生成、索引、健康规则与文件写入。这些能力由 server 侧的 render、index、health 与 workspace store 提供。

```text
源文本 → parse → DocModel → layout → RenderView → server 投影 View → TUI 栅格化 → Cell Grid
```

上图的 parse 到 protocol View 位于 server；`mdctrl-tui` 从 View 开始。字段与投影关系以 [protocol view](../mdctrl-protocol/domain/view.md) 和 [render view](../mdctrl-render/view.md) 为准。

## 2 与 server 的边界

状态所有权遵循[架构第 7 节](../../architecture.md#7-状态所有权)：

| 状态 | 所有者 | TUI 的行为 |
| --- | --- | --- |
| 工作区、文档、文档历史 | server | 通过服务原语读取 |
| 索引、健康结果、缓存 | server | 调用查询原语并展示结果 |
| 工作区会话 | server | 建立连接、完成 `runtime.hello` 握手并接收 Welcome |
| 焦点、滚动、选择、输入组合 | client | 本地维护 |
| 窗格布局与可见区域 | client | 本地计算 |
| 终端 Cell 与终端能力 | client | 本地持有 |
| 键位、主题选择、视图布局 | client | 本地配置并持久化 |
| 文档布局与语义样式 token | server | 只读消费 |

边界规则：

- TUI 不直接读写工作区文件，所有写入以 `write.propose` 提案形式进入 server；
- TUI 不解析 Markdown，也不计算文档内部布局；
- TUI 不缓存完整文档内容，只缓存当前与相邻视口的 View；
- View 是 `document.view` 的响应载荷，不是独立消息类型；首版每次返回完整 View，不包含水平偏移或增量补丁；
- `generation` 由 client 在 `RequestMeta` 中维护，server 在 `ResponseMeta` 回传；TUI 结合文档版本、`generation` 与 `viewport` 判断响应是否过期；
- 文档、媒体、索引与健康失效事件到达后，TUI 标记受影响视图过期并按需重新请求 View；`runtime.resync_required` 到达时按 scope 重新查询当前状态。

窗格布局与文档布局是两件事：文档内部的换行、缩进、块间距、媒体占位与显示宽度由 server 的 DocLayout 与 View 决定；三栏窗格如何排布、状态栏占多少行，由 client 决定。

## 3 运行形态与启动

TUI 支持 embedded 与 daemon 两种连接方式，两者共享同一套协议语义：

| 形态 | 启动方式 | 连接 |
| --- | --- | --- |
| embedded | `mdctrl open <path>` 在进程内启动 server | 进程内通道 |
| daemon | 连接已有的 `mdctrl serve` 实例 | 本地 IPC |

启动顺序：

1. 解析启动参数与工作区根标记，从起点目录向上查找最近的含 `mdctrl.toml` 或 `.mdctrl/` 的目录；显式 `mdctrl init` 在会话建立前由 server 执行初始化或迁移；
2. 探测终端能力并进入备用屏幕，构造 `TerminalProfile`；
3. 建立或连接 server，完成 `runtime.hello` / Welcome 握手、版本与原语协商和能力协商；`WorkspaceState::SharedOnly` 由 server 补全本地状态，`WorkspaceState::LocalOnly` 使用内置默认配置，`WorkspaceState::Migrating` 在握手前迁移；
4. 按需订阅事件 scope 与 topic，请求初始 `document.view` 与工作区状态；
5. 恢复本端视图偏好；
6. 进入事件循环。

握手与事件细节分别见 [protocol runtime](../mdctrl-protocol/runtime.md) 与 [事件循环](event-loop.md)；工作区根与初始化语义见 [core workspace](../mdctrl-core/workspace.md)。

退出时恢复终端状态：离开备用屏幕、关闭鼠标捕获、还原光标与键盘增强模式。异常退出通过 panic hook 与 signal 处理尽量恢复终端。

## 4 模块划分

模块按变化轴划分，每个模块保持单一职责：

| 模块 | 职责 | 主题文件 |
| --- | --- | --- |
| `app` | 启动、会话装配、顶层退出与错误呈现 | 本文 |
| `event` | 事件循环、输入/协议/定时事件调度 | [事件循环](event-loop.md) |
| `input` | 键位解析、模式与动作映射 | [事件循环](event-loop.md) |
| `state` | 视图状态模型与状态迁移 | [视图状态](view-state.md) |
| `pane` | 三栏窗格、状态栏、面板与响应式布局 | [窗格布局](layout.md) |
| `raster` | View 消费、Cell Grid、增量刷新 | [栅格化](rasterization.md) |
| `theme` | 语义 token 到终端样式的映射 | [主题与 CJK](theme-cjk.md) |
| `search` | 文件查找、全文搜索与会话状态 | [搜索、健康与跳转](search-health.md) |
| `health` | 健康结果、问题列表与定位 | [搜索、健康与跳转](search-health.md) |
| `terminal` | 能力探测、终端恢复与降级 | [栅格化](rasterization.md) |
| `testkit` | 测试后端、夹具与快照辅助 | [测试](testing.md) |

依赖方向：

```text
app → event → {input, state, pane, raster, search, health, terminal}
pane → state → protocol
raster → theme → state
```

模块之间通过显式类型传递数据，避免共享可变全局状态。渲染路径保持同步，网络与流式输出通过 channel 进入事件循环。

## 5 消息与数据流

TUI 与 server 之间使用协议原语与三类消息；View 是 `document.view` 的响应载荷：

| 类型 | 方向 | TUI 用途 |
| --- | --- | --- |
| 控制原语 | TUI → server | `runtime.hello`、`runtime.subscribe`、`runtime.job.*`、取消与重新同步 |
| 服务原语 | TUI → server | `document.view`、`search.query` / `search.find`、`health.check`、`write.*` 与插件贡献的原语 |
| `Request` / `Response` | TUI ↔ server | 原语调用与 `Reply<T>`；`RequestMeta.generation` 由 `ResponseMeta` 回传 |
| `Event` | server → TUI | `document.changed`、`index.updated`、`health.updated`、`media.ready` / `media.failed`、`proposal.changed` 等 |
| `View` | server → TUI | `document.view` 返回的当前视口语义快照 |

```mermaid
flowchart LR
  Input[终端输入] --> Loop[事件循环]
  Loop --> Action[动作]
  Action -->|Request: 控制/服务原语| Server[server]
  Server -->|Response / Event| Loop
  Server -->|View: document.view 载荷| Raster
  Loop --> State[视图状态]
  State --> Pane[窗格布局]
  Pane --> Raster
  State --> Raster
  Raster --> Cells[终端 Cell]
```

数据流规则：

- 输入先被解析为动作，动作再决定是修改本地状态还是发送协议请求；
- 协议响应通过请求标识回到发起方，`generation` 由请求元数据携带并由响应元数据回传；
- Event 按订阅的 scope 与 topic 过滤，只改变状态或标记缓存失效，不在事件回调中直接写终端；
- `runtime.resync_required` 到达时按受影响 scope 重新查询当前状态，已有订阅保持；
- 渲染由统一的 dirty 标记驱动，一帧内合并多次状态变化；
- 所有外部输入按不可信内容处理，路径与文本不直接拼接为命令或原语请求。

## 6 关键流程

### 6.1 打开与阅读

```mermaid
sequenceDiagram
  participant U as 用户
  participant T as TUI
  participant S as server
  U->>T: 选择文档
  T->>S: Request document.view(path, viewport, version?)
  S-->>T: Reply<View(document, version, viewport, lines, media, diagnostics)>
  T->>T: 栅格化并显示
  U->>T: 滚动
  T->>T: 更新滚动状态
  alt 视口超出缓存
    T->>S: Request document.view(path, viewport, generation)
    S-->>T: Reply<View>
  end
```

### 6.2 搜索与跳转

用户输入触发 `search.query` 或 `search.find` 请求；server 返回命中、`IndexVersion` 与分页信息；TUI 维护结果会话与选中项。打开命中时把命中的 `source_span` 传给 `document.view`，由 server 返回包含命中的实际视口；TUI 不自行计算布局行，并把上一位置压入导航栈。

### 6.3 健康查看（MVP2）

健康面板按需调用 `health.check`，展示 `HealthReport` 的问题、`coverage` 与未检查范围；选中问题后使用带 `source_span` 的 `document.view` 跳转。健康数据不常驻内存，刷新由 `health.updated`、`index.updated` 或显式动作触发。MVP1 只保留入口占位。

### 6.4 媒体就绪

View 中的公式、Mermaid 与图片先按 `reserved` 显示固定占位；`media.ready` / `media.failed` 到达后，按 `resource_id` 与 `document_version` 匹配当前 View：命中时通过 `media.read` 读取已就绪资源并替换预留区域，未知资源 ID 或版本不匹配时重新请求 View。媒体替换不重排其他内容。

## 7 非目标

- 不实现 Markdown 解析与文档布局；
- 不实现索引、分词与健康规则；
- 不直接写入工作区文件；
- 不承担 daemon 生命周期管理；
- 不在 MVP1 提供渲染态热编辑（属于 MVP3）；
- 不实现插件宿主，只消费 server 转换后的标准 View。

## 8 文件索引

| 文件 | 内容 |
| --- | --- |
| [README.md](README.md) | 定位、边界、模块划分与消息流 |
| [view-state.md](view-state.md) | 视图状态模型、状态迁移与不变量 |
| [event-loop.md](event-loop.md) | 事件循环、输入处理与渲染调度 |
| [layout.md](layout.md) | 三栏窗格、状态栏、面板与响应式断点 |
| [rasterization.md](rasterization.md) | View 消费、Cell Grid、终端能力与降级 |
| [search-health.md](search-health.md) | 搜索、健康与跳转界面 |
| [theme-cjk.md](theme-cjk.md) | 主题 token、CJK、宽字符与窄终端 |
| [testing.md](testing.md) | 测试层次、夹具、快照与手工矩阵 |

## 9 演进边界

- MVP1 交付阅读、导航、搜索与反链的只读界面，健康入口只保留占位；
- MVP2 增加媒体展示、健康面板与审阅结果呈现；
- MVP3 增加编辑态、diff 与审批交互；
- MVP4 增加插件命令的通用入口；
- 所有阶段保持“server 生成布局、client 栅格化”的边界不变。

终端渲染技术选择见[技术选型第 5 节](../../techStack.md#5-终端渲染与-tui)，分工见[开发计划](../../devPlan.md#61-crate-主责)。
