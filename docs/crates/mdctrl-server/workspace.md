# 工作区与文档观察

> 文档状态：已确认 · 最后复核：2026-12-11

## 根发现、锁与初始化

从显式工作区、当前目录或打开文件的父目录向上查找，先规范化起点，取最近含 `mdctrl.toml` 或 `.mdctrl/` 的目录，解析真实根。外层扫描遇到内层根即停止下钻。将标记组合、磁盘 schema 交给 core 分类，打开元数据时另行检查损坏。启动与显式 `mdctrl init` 共用这个入口。[core 根语义与状态](../mdctrl-core/workspace.md#3-根语义)

| 磁盘条件 | 在接受 `runtime.hello` 前执行的操作 |
| --- | --- |
| 两个标记均缺失 | 普通启动返回 `workspace.not_found`。显式 init 以选定目录为根创建。 |
| `SharedOnly` | 建立最小锁目录与锁文件，取得独占锁，补齐本地目录、`config/local.toml` 与 `meta.toml`，保留共享配置的原始字节。 |
| `LocalOnly` | 加载有效本地状态，缺共享层时以默认配置为基础接受握手，报告 LocalOnly。退出后 init 可补共享文件。部分初始化缺少必需元数据时报告 `workspace.not_initialized`。 |
| 两者俱全 | 加锁后重新读取标记。schema 当前且校验成功为 `Ready`。schema 较新为 `workspace.schema_unsupported`，持久状态损坏为 `workspace.state_invalid`。 |
| `Migrating` | 独占期间先做一致的历史库备份（包含已提交日志数据），并备份配置与元数据。逐步迁移并核验，最后更新 `meta.toml` 的 schema，保留 WorkspaceId。中断从备份或已完成步骤恢复，用备份替换历史库按[恢复顺序](history.md#打开恢复与清理)进行。失败保留备份，返回 `workspace.schema_migration_failed`，不开放握手。 |

锁守卫覆盖初始化、迁移、服务和排空。锁文件可跨重启存在，以操作系统独占锁判断占用。争锁失败只读 `server.json` 发现 daemon，连接并在 Welcome 中复核工作区 ID；无可接入端点（包括另一个 embedded）返回 `workspace.locked` 与可得的 LockInfo。持有者资料仅供发现和诊断，不能授权或证明持锁。崩溃后仅新持锁者可清理旧端点，归属判断见[旧端点的回收](#旧端点的回收)。[启停顺序](README.md#启动与关闭)

init 持锁后逐项补缺，生成一次 WorkspaceId，与 schema 同存 `.mdctrl/meta.toml`。确认 `.gitignore` 覆盖 `.mdctrl/`，需要时追加规则，保留已有行。仅在缺失时用临时文件准备共享配置，以“不覆盖现存文件”的方式落位，期间别人创建的配置也要保留。遇写失败报告 `workspace.not_writable` 与失败步骤，重试先重读磁盘。`history/` 与本机配置需要备份，`cache/` 可重建，`logs/` 可清理。即使当前目录属于 Git 仓库，也始终按 mdctrl 的两个标记选根；Git 根只用于可选元数据。未决写入证据的清理另有归属检查。[本地目录角色](../mdctrl-core/workspace.md#5-mdctrl-结构)

### `server.json`

`server.json` 记录当前持锁实例，供争锁方发现 daemon 端点、生成 `workspace.locked` 所带的 LockInfo，以及诊断。持锁只由操作系统锁证明；连接方仍在 Welcome 中核对 `workspace_id`，文件内容不构成授权。

```json
{
  "format": 1,
  "instance_id": "48213-1765353600000",
  "workspace_id": "…",
  "mode": "Daemon",
  "pid": 48213,
  "started_at": "2026-12-10T08:00:00.000Z",
  "server": { "name": "mdctrl", "version": "0.1.0" },
  "protocol_version": { "major": 1, "minor": 0 },
  "wire_schema_version": 1,
  "state": "Serving",
  "endpoint": { "kind": "UnixSocket", "address": "/run/user/1000/mdctrl/3f9a0c1d2b4e5f60-48213-1765353600000.sock" }
}
```

| 字段 | 含义 |
| --- | --- |
| `format` | 文件格式版本，从 1 开始。读取方忽略未知字段；`format` 大于自身支持的值时不使用 `endpoint`，只读取 LockInfo 所需字段。 |
| `instance_id` | `{pid}-{启动 UTC 毫秒}`，用于核实端点与临时文件属于哪个实例。 |
| `workspace_id` | 与 `meta.toml` 相同。与读取方所见的 `meta.toml` 不一致时，整份文件视为陈旧。 |
| `mode`、`pid`、`started_at`、`protocol_version` | 依次对应 LockInfo 的同名字段。`mode` 取 `Embedded` 或 `Daemon`；`protocol_version` 为本实例支持的最高版本。 |
| `server` | ServerInfo 的 `name` 与 `version`。 |
| `wire_schema_version` | daemon 接受的 WireSchemaVersion。 |
| `state` | `Starting`、`Serving` 或 `Draining`。 |
| `endpoint` | 仅 daemon 在端点开始接受连接后出现。`kind` 取 `UnixSocket` 或 `NamedPipe`，`address` 为 socket 路径或管道名。该值只留在本机文件中，不进入 LockInfo、日志或协议消息。 |

字段名使用 `snake_case`，枚举写变体名，时间使用 RFC 3339 UTC 毫秒字符串，与 [protocol 的序列化约定](../mdctrl-protocol/base.md#81-序列化)一致。

| 时机 | 持锁实例的动作 |
| --- | --- |
| 取得锁后、init 或迁移前 | 按下文[旧端点的回收](#旧端点的回收)清理本工作区的遗留 socket；旧文件中的 `endpoint` 只作诊断线索，不作为删除依据。删除遗留的 `server.json.tmp-*`。写入 `state = Starting`，不带 `endpoint`。 |
| embedded 开始接受握手 | 改写为 `Serving`。 |
| daemon 端点开始监听 | 写入 `endpoint` 并改为 `Serving`。写入失败时关闭端点、按启动失败退出。 |
| 进入排空 | 改写为 `Draining`，`endpoint` 保留以便诊断。 |
| 正常关闭 | 关闭端点，删除 `server.json`，最后释放锁。 |
| 排空超时或崩溃 | 文件保留，由下一个持锁实例覆盖。 |

每次写入都在 `.mdctrl/` 内建立 `server.json.tmp-{instance_id}`，写完并刷新后原子替换目标。Windows 上读取方短暂打开文件可能导致替换失败，每次写入最多重试 5 次，间隔 20 ms。embedded 写入失败只记诊断：争锁方此时得到不含详情的 `workspace.locked`，本实例照常服务。

#### 端点位置与命名

- Unix：端点目录按顺序检查三个候选：`$XDG_RUNTIME_DIR/mdctrl/`、`$TMPDIR/mdctrl-{uid}/`、`/tmp/mdctrl-{uid}/`（环境变量未设置的候选跳过）。目录不存在时由 server 以 `0700` 创建；随后用 `lstat` 核对它是目录而非符号链接、属主为当前 uid、权限不含组与其他用户位，并且完整 socket 路径不超过 100 字节。不满足任何一项时该候选不可用，记诊断后检查下一个，daemon 使用第一个可用的候选。三个候选都不可用时 daemon 不开放 IPC，按启动失败报告。embedded 不建立 IPC 端点，不做这项检查。
- socket 文件名为 `{workspace_key}-{instance_id}.sock`，`workspace_key` 取 WorkspaceId 的 SHA-256 前 16 个十六进制字符。每个实例使用新文件名，因此旧文件即使留在原处也不会阻塞新实例监听。
- Windows：命名管道 `\\.\pipe\mdctrl-{workspace_key}-{instance_id}`，以 `FILE_FLAG_FIRST_PIPE_INSTANCE` 创建并限定当前用户 ACL。管道随进程退出由系统回收，没有需要清理的文件。

#### 旧端点的回收

持锁实例在所有通过安全检查的候选目录中查找本工作区的旧 socket，不可用的候选目录不进入、不删除其中任何文件。一个文件同时满足下列全部条件时才删除：

1. 位于通过上面安全检查的候选目录中，文件名匹配 `{本工作区 workspace_key}-{instance_id}.sock`，且 `instance_id` 与本实例不同；
2. `lstat` 显示它是 socket 文件（不是符号链接或普通文件），属主为当前 uid；
3. 对它发起连接得到“拒绝连接”（`ECONNREFUSED`），说明没有进程在监听。

本实例持有工作区锁，本工作区不可能还有另一个存活的 server，所以满足以上条件的文件只能是本工作区旧实例崩溃后的遗留。连接成功、超时或返回其他错误时保留该文件并记诊断，因为监听者不是本工作区的 server。文件名、目录或属主任一不匹配的路径一律不动，包括旧 `server.json` 中记录、却指向端点目录之外或其他文件名的地址；这种情况只记诊断。

证据不足从不阻塞启动：本实例照常用新的文件名监听，保留下来的旧文件留给用户处理。只有三个候选目录全部不可用时 daemon 才启动失败；embedded 不建立端点，不受影响。

争锁方只在取锁失败后读取，大小上限 64 KiB。文件缺失、无法解析或 `workspace_id` 不符时返回不带 LockInfo 的 `workspace.locked`。`state = Serving` 且有 `endpoint` 时连接并握手，Welcome 中的 `workspace_id` 不符或连接失败时返回带 LockInfo 的 `workspace.locked`。`Starting` 与 `Draining` 不连接，直接返回带 LockInfo 的 `workspace.locked`。

### `sessions/`

server 为每个 client 持有的工作区会话是运行时状态：SessionId、绑定的主体与能力、协商结果、TerminalProfile、请求表、幂等表、订阅、Job、Agent 报告与媒体关注计数，全部只在内存中，断开即释放。焦点、滚动、选择、窗格、键位、主题与视图布局属于 client。[架构状态所有权](../../architecture.md#7-状态所有权) · [断开与重连](transport.md#断开重连与排空)

当前协议没有读取持久会话数据的原语，因此本版本 server 不向 `sessions/` 写入任何文件，每次连接都从默认会话开始：完成握手，按需订阅，再读取当前快照。这就是 core 所说的“丢失后重建默认会话”。

- init 与启动时补建空目录，目录缺失不是错误。
- server 不读取、不清理目录中的现有文件，以便旧版本程序与新版本共用同一工作区时互不破坏。
- 运行时身份、授权、请求、Job、订阅、Agent 报告、待审批提案与撤销缓存一律不写入这里。
- 以后如需持久会话数据，先在 protocol 增加对应原语，再在本节定义文件格式，并提升 `WorkspaceSchemaVersion`。

## 配置写回与热加载

1. 两个 TOML 层各自按原始字节计算 `ConfigFingerprint`。启动以默认、共享、本地、启动参数的次序组装有效配置；键所属层由 core 定义。未知键警告并保留，非法类型拒绝，读取配置只展示凭据引用。
2. User 调用 `workspace.config.set`，指定目标层。配置写入者串行读取该文件，应用 Set/Unset（数组和表整体替换），保留未涉及项。提供基准时必须匹配，失配返回 `workspace.config_conflict`；省略基准从当前文件应用变动。本地改团队键、共享层写凭据返回 `workspace.config_forbidden`。
3. 先用所有层校验拟写结果。`dry_run` 只返回差异。实际写入保留旧字节，在目标目录准备临时文件，复核基准并原子替换，再重读并组装。重载失败时恢复原文件、保留内存旧配置并报错；如回滚本身失败，保留故障证据并报告磁盘与内存的差别。
4. 有效快照发布后才发 `workspace.config_changed`。监听两份配置，以指纹合并自身写回的通知；外部写坏配置时继续使用旧快照，启动时无可用快照则返回 `workspace.config_invalid`。include/exclude 变更重新扫描，分词器变更调度重建，标签注册表变更重新校验摘要，宿主按受影响分区更新授权或工具。插件安装和移除复用这一写入者。[配置分区与失效](../mdctrl-core/workspace.md#75-变更与校验) · [配置请求](../mdctrl-protocol/domain/workspace.md#4-配置载荷)

配置监听也可能与写回并发。运行中串行消费配置事件，按原始字节指纹识别自身写回；若外部编辑在失败回滚前又改了目标，必须核对当前文件仍是本次写出的版本。无法证明可安全恢复时保留现场、记录回滚失败，维持旧有效快照，等待合法文件重新加载。

## 路径、覆盖与身份

工作区内以 `DocumentPath` 区分文档。重命名留下旧路径的历史和新路径的记录。读取、编辑、链接与媒体共用 workspace 的边界检查。外来文档路径先按 UTF-8、斜线分段及长度校验，拒绝空段、点段、盘符、UNC、绝对路径、NUL 及大小写变体的内部目录。Markdown 相对目标先按来源目录解析，再校验得到的目标。按真实路径分量检查根、嵌套根与内部目录；新建文件检查现有父目录并固定解析目标。写入拒绝系统保留名、Windows 尾点或空格别名。文档入口限文档范围，资源入口另验类型与大小；宿主内部按区域访问数据库、日志与凭据。[路径规则](../mdctrl-core/workspace.md#6-路径规则) · [最终复核](write-path.md#写门内的提交顺序)

扫描默认包括 Markdown，遵守 include、exclude 与 Git 忽略，`index.include_ignored` 可显式纳入被 Git 忽略的 Markdown 供检索和反链。硬排除内部目录和内层根。默认不跟随符号链接，开启后检查真实目标并按目录身份防循环。不能表示为协议路径的文件名跳过并记诊断。扫描器同时记录成功枚举区域与失败原因，供本轮差分使用。

| 现场证据 | Document 与列表 | History 与索引 |
| --- | --- | --- |
| 在范围内，受控读取成功 | `Present`，计算原始字节指纹 | 当前观察交 History，当前模型可供索引 |
| 知道文件存在，但权限、编码或大小限制使读取失败 | `Unreadable`，保留最后可读摘要，打开返回 `document.unreadable` | 进入 Unreadable 时记录变化，旧索引标过期 |
| 整个目录无法枚举 | 已知路径 `Unknown`，未知条目数保持未知。取 View 返回 `document.state_unknown` | 只改变 head 的状态，保留节点、change 和旧索引，记录 failed region |
| 权威枚举确认路径已消失或单独复查确认缺失 | `Deleted`，从列表移出，打开返回 `document.not_found` | 记录删除，移除索引项。仅收到监听删除提示仍需复查 |

`document.list` 分页返回已知的前三类及扫描完整性。`workspace.status` 返回本轮 ScanSummary，覆盖变化或扫描完成发布 `workspace.scan_updated`。单纯的枚举缺口由此通知列表与依赖方，不为 Unknown 虚构 Deleted 等文档变更原因。后续成功枚举时只清除已经复查过的缺口，重新读取受影响路径。[文档状态](../mdctrl-core/document.md#3-状态与生命周期) · [覆盖报告](health.md#三种覆盖范围)

## 从文件字节到同一份观察

workspace 按路径串行接受读结果。按同一打开的文件取得字节、大小与时间；读取期间目标已换或数据不稳定时重新排队。mtime 用于筛选，内容比较使用原始字节（含 BOM 与实际换行）的不透明指纹。首次可读或与已发布版本不同的内容，在发布时按本次 server 生命周期分配单调 `DocumentRevision`；重复观察同一内容沿用可读版本。状态缺口保留上次可读版本，重启后修订号重新计数。跨重启匹配、exact 及写入基准都只比较指纹。[版本](../mdctrl-protocol/base.md#4-版本)

读者持有不可变快照。server 为每条路径分别记录下面三项状态。本篇及其他篇章所说的“已发布版本”只指第一项。

| 状态 | 内容 | 何时改变 |
| --- | --- | --- |
| 已发布观察 | 最近一次走完时点③（或在①直接发布）的 DocumentObservation。它的版本就是该路径的**已发布版本**。Document 快照、`document.list`、`document.metadata`、exact 比较、View 与索引都以它为准。 | 只在发布时改变。 |
| 当前目标 | 最近一次被接受的读取结果，包括指纹、读取时刻、来源与解析选项。 | 每次接受读取结果都先改写它，不论指纹是否等于已发布版本。 |
| 在途解析 | 至多一个正在运行的解析任务和一个待执行目标，各自记下所针对的指纹与解析选项。 | 登记、取走或完成时改变。 |

每接受一次读取结果，按以下顺序处理，处理完毕才接受该路径的下一次读取结果：

1. 把它写为当前目标，以读取时刻作为 `observed_at`。
2. 使不再匹配的在途结果失效。待执行目标的指纹与新目标不同就撤销。正在运行的任务不中断，完成时与届时的当前目标比较，不一致就丢弃。尚未结算的 ServerWrite 目标例外，见下文。
3. 决定后续动作。读到不可读、已删除或超过大小上限时不需要解析，直接形成观察并发布。可读时与**比较基准**比较：比较基准是已发布版本；该路径有尚未结算的 ServerWrite 目标时，改为该目标的指纹。指纹相同时只形成纯观察，刷新观察时间，不解析、不分配修订号、不发事件；与正在运行任务的指纹相同时沿用该任务；其余情况登记为待执行目标，替换旧的待执行目标。

每路径同时最多一个解析任务在运行、一个待执行目标。工作线程对整篇源码调用 render，AST、SourceMap 与 DocModel 共享该版源码。完成时分派线程核对路径、指纹与解析选项是否仍等于当前目标，只有仍匹配才能进入时点②形成观察并安装模型。

读取请求只以已发布版本作答，不比较当前目标或磁盘指纹：

- `document.list` 与 `document.metadata` 立即返回已发布版本及其元数据，不等待。
- `document.view` 只在该路径**稳定**时作答：当前目标就是已发布版本，也没有尚未结算的 ServerWrite 目标。不稳定时，请求把当前目标提到交互队列并等待，直到目标发布或回到已发布版本。稳定后，latest 返回已发布版本的 View；exact 的指纹等于已发布版本时返回该版 View，否则返回 `document.version_mismatch`，详情携带完整的已发布版本。

View 在不稳定期间等待，是因为已发布版本的模型可能已被缓存淘汰，而磁盘上已没有它的字节，无法再构建；统一等待让同一时序只有一种结果，不取决于缓存状态。等待受原请求的超时限制，超时返回 `runtime.timeout`，解析继续；文件持续变化使目标始终领先时，请求以超时结束，client 可在 `document.changed` 后重试。View、错误详情和元数据携带的 `DocumentVersion` 都来自同一份已发布观察，不拼接一个观察的指纹与另一个观察的修订号，也不能把旧模型的标题、坐标或诊断贴到新版本。局部语法错误带诊断继续；致命解析失败的处理见[解析限制](#解析限制)。[整篇解析与调度](../mdctrl-render/parse.md#7-解析契约与调度边界) · [exact 语义](../mdctrl-protocol/domain/document.md#2-身份与版本)

对于当前可读快照，server 从 DocModel 提取 frontmatter、标题、大纲、原始链接与标签，用 core 归一化生命周期和标签。标题优先取 frontmatter 的标题，其次取首个标题；遇多个内置标签取第一个并记录诊断，自定义标签去重、未注册的保留并提示。生命周期字段缺失或取值非法时为 Unknown，与文件读取状态独立。生命周期随正文进入同一提案，投影摘要时内置标签在前；`document.metadata` 返回摘要与 frontmatter。非可读观察可缺版本与元数据。server 将路径、状态、可读版本、元数据、观察时间、来源封为**同一份 DocumentObservation**，一次分派同时给 Document 与 History；不让 history 另读磁盘猜版本。纯观察只更新观察时间。

core 要求 `Present` 观察携带本版元数据，而元数据来自本版 DocModel，所以一次内容变化分三个时点：

| 时点 | 发生什么 | 读者看到什么 |
| --- | --- | --- |
| ① 接受读取结果 | 计算指纹，先改写当前目标并使不再匹配的在途结果失效，再与比较基准比较：相同则只形成纯观察、刷新观察时间；不同则等待解析。不分配修订号、不发事件。 | Document、History、索引仍是已发布版本，`document.metadata` 返回该版本与它的元数据，二者成对。 |
| ② 解析完成且仍是当前目标 | 分配 `DocumentRevision`，用本版 DocModel 提取元数据，形成**同一份 DocumentObservation**，安装模型。 | 同上，此时还没有发布。 |
| ③ 发布 | 同一观察一次分派给 Document 与 History；History 提交成功为 `Synced`，拒写为 `Lagged` 并保留补记输入。随后 Document 发布新快照与 `document.changed`，索引消费同版 DocModel。 | 新版本、新元数据、新 View 同时可见。 |

①到③之间如果又接受了读取结果，就回到①，旧目标不会进入②。读到的字节恰好回到已发布版本时也是如此：没有新内容需要发布，但在途的旧目标同样失效。因此订阅者不会看到“新版本配旧元数据”，过期的解析结果也无法覆盖较新的观察。

server 写入已确认落位时，写入的字节同样走这三个时点，作为该路径的交互优先目标。它的观察必须形成并结算，不因之后读到的外部变化而失效。在它结算前，后续读取以它的指纹为比较基准，与它不同的外部内容登记为它之后的待执行目标，在它发布后按顺序发布。历史拒写时它照常发布，事件标 `Lagged`。读取发现 `Unreadable`、`Deleted` 或超过大小上限时不需要解析，在①直接形成观察并发布。[core 观察合并规则](../mdctrl-core/document.md#4-观察与版本) · [观察事务](history.md#观察事务) · [View 缓存](README.md#view-装配与缓存)

同一路径 A→B→A 有两种时序，结果不同：

| 时序 | 改回 A 时的比较基准 | 可观察结果 |
| --- | --- | --- |
| A 已发布，B 正在解析、从未发布，文件改回与 A 相同的字节 | 已发布版本 A | 当前目标改为 A，B 失效。A 等于比较基准，只形成纯观察，history 合并观察时间，不追加 change。B 最后返回时与当前目标 A 不符，结果丢弃。metadata、View 与索引始终对应 A，不发 B 的 `document.changed`，也不发 `history.changed`。 |
| B 已走完③后，文件才改回 A | 已发布版本 B | A 与 B 不同，登记为目标。DocModel 缓存仍有 A 的同键模型时跳过解析，否则重新解析。②分配大于 B 的新修订号，③发布：history 追加一条 B→A 的 Modified change，订阅者收到 `document.changed` 与 `history.changed`。A 的指纹以前出现过不影响判断。 |

## 初扫期间连续保存

```mermaid
sequenceDiagram
  participant FS as 文件系统
  participant W as workspace
  participant R as 解析 worker
  participant H as History 与索引
  W->>FS: 开启监听并开始枚举
  FS-->>W: 初扫读到 A
  W->>R: 解析 A
  R-->>W: A 完成，仍为当前目标
  W->>H: 观察 A（版本 + A 的元数据）发布
  FS-->>W: 首次保存后实际读取 B
  Note over W: ① B 登记为目标
  W->>R: 解析 B（该路径唯一的运行任务）
  FS-->>W: 第二次保存，缓冲路径提示
  W->>FS: 追赶缓冲，重新读取
  FS-->>W: 当前是 C（改了 frontmatter 标题）
  Note over W: ① C 登记为待执行目标，B 失去发布资格，不另起任务
  R-->>W: B 完成
  Note over W: 复核：目标已是 C，丢弃 B 的模型、元数据与诊断
  W->>R: 解析 C
  R-->>W: C 完成，仍为当前目标
  Note over W: ② 分配修订号，用 C 的模型提取元数据，形成观察 C
  W->>H: ③ 同一观察 C 交 Document 与 History，发布 document.changed，交付同版索引材料
```

1. 启动先建立递归监听并接收路径提示，再开始初扫。监听缓冲与扫描使用同一工作区，启动可按具体路径服务。监听建立失败则标记降级，初扫后全量对账，并周期轮询。
2. 例中初扫读到 A；编辑器第一次保存 B，扫描或按路径读取实际取得 B，派发解析 B；第二次保存 C 的路径提示已入缓冲。扫描结束在锁内交换缓冲批次，重读这些路径并计算指纹，追赶期间新到提示进入下一批。排空与切入持续监听在同一调度点交接。缓冲溢出、递归监听有缺口或分支切换造成事件风暴时，全量比较清单和指纹。
3. 按[三个时点](#从文件字节到同一份观察)推进。读到 C 时（①）只登记 C 为新目标，B 随即失去发布资格；B 的解析仍在运行，该路径不启动第二个任务。B 返回后调度者复核，目标已是 C，B 的模型、元数据和诊断全部丢弃，再解析 C。C 解析完成且仍是目标时（②），从 C 的模型取得新标题与生命周期，形成观察 C；随后（③）Document 与 History 消费这同一份观察，提交后发 `document.changed`，历史拒写时事件标 `Lagged`。B 从未形成合格观察，历史记录 A、C，不为 B 补记；B 若在 C 被读到之前已经走完③，它是真实提交的观察，历史保留 A、B、C。仅看两条路径提示无法恢复中间字节。
4. 从①到③之间，已发布版本仍是 A，当前目标是 C。各读者按[读取请求的规则](#从文件字节到同一份观察)作答，见下表；搜索与反链仍读包含 A 的旧 IndexVersion。③之后所有读者同时看到版本 C 与 C 的元数据，索引随后提交 C 的材料。断言任何时刻都不会出现“C 的版本配 B 或 A 的元数据”，B 的结果不能写入 C 的模型缓存、诊断、历史头、全文或链接图。[索引提交](index.md#快照与增量提交)

| 请求 | C 发布前（已发布 A，当前目标 C，路径不稳定） | C 发布后（已发布 C，路径稳定） |
| --- | --- | --- |
| `document.metadata` | 立即返回 A 的完整版本与 A 的元数据 | 返回 C 的完整版本与 C 的元数据 |
| latest View | 等待。C 发布后返回 C 的 View | 立即返回 C 的 View |
| exact(A) | 等待。C 发布后与已发布的 C 比较，返回 `document.version_mismatch`，详情为 C 的完整版本 | 立即返回失配，详情为 C 的完整版本 |
| exact(C) | 等待。C 发布后返回 C 的 View | 立即返回 C 的 View |
| exact(B) | 等待。C 发布后返回失配，详情为 C 的完整版本 | 立即返回失配，详情为 C 的完整版本 |

表中的等待都受原请求超时限制，超时返回 `runtime.timeout`。若 C 发布前文件又改回 A，C 失效，路径以 A 回到稳定，等待中的 latest 与 exact(A) 返回 A 的 View，exact(C)、exact(B) 返回详情为 A 的失配。错误详情中的版本总是某一份已发布观察的完整 `DocumentVersion`，不会出现“C 的指纹配 A 的修订号”。

代入 A→B→A 且 B 从未发布的情形：B 解析期间路径不稳定，exact(A) 等待；文件改回 A 后 B 失效，路径以已发布的 A 回到稳定，exact(A) 返回 A 的 View，不会因已失效的 B 返回失配。同期的 exact(B) 返回详情为 A 的失配，这是真实的失配，因为 B 从未成为已发布版本。

## 解析调度与限制

render 的 parse 与 doc-model 是纯函数，调度、缓存与限制值由 server 决定。[render 调度边界](../mdctrl-render/parse.md#7-解析契约与调度边界) · [布局缓存](../mdctrl-render/layout.md#10-缓存与调度)

### 每条路径的读取与解析槽

每条路径有两部分状态：读取部分决定何时读文件、登记目标（时点①）；解析槽决定何时解析，以及解析结果能否形成观察并发布（时点②③）。读取在解析运行时照常进行。

```mermaid
flowchart LR
  H[监听提示] --> D[防抖：安静 150 ms 或累计 1 s]
  D --> R[读取文件]
  S[server 写入结算、扫描] --> R
  R --> U[改写当前目标，使不再匹配的在途结果失效]
  U --> K{不可读、已删除或超大？}
  K -->|是| N[直接形成观察并发布]
  K -->|否| F{指纹等于比较基准？}
  F -->|是| T[纯观察：只更新观察时间]
  F -->|否，与运行中任务相同| P[沿用运行中任务]
  F -->|否| G[登记为待执行目标]
```

比较基准是已发布版本；有尚未结算的 ServerWrite 目标时是该目标。下图是解析槽的状态，“当前目标”每次都已按上图先行改写。

```mermaid
stateDiagram-v2
  [*] --> Idle
  Idle --> Queued: 当前目标不等于比较基准
  Queued --> Queued: 新目标替换待执行目标
  Queued --> Idle: 当前目标回到比较基准，撤销待执行目标
  Queued --> Parsing: worker 取走当前目标
  Parsing --> Superseded: 当前目标改为其他指纹，含回到已发布版本
  Superseded --> Parsing: 当前目标又回到运行中任务的指纹
  Superseded --> Superseded: 替换或撤销待执行目标
  Parsing --> Idle: 完成且仍为当前目标：形成观察、安装模型、发布
  Superseded --> Queued: 完成，丢弃结果，调度待执行目标
  Superseded --> Idle: 完成，丢弃结果，当前目标等于比较基准
```

尚未结算的 ServerWrite 目标不会进入 Superseded：之后读到的外部内容只能成为它后面的待执行目标。`document.view` 请求的版本没有模型时，把该路径当前目标提到交互队列，不新建并行任务。

| 触发 | 处理 |
| --- | --- |
| 监听提示 | 按路径防抖：最后一次提示后安静 150 ms 才读取；连续提示时从第一次起最迟 1 s 读取一次。编辑器“写临时文件再改名”的保存在窗口内合并为一次读取。 |
| server 写入落位、撤销 | 不防抖，读回字节后作为交互优先目标解析，形成 ServerWrite 观察并随写入结算提交。 |
| `document.view` 请求的版本没有模型 | 不防抖，进入交互队列。 |
| 初扫与全量对账 | 按枚举顺序读取，解析进入后台队列。文档在自己的观察发布后出现在清单中，扫描是否完成由 ScanSummary 表达。 |
| 解析选项或 parser 版本变化 | 所有 DocModelKey 失效。已打开文档进交互队列重解析，其余文档在下次查看或索引需要时进后台队列。 |

每条路径同时最多一个解析任务在运行、一个待执行目标；更新的目标替换待执行目标。DocModel 缓存已有目标指纹的同键模型时不再解析，直接进入时点②。完成时按[观察的接受规则](#从文件字节到同一份观察)与当前目标核对，过期结果丢弃，然后才调度待执行目标。

### 并发与优先级

- 解析 worker 数为 `available_parallelism − 1`，限制在 1 到 4 之间。
- 两个队列：交互队列（等待中的 View、已打开文档）与后台队列（扫描、索引追赶、选项变更）。worker 先取交互队列；worker 多于 1 个时，后台任务最多占用 worker 数减 1，保证总有一个 worker 可以处理交互任务。任务之间切换，运行中的解析不中断。
- 解析本身不设超时，耗时由下面的限制约束。等待解析的 View 请求受请求自身的 `timeout_ms` 约束，超时返回 `runtime.timeout`，解析继续，模型安装后可直接命中。

### 模型与布局缓存

| 缓存 | 键 | 容量与淘汰 |
| --- | --- | --- |
| DocModel | DocModelKey（文档指纹 + parser 版本 + 解析选项版本） | 按估算字节数 LRU，上限 128 MiB。在途 View 与正在抽取的索引任务持有的条目不淘汰。 |
| DocLayout | DocModelKey + width | 按估算字节数 LRU，上限 64 MiB。不同会话相同宽度共用条目。DocModel 被淘汰时，其所有布局一并失效。 |

### 解析限制

| 限制 | 值 | 超出时 |
| --- | --- | --- |
| 单文档字节数 | 8 MiB | 读取阶段判定，文档为 `Unreadable`，打开返回 `document.unreadable`，不进入解析。 |
| AST 节点数 | 1,000,000 | fatal `ParseError` |
| 块嵌套深度 | 诊断阈值 64，fatal 阈值 128 | 超过 64 产生输入诊断并继续；超过 128 为 fatal `ParseError` |
| 单行字节数 | 64 KiB | 输入诊断，继续解析与布局 |

这些值是 server 常量，不属于配置键。它们随解析选项一起传给 render，并计入解析选项版本；修改任一值都会使已有 DocModelKey 失效。

fatal `ParseError` 时，该版本仍在时点②形成 `Present` 观察：版本为新指纹，元数据按非法 frontmatter 处理（为空、生命周期 `Unknown`）并附诊断，不安装模型；旧模型保留其原版本标签，不会被当作新版本的模型。请求该新版本的 `document.view`：超限返回 `document.unreadable`，`details.reason` 为 `parse_limit`；parser 内部失败返回 `internal`。内容更新后重新解析。

`document.unreadable` 的 `details` 按 core 的约定携带路径与原因，`reason` 取 `permission_denied`、`invalid_utf8`、`size_limit` 或 `parse_limit`。[core 错误码映射](../mdctrl-core/error.md)

### 新版本何时可读

protocol 不另设“视图就绪”事件。`document.changed` 在时点③发布，此时本版模型已经安装，client 随即请求的 View 直接命中。若请求时该路径还有更新的目标未发布，View 请求等待路径回到稳定后，按届时的已发布版本作答，规则见[读取请求的规则](#从文件字节到同一份观察)。媒体区域的就绪仍由 `media.ready`、`media.failed` 通知。

## 实现验证

- 在自定义共享配置含注释、init 中断、准备期间出现同名文件三种情况下重复 init，核对原文件字节与已有 WorkspaceId。
- Linux、Windows、WSL 挂载盘分别运行两进程竞争、持锁进程崩溃、递归新增目录与监听溢出试验。事件不可靠时使用轮询；无法可靠独占的卷拒绝可写服务。
- 旧端点回收：持锁 daemon 被 `kill -9` 后重启，候选目录中的旧 socket 被删除；把旧 `server.json` 的 `endpoint` 改成同一用户另一个正在监听的服务的 socket、候选目录之外的路径或其他工作区前缀的文件，重启后这些文件原样保留，日志有诊断，新实例照常启动。
- 端点目录回退：把首选目录改成 `0755` 或替换为符号链接、第二个候选安全时，daemon 在第二个候选中监听，`server.json` 记录该地址，首选目录中的文件不被删除；三个候选全部不安全时 daemon 报告启动失败；两种情况下 embedded 都正常启动。
- 用非 UTF-8 路径和内容、CJK 文件名、超长文件、不可枚举目录和暂时占用的文件分别测试覆盖。恢复权限后区分从 Unreadable 恢复与补全 Unknown。
- 用内部目录符号链接、大小写变体、Windows 短名和硬链接测试文档与资源两入口。路径字符串不能识别硬链接身份；实现期核验文件身份与别名处理，无法确认边界时拒绝相应访问。
- 用编辑器“临时文件 + 改名”保存、连续每 100 ms 写一次的脚本与一次性批量改动，检查读取次数符合 150 ms 安静窗口与 1 s 上限，且最终模型对应最后内容。
- 给解析注入 500 ms 延迟：B 解析期间保存修改了 frontmatter 标题与生命周期的 C，断言同一路径从未有两个解析任务同时运行；B 返回后被丢弃且没有发布任何事件；C 解析完成后才发出唯一一次 `document.changed`，事件后读取的 `document.metadata` 是 C 的版本与 C 的标题、生命周期；事件前读取的始终是 A 的版本与 A 的元数据；C 的模型、诊断与索引条目都不含 B 的内容；让 history 拒写时同一断言成立且事件标 `Lagged`。
- 同样注入延迟，验证 A→B→A 的两种时序：A 已发布、B 解析期间写回 A 的原字节，并让 B 最后返回，断言 metadata、View 与索引始终为 A，没有 B 的 `document.changed`，history 没有新增 change；B 发布后再写回 A，断言发布一次修订号更大的 A，history 追加 B→A 的 change 并发出两类事件。在 B 解析期间与 C 解析期间分别发送 latest、exact(A)、exact(B) 与 exact(C)，核对返回与上文表格及 A→B→A 的推演一致；把 A 的模型从缓存中逐出后重复一次，结果不变；错误详情中的版本总是某一次已发布观察的完整版本。
- server 写入 W 已确认落位、W 解析期间外部改回写前内容 A：断言 W 仍以 ServerWrite 发布并结算，随后 A 作为新观察发布；history 拒写时两次发布都标 `Lagged`。
- 后台初扫数千篇文档时打开一篇未解析文档，测量 View 等待时间，确认交互任务不排在后台积压之后。
- 用 8 MiB 边界、百万节点、深度 64 与 128、64 KiB 单行的夹具，核对诊断、fatal 错误码与 `details.reason`；含 CJK 长行的夹具同时检查窄终端布局。
