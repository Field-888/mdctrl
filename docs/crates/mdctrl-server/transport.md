# 传输与会话

> 文档状态：已确认 · 最后复核：2026-12-11

## 连接、握手与接入

负责人为 silkage15。embedded 默认在进程内用 typed channel 交换 Request、Response、Event；可选 daemon 的 `mdctrl serve` 在本地 IPC 上传输长度前缀的 JSON。两者共用接入后的校验、分派、逻辑大小限制和错误投影。View 在响应中返回，大资源按 ResourceId 分块。MCP 与 plugin 使用自己的入站端口，Git、provider 与渲染器为出站端口。remote 属远期，认证、加密与多用户授权需另行设计。[部署形态](../../architecture.md#14-部署形态) · [运行时消息](../mdctrl-protocol/runtime.md#2-消息与元数据)

1. daemon 取得工作区锁，建立仅当前用户可访问的端点；Unix 使用当前用户私有端点目录内的 socket，目录选择与文件命名见 [端点位置与命名](workspace.md#端点位置与命名)。Windows 使用限定用户 ACL 的命名管道。就绪后将发现信息写 `server.json`，连接方核对 Welcome 中的 WorkspaceId。残留端点仅在持锁且核实归属后清理，旧 `server.json` 中的地址不作为归属证明，判断条件见 [旧端点的回收](workspace.md#旧端点的回收)。embedded 占锁且无端点时返回 `workspace.locked`。[工作区启动](workspace.md#根发现锁与初始化) · [server.json 字段与读写时机](workspace.md#serverjson)
2. 一条连接创建一个 Handshaking 会话。分帧先限长再分配、解码，处理半包与多帧连读，断帧或失步关闭。握手前其他请求返回 `runtime.handshake_required`，握手超时为 `runtime.handshake_timeout`。`runtime.hello` 只在 Ready 或 LocalOnly 建立正常会话，根补全与迁移由启动流程完成。
3. 比较 major，相同取较低 minor；daemon 同时校验 wire schema。检查 required primitives、required server capabilities，缺项按协议返回错误并关闭。optional 缺项由 client 降级。server 将商定的原语、两侧能力、TerminalProfile、工作区与可信接入主体绑定到新 SessionId，返回 Welcome 与 RuntimeLimits，进入 Active。重复 hello 返回 `protocol.invalid_message`。能力协商之后，每次调用仍需通过主体策略。[握手与会话](../mdctrl-protocol/runtime.md#3-握手与会话)

## 运行时表与取消

| 内存状态与所有者 | 何时建立、如何使用 | 何时释放 |
| --- | --- | --- |
| 会话管理器的连接表 | 通道建立时开始握手，成功后绑定主体、版本、能力、上限 | 关闭时撤销端口授权，清理该会话的临时资源 |
| 请求表 | 以 (SessionId, RequestId) 登记在途请求、截止时间与取消信号。相同会话在途 ID 冲突为 `runtime.request_id_conflict`，原请求继续；达到并发上限为 `runtime.overloaded` | Unary 最终响应、错误或取消后释放；Job 发回 Accepted 即释放请求槽。之后可以复用 RequestId |
| 幂等表 | 以 (session, primitive, idempotency_key) 关联执行与结果。重复进行中返回 `runtime.request_in_progress`，结束后返回缓存结果 | 会话关闭或终态记录按容量淘汰；重连不继承 |
| Job 表 | 归发起会话，先登记 JobId 再返回 Accepted。队列执行 Queued → Running，保存进度、最终状态与原语结果，按 job scope 通知 | 在会话内可用 `runtime.job.status`；关闭时取消运行任务，释放会话结果 |
| 订阅表与投递队列 | `runtime.subscribe` 验证 scope 和 topic，建立 SubscriptionId；每个会话有界队列独立写出 | unsubscribe 删除该订阅，未知 ID 为 `runtime.subscription_not_found`；断开清空全表 |

接收请求开始计算 `timeout_ms`，到 Reply 为止。`runtime.cancel` 只作用于本会话的在途 RequestId，受理的 CancelResult 与原请求的最终响应各有其 ID；若确实停止，原请求返回 `runtime.cancelled`，未知或已结束为 `runtime.request_not_found`。Accepted 之后应按 JobId 调 `runtime.job.cancel`；进入 Cancelling 的任务在安全点停止，最终是 Cancelled、Succeeded 或 Failed，以实际完成结果为准。[请求生命周期](../mdctrl-protocol/runtime.md#5-请求生命周期与请求-id-命名空间) · [Job](../mdctrl-protocol/runtime.md#7-job)

取消、超时或会话消失恰逢写入时，调度者只设置取消信号。尚未进入最终复核的 write 可停止、结算明确未执行的意图；进入提交段后由原写入者持门完成落位、核对及历史结算，不能把失去响应当作写失败。`runtime.timeout` 只说明等待超时，client 查提案或索引状态再决定是否重试。在途查询可丢弃结果；已开始的提交交独立写入者收尾。[写入提交段](write-path.md#写门内的提交顺序)

## 两个会话与四种标识

A 与 B 同读一篇文档，各自都可使用 RequestId 7。A 的 7 请求 80 列视口，随后用 8 请求 24 列并更新 generation；B 的 7 查询搜索。路由只按各自会话与 RequestId，A 取消 7 不影响 B；8 先返回时，client 按代次和视口保留新结果，server 原样回传 generation。

| 值 | 在这个例子中要判断的事 |
| --- | --- |
| RequestId | 哪个并发调用收到这份响应？能否在请求表中找到它并取消？ |
| generation | A 是否还需要此前宽度的结果？由 client 判定，顺序与 B 无关。 |
| DocumentVersion | A 的 exact 请求只与该路径已发布版本的指纹比较，相同则用该版本生成 View；路径还有未发布的当前目标时先等待它发布或失效再比较；否则返回 `document.version_mismatch` 及完整的已发布版本，由 A 重取 latest。revision 为本进程排序，省略 version 即 latest。[读取请求的规则](workspace.md#从文件字节到同一份观察) |
| IndexVersion | B 的搜索（或反链、健康）读到了哪次已提交的索引？新保存可已改变 DocumentVersion，B 仍读旧索引。 |

宽度和源位置影响 server 选择的实际视口，响应中的 `viewport.start_line` 可能经过调整。[中文命中跳转过程](media.md#窄终端中文命中与旧媒体任务)

## 一个慢会话如何恢复

投递者先按订阅与权限过滤，同 scope 保序，跨 scope 以及响应与事件之间没有总序。合并同 scope 可替代的状态通知，进度只留最新，生命周期事件尽力投递；不能让写入者阻塞在慢端口的发送上。[流控与重同步](../mdctrl-protocol/runtime.md#8-流控与重新同步)

假设 A 在运行 Analyze，订阅当前文档、索引相关 workspace 事件以及自己的 Job；B 正常读取。A 的队列满后，server 汇总受影响 scopes，清空 A 的积压，优先发送 `runtime.resync_required`。B 的队列、索引写入与 Agent 运行继续。A 保留订阅，按 scope 重取文档与 View、`index.status` 和相关查询；按已取得的 JobId 查 `runtime.job.status`，从 AgentRun 或进度取得 RunId 后按归属调用 `agent.get`。不需要重放文本片段或确认领取。同步期间有新变化则用版本和新通知再刷新。控制通知本身无法发出时关闭 A。

## 断开、重连与排空

```mermaid
stateDiagram-v2
  [*] --> Handshaking
  Handshaking --> Active: Welcome
  Handshaking --> Closed: 握手失败
  Active --> Draining: 停止接入
  Active --> Closed: 通道断开
  Draining --> Closed: 在途请求已交接或结束
```

断开移除订阅、请求和幂等记录，取消运行中的会话 Job，移除搜索临时材料与媒体关注计数。无其他关注者时取消未启动媒体任务，已生成缓存可复用。报告按会话释放，待审批提案归工作区 write 服务与稳定 owner。运行时身份、授权、请求表、Job 和订阅都不持久化，`.mdctrl/sessions/` 的规则见 [sessions/](workspace.md#sessions)。重连获得新会话，重新鉴权和订阅，再读当前快照。

daemon 在最后一个 client 断开后仍可服务。embedded client 退出进入整机关闭；daemon 收到关闭请求也先停止接入，进入 Draining，发 `runtime.session_closing`。排空超时保留锁、端点资料、数据库与阻塞任务诊断。由人或服务管理器终止整个持锁进程后才依操作系统释放锁，重启先检查意图；具体信号和命令选项由入口实现。[关闭与证据恢复](README.md#启动与关闭)

实现期对 typed 与 IPC 跑同一组契约：重复请求 ID、幂等重试、乱序响应、超时越过提交点、溢出后领取报告和断线重连。分别验证 Unix 长路径回退、Windows 管道权限、半包粘包、消息上限、进程崩溃与挂起的写入者。无法确认端点权限或可靠分帧时不开放该 IPC，embedded 保留相同协议语义。
