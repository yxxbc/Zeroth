# 回合进行中还能说话：转向与排队

一轮模型回复跑到一半，用户敲了字。有两种用途，走两条互不干扰的通道：

- **转向（steering）**——`Enter`：这条消息交给**正在跑的这个回合**，模型在下一轮
  工具结果之后读到它。
- **排队（follow-up）**——`Tab`：这条消息**另起一个回合**，等当前回合结束再跑。

队列本身是一个 `VecDeque<QueuedTurn>`（`crates/zeroth-app/src/app/queue.rs`）；
转向的跨线程部分在 `crates/zeroth-state/src/steer.rs`（`SteerQueue`），因为
agent 循环跑在自己的线程上；界面上两者都显示在输入框上方，形态一致。

## 转向

1. 回合在流式、且**可以转向**时，`Enter` 走 `steer_draft`：文本记入 ↑ 历史，
   放进应用侧的镜像 `App::steered`，同时压进共享的 `SteerQueue`。
2. agent 循环在**每个轮次开头**（上一轮工具结果已经进上下文）调一次
   `SteerQueue::take`，得到全部待投递消息；位置决定语义：新消息在工具结果之后，
   模型能据此调整下一步。
3. 模型真的收到之后，后端发 `StreamEvent::Steered`，界面把它落成一条**真正的用户
   消息**：先冲刷此前流式出来的助手文本（不变式 4），气泡落在正确的位置，输入框
   上方那一行消失，文字计入本回合的 `↑`。

**哪些回合不能转向**：`!` shell 回合（那边没有对话在等消息）和 `/compact` 回合
（请求是针对固定交接提示词的，塞进用户消息会弄坏摘要）。这两种照旧排队成后续
回合。

**哪些草稿不能转向**：shell 模式下的 `!` 命令（始终本地、独立成回合），以及带
**Ctrl+V 附件**的草稿——转向走的注入通道是纯文本，图片需要真实回合启动时打开的
图片通道。两者都转交排队。

**回合结束却没来取**（模型直接给了最终答案）：等待中的文本成为**下一回合**——
一个批次放到后续队列的**队首**，排在本来就打算晚点跑的 `Tab` 项之前。没有等待项
时什么也不造。

`Ctrl+B` / Esc 结束等待与转向无关；Esc 的两种中断见 `docs/input/interrupt.md`。

## 排队

`QueuedTurn` 只有两种变体：

| 变体 | 谁产生 | 派发 |
| --- | --- | --- |
| `Messages { texts, images }` | 空闲时的提交（检查点快照未落地时）、`Enter`/`Tab` 在回合中 | 作为一个回合发给模型，批次内以换行拼接 |
| `Shell(command)` | shell 模式的草稿（`!…`） | 作为**单独**回合在本地执行 |

- `Enter` 追加到当前正在攒的 `Messages` 批次（连续回车 = 下一个回合里一起发）；
  **`Tab` 另起一批**，于是它在已排队项之后独立成为一个回合。
- `!` 命令**绝不**与相邻文本合并——下一条回车文本自然另起批次。
- 每回合结束只取**队首**一项（`drain_next_batch`）；批次里的图片路径在派发时走
  图片通道。
- `Alt+Up` 把**最后**一个批次拉回输入区成为可编辑草稿（文本按换行拼回、图片重新
  挂上、`!` 命令回到 shell 模式）；转向消息也用它撤回，由应用侧镜像与共享队列
  协调——尚未投递的才能收回。
- `/clear` 在回合中会清空积压（连同转向镜像）。
- 队列本身**没有上限**，界面上以输入框上方的行数呈现；行进滚动区（放不下时尾随，
  见 `docs/ui/view-flow.md`）。

## 与其它功能的关系

- 排队消息进入回合的方式与任何用户消息相同：记入历史、写 rollout、计入用量。
- 恢复会话（`/resume`）时积压的队列不跟着回来：它是本进程的待办，不是对话的一部分
  ——但 `tab` 项的文本已经记进 ↑ 历史，那些会跨会话保留（`docs/input/input-history.md`）。
- 转向的机制对子代理同样存在：agent 会话视图里 `Tab` 排给**那个**代理，`Enter`
  在它运行中时转向它；主会话的队列与它的队列互不相干（`docs/agents/agent-tool.md`）。

## 测试对应

- 队列与转向（纯应用逻辑）：`crates/zeroth-app/src/app/tests/queue.rs`
  （`tab_mid_turn_opens_a_new_follow_up_batch`、
  `drain_next_batch_takes_the_front_batch_in_order_and_empties`、
  `alt_up_pulls_only_the_last_batch_into_the_composer_for_editing`、
  `enter_mid_turn_hands_the_message_to_the_running_turn`、
  `consecutive_enters_steer_in_submission_order`、
  `the_turn_taking_a_message_turns_it_into_a_user_bubble`、
  `a_taken_message_finalises_the_reply_streamed_before_it`、
  `enter_during_a_shell_turn_still_queues_a_follow_up`、
  `a_bang_command_mid_turn_queues_as_a_standalone_shell_entry`）。
- 跨线程队列：`crates/zeroth-state/src/steer.rs`
  （`a_message_is_delivered_once`、`take_last_only_reclaims_an_undelivered_message`）。
- 端到端：`scripts/smoke/phases/012-queue.sh`、`013-queueint.sh`、
  `021-tabqueue.sh`、`024-shellqueue.sh`、`029-queueoverlay.sh`、`096-agentqueue.sh`、
  `097-unsteer.sh`、`162-restorequeue.sh`。
