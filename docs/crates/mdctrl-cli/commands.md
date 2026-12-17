# 命令组合

> 文档状态：已确认 · 最后复核：2026-12-17

> 每条命令都是“解析 → 校验 → 连接 → 请求 → 输出”的固定管线，组合规则保持可预测。

**相关文档**：[mdctrl-cli](README.md) · [输出](output.md) · [数据命令](data-commands.md) · [架构](../../architecture.md#8-协议边界) · [protocol workspace](../mdctrl-protocol/domain/workspace.md) · [protocol runtime](../mdctrl-protocol/runtime.md) · [protocol search](../mdctrl-protocol/domain/search.md) · [protocol index](../mdctrl-protocol/domain/index.md) · [protocol health](../mdctrl-protocol/domain/health.md) · [core workspace](../mdctrl-core/workspace.md)

## 1 语法

```text
mdctrl [全局选项] <命令> [命令选项] [位置参数...]

命令      := init | open | search | find | status | serve
           | check | index | mcp | plugin | help
全局选项  := --workspace <dir> | --json | --json-stream | --no-color | --quiet
           | --verbose | --version | --help
```

规则：

- 全局选项可出现在命令之前或之后，行为一致；
- `--` 之后的内容按位置参数处理；
- 选项值缺省或类型错误返回用法错误（退出码 2）；
- 未知命令不回退到模糊匹配，直接报错并提示 `help`；
- 帮助文本由同一份命令定义生成，避免文档与实现漂移。

## 2 命令定义

### 2.1 `init`

```text
mdctrl init
```

`init` 是 CLI/TUI 在会话建立前调用的显式初始化入口，由 server 执行，不作为服务原语。

- 从显式目录或当前目录向上查找根标记（`mdctrl.toml` 或 `.mdctrl/`）；无标记时以目标目录为根创建；
- 在已有工作区的子目录中初始化时，以该子目录为新的嵌套根，父工作区保持不变；
- 创建 `.mdctrl/` 目录布局、`config/local.toml` 与 `meta.toml`，写入 `workspace_id` 与 `schema_version`；
- 确保 `.gitignore` 忽略 `.mdctrl/`；
- 缺少共享配置时创建 `mdctrl.toml`；已有文件保留原字节，不提供覆盖共享配置的选项；
- 幂等：重复初始化只补充缺失项，保留已有 `WorkspaceId`、`mdctrl.toml` 与本地配置；
- schema 较旧时备份并迁移，迁移失败返回 `workspace.schema_migration_failed`；schema 较新返回 `workspace.schema_unsupported`；状态损坏返回 `workspace.state_invalid`；写入失败返回 `workspace.not_writable`；
- 输出创建项、跳过项与初始化状态。

工作区状态、目录布局与初始化规则见 [core workspace](../mdctrl-core/workspace.md#3-根语义) 与 [protocol workspace](../mdctrl-protocol/domain/workspace.md#2-工作区状态与初始化)。

### 2.2 `open`

```text
mdctrl open <path> [--pane <pane>]
```

- 解析路径并检查工作区边界；
- 连接或启动 server，完成 `runtime.hello` / Welcome 握手；
- 把文档路径与启动选项交给 `mdctrl-tui`，由 TUI 发起 `document.view` 请求；
- TUI 退出后恢复终端并返回其退出结果。

`open` 不接受 `--json`；需要结构化读取时使用 `search`、`check` 或 `status`。

### 2.3 `search`

```text
mdctrl search <query> [--limit <n>] [--path <prefix>] [--json]
```

- 调用 `search.query(query, path?, page)`；
- `--path` 传工作区相对目录或路径前缀，不是 glob；
- 默认输出分组的人类可读结果；
- `--json` 输出结构化命中列表；
- 结果排序由 server 决定，CLI 不重排；
- 中文查询按 server 分词处理；结果携带 `IndexVersion` 与 `PageInfo`。

### 2.4 `find`

```text
mdctrl find <pattern> [--limit <n>] [--path <prefix>] [--json]
```

- 调用 `search.find(pattern, path?, page)`；
- `--path` 使用与 `search` 相同的路径前缀语义，不是 glob；
- 默认输出相对工作区根的路径；
- 结果保持 server 返回顺序；
- 与 TUI 文件名查找共享同一索引数据源；索引缺失或损坏时返回 `index.unavailable`，文件树浏览使用 `document.list`。

### 2.5 `status`

```text
mdctrl status [--json]
```

- 通过 `workspace.status` 报告工作区状态、扫描摘要与锁信息，通过 `index.status` 报告索引状态、任务、版本与覆盖；
- 只读，不触发初始化或索引重建；
- 人类可读输出使用键值对，结构化输出使用稳定字段。

### 2.6 `serve`

```text
mdctrl serve [--foreground]
```

- 前台运行 daemon，独占 `.mdctrl/lock`；
- 监听本地 IPC；
- 收到 SIGINT/SIGTERM 后优雅关闭并释放锁；
- 端口或套接字路径写入本地状态，供 client 发现；
- 启动失败时区分“已有实例”（退出码 4）与配置错误（退出码 3）。

### 2.7 `check`

```text
mdctrl check [paths...] [--rule <id>]... [--severity <level>]
             [--fail-on <level>] [--allow-partial] [--json]
```

- 调用 `health.check(paths?, rules?, severity?, page)`；范围默认是整个工作区，可传入若干路径；
- `--rule` 可重复，限制规则集合，未知规则返回 `health.rule_not_found`；
- `--severity` 只过滤 `findings` 的展示，不影响 `summary`、`coverage` 与 `--fail-on` 判定；
- `--fail-on` 基于未过滤的完整结果决定退出码阈值；
- 覆盖不完整时默认 `ok=false`、`error.code=check.incomplete`、退出码 4，保留已检查部分结果；`--allow-partial` 允许 `ok=true` 并按 findings 取 0 或 5；
- 执行成功且覆盖完整时 `ok=true`、`error=null`；达到 `--fail-on` 阈值返回 5，否则返回 0；
- 详细数据契约见[数据命令](data-commands.md)。

### 2.8 `index`

```text
mdctrl index status [--json]
mdctrl index update [paths...] [--json | --json-stream]
mdctrl index rebuild [--json | --json-stream] [--yes]
```

- `status` 调用 `index.status`，报告可读索引状态、可选 `task`、`IndexVersion`、文档数、覆盖与最近更新时间；
- `update` 调用 `index.update(paths?)`，`paths` 是确切文档路径列表，省略时对账整个工作区；索引缺失时执行全量构建；返回 `Accepted { job_id }`，CLI 等待 Job 完成；
- `rebuild` 调用 `index.rebuild()`，保留现有索引，在临时位置全量构建并校验，成功后原子切换；失败时继续使用旧索引并返回 `index.failed`，要求确认或 `--yes`；
- 索引任务进行中再次调用返回 `index.busy`（退出码 4）；
- 默认进度写入 stderr；`--json-stream` 时进度与 `IndexJobResult` 以 NDJSON 写入 stdout；
- 数据契约见[数据命令](data-commands.md)。

### 2.9 `mcp`

```text
mdctrl mcp [--read-only]
```

- 以 stdio 方式运行只读 MCP 服务；
- 暴露文档、搜索、健康与反链查询；
- 写入能力默认关闭；
- stdout 只用于协议帧，日志写入 stderr。

### 2.10 `plugin`

```text
mdctrl plugin list [--json]
mdctrl plugin install <source>
mdctrl plugin remove <name>
mdctrl plugin doctor <name> [--json]
```

- MVP4 提供；
- 管理操作调用 `plugin.list` / `plugin.install` / `plugin.remove` / `plugin.doctor` / `plugin.enable` / `plugin.disable` 服务原语；
- 安装与移除要求确认；安装授予能力取 manifest 申请与用户批准的交集，`workspace.undo` 默认不授予；
- `doctor` 输出 manifest、申请与授予能力、状态与最近错误；
- 插件贡献的命令以 `plugin.<plugin_id>.<command>` 服务原语注册，与内置原语同目录；宿主按 manifest 与能力校验。

## 3 命令到协议映射

CLI 调用控制原语与服务原语，接收 `Reply<T>`；长任务通过 Job 与事件观察。`View` 是 `document.view` 的响应载荷，不是独立消息类型。

| 命令 | 协议入口 / 原语 | 主要字段与说明 |
| --- | --- | --- |
| `init` | 会话建立前 server 初始化入口（非服务原语） | 工作区根、初始化/迁移；不发送 Request |
| `open` | `document.view`（由 TUI 发起） | path、viewport、version?、theme_mode?、source_position? / source_span? |
| `search` | `search.query` | query、path?（目录或前缀）、page |
| `find` | `search.find` | pattern、path?（目录或前缀）、page |
| `status` | `workspace.status` + `index.status` | 工作区状态、扫描摘要、锁信息、索引状态 |
| `serve` | 无服务原语 | 启动 daemon 并持有工作区锁 |
| `check` | `health.check` | paths?、rules?、severity?、page |
| `index status` | `index.status` | state、task?、index_version、coverage |
| `index update` | `index.update`（Job） | paths?（确切文档路径）；返回 job_id |
| `index rebuild` | `index.rebuild`（Job） | 返回 job_id；旧索引保留至切换成功 |
| `mcp` | external MCP host | 映射到只读服务原语 |
| `plugin *` | `plugin.*` 服务原语 | list、install、remove、doctor、enable、disable |

映射保持一一对应；CLI 不合并多个语义不同的请求，避免部分失败难以归因。`init` 不经过协议原语；`open` 的 View 请求由 TUI 发送，CLI 只负责启动/连接与移交终端。

## 4 解析与校验

- 先解析全局选项，再解析命令选项；
- 路径参数统一解析为工作区相对 `DocumentPath`，保留用户输入用于错误信息；
- CLI 不做隐式 glob 展开；`search` / `find` 的 `--path` 是目录或路径前缀；
- 选项冲突在解析阶段报错，例如 `--json` 与 `open`、`--json` 与 `--json-stream`；
- protocol 错误按 `ErrorInfo.code` 映射到退出码与提示，例如 `workspace.not_initialized`、`path.rejected`、`index.unavailable`、`index.busy`、`protocol.limit_exceeded`；不解析英文 message 做分支；
- `--json-stream` 用于不支持流式的命令时返回用法错误（退出码 2）；
- 破坏性操作要求确认：交互式询问，非 TTY 且无 `--yes` 时报用法错误；
- client 在工作区解析阶段做预校验：规范化路径、拒绝越界路径与逃逸符号链接；预校验只为快速失败，不替代 server 的最终校验；
- server 在执行时重新校验 canonical 路径、符号链接、权限与文件存在性；
- 实际读写时 server 再次确认目标仍位于工作区边界内；校验后符号链接被替换也不得逃逸工作区；
- 文档版本检查负责内容冲突（TOCTOU 的内容一致性），不替代路径边界校验；具体文件访问机制由 server 文档承接；
- 不存在路径仅在创建类操作中允许，读取、搜索与检查默认拒绝。

## 5 信号与生命周期

| 信号 | 行为 |
| --- | --- |
| SIGINT | 取消当前请求或 Job，输出中断提示，退出码 130 |
| SIGTERM | 优雅关闭，释放锁，退出码 130 |
| SIGPIPE | 停止输出，正常退出 |
| SIGHUP | daemon 忽略，TUI 恢复终端后退出 |

`open` 与 `serve` 接管信号；其余命令在请求期间通过 `runtime.cancel` 取消 Unary 请求，通过 `runtime.job.cancel` 取消 Job，再等待最终响应或 Job 终态。

## 6 帮助与文档

- `mdctrl help <command>` 输出该命令的完整选项；
- `--help` 输出概要并指向 `help`；
- 帮助文本包含命令阶段标记（MVP1/MVP2/MVP4）；
- 帮助文本与命令定义同源，测试断言关键段落存在；
- 文档中的示例必须可执行，纳入示例校验。

## 7 组合示例

```bash
# 初始化并查看状态
mdctrl init
mdctrl status --json

# 阅读前先确认索引
mdctrl index status
mdctrl index update
mdctrl open docs/architecture.md

# CI 健康检查，达到阈值返回 5
mdctrl check --json --fail-on warning

# 脚本消费搜索结果
mdctrl search "transport" --json --limit 20

# 后台服务与多客户端
mdctrl serve &
mdctrl open README.md
```

## 8 兼容性

- 命令名、选项名与退出码为稳定契约；
- 新增选项保持向后兼容，移除或改名需要弃用周期；
- 位置参数顺序变化视为不兼容；
- 组合规则变更在文档与测试中同步；
- 未文档化行为不承诺兼容。
