#!/usr/bin/env bash
# Phase 101 — TAB in an agent session view queues a follow-up turn for THAT AGENT

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# 在 agent 会话视图里按 TAB，会为**那个 AGENT** 排一个后继回合
# （docs/input/queue.md）——主会话的 Tab 下沉一层。此前 Tab 分支读的是
# *主 agent* 的 `is_streaming()`，并推进 *主 agent* 的队列，于是输入子 agent
# 的消息会在主回合结束后变成主会话的后继回合：这就是被报告的“它把消息发给
# 主 agent TUI”。在演示子 agent 工作时打开它的会话，Tab 两条消息——两条都
# 缩进等待在输入框上方、以空行分隔——随后各自作为该 agent 转录上的独立
# 后续回合按顺序运行，等它的循环落定。主会话绝不能看到其中任何一条。
SESSION="${S}_agenttab"
tmux new-session -d -s "$SESSION" -x 100 -y 34 "$APP"
sleep 0.7
tmux send-keys -t "$SESSION" -l "launch a subagent that streams a table"
sleep 0.3
tmux send-keys -t "$SESSION" Enter
wait_for 20 "$SESSION" -F "Stream a comparison table" # 后台启动把它的行放到花名册
# ↓ ↓ Enter 打开该 agent 的会话视图（第 96 阶段的走法）。
tmux send-keys -t "$SESSION" Down
sleep 0.15
tmux send-keys -t "$SESSION" Down
sleep 0.15
tmux send-keys -t "$SESSION" Enter
sleep 0.3
tmux send-keys -t "$SESSION" -l "first follow up"
sleep 0.2
tmux send-keys -t "$SESSION" Tab
sleep 0.2
tmux send-keys -t "$SESSION" -l "second follow up"
sleep 0.2
tmux send-keys -t "$SESSION" Tab
sleep 0.3
# 在这里按 Alt+Up 编辑的是**该 agent** 的最后一条后继消息，绝不是主会话的
# 待办（以前它连同 Tab 一起伸到了主会话）：第二条排队行消失，文本回到草稿。
# 随后的 Tab 再把它排回去，供下面运行。
tmux send-keys -t "$SESSION" M-Up
sleep 0.4
RECALL_FRAME="$(tmux capture-pane -t "$SESSION" -p)"
if ! printf '%s' "$RECALL_FRAME" | grep -qE '^❯ second follow up'; then
	fail "Alt+Up did not pull the agent's last follow-up back into the composer"
	echo "---- the frame ----" >&2
	printf '%s\n' "$RECALL_FRAME" >&2
fi
expect_lacks "$RECALL_FRAME" -F "  ❯ second follow up" "Alt+Up left the pending row up; it must go with the pull-back"
expect_has "$RECALL_FRAME" -F "  ❯ first follow up" "Alt+Up took more than the last follow-up; the earlier one must stay queued"
echo "==== Phase 101: Alt+Up edits the agent's own last follow-up ===="
tmux send-keys -t "$SESSION" Tab

# 等两条都缩进等待在输入框上方，谁也没被提交。
PENDING_FRAME=""
for _ in $(seq 1 40); do
	frame="$(tmux capture-pane -t "$SESSION" -p)"
	if printf '%s' "$frame" | grep -qF "  ❯ first follow up" &&
		printf '%s' "$frame" | grep -qF "  ❯ second follow up"; then
		PENDING_FRAME="$frame"
		break
	fi
	sleep 0.1
done
if [ -z "$PENDING_FRAME" ]; then
	fail "Tab in an agent session view did not queue the drafts on that agent (no inset '  ❯ first follow up' / '  ❯ second follow up' rows)"
	echo "---- the last frame seen ----" >&2
	tmux capture-pane -t "$SESSION" -p >&2
else
	echo "==== Phase 101: both Tab follow-ups pending on the agent's own queue ===="
	printf '%s\n' "$PENDING_FRAME" | grep -F "❯ first follow up"
	printf '%s\n' "$PENDING_FRAME" | grep -F "❯ second follow up"
fi

# 它的循环落定后，每条后继消息作为独立后续回合运行：第一条在 AGENT 转录的
# 第 0 列提交，此时第二条仍在后面缩进等待。
FIRST_FRAME=""
for _ in $(seq 1 400); do
	frame="$(tmux capture-pane -t "$SESSION" -p -S -200)"
	if printf '%s' "$frame" | grep -qE '^❯ first follow up$'; then
		FIRST_FRAME="$frame"
		break
	fi
	sleep 0.1
done
if [ -z "$FIRST_FRAME" ]; then
	fail "the agent never ran its first Tab follow-up as a turn of its own"
	echo "---- the last frame seen ----" >&2
	tmux capture-pane -t "$SESSION" -p -S -200 >&2
else
	echo "==== Phase 101: the first follow-up ran on the agent's own transcript ===="
	printf '%s\n' "$FIRST_FRAME" | grep -E '^❯ first follow up$'
	# 它落在该 agent 的启动提示词之下，而不是主会话里。
	expect_has "$FIRST_FRAME" -F "Compare four languages" "the follow-up is not on the agent's own transcript (its launch prompt is gone from the view)"
fi

SECOND_FRAME=""
for _ in $(seq 1 400); do
	frame="$(tmux capture-pane -t "$SESSION" -p -S -200)"
	if printf '%s' "$frame" | grep -qE '^❯ second follow up$'; then
		SECOND_FRAME="$frame"
		break
	fi
	sleep 0.1
done
if [ -z "$SECOND_FRAME" ]; then
	fail "the second Tab follow-up never ran; the queue must drain one entry per settle"
else
	echo "==== Phase 101: the second follow-up ran after it, its own turn ===="
	printf '%s\n' "$SECOND_FRAME" | grep -E '^❯ second follow up$'
fi

# Esc 回主会话：它的 purge-rebuild 不能留下任何一条痕迹——它们属于 agent
# 的会话，主会话自己的队列从未被碰过。
tmux send-keys -t "$SESSION" Escape
sleep 0.8
MAIN_FRAME="$(tmux capture-pane -t "$SESSION" -p -S -200)"
if printf '%s' "$MAIN_FRAME" | grep -qF "follow up"; then
	fail "a message typed into the subagent leaked into the main conversation"
	echo "---- the main view ----" >&2
	printf '%s\n' "$MAIN_FRAME" >&2
fi
tmux kill-session -t "$SESSION" 2>/dev/null
echo "==== Phase 101: Tab in a subagent's session queues that agent's own follow-up turns ===="
