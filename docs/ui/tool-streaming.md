# 工具单元格的流式：运行中看什么

一个后端工具（`bash`、`bashsend`、`bashwait`、`agentoutput`…）在跑的时候，它的
单元格在流式条里刷新：彩色头 + `⎿` 槽里 4 行（`TOOL_PEEK_ROWS`）输出窗口 + 一行
时钟。窗口**跟着还在动的那几行走**，而不是机械地钉在输出的末尾。实现：
`crates/zeroth-ui/src/ui/tool.rs` 的 `running_command_lines`，行级簿记在
`crates/zeroth-model/src/tools.rs` 的 `LiveTail`，数据到达在
`crates/zeroth-app/src/app/tools.rs` 的 `push_tool_screen`。

## 屏幕与折叠

后端送来的不是“又多了几行”，而是**整屏**：已定稿的前缀 + 末尾 `live_len` 字节
（仍可能被下一次重画覆盖的部分）。`apply_tool_screen(output, live_len, settled, live)`
截掉旧尾巴、接上新尾巴——所以一个用 `\r` 原地重画的进度条不会堆成几百行，只会
变成最新那一行。`\r` 段只留最终状态，颜色转义剥掉，tab 按四列展开。

## 窗口跟着“还在动”的行

- 每一**显示行**（不是源行）记一个时间戳：它最后一次变化时命令时钟的读数
  （`LiveTail.changed`）。
- 窗口结束在**最低的仍然在动**的那一行——在最新一次变化后 `LIVE_ACTIVE_SPAN`（2 s）
  内变过的最后一行；没有这样的行时结束在最后一行。
- 为什么需要：`pacman` 的并行下载、`docker pull` 的层，完成的行走在**还在变**的行
  **下面**，而且全在屏幕范围内。钉住末尾的窗口正好只显示已经停下的行，真正的动效
  藏在 `+N lines` 后面。
- 时间戳以**最新一次变化**为基准，不用墙钟：卡住（一个进程暂停、一个慢请求）时
  窗口原地不动，不会来回弹。
- 普通命令（最新输出就在末尾）得到的仍是它一直有的尾部——2 s 覆盖所有至少每秒
  更新一次的进度显示。

## 时钟行

- 没有输出：`⎿ Running… ({elapsed} · wait {limit})`——沉默的 `sleep 100` 也看得出
  还活着、还能等多久。
- 有输出：窗口之后一行时钟；有行在窗口外时前面加 `+{hidden} lines`。
- `elapsed` 是命令已运行时长，`wait` 取**调用自己的**等待时长：`bash` 的 `wait`、
  会话工具的等待、`agentoutput` 等待代理的时长，而不是一律用 `bash` 的 120 s。
- 折角行/圆点在 Ctrl+O 里静止（那里缓存签名不带时钟），流式条里随帧闪
  （`docs/ui/tool-pulse.md`）。

## 计数的是显示行

窗口按**折行后的显示行**计：一条 2 KB 的日志行在 120 列下是十几行，从前被数成
“1 行”，于是 `+N lines` 少报、窗口里塞进比预算多得多的内容（`docs/ui/long-lines.md`）。
长行**按词折行、保留空格**（`wrap_output`，与已完成的 peek 和 Ctrl+O 同一个折行器），
不裁剪：窗口数的是折行后的行，因此一行超长输出只跟随它最新的几行，不会把条带撑过
预算。计数只为窗口里的行走折行，跳过的行只数不建。

## 结束之后

调用结束时窗口整个换成已定稿的单元格（`docs/ui/tool-streaming.md` 的另一种形态：
头部 + 最后几行 + `(ctrl+o to expand)`），行数不再变。Esc 或后端错误会把还在跑的
调用解析成失败，输出记 `Interrupted by user` / `Interrupted by a backend error`
（`EMPTY_LIVE_TAIL` 是它们没有输出时的占位）。

## 测试对应

- 窗口跟随：`crates/zeroth-ui/src/ui/tests/tool.rs`
  （`the_running_window_follows_the_rows_still_moving`、
  `the_running_window_never_hides_rows_that_fit`、
  `the_running_window_stays_a_tail_while_the_newest_output_is_at_the_end`、
  `running_command_lines_tail_window_counts_display_rows_when_lines_wrap`）。
- 时间戳与锚点：`crates/zeroth-app/src/app/tests/tools.rs`
  （`the_live_tail_stamps_the_redrawn_row_and_keeps_the_others`、
  `the_live_tail_anchors_on_the_lowest_moving_row`、
  `the_live_tail_follows_activity_not_the_wall_clock`、
  `settled_lines_shift_the_rows_the_live_tail_compares`）。
- 屏幕折叠：`crates/zeroth-model/src/tools.rs` 的 `apply_tool_screen` 测试。
- 端到端：`scripts/smoke/phases/` 中运行中命令的相位（时钟行与窗口）。
