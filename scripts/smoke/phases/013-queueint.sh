#!/usr/bin/env bash
# Phase 13 — Esc with a queued message interrupts the current turn AND sends the queued one

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# The shortcut under test: a single Esc while text waits in the queue must cut
# the running turn short and dispatch that queued text immediately. We type a
# first message, wait for the reply to start visibly streaming, line up a
# second message, then hit Esc. Afterwards the screen should show three things
# in this order — the red interruption notice, the first turn's receipt, and
# the queued message as a new user entry — with exactly two receipts in total.
queue_sess="${S}_queueint"
launch "$queue_sess" 80 24
submit "$queue_sess" "hello there"
wait_for 4 "$queue_sess" -F "Happy"
submit "$queue_sess" "world"
sleep 0.3
keys "$queue_sess" Escape
post_interrupt="$(wait_summaries 20.1 "$queue_sess" 2 -S -200)"
dump "pane after Esc cut turn 1 and released the queued 'world'" "$post_interrupt"
tmux kill-session -t "$queue_sess" 2>/dev/null

expect_has "$post_interrupt" -F "Conversation interrupted" "Esc did not report that the running turn was interrupted"
expect_has "$post_interrupt" -F "❯ world" "the queued 'world' was not dispatched on the interrupt"
expect_eq "$(count_summaries "$post_interrupt")" 2 \
	"expected exactly two turn receipts (turn 1, then 'world'); the dispatched turn did not finish or a receipt was duplicated"

notice_line="$(printf '%s\n' "$post_interrupt" | grep -nF "Conversation interrupted" | head -1 | cut -d: -f1)"
receipt_line="$(printf '%s\n' "$post_interrupt" | grep -nE "^$SUMMARY_RE" | head -1 | cut -d: -f1)"
world_line="$(printf '%s\n' "$post_interrupt" | grep -nF "❯ world" | head -1 | cut -d: -f1)"
if [ "${notice_line:-0}" -le 0 ] ||
	[ "${receipt_line:-0}" -le "${notice_line:-0}" ] ||
	[ "${world_line:-0}" -le "${receipt_line:-0}" ]; then
	fail "wrong vertical order: notice=${notice_line:-none}, receipt=${receipt_line:-none}, 'world'=${world_line:-none} (want notice < receipt < world)"
fi
