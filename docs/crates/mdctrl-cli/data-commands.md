# 数据命令

> 文档状态：已确认 · 最后复核：2026-12-17

> `check` 与 `index` 是 CI 的主要接口：规则与索引由 server 拥有，CLI 只定义调用与输出契约。

**相关文档**：[mdctrl-cli](README.md) · [输出](output.md) · [命令组合](commands.md) · [mdctrl-tui 搜索、健康与跳转](../mdctrl-tui/search-health.md) · [protocol health](../mdctrl-protocol/domain/health.md) · [protocol index](../mdctrl-protocol/domain/index.md) · [protocol search](../mdctrl-protocol/domain/search.md) · [protocol runtime](../mdctrl-protocol/runtime.md) · [core error](../mdctrl-core/error.md)

## 1 职责归属

| 能力 | 所有者 | 说明 |
| --- | --- | --- |
| 健康规则与判定 | server 的 health service | `ylgd0915` 提供规则与结果模型 |
| 索引构建、分词与排序 | server 的 index service | `ylgd0915` 提供索引语义 |
| 命令解析与参数校验 | `mdctrl-cli` | 本文定义 |
| 结果序列化与退出码 | `mdctrl-cli` | 本文定义 |
| 结果展示 | CLI 与 TUI | 共享字段语义 |

CLI 不复制规则，也不在客户端重算严重度。字段名、枚举与排序以 protocol 定稿为准；CLI 信封与退出码由本目录定义。

## 2 `check`

### 2.1 用法

```text
mdctrl check [paths...] [选项]

选项
  --rule <id>          限制规则，可重复
  --severity <level>   只过滤 findings 展示：error | warning | info
  --fail-on <level>    达到该级别时退出码为 5：error | warning | info | never
  --allow-partial      允许不完整检查按成功结束；默认不完整返回 4
  --json               结构化输出
  --no-color           禁用颜色
  --quiet              人类可读模式仅输出摘要；结构化模式保留完整字段
```

默认：

- 范围为整个工作区；
- 展示所有级别；
- `--severity` 只影响 `findings` 展示与分页，`summary`、`coverage` 与 `--fail-on` 使用完整结果；
- `--fail-on warning`；
- 检查覆盖不完整时默认 `ok=false`、`error.code=check.incomplete`、退出码 4，保留已检查部分的结果；`--allow-partial` 允许 `ok=true` 并按 findings 取 0 或 5，且保留 `coverage.complete=false`；
- 人类可读输出，非 TTY 时无色。

### 2.2 规则集合

| 规则 id | 严重度 | 含义 |
| --- | --- | --- |
| `broken-link` | error | 内部链接指向缺失文档、缺失锚点，或越出工作区/指向内部状态 |
| `orphan` | info | 入链来源为空，且入口文档列表未覆盖该路径 |
| `stale` | warning | 最近复核、最近变更或最近提交超过配置周期 |
| `missing-metadata` | warning | 缺少配置要求的 frontmatter 字段（存在但为空视为缺失） |

规则 id、默认严重度与报告字段以 [protocol health](../mdctrl-protocol/domain/health.md) 为准，参数来自 `[health]` 配置，不在命令行重复定义。

### 2.3 结果模型

```json
{
  "schema_version": 1,
  "command": "check",
  "ok": true,
  "data": {
    "scope": { "paths": ["docs"], "rules": null, "severity": null },
    "index_version": 3,
    "index_coverage": {
      "complete": true,
      "failed_regions": [],
      "updated_at": "2026-12-15T08:30:00Z"
    },
    "coverage": {
      "complete": true,
      "checked_documents": 42,
      "unchecked": []
    },
    "summary": {
      "documents": 42,
      "findings": 3,
      "truncated": true,
      "by_severity": { "error": 1, "warning": 2, "info": 0 },
      "by_rule": { "broken-link": 1, "missing-metadata": 2 }
    },
    "findings": [
      {
        "id": "broken-link:docs/architecture.md:128:5:docs/missing.md",
        "rule": "broken-link",
        "severity": "error",
        "path": "docs/architecture.md",
        "source_span": {
          "start": { "line": 128, "column": 5 },
          "end": { "line": 128, "column": 31 }
        },
        "message": "link target not found: docs/missing.md",
        "target": "docs/missing.md",
        "related": []
      }
    ],
    "page": { "truncated": true, "total": 3 },
    "git_available": true,
    "checked_at": "2026-12-15T08:30:00Z"
  },
  "error": null,
  "warnings": []
}
```

字段规则：

- `ok` 表示 CLI 命令结果；执行成功且覆盖完整时 `ok=true`、`error=null`；达到 `--fail-on` 阈值返回 5，否则返回 0；
- 检查覆盖不完整时默认 `ok=false`、`error.code=check.incomplete`、退出码 4，`data` 仍保留已检查部分的结果；使用 `--allow-partial` 时 `ok=true`，退出码按发现问题的严重度取 0 或 5，`coverage.complete=false`；
- `data` 字段对应 protocol `HealthReport`；`scope` 回显请求的路径、规则与严重度过滤；
- `coverage.complete` 表示本次检查是否覆盖了请求范围；目录无法枚举、文档无法读取或规则无法判定时为 `false`；
- `coverage.unchecked` 列出未检查的路径、规则与原因，例如 `{ "path": "docs/private", "reason": "permission_denied" }`；原因取 `CoverageReason` 的稳定 wire 值：`permission_denied`、`read_failed`、`rule_unavailable`、`history_lagged`、`index_unavailable`（Rust 枚举变体为 PascalCase）；未知目录中的文档数保持未知，不计入 `summary.documents`；
- `index_coverage` 表示索引数据质量，与本次检查 `coverage` 分开；`index_version` 标注本次报告基于的索引版本；`git_available` 表示 `stale` 是否使用 Git 时间；`checked_at` 是本次检查时间；
- `findings` 按严重度降序、路径升序、`source_span.start` 行号/列号升序、`id` 升序排列；
- `findings` 受 `--severity` 过滤；是否发生过滤由 `scope.severity` 表达，不新增重复字段；
- `path` 为工作区相对 `DocumentPath`；
- `source_span` 使用 1-based 行号与列号，列按 Unicode 标量计数，结束端开后；没有源码位置时省略；
- `target` 仅链接类规则使用；`related` 列出相关文档，供跳转与详情使用；
- `summary` 只统计已检查文档，始终包含未过滤的完整计数；`--severity` 不改变 `summary` 或 `coverage`；`summary.truncated` 与 `page.truncated` 只表示列表截断，不表示检查覆盖不完整。

### 2.4 退出码

| 条件 | 退出码 |
| --- | --- |
| 无达到阈值的问题 | 0 |
| 达到 `--fail-on` 阈值 | 5 |
| 执行失败（`protocol.*` / `internal` 等） | 1 |
| 工作区或配置错误（`workspace.*`、`path.rejected`） | 3 |
| 检查覆盖不完整（默认，`error.code=check.incomplete`） | 4 |
| 索引或数据不可用（`index.unavailable`、`document.state_unknown` 等） | 4 |

`--fail-on never` 只关闭发现问题的严重度阈值；检查覆盖不完整时仍默认返回 4，除非使用 `--allow-partial`。

### 2.5 人类可读输出

```text
error   docs/architecture.md:128  broken-link
        link target not found: docs/missing.md
warning docs/devPlan.md:42        stale
        last reviewed 120 days ago

3 findings (1 error, 2 warnings)
```

规则：

- 每个问题两行：位置摘要（从 `source_span` 派生的 `path:line:column`）与消息；
- 末尾输出汇总，并说明已检查文档数、覆盖范围与未检查原因；
- `--quiet` 在人类可读模式下只输出汇总；结构化模式保留完整字段；
- 只有完整检查且无发现时输出“未发现问题”；
- 过滤后无结果时输出“当前筛选无结果”，同时保留完整汇总；
- 覆盖不完整时输出“检查未完成”与未检查范围，不能显示“未发现问题”。

## 3 `index`

### 3.1 子命令

```text
mdctrl index status [--json]
mdctrl index update [paths...] [--json | --json-stream]
mdctrl index rebuild [--json | --json-stream] [--yes]
```

| 子命令 | 行为 | 是否修改索引 |
| --- | --- | --- |
| `status` | 调用 `index.status`，报告索引元数据 | 否 |
| `update` | 调用 `index.update(paths?)`，增量更新，未变化文档跳过 | 是 |
| `rebuild` | 调用 `index.rebuild()`，保留旧索引，临时构建后原子替换 | 是 |

`index.update` 的 `paths` 是确切文档路径列表；省略时对账整个工作区，索引缺失时执行全量构建。`index.update` 与 `index.rebuild` 返回 `Accepted { job_id }`，CLI 通过 `runtime.job.*` 事件与 `runtime.job.status` 等待 Job 终态，终态结果为 `IndexJobResult`。

### 3.2 状态模型

```json
{
  "schema_version": 1,
  "command": "index.status",
  "ok": true,
  "data": {
    "state": "ready",
    "index_version": 3,
    "documents": 42,
    "updated_at": "2026-12-15T08:30:00Z",
    "coverage": {
      "complete": true,
      "failed_regions": [],
      "updated_at": "2026-12-15T08:30:00Z"
    },
    "last_error": null
  },
  "error": null,
  "warnings": []
}
```

`state` 表示当前可读索引的状态；`task` 是可选字段，省略表示没有进行中的索引任务。Rust 枚举类型使用 PascalCase，下列 wire 取值为 `snake_case`：

| 字段 | wire 取值 | 含义 |
| --- | --- | --- |
| `state` | `missing` | 没有可用索引 |
| `state` | `ready` | 有可用索引 |
| `state` | `stale` | 可用索引落后于工作区；覆盖缺口由 `coverage.complete` 表达 |
| `state` | `error` | 没有可用索引，且最近一次构建失败 |
| `task?` | `building` | 首次构建 |
| `task?` | `rebuilding` | 保留旧索引的全量重建 |
| `task?` | `updating` | 增量更新 |

`task` 包含 `kind`、`job_id` 与 `progress: { done, total?, phase? }`；旧索引可读时，`state` 保持 `ready` 或 `stale`，同时通过 `task` 展示构建或更新。

状态组合示例：

| 场景 | `state` | `task.kind` | 查询行为 |
| --- | --- | --- | --- |
| 首次构建 | `missing` | `building` | 返回 `index.unavailable`；`document.list` 文件树可用 |
| 带旧库重建 | `ready` / `stale` | `rebuilding` | 查询读取旧版本并标记索引滞后；返回旧 `IndexVersion` |
| 增量更新 | `ready` / `stale` | `updating` | 旧索引继续服务查询；更新完成后发布 `index.updated` |
| 重建失败且旧库可用 | `ready` / `stale` | 省略 | 继续使用旧索引，`last_error` 记录原因 |
| 重建失败且无旧库 | `error` | 省略 | 全文与 `search.find` 不可用；`document.list` 文件树可用 |

### 3.3 更新与重建

- `update` 只处理自上次索引后变化的文档；`document.changed.history_state = lagged` 不阻塞索引更新；
- `rebuild` 保留现有索引，在独立临时位置全量构建并校验，成功后原子切换并发布 `index.updated`；
- 构建失败时继续使用旧索引，记录 `last_error` 并发布 `index.failed`；无旧库可读时返回 `index.unavailable`；
- 旧索引在切换成功前始终可读，构建期间读取方不会看到半成品；
- 并发更新由 server 内部索引任务状态串行化：默认非阻塞，已有任务时立即返回 `index.busy`（退出码 4），不排队等待；
- `.mdctrl/lock` 只保证每个工作区一个 server，daemon 运行期间持续持有，不用于索引任务互斥；embedded 与 daemon 均由 server 内部任务状态判断冲突。

### 3.4 进度与流式输出

默认：人类可读模式在 stdout 输出可读结果，`--json` 在 stdout 输出单个信封；进度写入 stderr，可被 `--quiet` 抑制。

`--json-stream` 时 stdout 使用 NDJSON：

```json
{"schema_version":1,"command":"index.update","type":"progress","job_id":"job-1","data":{"done":12,"total":42,"message":"scan"},"error":null}
{"schema_version":1,"command":"index.update","type":"progress","job_id":"job-1","data":{"done":30,"total":42,"message":"index"},"error":null}
{"schema_version":1,"command":"index.update","type":"summary","job_id":"job-1","data":{"state":"ready","index_version":4,"updated":30,"skipped":12,"errors":0,"coverage":{"complete":true,"failed_regions":[],"updated_at":"2026-12-15T08:32:00Z"}},"error":null}
```

规则：

- `--json-stream` 仅适用于 `index update` 与 `index rebuild`；
- 每行包含 `schema_version`、`command`、`type`、`job_id`（可用时）、`data`、`error`；
- `progress` 对应 `runtime.job.progress`，`summary` 对应 Job 终态与 `IndexJobResult`；
- 最后一行必须是 `summary` 或 `error`；
- 未使用 `--json-stream` 时不输出 NDJSON，`--json` 始终是单个信封；
- 进度不改变退出码。

### 3.5 退出码

| 条件 | 退出码 |
| --- | --- |
| 成功 | 0 |
| 构建或写入失败（`index.failed`、`internal` 等） | 1 |
| 参数错误 | 2 |
| 工作区错误（`workspace.*`、`path.rejected`） | 3 |
| 索引不可用或已有构建（`index.unavailable`、`index.busy`） | 4 |

## 4 机器契约

- `schema_version` 与命令名固定；
- 字段集合与类型由协议类型决定；CLI 不重新命名协议字段，`error.code` 映射 `ErrorInfo.code`；
- 新增字段不改变既有字段语义；
- 枚举值新增视为兼容，移除视为不兼容；
- 排序规则属于契约，脚本可以依赖；
- 时间统一 RFC 3339 UTC；
- 计数与行号使用整数；源码位置使用 `source_span`，不新增平行行列字段；
- 文本消息不保证稳定，脚本应使用 `rule`、`severity`、`code`、`state` 与 `task`。

## 5 CI 用法

```bash
# 建立或更新索引
mdctrl index update --json

# 健康检查，warning 及以上阻断
mdctrl check --json --fail-on warning

# 只生成报告，不阻断
mdctrl check --json --fail-on never > report.json

# 检查指定目录
mdctrl check docs/crates --severity error
```

CI 建议：

- 先确认 `index status`，避免索引缺失导致误判；
- 将 JSON 结果归档为构建产物；
- 依据退出码分支，不解析人类可读文本；
- 大型仓库使用路径范围限制检查时间。

## 6 性能与边界

- server 持有文档快照、health 证据与索引状态，CLI 不直接读取工作区文件或重算规则；
- 超大结果集只输出当前页，`summary` 保留完整计数，`page.truncated` 与 `summary.truncated` 分别表达分页与列表截断；
- 索引用后台 Job 构建，CLI 等待 Job 终态并展示进度；
- 路径范围限制在请求的 `paths` / `path` 前缀内；
- 外部渲染与网络不在数据命令中发生。

## 7 与 TUI 的一致性

- TUI 健康面板与 `check` 使用同一 `HealthReport`、规则、严重度与 `coverage`；
- TUI 搜索结果与 `search` 使用同一索引、`IndexVersion` 与排序；
- CLI 信封是输出层，核心字段来自 protocol 类型，不是 TUI 展示字段的另一套模型；
- 两边对空结果、覆盖、错误分类与截断策略保持相同约定。

## 8 测试关注点

- 四条规则的判定、排序、`source_span` 与 `id` 稳定性；
- `--fail-on` 各档位的退出码与 `check.incomplete`；
- `--json` 信封、`source_span`、`coverage` / `index_coverage` 与 `schema_version`；
- 索引 `state` 与可选 `task` 的组合及迁移； `index.update` / `index.rebuild` 的 Job 流程；
- 构建失败保留旧索引与 `index.failed`；`index.busy` 并发拒绝；
- NDJSON 流的最后一行与 `IndexJobResult`；
- 中文查询、搜索路径前缀与索引更新。
