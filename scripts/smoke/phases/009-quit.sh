#!/usr/bin/env bash
# Phase 9 — Ctrl+C clears a typed draft (codex's composer-clear step), and both
# /quit and its /exit alias exit the app.

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# First Ctrl+C with a non-empty composer is a CLEAR, not a quit: the draft
# disappears and the process stays up. Only a second one (on an empty box)
# would leave. Then `/quit`, run from the palette, must end the process — and
# with it the tmux session. `/exit` is an alias: same single palette row, same
# exit.
draft_sess="${S}_quit"
launch "$draft_sess" 80 24

type_text "$draft_sess" "a draft the user wants gone"
wait_for 3 "$draft_sess" -F "a draft the user"

keys "$draft_sess" C-c
draft_gone() { lacks "$(pane "$draft_sess")" -F "a draft the user"; }
poll 3 draft_gone
cleared="$(pane "$draft_sess")"
dump "draft cleared by Ctrl+C" "$cleared"

still_running=0
tmux has-session -t "$draft_sess" 2>/dev/null && still_running=1

type_text "$draft_sess" "/quit"
wait_for 3 "$draft_sess" -F "/quit"
keys "$draft_sess" Enter
quit_exited=0
wait_gone 5 "$draft_sess" && quit_exited=1

note "alive after Ctrl+C clear=$still_running, exited after /quit=$quit_exited"
tmux kill-session -t "$draft_sess" 2>/dev/null

expect_lacks "$cleared" -F "a draft the user" "Ctrl+C did not clear the typed draft from the input box"
[ "$still_running" -eq 1 ] ||
	fail "the app quit on the first Ctrl+C instead of clearing the non-empty input"
[ "$quit_exited" -eq 1 ] ||
	fail "running /quit did not exit the app"

# `/exit` resolves to the same palette row. The row is still labelled /quit —
# one registry entry, reached by alias — and the counter under the list reads
# `(1/N)`, so a second row would show 2.
alias_sess="${S}_exit"
launch "$alias_sess" 80 24

type_text "$alias_sess" "/exit"
alias_pane="$(wait_pane 3 "$alias_sess" -F "/quit")"
dump "the palette for /exit" "$(printf '%s\n' "$alias_pane" | tail -12)"

expect_has "$alias_pane" -F "/quit" "typing /exit did not highlight the /quit row (the alias is the row)"
expect_has "$alias_pane" -E "^\(1/[0-9]+\)| *\(1/[0-9]+\)" "the /exit query did not match exactly one command"

keys "$alias_sess" Enter
alias_exited=0
wait_gone 5 "$alias_sess" && alias_exited=1
tmux kill-session -t "$alias_sess" 2>/dev/null

[ "$alias_exited" -eq 1 ] ||
	fail "running /exit did not exit the app"
