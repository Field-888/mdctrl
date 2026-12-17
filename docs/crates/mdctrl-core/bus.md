# mdctrl-core 总线

> 文档状态：已确认 · 最后复核：2026-12-09

> Bus 是 core 的内部类型化分派与服务注册模型，统一承载 BusCommand、BusQuery 与 BusEvent。

## 1 定位

Bus 位于 server 与 services、hosts 之间。client、plugin、agent 通过 protocol 原语进入 server；server 把原语映射为内部命令或查询，交给 Bus；服务处理器修改状态、返回结果，并在状态提交后发布 BusEvent；server 再把结果与事件投影为 protocol 响应与事件。

```mermaid
flowchart LR
  Entry["client / plugin / agent"] -->|"protocol primitive"| Server["server"]
  Server -->|"BusCommand / BusQuery"| Bus["core Bus"]
  Bus --> Handler["service handler"]
  Handler --> State["domain state"]
  Handler -->|"BusEvent"| Bus
  Bus -->|"event fan-out"| Subscriber["event handlers"]
  Bus -->|"result"| Server
  Server -->|"protocol response / event"| Entry
```

Bus 在进程内同步分派；序列化、会话、能力、权限、审批、持久化与线程调度由 server 与 hosts 承担。Bus 是控制模型，领域状态由 server services 持有的 Workspace、Document、History 等模型表达。

protocol 的 `Request`、`Response`、`Event` 是 wire 信封；Bus 使用 `BusCommand`、`BusQuery`、`BusEvent`。两套模型由 server 连接，Bus 内部标识不进入 wire。

## 2 内部消息模型

| 类型 | 作用 | 注册键 | 处理器 | 处理器返回值 |
| --- | --- | --- | --- | --- |
| `BusCommand` | 改变服务状态 | `CommandId` | 单处理器，可变状态 | `Result<Output, BusError>` |
| `BusQuery` | 读取状态或快照 | `QueryId` | 单处理器，只读状态 | `Result<Output, BusError>` |
| `BusEvent` | 通知已经发生的状态变化 | `EventTopic` | 多订阅者，按注册顺序 | 无返回值 |

`BusCommand`、`BusQuery` 与 `BusEvent` 都是类型化 Rust 值，不经过序列化。`BusEvent` 是进程内通知，由 server 投影为 protocol 事件，区别于 protocol 的 `Event` 消息。

内部标识使用：

```text
CommandId
QueryId
EventTopic
ServiceId
```

标识采用 `service.action` 命名空间，例如 `document.view`、`history.observe`、`plugin.<id>.invoke`。Bus 标识属于内部契约，可以随代码调整；protocol 原语 ID 属于对外契约，保持稳定。server 负责两者之间的映射，暴露的原语可以使用相同名称，内部专用操作保留独立标识。

Bus 只承载命令、查询与事件三类消息。协议原语目录与 Job 由 protocol 定义，会话、订阅与流控由 server 的运行时处理。

## 3 Service 与注册

`Service` 是 core 定义的注册契约；server 构造并活化具体服务：

```text
Service {
  id: ServiceId,
  register(registrar: Registrar) -> Result<Registration, BusError>,
}
```

具体服务由 server 实现和持有：`index`、`health`、`git`、`media`、`render` 适配、`plugin host`、`agent host` 与 `MCP host`。core 提供 `Service`、`Registrar`、`Registration` 与 `Bus`；服务构造、启动与资源释放由 server 组合根负责。

处理器分为三类：

- `CommandHandler<C>` 持有服务可变状态，处理 `BusCommand`；
- `QueryHandler<Q>` 读取状态或快照，处理 `BusQuery`；
- `EventHandler<E>` 订阅 `BusEvent`，不返回值。

`Service.register` 与 handler traits 是 core 面向 server 的内部实现契约，返回 `BusError`；Bus dispatch 对 server 调用方统一返回 `ErrorReport`。这是 core 公开 API `Result<T, ErrorReport>` 的明确例外。

注册规则：

- 同一 `CommandId`、`QueryId` 只允许一个主处理器；
- 同一 `EventTopic` 允许多个订阅者；同一服务对同一 topic 重复注册返回 `DuplicateEvent`；
- `ServiceId` 与命名空间唯一；
- 重复注册返回 `BusError`；
- 注册与分派由 server 串行协调。

`Registration` 表示一次注册的结果，可整体注销该 Service 注册的处理器。内置服务在 server 启动阶段注册。plugin host 在插件握手后注册 `plugin.<id>.*` 命名空间，并通过 `Registration` 句柄在插件停止时注销。agent host 与 MCP host 使用内置查询与命令，不引入新的命名空间。

服务通过构造参数获得依赖；server 持有服务实例并管理启动与关闭，Bus 保存注册后的处理器。

## 4 分派

Bus 采用同步分派。server 负责调度线程、命令串行化与查询快照。

```mermaid
sequenceDiagram
  participant S as server
  participant B as Bus
  participant H as service handler
  participant E as event handlers

  S->>B: dispatch(BusCommand)
  B->>H: handle(command)
  H-->>B: Result
  H->>B: publish(BusEvent) after commit
  B->>E: event in registration order
  B-->>S: command result
```

### 4.1 BusCommand

server 根据 `CommandId` 选择唯一处理器，处理器修改服务状态并返回 `Result<Output, BusError>`；Bus dispatch 将其转换为 `ErrorReport`。命令由 server 串行执行，避免共享状态并发修改。

命令成功后的状态提交、事务与持久化由服务或 server 负责。服务在状态提交后发布 `BusEvent`；失败时返回错误，成功事件只在提交后发布。

### 4.2 BusQuery

server 根据 `QueryId` 选择唯一处理器，处理器读取状态或快照并返回 `Result<Output, BusError>`；Bus dispatch 将其转换为 `ErrorReport`。查询处理器只读，不修改状态，不发布事件。

server 可以按自己的并发模型在快照上并发执行查询；Bus 保持同步，不内置锁与线程池。

### 4.3 BusEvent

服务发布 `BusEvent` 后，Bus 按 `EventTopic` 选择订阅者，按注册顺序同步调用 `EventHandler`。处理器返回 `()`，在分派线程内完成；单个处理器失败进入诊断，其他订阅者继续执行。

server 负责把 `BusEvent` 转换为 protocol 事件，并处理订阅、合并、背压与重新同步。

### 4.4 顺序、并发与重入

- 命令由 server 串行执行，按分派顺序修改状态。
- 查询读取快照，与命令的可变状态隔离。
- 事件按订阅注册顺序分发；事件处理器只做通知，后续命令由 server 调度。
- 处理器错误由 Bus 转换为 `ErrorReport` 返回；事件错误进入诊断。
- plugin host 在 Bus 上注册命名空间处理器，插件命令由 host 转发；客户端与插件进程通过 server 使用 Bus。

需要后续动作时，server 在事件分派完成后调度新的命令，避免在事件处理器内部形成递归分派。

## 5 错误

| 条件 | 含义 |
| --- | --- |
| `DuplicateCommand` / `DuplicateQuery` | 同一标识重复注册 |
| `DuplicateEvent` | 同一服务对同一 `EventTopic` 重复注册 |
| `NamespaceConflict` | Service 或插件命名空间冲突 |
| `UnknownCommand` / `UnknownQuery` | 标识未注册 |
| `HandlerFailed` | 命令或查询处理器返回错误 |
| `RegistrationClosed` | 注册表已关闭，拒绝新的注册 |

`BusError` 是 Bus 的内部错误类型，由 `error.md` 统一映射为 `ErrorReport`。protocol 是错误码与 wire 错误结构的唯一来源；`BusError` 不定义对外错误码。server 把处理器错误映射为 protocol 错误，把内部注册错误映射为启动失败或插件诊断。事件处理器失败不改变命令结果，只进入诊断。

## 6 生命周期

Bus 的生命周期与 server 装配一致：

1. server 创建 Bus 与注册表；
2. 注册内置服务；
3. 注册 plugin host、agent host 与 MCP host；
4. 启动分派与传输；
5. plugin host 在插件启动与停止时动态注册、注销命名空间；
6. server 关闭时停止接受新命令，等待进行中的处理器结束，释放注册表。

持久状态、服务构造、初始化与资源释放由 server 组合根管理；Bus 只保存注册结果。插件命令的注册与注销由 plugin host 驱动。

## 7 与 protocol、server、services、hosts 的分工

| 内容 | 归属 |
| --- | --- |
| BusCommand、BusQuery、BusEvent 与 Service 注册 | core Bus |
| 服务实现、状态变更、事务与持久化 | server services |
| 对外原语、消息、事件、错误载荷 | protocol |
| 会话、能力、权限、流控与 wire 投影 | server |
| 插件进程与命名空间命令 | plugin host |
| agent 工作流与工具循环 | agent host |

protocol 原语由 server 映射为 Bus 内部消息；Bus 标识不进入 wire。server 组合根负责创建 Bus、注册 services 与 hosts；Bus 文档只定义内部机制。

client 通过 protocol 原语使用 server，Bus 是 server 内部机制。TUI、CLI、plugin 与 agent 的行为差异体现在 server 的权限、会话与投影逻辑，Bus 对它们提供同一套命令、查询与事件分派。
