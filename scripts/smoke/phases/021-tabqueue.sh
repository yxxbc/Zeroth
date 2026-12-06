#!/usr/bin/env bash
# Phase 21 — TAB queues a message as a SEPARATE follow-up turn

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Enter and Tab steer a streaming turn differently (docs/input/queue.md): Enter
# feeds the message to the turn already running, Tab opens a fresh follow-up
# turn instead. Send "hello there", then queue "world" with Enter and "later"
# with Tab while turn 1 streams. Both should appear inset above the composer
# ("  ❯ world", "  ❯ later") with a blank separator; turn 1 consumes "world",
# and "later" produces a second, separate turn — an extra turn summary that
# phase 12's all-Enter drive never sees.
queued_sess="${S}_tabqueue"
launch "$queued_sess" 80 24
submit "$queued_sess" "hello there"
wait_for 4 "$queued_sess" -F "Happy" # turn 1 is visibly streaming
submit "$queued_sess" "world"        # Enter → joins turn 1's batch

type_text "$queued_sess" "later"
sleep 0.2
keys "$queued_sess" Tab # Tab → a new batch, i.e. its own turn

steering_visible() {
	pane_has "$queued_sess" -F "  ❯ world" &&
		pane_has "$queued_sess" -F "  ❯ later" &&
		pane_has "$queued_sess" -F "tokens"
}
poll 3 steering_visible
steering="$(pane "$queued_sess")"
dump "captured pane (world via Enter + later via Tab queued above the box)" "$steering"

# Turn 1, then the separate Tab turn.
finished="$(wait_summaries 45 "$queued_sess" 2 -S -100)"
dump "captured pane (the Tab follow-up ran as a separate second turn)" "$finished"
tmux kill-session -t "$queued_sess" 2>/dev/null

note "TAB queues a SEPARATE follow-up turn (docs/input/queue.md)"
expect_has "$steering" -F "  ❯ world" \
	"the Enter-queued 'world' never showed inset above the composer while turn 1 streamed"
expect_has "$steering" -F "  ❯ later" \
	"the Tab-queued 'later' never showed inset above the composer — did Tab fail to queue?"
# A running tool replaces the static label with a waiting row (docs/ui/redesign.md
# §1.13), which names who is awaited, for how long, and the cost of interrupting —
# more informative than "Pending current turn", so accept either wording.
if ! printf '%s' "$steering" | grep -qE "^  (with |Pending current turn)"; then
	fail "the pending steering for the current turn carries no explicit label"
fi
expect_has "$steering" -F "send now" \
	"the steering key hints ('Enter inject · Tab queue · ctrl+enter send now') are missing"
expect_has "$steering" -F "Queued next turn" \
	"the separate follow-up turn is not labelled 'Queued next turn'"

for word in world later; do
	if ! printf '%s' "$finished" | grep -qF "❯ $word"; then
		fail "the queued message '$word' never reached scrollback"
	fi
done
if [ "$(count_summaries "$finished")" -lt 2 ]; then
	fail "the Tab-queued 'later' did not run as a SEPARATE turn (no second turn summary) — Tab must open a follow-up turn, not join the running one like Enter"
fi
