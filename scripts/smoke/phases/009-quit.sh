#!/usr/bin/env bash
# Phase 9 — Ctrl+C clears a typed draft (codex's composer-clear step), and both
# /quit and its /exit alias exit the app.

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Two behaviours, both about leaving the composer:
#
#   clear  Ctrl+C with text in the box empties it and keeps the app running —
#          it is the first rung of the interrupt ladder, not a quit;
#   quit   `/quit` (and its `/exit` alias) exits. The alias resolves to the
#          same registry row, so the palette still lists ONE entry: the counter
#          under the list reads `(1/N)`.
S9="${S}_quit"

# exited SESSION — true once the app has taken the tmux session down, waiting up
# to ~2s for it.
exited() {
	poll 2 eval '! tmux has-session -t "$1" 2>/dev/null'
}

# --- clear, then quit -------------------------------------------------------
launch "$S9" 80 24
type_text "$S9" "a draft the user wants gone"
sleep 0.3
keys "$S9" C-c
sleep 0.4
cleared="$(pane "$S9")"
dump "draft cleared by Ctrl+C" "$cleared"
alive=0
tmux has-session -t "$S9" 2>/dev/null && alive=1

type_text "$S9" "/quit"
sleep 0.3
keys "$S9" Enter
quit_exited=0
exited "$S9" && quit_exited=1
echo "==== Phase 9: alive after the Ctrl+C clear=$alive, exited after /quit=$quit_exited ===="
tmux kill-session -t "$S9" 2>/dev/null

expect_lacks "$cleared" -F "a draft the user" "Ctrl+C did not clear the typed draft from the input box"
[ "$alive" = 1 ] || fail "the app quit on the first Ctrl+C instead of clearing the non-empty input"
[ "$quit_exited" = 1 ] || fail "running /quit did not exit the app"

# --- the alias --------------------------------------------------------------
S9B="${S}_exit"
launch "$S9B" 80 24
type_text "$S9B" "/exit"
sleep 0.3
palette="$(pane "$S9B")"
dump "the palette for /exit" "$(printf '%s\n' "$palette" | tail -12)"
expect_has "$palette" -F "/quit" "typing /exit did not highlight the /quit row (the alias IS the row)"
# One row matched, so the counter reads 1 of N: the alias lookup, not a second
# registry entry (which would read 2).
expect_has "$palette" -E "^\(1/[0-9]+\)| *\(1/[0-9]+\)" "the /exit query did not match exactly one command"

keys "$S9B" Enter
exit_exited=0
exited "$S9B" && exit_exited=1
tmux kill-session -t "$S9B" 2>/dev/null
[ "$exit_exited" = 1 ] || fail "running /exit did not exit the app"
