# mdctrl-core 工作区

> 文档状态：已确认 · 最后复核：2026-12-09

> Workspace 把工作区根、状态、路径与配置收拢为 core 的基础领域值，供 server 组合，供 Document 与 History 使用。

## 1 定位

Workspace 是 core 的基础领域模型，表达工作区身份、根目录、当前状态、路径规则与有效配置，并提供状态分类、路径校验与配置组装的纯操作。server 在运行时持有 workspace store，调用这些操作完成根发现、初始化、迁移、扫描、监听与持久化。

| 内容 | 归属 |
| --- | --- |
| 根语义、状态分类、路径规则、配置层与键含义 | core |
| `WorkspaceState`、`WorkspaceStatus`、配置载荷、错误码 | protocol |
| 文件系统、锁、扫描、监听、迁移与持久化 | server |

`workspace.md` 是 core 中 Workspace 与配置语义的权威说明，也是 protocol workspace 域与 server workspace 实现的语义来源；core → protocol 的投影关系见第 9 节。protocol 的 [workspace 域](../mdctrl-protocol/domain/workspace.md) 定义 `WorkspaceStatus`、配置载荷与对外错误码；server 的 workspace 文档描述文件系统、锁、数据库与日志实现。Document 与 History 使用本文的路径规则和配置，并在各自文档中描述消费方式。

`.mdctrl` 的目录结构、文件角色与持久化分类同样由本文定义；server 负责创建、迁移、加锁、写日志与数据库实现。

## 2 Workspace 模型

Workspace 用一个值类型表达当前工作区：

```text
Workspace {
  id: WorkspaceId,
  schema_version: WorkspaceSchemaVersion,
  root: WorkspaceRoot,
  state: WorkspaceState,
  config: EffectiveConfig,
}

WorkspaceRoot {
  path,
}
```

| 字段 | 含义 |
| --- | --- |
| `id` | `WorkspaceId`，server 分配，按不透明字符串处理 |
| `schema_version` | 本地状态结构版本，保存在 `.mdctrl/meta.toml`，用于初始化与迁移 |
| `root` | server 规范化后的工作区根路径 |
| `state` | 当前工作区状态 |
| `config` | 当前有效配置 |

`WorkspaceId` 与 `WorkspaceSchemaVersion` 保存在 `.mdctrl/meta.toml`。`WorkspaceId` 在同一工作区的 server 重启与 embedded/daemon 切换中保持稳定；新克隆、新机器或重建本地状态会生成新的 ID。`WorkspaceSchemaVersion` 跟随 `.mdctrl` 的结构版本，当前版本进入 `Ready`，旧版本进入 `Migrating`，新版本进入 `Error`。

`WorkspaceRoot.path` 保存规范化后的绝对路径。绝对路径留在 core 与 server 内部，protocol 使用 `WorkspaceId` 表达工作区身份。Document 与 History 通过 Workspace 的路径规则校验工作区相对路径，server 负责将相对路径解析到根路径之下。

Workspace 的约定：

- `id` 在实例生命周期内保持不变；
- `root` 指向工作区根，所有文档路径位于该根之下；
- `state` 与根标记、schema 版本保持一致；
- `config` 由合法配置层组装，来源指纹可追溯。

core 提供三类纯操作：`classify(markers, schema_version)` 判定工作区状态，`validate_document_path(path)` 执行路径的词法校验，`assemble_config(layers)` 组装有效配置。`classify` 覆盖标记组合与 schema 版本比较；状态损坏由 Workspace 构造/加载返回 `Error`。Workspace 的构造过程同时校验上述约定，违反约定时以 `ErrorReport` 返回。

workspace store 由 server 持有，负责文档清单、扫描覆盖、文件监听、锁与端点。core 的 Workspace 是值模型，Document 与 History 通过 server 传入的观察值获得状态。

## 3 根语义

工作区根由两个标记确定：

| 标记 | 含义 |
| --- | --- |
| `mdctrl.toml` | 团队共享配置 |
| `.mdctrl/` | 本地状态目录与根标记 |
| 两者 | 已初始化工作区 |
| 都缺失 | 未找到工作区，返回 `workspace.not_found` |

server 从起点目录向上查找最近的含标记目录。起点可以来自 `--workspace` 参数、当前目录或打开文件所在目录。路径规范化与符号链接解析由 server 完成，最终根路径写入 `WorkspaceRoot`。

嵌套工作区以最近的根为准。外层工作区扫描时排除内层根，避免同一文档进入两套配置与历史。每个工作区维护自己的 `.mdctrl`、配置层与历史。

core 根据标记组合与 schema 版本执行纯分类：

- 两个标记都存在且 schema 当前：`Ready`；
- 两个标记都存在且 schema 较旧：`Migrating`；
- 两个标记都存在且 schema 较新：`Error`；
- 只有 `mdctrl.toml`：`SharedOnly`；
- 只有 `.mdctrl/`：`LocalOnly`；
- 无标记：server 返回 `workspace.not_found`。

状态文件损坏由 Workspace 加载阶段判定为 `Error`，不属于 `classify` 的纯标记分类。

## 4 状态

Workspace 的状态覆盖发现、初始化、迁移与错误处理：

| 状态 | 进入条件 | server 动作 |
| --- | --- | --- |
| `Ready` | 共享配置与本地状态都存在，schema 当前 | 正常加载 |
| `SharedOnly` | 只有 `mdctrl.toml` | 启动流程创建 `.mdctrl`、本地配置与 `meta.toml`，保留 `mdctrl.toml`，进入 `Ready` |
| `LocalOnly` | 只有 `.mdctrl/` | 使用内置默认配置，可通过初始化入口补齐共享配置 |
| `Migrating` | 本地 schema 较旧 | 备份并迁移，进入 `Ready` 或 `Error` |
| `Error` | 状态损坏或 schema 较新 | 返回错误；用户修复配置或升级程序后重新加载 |

```text
WorkspaceState {
  Ready,
  SharedOnly,
  LocalOnly,
  Migrating,
  Error
}
```

protocol 的 `WorkspaceStatus.state` 使用同一组取值，不额外引入 `Uninitialized`。

状态转换由 server 驱动：

- `SharedOnly → Ready`：server 在开始接受握手前创建 `.mdctrl` 子目录、本地配置与 `meta.toml`，保留 `mdctrl.toml`；
- `LocalOnly → Ready`：server 使用内置默认配置启动；用户可在退出后执行 `mdctrl init` 补齐共享配置；
- `Migrating → Ready/Error`：server 备份历史与配置后执行迁移，成功后重新分类；
- `Error → Ready`：用户修复配置或升级程序后重新加载；
- `Ready` 在配置变更后保持 `Ready`，由 server 重新组装有效配置。

`runtime.hello` 按 `WorkspaceState` 返回结果：`Ready` 与 `LocalOnly` 进入会话；`SharedOnly` 与 `Migrating` 在握手前完成补全或迁移；`Error`、`workspace.not_found` 与 `workspace.not_initialized` 返回错误并关闭会话。`mdctrl init` 是 CLI/TUI 的显式初始化入口，由 server 在会话建立前完成。

`classify` 负责初始状态判定，`Workspace` 的构造过程校验状态与标记、schema 的一致性。`Error` 保留已有状态供诊断；配置解析失败返回 `workspace.config_invalid`，运行中的 Workspace 保持原状态与旧配置。

## 5 `.mdctrl` 结构

`.mdctrl` 是工作区的本地状态目录，同时作为根标记。它由 server 创建与维护，整体加入 `.gitignore`，扫描文档时排除。`mdctrl.toml` 位于工作区根，提交到 Git，保存团队共享配置；`.mdctrl` 保存本机状态、历史、缓存与会话。core 定义目录布局、文件角色与持久化分类，server 负责实际创建、迁移、加锁、日志与数据库实现。

### 5.1 目录布局

```text
.mdctrl/
  lock
  meta.toml
  server.json
  history/
    history.db
  cache/
    index.db
    media/
    tmp/
  sessions/
  config/
    local.toml
  logs/
```

### 5.2 工作区元数据

`meta.toml` 是持久化的工作区元数据，保存 `WorkspaceId` 与 `WorkspaceSchemaVersion`：

```toml
workspace_id = "..."
schema_version = 1
```

`mdctrl init` 的 server 初始化入口生成 `workspace_id` 并写入 `meta.toml`，server 重启后读取同一值；新克隆、新机器或重建本地状态时生成新 ID。schema 迁移更新 `schema_version` 并保留 `workspace_id`。

`lock` 是工作区锁文件的角色；锁的获取、持有、释放与占用判断由 server 文档定义，core 只登记该文件在 `.mdctrl` 布局中的位置。

`server.json` 是 server 运行时文件，用于诊断与 daemon 端点发现；字段、写入与删除时机由 server 文档定义，core 只登记该文件角色。连接方在握手阶段校验工作区身份，`server.json` 的内容不构成授权依据。

### 5.3 配置存储

共享配置位于工作区根的 `mdctrl.toml`，提交到 Git；本地配置位于 `.mdctrl/config/local.toml`，随 `.mdctrl` 整体进入 `.gitignore`。两者都使用 TOML，共享层保存团队语义，本地层保存环境差异与凭据引用。配置层、分区与键含义见第 7 节。

### 5.4 数据与缓存

`.mdctrl` 下的数据目录按持久性分类：

| 路径 | 角色 | 持久性 | 详细结构 |
| --- | --- | --- | --- |
| `history/history.db` | 文档历史与溯源 | 持久 | History 模型与 server 持久化文档 |
| `cache/index.db` | 全文索引与链接图 | 可重建 | server 的 index 文档 |
| `cache/media/` | 媒体资源缓存 | 可重建 | server 的 media 文档 |
| `cache/tmp/` | 索引重建与媒体渲染临时目录 | 临时 | server 文档 |
| `sessions/` | 本地会话状态 | 本地 | server 的 session 文档 |
| `logs/` | 结构化日志 | 可清理 | server 的 logging 文档 |

`history/` 保存持久观察记录与写入溯源，删除会丢失历史；`cache/` 下的索引与媒体资源可以删除后重建；`cache/tmp/` 为索引重建与媒体渲染提供临时空间，进程异常退出后由 server 在下次启动清理；`sessions/` 保存本地会话，丢失后重建默认会话；`logs/` 保存结构化日志，按保留策略清理。

### 5.5 初始化、迁移与恢复

`mdctrl init` 的运行时流程由 server 文档描述。core 定义必需目录、`meta.toml` 字段、`WorkspaceSchemaVersion` 与持久化分类；server 在会话建立前完成初始化，负责创建目录、写入 `meta.toml`、建立本地配置、在缺少共享配置时创建 `mdctrl.toml`、确保 `.gitignore` 忽略 `.mdctrl/`，并在需要时迁移旧版本。

初始化保持幂等：已有目录与文件保留，缺失项补齐。schema 较旧时 server 备份历史与配置后迁移，更新 `meta.toml` 的 `schema_version`；schema 较新时返回 `workspace.schema_unsupported`，Workspace 进入 `Error`。

`meta.toml`、`history/` 与 `config/local.toml` 是持久数据；`cache/` 是可重建数据；`lock`、`server.json` 与 `cache/tmp/` 是运行时状态；`logs/` 可清理；`sessions/` 保存本地会话。嵌套工作区各自维护 `.mdctrl`，本地状态相互独立。

## 6 路径规则

Workspace 使用 protocol 的 `DocumentPath` 表达文档路径，路径类型与 base 定义保持一致。core 负责词法校验，server 负责文件系统解析与最终确认。

### 6.1 词法规则

- 工作区相对路径，UTF-8 编码，使用 `/` 分隔；
- 拒绝前导 `/`、空段、`.`、`..`、NUL 字符、Windows 盘符与 UNC 前缀；
- 拒绝 `.mdctrl` 与 `.git` 路径段，比较时忽略大小写；
- 路径长度遵守 `MAX_PATH_BYTES`。

### 6.2 server 最终校验

server 在词法校验之后执行文件系统规范化与符号链接解析，确认最终路径仍位于工作区内。目标指向 `.mdctrl/`、`.git/` 或工作区之外时返回 `path.rejected`。文档读取、写入、链接解析与媒体资源访问都经过同一套校验。

### 6.3 配置中的路径

配置中的路径值按用途区分：`[workspace].include` 与 `exclude` 使用工作区相对 glob；`[media].renderer.*` 与 `[git].executable` 使用绝对路径或命令名。每个配置键在 7.4 节声明路径语义，server 在加载配置时完成解析与校验。

## 7 配置模型

配置决定文档范围、历史压缩、索引、健康检查、媒体渲染、插件、Agent 与 Git 行为。`workspace.md` 给出配置层、优先级、分区与键含义的权威说明；protocol 定义配置载荷，server 负责 TOML 解析、写入与运行时应用。

### 7.1 配置层与来源

| 层 | 位置 | 作用 |
| --- | --- | --- |
| 共享层 | `mdctrl.toml` | 团队约定的工作区、标签、历史、索引、健康、插件与 Agent 设置 |
| 本地层 | `.mdctrl/config/local.toml` | 本机环境、渲染器路径、provider 端点与凭据引用 |
| 内置默认 | core | 缺省配置与默认行为 |
| 启动参数 | server 运行时 | 本次运行的覆盖值 |

优先级从低到高为内置默认、共享层、本地层、启动参数。启动参数只作用于当前 server 进程，写入文件的是共享层与本地层。

### 7.2 模型与优先级

```text
ConfigLayer {
  kind: Shared | Local,
  fingerprint: ConfigFingerprint,
  values,                 // 解析后的 TOML 表
}

EffectiveConfig {
  workspace,
  tags,
  history,
  index,
  health,
  media,
  plugins,
  agent,
  git,
  logging,
  layers: [ConfigLayer],
}
```

`ConfigFingerprint` 对配置文件的原始字节计算，用于判断文件是否变化以及 `base_fingerprint` 冲突。`EffectiveConfig` 保存解析后的类型化分区与参与组装的配置层，`layers` 保留共享层与本地层的指纹顺序；内置默认由 core 提供，作为组装基础。

`ConfigFingerprint` 已由 protocol base 定义；core 使用统一类型，哈希算法与计算实现留在 server 内部。

### 7.3 通用规则

- 分区与键名使用小写 `snake_case`；规则 id、插件 id 等标识保持其原有写法。
- 值类型覆盖布尔、整数、字符串、数组、表、glob、时长与字节大小；时长以毫秒或天为单位，按分区声明。
- 未知键记录警告并保留；当前版本忽略未知键，类型错误或非法值返回 `workspace.config_invalid`。
- glob 相对工作区根解析，使用 `/` 分隔，拒绝 `..` 与绝对路径。
- 共享层保存团队语义，本地层保存环境差异；本地层覆盖团队语义键时返回 `workspace.config_forbidden`。
- 共享层出现疑似凭据时给出警告；配置写入把凭据写入共享层时返回 `workspace.config_forbidden`。凭据以引用名保存在本地层，实际值放在本地配置或系统凭据存储。
- 配置写入使用全量校验与原子替换；提供 `base_fingerprint` 时与当前文件指纹比较，不一致返回 `workspace.config_conflict`；省略时按当前文件写入。
- 配置加载失败时保留旧的有效配置并报告错误；启动阶段失败时返回 `workspace.config_invalid`。

### 7.4 配置分区

#### 7.4.1 `[workspace]`

| 键 | 层 | 默认 | 含义 |
| --- | --- | --- | --- |
| `include` | 共享 | `["**/*.md", "**/*.markdown"]` | 文档范围 glob |
| `exclude` | 共享 | `[]` | 额外排除的 glob |
| `follow_symlinks` | 共享 | `false` | 跟随符号链接，目标必须位于工作区内 |

`include` 与 `exclude` 共同定义文档清单，扫描与索引用同一结果。`follow_symlinks` 控制扫描是否进入符号链接目录；开启时 server 在解析后确认目标仍位于工作区内。

#### 7.4.2 `[tags]`

| 键 | 层 | 默认 | 含义 |
| --- | --- | --- | --- |
| `custom` | 共享 | `[]` | 团队注册的自定义标签 |

内置标签由 core document 模型的 `TagSet` 固定；`custom` 只登记团队自定义标签。core 定义内置与自定义标签的分类语义；server 结合 `[tags].custom` 维护注册表、校验并记录未注册标签诊断。未注册标签仍保留在文档元数据中。

#### 7.4.3 `[history]`

| 键 | 层 | 默认 | 含义 |
| --- | --- | --- | --- |
| `series.idle_ms` | 共享 | `300000` | 连续修改合并为空闲阈值 |
| `series.span_ms` | 共享 | `3600000` | series 的最大时间跨度 |
| `series.max_changes` | 共享 | `100` | series 的最大变更数 |
| `retention.max_age_days` | 共享 | `0` | Audit 视图保留天数，`0` 表示不限制 |
| `retention.max_nodes` | 共享 | `0` | 每篇文档的节点上限，`0` 表示不限制 |

series 参数控制连续编辑压缩为 `Modified` 节点的窗口；达到任一阈值后结束当前 series，下一次修改开启新节点。保留策略作用于 Audit 视图，Active 视图与当前工作区链保持完整。

#### 7.4.4 `[index]`

| 键 | 层 | 默认 | 含义 |
| --- | --- | --- | --- |
| `tokenizer` | 共享 | `"simple"` | 分词器：`simple` 或 `trigram` |
| `pinyin` | 共享 | `false` | 启用拼音匹配 |
| `weights.title` | 共享 | `3.0` | 标题字段权重 |
| `weights.body` | 共享 | `1.0` | 正文字段权重 |
| `weights.path` | 共享 | `1.5` | 路径字段权重 |
| `include_ignored` | 共享 | `false` | 索引 `.gitignore` 忽略的 Markdown |

`tokenizer` 选择中文分词实现，`pinyin` 控制拼音召回，权重参与 BM25 排序。`include_ignored` 开启后，被 `.gitignore` 排除的 Markdown 仍进入索引，供搜索与反链使用。

#### 7.4.5 `[health]`

| 键 | 层 | 默认 | 含义 |
| --- | --- | --- | --- |
| `rules` | 共享 | 四条规则启用 | 规则 id 到 `{ enabled, severity }` 的映射 |
| `required_metadata` | 共享 | `{}` | glob 到必需 frontmatter 字段的映射 |
| `stale.period_days` | 共享 | `180` | 过期周期 |
| `stale.source` | 共享 | `"latest"` | 时间来源：`history`、`git`、`latest` |
| `stale.review_field` | 共享 | `"reviewed_at"` | frontmatter 复核字段 |
| `stale.review_header_pattern` | 共享 | `""` | 正文头部日期提取模式，空串关闭 |
| `entry_documents` | 共享 | `["README.md"]` | 孤儿规则的入口文档 |

规则默认严重度：

| 规则 id | 默认严重度 |
| --- | --- |
| `broken-link` | `error` |
| `orphan` | `info` |
| `stale` | `warning` |
| `missing-metadata` | `warning` |

`required_metadata` 按 glob 分组要求字段；命中文档缺少字段时产生 `missing-metadata`。`stale.source` 选择最近变更时间来源，`review_field` 与 `review_header_pattern` 提供 frontmatter 与正文头部两种复核日期来源。`entry_documents` 定义孤儿规则的入口集合。

#### 7.4.6 `[media]`

| 键 | 层 | 默认 | 含义 |
| --- | --- | --- | --- |
| `renderer.mathjax` | 本地 | `""` | MathJax 路径或命令，空串自动探测 |
| `renderer.typst` | 本地 | `""` | Typst 路径 |
| `renderer.mermaid` | 本地 | `""` | mermaid-cli 路径 |
| `timeout_ms` | 共享 | `30000` | 单次渲染超时 |
| `concurrency` | 共享 | `1` | 渲染并发 |
| `cache.max_bytes` | 共享 | `268435456` | 媒体缓存上限 |
| `image.max_bytes` | 共享 | `16777216` | 图片字节上限 |
| `image.max_pixels` | 共享 | `40000000` | 图片像素上限 |
| `remote_images` | 共享 | `false` | 加载远程图片 |

渲染器路径属于本机环境，超时、并发与缓存限制属于团队行为。图片限制作用于本地与远程图片，超限时显示占位与诊断。`remote_images` 开启后，文档中的远程图片进入加载流程。

#### 7.4.7 `[plugins]`

| 键 | 层 | 默认 | 含义 |
| --- | --- | --- | --- |
| `declarations` | 共享 | `[]` | 插件 id、版本约束与来源 |
| `lock` | 共享 | `{}` | 插件 id 到校验和的映射 |
| `capabilities` | 本地 | `{}` | 插件 id 到已批准能力的映射 |

`declarations` 与 `lock` 由团队维护，控制插件加载与版本；`capabilities` 记录本机批准的 `workspace.read`、`workspace.propose`、`workspace.undo`、`command.invoke` 与 `network.access`。`workspace.undo` 默认不授予，安装时由用户显式勾选；插件声明的其他请求在宿主校验时被拒绝。

#### 7.4.8 `[agent]`

| 键 | 层 | 默认 | 含义 |
| --- | --- | --- | --- |
| `provider.endpoint` | 本地 | `""` | provider 端点 |
| `provider.model` | 本地 | `""` | 模型名称 |
| `provider.timeout_ms` | 本地 | `60000` | provider 请求超时 |
| `context.max_bytes` | 共享 | `262144` | 上下文预算 |
| `workflow.max_tool_rounds` | 共享 | `8` | 工具循环上限 |
| `workflow.max_run_ms` | 共享 | `600000` | 单次运行时间上限 |
| `remote_egress.confirmed` | 本地 | `false` | 远程 provider 数据外发确认 |

provider 端点、模型与凭据引用属于本机环境；上下文预算与工作流上限属于团队行为。`remote_egress.confirmed` 记录本机是否确认向远程 provider 发送文档内容。

#### 7.4.9 `[git]`

| 键 | 层 | 默认 | 含义 |
| --- | --- | --- | --- |
| `executable` | 本地 | `"git"` | Git 可执行文件路径或命令名 |
| `refresh_interval_ms` | 本地 | `30000` | 元数据刷新间隔 |
| `show_author_email` | 本地 | `false` | 展示作者邮箱并允许进入 Agent 上下文 |

`executable` 与 `refresh_interval_ms` 适配本机环境；`show_author_email` 控制个人数据的使用范围。Git 缺失时，History 继续以本地观察记录工作。

#### 7.4.10 `[logging]`

| 键 | 层 | 默认 | 含义 |
| --- | --- | --- | --- |
| `level` | 本地 | `"info"` | 日志级别 |
| `format` | 本地 | `"text"` | 日志格式：`text` 或 `json` |

日志写入 `.mdctrl/logs/`，格式与级别按本机配置。client 的键位、主题、编辑器与布局配置由 client 文档维护。

### 7.5 变更与校验

server 监听 `mdctrl.toml` 与 `.mdctrl/config/local.toml`，解析后交给 core 校验与组装。配置变化按分区触发相应刷新：

- `[workspace]` 的 include/exclude 变化触发文档清单对账；
- `[history]` 的 series 与保留策略影响新节点与 Audit 视图清理；
- `[index]` 的分词器、权重与 `include_ignored` 变化触发索引重建或更新；
- `[health]` 的规则与参数变化触发重新检查；
- `[media]` 的渲染器路径、超时与缓存限制变化触发工具探测与缓存失效；
- `[plugins]` 的声明、锁与能力变化触发插件重载或权限确认；
- `[agent]` 的 provider、上下文与工作流设置影响下一次运行；
- `[git]` 的可执行文件与刷新间隔变化触发重新探测；
- `[logging]` 的级别与格式变化触发日志器重配置；
- `[tags]` 的注册表变化触发标签校验与导航刷新。

配置变更成功后，server 发布 `workspace.config_changed`；事件载荷由 protocol 定义。加载失败时保留旧配置并报告错误，运行中的 Workspace 继续使用旧的有效配置。

## 8 错误

Workspace 的错误集中在根、配置、schema、状态、可写性与路径。错误码、retryable 与 wire 字段以 protocol 为准；本节只列出 core 的触发条件与映射。

| 条件 | 错误码 |
| --- | --- |
| 未找到根标记 | `workspace.not_found` |
| 找到根标记但初始化未完成 | `workspace.not_initialized` |
| 锁被其他 server 持有且没有可连接端点 | `workspace.locked` |
| 配置解析或类型错误 | `workspace.config_invalid` |
| 配置写入的基准指纹不一致 | `workspace.config_conflict` |
| 配置层写入不允许的键 | `workspace.config_forbidden` |
| 本地 schema 较新 | `workspace.schema_unsupported` |
| schema 迁移失败 | `workspace.schema_migration_failed` |
| 工作区状态损坏 | `workspace.state_invalid` |
| 工作区或配置不可写 | `workspace.not_writable` |
| 路径越界或指向内部状态 | `path.rejected` |
| 未预期内部错误 | `internal` |

`workspace.md` 说明这些条件的触发位置；`error.md` 汇总 `WorkspaceError`、错误码映射与 `ErrorReport`。错误契约以 protocol 为准，错误消息使用英文，面向用户的文案由 client 按错误码组织。

## 9 与 server、protocol 的分工

| 内容 | core | server | protocol |
| --- | --- | --- | --- |
| `WorkspaceId`、schema 版本 | 值模型与校验 | 分配与迁移 | 载荷字段 |
| 根标记与状态分类 | 规则与 `classify` | 文件系统发现、规范化 | `WorkspaceStatus` |
| `.mdctrl` 布局 | 目录、文件角色、持久化分类 | 创建、迁移、锁、日志、数据库实现 | 状态摘要 |
| 路径规则 | 词法校验 | 规范化、符号链接、最终校验 | `DocumentPath` |
| 配置分层与有效配置 | 层、来源、优先级、分区语义、组装 | TOML 解析、写入、监听、域刷新 | 配置载荷 |
| 文档清单、扫描覆盖、锁、端点 | — | workspace store | 状态摘要 |

核心投影关系：`WorkspaceState` → `WorkspaceStatus.state`；`Workspace.id`、`Workspace.schema_version` → `WorkspaceStatus.workspace_id`、`schema_version`；`EffectiveConfig` 与 `ConfigLayer.fingerprint` → `ConfigView.effective`、`ConfigFingerprint`。`workspace.md` 描述 core 内部模型与配置含义；Document 与 History 通过 server 传入的观察值获得所需状态。
