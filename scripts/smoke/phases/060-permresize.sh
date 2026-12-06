#!/usr/bin/env bash
# Phase 60 — a RESIZE while a permission prompt is open, then the answer

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# A resize while a permission prompt is open, then the answer
# (docs/state/permissions.md). The resize purge-rebuilds the screen and seats
# the prompt again below the rebuilt tail — a one-way move the ordinary close
# cannot undo. That used to leave the box stranded above a band of blank rows
# (the "newlines under the composer after a resized prompt" bug). The reflow
# records the modal-scrolled state, and closing purge-rebuilds once more: box
# flush with the bottom, every message committed exactly once. Here the answer
# is a reject, so the handful of new rows cannot paper over a leftover hole by
# dragging the box back down.
S60="${S}_permresize"
launch "$S60" 80 44

turn_open() { has "$(pane "$S60")" -F "esc to interrupt"; }
turn_closed() { ! turn_open; }

# Three turns to fill the transcript. Wait for each to START before waiting for
# it to finish: the finished-check looks for the absence of the spinner, so on
# a loaded machine it can sample before the first frame and race the turn.
for line in "hello there" "tell me more about it" "and a little more"; do
	submit "$S60" "$line"
	wait_for 20 "$S60" -F "esc to interrupt" || fail "the turn never started: $line"
	sleep 0.6
	poll 30 turn_closed || fail "the turn never finished: $line"
	sleep 0.3
done

submit "$S60" "permission demo please"
prompt_up=0
if wait_for 15 "$S60" -F "Do you want to create hello.py?"; then
	prompt_up=1
fi

# Shrink the width under the open prompt — this is the purge-rebuild path —
# then let the redraw land before answering.
tmux resize-window -t "$S60" -x 76 -y 44
sleep 0.8
after_resize="$(pane "$S60")"
dump "pane after the mid-prompt resize" "$after_resize"

keys "$S60" -l "3"
rejected() {
	local now
	now="$(pane "$S60")"
	has "$now" -F "left the file alone" && ! has "$now" -F "esc to interrupt"
}
poll 15 rejected || fail "the rejection was never committed"
sleep 0.6

final_view="$(pane "$S60")"
dump "final pane (the box must be back flush at the bottom)" "$final_view"
footer_row="$(printf '%s\n' "$final_view" | grep -nF 'dummy_model_name ·' | tail -1 | cut -d: -f1)"
history_view="$(pane "$S60" -S -200)"
request_copies="$(printf '%s\n' "$history_view" | grep -cF '❯ permission demo please')"

tmux kill-session -t "$S60" 2>/dev/null
note "a resized prompt's close still lands the box flush at the bottom"

if [ "$prompt_up" -ne 1 ]; then
	fail "the permission prompt never showed"
fi
expect_has "$after_resize" -F "Do you want to create hello.py?" "the prompt did not survive the resize"
expect_eq "${footer_row:-0}" "44" \
	"after answering the resized prompt the footer sits on row ${footer_row:-none} of the 44-row pane: the box is floating above a band of blank rows"
expect_eq "${request_copies:-0}" "1" \
	"'❯ permission demo please' appears ${request_copies:-0} times in scrollback+screen"
