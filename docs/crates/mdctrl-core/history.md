# mdctrl-core 文档历史

> 文档状态：草案 · 最后复核：2026-12-09

> History 记录文档从首次观察到当前状态的完整链条，包含节点、变更、系列、溯源、身份关联与 Git 锚点。

## 1 定位

History 是 core 对文档观察链的语义模型。它按 `DocumentPath` 维护 `HistoryTree`，把每次内容或状态变化记录为节点与 change，并用 Active、Audit 两种视图呈现当前链与完整审计链。

Document 保存文档当前快照，History 保存已经记录的观察链。两者使用同一个 `DocumentObservation` 更新：Document 更新当前状态，History 追加节点与 change。历史提交失败时 Document 仍可更新，server 在 History 查询中标注滞后。

server 负责 `.mdctrl/history/history.db` 持久化、扫描与监听、两阶段写入意图、Git CLI、事件发布与保留策略清理；protocol 定义查询、回复、事件与错误载荷；index、health、write、agent 与 TUI 通过 History 查询消费。相关模型见 [document.md](document.md) 与 [workspace.md](workspace.md)，协议载荷见 [protocol history 域](../mdctrl-protocol/domain/history.md)。

## 2 History 聚合与标识

History 使用以下术语描述观察链：

| 术语 | 含义 |
| --- | --- |
| `HistoryTree` | 单篇文档的完整观察链 |
| `HistoryNode` | 历史树节点，分为 Observation 与 Commit 两类角色 |
| `Observation 节点` | 一次内容或状态变化形成的普通节点 |
| `Commit 封装节点` | 封装“距离上一次 commit 以来所有 Observation 节点”的 Git 整合节点 |
| `HistoryChange` | Observation 节点内的一次具体变更 |
| `Modified series` | 连续修改压缩成的 `Modified` 节点窗口 |
| `HistoryHead` | 当前工作区或某个引用在文档历史中的位置 |
| `GitRef` | Git 的 branch、tag 或 detached HEAD |
| `GitAnchor` | 节点关联的 Git 提交信息 |
| `Absorbed` | 节点被 Commit 封装节点封装 |
| `Active / Audit` | 当前可见链与完整审计链 |

```text
History {
  trees: Map<DocumentPath, HistoryTree>,
  identity_links: [IdentityLink],
  provenance: Map<ProvenanceId, Provenance>,
}

HistoryTree {
  path,
  nodes: [HistoryNode],
  current: HistoryHead,
  heads: [HistoryHead],
  refs: [GitRef],
}
```

| 类型 / 字段 | 含义 |
| --- | --- |
| `History.trees` | 按 `DocumentPath` 索引的文档历史树 |
| `History.identity_links` | 候选或已确认的路径身份关联 |
| `History.provenance` | 按 `ProvenanceId` 索引的写入与撤销溯源 |
| `HistoryTree.path` | 树对应的文档路径 |
| `HistoryTree.nodes` | 该文档的全部历史节点，包含 Observation 与 Commit 两类 |
| `HistoryTree.current` | 当前工作区位置 |
| `HistoryTree.heads` | 各分支与引用位置 |
| `HistoryTree.refs` | Git branch、tag 与 detached HEAD |

History 是工作区级聚合，每篇文档对应一棵 `HistoryTree`。文档删除后树保留，供摘要、审计与恢复使用；同一路径重新出现时在原树上继续追加节点。

文档身份使用 `DocumentPath`。重命名产生新的路径与新的树，旧路径与新路径通过 `IdentityLink` 关联；core 不迁移或改写旧树。

`HistoryNodeId`、`ChangeId` 与 `ProvenanceId` 使用不透明字符串，由 server 生成，core 按值处理；protocol base 已定义这三个标识，core 直接使用统一类型。

`HistoryHead` 表达当前工作区或检出位置：

```text
HistoryHead {
  ref?,
  node_id?,
  state: Present | Unreadable | Deleted | Unknown,
  version?,
  git?,
}
```

| 字段 | 含义 |
| --- | --- |
| `ref` | 该 head 对应的引用名；工作区当前头可省略 |
| `node_id` | 对应的文件历史节点；无节点时省略 |
| `state` | `Present`、`Unreadable`、`Deleted` 或 `Unknown` |
| `version` | 该位置最后可读的文档版本 |
| `git` | 该位置的 Git 锚点 |

`current` 指向当前工作区节点，`heads` 指向各分支头，`refs` 保存 branch、tag 与 detached HEAD。`Unknown` 只出现在 head，表示扫描覆盖缺口；Observation 节点状态取 `Present`、`Unreadable` 与 `Deleted`，Commit 封装节点没有 `state`。

protocol 的 `DocHistoryTree` 与 `DocHistoryNode` 是这组模型的载荷投影；server 负责投影与持久化。

## 3 观察与节点

History 的输入是 document 模型的 `DocumentObservation`：

```text
DocumentObservation {
  path,
  state,
  version?,
  size?,
  modified_at?,
  metadata?,
  observed_at,
  source,
}
```

| 字段 | History 的使用 |
| --- | --- |
| `path` | 定位 `HistoryTree` |
| `state` | 决定节点 kind 与 head 状态 |
| `version` | 比较指纹、写入 change 的版本 |
| `size` | 写入 change 的大小 |
| `modified_at` | 文件系统参考时间，不直接作为观察时间 |
| `metadata` | 由 Document 使用；History 保存观察链，不保存元数据 |
| `observed_at` | 写入 change 的观察时间 |
| `source` | 写入 change 的来源 |

`source` 取 `InitialScan`、`Reconcile`、`Watch`、`ServerWrite` 或 `Git`。`observed_at` 是 server 观察时间；`version` 包含指纹与修订号。

`observe` 按观察结果更新 Observation 节点；Commit 封装节点由 Git 整合建立。

- 首次观察到可读文档，建立 `Created` 节点；
- 指纹变化建立 `Modified` 节点或追加到现有 series；
- 指纹相同只更新 `last_observed_at`；
- 读取失败建立 `Unreadable` 节点；
- 确认缺失建立 `Deleted` 节点；
- 从 `Unreadable` 或 `Deleted` 恢复可读，建立 `Restored` 节点；
- 扫描覆盖缺口把 `HistoryHead.state` 置为 `Unknown`，保持节点与 change 列表不变。

```text
HistoryNode {
  id,
  path,
  role,              // Observation | Commit
  kind?,             // Observation: Created | Modified | Deleted | Unreadable | Restored | Merged
  state?,            // Observation: Present | Unreadable | Deleted
  version?,
  parent_ids: [HistoryNodeId], // Observation 链内指向上一 Observation，链起点指向 Commit；Commit 指向上一 Commit
  started_at,
  ended_at?,
  change_count,
  status,            // Active | Absorbed | Abandoned | Archived
  status_reason?,    // Committed | Superseded | BranchSwitch | Discarded | Rewritten
  absorbed_by?,      // Observation 指向封装它的 Commit
  absorbed_node_ids?,// Commit 封装的历史节点
  git?,
  changes?,
}

HistoryNodeRole {
  Observation,
  Commit
}

HistoryChange {
  id,
  node_id,
  path,
  kind,              // 与所属 Observation 节点 kind 对齐
  observed_at,
  version?,
  size?,
  source,
  provenance_id?,
}
```

HistoryNode 的字段：

| 字段 | 含义 |
| --- | --- |
| `id` | 节点身份，由 server 生成 |
| `path` | 节点所属文档路径 |
| `role` | `Observation` 或 `Commit` |
| `kind` | Observation 节点的变化类型：`Created`、`Modified`、`Deleted`、`Unreadable`、`Restored` 或 `Merged` |
| `state` | Observation 节点形成后的可读状态：`Present`、`Unreadable`、`Deleted` |
| `version` | Observation 节点内最后一次可读版本 |
| `parent_ids` | 历史树父节点；Observation 链内指向上一 Observation，链起点指向 Commit，Commit 指向上一 Commit |
| `started_at` | 节点或 series 的开始观察时间；Commit 节点取提交时间 |
| `ended_at` | series 或节点结束时间 |
| `change_count` | Observation 节点包含的 change 数量；Commit 节点汇总被封装节点 |
| `status` | `Active`、`Absorbed`、`Abandoned`、`Archived` |
| `status_reason` | 状态原因：`Committed`、`Superseded`、`BranchSwitch`、`Discarded`、`Rewritten` |
| `absorbed_by` | Observation 节点指向封装它的 Commit 节点 |
| `absorbed_node_ids` | Commit 节点封装的历史节点 |
| `git` | 节点的 Git 锚点 |
| `changes` | 详情查询时返回的 change 列表；Commit 节点展开被封装节点 |

HistoryChange 的字段：

| 字段 | 含义 |
| --- | --- |
| `id` | change 身份 |
| `node_id` | 所属节点 |
| `path` | 文档路径 |
| `kind` | 与所属 Observation 节点 kind 对齐 |
| `observed_at` | 观察时间 |
| `version` | 变更后的可读版本 |
| `size` | 变更后的文件大小 |
| `source` | `InitialScan`、`Reconcile`、`Watch`、`ServerWrite` 或 `Git` |
| `provenance_id` | `ServerWrite` 对应的溯源 id |

change 只属于 Observation 节点。非 `Modified` 节点包含一条 change；`Modified` 节点是 series，窗口内的连续编辑追加为多条 change。series 在空闲超限、跨度超限、change 数达到上限、出现非 `Modified` 变化、观察到 commit 或 branch/HEAD 变化时结束。窗口参数来自 workspace 的 `[history]` 配置。

Commit 封装节点通过 `absorbed_node_ids` 引用距离上一次 commit 以来的所有 Observation 节点，`change_count` 汇总这些节点的 change 数量；节点详情按时间顺序展开 changes。Commit 节点自身不新增 change。

Document 与 History 使用同一观察，但保存不同结果：Document 是当前快照，History 是已记录的观察链。历史提交失败时 Document 仍可更新，server 使用 protocol 的 `HistoryState`（`Synced` / `Lagged`）标注状态，并以 `history.lagged` 警告提示滞后；恢复补记不重复推进文档版本。生命周期由 Document 持有；History 记录版本、时间与 Git 锚点。

## 4 状态、status 与视图

Observation 节点的状态转换；Commit 封装节点不参与文档状态转换。

| 父状态 | 观察结果 | 节点 kind | 新状态 |
| --- | --- | --- | --- |
| 无父节点 | 可读 | `Created` | `Present` |
| `Present` | 指纹变化 | `Modified` | `Present` |
| `Present` | 读取失败 | `Unreadable` | `Unreadable` |
| `Present` | 确认缺失 | `Deleted` | `Deleted` |
| `Unreadable` | 可读 | `Restored` | `Present` |
| `Unreadable` | 确认缺失 | `Deleted` | `Deleted` |
| `Deleted` | 可读 | `Restored` | `Present` |
| `Deleted` | 读取失败 | `Unreadable` | `Unreadable` |
| 多父合并 | 内容合入 | `Merged` | `Present` |
| 任意 | 扫描覆盖缺口 | 无新节点 | `Unknown` 头 |

节点 `status` 表达 DAG 中的可见性：

| status | 含义 |
| --- | --- |
| `Active` | 当前视图可见 |
| `Absorbed` | 被 Commit 封装节点封装，原因 `Committed` |
| `Abandoned` | 被替代、分支切换或丢弃，原因 `Superseded`、`BranchSwitch`、`Discarded` |
| `Archived` | rebase、amend、force-push 后失去引用，原因 `Rewritten` |

`Active` 视图返回 Active 的 Commit 封装节点与当前未提交的 Observation 链；被封装节点不单独返回。`Audit` 视图返回全部节点与状态，包括 Commit 封装节点及其内部 Observation 节点。Active 节点的 `parent_ids` 指向 Active 节点；Commit 封装节点的 `parent_ids` 指向上一个 Commit 封装节点；分支结构由 refs 与 Commit 封装节点表达。隐藏节点按 `[history]` 保留策略由 server 清理。

删除文档后保留树与摘要，恢复时建立新的 `Restored` 节点；路径在历史中从未出现时查询返回 `history.not_found`。扫描覆盖缺口只把 head 置为 `Unknown`，节点与已有 change 列表保持原样。

## 5 Git 整合

Git 由 server 的适配器读取；core 消费针对单篇文档准备的 `GitSnapshot`。Git 数据补充提交、引用与工作区状态，观察链本身仍由 History 记录。

### 5.1 输入模型与概念

```text
GitSnapshot {
  head: GitHead,
  refs: [GitRef],
  commits: [GitCommit],
  worktree_state: Clean | Dirty | Unknown,
}

GitHead {
  ref?,
  commit,
}

GitCommit {
  id,
  parents: [String],
  author_name?,
  committed_at,
}
```

| 类型 / 字段 | 含义 |
| --- | --- |
| `GitSnapshot.head` | 当前 HEAD 的引用与提交 |
| `GitSnapshot.refs` | branch、tag 与 detached HEAD 的引用列表 |
| `GitSnapshot.commits` | 当前文档相关的提交，按提交时间从旧到新排列 |
| `GitSnapshot.worktree_state` | 当前工作区状态：`Clean`、`Dirty` 或 `Unknown` |
| `GitHead.ref` | HEAD 指向的引用；detached HEAD 时省略 |
| `GitHead.commit` | HEAD 提交 id |
| `GitCommit.id` | 提交 id |
| `GitCommit.parents` | Git 父提交 id |
| `GitCommit.author_name` | 作者姓名 |
| `GitCommit.committed_at` | 提交时间 |

`GitSnapshot` 是 server 为当前文档准备的观察值，不是持久化对象。`commits` 只包含与该文档相关的提交；`refs` 描述引用位置；`worktree_state` 描述当前工作区。Git 缺失时快照为空，已有树与锚点保持原样。

```text
GitAnchor {
  commit?,
  parent_commits?: [String],
  author_name?,
  committed_at?,
  branch?,
  worktree_state?: Clean | Dirty | Unknown,
}

GitRef {
  name,
  kind,              // Branch | Tag | Detached
  commit,
  node_id?,
}
```

| 类型 / 字段 | 含义 |
| --- | --- |
| `GitAnchor.commit` | 节点对应的提交 |
| `GitAnchor.parent_commits` | 节点对应提交的 Git 父提交 |
| `GitAnchor.author_name` | 提交作者姓名 |
| `GitAnchor.committed_at` | 提交时间 |
| `GitAnchor.branch` | 提交所在分支 |
| `GitAnchor.worktree_state` | 节点形成时的工作区状态 |
| `GitRef.name` | 引用名称 |
| `GitRef.kind` | `Branch`、`Tag` 或 `Detached` |
| `GitRef.commit` | 引用指向的提交 |
| `GitRef.node_id` | 引用对应的文件历史节点 |

`GitAnchor` 表达节点与 commit 的关系；`GitRef` 表达引用与文件节点的关系。`GitCommit.parents` 是 Git 父提交，`HistoryNode.parent_ids` 是文件历史父节点，两者分开表达。

### 5.2 处理顺序

```mermaid
flowchart LR
  Adapter[server Git adapter] --> Snapshot[GitSnapshot]
  Snapshot --> Integrate[History.integrate_git]
  Integrate --> Nodes[commit nodes]
  Integrate --> Refs[refs / current / heads]
  Integrate --> Worktree[worktree chain]
```

server 读取 HEAD、refs、相关提交与工作区状态，形成快照。core 按提交时间从旧到新处理 `commits`，commit id 作为幂等键。提交处理完成后更新 `refs`、`current` 与 `heads`，最后按 `worktree_state` 维护工作区链。重复快照不重复建立封装节点，已存在的 commit 只更新锚点与引用。

### 5.3 文件历史与 Git 图的映射

| 概念 | 结构 | 关系 |
| --- | --- | --- |
| Git 提交图 | `GitCommit.parents` | Git 自身的父提交关系 |
| 历史树节点 | `HistoryNode.parent_ids` | Observation 链内指向上一 Observation，链起点指向 Commit；Commit 封装节点指向上一 Commit |
| Git 引用 | `GitRef` | branch、tag、detached HEAD 指向 commit，并通过 `node_id` 对应 Commit 封装节点 |
| 工作区链 | Active Observation 节点 | 尚未被 Commit 封装节点封装的连续节点 |
| Git 锚点 | `GitAnchor` | 节点与 commit、父提交、作者、时间、worktree 的关系 |

- commit 改变文件时建立 Commit 封装节点：`role = Commit`，`parent_ids` 指向上一 Commit 封装节点，`absorbed_node_ids` 引用距离上一次 commit 以来的所有 Observation 节点，`GitAnchor.parent_commits` 记录 Git 父提交，`started_at` 取提交时间；封装节点自身没有 `kind`、`state`、`version`，也不持有自己的 `changes`，详情由被封装节点展开。
- commit 不改变文件时不建立 Commit 封装节点；`GitRef.node_id` 指向该引用下最近的 Commit 封装节点。
- Commit 封装节点不新增 change；`change_count` 汇总被封装 Observation 节点的 change，节点详情按时间顺序展开 changes。
- merge 的 Commit 封装节点使用多个 `parent_ids`；参与结果的 Observation 链标记 `Absorbed`，未参与结果的链标记 `Abandoned/Superseded`。
- `GitRef.node_id` 指向该引用对应的 Commit 封装节点；`HistoryHead.node_id` 与 `current` 在提交后指向 Commit 封装节点，未提交时指向当前 Observation 节点。
- 工作区链是当前分支自上一个 commit 以来的连续 Observation 节点；`worktree_state = Dirty` 时链锚定 HEAD，commit 后整条链被 Commit 封装节点封装，状态转为 `Clean`。

### 5.4 场景

| 场景 | 输入 | 树变化 |
| --- | --- | --- |
| 初始导入 | 相关 commits 与 refs | 由 Git 观察建立 Observation 节点，再按 commit 建立封装节点 |
| commit 改变文件 | 新 commit | 建立 Commit 封装节点，封装上一次 commit 以来的所有 Observation 节点，更新 refs 与 current |
| commit 未改变文件 | 新 commit | 不建立封装节点，更新 refs 与 current |
| merge | 多父 commit | 建立带多个 `parent_ids` 的 Commit 封装节点，参与链 `Absorbed`，其余 `Abandoned/Superseded` |
| 分支切换 | HEAD 或 ref 变化 | 当前工作区链 `Abandoned/BranchSwitch`，current 移到目标分支头 |
| detached HEAD | HEAD 变化 | 同分支切换，ref 记录 `Detached` |
| 丢弃修改 | 工作区状态变化 | 当前链 `Abandoned/Discarded`，current 回到分支头 |
| rebase / amend | refs 更新 | 失去引用的旧节点 `Archived/Rewritten` |
| force-push | refs 更新 | 同 rebase，仍被引用的节点保持 Active |
| dirty worktree | `worktree_state = Dirty` | Observation 链锚定 HEAD，commit 后被 Commit 封装节点封装 |
| Git 缺失 | 无快照 | 树保持单父链，已有锚点保留 |
| Git 恢复 | 新快照 | 追加新节点与锚点，旧节点保持原样 |

### 5.5 降级与分工

Git 缺失时 History 继续以本地观察链工作，server 标记快照过期。Git rename 只作为 `IdentityLink` 的候选证据，不迁移文件树。作者姓名进入锚点，邮箱不进入模型。diff 留在 write 路径，History 只保存 change、版本与 Git 锚点。

core 不调用 Git，server 的 Git 适配器负责生成快照；`GitSnapshot` 是内部输入，不进入 protocol。Git 恢复后，新的提交与引用按 5.2 的顺序整合，已有节点保持原样。

## 6 溯源与身份关联

```text
Provenance {
  id,
  operation,         // Write | Undo
  node_id?,
  principal,
  provider?,
  model?,
  plugin_id?,
  plugin_version?,
  plugin_command?,
  proposal_id?,
  undo_of?,
  run_id?,
  context: [ProvenanceContext],
  approved_by?,
  created_at,
  base_version?,
  new_version?,
  status,            // Applied | Abandoned | NeedsReview
}

ProvenanceContext {
  path,
  version,
}
```

| 类型 / 字段 | 含义 |
| --- | --- |
| `Provenance.id` | 溯源 id |
| `Provenance.operation` | `Write` 或 `Undo` |
| `Provenance.node_id` | 关联的历史节点 |
| `Provenance.principal` | 操作来源 |
| `Provenance.provider` / `model` | agent 写入的 provider 与模型 |
| `Provenance.plugin_id` / `plugin_version` / `plugin_command` | plugin 写入来源 |
| `Provenance.proposal_id` | 写入提案 id |
| `Provenance.undo_of` | 撤销对应的原提案 id |
| `Provenance.run_id` | agent 运行 id |
| `Provenance.context` | 参与写入的路径与版本 |
| `Provenance.approved_by` | 审批会话 |
| `Provenance.created_at` | 溯源创建时间 |
| `Provenance.base_version` / `new_version` | 写入前后版本 |
| `Provenance.status` | `Applied`、`Abandoned` 或 `NeedsReview` |
| `ProvenanceContext.path` | 参与写入的文档路径 |
| `ProvenanceContext.version` | 参与写入的文档版本 |

`Provenance` 只用于 `ServerWrite` 来源的 change。普通写入记录 `Write` 与 `proposal_id`；撤销记录 `Undo` 与 `undo_of`，产生新的溯源记录，不复用原写入的 id。`principal` 表达操作来源，`approved_by` 表达审批会话，`context` 保存参与写入的路径与版本。agent 写入保留 provider、model 与 run id，plugin 写入保留插件 id、版本与命令。

server 的两阶段写入意图留在 write 路径；History 记录最终 `Applied`、`Abandoned` 或 `NeedsReview` 的溯源结果。扫描、监听与 Git 触发的 change 没有 provenance。

```text
IdentityLink {
  from,
  to,
  kind,              // Candidate | Confirmed
  evidence: [IdentityEvidence],
  created_at,
}

IdentityEvidence {
  SameFingerprint,
  ServerRename,
  StableId,
  UserConfirmed,
  FsRename,
}
```

| 类型 / 字段 | 含义 |
| --- | --- |
| `IdentityLink.from` | 关联前的路径 |
| `IdentityLink.to` | 关联后的路径 |
| `IdentityLink.kind` | `Candidate` 或 `Confirmed` |
| `IdentityLink.evidence` | 支持关联的证据 |
| `IdentityLink.created_at` | 关联创建时间 |
| `SameFingerprint` | 内容指纹相同 |
| `ServerRename` | server 执行的重命名 |
| `StableId` | 预留的稳定标识证据 |
| `UserConfirmed` | 用户确认 |
| `FsRename` | 文件系统重命名事件 |

身份关联以路径为单位。相同指纹只形成候选；多个同内容文件同时出现时保留多个候选，不自动选择。`ServerRename`、`UserConfirmed`、`FsRename` 与稳定标识可以形成确认关联；`StableId` 作为预留证据，当前文档身份仍以路径为准。确认关联把两段历史串联起来，旧树保持原样。`HistorySummary` 返回以当前路径为 `from` 或 `to` 的关联。

## 7 查询

History 提供五类查询，protocol 负责载荷：

| 查询 | 内容 |
| --- | --- |
| `HistorySummary` | 路径、当前头、分支头、首次发现、最近观察、最近变更、最近节点与身份关联 |
| `HistoryTreeWindow` | 按 `Active` 或 `Audit` 返回 DAG 窗口，支持 `ref`、`depth`、`limit` 与 `cursor` |
| `HistoryNodeDetail` | 节点、changes 与被封装节点引用 |
| `HistoryChangesPage` | 按文档或工作区返回 change 列表，支持 `since`、视图与分页 |
| `Provenance` | 按 `ProvenanceId` 返回单次写入或撤销的溯源 |

```text
HistorySummary {
  path,
  current,
  heads,
  first_seen_at,
  last_observed_at,
  last_changed_at,
  last_node_id?,
  identity_links,
}

HistoryTreeWindow {
  view,              // Active | Audit
  ref?,
  depth?,
  limit?,
  nodes,
  refs,
  current,
  heads,
  truncated,
  cursor?,
}
```

| 类型 / 字段 | 含义 |
| --- | --- |
| `HistorySummary.path` | 文档路径 |
| `HistorySummary.current` | 当前工作区 head |
| `HistorySummary.heads` | 各分支与引用 head |
| `HistorySummary.first_seen_at` | 首次观察时间 |
| `HistorySummary.last_observed_at` | 最近观察时间 |
| `HistorySummary.last_changed_at` | 最近内容或状态变化时间 |
| `HistorySummary.last_node_id` | 最近一次观察产生的 Active 节点 |
| `HistorySummary.identity_links` | 当前路径的身份关联 |
| `HistoryTreeWindow.view` | `Active` 或 `Audit` |
| `HistoryTreeWindow.ref` | 起始引用；省略时从当前头开始 |
| `HistoryTreeWindow.depth` | DAG 窗口深度 |
| `HistoryTreeWindow.limit` | 节点数量上限 |
| `HistoryTreeWindow.nodes` | 当前窗口的节点，包含 Observation 与 Commit 两类 |
| `HistoryTreeWindow.refs` | 窗口涉及的引用 |
| `HistoryTreeWindow.current` | 当前工作区 head |
| `HistoryTreeWindow.heads` | 各分支与引用 head |
| `HistoryTreeWindow.truncated` | 窗口之外仍有节点 |
| `HistoryTreeWindow.cursor` | 继续加载的游标 |
| `HistoryNodeDetail.node` | 节点详情 |
| `HistoryNodeDetail.changes` | Observation 节点的 change；Commit 节点展开被封装节点 |
| `HistoryNodeDetail.absorbed_nodes` | Commit 节点封装的历史节点引用 |
| `HistoryChangesPage.changes` | change 列表 |
| `HistoryChangesPage.page` | 分页信息 |

`HistorySummary` 已删除文档保留摘要；路径在历史中从未出现时返回 `history.not_found`。树窗口同时返回 Commit 封装节点与当前未提交 Observation 节点；Audit 视图展开被封装节点。树窗口的 `truncated` 与 `cursor` 表示窗口之外仍有节点。变更按 `observed_at` 降序、`ChangeId` 降序排列。

查询只读 core 模型，server 用已持久化的数据回答；Git 快照过期时返回已有锚点并标注刷新时间，不触发 Git 调用。TUI、agent、health 与 write 使用同一组查询：health 读取最近变更与 Git 锚点，write 读取溯源，agent 装配上下文。

## 8 错误

| 条件 | 错误码 |
| --- | --- |
| 路径在历史中缺失 | `history.not_found` |
| 节点 id 缺失 | `history.node_not_found` |
| 溯源 id 缺失 | `history.provenance_not_found` |
| 历史存储暂时不可用 | `history.unavailable` |
| 路径越界或指向内部状态 | `path.rejected` |
| principal 缺少能力 | `permission.denied` |
| 未预期错误 | `internal` |

扫描覆盖缺口用 `HistoryHead.state = Unknown` 表达，不作为错误。`error.md` 汇总 `HistoryError`、错误码映射与 `ErrorReport`，错误契约以 protocol 为准。

## 9 与 protocol、server、document、write、index 的分工

| 内容 | 归属 |
| --- | --- |
| History 聚合、DAG、Observation 节点、Commit 封装节点、change、series、status、溯源、身份关联、Git 锚点 | core |
| history 查询、回复、事件、错误载荷 | protocol |
| history.db 持久化、扫描与监听、写入意图、Git CLI、事件发布、保留策略清理 | server |
| Document 当前状态、`DocumentObservation`、生命周期 | document |
| 写入提案、审批、撤销与溯源输入 | write |
| 链接图与反链 | index |
| 历史摘要、树、变更、溯源的消费 | client、health、agent |

protocol 的 history 域保留查询、回复、事件与错误载荷；DAG、Observation 节点、Commit 封装节点、series、status、溯源、身份关联与 Git 锚点由本文定义。protocol base 已定义 `HistoryNodeId`、`ChangeId` 与 `ProvenanceId`，core 直接使用统一类型。

server 的 history 文档负责 SQLite schema、两阶段写入意图、Git 合并、恢复与保留策略清理；core 模型集中在语义与转换。server 在节点、change、ref、provenance 与 identity 变化后发布 `history.changed`，client 按需重新查询。

生命周期由 Document 持有；History 记录版本、时间与 Git 锚点，server 查询时可以联表。Git 不可用时保留已有锚点并标注过期；diff 留在 write 路径，History 保存 change 与版本关系。
