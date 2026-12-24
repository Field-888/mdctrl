---
date: 2026-12-24
model: DeepSeek V4.1 Flash
harness: GitHub Copilot (VS Code)
issue: "#30"
contributor: silkage15
branch: feat/1-clients
---

# clients：TUI 文件树、文档上下文与导航基础

## 变更

- 将 `crates/mdctrl-tui/src/state.rs` 拆分为 `state/{mod,tree,context,navigation}.rs`：
  - `tree.rs`：`FileTreeState`、`DirKey`、`TreeKey`、`TreeNode`，从 `DocumentSummary`
    派生目录树，维护展开集合、选择、50 000 篇上限、扫描状态、版本、当前摘要与错误；
  - `context.rs`：`OutlineState`、`BacklinksState`、`MetadataState` 与 `ContextState`；
  - `navigation.rs`：`Location`（路径、anchor、source position/span、起始行）与有界
    `NavigationStack`（前进/后退/新跳转清空前进历史）。
- 扩展 `ViewSession`：以 `tree`/`context`/`navigation` 替换旧的平面文档列表与路径栈；
  `DocumentViewState` 增加有限视图缓存（8 项）与缓存命中查询。
- 扩展 `crates/mdctrl-tui/src/event.rs`：
  - 文件树分页加载：`DocumentList` 逐页累积、`scan_updated_at` 变化时从第 1 页重启
    （最多 3 次）、首次加载逐页显示、数量上限截断、`scan_complete` 提示、加载期间节流
    刷新与 `tree_retry_at` 定时重试、按 `TreeKey` 保持选择/回退到父目录；
  - 树操作本地展开/折叠/选择，不发送请求；`workspace.scan_updated` 比较版本并触发刷新
    与 `index.status` 查询（去重）；`resync_required` 重新加载；
  - 文档订阅：打开/切换文档先订阅 `Document(path)`，本地旧订阅发 `Unsubscribe`，收到
    `Subscribed` 后按顺序请求 `document.outline`、`document.backlinks`、
    `document.metadata` 与 `document.view`；订阅失败仍继续取快照；
  - `document.changed` 刷新当前 View/大纲/反链/元数据、更新树摘要与 `history_state=lagged`
    提示；`index.updated`/`index.failed` 刷新反链与状态；
  - `DocumentOutline`/`DocumentBacklinks`/`DocumentMetadata` 响应应用、路径与错误校验；
  - 大纲节点 Enter 以 outline version + `source_span` 发 exact View，`version_mismatch`
    时重新取大纲并按 anchor 重定位一次，仍失败回退 `latest` 起点并提示；
  - 反链 Enter 打开来源文档并携带 `source_span`；文档链接按 `Document`/`Resource`/
    `External`/`Unresolved` 处理，Document 链接带 anchor 时请求大纲后定位；
  - View 请求接入 `source_span`、generation 与 `protocol.limit_exceeded` 高度减半重试；
    滚动优先使用同版本/尺寸/视口缓存，未命中再发 exact 请求；
  - 事件循环泛型化以允许测试直接使用脚本化后端与内存终端。
- 渲染：
  - 文件树渲染目录标记、层级缩进、文档状态与标题、扫描/截断提示及选中样式；
  - 上下文窗格渲染大纲（层级缩进 + 选中）、反链（`source:line` + 选中）、元数据
    （摘要与 front matter 键值），窄布局 `Panel(Context)` 复用同一渲染；
  - 所有外部文本继续经 `CellGrid::put_text` 的显示安全替换。
- 文档导航栈记录当前路径与起始行；后退/前进通过 `open_location` 恢复位置与
  `source_span`，并验证 `document.changed`、大纲/反链跳转不触发 `document.list`。

## 测试与检查

- 新增 `state/tree.rs` 测试：目录派生、展开/折叠、选择恢复与父目录回退、摘要版本合并不回退、
  状态后缀。
- 新增 `state/navigation.rs` 测试：前进/后退、新跳转清空前进历史、深度上限。
- 新增 `event.rs` 脚本化会话测试：分页与本地展开、版本变化重启分页、扫描事件节流刷新、
  上下文请求与渲染/大纲及反链跳转携带 span、文档事件刷新不请求清单、切换文档取消旧订阅、
  `limit_exceeded` 高度重试、滚动缓存命中、大纲版本失配 anchor 重定位、显示安全。
- 更新 `app.rs` 快照顺序测试以覆盖 `Document` 订阅后的上下文查询。
- `cargo fmt --all --check`
- `cargo check --workspace --all-targets`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo test --workspace`（mdctrl-tui 83 单元）
- `cargo doc --workspace --no-deps`

## 备注

- 本提交完成任务 6 的文件树、文档阅读、上下文窗格与导航基础；以下细节仍待后续收敛：
  多片段折行链接分组、检索命中的完整 `JumpCheck` 正文核对与元数据命中切换、分页超过
  3 次重启与 50 000 篇上限的独立事件测试、摘要冲突时的二次元数据校正；
- 任务 7（搜索/查找/索引面板）和任务 8 的 `open` TUI 生命周期仍待继续；
  当前 server `start_embedded` 仍为占位实现，TUI 层验证使用脚本化 `Backend`。
