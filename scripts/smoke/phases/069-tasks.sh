#!/usr/bin/env bash
# Phase 69 — the task tools' live checklist

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# task 工具的实时清单（docs/tools/task-tools.md）——"todo" 演示驱动真实的
# TaskStore：回合运行时，⎿ ◻ 行渲染在状态行下方（包括 blocked 后缀），
# 转轮显示当前任务的 activeForm，任何 task 调用都不会在会话里提交工具单元，
# Ctrl+O 转录则保留完整的逐调用记录。
SESSION="${S}_tasks"
tmux new-session -d -s "$SESSION" -x 100 -y 30 "$APP"
sleep 0.4
tmux send-keys -t "$SESSION" -l "demo the todo tool i want to see how it works"
sleep 0.2
tmux send-keys -t "$SESSION" Enter

# 回合流式期间轮询 LIVE 屏幕，等清单与转轮改写同时出现（演示按
# TOOL_DELAY 一次一个任务调用，两种状态都会持续数秒）。
CHECKLIST_FRAME=""
VERB_FRAME=""
for _ in $(seq 1 200); do # 最多 ~20s
	frame="$(tmux capture-pane -t "$SESSION" -p)"
	if [ -z "$CHECKLIST_FRAME" ] && printf '%s' "$frame" | grep -qF "› blocked by #1"; then
		CHECKLIST_FRAME="$frame"
	fi
	if [ -z "$VERB_FRAME" ] && printf '%s' "$frame" | grep -qE "(Setting up the project structure|Writing the core logic)…"; then
		VERB_FRAME="$frame"
	fi
	if [ -n "$CHECKLIST_FRAME" ] && [ -n "$VERB_FRAME" ]; then
		break
	fi
	sleep 0.1
done

# 读静止屏幕前先让回合真正落定。交接文字本身不算信号——它会在回合仍运行时
# 流式输出，只轮询它会抓到回合中的帧，状态条还挂着回合内清单。这里等状态行
# 从可见屏幕消失（回合结束），且交接文字已进入滚动区。
REST_FULL=""
REST_VISIBLE=""
for _ in $(seq 1 300); do # 最多 ~30s
	full="$(tmux capture-pane -t "$SESSION" -p -S -120)"
	visible="$(tmux capture-pane -t "$SESSION" -p)"
	if printf '%s' "$full" | grep -qF "$SETTLED_REPLY" &&
		! printf '%s' "$visible" | grep -qF "esc to interrupt"; then
		# 带滚动区的已提交会话用于“没有工具单元”的断言；静止块只看
		# 可见屏幕——滚动区仍保留回合中帧里的行，而静止断言恰恰不能
		# 看到它们。
		REST_FULL="$full"
		REST_VISIBLE="$visible"
		break
	fi
	sleep 0.1
done

# Ctrl+O 转录保留会话中隐藏的记录。
tmux send-keys -t "$SESSION" C-o
sleep 0.5
OVERLAY_FRAME="$(tmux capture-pane -t "$SESSION" -p -S -120)"
tmux send-keys -t "$SESSION" C-o
sleep 0.3
echo "==== Phase 69: captured pane (mid-turn checklist) ===="
printf '%s\n' "$CHECKLIST_FRAME" | grep -v "^$" | tail -12
echo "==== Phase 69: captured pane (at rest — the standalone block) ===="
printf '%s\n' "$REST_VISIBLE" | grep -v "^$" | tail -8
tmux kill-session -t "$SESSION" 2>/dev/null
echo "==== Phase 69: the task tools' live checklist ===="
if [ -z "$CHECKLIST_FRAME" ]; then
	fail "the checklist (with its '› blocked by #1' suffix) never rendered under the status line"
else
	if ! printf '%s' "$CHECKLIST_FRAME" | grep -qF "⎿  ◻"; then
		expect_has "$CHECKLIST_FRAME" -E "⎿  [◻◼✔]" "the checklist rows are missing the ⎿ gutter + status glyph"
	fi
fi
if [ -z "$VERB_FRAME" ]; then
	fail "the spinner never wore an in-progress task's activeForm"
fi
if [ -z "$REST_FULL" ]; then
	fail "the tasks demo never settled on the hand-off"
else
	expect_lacks "$REST_FULL" -E "● Task(Create|Update|List|Get)" "a task call committed a tool cell to the conversation (they must render nothing inline)"
	expect_has "$REST_FULL" -F "Three tasks created, all pending" "the narration bullets did not commit around the hidden calls"
fi
# 演示结束时仍有活（#1 完成、#2 进行中、#3 待办），所以静止时由
# STANDALONE 块接管：输入框上方是暗色计数行和剩余任务行，不带 ⎿ 槽——已
# 没有转轮可依附（docs/tools/task-tools.md）。断言针对可见屏幕：滚动区里
# 还留着回合中帧，那些行带槽。
if [ -z "$REST_VISIBLE" ]; then
	fail "the turn never settled, so the resting screen was never read"
else
	expect_has "$REST_VISIBLE" -F "3 tasks (1 done, 1 in progress, 1 open)" "the resting screen is missing the standalone task count line"
	expect_has "$REST_VISIBLE" -F "◼ Write the core logic" "the resting block is missing the remaining task rows"
	expect_has "$REST_VISIBLE" -F "◻ Add tests › blocked by #2" "the resting block dropped the blocked-by suffix"
	expect_lacks "$REST_VISIBLE" -F "⎿  ✔ Set up the project structure" "the resting block still wears the in-turn ⎿ gutter"
fi
expect_has "$OVERLAY_FRAME" -F "TaskUpdate(#1 → completed)" "the Ctrl+O transcript is missing the task-call record"
expect_has "$OVERLAY_FRAME" -F "Updated task #1 status" "the Ctrl+O record is missing the executor's result text"
