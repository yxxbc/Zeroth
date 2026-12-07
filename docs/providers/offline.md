# 断网与重试：等待，而不是失败

请求失败分两种，策略完全不同：**主机连不上**就等（无限、低成本，网络回来几秒内
接上）；**主机应答了但应答不行**（或传输中途断掉）就走有界重试。规则全在
`crates/zeroth-providers/src/retry.rs`（`next_step` 一个纯函数），驱动循环
`run_stream` / `run_attempts` 对 `attempt` 与 `sleep` 泛型，所以整条策略可以在没有
网络的测试里跑。界面显示在 `crates/zeroth-ui/src/ui/offline.rs`（断网行）与
状态行的 `retrying n/max` 子句。

## 错误的分类

| 错误 | 类别 | 处理 |
| --- | --- | --- |
| 传输层失败（连接被重置、读写出错） | Broken | 有界重试（即使已经输出过内容） |
| 主机无路由 / DNS 失败 | NoRoute(host) | **等待**，不计入重试预算 |
| `408` / `429` / `500` / `502` / `503` / `504` | Flaky | 有界重试（只在这轮**还没输出过**内容时） |
| 其余 `4xx`（鉴权/未找到/坏请求）、解码失败 | Hopeless | 直接报错 |
| 用户取消（Esc / 退出） | Cancelled | 静默停下，永不重试 |
| 提供方在回复途中自己报告的错误 | — | 直接报出，不重发 |

## 有界重试

- 预算来自 `/settings` 的 **Error retry**（缺省 3，可选 0/1/2/3/5/10；`0` 关闭
  重试，出错立刻报）。状态行随之显示 `retrying {n}/{max}`。
- 退避从 500 ms 开始、每次翻倍、封顶 8 s：500 ms、1 s、2 s、4 s、8 s……
  等待是**可取消的**——Esc 立刻结束等待。
- **已经输出过内容**的尝试只在“连接中途断掉”（Broken）时重发；重发前先播报
  `Retrying`，它**作废**上次尝试的输出，每个消费者在下一片内容到达前收回自己
  展示的东西。于是屏幕与上下文里都不会出现重复的半截。
  Flaky 的尝试一旦输出过内容就不再重发（重来会重复字节）。
- 提供方在流中自己报的错误（`LlmError::Api` 带非瞬态状态、解码失败）不走重试。

## 断网：等，不花预算

`AwaitConnection` 是一个更容易让人误解的状态：它不是错误，也不是重试。

- 等待 1 s、2 s、4 s，之后固定 5 s（`OFFLINE_BACKOFF_CAP`）——**故意很短**：
  一次失败的连接几乎不花成本，断网期间每 5 秒试一次，网络恢复后这一轮几秒内接上。
- **不计入** `retried` 预算：一个连不上的主机不该花掉留给“应答很糟”的主机的
  次数。它在 `attempts.unreachable` 上单独计数，主机一旦有过任何应答就清零
  （哪怕应答是错误）。
- 只有在这轮**什么都没输出过**时才会等——读过内容之后重发会重复。
- 永不放弃：这是 `unreachable` 与 `retried` 分开计数的全部意义。退出靠 Esc。
- 界面：状态行下方出现

  ```text
  ⎿ ⣤⣀⣀⣀⣀⣀⣀⣀ No connection to api.example.com — trying again · 3 attempts
  ```

  主机名点亮成警告琥珀色，其余暗色；句子在自己那一列内折行（主机名再长也不
  截断尾部）；涟漪随帧跳动。第一次断连就立刻显示（没有“等几秒再说”），这样
  拔出网线的人马上知道发生了什么。连接恢复、或收到任何回答，这一行立刻消失。

## 与回合循环的关系

- 智能体的工具循环直接用 `run_attempts`（它不发送终止事件）：一轮成功但请求了
  工具调用**不是**终点，只有真正的答复/错误才是。终止事件（`StreamDone` /
  `Error`）由 `run_stream` 负责。
- 中断（Esc）在尝试中、退避中、等连接中都能生效：取消返回
  `AttemptResult::Cancelled`，循环不发送任何终止事件，由回合的中断路径提交提示
  （`docs/input/interrupt.md`）。
- 压缩回合也用同一条策略（`crates/zeroth-kernel/src/compact_retry.rs` 另记被丢弃
  的区间），失败时旧上下文原封不动。

## 测试对应

`crates/zeroth-providers/src/retry.rs`：

- 分类：`transport_and_unreachable_failures_are_retryable`、
  `transient_statuses_are_retryable`、`client_errors_and_non_transport_failures_are_not`。
- 退避：`the_retry_backoff_doubles_and_caps`、`the_offline_backoff_doubles_to_a_low_cap`
  （`BACKOFF_BASE` 500 ms、`BACKOFF_CAP` 8 s）。
- 断网：`an_unreachable_host_is_waited_for_not_charged_a_retry`、
  `the_wait_for_a_connection_is_unbounded`。
- 输出过后：`a_connection_lost_after_content_streamed_is_surfaced`、
  `a_reply_whose_connection_dropped_is_restarted`、
  `restarting_a_dropped_reply_spends_the_bounded_budget`、
  `a_failure_the_provider_reported_mid_reply_is_surfaced`。
- 驱动：`a_clean_attempt_sends_stream_done_once`、
  `a_content_free_failure_retries_then_succeeds`、`exhausting_the_retries_surfaces_the_error`。

界面：`crates/zeroth-ui/src/ui/tests/offline.rs`
（`the_row_hangs_in_the_gutter_with_the_ripple_the_host_and_the_count`、
`the_text_wraps_under_its_own_column_and_never_past_the_width`、
`the_host_is_lit_in_amber_and_the_rest_of_the_row_is_dim`、
`every_frame_keeps_one_width_so_the_text_never_jitters`、
`an_agent_views_row_is_the_viewed_agents_not_the_main_turns`）。
