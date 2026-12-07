# 代理的伴随工具：`agentsend` / `agentoutput` / `agentkill` / `agentlist`

这四个工具只属于**主代理**；子代理拿不到，幻觉调用会被可恢复地拒绝。它们都作用
在共享的 `AgentRegistry` 上，实现见 `crates/zeroth-kernel/src/agent_tools.rs`，
参数解析在 `crates/zeroth-tools/src/args.rs`。`agent` 本身的用法见
`docs/agents/agent-tool.md`。

## `agentsend`

给一个代理发消息。它**不启动新代理**：运行中的代理在下一步读完消息继续；已结束
的代理被恢复，用原上下文继续在后台跑，调用立刻返回。

- 用户亲手停掉的代理**不可恢复**（`... was stopped by the user ...`），要重做就
  新开一个；这条拒绝是有意的，停止是用户的决定。
- 正在停下（循环已取消、命令在宽限期内收尾）的代理最多等 10 秒，让它放开再续。
- 空消息直接拒绝：没有什么可说的，就不要叫醒它。

## `agentoutput`

取回代理的输出。`wait`（秒，缺省 0）是等待它稳定的时长：

- `0`：看一眼当前状态就返回，不等。
- 运行中且给了 `wait`：等它结束、超时、主代理被 Esc 取消，或用户按 Ctrl+B；
  等待期间代理新做的事逐行流进正在运行的单元格（`docs/agents/agent-progress.md`）。
- 已经结束：直接报告结果。

**一次回答只有一份通知。** 报告了某个运行的结局，就撤回/取消对应的完成通知，
避免同一件事在下一轮又以“通知”出现；等待中亲眼看到结束的同样算已读。若是更早
某次运行的通知一直没送达，报告会把它们作为“更早的回答”附在后面（带引子，最旧
在前）。被 Esc 取消的等待**不交付**任何东西，完成通知仍欠着，下一轮照常送达。

未知 id 的调用会列出当前有哪些代理，而不是只报“没有”。

## `agentkill`

停止一个运行中的代理，报告它停在哪里；对已经结束的代理什么也不做。用户从界面
恢复过的代理，对应的“又在跑”通知会被撤回——杀掉之后再收到它还在跑的通知没有
意义。第二次对残留行执行会清掉那一行（界面侧）。

## `agentlist`

列出每个代理：id、类型、状态（运行中/已结束/被用户停止）。没有参数。

## 测试对应

`crates/zeroth-kernel/src/agent_tools.rs` 的单元测试，按行为分：

- 投递与续跑：`agentsend_queues_into_a_running_agent`、
  `agentsend_resumes_a_settled_agent_through_the_launcher`、
  `agentsend_refuses_an_agent_the_user_stopped`、
  `agentsend_waits_for_a_stopping_agent_to_let_go`。
- 等待与中断：`a_waiting_agentoutput_reports_the_settle_and_owes_no_notice`、
  `ctrl_b_ends_a_wait_with_the_agent_running_on`、
  `a_cancelled_wait_leaves_the_completion_notice_owed`。
- 通知去重：`a_report_that_beats_the_notice_cancels_it`、
  `a_report_takes_back_a_notice_the_lead_has_not_read`、
  `a_report_carries_an_earlier_runs_unread_answer_after_its_own`。
- 停止与名单：`agentkill_stops_a_running_agent_and_reports_where_it_got_to`、
  `agentkill_on_a_settled_agent_stops_nothing`、`agentlist_names_every_agent`。
