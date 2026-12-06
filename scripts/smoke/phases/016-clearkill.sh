#!/usr/bin/env bash
# Phase 16 — /clear MID-TURN kills the generation (codex instead *disables* /new//clear dur

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Our spec says /clear KILLS the generation mid-turn, where codex merely
# disables /new and /clear while a task runs. Fire /clear as the reply
# streams: the screen must go blank with no trace of the turn — no echo, no
# reply text, no live status, no interrupt notice — and the backend has to be
# cancelled, reaped and its channel drained. Otherwise chunks keep arriving
# and recommit into the blank screen (the pre-fix bug). The loop must also
# survive the kill: a fresh message streams and finishes as usual.
sid="${S}_clearkill"
launch "$sid" 80 24
submit "$sid" "$USER_MSG"
wait_for 4 "$sid" -F "Happy" # up to ~4s: let the reply become visibly streaming
submit "$sid" "/clear"
sleep 0.5

# /clear wipes the visible screen and purges the terminal's own scrollback in
# one ANSI write (codex's clear_scrollback_and_visible_screen_ansi: ED2 plus
# the ED3 scrollback purge). So both regions must be blank — a bare
# clear_region(All)/ED2 would leave the old conversation one scroll up.
# Capture the visible screen first, then the scrollback (-S).
cleared_visible="$(pane "$sid")"
dump "captured visible screen (right after /clear mid-stream)" "$cleared_visible"
cleared_history="$(pane "$sid" -S -200)"
dump "captured scrollback (-S -200) right after /clear — must not hold the old turn" "$cleared_history"

# The dummy turn would have kept streaming text, thinking and tool rows for
# several more seconds. Give that window time to pass, then look at the
# visible screen again: anything recommitted would show up here.
sleep 2.5
cleared_after="$(pane "$sid")"
dump "captured visible screen (2.5s after /clear — must still be blank)" "$cleared_after"

# A later turn proves the loop survived the kill. Wait for its summary on the
# visible screen, then take a deep scrollback: the demo reply is taller than
# the rows the summary wait scans, so the `❯` echo (the turn's first row) sits
# above that window.
submit "$sid" "again please"
wait_pane 20.1 "$sid" -- -E "$SUMMARY_RE" >/dev/null # up to ~20s: the fresh turn's summary
after_clear="$(pane "$sid" -S -200)"
dump "captured pane (fresh turn after the /clear kill)" "$after_clear"
tmux kill-session -t "$sid" 2>/dev/null

# Immediately after the clear the screen holds no trace of the turn …
expect_lacks "$cleared_visible" -F "❯ hello there" "the old conversation ('❯ hello there') survived a mid-turn /clear"
# … and the SCROLLBACK is gone too (codex's ED3), not just the visible screen:
# scrolling up after /clear must reveal nothing of the old turn.
expect_lacks "$cleared_history" -F "❯ hello there" "/clear did not purge scrollback — the old conversation ('❯ hello there') is still one scroll up (the ED3 purge is missing)"
expect_lacks "$cleared_visible" -F "esc to interrupt" "the live status line is still up after a mid-turn /clear"
expect_lacks "$cleared_visible" -F "Conversation interrupted" "/clear recorded the interrupt notice — it must wipe, not interrupt"
expect_has "$cleared_visible" -F "dummy_model_name ·" "the idle input box + footer did not reseat after a mid-turn /clear"

# Nothing may recommit while the rest of the turn's schedule would have
# played out (reply text, tool rows, a summary) — that is the backend being
# dead, not merely silent.
for leaked_mark in "Happy" "⎿" "esc to interrupt"; do
	expect_lacks "$cleared_after" -F "$leaked_mark" "the backend kept streaming after a mid-turn /clear ('$leaked_mark' appeared on the cleared screen)"
done
expect_lacks "$cleared_after" -E "$SUMMARY_RE" "the backend kept streaming after a mid-turn /clear (a turn summary appeared on the cleared screen)"

# The fresh turn streamed all the way to its summary.
expect_has "$after_clear" -F "❯ again please" "the message sent after a mid-turn /clear was not echoed"
expect_has "$after_clear" -E "$SUMMARY_RE" "the turn after a mid-turn /clear did not finish (no turn summary)"
