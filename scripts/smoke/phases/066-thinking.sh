#!/usr/bin/env bash
# Phase 66 — the THINKING STREAM

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# the THINKING STREAM (docs/ui/thinking-stream.md). The model's
# chain-of-thought used to be counted and thrown away; now it streams live in
# the strip under a `● Thinking…` header over the `⎿` gutter, and COLLAPSES at
# the phase's end into one bullet-less committed
# `Thought for {n} · {t} tokens (ctrl+o to expand)` line — the reasoning text
# itself never reaching scrollback (it expands in Ctrl+O instead). Driven
# against the dummy's canned two-line reasoning: poll for the live block, then
# for the settled cell, and assert the thought's text is nowhere in the
# committed scrollback. Then the same turn with ZEROTH_SHOW_THINKING=0
# must show neither.
S66="${S}_thinking"
launch "$S66" 80 24
submit "$S66" "$USER_MSG"
# The live block: 一条 `Thinking… · N toks` 头，正文默认**不**展开（展开在
# Ctrl+O 里）。所以轮询等的是这条头，而不是思考的正文——正文从来不进实时块，
# 等它只会把整个 15 秒跑满，然后拿收拢后的最后一帧去做断言。
#
# 头会随脉冲闪：隐藏的半周期里 `●` 被抹成两个空格、标签留在原列
# （`docs/ui/tool-pulse.md`），所以匹配要允许两种形态。
think_live=""
think_live_header=0
for _ in $(seq 1 150); do # up to ~15s
	# 连回滚一起抓：回合的输出比 24 行窗口高，实时块会先被顶出可见区。
	frame="$(tmux capture-pane -t "$S66" -p -S -200)"
	# 带上计数的那一帧才是要断言的：第一帧头已经在了，token 还是 0。
	if printf '%s' "$frame" | grep -qE "^(● |  )Thinking… · [0-9]+ toks"; then
		think_live="$frame"
		think_live_header=1
		break
	fi
	if printf '%s' "$frame" | grep -qE "^(● |  )Thinking…"; then
		think_live="$frame"
		think_live_header=1
	fi
	sleep 0.1
done
echo "==== Phase 66: captured pane (the live thinking block) ===="
printf '%s\n' "$think_live"
if [ "$think_live_header" -ne 1 ]; then
	fail "the live 'Thinking…' header never showed while the model thought"
fi
# 实时头带上已经数到的 token：`Thinking… · 22 toks`。
expect_has "$think_live" -E "^(● |  )Thinking… · [0-9]+ toks" "the live header does not carry the running token count"
# 正文不在这里：实时块只报进度，思考内容要 Ctrl+O 展开（下面断言）。
expect_lacks "$think_live" -F "Let me read the file first." "the chain-of-thought leaked into the live block; it belongs to Ctrl+O"
# Invariant 4, LIVE: the block goes up over a finalised segment, so the header
# sits under a blank row instead of butting against the paragraph that was
# streaming (the reported bug — the flush used to wait for the phase's end, so
# the spacer only appeared when the cell collapsed, jolting it down a row).
# The header is matched with OR without its bullet: a live `●` blinks, so the
# frame that first carried the thought may have caught it hidden — two blanks
# where the bullet was, the label still in its column (docs/ui/tool-pulse.md).
if ! printf '%s' "$think_live" | grep -B 1 -E "^(● |  )Thinking…" | head -1 | grep -qE "^[[:space:]]*$"; then
	fail "the live '● Thinking…' header is not preceded by a blank row: the segment before it was not finalised (invariant 4)"
fi
# …then the collapsed cell, once the phase ends.
think_done="$(wait_pane 20 "$S66" -S -80 -- -E "^Thought for [0-9]+s")" # up to ~20s
echo "==== Phase 66: captured pane + scrollback (the collapsed thought) ===="
printf '%s\n' "$think_done"
expect_has "$think_done" -E "^Thought for [0-9]+s · [0-9]+ tokens \(ctrl\+o to expand\)" "the phase never collapsed into a bullet-less 'Thought for Ns · N tokens (ctrl+o to expand)' line"
# …bullet-less and at the edge: a settled thought is turn meta, so nothing may
# prefix it, not even the bullet's two blank columns.
expect_lacks "$think_done" -E "^[^[:space:]]+ Thought for " "the settled line carries a bullet; it must read like the turn summary ('Worked for Ns')"
expect_lacks "$think_done" -E "^[[:space:]]+Thought for " "the settled line is inset; it must start at the edge like the turn summary ('Worked for Ns')"
expect_lacks "$think_done" -F "Then edit it and run it." "the chain-of-thought reached scrollback; only the collapsed cell may commit"
# Invariant 4: a phase that ends MID-REPLY must finalise the assistant text
# before it (the ToolStart dance), so the cell is its own block rather than a
# line spliced into the paragraph that was streaming. The dummy's default turn
# is exactly that shape — text, then thinking — so the row above the cell must
# be blank, and the reply must resume as a fresh `● …` bullet below it.
if ! printf '%s' "$think_done" | grep -B 1 -E "^Thought for" | head -1 | grep -qE "^[[:space:]]*$"; then
	fail "the thought cell was spliced into the streaming reply instead of following a finalised segment (invariant 4)"
fi
# Ctrl+O expands it back.
tmux send-keys -t "$S66" C-o
sleep 0.6
# 翻页器开在底部；思考单元格在对话开头，先跳回顶部再找它的正文。
tmux send-keys -t "$S66" Home
sleep 0.4
think_overlay="$(tmux capture-pane -t "$S66" -p -S -200)"
if ! printf '%s' "$think_overlay" | grep -qF "Then edit it and run it."; then
	echo "==== Phase 66: captured overlay ===="
	printf '%s\n' "$think_overlay"
	fail "the Ctrl+O transcript did not expand the thought's chain-of-thought"
fi
tmux send-keys -t "$S66" C-o
sleep 0.3
tmux kill-session -t "$S66" 2>/dev/null

# The off switch: same turn, ZEROTH_SHOW_THINKING=0 → neither the live
# block nor the collapsed cell, and the turn still settles normally.
S66B="${S}_nothinking"
APP_NOTHINK="env $CFG_ENV_NOHIST ZEROTH_SHOW_THINKING=0 ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN"
launch "$S66B" 80 24 "$APP_NOTHINK"
submit "$S66B" "$USER_MSG"
nothink="$(wait_pane 25 "$S66B" -S -80 -- -E "^$SUMMARY_RE")" # up to ~25s
echo "==== Phase 66: captured pane (ZEROTH_SHOW_THINKING=0) ===="
printf '%s\n' "$nothink"
expect_has "$nothink" -E "^$SUMMARY_RE" "the turn never settled with the thinking display off"
expect_lacks "$nothink" -E "Thinking…|Thought for" "ZEROTH_SHOW_THINKING=0 still showed the model's thinking"
tmux kill-session -t "$S66B" 2>/dev/null

# Esc MID-THOUGHT settles the open phase as a cell that keeps its own
# duration (docs/ui/thinking-stream.md). The interrupt used to stop the turn's
# clocks first — the thinking clock with them — so the phase it then settled
# read `Thought for 0s` however long the model had thought, right above the
# receipt saying how long the turn ran (docs/input/interrupt.md). The dummy's
# canned reasoning takes ≈1.8s, so Esc lands once the status line has
# counted a whole second of it.
S66C="${S}_thinkint"
launch "$S66C" 80 24
submit "$S66C" "$USER_MSG"
if ! wait_for 15 "$S66C" -F "Thinking for 1s"; then
	fail "the status line never counted a second of thinking, so the mid-thought Esc was not probed"
fi
keys "$S66C" Escape
thinkint="$(wait_settled 5 "$S66C" -S -80 -- -F "Conversation interrupted")"
echo "==== Phase 66: captured pane (Esc mid-thought) ===="
printf '%s\n' "$thinkint"
tmux kill-session -t "$S66C" 2>/dev/null
expect_has "$thinkint" -F "Conversation interrupted" "Esc mid-thought did not interrupt the turn"
expect_has "$thinkint" -E "^Thought for [1-9][0-9]*s · " "the thought settled by the Esc lost its duration (it read 'Thought for 0s' after a second of thinking)"
