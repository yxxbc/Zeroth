#!/usr/bin/env bash
# Phase 63 — STAGGERED back-to-back prompts

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Two permission prompts arrive back to back, with very different bodies: the
# first Write's body is capped, so its prompt owns the whole 44-row terminal;
# the second's is a single line. Approving the first resolves its cell and
# opens the second in the same frame gap, so the pinned modal region collapses
# abruptly. A region that shrank in place could not be refilled by its
# one-way scrolls: the tiny prompt got seated high with a band of blank rows
# beneath it, where it stayed for as long as it asked (the reported
# empty-newlines bug). The fix purge-rebuilds whenever a pinned modal frame
# would stop short of the bottom, so the open prompt always sits flush.
#
# The phase proves the precondition (the tall prompt fills the pane), the
# flush seating (the tiny prompt's rule is still the last row), and that the
# mid-prompt rebuild neither lost nor duplicated the conversation above.
staggered_sess="${S}_staggered"

# A 60-cell rule, matched as a literal: an ERE repeat would bind to the last
# byte of the multibyte glyph instead of the whole character.
frame_rule="$(printf '─%.0s' $(seq 1 60))"

# row_of CONTENT NEEDLE — last 1-based line holding NEEDLE, else 0.
row_of() {
	printf '%s\n' "$1" | awk -v needle="$2" 'index($0, needle) { row = NR } END { print row + 0 }'
}

launch "$staggered_sess" 80 44

# Three short turns first, so the conversation reaches the bottom and the
# modal region is pinned there; a brief exchange floats over blank rows and
# never exercises the shrink.
# The turn is over when the status strip's "esc to interrupt" has gone. Wait
# for it to appear first: on a loaded machine the absence poll can otherwise
# sample before the first frame and race the turn it was meant to outlast.
turn_over() { ! pane_has "$staggered_sess" -F "esc to interrupt"; }
for msg in "hello there" "tell me more about it" "and a little more"; do
	submit "$staggered_sess" "$msg"
	wait_for 20 "$staggered_sess" -F "esc to interrupt"
	poll 20 turn_over >/dev/null
	sleep 1
done

# The turn that scripts both gated writes.
submit "$staggered_sess" "staggered permission demo"

tall_prompt="$(wait_pane 15 "$staggered_sess" -F "Do you want to create big_module.py?")"
sleep 0.3
tall_prompt="$(pane "$staggered_sess")"
dump "the tall (body-capped) first prompt open" "$tall_prompt"
tall_rule_row="$(row_of "$tall_prompt" "$frame_rule")"

# Approve the tall write; the tiny prompt must land in the same frame gap.
type_text "$staggered_sess" "1"

tiny_prompt="$(wait_pane 15 "$staggered_sess" -F "Do you want to create tiny_note.py?")"
sleep 0.3
tiny_prompt="$(pane "$staggered_sess")"
dump "the tiny second prompt open (must be flush at the bottom)" "$tiny_prompt"
tiny_rule_row="$(row_of "$tiny_prompt" "$frame_rule")"

type_text "$staggered_sess" "1"
wait_pane 20 "$staggered_sess" -F "Both files are written" >/dev/null
wait_settled 15 "$staggered_sess" -F "Both files are written" >/dev/null
sleep 0.5
final_pane="$(pane "$staggered_sess")"
dump "final pane (the box must be back flush at the bottom)" "$final_pane"
footer_row="$(row_of "$final_pane" 'dummy_model_name ·')"

history="$(pane "$staggered_sess" -S -300)"
conversation_copies="$(printf '%s\n' "$history" | grep -cF '❯ staggered permission demo')"
cell_copies="$(printf '%s\n' "$history" | grep -cF 'Wrote 60 lines to big_module.py')"

tmux kill-session -t "$staggered_sess" 2>/dev/null
note "staggered prompts keep the open prompt flush at the bottom"

[ -n "$tall_prompt" ] || fail "the tall first prompt never showed"
expect_eq "$tall_rule_row" "44" \
	"the tall prompt's closing rule sits on row ${tall_rule_row:-none} of the 44-row pane (the body cap should fill the terminal), so the shrink check proves nothing"

[ -n "$tiny_prompt" ] || fail "the tiny second prompt never showed"
expect_eq "$tiny_rule_row" "44" \
	"while the tiny prompt is open its closing rule sits on row ${tiny_rule_row:-none} of the 44-row pane: the region shrank in place and stranded the prompt above a band of blank rows (the empty-newlines-under-the-prompt bug)"

# The resolved tall cell committed above the still-open tiny prompt, so it is
# visible at once (Phase 59's continuity).
expect_has "$tiny_prompt" -F "Wrote 60 lines to big_module.py" \
	"the tall write's finished cell is hidden while the tiny prompt is up"

expect_eq "$footer_row" "44" \
	"after the prompts the footer sits on row ${footer_row:-none} of 44 (the box is not back flush at the bottom)"
expect_eq "$conversation_copies" "1" \
	"'❯ staggered permission demo' appears $conversation_copies times in scrollback+screen (a rebuild lost or duplicated a row)"
expect_eq "$cell_copies" "1" \
	"the tall write's cell appears $cell_copies times in scrollback+screen (the mid-prompt rebuild lost or duplicated it)"
