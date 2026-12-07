#!/usr/bin/env bash
# smoke: tags=serial
# Phase 62 — a permission request that arrives UNDER the Ctrl+O overlay, answered after the

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# A permission request can land while the Ctrl+O transcript overlay is up, and
# gets answered only after the user comes back (docs/state/permissions.md).
# The return has to reflow the screen with the prompt already open — a
# one-way reseat. Simply collapsing used to leave the box hovering above a
# stretch of blank rows: the "newlines at the bottom after answering, but only
# when Ctrl+O was opened first" report, the overlay twin of the resize bug
# Phase 60 covers. A rebuild under an open prompt now marks the terminal
# (modal-scrolled), so closing the prompt purges and rebuilds for real: box
# flush against the bottom and every message committed exactly once.
# The startup delay is lengthened so Ctrl+O reliably lands in the pre-stream
# pause, before the permission request fires.
PO="${S}_permoverlay"
OVERLAY_APP="env $CFG_ENV_NOHIST ZEROTH_STARTUP_DELAY_MS=1200 $BIN"
launch "$PO" 80 44 "$OVERLAY_APP"

# Where the composer/footer ended up: the last footer row in a capture.
footer_row() { printf '%s\n' "$1" | grep -nF 'dummy_model_name ·' | tail -1 | cut -d: -f1; }
# Once the turn is running the status line is up; absent again means settled.
settled() { ! pane_has "$PO" -F "esc to interrupt"; }

# Stack a few turns so the composer is pressed against the bottom — the bug
# only shows when the stranded band would be visible under a full screen.
for msg in "hello there" "tell me more about it" "and a little more"; do
	submit "$PO" "$msg"
	# Wait for the turn to start before waiting for it to finish: the settle
	# check below fires on the status line's ABSENCE, so on a busy machine it
	# can sample before the first frame and return immediately, racing the
	# turn it was supposed to outlast. That exact race bit Phase 62 in a full
	# parallel run while it passed on its own.
	wait_for 20 "$PO" -F "esc to interrupt"
	sleep 0.6
	poll 30 settled
	sleep 0.3
done

before_frame="$(pane "$PO")"
before_row="$(footer_row "$before_frame")"
submit "$PO" "permission demo please"
sleep 0.2
# Duck into the transcript overlay while the dummy is still pausing; the
# request arrives with the alternate screen already up.
keys "$PO" C-o
overlay_frame="$(wait_pane 10 "$PO" -F "Write(hello.py)")" || overlay_frame=""
sleep 0.3
note "overlay up with the request pending underneath"
printf '%s\n' "$overlay_frame" | tail -8

# Back to the inline view: the return's repaint must carry the waiting prompt.
keys "$PO" C-o
prompt_frame="$(wait_pane 5 "$PO" -F "Do you want to create hello.py?")" || prompt_frame=""
dump "the prompt after the overlay return" "$prompt_frame"

keys "$PO" -l "1"
finished_demo() {
	pane_has "$PO" -F "the file is written" && ! pane_has "$PO" -F "esc to interrupt"
}
poll 15 finished_demo
sleep 0.6

final_frame="$(pane "$PO")"
dump "final pane (the box must be back flush at the bottom)" "$final_frame"
final_row="$(footer_row "$final_frame")"
history="$(pane "$PO" -S -200)"
echoed="$(printf '%s\n' "$history" | grep -cF '❯ permission demo please')"
tmux kill-session -t "$PO" 2>/dev/null
note "a prompt raised under the overlay still closes flush"

if [ "${before_row:-0}" != "44" ]; then
	fail "the box was not flush at the bottom before the turn (footer on row ${before_row:-none} of 44), so the check proves nothing"
fi
if [ -z "$overlay_frame" ]; then
	fail "the pending Write call never showed inside the overlay (the request did not land under it)"
fi
if [ -z "$prompt_frame" ]; then
	fail "the permission prompt never showed after the overlay return"
fi
if [ "${final_row:-0}" != "44" ]; then
	fail "after answering, the footer sits on row ${final_row:-none} of the 44-row pane: the box is floating above the blank band the collapsed prompt left (the Ctrl+O-first newlines bug)"
fi
if [ "$echoed" != "1" ]; then
	fail "'❯ permission demo please' appears $echoed times in scrollback+screen (the close rebuild lost or duplicated rows)"
fi
