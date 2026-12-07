# 读/搜批次折叠成一行

非 verbose（默认）的工具视图里，**连续**的只读调用——`read`、`grep`/`rg`/`find`、
`ls`/`tree`/`du`、以及只做读取的 `Bash`——不各占一个单元格，而是并成一行。运行中
读 `● Reading 2 files, listing 1 directory…`，批次结束后变成
`Read 2 files, listed 1 directory (ctrl+o to expand)`。模型侧的状态、结果与审批完全
不变：这只是**对话显示**的折叠，Ctrl+O 里每次调用依旧完整。

分组由**历史**决定（`crates/zeroth-app/src/app/tool_group.rs` 的 `group_run`），
和并行的 MCP 批次同一条路径——于是恢复回滚区、任何一次重绘都得到同一结果。

## 谁进组

`group_kind` 是唯一的判定：

| 调用 | 结果 |
| --- | --- |
| `Read`（非图片） | Read |
| `Grep` | Search |
| `Glob` | List |
| `Bash`，`read_kind` 认出是读/搜/列目录 | 对应类别 |
| `Write`/`Edit`，路径在 scratchpad 里 | ScratchpadEdit（带 `+A -D`） |
| 其余 | 不分组 |

绝不入组：

- `!` 用户 shell（那是用户的东西，不该被系统折叠）；
- 后台运行（`wait: 0` 或 `run_in_background`）——它的单元格代表一个还活着的进程；
- **图片 read**——它的单元格就是图片本身，折进一行就什么都不剩；
- 被拒绝、被中断、失败的调用；真实的执行错误保留可见的单元格。唯一例外是
  grep/rg 的“没有匹配”退出码——那是成功的一种。

## 运行中的组

- 圆点在组没结束前一直闪，**两次调用之间也一样**（下一步很可能还是读）。
- 下方 `⎿` 提示行显示当前调用在做什么，每条值至少占 700 ms
  （`GROUP_HINT_HOLD`）：一批并行读几毫秒就结束，不然这行只会闪出最后一条。
- 计数来自历史里已解析的成员**加**还没解析的草稿/队列（`leading_group_calls`）：
  模型宣布整批时，行数当场就对了，而不是逐个落定才涨。

## 结束与重开

一条不属于组的调用到来（提权、后台、思考、任务、钩子有自己单元格时……）就把组
闭上，提交成一条**无圆点、dim** 的既成事实行——已经跑完的事，不该再闪。组里的
“思考”块也随之只留这一行；组外的思考保留自己的行。Ctrl+O 展开能看见其中每一次
调用。

回合结束（`Summary` 落地）后，**每一轮工具各自再收一层**：连续的一段工具调用并成
一行 `⎿ Ran N tools · Ns · ctrl+o to expand`（C11，`docs/ui/redesign.md` §1.3.4）。
一个回合常有多轮（想一下、说一句旁白、调工具、再想、再调），旁白不能进折叠行，
所以按轮收：旁白留在原位，每轮工具收成自己的一行，最终答复跟在最后一行下面——
这是“工作完之后只剩旁白、回执与答复”的形状。inline 模式下
已经写进 scrollback 的组行不会被迫改回（scrollback 不可变），只有下一次重建
（缩放、`/clear`、`/resume`）才按这个形状重画；全屏模式每帧重建，回合结束的下一帧
就折叠。

`/settings` 的 **Verbose**（或 `ZEROTH_VERBOSE`）打开后整个机制关闭：每个调用
自己一个单元格。切换会立即重排——**已经在跑**的组持有的读取被重建，反之已提交的
连续读取会成为新组。

## 一行字怎么排

子句顺序固定：**先写后读**——scratchpad 编辑、搜索、读、列目录。动词随状态变
（`Searching for` / `Searched for`，`Reading` / `Read`）；数量超过一用复数；数字
加粗；scratchpad 编辑后面跟暗色的 `+55 -2`（一侧为 0 就省略）。未跑完的 `write`
用草稿（没有就用参数）预测新增行数；`edit` 不预测——只有执行才知道 diff。

宽度不够时先牺牲 `(ctrl+o to expand)` 提示，再把子句整体截成 `…`（截断的数字会读成
另一个数，所以整句截，不切数字）。窄终端下列表顺序换来的是“永远看得见还有更多”。

## 测试对应

模型侧（`crates/zeroth-app/src/app/tests/tool_group.rs`）：
`reads_and_read_only_commands_share_a_group`、
`other_calls_stay_in_cells_of_their_own`、`an_image_read_keeps_its_cell_for_the_picture`、
`a_launch_into_the_background_never_joins`、
`the_users_own_shell_command_is_never_grouped`、
`a_search_that_found_nothing_may_group_but_a_failed_read_may_not`、
`refused_interrupted_and_backgrounded_reads_keep_their_cells`、
`counts_treat_a_file_once_and_summons_every_search_and_listing`、
`a_scratchpad_write_or_edit_joins_as_an_edit`。

绘制（`crates/zeroth-ui/src/ui/tests/tool_group.rs`）：
`a_settled_group_is_one_dim_bullet_less_line_in_the_references_clause_order`、
`the_clauses_count_in_the_plural_and_the_counts_stand_out`、
`the_thoughts_a_group_held_leave_only_its_line`、
`a_narrow_terminal_drops_the_hint_before_it_cuts_the_clauses`、
`the_conversation_collapses_a_run_of_reads_unless_verbose`、
`a_call_that_is_not_a_read_keeps_its_cell_between_two_groups`、
`the_live_cell_counts_the_held_and_the_running_reads_under_a_blinking_bullet`、
`a_parallel_batch_shows_its_first_calls_value_first_then_the_next`。

端到端：`scripts/smoke/phases/` 中工具组与 `ctrl+o` 展开的相位。
