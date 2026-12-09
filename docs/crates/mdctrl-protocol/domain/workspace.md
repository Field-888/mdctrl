# mdctrl-protocol 工作区

> 文档状态：已确认 · 最后复核：2026-12-09

> workspace 定义工作区状态、配置契约、服务原语、事件与错误。

## 1 定位

workspace 是基础状态域，定义工作区状态、配置、身份、路径契约与扫描摘要的 wire 载荷。普通会话对外提供 `workspace.status`、`workspace.config.get` 与 `workspace.config.set`，并发布 `workspace.config_changed` 与 `workspace.scan_updated`。

workspace 使用 [base.md](../base.md) 的标识、版本、时间、错误与通用值，使用 [runtime.md](../runtime.md) 的控制原语与会话语义。文档解析、索引、健康、写入、媒体、Agent 与插件由对应域负责。

`.mdctrl` 布局与配置语义见 core 的 [workspace.md](../../mdctrl-core/workspace.md)；锁、扫描、端点与持久化实现见 server 文档。`mdctrl init` 是 CLI/TUI 的显式初始化入口，由 server 在会话建立前完成，不作为服务原语。

## 2 工作区状态与初始化

工作区根发现、状态转换、`.mdctrl` 布局与配置键语义由 core 的 [workspace.md](../../mdctrl-core/workspace.md) 定义；本地状态持久化、锁、扫描与端点由 server 文档定义。protocol 只定义 wire 枚举、初始化入口与握手前置条件。

```text
WorkspaceState {
  Ready,
  SharedOnly,
  LocalOnly,
  Migrating,
  Error
}
```

`WorkspaceState` 是 wire 枚举，取值与 core 的 `WorkspaceState` 保持一致，不额外引入 `Uninitialized`；各状态的进入条件与转换由 core 定义。

`mdctrl init` 的初始化流程、创建项、幂等、嵌套工作区与迁移规则见 core 与 server 文档。`runtime.hello` 按 `WorkspaceState` 返回对应结果：`Ready` 与 `LocalOnly` 进入会话；`SharedOnly` 与 `Migrating` 在握手前完成补全或迁移；`Error`、`workspace.not_found` 与 `workspace.not_initialized` 返回错误并关闭会话。

## 3 工作区身份与路径

`WorkspaceId` 由 server 分配，按不透明字符串精确比较；其稳定性与生命周期由 core 定义。它用于会话与缓存的工作区身份校验。`WorkspaceSchemaVersion` 表达工作区状态结构版本；schema 较新时返回 `workspace.schema_unsupported`。

runtime 握手的 `WorkspaceInfo` 使用 `WorkspaceId` 与 `WorkspaceSchemaVersion`。`workspace.status` 同时返回这两个值。

协议使用工作区相对 `DocumentPath`；绝对路径在 server 内部解析。路径的词法规则由 core 定义，server 负责文件系统规范化、符号链接解析与最终校验；越界或指向内部状态时返回 `path.rejected`。`DocumentPath` 的合法形式由 base 定义。

## 4 配置载荷

配置层、优先级、键含义与校验规则由 core 的 [workspace.md](../../mdctrl-core/workspace.md#7-配置模型) 定义；protocol 定义 `ConfigView`、`ConfigSetRequest`、`ConfigSetResult`、`ConfigFingerprint` 与配置错误。配置载荷的分区由 core 配置模型决定，protocol 只承载各分区的值。

`workspace.config.get` 返回有效配置、来源层与每层 `ConfigFingerprint`；凭据只返回引用名。

`workspace.config.set` 是 CLI 与 TUI 共用的配置修改入口：

- `layer` 显式指定 `Shared` 或 `Local`。
- `changes` 使用 `Set` 与 `Unset` 表达单个键的修改；数组与表按整体替换。
- `dry_run` 完成解析、校验与差异生成，返回结果并保留文件。
- `base_fingerprint` 使用 `ConfigFingerprint`，用于乐观并发；提供时与当前文件指纹比较，不同返回 `workspace.config_conflict`；省略时按当前文件写入。
- 本地层写入团队语义键返回 `workspace.config_forbidden`；共享层写入凭据返回 `workspace.config_forbidden`。
- 写入采用全量校验与原子替换；写后重新加载失败时恢复原内容并返回错误。
- `plugin.install` 与 `plugin.remove` 修改 `mdctrl.toml` 时复用本条写入路径、指纹冲突检查与 `workspace.config_changed` 事件。
- 成功后发布 `workspace.config_changed`，client 重新读取配置。

## 5 服务原语

| 原语 | access | execution | 作用 | policy |
| --- | --- | --- | --- | --- |
| `workspace.status` | `Read` | `Unary` | 返回工作区状态、配置摘要、扫描摘要与锁信息 | `workspace.read` |
| `workspace.config.get` | `Read` | `Unary` | 返回有效配置、来源层与 `ConfigFingerprint` | User |
| `workspace.config.set` | `Write` | `Unary` | 修改共享层或本地层配置 | User |

`workspace.status` 返回：

```text
WorkspaceStatus {
  workspace_id,
  schema_version,
  state: WorkspaceState,
  display_name,
  config_summary: { sections, warnings },
  scan_summary,
  lock?
}
```

`ScanSummary` 描述扫描状态与覆盖完整性：

```text
ScanSummary {
  state,              // Scanning | Ready | Incomplete | Error
  complete,
  documents,
  failed_regions: [{ path, reason: CoverageReason }],
  updated_at
}
```

`ScanSummary` 表示工作区扫描覆盖；`IndexCoverage` 由 [index.md](index.md#3-状态任务与版本) 定义，表示索引数据质量。两者使用同一组 `CoverageReason`，但描述不同对象，不合并为一个类型。

`LockInfo` 描述当前工作区持有者：

```text
LockInfo {
  pid,
  mode,               // Embedded | Daemon
  started_at,
  protocol_version
}
```

`workspace.config.get` 返回：

```text
ConfigView {
  effective,
  layers: [{ layer, fingerprint: ConfigFingerprint, values }],
  warnings
}
```

`workspace.config.set` 请求与结果：

```text
ConfigSetRequest {
  layer: Shared | Local,
  changes: [ConfigChange],
  base_fingerprint?: ConfigFingerprint,
  dry_run?
}

ConfigChange {
  path,
  op: Set | Unset,
  value?
}

ConfigSetResult {
  layer,
  changed_paths,
  fingerprint: ConfigFingerprint,
  diff?,
  warnings
}
```

`Set` 携带 `value`；`Unset` 省略 `value`。`path` 使用点分隔的 TOML 键路径；同一请求内同一路径只出现一次。`workspace.status` 的配置摘要与锁信息用于诊断；`workspace.config.set` 的校验、冲突与差异语义在第 4 节定义。

## 6 事件与错误

事件：

```text
workspace.config_changed   { layer, sections, changed_paths, effective_at }
workspace.scan_updated     { complete, documents, failed_regions, updated_at }
```

`workspace.config_changed` 在配置写入成功或运行中配置变更生效后发布；`workspace.scan_updated` 在扫描完成或覆盖状态变化后发布。client 收到事件后按需重新读取状态或配置。

错误：

| 错误码 | 场景 | retryable |
| --- | --- | --- |
| `workspace.not_found` | 未找到根标记 | false |
| `workspace.not_initialized` | 找到根标记但初始化未完成 | false |
| `workspace.locked` | 锁被其他 server 持有且端点缺失 | true |
| `workspace.config_invalid` | 配置解析或类型错误 | false |
| `workspace.config_conflict` | `base_fingerprint` 与当前文件不同 | true |
| `workspace.config_forbidden` | 本地层写入团队键，或共享层写入凭据 | false |
| `workspace.schema_unsupported` | 本地 schema 较新 | false |
| `workspace.schema_migration_failed` | 迁移失败 | false |
| `workspace.state_invalid` | 工作区状态损坏 | false |
| `workspace.not_writable` | 工作区状态或配置写入失败 | false |
| `path.rejected` | 路径越界或指向内部状态 | false |
| `permission.denied` | principal 缺少能力 | false |
| `internal` | 未预期错误 | false |

`workspace.locked` 的错误详情携带 `LockInfo`。

## 7 相关域

- server 的 workspace store 向 document、history、index、health 提供文档清单、扫描摘要、变化流与路径校验。
- server 为 write 提供路径校验与原子写原语；提案、差异、审批与版本检查由 write 域定义。
- media 通过 server 的受控资源访问读取本地图片；media 负责资源生成、缓存、读取与降级，workspace store 提供本地变化监听。
- agent 与 plugin 通过服务原语访问文档；路径由 server 校验。provider 与插件配置由 workspace 与 external port 管理。
- Git 根与元数据由 history 提供；workspace 扫描排除 `.git/`。
- 跨域流程见 [domain.md](../domain.md)。
