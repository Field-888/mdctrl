# mdctrl-protocol 文档

> 文档状态：已确认 · 最后复核：2026-12-09

> document 定义文档身份、状态、摘要、列表、查看、大纲、链接与反链。

## 1 定位

document 是基础状态域，负责文档身份、元数据、摘要、列表、查看请求、大纲、出链与反链的 wire 载荷。它向 CLI、TUI、plugin 与 MCP 提供只读服务原语；文档写入进入 write 域。

| 内容 | 归属 |
| --- | --- |
| 请求、回复、事件、错误码、DTO 字段 | protocol |
| `DocumentState`、`DocumentLifecycle`、`TagSet`、`DocumentLink` 语义 | core |
| 文件读取、解析调度、观察生成、协议投影 | server |
| Markdown 解析、元数据/链接提取、大纲、布局与 View | render |
| 链接图与反链 | index |
| 写入提案与审批 | write |

document 使用 [base.md](../base.md) 的标识、版本、时间、范围、错误与通用值，使用 [runtime.md](../runtime.md) 的控制原语与会话语义。View 的载荷与失效由 [view.md](view.md) 定义；领域语义以 core 的 [document.md](../../mdctrl-core/document.md) 为准。

## 2 身份与版本

文档身份使用 base 的 `DocumentPath`：工作区相对、UTF-8、`/` 分隔。绝对路径由 workspace 解析，协议使用相对路径。

`DocumentVersion` 由 `DocumentFingerprint` 与 `DocumentRevision` 组成：

- `DocumentFingerprint` 表达内容身份，用于 `exact` 匹配与写入基准；
- `DocumentRevision` 是 server 维护的单调序号，用于排序与展示。

`document.list`、`document.metadata`、`document.outline` 与 `document.view` 返回 `DocumentVersion`。`document.links` 与 `document.backlinks` 返回 `IndexVersion`，标注链接图基于哪一版索引。

`document.view` 的请求可以携带可选 `version`：

- 省略 `version`：按 latest 返回当前版本；
- 携带 `version`：按 exact 匹配当前指纹；比较只使用 `DocumentFingerprint`，`DocumentRevision` 不参与。匹配失败返回 `document.version_mismatch`，错误详情携带当前 `DocumentVersion`。

`generation` 由 client 维护，放在请求元数据中，server 在响应中回传。

## 3 状态、摘要与元数据

`DocumentState` 与 `DocumentLifecycle` 的语义、状态转换、frontmatter 解析与标签分类由 core 的 [document.md](../../mdctrl-core/document.md) 定义；protocol 保留 wire 枚举与字段。

```text
DocumentState {
  Present,
  Unreadable,
  Unknown,
  Deleted
}

DocumentLifecycle {
  state,        // Draft | Review | Confirmed | Archived | Unknown
  reviewed_at?,
  owner?
}

DocumentSummary {
  path,
  title?,
  state,
  version?,          // 最后一次可读版本
  size?,
  modified_at?,
  lifecycle,
  tags: [String]
}

DocumentMetadata {
  summary,
  frontmatter: Map<String, Value>
}
```

protocol 的 `DocumentMetadata` 是“摘要 + frontmatter”载荷，不是 core 的 `DocumentMetadata` 模型。`DocumentSummary` 的 `version`、`size`、`modified_at` 可以缺省；未知值省略，已知值保留，客户端据此区分“0 字节”和“大小未知”。

`tags` 是 `TagSet` 的扁平投影，内置标签在前、自定义标签在后；标签分类、frontmatter 解析与生命周期语义见 core 的 [document.md](../../mdctrl-core/document.md)。`lifecycle` 只读，写入通过 `write.propose`，不新增 lifecycle set 原语。

## 4 文档列表

`document.list` 用于文件树与目录浏览，返回分页摘要：

```text
DocumentListRequest {
  prefix?,
  page: PageRequest
}

DocumentListReply {
  documents: [DocumentSummary],
  page: PageInfo,
  scan_complete,
  scan_updated_at
}
```

- `prefix` 表示目录或路径前缀；省略时从工作区根开始。
- `page` 使用 base 的 `PageRequest` 与 `PageInfo`。
- `scan_complete` 与 `scan_updated_at` 来自 workspace 的扫描摘要；扫描覆盖存在缺口时，列表仍返回已知文档，client 据此提示结果覆盖有限。
- 列表包含 `Present`、`Unreadable` 与 `Unknown` 状态的文档；`Deleted` 文档通过变更事件与历史记录表达。

## 5 打开与查看

`document.view` 是打开与阅读的主原语：

```text
DocumentViewRequest {
  path,
  viewport,
  version?,
  theme_mode?,
  source_position?,
  source_span?
}
```

- `viewport` 使用 base 的 `Viewport`，包含布局行起点、高度与终端宽度；宽度以 Cell 为单位。
- `version` 省略时按 latest 返回；携带时按 exact 匹配。
- `theme_mode` 影响媒体资源与主题相关布局。
- `source_position` 与 `source_span` 可选，用于从搜索命中、诊断或链接跳转定位；二者最多提供一个，同时提供返回 `protocol.invalid_message`。server 使用 `SourceIndex` 找到包含该位置的布局行，调整视口起点并返回包含命中的 View。
- 响应中的 `View.viewport.start_line` 是 server 实际选择的值，client 以响应为准，不自行计算布局行。源码列按 Unicode 标量计数，区间结束端为开后。

响应返回 view 域定义的 `View`，其中包含文档路径、`DocumentVersion`、布局行、样式、媒体占位与诊断。`document.view` 成功后记录最近观察，由 history 保存观察记录；`document.metadata`、`document.outline`、`document.links` 与 `document.backlinks` 保持只读。

`document.view` 的错误：

- 路径越界：`path.rejected`；
- 文档缺失：`document.not_found`；
- 文档读取失败：`document.unreadable`；
- 扫描状态未知：`document.state_unknown`；
- 同时提供 `source_position` 与 `source_span`：`protocol.invalid_message`；
- exact 版本匹配失败：`document.version_mismatch`，错误详情携带当前 `DocumentVersion`。

## 6 大纲、链接与反链

大纲：

```text
DocumentOutline {
  version,
  nodes: [OutlineNode]
}

OutlineNode {
  level,
  title,
  anchor: AnchorId,
  block_id?,
  source_span
}
```

大纲按文档顺序排列，client 按 `level` 组装树。`block_id` 用于块级跳转，由 server 从 render 的 `BlockId` 投影。`anchor` 的生成规则以 render 的 [doc-model.md](../../mdctrl-render/doc-model.md#72-大纲与锚点) 为权威；core 的链接分类引用同一结果。

出链：

```text
DocumentLinks {
  links: [DocumentLink],
  page: PageInfo,
  index_version
}

DocumentLink {
  target,
  kind,          // Document | Resource | External | Unresolved
  anchor?: AnchorId,
  source_span,
  resolved_path?
}
```

反链：

```text
DocumentBacklinks {
  backlinks: [Backlink],
  page: PageInfo,
  index_version
}

Backlink {
  source,
  source_span,
  anchor?: AnchorId
}
```

`kind` 使用 `Document`、`Resource`、`External`、`Unresolved` 四类；解析顺序与分类条件见 core 的 [document.md](../../mdctrl-core/document.md#6-链接值)，标题锚点生成规则见 render 的 [doc-model.md](../../mdctrl-render/doc-model.md#72-大纲与锚点)。protocol 只规定字段：`resolved_path` 用于 `Document` 与 `Resource`，`anchor` 只用于 `Document`，`Unresolved` 保留原始 `target`。`target` 过长时由 server 截短并以 `…` 结尾，规则见 [search-links.md](../../../MVP1/design/server/search-links.md#53-查询)。`IndexVersion` 标注链接图版本。

## 7 事件与错误

文档变更事件：

```text
document.changed {
  path,
  version?,
  state,
  reason,        // Created | Modified | Deleted | Unreadable | Restored | Merged
  history_state, // HistoryState: Synced | Lagged
  changed_at
}
```

事件 scope 为 `document(path)`，在 workspace 确认新快照后发布；正常情况下 history 已同步，历史库暂时拒写时为 `Lagged`，但不能因此阻塞阅读端与索引刷新。历史恢复补记时只发布 `history.changed`，不再推进文档版本。历史滞后时，history 查询在 `Reply.warnings` 中返回 `history.lagged`；它与表示存储失败的 `history.unavailable` 错误区分。client 收到后重新读取 `document.list`、`document.metadata`、`document.view`、大纲或链接结果；View 与链接结果的刷新由各自版本字段约束。

错误：

| 错误码 | 场景 | retryable |
| --- | --- | --- |
| `document.not_found` | 文档缺失 | false |
| `document.unreadable` | 权限、编码或大小限制导致读取失败 | false |
| `document.state_unknown` | 扫描覆盖存在缺口，状态未知 | true |
| `document.version_mismatch` | exact 请求的版本未命中当前指纹 | false |
| `path.rejected` | 路径越界或指向内部状态 | false |
| `permission.denied` | principal 缺少能力 | false |
| `internal` | 未预期错误 | false |

`document.links` 与 `document.backlinks` 依赖 index；索引缺失或暂时失败时返回 index 域的 `index.unavailable`。

## 8 与其他域的协作

| 域 | 协作方式 |
| --- | --- |
| workspace | server 的 workspace store 提供文档清单、快照、扫描摘要与路径校验；document 生成摘要、列表与 View 请求 |
| history | 维护文档版本、观察记录与变更溯源；document 暴露版本与 `document.changed` |
| index | 提供链接图、反链与 `IndexVersion`；document 提供出链与反链结果 |
| view | 定义 `View` 载荷、布局行、样式、媒体占位与诊断 |
| write | 使用 `DocumentVersion` 与指纹作为写入基准；提案、差异、审批与写入由 write 域定义 |
| health | 读取文档元数据与链接结果，生成断链、过期与元数据检查 |
| search | 搜索命中通过 `document.view` 打开；文件名查找由 search 域负责 |
| media | 提供媒体资源、`media.read`、就绪/失败事件与降级；View 承载占位、实际尺寸与降级 |
| agent / plugin | 通过 document 原语读取文档、元数据、大纲与链接；写入进入 write 域 |

跨域流程见 [domain.md](../domain.md)。
