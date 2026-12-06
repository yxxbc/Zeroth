#!/usr/bin/env bash
# Phase 40 — the Ctrl+O tool-output overlay shows a running bash tool's output LIVE

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# While a parallel turn is still streaming, open the Ctrl+O overlay and look
# for a state only a live view can produce: a running Bash(ping) cell with an
# `icmp_seq` line on screen while its two batch siblings are both still
# parked on `⎿ Waiting…`. With two calls queued, the first one is the only
# active call and nothing has been committed yet, so that line has to be the
# running call's stream arriving in real time. A static overlay would show a
# frozen `⎿ Running…` and nothing else (docs/ui/tool-streaming.md). The
# overlay tail-follows, so the frontier stays visible.
live_sess="${S}_overlay_live"
live_shot=""

# Capture the pane; succeed only on the frontier described above, keeping the
# frame that matched so the log shows exactly what the check saw.
overlay_frontier() {
	live_shot="$(pane "$live_sess")"
	[ "$(grep -cF 'Waiting…' <<<"$live_shot")" -ge 2 ] &&
		grep -qF 'icmp_seq' <<<"$live_shot"
}

launch "$live_sess" 100 44
submit "$live_sess" "run three pings in parallel"
sleep 0.7 # let the reply text begin, then raise the overlay before the tools stream
keys "$live_sess" C-o
poll 15 overlay_frontier

dump "captured pane (Ctrl+O overlay — a running Bash(ping) cell streaming live over ⎿ Waiting… siblings)" "$live_shot"
tmux kill-session -t "$live_sess" 2>/dev/null

# The overlay had to be live: an `icmp_seq` line while two siblings still wait,
# plus at least two `⎿ Waiting…` rows in the same frame.
waiting_rows="$(grep -cF 'Waiting…' <<<"$live_shot")"
if [ "${waiting_rows:-0}" -lt 2 ] || ! grep -qF 'icmp_seq' <<<"$live_shot"; then
	fail "the Ctrl+O overlay did not show a running bash tool's live output (no streamed 'icmp_seq' line while two siblings were still ⎿ Waiting…) — the overlay stayed static during the stream"
fi
