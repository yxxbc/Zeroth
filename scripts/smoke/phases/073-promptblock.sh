#!/usr/bin/env bash
# Phase 73 — a UserPromptSubmit hook BLOCKS the prompt

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# A UserPromptSubmit hook may refuse a prompt outright (docs/tools/hooks.md).
# The dummy backend scripts exactly one PromptBlocked event for the text below;
# the loop then unwinds the submission — the sent echo is popped out of history
# and repainted away, the draft returns to the composer, and the notice is
# committed as the single red line. So the prompt text must survive in exactly
# one place on screen: the composer. Two copies mean the sent echo came back.
S73="${S}_promptblock"
blocked="hook demo: block my prompt"
launch "$S73" 100 30
submit "$S73" "$blocked"

frame="$(wait_pane 10 "$S73" -S -200 -- -F "Prompt blocked by")"
dump "captured pane (prompt blocked by hook)" "$frame"

expect_has "$frame" -F "Prompt blocked by UserPromptSubmit hook: no prompts about hooks" \
	"the block notice is missing, or it lost the hook's name or reason"

# Count the prompt's owner: 1 = the composer got its draft back, 0 = the draft
# was swallowed, 2+ = the rolled-back echo is still on screen.
copies="$(printf '%s\n' "$frame" | awk -v t="$blocked" 'index($0, t) { n++ } END { print n + 0 }')"
if [ "$copies" -ne 1 ]; then
	fail "the blocked prompt appears $copies time(s); expected only the composer's copy (sent echo popped, draft restored)"
fi

keys "$S73" C-c C-c
sleep 0.3
tmux kill-session -t "$S73" 2>/dev/null || true
