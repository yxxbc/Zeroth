#!/usr/bin/env bash
# Phase 82 — mid-stream overlay round-trips neither lose NOR DOUBLE rows, and a resize unde

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Three bounces through the overlay while the reply streams. Each return
# flushes exactly the rows that have not been flushed yet, so every committed
# row must end up in the terminal once — no loss, no duplicate. The last bounce
# happens after a resize lands underneath the overlay; that return still has to
# purge-rebuild (the emulator reflowed the main screen) and must not double
# anything either.
S82="${S}_holedup"
launch "$S82" 80 24
submit "$S82" "$USER_MSG"
wait_for 4 "$S82" -F "$EXPECT_REPLY" # the stream is running

for _round in 1 2 3; do
	tmux send-keys -t "$S82" C-o
	sleep 0.6
	tmux send-keys -t "$S82" C-o
	sleep 0.4
done

tmux send-keys -t "$S82" C-o # the overlay is open when the resize lands…
sleep 0.3
tmux resize-window -t "$S82" -x 70 -y 20 2>/dev/null
sleep 0.4
tmux send-keys -t "$S82" C-o # …so this return is the purge-rebuild path
sleep 0.5

wait_for 20 "$S82" -S - -- -E "$SUMMARY_RE" || fail "the turn never reported a summary after the round-trips"
sleep 0.5
screen="$(tmux capture-pane -t "$S82" -p -S -)"
dump "after three mid-stream round-trips + a resize under the overlay" "$(printf '%s\n' "$screen" | tail -40)"

# Every committed marker must be on screen exactly once.
once() {
	local marker="$1" seen
	seen="$(printf '%s\n' "$screen" | grep -cF "$marker")"
	[ "$seen" -eq 1 ] || fail "'$marker' appears $seen times after overlay round-trips (expected exactly 1)"
}
for marker in "❯ $USER_MSG" "$EXPECT_REPLY" "Read(about.py)" "Edit(about.py)" "Bash(python3 about.py)" "$SETTLED_REPLY"; do
	once "$marker"
done

summaries="$(count_summaries "$screen")"
[ "$summaries" -eq 1 ] || fail "the turn summary appears $summaries times after overlay round-trips (expected exactly 1)"

tmux kill-session -t "$S82" 2>/dev/null
