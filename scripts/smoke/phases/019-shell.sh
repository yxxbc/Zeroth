#!/usr/bin/env bash
# Phase 19 — `!` shell commands

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Bang commands (docs/input/shell-command.md). In the composer a leading `!`
# puts the app in shell mode: the bang is absorbed into the prompt, so the line
# shows as `! cmd` (never `❯ !cmd`), and the footer hint switches to "Shell
# mode". Enter on an idle composer runs it as a codex-style exec cell: a
# `! cmd` header on the dark user row, with the output on a `⎿` row beneath
# (`⎿ Running…` while it is still going). Esc abandons a long command.
shell_sess="${S}_shell"
launch "$shell_sess" 80 24

# Typing the bang: prompt absorbs it, footer shows the mode.
type_text "$shell_sess" "!echo smoke_shell_ok"
wait_for 3 "$shell_sess" -F "Shell mode"
composer="$(pane "$shell_sess")"
dump "typing !echo … — Shell mode hint" "$composer"

# Enter runs it; wait for the output row.
keys "$shell_sess" Enter
ran="$(wait_pane 6 "$shell_sess" -S -40 -- -F "⎿  smoke_shell_ok")"
dump "after !echo ran" "$ran"

# A non-zero exit paints the cell as an error but leaves the session running.
submit "$shell_sess" "!exit 3"
failed="$(wait_pane 6 "$shell_sess" -S -40 -- -F "exit status: 3")"
dump "after !exit 3 — failure" "$failed"

# A long command shows the elapsed time on the `⎿ Running… (Ns)` preview and
# NOT on a spinner status row (req 3). Wait until the counter has passed zero.
submit "$shell_sess" "!sleep 9"
wait_for 6 "$shell_sess" -S -40 -- -E '⎿  Running… \([1-9][0-9]*s\)'
running="$(pane "$shell_sess" -S -40)"
dump "!sleep 9 running — ⎿ Running… (Ns) preview, no status" "$running"

# Esc ends the cell as `⎿ Interrupted by user` — the cell itself is the record,
# so the generic `Conversation interrupted` notice must not also appear (req 2).
keys "$shell_sess" Escape
interrupted="$(wait_pane 4 "$shell_sess" -S -40 -- -F "Interrupted by user")"
dump "after Esc interrupts !sleep 9" "$interrupted"

tmux kill-session -t "$shell_sess" 2>/dev/null

# Every command leaves a record in the rollout (docs/state/rollout-records.md)
# with its exit status, duration, and why it stopped. The recorder flushes at
# the bottom of the loop, so allow the third row to land.
tool_rows() { grep -hF '"type":"tool"' "$SMOKE_SESSIONS"/*/*/*/rollout-*.jsonl 2>/dev/null; }
record_for() { grep -F "$2" <<<"$1"; }
three_shells() {
	[ "$(tool_rows | grep -c '"shell":true')" -ge 3 ]
}
poll 3 three_shells
rollout="$(tool_rows)"
dump "the rollout's tool lines" "$rollout"

ok_row="$(record_for "$rollout" '"name":"echo smoke_shell_ok"')"
fail_row="$(record_for "$rollout" '"name":"exit 3"')"
sleep_row="$(record_for "$rollout" '"name":"sleep 9"')"

expect_has "$composer" -F "Shell mode" "typing a !command did not show the 'Shell mode' footer hint"
expect_has "$composer" -E "^! echo smoke_shell_ok" "the composer does not absorb the bang into a '! cmd' prompt"
expect_lacks "$composer" -F "❯ !echo" "the composer still shows the bang as text ('❯ !echo …')"
expect_has "$ran" -E "^! echo smoke_shell_ok" "the committed cell is missing its '! echo …' header line"
expect_has "$ran" -F "⎿  smoke_shell_ok" "the shell command's ⎿ output line is not in view"
expect_lacks "$ran" -E "● echo|^Ran for" "the old '● cmd' tool header / 'Ran for' summary resurfaced"
expect_has "$failed" -F "exit status: 3" "a failing !command did not report its non-zero exit status"
# Req 3: elapsed time belongs to the preview, so no spinner status row.
expect_has "$running" -E "⎿  Running… \([0-9]+s\)" "a running !command did not show the '⎿ Running… (Ns)' preview"
expect_lacks "$running" -F "esc to interrupt" "a running !command showed the spinner status line — req 3: shell hides it (the elapsed rides the ⎿ Running… preview)"
expect_has "$interrupted" -F "Interrupted by user" "Esc did not resolve a long-running !command as '⎿ Interrupted by user'"
expect_lacks "$interrupted" -F "Conversation interrupted" "a shell interrupt committed the redundant 'Conversation interrupted' notice — req 2: the ⎿ cell is the record"
# The records: success keeps exit + duration and no error kind; failure keeps
# its exit and a tool_error kind; an interrupted command keeps its duration and
# an interrupted kind, but no exit status.
expect_has "$ok_row" -F '"exit_code":0' "a !command's record lacks its exit status"
expect_has "$ok_row" -E '"duration_ms":[0-9]+' "a !command's record lacks its time"
expect_lacks "$ok_row" -F '"error_kind"' "a successful !command's record names an error kind"
expect_has "$fail_row" -F '"exit_code":3' "a failing !command's record lacks its exit status"
expect_has "$fail_row" -F '"error_kind":"tool_error"' "a failing !command's record is not a tool_error"
expect_has "$sleep_row" -F '"error_kind":"interrupted"' "an Esc'd !command's record is not interrupted"
expect_has "$sleep_row" -E '"duration_ms":[0-9]{4,}' "an Esc'd !command's record lost the time it ran"
expect_lacks "$sleep_row" -F '"exit_code"' "an Esc'd !command's record claims an exit status"
