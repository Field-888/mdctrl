# 视图装配与源码定位

> 文档状态：评审中 · 最后复核：2026-12-23

> 说明 DocModel 如何变成 protocol `View`，以及检索命中、链接、锚点和反链如何定位到布局行。

**负责人**：ylgd0915

**相关文档**：[server 阶段设计](README.md) · [文档与模型](document-model.md) · [检索与链接图](search-links.md) · [长期 View 设计](../../../crates/mdctrl-server/README.md#view-装配与缓存) · [protocol 视图](../../../crates/mdctrl-protocol/domain/view.md) · [render 实现](../../../crates/mdctrl-render/implementation.md)

**目录**

- [1 源码文件](#1-源码文件)
- [2 调用流程](#2-调用流程)
- [3 坐标](#3-坐标)
- [4 视口与定位](#4-视口与定位)
- [5 链接与锚点](#5-链接与锚点)
- [6 媒体与诊断](#6-媒体与诊断)
- [7 投影与限制](#7-投影与限制)
- [8 降级与错误](#8-降级与错误)
- [9 实现顺序与验证](#9-实现顺序与验证)

## 1 源码文件

```text
src/view/
  mod.rs          ViewAssembler、ViewInputs
  viewport.rs     视口校验、源码定位
  links.rs        可见链接的解析与投影
  diagnostics.rs  server 生成的文档级诊断
  project.rs      RenderView 到 protocol View
```

解析、断行、宽度计算和切片都由 `mdctrl-render` 完成。view 模块只选择视口、解析链接、补充标签冲突诊断、转换类型，不改变文本和宽度。

## 2 调用流程

```mermaid
flowchart LR
  M["DocModel"] -->|"width"| L["DocLayout"]
  L -->|"SourceIndex"| P["选择 start_line"]
  P --> R["render_view"]
  R --> K["解析可见链接"]
  K --> T["起始页附加标签冲突诊断"]
  T --> V["protocol View"]
```

```rust
pub(crate) struct ViewInputs {
    pub document: Arc<PublishedDocument>,
    /// Version of the document that `model` belongs to.
    pub version: DocumentVersion,
    pub model: Arc<DocModel>,
    pub viewport: Viewport,
    pub locate: Option<Locate>,
    pub links: LinkContext,
}

pub(crate) enum Locate {
    Position(SourcePosition),
    Span(SourceSpan),
}

pub(crate) struct LinkContext {
    pub snapshot: WorkspaceSnapshot,
    /// Looks up files that the snapshot does not contain.
    pub workspace: Arc<WorkspaceHandle>,
}

impl ViewAssembler {
    pub(crate) fn assemble(
        &self,
        inputs: ViewInputs,
        context: &QueryContext,
    ) -> Result<View, ErrorReport>;
}
```

SV-13 在 `LinkContext` 中加入可选的索引句柄，用 `try_read` 读取，切换索引时不阻塞 View。

`assemble` 在查询线程上执行，输入全部不可变。长期签名中的 `&IndexReader` 变为可选，`&HealthFindings` 在 MVP1 中不存在。MVP2 接入健康检查时，在 `ViewInputs` 增加一个诊断列表即可。

命中[模型或布局缓存](document-model.md#61-缓存)时，`ViewInput.document` 和 `ViewInput.version` 仍取自本次请求的已发布观察。相对链接从本次文档所在目录解析，避免同内容的两篇文档共用错误的路径或修订号。

| 变化 | 重新计算的部分 |
| --- | --- |
| 内容 | 模型、布局、切片 |
| 宽度 | 布局、切片 |
| 滚动、翻页、高度 | 只切片 |
| 主题 | 无。View 只含语义 token，`theme_mode` 在没有媒体渲染时不影响结果 |
| 索引更新 | 链接锚点的判断，client 收到 `index.updated` 后可以重新请求 |

`theme_mode` 仍按协议接受和校验，相同输入返回相同的 View。

## 3 坐标

四种单位不能混用，代码中用不同类型区分：

| 单位 | 起点 | 类型 | 用途 |
| --- | --- | --- | --- |
| 源码字节偏移 | 0 | render `ByteSpan` | parser、DocModel、索引的文本段内部 |
| 源码行列 | 1 | protocol `SourcePosition` | 协议中的全部位置。列按 Unicode 标量计数，区间不含结束位置 |
| 终端 Cell | 0 | `display_width` | 布局与栅格化。一个汉字通常占 2 个 Cell |
| 布局行 | 0 | `start_line` | 视口。与源码行没有固定关系 |

例如源码行 `- 模糊文件名查找、全文索引、中文检索；` 中，“中文检索”的列区间是 `[16, 20)`，占 4 个标量、12 个 UTF-8 字节、8 个 Cell。

换算只通过 `SourceMap` 和 `SourceIndex` 进行，server 不自行数列。BOM 不占列，Tab 在源码中占 1 列，组合字符和 emoji 序列中的每个标量各占 1 列。高亮可能落在一个字素簇中间，此时由 client 按完整字素簇显示，协议坐标不变。

## 4 视口与定位

### 4.1 校验

| 条件 | 结果 |
| --- | --- |
| `width` 为 0 或大于 1000 | `protocol.invalid_message` |
| `height` 为 0 | 返回空行列表，仍给出 `total_lines` |
| `height` 大于 500 | `protocol.limit_exceeded` |
| 同时提供 `source_position` 与 `source_span` | `protocol.invalid_message` |

### 4.2 选择起始行

没有定位参数时使用请求的 `start_line`。它超出文档末尾时改为 `max(0, total_lines − height)`，避免文档变短后显示空屏。

有定位参数时先求目标布局行：

```rust
fn target_line(layout: &DocLayout, source: &SourceMap, locate: Locate) -> Option<u32>;
```

1. 先按片段的 `source_span` 查找包含该位置的行。区间的起点落在不显示的标记上时，例如链接的 `[`，取第一条与区间相交的行。仍没有时用 `line_for_source`，区间再用 `lines_for_source` 取第一行。布局行的区间是全部片段的并集，表格单元格折行后，首行的区间也包含后面各行的文字；`lines_for_source` 只精确到源码行。因此片段优先，窄终端下才不会偏离目标。公式与 Mermaid 的每一行都带整块的区间，此时按目标在块内的源码行位置推算布局行，块内有折行时结果是近似值。render 给各行标出自己的区间后，推算自然失效，可以删除。
2. 仍没有结果时，说明位置在 frontmatter、链接引用定义或空行中，取源码位置在它之后且最靠近它的布局行。脚注显示在文末，不能按布局顺序取第一条。
3. 之后也没有布局行，取最后一条布局行。
4. 文档没有任何布局行时返回 `None`，View 为 `start_line = 0`、`total_lines = 0` 和空行列表。
5. 位置超出当前源码的行列范围时忽略定位，使用请求的 `start_line`。

目标行已经在请求的视口内时保持 `start_line` 不变，避免相邻命中之间跳动。以下两种情况例外，照常移动视口：

- 区间折行，最后一行落在视口下方，而移动后能看全。client 要看到完整的命中才显示高亮。区间太长、移动后仍看不全时不移动。
- 目标行是按比例推算的，且落在视口底部三分之一。折行会使推算偏小，文字可能还在更下面。

移动时把目标行放在视口约三分之一处：`start_line = min(target − height / 3, total_lines − height)`，下限为 0。按第 3 步取到最后一行时，视口停在文档末尾。响应中的 `viewport.start_line` 是实际值。

### 4.3 各类跳转

| 来源 | client 传入 | 定位依据 |
| --- | --- | --- |
| 检索命中 | 第一个 `highlights` 区间 | 索引中的源码映射。没有高亮时不传，从头打开 |
| 文件名查找 | 不传 | 从头打开 |
| 大纲 | 节点的 `source_span` | `document.outline` |
| 反链 | `Backlink.source_span` | 来源文档中的引用位置 |
| 正文链接带锚点 | 目标文档大纲中同名锚点的 `source_span` | client 先请求目标的 `document.outline` |
| 导航后退 | 上次的 `viewport` | client 保存 |

定位的可靠程度取决于坐标与 View 是否来自同一版本：

| 坐标来源 | 是否带文档版本 | 可靠程度 | client 的核对方法 |
| --- | --- | --- | --- |
| 大纲、正文链接的锚点 | `DocumentOutline.version` | 精确。请求 View 时带上该版本，不一致返回 `document.version_mismatch`，重新取大纲后再试 | 不需要 |
| 检索命中 | 没有，只有 `IndexVersion` | 尽力。索引落后于文件时可能相差几行 | 以 `SearchSnippet` 的原文为依据，与 View 中对应片段的文字比较，得出一致、不一致或无法判断，后两种都不显示高亮。规则见[跳转后的核对](../clients/tui-interaction.md#62-跳转后的核对) |
| 反链 | 同上 | 尽力 | 检查该区间内是否有链接，且 `resolved_path` 为当前目标文档 |

`SearchHit` 和 `Backlink` 不携带文档指纹，本阶段不扩展协议。尽力定位时 server 仍按当前内容解释坐标，视口可能不含命中文本。核对不能确认一致时，client 不显示高亮并给出提示，在收到 `index.updated` 后重新查询。逐字片段可以直接比较；实体、转义等片段先把同一区间的原文解码再比较，不能解码时视为无法判断，只有同一文档版本下所有命中区间都被比对成功的片段完整覆盖，才能视为一致。仅有前缀相同、剩余文字已删除或尚未进入视口时均不高亮。核对只能证明该处显示的是要找的文字，不能证明文档没有改动。命中位于 frontmatter 时没有对应的布局行，处理见[frontmatter 字段定位](search-links.md#23-frontmatter-字段定位)。

View 中的 `Span` 按 render 的切分规则与源码对应：区间在同一源码行且列数等于文本标量数时逐字对应，否则只能整体对应。这条规则由切分方式保证，投影时片段逐个复制，不合并、不拆分，client 才能据此在片段内部显示高亮。

## 5 链接与锚点

只解析当前视口中出现的链接。先用本次请求的 `DocModel.source_map` 物化 `DocLink`，目标的文本处理和路径规则再与索引共用 `resolve_target`，见[链接解析](search-links.md#51-目标解析)，保证 `ViewLink` 与 `DocumentLink` 分类一致。

| 判断 | 依据 |
| --- | --- |
| 目标文档是否存在 | 清单快照，不依赖索引 |
| 非 Markdown 目标是否存在 | 按[路径边界规则](workspace.md#71-边界校验)探测元数据并复核文件身份，同一 View 内去重。边界无法确认时按无效目标处理 |
| 本文档锚点是否存在 | 当前 DocModel 的大纲 |
| 其他文档的锚点是否存在 | 目标模型在缓存中时使用其大纲，否则使用索引中同一指纹的锚点 |

没有证据判断跨文档锚点时，链接保持 `Document` 并保留锚点，不标为断链。client 跳转时会请求目标大纲，找不到锚点再提示并从头打开。索引可用后，同一链接会得到确定的分类。

扫描尚未完成时，清单中没有的目标再到磁盘确认一次，规则与扫描相同，避免把还没扫到的文档显示成断链。一个 View 的全部目标共用一次遍历。

`.md` 与 `.markdown` 文件不在清单中时，例如被忽略规则排除，按断链处理。它们不能作为文档打开，显示为资源会误导读者。

render 不给图片的降级文本附加图片自身的链接，因此 View 中只有 `[文字](图片)` 形式的链接会指向图片。外层带链接的图片使用外层链接。

## 6 媒体与诊断

### 6.1 媒体

MVP1 不渲染公式、Mermaid 和图片。layout 的输入对每个 `MediaNode` 都给出 `displayable = false`，不填 `fallback`，由 render 按类型生成降级文本：

| 类型 | 显示 |
| --- | --- |
| 公式、Mermaid | 原始源码 |
| 图片 | 替代文本与目标 |

降级文本按普通文本布局，保留源码位置，因此可以检索和定位。`View.media` 为空数组，不分配 `ResourceId`，不发布 `media.*` 事件，也不访问图片文件和网络。

### 6.2 诊断

`render_view` 已经合并解析与布局诊断，并按视口筛选，view 模块对它们只做字段转换。链接解析不额外产生诊断，断链由 `ViewLink.kind = unresolved` 表达。没有健康检查时不生成替代内容。

唯一由 server 生成的诊断是 `document.tag_conflict`。一篇文档带有多个内置标签时，core 只采用第一个，并在 `TagClassification.ignored_builtin` 中返回其余的；render 不把它写入 `DocMetadata`，需要 server 告诉用户：

1. `view/diagnostics.rs` 从 `DocModel.metadata.frontmatter` 取出原始标签，取值规则与 render 构建元数据时相同，再次调用 `TagSet::classify`。
2. `ignored_builtin` 非空时生成一条 `severity = warning`、`code = document.tag_conflict` 的诊断，`message` 列出采用的和忽略的标签。
3. `source_span` 由 `frontmatter_span` 经 `SourceMap` 换算，缺失或换算失败时省略。
4. frontmatter 没有布局行，所以它按文档级诊断处理，只在视口包含文档第一条布局行时返回。文档没有布局行时，空 View 也返回它。

计算只在返回起始页时进行，不影响 `DocMetadata.tags`、清单和索引。

## 7 投影与限制

| render | protocol | 说明 |
| --- | --- | --- |
| `BlockId(n)` | `"b{n}"` | 与大纲使用同一格式 |
| `RenderLineKind` | `LineKind` | 逐项对应 |
| `RenderStyle` | `style_token` 与修饰字段 | 值为 `false` 的修饰省略 |
| `LinkId` | `ViewLink` | 按第 5 节解析，编号越界时不带链接并记日志 |
| `AnchorId`、`SourceSpan`、`display_width` | 同名字段 | 原样复制 |

匹配 render 枚举时不使用通配分支，新增变体会在编译期暴露。

序列化后的 View 超过 4 MiB 时返回 `protocol.limit_exceeded`，client 减小高度后重试。超长代码行由 render 折行，因此单行大小受宽度限制。布局在查询线程上计算，请求超时后结果仍放入缓存。

## 8 降级与错误

| 情形 | 行为 |
| --- | --- |
| 没有索引、索引损坏或正在重建 | 正常返回 View，仅跨文档锚点不核验 |
| 空文件、只有 frontmatter 或只有引用定义 | 空 View，不是错误。文档级诊断照常返回，元数据由 `document.metadata` 提供 |
| `LayoutError`、`ViewError` | 输入已经校验过，视为缺陷，返回 `internal` 并记录日志 |
| 解析致命失败 | 见[解析失败](document-model.md#53-解析失败) |
| 请求取消或超时 | 在布局前后和链接解析之间检查 |

## 9 实现顺序与验证

1. `project.rs`，用手工构造的 `RenderView` 测试每个字段。
2. `viewport.rs`，覆盖 frontmatter、空文档、末尾和越界位置。
3. `links.rs` 的清单判断，先不接索引。
4. 接入索引锚点。
5. 在 120、80、60、40 列下，对同一组命中检查视口是否包含目标文本。

用例见[测试设计](testing.md#3-用例)中的 `V` 组。
