#!/usr/bin/env bash
# Phase 31 — /resume SESSION RECORDING + PICKER

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# A conversation writes a rollout JSONL file under ZEROTH_SESSIONS_DIR, lazily
# on the first user message, starting with its session_meta line. The phase
# then starts a second process: `/resume` opens the full-screen picker (RS
# slash-tiled title, search placeholder, saved preview row), Enter repaints
# the conversation inline, and the next turn appends to the very same file.
# `/clear` must instead begin a second rollout, leaving the resumed file alone.
resume_sess="${S}_resume"
sessions_dir="$(mktemp -d "$SMOKE_TMP/sessions.XXXXXX")"
resume_app="env $CFG_ENV ZEROTH_SESSIONS_DIR=$sessions_dir ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN"
rollouts() { find "$sessions_dir" -type f -name 'rollout-*.jsonl'; }
rollout_count() { rollouts | wc -l | tr -d ' '; }

launch "$resume_sess" 80 24 "$resume_app"
submit "$resume_sess" "$USER_MSG"
wait_summaries 20.1 "$resume_sess" 1 -S -40 >/dev/null
keys "$resume_sess" C-c
sleep 0.4
tmux kill-session -t "$resume_sess" 2>/dev/null

first_count="$(rollout_count)"
first_rollout="$(rollouts | head -1)"
rollout_head="$(head -c 300 "$first_rollout" 2>/dev/null)"
dump "head of the first instance's rollout" "$rollout_head"

launch "$resume_sess" 80 24 "$resume_app"
type_text "$resume_sess" "/resume"
sleep 0.3
keys "$resume_sess" Enter
picker="$(wait_pane 5 "$resume_sess" -F "R E S U M E")"
dump "the /resume picker" "$picker"
keys "$resume_sess" Enter
sleep 0.8
loaded="$(pane "$resume_sess" -S -60)"
dump "the saved conversation repainted inline" "$loaded"

submit "$resume_sess" "again please"
appended="$(wait_summaries 20.1 "$resume_sess" 2 -S -200)"
dump "follow-up turn on the resumed session" "$appended"
after_append_count="$(rollout_count)"
# 20 KB: one turn's records now include a numbered read and a diff, so the
# opening user message is no longer within a small tail.
appended_tail="$(tail -c 20000 "$first_rollout" 2>/dev/null)"

type_text "$resume_sess" "/clear"
sleep 0.3
keys "$resume_sess" Enter
sleep 0.4
submit "$resume_sess" "fresh session"
wait_for 20.1 "$resume_sess" -S -40 -- -E "^$SUMMARY_RE"
sleep 0.3
after_clear_count="$(rollout_count)"
tmux kill-session -t "$resume_sess" 2>/dev/null

expect_eq "$first_count" "1" "the first instance should have one rollout file"
expect_has "$rollout_head" -F '"type":"session_meta"' "the rollout does not begin with session_meta"
expect_has "$picker" -F "R E S U M E" "/resume did not show the picker title"
expect_has "$picker" -F "Type to search" "the picker's search placeholder is missing"
expect_has "$picker" -F "Filter: [Cwd] All" "the Filter toolbar does not default to Cwd"
expect_has "$picker" -F "Sort: [Updated] Created" "the Sort toolbar does not default to Updated"
expect_has "$picker" -E "ago|now" "the picker shows no humanized age"
if ! printf '%s' "$picker" | grep -qF "❯" || ! printf '%s' "$picker" | grep -qF "$USER_MSG"; then
	fail "the session preview row ('❯ {age} $USER_MSG') is missing"
fi
expect_has "$loaded" -F "❯ $USER_MSG" "resume did not repaint the saved user message"
expect_has "$loaded" -F "$EXPECT_REPLY" "resume did not repaint the saved assistant reply"
expect_has "$appended" -F "❯ again please" "the follow-up turn never ran on the resumed session"
expect_eq "$after_append_count" "1" "the follow-up should append to the one rollout, not create another"
expect_has "$appended_tail" -F "again please" "the rollout did not receive the follow-up message"
expect_eq "$after_clear_count" "2" "/clear should have started a second rollout file"
