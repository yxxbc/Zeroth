#!/usr/bin/env bash
# Phase 89 — the COMPOSER'S TERMINAL SHORTCUTS

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# 输入框里的终端快捷键（docs/input/textarea.md）。每次移动光标后紧跟一段
# 输入，让光标位置可见：Ctrl+A/E 跳到行首/行尾，空闲 Ctrl+B 左移一格
# （此时没有可转入后台的任务），Alt+B 回退一个单词，Ctrl+W 删掉一个 unix
# 单词，Ctrl+U 清掉整行，Ctrl+H 退格。全程只改草稿，从不提交。
SESSION="${S}_termkeys"
send_key() { tmux send-keys -t "$SESSION" "$@"; }
type_text() { tmux send-keys -t "$SESSION" -l "$1"; }
snap() { tmux capture-pane -t "$SESSION" -p; }

launch "$SESSION" 100 24
type_text "alpha beta"
sleep 0.2
send_key C-a
type_text "zero "
sleep 0.2
AT_HOME="$(snap)"
send_key C-e
type_text " delta"
sleep 0.2
AT_END="$(snap)"
send_key M-b
type_text "X"
sleep 0.2
AFTER_WORD_BACK="$(snap)"
send_key C-e
send_key C-w
sleep 0.2
AFTER_KILL_WORD="$(snap)"
send_key C-u
sleep 0.2
AFTER_KILL_LINE="$(snap)"
type_text "ab"
send_key C-b
type_text "Y"
sleep 0.2
AFTER_LEFT="$(snap)"
send_key C-e
send_key C-h
sleep 0.2
AFTER_BACKSPACE="$(snap)"
tmux kill-session -t "$SESSION" 2>/dev/null
echo "==== Phase 89: terminal editing shortcuts in the composer ===="
expect_has "$AT_HOME" -F "zero alpha beta" "Ctrl+A did not move to the line start (typed text not at the front)"
expect_has "$AT_END" -F "zero alpha beta delta" "Ctrl+E did not move to the line end"
expect_has "$AFTER_WORD_BACK" -F "zero alpha beta Xdelta" "Alt+B did not step back one word"
if ! printf '%s' "$AFTER_KILL_WORD" | grep -qF "zero alpha beta" ||
	printf '%s' "$AFTER_KILL_WORD" | grep -qF "Xdelta"; then
	fail "Ctrl+W did not rub out the last word"
fi
expect_lacks "$AFTER_KILL_LINE" -F "zero alpha" "Ctrl+U did not kill the line"
expect_has "$AFTER_LEFT" -F "aYb" "idle Ctrl+B did not step the cursor left"
if ! printf '%s' "$AFTER_BACKSPACE" | grep -qF "aY" || printf '%s' "$AFTER_BACKSPACE" | grep -qF "aYb"; then
	fail "Ctrl+H did not backspace"
fi
