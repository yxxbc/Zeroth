#!/usr/bin/env bash
# Phase 32 — an Esc interrupt stays PROMPT even when the backend is slow to observe the can

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# The interrupt-lag regression (docs/input/interrupt.md). ZEROTH_STALL_MS makes
# the test backend ignore the cancel for N ms — a stand-in for a real provider
# sitting in a blocking read during the pre-first-token pause.
#
# The old loop cancelled and then JOINED the backend thread, so the single
# event loop stayed blocked until it unwound: the whole UI froze for about N ms.
# The fix detaches the thread and swaps the reply channel, so an Esc settles
# within a frame regardless of the backend.
#
# The observable that separates the two is the status line: under the stall the
# `esc to interrupt` hint must clear in tens of milliseconds. A joining loop
# holds it for the full stall (~3s here). Because the stall backend emits
# nothing first, the interrupt UNDOES the submission — the message goes back to
# the composer and no `Conversation interrupted` notice is committed.
stallS="${S}_stall"
stall_ms=3000

launch "$stallS" 80 24 "env $CFG_ENV ZEROTH_STALL_MS=$stall_ms $BIN"
submit "$stallS" "hello there"

# The pre-first-token status window: the stall backend has sent nothing yet, so
# the strip appearing is the signal that the turn is live.
saw_strip=0
for _ in $(seq 1 40); do # up to ~2s
	tmux capture-pane -t "$stallS" -p | grep -qF "esc to interrupt" && {
		saw_strip=1
		break
	}
	sleep 0.05
done

started="$(smoke_now_ms)"
tmux send-keys -t "$stallS" Escape

# Poll to the frame where the strip is gone, and record the elapsed time.
gap=""
for _ in $(seq 1 250); do # up to ~5s, well past the 3s stall
	tmux capture-pane -t "$stallS" -p | grep -qF "esc to interrupt" && {
		sleep 0.02
		continue
	}
	gap="$(awk "BEGIN{printf \"%.3f\", ($(smoke_now_ms) - $started) / 1000}")"
	break
done

echo "==== Phase 32: interrupt latency under a ${stall_ms}ms stalled backend ===="
echo "stall_streaming=$saw_strip stall_gap=${gap:-none}"

after="$(tmux capture-pane -t "$stallS" -p -S -30)"
printf '%s\n' "$after"
tmux kill-session -t "$stallS" 2>/dev/null

if [ "$saw_strip" -ne 1 ]; then
	fail "never reached the streaming status line under the stalled backend"
fi
if [ -z "$gap" ]; then
	fail "status line never cleared after Esc under the stalled backend"
elif awk "BEGIN{exit !($gap > 1.5)}"; then
	# Half the stall is already generous: a joining loop lands near 3s, the
	# detached one in tens of ms.
	fail "Esc took ${gap}s to settle (>1.5s) — the loop is blocking on the backend (join(), not detach)"
fi
expect_has "$after" -F "hello there" "undo did not restore 'hello there' to the composer"
expect_lacks "$after" -F "Conversation interrupted" "committed a 'Conversation interrupted' notice — a no-output interrupt must undo, not notify (req 1)"
