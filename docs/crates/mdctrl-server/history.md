# 文档历史

> 文档状态：已确认 · 最后复核：2026-12-11

## 每个路径的持久记录

正文在工作区。`.mdctrl/history/history.db` 保存观察事实：同一 `DocumentPath` 的首次发现、最近观察、最近改变、最后可读版本，以及这条路径的历史树。文件时间只作参考，离线修改在下次对账时才被观察到，不能倒推出实际保存时刻。库内时间为 UTC 毫秒整数，对外投影为 RFC 3339 UTC 毫秒字符串。生命周期与标签属于 Document，索引库可以独立重建。[core 的聚合与标识](../mdctrl-core/history.md#2-history-聚合与标识)

| 需要一起读取的记录 | 关系与写入约束 |
| --- | --- |
| 路径摘要、current、各分支 heads、refs | current 表示工作区所处节点，各引用记录对应提交及最近的文件节点。删除后仍保留路径行。 |
| 节点、父边、changes | 父边连接文件的历史节点。每个 change 有唯一 ChangeId，只属于一个 Observation 节点。记录观察时间、来源、前后版本与溯源引用。 |
| Modified series | 一个 Modified 节点下按观察顺序追加 changes，记录起止时间、数量与最后可读版本。恢复时以库中尚开放的 series 为准。 |
| Commit 封装与吸收关系 | 每个路径、commit 只建一个封装，记录 GitAnchor、父节点和被吸收节点。封装无自己的正文状态或 change。 |
| IdentityLink | 两个路径及证据。相同指纹只给 Candidate，多个模板同内容保留全部候选。可靠配对的 FsRename、已知 ServerRename 或 UserConfirmed 才能确认；当前不产生 StableId。两棵树各自保留。 |
| 写入意图、最终 Provenance | 意图区分准备、结果已决与待核对，保存操作标识、基准和预期、主体、证据位置。确认落位的最终溯源与 change 关联。结算分别用 `Provenance.status` 的 Applied、Abandoned、NeedsReview 表达已写、放弃和归属不确定；内部“准备”阶段不投影成另一种溯源状态。只有 server 写入或撤销具有这种来源。 |

表结构见下节，查询必须能按路径、节点、提交和操作标识唯一寻址。History 的树、change 与溯源记录不含完整正文、diff、提示词或撤销缓存。write 为已进入落位流程的提案保留只读差异档案，与写入意图同存本库中由 write 独占读写的表，不在 `.mdctrl` 中新增文件；History 只经操作标识与 ProposalId 关联它，history 查询不返回差异。写前临时文件或平台保留的被替换文件由 write 管理，history 只引用其证据。

## history.db 表结构

### 存储约定

- 一个写连接由 history 单写入者持有，写事务使用 `BEGIN IMMEDIATE`；write 的意图与档案也经这个写入者提交。查询使用独立的只读连接，每个查询在一个读事务内完成。
- 打开时设置 `foreign_keys = ON`、`synchronous = FULL`。日志模式默认 WAL；工作区位于网络文件系统或 WSL 访问的 Windows 盘（`/mnt/<盘符>/`）时使用 DELETE。全部表声明为 `STRICT`。
- `PRAGMA user_version` 记录库的 schema 版本，取值与 `meta.toml` 的 `schema_version` 相同。库版本较旧时按 Migrating 继续迁移；库版本较新时报告 `workspace.state_invalid`。
- 时间列为 INTEGER（UTC 毫秒）。路径列保存 `DocumentPath` 原文，按字节比较。枚举列保存 core 与 protocol 的变体名原文（如 `Modified`、`Absorbed`），用 CHECK 限定取值。
- 文档版本拆成 `fingerprint`、`revision`、`launch_seq` 三列。跨重启比较只用指纹；`revision` 原样投影，只在同一 `launch_seq` 内有排序意义。
- JSON 列保存 serde_json 序列化的协议值或字符串数组，只作整体读写，不参与查询条件。

### 标识的生成

| 标识 | 格式 | 保存位置 |
| --- | --- | --- |
| `HistoryNodeId` | `hn{era}-{seq}` | `nodes.id` |
| `ChangeId` | `hc{era}-{seq}` | `changes.id` |
| `ProvenanceId` | `hp{era}-{seq}` | `provenance.id` |
| 写入操作标识（内部） | `wo{era}-{seq}` | `write_ops.id` |
| `ProposalId` | `wp{era}-{launch_seq}-{n}` | `write_ops.proposal_id`、`write_archives.proposal_id` |

- `era` 是标识代号，格式为 `{UTC 毫秒}{8 位随机十六进制}`，当前值保存在 `history_meta` 的 `id_era`。新建库，以及每次用备份或空库替换活动库时，都先在**准备文件**里生成新代号并提交，确认可独立重开后改名为**可安装文件**，再把它安装为活动库，顺序见[打开、恢复与清理](#打开恢复与清理)。文件名处于哪个阶段，是判断本次换代是否完成的唯一依据；库内的 `restored_from` 只记录来源供诊断，备份可能本来就带着以前恢复留下的值。因此活动库里的代号从未在别处分配过标识。活动库安装并打开之前，history 不分配任何标识，期间的观察按历史拒写处理（`Lagged`）。
- `seq` 由 `INTEGER PRIMARY KEY AUTOINCREMENT` 生成，只在本库内部用于外键与排序。`ChangeId` 的降序定义为 `seq` 降序，不按字符串比较。
- 标识在插入行时按当时的 `id_era` 拼出，写入带 UNIQUE 约束的 `id` 列，之后不再改写。查询一律按 `id` 列精确匹配，不从字符串里解析 `seq` 去定位行。备份中已有的记录保留原 `id`，恢复后照常解析；备份之后发出、随原库丢失的标识在表中不存在，返回对应的 not_found。恢复后的库会从备份的 `seq` 继续编号，但新行带着新的 `era`，拼出的字符串与丢失的标识不同。
- 持锁启动并完成恢复后，`launch_seq` 在 `history_meta` 中加一并提交，`n` 是本次启动内存中的递增序号，因此 `ProposalId` 跨重启唯一，差异档案可以用它做主键。备份恢复会使 `launch_seq` 回退，但同时换代，新的 `ProposalId` 前缀不同，不会与丢失的提案重名。`launch_seq` 加一写入失败时，本次启动的 `ProposalId` 改用 `wp{era}-x{启动 UTC 毫秒}{8 位随机十六进制}-{n}`：`x` 段与数字启动序号不重叠，随机部分避免时钟回拨时与此前同样回退的启动重名。
- 所有标识都是不透明 ASCII 字符串，最长不超过 80 字节，在 protocol 的 128 字节上限之内；client 不解析其中结构。[ID 约定](../mdctrl-protocol/base.md#21-通用标识)

例：备份文件来自一个曾经恢复过的活动库，库内 `id_era` 为 `E1`，`restored_from` 已有上一次恢复留下的值，`nodes.seq` 到 40。备份之后，原库又向 client 发出 `hn{E1}-41`，然后损坏。本次恢复在时刻 `T1` 开始。

| 中断时点 | 重启时磁盘上的证据 | 重启选用的库 | 新节点 | 旧 40 与旧 41 |
| --- | --- | --- | --- | --- |
| 复制完成，本次换代未提交 | `history.db.prep-T1`（仍是 `E1`，带旧 `restored_from`）与损坏的 `history.db` | 准备文件一律删除，不看库内标记。活动库检查失败，重新从备份恢复（`T2`），换代为 `E2` | 安装并打开后为 `hn{E2}-41` | `hn{E1}-40` 命中原记录；`hn{E1}-41` 不在 `id` 列中，返回 `history.node_not_found` |
| 换代已提交，尚未改名为可安装文件 | `history.db.prep-T1`（`E2` 已提交）与损坏的 `history.db` | 同上，删除准备文件，`E2` 作废且从未使用。重新恢复，换代为 `E2′` | `hn{E2′}-41` | 同上 |
| 已改名为可安装文件，尚未安装 | `history.db.ready-T1`（`E2`），以及损坏的或已隔离的原库 | 从安装步骤继续：隔离原库（已隔离则跳过），把 `ready-T1` 改名为 `history.db` | `hn{E2}-41` | 同上 |
| 已安装，尚未开放写入 | `history.db`（`E2`），没有准备文件或可安装文件 | 直接打开 `history.db`。`E2` 此前从未分配过标识，沿用安全 | `hn{E2}-41` | 同上 |
| `E2` 库开放写入、发出 `hn{E2}-41` 后又损坏，再次用同一备份恢复 | 备份仍是 `E1` 并带旧标记 | 新的准备文件换代为 `E3`，走同一顺序 | `hn{E3}-41` | `hn{E1}-40` 仍命中；`hn{E1}-41`、`hn{E2}-41` 都返回 not_found |

`ChangeId`、`ProvenanceId`、写入操作标识与 `ProposalId` 都用当前 `id_era` 拼出，按同一规则处理：准备文件和可安装文件在安装前不插入任何行，也不分配 `ProposalId`；history 打开前 write 无法登记意图，在接触目标前失败。备份之后才发出的 `hc{E1}-…`、`hp{E1}-…`、`wo{E1}-…` 与 `wp{E1}-…` 在恢复后的库中不存在，返回对应的 not_found；恢复后新分配的标识带 `E2` 或之后的代号，不会与它们重名。

### 表与约束

| 表 | 主要列 | 约束与索引 |
| --- | --- | --- |
| `history_meta` | `key` 主键、`value` | 键：`workspace_id`、`id_era`、`launch_seq`、`restored_from`、`git_head_ref`、`git_head_commit`、`git_refreshed_at`。打开时 `workspace_id` 与 `meta.toml` 不一致报告 `workspace.state_invalid`。`restored_from` 只记录最近一次恢复的来源，供诊断，不用来判断恢复进度。 |
| `paths` | `seq`、`path`、`first_seen_at`、`last_observed_at`、`last_changed_at`、`last_node`、`current_node`、`current_state`、最后可读版本三列、`open_series` | `path` 唯一。`current_state` 取 `Present`、`Unreadable`、`Deleted`、`Unknown`。`open_series` 指向该路径唯一开放的 Modified 节点，无开放 series 时为空。删除文档不删行。 |
| `path_refs` | `path`、`ref_name`、`ref_kind`、`commit`、`node`、`state`、版本三列 | 主键 (`path`, `ref_name`)。一行同时投影为 `GitRef` 与对应的 `HistoryHead`；`ref_kind` 取 `Branch`、`Tag`、`Detached`。 |
| `git_refs` | `name` 主键、`kind`、`commit` | 工作区级引用集合，重启后与新采集结果比较，发现离线期间的 commit、amend 与引用移动。 |
| `nodes` | `seq`、`id`、`path`、`role`、`kind`、`state`、版本三列、`started_at`、`ended_at`、`last_change_at`、`change_count`、`status`、`status_reason`、`absorbed_by`、Git 锚点列、`import_commit` | Commit 封装节点的 `kind`、`state` 与版本为空且 `git_commit` 非空。`status` 与 `status_reason` 按 core 配对：Active 无原因，Absorbed 配 Committed，Abandoned 配 Superseded、BranchSwitch 或 Discarded，Archived 配 Rewritten。部分唯一索引：(`path`, `git_commit`) WHERE `role = 'Commit'`；(`path`, `import_commit`) WHERE `import_commit` 非空。索引 (`path`, `status`, `started_at`)、(`absorbed_by`)。 |
| `node_parents` | `child`、`parent`、`ord` | 主键 (`child`, `parent`)；`parent` 外键 ON DELETE RESTRICT，保证只能从叶子开始删除。索引 (`parent`)。 |
| `changes` | `seq`、`id`、`node`、`path`、`kind`、`observed_at`、版本三列、`size`、`source`、`provenance` | `node` 只引用 Observation 节点；`provenance` 唯一且可空。索引 (`path`, `observed_at` DESC, `seq` DESC)、(`observed_at` DESC, `seq` DESC)、(`node`)。 |
| `applied_inputs` | `input_key` 主键、`kind`、`applied_at` | 补记队列中每份观察的去重标记，与树变动同事务写入。键带 `launch_seq`；启动时删除旧启动的条目。 |
| `identity_links` | `seq`、`from_path`、`to_path`、`kind`、`evidence`（JSON）、`created_at`、`confirmed_at` | (`from_path`, `to_path`) 唯一；索引 (`to_path`)，摘要按两端查询。 |
| `write_ops` | `seq`、`id`、`proposal_id`、`operation`、`path`、`target_kind`、`phase`、`outcome`、`base_fingerprint`、`expected_fingerprint`、`selected_hunks`（JSON）、`temp_name`、`temp_identity`、`parent_identity`、`temp_flushed`、`replaced_evidence`（JSON）、溯源上下文列、`created_at`、`updated_at`、`settled_at`、`evidence_cleared_at` | (`proposal_id`, `operation`) 唯一，每个提案最多一次 Write 和一次 Undo。`phase` 取 `Registered`、`Prepared`、`MaybePlaced`、`Settled`；`outcome` 在 Settled 时取 `Applied`、`Abandoned` 或 `NeedsReview`。`temp_name` 只存文件名，位置由目标父目录决定。部分索引 WHERE `phase <> 'Settled' OR outcome = 'NeedsReview'`，供启动恢复扫描。 |
| `provenance` | `seq`、`id`、`write_op`、`operation`、`node`、`principal`、provider 与 model、plugin 三列、`proposal_id`、`undo_of`、`run_id`、`context`（JSON）、`approved_by`、`created_at`、`base_fingerprint`、`new_fingerprint`、`status` | `write_op` 唯一且非空，与结算同事务创建。`node` 外键 ON DELETE SET NULL，节点被保留策略删除后溯源仍可查询。索引 (`proposal_id`)、(`undo_of`)。 |
| `write_archives` | `proposal_id` 主键、`path`、`kind`、`principal`、`owner_id`、`base_fingerprint`、`new_fingerprint`、`status`、`applied_hunks`、`conflict`、`undone_at`、撤销后版本三列、`diff`（JSON，协议 `DiffHunk` 数组）、`created_at`、`updated_at`、`expires_at`、`provenance` | 只由 write 读写。状态列与 `write_ops` 结算、撤销结果同事务更新。索引 (`updated_at` DESC, `proposal_id` DESC) 供 `write.list` 分页。 |

`write_ops` 的各阶段对应写入篇的步骤：登记意图写入 `Registered`；独占创建并刷新临时文件后记下文件身份，转 `Prepared`；最终复核前转 `MaybePlaced`；结算时在一个事务内写入 `outcome`、`provenance`、`changes` 与档案状态并转 `Settled`。证据清理排在提交之后，完成时记 `evidence_cleared_at`。[恢复判定](write-path.md#两个差异块只采纳一个)

### 打开、恢复与清理

1. 选定活动库（见下文“恢复顺序”）后打开：执行 `PRAGMA quick_check`，核对 `user_version` 与 `workspace_id`，再将 `launch_seq` 加一并提交。此后才开放写入与标识分配。
2. 删除旧启动的 `applied_inputs`，删除没有对应 Write 操作的 `write_archives`（档案写入后、意图登记前中断的遗留），再按写入篇判定 `phase <> 'Settled'` 的操作。
3. 迁移前用 SQLite 在线备份写出 `history/history.db.backup-{schema}-{UTC 时间}`，保留最近 3 份。所有副本只与 `history.db` 同目录存放，不新增目录。
4. 保留策略只删除 `status` 为 Abandoned 或 Archived 的节点（含被 Archived 封装吸收的节点）及其 changes，且须同时满足：不被 `paths` 或 `path_refs` 引用、没有仍保留的子节点、不关联未结算或 NeedsReview 的写入操作。每批在一个事务内从叶子开始删除。
5. `retention.max_age_days` 大于 0 时，已结算且结果不是 NeedsReview、超过期限的 `write_archives` 一并删除；之后 `write.get` 返回 `write.proposal_not_found`。溯源不随档案删除。

**恢复顺序**。活动库 `history.db` 缺失、`quick_check` 失败，或迁移失败需要回退到迁移前备份时，按下面的顺序处理。`{T}` 是本次恢复开始的 UTC 毫秒，同一次恢复的文件共用它；所有文件都与 `history.db` 同目录。每一步都以磁盘上的文件名作为下一次启动的判断依据：

1. 删除遗留的准备文件 `history.db.prep-*` 及其 `-journal`、`-wal`、`-shm`。用 SQLite 在线备份把选中的备份复制为准备文件 `history.db.prep-{T}`。没有通过检查的备份时，准备文件是新建的空库，并报告历史缺失；首次 init 新建库也走这个顺序，但不报告缺失。
2. 打开准备文件，设为 `journal_mode = DELETE`，执行 `quick_check`，核对 `user_version` 与 `workspace_id`。在**一个事务**内写入新的 `id_era`、把 `launch_seq` 加一，并把 `restored_from` 改写为本次来源（备份文件名或 `new`）。提交后关闭连接并刷新文件。
3. 用新连接重新打开准备文件，再执行 `quick_check`，确认 `id_era` 等于第 2 步生成并留在内存中的值，且目录中没有它的 `-journal`、`-wal` 伴随文件。关闭连接，刷新目录。到这一步才证明新代号已经提交、持久化，文件也能独立重开。
4. 把 `history.db.prep-{T}` 原子改名为可安装文件 `history.db.ready-{T}`，刷新目录。从此刻起本次换代视为完成。
5. 把损坏或待回退的活动库连同 `-wal`、`-shm`、`-journal` 改名为 `history.db.corrupt-{T}`（伴随文件保留各自后缀）；迁移回退时改名为 `history.db.failed-{T}`。活动库已不存在时跳过。刷新目录，确认已没有 `history.db-wal`、`history.db-shm`、`history.db-journal`，避免旧日志被套用到新库。
6. 把 `history.db.ready-{T}` 改名为 `history.db`，刷新目录，然后按本节开头列表的第 1 步打开。`launch_seq` 加一提交之后才开放写入与标识分配。

重启时先按文件名判断，再打开任何库：

| 磁盘上的文件 | 判断与动作 |
| --- | --- |
| 有 `history.db.prep-*` | 换代未完成，或尚未确认可独立重开。删除它及其伴随文件，不读取库内的 `id_era` 或 `restored_from`，再按其余文件判断。 |
| 有一个 `history.db.ready-{T}` | 换代已完成，安装尚未完成。先只读核对它能通过 `quick_check`，再从恢复顺序第 5 步继续，不论活动库当前能否通过检查。核对失败时把它改名为 `history.db.corrupt-{T}`，从恢复顺序第 1 步重新开始，生成新的代号。 |
| 有多个 `history.db.ready-*` | 正常流程不会出现，因为安装完成前不会开始下一次恢复。全部保留，报告 `workspace.state_invalid`，不猜测应安装哪一个。 |
| 没有准备文件或可安装文件 | 按本节开头列表的第 1 步打开 `history.db`。它缺失或检查失败时，从恢复顺序第 1 步开始。 |

准备文件与可安装文件在安装前从不对外服务，也不分配任何标识。

## 观察事务

workspace 将同一份观察交给 Document 和 History。[观察的三个时点](workspace.md#从文件字节到同一份观察)说明何时形成可发布的观察。history 的单写入者按路径顺序读出最后持久 head、开放的 series 和操作标识，再执行 core 转换。

| 输入与上一次有效观察的关系 | 本次提交 |
| --- | --- |
| 首次可读、指纹改变 | 首次建立 Created，改变追加 Modified change。更新摘要、当前节点与 head。 |
| 持续可读且指纹相同 | 合并最近观察时间，可按间隔或关闭时写回。成功的 `document.view` 也形成一次观察；刷新摘要、大纲、出链等只读查询不记访问。 |
| 连续编辑 | 在配置的 idle、span、max_changes 边界内追加到同一 series。达到任一边界、遇非 Modified 变化、commit 或分支/HEAD 变化时封闭 series。 |
| 已知存在但读失败／确认消失 | 进入 Unreadable／Deleted 时各建一次对应节点和 change，重复同状态不追加。再次可读建立 Restored，即使字节和最后可读版本相同。 |
| 目录无法枚举 | current head 置 Unknown，保留最后已证实节点、change 与版本。重新覆盖时对照最后确知状态判断真实变化，不能因未知区间虚构删除或恢复。 |

例如 A.md 消失、B.md 和 C.md 同时出现且都与 A 同指纹。单靠字节匹配应建立两条候选关系；候选不会改变任一路径的首次发现时间。可靠的同一文件身份与成对的重命名事件可确认其中一条，Git 的相似度提示本身只作候选。摘要能从任一端查到关联，不搬移旧节点。

一次 SQLite 事务写入受影响的节点、父边、change、series 计数与边界、路径摘要和 head。多父内容合入可产生 Merged 观察，其 change 仍归 Observation；后续的多父 Commit 不再产生一次内容变化。若有已确认的 server 写入，同事务关联其意图、创建唯一的溯源并结束意图；由重命名观察建立的身份关联与两端记录一致后才发布。回滚保留上次完整的树，读事务不会看到缺 change 的新 head。提交后发 `history.changed`（Node、Change、Identity 或 Provenance 等原因）；只刷新观察时间无需事件。Document 按自身快照发布 `document.changed`，不同 scope 的投递顺序不能用于重建事务。

```mermaid
sequenceDiagram
  participant W as workspace
  participant D as Document
  participant H as history 单写入者
  W->>D: 接受当前观察并准备快照
  W->>H: 同一观察及已知操作标识
  H->>H: 转换树并尝试提交事务
  alt 历史已提交
    H-->>W: Synced
    H-->>W: 已提交的历史变化可独立通知
  else 历史拒写
    H-->>W: Lagged，保留补记输入
  end
  W->>D: 发布已确认变化及 history_state
```

## 历史滞后与重启

磁盘事实、当前 Document 和历史库具有不同提交点。若 B 已落盘而观察事务回滚，`document.view`、索引消费 B，`document.changed.history_state = Lagged`；history 查询从仍可读的事务快照返回 A 及 `Reply.warnings` 中的 `history.lagged`。数据库本身不可读才返回 `history.unavailable`。新写入连准备意图也无法持久化时，在接触目标前失败。[写入后的分支判定](write-path.md#两个差异块只采纳一个)

1. 将未记观察留在有界队列，保留顺序与来源；同路径尚有缺口时后续观察排在其后。空间耗尽时保留受影响路径或扩大为工作区对账，不承诺保存每个瞬时版本。
2. 恢复可写或重新持锁启动后，先查未决意图及证据，再处理普通扫描。已结算操作通过其唯一标识找到已有 change／溯源。未决意图按写入篇的证据规则判定；证据不足标 NeedsReview，保留相关文件，当前磁盘变化以 Reconcile 观察，不能冒认 ServerWrite。
3. 有队列时按序补记，每次处理在同一事务写入操作或观察的去重标记及树变动。重试以同一输入标识重放。对没有日志的离线期间只比较**最后持久状态与当前实际观测**；相同状态与指纹只更新观察时间。A→B→A 若两次变化均已观察则是两次变化，不能全库按指纹去重。
4. 缺目录访问权时保留缺口并在重新可读时重扫。补记成功后解除相应滞后，发布 `history.changed`；已发布过的 DocumentVersion 不递增，不重复 `document.changed`。连续重启两次，第二次见到已结算意图或相同的持久 head，只做纯观察。历史无法还原的中间内容不能用 Git 时间或 mtime 补造。若历史库拒写期间已经丢失内存观察，恢复后只能报告覆盖缺口与新观察时刻，无法保证逐次保存可追溯。

## Git 如何进入同一棵树

适配器交付每条路径的一份一致 GitSnapshot，history 在写事务内先按从旧到新的相关提交处理，再更新 refs、current、heads，最后处理工作区链。提交 ID 与路径构成幂等键；重复快照只更新确实改变的锚点或引用。[Git 采集与刷新](git.md#引用变化与刷新) · [core 的整合规则](../mdctrl-core/history.md#53-文件历史与-git-图的映射)

- 初次导入已有仓库时，每个改变此文件的提交形成一条 Git 来源 Observation/change，再建 Commit 封装；首次引入为 Created，随后修改为 Modified，删除为 Deleted。限制遍历的查询窗口标截断。
- 本地已观察到两次编辑并形成一个含两条 change 的 series，提交对应内容时将该 series 节点标 Absorbed/Committed，封装汇总两条 change，引用与头移到封装。此时不再导入一条 Git 修改。未改变该文件的 commit 只更新引用对应的最近文件节点。
- Merge 保留多个文件父节点，参与链被吸收，其余链标 Abandoned/Superseded；Git 的父提交 ID 另存于 GitAnchor。换分支时未提交链标 Abandoned/BranchSwitch，丢弃修改为 Abandoned/Discarded。改写提交后仅失去引用的旧封装标 Archived/Rewritten，保留仍有引用的节点。
- 上述节点、状态、吸收边和引用在同一事务发布。提交后发 Integrate 或 Ref；纯元数据刷新通过摘要读取。中断重试整份快照，先前提交的封装不会再次新增 change。

## 查询、保留与故障验证

`history.summary` 提供当前头、分支头、身份关联及各观察时间；`history.tree` 按 ref、depth、limit 与 cursor 取图窗口。Active 显示有效封装及当前未提交链，Audit 展开被吸收、放弃和归档节点。`history.node` 对封装按吸收边展开 changes；`history.changes` 在指定视图按观察时间、ChangeId 双降序分页，`history.provenance` 单独查写入或撤销。查询固定一次数据库快照，不现场跑 Git。[历史查询与投影](../mdctrl-protocol/domain/history.md#5-查询类型与结果)

历史读取失败返回 `history.unavailable`；数据库可读但从未出现的路径为 `history.not_found`，找不到节点或溯源分别为 `history.node_not_found`、`history.provenance_not_found`。看到数据库拒写时的旧摘要和 `history.lagged`，可以等 `history.changed` 后重查，单纯刷新 View 不会补出丢失的审计记录。

持久历史独立于索引重建。默认按年龄与数量均不裁剪，配置上限只清理允许裁剪的 Audit 记录；维护 Active 链、封装需要的引用及未决意图证据。迁移前备份，打开时检查完整性；损坏时隔离原库、优先恢复一致备份。只能从当前扫描和 Git 重新播种时，先明确报告历史缺失，不把旧观察时间或溯源当作可重建数据，身份不明的临时文件保留。

`last_changed_at` 表示观察到内容或状态发生变化的时间。即使系统时钟回拨也不重写旧记录，分页并列项按 ChangeId 排序；毫秒 UTC 时间、Git 的提交时间与本进程 DocumentRevision 各自保留原有语义。Active 查询通过封装包含被吸收的 changes，Audit 还可定位失去引用的旧提交。若历史库无法打开且无法安全恢复持久状态，启动停在恢复步骤；运行中拒写则按前述 Lagged 流程服务。

实现期用一万条路径、十万条 change 测量摘要、分页、库体积；在各事务提交前后注入断电／拒写，分别验证回滚和重复恢复。另测删除后同内容恢复、多个同指纹模板、切换分支与 amend。用一份自带旧 `restored_from` 的备份，在恢复顺序每一步之后杀进程并重启，核对重启选用的库与上文示例表一致，旧 40 始终命中原记录，旧 41 及其他备份后发出的标识从不指向恢复后新建的行；Windows 上没有目录 fsync，改名的持久性以写穿改名等方式实测。Linux 与 WSL 挂载盘分别验证 SQLite 日志、备份及复原；不能保证一致恢复的组合禁用对应日志策略或拒绝写入。
