# mdctrl-core 文档

> 文档状态：已确认 · 最后复核：2026-12-09

> Document 是 core 对单篇文档的语义模型，覆盖身份、状态、版本、元数据、标签、生命周期与链接值。

## 1 定位

Document 是 core 的基础领域模型，也是 protocol document 域与 server 投影的语义来源。它把单篇文档的身份、可读性、版本、元数据、标签、生命周期与链接值收拢为可传递的值，供 server 在运行时观察和投影，并供 history、index、write 使用；client 通过 protocol 接收投影结果。

protocol 的 [document 域](../mdctrl-protocol/domain/document.md) 定义请求、回复、事件与错误载荷；server 负责文件读取、路径校验、解析调度与投影；render 负责 Markdown 解析、标题与元数据提取、链接目标提取、大纲与布局；index 维护链接图与反链；history 记录观察与变更；write 处理写入与审批。Document 保存语义摘要与元数据，正文由 server 读取、render 解析，布局与 View 由 render 与 protocol 承载。

[workspace.md](workspace.md) 提供 `DocumentPath` 的路径规则、工作区配置与 `.mdctrl` 本地状态；Document 使用同一套路径规则，并通过 server 传入的观察值更新。

## 2 Document 模型

```text
Document {
  path: DocumentPath,
  state: DocumentState,
  version?: DocumentVersion,
  size?: ByteSize,
  modified_at?: Timestamp,
  metadata: DocumentMetadata,
}
```

| 字段 | 含义 |
| --- | --- |
| `path` | 文档身份，使用 protocol base 的 `DocumentPath` |
| `state` | 当前可读性与存在状态 |
| `version` | 最近一次可读版本，包含指纹与修订号 |
| `size` | 最近一次观察到的大小 |
| `modified_at` | 文件修改时间 |
| `metadata` | 标题、标签、生命周期与 frontmatter |

`path` 是文档身份，实例生命周期内保持不变。重命名产生新的 `DocumentPath`，旧路径与新路径由 history 的 `IdentityLink` 关联；core 不引入稳定的 `DocumentId`。

Document 的约定：

- `state` 与最近一次观察一致；
- `version` 指向最近一次可读内容，缺失版本时沿用上一个可读版本；
- `metadata` 保留最近一次解析结果，读取失败或覆盖缺口期间继续提供上一版摘要；
- `lifecycle` 与 `state` 分开，前者表达团队流程阶段，后者表达当前可读性。

core 提供三类操作：`from_observation` 建立初始状态，`observe` 应用新的观察并更新版本、大小、时间与元数据，`summary` 生成列表与导航使用的摘要。

## 3 状态与生命周期

`DocumentState` 描述文档当前的可读性与存在性：

| 状态 | 含义 |
| --- | --- |
| `Present` | 文档可读取，版本与元数据为当前内容 |
| `Unreadable` | 权限、编码或大小限制导致读取失败 |
| `Unknown` | 扫描覆盖存在缺口，当前状态未知 |
| `Deleted` | 已确认文档缺失 |

状态转换：

| 当前状态 | 观察结果 | 新状态 |
| --- | --- | --- |
| `Present` | 可读，内容变化 | `Present` |
| `Present` | 读取失败 | `Unreadable` |
| `Present` | 确认缺失 | `Deleted` |
| `Present`、`Unreadable`、`Deleted` | 扫描缺口 | `Unknown` |
| `Unreadable` | 可读 | `Present` |
| `Unreadable` | 确认缺失 | `Deleted` |
| `Unknown` | 可读 | `Present` |
| `Unknown` | 读取失败 | `Unreadable` |
| `Unknown` | 确认缺失 | `Deleted` |
| `Deleted` | 可读 | `Present` |
| `Deleted` | 读取失败 | `Unreadable` |

`Unknown` 表示扫描没有覆盖到该路径所在区域，区别于 `Unreadable` 的读取失败与 `Deleted` 的确认缺失。`Unreadable`、`Unknown` 与 `Deleted` 保留最近一次可读的版本与元数据，供列表、历史与诊断使用。

`DocumentLifecycle` 描述文档在团队流程中的阶段：

```text
DocumentLifecycle {
  state: Draft | Review | Confirmed | Archived | Unknown,
  reviewed_at?: Timestamp,
  owner?: String,
}
```

生命周期是写在 frontmatter 中的文档元数据。`state`、`reviewed_at` 与 `owner` 由 User、Agent 或 Plugin 在写入时给定；render 解析原始 frontmatter 并报告格式诊断，core 校验枚举取值并归一化，`Draft`、`Review`、`Confirmed`、`Archived`、`Unknown` 之间的变化由写入方选择。`reviewed_at` 与 `owner` 按写入方提供的值保存。

生命周期随文档内容一起写入：`write.propose` 提交新内容，审批通过后由 server 落盘并生成新的 `DocumentObservation`，Document 在 `observe` 时读取新的生命周期。读取路径是 `document.metadata`，写入路径是 `write` 域；document 域保持只读，生命周期变更沿用同一套版本检查、审批与历史。health 读取 `Archived` 等状态用于检查，状态变化由写入方产生。

## 4 观察与版本

`DocumentObservation` 是 server 交给 core 的观察值，也是 history 记录变更的输入：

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

`source` 取 `InitialScan`、`Reconcile`、`Watch`、`ServerWrite` 或 `Git`，与 history 的变更来源保持一致。`observed_at` 是 server 观察到变化的时间，`modified_at` 是文件系统提供的修改时间，仅作参考。

观察合并规则：

- `Present` 观察携带当前版本、大小、修改时间与元数据，直接替换文档字段；
- `Unreadable`、`Unknown`、`Deleted` 可以省略版本、大小与元数据，Document 保留上一次可读值；
- 恢复可读时替换版本与元数据，并更新状态；
- `source` 与 `observed_at` 交给 history 生成 change 与溯源，Document 自身不保存观察历史。

`DocumentVersion` 来自 protocol base，由 `DocumentFingerprint` 与 `DocumentRevision` 组成。指纹表达内容身份，用于 `exact` 请求与写入基准；修订号由 server 分配，用于排序与展示。Document 只保存最近一次可读版本；精确匹配比较指纹，修订号不跨 server 重启。

server 在读取文件后计算指纹、分配修订号，render 解析 frontmatter 与元数据，server 形成 `DocumentObservation`。history 使用同一观察生成节点与 change；write 使用当前 `DocumentFingerprint` 作为提案基准。写入成功后，server 生成新的观察，Document 同时更新生命周期与标签。

## 5 元数据与标签

### 5.1 元数据

```text
DocumentMetadata {
  title?,
  tags: TagSet,
  lifecycle: DocumentLifecycle,
  frontmatter: Map<String, Value>,
}
```

`title` 优先取 frontmatter 的标题字段，其次取首个标题；render 解析 frontmatter 并提取候选标题，core 保存归一化后的标题。`frontmatter` 保留原始键值，使用 protocol base 的 `Value`，扩展字段与健康规则直接读取。

元数据与文档内容同步：`Present` 观察携带完整元数据；读取失败或覆盖缺口时保留上一版元数据。frontmatter 缺失时标题为空、标签为空、生命周期为 `Unknown`，这些情况属于正常文档状态。

### 5.2 标签

标签描述用户项目内文档的身份，用于 User、Agent 等快速定位。标签来自 frontmatter 的 `tags` 字段，由 User、Agent 或 Plugin 在写入时显式设置；render 提取原始标签字符串，core 依据内置列表与自定义规则分类，不根据路径、标题或内容自动推断，server 应用 `[tags].custom` 注册表并记录诊断。

```text
TagSet {
  builtin: Option<BuiltinTag>,
  custom: [String],
}
```

一篇文档最多一个内置身份标签，自定义标签作补充维度。内置标签由 mdctrl 提供给用户项目的固定词表：

| 标签 | 含义 |
| --- | --- |
| `overview` | README、文档索引、项目或模块总览 |
| `design` | 架构、ADR、RFC、设计提案、路线图 |
| `guide` | 教程、操作指南、上手文档、迁移指南 |
| `reference` | API、CLI、配置、Schema、规范、术语表 |
| `operations` | 部署、运维手册、故障处理、监控、备份恢复 |
| `policy` | 贡献指南、安全政策、行为准则、治理与流程 |
| `release` | Changelog、发布说明、版本与弃用说明 |
| `note` | 会议记录、调研笔记、草稿与杂项 |

标签规则：

- 内置标签为保留名称，自定义标签不能复用；
- frontmatter 出现多个内置标签时，按出现顺序采用第一个，server 记录诊断并忽略其余内置标签；
- 未设置内置标签时 `builtin` 为空，文档仍然有效；
- 自定义标签在共享层 `mdctrl.toml` 的 `[tags].custom` 中注册，未注册标签仍归入 `custom`，workspace 给出提示；
- 自定义标签使用小写 kebab-case，去重后保留；
- 生命周期值与 health findings 不作为标签。

`DocumentMetadata.tags` 与 `DocumentSummary.tags` 使用 `TagSet`；protocol 的 `tags` 载荷按“内置标签在前、自定义标签在后”的字符串列表投影。

## 6 链接值

`DocumentLink` 表达文档中的链接值：

```text
DocumentLink {
  target,
  kind: Document | Resource | External | Unresolved,
  anchor?,
  source_span,
  resolved_path?,
}
```

`target` 保存原始链接目标，`source_span` 指向链接在源文档中的位置。`kind` 是目标解析后的最终分类，不是原始语法分类。

| kind | 成立条件 | resolved_path | anchor |
| --- | --- | --- | --- |
| `Document` | 目标解析为工作区内的 Markdown 文档 | 工作区相对 `DocumentPath` | 解析成功的标题锚点；锚点缺失时降为 `Unresolved` |
| `Resource` | 目标解析为工作区内的非 Markdown 文件，如图片、PDF、附件、数据文件 | 工作区相对资源路径 | 不适用，片段保留在 `target` |
| `External` | 目标为带合法 scheme 的绝对 URL，如 `http:`、`https:`、`mailto:`，或以 `//` 开头的网络路径 | 无 | 不适用，片段保留在 `target` |
| `Unresolved` | 目标缺失、越过工作区、指向目录、指向内部状态、锚点缺失、URL 非法或 scheme 不支持 | 无 | 无 |

解析顺序：

- 绝对 URL 或网络路径优先归为 `External`，server 不访问目标；
- 相对目标先相对文档所在目录解析，再做工作区路径校验；
- 解析到 Markdown 文件归为 `Document`；文档存在但锚点缺失时归为 `Unresolved`；
- 解析到非 Markdown 文件归为 `Resource`；
- 解析到目录、内部状态目录、工作区外路径或缺失文件归为 `Unresolved`；
- 纯锚点链接 `#section` 视为指向当前文档；锚点存在时为 `Document`，否则为 `Unresolved`；
- wiki 链接按同一规则解析，成功为 `Document`，失败为 `Unresolved`。

`anchor` 只用于 `Document`；`resolved_path` 用于 `Document` 与 `Resource`；`Unresolved` 保留原始 `target`，供 health 生成断链结果。标题锚点的生成规则以 render 的 [doc-model.md](../mdctrl-render/doc-model.md#72-大纲与锚点) 为权威；core 只判断锚点是否存在并完成链接分类。

index 只把 `Document` 类型的链接作为文档图与反链的边；`Resource` 与 `External` 记录为出链，`Unresolved` 进入健康检查。View 中的 `ViewLink` 使用同一组 kind 与目标信息，不另建分类。大纲由 render 生成，不属于 Document 的当前状态。

## 7 摘要与列表

`DocumentSummary` 是列表、搜索与导航使用的投影：

```text
DocumentSummary {
  path,
  title?,
  state,
  version?,
  size?,
  modified_at?,
  lifecycle,
  tags: TagSet,
}
```

`Document::summary` 从当前 Document 生成摘要。`size` 与 `modified_at` 未知时省略；`version` 保留上一次可读版本。server 的 workspace store 维护文档清单、扫描覆盖与分页顺序；`document.list` 的请求、回复与扫描摘要字段见 protocol 的 [document 域](../mdctrl-protocol/domain/document.md)。

列表包含 `Present`、`Unreadable` 与 `Unknown` 文档；`Deleted` 文档通过变更事件与历史表达。搜索结果与 TUI 文件树使用同一摘要，标签用于分组与过滤。

## 8 错误

Document 的错误条件。错误码、retryable 与 wire 字段以 protocol 为准；本节只列出 core 的触发条件与映射：

| 条件 | 错误码 |
| --- | --- |
| 文档缺失或已删除 | `document.not_found` |
| 读取失败 | `document.unreadable` |
| 扫描覆盖缺口 | `document.state_unknown` |
| `exact` 请求的版本未命中当前指纹 | `document.version_mismatch` |
| 路径越界或指向内部状态 | `path.rejected` |
| 未预期内部错误 | `internal` |

元数据缺失、生命周期非法或标签未注册不产生错误：生命周期转为 `Unknown`，标签保留在 `custom` 并给出提示。`permission.denied` 由 server 的 policy 产生，不进入 core 的 `DocumentError`。`document.md` 说明这些条件的触发位置；`error.md` 汇总 `DocumentError`、错误码映射与 `ErrorReport`，错误契约以 protocol 为准。

## 9 与 protocol、server、render、history、index、write 的分工

| 内容 | 归属 |
| --- | --- |
| Document 身份、状态、版本、元数据、标签、生命周期、链接值 | core |
| 请求、回复、事件、错误载荷 | protocol |
| 文件读取、路径校验、观察生成、投影 | server |
| Markdown 解析、标题/元数据/标签/链接提取、大纲、布局与 View | render |
| 观察历史、DAG、变更与溯源 | history |
| 链接图与反链 | index |
| 写入基准与提案 | write |

投影关系：`DocumentState`、`DocumentLifecycle`、`DocumentLink` 保持同名枚举/结构；`TagSet` 投影为“内置在前、自定义在后”的扁平 `tags`；`DocumentSummary` 投影为 protocol 摘要字段。core 的 `DocumentMetadata` 是领域模型，protocol 的 `DocumentMetadata` 是“摘要 + frontmatter”载荷，两者同名但职责不同。

protocol 的 document 域保留请求、回复、事件、错误码与 View 引用；状态、元数据、标签、生命周期与链接值的语义由本文定义，server 负责投影。workspace 提供路径规则、配置与 `[tags].custom` 注册表，Document 使用同一 `DocumentPath` 与工作区配置。

client 通过 `document.view`、`document.metadata`、`document.outline`、`document.links` 与 `document.backlinks` 使用 Document 数据；View 的行模型与样式由 render 与 protocol 负责。
