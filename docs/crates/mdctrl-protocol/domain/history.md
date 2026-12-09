# mdctrl-protocol 文档历史

> 文档状态：已确认 · 最后复核：2026-12-09

> history 记录文档观察、内容与状态变化、身份关联、写入与撤销溯源。

## 1 定位

history 是基础状态域，定义文档观察、内容与状态变化、Git 封装、身份关联、写入与撤销溯源的 wire 载荷。领域模型、DAG、节点状态与视图语义由 core 定义；protocol 只保留查询形状、投影字段与客户端读取约束。

| 内容 | 归属 |
| --- | --- |
| 查询、回复、事件、错误码、节点投影字段 | protocol |
| DAG、Modified series、状态机、Commit 封装与吸收、初始导入、Active/Audit、rebase/amend | core |
| history.db 持久化、扫描监听、对账、Git 适配器 | server |
| 历史查询、变更与溯源的消费 | client、health、agent |

history 使用 [base.md](../base.md) 的 `DocumentPath`、`DocumentVersion`、`Timestamp`、`PageRequest` 与 `PageInfo`。文档查看、写入与健康分别由 document、write 与 health 提供；完整语义见 core 的 [history.md](../../mdctrl-core/history.md)。

## 2 服务原语

| 原语 | access | execution | 作用 | policy |
| --- | --- | --- | --- | --- |
| `history.summary` | `Read` | `Unary` | 返回文档摘要、当前头与分支头 | `workspace.read` |
| `history.tree` | `Read` | `Unary` | 返回文档 DAG 窗口与 refs | `workspace.read` |
| `history.node` | `Read` | `Unary` | 返回节点详情与 changes | `workspace.read` |
| `history.changes` | `Read` | `Unary` | 返回文档或工作区的 change 列表 | `workspace.read` |
| `history.provenance` | `Read` | `Unary` | 返回单次写入或撤销的溯源详情 | `workspace.read` |

服务原语保持只读，按 `workspace.read` 能力授权。查询形状在第 5 节定义，溯源形状在第 6 节定义。

## 3 身份与 DAG

文档历史以 `DocumentPath` 为身份键；重命名关联、DAG 结构与 `current`、`heads`、`refs` 的语义由 core 的 [history.md](../../mdctrl-core/history.md) 定义。protocol 只承载树窗口与引用形状。

```text
DocHistoryTree {
  path,
  nodes: [DocHistoryNode],
  current: HistoryHead,
  heads: [HistoryHead],
  refs: [GitRef]
}
```

```text
HistoryHead {
  ref?,
  node_id?,
  state,             // Present | Unreadable | Deleted | Unknown
  version?,
  git?
}

GitRef {
  name,
  kind,              // Branch | Tag | Detached
  commit,
  node_id?
}
```

`HistoryHead.state` 在 wire 上取 `Present`、`Unreadable`、`Deleted` 与 `Unknown`；`Unknown` 表示覆盖缺口，只出现在 head。`DocHistoryNode`、`HistoryHead` 与 `GitRef` 的字段关系由 core 定义。

## 4 节点、变更与状态

### 4.1 节点

```text
DocHistoryNode {
  id,                // HistoryNodeId
  path,
  role,              // Observation | Commit
  kind?,             // Observation: Created | Modified | Deleted | Unreadable | Restored | Merged
  state?,            // Observation: Present | Unreadable | Deleted
  version?,          // Observation 内最后一次可读版本
  parent_ids: [HistoryNodeId], // history 父节点；角色关系见 core
  started_at,
  ended_at?,
  change_count,
  status,            // Active | Absorbed | Abandoned | Archived
  status_reason?,    // Committed | Superseded | BranchSwitch | Discarded | Rewritten
  absorbed_by?,      // Observation 节点指向封装它的 Commit 封装节点
  absorbed_node_ids?,// Commit 封装节点封装的历史节点
  git?,              // GitAnchor
  changes?           // 详情查询时返回
}
```

```text
HistoryNodeRole {
  Observation,
  Commit
}
```

```text
HistoryNodeStatus {
  Active,
  Absorbed,
  Abandoned,
  Archived
}

HistoryNodeStatusReason {
  Committed,
  Superseded,
  BranchSwitch,
  Discarded,
  Rewritten
}
```

`role = Observation` 的节点携带 `kind`、`state`、`version` 与 `changes`；`role = Commit` 的节点是 Commit 封装节点，不表达新的文档变化，也没有自己的 `changes`，详情通过 `absorbed_node_ids` 展开被封装节点。节点角色、状态与封装规则由 core 定义。

### 4.2 变更

```text
HistoryChange {
  id,                // ChangeId
  node_id,
  path,
  kind,              // 与所属 Observation 节点 kind 对齐
  observed_at,
  version?,
  size?,
  source,            // InitialScan | Reconcile | Watch | ServerWrite | Git
  provenance_id?
}
```

change 只属于 `role = Observation` 的节点；`source`、`kind` 与 series 语义由 core 定义。审批写入与撤销产生的 change 都使用 `source = ServerWrite`，`provenance_id` 指向对应溯源。

### 4.3 状态与封装

Observation 状态机、Modified series、Commit 封装与吸收、初始导入、分支切换、rebase/amend、Active/Audit 的完整规则由 core 的 [history.md](../../mdctrl-core/history.md) 定义。protocol 只保留客户端需要的 wire 约束：

- Commit 封装节点不新增 change；`change_count` 与 `absorbed_node_ids` 汇总被封装节点。
- `current`、`GitRef.node_id` 与 `HistoryHead.node_id` 在提交后指向 Commit 封装节点，未提交时指向 Observation 节点。

## 5 查询类型与结果

### 5.1 摘要

```text
HistorySummaryRequest {
  path
}

HistorySummary {
  path,
  current: HistoryHead,
  heads: [HistoryHead],
  first_seen_at,
  last_observed_at,
  last_changed_at,
  last_node_id?,
  identity_links: [IdentityLink],
  git_refreshed_at?
}
```

`current`、`heads` 与 `last_node_id` 的语义由 core 定义；`git_refreshed_at` 表示 Git 快照最近刷新时间，Git 不可用时省略。已删除文档保留摘要；路径在历史中缺失时返回 `history.not_found`。

### 5.2 树

```text
HistoryTreeRequest {
  path,
  view,              // Active | Audit
  ref?,
  depth?,
  limit?,
  cursor?
}

HistoryTreeReply {
  nodes: [DocHistoryNode],
  refs: [GitRef],
  current,
  heads,
  truncated,
  cursor?,
  git_refreshed_at?
}
```

`nodes` 同时包含 Observation 节点与 Commit 封装节点。`view = Active` 返回 Active 的 Commit 封装节点与当前未提交的 Observation 链；`view = Audit` 返回全部节点与状态，并展开 Commit 封装节点内部。`ref` 从指定分支或标签开始；`depth`、`limit` 与 `cursor` 控制图窗口与继续加载；`truncated` 表示当前窗口之外仍有节点。

### 5.3 节点

```text
HistoryNodeRequest {
  node_id
}

HistoryNodeDetail {
  node,
  changes: [HistoryChange],
  absorbed_nodes?
}
```

`history.node` 按节点 id 返回详情；Commit 封装节点按 `absorbed_node_ids` 展开被封装节点的 changes，`absorbed_nodes` 提供审计引用。Commit 封装节点自身不新增 change。隐藏节点同样可以通过节点 id 查询。

### 5.4 变更

```text
HistoryChangesRequest {
  path?,
  since?,
  view,              // Active | Audit
  page: PageRequest
}

HistoryChangesReply {
  changes: [HistoryChange],
  page: PageInfo
}
```

省略 `path` 时返回工作区范围的 change 列表；`since` 是包含下界的时间过滤；默认返回 Active 视图内的 changes，包括 Commit 封装节点所封装 Observation 节点的 changes；`view = Audit` 包含隐藏节点；结果按 `observed_at` 降序、`ChangeId` 降序排列。

### 5.5 溯源

```text
HistoryProvenanceRequest {
  provenance_id
}
```

`history.provenance` 按 `ProvenanceId` 返回单次写入或撤销的溯源详情。

## 6 溯源、身份关联与 Git 锚点

### 6.1 溯源

```text
Provenance {
  id,                // ProvenanceId
  operation,         // Write | Undo
  node_id?,
  principal,         // User | Agent | Plugin | Mcp
  provider?,
  model?,
  plugin_id?,
  plugin_version?,
  plugin_command?,
  proposal_id?,      // Write 时指向提案
  undo_of?,          // Undo 时指向原 ProposalId
  run_id?,
  context: [ProvenanceContext],
  approved_by?,
  created_at,
  base_fingerprint?,
  new_fingerprint?,
  status             // Applied | Abandoned | NeedsReview
}

ProvenanceContext {
  path,
  version
}
```

- `Provenance` 的字段语义、`status` 与 `context` 的含义由 core 定义；protocol 只承载 wire 形状。
- 普通写入使用 `operation = Write`；撤销使用 `operation = Undo`，通过 `undo_of` 指向原提案，并产生新的 `Provenance`。
- agent 与 plugin 写入保留对应来源字段；扫描、监听与 Git 触发的 change 没有 provenance。
- 未知溯源返回 `history.provenance_not_found`。

### 6.2 身份关联

```text
IdentityLink {
  from,
  to,
  kind,              // Candidate | Confirmed
  evidence: [IdentityEvidence],
  created_at
}

IdentityEvidence {
  SameFingerprint,
  ServerRename,
  StableId,
  UserConfirmed,
  FsRename
}
```

- 身份关联的候选、确认与证据规则由 core 定义；protocol 只定义 wire 形状。
- `StableId` 保留为兼容枚举值；当前 server 不产生该证据，client 按未知证据忽略。启用稳定标识时另立设计。
- `HistorySummary` 返回以当前路径为 `from` 或 `to` 的关联。

### 6.3 Git 锚点

```text
GitAnchor {
  commit?,
  parent_commits?: [commit],
  author_name?,
  committed_at?,
  branch?,
  worktree_state?   // Clean | Dirty | Unknown
}
```

`GitAnchor` 与 `GitRef` 的字段语义、Git 提交图与文件历史树的映射由 core 定义。作者信息默认只保留姓名。

`GitSnapshot` 是 core/server 的内部输入，不进入 wire；协议只暴露 `GitAnchor` 与 `GitRef`。

## 7 事件、错误与协作

### 7.1 事件

```text
HistoryState {
  Synced,
  Lagged
}
```

`document.changed.history_state` 使用 `HistoryState`；`Lagged` 表示文档快照已更新、历史尚未持久化，历史恢复后只发布 `history.changed`。

```text
history.changed {
  reason,              // Node | Change | Integrate | Ref | Provenance | Identity
  path?,
  node_id?,
  absorbed_node_ids?,
  archived_node_ids?,
  provenance_id?,
  identity_from?,
  identity_to?,
  observed_at
}
```

- `Node`：新建 Active 节点；
- `Change`：Observation 节点新增 change；
- `Integrate`：Commit 封装节点建立、工作区链放弃、旧提交归档导致 Active 视图变化；
- `Ref`：branch、tag 或 HEAD 变化；
- `Provenance`：溯源创建或状态变化，包括撤销产生的溯源；
- `Identity`：身份关联创建或确认；
- scope 为 `workspace`；client 收到后重新读取摘要、树或变更；
- 纯观察与 Git 元数据刷新通过摘要查询体现；
- `document.changed` 使用 document scope，表达文档状态变化。

历史库暂时拒写时，`document.changed` 携带 `history_state = Lagged`；history 查询在 `Reply.warnings` 中返回 `history.lagged`，历史恢复后只发布 `history.changed`。`history.lagged` 是警告，不是错误。

### 7.2 错误

| 错误码 | 场景 | retryable |
| --- | --- | --- |
| `history.not_found` | 路径在历史中缺失 | false |
| `history.node_not_found` | 节点 id 缺失 | false |
| `history.provenance_not_found` | 溯源 id 缺失 | false |
| `history.unavailable` | 历史存储暂时失败 | true |
| `path.rejected` | 路径越界或指向内部状态 | false |
| `permission.denied` | principal 缺少能力 | false |
| `internal` | 未预期错误 | false |

### 7.3 协作

| 域 | 协作方式 |
| --- | --- |
| workspace | 提供扫描结果与去抖变化流；history 记录观察与变更 |
| document | `document.view` 触发观察；`document.changed` 与 `history.changed` 共同刷新界面 |
| write | 审批写入与撤销完成后登记节点与溯源；history 提供 `Provenance` 查询 |
| health | 读取 `last_changed_at`、`GitAnchor` 与生命周期字段，判断过期状态 |
| agent | 读取历史摘要、树、变更与溯源，形成上下文；写入进入 write 域 |
| plugin | 插件提案的溯源通过 write 域记录，history 提供查询 |

跨域流程见 [domain.md](../domain.md)。
