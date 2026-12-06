#!/usr/bin/env bash
# Phase 81 — a turn that FINISHES under the Ctrl+O overlay loses nothing

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Everything a turn commits while the alternate-screen overlay is up is queued on
# the viewport, and the return flushes it above the live region (invariant 4).
# The retired history-window rebuild re-emitted at most one screenful, so the
# rest of an overlay-covered turn fell off the terminal silently — the report
# read "cells hidden until a resize" and "can't scroll back to the reply".
#
# So: submit, open the overlay before the reply starts, let the WHOLE turn run
# underneath it (prose, the Read/Edit/Bash cells, the summary), then return and
# insist on every piece — including the user bubble, which sat on the visible
# screen when the overlay opened and which the old return used to paint over.
S81="${S}_holefree"

# What the turn is made of, in the order it appears.
PARTS=(
	"❯ $USER_MSG"
	"$EXPECT_REPLY"
	"Read(about.py)"
	"Edit(about.py)"
	"Bash(python3 about.py)"
	"$SETTLED_REPLY"
)

launch "$S81" 80 24
submit "$S81" "$USER_MSG"
sleep 0.3 # the bubble is committed; the startup delay still holds the reply
keys "$S81" C-o
sleep 0.3

wait_for 15 "$S81" -F "$SETTLED_REPLY" # the turn ends with the overlay still up
sleep 0.8 # StreamDone, then the summary, land underneath it
keys "$S81" C-o
sleep 0.8

returned="$(pane "$S81" -S -)"
dump "returned after the turn finished under the overlay" "$(printf '%s\n' "$returned" | tail -60)"
for part in "${PARTS[@]}"; do
	expect_has "$returned" -F "$part" "'$part' never reached the terminal after the overlay return (the scrollback hole)"
done
expect_has "$returned" -E "$SUMMARY_RE" "the turn summary never reached the terminal after the overlay return"

screen="$(pane "$S81")"
expect_has "$screen" "^❯" "the composer is missing from the returned screen"
expect_has "$screen" -E "dummy_model_name · .*manual$" "the session footer is missing from the returned screen"

tmux kill-session -t "$S81" 2>/dev/null
