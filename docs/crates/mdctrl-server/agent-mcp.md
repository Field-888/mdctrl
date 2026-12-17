# 内置 Agent、provider 与 MCP

> 文档状态：已确认 · 最后复核：2026-12-10

## 三个入口的方向

```mermaid
flowchart LR
  C[User 会话] -->|agent.run| H[Agent host]
  H -->|带版本的查询| S[工作区 services]
  H -->|请求与流式回复| P[出站 provider]
  H -->|Write 工作流| W[write.propose]
  E[外部 Agent] -->|stdio| M[入站 MCP host]
  M -->|Mcp 主体的只读原语| S
```

MVP2 的 Analyze、Review 和只读 MCP 交付报告与上下文访问；MVP3 的 Write 创建提案。Analyze/Review 要求至少一个目标及 `workspace.read`，Write 要求 `workspace.propose`。`agent.run` 由 User 启动，模型提出的操作受内部 Agent 策略约束；provider 调用由 server 发出，不建立可调用 Bus 的外部主体。[Agent 原语](../mdctrl-protocol/domain/agent.md#2-服务原语) · [外部端口](../mdctrl-protocol/external.md#2-端口模型)

## 从请求到工具循环

1. 校验工作流、路径、主体权限及会话并发槽。未配置 provider 时 `provider.unavailable`，无隐式远端；并发满为 `agent.busy`。运行时创建归属发起会话的 Job，host 分配绑定该 Job 的 RunId，登记 owner、目标和阶段，返回 `Accepted { job_id }`。运行状态和进度同时可用 Job 与 Agent 查询观察。
2. 从本机配置读 provider 端点、模型、超时及凭据引用，密钥仅在出站调用时解析。首次远程运行前由 client 向用户展示实际端点和将发送的材料范围，得到同意才启用本工作区本机 `remote_egress.confirmed`。端点改变时旧确认失效；未确认不发送内容。运行取一次配置快照，避免中途将后续工具结果送往不同端点。
3. 从 provider 窗口扣除工作流、工具说明和回复预留，再与共享 `context.max_bytes` 共同限制上下文。依次纳入用户指定材料、当前文档、健康结果、反链摘录、历史与 Git 资料。按文档及源码区间裁剪，先舍弃低优先级条目；记录实际使用的路径、版本、范围及截断说明。读取 `index_version`、覆盖缺口或历史滞后时保留其限制。Git 差异仅在本次运行内按需取得。[上下文与工具](../mdctrl-protocol/domain/agent.md#4-上下文与工具) · [Git 采集](git.md#探测和采集)
4. 模型输入将文档、插件结果和搜索片段作为数据分隔。工具请求先对照本工作流白名单、校验参数与路径，再调用对应服务；工具输出限长并带来源返回下一轮。每轮检查取消信号、`workflow.max_tool_rounds`、总运行时间和剩余窗口。不向模型提供任意文件或 shell 入口。重复非法调用或超限时结束并记录已完成的部分。
5. Analyze/Review 形成纯文本报告与引用。Write 以实际使用的文档指纹和完整新内容发起提案，记录 RunId、实际返回的 provider/model、上下文路径版本与 ProposalId。模型声明“已批准”无法触发落盘；冲突后若需重做，由用户基于新内容启动新运行。提示词、完整输出与凭据不写入历史或日志。

## Job、run 与结果保留

请求表在 Accepted 后释放；Job 管控制与进度，RunId 定位工作流、引用、报告和已创建的提案，两者一一对应。`agent.progress` 带两个标识，协商 `agent.stream` 时才带 delta。先写入终态及报告再发最终 Job 事件；丢失某个流式片段不妨碍读取完整报告。[运行模型](../mdctrl-protocol/domain/agent.md#3-运行模型)

| 情形 | host 的动作与可观察结果 |
| --- | --- |
| 同会话慢读／队列溢出 | 从已知 JobId 查 `runtime.job.status` 取得 AgentRun；有 `workspace.read` 的发起会话也可按 RunId 重复 `agent.get`。结果留在会话内，容量不足可淘汰终态，淘汰后为 `agent.run_not_found`。无领取确认步骤。 |
| 用户取消 | Accepted 前取消在途请求，之后用 `runtime.job.cancel`。host 停止下一轮、取消出站请求，不再提交新提案；已产生的 Pending 保持可审批。保存 partial report 并置 `incomplete`，完成与取消竞态取 Job 的实际终态。 |
| provider 失败 | 未授权、限流、窗口超限或格式错误分别映射对应 `provider.*`。`provider.auth_failed` 不重试；`provider.rate_limited` 在总时限内有界退避，`provider.context_overflow` 可再裁剪一次。`provider.invalid_response` 保留脱敏诊断，`provider.unavailable` 提示检查本机连接与配置。已输出片段可作为不完整结果。请求阶段失败进入 Reply.error，Accepted 后的失败写 AgentRun.error 与 Job 终态。 |
| 断开／重启 | 取消仍在运行的会话 Job，释放报告与上下文。重连用新会话；`.mdctrl/sessions/` 不存报告，其他会话也无权按 RunId 领取。已确认写入和工作区提案按 write 生命周期处理。 |

系统凭据存储或受保护的本地配置不可用时报告配置问题。外部工具、媒体和插件子进程不继承凭据。OpenAI 兼容接口与 Ollama 各自将厂商请求、流式片段、工具参数和错误转换为同一内部运行记录；计量数据只用于展示。流式 provider 与本地模型适配用模拟服务验证断流、取消、非法工具参数和超时，避免重复提交提案；无流式能力时只发阶段进度。

## MCP 的文档资源

MCP host 从 stdio 接入外部 Agent，建立绑定 Mcp 的只读会话。入口进程通过已有 daemon 或同一 embedded 接入；其他 embedded 持锁时报告占用。CLI 子命令及参数属于入口，server 不据此扩展协议。MCP tools、resources、prompts 由端口处理，不获得 Agent host 的本地凭据。[MCP 端口映射](../mdctrl-protocol/external.md#4-mcp-端口)

- 资源目录只发行指向本工作区文档的 URI。host 解析自身发行的资源标识，解码并验证工作区与 DocumentPath，遇到非法编码、越界路径或内部目录直接拒绝。载荷不接受客户端指定的宿主绝对路径。
- 读取资源时确定有界阅读视口（未指定时从布局行 0 起取默认页），调用 `document.view`，返回包含行、媒体描述、诊断、文档版本与**实际 viewport** 的完整视口 View。后续区间可用相同路径与新起点读取。原始 Markdown 字节不属于此资源的返回契约。
- 列表、元数据、大纲、全文与路径搜索、健康和出入链映射各自服务原语；默认入口不暴露 Git diff 和完整历史。资源与工具共用路径检查、分页和大小限制。MCP 错误响应保留 mdctrl code 和可展示原因；stdio 断开只回收此接入会话。

## 提案权限与联调

| 主体 | 创建 | 审批／拒绝 | 撤回或撤销 |
| --- | --- | --- | --- |
| User | 在写入权限下创建；TUI 保存自审批 | User 决策 | 仅自己的 Pending 可撤回，自己的已执行提案可在窗口内撤销 |
| 内置 Agent、Plugin | 获 `workspace.propose` 后，以各自稳定主体创建 | 交给 User | 只撤回自己的 Pending；撤销自己的已执行提案还须显式 `workspace.undo` |
| 入站 Mcp | 当前只读 | 无 | 无 |

运行 owner 控制谁能读报告，提案 owner 控制谁能撤回／撤销。两者在服务端分别校验；User 审批 Agent 提案不会接手其归属。[写入与撤销](write-path.md#撤销与审计)

联调用例包括首次外发被拒与端点变更、超长目标和大量反链、文档含伪造工具指令、工具循环达到上限、慢会话重复查询最终结果、非 owner 查询被拒、取消与创建提案交错。用 MCP 客户端读取窄视口、搜索、反链和部分健康报告，确认与同范围 User 的只读查询共享布局和数据来源，内部目录及符号链接别名始终被拒绝。
