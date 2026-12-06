#!/usr/bin/env bash
# Phase 1 — the first turn — reply + tools to scrollback, the growing box, the Ctrl+O view, the slash palette

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

turn_sid="${S}_firstturn"

# ---- turn one: streaming, cursor, status line ----
launch "$turn_sid" 80 24
submit "$turn_sid" "$USER_MSG"

# Wait for the streamed reply instead of sleeping a fixed amount.
stream_frame="$(wait_pane 5 "$turn_sid" -S -60 -- -F "$EXPECT_REPLY")" # up to ~5s

# The composer holds the hardware cursor even mid-turn (codex keeps focus in
# the box; it used to be hidden until the turn finished). Probe tmux's live
# cursor state right now, while chunks still flow. Lines commit between two
# tmux calls, so the pane can scroll underneath us: retry the (row, text)
# pair until it settles.
cursor_flag="$(tmux display-message -p -t "$turn_sid" '#{cursor_flag}')"
cursor_row=""
cursor_lands_on_prompt() {
	local cy
	cy="$(tmux display-message -p -t "$turn_sid" '#{cursor_y}')"
	cursor_row="$(pane "$turn_sid" | sed -n "$((cy + 1))p")"
	case "$cursor_row" in "❯"*) return 0 ;; esac
	return 1
}
poll 1 cursor_lands_on_prompt

dump "captured pane (with scrollback)" "$stream_frame"

expect_has "$stream_frame" -F "❯ $USER_MSG" "user message line '❯ $USER_MSG' not echoed to scrollback"
expect_has "$stream_frame" -F "$EXPECT_REPLY" "streamed reply '$EXPECT_REPLY' not found"
# Mid-stream the status line carries a running token count (text was flowing
# when the pane above was captured).
expect_has "$stream_frame" -F "tokens" "the live status line (token count) was not shown while streaming"
# The footer ("{model} · {cwd}", docs/ui/footer.md) sits under the box from
# startup, mid-stream included. The cwd half is environment-dependent, so
# check the model name and separator plus the mode flush at the right edge.
expect_has "$stream_frame" -E "dummy_model_name · .*manual$" "the session footer ('dummy_model_name · … manual' — the mode flush at the right edge) is not shown under the input box"
# Cursor stays visible on the prompt row while the reply streams (probed live
# above), so typing/queueing has a blinking cursor. Before the fix the cursor
# was hidden (cursor_flag=0) for the whole turn.
if [ "$cursor_flag" != "1" ]; then
	fail "the hardware cursor is hidden while the reply streams (cursor_flag=$cursor_flag)"
fi
case "$cursor_row" in
"❯"*) ;;
*)
	fail "mid-stream the cursor is not on the input's prompt row: '$cursor_row'"
	;;
esac
# A blank gap row separates the status line from the box's top rule. "… ("
# belongs to the status line alone (verb + ellipsis + opening metrics paren),
# so it locates the pair to inspect.
status_gap="$(printf '%s\n' "$stream_frame" | awk '
	{ row[NR] = $0 }
	/… \(/ { at = NR }
	END {
		if (!at) { print "missing"; exit }
		gap = row[at + 1]
		gsub(/[ \t]/, "", gap)
		if (gap == "" && row[at + 2] ~ /─/) print "ok"
		else print "bad"
	}')"
if [ "$status_gap" != "ok" ]; then
	fail "no blank gap row between the live status line and the input box ($status_gap)"
fi
# Esc mid-stream interrupts the turn, codex-style (docs/input/interrupt.md);
# its hint rides the live status line, which Phase 1 captured mid-stream.
expect_has "$stream_frame" -F "esc to interrupt" "the live status line does not show the 'esc to interrupt' hint while streaming"

# ---- a multi-line draft grows the box ----
# Two lines joined by Alt+Enter: the box must grow to show both, prompt on the
# first line and an indented continuation on the second.
type_text "$turn_sid" "AAA"
keys "$turn_sid" M-Enter
type_text "$turn_sid" "BBB"
sleep 0.3
grown_frame="$(pane "$turn_sid")"
dump "captured pane (grown input box)" "$grown_frame"

expect_has "$grown_frame" -F "❯ AAA" "first draft line '❯ AAA' not shown in the input box"
expect_has "$grown_frame" -F "  BBB" "input box did not grow — indented continuation '  BBB' missing"

# ---- Ctrl+O: the full-screen tool-output view ----
# The dummy interleaves tool calls (a parallel Bash batch, then a lone Read);
# wait until the Read has FINISHED — the committed inline peek shows `fn
# main(`, and only then is its full output in history. Opening the view after
# that must show each tool's FULL output (the Read's later lines stay hidden
# in the collapsed inline cell). See docs/tools/parallel-tools.md.
full_frame="$(wait_pane 12 "$turn_sid" -S -80 -- -F "fn main(")"
keys "$turn_sid" C-o
sleep 0.4
# The pager opens tail-following the live stream, so the user turn near the
# top has scrolled off; jump Home (as Phase 29 does) to find it. Poll instead
# of sleeping: this redraw races the still-streaming reply.
keys "$turn_sid" Home
overlay_frame="$(wait_pane 3 "$turn_sid" -F "$USER_MSG")" # up to ~3s
dump "captured pane (Ctrl+O tool-output view)" "$overlay_frame"
# The Read's deeper output sits below the first window (banner + conversation
# push it down). Page towards it until the expanded marker scrolls into view.
# TOOL_VIEW_PAGE < body height, so consecutive windows overlap and the walk
# cannot skip rows. The marker is the demo script's `__main__` guard — line
# 14 of 15, past the inline cell's ten-row peek — so seeing it proves the
# transcript expands what the cell collapsed.
overlay_deep="$overlay_frame"
deep_output_in_view() {
	overlay_deep="$(pane "$turn_sid")"
	printf '%s\n' "$overlay_deep" | grep -qF 'if __name__ == "__main__":'
}
for _ in $(seq 1 20); do
	deep_output_in_view && break
	keys "$turn_sid" NPage
	sleep 0.2
done
dump "captured pane (Ctrl+O tool-output view, paged to the Read output)" "$overlay_deep"
keys "$turn_sid" C-o # back to the conversation
sleep 0.4
returned_frame="$(pane "$turn_sid")"
dump "captured pane (returned to conversation)" "$returned_frame"
# The return must NOT duplicate the header banner: screen + scrollback keep
# the one committed at launch (the return flushes overlay-queued commits
# beneath it and never rebuilds — docs/ui/header.md; Phase 81 pins the
# stronger property that no overlay-covered turn loses output).
returned_full="$(pane "$turn_sid" -S -80)"
banner_count="$(printf '%s\n' "$returned_full" | grep -cF "$HEADER_TITLE_MARK")"

# "Transcript" is unique to the overlay's pager title row, so it doubles as an
# open/closed marker.
expect_has "$overlay_frame" -F "Transcript" "Ctrl+O did not open the tool-output view"
# Idle with a previous user message, Esc starts the backtrack preview, so the
# closing hint must say as much rather than promising a quit
# (docs/input/backtrack.md).
expect_has "$overlay_frame" -F "esc to edit prev" "the overlay's closing hint does not tell the truth about Esc (expected 'esc to edit prev' while idle with a previous user message)"
expect_has "$overlay_frame" -F "$USER_MSG" "tool-output view did not include the user/AI conversation"
expect_has "$overlay_deep" -F 'if __name__ == "__main__":' "tool-output view did not show the full (expanded) Read output"
if [ "$banner_count" -gt 1 ]; then
	fail "the Ctrl+O return duplicated the header banner over a long conversation — expected at most 1 banner title in screen+scrollback, got $banner_count"
fi
# Stamps in the tool view: the USER message alone carries one, on its own
# right-aligned line — 12-hour hh:mm AM/PM, no seconds, no date.
expect_has "$overlay_frame" -E '^ +(0[1-9]|1[0-2]):[0-5][0-9] (AM|PM)$' "the user message's right-aligned hh:mm AM/PM stamp line is missing from the tool view"
expect_lacks "$overlay_frame" -E '[0-9]{4}-[0-9]{2}-[0-9]{2}|[0-9]{2}:[0-9]{2}:[0-9]{2}' "a dated/seconds timestamp is still shown in the tool view (stamps are hh:mm AM/PM, user messages only)"
expect_lacks "$returned_frame" -F "Transcript" "Ctrl+O did not return to the conversation"

# ---- the slash-command palette ----
# "/" opens the command list below the box: five commands above an `(n/total)`
# counter, with /quit (the registry's last) starting off-window. ↑ wraps the
# selection to the last row and scrolls /quit in; three more ↑ walk the
# highlight back up to the band's middle row, where it stays while the list
# scrolls beneath it (centered_window_rows, the /model list's rule), so /quit
# scrolls back out below. Enter on the first row then runs /clear.
# First clear the "AAA\nBBB" draft from above — the palette only opens when
# the input STARTS with "/".
for _ in $(seq 1 12); do
	keys "$turn_sid" BSpace
done
sleep 0.2
type_text "$turn_sid" "/"
sleep 0.3
palette_open="$(pane "$turn_sid")"
dump "captured pane (slash palette open)" "$palette_open"

# One ↑ reaches the last command: selection WRAPS at the ends (↑ from the
# first row lands on the last, ↓ from the last on the first — the grammar of
# every menu now). So a single ↑ is the count-independent way "to /quit, the
# registry's last", with no pinned command count for a future command to
# break (docs/state/settings.md's /settings, docs/tools/hooks-menu.md's
# /hooks and docs/tools/skills.md's /skills each broke the old counted walk;
# the over-press-↓-and-clamp idiom that replaced it died with the clamp — 40
# ↓ now land at 40 % n). The five-command window follows the selection, so the
# top rows leave, /quit scrolls in on the bottom row, and the list has run out
# below it.
keys "$turn_sid" Up
sleep 0.3
palette_scrolled="$(pane "$turn_sid")"
dump "captured pane (slash palette scrolled to /quit)" "$palette_scrolled"

# Three more ↑ lift the highlight to the middle row (two to get there, one to
# scroll), and from then on the window scrolls with it, keeping the commands
# below in view — so the tail (/quit) leaves at the bottom. The old
# edge-pinned window pinned the highlight to the bottom row the whole way,
# scrolling the list up and showing nothing under it; /quit leaves under that
# window too, so only the highlight's row distinguishes the two. The
# highlighted row is the one the `→ ` marker opens (selection also goes cyan
# and bold; other rows open with the marker's two-space inset), so a plain
# capture reveals it.
for _ in 1 2 3; do
	keys "$turn_sid" Up
done
sleep 0.3
palette_recentered="$(pane "$turn_sid")"
dump "captured pane (slash palette recentered, three up from /quit)" "$palette_recentered"

# Back down the same way: three ↓ return to /quit, one more wraps to row 0
# (the window follows the selection up again), so Enter below runs /clear and
# not /quit.
for _ in 1 2 3 4; do
	keys "$turn_sid" Down
done
sleep 0.3
palette_top="$(pane "$turn_sid")"
dump "captured pane (slash palette wrapped back to the top)" "$palette_top"

# The first message is now more than twenty rows into the scrollback, beyond
# what `-S -20` reaches (a check reading that little would pass whether or not
# the wipe happened). So read the FULL history and first prove the message is
# in it before /clear runs.
clear_before="$(pane "$turn_sid" -S -)"

# Run /clear (the highlighted first row) — wipes conversation and scrollback.
keys "$turn_sid" Enter
sleep 0.3
clear_ran="$(pane "$turn_sid" -S -)"
dump "captured pane (after running /clear, the whole history)" "$clear_ran"

# Quit with Ctrl+C on the empty composer: the way out whatever history holds —
# with user messages present, idle Esc arms the Esc-Esc backtrack rather than
# quitting (docs/input/backtrack.md).
keys "$turn_sid" C-c
sleep 0.2

# "/" lists the commands above the box (descriptions are unique to the open
# palette), first five only — MENU_MAX_COMMANDS is the cap; anything past it
# starts off-window and ↓ scrolls it in. The assertions name commands by
# position-independent facts (the registry's first two entries, /quit last),
# and the CAP itself is checked by COUNTING rows rather than naming whichever
# command sits last: an earlier version pinned "/login, the 8th command", and
# `/fast` (docs/providers/fast-mode.md) landing before it broke a check about
# the cap for unrelated reasons. A palette row opens with the `→ ` marker or
# its two-space inset, then a slash, a name and two or more spaces before the
# description ($PALETTE_ENTRY) — a shape nothing else on screen has, while the
# bare opening also matches the reply's wrapped prose.
expect_has "$palette_open" -F "Clear the conversation" "typing '/' did not open the command palette (/clear missing)"
expect_has "$palette_open" -E '^→ /clear +Clear the conversation' "the highlighted /clear row does not open on the → marker"
expect_has "$palette_open" -F "Copy the last response to the clipboard" "the command palette did not list /copy"
palette_rows="$(printf '%s\n' "$palette_open" | grep -cE "$PALETTE_ENTRY")"
if [ "$palette_rows" -ne 5 ]; then
	fail "the command palette shows $palette_rows commands, not the 5 MENU_MAX_COMMANDS caps it at"
fi
expect_lacks "$palette_open" -F "Exit the app" "the palette shows /quit (the registry's last command) in its first window — the five-command cap is gone"

# Under the commands: a dim `(n/total)` counter in the names' column — which
# match holds the highlight, of how many. Read back as "n total" so each
# capture can be checked against where its highlight is regardless of the
# registry's length: 1 on opening, the last after the wrap, three short of the
# last after walking back up.
palette_counter() { printf '%s\n' "$1" | sed -nE 's/^  \(([0-9]+)\/([0-9]+)\)$/\1 \2/p' | tail -1; }
read -r open_n open_total <<<"$(palette_counter "$palette_open")"
read -r scrolled_n scrolled_total <<<"$(palette_counter "$palette_scrolled")"
read -r recentered_n recentered_total <<<"$(palette_counter "$palette_recentered")"
if [ "${open_n:-}" != 1 ] || [ "${open_total:-0}" -le 5 ]; then
	fail "the open palette's counter reads (${open_n:-?}/${open_total:-?}), not (1/total) for a registry longer than its window"
fi
if [ "${scrolled_n:-}" != "${open_total:-}" ] || [ "${scrolled_total:-}" != "${open_total:-}" ]; then
	fail "the palette wrapped to /quit reads (${scrolled_n:-?}/${scrolled_total:-?}), not (${open_total:-?}/${open_total:-?})"
fi
if [ -z "${open_total:-}" ] || [ "${recentered_n:-}" != $((open_total - 3)) ]; then
	fail "three ↑ from /quit left the counter at (${recentered_n:-?}/${recentered_total:-?}), not ($((${open_total:-3} - 3))/${open_total:-?})"
fi
expect_has "$palette_scrolled" -F "Exit the app" "↓ to the last command did not scroll /quit into the palette window"
expect_lacks "$palette_scrolled" -F "Clear the conversation" "the scrolled palette still shows /clear — the window did not move"

# Walking back up recenters: five commands still, the highlight on the middle
# (3rd) row with commands below it, and /quit — three rows down — scrolled out.
recentered_rows="$(printf '%s\n' "$palette_recentered" | grep -cE "$PALETTE_ENTRY")"
if [ "$recentered_rows" -ne 5 ]; then
	fail "the recentered command palette shows $recentered_rows commands, not 5"
fi
highlight_row="$(printf '%s\n' "$palette_recentered" | awk -v entry="$PALETTE_ENTRY" '$0 ~ entry { n++; if ($0 ~ /^→ /) { print n; exit } }')"
if [ "$highlight_row" != 3 ]; then
	fail "three ↑ from /quit left the palette highlight on row ${highlight_row:-none} of 5, not the middle (3rd) row with commands below it"
fi
expect_lacks "$palette_recentered" -F "Exit the app" "three ↑ from /quit left it in view — the window did not scroll with the highlight once it reached the middle row"
# The open palette keeps the session footer: the band floats above the box.
expect_has "$palette_open" -F "dummy_model_name" "the session footer vanished while the palette is open (the band must not displace it)"
# ↓ past /quit wrapped the highlight back to /clear, counter and all — so the
# Enter above ran /clear and nothing else.
expect_has "$palette_top" -E '^→ /clear +Clear the conversation' "↓ past /quit did not wrap the palette highlight back to /clear"
read -r top_n top_total <<<"$(palette_counter "$palette_top")"
if [ "${top_n:-}" != 1 ] || [ "${top_total:-}" != "${open_total:-}" ]; then
	fail "the palette wrapped back to /clear reads (${top_n:-?}/${top_total:-?}), not (1/${open_total:-?})"
fi
expect_has "$clear_before" -F "❯ $USER_MSG" "the first message is not in the pane's history before /clear runs, so the wipe check below would prove nothing"
expect_lacks "$clear_ran" -F "❯ $USER_MSG" "Enter on the highlighted /clear did not wipe the conversation"
expect_has "$clear_ran" -F "dummy_model_name ·" "running /clear did not close the palette (the footer it displaces is not back)"
