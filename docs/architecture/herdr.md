# herdr：让复用器的侧栏知道 agent 在干什么

herdr 是给编码 agent 用的终端复用器：每个窗格里的 agent 在侧栏显示成**忙碌**、
**被阻塞**（等你答复）、**完成**（还没看）或**空闲**，需要你时或完成时通知你。
它自带一套靠读屏幕猜 agent 的规则；其它 agent 可以**自己上报**。zeroth 走的就是
上报这条路——本页是那份协议在 zeroth 里的实现，以及还没做的部分。

代码分层（全在 `crates/zeroth-host/src/herdr/`，边界在 `src/tui/herdr.rs`）：

| 层 | 文件 | 只管 |
| --- | --- | --- |
| 状态模型 | `mod.rs` | `Activity`/`State`、窗格环境判定、把 `App` 读成一个值、文案 |
| 去重 | `tracker.rs` | 这个值和上次比变了没有；变了才给一份报告 |
| 协议 | `wire.rs` | 请求的 JSON、回复怎么判、`seq` 怎么涨 |
| 发送 | `worker.rs` | 一个后台线程写 socket，失败退避重试，退出时释放窗格 |

判定与拼装都是纯函数；只有 `worker` 碰时钟、线程和 socket，所以**事件循环永远不
会因为在等 herdr 而变慢**。

## 什么时候算在 herdr 里

`pane()` 从环境读三样：`HERDR` 必须**恰好是 `1`**（别的值听起来再像"开"也不是
herdr 设的）、`PANE_ID`、`SOCKET_PATH`。三样齐了才算；`ZEROTH_HERDR=0`（或
`false`/`no`/`off`）整体关闭。非 Unix 平台没有对应实现，直接不启用。

窗格标记**属于这个 TUI**：子进程的环境里会被剥掉（`zeroth-runtime` 的
`a_child_never_inherits_the_herdr_pane`）——否则嵌套的 agent 会把这个窗格"抢走"，
之后 herdr 丢掉 zeroth 的每一份报告。

## 三个状态怎么定

优先级：**阻塞 > 忙碌 > 空闲**。

| 状态 | 条件 |
| --- | --- |
| `blocked` | 开着权限询问、`AskUserQuestion` 或启动时的钩子审查页（压成一行 ≤80 字，标出在问什么）；或者上一个回合**失败**了，直到下一个回合开始、或那个会话离开屏幕 |
| `working` | 有回合在跑（回复、`!` 命令、压缩、后台通知引出的后续回合），或者还有子代理在干活 |
| `idle` | 其余（herdr 把它显示成"完成"，直到你去看过） |

失败只跟着它所在的会话走（`Activity.conversation` 是历史代数），切到别的会话
不会把它的红灯带过去。

## 报告的内容

- 状态词就是 herdr 的三个词：`idle` / `working` / `blocked`。
- `source` 恒为 `zeroth`（herdr 按 source 记每个窗格的序号水位），`agent` 为
  `zeroth`。
- **恢复命令**：`zeroth -r <session-id>`——herdr 的侧栏可以一键把 agent 叫回来，
  用的是这个会话自己的 id。id 含引号或控制字符、或命令不是普通路径时不带（宁可不
  提供，也不要给一条会跑错东西的命令）。
- `seq` 每份报告递增，必须高于 herdr 从这个窗格、这个 source 收到的任何一份；
  首份报告就带完整状态和恢复命令——herdr 先落状态再看恢复命令。
- 只在值变了时发；已经送到的报告按 keepalive 重发；**同一时刻只有一个请求在飞**
  （一次写一行、读一行，`REQUEST_TIMEOUT` 500 ms 兜底），排在后面的合并成最新的
  一份。
- 退出时释放窗格（`RELEASE_WAIT` 400 ms 上限），失败或断连也走同一条路。

## 为什么不用她的屏幕识别

herdr 自带的规则靠读屏幕认 agent：光标在不在、最后一行像不像提示符。zeroth 的
界面是**整屏重绘**的（`docs/ui/full-screen.md`），读屏幕得到的结论既慢又会抖；
上报是她说好的路，也更准——我们本来就知道自己是忙、是在等权限、还是刚失败。

## 还没做的（herdr 这边）

1. **`/hooks` 里显示上报状态**：目前 herdr 的连不上、被拒都只在内部重试，用户
   看不到。应当在 `/hooks` 或 `/context` 里加一行"herdr: reporting / unreachable"。
2. **多窗格串行**：同一进程开多个会话（多客户端，`docs/architecture/multi-client.md`）
   时每个会话都要有自己的 pane 标记；现在只有进程级的一份。
3. **协议版本**：herdr 的接口没有版本号，字段一变只能靠"回复不是 JSON 就当被拒"。
   等它有了版本再跟进；在那之前把请求形状集中在 `wire.rs`，改动只有一处。
4. **`seq` 的持久化**：进程重启后序号从 1 开始；herdr 目前按 source 记水位，重启
   会被当作新 agent。等 herdr 提供"这个 source 收过多少"再对齐。
5. **恢复命令的补全**：`-r <id>` 只在会话已经写盘之后才有；第一次上报时若还没有
   会话文件，报告里不带恢复命令——herdr 那边会显示"不能恢复"。等 herdr 支持更新
   一条已在显示的报告时改成后补。

## 测试对应

`crates/zeroth-host/src/herdr/tests.rs`：

- 状态词与 source：`the_states_are_herdrs_three_words`、
  `the_source_passes_herdrs_strictest_source_rule`。
- 窗格判定：`a_pane_is_found_from_its_three_variables`、`outside_herdr_there_is_no_pane`、
  `the_flag_must_say_exactly_one`、`a_blank_id_or_socket_is_no_pane`、
  `the_off_switch_hides_the_pane`、`the_pane_id_is_trimmed_and_kept_verbatim_otherwise`。
- 状态推导：`a_fresh_session_is_doing_nothing`、`every_kind_of_turn_counts_as_a_turn`、
  `a_turn_that_ended_is_no_longer_a_turn`、`a_permission_prompt_is_what_the_session_waits_on`、
  `a_file_prompt_names_the_file_as_the_screen_shows_it`、
  `a_session_prompt_names_the_program_it_types_into`。
- 发送：`each_report_goes_out_and_the_release_comes_last`、
  `reports_queued_behind_a_slow_send_collapse_to_the_newest`、
  `the_release_supersedes_a_report_still_waiting_to_go_out`、
  `dropping_the_reporter_releases_the_pane`、`a_release_waits_no_longer_than_it_is_told_to`、
  `an_unreachable_herdr_never_blocks_the_caller`、`a_refused_report_is_sent_again_soon`、
  `a_delivered_report_is_sent_again_on_the_keepalive`、`nothing_is_sent_before_the_first_report`。
- 安全：`a_symlink_to_a_socket_is_never_followed`、`a_plain_file_is_never_written_to`。
- 子进程不继承窗格：`crates/zeroth-runtime/src/subprocess.rs`
  （`a_child_never_inherits_the_herdr_pane`）。

三方适配的其它条目见 `docs/integrations/third-party.md`。
