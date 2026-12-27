# MVP1 foundation 开发任务拆分

> 文档状态：评审中 · 最后复核：2026-12-23

**维护人**：Field-888

**参与**：ylgd0915（server 任务衔接） · silkage15（clients 任务衔接）

**相关文档**：[foundation 阶段设计](README.md) · [protocol 阶段设计](protocol.md) · [core 阶段设计](core.md) · [render 阶段设计](render.md) · [media 阶段设计](media.md) · [interfaces 阶段设计](interfaces.md) · [测试设计](testing.md) · [MVP1 总体规划](../../README.md)

**目录**

- [1 约定](#1-约定)
- [2 依赖关系](#2-依赖关系)
- [3 任务总表](#3-任务总表)
- [4 任务说明](#4-任务说明)
- [5 与 server、clients 的衔接](#5-与-serverclients-的衔接)
- [6 前置条件与完成定义](#6-前置条件与完成定义)

## 1 约定

编号 `FD-01` 到 `FD-12` 在任务取消后仍保留。每个任务对应一个或多个 PR，测试与实现在同一 PR 提交。共同的完成条件是：通过[测试设计第 3 节](testing.md#3-测试环境工具与夹具)的 foundation 检查，公开项有英文文档注释，生产代码没有 `unwrap` 或 `expect`，公共类型与阶段设计一致。下文不再重复。

顺序表示依赖，不包含工期。开发 Issue 由阶段负责人在设计确认后创建。

## 2 依赖关系

```mermaid
flowchart TB
  F01["FD-01 基础值与校验"] --> F02["FD-02 消息、运行时与注册表"]
  F01 --> F04["FD-04 错误模型与 Workspace"]
  F02 --> F03["FD-03 服务域载荷"]
  F04 --> F05["FD-05 Document 与链接分类"]
  F05 --> F06["FD-06 History"]
  F04 --> F07["FD-07 Bus"]
  F01 --> F08["FD-08 源码映射与解析"]
  F05 --> F09["FD-09 DocModel"]
  F08 --> F09
  F09 --> F10["FD-10 布局"]
  F10 --> F11["FD-11 视口投影"]
  F10 --> F12["FD-12 媒体占位与契约夹具"]
  F11 --> F12
  F03 --> F12
```

protocol、core、render 三条线在 FD-01 之后可以部分并行：FD-08 不依赖 core，FD-02 与 FD-04 互不依赖。

## 3 任务总表

| 编号 | 名称 | 模块 | 前置 | 依赖库 | 测试 |
| --- | --- | --- | --- | --- | --- |
| FD-01 | 基础值与校验 | protocol `error`、`ids`、`value`、`base`、`validate` | — | `serde`、`serde_json`、`thiserror` | [4.1](testing.md#41-protocol) 的基础值、时间转换、路径前缀、`Reply` |
| FD-02 | 消息、运行时与注册表 | protocol `runtime`、`registry`、`codec` | FD-01 | — | 4.1 的信封、控制原语、注册表、编解码 |
| FD-03 | 服务域载荷 | protocol `domain` | FD-02 | — | 4.1 的服务原语、警告常量、兼容夹具；K-01 |
| FD-04 | 错误模型与 Workspace | core `error`、`workspace` | FD-01 | `thiserror` | [4.2](testing.md#42-core) 的根状态、路径、配置、`ErrorReport` |
| FD-05 | Document 与链接分类 | core `document` | FD-04 | — | 4.2 的观察合并、标签、链接分类 |
| FD-06 | History | core `history` | FD-05 | — | 4.2 的观察转换与重放等价 |
| FD-07 | Bus | core `bus` | FD-04 | — | 4.2 的注册、分派与事件 |
| FD-08 | 源码映射与解析 | render `source`、`parse` | FD-01 | `comrak` | [4.3](testing.md#43-render) 的源码位置、语法、限制 |
| FD-09 | DocModel | render `doc_model`、`keys` | FD-05、FD-08 | YAML/TOML 解析库 | 4.3 的元数据、块树、锚点、链接物化、缓存键；K-02、K-03 |
| FD-10 | 布局 | render `layout` | FD-09 | `unicode-width`、`unicode-segmentation` | 4.3 的宽度、块布局、片段与源码的对应、控制字符替换、媒体降级；K-04、K-05、K-06 |
| FD-11 | 视口投影 | render `view` | FD-10 | — | 4.3 的视口与投影、确定性 |
| FD-12 | 媒体占位与契约夹具 | server `src/media/` 占位、共享夹具 | FD-03、FD-10、FD-11 | — | [4.4](testing.md#44-media-占位) |

## 4 任务说明

### FD-01 基础值与校验

- **目标**：提供其他 crate 共用的标识、路径、版本、时间、范围、`Reply` 与错误类型。
- **范围**：`Timestamp` 毫秒转换、`DocumentPath`、`validate_path_prefix`、`ValueLimits`、错误码常量。
- **非目标**：任何文件系统检查。
- **完成条件**：全部构造入口与反序列化入口使用同一校验，毫秒转换往返一致。

### FD-02 消息、运行时与注册表

- **目标**：server 与 clients 可以用同一套类型编译各自的会话代码。
- **范围**：三类信封、握手、订阅、取消、Job 载荷、9 个控制描述符、`PrimitiveRegistry`、`codec`。
- **非目标**：会话状态、超时与请求表。
- **完成条件**：控制原语编解码往返一致，注册表拒绝重复与非法描述符。

### FD-03 服务域载荷

- **目标**：12 个服务原语的请求、回复、事件、错误与警告常量可用。
- **范围**：workspace、document、view、search、index 与最小 history 域。
- **非目标**：配置读写、历史查询与媒体原语。
- **完成条件**：12 个原语往返一致，三个前缀字段为 `Option<String>`，`SearchSnippet` 的契约由 K-01 覆盖。

### FD-04 错误模型与 Workspace

- **目标**：提供 `CoreError`、`ErrorReport`、根状态分类、路径规则与配置组装。
- **非目标**：根发现、锁与 TOML 读取。
- **完成条件**：标记组合与 schema 的分类表全部覆盖，错误上下文不含凭据原值。

### FD-05 Document 与链接分类

- **目标**：观察合并、标签与生命周期归一化、`DocumentLink::classify`。
- **完成条件**：多内置标签时返回 `ignored_builtin`，供 server 生成 `document.tag_conflict`；分类只依据传入的证据。

### FD-06 History

- **目标**：最小观察模型与可重放的 `observe`。
- **非目标**：持久化、查询、保留清理。
- **完成条件**：随机序列连续执行与逐步重放结果一致，`new()` 与 `default()` 等价。

### FD-07 Bus

- **目标**：注册、同步分派与事件刷新。
- **完成条件**：命名空间约束、跨服务订阅、同服务重复订阅与处理器 panic 均有测试。

### FD-08 源码映射与解析

- **目标**：把 Markdown 转为带字节区间的 AST。
- **范围**：`SourceMap`、文本 helper、`comrak` 适配、解析限制与诊断。
- **完成条件**：BOM、CRLF、CJK 的行列与字节换算可逆，超限返回错误而不是半成品。

### FD-09 DocModel

- **目标**：与宽度无关的语义模型，供布局与索引共用。
- **范围**：元数据、大纲、锚点、链接、脚注、媒体节点、`DocModelKey`。
- **完成条件**：YAML 与 TOML 元数据都能取得，链接目标可由 `source_map` 物化，`Send + Sync` 断言通过。

### FD-10 布局

- **目标**：按宽度生成布局行、源码索引与诊断。
- **范围**：字素簇、断行、块布局、媒体文本降级、片段切分规则、`DocLayoutKey`。
- **完成条件**：全部宽度下没有截断，片段宽度之和等于行宽，切分规则由属性测试覆盖。

### FD-11 视口投影

- **目标**：从布局切出当前视口并合并诊断。
- **完成条件**：越界与零高度返回空行，切片不改变片段。

### FD-12 媒体占位与契约夹具

- **目标**：server 能构造占位 `MediaMetrics`，三方使用同一类语料。
- **范围**：`src/media/` 类型转发，宽度、元数据、片段与链接的共享语料说明。
- **非目标**：资源读取、渲染器与媒体事件。
- **完成条件**：K-01 到 K-06 的输入与预期可被 server 与 clients 直接引用。

## 5 与 server、clients 的衔接

| foundation 任务 | 供给的任务 | 未完成时对方可先做的部分 |
| --- | --- | --- |
| FD-01、FD-02、FD-04 | server `SV-01`（契约类型）、`SV-02`；clients 任务 2 | 目录结构、锁与参数解析 |
| FD-03 | server `SV-01`（错误码投影与 12 个原语的编解码）、`SV-03`、`SV-04`、`SV-10`；clients 任务 4、5、6、7 | 用测试原语验证分派与会话，`dispatch` 契约可以先合并 |
| FD-07 | server `SV-03` | 用假服务验证等待队列与超时 |
| FD-05 | server `SV-04`、`SV-05` | 用只含指纹的观察结果验证扫描与清单 |
| FD-08、FD-09 | server `SV-05`、`SV-10`、`SV-13` | 用固定模型验证状态机 |
| FD-06 | server `SV-07` | 数据库打开、安装与损坏处理 |
| FD-10、FD-11、FD-12 | server `SV-06`；clients 任务 5、6 | client 用手工构造的 `View` 与宽度夹具验证栅格化 |

契约测试在提供方与使用方的任务中同时落地，不等到阶段末联调。K 组由 foundation 验证输出，server 与 clients 用同样的输入验证各自一侧。

## 6 前置条件与完成定义

- 表中依赖库在加入 `Cargo.toml` 前按[依赖约定](README.md#71-依赖与平台)取得人工确认；YAML 解析库尚未选定，由 FD-09 开始前确认。
- [README 第 6.1 节](README.md#61-待确认的接口补充)列出的接口补充在对应任务开始前完成跨模块确认。
- 全部任务完成且[测试矩阵](testing.md#4-模块测试矩阵)通过后，foundation 方向达到 MVP1 交付条件。
