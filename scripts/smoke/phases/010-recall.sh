#!/usr/bin/env bash
# 第 10 阶段 — ↑ 把上一条消息召回输入框；越过最新一条再按 ↓ 清空；↑ + Enter 重新提交

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# 契约见 docs/input/input-history.md。已提交的用户行和输入框共用 "❯ " 前缀，
# 所以断言只能数出现次数：召回多一份（输入框 + 回滚区），↓ 清掉它，重新提交
# 再往回滚区落一份、并多出一个回合摘要。
S="${S}_recall"
SAID="history one"

launch "$S" 80 24
submit "$S" "$SAID"
wait_summaries 20.1 "$S" 1 >/dev/null # 最多 ~20s：等第一回合结束

tmux send-keys -t "$S" Up
sleep 0.4
after_up="$(tmux capture-pane -t "$S" -p -S -200)"
echo "==== ↑ 之后的屏幕（上一条被召回输入框） ===="
printf '%s\n' "$after_up"
seen_up=$(printf '%s\n' "$after_up" | grep -cF "❯ $SAID")

tmux send-keys -t "$S" Down
sleep 0.4
seen_down=$(tmux capture-pane -t "$S" -p -S -200 | grep -cF "❯ $SAID")

# 再召回一次，然后回车——这次真的发出去。
tmux send-keys -t "$S" Up
sleep 0.3
tmux send-keys -t "$S" Enter
after_send="$(wait_summaries 20.1 "$S" 2 -S -200)" # 最多 ~20s：等第二回合的摘要
echo "==== 重新提交之后的屏幕 ===="
printf '%s\n' "$after_send"
seen_resent=$(printf '%s\n' "$after_send" | grep -cF "❯ $SAID")
echo "==== 第 10 阶段：'❯ $SAID' 出现次数 — ↑后=$seen_up，↓后=$seen_down，重提后=$seen_resent ===="
tmux kill-session -t "$S" 2>/dev/null

if [ "${seen_up:-0}" -lt 2 ]; then
	fail "↑ 没有把已发出的消息召回输入框（只数到 $seen_up 行 '❯ $SAID'，应为已提交的一条加草稿一条）"
fi
if [ "${seen_down:-99}" -ge "${seen_up:-0}" ]; then
	fail "越过最新一条再按 ↓ 没有清空召回草稿（仍有 $seen_down 行 '❯ $SAID'）"
fi
if [ "$(count_summaries "$after_send")" -lt 2 ]; then
	fail "↑ + Enter 重新提交之后，第二回合始终没有跑完"
fi
if [ "${seen_resent:-0}" -lt 2 ]; then
	fail "召回的消息没有被重新提交——回滚区应出现第二行 '❯ $SAID'（实际 $seen_resent 行）"
fi
