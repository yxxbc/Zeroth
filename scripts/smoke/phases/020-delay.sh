#!/usr/bin/env bash
# Phase 20 — the dummy AI PAUSES before streaming so the status indicator is visible first

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# The demo backend deliberately waits before its first token so the status
# indicator can be read while nothing has streamed yet
# (docs/ui/status-indicator.md). During that wait the strip must already show
# `esc to interrupt` and count the just-sent message as `↑ N tokens`, and no
# reply text may be on screen. The reply must then still arrive — the pause is a
# delay, not a hang — and the arrow must flip to `↓` once streaming starts.
#
# The 2s startup delay is the knob: sample at 0.9s, comfortably inside it.
S20="${S}_delay"
msg="count my input tokens" # 21 chars → responses[0]
reply="Sure thing"         # the phrase responses[0] opens with

launch "$S20" 80 24 "env $CFG_ENV ZEROTH_STARTUP_DELAY_MS=2000 $BIN"
submit "$S20" "$msg"
sleep 0.9

during="$(tmux capture-pane -t "$S20" -p)"
dump "visible screen mid pre-stream pause — status shows, no reply yet" "$during"

after="$(wait_pane 6 "$S20" -S -40 -- -F "$reply")"
dump "after the pause — reply streaming, arrow flipped down" "$after"

tmux kill-session -t "$S20" 2>/dev/null

expect_has "$during" -F "esc to interrupt" "the status indicator is not visible during the pre-stream pause"
expect_has "$during" -E "↑ [0-9]+ tokens" "the just-sent user message is not counted as '↑ N tokens' during the pause"
expect_lacks "$during" -F "$reply" "the reply streamed during the pause (the startup delay did not hold)"
expect_has "$after" -F "$reply" "the reply never streamed after the pause (a hang, not a delay)"
expect_has "$after" -E "↓ [0-9]+ tokens" "the arrow did not flip to ↓ once the reply started streaming"
