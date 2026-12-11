# Git 元数据

> 文档状态：已确认 · 最后复核：2026-12-10

## 探测和采集

Git 是可选的只读出站适配器。启动时后台解析本地配置的可执行文件，探测仓库顶层、此 worktree 私有目录和公共 Git 目录，允许 `.git` 是文件。工作区在仓库子目录时，构造仓库相对路径参数，返回前转回工作区相对路径并校验边界。只采集根所在仓库，嵌套仓库或子模块内部仍按普通文档观察。用实际所需的只读操作与输出格式探测能力，功能不可用时记录原因；单个桌面环境的 Git 版本不能作为最低版本依据。

| 输入 | 一次刷新读取什么 | 交给谁 |
| --- | --- | --- |
| 检出位置及引用 | HEAD 的符号目标或 detached 状态、解析后的 commit、branch/tag 引用集合 | history 以 ref、最近影响该路径的文件节点更新头 |
| 路径历史 | 在遍历预算内批量取影响路径的提交、父提交、作者姓名、提交时间、增删改。有限窗口标截断。 | 每篇文档一份内部 GitSnapshot，供 history 按提交顺序整合 |
| 工作树状态 | 读取 porcelain v2，路径用 NUL 分隔，处理不可表示的文件名时记诊断 | 区分 Dirty、Clean 与 Unknown，维护未提交链 |
| 内容差异 | 仅在 Agent 本轮需要且在预算内时按单路径读取 | 截断并标注后加入本次上下文，不写入历史、View、协议消息或日志 |

以参数数组调用 Git，禁用交互与可选锁；传入的相对路径使用字面路径匹配，并与选项分隔。状态读取关闭 fsmonitor，差异读取禁用 external diff 和 textconv，限制进程环境、输出、时间和路径范围。所有权检查拒绝时保留 Git 诊断，不自动调整 safe.directory。若无法约束某条读取路径的外部程序行为，禁用该项采集。作者邮箱默认不读取用于显示或外发；仅本机显式启用 `show_author_email` 时才可供本地展示或此次 Agent 上下文，持久 GitAnchor 只保存姓名。[外部 Git 端口](../mdctrl-protocol/external.md#5-git-端口) · [Git 命令选项](https://git-scm.com/docs/git)

## 引用变化与刷新

普通分支上的 HEAD 文件只记分支引用名。commit 或 amend 更新分支指向的提交，即使 HEAD 文件和 Markdown 都未变化，也需要刷新锚点。比较“HEAD 指向 + 解析后提交 ID”，另比较 refs 集合以发现其他分支与 tag 移动。文件系统事件只是要求重新采样的提示。[符号引用](https://git-scm.com/docs/git-symbolic-ref) · [引用打包](https://git-scm.com/docs/git-pack-refs)

| 场景 | HEAD 文件 | 解析后提交 ID | 能发现变化的途径 |
| --- | --- | --- | --- |
| 普通 commit | 不变 | 变化 | 分支引用文件监听、周期校准 |
| amend | 不变 | 变化 | 同上（正文可能不变，不能依赖文档变化） |
| 切换分支 | 变化 | 通常变化 | HEAD 文件监听、文档变化、周期校准 |
| 切换到 detached HEAD / 在 detached 状态下提交 | 变化（记录提交 ID） | 变化 | HEAD 文件监听、周期校准 |
| reset / rebase | 视情况 | 变化 | 引用文件监听、周期校准 |
| linked worktree | 私有 HEAD 在共享 Git 目录下的 worktree 子目录 | — | 用 `--git-path` 解析出的路径监听；分支引用在共享目录 |
| 引用已打包且未再更新 | 不变 | 不变 | 无需刷新 |
| reftable 格式 | 布局不同 | — | 周期校准与其他触发 |

启动、去抖后的文档变化、引用提示和本地 `refresh_interval_ms` 定时器均能触发。files 后端通过 `git rev-parse --git-path` 解析实际 HEAD、松散引用与 packed-refs，并关注原子替换后的新文件。linked worktree 的私有 HEAD 和共享 refs 分别跟踪；切换分支后重设引用关注项。reftable 或监听不可靠时周期枚举 refs 与解析 HEAD。纯焦点变化无需全量遍历。[worktree 路径](https://git-scm.com/docs/git-worktree) · [rev-parse](https://git-scm.com/docs/git-rev-parse)

1. 同时只运行一个刷新任务，运行期间的触发合并为下一次。捕获检出身份、引用集合及工作区状态，采集后再比对；中途切换时丢弃混合快照并重读。
2. 按路径将 commits、refs 和工作树材料交 history。提交 ID 不变但换分支时也结束开放 series、处理原工作区链并更新 current/heads，可以复用提交遍历结果。文档清单与磁盘指纹另由 workspace 对账。
3. history 在一次事务内整合封装、旧节点状态和引用。相同快照重复提交不会重复吸收 changes；改变其他文件的 commit 仅移动相应引用。amend/rebase 后按仍然可达的 refs 决定哪些节点归档。提交后客户端可从摘要与树读到锚点。[历史库的 Git 事务](history.md#git-如何进入同一棵树)

## 不可用与恢复

找不到程序、无仓库、拒绝访问或采集超时都使本轮无可信新快照。丢弃半份采样，保留已提交锚点与观察链；`history.summary/tree` 可返回旧锚点，Git 不可用时省略 `git_refreshed_at`。health 标 `git_available=false`，回到可用的复核或历史时间；Agent 缺少 Git 材料时说明上下文范围。数据库故障另由 history 报告。下次周期校准或配置变更重新探测，成功后以相同幂等键补入提交。离线时照常记录本地观察。

实现验证覆盖普通 commit、仅 amend 提交说明、同提交换分支、detached、linked worktree、pack-refs、reftable 与无监听校准。对子目录、子模块、CJK 路径、以连字符开头的名字和超大提交窗口核对范围。用记录调用的夹具验证外部驱动未启动，测量批量取历史的耗时及与前台 Git 的锁争用；失败时使用本地观察链，保持读取服务可用。
