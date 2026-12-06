#!/usr/bin/env bash
# Phase 118 — PER-SESSION model: a conversation resumes on the model it ran on

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# docs/state/session-model.md: the directory entry in config.json is only the
# starting model for a NEW session. Each conversation's rollout also carries a
# `model` sidecar line (the newest one wins), and resuming restores that
# session-level choice. Exercised with two instances in one directory:
#   (a) the first uses the directory entry and records it;
#   (b) the second runs under ZEROTH_MODEL and records its own model, while
#       the pin never leaks into config.json;
#   (b2) `--resume {path}` of the first while the entry already IS its model
#        restores nothing and appends no duplicate line;
#   (c) the entry then moves — as a `/model` pick in another instance would
#       move it — to a model neither conversation used;
#   (d) `--resume {path}` returns on the first session's model, not the entry's,
#       and config.json stays untouched;
#   (e) `--continue` (the newest conversation) returns on the second's model;
#   (f) a fresh launch starts on the moved entry, and the in-session /resume
#       picker brings the first conversation back on the first's model;
#   (g) an environment pin outranks `--resume` and is never written down;
#   (h) a record naming an unreachable provider keeps the launch's model under
#       the red `Can't resume on …` toast;
#   (i) a rollout with no record at all — from before models were saved —
#       resumes on the directory entry, says nothing, and then records it.
SESS118="${S}_sessmodel"
CFG118="$(mktemp -d "$SMOKE_TMP/sessmodel-cfg.XXXXXX")"
DIR118="$(work_dir sessmodel)"
# config.json is keyed by the kernel cwd with symlinks resolved.
KEY118="$(cd "$DIR118" && pwd -P)"

cat >"$CFG118/providers.toml" <<'PROVIDERS'
[providers.deadend]
name = "Dead End"
api_model_base = "http://127.0.0.1:9/v1"

[providers.deadend.kwargs]
api_base = "http://127.0.0.1:9/v1"
PROVIDERS
# Phase 65's trick supplies a key for the provider, which activates a real
# backend whose model name the footer shows. Nothing ever answers — every turn
# below is a `!` shell command running locally, and the capability probe gives
# up instantly on the dead port.
cat >"$CFG118/config.json" <<'CONFIG'
{ "provider": "deadend", "model": "model-a" }
CONFIG

ENV118="ZEROTH_UPDATE_CHECK=0 ZEROTH_PROJECT_CONFIG=0 ZEROTH_CONFIG_DIR=$CFG118 ZEROTH_SESSIONS_DIR=$CFG118/sessions ZEROTH_HISTORY_FILE=/dev/null ZEROTH_CHECKPOINTS=0 ZEROTH_SKILLS_DIR=$SMOKE_SKILLS ZEROTH_AGENTS_DIR=$SMOKE_AGENTS ZEROTH_PROVIDERS_FILE=$CFG118/providers.toml ZEROTH_API_KEY=not-a-real-key ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS"
APP118="env $ENV118 $BIN_ABS"

# quit118 SESSION — /quit the app, then drop the tmux session.
quit118() {
	type_text "$1" "/quit"
	sleep 0.3
	keys "$1" Enter
	sleep 0.6
	tmux kill-session -t "$1" 2>/dev/null
}

# rollouts118 — every rollout written so far, sorted, one path per line.
rollouts118() {
	find "$CFG118/sessions" -type f -name 'rollout-*.jsonl' 2>/dev/null | sort
}

# records118 FILE — the rollout's `model` sidecar lines.
records118() {
	grep -F '"type":"model"' "$1"
}

# line_count — stdin line count as a bare number.
line_count() {
	wc -l | tr -d ' '
}

# shell_turn SESSION WORD — run a local `!echo WORD` turn and wait for its
# cell; prints the pane.
shell_turn() {
	submit "$1" "!echo $2"
	wait_pane 10 "$1" -E "⎿ +$2"
}

# ---- (a) the directory's entry, recorded with the conversation ----
launch -c "$DIR118" "$SESS118" 100 30 "$APP118"
first="$(wait_pane 5 "$SESS118" -F "model-a")"
dump "instance 1 on the directory's entry" "$first"
expect_has "$first" -F "model-a" "instance 1 did not start on the directory's config.json entry"

turn_a="$(shell_turn "$SESS118" first)"
expect_has "$turn_a" -E "⎿ +first" "instance 1's shell turn never ran (no rollout to record the model into)"
quit118 "$SESS118"

F1_118="$(rollouts118 | head -1)"
expect_eq "$(rollouts118 | line_count)" "1" "instance 1 should have recorded exactly one rollout"
note "instance 1's model lines"
records118 "$F1_118"
expect_has "$(records118 "$F1_118")" -F '"provider":"deadend","model":"model-a"' "instance 1's rollout does not record its model"

# ---- (b) a second instance in the SAME directory, pinned elsewhere ----
launch -c "$DIR118" "$SESS118" 100 30 "env ZEROTH_MODEL=model-b $APP118"
second="$(wait_pane 5 "$SESS118" -F "model-b")"
dump "instance 2 pinned to model-b in the same directory" "$second"
expect_has "$second" -F "model-b" "instance 2 did not start on the ZEROTH_MODEL pin"

turn_b="$(shell_turn "$SESS118" second)"
expect_has "$turn_b" -E "⎿ +second" "instance 2's shell turn never ran"
quit118 "$SESS118"

expect_eq "$(rollouts118 | line_count)" "2" "instance 2 should have recorded a second rollout"
F2_118="$(rollouts118 | grep -vF "$F1_118" | head -1)"
note "instance 2's model lines"
records118 "$F2_118"
expect_has "$(records118 "$F2_118")" -F '"model":"model-b"' "instance 2's rollout does not record its own model"
expect_has "$(records118 "$F1_118")" -F '"model":"model-a"' "instance 2 rewrote instance 1's record"
expect_lacks "$(cat "$CFG118/config.json")" -F "model-b" "an environment pin reached config.json (env wins for the run, never sticks)"

# ---- (b2) resuming while the entry already is the session's model ----
launch -c "$DIR118" "$SESS118" 100 30 "$APP118 --resume $F1_118"
same_model="$(wait_pane 5 "$SESS118" -F "model-a")"
dump "--resume of instance 1's conversation on the entry's own model" "$same_model"
expect_has "$same_model" -F "model-a" "--resume onto the model already running did not keep it"
expect_has "$same_model" -F "! echo first" "--resume did not repaint the first conversation"
quit118 "$SESS118"

expect_eq "$(records118 "$F1_118" | line_count)" "1" "a resume onto the model already running appended a redundant model line"

# ---- (c) the directory entry moves on ----
# Written as a `/model` pick in another instance would leave it: a model that
# neither conversation has ever run.
cat >"$CFG118/config.json" <<CONFIG
{
  "provider": "deadend",
  "model": "model-c",
  "projects": {
    "$KEY118": { "provider": "deadend", "model": "model-c" }
  }
}
CONFIG

# ---- (d) --resume {path}: the first conversation, on ITS model ----
launch -c "$DIR118" "$SESS118" 100 30 "$APP118 --resume $F1_118"
on_own="$(wait_pane 5 "$SESS118" -F "model-a")"
dump "--resume of instance 1's conversation" "$on_own"
expect_has "$on_own" -F "model-a" "--resume did not bring the conversation back on its own model (the directory's entry is model-c)"
expect_has "$on_own" -F "! echo first" "--resume did not repaint the first conversation"
expect_lacks "$on_own" -F "model-c" "--resume ran the directory's current entry instead of the session's model"
quit118 "$SESS118"

expect_lacks "$(cat "$CFG118/config.json")" -F "model-a" "a resume wrote the session's model over the directory's entry (a resume chooses nothing)"
expect_eq "$(records118 "$F1_118" | line_count)" "1" "a resume onto the recorded model appended a redundant model line"

# ---- (e) --continue: the newest conversation here, on ITS model ----
launch -c "$DIR118" "$SESS118" 100 30 "$APP118 --continue"
continued="$(wait_pane 5 "$SESS118" -F "model-b")"
dump "--continue (the newest conversation in this directory)" "$continued"
expect_has "$continued" -F "model-b" "--continue did not bring the second conversation back on its own model"
expect_has "$continued" -F "! echo second" "--continue did not reopen the newest conversation"
quit118 "$SESS118"

# ---- (f) a fresh launch on the moved entry; the /resume picker inside it ----
launch -c "$DIR118" "$SESS118" 100 30 "$APP118"
fresh="$(wait_pane 5 "$SESS118" -F "model-c")"
dump "a fresh launch after the entry moved" "$fresh"
expect_has "$fresh" -F "model-c" "a fresh launch did not start on the directory's current entry"

type_text "$SESS118" "/resume"
sleep 0.3
keys "$SESS118" Enter
picker="$(wait_pane 5 "$SESS118" -F "R E S U M E")"
expect_has "$picker" -F "R E S U M E" "/resume did not open the session picker"
type_text "$SESS118" "first"
sleep 0.4
keys "$SESS118" Enter
picked="$(wait_pane 5 "$SESS118" -F "model-a")"
dump "the /resume picker's pick, mid-session" "$picked"
expect_has "$picked" -F "model-a" "the /resume picker did not switch the session onto the resumed conversation's model"
expect_has "$picked" -F "! echo first" "the /resume picker did not load the first conversation"
quit118 "$SESS118"

# ---- (g) an environment pin outranks the record ----
launch -c "$DIR118" "$SESS118" 100 30 "env ZEROTH_MODEL=model-p $APP118 --resume $F1_118"
pinned="$(wait_pane 5 "$SESS118" -F "model-p")"
dump "--resume under an ZEROTH_MODEL pin" "$pinned"
expect_has "$pinned" -F "model-p" "an ZEROTH_MODEL pin did not outrank the session's recorded model"
quit118 "$SESS118"
expect_eq "$(records118 "$F1_118" | line_count)" "1" "a pinned run wrote the pin into the session's record (env never sticks)"

# ---- (h) a record whose provider is not in the table ----
F3_118="$CFG118/ghost.jsonl"
sed 's/"provider":"deadend","model":"model-a"/"provider":"nowhere","model":"ghost"/' "$F1_118" >"$F3_118"
expect_has "$(records118 "$F3_118")" -F '"model":"ghost"' "the ghost rollout was not rewritten (the phase would test nothing)"

launch -c "$DIR118" "$SESS118" 100 30 "$APP118 --resume $F3_118"
ghost="$(wait_pane 4 "$SESS118" -F "Can't resume on ghost")"
styled="$(pane "$SESS118" -e)"
dump "--resume of a record naming an unreachable provider" "$ghost"
expect_has "$ghost" -F "Can't resume on ghost" "no toast said the recorded model could not be restored"
# docs/ui/toast.md: an error toast uses the theme's red softened toward dim —
# on the fixture's default Zeroth #ca89a4 — never the error bullet's #f38ba8.
toast_line="$(printf '%s\n' "$styled" | grep -F "Can't resume on ghost")"
expect_has "$toast_line" -F '38;2;204;121;154' "the error toast is not in the softened red"
expect_lacks "$toast_line" -F '38;2;255;126;157' "the error toast is in the full error red"
expect_has "$ghost" -F "model-c" "the session did not stay on the launch's own model when the record was unusable"
quit118 "$SESS118"

expect_has "$(records118 "$F3_118")" -F '"model":"ghost"' "an unusable record was overwritten with the fallback model (a forced fallback is not a choice)"
expect_eq "$(records118 "$F3_118" | line_count)" "1" "an unusable record gained a model line"

# ---- (i) a rollout from before sessions kept their model ----
F4_118="$CFG118/stripped.jsonl"
grep -vF '"type":"model"' "$F1_118" >"$F4_118"
expect_eq "$(records118 "$F4_118" | line_count)" "0" "the stripped rollout still carries a model line (the phase would test nothing)"

launch -c "$DIR118" "$SESS118" 100 30 "$APP118 --resume $F4_118"
silent="$(wait_pane 5 "$SESS118" -F "model-c")"
dump "--resume of a rollout recorded before sessions kept their model" "$silent"
expect_has "$silent" -F "model-c" "a rollout with no record did not resume on the directory's entry"
expect_has "$silent" -F "! echo first" "the stripped rollout's conversation was not loaded"
expect_lacks "$silent" -F "Can't resume" "a rollout with no record raised a restore failure (there was nothing to restore)"
quit118 "$SESS118"

note "the stripped rollout's model lines after the resume"
records118 "$F4_118"
expect_eq "$(records118 "$F4_118" | line_count)" "1" "a rollout with no record did not record the model it came back on"
expect_has "$(records118 "$F4_118")" -F '"model":"model-c"' "the stripped rollout recorded a model other than the one the session ran"
