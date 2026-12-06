#!/usr/bin/env bash
# Phase 55 — tool permission requests

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Permission requests (docs/state/permissions.md). The dummy answers a
# "permission" prompt by raising a scripted `write` and blocking on the gate,
# much like a real backend's tool thread. Before the prompt arrives the user
# has a composer draft; that draft must be stashed and handed back afterward.
# The prompt itself must present the framed body, numbered contents, the
# question, three options with the cyan `❯` on the first, and a hint row.
# Tab swaps the options for an amend field, `2` approves and remembers, so the
# cell commits and the draft returns.
perm_sess="${S}_permission"
# A long pre-stream pause guarantees the draft is typed before the request
# lands: once the prompt is up it owns every key (`a` would answer it).
perm_app="env $CFG_ENV_NOHIST ZEROTH_STARTUP_DELAY_MS=2500 $BIN"
launch "$perm_sess" 100 44 "$perm_app"
submit "$perm_sess" "permission demo please"
sleep 0.4
# Entered while the request is still in flight — this draft must survive it.
type_text "$perm_sess" "a draft I was typing"

prompt_frame="$(wait_pane 12.5 "$perm_sess" -F "Do you want to create hello.py?")"
dump "captured pane (the permission prompt over the stashed draft)" "$prompt_frame"

# Hardware cursor state. The option list is a menu, not a text field, so the
# frame should show no cursor: the terminal cursor is the only thing that
# moves on its own, and a kitty cursor-trail draws every jump. tmux's
# `#{cursor_flag}` reports DECTCEM (1 = shown, 0 = hidden). Where it rests
# still tracks the highlight down the options, so its return on close starts
# somewhere sensible (docs/state/permissions.md).
cursor_shown="$(tmux display-message -p -t "$perm_sess" '#{cursor_flag}')"
seat_one="$(tmux display-message -p -t "$perm_sess" '#{cursor_x} #{cursor_y}')"
row_one=$(printf '%s\n' "$prompt_frame" | grep -n '❯ 1\.' | head -1 | cut -d: -f1)

keys "$perm_sess" Down
sleep 0.4
seat_two="$(tmux display-message -p -t "$perm_sess" '#{cursor_x} #{cursor_y}')"
row_two=$(pane "$perm_sess" | grep -n '❯ 2\.' | head -1 | cut -d: -f1)

keys "$perm_sess" Up
sleep 0.4
note "cursor shown=$cursor_shown · seat on option 1 = ($seat_one) row ${row_one:-none} · on option 2 = ($seat_two) row ${row_two:-none}"

keys "$perm_sess" Tab
sleep 0.3
type_text "$perm_sess" "use pathlib"
sleep 0.3
# Tab's amend field is typed into, so the caret should reappear with it.
cursor_amend="$(tmux display-message -p -t "$perm_sess" '#{cursor_flag}')"
amend_frame="$(pane "$perm_sess")"
dump "captured pane (Tab's amend field)" "$amend_frame"

keys "$perm_sess" Escape
sleep 0.3
type_text "$perm_sess" "2"

approved() {
	pane_has "$perm_sess" -F "Wrote 8 lines to hello.py" &&
		pane_has "$perm_sess" -F "a draft I was typing"
}
poll 12.5 approved
done_frame="$(pane "$perm_sess")"
dump "captured pane (approved; the draft is back)" "$done_frame"
# The composer's caret comes back with the composer.
cursor_after="$(tmux display-message -p -t "$perm_sess" '#{cursor_flag}')"

# The remembered scope: the second request is never asked — the turn runs
# straight to its summary with no prompt.
keys "$perm_sess" C-c
sleep 0.2
submit "$perm_sess" "permission demo again"
still_gated() { pane_has "$perm_sess" -F "Do you want to create"; }
quiet() {
	pane_has "$perm_sess" -F "the file is written" && ! still_gated
}
poll 12.5 quiet
silent_frame="$(pane "$perm_sess")"
dump "captured pane (allow-listed — no second prompt)" "$silent_frame"
tmux kill-session -t "$perm_sess" 2>/dev/null

# Option 2 on a write prompt means "switch to edit mode", persisted per
# project (docs/state/permissions.md): the file must name this cwd with mode
# "edit" before the cleanup below.
if ! grep -qF '"mode": "edit"' "$SMOKE_CFG/permissions.json" 2>/dev/null; then
	fail "option 2 did not persist the edit mode to permissions.json"
fi
# `2` recorded a standing approval (mode=edit for this project) in
# $SMOKE_CFG/permissions.json — remove it so the later permission phases
# (56, 58, 60, 62, 63) still get their prompts.
rm -f "$SMOKE_CFG/permissions.json"

note "permission prompt — draft stash/restore, options, amend, remember"
if [ -z "$prompt_frame" ]; then
	fail "the permission prompt never showed"
fi
expect_has "$prompt_frame" -F "Create file" "the prompt lacks its coloured title"
# The call that raised the prompt remains visible ABOVE the modal — the
# question is about something on screen, not a box from nowhere — over the
# same dim ⎿ Waiting… a batch sibling uses (Claude Code's look; the approve
# seam runs before ToolStart, so the call really is waiting).
expect_has "$prompt_frame" -F "● Write(hello.py)" "the pending call is hidden behind the prompt"
expect_has "$prompt_frame" -F "⎿  Waiting…" "the call under the prompt lacks its ⎿ Waiting… row"
expect_has "$prompt_frame" -F "#!/usr/bin/env python3" "the prompt lacks the numbered file body"
expect_has "$prompt_frame" -F "❯ 1. Yes" "the ❯ selection is missing from the first option"
expect_has "$prompt_frame" -F "2. Yes, allow all edits during this session (shift+tab)" \
	"the remember option is missing (or still advertises the old (a) shortcut)"
expect_has "$prompt_frame" -F "Esc to cancel · Tab to amend" "the hint row is missing"
expect_lacks "$prompt_frame" -F "a draft I was typing" "the stashed draft is still on screen under the prompt"

# No cursor over the options — an options list has nothing to point at, and
# every move would be painted by a terminal cursor-trail. It returns for the
# amend field and for the composer afterward.
expect_eq "$cursor_shown" "0" "the terminal still shows a cursor over the prompt's options"
expect_eq "$cursor_amend" "1" "Tab's amend field is typed into but shows no cursor"
expect_eq "$cursor_after" "1" "the cursor never came back after the prompt closed"

# The resting seat follows the highlight: `#{cursor_y}` is 0-based while
# grep -n is 1-based, so it sits on marker row minus one, at the one-space
# inset plus the two-column `❯ `.
expect_eq "$seat_one" "3 $((${row_one:-0} - 1))" \
	"the cursor rests at ($seat_one), not on the '❯ 1. Yes' row (${row_one:-none}) at column 3"
expect_eq "$seat_two" "3 $((${row_two:-0} - 1))" \
	"↓ moved the selection to row ${row_two:-none} but left the cursor resting at ($seat_two)"
if [ -z "$amend_frame" ] || ! printf '%s' "$amend_frame" | grep -qF "❯ use pathlib"; then
	fail "Tab did not open the amend field"
fi
expect_has "$amend_frame" -F "Enter to reject with this feedback" "the amend field's hint row is missing"
if [ -z "$done_frame" ]; then
	fail "approving did not commit the cell with the draft restored"
fi
# The restored draft may land while the reply still streams; its Enter/Tab
# hint replaces the model/cwd chain, while the mode stays pinned right.
expect_has "$done_frame" -E "^  (dummy_model_name · .*|Enter steers · Tab queues +)edit$" \
	"the footer's right-edge mode did not flip to edit after option 2"
if [ -z "$silent_frame" ]; then
	fail "the allow-listed second request asked again"
fi
