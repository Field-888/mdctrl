# CLI 设计

> 文档状态：评审中 · 最后复核：2026-12-22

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
- CLI 不做隐式 glob；`--path` 是工作区相对目录或路径前缀，原样传给 server 的
  `search.query` / `search.find`；
- 路径参数先按 `DocumentPath` 词法校验快速失败；越界/非法路径由 server 最终校验，错误
  码为 `path.rejected`（退出码 3）；
- 解析器使用标准库手写，不新增 CLI 解析依赖；帮助文本与命令定义同源，确保快照与
  文档一致。

### 2.2 `init`

```text
mdctrl init [--workspace <dir>] [--json]
```

- 调用 `mdctrl_server::init_workspace(InitOptions { root_hint, cwd })`；这是会话前入口，
  不建立会话、不发送 Request；
- 根语义：从 `--workspace` 或当前目录向上查找最近的 `mdctrl.toml` 或 `.mdctrl/`；无标记
  时以目标目录创建根；在已有工作区子目录中初始化时以该子目录为新的嵌套根；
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
- 终端恢复与退出码：TUI 正常退出 → 0；TUI 后端/终端致命错误 → 1；server 启动/锁/
  工作区错误 → 3；server 不可用或关闭导致无法继续 → 4（若属于运行时错误则 1）；
  被 SIGINT/SIGTERM 中断 → 130。

### 2.4 `search`

```text
mdctrl search <query> [--limit <n>] [--path <prefix>] [--json]
```

- `query` 为纯文本，按协议传给 `search.query`；不假设词边界，中文两字/多字由 server
  处理；
- `--limit` 默认 20；解析阶段要求为正整数，握手后按 `Welcome.limits.max_results` 校验，
  超出返回用法错误（退出码 2），不发送超限请求；server 仍会以 `protocol.limit_exceeded`
  防御非法请求；
- `--path` 为工作区相对目录/路径前缀，传给 `SearchQueryRequest.path`，不是 glob；
- 请求 `PageRequest { offset: 0, limit }`；结果保持 server 顺序与 `IndexVersion`；
- JSON `data` 直接使用 protocol `SearchQueryReply`（`hits`、`page`、`index_version`）；
- 人类可读输出：`<path>:<line>  <title/片段>` 分组摘要，末尾显示结果数、截断与
  `IndexVersion`；位置由 `SearchSnippet.source_span` 派生，`highlights` 在终端高亮；
- 空结果 `ok=true`、退出码 0；`index.unavailable` 退出码 4；`path.rejected`/工作区
  错误退出码 3；用法错误 2；连接/协议/内部错误 1；
- 若 `index.pinyin` 显式启用，`Reply.warnings` 中的 `index.pinyin_unsupported` 写入
  信封/stderr，查询仍按原文匹配并返回结果，不改变 `ok` 与退出码。

### 2.5 `find`

```text
mdctrl find <pattern> [--limit <n>] [--path <prefix>] [--json]
```

- `pattern` 为文件名/路径片段；调用 `search.find`；
- `--limit` 默认 50；同样按 `Welcome.limits.max_results` 在握手后校验，超出返回退出码 2；
  `--path` 语义与 `search` 相同；
- JSON `data` 使用 protocol `SearchFindReply`（`hits`、`page`、`index_version`）；
- 人类输出：相对路径与可选标题，保持 server 顺序；
- `index.unavailable` 退出码 4；`path.rejected`/工作区错误退出码 3；空结果退出码 0；
- `index.pinyin` 显式启用时，`Reply.warnings` 中的 `index.pinyin_unsupported` 写入
  信封/stderr，文件名查找仍按原文匹配，不改变结果、`ok` 与退出码；
- 文件树浏览属于 TUI；CLI `find` 不降级为扫描文件系统。

### 2.6 `status`

```text
mdctrl status [--json]
```

- 依次调用 `workspace.status` 与 `index.status`；只读，不触发初始化、索引更新或重建；
- JSON `data`：

```json
{
  "workspace": { "state": "ready", "workspace_id": "opaque-id", "scan_summary": {} },
  "index": { "state": "missing", "index_version": 0, "coverage": { "complete": false } }
}
```

字段以 protocol `WorkspaceStatus` 与 `IndexStatus` 为准；嵌套对象完整输出其协议字段，
枚举使用 `snake_case` wire 值。`task` 在无任务时省略（不是 `"none"`）。

- 人类输出为键值对：工作区状态/ID、扫描覆盖、索引状态/版本、可选任务、覆盖与最近
  错误；不输出绝对路径；
- 若 `workspace.status` 失败，直接按工作区错误退出；若 `index.status` 失败，返回
  `ok=false`、对应 `ErrorInfo`（通常 `index.unavailable`，退出码 4），`data` 不伪造
  索引状态；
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
- 人类可读输出尊重终端宽度；宽字符按显示宽度对齐；不输出控制序列；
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
| 工作区 | `workspace.not_found`、`workspace.not_initialized`、`workspace.locked`、`workspace.config_invalid`、`workspace.schema_unsupported`、`workspace.schema_migration_failed`、`path.rejected`、`permission.denied` | 3 |
| 数据不可用 | `index.unavailable`、`index.busy`、`document.state_unknown`、`runtime.timeout`、`runtime.overloaded`、连接失败 | 4 |
| 运行时 | `protocol.*`、`runtime.cancelled`、`internal`、`index.failed` | 1 |
| 中断 | SIGINT/SIGTERM | 130 |

`ok=true` 对应退出码 0（MVP1；check 的 5 在 MVP2 引入）；`ok=false` 对应 1/2/3/4/
130。CLI 不解析英文 `message` 做分支，只依赖 `code`、`retryable`、`data` 与退出码。

### 3.4 人类可读输出约定

- `search`：每行包含相对路径、源码行号与摘要；末尾显示结果数/截断/`IndexVersion`；
- `find`：每行相对路径与可选标题；末尾显示结果数/截断；
- `status`：键值对，含工作区状态、扫描覆盖、索引状态/版本/任务、错误摘要；
- `init`：显示创建项、跳过项与工作区状态（不输出绝对路径/敏感内容）；
- 错误统一写 stderr：`error[<code>]: <message>`，可选 `hint`；警告也写 stderr，不改变
  退出码；不依赖颜色；
- 人类输出不承诺逐字稳定，字段/错误码与退出码稳定；快照测试固定示例文本。

## 4 模块、类型与执行流程

### 4.1 文件组织

```text
crates/mdctrl-cli/src/
  main.rs         进程入口：调用 run、处理 panic/ExitCode
  lib.rs          可测试入口：pub fn run(args, io) -> ExitCode
  cli.rs          参数解析、Command、UsageError、帮助文本
  app.rs          工作区/环境解析、embedded server 生命周期、命令分派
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
      guard = start_embedded(ServerOptions { root_hint, cwd })
      session = guard.client.handshake(hello)
      backend = CliBackend::new(session, limits, terminal)
      outcome = mdctrl_tui::run(&mut backend, TuiOptions { initial_path, ... })
      guard.shutdown()
      outcome → ExitCode
    Search/Find/Status:
      guard = start_embedded(...)
      session = guard.client.handshake(hello)
      reply = session.request_wait::<P>(request, meta, timeout)
      output envelope/human
      guard.shutdown()
  on error: map CliFailure → envelope/err + exit code
```

`start_embedded` 返回的 `EmbeddedClient` 必须处于 `Handshaking`；`handshake` 发送带
MVP1 必需原语与 `TerminalProfile` 的 `Hello`，校验 `Welcome` 后返回会话与 limits；握手
失败关闭 server 并映射为对应错误码。所有路径通过 RAII guard 确保错误时也调用
`ServerHandle::shutdown`，释放 `.mdctrl/lock` 与后台线程。

### 4.4 错误与资源处理

- 启动失败：`workspace.not_found`/`workspace.not_initialized`/`workspace.locked`/
  `workspace.not_writable` 等由 server 入口返回，CLI 映射退出码 3；
- 请求失败：`request_wait` 返回 `Ok(reply)` 时保留 `Reply.error` 原 code 与
  `Reply.warnings`，逐条放入信封/stderr；不把部分 `data` 当成成功；
- 服务端超时与本地等待超时：服务端 `runtime.timeout` 是合法 `Reply`（`ok=false`），
  保留 server `ErrorInfo`、warnings 与退出码 4；本地等待超时是 `Err(ClientError::Timeout)`，
  无 server Reply/warnings，合成 `runtime.timeout` 的本地 `ErrorInfo`
  （`retryable=true`、`details` 标记 `origin: "client_wait"`、message/hint 标明本地等待
  超时），退出码 4；`ClientError::Disconnected` 退出码 4，`Protocol`/`InvalidState` 退出码 1；
- 超时/取消：CLI 的一次性请求使用 `request_wait` 超时（默认 30 s，受 protocol
  `RequestMeta.timeout_ms` 上限约束）；收到 SIGINT/SIGTERM 时恢复默认信号退出或取消
  当前请求，退出码 130；不输出虚假成功信封；`--verbose` 记录超时来源（server reply 或
  本地等待）；
- 输出错误（stdout 断开/SIGPIPE）停止写入，不把断管当业务失败；
- 任何 panic 在 `main` 层捕获/记录诊断并返回 1，不泄露敏感数据。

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
        mut client: EmbeddedClient,
        terminal: TerminalProfile,
        required: &[PrimitiveId],
        optional: &[PrimitiveId],
    ) -> Result<Self, ClientError>;
    pub fn call<P: Primitive>(
        &mut self,
        request: P::Request,
        meta: RequestMeta,
    ) -> Result<RequestId, ClientError>;
    pub fn wait<P: Primitive>(
        &mut self,
        request: P::Request,
        timeout: Duration,
    ) -> Result<Reply<P::Reply>, ClientError>;
    pub fn close(self) -> Result<(), ClientError>;
}
```

`EmbeddedClientAdapter::wait` 直接委托 `EmbeddedClient::request_wait`，保留完整
`Reply`（含 error/warnings）；只有 `ClientError` 才转为 `CliFailure`。

`mdctrl-cli::tui_backend::CliBackend` 实现 `mdctrl_tui::Backend`：

- `send(UiRequest)`：按变体调用对应 protocol 原语（`document.view`、`document.list`、
  `search.query`、`index.update` 等），把 `RequestMeta.generation` 放入请求，并记录
  请求上下文；`Backend::send` 返回 `RequestId`；
- `poll(timeout)`：轮询 `EmbeddedClient` 响应与事件；根据 `pending` 把响应解码为
  `UiResponse`；将 `Event` 解码为 `BackendEvent`（未知 topic 忽略）；保留
  `ResponseMeta.generation`；
- `cancel(id)`：转发 `runtime.cancel`；`close()`：关闭会话/触发 server shutdown；
- `CliBackend` 不访问 TUI 状态，不改变结果顺序；TUI 通过 `BackendMessage` 收到全部
  信息。

`open` 的 TUI 退出路径：正常退出、`runtime.session_closing`、后端断开、终端错误都
经过同一清理：TUI 恢复终端 → CLI 关闭 backend → `ServerHandle::shutdown` → 释放锁 →
返回 `ExitCode`。TUI 的视图/布局/交互细节见 [tui.md](tui.md)、
[tui-interaction.md](tui-interaction.md) 与 [tui-rendering.md](tui-rendering.md)。

## 6 测试重点

- 参数解析：全局选项前后位置、`--`、缺失/多余参数、未知命令、`open --json`、
  `--json-stream`、`--limit` 边界；
- 命令处理：`init` 幂等/嵌套根/已有 `mdctrl.toml` 字节保留；`status` 字段；`search`/
  `find` 路径前缀与索引不可用；`open` 退出码；
- 输出：JSON 信封 schema、错误对象、warnings（含 `index.pinyin_unsupported`）、
  stdout/stderr 隔离、颜色/TTY 差异、SIGPIPE；
- 退出码映射：工作区/数据/协议/中断/用法；服务端超时与本地等待超时的输出与退出码区分；
- 命令警告：显式启用 `index.pinyin` 时 `search`/`find`/`status` 保留警告且不改变结果、
  `ok` 与退出码；
- embedded client：握手、完整 `Reply` 与 `ClientError` 区分、超时、取消、关闭清理、锁释放；
- CLI 进程集成：`assert_cmd` + 临时工作区；不依赖真实 TTY/网络。

详细测试层次与 CI 见 [ci-testing.md](ci-testing.md)。
