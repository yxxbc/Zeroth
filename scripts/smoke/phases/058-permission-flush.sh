#!/usr/bin/env bash
# Phase 58 — the conversation stays REACHABLE while a permission prompt is open

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# While a permission prompt is up, the chat above scrolls into the terminal's
# real scrollback instead of being covered by a modal (docs/state/permissions.md).
# That way the user can scroll up and re-read the latest reply, and the prompt
# still closes flush at the bottom with the conversation whole and committed
# exactly once. The old covering modal held the newest screenful in no buffer
# at all — the "terminal scroll is disabled while it asks" bug, worst in kitty;
# the close's purge-rebuild now reflows off the viewport's scroll note.
S58="${S}_permission_flush"
launch "$S58" 80 30

# The turn whose reply must stay reachable while the screen-tall prompt is open.
turn_shown() { has "$(pane "$S58")" -F "esc to interrupt"; }
turn_over() { ! turn_shown; }

submit "$S58" "hello there"

# Wait for the turn to begin before waiting for it to end: the absence loop
# below would otherwise sample before the first frame paints on a loaded
# machine, break immediately, and race the very turn it means to wait out
# (phase 62 failed exactly that way under a full parallel run).
wait_for 20 "$S58" -F "esc to interrupt" ||
	fail "the first turn never started"
poll 30 turn_over || fail "the first turn never ended"
sleep 0.3

submit "$S58" "permission demo please"

# The prompt is drawn tall; wait for its question, then let the frame settle.
if ! wait_settled 15 "$S58" -- -F "Do you want to create hello.py?"; then
	fail "the permission prompt never showed"
fi
prompt_frame="$(pane "$S58")"
dump "the prompt open (screen-tall on a 30-row pane)" "$prompt_frame"

# The whole point: with the prompt open, the earlier reply must live somewhere
# the user can scroll to — on screen or in scrollback (-S reads both) — and
# exactly once, with no replay double-paint.
reach_view="$(pane "$S58" -S -300)"
reach_count="$(printf '%s\n' "$reach_view" | grep -cF "Happy to help")"
note "'Happy to help' reachable while the prompt is open: $reach_count time(s)"

keys "$S58" -l "1"

answered() {
	local now
	now="$(pane "$S58")"
	has "$now" -F "the file is written" && ! has "$now" -F "esc to interrupt"
}
poll 30 answered || fail "the permission was never answered (no 'the file is written' with the spinner gone)"
sleep 0.5

closing_view="$(pane "$S58")"
dump "after answering (the box must be back flush at the bottom)" "$closing_view"
footer_row="$(printf '%s\n' "$closing_view" | grep -nF 'dummy_model_name ·' | tail -1 | cut -d: -f1)"

# The close's purge-rebuild replaces screen and scrollback together, so the
# conversation must be whole and appear exactly once in both.
history_view="$(pane "$S58" -S -300)"
prompt_copies="$(printf '%s\n' "$history_view" | grep -cF '❯ permission demo please')"
reply_copies="$(printf '%s\n' "$history_view" | grep -cF "Happy to help")"

tmux kill-session -t "$S58" 2>/dev/null
note "a prompt scrolls the chat into real scrollback and closes flush"

expect_eq "${reach_count:-0}" "1" \
	"while the prompt is open the earlier reply appears ${reach_count:-0} times in screen+scrollback: the user cannot scroll up to it (the covered rows live in no buffer)"
expect_eq "${footer_row:-0}" "30" \
	"after answering, the footer sits on row ${footer_row:-none} of the 30-row pane: the box is floating above a band of blank rows"
expect_eq "${prompt_copies:-0}" "1" \
	"'❯ permission demo please' appears ${prompt_copies:-0} times in scrollback+screen after the close"
expect_eq "${reply_copies:-0}" "1" \
	"the earlier reply appears ${reply_copies:-0} times in scrollback+screen after the close (the purge rebuild lost or doubled it)"
