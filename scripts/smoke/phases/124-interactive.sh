#!/usr/bin/env bash
# Phase 124 — an interactive session's cells, offline, a progress bar redrawn in place

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# 交互式会话的单元（docs/tools/bash-tools.md）。dummy 的 `interactive` 演示
# 复刻真实模型产生的形状：`bash` 停在提示符处，接着 `bashsend` 每回合回答
# 一个问题直到程序退出——每个结果都出自真实的报告格式化器。只有真实二进制
# 才会展示的是这些报告如何落到屏幕上：帧行
# （`Running (session …, waiting for input)`）属于**模型**，绝不能进入单元；
# 仍停在提示符的会话用暗色的 `⎿ Waiting for input · session …` 行结束单元；
# 回答的头会写明它输入到哪个命令、输入了什么
# （`BashSend(./configure.sh ← demo⏎)`）；最后一个回答的程序已退出，读起来
# 就像普通 `bash` 单元——没有状态行，也没有 `Exit code: 0` 帧。
SESSION="${S}_interactive"
launch "$SESSION" 100 40 "$APP"
submit "$SESSION" "run an interactive installer"

# 最后一个回答里的安装进度条是运行单元的实时屏幕：每一帧**替换**上一帧，
# 所以任何一次取样都不该同时看到它的两行——若进度条被逐帧转发，行就会
# 堆叠。
MAX_BAR=0
for _ in $(seq 1 300); do
	frame="$(pane "$SESSION")"
	rows=$(printf '%s\n' "$frame" | grep -cF "Installing  [")
	[ "$rows" -gt "$MAX_BAR" ] && MAX_BAR=$rows
	if has "$frame" -F "$SETTLED_REPLY"; then break; fi
	sleep 0.05
done
expect_eq "$MAX_BAR" "1" "the install bar showed more than one frame at once (or never showed)"
wait_settled 20 "$SESSION" -F "$SETTLED_REPLY" >/dev/null
SETTLED="$(pane "$SESSION" -S -200)"
echo "==== Phase 124: the interactive demo, settled (with scrollback) ===="
printf '%s\n' "$SETTLED"
expect_has "$SETTLED" -F "● Bash(./configure.sh)" "the launch cell is missing"
expect_has "$SETTLED" -F "⎿  Project name:" "the launch cell does not show the prompt it stopped at"
expect_has "$SETTLED" -F "⎿  Waiting for input · session b7x2k9m1q" "a session still at its prompt has no dim state row"
expect_has "$SETTLED" -F "● BashSend(./configure.sh ← demo⏎)" "the answer cell does not name the command and the input"
expect_has "$SETTLED" -F "Install into ./demo? [Y/n]" "the answer cell does not show the next question"
expect_has "$SETTLED" -F "● BashSend(./configure.sh ← y⏎)" "the last answer's cell is missing"
expect_has "$SETTLED" -F "Created ./demo (3 files)." "the exited program's last output is missing"
expect_lacks "$SETTLED" -F "Running (session" "the model's frame line leaked onto the screen"
expect_lacks "$SETTLED" -F "Exit code: 0" "the exited session's frame leaked onto the screen"
BAR_ROWS="$(printf '%s\n' "$SETTLED" | grep -cF "Installing  [")"
expect_eq "$BAR_ROWS" "1" "the settled conversation should hold the install bar exactly once, in its final state"
expect_has "$SETTLED" -F "Installing  [##########] 100%" "the install bar did not settle at 100%"
WAITING_ROWS="$(printf '%s\n' "$SETTLED" | grep -cF "Waiting for input · session b7x2k9m1q")"
expect_eq "$WAITING_ROWS" "2" "the two cells whose session was still at a prompt should each end on the state row — and the exited one on none"
tmux kill-session -t "$SESSION" 2>/dev/null
echo "==== Phase 124: session cells show the program's output under a dim state row, never the model's frame ===="
