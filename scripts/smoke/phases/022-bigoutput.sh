#!/usr/bin/env bash
# Phase 22 — a `!` command with HUGE output is CAPPED IN MEMORY, not buffered whole

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# A `!` shell command that prints more than the cap (~100KB) must be trimmed as
# it arrives instead of buffered whole (docs/input/shell-command.md):
#
#   * the cell renders the retained head INLINE. The `!` cell never folds, so
#     there is no `+N lines (ctrl+o to expand)` hint — the tail of the retained
#     output, then a `…` row of its own, then the composer.
#   * no temp file appears: holding the full output on disk is exactly the
#     buffering the cap exists to avoid.
#   * the Ctrl+O view, which opens pinned to the bottom, ends on the same `…`.
S22="${S}_bigoutput"

# Sweep first, so the "no temp file" check can only see what this run made. The
# feature is gone, so the expected count is zero either way.
rm -f /tmp/zeroth-shell-*.txt 2>/dev/null

launch "$S22" 80 24

# `seq 1 50000` is roughly 280KB over many rows — far past the cap — and the
# digits contain no `…`, so a `…` on screen can only be the truncation marker.
submit "$S22" "!seq 1 50000"

# The retained head is thousands of committed rows; the visible pane settles on
# the cell's tail: the last kept numbers, the `…` row, the composer. Waiting on
# a `…`-only row is therefore waiting for the cap to have been applied.
capped="$(wait_settled 30 "$S22" -S -40 -- -E '^[[:space:]]+…[[:space:]]*$')"
dump "huge !output capped in memory, shown whole" "$capped"

tmpfiles="$(ls /tmp/zeroth-shell-*.txt 2>/dev/null | wc -l | tr -d ' ')"
echo "tmpfiles=[$tmpfiles]"

tmux send-keys -t "$S22" C-o
overlay="$(wait_pane 3 "$S22" -F "Transcript")"
dump "Ctrl+O overlay, opened at the bottom — the truncation marker" "$overlay"

tmux kill-session -t "$S22" 2>/dev/null

expect_has "$capped" -E '^[[:space:]]+[0-9]+[[:space:]]*$' \
	"the retained head's rows are not in view — the shell cell should show its output inline"
expect_lacks "$capped" -F "ctrl+o to expand" \
	"a huge !output showed a '+N lines (ctrl+o to expand)' fold hint — the shell cell shows its whole output inline"
expect_has "$capped" -E '^[[:space:]]+…[[:space:]]*$' \
	"the inline cell did not end with the '…' truncation marker for the capped output"
if [ "${tmpfiles:-missing}" != 0 ]; then
	fail "a huge !output wrote a temp file ($tmpfiles found) — output must be capped in memory, not saved"
fi
expect_has "$overlay" -F "…" \
	"the Ctrl+O view did not append a '…' truncation marker for the capped output"
