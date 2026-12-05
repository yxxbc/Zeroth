#!/usr/bin/env bash
# Phase 14 — Alt+Up pulls only the LAST queued batch back into the composer

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Alt+Up 只把“最后一批”排队内容召回输入框（docs/input/queue.md）：
# 流式进行中先用 Enter 排入 "world"（第 1 批），再用 Tab 排入 "again"
# （第 2 批，属于单独的一回合）；按下 Alt+Up 后只有 "again" 回到输入框
# 成为草稿（"❯ again"），更早的 "world" 批次仍留在队列里
# （其 "  ❯ world" 缩进行还在），而被召回的 "  ❯ again" 行消失。
SESSION="${S}_altup"
launch "$SESSION" 80 24
submit "$SESSION" "hello there"
wait_for 4 "$SESSION" -F "Happy" # 最多 ~4s：等第一回合可见地流式输出
submit "$SESSION" "world" # 第 1 批 = [world]
tmux send-keys -t "$SESSION" -l "again"
sleep 0.2
tmux send-keys -t "$SESSION" Tab # 第 2 批 = [again]，单独的后继回合
wait_for 3 "$SESSION" -F "  ❯ again" # 召回前两条排队行都可见
tmux send-keys -t "$SESSION" M-Up
sleep 0.4
AFTER_RECALL="$(tmux capture-pane -t "$SESSION" -p)"
echo "==== captured pane (Alt+Up restored only the last batch into the composer) ===="
printf '%s\n' "$AFTER_RECALL"
tmux kill-session -t "$SESSION" 2>/dev/null

# Phase 14：Alt+Up 只把最后一批召回输入框。输入框显示 "❯ again"（Tab 排入的
# 那批），更早的 "world" 批次仍在队列里（"  ❯ world" 缩进行保留），
# 而被召回的 "again" 缩进行消失。
expect_has "$AFTER_RECALL" -F "❯ again" "Alt+Up did not restore the last batch into the composer ('❯ again' draft line missing)"
expect_has "$AFTER_RECALL" -F "  ❯ world" "Alt+Up pulled the earlier 'world' batch too — it should have stayed queued ('  ❯ world' inset row missing)"
expect_lacks "$AFTER_RECALL" -F "  ❯ again" "the pulled 'again' batch is still shown queued after Alt+Up restored it into the composer"
