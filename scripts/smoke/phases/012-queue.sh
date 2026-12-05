#!/usr/bin/env bash
# Phase 12 — messages submitted WHILE a turn streams go INTO THAT TURN (codex's steering, d

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# 流式回合进行中提交的消息会进入“当前这一回合”（codex 的 steering，
# docs/input/queue.md）：每条先像用户消息一样带两格缩进（"  ❯ …"）排在
# 输入框上方等待；回合走到下一个轮次边界——也就是 dummy 工具批次的末尾——
# 时把它们逐条读走，在回合仍在运行时以第 0 列的真实用户气泡出现
# （"❯ world"、"❯ again"，状态行还挂着）。因此只应有一个回合：一条回合
# 摘要，绝不能出现第二条；若消息要等回合结束才派发，就会多出第二个回合，
# 而那正是本阶段要否定的旧行为。
SESSION="${S}_queue"
launch "$SESSION" 80 24
submit "$SESSION" "hello there"
wait_for 4 "$SESSION" -F "Happy" # 最多 ~4s：等第一回合真正开始流式输出
submit "$SESSION" "world" # 流式中 → 入队，不直接提交
submit "$SESSION" "again" # 第二条排队消息

# 轮询可见屏幕，直到两条排队行和状态行里的 "tokens" 同时出现；
# 超时则返回最后一次截屏。
read_queue_band() {
	local frame=""
	for _ in $(seq 1 20); do # 最多 ~3s
		frame="$(tmux capture-pane -t "$SESSION" -p)"
		# 回合仍在流式时，两格缩进（提交过的用户行都在第 0 列）只可能是
		# 排队展示；状态行则证明回合还活着。
		if printf '%s' "$frame" | grep -qF "  ❯ world" &&
			printf '%s' "$frame" | grep -qF "  ❯ again" &&
			printf '%s' "$frame" | grep -qF "tokens"; then
			break
		fi
		sleep 0.15
	done
	printf '%s' "$frame"
}
QUEUE_BAND="$(read_queue_band)"
echo "==== captured pane (world + again queued above the box) ===="
printf '%s\n' "$QUEUE_BAND"

# 真正的投递：状态行还写着回合在跑时，两条消息都已在第 0 列提交。
# 要等摘要之后才落地的消息属于“等回合结束再发”的旧行为。
read_midturn_band() {
	local frame=""
	for _ in $(seq 1 400); do # 最多 ~60s：等这一回合的工具批次落定
		frame="$(tmux capture-pane -t "$SESSION" -p -S -120)"
		if printf '%s' "$frame" | grep -qE '^❯ world$' &&
			printf '%s' "$frame" | grep -qE '^❯ again$' &&
			printf '%s' "$frame" | grep -qF "esc to interrupt"; then
			break
		fi
		sleep 0.15
	done
	printf '%s' "$frame"
}
MIDTURN_BAND="$(read_midturn_band)"
echo "==== captured pane (both queued messages taken INTO the running turn) ===="
printf '%s\n' "$MIDTURN_BAND"

wait_summaries 45 "$SESSION" 1 -S -80 >/dev/null # 最多 ~45s：等唯一的回合跑完
sleep 2 # 再给“本应不存在的第二回合”留出启动时间，然后断言它确实没有
DONE_BAND="$(tmux capture-pane -t "$SESSION" -p -S -80)"
echo "==== captured pane (the turn that read them, finished) ===="
printf '%s\n' "$DONE_BAND"
tmux kill-session -t "$SESSION" 2>/dev/null

# Phase 12: 流式中提交的消息会被排队（在回合仍运行时以两格缩进的
# "  ❯ world" 显示在输入框上方），并由第一回合自己读走，而不是等它结束后
# 再派发（docs/input/queue.md）。
expect_has "$QUEUE_BAND" -F "  ❯ world" "a message submitted while streaming was not shown queued (two-space inset '  ❯ world') above the box while turn 1 streamed"
expect_has "$QUEUE_BAND" -F "  ❯ again" "the second queued message was not shown ('  ❯ again' missing) — is the queued display capped?"
if [ -z "$MIDTURN_BAND" ]; then
	fail "the queued messages never reached the RUNNING turn — '❯ world'/'❯ again' did not commit at column 0 while the status line was still up (docs/input/queue.md)"
	echo "---- the last frame seen ----" >&2
	tmux capture-pane -t "$SESSION" -p -S -120 >&2
fi
if ! printf '%s' "$DONE_BAND" | grep -qF "❯ world" ||
	! printf '%s' "$DONE_BAND" | grep -qF "❯ again"; then
	fail "the queued messages were never sent — '❯ world' and '❯ again' did not both reach scrollback"
fi
SUMMARIES="$(count_summaries "$DONE_BAND")"
if [ "$SUMMARIES" -lt 1 ]; then
	fail "the turn that read the queued messages never finished — no turn summary"
elif [ "$SUMMARIES" -gt 1 ]; then
	fail "a SECOND turn ran ($SUMMARIES turn summaries) — the queued messages must be read by the turn already running, not dispatched after it"
fi
