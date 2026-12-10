# 健康检查与覆盖范围

> 文档状态：已确认 · 最后复核：2026-12-10

## 从请求到规则输入

`health.check` 是只读查询。server 校验路径与请求规则（未知规则为 `health.rule_not_found`），确定所选路径、启用规则和一次 `checked_at`。取 workspace 文档清单及覆盖、当前可读索引的读事务、Document 元数据、history 已提交摘要和 Git 可用性。整份报告使用同一 IndexVersion。索引缺失或损坏返回 `index.unavailable`；重建中可读旧库时立即基于旧库检查。对于不同来源的版本，逐条核对证据是否仍可用于该规则。[重建期间的版本与覆盖](index.md#重建期间的版本与覆盖)

| 规则与默认级别 | 实际使用的证据 | 证据不足时 |
| --- | --- | --- |
| `broken-link` · error | 用 DocModel 提取的正文链接和索引中的最终分类，核对受控资源、文档目标与锚点。确认缺失、越界、指向内部目录或无相应锚点才报。外部 URL 不联网，代码里的样例不检查。排除索引的现存文件可用 workspace 核实存在。 | 文件存在而无当前锚点材料时不能判定锚点缺失；目标所在目录无法枚举时列入 unchecked，不能仅据 Unresolved 报断链。 |
| `orphan` · info | 取其他文档指向目标的 Document 边，排除自链与配置的入口（默认 README.md）。已知入链可排除孤儿。 | 如果零入链可能源于未覆盖的源目录或过期边，登记本规则未检查，不能证明孤儿。 |
| `stale` · warning | 跳过 Archived。先看配置的 frontmatter 复核日期，启用正文头部日期模式时也可取明确的复核日期。无复核日期再按 `stale.source` 选 history 最近改变或 Git 提交，latest 取可用者中较新值，与检查时间、配置天数比较。最近打开文档不延长复核期。 | Git 不可用时使用可用的复核／历史时间。滞后历史可能改变结论且无独立足够证据时，把路径与规则列为 HistoryLagged；无可用时间则列为 RuleUnavailable。 |
| `missing-metadata` · warning | 按 glob 匹配所需字段，从本版 Document 的 frontmatter 检查，缺失或空值记 finding。未配置必需字段即无此项要求。 | 非法 frontmatter 保留 render 诊断；无法判读的字段列入 unchecked，不额外发明规则。单文件不可读时上一次摘要不能冒充本版证据。 |

规则 id、默认严重度与报告载荷见 [protocol 规则模型](../mdctrl-protocol/domain/health.md#2-规则模型)，参数取自 [core 的配置模型](../mdctrl-core/workspace.md#74-配置分区)。规则通过 services 取数据，无需在检查时启动 Git、渲染器或网络请求。

## 三种覆盖范围

例如根下有 `public/a.md` 和 `private/`。本轮能枚举 public 并完整读取 a，对 private 枚举返回权限错误。上一版索引曾收录 `private/b.md`，a 的链接指向 b。

| 所问的问题 | 谁在何时记录 | 此例的回答 |
| --- | --- | --- |
| 本次扫描走到了哪里？ | workspace 在扫描结束或覆盖变化时发布 ScanSummary | `state=Incomplete`，`complete=false`，failed_regions 含 private、PermissionDenied。已知 b 为 Unknown；目录中有多少新文件无从得知。 |
| 本版搜索和链接图用了哪些材料？ | index 在批次提交或换库时发布 IndexCoverage | 切换前仍是旧版本及其原覆盖；新库若复制 b 的旧项，覆盖列 private 为缺口。保留旧边并不证明 b 当前存在。 |
| 本请求的哪些判断做得出来？ | health 结合范围、规则、扫描和索引逐项生成 HealthCoverage | 请求全库检查时列 private 未覆盖；a→b 的目标未知，记录 a 的 broken-link 未判定。其他可判定规则继续。若 b 的元数据只能从旧摘要取得，不能把它计作本轮已完整检查的文档。若仅检查 a 的必需元数据且本版材料齐全，本次 coverage 可完整，即使 IndexCoverage 不完整。 |

`checked_documents` 与 `summary.documents` 只计实际检查的已知文档，未知目录不猜数量。`unchecked` 带路径、受影响规则（适用时）和 `CoverageReason`；即使本页没有任何 finding，调用者仍能看到缺口。报告回显 scope、`index_version`、`index_coverage`、`git_available` 与 `checked_at`。[报告字段](../mdctrl-protocol/domain/health.md#3-请求与报告)

## 排序、分页与消费

```mermaid
flowchart LR
  S[路径与规则范围] --> E[按证据逐项判定]
  E --> C[HealthCoverage 与未检查原因]
  E --> F[全部已知 findings]
  F --> T[完整 summary]
  F --> P[按 severity 过滤并分页]
  C --> R[HealthReport]
  T --> R
  P --> R
  R --> CLI[CLI 输出与 fail-on]
  R --> TUI[TUI 面板与跳转]
```

1. 在所选路径和规则上完成判定，生成相同输入稳定的 finding id（规则、路径、源码位置及目标）。先计算完整 `summary` 的文档数、发现数及按级别、规则计数；有未判定项则独立记录 coverage。
2. 按严重度降序、路径升序、源码行号升序、id 升序排列。`severity` 只过滤展示的 findings，再用 offset/limit 分页。截断由 PageInfo 和 `summary.truncated` 表示，计数与 coverage 均不因页大小或 severity 改变。例如完整检查共两条 warning，筛 error 返回空页，汇总仍有两条。
3. CLI 消费同一份报告，将完整汇总用于 `--fail-on`，把部分报告和未检查区域写入自己的输出信封，按 CLI 约定映射退出码；调用失败、覆盖不完整、发现触及阈值是可区分的结果。TUI 只在完整检查且总发现为零时显示“未发现问题”，过滤后空页只表示当前筛选无结果。带源码范围的 finding 可投影到当前文档视口；工作区级 findings 留在报告。

## 失效与复查

按需计算结果，不将健康报告写入磁盘。索引批次提交时交给 health 变化文档、新旧链接目标及链接到它的源文档；文档元数据、历史补记和规则配置的变化也使相应判断失效。server 发 `health.updated`，client 重读。一次请求内可复用已经取得的材料；下一次检查重新捕获时间，避免旧 stale 结论跨过期边界。

用包含四类正反例的夹具对照完整清单，尤其验证 CJK 标题、URL 编码、自链、纯锚点、越界与排除目录。先拒绝目录权限，再恢复权限重查；分别断开 Git、注入历史拒写，对比 checked/unchecked、发现计数与 View 诊断。跨页并列结果的顺序应稳定，缩小规则或路径范围后按新范围重新统计。
