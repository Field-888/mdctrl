# mdctrl-core 技术文档

> 文档状态：已确认 · 最后复核：2026-12-09

> core 是 mdctrl 的领域基础库，提供 Workspace、Document、History 的状态模型，以及 Bus、Error 控制模型。core 由值类型、纯函数和 trait 组成；调用方持有实例。

## 1 核心概览

mdctrl 把工作区、文档和历史视为同一组领域状态。core 用 Rust 值类型表达这些状态，用纯函数实现状态转换，用 trait 描述服务注册与分派。server 在运行时组合 core 的模型与服务，client 通过 protocol 调用 server 的能力。

```mermaid
flowchart TB
  Protocol["protocol<br/>原语 / 消息 / 基础值"]

  subgraph App["mdctrl"]
    Client["client<br/>TUI / CLI"]
    Server["server<br/>运行时 / 服务 / 持久化"]
    Core["core<br/>Workspace / Document / History<br/>Bus / Error"]
    Render["render<br/>解析 / 布局 / View"]

    Client <-->|"Request / Response / Event"| Server
    Server --> Core
    Server --> Render
    Render --> Core
  end

  Client -.-> Protocol
  Server -.-> Protocol
  Core -.-> Protocol
  Render -.-> Protocol
```

core 以库的形式提供模型，类型由调用方实例化并持有，方法保持同步和确定性。测试代码可以直接构造模型并断言状态转换结果。

## 2 模型

core 的模型分为领域模型与控制模型。领域模型描述文档与工作区是什么，控制模型描述服务如何注册、分派与报错。

| 模型 | 内容 |
| --- | --- |
| Workspace | 工作区身份、根语义、状态、路径、配置 |
| Document | 文档身份、状态、摘要、元数据、标签、生命周期、链接 |
| History | 文档历史 DAG、节点、变更、溯源、身份关联、Git 锚点 |
| Bus | BusCommand / BusQuery / BusEvent、服务注册与分派 |
| Error | CoreError、ErrorReport、模块错误与错误码映射 |

## 3 文档地图

| 文档 | 内容 |
| --- | --- |
| [workspace.md](workspace.md) | Workspace、根语义、路径、配置 |
| [document.md](document.md) | Document、元数据、标签、生命周期、链接 |
| [history.md](history.md) | DAG、节点、变更、溯源与 Git 锚点 |
| [bus.md](bus.md) | BusCommand、BusQuery、BusEvent 与服务注册 |
| [error.md](error.md) | CoreError、ErrorReport 与错误码映射 |
| implementation.md（延后） | crate 布局、公共 API、投影与测试 |

阅读路径：

- 实现 server：`workspace` → `document` → `history` → `bus` / `error` → implementation.md（延后）
- 扩展 core：`workspace` → `document` → `history` → `bus` / `error` → implementation.md（延后）
- 评审 core：`workspace` → `document` → `history` → `bus` / `error`

## 4 与 protocol、server、render 的分工

| 内容 | 归属 |
| --- | --- |
| wire 原语、消息、载荷与序列化 | protocol |
| 领域状态、状态转换、控制模型 | core |
| 运行时、服务、I/O、持久化、扫描、锁、传输 | server |
| Markdown 解析、布局、View | render |

core 文档是领域语义的权威来源；protocol 是 wire 原语、消息与载荷的唯一来源。core 文档只描述领域模型、状态转换以及 core → protocol 的投影与错误映射，不复述请求、回复与事件的 DTO 字段。

core 使用 protocol 的基础值，例如 `DocumentPath`、`WorkspaceId`、`DocumentVersion`、`ConfigFingerprint`、`HistoryNodeId`、`ChangeId`、`ProvenanceId`、`Timestamp` 与 `ErrorCode`。server 把 core 模型投影为 protocol 载荷与持久化记录；core 内部使用 `Result`，协议层的 `Reply` 由 server 组装。

protocol 文档入口见 [mdctrl-protocol](../mdctrl-protocol/README.md)，render 文档入口见 [mdctrl-render](../mdctrl-render/README.md)。
