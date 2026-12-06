#!/usr/bin/env bash
# Phase 34 — the hardware cursor is HIDDEN for the whole of a redraw so a terminal cursor-t

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# A redraw must keep the hardware cursor hidden from start to finish, otherwise
# a terminal that animates the cursor (kitty) streaks from wherever the last
# seat was when a reflow drags it to the top. term.rs hides the cursor just
# after opening the frame's synchronized update and shows it again only at the
# prompt seat. To see that, record the raw output stream across a resize (the
# same pipe-pane trick as phase 15): the purge reflow homes to the top (ESC[H)
# and clears (ESC[2J/ESC[3J), so the frame has to emit Hide (ESC[?25l) before
# that home/clear and Show (ESC[?25h) after it.
S34="${S}_curhide"
stream_file="$(mktemp)"
launch "$S34" 80 24
submit "$S34" "hello there"

turn_settled=0
if wait_summaries 20 "$S34" 1 >/dev/null; then
	turn_settled=1
fi

# Capture output, then resize in both dimensions so the purge reflow rebuilds
# from history and re-homes the cursor.
tmux pipe-pane -t "$S34" -o "cat > $stream_file"
sleep 0.2
tmux resize-window -t "$S34" -x 100 -y 30
sleep 0.6
tmux resize-window -t "$S34" -x 72 -y 20
sleep 0.6
tmux pipe-pane -t "$S34"

# Give every marker its own line so NR is the stream order, then measure:
# HIDE/CLR/HOME positions decide whether the hide landed before the reflow.
cursor_report="$(sed \
	-e $'s/\x1b\[?25l/\\\n<<HIDDEN>>\\\n/g' \
	-e $'s/\x1b\[?25h/\\\n<<SHOWN>>\\\n/g' \
	-e $'s/\x1b\[2J/\\\n<<WIPE>>\\\n/g' \
	-e $'s/\x1b\[3J/\\\n<<WIPE>>\\\n/g' \
	-e $'s/\x1b\[H/\\\n<<TOP>>\\\n/g' \
	"$stream_file" | awk '
	/<<HIDDEN>>/ { hide_total++; if (!hide_first) hide_first = NR; next }
	/<<SHOWN>>/  { show_total++; last_show = NR; next }
	/<<WIPE>>/   { wipe_total++; if (!wipe_first) wipe_first = NR; next }
	/<<TOP>>/    { wipe_total++; if (!wipe_first) wipe_first = NR; next }
	END {
		hidden_early = (hide_total > 0 && wipe_first > 0 && hide_first < wipe_first)
		shown_late   = (show_total > 0 && hide_first > 0 && hide_first < last_show)
		printf "hide_count=%d show_count=%d wipe_count=%d hide_before_wipe=%d show_after_hide=%d\n",
			hide_total + 0, show_total + 0, wipe_total + 0, hidden_early ? 1 : 0, shown_late ? 1 : 0
	}')"
rm -f "$stream_file"
tmux kill-session -t "$S34" 2>/dev/null

note "resize reflow raw-stream cursor tokens — $cursor_report"
eval "$cursor_report"

if [ "${turn_settled:-0}" -ne 1 ]; then
	fail "precondition — the turn never finished, the resize reflow was never probed"
fi
if [ "${wipe_count:-0}" -eq 0 ]; then
	fail "precondition — the resize produced no screen home/clear in the raw stream (did the reflow run?)"
fi
if [ "${hide_count:-0}" -eq 0 ]; then
	fail "the resize reflow never HID the cursor (no ESC[?25l) — kitty's cursor-trail streaks from the top"
fi
if [ "${hide_before_wipe:-0}" -ne 1 ]; then
	fail "the cursor was hidden only AFTER the screen was homed/cleared — the cursor-trail already fired"
fi
if [ "${show_after_hide:-0}" -ne 1 ]; then
	fail "the cursor was not reshown (ESC[?25h) at its prompt seat after the reflow — it would stay hidden"
fi
