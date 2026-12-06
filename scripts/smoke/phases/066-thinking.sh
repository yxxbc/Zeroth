#!/usr/bin/env bash
# Phase 66 — the THINKING STREAM

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# The thinking stream (docs/ui/thinking-stream.md). The model's chain of
# thought is reported, not discarded: while it runs, the strip shows a
#   ● Thinking… · N toks
# header over the `⎿` gutter (the reasoning prose itself is NOT in the live
# block), and when the phase ends it collapses into a single bullet-less
# committed row
#   Thought for {n} · {t} tokens (ctrl+o to expand)
# with no reasoning text in scrollback. Ctrl+O expands the prose back. Checks:
# the live header and its token count; the live block stays free of the prose
# and sits under a blank row (invariant 4); the collapsed cell's shape; the
# Ctrl+O expansion; ZEROTH_SHOW_THINKING=0 hiding both forms while the turn
# still settles; and an Esc mid-thought keeping the thought's own duration.
think_sess="${S}_thinking"
launch "$think_sess" 80 24
submit "$think_sess" "$USER_MSG"

# The header pulses: in its hidden half-cycle the `●` is blanked to two spaces
# while the label stays in its column (docs/ui/tool-pulse.md), so match both
# shapes. Poll for the frame that carries the RUNNING COUNT — the first frame
# already has the header but still says `0 toks`. Capture scrollback too: the
# turn is taller than 24 rows and the block gets pushed out of view.
live_screen=""
saw_live=0
read_live() {
	live_screen="$(pane "$think_sess" -S -200)"
	if has "$live_screen" -E "^(● |  )Thinking… · [0-9]+ toks"; then
		saw_live=1
		return 0
	fi
	has "$live_screen" -E "^(● |  )Thinking…" && saw_live=1
	return 1
}
poll 15 read_live
dump "the live thinking block" "$live_screen"

# A row sits between the block and the paragraph before it — otherwise the
# segment was not finalised (invariant 4).
blank_above() { # CONTENT PATTERN
	has "$(grep -B 1 -E "$2" <<<"$1" | head -1)" -E '^[[:space:]]*$'
}

[ "$saw_live" -eq 1 ] ||
	fail "the live 'Thinking…' header never showed while the model thought"
expect_has "$live_screen" -E "^(● |  )Thinking… · [0-9]+ toks" \
	"the live header does not carry the running token count"
# The prose is not in the live block: it belongs to Ctrl+O.
expect_lacks "$live_screen" -F "Let me read the file first." \
	"the chain-of-thought leaked into the live block; it belongs to Ctrl+O"
blank_above "$live_screen" "^(● |  )Thinking…" ||
	fail "the live '● Thinking…' header is not preceded by a blank row: the segment before it was not finalised (invariant 4)"

# The phase's end collapses it to one committed row.
settled_cell="$(wait_pane 20 "$think_sess" -S -80 -- -E "^Thought for [0-9]+s")"
dump "the collapsed thinking cell" "$settled_cell"

expect_has "$settled_cell" -E "^Thought for [0-9]+s · [0-9]+ tokens \(ctrl\+o to expand\)" \
	"the phase never collapsed into a bullet-less 'Thought for Ns · N tokens (ctrl+o to expand)' line"
# Turn meta, so nothing may prefix the row — not even the bullet's two blank
# columns; it must read like "Worked for Ns".
expect_lacks "$settled_cell" -E "^[^[:space:]]+ Thought for " "the settled line carries a bullet; it must read like the turn summary ('Worked for Ns')"
expect_lacks "$settled_cell" -E "^[[:space:]]+Thought for " "the settled line is inset; it must start at the edge like the turn summary ('Worked for Ns')"
expect_lacks "$settled_cell" -F "Then edit it and run it." "the chain-of-thought reached scrollback; only the collapsed cell may commit"
# Invariant 4 again: the cell follows a finalised segment (blank row above).
blank_above "$settled_cell" "^Thought for" ||
	fail "the thought cell was spliced into the streaming reply instead of following a finalised segment (invariant 4)"

# --- Ctrl+O expands the reasoning again --------------------------------------
keys "$think_sess" C-o
wait_for 5 "$think_sess" -F "q/esc/ctrl+o to quit" ||
	fail "Ctrl+O did not open the transcript"
# The pager opens at the bottom; the thought cell is near the top of the turn.
keys "$think_sess" Home
overlay_screen=""
overlay_found=0
read_overlay() {
	overlay_screen="$(pane "$think_sess" -S -200)"
	has "$overlay_screen" -F "Then edit it and run it." && { overlay_found=1; return 0; }
	return 1
}
poll 3 read_overlay
if [ "$overlay_found" -ne 1 ]; then
	dump "the Ctrl+O overlay" "$overlay_screen"
	fail "the Ctrl+O transcript did not expand the thought's chain-of-thought"
fi
keys "$think_sess" C-o
wait_for 5 "$think_sess" -E '^❯'
tmux kill-session -t "$think_sess" 2>/dev/null

# --- the off switch ----------------------------------------------------------
# Same turn with ZEROTH_SHOW_THINKING=0: neither the live block nor the
# collapsed cell, and the turn still reaches its normal "Worked for Ns" row.
quiet_sess="${S}_nothinking"
quiet_app="env $CFG_ENV_NOHIST ZEROTH_SHOW_THINKING=0 ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN"
launch "$quiet_sess" 80 24 "$quiet_app"
submit "$quiet_sess" "$USER_MSG"
quiet_screen="$(wait_pane 25 "$quiet_sess" -S -80 -- -E "^$SUMMARY_RE")"
dump "ZEROTH_SHOW_THINKING=0" "$quiet_screen"
expect_has "$quiet_screen" -E "^$SUMMARY_RE" "the turn never settled with the thinking display off"
expect_lacks "$quiet_screen" -E "Thinking…|Thought for" "ZEROTH_SHOW_THINKING=0 still showed the model's thinking"
tmux kill-session -t "$quiet_sess" 2>/dev/null

# --- Esc mid-thought ---------------------------------------------------------
# The interrupt used to stop the turn's clocks first — the thinking clock among
# them — so the phase it then settled read "Thought for 0s" however long the
# model had thought, right above the receipt giving the turn's real duration
# (docs/input/interrupt.md). The canned reasoning runs ≈1.8s, so wait until the
# status line has counted one whole second, then press Esc.
esc_sess="${S}_thinkint"
launch "$esc_sess" 80 24
submit "$esc_sess" "$USER_MSG"
wait_for 15 "$esc_sess" -F "Thinking for 1s" ||
	fail "the status line never counted a second of thinking, so the mid-thought Esc was not probed"
keys "$esc_sess" Escape
interrupted="$(wait_settled 5 "$esc_sess" -S -80 -- -F "Conversation interrupted")"
dump "Esc mid-thought" "$interrupted"
tmux kill-session -t "$esc_sess" 2>/dev/null

expect_has "$interrupted" -F "Conversation interrupted" "Esc mid-thought did not interrupt the turn"
expect_has "$interrupted" -E "^Thought for [1-9][0-9]*s · " "the thought settled by the Esc lost its duration (it read 'Thought for 0s' after a second of thinking)"
