#!/usr/bin/env bash
# smoke: tags=serial
# Phase 130 — the lead WORKS ITS AGENT: wait, follow up, wait, list

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# agent 工具（docs/agents/agent-tools.md）。`agent-follow-up` 演示启动一个
# 后台 agent，并像真实模型那样操作它：`agentoutput` 等待它，`agentsend` 用
# 一条后续消息恢复它**已完成**的会话，第二次等待报告该回答，`agentlist`
# 列出它——每个伴随调用都走真实执行器和真实注册表。断言每个单元展示执行器
# 报告的内容（帧、agent 在调用前说的话、调用摘要、后续消息到达的标记），
# 两个回答都**不会**再以完成通知的形式回来第二遍——等待已经报告过它们，
# 这是已观察到的落定——并且 agent 自己的会话视图把主 agent 的消息显示为两个
# 回答之间的气泡。随后用户在该视图里给 agent 发消息，主 agent 收到的回答
# 通知必须把用户的消息署名为用户本人（Ctrl+D 展示主 agent 读到的内容）。
SESSION="${S}_agentfollow"
launch "$SESSION" 120 50
submit "$SESSION" "send an agent a follow-up"
DEMO_PANE="$(wait_pane 60 "$SESSION" -F "$SETTLED_REPLY")" ||
	fail "the follow-up demo never finished its turn"
SETTLED_PANE="$(wait_settled 30 "$SESSION" -E "^$SUMMARY_RE")" ||
	fail "the follow-up demo's turn never settled"
FULL_TRANSCRIPT="$(pane "$SESSION" -S -200)"
dump "the lead's transcript" "$FULL_TRANSCRIPT"
# 启动结果面向模型（它的单元显示固定的后台行），所以要到模型读取它的地方
# 检查 id：Ctrl+D。
keys "$SESSION" C-d
sleep 0.5
keys "$SESSION" Home
CONTEXT="$(wait_pane 5 "$SESSION" -F "launched as a")"
# 第二份报告的标记在 agent 说过的话和它的调用之后，超出单元的三行窥视
# 范围；模型读到的那份报告完整携带它，在下面几页处。翻到它为止——固定翻
# 两页会在报告变长时停在第 5 条消息上（Home 从顶部起翻，标记在第 9 条）。
for _ in 1 2 3 4 5 6 7 8; do
	keys "$SESSION" PageDown
	sleep 0.3
	CONTEXT="$CONTEXT
$(pane "$SESSION")"
	if [[ "$CONTEXT" == *"— message received —"* ]]; then
		break
	fi
done
dump "Ctrl+D — the reports the model read" "$CONTEXT"
keys "$SESSION" C-d
# 上下文视图关上、输入框回来，才往下走：视图还开着时 Down 只是滚它，
# 花名册根本不会被选中（负载高时尤其如此）。
wait_for 15 "$SESSION" -E '^❯' || fail "the context view did not close"
# ↓ 到花名册，↓ 到 agent，Enter：进入它自己的会话。
keys "$SESSION" Down
sleep 0.2
keys "$SESSION" Down
sleep 0.2
keys "$SESSION" Enter
VIEW="$(wait_pane 30 "$SESSION" -F "Read CHANGELOG.md")" ||
	fail "the agent's session view did not open"
VIEW="$(pane "$SESSION" -S -200)"
dump "the agent's own session" "$VIEW"
# 现在 USER 在 agent 的会话视图里对它说话。主 agent 从未写过这条消息，
# 所以回答的通知必须说明是谁写的——否则主 agent 会把对一条自己从未问过的
# 问题的回复当成自己的对话。而且该 agent 已经**完成**：这条消息会让它重新
# 开始运行，主 agent 必须在它发生时就知道——而不是等回答到达才知道——否则
# 它会继续以为 agent 已经结束（docs/agents/agent-tools.md *A resume is news when it
# starts*）。
submit "$SESSION" "thanks, keep it short"
wait_pane 30 "$SESSION" -F "this reply is its next turn" >/dev/null ||
	fail "the agent never answered the user's message"
keys "$SESSION" Escape
wait_pane 30 "$SESSION" -F 'Agent "Read the release notes" finished' >/dev/null ||
	fail "the user's conversation with the agent was never noticed to the lead"
wait_settled 30 "$SESSION" -E "^$SUMMARY_RE" >/dev/null ||
	fail "the follow-up turn the notice started never settled"
BACK_PANE="$(pane "$SESSION" -S -200)"
dump "the lead's transcript after the user's chat" "$BACK_PANE"
keys "$SESSION" C-d
sleep 0.5
keys "$SESSION" End
TOLD="$(wait_pane 30 "$SESSION" -F "The user messaged this agent directly")"
# 恢复的通知就位于回答通知的上方；无论后续回合的回复多长，往上翻一页都能
# 够到它。
keys "$SESSION" PageUp
sleep 0.3
TOLD="$TOLD
$(pane "$SESSION")"
dump "Ctrl+D — what the lead was told about the user's message" "$TOLD"
keys "$SESSION" C-d
tmux kill-session -t "$SESSION" 2>/dev/null

note "the agent tools — launch, wait, follow-up, wait, list; observed settles; the session view"
expect_has "$CONTEXT" -E "launched as a[0-9a-z]{8}" "the launch result the model read never named the agent's id"
expect_has "$FULL_TRANSCRIPT" -F "● AgentOutput(Read the release notes)" "the agentoutput cell is missing or not named by the agent's task"
expect_has "$FULL_TRANSCRIPT" -E "Done \(agent a[0-9a-z]{8} · Read the release notes · [0-9]+s · 1 tool use\)" "the first wait did not report the settled agent's frame"
expect_has "$FULL_TRANSCRIPT" -F "Bash(head -12 CHANGELOG.md)" "the report did not summarize the agent's call"
expect_has "$FULL_TRANSCRIPT" -F "Agent: I'll read the top of the changelog first." "the report did not say what the agent said before its call"
expect_has "$FULL_TRANSCRIPT" -F "● AgentSend(Read the release notes ← And what did it add for questions nobody answers?)" "the agentsend cell is missing or not named by the agent's task"
expect_has "$FULL_TRANSCRIPT" -F "resumed with your message" "agentsend did not resume the finished agent"
expect_has "$CONTEXT" -F "— message received —" "the second report did not mark where the follow-up arrived"
expect_has "$FULL_TRANSCRIPT" -F "● AgentList" "the agentlist cell is missing"
expect_has "$FULL_TRANSCRIPT" -F "1 agent:" "agentlist did not list the agent"
expect_lacks "$FULL_TRANSCRIPT" -F 'Agent "Read the release notes" finished' "an answer a wait already reported came back again as a notice"
expect_has "$VIEW" -F "❯ And what did it add for questions nobody answers?" "the agent's session view does not show the lead's follow-up as a bubble"
expect_has "$VIEW" -F "keeps working on its best judgment" "the agent's session view does not show its answer to the follow-up"
expect_has "$TOLD" -F "The user messaged this agent directly in its session view" "the lead's notice does not say the user wrote to the agent"
expect_has "$TOLD" -F -- "- thanks, keep it short" "the lead's notice does not quote the user's message"
expect_has "$BACK_PANE" -F 'Agent "Read the release notes" was resumed by user' "the lead was never told the user started the finished agent again"
RESUMED_AT="$(grep -nF 'Agent "Read the release notes" was resumed by user' <<<"$BACK_PANE" | head -1 | cut -d: -f1)"
ANSWERED_AT="$(grep -nF 'Agent "Read the release notes" finished' <<<"$BACK_PANE" | tail -1 | cut -d: -f1)"
[ -n "$RESUMED_AT" ] && [ -n "$ANSWERED_AT" ] && [ "$RESUMED_AT" -lt "$ANSWERED_AT" ] ||
	fail "the resume was not noticed ahead of the answer it led to"
expect_has "$TOLD" -F "is running again" "the lead's context does not carry the note that the agent is running again"
smoke_finish
