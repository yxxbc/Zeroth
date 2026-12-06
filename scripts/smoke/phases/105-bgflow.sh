#!/usr/bin/env bash
# Phase 105 — the ↓ MANAGER BAND FLOWS ITS PAGE TOP

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# A background shell's details page is taller than this 18-row terminal. The
# band is anchored at the bottom, so its top rows have nowhere to sit in the
# viewport; they must instead flow into real terminal scrollback (see
# docs/ui/view-flow.md and docs/tools/background.md). The old behaviour simply
# dropped them into no buffer, which meant scrolling the terminal up could not
# find the "Shell details" title, the status block or the command.
#
# This fixture drives a long-running shell whose output keeps ticking, then
# opens its details page, and checks four things:
#   * the visible screen holds the page's tail, with the closing rule last;
#   * the skipped top is reachable via terminal scrollback;
#   * the box keeps live-tailing while the flowed top stays put exactly once;
#   * Esc purges the flowed rows but leaves the conversation above intact.
flow_sess="${S}_bgflow"
flow_script="$SMOKE_CFG/flowjob.sh"

# A job that emits a numbered row every 50 ms for ~45 s, so the details box
# visibly advances while the phase inspects it.
cat >"$flow_script" <<'JOB'
i=0
while [ $i -lt 900 ]; do
	echo flowline$i
	i=$((i + 1))
	sleep 0.05
done
JOB

# last_flowline — newest numbered row on the live screen.
last_flowline() {
	tmux capture-pane -t "$flow_sess" -p | grep -oE 'flowline[0-9]+' | tail -1
}

# Start at 100x18: the details page needs 24 rows, so the anchor eats its top.
launch "$flow_sess" 100 18

# One committed cell above the band gives the close a witness to survive.
submit "$flow_sess" "!echo FLOWCONV_MARKER_105"
sleep 0.6
submit "$flow_sess" "!sh $flow_script"

# Let the shell run past the background hint, hand it to the registry, then
# walk the footer's shell indicator into the details page.
wait_for 8 "$flow_sess" -F "(ctrl+b to run in background)"
keys "$flow_sess" C-b
sleep 0.5
keys "$flow_sess" Down
sleep 0.3
keys "$flow_sess" Enter
sleep 0.4
keys "$flow_sess" Enter
wait_for 4 "$flow_sess" -F "flowline"

visible="$(wait_pane 4 "$flow_sess" -F "to go back")"
full="$(tmux capture-pane -t "$flow_sess" -p -S -200)"
dump "the screen-tall details page (visible pane)" "$visible"

# The bottom of the page is what the 18-row window shows.
expect_has "$visible" -F "to go back" "the details tail (← to go back …) is not on screen"
last_row="$(printf '%s\n' "$visible" | tail -1)"
case "$last_row" in
*──*) ;;
*) fail "the bottom rule is not the last screen row" ;;
esac

# The page really did overflow...
expect_lacks "$visible" -F "Shell details" \
	"the page fits the pane; the fixture must overflow for this phase to test the flow"

# ...and everything it pushed off the top is in the terminal's scrollback.
dump "the flowed page top (scrollback + screen)" "$full"
for field in "Shell details" "Status:" "Runtime:" "Command:"; do
	expect_has "$full" -F "$field" "the flowed page top is missing '$field' from scrollback+screen"
done

# The flow is frozen, the page is not: wait for the newest flowline to move.
seq_before="$(last_flowline)"
seq_now="$seq_before"
tries=0
while [ "$tries" -lt 40 ]; do
	sleep 0.2
	seq_now="$(last_flowline)"
	[ -n "$seq_now" ] && [ "$seq_now" != "$seq_before" ] && break
	tries=$((tries + 1))
done
[ "$seq_now" != "$seq_before" ] ||
	fail "the details box stopped tailing under the flow ($seq_before)"

# After the tick, the flowed title must still be committed exactly once.
after_tick="$(tmux capture-pane -t "$flow_sess" -p -S -200)"
note "the flowed top after the page has ticked on"
printf '%s\n' "$after_tick" | grep -n "Shell details" || true
title_hits="$(printf '%s\n' "$after_tick" | grep -cF "Shell details" || true)"
if [ "$title_hits" != "1" ]; then
	fail "the flowed title is in scrollback $title_hits times, expected exactly 1"
	printf '%s\n' "$after_tick" >&2
fi
expect_has "$after_tick" -F "FLOWCONV_MARKER_105" \
	"the conversation above the flowed page was lost from scrollback"

# Esc closes the band: flowed rows purge, conversation and cell remain.
keys "$flow_sess" Escape
sleep 0.8
closed="$(tmux capture-pane -t "$flow_sess" -p -S -200)"
note "closed back to the composer"
printf '%s\n' "$closed" | tail -14
expect_lacks "$closed" -F "Shell details" "stale flowed rows survived the close (the purge should have wiped them)"
expect_has "$closed" -F "FLOWCONV_MARKER_105" "the conversation did not survive the flow-exit rebuild"
expect_has "$closed" -F "Running in the background" "the backgrounded cell did not survive the flow-exit rebuild"

tmux kill-session -t "$flow_sess" 2>/dev/null
rm -f "$flow_script"
