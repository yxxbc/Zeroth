#!/usr/bin/env bash
# Phase 7 — finishing a turn *while the Ctrl+O overlay is open*, then quitting with Ctrl+C

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# A turn that completes under the Ctrl+O overlay defers its scrollback commits
# until the viewport returns (invariant 4). Ctrl+O's own return flushes that
# queue; quitting straight out of the overlay must flush it too. It used to
# skip the flush and exit onto the stale live status strip — "esc to
# interrupt" — instead of the settled transcript. Keep a shell around the app
# so the pane outlives the process and the restored terminal can be read.
view_sess="${S}_overlayquit"
launch -n "$view_sess" 80 24 "${SHELL:-/bin/sh}"
# Let the shell paint its prompt before anything is typed into it.
wait_for 6 "$view_sess" -E '[^[:space:]]'

submit "$view_sess" "$CFG_ENV ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN_ABS"
wait_for 10 "$view_sess" -E '^❯'

submit "$view_sess" "hello there"
# The overlay goes up only once the reply is visibly streaming.
wait_for 5 "$view_sess" -F "Happy"
keys "$view_sess" C-o

# The turn must end while the overlay is still open — that is the state whose
# deferred commits the quit path can drop. Wait for the committed summary row.
at_overlay_end="$(wait_pane 21 "$view_sess" -E "$SUMMARY_RE")"
dump "turn finished inside the Ctrl+O overlay" "$at_overlay_end"

# Ctrl+C from inside the overlay: the app exits, the shell prompt returns.
keys "$view_sess" C-c
composer_gone() { lacks "$(pane "$view_sess" -S -40)" -E '^❯[[:space:]]*$'; }
poll 5 composer_gone

restored="$(pane "$view_sess" -S -40)"
dump "restored terminal after quitting from the overlay" "$restored"
tmux kill-session -t "$view_sess" 2>/dev/null

# The precondition: the turn really did finish under the overlay.
if ! has "$at_overlay_end" -E "$SUMMARY_RE"; then
	fail "the turn never finished inside the Ctrl+O overlay (Phase 7 precondition not met — retune the timing)"
else
	# On the restored screen the committed summary must be there, and the live
	# strip must not. The strip is identified by its 'esc to interrupt' hint:
	# 'tokens' alone can appear in a legitimate committed 'Thought for … tokens'
	# cell, so it cannot stand in for the strip.
	expect_has "$restored" -E "$SUMMARY_RE" "after quitting (Ctrl+C) from the overlay, the committed 'Worked for Ns' summary was not restored to the screen — the quit path left the stale live status strip behind"
	expect_lacks "$restored" -F "esc to interrupt" "after quitting (Ctrl+C) from the overlay, the stale live status line ('… esc to interrupt') was still on screen instead of the settled conversation"
fi
