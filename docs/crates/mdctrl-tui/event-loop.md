# 事件循环

> 文档状态：已确认 · 最后复核：2026-12-17

> 输入、协议与渲染共用一条可预测的循环：先收集事件，再更新状态，最后统一绘制。

**相关文档**：[mdctrl-tui](README.md) · [视图状态](view-state.md) · [栅格化](rasterization.md) · [protocol runtime](../mdctrl-protocol/runtime.md) · [core workspace](../mdctrl-core/workspace.md) · [技术选型](../../techStack.md#5-终端渲染与-tui)

## 1 目标

事件循环负责三件事：

- 以固定节奏收集终端输入、协议消息与定时任务；
- 把输入解析为动作，把动作分派给本地状态或 server；
- 在状态变化后合并重绘，保持交互延迟可预测。

渲染与输入路径保持同步，不引入异步运行时；网络与流式输出由 server 侧处理，client 只消费消息。

## 2 循环结构

```text
loop {
  drain_protocol_messages(blocking = false)
  poll_terminal_event(timeout = frame_budget)
  dispatch_actions()
  if dirty { draw_frame() }
  run_scheduled_tasks()
}
```

规则：

- 有 pending 输入时超时为 0，保证输入优先；
- 空闲时使用帧预算作为超时，避免忙等；
- 一帧内完成多次状态变化，只绘制一次；
- 绘制失败进入降级或退出，不在循环内重试无限次。

## 3 事件来源

| 来源 | 示例 | 处理 |
| --- | --- | --- |
| 终端输入 | 按键、鼠标、粘贴、resize、焦点 | 解析为动作 |
| 协议消息 | `Response`、`Event`、`View` 载荷 | 完成请求、更新状态或标记缓存失效 |
| 定时任务 | 去抖、超时、动画占位 | 生成内部动作 |
| 信号 | SIGINT、SIGTERM、挂起 | 恢复终端并退出或暂停 |

## 4 输入处理

输入处理分三步：解析、映射、分派。

```mermaid
flowchart LR
  Raw[终端事件] --> Parse[解析]
  Parse --> Key[按键序列]
  Key --> Map[键位映射]
  Map --> Action[动作]
  Action --> Local[本地状态]
  Action --> Remote[控制/服务原语 Request]
```

### 4.1 解析

- 处理 UTF-8 输入与残缺序列；
- 区分按下、重复与释放；
- 识别粘贴模式，粘贴内容不触发快捷键；
- 处理组合键与终端差异；
- 忽略不可识别序列并记录调试日志，不阻塞循环。

### 4.2 键位映射

键位按模式分组：

| 模式 | 主要动作 |
| --- | --- |
| 普通 | 移动、滚动、打开、跳转、搜索、健康、退出 |
| 搜索 | 输入、删除、上一个/下一个结果、确认、取消 |
| 命令 | 输入、补全、执行、取消 |
| 健康 | 选择、跳转、过滤、关闭 |
| 确认 | 接受、拒绝、取消 |

键位映射由配置覆盖，默认值保持终端习惯：`j`/`k` 与方向键移动，`/` 搜索，`g`/`G` 首尾，`q` 退出，`Ctrl+C` 取消当前模式。

### 4.3 分派

- 只影响视图的动作在本地完成，例如滚动、切换焦点；
- 需要文档数据的动作转成控制原语或服务原语请求，例如 `document.view`、`search.query` / `search.find`、`health.check`；
- 修改文档的动作调用 `write.propose` 并进入审批路径；
- 订阅、取消与长任务通过 `runtime.subscribe`、`runtime.cancel`、`runtime.job.*` 等控制原语管理；
- 动作执行后设置 dirty，不直接绘制。

## 5 协议消息处理

- 协议响应按 `RequestId` 匹配等待中的动作；`ResponseMeta.generation` 与请求代次不同的响应直接丢弃；
- `Reply<T>` 的 `ok`、`data`、`error` 与 `warnings` 分别处理：`warnings` 独立于成功或失败，不改变缓存状态；
- `Event` 按订阅的 scope 与 topic 过滤，只更新状态或标记缓存失效；
- `View` 是 `document.view` 的响应载荷，按路径、`DocumentVersion`、`viewport` 与请求代次校验后写入缓存；首版每次都是完整 View；
- `runtime.resync_required` 到达时按 scopes 重新查询当前状态（View、`index.status`、Job 状态与订阅范围），保持原订阅不重放历史事件；
- `runtime.job.*` 更新 Job 状态与进度，`document.changed.history_state = lagged` 不阻塞阅读刷新；
- 错误按 `ErrorInfo.code` 与 `retryable` 分为可恢复与不可恢复：可恢复错误提示后重试或退避，不可恢复错误进入错误界面；
- `runtime.overloaded` 按 `RuntimeLimits` 退避重试；`protocol.limit_exceeded` 时按 `Welcome.limits` 缩小视口高度或结果数量后重试；
- 消息处理不阻塞输入，长任务通过 `runtime.job.progress` 等进度事件反馈。

## 6 渲染调度

| 场景 | 策略 |
| --- | --- |
| 连续滚动 | 每帧合并，优先绘制当前视口 |
| 输入中 | 搜索框与状态栏立即重绘 |
| 媒体就绪 | 固定预留区域替换，只重绘受影响 Cell |
| 窗口 resize | 丢弃旧宽度缓存，按新宽度重新请求 View |
| 文档、索引或健康失效 | 标记缓存过期，按需重新请求 View 或查询 |
| 后台事件频繁 | 限制每帧处理数量，避免饿死输入 |

绘制顺序：清空脏区 → 窗格背景 → View 内容 → 覆盖层 → 状态栏 → 光标定位。

## 7 生命周期

```mermaid
sequenceDiagram
  participant T as TUI
  participant S as server
  participant Term as 终端
  T->>Term: 进入备用屏幕、启用原始模式
  T->>S: Request runtime.hello(protocol, primitives, capabilities, terminal)
  S-->>T: Reply<Welcome(primitives, capabilities, limits)>
  T->>S: Request runtime.subscribe(scopes, topics)
  T->>S: Request document.view(path, viewport, version?)
  S-->>T: Reply<View(document, version, viewport, lines, media, diagnostics)>
  loop 事件循环
    T->>T: 处理输入与消息
    T->>Term: 绘制
  end
  T->>Term: 恢复终端状态
```

`mdctrl init` 是 CLI/TUI 在会话建立前调用的初始化入口，由 server 执行，不属于服务原语。`runtime.hello` 只接受可服务的工作区：`WorkspaceState::SharedOnly` 与 `WorkspaceState::Migrating` 由 server 在握手前补全或迁移，`WorkspaceState::LocalOnly` 使用内置默认配置进入会话，`WorkspaceState::Error`、`workspace.not_found` 与 `workspace.not_initialized` 返回错误并关闭会话。状态与迁移规则见 [protocol runtime](../mdctrl-protocol/runtime.md) 与 [core workspace](../mdctrl-core/workspace.md)。

退出路径统一：用户退出、server 关闭、致命错误、信号中断都走同一清理函数，保证终端状态恢复。

## 8 错误与降级

- server 不可用：保留当前画面，显示连接状态，支持重连；`workspace.locked` 时尝试发现 daemon，否则提示已有实例；
- 协议版本不兼容、required 原语或能力缺失：显示协商结果并退出；optional 能力缺失时走降级路径；
- 终端能力不足：按[栅格化](rasterization.md)的降级矩阵处理；
- `history.lagged` 作为 `Reply.warnings` 提示历史滞后，不当作错误，也不阻塞当前 View；
- 渲染 panic：捕获后恢复终端并输出诊断信息，避免终端损坏；
- 输入解析失败：忽略单个事件，不终止循环。

## 9 测试关注点

- 键位映射表驱动测试，覆盖每个模式；
- 粘贴与组合键的解析夹具；
- 事件循环用测试后端驱动，断言绘制结果；
- 握手、初始化状态与能力降级测试；
- `ResponseMeta.generation` 过期丢弃与 `runtime.resync_required` 重新同步测试；
- 断线与重连的状态迁移测试；
- 帧预算与合并绘制的行为测试。

具体层次见[测试](testing.md)。
