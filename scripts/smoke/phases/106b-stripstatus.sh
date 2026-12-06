#!/usr/bin/env bash
# Phase 106b — the STATUS LINE itself

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Past the preview slot the live layout starves the strip, and the spinner row
# used to be dropped outright — the elapsed time and the token tally with it.
# It has to freeze into scrollback instead ("freeze the status indicator if
# it's not visible in the active window"). A wedged backend keeps the turn open
# so that neither sample below races a turn that finished on its own.
S106B="${S}_stripstatus"
launch "$S106B" 80 4 "env $CFG_ENV_NOHIST ZEROTH_STALL_MS=60000 $BIN"

submit "$S106B" "stall please"
sleep 2

live="$(tmux capture-pane -t "$S106B" -p)"
scrollback="$(tmux capture-pane -t "$S106B" -p -S -40)"

dump "a 4-row terminal — the status line is off-screen" "$live"
expect_lacks "$live" -F "esc to interrupt" \
	"the region fits the status line; the fixture must starve the strip"

dump "…but frozen in scrollback" "$scrollback"
expect_has "$scrollback" -F "esc to interrupt" \
	"the starved status line vanished instead of freezing into scrollback"

tmux kill-session -t "$S106B" 2>/dev/null || true
