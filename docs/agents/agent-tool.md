# `agent` 工具：子代理

状态：**行为规格**。工具在 `crates/zeroth-tools/src/specs.rs`（`agent_spec`），
循环在 `crates/zeroth-kernel/src/agent.rs`，启动与执行在
`crates/zeroth-kernel/src/backend/agents.rs`，花名册与会话视图在
`crates/zeroth-app/src/app/agent.rs` 与 `crates/zeroth-ui` 的 agent 视图里。
类型定义本身见 `docs/agents/subagents.md`，伴随工具见 `docs/agents/agent-tools.md`。

## 一次调用启动什么

参数只有四个：`description`（3–5 个词，给花名册和通知用）、`prompt`、可选的
`subagent_type`（缺省 `general-purpose`）、可选的 `run_in_background`（缺省
`true`）。

启动的是**一条新的对话**，不是主对话的副本：

- 它的上下文从零开始，系统提示词按类型拼装（定义的正文替换人设、可选的
  `model:` 改用它钉住的模型，再叠一段 `<system-reminder>` 说明可用工具）；
- 它和主代理共享**工作目录**、技能注册表、secrets 接缝和后台注册表；
- **不能嵌套**：`agent` 工具不提供给子代理，幻觉出来的调用以可恢复错误拒绝
  （`agents cannot launch further agents`）；
- **不能碰别的代理**：`agentsend`/`agentoutput`/`agentkill`/`agentlist` 是主
  代理专属，子代理里调用一律拒绝（`agents cannot message, wait on or stop
  other agents`）。

工具集由定义决定。白名单不只在“给模型看哪些 spec”处生效，还在**执行处**再查
一次：模型可以命名一个从未给过它的工具，那条调用仍会被拒绝并说明是哪个类型
少了它（`subagents::withheld_tool_message`，测试
`a_subagents_tool_set_follows_its_types_allowlist`）。

## 并发、后台与通知

同一条消息里的多个 `agent` 调用**并发**启动；`run_in_background` 缺省为真，
调用立刻返回 agent id，完成时给主代理一条通知。设成假则本轮等待结果，结果就是
该工具的输出。

一个已完成的代理**保留上下文**：`agentsend` 继续它，而不是新开一个。运行中的
代理在下一步读取消息；已完成的被恢复并继续在后台跑。

- `agentoutput`：等待并取回一次运行的结果；已经由它报告过的完成通知不会再
  重复出现。
- `agentlist`：花名册（id、类型、状态）。
- `agentkill`：停止；第二次清掉残留的行。
- 通知不会打断正在进行的回合；它们作为工具结果/系统提醒送达。

## 权限与钩子

子代理的每一次普通工具调用都走**和主代理相同的权限门**：同一个
`approve_call_in`，提示里带上是哪个 `agent_type` 在发问；`auto` 模式下交同一个
分类器；`PreToolUse` 钩子照常生效（包括 `permissionDecision: ask` 覆盖常设规则）。
后台 shell 由 `BgOrigin { agent_id, agent_type }` 标记，`Ctrl+B` 的锁存因此仍归
启动它的那个代理。

子代理的请求**不计入**主代理的 `--max-turns` 预算：预算只花在 lead 的模型回复
上（`RoundBudget` 的注释与测试）。

## 会话视图

- 内联模式下在 composer 上按 `↓` 打开花名册（`● main` 加每个可见代理；全屏模式
  走会话栏）；再次 `↓` 回到上次选中的那一行；`↑/↓` 移动，
  `Enter` 进入该代理的会话视图（`● main` 是返回主会话）。
- 视图里输入的文字发给**这个**代理：运行中的在下一轮边界收到（排队/steer），
  已完成的则恢复它的会话；`Tab` 排入该代理的队列，不会误排到主会话。
- `Esc`（composer 为空时）离开视图回到主会话；离开不影响主回合。
- 视图里显示该代理自己的流式内容、推理、工具单元格、连接故障与上下文计量，
  以及它的 `from the {type} agent` 来源标记。
- `x` 停止正在看的代理；已完成的代理行会停留到被清掉或回合结束。

## 测试对应

- 花名册与视图：`crates/zeroth-app/src/app/tests/agent.rs`
  （`a_group_batch_fills_the_roster_and_the_live_cell`、
  `enter_opens_an_agent_and_the_composer_chats_with_it`、
  `enter_on_main_from_an_agent_view_goes_back_to_the_main_session`、
  `x_stops_an_agent_and_a_second_x_drops_the_lingering_row`、
  `a_session_view_shows_the_viewed_agents_connection_trouble`）。
- 工具集与简报：`crates/zeroth-kernel/src/backend/tests.rs`
  （`a_subagents_tool_set_follows_its_types_allowlist`、
  `a_types_briefing_follows_its_tools_allowlist`）。
- 白名单的解析与用例：`crates/zeroth-kernel/src/subagents.rs`。
- 循环本身（拒绝、钩子、预算、并行批）：`crates/zeroth-kernel/src/agent/tests.rs`。
