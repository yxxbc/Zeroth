#!/usr/bin/env bash
# Phase 56 — Tab's amend feedback reaches the MODEL and keeps reaching it

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# When a permission request is rejected with typed instructions (Tab opens the
# amend field), two things must happen (docs/state/permissions.md): the red
# cell must record what was asked for — the only transcript trace of it — and
# the model-facing denial, instructions included, must enter the derived LLM
# context, where Ctrl+D exposes it and later turns inherit it. The regression:
# history stored just the cell's one-line text, so the instructions reached the
# model for one round and then disappeared.
amend_sess="${S}_permission_amend"
amend_app="env $CFG_ENV_NOHIST ZEROTH_STARTUP_DELAY_MS=1200 $BIN"
launch "$amend_sess" 100 44 "$amend_app"
submit "$amend_sess" "permission demo please"

prompt_frame="$(wait_pane 12.5 "$amend_sess" -F "Do you want to create hello.py?")"

# Tab, instructions, Enter: reject with feedback.
keys "$amend_sess" Tab
sleep 0.3
type_text "$amend_sess" "use pathlib instead"
sleep 0.3
keys "$amend_sess" Enter

cell_frame="$(wait_pane 12.5 "$amend_sess" -S -60 -- -F "User rejected write to hello.py")"
dump "captured pane (the rejected cell carries the instructions)" "$cell_frame"

# Let the turn finish, then inspect the derived context.
wait_pane 12.5 "$amend_sess" -S -60 -- -F "left the file alone"
keys "$amend_sess" C-d
sleep 0.6
context_frame="$(pane "$amend_sess" -S -60)"
dump "captured pane (Ctrl+D — what the model was told)" "$context_frame"
keys "$amend_sess" q
sleep 0.3
tmux kill-session -t "$amend_sess" 2>/dev/null

note "Tab amend — instructions on the cell AND in the LLM context"
if [ -z "$prompt_frame" ]; then
	fail "the permission prompt never showed"
fi
if [ -z "$cell_frame" ]; then
	fail "the amended rejection never committed its red cell"
fi
expect_has "$cell_frame" -F "Instructions: use pathlib instead" \
	"the rejected cell does not record the typed instructions"
expect_lacks "$cell_frame" -F "STOP what you are doing" \
	"the model-facing denial text leaked into the rendered cell"
expect_has "$context_frame" -F "STOP what you are doing" \
	"the derived context lacks the model-facing denial (the cell text was replayed instead)"
expect_has "$context_frame" -F "use pathlib instead" \
	"the amend feedback is absent from the LLM context (the logging bug)"
