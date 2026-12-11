# 媒体、视口与终端显示

> 文档状态：已确认 · 最后复核：2026-12-10

## 从布局到可读取的资源

模块负责人为 field。媒体生成属于 server，render 负责识别节点、计算预留区域与视口切片，client 负责终端 Cell、配色和图片协议编码。MVP1 显示源码或占位，MVP2 逐类加入生成能力。[布局的媒体处理](../mdctrl-render/layout.md#56-媒体) · [协议 View 投影](../mdctrl-protocol/domain/view.md#2-view-结构)

```mermaid
sequenceDiagram
  participant C as Client
  participant S as server View 装配
  participant R as render
  participant M as media
  C->>S: document.view(path, viewport)
  S->>R: 当前 DocModel、宽度、媒体尺寸信息
  R-->>S: DocLayout 与 SourceIndex
  S->>R: 用实际 viewport 切片
  R-->>S: RenderView
  S->>M: 视口内 MediaId、来源与终端参数
  M-->>S: Ready 或 Pending 或回退
  S-->>C: protocol View，含 reserved 与 ResourceId
  M-->>C: 后台任务完成后 media.ready 或 media.failed
  C->>M: 就绪且仍匹配时 media.read
```

1. server 传入解析时固定的源码与模型，可从受控图片读取获得固有比例，作为 MediaMetrics。layout 为公式、Mermaid 按类型预留固定高度，为图片按宽度和比例预留；缺尺寸时使用固定占位。预留行列和 SourceIndex 随 DocLayout 缓存。
2. render 只从该宽度布局切出 RenderView。server 将其中的 MediaId 与本次引用、参数相连，映射为不透明 ResourceId，并填充 state、reserved、可用 actual 和 fallback；链接与诊断在同一处投影。View 不内联大位图。
3. 从会话读取 TerminalProfile 与 `media.image`：没有图片能力时直接输出可换行的文本近似、源码或 alt；HalfBlock 生成低分辨率位图；Kitty、Sixel、ITerm2 由 client 编码显示。server 侧完成 SVG 等位图化，依据 Cell 像素尺寸决定目标像素数，缺省时用默认尺寸。就绪的 actual 按 reserved 缩放；媒体任务完成不会挪动下一段的布局行。

## 生成、缓存与读取

| 来源 | 生成及限制 | 失败时的可读内容 |
| --- | --- | --- |
| 公式 | 行内简单公式由 render 提供文本近似；需要位图时用 MathJax，Typst 为备选。先用可回收的单任务进程，有界并发。常驻进程只有在启动耗时、取消与长期内存实测后才可替换。 | 文本近似，其次公式源码 |
| Mermaid | 输入写受控临时文件，参数数组调用渲染器，默认并发 1。隔离临时目录，限制输出、时间和外部资源；无法满足约束时跳过生成。 | Mermaid 源码 |
| 本地图片 | 相对文档目录解析，经 workspace 受控资源入口读取，拒绝越界、内部目录及其别名。校验类型、字节数和解码像素数；SVG 禁止外部引用。 | alt、路径与缺失或超限说明 |
| 远程图片 | 默认不下载，显示 alt 与链接。只有共享配置 `media.remote_images` 显式开启且受限加载器可用时才加载；同样执行字节、时间和像素限制。 | alt 与链接 |

media 在内存维护产物键到任务、状态和关注引用的映射。键含类型、源码（本地图片取实际文件指纹）、解码器或渲染器版本、渲染选项、明暗与前景、目标像素尺寸和终端生成参数。路径用于依赖跟踪，相同输入的多路径、多文档可以共用产物。mtime 仅用于筛查，收到变动或重新打开以内容为准。[资源身份](../mdctrl-protocol/domain/media.md#32-resourceid)

- 命中可读缓存直接投影 Ready，无重复就绪通知。未命中时把键登记 Pending，第二个相同请求只增加关注者。有界队列优先处理当前视口；无人关注的未启动任务可取消。
- worker 在受限环境中生成与校验位图，临时文件完整后改名入 `.mdctrl/cache/media/`。成功安装后才按引用文档发布 `media.ready`。失败分类：语法错误、超限等确定错误为 Failed，按键负缓存并发 `media.failed`；工具缺失、队列或缓存暂不可用为 `media.unavailable`，先回退，短期退避后重新探测。LRU 容量淘汰不改文档版本。
- `media.read` 按 ResourceId、offset 与 max_bytes 取 Ready 数据。server 将块限制在消息预算内（IPC 计入 base64 开销）；client 核对 id、offset、总大小，按实际返回字节数推进直到 eof。typed channel 承载原始字节。范围非法返回 `media.invalid_range`，Pending 为 `media.not_ready`；被淘汰为 `media.not_found`，重新请求 View；失败用描述符的 fallback。[分块读取](../mdctrl-protocol/domain/media.md#2-服务原语)

## 图片变了但 Markdown 没变

文档 D 的版本 V 引用 `img/chart.png`，当前 View 中为 R1。media 登记“解析后的图片路径 → 引用文档、各版模型的 MediaId、最近指纹与所需产物参数”，向 workspace 订阅该非 Markdown 路径。文档改写时移除消失的引用，最后一个引用离开后撤销路径关注。

图片被覆盖时重新受控读取。新指纹生成 R2，旧任务仍只能写 R1 的缓存槽。重新绑定活动引用并为其生成或取回 R2。对已展示 R1 的订阅者，引用改绑后的就绪或失败通知携带 **D、V、R2**；普通 View 命中已有 R2 时直接返回 Ready。client 的 V 仍匹配但当前 View 没有 R2，重新请求 View 获得新描述符；当前 View 已含 Pending R2 时只替换该区域。多个引用文档分别使用自己的版本。没有正文观察、修订递增或 `document.changed`。确认图片删除时展示缺失回退并通知引用方，恢复后按实际指纹复用或生成；关闭期间漏掉变化，下次打开重算指纹。[媒体失效顺序](../mdctrl-protocol/domain/media.md#53-失效顺序)

## 窄终端中文命中与旧媒体任务

1. 用户在含“甲，索引”的正文中搜索“索引”。若该串从源码行首开始，命中列是 [3,5)，行列从 1 起，逗号、索、引各占一个 Unicode 标量。全角逗号和汉字通常各占两个 Cell；源码列不能直接用于横移或设置滚动行。
2. 终端由 80 缩至 24 Cell，client 发起新 generation 的 `document.view`，带当前宽度、高度与命中的 `source_span`（或单个 `source_position`，两者同时给为 `protocol.invalid_message`）。内容未变时复用 DocModel 和 SourceMap；按 24 列取或建 DocLayout。折行、标点避头尾、窄表堆叠都可能改变行号，旧 80 列的 SourceIndex 不能用于这次定位。
3. server 用**新宽度**的 SourceIndex 找到命中范围覆盖的布局行，选能显示命中的实际 `start_line`（从 0 起），用 render 切片并投影 View。client 关联请求 ID、检查路径、代次、宽度及版本，接受 server 返回的实际起点，再按 display_width 铺 Cell。80 列旧响应后到由 client 丢弃。宽度小到连一个字素簇也容不下时，保留源码映射，显示占位及 `layout.physical_limit`。
4. 旧媒体任务恰好完成。server 可缓存其旧尺寸产物，投递前核对仍有效的引用。已在途事件若文档版本不符直接丢弃；版本相同且资源 ID 命中当前 View 才分块读取并替换，未知 ID 触发重读当前 View，避免旧图覆盖新占位。参数完全相同的产物仍可复用；只有目标尺寸或其他生成输入变化才需新产物。此后同宽滚动只切片，无需重新解析和折行。[布局的源码定位](../mdctrl-render/layout.md#7-源码位置与搜索定位)

实现期用同路径换图、删除恢复、多文档引用与离线换图测试依赖；用中文、全角标点、1 Cell 宽度测试上述跳转。分别测 MathJax/Typst/Mermaid 质量、进程超时回收、SVG 外部引用限制、缓存写满、半块与图片终端显示。进程或平台约束不成立时保留文本阅读路径。
