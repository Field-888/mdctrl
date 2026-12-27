# mdctrl-server 技术设计

> 文档状态：已确认 · 最后复核：2026-12-27

server 是工作区的组合根。它持有领域状态，执行文件与数据库操作，调度 render、services 与外部 hosts，并把提交结果投影成 client 可读取的响应与订阅事件。本目录描述长期目标，目前已实现 [MVP1 的范围](../../MVP1/README.md#21-本阶段实现)。共享契约以 foundation 定稿的 architecture、protocol、core 与 render 文档为准。[服务器组成](../../architecture.md#5-服务器组成) · [服务原语与跨域流程](../mdctrl-protocol/domain.md#5-跨域流程)

## 模块与状态所有权

| 主题与负责人 | server 持有什么 | 实现入口 |
| --- | --- | --- |
| 工作区与 Document · ylgd0915 | 锁、配置快照、文档清单、扫描覆盖、当前可读版本、元数据与监听队列。正文的事实来源是工作区文件。 | [发现、观察与整篇解析](workspace.md) |
| History · ylgd0915 | 持久的路径历史树、节点与变化、引用、身份关联、写入意图与溯源 | [观察事务与恢复](history.md) |
| 写入 · ylgd0915 | 工作区内存中的提案、稳定 owner、短期写门与有界撤销缓存；已进入落位流程的写入意图、差异档案与结算证据持久化（与意图同存 `history.db`，由 write 独占读写） | [审批、部分写入与撤销](write-path.md) |
| Index／health · ylgd0915 | 独立可重建的全文与链接图库、单一索引写入者；健康检查按请求读取证据 | [重建与搜索](index.md) · [index.db 表结构](index.md#indexdb-表结构) · [覆盖与报告](health.md) |
| Git · ylgd0915 | 出站采集任务；History 持有整合结果，Agent 的按需差异留在本次运行 | [Git 快照](git.md) |
| View／media · ylgd0915／field | server 缓存 DocModel、DocLayout；media 持有产物缓存、依赖及关注者。client 负责终端栅格化。 | [View 装配](#view-装配与缓存) · [媒体](media.md) |
| Agent／MCP · ylgd0915 | 工作流、上下文与发起会话内的报告；MCP host 将外部只读访问映射为服务调用 | [Agent 与 MCP](agent-mcp.md) |
| Plugin · silkage15 | 本机授予能力、进程、动态注册句柄与故障状态 | [插件宿主](plugin.md) |
| Transport · silkage15 | 握手、会话绑定、请求／幂等／Job 表、事件订阅和有界队列 | [传输与会话](transport.md) |
| 日志 · ylgd0915 | 持锁实例的日志线程、有界投递队列、按大小轮转的日志文件与脱敏规则 | [日志](logging.md) |

client 独占编辑缓冲、未保存的修改、焦点、滚动、选择、窗格、终端 Cell Grid 与请求代次；保存时提交完整新内容及基准。server 持有握手的终端能力快照，按每次请求的视口计算结果。终端变窄或编辑缓冲改变本身都不推进文档历史。[架构状态所有权](../../architecture.md#7-状态所有权)

## 装配与分派

```mermaid
flowchart LR
  T[transport 或入站 host] --> P[会话、能力与 policy]
  P --> B[core Bus]
  B --> S[service handler]
  S --> C[状态或存储提交]
  C --> E[BusEvent]
  E --> Q[按 scope 投递协议 Event]
  S --> R[Reply 投影]
```

组合根依次准备 workspace 与锁、打开持久库并恢复意图、构造 core Bus 和注册表、注册 Workspace／Document／History 和写入处理器；随后注入 render 适配、index、health、git、media 的依赖，再注册 plugin、Agent 与 MCP hosts。内置注册冲突导致启动失败；单插件动态注册失败只影响该插件。后台任务和 transport 最后接入。各模块的 Bus 注册、事件订阅与模块间句柄见[模块划分与内部接口](modules.md)。[core 的服务注册与分派](../mdctrl-core/bus.md#4-分派)

以 User 审批为例，transport 解出 Request，按会话、原语目录、大小与能力检查，写入者再次校验审批角色、目标和提案状态。server 将原语映射为同步 BusCommand，由唯一处理器串行应用选中差异。长 I/O 通过有界任务传回结果，在提交点复核版本；查询以 BusQuery 读不可变快照。Job 则先登记任务并返回 Accepted，不能占用分派线程等外部进程结束。

提交后 handler 发布 BusEvent，总线按注册顺序通知订阅者；需要更新索引、复查健康等后续命令在本轮分派后调度。server 另将事件投影为协议 topic、scope 和载荷，过滤后进入各会话的队列。回复按原 RequestId 和 generation 路由。事件处理器出错记诊断，不回滚已经提交的文件或事务。磁盘与历史分开提交时使用 `document.changed.history_state` 揭示滞后。[写入交接](write-path.md#写门内的提交顺序) · [运行时表](transport.md#运行时表与取消)

### 执行线程与后续任务

| 执行者 | 可并发的工作 | 回到串行边界的时机 |
| --- | --- | --- |
| 接入与 Bus 分派 | 解码、校验、在独立快照上读查询 | 串行注册、注销和调度变更；同步事件订阅者只入队后续工作 |
| workspace、history 与 write | 监听先缓冲路径，解析 worker 只读取固定源码 | 同路径接受观察时丢弃过期结果，历史写入者按序提交；写门覆盖最终复核和结算尝试 |
| index 与 media | 有界构建与生成，读者可继续使用上次已发布的库和描述符 | 索引写入者校验并切换可读版本；媒体按产物键安装，发布前复核引用 |
| 外部 hosts | 插件管道、provider 流、MCP 或本地 IPC 使用各自 I/O 队列 | 任何提案或对工作区的修改都要重新进入授权与提交路径 |

每个 worker 带回启动时的输入版本、资源键或实例标识；服务所有者复核后才接受结果。这样可以分别取消某个会话的等待、释放该会话的临时材料，并让已进入提交阶段的操作继续收尾。

## View 装配与缓存

| 输入变化 | server 的动作 | 可复用的结果 |
| --- | --- | --- |
| 打开、保存或外部变化 | workspace 校验、读原始快照，按文档版本、parser 版本和解析选项查 DocModel。缺失时整篇 parse 和构模，完成时复核最新目标，过期模型与诊断丢弃。 | 同版源码／SourceMap、标题与链接抽取可供索引及多会话共享 |
| parser／解析选项变更 | 更换模型键，连同旧布局失效。标签注册表变化单独重新校验元数据。 | 磁盘未变则指纹不变 |
| 宽度改变 | 按 DocModelKey + width 查或建整篇 DocLayout，包括断行、媒体占位与 SourceIndex。后台结果只用于所带模型与宽度。 | 原 DocModel，其他会话相同宽度的有效布局 |
| 滚动、翻页、高度变化 | 同宽度只对布局切片。传源码定位时 server 用 SourceIndex 选实际起点；位置落在不产生布局行的区域（frontmatter、链接引用定义）时，取该位置之后的第一条布局行；之后没有布局行时取包含最后一条布局行的视口，即 `start_line = max(0, total_lines − height)`；文档没有布局行时返回 `start_line = 0` 与空行列表。 | 布局、解析和媒体产物 |
| 主题变化、媒体完成、索引或健康变化 | 更新主题相关资源或链接、诊断投影；固定媒体区域替换，普通文本不重新折行。 | 同版同宽 DocLayout |

`document.view` 省略 version 取 latest，有 version 时只与该路径已发布版本的指纹比较；路径还有未发布的当前目标时，先在原请求超时内等待它发布或失效，失配返回 `document.version_mismatch` 和完整的已发布版本。[读取请求的规则](workspace.md#从文件字节到同一份观察)render 将选定视口切成 RenderView，server 再装配 protocol View：保留 BlockId、样式 token、修饰、显示宽度与源码范围，空白行投影为空文本行；从 LinkId 解析 ViewLink，从 MediaId 绑定 ResourceId，合并本版视口内诊断。带位置的 health finding 可作行内诊断，无源码位置的文档级诊断仅随起始页返回。成功查看由 server 另调度一次历史观察，保持查询处理器只读。client 收到响应按代次和请求上下文判定是否仍适用，并栅格化；订阅事件提示重取 View。[布局缓存](../mdctrl-render/layout.md#10-缓存与调度) · [视口切片](../mdctrl-render/view.md#3-视口切片) · [中文跳转与旧媒体](media.md#窄终端中文命中与旧媒体任务)

## 启动与关闭

```mermaid
sequenceDiagram
  participant W as 工作区
  participant B as 组合根
  participant T as transport
  B->>W: 发现根、取得锁、补全或迁移、加载有效配置
  B->>W: 打开库，恢复意图并保护证据
  B->>B: 构造并注册 services 和 hosts
  B->>W: 建立监听缓冲（失败则启用校准），启动初扫
  B->>T: 开放通道或发布本地端点
  T-->>T: hello 后会话可服务
  W-->>B: 初扫结束，重放缓冲，索引追赶
```

握手所需的是可服务的根、已完成恢复交接的状态层、注册好的 handlers 与可接收变化的监听／轮询安排。按路径打开不必等待全库索引；文件列表回传扫描完整性，缺索引的查询返回 `index.unavailable`。Git 探测在后台，插件进程、provider 与媒体工具按需启动。启动失败按已构造资源逆序退出，最后释放锁。

关闭有两个不同的等待点。先停止接入与新命令，进入排空，发 `runtime.session_closing`，取消查询、扫描、尚未提交的任务并交接已开始的操作。再等待所有仍能修改工作区、历史、索引或缓存的线程返回、事务结束，回收插件与媒体进程树。对纯只读且已撤销提交权的外部等待可丢弃迟到结果。最后刷新可提交的观察、关闭数据库、注销服务、删除本实例端点、排空并刷新日志，**最后释放工作区锁**。

排空超时要记录仍在何处阻塞，保留其数据库和锁。取消信号或超时本身都不是线程退出的证据；如需强制退出，终止整个持锁进程。重启持锁后先做数据库恢复、加载未决意图并标出关联的同目录临时文件、被替换对象等证据，再清理可证明属于旧实例的无关临时库和媒体半成品。文件名前缀、意图库损坏或不可读均不足以证明可以删除。[写入恢复判定](write-path.md#两个差异块只采纳一个)

## 错误与诊断

| 现场结果 | server 如何投影 | 调用者如何判断 |
| --- | --- | --- |
| 操作失败，core 返回非空 ErrorReport | 第一条为 primary ErrorInfo，后续按原序放 `details.related`，各自按协议码填 retryable。英文技术 message、可选 hint 和脱敏的相对路径进入 `Reply.error`，`ok=false`。 | 按 code 和 retryable 处理，例如路径越界 `path.rejected`，历史读失败 `history.unavailable`。CLI 自行映射文案与退出状态。 |
| 操作可完成但材料滞后 | 返回可用 `Reply.data`，独立的 `Reply.warnings` 放 `history.lagged` 等警告。业务结论（如有健康发现）仍在 data。 | 区分可重查的数据缺口与请求失败；warnings 可随成功或失败返回。 |
| 局部解析、显示、后台或注册故障 | 带源码位置的渲染问题进 ViewDiagnostic；事件处理器故障写入结构化诊断，Bus 注册错误在启动或 plugin.doctor 可见，Bus 的内部错误名不进入 wire。 | 可以继续读可用部分；外部 MCP／插件由 host 转成其协议错误并保留 mdctrl code。 |

日志在本地 `.mdctrl/logs/`，不带密钥、提示词、正文、完整环境或外部绝对路径；文件、轮转与脱敏规则见 [日志](logging.md)。[core 错误汇报](../mdctrl-core/error.md#6-汇报与-external-port) · [Reply 与 Warning](../mdctrl-protocol/base.md#7-结果错误与警告)

## 运行时限制与默认值

protocol 定义限制的类别与语义，server 在 `Welcome.limits` 与 `runtime.status` 中公布生效值，client 按公布值裁剪请求。下表是本版本的取值；embedded 与 daemon 使用同一组值。由 core 配置键控制的项（provider 超时、媒体渲染并发与缓存、上下文预算等）以 core 的默认值为准，不在此重复。[限制类别](../mdctrl-protocol/base.md#5-时间范围与大小) · [流控](../mdctrl-protocol/runtime.md#8-流控与重新同步)

### 会话与消息

| 项 | 值 | 超出时 |
| --- | --- | --- |
| `MAX_MESSAGE_BYTES` / `max_message_bytes` | 4 MiB | 请求返回 `protocol.limit_exceeded`。View 序列化后超出同样返回该错误，client 减小视口高度重试。 |
| `max_view_lines` | 500 布局行 | `viewport.height` 超出返回 `protocol.limit_exceeded` |
| `max_inflight_requests` | 每会话 64 | `runtime.overloaded` |
| `max_event_queue` | 每会话 1024 条 | 按类别合并；仍溢出则清空积压并发送 `runtime.resync_required` |
| `MAX_RESULTS` / `max_results` | 单次请求 1000 条 | 请求的 `limit` 大于该值时整条请求返回 `protocol.limit_exceeded`，不截断后执行。各原语的分页结果见下文。 |
| `MAX_PATH_BYTES` | 4096 字节 | `path.rejected` |
| `MAX_QUERY_CHARS` | 256 个 Unicode 标量 | `protocol.limit_exceeded` |
| `MAX_METADATA_BYTES` | 64 KiB | frontmatter 按非法处理：元数据为空、生命周期 `Unknown`，附诊断，正文照常解析与显示 |
| `MAX_RESOURCE_BYTES` | 16 MiB | 生成的媒体资源超出时该资源为 `Failed`，View 使用 fallback。输入图片另受 core `[media].image.*` 限制。 |
| 握手超时 | 连接建立后 10 s | `runtime.handshake_timeout`，关闭连接 |
| 默认 `timeout_ms` | 30 s；请求可指定，上限 300 s | `runtime.timeout`。Job 只计到返回 Accepted。 |
| 幂等记录 | 每会话 256 条，按完成时间淘汰最旧记录 | 被淘汰的键按新请求执行 |
| 进度事件 | 每个 Job 每秒最多 4 条，只保留最新进度 | 合并 |

`max_results` 约束的是单次请求可以要多少条，与“结果被截断”是两回事：

- 参数越界：`limit` 大于 1000，例如 `search.query` 传 `limit = 1001`，返回 `protocol.limit_exceeded`。依据是 search 域“分页参数超出时返回该错误”的规定，以及该错误码跨域通用的约定，其他请求中带 `PageRequest` 的原语（`document.list`、`history.changes`、`write.list`、`health.check`）以及 `history.tree` 的 `limit` 同样处理。[search 限制](../mdctrl-protocol/domain/search.md#5-排序分页与限制) · [跨域错误](../mdctrl-protocol/domain.md#8-错误与限制)
- 合法分页：`limit` 在上限内时按 `offset`、`limit` 返回当前页。还有更多结果时 `PageInfo.truncated = true`，计数便宜时给出 `total`。例如 `search.query` 传 `offset = 0, limit = 50` 而实际有 75 个命中，返回前 50 条、`truncated = true`、`total = 75`；client 用 `offset = 50` 取下一页，得到 25 条、`truncated = false`。
- 各原语的截断表达以各域为准：多数原语用 `PageInfo`；`health.check` 另在 `summary.truncated` 中标记，`summary` 计数保持完整；`history.tree` 用回复自身的 `truncated` 与 `cursor`，不使用 `PageInfo`。

### 任务与资源

| 项 | 值 | 说明 |
| --- | --- | --- |
| 终态 Job 记录 | 每会话保留最近 64 个 | 淘汰后 `runtime.job.status` 返回未知 Job |
| Agent 运行 | 每会话同时 1 个 | 第二个返回 `agent.busy` |
| Agent 终态报告 | 每会话最近 16 份，合计不超过 8 MiB | 淘汰后 `agent.run_not_found` |
| `media.read` 默认块 | 1 MiB 原始字节 | IPC 的 base64 开销后仍低于消息上限；client 指定 `max_bytes` 时取两者较小值 |
| 索引任务 | 同时 1 个 | 第二个返回 `index.busy` |

### 写入

| 项 | 值 | 说明 |
| --- | --- | --- |
| 提案有效期 `expires_at` | 创建后 24 h | 到期转 `Expired`；TUI 保存的自审批在创建后立即审批，不受影响 |
| 撤销窗口 `undo_deadline` | 写入成功后 10 min | 不延长，到期返回 `write.undo_expired` |
| `undo_cache_bytes` | 64 MiB | protocol 规定由 `[write]` 配置提供，本值为默认值。单条超过该值不进入缓存。 |

以上数值调整时同步修改本节；增减限制类别属于协议变更。

## 阶段与集成验证

MVP1 对接工作区、基础历史、布局、索引与 embedded 阅读；MVP2 加健康、Git、有限媒体、Agent 分析审阅与只读 MCP；MVP3 接入编辑审批、撤销与 Agent 写作；MVP4 加插件；MVP5 验证性能和恢复。daemon 是可选部署形态，其实现排期由阶段计划决定。核心分派和渲染同步，网络、流式与 Agent/MCP I/O 在边界内调度。此设计不固定新增 Rust 公共入口、异步运行时或第三方依赖。[阶段计划](../../devPlan.md#4-五个-mvp)

联调时在最终复核、索引切换和历史提交处暂停写入者，触发关闭并让第二进程争锁。阻塞期间第二进程不能取得锁；释放阻塞后观察提交、进程回收与解锁次序。另在提交处终止持锁进程并连续重启，检查已决结果去重、未决证据保留及读者获得的版本。
