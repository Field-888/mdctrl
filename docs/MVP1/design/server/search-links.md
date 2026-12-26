# 检索与链接图

> 文档状态：评审中 · 最后复核：2026-12-24

> 说明索引文本如何抽取并映射回源码，中文检索、文件名查找和链接图的规则，以及中文检索的验证与回退方案。

**负责人**：ylgd0915

**相关文档**：[server 阶段设计](README.md) · [索引](index.md) · [视图](view.md) · [长期检索设计](../../../crates/mdctrl-server/index.md#两种搜索与命中定位) · [protocol 搜索](../../../crates/mdctrl-protocol/domain/search.md) · [core 链接值](../../../crates/mdctrl-core/document.md#6-链接值)

**目录**

- [1 范围](#1-范围)
- [2 文本抽取与源码映射](#2-文本抽取与源码映射)
- [3 全文检索](#3-全文检索)
- [4 文件名查找](#4-文件名查找)
- [5 链接图](#5-链接图)
- [6 中文检索验证方案](#6-中文检索验证方案)
- [7 实现顺序与验证](#7-实现顺序与验证)

## 1 范围

| 原语 | 数据 | 排序 |
| --- | --- | --- |
| `search.query` | `fts`、`text_segments` | 得分降序，路径升序 |
| `search.find` | `IndexSnapshot.paths` | 匹配得分降序，路径升序 |
| `document.links` | `links` | 源码顺序 |
| `document.backlinks` | `links` | 来源路径升序，再按源码顺序 |

每次请求只读一个索引快照，回复携带该快照的 `index_version`。没有可读库时四者都返回 `index.unavailable`。源码文件见[索引的文件清单](index.md#1-范围与源码)，链接目标解析位于 `workspace/link_target.rs`。

## 2 文本抽取与源码映射

### 2.1 字段

```rust
pub(crate) struct ExtractedDocument {
    pub title: Option<FieldText>,
    pub headings: FieldText,
    pub body: FieldText,
    pub meta: FieldText,
    pub anchors: Vec<AnchorRow>,
    pub links: Vec<LinkSource>,     // materialized, see section 5.1
    /// Raw source: BOM removed, CRLF folded to LF. Lines and columns are
    /// the same as in `SourceMap`.
    pub source: String,
}

pub(crate) struct FieldText {
    pub text: String,
    pub segments: Vec<TextSegment>,
}

pub(crate) struct TextSegment {
    pub text: Range<u32>,           // UTF-8 byte range in FieldText.text
    pub source: SourceSpan,
    /// One text scalar equals one source scalar, on a single source line.
    pub linear: bool,
}

pub(crate) fn extract(model: &DocModel) -> ExtractedDocument;
```

| 字段 | 内容 |
| --- | --- |
| `path` | 工作区相对路径，没有源码坐标 |
| `title` | `DocModel.metadata.title`，坐标取 frontmatter 的标题值或首个标题 |
| `headings` | 各级标题的纯文本 |
| `body` | 段落、列表、引用、表格单元格、脚注的纯文本，代码、公式和 Mermaid 的源码，图片的替代文本。不含链接地址 |
| `meta` | frontmatter 中除标题外各键的值，包括嵌套值和列表项 |

标注块的标题按原文收录，与 View 显示的文字相同，其中的行内标记不解析。HTML 块与行内 HTML 不收录。图片、公式、脚注引用和行内 HTML 的两侧以空格分开，这些空格没有映射。

文本通过 render 的 `plain_text`、`raw_text` 等函数取得，同时得到到源码的映射。`linear` 由抽取过程根据映射来源给出，不通过比较长度推断：段内每个标量都直接复制自源码、没有经过解码或替换时才为 `1`，可以逐个换算。经过转义、实体或空白折叠的部分单独成段，记为 `0`，只能整段映射。跨多行的原文按行拆成多个段。

引用、标注、列表项和脚注中的代码、公式等多行内容，每行开头的 `>` 与缩进属于外层的块，不收录。代码自身的 `>` 与缩进保留。

`source` 随抽取材料一起写入 `documents.source`，使片段始终与命中的坐标来自同一内容。磁盘文件和模型缓存在查询时可能已是更新的版本，不能用来截取片段。

### 2.2 分隔与清理

`simple` 分词器会跳过普通空格、换行等 ASCII 空白，短语因此可以跨过它们匹配。软换行处的中文词能够被找到，但相邻的两个段落也可能拼出不存在的词。抽取时做三点处理：

- 在块与块、单元格与单元格、标题与标题之间插入 `U+241E`。它会单独成词，使短语不能跨过边界。片段只在块内截取，所以不会显示它。
- 换行和制表符以外的 ASCII 控制字符替换为空格，字节长度不变。查询时用 `U+0001` 和 `U+0002` 作为高亮标记，不会与正文冲突。
- ASCII 以外的 Unicode 空白，如 `U+3000`、`U+00A0`、`U+2003`，替换为普通空格。`simple` 会把它们当作单独的词，不替换时短语无法跨过。查询按同一范围的空白切分检索词。

### 2.3 frontmatter 字段定位

render 支持 YAML（`---`）与 TOML（`+++`）两种 frontmatter，只给出整块的区间和解析后的值。为了让命中落到具体的值上，`frontmatter.rs` 先按定界符判断格式，再确定每个顶层键及其各个值在原文中的位置：

| 格式 | 值的位置 | 键的范围 |
| --- | --- | --- |
| YAML | 解析库不提供位置，逐行扫描键下的标量，包括列表、嵌套映射和 `[]`、`{}` 写法 | 从行首开始的 `key:` 到下一个顶层键或定界符之前 |
| TOML | 用 `toml` 带位置重新解析，直接取得每个值的位置 | 从该键第一次出现的行，到它最后一个值所在行的末尾，包括点号键、`[table]` 与 `[[table]]` |

随后按同一套规则决定映射：

1. 单行标量去掉引号后与解析值逐字相同，记为 `linear = 1`，坐标精确到值。
2. YAML 扫描到的全部标量必须与该键解析出的全部值一一对应，才采用这些位置。映射解析后按键名排序，所以只要求内容和数量一致，不要求顺序相同。
3. 任一项核对不上，例如使用了折叠标量、转义、YAML 锚点或 TOML 多行字符串，就把整个键的范围作为该键所有值的坐标，`linear = 0`。
4. 在 YAML 原文中找不到键，或者找到多处时，使用整个 frontmatter 的区间。
5. render 判定 frontmatter 无效时，例如 YAML 键重复，没有可检索的值。空值不收录。

数字、布尔值和日期按原文文本核对和检索，不使用解析后重新格式化的写法，例如 YAML 的 `0x1F`、`1_000` 与 `yes` 都保持原样。不确定时范围变大，但不会指向错误的位置。`owner: 张三` 位于第 3 行时，值的坐标为 `[3:8, 3:10)`；写成 `owner = "张三"` 时为 `[3:10, 3:12)`，不含引号。

frontmatter 不产生布局行。用旧索引中的位置打开文档时，正文可能缺少对应文字。client 只有在全部命中都位于首个源码片段之前或已确认全文无布局行，且当前版本的 frontmatter 非空时，才提示用户查看元数据。具体判定见[跳转后的核对](../clients/tui-interaction.md#62-跳转后的核对)。这条提示不能证明命中的键仍然存在。

## 3 全文检索

### 3.1 查询表达式

`libsimple` 以 `default-features = false` 使用，分词器参数为 `simple 0`，即不启用拼音和词典。它的分词规则是：连续 ASCII 字母成一个词并转为小写，连续数字成一个词，其余每个字符各成一个词。汉字逐字成词后，相邻短语匹配就等同于子串匹配。

查询不使用扩展提供的 `simple_query`。它把中文逐字用 `AND` 连接，“检索”会命中分别含有“检”和“索”的文档。server 自行生成表达式：

```rust
pub(crate) struct MatchExpression(String);

/// `None` when the query has no searchable text.
pub(crate) fn build_match(query: &str, tokenizer: Tokenizer) -> Option<MatchExpression>;
```

1. 按空白、控制字符和[分隔符](#22-分隔与清理) `U+241E` 切分，得到若干检索词。没有检索词时返回空页。使用 `trigram` 分词器时，任一检索词少于 3 个标量也返回空页。
2. 每个词中的 `"` 写成 `""`，再用双引号包裹，成为一个短语。
3. 词的最后一个字符是 ASCII 字母或数字时，在引号后加 `*`，允许前缀匹配。
4. 用 ` AND ` 连接。

| 输入 | 表达式 | 说明 |
| --- | --- | --- |
| `检索` | `"检索"` | 两字词 |
| `中文检索` | `"中文检索"` | 连续四字 |
| `索引 重建` | `"索引" AND "重建"` | 两个词都要出现 |
| `FTS5 分词` | `"FTS5"* AND "分词"` | 中英混合 |
| `DocModel缓存` | `"DocModel缓存"` | 原文写作 `DocModel 缓存` 时也能命中 |
| `a" OR b*` | `"a""" AND "OR"* AND "b*"` | 引号、运算符和星号都是普通文本 |

双引号内没有任何字符具有语法含义，表达式仍作为绑定参数传入，不拼接到 SQL。查询超过 256 个 Unicode 标量时返回 `protocol.limit_exceeded`。

### 3.2 排序与分页

```sql
SELECT d.doc_id, d.path, d.title,
       -bm25(fts, :w_path, :w_title, :w_title, :w_body, :w_body) AS score
FROM fts JOIN documents AS d ON d.doc_id = fts.rowid
WHERE fts MATCH :match
  AND substr(d.path, 1, length(:prefix)) = :prefix
ORDER BY score DESC, d.path ASC
LIMIT :limit + 1 OFFSET :offset;
```

- SQLite 的 `bm25` 越小越相关，取负后作为 `SearchHit.score`。
- 标题权重同时用于 `title` 和 `headings`，正文权重同时用于 `body` 和 `meta`，取值来自快照中的 `weights`。
- `path` 先经过路径校验，越界或指向 `.mdctrl` 时返回 `path.rejected`。它是字符串前缀，`docs/` 与 `docs` 的含义不同，`%` 和 `_` 没有特殊作用。
- 多取一条用来设置 `truncated`，不计算 `total`。
- 权重过大导致得分溢出时，得分按 0 返回，保证回复能够编码。
- `index_version` 变化后，client 应从第一页重新查询。

### 3.3 片段与高亮

```rust
/// `None` when the positions do not belong to this source.
pub(crate) fn build_snippet(
    source: &str,                   // documents.source of the same row
    field: &FieldText,
    hits: &[Range<u32>],            // byte ranges in the field text
    has_keys: bool,                 // the field is `meta`
) -> Option<SearchSnippet>;
```

`SearchSnippet.text` 是 `source_span` 对应源码的原样切片，这是 protocol 对该字段的约定。client 收不到源码文件，只有在文本与区间严格对应时，才能把 `highlights` 准确换算到片段中的位置。抽取后的纯文本去掉了标记并解码了实体，不满足这一点，所以只用来匹配，不用来显示。

1. 只对当前页的命中调用 FTS5 的 `highlight()`，用一条语句取回整页，避免每篇文档都重新展开前缀。按 `body`、`headings`、`title`、`meta` 的顺序取第一个有命中的字段。
2. 去掉标记得到命中在字段文本中的字节区间，再用 `text_segments` 映射到源码。
3. 从 `documents.source` 截取片段。范围从第一个命中的起始行到结束行，最多 120 个标量，命中之前最多保留 30 个。起点不早于该行第一个文本段，因此不含列表符号、标题井号等行首标记；`meta` 命中则从该行第一个非空白字符开始，通常就是键名；列表项等独占一行的值不含上一行的键名。末尾去掉空白。
4. `source_span` 为这段切片的区间，`text` 为切片本身，不解码、不去除行内标记，也不添加省略号。截断位置落在标量边界上，省略号和字素簇的处理由 client 完成。源码中的控制字符同样原样保留，在协议层替换会破坏 `text` 与区间的对应，由 client 在[显示时处理](../clients/tui-rendering.md#44-不可信文本的显示)。
5. `highlights` 列出片段内的全部命中，超出片段的部分按片段边界截去，保留起点。命中跨过强调标记等语法时，按源码连续部分拆成多个区间。落在 `linear = 0` 的段时，区间为整段。紧邻的两处命中合并为一个区间，前缀匹配时高亮整个单词。

例如源码 `见 **中文**检索 &amp; 排序` 中查询“中文检索”，片段 `text` 就是这一行原文，`highlights` 为“中文”与“检索”两个区间，中间的 `**` 不高亮。

| 命中情况 | 片段 | `highlights` |
| --- | --- | --- |
| 正文或标题 | 命中附近的文本 | 命中文字 |
| 只在 `meta` | 该键所在的原始行，例如 `owner: 张三` | 仅“张三” |
| 只在 `path` | 从标题与正文中最靠前的文本段到该行末尾 | 空数组 |
| 只在 `path`，且标题与正文都没有文字，例如空文档或只有 HTML 注释 | 空串，区间为 `1:1` 到 `1:1` | 空数组 |

client 打开命中时传入第一个 `highlights` 区间，没有高亮时不传位置，从头打开。

### 3.4 已知差异

| 情形 | 行为 |
| --- | --- |
| 使用 `trigram` 分词器时少于三字的检索词 | 返回空页。默认分词器没有此限制 |
| ASCII 词内子串，如用 `matter` 找 `frontmatter` | 不命中。只支持从词首开始的前缀 |
| 空白差异 | 同块内汉字间的普通空格不阻断短语。其他 Unicode 空白在抽取时已替换为普通空格，见[第 2.2 节](#22-分隔与清理) |
| 全角字母与数字、带重音字母的大小写 | 不归一，按原字符匹配 |
| 组合字符与预组合字符 | 视为不同文本 |
| 繁简、同义词、错别字 | 不处理 |

按 [P5](interfaces.md#6-服务端决策与协作分工)，`index.pinyin` 默认为 `false`。显式启用时，`search.query`、`search.find` 和 `workspace.status` 在每份回复的 `warnings` 中附带一次 `index.pinyin_unsupported`，警告码由 protocol 的 `domain::index::warnings` 导出。匹配、排序和索引版本保持不变。关闭后停止提示，无需重建。

## 4 文件名查找

```rust
pub(crate) struct PathTable {
    pub version: IndexVersion,
    pub entries: Vec<PathEntry>,    // sorted by path bytes
}

pub(super) fn find(
    table: &PathTable,
    request: &SearchFindRequest,
    context: &QueryContext,
) -> Result<SearchFindReply, ErrorReport>;
```

| 步骤 | 规则 |
| --- | --- |
| 解析 | 按 Unicode 空白切分，每个词都要匹配，次序不限。每个词用 `nucleo-matcher` 的 `Atom::new` 建立，`!`、`^`、`$`、`\` 按普通字符处理。超过 256 个标量时返回 `protocol.limit_exceeded` |
| 匹配 | 忽略大小写，字符按 Unicode 标量比较，不归一带重音的字母，使用面向路径的配置 |
| 得分 | 整条路径的得分。全部词都能在文件名内匹配时，改用文件名得分并加固定加分 64 |
| 过滤 | 先按 `path` 前缀筛选，再匹配 |
| 排序 | 得分降序，路径字节序升序。`total` 为匹配总数 |
| 空 `pattern` | 返回空页。完整列表由 `document.list` 提供 |

例如输入 `devplan` 时，`docs/devPlan.md` 的文件名完整匹配，排在仅由目录和文件名零散字符组成的匹配之前。加分值由[测试](testing.md#3-用例)中的固定排序用例校准。

匹配在查询线程上线性执行，每 1024 条路径检查一次取消和截止时间。取得路径表后即结束读事务，匹配期间不占用数据库连接。1 万条合成路径的热查询 p95 约 1.8 ms，2026-12-25 在 WSL2 的 Ubuntu 24.04 上以 release 配置测得，关闭了 LTO。结果没有正文坐标，client 从头打开文档。标题只随结果返回，不参与匹配，因为协议把 `pattern` 定义为文件名或路径片段。

## 5 链接图

### 5.1 目标解析

`view` 与 `index` 共用同一实现，避免同一个链接在阅读界面和出链列表中分类不同。

```rust
pub(crate) enum TargetPath {
    External,
    SameDocument,
    Workspace(DocumentPath),        // lexically valid, existence unknown
    Rejected(ResolvedTarget),       // core type: Invalid, OutsideWorkspace, Internal, Directory
}

/// A link whose texts no longer depend on the `DocModel`.
pub(crate) struct LinkSource {
    /// Text of `DocLink.target`, including any fragment.
    pub raw_target: String,
    /// Text after `#`, before percent decoding.
    pub anchor: Option<String>,
    pub syntax: LinkSyntax,
    pub source_span: SourceSpan,
}

/// Must be called with the `source_map` of the model that owns `link`.
pub(crate) fn materialize_link(
    source_map: &SourceMap,
    link: &DocLink,
) -> Result<LinkSource, ErrorReport>;

pub(crate) fn resolve_target(
    source: &DocumentPath,
    link: &LinkSource,
) -> TargetPath;

pub(crate) trait TargetEvidence {
    fn has_document(&self, path: &DocumentPath) -> bool;
    /// Directories do not count.
    fn has_resource(&self, path: &DocumentPath) -> bool;
    /// `None` when the anchors of that document are not known.
    fn has_anchor(&self, path: &DocumentPath, anchor: &AnchorId) -> Option<bool>;
}

pub(crate) fn classify_link(
    source: &DocumentPath,
    link: &LinkSource,
    evidence: &dyn TargetEvidence,
) -> DocumentLink;
```

render 的 `DocLink` 只保存字节区间，单独传递时取不到目标文本。`materialize_link` 用 render 的 `link_target_text` 解码转义与实体，并把区间换算为行列。自动链接只解码实体，其中的反斜杠是地址的一部分。它在两处调用：index 在 `extract` 中，此时仍持有模型；view 在投影可见链接时，使用本次请求的模型。索引线程此后只处理 `LinkSource`，不依赖模型的生命周期。

`SourceError` 只会来自内部缺陷。发生时写错误日志，该处按没有链接处理，其余链接和文档照常显示与索引。

`resolve_target` 只处理文本，不访问文件：

| 目标 | 结果 |
| --- | --- |
| `http:`、`https:`、`mailto:`，或以 `//` 开头 | `External`，不访问网络 |
| 其他 scheme，如 `javascript:`、`file:`、`data:` | `Invalid` |
| 以 `www.` 开头的自动链接（可带端口），以及没有 scheme 的自动链接，如 `me@example.org` | `External` |
| 只有 `#anchor`，或目标为空 | `SameDocument` |
| 路径以 `/`、`.` 或 `..` 结尾 | `Directory`，按断链处理 |
| 经过归一化后位于 `.mdctrl/` 或 `.git/` 内 | `Internal` |
| 相对路径 | 百分号解码一次，相对文档所在目录归一化，再做[路径校验](workspace.md#71-边界校验) |
| 解码后不是合法 UTF-8，或含 NUL、反斜杠、盘符 | `Invalid` |
| 归一化后越过根目录 | `OutsideWorkspace` |
| 以 `/` 开头 | `Invalid`。core 没有定义相对工作区根的写法，暂不猜测 |
| 含 `?` | 按文件名字面处理 |
| wiki 链接 | 同一规则，不补扩展名，也不全库搜索同名文件 |

校验在解码之后进行，所以 `%2e%2e/` 不能绕过检查。`%` 之后不是两位十六进制数字时按原文保留。锚点也解码一次，再与目标大纲中的锚点逐字比较，空锚点视为没有锚点。解码后不是合法锚点时按断链处理。

`classify_link` 取得存在性证据后调用 core 的 `DocumentLink::classify`，最终分类由 core 决定。锚点证据为 `None` 时按存在处理，保留为 `Document`。

### 5.2 写入与重解析

`links.target_path` 保存解析出的工作区路径，即使链接当前是断链。目标出现、消失或锚点变化时，可以据此找到全部受影响的边。一个批次的事务按以下顺序执行：

1. 逐篇写入本批文档的 `documents` 行、对应的 `fts` 行、源码映射、锚点和链接，`fts.rowid` 取 `doc_id`。已有路径沿用原 `doc_id`。无可用内容的新文档只写路径，其余字段为空。移除文档时显式删除对应的 FTS 行，再删除 `documents` 行。
2. 链接写入时只确定 `target_path`，指向工作区路径的边先记为 `Unresolved`。全部文档写完之后再判断目标，所以同批文档可以互相引用。
3. 解析本批文档的全部出链。
4. 重新解析指向下列路径的边：新增或移除的文档、锚点集合发生变化的文档、从没有内容变为有内容的文档、资源提示中的路径。
5. 提交。

重解析只读取库中保存的原始目标，锚点取第一个 `#` 之后的文本，不需要来源文档的模型。目标为断链时，`target_anchor` 仍保存解码后的锚点，只有目标文档不存在或锚点不合法时为空。同一事务中每个资源文件最多探测一次。停止时在两条边之间中断，事务回滚。

| 变化 | 受影响的边 |
| --- | --- |
| 新增目标文档 | 指向它的 `Unresolved` 变为 `Document` |
| 删除目标文档 | 指向它的 `Document` 变为 `Unresolved` |
| 重命名 | 等同于删除旧路径加新增新路径，源文档中的文本不变 |
| 标题改名 | 带旧锚点的边变为 `Unresolved`，带新锚点的边恢复 |
| 源文档变化 | 只替换该文档的出链 |
| 资源文件增删 | 由监听提示触发，对账时全部复查一次，[复查有最小间隔](index.md#42-批次) |

目标文档的 `fingerprint` 为空时，没有可用内容，或内容由旧的抽取规则处理，锚点都视为未知，`anchor_ok` 为空，链接保持 `Document`。重建时等全部文档写入后再统一解析，因此增量结果与重建结果相同。

### 5.3 查询

```sql
SELECT d.path, l.target_anchor,
       l.src_start_line, l.src_start_col, l.src_end_line, l.src_end_col
FROM links AS l JOIN documents AS d ON d.doc_id = l.src_doc_id
WHERE l.target_path = :path AND l.kind = 'Document'
ORDER BY d.path ASC, l.seq ASC
LIMIT :limit OFFSET :offset;
```

- `document.links` 返回该文档的全部出链，包括断链。断链保留原始目标，不返回 `resolved_path`。
- `document.backlinks` 只包含 `kind = Document` 的边。锚点失效的链接属于断链，不出现在反链中。
- 同一文档多次引用目标时逐条返回，文档对自身的引用也保留。
- 文档已删除，或扫描完整而清单中没有该路径时，返回 `document.not_found`，不访问文件。扫描尚未完整时改查索引，索引中也没有才返回 `document.not_found`。已在清单中但尚未索引时返回空列表，client 通过 `index.status` 的 `state` 与 `coverage` 判断结果是否完整。
- 两者都返回 `total`，在同一快照中用 `count(*)` 取得。
- 回复中的 `target` 超过 1024 字节时，在字符边界截短并以 `…` 结尾，`ViewLink` 相同。内嵌图片的 `data:` 目标可达数 MB，原样返回会超出消息上限。`External` 的地址要供用户复制，上限为 8 KiB。库中仍保存原文，分类、`anchor` 与 `resolved_path` 不受影响，跳转以后两者为准。

跳转到反链时，client 用 `Backlink.source` 和 `source_span` 请求 View，定位到引用所在行。来源文档可能已经改动，核对方法见[定位的可靠程度](view.md#43-各类跳转)。

## 6 中文检索验证方案

**SV-09 结论**　采用 `libsimple`（`simple 0`），不启用回退方案。它在 Ubuntu 24.04 LTS 上通过全部门槛：52 条中文查询与参照一致，没有多余结果，仅混合查询 `view 缓存` 因词内匹配限制漏掉 3 篇。数据与环境见[验证报告](https://github.com/Field-888/mdctrl/issues/29#issuecomment-8027730573)。前十精确率待标注。

**SV-18 复测**　正式实现在 Ubuntu 24.04 LTS 上重跑全部步骤，门槛全部通过，召回与 SV-09 相同。步骤 5 核对了 1503 条命中，在 120、80、60、40 列下打开，没有一处文字不符：

- 每种宽度各有 11 条命中在 Mermaid 图中。render 给图中每段文字标的都是整块的区间，client 无法核对，因此不显示高亮。视口仍包含命中文字。
- 1 条命中只有路径匹配，从头打开。
- 80 列和 40 列下各有 1 条命中，片段中靠后的高亮落在视口下方，client 同样不显示高亮，第一处高亮可见。

性能数据见[测试方案](../../testing.md#101-中文检索)。

### 6.1 步骤

| 步骤 | 内容 | 通过条件 |
| --- | --- | --- |
| 1 构建 | 在 Ubuntu 24.04 LTS 上以 `default-features = false` 编译 `libsimple` 与 bundled SQLite | 从干净环境构建成功 |
| 2 注册 | 在打开连接前注册扩展，建立 `simple 0` 的 FTS5 表，关闭后重新打开 | 读连接和写连接都能检索，缺少扩展时得到明确错误 |
| 3 离线 | 断网、从任意目录运行，检查是否读取词典或临时文件 | 不依赖任何外部文件 |
| 4 召回 | 对固定查询集比较检索结果与子串参照 | 见 6.3 |
| 5 定位 | 逐条核对 `highlights` 在源码中的文字，再在 40 列下打开 | 源码文字与查询一致，视口包含命中 |
| 6 性能 | 记录构建时间、二进制增量、建库时间、库体积、冷热查询 p95 | 见 6.3 |

SV-09 在独立工程执行步骤 1～4，并按步骤 6 记录初步性能与体积。输入使用固定语料和已知文本夹具，记录实际参与比对的字段。通过条件是在 Ubuntu 24.04 LTS 上构建、注册与离线运行成功，召回和多余结果符合第 6.3 节门槛。记录未达标项和回退结果后再确定集成方案。正式抽取与 View 接入后，由 SV-18 重跑全部步骤，包括源码定位和性能复测。

### 6.2 固定语料与查询

语料为提交 `ef59ab8` 的独立副本，共 69 篇 Markdown，约 947 KB，再加[测试夹具](testing.md)。

| 组 | 查询 |
| --- | --- |
| 两字词，40 个 | 索引、历史、插件、审批、布局、文档、检索、中文、分词、拼音、链接、反链、锚点、大纲、视口、渲染、缓存、快照、指纹、观察、监听、扫描、配置、权限、会话、协议、事件、窗格、主题、公式、图片、脚注、表格、引用、终端、宽度、撤销、溯源、健康、日志 |
| 三字以上，12 个 | 中文检索、工作区、模糊查找、全角标点、布局行、写入意图、增量更新、窄终端、源码位置、不可读、文档化、单一写入者 |
| 英文，9 个 | `ratatui`、`comrak`、`FTS5`、`BM25`、`frontmatter`、`CJK`、`mdctrl-core`、`document.view`、`devPlan` |
| 混合，8 个 | `DocModel缓存`、`CJK宽度`、`WSL挂载`、`daemon端点`、`Markdown解析`、`server 布局`、`FTS5 分词`、`view 缓存` |

“单一写入者”在原始语料中不出现，用来验证零结果。“文档”对“文档化”用来验证词内子串。

### 6.3 参照与指标

参照对同一批抽取后的字段做子串匹配，比较前两边都去掉空白并把 ASCII 字母转为小写。多个检索词取交集。

| 指标 | 计算 | 门槛 |
| --- | --- | --- |
| 中文召回率 | 命中的参照文档数除以参照文档数 | 100%。逐字索引不应漏召回，每个遗漏都要给出原因 |
| 英文与混合召回率 | 同上，单列词内子串造成的遗漏 | 除已知差异外为 100% |
| 多余结果 | 检索命中但参照没有的文档 | 0 |
| 前十精确率 | 人工标注前十条是否有用，取平均 | 初始目标 0.8 |
| 热查询 p95 | 同一进程重复查询，每页 20 条 | 目标 50 ms |
| 冷查询 p95 | 新进程首次查询，不含启动扫描 | 目标 100 ms |
| 建库时间、库体积、构建时间、二进制增量 | 记录数值与环境 | 首次测量后确定 |

性能目标按 SV-18 的实测校准，留出余量给更大的工作区和更慢的机器。精确率仍是初始目标。两者都不是验收门槛。报告需注明机器、系统、编译配置和语料提交。

### 6.4 回退

| 触发条件 | 动作 |
| --- | --- |
| Ubuntu 24.04 LTS 上无法稳定构建或加载 `libsimple` | 在独立工程评估 FTS5 `trigram`。三字以上走索引，一到两字在同一读事务中对字段文本做子串扫描 |
| `simple` 可用，但召回或多余结果不达标且无法修复 | 同上 |
| `trigram` 的两字扫描热查询 p95 超过 200 ms，或者库体积超过源码的 10 倍 | 评估 `tantivy` 加 `tantivy-jieba`，并补测词内子串召回 |
| 三个方案都不达标 | 保留召回最完整的方案，把差距写入 Issue 由人工决定 |

`tantivy-jieba` 按词典切分，“文档”可能找不到“文档化”，而且会增加第二套存储和切换流程，所以只作为最后选项。每次换方案都要用同一语料、查询集和指标重新测试，结果与环境写入 Issue。

分词器是 `index.tokenizer` 的配置值，运行时不自动切换。默认值如需改变，属于 core 配置的变更，先由人工确认。`build_match`、短查询扫描和建表参数集中在 `query.rs` 与 `schema.rs`，更换 FTS5 分词器不影响其他模块。

## 7 实现顺序与验证

1. `extract.rs` 与 `frontmatter.rs`。性质测试：每个 `linear` 段的文本与源码区间中的文字逐字相同。
2. `build_match`，用任意 Unicode 字符串验证表达式不会产生 FTS5 语法错误。
3. `query.rs`、`snippet.rs`，完成“中文检索”定位到 `docs/devPlan.md` 第 85 行的用例。
4. `find.rs` 与固定排序用例。
5. `link_target.rs`，覆盖全部目标形式，再接入 `links.rs`。
6. 重解析，以重建结果为参照做随机对比。
7. 执行第 6 节的完整验证并记录结果。

用例见[测试设计](testing.md#3-用例)中的 `S` 组。
