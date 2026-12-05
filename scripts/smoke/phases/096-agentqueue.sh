#!/usr/bin/env bash
# Phase 96 — the agent session view has the SAME mid-turn queue the main one has

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# agent 会话视图拥有与主会话相同的中途排队机制（docs/input/queue.md）——
# 一套机制，两个层级。在演示子 agent 工作时打开它的会话并输入一条消息：
# 它会像主会话一样以 "  ❯ also add Elixir" 缩进排在输入框上方等待，随后
# agent 自己的循环在下一个 ROUND 边界（它的并行 write 批次）读走它，在
# **该 agent 的**转录里以第 0 列提交，此时 agent 仍在运行。这条消息绝不能
# 碰到主会话。此前视图在输入瞬间就记录消息——谎称 agent 已读到其实没读的
# 东西——而且完全不显示待处理状态。
SESSION="${S}_agentqueue"
tmux new-session -d -s "$SESSION" -x 100 -y 34 "$APP"
sleep 0.7
tmux send-keys -t "$SESSION" -l "launch a subagent that streams a table"
sleep 0.3
tmux send-keys -t "$SESSION" Enter
wait_for 20 "$SESSION" -F "Stream a comparison table" # 后台启动把它的行放到花名册
# ↓ 打开花名册并停在 `● main`，再按 ↓ 移到该 agent，Enter 打开它的会话
# 视图（演示的预滚时间为这一步留好了时间）。
tmux send-keys -t "$SESSION" Down
sleep 0.15
tmux send-keys -t "$SESSION" Down
sleep 0.15
tmux send-keys -t "$SESSION" Enter
sleep 0.3
submit "$SESSION" "also add Elixir"

# 等消息以缩进行等待在输入框上方，而不是被提交。
PENDING_FRAME=""
for _ in $(seq 1 40); do
	frame="$(tmux capture-pane -t "$SESSION" -p)"
	if printf '%s' "$frame" | grep -qF "  ❯ also add Elixir"; then
		PENDING_FRAME="$frame"
		break
	fi
	sleep 0.1
done
if [ -z "$PENDING_FRAME" ]; then
	fail "a message typed into a running agent's session never showed pending ('  ❯ also add Elixir' inset above the box)"
	echo "---- the last frame seen ----" >&2
	tmux capture-pane -t "$SESSION" -p >&2
else
	echo "==== Phase 96: the agent's own queued row ===="
	printf '%s\n' "$PENDING_FRAME" | grep -F "❯ also add Elixir"
fi

# 等它的循环在轮次边界读走消息，此时仍在运行。
DELIVERED_FRAME=""
for _ in $(seq 1 300); do
	frame="$(tmux capture-pane -t "$SESSION" -p -S -200)"
	if printf '%s' "$frame" | grep -qE '^❯ also add Elixir$' &&
		printf '%s' "$frame" | grep -qF "esc to interrupt"; then
		DELIVERED_FRAME="$frame"
		break
	fi
	sleep 0.1
done
if [ -z "$DELIVERED_FRAME" ]; then
	fail "the agent never took the queued message into its running turn ('❯ also add Elixir' at column 0 while its status line was still up)"
	echo "---- the last frame seen ----" >&2
	tmux capture-pane -t "$SESSION" -p -S -200 >&2
else
	echo "==== Phase 96: taken into the agent's own turn, after its write batch ===="
	printf '%s\n' "$DELIVERED_FRAME" | grep -E "Wrote 3 lines to notes/sources.md|^❯ also add Elixir$"
	# 它落在 AGENT 的转录上——在启动提示词之下、结束本轮的批次之后——
	# 而不是主会话上。
	expect_has "$DELIVERED_FRAME" -F "Compare four languages" "the delivered message is not on the agent's own transcript (its launch prompt is gone from the view)"
fi

# Esc 回主会话：它的 purge-rebuild 不能留下任何属于 agent 会话的消息。
tmux send-keys -t "$SESSION" Escape
sleep 0.6
MAIN_AFTER="$(tmux capture-pane -t "$SESSION" -p -S -200)"
if printf '%s' "$MAIN_AFTER" | grep -qF "also add Elixir"; then
	fail "the agent's message leaked into the MAIN conversation on return"
	printf '%s\n' "$MAIN_AFTER" >&2
fi
tmux kill-session -t "$SESSION" 2>/dev/null
echo "==== Phase 96: the subagent session's mid-turn queue matches the main one ===="
