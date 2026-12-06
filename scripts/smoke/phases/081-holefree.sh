#!/usr/bin/env bash
# Phase 81 — a turn that FINISHES under the Ctrl+O overlay loses nothing

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# A turn that runs to completion while the Ctrl+O overlay is up must lose
# nothing. Commits made under an alternate-screen overlay queue on the viewport,
# and the return flushes them above the live region (invariant 4). The retired
# history-window rebuild re-emitted at most one screenful, so the rest of an
# overlay-covered turn silently vanished from the terminal — the reported
# "cells hidden until a resize" / "can't scroll back to the reply" hole. This
# phase submits, opens the overlay before the reply streams, lets the WHOLE turn
# (text, the Read/Edit/Bash cells, the summary) finish underneath it, then
# returns and insists every piece reached screen+scrollback. That includes the
# user bubble: it sat on the visible screen when the overlay opened, and the old
# return's window rewrite used to paint over it.
HOLE_SESSION="${S}_holefree"
launch "$HOLE_SESSION" 80 24
submit "$HOLE_SESSION" "$USER_MSG"
sleep 0.3 # the bubble commits; the reply has not started (startup delay)
tmux send-keys -t "$HOLE_SESSION" C-o
sleep 0.3
wait_for 15 "$HOLE_SESSION" -F "$SETTLED_REPLY" # the turn finishes while the overlay is up
sleep 0.8 # StreamDone + the Done-for summary land under the overlay
tmux send-keys -t "$HOLE_SESSION" C-o
sleep 0.8

hole_free="$(pane "$HOLE_SESSION" -S -)"
echo "==== Phase 81: returned after the turn finished under the overlay ===="
printf '%s\n' "$hole_free" | tail -60
for marker in "❯ $USER_MSG" "$EXPECT_REPLY" "Read(about.py)" "Edit(about.py)" "Bash(python3 about.py)" "$SETTLED_REPLY"; do
	expect_has "$hole_free" -F "$marker" "'$marker' never reached the terminal after the overlay return (the scrollback hole)"
done
expect_has "$hole_free" -E "$SUMMARY_RE" "the turn summary never reached the terminal after the overlay return (the scrollback hole)"

hole_screen="$(pane "$HOLE_SESSION")"
expect_has "$hole_screen" "^❯" "the composer is missing from the returned screen"
expect_has "$hole_screen" -E "dummy_model_name · .*manual$" "the session footer is missing from the returned screen"
tmux kill-session -t "$HOLE_SESSION" 2>/dev/null
