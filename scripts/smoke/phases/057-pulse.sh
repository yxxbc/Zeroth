#!/usr/bin/env bash
# Phase 57 — the running bullet's BLINK

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# docs/ui/tool-pulse.md describes the running tool bullet: it is painted in the
# permission prompt's grey (no longer blue), and in the live region it blinks —
# visible for about half a second, then replaced by blanks of its own width
# while the header text holds its column, like Claude Code's running dot.
# Colour alone is not the point; motion is, and no unit test observes motion.
# So this phase samples the painted pane across frames while a batch runs and
# requires that:
#   * the running call's header was seen both with its bullet and without it;
#   * no frame hid more than one bullet — queued `⎿ Waiting…` siblings keep
#     their `●`, only the running call blinks;
#   * a visible bullet uses the single resting grey, never the darker shade of
#     the retired breathing animation;
#   * the cell still turns green when the call resolves.
SESS57="${S}_pulse"
launch "$SESS57" 100 34

# The dummy backend's `parallel` turn starts three long Bash(ping …) calls, so
# the pane shows a running call and waiting siblings together.
submit "$SESS57" "parallel"

batch="$(wait_pane 12.5 "$SESS57" -F "Waiting…")"
dump "a batch mid-flight" "$batch"

# For each frame, count headers that carry their `●` (`^● Bash(ping …)`) and
# headers standing on two blanks instead (`^  Bash(ping …)` — the hidden half
# of the blink, text still in place). A second capture with -e keeps the SGR
# codes, so each shown bullet's colour can be read from the
# `ESC[1m ESC[38;2;R;G;Bm ●` sequence.
samples=""
palette=""
hidden_frames=0
whole_frames=0
double_frames=0
for _ in $(seq 1 30); do
	frame="$(tmux capture-pane -t "$SESS57" -p 2>/dev/null)"
	with_bullet="$(printf '%s\n' "$frame" | grep -cE '^● Bash\(ping ')"
	without_bullet="$(printf '%s\n' "$frame" | grep -cE '^  Bash\(ping ')"
	samples+="$with_bullet,$without_bullet
"
	[ "$without_bullet" -ge 1 ] && hidden_frames=$((hidden_frames + 1))
	[ "$without_bullet" -eq 0 ] && [ "$with_bullet" -ge 1 ] && whole_frames=$((whole_frames + 1))
	[ "$without_bullet" -gt 1 ] && double_frames=$((double_frames + 1))

	frame_colours="$(tmux capture-pane -t "$SESS57" -p -e 2>/dev/null |
		grep -oE $'\x1b\\[1m\x1b\\[38;2;[0-9]+;[0-9]+;[0-9]+m●' |
		grep -oE '[0-9]+;[0-9]+;[0-9]+m' | tr -d 'm' | paste -sd, -)"
	palette+="$frame_colours
"
	sleep 0.07
done

echo "==== Phase 57: sampled Bash(ping …) headers per frame (shown,hidden) ===="
printf '%s' "$samples"
echo "==== Phase 57: sampled bullet colours (one frame per line) ===="
printf '%s' "$palette"

# The sole grey a bullet may wear is the default theme's tool_running_color()
# (== tool_waiting_color()), Catppuccin Zeroth's `dim` #7F849C = 108;112;149
# (docs/ui/theme.md; ui/palette.rs). A "second grey" is any colour that is at
# or below that value on every channel: text, green and red each exceed it on
# some channel, so a darker all-round grey can only be another bullet shade.
second_grey="$(printf '%s' "$palette" | tr ',' '\n' | awk -F';' '
	NF == 3 && $1 + 0 <= 127 && $2 + 0 <= 132 && $3 + 0 <= 156 && $0 != "108;112;149" { print; exit }')"

echo "==== Phase 57: frames with the running bullet hidden: $hidden_frames · every header shown: $whole_frames · more than one hidden: $double_frames ===="

# Now let the turn resolve so the green can be checked on the committed frame.
# The finished frame is read with -e (colours intact).
finished=""
for _ in $(seq 1 400); do
	coloured="$(tmux capture-pane -t "$SESS57" -p -e 2>/dev/null)"
	if printf '%s' "$coloured" | grep -qE "$SUMMARY_RE"; then
		finished="$coloured"
		break
	fi
	sleep 0.1
done
tmux kill-session -t "$SESS57" 2>/dev/null

echo "==== Phase 57: running bullet blinks, waiting stays put, resolved lands green ===="

if [ -z "$batch" ]; then
	fail "the parallel batch never showed a running + waiting pair"
fi
# #61AFEF (97;175;239) is the blue that must be gone for good.
expect_lacks "$palette" "97;175;239" "a bullet is still painted the old blue"
if [ "$hidden_frames" -lt 1 ]; then
	fail "the running bullet never hid (the blink is not animating)"
fi
if [ "$whole_frames" -lt 1 ]; then
	fail "no frame showed every header's bullet (the running bullet never came back)"
fi
if [ "$double_frames" -ne 0 ]; then
	fail "a frame hid more than one bullet (a ⎿ Waiting… sibling blinked; only the running call may)"
fi
# Blinking hides the bullet; it must not fade it. Any shade darker than the
# resting grey (the retired animation's dark end, pulse_dim #585B70 =
# 88;91;112, or anything like it) is the defect this phase hunts.
if [ -n "$second_grey" ]; then
	fail "a bullet wore a second grey ($second_grey): the blink must hide the bullet, never dim it"
fi
expect_has "$palette" "108;112;149" "no bullet wore the resting grey"
if [ -z "$finished" ]; then
	fail "the batch never finished"
fi
# The resolved cell must land on the default theme's tool_ok_color(), Zeroth's
# #A6E3A1 = 134;232;176.
expect_has "$finished" "134;232;176" "a resolved cell lost its green bullet"
