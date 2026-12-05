#!/usr/bin/env bash
# Phase 97 — Alt+Up pulls back a message the running turn has NOT read yet

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Alt+Up 召回一条运行中的回合尚未读到的消息（docs/input/queue.md）。先提交
# "hello there"，在流式中按 Enter 送出 "oops typo"——它缩进等待在输入框
# 上方——然后按 Alt+Up：只有共享队列知道循环有没有取走它，于是边界把它弹出
# 交还。排队行消失，文本作为可编辑草稿回到输入框，回合仍在运行。（驱动脚本
# 在回合第一次工具落定之前就按 Alt+Up，而那是唯一可能取走它的时点。）
SESSION="${S}_unsteer"
launch "$SESSION" 80 24
submit "$SESSION" "hello there"
wait_for 4 "$SESSION" -F "Happy" # 最多 ~4s：等第一回合可见地流式输出
submit "$SESSION" "oops typo"
PENDING_FRAME="$(wait_pane 3 "$SESSION" -F "  ❯ oops typo")" # 消息缩进等待在输入框上方
tmux send-keys -t "$SESSION" M-Up
sleep 0.5
PULLED_BACK="$(tmux capture-pane -t "$SESSION" -p)"
echo "==== Phase 97: pulled back into the composer ===="
printf '%s\n' "$PULLED_BACK"
expect_has "$PENDING_FRAME" -F "  ❯ oops typo" "the message never showed pending above the box"
expect_lacks "$PULLED_BACK" -F "  ❯ oops typo" "Alt+Up left the pending row up; it must go with the pull-back"
expect_has "$PULLED_BACK" -E '^❯ oops typo' "Alt+Up did not return the message to the composer as a draft"
expect_has "$PULLED_BACK" -F "esc to interrupt" "the turn stopped: Alt+Up must take the message back without touching it"
tmux kill-session -t "$SESSION" 2>/dev/null
echo "==== Phase 97: an unread message comes back on Alt+Up ===="
