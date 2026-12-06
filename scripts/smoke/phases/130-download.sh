#!/usr/bin/env bash
# Phase 130 — a running command's window follows the bars still moving, not the finished ones below them

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# docs/ui/tool-streaming.md, *The window follows what is still moving*. The
# dummy's `download` demo imitates pacman refreshing several databases in
# parallel: four progress bars redrawn in place, with the two short ones done
# within the first second and left sitting UNDER the two still downloading —
# and all of it close enough to the cursor that every row streams live. A
# window nailed to the tail would show precisely the finished bars while the
# movement disappears into `+N lines` (the reported "the inline cell only
# shows the finished lines"). Once the completed bars have held still for the
# active span, the cell has to lift its window onto the moving pair and count
# the rest in the footer. After settling it must still look like any `bash`
# cell: the head line peeking over the expand hint, no frame line.
DL="${S}_download"
launch "$DL" 100 40 "$APP"
submit "$DL" "refresh the package databases with pacman"

# What the report's picture looks like turned inside out: each bar takes two
# rows at this width; core and extra still show their percentage rows under
# 100%, the finished multilib bar has slipped below the window, and the
# footer accounts for the heading plus the two hidden bars — five rows in all.
saw_moving=0
moving_cap=""
began=$SECONDS
while [ $((SECONDS - began)) -lt 30 ]; do
	sample="$(pane "$DL")"
	if has "$sample" -F "$SETTLED_REPLY"; then break; fi
	on_the_move=0
	if has "$sample" -F " core " && has "$sample" -F " extra "; then
		on_the_move=1
	fi
	if [ "$on_the_move" = 1 ] &&
		[ "$(printf '%s\n' "$sample" | grep -cE '\] +[0-9]{1,2}%$')" = "2" ] &&
		lacks "$sample" -F " multilib" && lacks "$sample" -F "100%" &&
		has "$sample" -E '\+5 lines \([0-9]+s · wait 3m\)'; then
		saw_moving=1
		moving_cap="$sample"
	fi
	sleep 0.05
done

if [ "$saw_moving" = 1 ]; then
	dump "the running cell, windowed on the two live bars" "$moving_cap"
fi
expect_eq "$saw_moving" "1" "the running cell never moved its window onto the bars still downloading"
expect_has "${moving_cap:-}" -F "Bash(sudo pacman -Syy)" "the followed sample lost the cell's header"

wait_settled 30 "$DL" -F "$SETTLED_REPLY" >/dev/null
settled="$(pane "$DL" -S -200)"
dump "the download demo, settled (with scrollback)" "$settled"
expect_has "$settled" -F "● Bash(sudo pacman -Syy)" "the launch cell is missing"
expect_has "$settled" -F "⎿  :: Synchronizing package databases..." "the settled cell does not open on the command's first line"
expect_has "$settled" -F "… +6 lines (ctrl+o to expand)" "the settled cell should fold the rest of the two-row bars behind the hint"
expect_lacks "$settled" -F "Exit code: 0" "the exited command's frame leaked onto the screen"
tmux kill-session -t "$DL" 2>/dev/null
note "the running cell follows the moving bars; the settled cell is an ordinary bash cell"
