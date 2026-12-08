# 自动化行：`/loop`、`/goal` 与武装的定时唤醒

输入框上方（状态行下）会有一行，只在**真的有东西在跑**时出现：

```text
  ⎿  ⟳ 循环 · 下次唤醒 4m 39s · 第 1/50 轮 · 每 5m
```

```text
  ⎿  ◎ 目标 · 第 3/20 轮
```

```text
  ⎿  ⏱ 唤醒 · 下次唤醒 9m 58s
```

这一行存在的原因很具体：**前端以前什么都不显示**。一个五十分钟后才唤醒的会话、
一个空闲会话、一个刚被取消的会话，在屏幕上一模一样（用户报告）。看不见的自动化，
用户没法信任——而"取消"只有在"已武装"本身可见之后才谈得上看得懂。

实现：状态在 `crates/zeroth-app/src/app/looping.rs` 的 `ScheduleStatus`，
绘制在 `crates/zeroth-ui/src/ui/schedule.rs`，时钟在 `src/tui/view.rs`。

## 三种自动化

| 来源 | 行首 | 内容 |
| --- | --- | --- |
| `/loop every 5m <prompt>` | `⟳ 循环` | 倒计时 · 第 n/50 轮 · 每 5m |
| `/loop`（dynamic / autonomous） | `⟳ 循环` | 倒计时（没武装时写"等待下次唤醒"）· 第 n/50 轮 |
| 直接调 `schedule_wakeup`（没有 `/loop`） | `⏱ 唤醒` | 倒计时 |
| `/goal <objective>` | `◎ 目标` | 第 n/20 轮 |

- **倒计时**是离下一次唤醒还有多久，来自会话的 `loop_deadline`。
- **轮次**：`/loop` 的 `rounds` 在派发**之前**自增，所以正在跑的这一轮就是
  `rounds`——不是 `rounds + 1`（第一轮曾经会显示成第 2 轮）。
- **目标从不带倒计时**：目标没有自己的定时器，把上一轮的残留值安到它头上就是撒谎。
- **单次唤醒**（`schedule_wakeup` 没有 `/loop`）也单独显示：它同样是定时器，
  同样需要看得见。

## 时钟与刷新

`ScheduleStatus` 是**纯数据**，只有倒计时需要"现在"。边界每帧算一次剩余时间交给它，
和 `set_status_times` 把回合时钟交给状态行是同一条路：

- UI 不持有时钟，测试可以把任意时刻塞进去；
- `App::refresh_schedule_view` 每次都从 `active_loop`/`active_goal` **重新派生**，
  所以不存在"第二份状态"要同步——取消之后下一帧自然就没了。

武装了定时器时，绘制 tick 每 **500 ms** 再要一帧（`SCHEDULE_FRAME_INTERVAL`）：
倒计时按秒走，不能靠"下一帧恰好什么时候来"。没有定时器的空闲会话仍然睡到有事件
为止——这条不破坏"空闲不空转"的约定。

## 取消

取消是模型调 `schedule_wakeup` 且 `stop: true`（`/loop off` 也行）：

1. 会话清掉 `active_loop` 与 `loop_deadline`；
2. 弹一条 toast（`Loop stopped`）；
3. 下一帧 `refresh_schedule_view(None)`，整行消失、预留的一行也还回去。

`stop` 只作用于 loop——`/goal` 是用户的所有物，只有 `/goal off` 或轮次上限能停它。

## 排版

- 一行，超宽从**右**往左截断补 `…`：倒计时排在最前，因为它是这一行存在的理由；
  截断时先失去的是 `每 5m`，然后是 `第 n/50 轮`。
- 标签（`⟳ 循环`）用强调色，其余是 dim，`·` 分隔用第三种更暗的色。
- 只存在于**实时区域**：不进回滚缓冲、Ctrl+O、rollout。一个结束的循环不会在历史里
  留下一个冻住的倒计时。
- 与任务清单、提示行共用状态行下面那一组行：`hang_rows` 把它们一起算进预留高度，
  所以输入框不会因为一次唤醒跳一下。

## 测试对应

- 状态派生：`crates/zeroth-app/src/app/tests/looping.rs`
  （`nothing_scheduled_means_nothing_to_show`、
  `an_armed_loop_carries_the_countdown_the_round_and_the_interval`、
  `a_goal_never_borrows_a_countdown`、
  `a_bare_wakeup_is_not_dropped`、
  `cancelling_the_loop_clears_the_row_on_the_next_frame`、
  `a_finished_round_keeps_the_row_alive_until_the_loop_ends`）。
- 绘制：`crates/zeroth-ui/src/ui/tests/schedule.rs`
  （`a_fixed_loop_names_its_interval_the_countdown_and_the_round`、
  `a_loop_without_an_armed_timer_says_it_is_waiting`、
  `the_first_round_reads_one_not_two`、
  `a_goal_shows_its_round_and_never_a_countdown`、
  `a_bare_wakeup_without_a_loop_is_shown_on_its_own`、
  `a_narrow_terminal_keeps_the_countdown_and_drops_the_round`、
  `the_row_is_dim_and_its_tag_is_lit`、
  `the_row_takes_one_line_from_the_strip`）。
- 端到端：`scripts/smoke/phases/168-schedule.sh`——`/loop 90s` 后行出现（标签、倒计时、
  轮次、间隔），2.5 秒后倒计时的秒数**必须变小**（证明空闲等待时条带仍在重绘），
  `/loop off` 之后整行连同预留的一行一起消失。
