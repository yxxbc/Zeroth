# 提示行：等一会儿才出现的一行 `⎿ Tip: …`

轮次跑过几秒之后，状态行下方会浮出一行暗色提示：

```text
⣤⣀⣀⣀⣀⣀⣀⣀ Working… (5s · ↓ 120 tokens · esc to interrupt)
  ⎿  Tip: Press ctrl+o to see the whole transcript and every tool's output
```

它**只存在于实时区**：属于流式条带，随回合消失，从不进入回滚缓冲、Ctrl+O 或
rollout。纯逻辑（目录、时段、`tips.json`）在 `crates/zeroth-model/src/tips.rs`，
选择在 `crates/zeroth-app/src/app/tips.rs`，绘制在 `crates/zeroth-ui/src/ui/tips.rs`。

## 什么时候出现、什么时候换

- **3 秒**后浮出（`TIP_DELAY`）：答得快的轮次不该闪一下提示。三秒与 Ctrl+B 提示
  等的“几秒钟”同一节奏。
- 每 **3 分钟**换下一条（`TIP_ROTATION`），从它出现的那一刻算起：多数轮次在第一个
  时段内就结束，所以用户看到的多是下一轮换上的新提示；跑得久的 agentic 轮次每几分钟
  换一条——慢到不把视线从上方正在流出的回复上拉走（动词本身 30 秒动一次）。

## 什么情况下不显示

依次检查，任何一条不满足就整行不出现（也**不预留行**——`hang_rows` 与绘制出自
同一个答案）：

- 目录还没有被播种（`tip_cursor` 为空）；
- `/settings` 的 **Show tips** 关闭（`ZEROTH_TIPS=0` 只对本次运行生效）；
- 状态行不是主会话的（`!` shell 没有状态行；agent 会话视图显示子代理自己的行）；
- 任务清单占着这一槽（`docs/tools/task-tools.md`）；
- 连接断了（`No connection to …` 会与它抢同一行，`docs/providers/offline.md`）；
- 有条带被遮住：内联模态替换实时区，或 overlay 盖在上面——画了也看不见，白花
  一条提示。

## 目录里写什么

32 条一句话提示，顺序即行走顺序，从 `?` 开始（它带出其余所有按键），各类交错让
相邻两条不一样。规则：

- 每条点出**真实存在**的按键、命令或命令行形式，按键按 `?` 面板的写法
  （`ctrl+o`、`shift+tab`、`alt+↑`）；
- **不解释常驻的界面元素**：`ctrl+o`、`shift+tab`、`ctrl+t` 已经在它们起作用的地方
  标出来了，再转提示只是重复屏幕上的字；提示是给“不知道就不存在”的功能的；
- 每条在 80 列内只占一行（测试断言），且只提调色板里列出的 `/commands`。

## 持久化

`{config_home}/tips.json`（按用户，与 `update.json` 同类）：记住 **Show tips** 开关
与目录走到哪儿了（游标）。缺文件或损坏 → 按“开、从第一条开始”读；部分内容只覆盖
它写了的键，其余取默认。

## 排版

整行暗色，内容 `  ⎿  Tip: {tip}`，与工具输出同一个缩进槽（续行与标签左对齐）。
终端窄到一行放不下时在槽内折行；80 列下目录保证只占一行。

## 测试对应

- 时段与游标：`crates/zeroth-model/src/tips.rs`
  （`a_tip_waits_a_few_seconds_and_stays_three_minutes`、
  `no_slot_is_open_before_the_delay`、
  `the_first_slot_opens_at_the_delay_and_the_next_one_rotation_later`、
  `a_cursor_past_the_end_of_the_catalog_wraps`、
  `the_walk_opens_on_the_tip_that_leads_to_the_others`、
  `the_catalog_has_no_blank_duplicate_or_full_stopped_tips`）。
- 文件：`a_missing_or_corrupt_tips_file_reads_as_on_from_the_first_tip`、
  `a_partial_tips_file_keeps_the_defaults_it_does_not_name`。
- 绘制与让位：`crates/zeroth-ui/src/ui/tests/tips.rs`
  （`the_tip_hangs_in_the_gutter_behind_its_label`、`the_tip_is_dim_throughout`、
  `a_tip_too_wide_for_the_terminal_wraps_under_the_gutter`、
  `every_tip_fits_one_row_at_eighty_columns`、
  `the_checklist_takes_the_slot_from_the_tip`、
  `before_the_delay_the_strip_is_the_status_alone`）。
