#!/usr/bin/env bash
# Phase 54 — background agents + the roster selection

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# 后台 agent 与花名册选择。提到 "background agents" 的提示会立刻以
# `● 2 background agents launched (↓ to manage · ctrl+o to expand)` 落定；
# 花名册保留两条运行中行，↓ 打开选择（`❯` 落在 `● main`，页脚槽位显示
# `↑/↓ to select · Enter to view` 提示），再按 ↓ 移到某个 agent
# （`Enter to view · x to stop`），按 `x` 停止它——红色
# `Agent "…" was stopped by user` 通知提交，且该行留在原处变红，进入长时间
# 停止停留期，提示换成 `x to clear`；第二次 `x` 才把它移出。然后是选择的
# **记忆**：Esc + ↓ 回到用户最后选中的行，而不是从 `● main` 重新开始；
# Enter 进入 agent 会话视图同样算一次选择——之后的 ↓ 会落在该 agent 上
# （docs/agents/agent-tool.md）。
SESSION="${S}_bgagents"
launch "$SESSION" 100 44
submit "$SESSION" "call background agents for the weather"

# 等后台组启动通知和回合摘要同框。
await_launch_cell() {
	local frame=""
	for _ in $(seq 1 400); do
		frame="$(tmux capture-pane -t "$SESSION" -p)"
		if printf '%s' "$frame" | grep -qF "2 background agents launched (↓ to manage · ctrl+o to expand)" &&
			printf '%s' "$frame" | grep -qE "$SUMMARY_RE"; then
			break
		fi
		sleep 0.05
	done
	printf '%s' "$frame"
}
LAUNCHED_FRAME="$(await_launch_cell)"
echo "==== Phase 54: captured pane (background agents launched) ===="
printf '%s\n' "$LAUNCHED_FRAME"
tmux send-keys -t "$SESSION" Down
sleep 0.3
MAIN_SELECTED="$(tmux capture-pane -t "$SESSION" -p)"
echo "==== Phase 54: captured pane (❯ on ● main + select hint) ===="
printf '%s\n' "$MAIN_SELECTED"
tmux send-keys -t "$SESSION" Down
sleep 0.3
AGENT_SELECTED="$(tmux capture-pane -t "$SESSION" -p)"
# Enter 打开该 agent 的会话视图；其后的 ↓ 必须回到同一行——花名册记住
# 最后选中的 agent。
tmux send-keys -t "$SESSION" Enter
sleep 0.6
VIEW_FRAME="$(tmux capture-pane -t "$SESSION" -p)"
echo "==== Phase 54: captured pane (the agent session view) ===="
printf '%s\n' "$VIEW_FRAME"
tmux send-keys -t "$SESSION" Down
sleep 0.4
RESUMED_IN_VIEW="$(tmux capture-pane -t "$SESSION" -p)"
echo "==== Phase 54: captured pane (↓ resumes on the last picked agent) ===="
printf '%s\n' "$RESUMED_IN_VIEW"
# Esc 回到主会话后再按 ↓——仍然是记住的那一行。
tmux send-keys -t "$SESSION" Escape
sleep 0.3
tmux send-keys -t "$SESSION" Escape
sleep 0.6
tmux send-keys -t "$SESSION" Down
sleep 0.4
RESUMED_IN_MAIN="$(tmux capture-pane -t "$SESSION" -p)"
echo "==== Phase 54: captured pane (back in the main session, ↓ still resumes) ===="
printf '%s\n' "$RESUMED_IN_MAIN"
tmux send-keys -t "$SESSION" -l "x"

# 等红色停止通知出现。
await_stopped_notice() {
	local frame=""
	for _ in $(seq 1 100); do
		frame="$(tmux capture-pane -t "$SESSION" -p)"
		if printf '%s' "$frame" | grep -qF "was stopped by user"; then
			break
		fi
		sleep 0.05
	done
	printf '%s' "$frame"
}
STOPPED_FRAME="$(await_stopped_notice)"
echo "==== Phase 54: captured pane (x stopped the agent) ===="
printf '%s\n' "$STOPPED_FRAME"
# 被停止的行不会立刻离开：它变红停留（30s），提示换成清除，让用户看清
# 自己停了什么。
sleep 2
LINGER_FRAME="$(tmux capture-pane -t "$SESSION" -p)"
echo "==== Phase 54: captured pane (the stopped row lingers · x to clear) ===="
printf '%s\n' "$LINGER_FRAME"
ROWS_BEFORE="$(printf '%s' "$LINGER_FRAME" | grep -cF "general-purpose  Fetch")"
tmux send-keys -t "$SESSION" -l "x"
sleep 0.6
CLEARED_FRAME="$(tmux capture-pane -t "$SESSION" -p)"
echo "==== Phase 54: captured pane (the second x cleared the row) ===="
printf '%s\n' "$CLEARED_FRAME"
ROWS_AFTER="$(printf '%s' "$CLEARED_FRAME" | grep -cF "general-purpose  Fetch")"
tmux kill-session -t "$SESSION" 2>/dev/null
echo "==== Phase 54: background agents — launch cell, roster selection, x stop ===="
if [ -z "$LAUNCHED_FRAME" ]; then
	fail "the background launch cell never committed"
fi
expect_has "$MAIN_SELECTED" -F "❯ ● main" "↓ did not put the ❯ selection on ● main"
expect_has "$MAIN_SELECTED" -F "↑/↓ to select · Enter to view" "the main-row selection hint is missing"
expect_has "$AGENT_SELECTED" -F "Enter to view · x to stop" "the agent-row selection hint is missing"
expect_has "$AGENT_SELECTED" -F "❯ ◯ general-purpose" "the ❯ never moved onto the agent row"
if [ -z "$STOPPED_FRAME" ]; then
	fail "x did not stop the agent with the red notice"
fi
expect_has "$VIEW_FRAME" -F "Fetch current weather and time in" "Enter did not open the agent session view"
expect_has "$RESUMED_IN_VIEW" -F "❯ ● general-purpose" "↓ inside the view did not resume on the picked agent"
expect_has "$RESUMED_IN_MAIN" -F "❯ ◯ general-purpose" "↓ in the main session did not resume on the picked agent"
expect_has "$LINGER_FRAME" -F "Enter to view · x to clear" "the stopped row did not swap its hint to the clear"
if [ "$ROWS_BEFORE" != "2" ]; then
	fail "the stopped row left the roster instead of lingering (rows: $ROWS_BEFORE)"
fi
if [ "$ROWS_AFTER" != "1" ]; then
	fail "the second x did not clear the stopped row (rows: $ROWS_AFTER)"
fi
