# `bash` 一族：命令、会话与它们的四个伴随工具

`bash` 在一个**自己的终端**里跑命令，返回时命令要么已退出、要么停下来等输入、
要么 `wait` 秒数用完；还在跑的会变成一个**会话**，由 `bashsend` / `bashwait` /
`bashkill` / `bashlist` 继续照看。模型侧的形状在
`crates/zeroth-tools-bash/src/lib.rs`，进程机制在 `crates/zeroth-runtime`，
后台登记与通知在 `crates/zeroth-runtime/src/background.rs`，界面交接在
`docs/tools/background.md`。

四个伴随工具默认**不在**首轮的工具数组里（`is_deferred_tool`）：只有当场上有会话
时（`bash` 留下一个、用户 Ctrl+B 交接、后台任务在跑），内核的
`promote_session_companions` 才把 `bashsend/bashwait/bashkill/bashlist` 加进下一次
请求——串行与并行两条执行路径都做这件事。没有会话时，模型看不见这四个工具，也就
不会拿它们去猜一个不存在的 id。

## `bash`

```json
{"command": "...", "wait": 120, "description": "Start the dev server"}
```

- **自己的终端**（PTY、新会话、`setsid`）：于是 `sudo` 的密码提示、`git` 的
  编辑器提示、`npm` 的进度条都是可回答/可折叠的，而不是把输出搅成一行。拿不到
  终端时（非 Unix、没有 `setsid` 也没有 helper、没有可挂会话的登记表）退回管道，
  帧完全一样。
- **`wait`**（秒，缺省 120，上限 600）：到点就**返回**，不杀命令。仍在跑 → 它变成
  会话，结果里说明「命令还在跑，它是会话 `bashN`」。`wait: 0` 立即在后台启动。
  旧的 `run_in_background` 与结尾的 `&` 仍然认。
- **裸 `sleep` 被拒绝**，只要场上还有会话：它烧掉一整轮却什么也不告诉模型；
  错误文本会列出会话 id，并点名 `bashwait`。带真实工作的 `sleep 2 && curl …`
  不受影响（`only_a_pure_sleep_counts_as_a_poll`）。
- **输出两端都保留**：`HeadTail` 按 64 KiB 封顶（头 ¼、尾 ¾，中间标出丢了多少），
  长输出的开头（构建错误的第一行）与结尾（测试结果）都在。
- **运行中的单元格**：输出按行折叠（`\r` 重画的进度条只留最终状态、颜色转义剥掉），
  每 50 ms 把新结束的行追加、未结束的行原位重画（`ToolProgress::Screen`）。
- **Ctrl+B**：用户把还没结束的命令交到后台 → 结果文本明确说「用户在后台接手了，
  它没失败」，并劝模型不要重跑、不要反复读日志。命令启动前按下的 Ctrl+B 会被清掉，
  免得立刻命中下一条命令；子代理的执行器不动这个锁存。

## `bashsend`

```json
{"session_id": "bash1", "input": "y<Enter>"}
```

往运行中的会话里打字，并返回它印出来的回答（终端回显 + 命令输出）。按一次填一个
提示，以 `<Enter>` 结尾；其余按键用尖括号写：`<Tab> <Esc> <BS> <Up> <C-c> <C-d>`
……全屏程序里每个键即时生效，敲单个 `q` 而不是 `q<Enter>`。时间预算内没有新输出
也会返回当前屏幕，并注明仍在等待。**绝不要**替用户猜密码：没给过的密码就问用户。

## `bashwait`

```json
{"session_id": "bash1", "wait": 300}
```

等到**有新输出或命令退出**才返回——这就是它比 `sleep` 好的地方：快且准确。等待
超时返回已有输出并说明仍在跑；`wait: 0` 只看一眼。

## `bashkill`

停止会话，并报告它停在哪里（最后几行输出）。宽限期 `KILL_GRACE`（2 s）先让命令
自己收尾（半句 SIGTERM），之后才强杀整个进程组（`kill_reaps_a_backgrounded_
grandchild_via_the_process_group`）。

## `bashlist`

每个正在跑的会话：id、命令、跑了多久、是否在等输入。`/compact` 或 `/resume`
之后丢了 id 的模型可以据此找回，而不是猜。

## 一次退出只通知一次

会话结束时，**最终输出**只会送达一份：要么作为 `bashwait`/`bashsend` 的返回，
要么作为一条完成通知。两者同时在等时只交付一个，另一个被撤回。不在场的会话 id
会得到一句如实的说明：已经不跑了（它怎么结束的、最终输出是否已经报告过、是否属于
别的对话/子代理），并列出此刻在跑的会话——「已报告或从未存在」会让模型去找一份
它从没见过的输出（`unknown_session_text` 的注释与测试）。

## 测试对应

- 工具形状与裸 `sleep` 拒绝：`crates/zeroth-tools-bash/src/lib.rs`
  （`only_a_pure_sleep_counts_as_a_poll`）。
- 启动、退出码、杀死进程组、通知去重：`crates/zeroth-runtime/src/background/tests.rs`
  （`launch_streams_started_output_and_a_clean_exit`、
  `a_nonzero_exit_reports_its_code`、`kill_stops_the_task_and_reports_killed`、
  `kill_reaps_a_backgrounded_grandchild_via_the_process_group`、
  `a_kill_reaches_a_sessions_jobs_where_pkill_cannot_name_sessions`、
  `posted_notices_are_taken_once_in_order`）。
- 日志文件权限：`a_tasks_output_file_is_owner_only`。
- 伴随工具的下发：`crates/zeroth-kernel/src/backend/tests.rs`
  （`a_call_that_leaves_a_session_promotes_the_bash_companions`、
  `promoted_companions_land_in_the_next_tools_array`）。
- 端到端：`scripts/smoke/phases/019-shell.sh`、`024-shellqueue.sh`、
  `043-bgkill.sh`、`105-bgflow.sh`。
