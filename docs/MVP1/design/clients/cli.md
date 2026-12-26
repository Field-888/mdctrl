# CLI 设计

> 文档状态：评审中 · 最后复核：2026-12-23

> MVP1 的 CLI 是 embedded server 的薄入口：解析参数、启动/连接 server、调用原语、输出结果并映射退出码。

**负责人**：silkage15

**相关文档**：[clients 设计入口](README.md) · [跨模块接口](interfaces.md) · [transport 与 policy](transport-policy.md) · [TUI 设计](tui.md) · [mdctrl-cli 技术文档](../../../crates/mdctrl-cli/README.md) · [mdctrl-cli 命令](../../../crates/mdctrl-cli/commands.md) · [mdctrl-cli 输出](../../../crates/mdctrl-cli/output.md) · [mdctrl-cli 数据命令](../../../crates/mdctrl-cli/data-commands.md) · [protocol workspace](../../../crates/mdctrl-protocol/domain/workspace.md) · [protocol document](../../../crates/mdctrl-protocol/domain/document.md) · [protocol search](../../../crates/mdctrl-protocol/domain/search.md) · [protocol index](../../../crates/mdctrl-protocol/domain/index.md)

## 1 范围与边界

MVP1 实现五个命令：

```text
mdctrl init    [--workspace <dir>] [--json]
mdctrl open    <path> [--pane <pane>] [全局选项]
mdctrl search  <query> [--limit <n>] [--path <prefix>] [--json]
mdctrl find    <pattern> [--limit <n>] [--path <prefix>] [--json]
mdctrl status  [--json]
```

非目标：

- `index`、`check`、`serve`、`mcp`、`plugin` 命令属于后续 MVP；MVP1 中未知命令返回用法
  错误（退出码 2）；索引更新/重建入口在 TUI（见 [tui-interaction.md](tui-interaction.md#7-索引更新重建与-job-状态)）。
- 不支持 `--json-stream`（仅用于 MVP2 的 `index update/rebuild`）；传入时视为用法错误。
- 不实现健康检查规则、索引算法、文档解析与写入；这些由 server/services 负责。
- 不维持交互式界面状态；`open` 把终端交给 `mdctrl-tui`，CLI 自身只负责生命周期与退出
  码。

CLI 不直接读写工作区文件，不直接调用领域模块；`init` 调用 server 的会话前初始化入口，
其余命令经 embedded transport 调用协议原语。

## 2 命令行与参数

### 2.1 全局选项

全局选项可出现在命令前后，行为一致：

| 选项 | 说明 | 默认 |
| --- | --- | --- |
| `--workspace <dir>` | 工作区起点目录；server 从该目录向上查找根标记 | 当前目录 |
| `--json` | 单次命令输出一个 JSON 信封 | 关闭 |
| `--no-color` | 禁用人类可读输出中的颜色 | 自动检测 |
| `--quiet` | 抑制进度与非错误提示；JSON 字段保持完整 | 关闭 |
| `--verbose` | 将连接、请求与错误诊断写入 stderr | 关闭 |
| `--version`, `-V` | 打印版本并退出 0 | — |
| `--help`, `-h` | 打印帮助并退出 0 | — |
| `--` | 终止选项解析，后续按位置参数处理 | — |

解析规则：

- 选项值缺省、类型错误、未知选项或未知命令返回用法错误（退出码 2）；用法错误在解析
  阶段直接写 stderr，不输出 JSON 信封；
- 选项冲突：`open` 与 `--json` 互斥（退出码 2）；`--json` 与 `--json-stream` 互斥且
  `--json-stream` 在 MVP1 不支持（退出码 2）；
- 位置参数按命令定义计数；多余参数返回退出码 2；
- CLI 不做隐式 glob；`--path` 是工作区相对路径的字符串前缀，规范化规则见
  [第 2.4 节](#24-mdctrl-search-query)；
- `open` 的路径按 `DocumentPath`、`--path` 按路径前缀先做词法校验快速失败；越界/非法
  路径由 server 最终校验，两处的错误码都是 `path.rejected`（退出码 3）；
- 解析器使用标准库手写，不新增 CLI 解析依赖；帮助文本与命令定义同源，确保快照与
  文档一致。

### 2.2 `init`

```text
mdctrl init [--workspace <dir>] [--json]
```

- 调用 `mdctrl_server::init_workspace(InitOptions { root_hint, cwd })`；这是会话前入口，
  不建立会话、不发送 Request；
- 根语义：`--workspace` 或当前目录本身就是要初始化的根，不向上查找。目录已有标记时补全
  缺失的部分；在已有工作区的子目录中执行时建立新的嵌套工作区，见
  [server 初始化](../server/workspace.md#3-初始化)。其余命令才从起点向上查找最近的标记；
- 幂等：创建 `.mdctrl/` 布局、`config/local.toml`、`meta.toml`（`workspace_id`、
  `schema_version`），确保 `.gitignore` 覆盖 `.mdctrl/`；缺少共享配置时创建
  `mdctrl.toml`，已有文件保留原字节，不提供覆盖/force 选项；
- 规则与错误来自 [core workspace](../../../crates/mdctrl-core/workspace.md) 与
  [protocol workspace](../../../crates/mdctrl-protocol/domain/workspace.md)；不重复实现
  初始化逻辑；
- 输出创建项、跳过项与状态；JSON `data` 使用下列 CLI 输出模型（字段名与 server
  `InitReport` 对齐）：

```json
{
  "state": "ready",
  "workspace_id": "opaque-id",
  "schema_version": 1,
  "created": ["local_state_dir", "local_config", "meta_file", "shared_config"],
  "skipped": ["git_ignore"]
}
```

`state` 等枚举按 protocol 的 `snake_case` wire 值输出；`InitItem` 的 CLI 字符串值稳定，
映射到 server 返回的创建/跳过项。初始化失败按错误码映射（`workspace.not_writable`、
`workspace.schema_migration_failed`、`workspace.schema_unsupported` 等）返回 3 或 1，
不输出半成品 JSON 成功信封。

### 2.3 `open`

```text
mdctrl open <path> [--pane <pane>] [--workspace <dir>] [--no-color] [--quiet] [--verbose]
```

- `path` 必填，按工作区相对 `DocumentPath` 解析；缺少参数返回退出码 2；`--json` 与
  `--json-stream` 返回退出码 2；
- 执行流程：解析/词法校验路径 → 启动 embedded server（获取工作区锁；根发现/初始化状态
  由 server 判定）→ 握手 → 构造 `CliBackend` → 调用 `mdctrl_tui::run` 并传入
  `initial_path`/`initial_pane` → TUI 退出后关闭 server 并释放锁；
- 不在 CLI 预先请求 View；View 请求由 TUI 根据终端布局发送（`document.view`）；路径
  不存在/不可读由 TUI 打开后的响应提示，保持可返回文件树；
- `--pane` 取 `nav|document|context`（默认 `document`）；非法值退出码 2；
- 终端恢复与退出码：

| 结果 | 退出码 |
| --- | --- |
| `TuiOutcome::Exited`，包括按 `q` 或 Ctrl+C | 0 |
| `TuiError`，即终端初始化、绘制失败等 | 1 |
| 启动失败 | 按错误码映射，工作区与锁错误为 3 |
| `TuiOutcome::ServerClosed`，包括收到 `runtime.session_closing` 与会话断开 | 4 |
| `TuiOutcome::Interrupted` | 130 |
| 以上为 0，但 `ServerSession::finish` 失败 | 1 |

### 2.4 `mdctrl search <query>`

```text
mdctrl search <query> [--limit <n>] [--path <prefix>] [--json]
```

- `query` 为纯文本，按协议传给 `search.query`；不假设词边界，中文两字/多字由 server
  处理；
- `--limit` 默认 20；解析阶段要求为正整数，握手后按 `Welcome.limits.max_results` 校验，
  超出返回用法错误（退出码 2），不发送超限请求；server 仍会以 `protocol.limit_exceeded`
  防御非法请求；
- `--path` 是字符串前缀，不是目录名也不是 glob，规则见下表；
- 请求 `PageRequest { offset: 0, limit }`；结果保持 server 顺序与 `IndexVersion`；
- JSON `data` 直接使用 protocol `SearchQueryReply`（`hits`、`page`、`index_version`）；
- 人类可读输出：`<path>:<line>  <title/片段>` 分组摘要，末尾显示结果数、截断与
  `IndexVersion`；位置由 `SearchSnippet.source_span` 派生，`highlights` 在终端高亮；
- 空结果 `ok=true`、退出码 0；`index.unavailable` 退出码 4；`path.rejected`/工作区
  错误退出码 3；用法错误 2；连接/协议/内部错误 1；
- 若 `index.pinyin` 显式启用，`Reply.warnings` 中的 `index.pinyin_unsupported` 写入
  信封/stderr，查询仍按原文匹配并返回结果，不改变 `ok` 与退出码。

#### `--path` 的规范化

CLI 去掉用户习惯写的 `./` 开头，其余部分原样交给 server，不改变前缀的含义：

| 输入 | 发送的前缀 | 匹配 |
| --- | --- | --- |
| 省略、空串、`.`、`./` | `None` | 整个工作区 |
| `docs` | `docs` | `docs/a.md`、`docs-old/b.md`、`docs.md` |
| `docs/`、`./docs/` | `docs/` | 只匹配目录 `docs` 下的文档 |
| `docs/MVP1/des` | `docs/MVP1/des` | 以该字符串开头的路径 |
| `/docs`、`../docs`、`docs//a`、`docs\a` | 不发送 | `path.rejected`，退出码 3 |

CLI 不自动补上末尾的 `/`，否则用户无法按文件名前缀过滤；也不检查目录是否存在，因为 `docs` 可能同时是目录名和文件名的开头。帮助文本给出 `docs` 与 `docs/` 的区别。规范化后用 protocol 的 `validate_path_prefix` 校验。

#### 索引尚未就绪时的行为

`search` 与 `find` 使用同一套规则。命令开始执行时确定一个总截止时刻，为 30 s 之后，启动、握手、查询和等待都计入其中，重试不会重新计时。退出时的 `shutdown` 单独计时。

```text
deadline = 命令开始 + 30 s
start_embedded(Full) → hello
if remaining(deadline) <= 500 ms: return 按本地超时处理并关闭会话
reply = 查询(deadline)
while reply.error == index.unavailable and remaining(deadline) > 500 ms:
    status = index.status(deadline)
    if status 失败: return 按第 4.4 节处理并关闭会话
    if status.state in {ready, stale} or status.task is None:
        if remaining(deadline) <= 500 ms: break
        reply = 查询(deadline)
        if reply.ok or reply.error != index.unavailable or status.task is None: break
    sleep(退避时间，不超过 remaining(deadline) - 500 ms，检查中断标志)
if reply.ok: (reply, latest) = settle(reply)
shutdown → 输出 reply，只有成功且 latest 为 false 时提示

settle(best):                                    // best 为最后一次成功的回复
    until = min(now + 2 s, deadline)              // 单调时钟，只确定一次
    requeries = 0
    while now < until:
        status = index.status(until)
        if status 失败 or now >= until: break
        if status.index_version == best.index_version:
            if status.state == ready: return (best, true)
            if status.state == error: break
            sleep(退避时间，不超过 remaining(until)，检查中断标志)
            continue
        if requeries == 5 or now >= until: break
        requeries += 1
        next = 查询(until)
        if next 失败: break
        best = next
    return (best, false)
```

判断依据是**回复的版本与随后读到的状态属于同一版本，且该状态为 `ready`**。查询与读取状态是两次请求，中间可能提交新的批次。只看 `state == ready` 会把版本 10 的结果当作最新，而索引已经是版本 11，所以版本不同时只在预算内重新查询。`index.status` 的状态与版本由 server [整体发布](../server/index.md#51-状态)，不会出现版本已更新而状态仍是旧值的组合。

| 情形 | 输出 | 退出码 |
| --- | --- | --- |
| 索引已就绪，版本与回复相同 | 查询结果 | 0 |
| 查询之后提交了新版本 | 重新查询，输出新版本的结果 | 0 |
| 有可读索引，2 s 内追平 | 追平后的结果 | 0 |
| 有可读索引，2 s 内未追平，或重新查询 5 次后版本仍在变化 | 最后一次成功的结果。stderr 提示“索引正在更新，结果可能不是最新”，并给出 `mdctrl open` | 0 |
| 已有成功结果，之后的重新查询或状态查询失败 | 最后一次成功的结果，提示同上。后来的错误只写入 `--verbose` | 0 |
| 没有索引，时限内建成 | 查询结果。等待超过 1 s 时在 stderr 显示一次“正在建立索引” | 0 |
| 没有索引，构建失败 | 立即返回最后一次 `index.unavailable`，`details` 附带 `last_error` | 4 |
| 没有索引，时限耗尽 | 最后一次 `index.unavailable`，`hint` 提示运行 `mdctrl open <path>` 并保持打开，直到索引面板显示就绪 | 4 |
| 首次成功前请求自身超时 | 按 [P2](#44-错误与资源处理) 处理 | 4 |

- 两个阶段分别按 100、200、400、500 ms 退避，之后保持 500 ms。等待可被信号中断，时长下限为 0。首次成功前沿用命令截止时刻，剩余不超过 500 ms 时不再发请求。尚未发出首个查询时预算不足，按本地超时处理。
- 核对阶段所有状态查询、重新检索和退避共用同一个 `until`。适配器每次提交前计算距离传入截止时刻的剩余整毫秒数 `r`。不足 2 ms 时不再发送，按本地等待到期处理。否则本地等待最多 `r` ms，服务端 `timeout_ms = r - min(500, r / 2)`（整除）。编码和提交耗时计入本地等待。
- 核对超时、请求失败或次数耗尽都保留最后一次成功结果与警告，退出码为 0。外部中断和关闭失败仍按第 4 节处理，不能被成功结果掩盖。
- 提示只写入 stderr，`--quiet` 时不显示。JSON 模式同样写入 stderr，信封不增加字段或警告码。`index_version` 只标明结果来自哪个版本，单凭它不能判断是否最新。
- “最新”以 server 已完成的扫描为准。命令读取状态之后才发生的文件修改不在保证之内。
- 只使用 CLI 时索引也可能更新：退出前已提交的批次会保留，下次从其余部分继续。如果进程在第一批提交之前就已退出，这次运行不会推进索引，下次重新开始，因此不保证每次运行都有进展，见[增量更新](../server/index.md#41-输入)。需要得到最新索引时，用 `mdctrl open` 打开工作区，在索引面板看到 `ready` 后退出。首次建库不能分次完成，超出时限的大工作区必须用这种方式建立。
- MVP1 不为此增加 `index` 命令或等待参数。

### 2.5 `mdctrl find <pattern>`

```text
mdctrl find <pattern> [--limit <n>] [--path <prefix>] [--json]
```

- `pattern` 为文件名/路径片段；调用 `search.find`；
- `--limit` 默认 50；同样按 `Welcome.limits.max_results` 在握手后校验，超出返回退出码 2；
  `--path` 的规范化、索引未就绪时的等待与提示都与 `search` 相同；
- JSON `data` 使用 protocol `SearchFindReply`（`hits`、`page`、`index_version`）；
- 人类输出：相对路径与可选标题，保持 server 顺序；
- `index.unavailable` 退出码 4；`path.rejected`/工作区错误退出码 3；空结果退出码 0；
- `index.pinyin` 显式启用时，`Reply.warnings` 中的 `index.pinyin_unsupported` 写入
  信封/stderr，文件名查找仍按原文匹配，不改变结果、`ok` 与退出码；
- 文件树浏览属于 TUI；CLI `find` 不降级为扫描文件系统。

### 2.6 `mdctrl status`

```text
mdctrl status [--json]
```

- 只读：以 `StartupMode::Inspect` 启动 server，依次调用 `workspace.status` 与
  `index.status`。不初始化工作区，不创建、更新或重建索引，不补记历史，不修改用户文档和
  共享配置；允许的写入只有工作区锁、`server.json` 与日志，见
  [只读检查模式](../server/assembly.md#33-只读检查模式)；
- `Inspect` 的目录包含 9 个控制原语和这两个服务原语，因此 `Hello.required_primitives` 中的
  服务原语只列这两个；
- 文件枚举在启动后进行。CLI 每 50 ms 查询一次 `workspace.status`，直到
  `scan_summary.state` 不再是 `scanning`，最多等待 5 s，超出时按实际状态输出；
- JSON `data`：

```json
{
  "workspace": { "state": "ready", "workspace_id": "opaque-id", "scan_summary": {} },
  "index": { "state": "missing", "index_version": 0, "coverage": { "complete": false } }
}
```

字段以 protocol `WorkspaceStatus` 与 `IndexStatus` 为准；嵌套对象完整输出其协议字段，
枚举使用 `snake_case` wire 值。`task` 在无任务时省略（不是 `"none"`）。

- 人类输出为键值对：工作区状态/ID、扫描覆盖、索引状态/版本、覆盖与最近错误；不输出绝对
  路径；
- 各种现状的输出：

| 现状 | 输出 | 退出码 |
| --- | --- | --- |
| 不在工作区内 | `workspace.not_found` | 3 |
| 未初始化 | `workspace.not_initialized`，提示 `mdctrl init` | 3 |
| 被其他进程占用 | `workspace.locked` | 3 |
| 没有索引 | `index.state` 为 `missing`，版本为 0，文本提示“运行 search 或 open 时会自动建立” | 0 |
| 索引损坏或版本不支持 | `index.state` 为 `error`，附 `last_error`，文本提示“运行 search 或 open 时会自动重建” | 0 |
| 索引可读 | `index.state` 为 `stale`，文本为“可用，尚未与当前文件核对” | 0 |

- 索引缺失或损坏是要报告的内容而不是命令失败，所以退出码为 0；`index.status` 不返回
  `index.unavailable`；
- 任一请求失败时返回 `ok=false` 与对应 `ErrorInfo`，`data` 不伪造状态；
- `workspace.status` 在显式启用 `index.pinyin` 时可携带 `index.pinyin_unsupported`
  警告；按 `warnings` 输出，不影响 `ok` 与退出码。

### 2.7 `help` 与 `version`

- `mdctrl --version` / `-V` 输出 `mdctrl <version>`；
- `mdctrl --help` / `-h` 输出命令摘要；`mdctrl <command> --help` 输出该命令完整选项；
- 帮助文本包含命令的 MVP 阶段标记与目标分支约定；退出码 0；
- 帮助/版本不走 server，不建立工作区锁；不读取用户本地配置中的敏感信息。

## 3 输出、信封与退出码

### 3.1 输出通道

| 通道 | 内容 |
| --- | --- |
| stdout | 命令结果（人类可读或 JSON 信封） |
| stderr | 进度、警告、诊断、`--verbose` 日志与用法错误 |
| 退出码 | 脚本/CI 分支 |

规则：

- 非 TTY/管道场景不输出颜色与进度；`--no-color`/`NO_COLOR` 禁用颜色；
- `--json` 时 stdout 只有一个完整 JSON 对象，不混入日志；`--json` 失败时仍输出
  `ok=false` 信封（解析阶段用法错误除外）；
- 人类可读输出尊重终端宽度；宽字符按显示宽度对齐。来自工作区或 server 的文本，包括路径、
  标题、片段、错误消息与 `hint`、警告、`last_error`，在写入 stdout 与 stderr 前都按
  [不可信文本的显示](tui-rendering.md#44-不可信文本的显示)替换控制字符，`--verbose` 同样如此。
  输出到管道时也替换，CLI 自己产生的颜色序列不受影响；
- JSON 保留字段原文，只做 JSON 规定的转义，供程序读取；需要含控制字符的真实路径时使用
  `--json`；
- `--quiet` 抑制非错误进度与提示；不改变 JSON 字段、退出码或错误输出；
- `--verbose` 只写 stderr，不写正文、密钥或完整环境变量；
- SIGPIPE：停止写入并正常退出；错误消息不回显完整文档内容或敏感路径。

### 3.2 CLI 信封

```rust
#[derive(Serialize)]
struct CliEnvelope<T> {
    schema_version: u32,      // 1
    command: &'static str,    // init | open | search | find | status
    ok: bool,
    data: Option<T>,
    error: Option<ErrorInfo>,
    warnings: Vec<Warning>,
}
```

- CLI 信封是客户端输出契约；protocol `Reply<T>` 是 server wire 响应；CLI 将
  `Reply.data` 放入 `data`，`Reply.error` 放入 `error`，`Reply.warnings` 放入
  `warnings`；
- `ok` 表示命令是否成功完成；成功时 `error=null`；失败时 `error` 必填；
- `warnings` 独立于 `ok`/`error`（例如 `history.lagged`、`index.pinyin_unsupported`），
  不改变退出码；人类模式写入 stderr，JSON 模式保留在信封；
- `error` 使用协议 `ErrorInfo` 形状：`{ "code", "message", "retryable", "details"?,
  "hint"? }`；`code` 保持协议错误码（如 `workspace.not_initialized`、
  `index.unavailable`、`index.busy`），不做本地化改写；
- `request_wait` 返回 `Ok(Reply)` 时，即使 `ok=false`（含服务端 `runtime.timeout`）也按
  Reply 映射信封，保留 server `ErrorInfo` 与 `warnings`；仅 `Err(ClientError)` 走本地失败
  路径（无 server Reply/warnings）。本地等待超时合成 `runtime.timeout` 的 `ErrorInfo`
  （`retryable=true`、`details` 标记 `origin: "client_wait"`、message/hint 标明本地等待
  超时），退出码 4；服务端超时保留原 `ErrorInfo` 且不加本地标记；
- MVP1 不引入 CLI 级业务错误码；错误映射只做 protocol/startup/server 错误分类。

### 3.3 退出码

| 退出码 | 含义 | 典型错误/场景 |
| --- | --- | --- |
| 0 | 成功 | 命令完成；`search`/`find` 空结果也是 0 |
| 1 | 运行时失败 | `protocol.*`、未归类的 `runtime.*`、`internal`、`index.failed`、IO/终端致命错误 |
| 2 | 用法错误 | 未知命令/选项、缺参数、`open --json`、`--json-stream`、非法 `--limit`/`--pane` |
| 3 | 工作区错误 | `workspace.*`、`path.rejected`、`permission.denied`、配置/schema 错误 |
| 4 | 数据不可用 | `index.unavailable`、`index.busy`、`document.state_unknown`、`runtime.timeout`/`runtime.overloaded`、server 无法连接 |
| 5 | 检查阈值 | MVP1 保留；`check` 在 MVP2 使用 |
| 130 | 被中断 | SIGINT/SIGTERM 终止 TUI 或 CLI 请求 |

错误码到退出码的主映射：

| 来源 | 典型码 | 退出码 |
| --- | --- | --- |
| 解析 | CLI 用法/选项/参数 | 2 |
| 工作区 | `workspace.state_invalid`、`workspace.not_found`、`workspace.not_initialized`、`workspace.locked`、`workspace.config_invalid`、`workspace.schema_unsupported`、`workspace.schema_migration_failed`、`path.rejected`、`permission.denied` | 3 |
| 数据不可用 | `index.unavailable`、`index.busy`、`document.state_unknown`、`runtime.timeout`、`runtime.overloaded`、连接失败 | 4 |
| 运行时 | `protocol.*`、`runtime.cancelled`、`internal`、`index.failed` | 1 |
| 中断 | SIGINT/SIGTERM，无论当时的错误码 | 130 |

`ok=true` 对应退出码 0（MVP1；check 的 5 在 MVP2 引入）；`ok=false` 对应 1/2/3/4/
130。CLI 不解析英文 `message` 做分支，只依赖 `code`、`retryable`、`data` 与退出码。

### 3.4 人类可读输出约定

- `search`：每行包含相对路径、源码行号与摘要；末尾显示结果数/截断/`IndexVersion`；
- `find`：每行相对路径与可选标题；末尾显示结果数/截断；
- `status`：键值对，含工作区状态、扫描覆盖、索引状态/版本/任务、错误摘要；
- `init`：显示创建项、跳过项与工作区状态（不输出绝对路径/敏感内容）；
- 错误统一写 stderr：`error[<code>]: <message>`，可选 `hint`；`details` 附带 `last_error` 时，在两者
  之间加一行 `cause[<code>]: <message>`；警告也写 stderr，不改变
  退出码；不依赖颜色；
- 人类输出不承诺逐字稳定，字段/错误码与退出码稳定；快照测试固定示例文本。

## 4 模块、类型与执行流程

### 4.1 文件组织

```text
crates/mdctrl-cli/src/
  main.rs         进程入口：调用 run、处理 panic/ExitCode
  lib.rs          可测试入口：pub fn run(args, io) -> ExitCode
  cli.rs          参数解析、Command、UsageError、帮助文本
  app.rs          工作区/环境解析、ServerSession、命令分派
  signal.rs       信号标志的注册
  wait.rs         命令总时限、索引等待与退避
  path.rs         `--path` 规范化
  client.rs       EmbeddedClient 封装、握手、request_wait、错误映射
  tui_backend.rs  mdctrl_tui::Backend 适配器
  commands/
    mod.rs         command handler 分发
    init.rs        init 流程与 InitData
    open.rs        open 流程与 TUI 生命周期
    search.rs      search.query 调用与输出
    find.rs        search.find 调用与输出
    status.rs      workspace.status + index.status
  output/
    mod.rs         CliEnvelope、序列化、人类输出
    human.rs       人类格式与宽度对齐
    error.rs       ErrorInfo → stderr/退出码辅助
  error.rs         CliError、CliFailure、退出码映射
```

### 4.2 核心类型与函数

```rust
pub struct CliIo {
    pub out: Box<dyn Write>,
    pub err: Box<dyn Write>,
    pub cwd: PathBuf,
    pub env: CliEnv,              // NO_COLOR/TERM 等只读环境
    pub interrupt: Arc<AtomicBool>, // 见第 4.5 节，测试可直接置位
}

pub fn run(
    args: impl IntoIterator<Item = OsString>,
    io: &mut CliIo,
) -> ExitCode;

enum Command {
    Init(InitArgs),
    Open(OpenArgs),
    Search(SearchArgs),
    Find(FindArgs),
    Status(StatusArgs),
    Help(Option<CommandName>),
    Version,
}

struct Parsed {
    global: GlobalOptions,
    command: Command,
}

fn parse(args: impl Iterator<Item = OsString>) -> Result<Parsed, UsageError>;
fn execute(parsed: Parsed, io: &mut CliIo) -> Result<CommandOutput, CliFailure>;

struct CommandOutput {
    command: &'static str,
    data: OutputData,             // typed per command
    warnings: Vec<Warning>,
    human: HumanOutput,
}

enum CliFailure {
    Usage(UsageError),
    Protocol(ErrorInfo),
    Workspace(ErrorInfo),
    Unavailable(ErrorInfo),
    Runtime(ErrorInfo),
    Interrupted,
}
```

`CliFailure::exit_code()` 按第 3.3 节映射；`CliFailure::into_error_info()` 保留 protocol
`ErrorInfo` 的 `code`/`message`/`retryable`/`details`/`hint`；未知错误统一 `internal`
/ 1。

### 4.3 执行流程

```text
run(args, io):
  parsed = parse(args)                         // 失败: stderr + 2，无 JSON
  if Version/Help: 写 stdout，返回 0
  match parsed.command:
    Init:
      report = mdctrl_server::init_workspace(options)
      output InitData（创建/跳过/状态）
    Open:
      session = ServerSession::start(Full, hello)
      outcome = mdctrl_tui::run(&mut CliBackend::new(&mut session.client), TuiOptions { .. })
      session.finish()
      outcome → ExitCode
    Search/Find/Status:
      session = ServerSession::start(Full 或 Inspect, hello)
      reply = 查询，按第 2.4 节处理索引未就绪
      session.finish()
      output envelope/human
  on error: map CliFailure → envelope/err + exit code
```

server 与 client 由同一个守卫持有：

```rust
/// Field order matters: the client is dropped before the handle.
struct ServerSession {
    client: EmbeddedClientAdapter,
    handle: ServerHandle,
}

impl ServerSession {
    fn start(options: ServerOptions, hello: HelloProfile) -> Result<Self, CliFailure> {
        let (handle, client) = start_embedded(options).map_err(CliFailure::startup)?;
        match EmbeddedClientAdapter::handshake(client, hello) {
            Ok(client) => Ok(Self { client, handle }),
            Err(error) => {
                handle.shutdown().map_err(CliFailure::startup)?;
                Err(error.into())
            }
        }
    }

    /// Closes the session, then stops the server and releases the lock.
    fn finish(self) -> Result<(), CliFailure> {
        let Self { client, handle } = self;
        let closed = client.close();
        handle.shutdown().map_err(CliFailure::startup)?;
        closed.map_err(CliFailure::from)
    }
}
```

`ServerSession` 不实现 `Drop`，因此可以在 `finish` 中移出字段。提前返回或 panic 时，字段按声明顺序析构，先结束会话，再由 `ServerHandle::drop` 执行关闭。`finish` 在输出之前调用，失败时返回 `internal`、退出码 1，不先输出成功信封。各种情形下的锁：

| 情形 | 锁 | 退出码 |
| --- | --- | --- |
| `client.close` 与 `shutdown` 都成功 | `finish` 返回前释放 | 由命令结果决定 |
| `client.close` 失败，`shutdown` 成功 | 仍执行 `shutdown`，返回前释放 | 1 |
| `shutdown` 的清理步骤失败，但线程已全部退出 | 返回前释放 | 1 |
| `shutdown` 超时，仍有线程未退出 | 保留到进程退出，由操作系统释放 | 1 |
| 握手失败、提前返回或 panic | 由 `shutdown` 或 `ServerHandle::drop` 处理，规则同上 | 由原错误决定，panic 为 1 |

锁的判断依据见[超时与异常](../server/assembly.md#82-超时与异常)。CLI 不根据返回的错误推断锁的状态，也不在同一进程内重新启动 server。

`HelloProfile` 按命令给出必需原语：

| 命令 | `required_primitives` |
| --- | --- |
| `open` | [MVP1 全部服务原语](interfaces.md#22-服务原语) |
| `search`、`find` | `search.query` 或 `search.find`，以及 `index.status` |
| `status` | `workspace.status`、`index.status` |

### 4.4 错误与资源处理

- 启动失败：`workspace.not_found`/`workspace.not_initialized`/`workspace.locked`/
  `workspace.not_writable` 等由 server 入口返回，经 `report_to_error_info` 投影后映射
  退出码 3；
- 以下请求错误映射适用于尚未取得成功结果的命令。已有成功结果时，核对请求的失败按[索引等待规则](#24-mdctrl-search-query)处理。
- 请求失败：`request_wait` 返回 `Ok(reply)` 时保留 `Reply.error` 原 code 与
  `Reply.warnings`，逐条放入信封/stderr；不把部分 `data` 当成成功；
- 服务端超时与本地等待超时：服务端 `runtime.timeout` 是合法 `Reply`（`ok=false`），
  保留 server `ErrorInfo`、warnings 与退出码 4；本地等待超时是 `Err(ClientError::Timeout)`，
  无 server Reply/warnings，合成 `runtime.timeout` 的本地 `ErrorInfo`
  （`retryable=true`、`details` 标记 `origin: "client_wait"`、message/hint 标明本地等待
  超时），退出码 4；`ClientError::Disconnected` 退出码 4，`Protocol` 按其中的错误码映射，
  `InvalidState` 退出码 1；
- 时限分工：服务端请求超时由分派线程计时，本地等待由 `request_wait` 计时，30 s
  命令总时限由 CLI 掌握，核对阶段另取 2 s 与命令剩余时间的较小值，再换算前两者，`shutdown` 的 30 s 另行计算，见
  [server 接口约定](../server/interfaces.md#42-clients)；
- 输出错误（stdout 断开/SIGPIPE）停止写入，不把断管当业务失败；
- 任何 panic 在 `main` 层捕获/记录诊断并返回 1，不泄露敏感数据。

### 4.5 信号处理

启动 server 的命令需要在 SIGINT、SIGTERM 与终端挂断的 SIGHUP 到达时恢复终端、取消任务并释放锁，不能使用系统默认的立即终止。`init` 是短暂的幂等操作，保持默认行为。

```rust
/// Registered before `start_embedded`.
fn install_signals() -> io::Result<Arc<AtomicBool>> {
    let interrupted = Arc::new(AtomicBool::new(false));
    for signal in [SIGHUP, SIGINT, SIGTERM] {
        // Second signal: exit at once. Must be registered first.
        flag::register_conditional_shutdown(signal, 130, Arc::clone(&interrupted))?;
        flag::register(signal, Arc::clone(&interrupted))?;
    }
    Ok(interrupted)
}
```

| 阶段 | 第一次信号 |
| --- | --- |
| `search`、`find`、`status` 等待索引或扫描 | 等待按不超过 50 ms 的间隔检查标志，立即停止等待，执行 `finish`，退出码 130 |
| 正在 `request_wait` | 该次请求返回后处理。查询不排在建库之后，单次请求的上限是当前阶段的剩余时间 |
| `open` 的 TUI 运行中 | 标志经 `TuiOptions.interrupt` 传入，事件循环下一帧停止、恢复终端并返回 `TuiOutcome::Interrupted`，CLI 执行 `finish`，退出码 130 |
| `shutdown` 期间 | 继续关闭 |

第二次信号立即以 130 退出。此时终端可能未恢复，锁由操作系统释放，历史库与索引库按启动恢复规则处理。被中断的命令不输出成功信封，`--json` 时输出 `ok=false`、错误码 `runtime.cancelled` 的信封，退出码仍为 130。

raw 模式下终端不会把 Ctrl+C 转换为 SIGINT，而是作为按键交给 TUI，由[键位表](tui-interaction.md#21-默认键位)处理并正常退出，退出码为 0。只有外部发送的信号才产生 130。

标准库没有信号接口，crossterm 也不提供 SIGINT 与 SIGTERM 的处理，因此需要一个依赖。候选如下，资料于 2026-12-23 查自 crates.io：

| 候选 | 许可证与 MSRV | 依赖影响 | 结论 |
| --- | --- | --- | --- |
| `signal-hook` 0.3.18 | Apache-2.0 OR MIT，未声明 MSRV，需在 1.92 上验证 | 只依赖 `libc` 与 `signal-hook-registry`。crossterm 0.29 在 Unix 上启用事件功能时已使用 `signal-hook` 0.3，可共用同一版本，基本不增加依赖节点和体积 | 推荐 |
| `signal-hook` 0.4 | 同上，MSRV 1.66 | 与 crossterm 使用的 0.3 并存两份 | 待 crossterm 升级后再考虑 |
| `ctrlc` 3.5 | MIT OR Apache-2.0，MSRV 1.71 | 引入 `nix`，每个进程只允许一个处理器，仍需自行实现标志 | 不采用 |
| 直接使用 `libc::sigaction` | — | 不新增依赖，但需要自行编写 `unsafe` 信号处理函数 | 不采用 |

`signal-hook` 由 `mdctrl-cli` 直接依赖，`mdctrl-tui` 与 `mdctrl-server` 不依赖它。依赖已于 2026-12-24 经 #27 确认并接入（workspace 统一声明 `signal-hook 0.3`，`default-features = false`；与 crossterm 共用 `0.3.18` 单版本节点）。`mdctrl-cli` 从 crate 根导出 `install_signals()`（内部 `signal` 模块保持私有）注册 SIGHUP/SIGINT/SIGTERM，首个信号置位中断标志，第二个信号立即以 130 退出；`main` 将返回的标志传入 `CliIo.interrupt`。`open` 收到 SIGHUP 时走同一外部中断清理路径，退出码 130。

## 5 embedded client 与 TUI 适配

`mdctrl-cli::client` 封装嵌入式连接；`EmbeddedClient` 从 `mdctrl-server` crate 根导入
（定义在 `transport` 模块），CLI 负责错误映射、输出与退出码，不把 server 内部类型暴露
给 TUI：

```rust
pub struct EmbeddedClientAdapter {
    inner: EmbeddedClient,
    pending: HashMap<RequestId, PendingRequest>,
    limits: RuntimeLimits,
}

impl EmbeddedClientAdapter {
    pub fn handshake(
        client: EmbeddedClient,
        hello: HelloProfile,          // terminal, required and optional primitives
    ) -> Result<Self, ClientError>;
    pub fn call<P: Primitive>(
        &mut self,
        request: P::Request,
        meta: RequestMeta,
    ) -> Result<RequestId, ClientError>;
    pub fn wait<P: Primitive>(
        &mut self,
        request: P::Request,
        deadline: Instant,
    ) -> Result<Reply<P::Reply>, ClientError>;
    pub fn close(self) -> Result<(), ClientError>;
}
```

`EmbeddedClientAdapter::wait` 按[调用方传入的阶段截止时刻](#24-mdctrl-search-query)换算 `timeout_ms` 与
本地等待，再委托 `EmbeddedClient::request_wait`，保留完整 `Reply`（含 error/warnings）；
只有 `ClientError` 才转为 `CliFailure`。

`mdctrl-cli::tui_backend::CliBackend` 实现 `mdctrl_tui::Backend`：

- `send(UiRequest)`：按变体调用对应 protocol 原语（`document.view`、`document.list`、
  `search.query`、`index.update` 等），把 `RequestMeta.generation` 放入请求，并记录
  请求上下文；`Backend::send` 返回 `RequestId`；
- `poll(timeout)`：轮询 `EmbeddedClient` 响应与事件；根据 `pending` 把响应解码为
  `UiResponse`；将 `Event` 解码为 `BackendEvent`（未知 topic 忽略）；保留
  `ResponseMeta.generation`；
- 订阅、Job 查询与取消同样通过 `EmbeddedClient::request` 发送对应的 `runtime.*` 原语，
  回复由 `poll` 返回，因此 `send` 从不等待；
- `cancel(id)`：转发 `runtime.cancel`；`close()`：取消在途查询并拒绝后续 `send`。
  `CliBackend` 只借用 client，会话的结束与 server 的关闭由 `ServerSession::finish` 完成；
- `CliBackend` 不访问 TUI 状态，不改变结果顺序；TUI 通过 `BackendMessage` 收到全部
  信息。

`open` 的 TUI 退出路径：正常退出、外部信号、`runtime.session_closing`、后端断开、终端
错误都经过同一清理：TUI 恢复终端 → `ServerSession::finish` 关闭 client →
`ServerHandle::shutdown` 停止线程并释放锁 → 返回 `ExitCode`。TUI 的视图/布局/交互细节见 [tui.md](tui.md)、
[tui-interaction.md](tui-interaction.md) 与 [tui-rendering.md](tui-rendering.md)。

## 6 测试重点

- 参数解析：全局选项前后位置、`--`、缺失/多余参数、未知命令、`open --json`、
  `--json-stream`、`--limit` 边界；
- 命令处理：`init` 幂等/嵌套根/已有 `mdctrl.toml` 字节保留；`open` 退出码；
- `status` 只读：在未初始化、没有索引、索引损坏、索引可读四种工作区执行，前后逐文件比较，
  除锁、`server.json`、日志与 SQLite 伴随文件外没有变化；
- `--path`：第 2.4 节表中的每一行，`docs` 与 `docs/` 在含 `docs-old/` 的夹具中结果不同；
- 索引等待：用可控时钟与假后端覆盖第 2.4 节结果表的每一行；多次重试后总时长仍不超过
  30 s；握手后只剩 500 ms 时不发首个查询并以 4 退出；构建失败后立即返回；追平等待不超过 2 s；在核对开始后 1.9 s 分别阻塞状态查询和重新检索，验证最迟在 2 s 结束；命令剩余不足 2 s 时以命令截止时刻为准；
- 结果核对：用脚本化后端在检索回复与状态查询之间提交新版本，状态为 `ready` 与 `stale` 时
  都重新查询；版本每次都领先时在 5 次后结束；重新查询失败、状态查询失败时保留上一次成功
  结果并提示，退出码 0；`--quiet` 不显示提示；JSON 信封的字段不变；
- 信号：直接置位标志，验证等待中断、终端恢复、锁释放与退出码 130；依赖获批后再以子进程
  发送真实 SIGINT 与 SIGTERM，并验证第二次信号立即退出；
- 守卫：握手失败、命令提前返回、`client.close` 失败、清理步骤失败四种情形锁都已释放；线程
  超时时锁保留到进程退出，退出后另一进程可以取得；
- 显示安全：路径、标题、片段、错误消息含 ESC、BEL、C1、双向控制符与换行时，stdout 与 stderr
  不含这些字符且每个结果仍占一行；同样输入的 JSON 解码后等于原文；
- 输出：JSON 信封 schema、错误对象、warnings（含 `index.pinyin_unsupported`）、
  stdout/stderr 隔离、颜色/TTY 差异、SIGPIPE；
- 退出码映射：工作区/数据/协议/中断/用法；服务端超时与本地等待超时的输出与退出码区分；
- 命令警告：显式启用 `index.pinyin` 时 `search`/`find`/`status` 保留警告且不改变结果、
  `ok` 与退出码；
- embedded client：握手、完整 `Reply` 与 `ClientError` 区分、超时、取消、关闭清理、锁释放；
- CLI 进程集成：`assert_cmd` + 临时工作区；不依赖真实 TTY/网络。

详细测试层次与 CI 见 [ci-testing.md](ci-testing.md)。
