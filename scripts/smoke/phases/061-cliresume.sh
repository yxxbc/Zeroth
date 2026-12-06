#!/usr/bin/env bash
# Phase 61 — CLI resume

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# The CLI's resume surface (docs/cli/cli.md): the hint printed on quit,
# --continue, --resume {id} and bare --resume. The first instance records one
# turn; when it quits the shell prints 'Resume this session with: {bin}
# --resume {id}' beneath the restored terminal, and that id has to match the
# rollout file on disk. Only a session with history gets a hint — quitting an
# empty one stays silent. --continue goes straight back into the conversation
# (no picker, repainted inline) and appends to the SAME rollout; --resume {id}
# does the same by name; a bare --resume boots into the picker. With an empty
# sessions dir, --continue must fail fast on stderr (exit 1, no TUI at all).
# Every launch keeps its pane alive after the app exits so the post-restore
# output can still be captured.
CR="${S}_cliresume"
store="$(mktemp -d "$SMOKE_TMP/cliresume.XXXXXX")"
runner="env $CFG_ENV_NOHIST ZEROTH_SESSIONS_DIR=$store ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN"

start_instance() { # start_instance [extra CLI args]
	tmux new-session -d -s "$CR" -x 80 -y 24 "$runner $*; echo CLI_APP_EXITED; sleep 60"
}
stop_instance() { tmux kill-session -t "$CR" 2>/dev/null; }

# --- a recorded session, then quit -----------------------------------------
start_instance
sleep 0.4
submit "$CR" "$USER_MSG"
wait_summaries 20.1 "$CR" 1 -S -40 >/dev/null
keys "$CR" C-c
wait_for 4 "$CR" -F "CLI_APP_EXITED"
hint_frame="$(pane "$CR" -S -80)"
dump "pane after quitting a recorded session (the exit hint)" "$hint_frame"

# The id printed in the hint should be the name of the recorded rollout.
hint_id="$(printf '%s\n' "$hint_frame" | sed -n 's/.*--resume \([a-f0-9-]*\).*/\1/p' | tail -1)"
rollout="$(find "$store" -type f -name 'rollout-*.jsonl' | head -1)"
stop_instance

# --- --continue ------------------------------------------------------------
start_instance --continue
continued_frame="$(wait_pane 3 "$CR" -S -80 -- -F "$EXPECT_REPLY")"
dump "--continue relaunch (old conversation repainted, no picker)" "$continued_frame"
submit "$CR" "again please"
# The loaded turn plus the follow-up make two summaries.
after_followup="$(wait_summaries 20.1 "$CR" 2 -S -60)"
sleep 0.3
file_count="$(find "$store" -type f -name 'rollout-*.jsonl' | wc -l | tr -d ' ')"
stop_instance

# --- --resume {id} ---------------------------------------------------------
start_instance --resume "$hint_id"
by_id_frame="$(wait_pane 3 "$CR" -S -100 -- -F "again please")"
dump "--resume {id} relaunch" "$by_id_frame"
stop_instance

# --- bare --resume ---------------------------------------------------------
start_instance --resume
picker_frame="$(wait_pane 3 "$CR" -F "R E S U M E")"
dump "bare --resume (the picker as the first screen)" "$picker_frame"
stop_instance

# --- quitting an empty session --------------------------------------------
start_instance
sleep 0.6
keys "$CR" C-c
wait_for 4 "$CR" -F "CLI_APP_EXITED"
empty_frame="$(pane "$CR" -S -40)"
dump "pane after quitting an EMPTY session (no hint expected)" "$empty_frame"
stop_instance

# --- --continue with nothing to continue ----------------------------------
empty_store="$(mktemp -d "$SMOKE_TMP/cliempty.XXXXXX")"
fail_msg="$(env $CFG_ENV_NOHIST ZEROTH_SESSIONS_DIR="$empty_store" "$BIN" --continue 2>&1)"
fail_status=$?
rm -rf "$empty_store" 2>/dev/null
note "--continue with no sessions → '$fail_msg' (exit $fail_status)"

# --- assertions ------------------------------------------------------------
expect_has "$hint_frame" -F "Resume this session with:" "quitting a recorded session printed no 'Resume this session with:' hint"
if [ -z "$hint_id" ]; then
	fail "no '--resume {id}' command line found under the hint"
fi
case "$(basename "${rollout:-none}")" in
*"$hint_id"*) : ;;
*)
	fail "the hinted id '$hint_id' does not name the rollout file '$(basename "${rollout:-none}")'"
	;;
esac
expect_has "$continued_frame" -F "❯ $USER_MSG" "--continue did not repaint the saved user message inline"
expect_has "$continued_frame" -F "$EXPECT_REPLY" "--continue did not repaint the saved assistant reply inline"
expect_lacks "$continued_frame" -F "R E S U M E" "--continue opened the picker instead of loading directly"
expect_has "$after_followup" -F "❯ again please" "the follow-up turn on the --continue'd session never ran"
expect_eq "$file_count" "1" "--continue should append to the SAME rollout file, found $file_count files"
expect_has "$by_id_frame" -F "❯ $USER_MSG" "--resume {id} did not reload the session the hint advertised"
expect_has "$picker_frame" -F "R E S U M E" "bare --resume did not boot into the session picker"
expect_has "$picker_frame" -F "$USER_MSG" "the startup picker does not list the saved session's preview"
expect_lacks "$empty_frame" -F "Resume this session with:" "quitting an EMPTY session must not print the resume hint"
expect_eq "$fail_status" "1" "--continue with no sessions should exit 1, got $fail_status"
expect_has "$fail_msg" -F "No conversation found to continue" "--continue with no sessions printed '$fail_msg' instead of the fail-fast message"
