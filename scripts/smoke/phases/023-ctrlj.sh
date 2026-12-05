#!/usr/bin/env bash
# Phase 23 — Ctrl+J is the UNIVERSAL newline key

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Ctrl+J 是通用的换行键（docs/input/shift-enter.md）。Shift+Enter 要先有
# 键盘增强才会被终端上报，Ctrl+J 则在任何终端都行——raw 模式下字节 0x0A
# 会解析成 Char('j')+CONTROL。用 Ctrl+J 分隔输入两行：输入框必须长高，第一行
# 显示提示符，第二行显示缩进的续行（与第 2 阶段的 Alt+Enter 同形，只是按键
# 不同）。随后普通 Enter 把整段多行草稿提交出去。
SESSION="${S}_ctrlj"
launch "$SESSION" 80 24
tmux send-keys -t "$SESSION" -l "CCC"
tmux send-keys -t "$SESSION" C-j
tmux send-keys -t "$SESSION" -l "DDD"
sleep 0.3
GROWN_PANE="$(tmux capture-pane -t "$SESSION" -p)"
echo "==== captured pane (Ctrl+J grew the input box) ===="
printf '%s\n' "$GROWN_PANE"
tmux send-keys -t "$SESSION" Enter # 普通 Enter 提交这段多行草稿

# 轮询滚动区，直到两行都提交进去（最多 ~6s）。
await_two_line_commit() {
	local frame=""
	for _ in $(seq 1 40); do
		frame="$(tmux capture-pane -t "$SESSION" -p -S -40)"
		if printf '%s' "$frame" | grep -qF "❯ CCC" &&
			printf '%s' "$frame" | grep -qF "DDD"; then
			break
		fi
		sleep 0.15
	done
	printf '%s' "$frame"
}
SENT_PANE="$(await_two_line_commit)"
echo "==== captured pane (multi-line draft submitted with Enter) ===="
printf '%s\n' "$SENT_PANE"
tmux kill-session -t "$SESSION" 2>/dev/null

# Phase 23：Ctrl+J 让输入框长高（通用换行回退，docs/input/shift-enter.md）。
expect_has "$GROWN_PANE" -F "❯ CCC" "first draft line '❯ CCC' not shown in the input box after Ctrl+J"
expect_has "$GROWN_PANE" -F "  DDD" "Ctrl+J did not insert a newline — indented continuation '  DDD' missing (the box did not grow)"
# 随后普通 Enter 把整段多行草稿提交进滚动区。
expect_has "$SENT_PANE" -F "❯ CCC" "a plain Enter did not submit the Ctrl+J multi-line draft ('❯ CCC' not committed)"
