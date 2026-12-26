# MVP1 foundation 测试设计

> 文档状态：评审中 · 最后复核：2026-12-25

**维护人**：Field-888

**参与**：ylgd0915（Workspace、Document、History 与 server 对接） · silkage15（protocol/View 契约与 clients 对接）

**相关文档**：[foundation 阶段设计](README.md) · [protocol 阶段设计](protocol.md) · [core 阶段设计](core.md) · [render 阶段设计](render.md) · [media 阶段设计](media.md) · [interfaces 阶段设计](interfaces.md) · [MVP1 总体规划](../../README.md) · [MVP1 设计编写规范](../README.md)

**目录**

- [1 定位与范围](#1-定位与范围)
- [2 测试层次与职责](#2-测试层次与职责)
- [3 测试环境、工具与夹具](#3-测试环境工具与夹具)
- [4 模块测试矩阵](#4-模块测试矩阵)
- [5 验收对应](#5-验收对应)
- [6 执行方式、证据与职责](#6-执行方式证据与职责)

## 1 定位与范围

本文定义 foundation 内部的测试方案：验证 `mdctrl-protocol`、`mdctrl-core`、`mdctrl-render` 与 `media` MVP1 占位边界的类型、纯函数、编解码、状态转换、解析布局与错误行为。测试的范围是 foundation 自己负责的 crate 与模块，目标是让每个模块设计中的行为规则有可执行的单元、属性、快照与编译期断言，并在 foundation 公共 API 边界验证自身输出。

server 内部的 I/O、持久化、会话、索引、装配测试和 clients 的 TUI/CLI 测试由各自方向的阶段测试设计定义；本文只描述 foundation 内部测试，不规定其他方向的测试范围、用例、命令或排期。测试与模块设计分工如下：具体行为规则见 protocol/core/render/media 阶段设计，本文列出验证目标、场景、期望与证据要求；接口调用关系与线程/错误边界见 `interfaces.md`。

测试代码与实现进入同一 PR；测试执行结果和最终证据由阶段 manager 汇总到阶段目录的 `docs/MVP1/testing.md`。

| 范围归属 | 内容 |
| --- | --- |
| 本文覆盖 | protocol/core/render 的单元、属性、快照、编解码与编译期测试；media MVP1 占位与文本降级测试；foundation 验收对应 |
| 本文不覆盖 | server 的 I/O、持久化、会话、索引与端点测试；clients 的 TUI/CLI、终端真实交互测试；媒体资源生成与终端图片协议测试 |
| 行为规则来源 | `protocol.md`、`core.md`、`render.md`、`media.md` 及对应长期技术文档 |
| 阶段执行记录 | 阶段目录的 `docs/MVP1/testing.md`（由阶段 manager 汇总） |

## 2 测试层次与职责

foundation 的测试按层次覆盖从类型不变量到组合行为的不同粒度。单元测试验证确定性输入输出；属性测试验证随机输入下的不变量；快照测试固定协议与布局输出；编译期断言保证线程安全与类型约束。

| 层次 | 目标 | 归属 | 形式 |
| --- | --- | --- | --- |
| 单元测试 | 类型构造、纯函数转换、状态规则、编解码 | protocol / core / render | 固定输入与精确断言 |
| 属性测试 | 宽度与断行、路径与标签、序列化与校验的不变量 | protocol / core / render | `proptest` 等随机输入与不变量断言 |
| 快照测试 | 协议载荷、诊断、布局与视图的固定输出 | protocol / render | `insta` 或等价快照；CI 禁止自动接受新快照 |
| 编译期断言 | `Send + Sync`、trait 约束、类型边界 | protocol / render | 编译期检查与静态断言 |
| 接口侧自测 | foundation 自身导出的公共类型与纯函数契约 | protocol / core / render / media | 仅验证 foundation API 输出与错误 |

测试必须可重复、无网络、无外部渲染器，也不依赖真实时间等待。时间、ID、路径与配置输入通过纯函数参数或测试夹具注入；随机测试使用固定种子或可复现种子记录失败样例。内容问题与 fatal 错误分别验证：可恢复问题产生诊断并保留可用结果，超过限制或内部不变量破坏返回错误。

## 3 测试环境、工具与夹具

测试环境以项目 MVP1 平台基线为准：

| 项目 | 约定 |
| --- | --- |
| 平台 | Ubuntu-24.04 LTS |
| 工具链 | Rust stable，MSRV 1.92 |
| foundation 必跑检查 | `cargo fmt --all --check`（项目格式基线）、`cargo clippy -p mdctrl-protocol -p mdctrl-core -p mdctrl-render --all-targets -- -D warnings`、`cargo test -p mdctrl-protocol -p mdctrl-core -p mdctrl-render`、`cargo test -p mdctrl-server --lib media::`（media MVP1 占位与文本降级）、`cargo doc -p mdctrl-protocol -p mdctrl-core -p mdctrl-render --no-deps` |
| 测试工具 | 按依赖选型使用 `proptest`、`insta` 等；不引入异步运行时与外部渲染器 |
| 网络 | 单元、属性和快照测试不访问网络 |
| 快照策略 | CI 禁止自动写入新快照，快照变更需人工审阅并在 PR 说明原因 |
| 时间与 ID | 测试注入固定时间、ID 与序列，不读取开发机环境或真实时钟 |

`media` MVP1 占位实现位于 `mdctrl-server/src/media/mod.rs`，foundation 通过 `cargo test -p mdctrl-server --lib media::` 执行其测试；该 crate 其余 server 代码与文档由 server 方向及项目级 CI 负责。

foundation 测试使用以下夹具类别。特殊字节样例由测试代码生成或在夹具中固定，避免被编辑器换行或编码转换改写；夹具只服务 foundation 自身的测试，宽度与语料类别与 interfaces/render 中的约定保持一致，其他方向的测试夹具由各自测试设计按同一规则维护。

| 夹具类别 | 内容 | 用途 |
| --- | --- | --- |
| 源码位置与文本 | BOM、CRLF、LF、Tab、空行、零宽区间、实体与反斜杠转义、超长行、越界区间与非字符边界 | 验证 `SourceMap`、文本 helper 与行列/字节转换 |
| Markdown 语法 | CommonMark/GFM、表格、任务列表、脚注、callout、frontmatter（YAML/TOML）、HTML、公式、Mermaid、图片、wiki 链接、引用链接 | parse 与 DocModel 构建 |
| 畸形输入 | 未闭合 frontmatter、缺失引用、重复定义、非法锚点、超深/超大/超节点 | 诊断与 fatal 错误边界 |
| CJK 与宽度 | 中文、全角标点、组合字符、emoji、ZWJ、ambiguous-width 字符、宽表格、40/60/80/100/120 列宽度 | 字素簇、显示宽度（ambiguous-width 默认非 CJK/宽度 1）、避头尾、表格堆叠 |
| 链接与锚点 | 相对链接、纯锚点、重复标题、中文标题、缺失锚点 | 锚点生成与链接分类输入 |
| 媒体节点 | 公式、Mermaid、图片（块级/行内）、`alt`/目标/源码区间 | MVP1 媒体识别与文本降级 |
| protocol DTO | 逻辑构造的请求、回复、事件、错误与 warning 最小/边界样例 | 类型编解码、描述符与校验 |
| core 序列 | 观察、配置与历史序列，固定 ID 与时间序列 | 状态转换、series 边界、重放等价性 |

## 4 模块测试矩阵

每节用表格列出测试目标、场景与输入、期望结果和对应设计章节。场景描述控制到可独立断言的行为，不复制设计文档中的字段全集或内部算法。

### 4.1 protocol

protocol 测试验证 wire 契约、值类型不变量、序列化行为、描述符与编解码；不测试会话、权限、请求表和事件投递等运行时行为。

| 测试目标 | 场景与输入 | 期望 | 对应设计 |
| --- | --- | --- | --- |
| 基础值构造 | 合法与非法 ID、`DocumentPath`、`Timestamp`、`SourcePosition`/`SourceSpan`、`Value` | 合法值保留；非法输入返回校验错误；路径拒绝内部目录与越界段 | [protocol.md](protocol.md#3-基础值模型) |
| `Timestamp` 毫秒转换 | `-1`、`0`、`1`、闰日、范围边界、越界 | 合法毫秒往返一致；越界返回校验错误；wire 仍为 RFC 3339 UTC 毫秒字符串 | [protocol.md](protocol.md#33-时间范围与通用值) |
| 路径前缀校验 | 空串、`docs`、`docs/`、`docs/dev`、`/docs`、`docs//`、`../docs`、`.git/`、超过 4096 字节的前缀 | 前四项通过且不改写输入，其余返回校验错误；三个请求 DTO 的 `Validate` 不因前缀非法而失败，错误码由 server 决定 | [protocol.md](protocol.md#53-document) |
| `Timestamp` 排序 | 同一毫秒加 1 ms、跨秒、跨年、1970 年前后、上限前 1 ms 与上限 | 按字节比较与按 `unix_millis` 比较的先后一致，上限加 1 ms 后构造失败，不能饱和为原值 | [protocol.md](protocol.md#53-document) |
| 枚举与开放字符串 | 固定枚举 `snake_case`、未知值、开放字符串构造 | 兼容枚举映射 `Unknown`；开放字符串接受合法扩展值 | [protocol.md](protocol.md#71-序列化与-wire-约定) |
| `Reply` 与错误结构 | 成功、失败、warnings、非法 `Reply` 组合 | 不变量成立；warnings 与 ok/error 正交；`ErrorInfo` 字段稳定 | [protocol.md](protocol.md#41-消息信封与事件范围) |
| 消息信封与元数据 | `Request`/`Response`/`Event`、`RequestMeta`/`ResponseMeta`、`EventScope` | 可选字段省略与读取规则；scope 形状正确；元数据范围合法 | [protocol.md](protocol.md#41-消息信封与事件范围) |
| 控制原语 DTO | 9 个控制原语的请求/回复、Job 与订阅载荷 | 编解码往返一致；空载荷为 `{}`；错误码与约束一致 | [protocol.md](protocol.md#43-控制原语) |
| 服务原语 DTO | 12 个服务原语的请求/回复、事件、错误与 warning | 编解码往返一致；枚举为 `snake_case`；默认字段与可选字段正确 | [protocol.md](protocol.md#5-服务原语与领域载荷) |
| 描述符与注册表 | 静态描述符集合、21 个与 11 个原语的两种目录、重复 ID、非法策略、命名空间 | 合法目录按 ID 排序，`Catalog` 只含已注册的描述符；非法描述符/重复项返回校验错误 | [protocol.md](protocol.md#61-原语描述符与策略) |
| 类型化编解码 | `encode/decode_request/response/job_result`、原语不匹配、尾随数据、超限 | 原语一致且字段往返；非法输入映射正确 `ProtocolError` | [protocol.md](protocol.md#63-类型化编解码) |
| 警告常量 | `index.pinyin_unsupported`、`history.lagged` 的承载 | 作为 `Warning.code` 合法使用；不进入错误族；序列化正确 | [protocol.md](protocol.md#55-search) · [protocol.md](protocol.md#57-history-最小集) |
| 兼容夹具 | 未知字段、缺失可选字段、未知枚举、非法数值 | 按协议忽略、映射 `Unknown` 或拒绝 | [protocol.md](protocol.md#71-序列化与-wire-约定) |

### 4.2 core

core 测试验证纯函数与领域值；不读取文件、不连接数据库、不依赖系统时钟，所有输入显式构造。

| 测试目标 | 场景与输入 | 期望 | 对应设计 |
| --- | --- | --- | --- |
| 根状态分类 | 标记组合与 schema 相等/较旧/较新/缺失 | 分类结果正确；无标记返回 `workspace.not_found`；双标记缺 schema 返回 `workspace.state_invalid` | [core.md](core.md#41-模型根与状态分类) |
| Workspace 构造不变量 | 合法/非法根路径、状态与标记不匹配、配置层顺序错误 | 合法构造成功；非法输入返回 `workspace.state_invalid` 等错误 | [core.md](core.md#41-模型根与状态分类) |
| 路径词法校验 | 绝对路径、`..`、空段、`.mdctrl`/`.git`、NUL、盘符、UNC、超长路径、合法路径 | 非法路径返回 `path.rejected`；合法路径转为 `DocumentPath` | [core.md](core.md#42-路径与配置) |
| 配置组装 | 内置默认、共享/本地层覆盖、未知键、疑似凭据、非法值、本地层共享键、重复层、未知启动覆盖键 | 优先级正确；警告类型与错误码正确；无凭据原值进入错误上下文 | [core.md](core.md#42-路径与配置) |
| Document 观察合并 | `Present` 缺失字段、`Unreadable`/`Unknown`/`Deleted` 保留上次可读值、初始不可读 | 状态与保留字段符合合并规则；不返回错误 | [core.md](core.md#51-模型与观察合并) |
| 摘要与 exact 检查 | 未知/零值字段、版本缺失、指纹相同但修订号不同、指纹失配 | 摘要省略未知字段；exact 只比较指纹；失配返回 `document.version_mismatch` | [core.md](core.md#51-模型与观察合并) |
| 标签与生命周期 | 多内置标签、重复/大小写/下划线自定义标签、非法生命周期、缺失字段 | 首个内置标签生效并返回 `ignored_builtin`；自定义归一化去重；生命周期归一为 `Unknown` | [core.md](core.md#52-元数据标签与生命周期) |
| 链接分类 | Document/Resource/External/Unresolved、锚点存在/缺失/证据未知（`anchor_exists = true` 保留目标）、缺少 resolved_path、Directory/Missing/Internal/OutsideWorkspace/Invalid | `LinkKind`、`anchor`、`resolved_path` 字段符合分类规则 | [core.md](core.md#53-链接分类) |
| History 观察转换 | 首次可读、同指纹重复观察、指纹变化、Modified series 边界、Unreadable/Deleted/Restored、Unknown 后同指纹 Present 恢复 | 节点 kind/状态/change 数正确；ID 只在新建节点/change 时消耗；`Unknown` 只改 head，同指纹 Present 恢复 head 状态与版本 | [core.md](core.md#61-mvp1-最小观察模型) |
| History 重放等价 | 随机观察序列连续执行与逐步重放；既有节点以 `DurationMs` 最大值与 `max_changes = u32::MAX` 追加，新节点以 `max_changes = 0` 强制新建 | 最终聚合与结果一致；已有 ID 复用；重放不产生额外节点 | [core.md](core.md#62-server-重放与持久化分工) |
| Bus 注册与分派 | 命令/查询命名空间、重复注册、跨服务事件订阅、同服务重复订阅、注销、关闭、handler panic、失败命令事件丢弃 | 注册整体成功/失败；事件按注册顺序分派；诊断记录异常；`HandlerFailed` 保留原错误 | [core.md](core.md#7-bus) |
| ErrorReport | 单错误、多错误、Bus handler 错误、顺序与 primary | 报告至少一条；顺序稳定；primary/entries 可读；code/details/source 保留 | [core.md](core.md#3-错误模型) |

### 4.3 render

render 测试验证纯函数解析、语义模型、布局、视口投影与缓存键；文件读取、调度、版本与协议投影不在 render 测试中执行。

| 测试目标 | 场景与输入 | 期望 | 对应设计 |
| --- | --- | --- | --- |
| 源码位置与文本 helper | BOM、CRLF、LF、段落中的孤立 CR、Tab、空行、越界、非字符边界、实体/转义 | `SourceMap` 转换正确；helper 按类型处理文本并保留源码映射；非法区间返回 `SourceError` | [render.md](render.md#3-源码位置与文本模型) |
| parse 语法覆盖 | CommonMark/GFM、表格、任务列表、脚注、callout、frontmatter、HTML、公式、Mermaid、图片、wiki 链接 | 节点 kind/属性/ByteSpan 正确；扩展关闭时降级并产生诊断 | [render.md](render.md#4-parse-解析前端) |
| 解析硬限制与错误 | 超源大小、超节点、超过硬深度 `max_depth`、非法 sourcepos、parser 失败 | 返回对应 fatal `ParseError`，不生成半成品 AST | [render.md](render.md#4-parse-解析前端) |
| `comrak` 位置修正 | 跨行的 wiki 链接、缺单元格的表格行、列表中以 Tab 缩进的 HTML 块与段落续行、缩进的闭合围栏、引用与列表中没有闭合的围栏、位于脚注或 `===` 标题开头的引用定义 | 整篇正常解析；节点区间与原始源码一致；跨行的 wiki 链接按文本保留并产生诊断 | [implementation.md](../../../crates/mdctrl-render/implementation.md#43-comrak-适配) |
| 超长源码行 | 十万字符以上的单行文字与代码 | 布局耗时随长度线性增长；内容与末列位置正确 | [render.md](render.md#3-源码位置与文本模型) |
| 解析警告与诊断 | 超长行（内部 64 KiB）、嵌套深度超过警告阈值 64 但不超过 `max_depth`、未支持语法或非法扩展 | 保留 AST 与可用节点，并产生对应 `parse.*` 诊断 | [render.md](render.md#4-parse-解析前端) |
| frontmatter 与元数据 | YAML/TOML、非法格式、根非对象、超 64 KiB、标题优先级、标签与生命周期非法 | 元数据字段正确；非法/超限产生诊断并继续正文；标题回退到首个标题 | [render.md](render.md#5-docmodel-语义模型) |
| 块树与行内模型 | 嵌套列表/引用/callout、表格、代码、脚注、HTML、图片段落折叠、ID 分配 | `DocBlock`/`InlineItem`、`BlockId`/`MediaId`/`LinkId` 顺序与内容符合规则 | [render.md](render.md#5-docmodel-语义模型) |
| 锚点与脚注 | 重复/中文/空标题、强调/代码标题、缺失/未引用脚注、内部脚注编号不变量破坏 | 锚点去重与诊断正确；缺失定义降级并产生诊断；脚注按首次引用编号；未引用定义保留；内部不变量破坏返回 `DocModelError::InvalidFootnoteReference` | [render.md](render.md#51-元数据锚点与脚注) |
| 链接与媒体节点 | 链接语法与原始目标、引用缺失、公式/Mermaid/图片节点 | `DocLink` 与 `MediaNode` 区间正确；不解析工作区路径；不读取文件 | [render.md](render.md#52-链接与媒体节点) |
| 宽度与断行 | CJK、全角标点、组合字符、emoji、ZWJ、ambiguous-width 字符、Tab、长 URL、宽代码、40/60/80/100/120 列 | 字素簇不拆分；ZWJ 家庭、肤色与旗帜序列各占 2 列；片段宽度之和等于行宽；ambiguous-width 按非 CJK/宽度 1；避头尾正确；硬断有诊断；显示宽度不超过布局宽度 | [render.md](render.md#61-宽度字素簇与断行) |
| 块布局 | 各块类型、表格列宽压缩/堆叠、代码换行、控制字符、脚注区、极窄物理限制 | 结构、样式、诊断正确；内容不静默截断；控制字符替换为 `U+FFFD` 并产生 `layout.control_character`，表格压缩/堆叠产生对应诊断，极窄产生 `layout.physical_limit` | [render.md](render.md#62-块布局规则) |
| 控制字符替换 | 正文、代码块、表格、图片目标与 HTML 中的 ESC、BEL、`U+007F`、`U+009B`、`U+202E`、`U+2066`、孤立 CR、`U+2028`；`&#27;` 与 `&#x9b;` 实体；控制字符后接组合附加符 | 输出的任何片段都不含[替换表](render.md#61-宽度字素簇与断行)所列字符；替换前后标量数相同，源码区间仍指向原字符；产生 `layout.control_character`；ZWJ 序列不受影响 | [render.md](render.md#61-宽度字素簇与断行) |
| 媒体降级 | 公式/Mermaid/图片，`displayable = false`，缺 fallback | 生成普通文本降级行，保留 `SourceSpan`/`block_id`，产生 `layout.media_fallback` | [render.md](render.md#63-媒体降级样式与源码索引) |
| 片段与源码的对应 | 逐字文本、实体、反斜杠转义、展开为 1 列和多列的 Tab、行内代码中的换行、控制字符、基字符后接实体形式的组合符、列表标记；CRLF 与 BOM 源码；全部宽度 | 每个片段只属于一类；逐字片段与源码切片逐标量相同；判定条件成立时按列偏移切出的源码与片段文本相同，或片段只有一个标量；切分前后断行与宽度一致 | [render.md](render.md#63-媒体降级样式与源码索引) |
| 链接文本物化 | 带转义、实体、空格与锚点的目标；越界与非字符边界的区间 | 文本与解码结果一致；非法区间返回 `SourceError`；同一模型内的区间总能物化 | [render.md](render.md#3-源码位置与文本模型) |
| 视口与投影 | 空行、越界 start_line、height 0、width 0、宽度不匹配、诊断视口过滤、锚点映射 | 切片与 `RenderView` 正确；width 0 返回 `InvalidViewport`，正宽度失配返回 `WidthMismatch`，layout width 0 返回 `ZeroWidth`；不修改布局 | [render.md](render.md#7-view-视口投影) |
| 缓存键与并发 | 内容/parser/options/width 变化、跨路径与修订复用、`Send + Sync` 断言 | 键组成与失效矩阵正确；同内容跨路径可复用；编译期断言通过 | [render.md](render.md#8-缓存键并发与错误) |
| 确定性 | 相同输入重复执行；属性测试随机 Unicode 文档 | 输出逐项一致；断行/宽度不变量成立 | [render.md](render.md#8-缓存键并发与错误) |

`ParseLimits` 的公共字段保持 `max_source_bytes`、`max_nodes` 与 `max_depth`；深度警告阈值 64 与单行长度上限 64 KiB 由 render 内部常量控制，上表分别验证其诊断与 fatal 边界。

### 4.4 media 占位

media 测试验证 MVP1 占位指标、文本降级与 View 空媒体约定；不测试资源生成、媒体缓存、外部渲染器、终端图片协议或媒体事件。

| 测试目标 | 场景与输入 | 期望 | 对应设计 |
| --- | --- | --- | --- |
| `MediaMetrics` 占位指标 | 测试构造含多类 `MediaNode` 的 `DocModel` 与对应指标输入 | 测试夹具中的 `MediaMetrics.cell = None`；每个 `MediaMetric` 的 `intrinsic = None`、`displayable = false`、`fallback = None`；server View 装配的实际构造逻辑不在 foundation 测试范围 | [media.md](media.md#3-媒体节点mediametrics-与降级规则) |
| 媒体文本降级 | 公式、Mermaid、图片（块级/行内） | 公式/Mermaid 输出源码；图片输出 alt 与目标；保留 `SourceSpan`、`block_id` 和 `layout.media_fallback` 诊断 | [media.md](media.md#3-媒体节点mediametrics-与降级规则) |
| View 空媒体形状 | protocol `View` 类型的构造与序列化往返 | `View.media = []`；`ViewLine.media_id = None`；`LineKind` 可表示但不生成 `Media` 行；仅验证 foundation 类型形状，不测试 server 投影流程 | [media.md](media.md#4-view-与协议投影约定) |
| 无副作用边界 | 含图片路径与公式的文档布局 | 不读取图片文件、不访问网络、不产生 `ResourceId`、媒体状态或 `media.*` 事件 | [media.md](media.md#2-mvp1-媒体链路与模块边界) |

### 4.5 跨模块契约

以下用例验证 foundation 输出中被 server 与 clients 直接依赖的部分。foundation 只断言自身输出，server 与 clients 使用同样的输入验证各自一侧。

| 编号 | 目标 | 前置条件与输入 | 步骤 | 预期 | 失败判定 | 负责 |
| --- | --- | --- | --- | --- | --- | --- |
| K-01 | 检索片段可逐标量换算 | `SearchSnippet` 样例：单行 CJK、含实体与转义、跨 LF、含组合字符与 emoji，以及空 `highlights` | 从 `source_span.start` 起推进标量与行，换算每个高亮区间，再经 codec 往返 | 每个区间切出的文字与源码相同，往返后仍相同 | 任一区间切出的文字与源码不同，或区间超出 `source_span` | foundation 提供样例；server 验证生成，clients 验证换算 |
| K-02 | YAML 与 TOML 元数据 | 同一组标题、标签、生命周期与 `owner = "张三"`，分别写成 YAML 与 TOML；另含 TOML 表、数组和多行字符串 | 解析并构建模型 | 两种格式得到相同的标题、标签与生命周期，`frontmatter_span` 覆盖整块且原文可由 `raw_text` 取得 | 只有一种格式得到元数据，或区间不含定界符内的全部内容 | foundation；server 验证检索定位 |
| K-03 | 链接目标与标签冲突的输入 | 含转义、实体、空格、锚点的链接；同时带两个内置标签的 frontmatter | 用 `source_map` 物化目标；对原始标签调用 `TagSet::classify` | 目标文本完整，`ignored_builtin` 列出被忽略的标签 | 需要重新读取文件才能取得文本，或冲突标签丢失 | foundation；server 验证分类与诊断 |
| K-04 | 片段切分规则 | 第 4.3 节“片段与源码的对应”的语料，宽度 40、60、80、100、120 | 对每个片段执行判定并与源码切片比较 | 判定成立的片段逐字相同或只有一个标量，其余整体对应 | 判定成立而文字不同 | foundation；clients 验证高亮 |
| K-05 | 宽度一致 | ZWJ 家庭、肤色、旗帜、组合重音、全角标点、ambiguous-width 字符、Tab | 计算每个字素簇、片段与行的宽度 | 与[宽度表](render.md#61-宽度字素簇与断行)一致，行宽等于片段宽度之和 | 任一层的和不相等，或 ZWJ 序列按首个标量计算 | foundation；clients 用同一语料验证栅格化 |
| K-06 | 控制字符的显示边界 | ESC 序列、BEL、`U+007F`、C1 的 `U+009B`、`U+202E`、`U+2066`、孤立 CR、LF、`U+2028`、Tab 与 ZWJ emoji，分别放入正文、片段、标题、文件名、链接目标和错误消息 | 对正文执行布局；对协议字段执行编解码往返；按[替换表](render.md#61-宽度字素簇与断行)处理其余文本 | 布局片段不含表中字符；协议字段往返后仍为原文；两条路径对同一字符得到相同的替换结果和宽度 | 终端控制字符进入布局片段，协议字段被改写，或替换后高亮区间错位 | foundation 验证布局与协议；server 验证字段保留原文，clients 验证显示 |

同内容不同路径的模型复用由第 4.3 节“缓存键与并发”覆盖；相对链接是否按各自目录解析属于 server 的契约测试。

### 4.6 K-01～K-06 共享语料与预期

以下样例供 server 与 clients 直接引用，坐标均为 1-based、左闭右开，列以 Unicode 标量计。foundation 参考测试同时固定这些输入，其他方向可在各自测试夹具中复用相同输入与预期。

- **K-01 检索片段**
  - 单行 CJK：`source_span = [3:1, 3:10)`，`text = "owner: 张三"`，`highlights = [[3:8, 3:10)]`，对应切片为 `"张三"`。
  - 实体与反斜杠转义：`source_span = [1:1, 1:10)`，`text = r"a&amp;\*b"`，`highlights = [[1:2, 1:7), [1:7, 1:9)]`，对应切片为 `"&amp;"`、`r"\*"`；`text` 保留原始实体与反斜杠，不提前解码。
  - 跨 LF：`source_span = [1:1, 2:4)`，`text = "第一行\n第二行"`（源为 CRLF 时 `text` 规范化为 LF），`highlights = [[2:1, 2:4)]`，对应切片为 `"第二行"`。
  - 组合字符与 emoji：`text = "e\u{0301}👨‍👩‍👧‍👦"`，`source_span = [1:1, 1:10)`，`highlights = [[1:1, 1:3), [1:3, 1:10)]`，依次对应 `"e\u{0301}"` 与完整家庭 ZWJ 序列。
  - 空 `highlights`：`text = "abc"`、`source_span = [1:1, 1:4)`，`highlights = []`，JSON 编解码往返后不变。
- **K-02 元数据等价**
  - YAML：

    ```text
    ---
    title: 文档
    tags: [overview, design, custom_tag]
    lifecycle: draft
    owner: 张三
    reviewed_at: 2026-01-02T03:04:05.000Z
    ---
    ```

  - TOML：

    ```text
    +++
    title = "文档"
    tags = ["overview", "design", "custom_tag"]
    lifecycle = "draft"
    owner = "张三"
    reviewed_at = "2026-01-02T03:04:05.000Z"

    [extra]
    items = ["a", "b"]
    note = """line1
    line2"""
    +++
    ```

  - 预期：两种格式得到相同 `title = "文档"`、内置标签 `overview`、自定义标签 `custom-tag`、`lifecycle = draft`、`owner = "张三"` 与 `reviewed_at`；各自 `frontmatter_span` 覆盖整个定界块，`raw_text` 可恢复含定界符的原文；TOML 额外保留 `extra` 表。
- **K-03 链接与标签冲突**
  - 输入：frontmatter 含 `tags: [overview, design]`，正文链接为 `[目标](<a b&amp;c#片段>)`。
  - 预期：`link.target` 原始区间为 `a b&amp;c#片段`，物化目标为 `a b&c#片段`，锚点原文为 `片段`；`TagSet::classify` 保留内置标签 `overview`，并在 `ignored_builtin` 中列出 `design`；不重新读取文件。
- **K-04 片段切分**
  - 输入语料：`a&amp;b\t中文`、`x\.y&#x4e2d;z`、行内代码 `` `a\nb` ``、`x\u{001B}\u{0301}y`、`e&#x301;`、列表标记 `- item`、CRLF/BOM 文档；布局宽度为 `40`、`60`、`80`、`100`、`120`。
  - 预期：`a&amp;b\t中文` 生成片段文本 `a`、`&`、`b`、Tab 展开空格、`中文`，源码区间分别覆盖 `a`、`&amp;`、`b`、`\t`、`中文`；`x\.y&#x4e2d;z` 的转换单元分别覆盖 `\.` 与 `&#x4e2d;`；生成片段（列表标记、缩进、表格分隔符）`source_span = None`。
  - 判定：`source_span` 位于同一源码行且列数等于 `text` 标量数时，逐字片段与源码切片逐标量相同；单标量转换单元允许与源码不同（如 ESC → `U+FFFD`）；其他片段只能整体对应；切分不改变断行与行宽。
- **K-05 宽度一致**
  - 字素簇宽度：`👨‍👩‍👧‍👦 = 2`、`👍🏽 = 2`、`🇨🇳 = 2`、`e\u{0301} = 1`、`， = 2`、`· = 1`；Tab 固定 stop 为 4：`x\tA` 展开为 `x   A`，`ab\tA` 为 `ab  A`，`abc\tA` 为 `abc A`。
  - 预期：字素簇宽度之和等于片段 `display_width`，片段宽度之和等于行 `display_width`，行宽不超过 `DocLayout.width`；ZWJ 家庭序列不得按首个标量计宽。
- **K-06 控制字符边界**
  - 字符集合：ESC `U+001B`、BEL `U+0007`、DEL `U+007F`、C1 `U+009B`、双向控制符 `U+202E` 与 `U+2066`、孤立 CR `U+000D`、LF `U+000A`、`U+2028`/`U+2029`、Tab `U+0009` 与 ZWJ family emoji；分别放入正文、代码块、表格、标题、链接目标和协议文本字段。
  - 布局预期：C0（不含 CR/LF/Tab）、DEL、C1、双向嵌入/覆盖/隔离控制符与未解析孤立 CR 每个标量替换为一个 `U+FFFD`（宽度 1）并产生 `layout.control_character`；`U+2028`/`U+2029` 替换为空格；Tab 展开为固定 stop 空格；ZWJ 序列保持不变；布局输出片段不含上述控制字符。
  - 协议预期：协议字段（标题、路径、链接目标、错误消息等）JSON 编解码往返后保留原始控制字符，不被替换或丢弃；clients 对协议字段显示时应用与 layout 一致的替换表与宽度，高亮区间不发生错位。

foundation 参考断言位置：K-01 在 `crates/mdctrl-protocol/src/domain/search.rs`；K-02、K-03 在 `crates/mdctrl-render/tests/doc_model.rs`；K-04～K-06 在 `crates/mdctrl-render/tests/layout.rs`；K-06 的协议字段另见 `crates/mdctrl-protocol/src/base/path.rs`、`crates/mdctrl-protocol/src/base/error.rs`、`crates/mdctrl-protocol/src/domain/document.rs` 与 `crates/mdctrl-protocol/src/domain/view.rs`；媒体占位与 View 空媒体形状在 `crates/mdctrl-server/src/media/mod.rs` 与 `crates/mdctrl-protocol/src/domain/view.rs`。

## 5 验收对应

本节只把 foundation 内部测试与 Issue #14 中 foundation 交付相关验收项对应；server/clients 内部测试由各自方向验收。

| foundation 验收项 | 对应测试 |
| --- | --- |
| protocol MVP1 原语、消息、载荷、错误、事件与握手/协商载荷形状正确；协商决策属于运行时/传输测试，不在 foundation 内部范围 | 4.1 protocol 矩阵 |
| core Workspace、Document、History、Bus、Error 子集正确 | 4.2 core 矩阵 |
| render 解析、DocModel、布局、RenderView、源码映射正确 | 4.3 render 矩阵 |
| GFM、表格、代码、引用、callout、frontmatter、媒体占位 | 3 夹具、4.3、4.4 |
| CJK、宽字符、全角标点、窄终端、样式 token | 3 夹具、4.3 |
| media MVP1 职责与实现边界 | 4.4 media 占位矩阵 |
| 关键模块类型、函数、流程与异常处理可验证 | 4.1–4.4 |
| 与 server、clients 的契约一致 | 4.5 跨模块契约 |
| 测试方案与验收标准完整 | 本文第 2–6 节 |

## 6 执行方式、证据与职责

| 项目 | 约定 |
| --- | --- |
| 测试执行人 | Field-888；阶段末由其他方向按 MVP1 验收表交叉核对 foundation 交付 |
| 执行命令 | 使用第 3 节的 foundation 检查清单（针对 `mdctrl-protocol`、`mdctrl-core`、`mdctrl-render` 以及 `mdctrl-server` 的 `media` 占位测试目标；项目级 CI 命令按仓库统一约定执行） |
| CI 要求 | 上述 foundation 检查通过后合入 foundation 变更；快照变更人工审阅；禁止自动接受新快照；其他方向的测试通过条件由各自测试设计与项目 CI 约定定义 |
| 结果记录 | 本地和 CI 保留命令、环境、提交号、快照 diff 与失败最小复现；阶段最终结果、夹具版本和证据由阶段 manager 汇总到阶段目录的 `docs/MVP1/testing.md` |
| 失败处理 | 阻断性失败修复后再合入；测试失败保留最小复现与 stderr，不打印密钥、个人路径或完整文档内容 |
| 隔离要求 | 测试不访问网络、真实用户主目录或工作区外路径；临时目录在测试结束后清理 |
| 文档维护 | 测试行为变化同步更新本文与对应模块设计；本文不重复字段全集、算法实现或 server/clients 的测试计划 |

测试代码与对应实现进入同一 PR，并随实现完成同步更新测试方案；本文只维护 foundation 内部测试方案与验收对应，阶段执行证据在阶段目录的 `testing.md` 中记录。
