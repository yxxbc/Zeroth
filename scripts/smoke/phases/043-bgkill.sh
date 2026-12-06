#!/usr/bin/env bash
# Phase 43 — a background shell killed MID-TURN surfaces IMMEDIATELY

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Killing a background shell mid-turn must surface the red notice at once
# (docs/tools/background.md). With a dummy turn in flight, x-stopping the shell
# in the ↓ manager commits the notice where the turn's next round boundary
# reads it — visible as soon as the dummy's tool batch resolves, while the
# status line still spins — rather than only once the whole turn is over (in
# which case the notice lands *below* the turn's Done summary).
S43="${S}_bgkill"
live_pane=""

# The dummy's 2.5s pre-stream delay is the window the kill lands in; the turn's
# own tool batch then delivers the held note. A short `~/work` cwd leaves room
# for the footer's `· 1 shell` tail (see work_dir).
tmux new-session -d -s "$S43" -x 80 -y 24 -c "$(work_dir)" \
	"env $CFG_ENV_NOHIST ZEROTH_STARTUP_DELAY_MS=2500 $BIN_ABS"
sleep 0.4

submit "$S43" '!sleep 300'
# The Ctrl+B hint arrives a few seconds in, after the delay; its presence means
# the shell is running and may be backgrounded.
wait_for 8 "$S43" -F "(ctrl+b to run in background)" || fail "the shell never started running"
keys "$S43" C-b
wait_for 3 "$S43" -F "· 1 shell" || fail "backgrounding the shell never updated the footer"

# Begin a dummy turn, then stop the shell during its pre-stream pause. ↓ lights
# the footer indicator, Enter opens the manager over the in-flight turn, and x
# stops the shell — the last one — so the band closes by itself
# (docs/tools/background.md). There is deliberately no Esc afterwards: with the
# band already gone, Esc would reach the composer and interrupt the very turn
# being measured.
submit "$S43" 'tell me about it'
sleep 0.4
keys "$S43" Down
sleep 0.2
keys "$S43" Enter
sleep 0.2
keys "$S43" x
sleep 0.2

# Both the notice AND a live "esc to interrupt" must share one screen: that
# pins the notice to mid-turn rather than to the turn's close.
notice_while_running() {
	live_pane="$(pane "$S43")"
	has "$live_pane" -F "was stopped by the user" && has "$live_pane" -F "esc to interrupt"
}
poll 10 notice_while_running || true
dump "mid-turn stop notice while the status line still runs" "$live_pane"

# After the turn ends the notice must sit ABOVE the Done summary in
# scrollback; the old settle put it after the summary.
done_pane="$(wait_pane 30 "$S43" -S -60 -- -E "$SUMMARY_RE")"
dump "pane after the turn ended" "$done_pane"
tmux kill-session -t "$S43" 2>/dev/null

if ! has "$live_pane" -F "was stopped by the user" || ! has "$live_pane" -F "esc to interrupt"; then
	fail "the mid-turn kill's notice never showed while the turn was still streaming (turn-end-only settle?)"
fi
notice_line="$(printf '%s\n' "$done_pane" | grep -nF "was stopped by the user" | head -1 | cut -d: -f1)"
summary_line="$(printf '%s\n' "$done_pane" | grep -nE "$SUMMARY_RE" | head -1 | cut -d: -f1)"
if [ -z "$notice_line" ] || [ -z "$summary_line" ] || [ "$notice_line" -ge "$summary_line" ]; then
	fail "the kill notice (row ${notice_line:-none}) does not precede the Done summary (row ${summary_line:-none})"
fi
