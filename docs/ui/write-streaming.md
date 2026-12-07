# 流式 `write`：边写边看，只留该看的

模型生成 `write` 调用的参数时，文件内容是一段**越来越长的 JSON 字符串**。如果等
参数完整才显示，用户要盯着一个空单元格看几秒甚至几十秒；全留则会按文件大小吃内存。
现在的做法是：**边到达边解码、边高亮、边显示，但只保留单元格显示得出的行**。

## 边流式边读

`ArgsScanner`（`crates/zeroth-model/src/drafts.rs`）是逐字符状态机，不是“每来一片
就重新 `serde_json` 解析已到达的部分”：

- 后者是平方级（100 KB 的文件整条流要解析上千次），而且 `serde_json` 根本读不了
  未完成的对象；
- 前者整条流只过一遍字符，片段可以在**任意位置**切开——键中间、`\"` 转义中间、
  代理对两半之间——都能正确接上。
- 只保留**顶层字符串**字段。嵌套对象、数组、标量跳过：预览需要的只有 `path` 与
  `content`（`edit` 的 `old_string`/`new_string` 同理）。
- 同一个键出现多次时只认**第一次**出现的值——已经开始展示的内容永远不会被掉头换掉。

`\uXXXX` 解码跨片段；无效转义保留字符本身而不是丢字。

## 单元格的三种窗口

`draft_cell_lines`（`crates/zeroth-ui/src/ui/file_cell.rs`）按状态选窗口：

| 状态 | 窗口 | 看到什么 |
| --- | --- | --- |
| 内容仍在到达 | **Tail** | 最新 `FILE_PEEK_LINES`（10）个显示行，正在写的那一行在底部；顶行可能是更早一行的尾巴 |
| 内容已到完 / 已入队 | **Head** | 与已提交的 `Wrote …` 单元格同一套排版：从第 1 行开始，预算满就截在最后一行并加提示 |
| Ctrl+O 转录 | **Whole** | 每一行与完整的头 |

所以头与已提交单元格的正文**逐行一致**——调用落定只改变折角行与圆点颜色，不会
让内容跳一下。

折角行：

- 生成中：`⏵ Writing 2 lines…`（单数 `Writing 1 line…`，还没内容时只有 `Writing…`）；
- 已入队：取调用自己的 `Waiting…` / `Running…`。

高亮按文件扩展名推语言，与已提交单元格同一个高亮器；生成中的最后一行走它在高亮器
克隆上的预览，所以未闭合的字符串/块也不会炸。

## 内存：只留显示得出的行

这是这个功能里最容易做错的部分，已有专门的集成测试守着：

- **缓存只留**：Tail/Head 窗口从任一端至多取 `FILE_PEEK_LINES` 个源行——每行至少
  一条显示行——所以高亮缓存最多保留那么多；只有 Ctrl+O 的整篇视图会给每一行着色。
- 早期实现把**着色过的每一行**都留着：每行约 0.9 KB 的样式片段，是文件本身的约
  19 倍，而且只要这次调用还活着就一直留着。glibc 不会把用过的页还给系统，于是一次
  2000 行的写入会让应用在余下的会话里一直大出约 2.3 MB。
- 现在这套做法的常驻集增长与**单元格显示的行**成正比，而不是与正在写入的文件成
  正比：`tests/write_preview_memory.rs` 用 5000 行的写入量进程的 RSS，并断言增长
  小于文件大小的四倍（覆盖解码后的文件、高亮器状态与样式片段）。

## 与条带的关系

- 预览槽的行数由草稿的单元格高度决定（`preview_rows` 的 draft 分支），而**活单元格
  不受 `PREVIEW_MAX_ROWS` 封顶**：那个上限只封顶可任意长的尾部（流式回复、成形
  表格），按十行从头部裁掉草稿单元格会把 `⎿ Writing … lines…` 一起裁掉
  （`docs/ui/table-streaming.md`）。
- 单元格的圆点随条带的帧时钟闪（`docs/ui/tool-pulse.md`）；Ctrl+O 里 `pulse` 为
  `None`，圆点静止——那里的缓存签名不带时钟。
- 多张并行草稿之间以空行相隔，与并行批次的兄弟单元格一致。

## 测试对应

- 窗口与文案：`crates/zeroth-ui/src/ui/tests/file_cell.rs`
  （`a_live_write_keeps_only_its_newest_ten_rows_with_a_running_count`、
  `a_closed_stream_shows_the_same_head_as_the_committed_cell`、
  `with_no_content_yet_the_corner_only_says_writing`、
  `a_queued_write_keeps_its_header_while_waiting`、
  `a_completed_write_with_a_long_line_matches_the_committed_head`、
  `a_huge_streaming_line_tail_keeps_within_the_frame_budget`、
  `ctrl_o_streams_the_entire_file`）。
- 解析器：`crates/zeroth-model/src/drafts.rs` 的单元测试（任意切片、转义、代理对、
  嵌套跳过、重复键取第一次）。
- 内存：`tests/write_preview_memory.rs`（仅 Linux；读 `/proc/self/status`）。
- 端到端：`scripts/smoke/phases/138-writestream.sh`、`138b-writelongline.sh`、
  `138c-writeminified.sh`。
