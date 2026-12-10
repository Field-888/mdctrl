# 插件宿主

> 文档状态：已确认 · 最后复核：2026-12-10

## 从声明到本机授权

plugin host 由 silkage15 负责，属于 MVP4。可执行包放在用户私有安装区，按插件、版本和内容校验和区分；工作区只引用本地已核验的包。其他机器克隆共享声明后仍须本机安装与批准。[Manifest 与能力](../mdctrl-protocol/domain/plugin.md#3-manifest-与能力) · [配置层](../mdctrl-core/workspace.md#74-配置分区)

1. User 发起 `plugin.install`，管理界面的可用操作取决于协商的 `plugin.management`。宿主在暂存区读取 manifest，按 protocol 的 PluginManifest 校验字段、类型、id 唯一性与保留名、插件版本和协议范围、申请的能力及 contributes。入口解析后必须在已核验包内；参数直接传给进程。未知贡献类型或重复命令拒绝整个注册。
2. 将包的实际来源、版本与共享声明比对，计算内容校验和并比对锁。初次显式安装时形成锁；已有声明或锁不匹配就停止。相同插件名不能替换本机已批准的另一个来源。仅经过核验的包能从暂存区进入安装区。
3. 经 `workspace.config.set` 的写回路径更新共享 `[plugins].declarations` 与 lock；本机批准写入 `.mdctrl/config/local.toml` 的 capabilities。宿主在两层写回期间暂缓该插件装载。将批准与本机已核验的来源、包校验和绑定，重新打开时也要匹配同一包；仅共享声明发生变化不足以沿用旧授权。有效权限取 manifest 申请与本机明确授权的交集，`workspace.undo` 默认关闭。更新来源、包或新增能力时重新核验授权。两层分别检查指纹、校验、原子写回及通知；若第二层失败，不启动或发布命令，保留可诊断的声明，重试只补仍缺的步骤。[配置写回](workspace.md#配置写回与热加载)
4. 启动时重新核验包和授权，管理器可列 Declared 插件；启用或需要装载相应贡献时进入 Starting，创建清理过环境与句柄的子进程。包损坏或协议不兼容可通过 `plugin.doctor` 查看，其他服务照常启动。

## 握手、注册与注销

```mermaid
stateDiagram-v2
  Declared --> Starting: 启用已核验的包
  Starting --> Handshaking: 管道就绪
  Handshaking --> Ready: 校验贡献并完成整组注册
  Handshaking --> Failed: 超时或不兼容
  Ready --> Failed: 进程退出或协议失步
  Ready --> Stopping: 停用、卸载或重载
  Stopping --> Stopped: 完成回收
  Failed --> Starting: 有界退避重启
  Failed --> Disabled: 重启超限
```

宿主建立内部会话，绑定 Plugin、稳定插件身份、包版本和授予能力。握手确认插件协议与 manifest 摘要，实际贡献必须属于声明集合。协调线程登记 `plugin.<plugin_id>.<command>` 命名空间，保存该服务的 Registration 句柄。全部成功后才转 Ready 并公布到 `runtime.catalog`；中途重名则回收整组注册。状态、能力或目录发生变化发送 `plugin.status`，client 重查 catalog、list 或 doctor。[core 注册规则](../mdctrl-core/bus.md#3-service-与注册)

停用、移除、配置撤权、崩溃或重载时先关闭接单入口，撤销该实例 Registration 与授权，失败或取消其在途转发，再回收进程。迟到回复按实例和请求键丢弃。用户 disable 最终为 Disabled，正常关闭为 Stopped。`plugin.remove` 通过配置写入者删除共享声明与锁、清理本地批准；配置冲突时保留诊断与停用状态，重读后重试。共享安装包只有无本机引用时才可清理。

## 每次调用的权限和结果

入站插件调用在分派前查当前实例状态、绑定主体、授予能力和目标原语 policy。握手时通过的授权可以在运行中失效。读取走 `document.view`、search、history 等服务与 workspace 路径检查。`command.invoke` 只允许尝试调用命令，被调命令自己的权限和 owner 检查仍执行。`network.access` 控制宿主提供的网络接口。[外部调用映射](../mdctrl-protocol/external.md#31-入站调用)

- 写命令须有 `workspace.propose`，由宿主转为 `write.propose`，得到归属此稳定插件主体的 Pending。仅 User 审批或拒绝；插件可以撤回自己的 Pending，具有显式 `workspace.undo` 时才可在窗口内撤销自己的 Applied／PartiallyApplied。不能借另一插件或 User 的会话代办。history 保存插件 id、版本、命令和 Write／Undo 的关联。[统一提交路径](write-path.md#提案与审批)
- 出站命令结果按 manifest 校验 Value 和可选 PluginView。递归检查节点深度、节点数、总体字节及各块合法字段，只接受 Heading、Paragraph、List、Table、Code、Rule。检查 span、清理控制字符与终端转义，缺省 token 补 text。链接按 ViewLink 规则重新校验目标及边界。非法结构为 `plugin.invalid_message`，越界为 `path.rejected`，超限为 `protocol.limit_exceeded`。
- 宿主将有效块及 spans 转为标准布局输入，按面板宽度排版，client 在插件面板栅格化。插件不能提交 Cell 或控制终端；插件面板不覆盖文档的版本、布局或编辑缓冲。[插件视图](../mdctrl-protocol/domain/plugin.md#5-插件命令与视图)

## 进程通道与故障隔离

JSON-RPC over stdio 独立于 daemon 信封。宿主双向维护在途请求表，区分两端分配的 ID，独立读取 stdout、排空 stderr，用有界队列写 stdin，避免在 Bus 线程等待进程。首版以 Content-Length 头加 UTF-8 JSON 正文作为进程适配实验，长度按字节计算，先限长再收满正文；与示例插件对测半包、连续帧、非法长度与双方同时请求。首版安装夹具用 TOML 承载 manifest，解析后映射到已定义 PluginManifest。实现期需与独立示例进程校验非 ASCII 参数、版本范围和校验和；分帧和磁盘编码均不扩展 mdctrl 公共协议。实现期如无法可靠解析，不激活插件。

| 故障 | 调用方看到什么 | 宿主如何恢复 |
| --- | --- | --- |
| 请求超时／心跳挂起 | `plugin.timeout`，其余服务可查询 | 撤销在途调用，超时不退出则终止进程树并回收，注销命令后有界退避重启 |
| 崩溃、EOF 或帧失步 | 该实例在途请求结束，返回 `plugin.failed` 或对应消息错误 | 清理表、关注与注册；保留截断脱敏的 stderr 摘要和重启计数供 doctor，超限禁用 |
| 输出洪泛、消息或视图超限 | 限流或对应错误 | 丢弃超量日志/进度，不能恢复帧边界时关闭通道，避免影响其他插件 |
| 越权／版本不兼容 | `permission.denied`／`plugin.unsupported_version` | 越权调用不分派；版本不兼容不反复重启，User 修复包后再 enable |

以当前用户权限执行的插件能直接访问该用户可读写的文件和网络。接口授权只约束通过宿主的请求。安装意味着运行受信代码；子进程隔离的保证是故障可回收。直接修改 Markdown 由 workspace 当作外部变化观察，不能据此声称经过审批或归因为插件提案。

实现期用故障插件验证进程派生子进程后超时的回收、非法视图和大量 stderr 并发、两个插件同名贡献与跨 owner 撤销。Unix 进程组及 Windows 进程树监管分别实测；无法确认旧实例退出时保持禁用，不能与旧实例并行重新注册。操作系统沙箱需独立设计。
