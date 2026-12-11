# 提案、写入与撤销

> 文档状态：已确认 · 最后复核：2026-12-10

## 提案与审批

编辑缓冲、选区和未保存的输入归 client。TUI 保存将同一次用户意图映射为 `write.propose` 和 User 的 `write.approve`。Agent、Plugin 具有 `workspace.propose` 时可提交，由 User 决定采纳；MCP 当前只读。外部编辑器的保存由 workspace 观察。写入者从会话绑定取得 principal 及稳定 owner，另记实际审批会话。[归属与权限](../mdctrl-protocol/domain/write.md#34-归属与权限)

1. 收到目标路径、完整新内容及可选 `base_fingerprint`，先校验权限、路径、大小，再读取基准原始字节。目标存在生成 Update，省略基准则固定刚读到的指纹；目标缺失生成 Create，基准为空。请求给定的指纹与事实不符返回 `write.stale_base`，不创建提案。
2. 以同一基准和新内容按行生成互不重叠的 DiffHunk，为每块分配提案内稳定的 HunkId。保存原始行边界与替换字节，展示 Context/Add/Remove 和源码范围；终端控制字符只作文本展示。client 保留原有 BOM 与换行意图，server 计算指纹与应用差异时不做全篇换行归一化，未选块保持基准字节。实现时用重复行、末行无换行、CRLF、BOM 与中文长行检验分块及重组。
3. 工作区的 write 服务持有提案和 owner，建立 Pending 后发 `proposal.changed`。待审批内容只存进程内，单个会话断开后仍可查询、由 owner 撤回或等到 `expires_at`；server 重启释放未进入写门的草稿数据。跨文件编辑使用独立提案逐个决策；Create、Update 是当前两类操作。
4. 串行检查状态与到期时间。User 可拒绝，owner 可撤回 Pending；这些决策和过期分别转为 Rejected、Withdrawn、Expired，只发提案事件。已过期操作返回 `write.proposal_expired`，已结束的重复审批返回 `write.invalid_state`。两个会话同时审批时只有第一个有效决定进入 apply。
5. 审批省略 hunks 应用全部。显式列表必须非空且每个 ID 属于此提案，非法返回 `write.invalid_hunk`，保留 Pending。协商缺少 `write.diff_hunks` 的 client 只提交整案决定。以基准为底按原始位置重组所选块，计算**实际待写字节**的预期指纹。部分采纳即终结整案，剩余块需要新提案。

## 写门内的提交顺序

`Approved` 和 `Applying` 只是服务内的执行阶段。客户端从 `write.get` 读取协议状态，收到 `proposal.changed` 后重新查询。下图的撤销箭头表示撤销已成功；撤销失败保留原状态。

```mermaid
stateDiagram-v2
  [*] --> Pending
  Pending --> Applied: 全部选中且已写入
  Pending --> PartiallyApplied: 部分选中且已写入
  Pending --> Conflicted: 应用前查到冲突
  Pending --> Failed: 明确未写入
  Pending --> NeedsReview: 落位或覆盖证据需核对
  Pending --> Rejected: User 拒绝
  Pending --> Withdrawn: owner 撤回
  Pending --> Expired: 到期
  Applied --> Undone: owner 成功撤销
  PartiallyApplied --> Undone: owner 成功撤销
```

```mermaid
sequenceDiagram
  participant U as User
  participant W as write 单写入者
  participant H as 持久意图与历史
  participant F as workspace 文件操作
  U->>W: approve(P, hunks)
  W->>W: 校验、预检查、取得路径 WriteGate
  W->>H: 持久登记本次操作与预期指纹
  H-->>W: 意图事务已提交
  W->>F: 同一父目录准备临时文件
  W->>F: 最终复核并落位
  F-->>W: 系统调用结果、读回与可得证据
  W->>H: 结算意图、观察、change 与溯源
  W-->>U: 提案结果；订阅者按事件重读
```

短期 `WriteGate` 只约束 server 自己的写入。预检查固定经 workspace 校验的真实目标、父目录身份与基准；取得写门后重新确认，直到提交后核对和本次历史结算尝试结束才释放。用户思考期间不占门。审批通过到落位期间的执行状态只在内部使用。

| 步骤 | 写入者的动作与失败边界 |
| --- | --- |
| 登记意图 | 先持久提交操作 ID、ProposalId、owner、审批者、选中块、目标、基准、预期、临时文件位置与溯源上下文。登记失败时没有临时文件，目标未动。意图不含撤销所需的旧正文。 |
| 准备 | 在选定目标的同一目录独占建立临时文件，写入全部预期字节并刷新，按平台保留原权限。写失败回收已确认归属的临时文件，结束为 Failed，意图放弃。 |
| 最终复核 | 重查父目录身份、工作区边界和目标当前内容。不能跟随已经改指向的用户链接去另一个目标。已知目录身份变动则停止。Update 指纹不符为 ContentChanged，缺失为 TargetDeleted；存在但不可读为 ContentChanged，无 current_version。Create 遇已存在为 TargetExists，无 current_version。冲突结束为 Conflicted。 |
| 落位 | Update 原子替换，Create 必须完整准备后以“不覆盖已有目标”落位。刚出现同名文件为冲突。明确未落位的系统错误为 Failed；返回结果不确定则保留证据。文件刷新、改名及所需目录同步成功情况分别记录，断电持久性依平台。 |
| 核对与发布 | 从选定目标重读并核对指纹，结合系统调用与可用的被替换文件证据分类。确认写入则把读回的字节作为该路径的交互优先目标解析，取得本版元数据后产生 ServerWrite 观察、最终提案状态和 Write 溯源（[观察的三个时点](workspace.md#从文件字节到同一份观察)）；Document 发布新快照，history 事务和拒写处理见下节。按状态发 `proposal.changed`，阅读者和索引消费 `document.changed`。 |

从最终复核开始，取消、断连与排空由写入者收尾。普通原子替换保证读者看到完整文件，复核与替换仍是两个动作。外部保存者没有取得 WriteGate 的义务，mtime 或读回预期内容均不能证明窗口内没有第三方写入。失败后不自动合并，重试审批前先读取提案状态。

## 两个差异块只采纳一个

设基准 A 含两行待改内容。提案 P 的完整目标同时修改标题和末段；User 只选标题块 h1。写门使用的预期 B 只有标题改变。下表中 X 是外部保存，所有提案状态变更均产生 `proposal.changed`。跨 scope 事件以各自发布结果为准。

| 实际发生的时序 | 磁盘与提案 | 意图、事件与恢复 |
| --- | --- | --- |
| X 在最终复核前发生 | 读到 X ≠ A，保留 X。P 为 Conflicted/ContentChanged，可读时附当前版本。 | 意图若已建立则结算放弃，只清理本次临时物。X 按外部观察发文档变化。没有 P 写成 B 的 change。 |
| 复核 A 后、替换前出现 X | 普通替换可能覆盖 X，读回 B。运行中的成功返回与读回足以确认 B 落位，P 为 PartiallyApplied，但不能由此声称未覆盖 X。 | 意图记实际选中 h1 与 B。只有平台能可靠保留被替换对象且发现其为 X 时，将该异常转 NeedsReview，保存 X 的位置与指纹，不自动覆盖回去。无法观测的 X 不能伪造为一条历史。 |
| B 已确认落位，随后外部写 X | 先记 P 的 PartiallyApplied、`applied_hunks=[h1]`、`new_fingerprint=B`。当前磁盘为 X，P 的结果仍指 B。 | 意图结算为已写入。分别记录 B 的 ServerWrite 和 X 的外部观察，发对应文档变化；监听再次读到 X 时去重。此时不能基于 B 撤销 X。 |
| 替换并确认 B，结算历史事务失败 | 磁盘与 Document 为 B，运行中 P 为 PartiallyApplied，索引可继续。历史查询仍读最后提交的 A，并给 `history.lagged`。 | 已提交的准备意图仍在。`document.changed` 带 Lagged；恢复时按操作键补齐 h1 的 change、溯源与意图终态，只发 `history.changed`，不再写文件或重发 B。 |
| 进程在落位附近中断／调用返回不确定错误 | 单看磁盘为 X，无法区分未写入与 B 已写入再被改。P 的可恢复操作标 NeedsReview。 | 保留基准、预期、临时物和可用平台证据，报告待核对。对磁盘作独立 Reconcile 观察，不归因给 P。下次启动仍保留证据。 |

恢复进程先读意图与已结算记录。可信的完成记录或能证明操作结果的文件身份、临时物与指纹相符时，按实际子集完成一次结算；明确停在替换前且目标仍为基准时放弃。崩溃后单凭“等于 B”无法排除别人写了同样字节，单凭“等于 A”无法排除写后还原。证据不足走 NeedsReview，不能在启动时重新执行替换。

为让这个判定在第二次崩溃后仍成立，登记意图分配不可复用的操作标识。临时文件只在独占创建后记下实际文件身份、父目录身份与刷新结果；最终复核前持久标记“可能落位”。该标记写失败就停在准备阶段。恢复时若记录仍在准备且未发出落位调用，可以证明本次未写；若处于可能落位阶段，须同时核对证据和当前目标。例如，平台验证能够跨改名辨认文件身份，当前目标正是已登记临时对象且内容等于 B，才可据此结算部分写入。无法获得这种证据时维持待核对。终态和已消费操作标识在同一事务提交，证据清理排在其后。运行中已确认的 B 若尚未持久化且现场又变，重启后可能只能给出这个较弱结论。[历史补记与去重](history.md#历史滞后与重启)

## 断开与重启后的查询

连接断开时，write 仍持有 Pending 和短期撤销条目。server 重启后，尚未进入持久意图的 Pending 消失。对已进入落位流程的提案，仍需要回答 `write.get/list`，尤其要能区分“提案不存在”和“撤销缓存丢失”。因此 write 在创建持久意图前，先持久保存一份该提案的只读差异档案，包含原 HunkId、行差异、稳定 owner 和审批选择，以 ProposalId 引用。档案与写入意图同存 `.mdctrl/history/history.db`，使用 write 独占读写的表，不新增 `.mdctrl` 文件；它属于 write 路径，不是 History 的树、change 或溯源记录，history 查询不返回差异。意图登记失败时目标未动，没有意图引用的准备档案可在确认归属后回收。

启动时按意图与结算记录重建已执行或待核对提案的摘要，详情由差异档案投影；历史库暂不可读时不清理任何档案与证据，恢复可读后再重建摘要。`write.list` 按更新时间、ProposalId 双降序分页，摘要不带正文。撤销所需的完整旧内容从不写入档案，重启后原提案可查，`undo_available=false`。不同会话读取同一提案也要分别计算该值。

## 撤销与审计

Update 成功时 write 将**写前完整字节**及实际应用的指纹存入进程内 UndoEntry，按提案索引；Create 只记录实际创建指纹等撤销元数据。上限按总字节数计算，FIFO 淘汰，单项过大直接跳过。期限自写成起算，不延长；提案有效期、撤销窗口与缓存上限的取值见[运行时限制与默认值](README.md#写入)。关闭即丢失，日志、事件、历史与响应均不携带旧正文。`write.get/list` 按调用者的归属、能力、状态、期限和缓存计算 `undo_available`。[撤销规则](../mdctrl-protocol/domain/write.md#5-撤销)

1. `write.undo` 先校验稳定 owner、策略主体的显式 `workspace.undo` 和 Applied／PartiallyApplied 状态。User 不能代插件撤销。到期返回 `write.undo_expired`，被淘汰或重启丢失返回 `write.undo_unavailable`。
2. 走同一短门、持久意图、最终复核和结果核对流程。当前指纹必须等于实际 `new_fingerprint`，缺失或变化返回 `write.undo_conflict`。Update 恢复完整旧字节；Create 仅在保护条件成立时删除。局部采纳的撤销也恢复整个写前版本。
3. 成功后原提案转 Undone，记时间；更新生成新文档版本，删除则无 `undone_version`。清掉缓存，不能 redo。确定删除／恢复失败返回 `write.undo_failed`，保留原提案状态和缓存，窗口内可重试；结果不确定先核对未决意图，禁止盲目重放。
4. 在新的溯源记录写 `operation=Undo`、实际执行者和 `undo_of=P`，不复制原审批者；原 Write 保留原 ProposalId、审批链、出处与上下文路径/版本。恢复／删除对应 Modified／Deleted。溯源存 history，正文内不插审计标记。

## 平台与故障验证

分别在 Linux、WSL 挂载盘、Windows 注入同名创建、文件占用、符号链接改指、父目录替换，以及临时写入、改名、目录同步、历史提交各阶段故障。逐次检查磁盘字节、返回状态和第二次重启后的证据。不能可靠固定目录边界或无覆盖创建的目标禁用相应写法；普通替换仅提供上述竞争窗口内的保证。保留被替换文件、交换文件和进程崩溃后的身份判定需要实测。差异算法与系统调用的依赖选择留在实现期，验收看重组结果、权限与失败边界。
