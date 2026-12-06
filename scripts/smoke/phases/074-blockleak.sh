#!/usr/bin/env bash
# Phase 74 — a BLOCKED prompt is erased from the ROLLOUT too

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# docs/tools/hooks.md, the rollout half of prompt blocking. The recorder used
# to decide its truncation rewrite from the history length alone, but
# block_prompt removes the submission AND writes the notice: the length does
# not move, so the file kept the censored prompt, lost the notice, and
# `--continue` handed the secret straight back to the model (a leak caught by
# an independent review). The rewrite now keys on App::history_generation.
# The round trip here is block → quit → --continue: the prompt text must be
# gone from the resumed transcript AND the rollout file, while the red notice
# must survive in both.
sid="${S}_blockleak"
rollout_root="$(mktemp -d "$SMOKE_TMP/blockleak.XXXXXX")"
blocked_text="hook demo: block my prompt"
leak_app="env $CFG_ENV_NOHIST ZEROTH_SESSIONS_DIR=$rollout_root ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN"
launch "$sid" 100 30 "$leak_app"

# A real turn has to come first: --continue resumes conversations, and a
# session where every prompt was blocked holds none of them. The leak only
# ever mattered for a session with content.
submit "$sid" "$USER_MSG"
wait_for 20.1 "$sid" -S -40 -- -E "$SUMMARY_RE"
submit "$sid" "$blocked_text"
wait_for 10 "$sid" -S -200 -- -F "Prompt blocked by"
# A blocked prompt hands its draft back to the composer: Ctrl+C empties it,
# a second Ctrl+C leaves the app.
keys "$sid" C-c
sleep 0.3
keys "$sid" C-c
wait_for 4 "$sid" -F "CLI_APP_EXITED"

# One rollout file holds the whole conversation; find the single one this
# fresh sessions dir wrote.
rollout_file="$(find "$rollout_root" -type f -name 'rollout-*.jsonl' | head -1)"
if [ -n "$rollout_file" ]; then
	dump "Phase 74: rollout file after the blocked prompt" "$(cat "$rollout_file")"
else
	dump "Phase 74: rollout file after the blocked prompt" "(no rollout file)"
fi
if [ -z "$rollout_file" ]; then
	fail "no rollout was recorded (the notice should have created one)"
else
	expect_file_lacks "$rollout_file" -F "$blocked_text" "the censored prompt is still in the rollout on disk"
	expect_file_has "$rollout_file" -F "Prompt blocked by" "the block notice never reached the rollout"
fi
tmux kill-session -t "$sid" 2>/dev/null

# Resume with --continue: the restored transcript must carry the notice and
# never the prompt.
launch -n "$sid" 100 30 "$leak_app --continue"
resumed_frame="$(wait_pane 4 "$sid" -S -120 -- -F "Prompt blocked by")"
dump "Phase 74: --continue after a blocked prompt (no leak)" "$resumed_frame"
expect_lacks "$resumed_frame" -F "$blocked_text" "the censored prompt came back in the resumed transcript"
expect_has "$resumed_frame" -F "Prompt blocked by" "the resumed transcript lost the block notice"
keys "$sid" C-c
sleep 0.3
tmux kill-session -t "$sid" 2>/dev/null
rm -rf "$rollout_root"
