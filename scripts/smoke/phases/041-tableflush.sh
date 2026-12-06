#!/usr/bin/env bash
# Phase 41 — a streamed TABLE keeps the box flush at the bottom

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# docs/ui/table-streaming.md, the close-flush bug. The dummy's "table" answer
# streams a ten-row GFM grid and then prose, so the whole block lands in ONE
# flush while the strip shrinks from the tall forming preview down to its
# final single row. That flush has to sync to the COLLAPSED height: before the
# fix it reserved the old, taller strip, which pushed the box up off the
# bottom and left a blank band underneath it.
sid="${S}_tableflush"
launch "$sid" 80 24
submit "$sid" "table demo"
wait_for 20 "$sid" -F "properly in Markdown."
turn_pane="$(wait_pane 20 "$sid" -E "$SUMMARY_RE")"
dump "Phase 41: pane after the streamed-table turn ended" "$turn_pane"

# capture-pane drops trailing blank rows, so the footer's row must be compared
# against the real 24-row height: flush at the bottom puts it on row 24; the
# bug parked it roughly a strip-height higher over empty rows.
footer_row="$(printf '%s\n' "$turn_pane" | awk '/dummy_model_name ·/ { r = NR } END { print r }')"

# grid_widths — the distinct display widths of the grid rows in a capture.
# The suite runs under a POSIX locale, so this works in awk's byte mode: every
# three-byte box-drawing glyph becomes one ASCII byte and each three-byte
# ✅/❌ becomes two. A byte count then equals the display width, which is what
# exposes the second half of the bug — the emoji cells. The demo grid's
# Description column starts with a two-column ✅/❌, and every row, borders
# included, must come out exactly as wide. Pre-fix the emitters also painted
# the blank filler cell ratatui keeps after a wide grapheme, so each emoji
# added a column, the right border drifted, and a full-width table wrapped.
grid_widths() {
	printf '%s\n' "$1" |
		grep -E '^[[:space:]]*(│|┌|├|└)' |
		sed 's/^[[:space:]]*//' |
		awk '{
			row = $0
			gsub(/│|┌|┐|└|┘|├|┤|┬|┴|┼|─/, "#", row)
			gsub(/✅|❌/, "##", row)
			print length(row)
		}' | sort -u | tr '\n' ' '
}

# emoji_rows — how many grid rows in a capture contain a wide ✅/❌.
emoji_rows() { printf '%s\n' "$1" | grep -cE '^[[:space:]]*│.*(✅|❌)'; }

inline_widths="$(grid_widths "$turn_pane")"
inline_emoji="$(emoji_rows "$turn_pane")"

# The Ctrl+O transcript overlay has its own full-cell emitter (`draw_overlay`)
# on the alternate screen, so the same width invariant must hold there. A fix
# limited to the inline emitters left the overlay — the view opened precisely
# to read a whole table — still drifting one column per emoji.
keys "$sid" C-o
sleep 1.2
keys "$sid" End
sleep 0.8
overlay_pane="$(pane "$sid")"
dump "Phase 41: Ctrl+O transcript overlay over the emoji table" "$overlay_pane"
overlay_widths="$(grid_widths "$overlay_pane")"
overlay_emoji="$(emoji_rows "$overlay_pane")"
tmux kill-session -t "$sid" 2>/dev/null

expect_has "$turn_pane" -F "│ 10 │ Regex" "the streamed table's grid rows never reached the screen"
if [ "${footer_row:-0}" -lt 23 ]; then
	fail "after the table turn the footer sits on row ${footer_row:-none} of the 24-row pane: the box rose off the bottom, leaving a blank band beneath it"
fi

# All grid rows must agree on width in both emitters; a lone width proves
# nothing without at least one emoji row to measure, so guard that first.
if [ "${inline_emoji:-0}" -lt 1 ]; then
	fail "no emoji grid row reached the screen, so the wide-glyph alignment check proved nothing"
elif [ "$(printf '%s' "$inline_widths" | wc -w)" -ne 1 ]; then
	fail "the streamed table's grid rows are not all the same width (${inline_widths}): a wide glyph (✅/❌) is costing an extra terminal column, so the right border steps out of line"
fi
if [ "${overlay_emoji:-0}" -lt 1 ]; then
	fail "no emoji grid row reached the Ctrl+O overlay, so its wide-glyph alignment check proved nothing"
elif [ "$(printf '%s' "$overlay_widths" | wc -w)" -ne 1 ]; then
	fail "the Ctrl+O transcript's grid rows are not all the same width (${overlay_widths}): draw_overlay is emitting the cells shadowed by a wide glyph, so the table tears in the overlay even though the inline view is fine"
fi
