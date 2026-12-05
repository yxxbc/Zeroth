# 常驻内存：预算、临时块与回收

状态：已落地（2026-12-05）。本文件是**约束**，不是性能报告：代码注释
里出现的 `docs/architecture/memory.md` 都指向这里的某一段。数字都从本机
macOS arm64 实测（`vmmap -summary` 的 *Physical footprint*，不是 `ps` 的 RSS）。

## 0. 结论

- **看 footprint，不看 RSS。** `ps` 的 RSS 把 dyld 共享缓存和系统框架算进每个
  进程（约 24 MB），release 空载 footprint 是 **4 MB**，debug 是 18 MB。
- **常驻代价必须有预算**，不是"释放了就会回去"：macOS 与 glibc 都会把大块
  已释放页留在分配器里，线程 arena 更是从不归还。
- **图片是唯一能到十 MB 量级的路径。** 终端里已编码的图元 + 要随每次请求
  重发的 attachment 编码，两者共用一份预算。
- **一次性的图片瞬时块**（解码出的 RGBA、编码缓冲）在一个动作结束时显式
  归还（`zeroth_heap::trim`），不在帧路径上调用。

## 1. 实测基线

| 场景 | footprint | 堆（malloc） | 线程 |
| --- | --- | --- | --- |
| release 空载，静置 40 s | 4.0 MB（峰值 4.1） | ~1.8 MB | — |
| debug 空载，静置 30 s | 18.5 MB（峰值 24.6） | 7.3 MB | 9 |
| debug，贴过截图的一次长会话 | 50.3 MB（峰值 95.0） | 33.8 MB（两块 8–9 MB） | 7 |

debug 与 release 的差几乎全部是 `__TEXT`：debug 二进制 27.8 MB，其中常驻
11.3 MB；release 6.5 MB。**日常运行请用 release**。

`leaks` 在长会话上报 **0 leaks**：上表的数字是预算问题，不是泄漏。

## 2. 图片常驻预算

两份缓存共用一个数：`IMAGE_MEMORY_DEFAULT_BYTES` = **8 MiB**，
`ZEROTH_IMAGE_MEMORY_MAX_BYTES` 覆盖（数字生效，`0` 不设限，其它值退回默认；
`images::image_memory_budget`）。

| 缓存 | 存什么 | 淘汰 |
| --- | --- | --- |
| `images::store` | 终端里已编码的图元（kitty 是整图 base64） | 按字节 LRU，刚画的永远保留 |
| `images::attachment` | 要随每次请求重发的 `data:` URL | 按字节 LRU；每回合开始再按"上下文还带着的图"清扫 |

为什么两者相加而不是各给一份：进程只会有一份内存，两张截图贴进去之后两块
缓存同时活着，各自 32 MB 的上限就是 64 MB 的现实代价。

磁盘上的 `PAYLOAD_CACHE_MAX_BYTES`（64 MB）不在这个预算里——它占的是磁盘。

## 3. 解码上限：边长与面积

`AUTO_RESIZE_MAX_PIXELS` = 2000（最长边）**不够**：2000×2000 是 4 MP，
解码时每像素 4 字节，一次 16 MB 的常驻块。所以再加
`AUTO_RESIZE_MAX_AREA_PIXELS` = 1.5 MP（约 6 MB RGBA）。

`images::resize_target` 同时套两个上限，取更小的比例；因为面积是硬上限，
受面积约束时向下取整而不是四舍五入（否则 1999² 会被取整成 2000² 而超限）。

`WHOLE_DECODE_MAX_PIXELS` = 50 MP 是另一件事：非 PNG（或流式解码拒绝的
PNG）整图解码前的**拒绝线**，防止为了发现"这张图太大"而先花 200 MB。
PNG 走 `images::fitted` 的逐行面积平均，峰值只是目标尺寸 + 一行。

## 4. 每回合重发图片（*Every turn re-sent the picture*）

对话每回合整体重发，一个贴过的截图曾被每回合读一遍、base64 一遍、复制进
JSON 树一遍、再序列化进一个翻倍增长的 body——每回合五个图片大小的块，而且
落在新线程 arena 上就永不归还。现在的规则：

- attachment 编码**一次**，`AttachmentUrl` 是共享句柄；命中缓存时零分配。
- 请求体**流式**写出（`providers::body::BodyReader`），body 从不整块存在，
  `Content-Length` 由一遍计数得出。
- 缓存按上面 §2 的预算淘汰；`retain_attachments` 每回合只留上下文里的图。

## 5. 一次性的图片瞬时块

解码与编码会在短时间内产生一个图片大小的块（fitted RGBA + 编码缓冲）。
它们在动作结束时被显式归还：

- `images::store::encode`：一张图第一次编码之后；
- `images::attachment::attachment_data_url`：一张图第一次进缓存之后；
- `src/tui/event_loop.rs`：`--resume` 的首帧之后。

`zeroth_heap::trim` 在 macOS 上是 `malloc_zone_pressure_relief(NULL, 0)`，
glibc 上是 `malloc_trim(0)`——都是堆遍历，**绝不放在帧路径上**。

## 6. 不构造整棵树

请求体和工具参数都不先构造成 `serde_json::Value` 再序列化：

- 选中的几个字段就只读几个（`providers::openai::body`、`responses`、`ollama`）；
- 大段文本按引用序列化，不复制；
- 工具的 `arguments` 边解析边用，绝不保留整棵 `Value`
  （`tests/tool_arguments_memory.rs`）。

## 7. 只渲染可见部分

Ctrl+O 预览与草稿高亮的行缓存都是**窗口化**的（`zeroth-model::drafts`、
`ui::file_cell`）：2000 行整文件着色约 1.9 MB 且活过一次调用的命；窗口缓存
只留首尾各若干行，只有整篇视图才整篇着色（`tests/write_preview_memory.rs`）。

## 8. 会话回放

`--resume` 解析并排队整个 rollout，首帧之后一次性 `trim`；重绘上限
`RESUME_REPAINT_MAX_ITEMS` = 500，避免把整段历史都塞进渲染缓存。

## 9. 守护测试

| 测试 | 守住什么 |
| --- | --- |
| `tests/image_paste_memory.rs` | 剪贴板落盘、显示解码、模型下行三条路径都不整图解码（`/proc` 可用时测量） |
| `tests/image_turn_memory.rs` | 重发一张图的一回合，除 body 流以外零图片大小的常驻增长 |
| `tests/tool_arguments_memory.rs` | 6 MB 工具参数不保留整棵 `Value` |
| `tests/model_parse_memory.rs` | 解析大模型列表不按条目数分配 |
| `tests/write_preview_memory.rs`、`tests/transcript_memory.rs` | 预览/转录渲染窗口化 |

这些测试读 `/proc/self/status`，因此在 macOS 上**跳过**；它们守的是 Linux CI。
macOS 侧用 `vmmap -summary <pid>` 人工核对本文件 §1 的表。
