#!/usr/bin/env bash
# Phase 8 — Esc INTERRUPTS a streaming turn (codex-style) instead of quitting

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# While a reply is still arriving, Esc must cancel the generation rather than
# exit the app. What the screen should then hold, per docs/input/interrupt.md:
#   - the fragment that had already streamed stays visible;
#   - the red `Conversation interrupted` line is committed;
#   - the live "esc to interrupt" strip is gone;
#   - the turn's receipt — the same "Worked for Ns · ≈N tokens" summary a
#     complete turn gets — sits BELOW the notice. The dummy backend reports no
#     usage here, so the whole tally comes from the tokenizer and is marked
#     approximate with `≈`.
# The process has to remain usable afterwards: a second prompt streams and
# finishes normally, giving the screen its second summary. (Esc while idle
# belongs to the Esc-Esc backtrack — Phase 30; Ctrl+C is the quit key —
# Phase 4.)
SESS8="${S}_interrupt"
launch "$SESS8" 80 24
submit "$SESS8" "hello there"

# Let the reply become visibly in-flight before hitting Esc.
wait_for 4 "$SESS8" -F "Happy"

keys "$SESS8" Escape
stopped="$(wait_settled 5 "$SESS8" -- -F "Conversation interrupted")"
dump "the prompt was interrupted with Esc" "$stopped"

# The first turn already left a summary behind, so the follow-up's settled
# summary is the second one on the pane.
submit "$SESS8" "again please"
followed="$(wait_summaries 20.1 "$SESS8" 2 -S -200)"
dump "a follow-up turn completed after the interrupt" "$followed"
tmux kill-session -t "$SESS8" 2>/dev/null

# Returns the 1-based row of the first line matching the given grep mode and
# pattern; 0 when nothing matched.
row_of() {
	local raw="$1" mode="$2" what="$3"
	printf '%s\n' "$raw" | grep -n "$mode" "$what" | head -1 | cut -d: -f1
}

expect_has "$stopped" -F "Conversation interrupted" \
	"Esc mid-stream did not commit the 'Conversation interrupted' notice (did the app quit instead?)"
expect_has "$stopped" -F "Happy" \
	"the partial reply was not kept on screen after the interrupt"
expect_lacks "$stopped" -F "esc to interrupt" \
	"the live status line is still showing after the interrupt"
expect_has "$stopped" -E "^${SUMMARY_RE}[0-9]*s · ≈[0-9][0-9.]*k? tokens$" \
	"the interrupted turn did not commit its receipt ('Worked for Ns · ≈N tokens', estimated with no usage reported)"
expect_eq "$(count_summaries "$stopped")" 1 \
	"the interrupted turn commits exactly one receipt"

notice_at="$(row_of "$stopped" -F "Conversation interrupted")"
receipt_at="$(row_of "$stopped" -E "^$SUMMARY_RE")"
if [ "${notice_at:-0}" -le 0 ] || [ "${receipt_at:-0}" -le "${notice_at:-0}" ]; then
	fail "the receipt does not sit under the notice (notice row=$notice_at receipt row=$receipt_at)"
fi

if [ "$(count_summaries "$followed")" -lt 2 ]; then
	fail "the app did not complete a follow-up turn after the interrupt — the loop or backend channel is wedged"
fi
