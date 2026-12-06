#!/usr/bin/env bash
# Phase 17 — a terminal RESIZE re-presents the conversation at the new size

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Any resize — including one that only changes the height — must repaint the
# whole frame from history and re-clamp the viewport into the fresh screen.
# The regression this guards against reflowed on width changes alone: a
# height-only resize repainted against the old viewport row, leaving ghost
# composer boxes behind and shoving the transcript out of the window.
#
# We therefore walk through four sizes: finish a turn at 80x24, squash the
# height to 80x12, restore 80x24, narrow the width to 50x24, restore again,
# then squash the height mid-stream to 80x14. Every captured frame must show
# one composer only (a single bare `❯` row, two horizontal rules, one footer
# naming the dummy model) and keep the tail of the conversation in view.
resize_sess="${S}_resize"

# resize_to COLS ROWS — resize, then give the app a moment to repaint.
resize_to() {
	tmux resize-window -t "$resize_sess" -x "$1" -y "$2"
	sleep 0.6
}

# one_composer LABEL FRAME TAIL — the frame shows exactly one composer and
# still contains the turn summary named by TAIL, with no streaming strip.
one_composer() {
	local label="$1" frame="$2" tail="$3" n_prompt n_rule n_foot
	n_prompt="$(count_bare_prompts "$frame")"
	n_rule="$(count_rules "$frame")"
	n_foot="$(count_footers "$frame")"
	if [ "$n_prompt" != "1" ] || [ "$n_rule" != "2" ] || [ "$n_foot" != "1" ]; then
		fail "after the $label the screen does not hold exactly one input box (bare prompts=$n_prompt, rules=$n_rule, footers=$n_foot)"
	fi
	expect_has "$frame" -F "$tail" "after the $label the conversation tail ('$tail') is not in view"
	expect_lacks "$frame" -F "esc to interrupt" "after the $label a stale streaming status line is still on screen"
}

launch "$resize_sess" 80 24
submit "$resize_sess" "hello there"
wait_for 20 "$resize_sess" -E "^$SUMMARY_TURN1 [0-9]+s"

# 1. Height-only change: the composer must be repainted into the 12-row box.
resize_to 80 12
short_frame="$(tmux capture-pane -t "$resize_sess" -p)"
dump "height shrunk to 80x12" "$short_frame"
one_composer "height-only shrink to 80x12" "$short_frame" "$SUMMARY_TURN1"

# 2. Growing back must rebuild the whole tail from history, not merely the
#    rows the small screen happened to keep. Scrollback was purged and
#    rewritten by the resize, so what -S shows is exactly this repaint.
resize_to 80 24
tall_frame="$(tmux capture-pane -t "$resize_sess" -p -S -60)"
dump "height restored to 80x24 (+scrollback)" "$tall_frame"
one_composer "height grow back to 80x24" "$tall_frame" "$SUMMARY_TURN1"
expect_has "$tall_frame" -F "❯ $USER_MSG" "after growing back to 80x24 the user message did not return to view"
expect_has "$tall_frame" -F "$EXPECT_REPLY" "after growing back to 80x24 the reply did not return to view"

# 3. Width change. The emulator rewraps its screen, and the old in-place
#    overwrite used to leave that rewrapped copy behind: after a purge-mode
#    rebuild the user message may appear exactly once in all of visible plus
#    scrollback.
resize_to 50 24
narrow_frame="$(tmux capture-pane -t "$resize_sess" -p -S -200)"
dump "width shrunk to 50x24, full pane" "$narrow_frame"
copies="$(printf '%s\n' "$narrow_frame" | grep -cF "❯ $USER_MSG")"
if [ "$copies" != "1" ]; then
	fail "after a width resize the conversation is duplicated ('❯ $USER_MSG' ×$copies, expected 1) — the reflowed copy was not cleared"
fi
resize_to 80 24

# 4. Height change while the reply is still arriving. The repaint resets the
#    committed counter and the in-flight text re-commits itself at the new
#    size; the turn still ends on its summary ($SUMMARY_TURN2, the second
#    turn's verb).
submit "$resize_sess" "again please"
sleep 0.7
tmux resize-window -t "$resize_sess" -x 80 -y 14
mid_frame="$(wait_pane 20.1 "$resize_sess" -E "^$SUMMARY_TURN2 [0-9]+s")"
dump "height shrunk mid-stream, turn settled at 80x14" "$mid_frame"
one_composer "mid-stream height shrink to 80x14" "$mid_frame" "$SUMMARY_TURN2"

tmux kill-session -t "$resize_sess" 2>/dev/null
