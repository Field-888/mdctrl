# 工作区、扫描与监听

> 文档状态：评审中 · 最后复核：2026-12-23

> 说明根发现、初始化、独占锁、配置、扫描、监听与受控读取，以及对外可见的文档清单。

**负责人**：ylgd0915

**相关文档**：[server 阶段设计](README.md) · [装配与关闭](assembly.md) · [文档与模型](document-model.md) · [长期工作区设计](../../../crates/mdctrl-server/workspace.md) · [core 工作区](../../../crates/mdctrl-core/workspace.md)

**目录**

- [1 源码文件](#1-源码文件)
- [2 根与锁](#2-根与锁)
- [3 初始化](#3-初始化)
- [4 配置](#4-配置)
- [5 扫描](#5-扫描)
- [6 监听、对账与轮询](#6-监听对账与轮询)
- [7 路径与受控读取](#7-路径与受控读取)
- [8 已发布清单与状态](#8-已发布清单与状态)
- [9 异常与降级](#9-异常与降级)
- [10 实现顺序与验证](#10-实现顺序与验证)

## 1 源码文件

```text
src/workspace/
  mod.rs          模块导出、workspace.reconcile 的命令类型
  open.rs         加锁、状态判断与 OpenedWorkspace
  service.rs      workspace 服务：workspace.status、workspace.reconcile
  state.rs        分派线程上的扫描状态、差分与读取队列
  root.rs         根发现与标记读取
  lock.rs         WorkspaceLock
  anchor.rs       根、.mdctrl/ 与锁文件的身份核对
  init.rs         初始化与补全
  changes.rs      持锁后改动文件的唯一入口
  leftovers.rs    中断写入留下的临时名称
  meta.rs         meta.toml 的读写
  server_file.rs  server.json
  config.rs       配置层读取、热加载
  fs.rs           Fs trait 与标准实现
  path.rs         WorkspaceHandle、ResolvedPath、边界校验、缺失确认
  read.rs         受控读取
  link_target.rs  链接目标解析，供 view 与 index 共用
  resources.rs    非文档链接目标的探测与去重，供 view 与 index 共用
  rules.rs        include、exclude、硬排除与遍历过滤
  git_rules.rs    Git 忽略规则的读取与匹配
  scan.rs         扫描线程上的枚举与缺失说明
  watch.rs        监听的建立、监听线程与提示归类
  refresh.rs      分派线程上的防抖、对账时机与轮询
  catalog.rs      已发布清单与扫描摘要
```

## 2 根与锁

### 2.1 根发现

```rust
/// Returns a canonical absolute path, which never leaves the crate.
pub(crate) fn discover_root(fs: &dyn Fs, start: &Path) -> Result<PathBuf, ErrorReport>;
```

规范化起点后逐级向上，取第一个含 `mdctrl.toml` 文件或 `.mdctrl/` 目录的目录。起点位于某个 `.mdctrl/` 内部时，从该目录的父目录开始查找。到文件系统根仍未找到时返回 `workspace.not_found`。Git 根不参与判断。

`display_name` 取根目录名，根为盘符或 `/` 时取 `workspace`。其余场合都不输出绝对路径。

### 2.2 独占锁

```rust
pub(crate) struct WorkspaceLock { file: File }

impl WorkspaceLock {
    pub(crate) fn acquire(local_dir: &Path) -> Result<Self, LockError>;
    pub(crate) fn leak_until_exit(self);
}
```

1. 以读写、可创建、不截断的方式打开 `.mdctrl/lock`，调用 `File::try_lock`。
2. 返回 `WouldBlock` 时，读取 `server.json` 生成 `workspace.locked`，不等待也不重试。
3. 取得锁后再用第二个句柄尝试加锁。第二次必须失败，否则说明该卷不支持可靠的独占锁，返回 `workspace.not_writable`，`details.area` 为 `lock`。

锁文件内容为空，始终保留在磁盘上，是否被占用只看操作系统锁。锁覆盖初始化、服务和关闭的全过程。同一进程重复启动也会得到 `workspace.locked`。锁文件是符号链接，或另有硬链接名称时，返回 `workspace.not_writable`，因为它可能同时属于另一个工作区。

取得锁后以 `Anchor` 记录根目录、`.mdctrl/` 和已打开的锁文件的设备号与 inode。路径以后可能指向别的目录，例如根被移走后原处又建了新目录。因此：

- 读取文档和解析路径时用 `check_root` 核对根与 `.mdctrl/`；
- 持锁后的每一次改动都经过 `Changes`：创建目录、创建、追加、替换和删除。它在每次操作前调用 `check_place`，依次核对通向目标的各级子目录是真实目录、根与 `.mdctrl/` 的身份，最后经由目标所在目录访问锁文件（例如 `.mdctrl/config/../lock`）并核对其身份。最后这一次访问覆盖整条路径，中途任何一级被替换都会到达别的锁文件或不存在的路径。历史库与索引库写入前使用 `check_state`，它核对同样的三个身份，但不针对某个目标路径。

核对失败表示这些路径已经属于别人。`init` 与两种启动都立即停止，返回 `workspace.state_invalid`，不再写入任何文件。操作结束时还会核对一次，因此从替换后的目录读到的内容既不会成为成功结果，也不会成为其他错误。

标准库没有相对于目录句柄的操作，所以最后一次核对与操作本身之间仍有极短的窗口，无法完全消除。创建文件由写临时文件、落位等几个系统调用组成，核对在它们之前进行一次；期间目录被替换时，临时文件不在新目录中，落位会失败。Windows 上标准库不提供设备号与 inode，只能核对类型。

### 2.3 server.json

文件格式和原子写入沿用[长期设计](../../../crates/mdctrl-server/workspace.md#serverjson)。embedded 下它只有诊断作用：

- `mode` 固定为 `embedded`，不写 `endpoint`。枚举值写 `snake_case`，与 #19 的结论一致。
- 写入失败只记日志，不影响服务。
- 写入、替换和删除前都核对工作区标识。原目录被替换时不触碰新目录中的文件，关闭返回清理失败，锁照常释放。留在原目录中的 `server.json` 由那里的下一次启动清理。
- 争锁方最多读取 64 KiB。文件缺失、损坏、是链接，或 `workspace_id` 与 `meta.toml` 不符时，返回不带持有者信息的 `workspace.locked`。core 的 `WorkspaceError::Locked` 要求持有者，因此这种情况由 server 内部的错误类型表示，错误码相同，没有 `details`。
- 它不证明谁持有锁，也不能用来判断锁是否失效。

## 3 初始化

### 3.1 `init_workspace`

init 以 `root_hint` 或 `cwd` 指定的目录为根，不向上查找。在已有工作区的子目录执行，会在该子目录创建独立的嵌套工作区，外层扫描随后会跳过它。目录位于 `.mdctrl/` 或 `.git/` 内时返回 `path.rejected`。

`init_workspace` 与 `start_embedded` 共用持锁预检。取锁前只允许按需创建 `.mdctrl/` 和 `lock`。持锁后重新读取标记与 `meta.toml`，按[状态表](#32-启动时的状态判断)检查标识和 schema，再补目录或写配置。`server.json` 只由 `start_embedded` 写入，`init_workspace` 不写。无法检查文件是否存在时不得当作缺失。

若 `meta.toml` 缺失而 `history.db` 或待安装的 `history.db.ready-*` 仍在，两个入口均返回 `workspace.state_invalid`，保留原文件。已有元数据损坏或 schema 不受支持时也在补缺前返回相应错误。显式 init 通过预检后按下表补缺：

| 顺序 | 项 | 已存在时 | 缺失时 |
| --- | --- | --- | --- |
| 1 | `.mdctrl/` 与子目录 `history/`、`cache/tmp/`、`sessions/`、`config/`、`logs/` | 只补缺少的子目录，计为 skipped | 创建 |
| 2 | `.mdctrl/config/local.toml` | 不修改 | 写入只含注释的模板 |
| 3 | `.gitignore` | 已覆盖 `.mdctrl/` 时不修改，否则在末尾追加一行并沿用原有换行符。是符号链接，或需要追加但另有硬链接名称时，返回 `workspace.not_writable` | 创建并写入 `.mdctrl/` |
| 4 | `mdctrl.toml` | 不修改任何字节 | 写入只含注释和空 `[workspace]` 表的模板 |
| 5 | `.mdctrl/meta.toml` | 校验后保留 | 仅在预检确认没有历史库或待安装库时生成 WorkspaceId，写入 schema 版本 1 |

`meta.toml` 最后写入，它的内容完整表示初始化已经完成。新文件先写入同目录的 `<文件名>.tmp-<进程号>-<序号>` 并刷新，再以“目标不存在才成功”的方式落位：

- 通常使用硬链接加删除临时文件。目标要么不存在，要么内容完整。
- 文件系统不支持硬链接时，配置文件与 `.gitignore` 先以 `create_new` 占住名称，得到一个空文件，确认它仍是自己创建的空文件后，用临时文件替换。中断时目标可能是空文件，但不会只有一部分内容，空文件对它们仍然有效。确认与替换之间若有其他程序向这个空文件写入，写入的内容会丢失。
- 同样情况下 `meta.toml` 不占名，确认目标不存在后直接改名落位，因此中断时它要么不存在，要么完整。这个文件只由 mdctrl 创建，并且此时持有锁，所以接受“确认与改名之间其他程序建立的同名文件会被覆盖”。
- 其他错误（例如磁盘已满）直接返回，不改用第二种方式。

如果期间有人创建了同名文件，保留对方的内容并计为 skipped。

中断可能留下 `<文件名>.tmp-<进程号>-<序号>`。根目录属于用户，名称和内容都不能证明文件由谁写入，所以只清理一种情况：它与已经落位的正式文件是同一个文件（设备号与 inode 相同），即硬链接已经建立、临时名称尚未删除。删除的只是第二个名称，内容仍在正式文件中，即使判断有误也不丢数据。条件如下：

1. 先确认 `.mdctrl/` 的各子目录都是真实目录，再清理。子目录是链接时返回 `workspace.state_invalid`，不删除任何文件。
2. 除正式名称与符合格式的临时名称外，该文件没有其他硬链接。否则是有人有意建立的链接，全部保留。
3. 删除前再次核对工作区标识、两个名称的身份，以及硬链接数仍大于 1。对临时名称的查看放在最后，所以刚换上来的用户文件不会被删除。

其余文件一律保留，包括空文件、部分内容、与模板完全相同的文件，以及 `server.json` 的临时文件。因此在落位之前中断时，会留下一个无害的小文件，由用户自行删除。没有 inode 的平台（Windows）不清理。

`meta.toml` 不接受符号链接和硬链接，否则两个工作区会共用一个 WorkspaceId。上述落位过程中断时，`meta.toml` 会与自己的临时名称共享内容，这种情况除外。`Inspect` 在取锁前读取它，此时另一进程可能刚好删除临时名称，所以名称数对不上且链接数已经变化时重新计数。核对以打开后的句柄为准，失败返回 `workspace.state_invalid`，不修改也不重新生成。`mdctrl.toml` 与 `local.toml` 只读取，从不改写，仍允许是指向普通文件的链接。

Git 不读取作为符号链接的 `.gitignore`，所以链接目标即使包含 `.mdctrl/` 也不算已覆盖。追加前从句柄核对身份、大小和硬链接数。原文件不超过 1 MiB 时才追加，读取上限另加所追加一行的长度，因此追加后重复初始化仍然成功。

```toml
# .mdctrl/meta.toml
workspace_id = "ws-5f0c2a7e9d1b4c3e8a6f7b2d4c1e0f93"
schema_version = 1
```

`meta.toml` 只有“不存在”才表示从未初始化。两种落位方式都不会留下空的或残缺的 `meta.toml`，所以这样的文件一定是写好以后被截断或损坏的，返回 `workspace.state_invalid` 并保留原文件，不论历史库是否存在。用户可以恢复备份，或者确认不再需要原标识后自行删除它。

WorkspaceId 为 `ws-` 加 32 位十六进制数，由标准库的随机哈希种子、当前时间与进程号经 SHA-256 得到。它只用于区分工作区，不用于安全目的。重复初始化不会改变它。

### 3.2 启动时的状态判断

| 磁盘证据 | `start_embedded` 的处理 |
| --- | --- |
| 两个标记都不存在 | `workspace.not_found` |
| 有 `mdctrl.toml`，没有 `meta.toml`、历史库和待安装库 | 视为首次使用或上次初始化中断，补全第 1、2、5 项。不改 `.gitignore`，避免启动时修改受版本控制的文件 |
| 只有 `.mdctrl/`，没有 `meta.toml`、历史库和待安装库 | `workspace.not_initialized`，提示运行 `mdctrl init` |
| 没有 `meta.toml`，但存在 `history.db` 或 `history.db.ready-*` | 工作区标识丢失，返回 `workspace.state_invalid`，不生成新标识 |
| `meta.toml` 为空、无法解析或字段缺失 | `workspace.state_invalid`，保留原文件 |
| schema 大于 1 | `workspace.schema_unsupported` |
| schema 等于 1 | 按 `Workspace::classify` 得到 `Ready` 或 `LocalOnly`，正常启动 |

以上是完整启动的处理。[只读检查模式](assembly.md#33-只读检查模式)不补全任何内容：只有 `mdctrl.toml` 而没有 `meta.toml` 时，同样返回 `workspace.not_initialized`，其余各行结果相同。

`LocalOnly` 使用默认的共享配置。schema 从 1 开始，MVP1 没有可迁移的旧版本，遇到小于 1 的值按损坏处理。

## 4 配置

### 4.1 读取

```rust
pub(crate) struct ConfigStore {
    shared_path: PathBuf,
    local_path: PathBuf,
    active: Arc<ActiveConfig>,
}

pub(crate) struct ActiveConfig {
    pub effective: EffectiveConfig,
    pub warnings: Vec<ConfigWarning>,
    pub shared: Option<ConfigFingerprint>,
    pub local: Option<ConfigFingerprint>,
}

impl ConfigStore {
    pub(crate) fn load(fs: &dyn Fs, root: &Path) -> Result<Self, ErrorReport>;
    /// Returns `None` when both files are unchanged.
    pub(crate) fn reload(&mut self, fs: &dyn Fs) -> Result<Option<ConfigDelta>, ErrorReport>;
}
```

每层文件上限 1 MiB，必须是 UTF-8。用 `toml` 解析后转换为 protocol 的 `Value`，TOML 日期时间转成字符串，再交给 core 的 `assemble_config`。配置指纹是原始字节的 SHA-256。层约束、默认值、未知键和凭据规则都由 core 决定，server 不重复定义。

server 把所有分区原样交给 core，包括空表。未知分区与未知键不阻止启动，core 为它们生成 `UnknownKey` 警告，server 去除键路径中的绝对路径后放入 `WorkspaceStatus.config_summary.warnings`。类型或值域非法时返回 `workspace.config_invalid`，启动失败。

### 4.2 热加载

收到配置文件的监听提示后等待 150 ms，再由扫描线程读取两层、组装并编译扫描规则。每次扫描开始时也核对一次，发现差异时同样等待 150 ms 后重新读取才生效，避免采用正在写入的内容。因此没有收到提示的变化由下一次对账发现。分派线程只接收结果，不访问文件：

- 任一文件的指纹变化且配置合法时，替换 `active`。`ConfigStore` 的所有副本共用同一份快照，替换后立即对全部服务可见。
- 按层比较解析后的值，每个有变化的层发布一条 `workspace.config_changed`。只改注释或排版时没有变化的键，不发布事件。`changed_paths` 超过 256 项时留空。
- 配置不合法时继续使用旧快照，写日志，并把原因放进 `WorkspaceStatus.config_summary.warnings`，类型为 `ReloadFailed`。同一原因只记一次日志。文件修好后警告自动消失。错误没有指明层时，归到定义了该键的优先级最高的一层。
- 读取期间根不可用时不作任何判断，否则会把两个文件都当作已删除。

启动时没有旧快照可用，直接返回错误。`Inspect` 只使用启动时读到的配置。

| 变化的键 | 动作 |
| --- | --- |
| `workspace.*`、`index.include_ignored` | 换用新的扫描规则，取消进行中的扫描并重新开始。正在读取的文档按新规则重读，旧结果丢弃 |
| `history.series.*` | 从下一次观察起使用新边界 |
| `index.weights.*` | 索引[发布新的排序版本](index.md#7-配置变化) |
| `index.tokenizer` | 索引[调度重建](index.md#7-配置变化) |
| `index.pinyin` | 只更新提示，不重建 |
| `logging.*` | 日志线程重新加载 |
| 其余分区 | MVP1 不使用，仅校验并保留 |

## 5 扫描

### 5.1 规则

| 规则 | 行为 |
| --- | --- |
| 硬排除 | 名称不区分大小写地等于 `.mdctrl` 或 `.git` 的目录，配置不能覆盖 |
| 嵌套根 | 子目录含 `mdctrl.toml` 或 `.mdctrl/` 时整个跳过 |
| `include` | 工作区相对 glob，默认 `**/*.md` 与 `**/*.markdown`，扩展名匹配不区分大小写 |
| `exclude` | 优先于 `include`。匹配目录时不再下钻 |
| Git 忽略 | 读取 `.gitignore` 与 `.git/info/exclude`，不读取用户的全局忽略文件，保证同一仓库在不同机器上结果一致。无法求值的规则记为覆盖缺口，见 5.2 节 |
| `index.include_ignored` | 为 `true` 时不应用 Git 忽略。被忽略的文档同时进入清单和索引，保证检索命中都能打开 |
| 符号链接 | 默认跳过。开启 `follow_symlinks` 后，真实目标必须位于根内，且不在硬排除目录和嵌套根中。循环目录和不合要求的目标跳过，日志只记数量，不记名称 |
| 隐藏文件 | 不特殊处理，由规则决定 |

枚举使用 `ignore` 的单线程 `WalkBuilder`，默认过滤全部关闭。硬排除、嵌套根和 Git 忽略都在 `filter_entry` 中判断，因此不会进入这些目录。

Git 规则由 `git_rules.rs` 读取，语法仍交给 `ignore` 的 `Gitignore`。不使用遍历自带的读取，因为它会打开直到文件系统根的每一级 `.gitignore`，不限制大小，遇到管道会一直等待。读取范围和方式如下：

- 根位于 Git 仓库内时，从仓库根读到当前目录；否则只读工作区内的规则文件。仓库以外的上级目录从不打开。
- 只打开普通文件，每个最多读取 1 MiB 加 `init` 可追加的一行。作为符号链接的 `.gitignore` 与 Git 一样不生效。
- 各级 `.gitignore` 由内到外匹配，都没有结论时再看 `.git/info/exclude`。
- 从仓库根到工作区根，逐级判断目录本身是否被忽略。只要有一级被忽略，与 Git 一样，更深处的取反规则不再有效，整个工作区没有文档，扫描时记一条警告。需要这些文档时开启 `index.include_ignored`。
- 含有 `.git` 的目录是规则的边界，不论工作区自身是否在仓库内。边界以内的文件不继承外层规则。这个目录本身仍由外层规则判断，因此 `vendor/` 可以整个忽略嵌套仓库。
- worktree 与子模块的 `.git` 是文件，按其中的 `gitdir:` 和 `commondir` 找到共用的 `info/exclude`。
- 编译结果按文件大小、修改时间与身份缓存，每次扫描开始时清空。

与 Git 有意保留的差异：不在仓库中的工作区也应用 `.gitignore`；不读取 Git 索引，因此已被跟踪但符合忽略规则的文件同样不列出；不读取用户与系统的 Git 配置；只要存在 `.git` 就视为仓库，不检查它是否完整。

`include` 与 `exclude` 的 glob 总是从根开始匹配，`!` 与 `#` 没有特殊含义，空 glob 或语法错误返回 `workspace.config_invalid`。`resolve` 判断“符合当前扫描规则”时运行同一个遍历，只进入通向目标的目录，因此清单中有的文件恰好就是能按路径打开的文件。读取前用同样的规则检查路径本身，不枚举目录，见 7.2 节。

### 5.2 枚举结果

```rust
pub(crate) struct ScanBatch {
    pub scan_id: u64,
    pub entries: Vec<ScanEntry>,
}

pub(crate) struct ScanEntry {
    pub path: DocumentPath,
    pub stamp: FileStamp,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct FileStamp {
    pub size: u64,
    pub modified: Option<SystemTime>,
    /// Device and inode on Unix. Not available through std on Windows.
    pub identity: Option<(u64, u64)>,
}

pub(crate) struct ScanFinished {
    pub scan_id: u64,
    pub coverage: Coverage,
}

pub(crate) struct Coverage {
    pub failed_regions: BTreeMap<DocumentPath, CoverageReason>,
    /// A gap that belongs to no directory, such as unreadable rules for the whole workspace.
    pub has_other_gap: bool,
    /// The root itself could not be read, or it is not the opened directory any more.
    pub is_root_lost: bool,
    /// The walk ended early because of a defect. What it did not report is not known.
    pub is_aborted: bool,
}
```

扫描线程每 256 项发送一批。无法转换成合法 `DocumentPath` 的文件名，例如非 UTF-8 或过长，跳过并记日志。目录枚举失败记为失败区域，原因为 `permission_denied` 或 `read_failed`，其他目录继续。

规则文件打不开、超过大小上限，或者注释以外的行不是 UTF-8 时，该目录记为 `rule_unavailable`，能求值的规则仍然生效，其中的文档照常列出。规则文件是管道或设备时不打开它，也不进入该目录。影响整个工作区的规则无法求值时没有对应的目录，只置 `has_other_gap`，扫描同样为 `Incomplete`。

枚举前后都检查根：标识与打开时相同，并且仍含 `.mdctrl/`。根被删除、替换，或挂载点变空时都不会被当作空工作区。

每次读取、缺失确认和 `resolve` 的前后也核对根。只要有一处发现根已被替换，这次扫描就以 `Error` 结束：已列出的文档转为 `Unknown` 并保留旧内容，尚未发布的路径不加入清单，其余读取的结果全部丢弃。原目录移回后，下一次对账恢复正常。如果发现时没有扫描在进行，就立即补做一次扫描来更新状态。

枚举、缺失确认和单次读取中的 panic 在各自线程内捕获，并且总会送回一条结束消息，否则扫描会一直停留在 `Scanning`。这条消息只用内存中的信息构造，不再访问文件系统，因为造成 panic 的操作很可能再次 panic，见 [assembly 第 5.5 节](assembly.md#55-异常)。读取中的 panic 只使该文档成为 `Unknown`。枚举或缺失确认中的 panic 使扫描以 `Error` 结束，没有遇到的文档为 `Unknown`，不会被当作已删除。下一次对账照常进行。

`scan_id` 单调递增。规则变化时旧扫描收到取消信号，带旧编号的批次丢弃。扫描进行中收到的多次对账请求合并为结束后的一次扫描。

### 5.3 差分

分派线程把枚举结果和已发布清单比较：

| 情况 | 动作 |
| --- | --- |
| 新路径 | 以后台优先级读取，来源为 `InitialScan` 或 `Reconcile` |
| 已有路径，`FileStamp` 不同 | 重新读取 |
| 已有路径，`FileStamp` 相同 | 不读取。修改时间距上次读取不足 2 s 时仍重新读取，避免低精度时间戳漏掉变化 |
| 已有路径未出现，且所在目录枚举成功 | 进入缺失确认 |
| 已有路径未出现，所在目录或上级枚举失败 | 形成 `Unknown` 观察，保留旧内容 |
| 已有路径仍存在，但新规则把它排除 | 从清单和索引移除，发布 `workspace.scan_updated`。它没有被删除，所以不写历史，也不发布 `document.changed` |

缺失确认重新列出父目录，以原始文件名逐字节比较，没有同名项才形成 `Deleted` 观察。不能只用 `stat`，因为 Windows 上把 `A.md` 改名为 `a.md` 后，旧名称仍能访问到文件。父目录本身消失时，向上找到最近存在的目录再判断。实现上从根开始逐级列目录，每个目录在一次确认中只读取一次。

确认由扫描线程以 `ScanTask::Confirm` 执行，对每条路径给出一种解释：

| 解释 | 含义 | 动作 |
| --- | --- | --- |
| `Deleted` | 目录可读且没有该名称 | 形成 `Deleted` 观察 |
| `Unlisted` | 仍存在，但规则或边界检查把它排除 | 移出清单 |
| `Listed` | 遍历经过之后又出现 | 读取一次 |
| `Unknown` | 途中有目录无法检查 | 形成 `Unknown` 观察 |

历史中有记录、本次启动还没有见到的路径同样参加缺失确认。结果为 `Unknown` 时不建立清单条目，留待以后的扫描。

读取与扫描并行，两者结果的先后无法确定。扫描期间读过或正在读取的路径，不直接采用上表的 `Deleted` 或 `Unknown`，而是再读取一次，以最后一次读取为准。移出清单的路径丢弃仍在进行的读取。

### 5.4 覆盖与完成

```rust
pub(crate) struct ScanProgress {
    pub state: ScanState,               // Scanning, Ready, Incomplete, Error
    pub failed_regions: BTreeMap<DocumentPath, CoverageReason>,
    /// Number of documents that were counted without being read. Inspect mode only.
    pub counted: Option<u64>,
}
```

等待首个观察的路径由进行中的扫描记录，不属于对外状态。首次扫描结束后，后续扫描期间保持上一次的状态，不回到 `Scanning`。

文档在自己的首个观察发布后才出现在清单中。一次扫描在枚举结束、本次新发现的路径都有了首个观察，且本次得出的 `Unknown` 与 `Deleted` 都已发布时才算完成。发布要等待[历史结果](document-model.md#42-历史结果)，不等待会使清单先出现新的扫描状态，后出现文档状态。有失败区域时为 `Incomplete`，根目录无法枚举时为 `Error`，其余为 `Ready`。`complete` 只在 `Ready` 时为 `true`，因此它为 `true` 就表示文件树已经完整。

失败区域在后续成功枚举同一目录后清除，相关路径重新读取，从 `Unknown` 恢复。历史中有记录、本次启动又一直没能枚举到的路径，也在这时[确认是否已被删除](document-model.md#44-离线期间的删除)。

## 6 监听、对账与轮询

### 6.1 监听范围

| 平台 | 方式 |
| --- | --- |
| Windows | 对根目录建立一个递归监听 |
| Linux | 对每个已枚举的目录建立非递归监听，不监听被排除的目录，避免 `target/`、`node_modules/` 耗尽 inotify 配额 |

`.mdctrl/config/` 单独监听，`.mdctrl/` 其余内容的事件直接丢弃。嵌套工作区不进入，但监听它的根目录，标记消失时才能重新列出其中的文档。

Linux 上的监听由扫描线程在枚举时建立，因为只有枚举知道哪些目录属于工作区：

- 每次扫描都对遇到的目录重新建立监听。系统按目录本身而不是路径记住监听，目录被移动或替换后，原路径上可能已经没有监听。
- 完整扫描没有遇到的目录取消监听。
- 出现、移动或删除目录时执行一次完整对账，不单独枚举子树。对账只读取文件属性，代价与子树枚举同一量级，又不需要另一套差分规则。
- 目录与忽略规则引起的对账至少等待 150 ms，并且与上次扫描结束的间隔不小于上次枚举的耗时。扫描期间收到的提示在扫描结束后按同一规则安排，不会紧接着再扫一次。

`follow_symlinks` 打开时，同一目录可能有多个路径，而系统只按其中一个报告事件，所以这时文档的提示还会引起一次对账。

以下变化不在监听范围内，由定时对账发现：`.git/info/exclude`，以及根目录之上的 `.gitignore`。

### 6.2 先监听，再扫描

根目录与 `.mdctrl/config/` 在枚举之前加监听，其余目录在进入时加监听。遍历库返回目录项时已经列出了它的内容，所以首次监听一个目录之后检查它的修改时间：如果晚于扫描开始前 2 s，列出与监听之间可能有新增或删除，需要再执行一次。初扫之后立即执行，其余情形按上述间隔安排。文件属性在加监听之后才读取，内容的修改不会漏掉。初扫期间提示照常进入防抖。扫描、监听与交互读取共用[按路径分配的读取代次](document-model.md#41-三个步骤)，过期结果不能覆盖新目标。

```mermaid
flowchart LR
  E["系统事件"] --> W["监听线程：归一化为路径集合"]
  W -->|"每 50 ms 一批，按路径归类"| D["分派线程"]
  D -->|"文档"| B["按路径防抖：安静 150 ms，最迟 1 s"]
  B --> R["受控读取"]
  D -->|"目录、忽略规则、嵌套根标记"| F["完整对账"]
  D -->|"配置文件"| C["重新加载配置"]
  D -->|"其他文件增删"| L["通知索引复查资源链接"]
  W -->|"溢出或错误"| F
```

```rust
pub(super) struct WatchHints {
    /// Files that are or could be documents.
    pub documents: BTreeSet<DocumentPath>,
    /// Paths where nothing is now. Documents may have been below them.
    pub gone: BTreeSet<DocumentPath>,
    /// Files that are no documents. Links may lead to them.
    pub files: BTreeSet<DocumentPath>,
    /// Directories or rules have changed.
    pub must_scan: bool,
    /// A configuration file has changed.
    pub must_reload: bool,
    /// Events are missing, so everything may have changed.
    pub is_overflow: bool,
    /// The watcher has ended for this reason.
    pub failure: Option<String>,
}
```

系统回调只把路径放进有上限的集合，从不等待。归类需要查看文件属性与忽略规则，在监听线程上完成。只读访问产生的事件直接忽略，否则 server 自己的读取也会引起提示。`gone` 中的路径只有在其下有已知文档时才引起对账。`files` 与 `gone` 都交给索引，由它复查指向这些路径的链接，不读取文件内容。

提示只说明“这里可能变了”，不携带结论。事件种类、顺序和改名配对都不作为依据，实际变化以重新读取或枚举为准：

- 编辑器写临时文件再改名时，目标路径在防抖窗口内只读取一次，临时文件不匹配 `include`，不产生文档。
- 改名表现为旧路径缺失和新路径出现，两者独立处理，不推断身份关系。
- 收到删除提示后仍执行缺失确认。窗口内文件重新出现，就当作一次普通修改。

### 6.3 对账

`workspace.reconcile` 执行一次完整枚举和差分，多个触发合并为一次待执行任务。

| 触发 | 读取方式 |
| --- | --- |
| 初扫 | 全部读取 |
| 监听溢出、监听从失败中恢复 | 全部重新读取并比较指纹，因为丢失的事件可能对应相同的时间戳和大小。恢复时先由一次普通扫描建好全部监听，再全部读取 |
| 定时对账，监听正常时每 5 min 一次 | 只读取 `FileStamp` 变化的路径 |
| 忽略规则、配置或嵌套根变化 | 同上 |

### 6.4 轮询

监听建立失败、运行中失效，或根位于网络文件系统、WSL 的 `/mnt/<盘符>` 时启用轮询。间隔取 10 s 与上次枚举耗时 20 倍中的较大值，避免持续占用磁盘。监听失败 60 s 之后的第一次轮询尝试重建，成功后执行一次完整读取并恢复正常间隔。监听配额用尽时放弃全部监听改用轮询，不留下只覆盖一部分目录的监听。单个目录没有权限或已经消失时只跳过该目录。根不可用时停止监听，按轮询间隔检查它是否恢复。网络盘和 WSL 挂载盘上监听与轮询同时使用。

Linux 通过 `/proc/self/mounts` 判断文件系统类型，与索引库共用同一判断。无法判断时按本地盘处理，定时对账仍然兜底。

WSL 的 `/mnt/<盘符>` 上可以建立监听，但子目录中的变化不产生事件，根目录中的文件也不保证有。这类位置的变化主要由轮询发现，通常在 10 s 左右可见。

读取全部文档本身也会产生系统事件。为避免溢出引起的读取再次造成溢出，两次溢出之间的完整读取至少相隔一个轮询间隔。等待期间收到的目录提示仍按通常的间隔引起对账。

## 7 路径与受控读取

### 7.1 边界校验

```rust
pub(crate) struct ResolvedPath {
    document: DocumentPath,
    real: PathBuf,
}

impl WorkspaceHandle {
    pub(crate) fn resolve(&self, path: &DocumentPath) -> Result<ResolvedPath, ErrorReport>;
    /// Runs the boundary check itself, before and after opening the file. `space` limits the memory
    /// for the content.
    pub(crate) fn read(
        &self,
        path: &DocumentPath,
        space: u64,
        clock: &dyn Clock,
    ) -> (ReadOutcome, Timestamp);
}
```

`resolve` 供请求使用，执行全部检查。`read` 供后台读取使用，路径来自扫描，所以只执行第 1 到 3 步，并在打开文件后重复一次。

请求中的路径依次经过以下检查：

1. `validate_document_path` 的词法规则，拒绝绝对路径、`..`、盘符、UNC、NUL 与内部目录。
2. Windows 上另外拒绝含 `:` 的路径段、保留设备名，以及以点或空格结尾的段。这些名称会被系统解释成其他对象。
3. 拼接到根之后规范化，结果必须仍在根内，且不经过硬排除目录或嵌套根。未开启 `follow_symlinks` 时，路径中任何一段是符号链接或重解析点都拒绝。
4. 实际文件名必须与请求逐字节一致。Windows 上 `docs/readme.md` 不能用来打开 `docs/README.md`，短文件名同样拒绝，避免同一文件产生两个文档身份。
5. 必须符合当前扫描规则。

第 1 到 3 步失败，或文件有多个硬链接时返回 `path.rejected`，第 4、5 步失败返回 `document.not_found`。错误中只出现可公开的相对路径。

硬链接数为 0 表示查到的文件刚被删除或替换，例如编辑器用改名覆盖保存，它不是别名。此时按路径最多查看 3 次；仍为 0 时，请求返回 `document.state_unknown`，扫描把该路径记为 `read_failed` 的未覆盖区域。

文档读取与资源探测都要[核验文件身份和别名](../../../crates/mdctrl-server/workspace.md#实现验证)。读取时按已打开的句柄检查文件身份和硬链接数，不能仅靠规范化路径判定。资源探测不打开文件：校验边界后查看元数据，再校验一次边界和根目录，两次结果一致才算有效。若存在多个硬链接，只有能确认全部别名均在允许范围内时才按各自路径处理。发现指向内部文件的别名或无法确认边界时返回 `path.rejected`，扫描跳过该项，资源探测不把它当作有效目标。

### 7.2 读取

```rust
pub(crate) struct SourceBytes {
    pub text: Arc<str>,
    pub fingerprint: DocumentFingerprint,   // "sha256:" + hex of the raw bytes
    pub size: ByteSize,
    pub modified_at: Option<Timestamp>,
    pub stamp: FileStamp,
}

pub(crate) enum ReadOutcome {
    Readable(SourceBytes),
    Unreadable(UnreadableReason),
    Missing,
    Unknown(CoverageReason),
    /// The opened file failed the identity or alias check.
    Rejected,
    /// The rules leave the file out, so it is no document.
    Excluded,
    /// The file kept changing while it was being read.
    Unstable,
    /// Another program holds the file. Try again later.
    Busy,
    /// The file is larger than the space reserved for it.
    Larger,
}
```

读取时间在打开文件之前取得，因此之后的修改不会早于观察时间。打开前先确认目标是普通文件，避免在管道上等待。

枚举与读取之间规则可能变化，所以打开前按当前规则再检查一次路径。被排除的文件不打开，得到 `Excluded` 并移出清单；规则文件无法打开时得到 `Unknown`。检查之后才发生的规则变化由下一次对账发现，规则文件的监听提示会立即触发它。

非 Unix 平台的标准库不提供硬链接数，因此无法证明文件没有别名，所有文档都会被跳过。MVP1 在 Ubuntu 24.04 上验收，其他平台需要先补充取得链接数的方法。

1. 打开文件，从句柄取得元数据，完成第 7.1 节的身份复核后才读取内容。大小超过 8 MiB 时直接返回 `Unreadable`，原因为 `size_limit`。
2. 文件大于为它预留的空间时不读取，返回 `Larger`，由分派线程按 8 MiB 重新排队。
3. 按句柄报告的大小一次分配缓冲区，最多多读 1 字节，用来发现读取期间的增长。
4. 再次从句柄和路径取得元数据。大小、修改时间或身份有变化就重读，第 1 步中句柄的硬链接数为 0 时同样重读，连续 3 次不稳定返回 `Unstable`，500 ms 后重试。新文档一直不稳定时先以 `Unknown` 列出，不阻塞扫描完成。
5. 计算原始字节的 SHA-256，含 BOM 和实际换行符。
6. 校验 UTF-8，失败返回 `Unreadable`，原因为 `invalid_utf8`。

| 错误 | 结果 |
| --- | --- |
| 句柄不是普通文件，有多个硬链接，或无法取得链接数 | `Rejected`，按第 7.1 节处理。结束该路径的首读等待，不将拒绝访问记为删除 |
| 文件不存在 | 执行缺失确认，得到 `Missing` 或继续按其他结果处理 |
| 没有读取权限 | `Unreadable`，原因为 `permission_denied` |
| 父目录无法访问 | `Unknown` |
| Windows 共享冲突 | 间隔 50 ms 重试 5 次，仍失败返回 `Busy`，500 ms 后重试。从首次发现冲突起累计 2 s 仍冲突时，按 `Unreadable` 发布，原因为 `permission_denied`，并继续重试 |
| 其他 I/O 错误 | `Unknown`，原因为 `read_failed` |

后台读取合计不超过 64 MiB，用户请求的读取另有 64 MiB，并且先执行。已知大小的文件按枚举时的大小预留，重试等大小未知的读取按 8 MiB 预留。预留从开始读取一直保持到分派线程取走结果，因此排在队列中的内容也计算在内。转换为共享字符串时会短暂多占一份内容，每个 `mdctrl-io` 线程最多 8 MiB，不计入上限。

读取在 `mdctrl-io` 线程执行，结果以消息送回分派线程。之后的处理见[发布时序](document-model.md#4-发布时序)。

## 8 已发布清单与状态

```rust
pub(crate) struct Catalog {
    /// Live state, updated on every publication.
    documents: Arc<BTreeMap<DocumentPath, Arc<PublishedDocument>>>,
    scan: ScanProgress,
    /// What `document.list` serves. Replaced when a merge window ends.
    listing: Arc<Listing>,
    listing_exhausted: bool, // sticky until restart
}

pub(crate) struct Listing {
    /// Visible documents in byte order of their paths.
    pub documents: Vec<Arc<PublishedDocument>>,
    pub summary: ScanSummary,
    /// Strictly increasing within one server lifetime.
    pub updated_at: Timestamp,
}

pub(crate) struct PublishedDocument {
    /// Aggregated core document: state, version, size, metadata.
    pub document: Document,
    /// Time of the observation that led to this state.
    pub changed_at: Timestamp,
    /// When the state was seen the last time.
    pub observed_at: Timestamp,
    pub stamp: Option<FileStamp>,
    pub unreadable: Option<UnreadableReason>,
    pub history: HistoryState,
    pub parse: Result<(), ParseFailure>,
    /// Last state other than `Unknown`. Decides whether a change is announced.
    pub last_known: Option<DocumentState>,
}

pub(crate) struct WorkspaceSnapshot {
    documents: Arc<BTreeMap<DocumentPath, Arc<PublishedDocument>>>,
    /// Whether the scan has met every document.
    pub is_complete: bool,
}
```

`Listing` 只含可见文档，使用数组，按偏移分页不必从头遍历。`WorkspaceSnapshot` 目前只有 View 使用，`is_complete` 取自实时进度，不受 `Listing` 最多 250 ms 的滞后影响。索引需要的配置由 SV-10 加入。

清单只由分派线程修改。修改前使用 `Arc::make_mut`，只有查询仍持有旧快照时才复制映射，文档本身始终共享。快照由分派线程创建，随任务传给其他线程，因此不需要全局锁，同一任务看到的内容也不会变化。

`Deleted` 的条目保留在 `Catalog` 中供历史比较，但不进入列表。清单按路径字节序排列，分页直接按偏移切片。

`document.list` 读取 `Listing` 而不是实时状态。初扫期间文档不断加入，如果每加入一篇就改变 `scan_updated_at`，client 会一直从第一页重读。`Listing` 只在合并窗口结束时整体替换，两次替换之间的所有页都来自同一份成员集合，`scan_updated_at` 相同即可安全拼接。代价是列表最多滞后 250 ms，单篇文档的 `document.view` 与 `document.metadata` 仍读取实时状态，不受影响。

成员不变而某篇文档的摘要变化时，例如标题、状态或版本，`Listing` 同样在合并窗口结束时替换并取得新的 `scan_updated_at`，但不发布事件。这样之后任何一次读取都能得到当前摘要，而单纯的内容修改不会让 client 重新读取整份清单。各种变化的通知方式如下：

| 变化 | `document.changed` | `workspace.scan_updated` | 文件树 |
| --- | --- | --- | --- |
| 正文变化，标题不变 | 发布 | 不发布 | 不变，不请求清单 |
| 当前文档的标题变化、不可读或恢复 | 发布 | 成员与扫描覆盖不变时不发布 | client 用随后取得的元数据更新节点，读取失败时标记状态 |
| 仅因覆盖变化进入或离开 `Unknown` | 不发布 | 发布 | 重新读取清单 |
| 其他文档的标题变化 | 发布，但 client 未订阅该路径 | 不发布 | 下次因其他原因读取清单时更新，不保证时限 |
| 新增、删除、改名、忽略规则变化 | 按[发布规则](document-model.md#43-是否发布-documentchanged) | 发布 | 重新读取清单 |

`workspace.status` 在分派线程上立即回答：

| 字段 | 来源 |
| --- | --- |
| `workspace_id`、`schema_version`、`state`、`display_name` | 启动时确定 |
| `config_summary` | 当前配置的分区与警告，包括热加载失败的原因 |
| `scan_summary` | `ScanProgress`，`documents` 为列表可见的文档数 |
| `lock` | 本实例的持有者信息 |
| `Reply.warnings` | 历史滞后、拼音未支持的提示 |

按 [P7](interfaces.md#6-服务端决策与协作分工)，扫描完成、状态或失败区域变化、可见路径集合变化都会触发 `workspace.scan_updated`。新增、删除、改名和忽略规则引起的增减都按路径集合判断。即使 `documents` 数量相同，改名也要刷新文件树。

分派线程从第一次变化起最多合并 250 ms，后续变化不延长窗口。到期后的首次变化开启下一窗口，扫描完成时提前结束当前窗口。窗口结束时先替换 `Listing`。只有满足上述事件条件时，才发送最新的 `complete`、`documents`、`failed_regions` 和 `updated_at`，事件中的 `updated_at` 等于所替换清单的 `scan_updated_at`。client 收到事件后通过 `document.list` 重新读取，成功时返回的值不小于事件中的值，更大说明清单又更新过。分页期间 `scan_updated_at` 变化时从第一页重读。

`updated_at` 在同一 server 生命周期内严格递增：

```rust
fn next_update(clock: &dyn Clock, last: Option<Timestamp>) -> Option<Timestamp>;
```

首份清单使用当前 UTC 毫秒。此后先检查上一个值能否加 1 ms，能则取结果与当前时间的较大者，不能则返回 `None`。

| 情形 | 结果 |
| --- | --- |
| 正常 | 等于当前时间 |
| 同一毫秒内再次更新 | 上一次的值加 1 ms，两份清单仍可区分 |
| 系统时钟回拨 | 从上一次的值继续每次加 1 ms，当前时间超过上次值时恢复使用当前时间 |
| 首次达到 `Timestamp` 上限 | 正常发布这份清单，仍可分页。相等的版本始终对应同一份清单 |
| 上一份清单已在上限，窗口结束又需替换 | `next_update` 返回 `None`。保留原快照，置 `listing_exhausted` 并记录一次错误，不发带旧版本的扫描事件。此后本次运行的 `document.list` 一律返回 `internal`，其余实时查询照常处理 |

版本耗尽的处理与 foundation 一同提请确认，沿用现有错误码。已取得旧快照的请求仍可完成，后续请求不能用相同版本读到另一份清单。

该值不写入数据库，重启后重新开始；client 的分页也不会跨越 server 生命周期。它只用于区分清单和比较同一次运行内的先后，历史记录中的观察时间仍取自真实时钟。事件投递丢失时，client 按 `runtime.resync_required` 指定的范围重新获取快照。单纯的正文修改由 `document.changed` 通知。

## 9 异常与降级

| 故障 | 结果 | 恢复 |
| --- | --- | --- |
| 锁被占用 | `workspace.locked`，尽量附带持有者信息 | 对方退出后重试 |
| `.mdctrl/` 不可写 | `workspace.not_writable`，指明失败的项 | 修复权限后重试 init |
| init 中途退出 | 没有 `meta.toml` | 再次 init 从缺失项继续，已有文件不变 |
| 运行中配置写坏 | 使用旧配置并给出警告 | 文件修好后自动加载 |
| 部分目录无权访问 | 扫描为 `Incomplete`，已知文档为 `Unknown` | 下次成功枚举 |
| 监听不可用 | 轮询 | 每 60 s 尝试重建 |
| 工作区根被删除或卸载 | 扫描为 `Error`，清单全部转为 `Unknown`，不产生删除记录 | 根恢复后完整对账 |

## 10 实现顺序与验证

1. `root.rs`、`lock.rs`、`meta.rs`、`init.rs`，先完成 `init_workspace` 和跨进程争锁测试。
2. `config.rs` 与 `server_file.rs`。
3. `fs.rs`、`path.rs`、`read.rs`。
4. `rules.rs`、`scan.rs`、`catalog.rs`，接通 `workspace.status` 和 `document.list`。
5. `watch.rs`、对账与轮询。

`Fs` 是唯一的文件系统替身边界，覆盖打开、元数据、列目录、规范化、原子落位以及初始化需要的建目录、追加和清理：

```rust
pub(crate) trait Fs: Send + Sync {
    fn open(&self, path: &Path) -> io::Result<Box<dyn FsFile>>;
    fn metadata(&self, path: &Path, follow: bool) -> io::Result<FsMetadata>;
    fn read_dir(&self, path: &Path) -> io::Result<Vec<FsEntry>>;
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf>;
    fn create_dir(&self, path: &Path) -> io::Result<()>;
    fn create_exclusive(&self, path: &Path, bytes: &[u8], fallback: Fallback) -> io::Result<()>;
    fn replace(&self, path: &Path, bytes: &[u8]) -> io::Result<()>;
    fn append(&self, path: &Path, expected: &FsMetadata, bytes: &[u8]) -> io::Result<()>;
    fn remove_file(&self, path: &Path) -> io::Result<()>;
}
```

替身包装标准实现，用于注入权限错误、中断、读取期间变化和线程停顿。扫描、锁与监听依赖真实系统行为，只用临时目录测试。用例见[测试设计](testing.md#3-用例)中的 `W` 组。
