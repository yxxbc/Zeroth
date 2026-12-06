#!/usr/bin/env bash
# Phase 50 — /compact runs codex's summarization turn against the dummy and lands the marke

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# The compact path (docs/architecture/compact.md) treats /compact as codex's
# summarize turn: the dummy's canned summary is streamed into the compact
# buffer but never painted, and only the marker cell reaches the conversation.
# An empty session refuses the command with a toast. Once a real turn exists,
# the transcript above stays put, the summary text stays invisible, and the
# Ctrl+D derivation switches to the SUMMARY_PREFIX bridge: the prior assistant
# reply drops out of context while the user text survives.
sess="${S}_compact"
launch "$sess" 80 24

# Nothing has been said yet — /compact should only flash its warning.
type_text "$sess" "/compact"
sleep 0.3
keys "$sess" Enter
blank_compact="$(wait_pane 3 "$sess" -S -20 -- -F "Nothing to compact")"
dump "captured pane (/compact with nothing to compact)" "$blank_compact"

# Put one real turn on the transcript; every canned reply closes on the same
# hand-off sentence, so wait for it to appear and the screen to stop moving.
submit "$sess" "hello there"
wait_settled 12 "$sess" -F "$SETTLED_REPLY"

type_text "$sess" "/compact"
sleep 0.3
keys "$sess" Enter
compacted="$(wait_pane 20 "$sess" -S -80 -- -F "Context compacted")"
dump "captured pane (after /compact — marker cell, summary never rendered)" "$compacted"

# After compaction the derived context should carry the bridge instead of the
# old reply.
keys "$sess" C-d
sleep 0.6
derived="$(pane "$sess")"
dump "captured pane (Ctrl+D context-debug after /compact)" "$derived"
keys "$sess" q
sleep 0.4
tmux kill-session -t "$sess" 2>/dev/null

note "/compact — empty-reject, marker cell, hidden summary, compacted Ctrl+D"
expect_has "$blank_compact" -F "Nothing to compact" \
	"an empty conversation did not answer /compact with the 'Nothing to compact' toast"
expect_has "$compacted" -F "Context compacted" \
	"the '● Context compacted' cell was never committed"
expect_has "$compacted" -F "hello there" \
	"the transcript above the compaction marker was lost (the append-only view regressed)"
expect_lacks "$compacted" -F "canned handoff summary" \
	"the streamed summary was painted into the conversation instead of staying hidden"
expect_has "$derived" -F "A previous model worked on this problem" \
	"Ctrl+D lacks the SUMMARY_PREFIX bridge — the context was not derived as compacted"
expect_lacks "$derived" -F "Happy to help" \
	"the old assistant reply still appears in the compacted derivation"
expect_has "$derived" -F "hello there" \
	"the compacted derivation dropped the recent user message (the budget walk should retain it)"
