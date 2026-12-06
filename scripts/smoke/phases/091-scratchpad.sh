#!/usr/bin/env bash
# Phase 91 — the SESSION TEMP TREE

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# One root per user and session (docs/tools/scratchpad.md) with two named
# leaves: `tasks/`, where a background shell tees its interim output, and no
# `scratchpad/` at all any more — that directory used to be created before the
# first frame so the system prompt could name it, and it is gone.
#
# TMPDIR is pointed at a throwaway directory, so the whole tree lands where this
# phase can find it unambiguously — and a session of the developer's own,
# running concurrently, can never be mistaken for it.
S91="${S}_scratchpad"
tmp="$(mktemp -d "$SMOKE_TMP/pad.XXXXXX")"
app="env $CFG_ENV_NOHIST TMPDIR=$tmp ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN_ABS"

tmux new-session -d -s "$S91" -x 80 -y 24 "$app"
wait_for 10 "$S91" -E '^❯' || fail "the app did not start"

# A backgrounded `!` command must tee into the tasks leaf beside it.
submit "$S91" "!sleep 30"
sleep 0.6
keys "$S91" C-b # move the running command to the background

# first_task_output — the first {root}/…/tasks/*.output, printed once it exists.
first_task_output() { find "$tmp" -maxdepth 4 -path '*/tasks/*.output' 2>/dev/null | head -1; }
task_output=""
for _ in $(seq 1 60); do
	task_output="$(first_task_output)"
	[ -n "$task_output" ] && break
	sleep 0.15
done
# The file appears before the cell redraws as backgrounded, so a capture taken
# the moment it shows up can still hold the old frame: wait for the row.
pane="$(wait_pane 3 "$S91" -F "Running in the background")"
tmux kill-session -t "$S91" 2>/dev/null

leftover_pad="$(find "$tmp" -maxdepth 3 -type d -name scratchpad 2>/dev/null | head -1)"
echo "==== Phase 91: scratchpad='$leftover_pad', task output='${task_output#"$tmp"}' ===="

[ -z "$leftover_pad" ] || fail "an agent scratchpad directory was created"
if [ -z "$task_output" ]; then
	fail "a backgrounded command left no interim output file"
elif ! printf '%s' "$task_output" | grep -qE "^$tmp/zeroth-[0-9]+/[^/]+/tasks/[^/]+\.output$"; then
	fail "background output is not scoped to the session: $task_output"
fi
expect_has "$pane" -F "Running in the background" "Ctrl+B did not move the command to the background"

rm -rf "$tmp" 2>/dev/null
