#!/usr/bin/env bash
# Phase 24 — a `!` command typed WHILE A TURN STREAMS queues as its own STANDALONE shell en

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# 回合正在流式时输入的 `!` 命令会作为一条独立的 STANDALONE shell 条目排队，
# 并在回合结束后作为单独一回合在本地执行（docs/input/queue.md、
# docs/input/shell-command.md）——这是 codex 那种带 action 标记的排队 shell
# 命令，不是旧 v1 把 "!echo …" 当普通文本发给后端的做法。先提交
# "hello there"，再在流式中排入 "world"（Enter，一条文本消息）和
# "!echo smoke_queue_ok"（shell 模式下的 Enter，单独一回合 shell）。两条都
# 以缩进行显示在输入框上方（"  ❯ world"、"  ! echo smoke_queue_ok"）；随后
# 运行中的回合在轮次边界读走 "world"，命令则作为下一回合在本地执行，提交
# 一个 exec 单元（"! echo …" 头和 "⎿ smoke_queue_ok" 输出）——绝不会变成
# "❯ !echo …" 用户消息。
SESSION="${S}_shellqueue"
launch "$SESSION" 80 24
submit "$SESSION" "hello there"
wait_for 4 "$SESSION" -F "Happy" # 最多 ~4s：等第一回合可见地流式输出
submit "$SESSION" "world" # 流式中 → 进入正在运行的回合
submit "$SESSION" "!echo smoke_queue_ok" # 流式中 → 独立的 shell 条目（本地，下一回合）

# 轮询可见屏幕，直到两条排队条目都缩进显示在输入框上方（最多 ~3s）。
await_queue_band() {
	local frame=""
	for _ in $(seq 1 20); do
		frame="$(tmux capture-pane -t "$SESSION" -p)"
		if printf '%s' "$frame" | grep -qF "  ❯ world" &&
			printf '%s' "$frame" | grep -qF "  ! echo smoke_queue_ok"; then
			break
		fi
		sleep 0.15
	done
	printf '%s' "$frame"
}
QUEUE_BAND="$(await_queue_band)"
echo "==== captured pane (text + shell command queued above the box) ===="
printf '%s\n' "$QUEUE_BAND"
RUN_PANE="$(wait_pane 45 "$SESSION" -S -100 -- -F "⎿  smoke_queue_ok")" # 最多 ~45s：第一回合读完 "world"，随后本地 shell 回合执行
echo "==== captured pane (the queued !command ran locally as its own turn) ===="
printf '%s\n' "$RUN_PANE"
tmux kill-session -t "$SESSION" 2>/dev/null

# Phase 24：流式中排队的 ! 命令作为独立一回合在本地运行
# （docs/input/queue.md）。第一回合流式时，文本 "world"（❯，一个模型回合）
# 和命令 "! echo …"（红色 shell 提示符）都缩进显示在输入框上方；随后命令
# 提交一个 exec 单元（⎿ 输出），证明它在本地执行——而不是把
# "❯ !echo …" 用户消息发给后端（旧 v1 的限制）。
expect_has "$QUEUE_BAND" -F "  ❯ world" "the Enter-queued 'world' was not shown inset above the box while turn 1 streamed"
expect_has "$QUEUE_BAND" -F "  ! echo smoke_queue_ok" "the mid-turn !command did not queue as an inset '! echo …' shell entry (the red bang prompt)"
expect_has "$RUN_PANE" -E "^! echo smoke_queue_ok" "the queued !command did not commit its '! echo …' exec-cell header — did it run locally?"
expect_has "$RUN_PANE" -F "⎿  smoke_queue_ok" "the queued !command produced no '⎿' output cell — it was not run locally as its own turn"
expect_lacks "$RUN_PANE" -F "❯ !echo smoke_queue_ok" "the queued !command was sent to the backend as literal text ('❯ !echo …') — the old v1 limitation, not run locally"
