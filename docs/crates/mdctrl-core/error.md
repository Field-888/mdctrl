# mdctrl-core 错误

> 文档状态：草案 · 最后复核：2026-12-09

> core 统一使用 ErrorReport 返回错误；错误契约由 protocol 定义，server 负责汇报与投影。

## 1 定位

core 的错误模型由 `CoreError`、`ErrorReport` 与各模块错误枚举组成。所有 core 公开的可失败操作统一返回 `Result<T, ErrorReport>`，单错误与多错误使用同一种返回，`ErrorReport` 的条目可以只有一条。

protocol 定义错误码、retryable 语义、`ErrorInfo` 与 `Warning`；server 把 `ErrorReport` 投影为 `ErrorInfo`、日志与 external port 错误；client 按错误码组织文案与 CLI 退出码。core 只负责错误码映射、类型化上下文与错误收集。

## 2 分层与职责

| 层 | 内容 | 归属 |
| --- | --- | --- |
| 错误契约 | `ErrorCode`、错误族、retryable 语义、`ErrorInfo`、`Warning` | protocol |
| 错误模型 | `CoreError`、`ErrorReport`、类型化上下文 | core |
| 错误汇报 | message、hint、details 序列化、日志、诊断 | server |
| wire 错误 | `ErrorInfo`、`Warning` | protocol |
| 外部错误 | plugin JSON-RPC、MCP、provider、Git | server host 与 adapter |
| 用户呈现 | 文案、CLI 退出码 | client |

错误从模块错误流向 `CoreError`，再进入 `ErrorReport`；server 把条目投影为 `ErrorInfo` 或外部协议错误。core 不产生日志、用户文案、wire 错误或退出码。

## 3 CoreError 与 ErrorReport

```text
trait CoreError: Error + Send + Sync {
  fn code(&self) -> ErrorCode;
  fn details(&self) -> Option<Value>;
}

ErrorReport {
  entries: [CoreError],
}
```

`CoreError` 表达一个具体错误：

- `code` 使用 protocol base 的稳定错误码。
- `details` 提供类型化上下文对应的 protocol `Value`，由 server 写入 `ErrorInfo.details`。
- `source` 链通过 `Error` trait 保留，进入日志与诊断，不进入 wire。
- `Display` 使用英文，面向日志；不承担用户文案。
- retryable 由 protocol 的错误码定义，core 不维护第二份重试表。

`ErrorReport` 表达失败操作：

- `entries` 至少包含一条错误；单错误操作只有一条，多错误操作保留多条。
- 条目按产生顺序排列；第一条作为 server 投影时的 primary。
- `ErrorReport` 本身不保存 message、hint、日志字段或退出码。
- `ErrorReport` 是返回值，不是全局收集器、错误事件或遥测接口。

core 的公开 API 与 Bus dispatch 统一返回 `Result<T, ErrorReport>`。模块内部可以使用 `WorkspaceError`、`DocumentError`、`HistoryError` 或 `BusError`，在 API 层转换为 `ErrorReport`。这种转换不改变错误的 code、details 与 source 链。

## 4 模块错误

每个模块定义自己的 `thiserror` 枚举，并实现 `CoreError`：

| 模块 | 错误枚举 | 典型错误 | 错误码族 |
| --- | --- | --- | --- |
| Workspace | `WorkspaceError` | 未找到根、未初始化、锁冲突、配置无效、schema 不兼容、状态损坏、不可写 | `workspace.*`、`path.rejected` |
| Document | `DocumentError` | 文档缺失、读取失败、覆盖缺口、版本不匹配 | `document.*` |
| History | `HistoryError` | 路径缺失、节点缺失、溯源缺失、存储不可用 | `history.*` |
| Bus | `BusError` | 重复注册、命名空间冲突、未知命令、注册关闭 | 内部，不进入 protocol |

Bus 的注册与命名空间错误属于 server 装配问题，由 server 转为启动失败或插件诊断。处理器错误保留源 `CoreError` 的 code、details 与 source；`ErrorReport` 不把处理器错误统一降为 `internal`。

`permission.denied`、`index.*`、`plugin.*`、`provider.*`、`media.*` 由 server services 与 hosts 产生，不由 core 枚举承担。health findings 是检查结果，不是错误，不进入 `ErrorReport`。

## 5 错误码与映射

下表是 core 错误到 protocol 错误码的映射参考；错误码、retryable 与 wire 字段以 protocol 为准。

| 模块 | 错误码 | retryable | 上下文 |
| --- | --- | --- | --- |
| workspace | `workspace.not_found` | false | 起点路径或根标记缺失 |
| workspace | `workspace.not_initialized` | false | 找到根标记但初始化未完成 |
| workspace | `workspace.locked` | true | 锁持有者、运行模式 |
| workspace | `workspace.config_invalid` | false | 文件、键路径、行号 |
| workspace | `workspace.config_conflict` | true | 基准指纹与当前指纹 |
| workspace | `workspace.config_forbidden` | false | 层与键路径 |
| workspace | `workspace.schema_unsupported` | false | 本地版本与支持版本 |
| workspace | `workspace.schema_migration_failed` | false | 源版本、目标版本、source |
| workspace | `workspace.state_invalid` | false | 状态损坏原因 |
| workspace | `workspace.not_writable` | false | 路径或状态区域 |
| workspace | `path.rejected` | false | 路径与拒绝原因 |
| document | `document.not_found` | false | 文档路径 |
| document | `document.unreadable` | false | 文档路径、读取失败原因 |
| document | `document.state_unknown` | true | 文档路径、覆盖缺口 |
| document | `document.version_mismatch` | false | 当前版本与期望版本 |
| history | `history.not_found` | false | 文档路径 |
| history | `history.node_not_found` | false | 节点 id |
| history | `history.provenance_not_found` | false | 溯源 id |
| history | `history.unavailable` | true | 存储失败来源 |
| internal | `internal` | false | 未预期错误来源 |

`workspace.locked`、`workspace.config_conflict`、`document.state_unknown` 与 `history.unavailable` 是瞬时错误，retryable 为 true；其余为 false。

protocol base 已定义 `history.*` 错误族；`bus.*` 保持内部，不进入 protocol。server 把 `ErrorReport` 的第一条映射为 `ErrorInfo`，其余条目写入 `details.related`，形状与 `ErrorInfo` 同构；`retryable` 按各自错误码定义。

`ErrorInfo.message` 由 server 生成英文技术信息；client 按错误码组织用户文案。`hint` 由 server 或 client 提供，core 不生成。`Warning` 使用 protocol 的独立结构，不与 `ErrorReport` 混用；历史滞后使用 `history.lagged` 警告，不进入 `ErrorReport`。

## 6 汇报与 external port

server 是错误汇报的汇聚点：它消费 `ErrorReport`，把第一条投影为 `ErrorInfo`，把其余条目放入 `details.related`，写入日志与诊断，并决定是否重试、降级或继续处理。

| 端口 | 错误来源 | 映射 |
| --- | --- | --- |
| plugin JSON-RPC | plugin host 与插件进程 | JSON-RPC error，携带 protocol code 与 details |
| MCP | MCP host 与外部 agent | MCP error，保留 code 与可读 message |
| provider | agent host 与远程 provider | `provider.unavailable`、`timeout` 等 protocol code |
| Git | Git adapter | `history.unavailable`、`internal` 等 code |
| client | server 返回的 `ErrorInfo` | 文案与 CLI 退出码 |

external port 使用 protocol 错误契约，不直接依赖 core 错误枚举。core 的 `ErrorReport` 不进入 wire；server 负责选择 primary、补充 message 与 hint，并按目标协议投影。

## 7 约定

- core 的公开可失败操作返回 `Result<T, ErrorReport>`；单错误也是 `ErrorReport`，条目数量为一。
- `ErrorReport` 至少包含一条条目；空报告不代表成功，成功使用 `Result::Ok`。
- 条目按产生顺序排列，第一条作为 primary；server 与 external port 可以按需使用其余条目。
- `ErrorReport` 只做数据收集，不负责日志、重试、用户文案或传输。
- 库错误使用 `thiserror`；core 不使用 `anyhow`；生产代码不使用 `unwrap` 与 `expect`。
- `source` 链通过 `#[source]` 保留；错误消息使用英文。
- 上下文只包含工作区相对路径、版本与标识；凭据、令牌、绝对外部路径与环境变量不进入错误。
- 错误码保持稳定；新增错误码属于兼容变化，复用或改写已有码属于不兼容变化。
- 错误日志、message、hint 与 CLI 退出码留在 server 与 client。

## 8 与 protocol、server、services、hosts 的分工

| 内容 | 归属 |
| --- | --- |
| `CoreError`、`ErrorReport`、模块错误枚举 | core |
| `ErrorCode`、错误族、retryable、`ErrorInfo`、`Warning` | protocol |
| 错误映射、message、hint、details、日志、诊断 | server |
| 用户文案与 CLI 退出码 | client |
| index、health、plugin、provider、media 错误 | server services 与 hosts |
| external port 错误格式 | plugin host、MCP host、adapter |

protocol 是错误契约的唯一来源；core 只映射与收集。server 把 `ErrorReport` 投影为 `ErrorInfo` 与外部协议错误；client 按错误码呈现结果。

Bus 的注册错误由 server 转为启动失败或插件诊断，不新增 protocol 错误族。core 不引入全局错误总线、错误事件或遥测机制；错误通过 `Result` 返回，由调用方决定是否聚合与汇报。
