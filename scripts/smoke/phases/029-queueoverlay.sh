#!/usr/bin/env bash
# Phase 29 — the QUEUE follows into the Ctrl+O overlay

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Queue behaviour under the transcript overlay. With turn 1 still streaming, a
# second message is queued and Ctrl+O is opened. The overlay's inline strip
# must show the pending row "  ❯ world". When the turn reaches its next round
# boundary while the overlay is up, the loop drains the queue right there: the
# pending row becomes a real column-0 "❯ world" entry and the turn runs on to
# its summary without the overlay ever closing. Returning with Ctrl+O repaints
# the inline conversation from history.
queue_sess="${S}_queueoverlay"
launch "$queue_sess" 80 60
submit "$queue_sess" "hello there"
wait_for 4 "$queue_sess" -F "Happy"
submit "$queue_sess" "world"
keys "$queue_sess" C-o

overlay_waiting() { pane "$queue_sess" | grep -qF "Transcript" && pane "$queue_sess" | grep -qF "  ❯ world"; }
poll 3 overlay_waiting
overlay_queued="$(pane "$queue_sess")"
dump "overlay with the queued row while turn 1 streams" "$overlay_queued"

# The boundary passes under the overlay; the queued text is consumed there and
# the turn completes.
overlay_done="$(wait_pane 45 "$queue_sess" -E "$SUMMARY_RE")"
dump "overlay after the turn consumed the queued message" "$overlay_done"

# Tail-follow pins the overlay to the bottom, so the dispatched entry sits
# above the viewport: jump to the top and page down until it comes into view.
keys "$queue_sess" Home
sleep 0.2
overlay_world=""
for _ in $(seq 1 12); do
	overlay_world="$(pane "$queue_sess")"
	printf '%s' "$overlay_world" | grep -qE '^❯ world' && break
	keys "$queue_sess" PageDown
	sleep 0.2
done
dump "overlay scrolled to the dispatched user entry" "$overlay_world"

keys "$queue_sess" C-o
sleep 0.6
back_inline="$(pane "$queue_sess" -S -80)"
dump "inline conversation after leaving the overlay" "$back_inline"
tmux kill-session -t "$queue_sess" 2>/dev/null

expect_has "$overlay_queued" -F "  ❯ world" "the Ctrl+O view did not show the pending '  ❯ world' row"
expect_has "$overlay_done" -F "Transcript" "the overlay closed before the running turn consumed the queue"
expect_has "$overlay_world" -E '^❯ world' "no column-0 '❯ world' entry was ever dispatched under the overlay"
expect_has "$overlay_done" -E "$SUMMARY_RE" "the turn did not finish its summary while the overlay was open"
expect_has "$back_inline" -E '^❯ world' "the inline view lost the dispatched 'world' entry after the overlay closed"
expect_has "$back_inline" -E "$SUMMARY_RE" "the inline view lost the turn's summary after the overlay closed"
