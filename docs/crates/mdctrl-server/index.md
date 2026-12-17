# 索引、搜索与链接图

> 文档状态：已确认 · 最后复核：2026-12-11

## 快照与增量提交

`.mdctrl/cache/index.db` 保存全文与链接图，独立于 history.db。一个索引写入者持有任务和脏路径队列，查询持有已发布库的只读快照。库内保存 schema、分词器及配置指纹、IndexVersion、覆盖信息、每文档已索引指纹、FTS5 字段、锚点、链接和命中偏移映射。一次查询的行、排序依据、覆盖和版本取自同一读快照。[索引内容与增量更新](../mdctrl-protocol/domain/index.md#4-索引内容与增量更新)

```mermaid
flowchart LR
  W[workspace 发布快照] --> Q[按路径合并变化]
  Q --> M[取匹配指纹的 DocModel]
  M --> T[单事务更新全文、映射与链接图]
  T --> V[提交 IndexVersion 和覆盖]
  V --> E[index.updated]
  E --> H[使相关健康结果失效]
```

1. 启动先订阅 workspace 变化，再取初扫清单与 ScanSummary。缺库时 `Missing`、版本 0，构建任务为 Building；已有库检查 schema、分词器和完整性。`index.update` 可指定确切路径，省略则对账整个清单；缺库时走全量构建。User 显式 update/rebuild 获得 Job，第二个并发任务返回 `index.busy`。
2. 初扫或 `document.changed` 使路径入队，同一路径的多次变化合并为一项；编辑器临时文件与改名保存已在 workspace 的[读取防抖](workspace.md#每条路径的读取与解析槽)中合并。新指纹与旧条目相同且配置有效时跳过抽取，仍更新覆盖状态。`history_state=Lagged` 不阻塞。事件丢失或分支切换大量变化时，以最新清单和磁盘指纹重做差分。[两次保存的交接](workspace.md#初扫期间连续保存)
3. 对可读版本从 server 的模型缓存取得**匹配此快照**的 DocModel，缺失时等待同版整篇解析。提取路径、标题、各级标题、正文及 frontmatter 文本，按块保存纯文本到源码的区间映射，重用 render 的大纲锚点。写事务前复核路径的当前目标，迟到的旧模型丢弃，重排当前版本。解析失败的路径保留可读旧项并登记覆盖缺口。[DocModel 抽取](../mdctrl-render/doc-model.md#6-元数据与抽取)
4. 用新出链替换旧出链，仅 Document 边参与反链。Resource、External 保存为出链，Unresolved 保存原目标及源码范围。锚点或路径变动时也重解指向它的旧边和未解析边；取新旧源、目标的并集供 health 刷新。只有确认删除才移除文档索引项；failed region 中旧条目保留并标过期。
5. 同一批事务提交 FTS、偏移映射、路径集合、链接图、覆盖及递增版本。事务成功才交换可读快照、发 workspace scope 的 `index.updated`。磁盘满则回滚整批，保留旧库和脏路径，记 `last_error`、发 `index.failed`。队列非空为 Stale；已处理完但目录仍不可枚举，可为 Ready 且 `coverage.complete=false`。任务与数据状态独立。[索引状态](../mdctrl-protocol/domain/index.md#3-状态任务与版本)

## 两种搜索与命中定位

| search 原语 | 读取与排序 | 结果与定位 |
| --- | --- | --- |
| `search.query` | 对已提交全文字段做纯文本查询。参数绑定，分词并转义表达式；引号、括号、星号及 NEAR 作用户文本。按 BM25 与读快照中记录的标题、正文、路径权重排序，同分按路径升序。 | 返回路径、得分、片段与 highlights。片段与高亮按下文[命中定位](#命中定位)从 `text_segments` 还原源码范围，不能把去标记后的字节偏移当作列号。 |
| `search.find` | 对同一版索引的文件名、路径片段做模糊匹配；`pinyin = true` 时同时匹配路径各段的拼音。可在内存缓存该版路径集合；换库时连同版本切换。按匹配得分降序、路径升序。 | 返回路径、标题、可选分数。按路径打开，无正文命中坐标。 |

两者均先验证可读索引与 `path` 前缀（工作区相对，非 glob），再排序，按从零开始的 offset/limit 分页。结果返回 PageInfo、IndexVersion；total 计数昂贵时省略。版本改变后 client 从第一页重新查询，避免跨版本拼页。缺库或损坏统一返回 `index.unavailable`；浏览已知文件树使用 `document.list`。出链与反链由 document 域查询同版链接图；无可读索引时同样不可用。[搜索契约](../mdctrl-protocol/domain/search.md#5-排序分页与限制)

`SearchHit.snippet.highlights` 是 1-based Unicode 标量列、开后区间。点击时传给 `document.view.source_span`；server 根据当前宽度选择实际布局视口。索引结果若已失效，重新查询并定位。[窄终端中文命中与旧媒体任务](media.md#窄终端中文命中与旧媒体任务)

### 命中定位

`search.query` 检索的字段分两类。**有源码字符的字段**，命中可以还原成真实的源码区间；**派生字段**没有对应的源码字符，不为它们生成源码坐标。

| 字段 | 文本来源 | 片段与高亮 |
| --- | --- | --- |
| `title` | frontmatter 的标题值，或首个标题的文本 | 映射到该值或该标题在源码中的位置 |
| `headings` | 各级标题文本 | 映射到对应标题行 |
| `body` | 各块纯文本 | 映射到块内源码位置 |
| `meta` | frontmatter 各值的文本 | 映射到 frontmatter 中该值的位置 |
| `pinyin` | `title` 逐字转写的音节 | 每个音节映射回产生它的那个汉字，高亮该汉字在源码中的位置 |
| `path` | 文档路径 | 派生字段，无源码位置 |

- 一个文档的命中按字段优先级取片段：`body`、`headings`、`title`、`meta`、`pinyin`，取第一个有命中的字段，`highlights` 列出该片段内全部命中的源码区间。
- 只命中派生字段（目前只有 `path`）时，`snippet.text` 取文档第一个产生布局行的块的开头文本（最多 120 个字符），`snippet.source_span` 是这段文本的真实源码区间，`highlights` 为空数组。文档没有任何产生布局行的块（空文件、只有 frontmatter 或只有链接引用定义）时，`snippet.text` 为空串，`snippet.source_span` 为文档起点的空区间 `1:1`–`1:1`：该位置在任何文件中都合法，区间不覆盖任何字符。client 没有可传的高亮区间，打开时不带 `source_span`，View 从起点开始。
- 源码区间落在不产生布局行的区域时，`document.view` 按 [View 装配](README.md#view-装配与缓存)中的规则选择视口：取该位置之后的第一条布局行；之后没有布局行时取包含最后一条布局行的视口；文档没有布局行时返回 `start_line = 0`、`total_lines = 0`、空 `lines`，这是 render 对越界与空视口的既有行为，不是错误。[视口切片](../mdctrl-render/view.md#3-视口切片)

下面的例子中正文都不含查询词：

| 文档与查询 | client 收到的 SearchHit | 点击后 |
| --- | --- | --- |
| `notes/索引设计.md`，没有 frontmatter 与标题，以段落“本文记录全文检索的取舍。”开头；查询“索引设计”只命中 `path` | `snippet.text` 为“本文记录全文检索的取舍。”，`source_span` 是这段在源码中的区间，`highlights = []` | 不带 `source_span` 打开，View 从文档起点开始 |
| 首个标题为 `# 历史回放`，`pinyin = true`；查询 `lishi` 只命中 `pinyin` | `snippet.text` 为“历史回放”，`highlights` 为 `1:3`–`1:5`（“历史”两字，开后） | 传该区间打开，View 定位到标题行 |
| frontmatter 第 3 行为 `owner: 张三`，其后有正文；查询“张三”只命中 `meta` | `snippet.text` 为 `owner: 张三`，`source_span` 为 `3:1`–`3:10`，`highlights` 为 `3:8`–`3:10` | 传 `3:8`–`3:10` 打开，区间位于 frontmatter，View 打开到 frontmatter 之后的第一条布局行；元数据由 client 另用 `document.metadata` 展示 |
| 空文件 `草稿/待写.md`（0 字节）；查询“待写”只命中 `path` | `snippet.text` 为空串，`source_span` 为 `1:1`–`1:1`，`highlights = []` | 不带 `source_span` 打开；View 为 `start_line = 0`、`total_lines = 0`、`lines = []` |
| 文件只有三行 frontmatter：`---`、`owner: 张三`、`---`；查询“张三”只命中 `meta` | `snippet.text` 为 `owner: 张三`，`source_span` 为 `2:1`–`2:10`，`highlights` 为 `2:8`–`2:10` | 传 `2:8`–`2:10` 打开；其后没有布局行，文档也没有任何布局行，View 为 `start_line = 0`、`total_lines = 0`、`lines = []`；元数据另用 `document.metadata` 展示 |

## 重建期间的版本与覆盖

例：可读库为 **12**。`index.rebuild` 登记 Rebuilding 与 Job，冻结输入清单、水位、解析配置和旧库读句柄，以 12 为起点建立 `cache/tmp/` 候选库。只允许一个索引任务安装版本。IndexVersion 只在索引写入者的串行点分配：活动库的提交批次、权重变更和候选库的安装依次经过这个点，候选库构建期间不预留对外版本。构建期间全文、文件名查找、反链和 health 均从当时的活动库取图与索引覆盖。扫描可以已经报告新缺口，health 将它与本次所需证据比较。每个回应都带自己实际读取的版本。

1. 新保存 `guide.md` 时 workspace 已能返回新正文，写入者把路径和新指纹记入待追赶集合，活动库显示 Stale + Rebuilding。临时库按冻结输入构建；任何没有被基线覆盖的更新必须留在队列中。
2. 构建期间用户把 `weights.title` 从 3.0 改为 5.0。权重变更不是索引任务，不等待重建：写入者在活动库上提交一个小事务，写入新权重并发布 **13**，发 `index.updated { index_version: 13 }`。此后的新查询读 13 与新权重；此前已取得 12 的查询仍按 12 返回。候选库此时仍没有对外版本。
3. 本轮 `private/` 无法枚举。将旧库已知的该区域文档连同文本、源映射和链接材料复制进候选库，标为过期并记 IndexCoverage 缺口；区域内未知文件数保持未知。若分词器改变，需要在候选 schema 下用可用旧材料重建相应条目；无法可靠转换就判定本次构建失败。
4. 校验 SQLite 完整性、schema/分词器、可读清单加保留条目的数量、映射/链接引用，以及抽样中文搜索与反链查询。候选写事务结束并可重开后才进入串行切换点；此后到达的权重变更与增量批次排在切换之后。写入者读取活动库当时的版本与权重（本例为 13 与新权重），在候选库的一个事务中写入这组权重，并把 `index_version` 设为活动版本加一，即 **14**，然后登记切换记录。保留可恢复的旧库，短暂阻止新查询取得句柄，让已开始的读者读完旧快照；需要时关闭旧连接并处理日志伴随文件。切换过程的持久步骤见下表，确认重开可读才开放新读者。
5. **成功**：切换记录标为 Completed 后才恢复新读者，随后发 `index.updated { index_version: 14 }`，清掉 Rebuilding。新查询、反链、health 使用 14 及最新权重，覆盖包含 `private/`；旧查询已经取得的 12 或 13 仍是合法旧结果。13 只对应“旧库 + 新权重”，14 只对应安装后的候选库，候选库不会以 13 暴露。如果 `guide.md` 的新指纹尚未在 14 中，继续显示 Stale，按队列重读最新模型，在下一批提交 15 后才在这些查询中可见；切换期间排队的批次与权重变更都在新活动库上从 15 起依次编号。刚好已索引则按指纹跳过。恢复目录权限后重新枚举并更新覆盖。
6. **失败或切换前取消**：隔离失败的临时库，活动选择保持或恢复到当时的活动版本，本例为已发布的 13（未改权重时为 12）。已发布的权重版本 13 不因重建失败撤回。失败记 `last_error`、发 `index.failed` 并结束 Job。搜索与反链继续读 13；health 标 13 及该库的覆盖，本轮扫描的新缺口仍影响 HealthCoverage。新保存继续留在队列，由写入者针对活动库补入，下一次成功增量提交才升 14。候选库中写过的 14 从未对外可见，不构成发布依据。若队列或进程丢失，启动以清单、覆盖与已索引指纹重建待办。无旧库可读时查询报告不可用。

### 切换中断时打开哪个库

索引写入者将候选与活动库置于同一文件系统，准备独立可重开的旧库恢复副本；SQLite 有 WAL 时先完成一致备份或 checkpoint 并关闭相应连接，不能只复制正在变化的主文件。候选库构建期间 `index_version` 为 0，表示尚未分配；最终版本在串行切换点写入。新版本对外可见的边界是切换记录持久标为 Completed，之后才恢复新读者并发 `index.updated`。

| 持锁启动时可见的证据 | 恢复动作 |
| --- | --- |
| 只有构建临时物，没有切换记录 | 使用完整活动库（本例为 12，或已发布权重变更后的 13），核实归属后清理遗留构建文件。 |
| 切换记录为“准备”，指向已核验的 13 与候选 14 | 写入者曾暂停新读者。即使候选已改名，也以备份恢复 13，重新打开后才接入。重新比较 workspace 清单，不对外发布 14。之后的提交在 13 上加一，下一次发布的 14 来自活动库；候选库从未对外暴露，其中写过的 14 不算发布。 |
| 已安装候选、重新打开并校验成功，选择记录也已持久标记“完成” | 以 14 为活动库，允许读者取得新句柄，再清理旧备份。若故障发生在通知前，重连查询 `index.status` 可发现版本 14。 |
| 旧库不可读或记录与实际文件不符 | 保留可验证的完整副本与诊断；找不到可读库时报告 Error 和 `index.unavailable`，以当前清单重建。 |

正常运行走同一顺序：先持久登记准备记录，再替换活动文件，重开核对版本、覆盖与抽样查询，最后提交选择记录并恢复分派。任何准备或重开错误均不提前发布新版事件。此过程允许短暂停止**获取新的读快照**；大耗时构建发生在切换前，读者可一直查询旧库。

## index.db 表结构

### 存储约定

- 索引写入者持有唯一的写连接，写事务使用 `BEGIN IMMEDIATE`；查询使用只读连接，一次请求在一个读事务内完成。
- 打开时设置 `foreign_keys = ON`、`synchronous = NORMAL`。索引可以重建，不使用 history.db 的 FULL。日志模式与 history.db 相同：默认 WAL，网络文件系统或 WSL 访问的 Windows 盘使用 DELETE。普通表声明为 `STRICT`。
- `PRAGMA user_version` 记录索引 schema 版本，与 `meta.toml` 的 `schema_version` 无关。版本不符时不迁移，按缺库处理并全量构建。
- 时间列为 INTEGER（UTC 毫秒）。路径列保存 `DocumentPath` 原文，按字节比较。枚举列保存 protocol 变体名原文，用 CHECK 限定取值。
- 源码位置按 protocol 的 `SourcePosition` 保存：行、列均为 1-based，列按 Unicode 标量计数，区间结束端开后。

### 表与约束

| 表 | 主要列 | 约束与说明 |
| --- | --- | --- |
| `index_meta` | `key` 主键、`value` | 键：`index_version`、`built_at`、`updated_at`、`tokenizer`、`pinyin`、`weights`（JSON）、`extract_key`、`coverage_complete`、`last_error`（JSON 的 `ErrorInfo`）。`extract_key` 记录抽取所用的 parser 版本与解析选项版本，不一致时现有条目全部视为待重抽。各配置键的影响见下文[配置变化与版本](#配置变化与版本)。 |
| `documents` | `doc_id` 主键、`path`、`fingerprint`、`size`、`model_key`、`title`、`indexed_at`、`stale` | `path` 唯一。`fingerprint` 是抽取所用的文档指纹，与 workspace 当前指纹相同则跳过。`stale = 1` 表示该文档位于覆盖缺口中，保留的是旧版本条目。 |
| `coverage_gaps` | `path` 主键、`reason`、`observed_at` | `reason` 取 `CoverageReason` 的变体名。行集合即 `IndexCoverage.failed_regions`，与覆盖状态同批提交。 |
| `fts` | FTS5 虚表：`path`、`title`、`headings`、`body`、`meta`、`pinyin` | `rowid = doc_id`。`body` 是各块纯文本按文档顺序以换行拼接；`meta` 是 frontmatter 的值文本；`pinyin` 只在 `pinyin = true` 时写入 `title` 逐字转写的音节，以空格分隔，其余情况为空串；查询串先按音节切分再作短语匹配。路径的拼音只用于 `search.find`，不进入此表。排序使用 `bm25(fts, weights.path, weights.title, weights.title, weights.body, weights.body, weights.title)`：标题与各级标题用标题权重，正文与元数据用正文权重。 |
| `text_segments` | `doc_id`、`field`、`seq`、`text_start`、`text_end`、`src_start_line`、`src_start_col`、`src_end_line`、`src_end_col`、`linear` | 主键 (`doc_id`, `field`, `seq`)，外键 ON DELETE CASCADE。`field` 取 `title`、`headings`、`body`、`meta`、`pinyin`，把该列中的 UTF-8 字节区间映射回源码区间；`path` 没有对应行。`pinyin` 列每个音节一段，映射到产生它的汉字。`linear = 1` 表示该段文本逐字来自单行源码，命中可按标量偏移精确换算列号；`linear = 0`（含实体、转义、跨行软换行的段）时命中映射为整段的源码区间。 |
| `anchors` | `doc_id`、`anchor`、`block_id`、`line` | 主键 (`doc_id`, `anchor`)，外键 ON DELETE CASCADE。`anchor` 与 render 生成的大纲锚点一致，供链接解析与断锚检查。 |
| `links` | `link_id` 主键、`src_doc_id`、`seq`、`kind`、`raw_target`、`target_path`、`target_anchor`、`anchor_ok`、源码区间四列 | `src_doc_id` 外键 ON DELETE CASCADE。`kind` 取 `Document`、`Resource`、`External`、`Unresolved`。`target_path` 对 Document、Resource 为解析后的路径；对 Unresolved 保存按工作区规则规范化后的候选路径，无法规范化时为空。`anchor_ok` 只对带锚点的 Document 链接有值。索引 (`target_path`, `kind`) 用于反链与路径出现、消失时的重解析；索引 (`src_doc_id`, `seq`) 用于出链分页。 |

- 反链查询：`kind = 'Document'` 且 `target_path` 等于目标的行，按来源文档路径、`seq` 排序。
- 新文档出现或文档删除时，用 (`target_path`) 索引找出指向该路径的 Unresolved 与 Document 边，在同一批事务中改写 `kind`。锚点集合变化时重算指向该文档的 `anchor_ok`。
- 文件名查找 `search.find` 只读 `documents.path` 与 `title`；索引写入者在每次发布版本时重建内存中的路径集合，不另建表。

### 配置变化与版本

查询使用的排序权重是索引快照的一部分：`weights` 存在 `index_meta` 中，查询从自己的读快照取权重，不读当前配置。这样同一个 `IndexVersion` 永远对应同一组排序规则，“版本改变后从第一页重新查询”的分页约定也覆盖了排序变化。

| 配置变化 | 对已存数据的影响 | 发布方式 |
| --- | --- | --- |
| `weights.*` | 无。全文、映射与链接图不变。 | 索引写入者在一个小事务中更新 `index_meta.weights` 并把 `index_version` 加一，提交后发 `index.updated`。不重抽、不重建。 |
| `tokenizer`、`pinyin`、分词词典 | FTS 词项全部失效。 | 走 `index.rebuild`：候选库用新配置构建，切换成功时发布新版本并发 `index.updated`；构建期间旧库继续服务，查询结果仍标旧版本。重建期间若权重也改了，活动库照上一行立即发布排序版本；候选库在串行切换点写入届时活动库的权重，并以届时活动版本加一作为最终版本，示例见[重建期间的版本与覆盖](#重建期间的版本与覆盖)。 |
| parser 或解析选项（`extract_key`） | 抽取结果失效。 | 全部路径进入脏队列，按批增量提交，每批加一版。 |
| `include_ignored` | 文档清单改变。 | 对账增删条目，按批增量提交。 |

例：client 以版本 20 取得第一页，随后用户把 `weights.title` 从 3.0 改为 5.0。

1. 配置热加载后，索引写入者提交版本 21，`weights` 为新值，发 `index.updated { index_version: 21 }`。
2. 提交前已取得读快照的查询（包括正在执行的）继续用版本 20 与旧权重，结果标 `index_version = 20`。
3. 提交后发出的查询，包括 client 请求的第二页，使用版本 21 与新权重，结果标 `index_version = 21`。
4. client 发现第二页的版本与第一页不同，丢弃已取的页，从 `offset = 0` 重新查询；收到 `index.updated` 时同样从第一页刷新。两页从不混合两种排序，因此不会重复或遗漏。

改分词器时 client 的处理相同，区别只在服务端：新分词结果要等重建完成、切换成功后才以新版本发布，在那之前两页都来自旧库；期间若改了权重，按上例发布的排序版本同样来自旧库。

### 版本与切换记录

`index_version` 存在 `index_meta`。活动库的每个提交批次（增量批次或权重变更）在同一事务内加一。候选库构建期间该值为 0，不预留版本；在串行切换点取届时活动版本加一写入，并在同一事务写入届时的 `weights`。版本号只在写入者的串行点分配，因此两个不同的快照不会共用一个 IndexVersion。

候选库建在 `cache/tmp/index-{UTC 毫秒}.db`。切换记录保存在 `cache/index.switch.json`，不放进任一库里，因为它要说明哪个库是活动库：

```json
{
  "phase": "Prepared",
  "active_version": 13,
  "candidate": "tmp/index-1765353600000.db",
  "candidate_version": 14,
  "backup": "tmp/index-backup-13.db",
  "updated_at": "2026-12-10T08:00:00.000Z"
}
```

切换记录在串行切换点、候选库写入最终版本之后登记，所以 `candidate_version` 总是 `active_version` 加一。`phase` 取 `Prepared` 或 `Completed`，路径相对 `cache/`。记录用临时文件加原子替换写入。启动时按[切换中断时打开哪个库](#切换中断时打开哪个库)的表格处理；`Completed` 之后删除备份与记录文件。记录缺失或无法解析时，直接打开 `cache/index.db` 并核验 `user_version` 与完整性。

### 打开与清理

1. 持锁后先处理切换记录，再打开 `cache/index.db`：执行 `PRAGMA quick_check`，核对 `user_version`、`tokenizer` 与 `pinyin`。任一不符时状态为 Missing 或 Error，启动全量构建；旧库在新库安装前保留可读则继续服务。
2. 删除 `cache/tmp/` 中不被切换记录引用的 `index-*.db` 及其日志文件。
3. 以当前清单对账 `documents`：指纹不同或 `extract_key` 不符的路径进入脏队列，清单中已确认删除的路径移除条目。

## 中文两字查询的验证

默认配置使用 FTS5 的 simple 分词器，拼音默认关闭。实现期用同一构建环境验证 bundled SQLite 的 FTS5、扩展注册、词典打包与离线加载。分词器、拼音开关或词典变化会改变索引词项，按[配置变化与版本](#配置变化与版本)走重建；排序权重变化只发布新的排序版本，不重建。加载失败保留可用旧库并报告错误；没有可读库则进入 Error。切换分词器应显式修改配置再重建，避免查询时悄悄改变召回集合。[技术选型的中文检索记录](../../techStack.md#82-中文检索)

| 实验步骤 | 记录与判断 |
| --- | --- |
| 固定语料 | 使用仓库 docs 和中文夹具，覆盖表格、代码、中英混排、CJK 文件名、全角标点、重复标题与不同长度长词。固定配置、词典、机器与语料版本。 |
| 固定查询 | 至少 30 个两字词，例如“索引”“历史”“插件”“审批”“布局”“文档”；加入三字以上、英文及混合词。“文档”对“文档化”单列词内子串用例。 |
| 建参照并逐条核查 | 对同一批可检索字段做子串匹配，列出含词文档。比较召回、人工标注的前十精确率、漏召回及其分词原因。逐条核对片段与源码范围，确认窄屏能跳到同一词。 |
| 性能与回退 | 记录建库耗时、索引体积、冷热查询 p95。以实测确定阈值；simple 不满足时评估备选分词后端，或显式切换 trigram，三字以上用索引，两字走受限的子串扩展，再跑同一查询集。 |

重建验收同时注入磁盘写满、新库重开失败、旧读连接未关闭及切换中进程退出；对每次响应核对版本、覆盖、全文与反链的一致性。另按上文示例交错执行：重建从 12 开始，构建期间修改权重发布 13，再让候选库安装；断言旧查询返回 12，改权重后的查询返回 13，安装成功后的新查询返回 14 且使用新权重，任何响应都不会出现候选库内容配 13；分别让切换失败与切换中进程退出，断言读者拿到 13 且后续提交从 14 起编号。Windows、WSL 和本地文件系统的替换、日志关闭与恢复顺序分别实测，无法安全切换时保留活动库。
