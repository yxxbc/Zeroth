#!/usr/bin/env bash
# Phase 35 — a Ctrl+O round trip MID-STREAM keeps the already-streamed partial reply on the

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# The dummy backend streams the first half of its reply, then deliberately
# thinks for a little over a second. For that stretch the streaming buffer
# holds text and no further chunk is coming — the one window where we can
# drop into the overlay and come straight back without the screen having a
# chance to heal itself. Before the fix the restored screen replayed history
# only, so the committed partial disappeared until the next chunk pushed the
# whole partial in again: rows vanished, then flickered back, and long replies
# left duplicates in the terminal's scrollback.
MS="${S}_midstream"
launch "$MS" 80 24
submit "$MS" "hello there"

# Head into the overlay exactly once the thinking pause is on screen: by then
# the first half of the reply has arrived and its rows are committed.
paused=0
wait_for 6 "$MS" -F "Thinking for" && paused=1
keys "$MS" C-o
sleep 0.15
keys "$MS" C-o # back out at once, still well inside the pause
sleep 0.15

restored="$(pane "$MS" -S -60)"
dump "back from Ctrl+O with the pause still running" "$restored"

# Run the turn out and count the reply: a correct catch-up adds nothing, so
# the text has to be on screen exactly once.
finished="$(wait_pane 20 "$MS" -S -80 -- -E "^$SUMMARY_RE")"
appearances="$(printf '%s\n' "$finished" | grep -cF "Happy to help")"
tmux kill-session -t "$MS" 2>/dev/null

if [ "$paused" -ne 1 ]; then
	fail "precondition — the thinking pause was never observed, so the mid-stream return was not probed (retune the timing)"
fi
expect_has "$restored" -F "esc to interrupt" "precondition — the turn was no longer in flight when the overlay returned (too slow to probe the bug)"
expect_has "$restored" -F "Happy to help" "the streamed partial reply vanished from the restored screen after a mid-stream Ctrl+O round trip (the disappear-then-flicker bug)"
if [ "$appearances" -ne 1 ]; then
	fail "the reply text appears $appearances times after the turn settled (expected exactly 1 — the overlay catch-up re-inserted rows the screen already had)"
fi
