#!/usr/bin/env bash
# Phase 68 — the AskUserQuestion modal

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# The AskUserQuestion modal (docs/tools/ask.md). Asking the dummy for
# questions raises its three-question demo and parks the tool thread on the ask
# gate, exactly as the real tool does. The phase walks the whole surface: the
# chip strip (current chip highlighted, answered ones flipped to ☒), numbered
# options with their descriptions, the multi-select checkboxes plus an
# unnumbered Submit row, the preview panel with its notes line, the review
# page, and finally the committed "User answered Zeroth's questions:" cell.
# A draft typed into the composer while the request travels must be stashed by
# the modal and handed back afterwards.
ASK_SESSION="${S}_ask"
ask_app="env $CFG_ENV_NOHIST ZEROTH_STARTUP_DELAY_MS=800 $BIN"
launch "$ASK_SESSION" 100 44 "$ask_app"

grab() { pane "$ASK_SESSION"; }

submit "$ASK_SESSION" "ask me some questions"
sleep 0.3
# This lands while the request is still travelling; the modal must not eat it.
tmux send-keys -t "$ASK_SESSION" -l "a draft typed while it asks"

# Poll the screen until every fixed marker is present, keeping the frame that
# satisfied it; on timeout hand back nothing so the "never showed" check fires.
ask_prompt=""
modal_visible() {
	ask_prompt="$(grab)"
	has "$ask_prompt" -F "What's your favorite way to drink coffee?"
}
poll 13 modal_visible || ask_prompt=""
dump "the ask modal over the stashed draft" "$ask_prompt"

# The option page is a menu, not a text box: no hardware cursor may show.
ask_cursor="$(tmux display-message -p -t "$ASK_SESSION" '#{cursor_flag}')"

# Detour to Submit with nothing answered: the page must lead with the amber
# warning and list no review rows (only answered questions get one). Then Tab
# wraps around to the first question again.
tmux send-keys -t "$ASK_SESSION" Right Right Right
sleep 0.4
warning_page="$(grab)"
dump "the empty review page warns" "$warning_page"
tmux send-keys -t "$ASK_SESSION" Tab
sleep 0.3

# 2 picks Latte and advances to the multi-select question.
tmux send-keys -t "$ASK_SESSION" -l "2"
sleep 0.4
multi_page="$(grab)"
dump "the multi-select page" "$multi_page"

# 1 checks the first box; then walk past the three options and the Other row
# to the unnumbered Submit row and confirm.
tmux send-keys -t "$ASK_SESSION" -l "1"
sleep 0.3
checked_page="$(grab)"
tmux send-keys -t "$ASK_SESSION" Down Down Down Down
sleep 0.2
tmux send-keys -t "$ASK_SESSION" Enter
sleep 0.4
preview_page="$(grab)"
dump "the preview page" "$preview_page"

# n opens the notes field; whatever is typed there must still be there after
# Esc returns to the options.
tmux send-keys -t "$ASK_SESSION" -l "n"
sleep 0.2
tmux send-keys -t "$ASK_SESSION" -l "smoke note"
sleep 0.2
tmux send-keys -t "$ASK_SESSION" Escape
sleep 0.3
notes_page="$(grab)"

# 1 picks Arrow function — that answers the last question, so the review page.
tmux send-keys -t "$ASK_SESSION" -l "1"
sleep 0.4
review_page="$(grab)"
dump "the review page" "$review_page"

# Submit, then wait for the committed cell AND the restored draft together.
tmux send-keys -t "$ASK_SESSION" Enter
ask_done=""
committed() {
	ask_done="$(grab)"
	has "$ask_done" -F "User answered Zeroth's questions:" &&
		has "$ask_done" -F "a draft typed while it asks"
}
poll 13 committed || ask_done=""
dump "submitted (the draft is back)" "$ask_done"

tmux kill-session -t "$ASK_SESSION" 2>/dev/null
note "chips, options, checkboxes, preview, notes, review, committed cell"

if [ -z "$ask_prompt" ]; then
	fail "the ask modal never appeared"
fi
expect_has "$ask_prompt" -F "☐ Coffee style" "the chip strip lacks the unanswered Coffee style chip"
expect_has "$ask_prompt" -F "✔ Submit" "the chip strip lacks the Submit tab"
expect_has "$ask_prompt" -F "❯ 1. Black" "the first option is not the highlighted one"
expect_has "$ask_prompt" -F "No milk, no sugar" "the option descriptions are gone"
expect_has "$ask_prompt" -F "Type something." "the free-text Other row is gone"
expect_has "$ask_prompt" -F "Chat about this" "the Chat about this row is gone"
expect_lacks "$ask_prompt" -F "a draft typed while it asks" "the composer draft bled into the modal"
if [ "$ask_cursor" != "0" ]; then
	fail "the option menu shows the hardware cursor (flag $ask_cursor)"
fi

expect_has "$multi_page" -F "☒ Coffee style" "answering a question did not flip its chip to ☒"
expect_has "$multi_page" -F "[ ] Preview panel" "the multi-select checkboxes are gone"
expect_has "$checked_page" -F "[✔] Preview panel" "the digit did not check the box"

if ! printf '%s' "$preview_page" | grep -qF "┌" ||
	! printf '%s' "$preview_page" | grep -qF "const greet"; then
	fail "the preview panel did not render"
fi
expect_has "$preview_page" -F "Notes: press n to add notes" "the notes placeholder is gone"
expect_has "$notes_page" -F "Notes: smoke note" "the typed note was lost on Esc"

expect_has "$review_page" -F "Review your answers" "the review page never opened"
expect_has "$review_page" -F "→ Latte" "the review page does not list the recorded answer"
expect_has "$review_page" -F "❯ 1. Submit answers" "the Submit answers row is gone"
expect_has "$warning_page" -F "⚠ You have not answered all questions" "the empty review page does not warn"
expect_lacks "$warning_page" -F "● What's your favorite way" "the empty review page lists an unanswered question"
expect_lacks "$review_page" -F "⚠" "the fully answered review page still warns"

if [ -z "$ask_done" ]; then
	fail "the answered cell never committed, or the draft never came back"
# At this width the cell wraps the answer ("→ Preview / panel"), so squash the
# pane's gutter and line breaks before matching.
elif ! printf '%s' "$ask_done" | tr '\n' ' ' | tr -s ' ' | grep -qF "→ Preview panel"; then
	fail "the committed cell does not carry the multi-select answer"
fi
