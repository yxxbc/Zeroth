#!/usr/bin/env bash
# Phase 70 — a FINISHED checklist bows out with its turn and is gone for good

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# 已完成的清单会随所属回合一起退场，再也不回来（docs/tools/task-tools.md）
# ——这里覆盖报告过的陈旧清单 bug：全 ✔ 的列表会一直挂在下一回合的转轮上。
# "finish the todo demo" 播放孪生场景，把两个任务走到完成。
SESSION="${S}_tasksdone"
launch "$SESSION" 100 30
submit "$SESSION" "finish the todo demo"

# 回合中：全 ✔ 的闭合状态应出现——这份成果属于完成它的回合，所以最后一个
# 任务在状态行还挂着时就打勾。
FINISHED_LIVE=""
for _ in $(seq 1 400); do # 最多 ~20s
	frame="$(tmux capture-pane -t "$SESSION" -p)"
	if printf '%s' "$frame" | grep -qF "✔ Run the demo script" &&
		printf '%s' "$frame" | grep -qF "esc to interrupt"; then
		FINISHED_LIVE="$frame"
		break
	fi
	sleep 0.05
done

# 静止时：什么都不该剩。等状态行消失（回合结束），与第 69 阶段同一个
# 落定信号。
FINISHED_REST=""
for _ in $(seq 1 300); do # 最多 ~30s
	frame="$(tmux capture-pane -t "$SESSION" -p)"
	if printf '%s' "$frame" | grep -qE "$SUMMARY_RE" &&
		! printf '%s' "$frame" | grep -qF "esc to interrupt"; then
		FINISHED_REST="$frame"
		break
	fi
	sleep 0.1
done

# 下一回合：退场的清单不能在它转轮下复活。
submit "$SESSION" "Thanks"
NEXT_TURN=""
for _ in $(seq 1 300); do
	frame="$(tmux capture-pane -t "$SESSION" -p)"
	if printf '%s' "$frame" | grep -qF "esc to interrupt"; then
		NEXT_TURN="$frame"
		break
	fi
	sleep 0.05
done
echo "==== Phase 70: captured pane (the all-✔ closure, inside its turn) ===="
printf '%s\n' "$FINISHED_LIVE" | grep -v "^$" | tail -10
echo "==== Phase 70: captured pane (at rest — the list is gone) ===="
printf '%s\n' "$FINISHED_REST" | grep -v "^$" | tail -8
echo "==== Phase 70: captured pane (the next turn starts clean) ===="
printf '%s\n' "$NEXT_TURN" | grep -v "^$" | tail -8
tmux kill-session -t "$SESSION" 2>/dev/null
echo "==== Phase 70: a finished checklist retires ===="
if [ -z "$FINISHED_LIVE" ]; then
	fail "the finished demo never showed its all-✔ checklist inside the turn"
fi
if [ -z "$FINISHED_REST" ]; then
	fail "the finished demo's turn never settled"
else
	expect_lacks "$FINISHED_REST" -E "✔ (Create the demo workspace|Run the demo script)" "a finished checklist still showed at rest (it belongs to the turn that finished it)"
	expect_lacks "$FINISHED_REST" -E "[0-9] tasks \(" "the standalone panel showed for a list with no work left"
fi
if [ -z "$NEXT_TURN" ]; then
	fail "the follow-up turn never started"
elif printf '%s' "$NEXT_TURN" | grep -qE "✔ (Create the demo workspace|Run the demo script)"; then
	fail "the retired checklist came back under the next turn's spinner (the reported stale-list bug)"
fi
