#!/usr/bin/env bash
# Phase 7 — finishing a turn *while the Ctrl+O overlay is open*, then quitting with Ctrl+C

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Quitting out of the Ctrl+O overlay right after a turn finished inside it must
# leave the RESTORED screen holding the committed summary — not the live strip
# the overlay was showing on top of.
#
# The mechanism (docs/ui/overlays.md, invariant 4): commits made while an
# alternate-screen overlay is up queue on the viewport, and a Ctrl+O return
# flushes them. Quitting used to leave through the overlay without that flush,
# so the terminal came back to a stale live strip.
#
# The app runs INSIDE a shell, so the pane outlives it and the restored screen
# can be read after the process exits.
S7="${S}_overlayquit"
launch -n "$S7" 80 24 "/bin/sh"
# Type the command and submit it, rather than passing it to new-session: the
# shell then stays as the app's parent and hands the pane back on exit.
type_text "$S7" "$CFG_ENV ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN_ABS"
submit "$S7" ""

submit "$S7" "$USER_MSG"
# The overlay opens mid-stream, so the turn is unambiguously active.
wait_for 4 "$S7" -F "$EXPECT_REPLY"

keys "$S7" C-o
inside="$(wait_pane 20.1 "$S7" -E "$SUMMARY_RE")" # the turn ends UNDER the overlay
dump "turn finished inside the Ctrl+O overlay" "$inside"

keys "$S7" C-c
sleep 0.5
restored="$(pane "$S7" -S -40)"
dump "restored terminal after quitting from the overlay" "$restored"
tmux kill-session -t "$S7" 2>/dev/null

# The precondition is checked first, and as its own failure: a miss here means
# the timing needs tuning, not the product is broken.
printf '%s' "$inside" | grep -qE "$SUMMARY_RE" ||
	fail "the turn never finished inside the Ctrl+O overlay (Phase 7 precondition not met — retune the timing)"

expect_has "$restored" -E "$SUMMARY_RE" \
	"after quitting from the overlay, the committed summary was not restored — the quit path left the stale live strip behind"
# 'esc to interrupt' is the strip's own marker. ('tokens' is not: a committed
# 'Thought for … tokens' cell legitimately contains it, and an earlier, looser
# pattern mistook that for the strip.)
expect_lacks "$restored" -F "esc to interrupt" \
	"after quitting from the overlay, the stale live status line was still on screen"
