#!/usr/bin/env bash
# Phase 94 — an alternate-screen overlay is SILENT on a page that has not changed, so its t

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Copying text out of an overlay while a turn streams is only possible if the
# overlay stops rewriting cells: a terminal discards a mouse selection the
# instant the cells beneath it change. Later `draw_overlay` diffs against the
# alternate screen's current frame and emits nothing when the page is still,
# and the draw tick no longer keeps the animation clock alive underneath an
# overlay. The probe is a 30-second local `!sleep`, so the turn is definitely
# running: count bytes with `tmux pipe-pane` for the inline view (which must
# write, or the meter proves nothing) and for Ctrl+D / Ctrl+O (which must not).
# Then prove silence is not a freeze: a live page still repaints, an
# incrementally painted overlay matches a full repaint cell for cell, and the
# animation clock resumes after an overlay round trip.
phase_sess="${S}_overlaysilence"

write_bytes() { # SESSION SECONDS → bytes the app wrote in that window
	local sess="$1" secs="$2" sink count
	sink="$(mktemp "${TMPDIR:-/tmp}/zeroth-bytes.XXXXXX")"
	tmux pipe-pane -t "$sess" -o "cat >> '$sink'"
	sleep "$secs"
	tmux pipe-pane -t "$sess"
	count="$(wc -c <"$sink" | tr -d '[:space:]')"
	rm -f "$sink"
	printf '%s' "$count"
}

overlay_writes() { # SESSION [KEYS…] → bytes over 2s with a !sleep turn active
	local sess="$1"
	shift
	tmux kill-session -t "$sess" 2>/dev/null
	launch "$sess" 100 30
	type_text "$sess" '!sleep 30'
	sleep 0.3
	keys "$sess" Enter
	if ! wait_for 8 "$sess" -F "Running…"; then
		printf '%s' "-1"
		return
	fi
	local key
	for key in "$@"; do
		keys "$sess" "$key"
		sleep 0.5
	done
	sleep 0.3
	write_bytes "$sess" 2
}

inline_writes="$(overlay_writes "${phase_sess}_plain")"
# Control: the inline status line animates, so it has to write something.
if [ "${inline_writes:-0}" -le 0 ]; then
	fail "inline control wrote $inline_writes bytes during a running turn — the meter is not measuring"
fi

for case_spec in "C-d|the Ctrl+D context view" "C-o|the Ctrl+O transcript"; do
	overlay_key="${case_spec%%|*}"
	overlay_name="${case_spec#*|}"
	wrote="$(overlay_writes "${phase_sess}_${overlay_key//-/}" "$overlay_key")"
	note "$overlay_name wrote $wrote bytes in 2s of a running turn (inline control wrote $inline_writes)"
	if [ "${wrote:-1}" -lt 0 ]; then
		fail "the shell turn never started beneath $overlay_name"
	elif [ "${wrote:-1}" -ne 0 ]; then
		fail "$overlay_name rewrote the terminal ($wrote bytes) although its page was unchanged — a selection there cannot survive mid-turn"
	fi
done

# A still page is silent; a changing one is not. Open the transcript while the
# reply streams underneath and require that the view actually moved.
tmux kill-session -t "$phase_sess" 2>/dev/null
launch "$phase_sess" 100 30
type_text "$phase_sess" "$USER_MSG"
sleep 0.3
keys "$phase_sess" Enter
sleep 0.4
keys "$phase_sess" C-o
sleep 0.5
transcript_before="$(pane "$phase_sess")"
wait_for 12 "$phase_sess" -F "$EXPECT_REPLY"
sleep 1.2
transcript_after="$(pane "$phase_sess")"
note "the transcript after the reply streamed underneath"
printf '%s\n' "$transcript_after" | sed -n '1,14p'
expect_has "$transcript_after" -F "Transcript" "the transcript overlay is not open"
if [ "$transcript_before" = "$transcript_after" ]; then
	fail "the overlay froze: the streamed reply never changed the page (stale diff baseline)"
fi
expect_has "$transcript_after" -F "$EXPECT_REPLY" "the streamed reply did not appear in the open transcript"

# The bytes don't show correctness, only activity. Let the turn settle under
# the overlay, scroll away and back, resize out and in, then close and reopen:
# reopening clears the alternate screen and repaints the same content at the
# same seat, so the two captures must be identical. Any difference is a cell
# the incremental path left stale. (The resize burst is best effort: whether
# the two resizes coalesce depends on the scheduler.)
wait_for 18 "$phase_sess" -F "$SETTLED_REPLY"
sleep 1.0
for _ in 1 2 3; do
	keys "$phase_sess" PageUp
	sleep 0.15
done
keys "$phase_sess" End
sleep 0.5
tmux resize-window -t "$phase_sess" -x 88 -y 26 2>/dev/null
tmux resize-window -t "$phase_sess" -x 100 -y 30 2>/dev/null
sleep 0.8
incremental_paint="$(pane "$phase_sess")"
keys "$phase_sess" -l "q"
sleep 0.7
keys "$phase_sess" C-o
sleep 0.9
full_repaint="$(pane "$phase_sess")"
if ! printf '%s' "$full_repaint" | grep -qF "Transcript"; then
	fail "the transcript did not reopen — the stale-cell comparison is meaningless"
elif [ "$incremental_paint" != "$full_repaint" ]; then
	fail "incremental painting diverged from a full repaint of the same page"
	echo "---- incremental ----" >&2
	printf '%s\n' "$incremental_paint" >&2
	echo "---- full repaint ----" >&2
	printf '%s\n' "$full_repaint" >&2
fi

# The clock chain the draw tick stopped re-arming must resume on the return:
# round-trip through the overlay mid-turn and verify the inline view writes
# again and its elapsed counter advances.
tmux kill-session -t "$phase_sess" 2>/dev/null
launch "$phase_sess" 100 30
type_text "$phase_sess" '!sleep 30'
sleep 0.3
keys "$phase_sess" Enter
if ! wait_for 8 "$phase_sess" -F "Running…"; then
	fail "the shell turn never started for the clock-reseed check"
fi
keys "$phase_sess" C-o
sleep 0.8
keys "$phase_sess" C-o
sleep 0.8
reseeding="$(write_bytes "$phase_sess" 2.5)"
note "inline wrote $reseeding bytes in 2.5s after an overlay round trip mid-turn"
if [ "${reseeding:-0}" -le 0 ]; then
	fail "the animation chain never resumed after returning from the overlay — the inline status line stays frozen"
fi
if ! pane "$phase_sess" | grep -qE "Running… \([0-9]+s\)"; then
	fail "the live region's elapsed counter is not advancing after the overlay return"
fi
tmux kill-session -t "$phase_sess" 2>/dev/null
echo "==== Phase 94: the overlays are silent on an unchanged page and repaint the moment one changes ===="
