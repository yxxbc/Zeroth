#!/usr/bin/env bash
# Phase 6 — typing stays responsive

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# A burst of keystrokes must cost ONE repaint, not one per key: the event loop
# drains its input buffer before it draws. That is what keeps typing snappy
# while a reply streams. This phase types 1000 characters at once — 997 fillers
# plus the distinctive tail "END" — and asks that the tail be on screen well
# before the O(n²) path could have painted it (~0.9s, a full redraw per key).
# The burst stays under tmux's 1024-byte single-send cap so it arrives whole.
burst_sess="${S}_burst"
launch "$burst_sess" 80 24

payload="$(printf 'x%.0s' $(seq 1 997))END"
burst_ok=0
started_ms="$(smoke_now_ms)"
type_text "$burst_sess" "$payload"

marker_visible() { has "$(pane "$burst_sess")" -F "END"; }
poll 0.6 marker_visible && burst_ok=1
elapsed_ms=$(( $(smoke_now_ms) - started_ms ))
note "1000-char burst fully rendered in ${elapsed_ms}ms (ok=$burst_ok)"

tmux kill-session -t "$burst_sess" 2>/dev/null

[ "$burst_ok" -eq 1 ] ||
	fail "a 1000-char input burst was not fully rendered within 600ms (took ${elapsed_ms}ms) — input is not coalesced into one repaint, typing lag regressed"
