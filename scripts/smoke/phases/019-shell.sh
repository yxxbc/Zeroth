#!/usr/bin/env bash
# Phase 19 — `!` shell commands

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Bang commands (docs/input/shell-command.md). A `!cmd` typed into the composer
# turns it into shell mode: the bang is absorbed by the prompt, so the line
# reads `! cmd` rather than `❯ !cmd`, and the footer hint becomes "Shell mode".
# Enter from an idle composer runs the command as a codex-style exec cell: a
# `! cmd` header on the dark user line, and flush beneath it a `⎿` output row
# (`⎿ Running…` while the command still runs). A long command yields to Esc.
SH_SESSION="${S}_shell"
launch "$SH_SESSION" 80 24

show() { # heading frame
	echo "==== $1 ===="
	printf '%s\n' "$2"
}

# Typing the bang: absorbed by the prompt, with the Shell mode hint below.
tmux send-keys -t "$SH_SESSION" -l "!echo smoke_shell_ok"
sleep 0.3
shell_mode="$(pane "$SH_SESSION")"
show "captured visible screen (typing !echo … — Shell mode hint)" "$shell_mode"

# Enter dispatches it; wait for the cell's output row.
tmux send-keys -t "$SH_SESSION" Enter
shell_ran="$(wait_pane 6 "$SH_SESSION" -S -40 -- -F "⎿  smoke_shell_ok")"
show "captured pane (after !echo ran)" "$shell_ran"

# A failing command paints the cell as an error (non-zero exit) without
# interrupting the session.
submit "$SH_SESSION" "!exit 3"
shell_fail="$(wait_pane 6 "$SH_SESSION" -S -40 -- -F "exit status: 3")"
show "captured pane (after !exit 3 — failure)" "$shell_fail"

# A long command gets the `⎿ Running… (Ns)` preview and no spinner status line
# (req 3: for shell commands the elapsed time belongs to the preview, the status
# line stays hidden).
submit "$SH_SESSION" "!sleep 9"
sleep 1.2 # long enough that the elapsed counter is past zero
shell_running="$(pane "$SH_SESSION" -S -40)"
show "captured pane (!sleep 9 running — ⎿ Running… (Ns) preview, no status)" "$shell_running"

# Esc settles the cell as `⎿ Interrupted by user`, not as the generic
# `Conversation interrupted` notice (req 2: the shell cell is its own record).
tmux send-keys -t "$SH_SESSION" Escape
shell_interrupt="$(wait_pane 4 "$SH_SESSION" -S -40 -- -F "Interrupted by user")"
show "captured pane (after Esc interrupts !sleep 9)" "$shell_interrupt"

tmux kill-session -t "$SH_SESSION" 2>/dev/null

# Each command's record in the rollout (docs/state/rollout-records.md) carries
# how it ran: exit status, duration, and the reason it stopped. The recorder
# flushes at the bottom of the loop, so give the third call's row time to land.
rollout_tools() {
	cat "$SMOKE_SESSIONS"/*/*/*/rollout-*.jsonl 2>/dev/null | grep -F '"type":"tool"'
}
shell_rollout=""
have_three() {
	shell_rollout="$(rollout_tools)"
	[ "$(printf '%s\n' "$shell_rollout" | grep -c '"shell":true')" -ge 3 ]
}
poll 3 have_three
show "the rollout's tool lines" "$shell_rollout"

field() { printf '%s\n' "$1" | grep -F "$2"; }
shell_ok_line="$(field "$shell_rollout" '"name":"echo smoke_shell_ok"')"
shell_fail_line="$(field "$shell_rollout" '"name":"exit 3"')"
shell_sleep_line="$(field "$shell_rollout" '"name":"sleep 9"')"

# Phase 19: `!` shell commands.
expect_has "$shell_mode" -F "Shell mode" "typing a !command did not show the 'Shell mode' footer hint"
expect_has "$shell_mode" -E "^! echo smoke_shell_ok" "the composer does not absorb the bang into a '! cmd' prompt"
expect_lacks "$shell_mode" -F "❯ !echo" "the composer still shows the bang as text ('❯ !echo …')"
expect_has "$shell_ran" -E "^! echo smoke_shell_ok" "the committed cell is missing its '! echo …' header line"
expect_has "$shell_ran" -F "⎿  smoke_shell_ok" "the shell command's ⎿ output line is not in view"
expect_lacks "$shell_ran" -E "● echo|^Ran for" "the old '● cmd' tool header / 'Ran for' summary resurfaced"
expect_has "$shell_fail" -F "exit status: 3" "a failing !command did not report its non-zero exit status"
# Req 3: a running !command shows the `⎿ Running…` preview with its elapsed and
# NO spinner status line (its elapsed rides the preview instead).
expect_has "$shell_running" -E "⎿  Running… \([0-9]+s\)" "a running !command did not show the '⎿ Running… (Ns)' preview"
expect_lacks "$shell_running" -F "esc to interrupt" "a running !command showed the spinner status line — req 3: shell hides it (the elapsed rides the ⎿ Running… preview)"
# Req 2: Esc resolves the shell cell `⎿ Interrupted by user` — and does NOT
# commit the redundant `Conversation interrupted` notice (the cell is the record).
expect_has "$shell_interrupt" -F "Interrupted by user" "Esc did not resolve a long-running !command as '⎿ Interrupted by user'"
expect_lacks "$shell_interrupt" -F "Conversation interrupted" "a shell interrupt committed the redundant 'Conversation interrupted' notice — req 2: the ⎿ cell is the record"
# The record itself: success keeps exit + duration and no error kind; failure
# keeps its exit and a tool_error kind; an Esc'd command keeps an interrupted
# kind and the seconds it ran, but no exit status.
expect_has "$shell_ok_line" -F '"exit_code":0' "a !command's record lacks its exit status"
expect_has "$shell_ok_line" -E '"duration_ms":[0-9]+' "a !command's record lacks its time"
expect_lacks "$shell_ok_line" -F '"error_kind"' "a successful !command's record names an error kind"
expect_has "$shell_fail_line" -F '"exit_code":3' "a failing !command's record lacks its exit status"
expect_has "$shell_fail_line" -F '"error_kind":"tool_error"' "a failing !command's record is not a tool_error"
expect_has "$shell_sleep_line" -F '"error_kind":"interrupted"' "an Esc'd !command's record is not interrupted"
expect_has "$shell_sleep_line" -E '"duration_ms":[0-9]{4,}' "an Esc'd !command's record lost the time it ran"
expect_lacks "$shell_sleep_line" -F '"exit_code"' "an Esc'd !command's record claims an exit status"
