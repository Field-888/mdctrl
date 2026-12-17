# 输出

> 文档状态：已确认 · 最后复核：2026-12-17

> 人类读 stdout，脚本读 JSON，诊断读 stderr：三者互不污染。

**相关文档**：[mdctrl-cli](README.md) · [命令组合](commands.md) · [数据命令](data-commands.md) · [protocol base](../mdctrl-protocol/base.md) · [protocol runtime](../mdctrl-protocol/runtime.md) · [core error](../mdctrl-core/error.md) · [开发模式](../../devMode.md#54-文档规则)

## 1 输出通道

| 通道 | 内容 | 消费者 |
| --- | --- | --- |
| stdout | 命令结果 | 用户、脚本、管道 |
| stderr | 进度、警告、诊断、调试日志 | 用户、CI 日志 |
| 退出码 | 结果分类 | 脚本、CI |

规则：

- stdout 只放结果；`--json-stream` 时结构化进度属于结果流，其余模式进度写入 stderr；
- `--json` 时 stdout 是单个信封，`--json-stream` 时是 NDJSON 流，均不混入其他文本；
- 默认人类可读模式 stdout 只放人类可读结果，不混入 JSON 或日志；
- stderr 不使用颜色以外的控制序列；
- 管道断开（SIGPIPE）时停止写入并正常退出；
- 输出内容不包含密钥、令牌、私有地址与个人路径。

## 2 输出模式

| 模式 | 触发 | 特点 |
| --- | --- | --- |
| 人类可读 | 默认且 stdout 是 TTY | 颜色、对齐、分组、摘要 |
| 纯文本 | stdout 不是 TTY | 无色、无进度、稳定分隔 |
| 结构化 | `--json` | 固定字段、机器可解析 |
| 静默 | `--quiet` | 仅输出结果与错误 |

模式选择在解析阶段确定，执行期间不切换。`--no-color` 只关闭颜色，不改变模式。

## 3 人类可读输出

- 使用终端宽度对齐，宽字符按显示宽度计算；
- 分组标题与缩进保持层级清晰；
- 路径默认显示相对工作区根；
- 长列表提供总数与截断提示；
- 警告与错误使用符号与文字，不只依赖颜色；
- 空结果给出明确的“无结果”与建议范围。

示例：

```text
docs/architecture.md:120  transport
docs/architecture.md:131  daemon
docs/devPlan.md:88        传输
3 results (limit 20)
```

## 4 结构化输出

### 4.1 信封

单次命令输出一个 JSON 对象：

```json
{
  "schema_version": 1,
  "command": "status",
  "ok": true,
  "data": {},
  "error": null,
  "warnings": []
}
```

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `schema_version` | integer | CLI 信封结构版本，字段不兼容时递增 |
| `command` | string | 规范命令名 |
| `ok` | boolean | CLI 命令结果；由 CLI 按请求结果与策略计算，不直接等同于 protocol `Reply.ok` |
| `data` | object/array/null | 命令结果；核心字段来自 protocol `Reply.data` |
| `error` | object/null | 失败详情；protocol 错误映射自 `Reply.error`，CLI 策略失败使用 CLI 级错误码 |
| `warnings` | array | 非阻断提示；来自 `Reply.warnings`，与成功或失败正交 |

协议 `Reply<T> { ok, data, error, warnings }` 是 server 的 wire 响应契约；CLI 信封是 client 输出契约，额外拥有 `schema_version`、`command` 与退出码策略。`Reply.warnings`（例如 `history.lagged`）不使 `ok` 变为 `false`，也不改变退出码。

`ok` 的边界：

- `check` 执行成功且覆盖完整：`ok=true`、`error=null`；达到 `--fail-on` 阈值返回 5，否则返回 0；
- 检查覆盖不完整：默认 `ok=false`、`error.code="check.incomplete"`、退出码 4，`data` 仍携带部分报告与 `coverage`；使用 `--allow-partial` 时 `ok=true`，退出码按发现严重度取 0 或 5，并在 `data.coverage.complete=false` 标记；
- `check.incomplete` 是 CLI 级错误码，仅用于 CLI 信封，不进入 protocol 错误族；
- 检查结论（是否存在 findings）始终放在 `data` 中；`ok=false` 时必有 `error`。

### 4.2 错误对象

CLI 错误对象映射 protocol `ErrorInfo`：

```json
{
  "code": "workspace.not_initialized",
  "message": "workspace is not initialized",
  "retryable": false,
  "details": null,
  "hint": "run `mdctrl init`"
}
```

- `code` 是稳定标识，供脚本分支；protocol 失败时直接使用 `Reply.error.code`；
- CLI 级失败使用独立错误码（如 `check.incomplete`），不伪装成 protocol 错误码；
- `message` 面向人类，可本地化但不保证稳定；
- `retryable` 可选，来自 `ErrorInfo`，提示是否可重试；
- `details` 可选，保留 `ErrorInfo.details` 的结构化上下文；
- `hint` 可选，提供下一步操作；
- 错误对象不包含堆栈；调试堆栈通过 `--verbose` 写入 stderr。

### 4.3 流式输出

流式输出需要显式 `--json-stream`，默认 `--json` 永远输出单个信封：

- `--json-stream` 仅适用于 `index update` 与 `index rebuild`，其他命令返回用法错误（退出码 2）；
- stdout 是 NDJSON，每行一个对象，包含 `schema_version`、`command`、`type`、`job_id`（可用时）、`data`、`error`；
- `type` 取值为 `progress`、`item`、`summary`、`error`；
- `progress` 对应 `runtime.job.progress`，`summary` 对应 Job 终态与 `IndexJobResult`；
- 最后一行必须是 `summary` 或 `error`，不得省略；
- 流式输出仍遵守退出码语义；
- 未使用 `--json-stream` 时不输出 NDJSON；进度写入 stderr，结果写入 stdout（`--json` 时为单个信封）。

## 5 字段稳定性

| 类别 | 稳定性 |
| --- | --- |
| `schema_version`、`command`、`ok`、`error.code` | 稳定 |
| `data` 中的核心字段 | 稳定，新增字段向后兼容 |
| 人类可读文案 | 不承诺稳定 |
| 进度文本 | 不承诺稳定 |
| 调试字段 | 不稳定，仅 `--verbose` |

字段变更规则：

- 新增可选字段递增次版本，不递增 `schema_version`；
- 删除、改名或类型变化递增 `schema_version`；
- 文档与测试同步更新；
- 破坏性变更在 PR 中说明迁移方式。

## 6 结构化数据来源

- 字段由协议类型序列化而来，CLI 不重新命名；CLI 信封字段除外；
- 时间使用 RFC 3339 UTC（`Z` 后缀，毫秒精度）；
- 路径使用工作区相对 `DocumentPath`；绝对路径留在 server 内部，CLI 不输出工作区外绝对路径或敏感路径；
- 源码位置使用 `SourceSpan`（1-based 行号与列号，列按 Unicode 标量计数，结束端开后）；CLI 不另造行列字段；
- 严重度使用固定枚举：`error`、`warning`、`info`；
- 计数使用整数，不使用本地化数字格式；
- `warnings` 保留 protocol `Warning.code`（例如 `history.lagged`）；
- `error.code` 保留 protocol `ErrorInfo.code`（例如 `workspace.not_initialized`、`index.unavailable`），不做本地化改写。

## 7 颜色与终端

- 颜色能力按 `TERM`、`COLORTERM` 与 TTY 检测；
- `NO_COLOR` 存在时禁用颜色；
- `--no-color` 优先于自动检测；
- 16 色终端使用基础色映射，保持错误与警告可区分；
- 不使用背景色表达关键信息，避免浅色终端不可读。

## 8 退出码细节

| 退出码 | 触发条件 | stdout |
| --- | --- | --- |
| 0 | 成功 | 结果 |
| 1 | 运行时失败（`protocol.*`、未归类的 `runtime.*`、`internal`、IO 或 `index.failed`） | 空或部分结果 |
| 2 | 用法错误 | 空 |
| 3 | 工作区错误（`workspace.*`、`path.rejected`、`permission.denied`） | 空 |
| 4 | 数据不可用或检查不完整（`index.unavailable`、`index.busy`、`document.state_unknown`、`runtime.timeout`、`runtime.overloaded`、`check.incomplete` 或 server 不可用） | 部分结果或状态对象 |
| 5 | `check` 达到 `--fail-on` 阈值 | 已检查范围的报告，完整性见 `coverage` |
| 130 | 被中断 | 可能部分结果 |

错误码到退出码的主映射：

| 来源 | 典型码 | 退出码 |
| --- | --- | --- |
| 用法 | CLI 参数解析错误 | 2 |
| 工作区 | `workspace.not_found`、`workspace.not_initialized`、`workspace.locked`、`workspace.config_invalid`、`workspace.schema_unsupported`、`path.rejected`、`permission.denied` | 3 |
| 数据不可用 | `index.unavailable`、`index.busy`、`document.state_unknown`、`runtime.timeout`、`runtime.overloaded`、server 不可用 | 4 |
| 检查策略 | `check.incomplete`、`--allow-partial` 不完整检查、`--fail-on` | 4 或 0 / 5，见下文 |
| 检查阈值 | `check` 完整执行且命中 `--fail-on` | 5 |
| 运行时 | `protocol.*`、`runtime.cancelled`、`runtime.handshake_*`、`internal`、`index.failed` | 1 |
| 中断 | SIGINT / SIGTERM | 130 |

规则：

- `--json` 失败时仍输出信封，`ok=false`；失败信封可以携带部分 `data`（如不完整检查的已检查结果）；
- 用法错误在解析阶段发生，通常不输出 JSON；
- `ok=true` 对应退出码 0 或 5；`ok=false` 对应 1、2、3、4 或 130；
- `--allow-partial` 只改变检查不完整时的策略：默认 `ok=false`、退出码 4；允许部分后 `ok=true`，按 findings 取 0 或 5，`data.coverage.complete=false` 保留；
- `--fail-on never` 只关闭发现阈值，不把不完整检查变成成功；
- `check` 的检查结论只放在 `data`，不通过 `ok` 或 `error.code` 表达；
- `warnings` 不改变退出码；CLI 不解析 `message` 做分支，只依赖 `code`、`retryable`、`data` 与退出码；
- CI 依据退出码分支，不解析人类可读文本。

## 9 CI 与诊断

- 警告写入 stderr，不改变退出码；
- `--verbose` 输出连接、工作区解析与请求耗时；
- 诊断信息避免输出完整文档内容；
- 颜色在 CI 中默认关闭；
- 结构化输出可直接作为报告输入。

## 10 测试关注点

- TTY 与非 TTY 的输出差异；
- `--json` 信封字段与 `schema_version`；
- 错误 `code` 与退出码映射；
- 宽字符对齐与截断；
- SIGPIPE 行为；
- 人类可读输出的快照稳定性边界。
