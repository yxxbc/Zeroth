#!/usr/bin/env bash
# Phase 92 — a VERY LONG `!` output shows WHOLE inline, and Ctrl+O agrees row for row

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# A `!` shell cell never folds (docs/input/shell-command.md). The user ran the
# command precisely to read what it prints, so output of any shape paints every
# row it needs — no `… +N lines (ctrl+o to expand)` hint. Folding belongs to
# the model's `bash` cell alone (docs/ui/long-lines.md; Phase 38 shows it on
# screen). Three shapes below, each with an inline look and a Ctrl+O look that
# must agree.

# Counts a fixed shell regex in a captured pane; the capture keeps its embedded
# newlines, exactly as grep wants them.
count_rows() { printf '%s' "$1" | grep -cE "$2"; }

# open_pager SESSION — Ctrl+O and let the alternate view paint.
open_pager() {
	keys "$1" C-o
	sleep 0.5
}
# close_pager SESSION — back to the conversation.
close_pager() {
	keys "$1" C-o
	sleep 0.3
}

# ---------------------------------------------------------------------------
# One 750-character line at an 80-column terminal: the 75-column gutter after
# `  ⎿  ` wraps it into exactly 10 rows, every one inline.
# ---------------------------------------------------------------------------
S92="${S}_longline"
launch "$S92" 80 24
submit "$S92" "!printf 'x%.0s' \$(seq 1 750)"
whole_pane="$(wait_settled 8 "$S92" -S -40 -- -F 'xxxxxxxx')"
dump "a 750-char single line, shown whole" "$whole_pane"

whole_rows="$(count_rows "$whole_pane" 'xxxxxxxx')"
if [ "$whole_rows" -ne 10 ]; then
	fail "the 750-char line painted $whole_rows rows inline, not all 10"
fi
expect_lacks "$whole_pane" -E 'x…$' "a row carries a … marker; the shell cell shows the line whole"
expect_lacks "$whole_pane" -F "ctrl+o to expand" "the shell cell folded behind a '+N lines (ctrl+o to expand)' hint; it must show its output whole"

open_pager "$S92"
whole_view="$(pane "$S92")"
dump "Ctrl+O — the line whole" "$whole_view"
whole_full="$(count_rows "$whole_view" 'xxxxxxxx')"
if [ "$whole_full" -lt 10 ]; then
	fail "the transcript shows only $whole_full of the line's 10 rows"
fi
expect_lacks "$whole_view" -E 'x…$' "the expansion clipped the line, leaving the text nowhere"
close_pager "$S92"
tmux kill-session -t "$S92" 2>/dev/null

# ---------------------------------------------------------------------------
# Four 150-character lines (`curl | grep` of a web page): 2 rows each, so 8
# rows total; a fold would have hidden the last two lines.
# ---------------------------------------------------------------------------
S92B="${S}_peekrows"
launch "$S92B" 80 24
submit "$S92B" "!for c in a b c d; do printf \"\$c%.0s\" \$(seq 1 150); echo; done"
wrap_pane="$(wait_settled 8 "$S92B" -S -40 -- -F 'dddddddd')"
dump "four wrapping lines, every row inline" "$wrap_pane"

wrap_rows="$(count_rows "$wrap_pane" 'aaaaaaaa|bbbbbbbb|cccccccc|dddddddd')"
if [ "$wrap_rows" -ne 8 ]; then
	fail "the four-line output painted $wrap_rows rows inline, not all 8"
fi
expect_has "$wrap_pane" -F "cccccccc" "the third line is missing inline: the cell is folding"
expect_lacks "$wrap_pane" -F "ctrl+o to expand" "the four-line output folded behind a hint; the shell cell must show it whole"

open_pager "$S92B"
wrap_view="$(pane "$S92B")"
dump "Ctrl+O — all four lines" "$wrap_view"
wrap_full="$(count_rows "$wrap_view" 'aaaaaaaa|bbbbbbbb|cccccccc|dddddddd')"
if [ "$wrap_full" -lt 8 ]; then
	fail "the transcript shows only $wrap_full of the output's 8 rows"
fi
close_pager "$S92B"
tmux kill-session -t "$S92B" 2>/dev/null

# ---------------------------------------------------------------------------
# Blank lines count as output too. With nothing folded, `\n\nfirst\nsecond\n\nhidden`
# prints as-is: two leading blank rows (the first on the `⎿` corner), then
# `first`, `second`, a blank, and `hidden` — the same rows Ctrl+O holds.
# ---------------------------------------------------------------------------
S92C="${S}_peekblank"
launch "$S92C" 80 24
submit "$S92C" "!printf '\n\nfirst\nsecond\n\nhidden\n'"
blank_pane="$(wait_settled 8 "$S92C" -S -40 -- -E '^ +hidden$')"
dump "blank lines kept, nothing folded" "$blank_pane"

# Row-anchored: the echoed `! printf …` header would name these words as well.
expect_has "$blank_pane" -E '^ +⎿ *$' "the leading blank line the command printed is not on the corner row"
expect_has "$blank_pane" -E '^ +first$' "the first non-blank line is missing"
expect_has "$blank_pane" -E '^ +second$' "the first block's second line is missing"
expect_has "$blank_pane" -E '^ +hidden$' "the block after the blank line is missing inline: the cell is folding at the blank"
expect_lacks "$blank_pane" -F "ctrl+o to expand" "the blank-shaped output folded behind a hint; the shell cell must show it whole"

open_pager "$S92C"
blank_view="$(pane "$S92C")"
dump "Ctrl+O — the whole output, blanks included" "$blank_view"
expect_has "$blank_view" -E '^ +hidden$' "the transcript dropped the block after the blank line"
close_pager "$S92C"
tmux kill-session -t "$S92C" 2>/dev/null
