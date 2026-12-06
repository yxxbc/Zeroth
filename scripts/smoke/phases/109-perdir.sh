#!/usr/bin/env bash
# Phase 109 — PER-DIRECTORY state

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# PER-DIRECTORY state (docs/state/per-directory-state.md): /model and
# /settings remember the working directory they were used in. One config home
# is shared by three directories, and four things are checked. (a) The
# last-model selection seeded on disk (the old pre-directory config.json shape,
# so this also covers compatibility) is what a directory runs on its first
# launch — and it is pinned as that directory's own entry right away. (b) A
# setting changed there belongs to that directory alone: settings.json records
# it under the directory's path inside `projects` and leaves the seed — every
# key above `projects` — alone; a second directory starts from defaults
# (checkpoints off, hooks on) while adopting the same last model. (c) After the
# last selection moves, a third, fresh directory follows it — and neither the
# pinned first directory nor its changed knob moves.
base="${S}_perdir"
base2="${S}_perdir2"
base3="${S}_perdir3"
cfg="$(mktemp -d)"
dirA="$(mktemp -d "$SMOKE_TMP/perdir-a.XXXXXX")"
dirB="$(mktemp -d "$SMOKE_TMP/perdir-b.XXXXXX")"
dirC="$(mktemp -d "$SMOKE_TMP/perdir-c.XXXXXX")"
# The spelling the app keys directories by: the kernel cwd with symlinks gone.
keyA="$(cd "$dirA" && pwd -P)"
keyB="$(cd "$dirB" && pwd -P)"

cat >"$cfg/providers.toml" <<'PROVIDERS'
[providers.deadend]
name = "Dead End"
api_model_base = "http://127.0.0.1:9/v1"

[providers.deadend.kwargs]
api_base = "http://127.0.0.1:9/v1"
PROVIDERS

# A key resolves for the provider (as in Phase 65), so a saved selection can
# bring up a real backend whose model name the footer shows. Nothing is ever
# sent: no turn runs here, and the capability probe gives up quickly against a
# dead port.
cat >"$cfg/config.json" <<'CONFIG'
{ "provider": "deadend", "model": "pinned-model-a" }
CONFIG

# A single no-op handler makes the Hooks row report its real default instead
# of `false (unavailable)`. PostCompact can never fire here — no turn runs.
cat >"$cfg/hooks.json" <<'HOOKS'
{ "hooks": { "PostCompact": [ { "hooks": [ { "type": "command", "command": "true" } ] } ] } }
HOOKS

# Deliberately no ZEROTH_CHECKPOINTS: the default is what's under test, and
# these cwds are disposable temp dirs.
app="env ZEROTH_PROJECT_CONFIG=0 ZEROTH_CONFIG_DIR=$cfg ZEROTH_SESSIONS_DIR=$cfg/sessions ZEROTH_HISTORY_FILE=/dev/null ZEROTH_SKILLS_DIR=$SMOKE_SKILLS ZEROTH_AGENTS_DIR=$SMOKE_AGENTS ZEROTH_PROVIDERS_FILE=$cfg/providers.toml ZEROTH_API_KEY=not-a-real-key ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN_ABS"

start_dir() { # start_dir SESSION DIR
	tmux new-session -d -s "$1" -x 100 -y 30 -c "$2" "$app"
}
open_settings() { # open_settings SESSION
	tmux send-keys -t "$1" -l "/settings"
	sleep 0.3
	tmux send-keys -t "$1" Enter
	sleep 0.6
}
leave_app() { # leave_app SESSION
	tmux send-keys -t "$1" Escape
	sleep 0.3
	tmux send-keys -t "$1" Escape
	sleep 0.4
	tmux send-keys -t "$1" -l "/quit"
	tmux send-keys -t "$1" Enter
	sleep 0.6
	tmux kill-session -t "$1" 2>/dev/null
}

# Wait (visible screen only, ~5s) for a needle and hand back the last capture.
screen_with() { wait_pane 5 "$1" -F "$2"; }

# Read one /settings row's value by typing to narrow the menu, then wipe the
# query again with the same number of backspaces.
row_value() { # row_value SESSION QUERY
	local sess="$1" query="$2" frame
	tmux send-keys -t "$sess" -l "$query"
	sleep 0.4
	frame="$(pane "$sess")"
	local k=0
	while [ "$k" -lt "${#query}" ]; do
		tmux send-keys -t "$sess" BSpace
		k=$((k + 1))
	done
	sleep 0.3
	printf '%s' "$frame"
}

# (a) first directory: seeded last selection, then pinned. The hook is approved
# once at the startup review (docs/state/config-review.md), and the approval is
# recorded against this hooks.json, so later launches here are not asked again.
start_dir "$base" "$dirA"
trust_hooks "$base"
first_launch="$(screen_with "$base" "pinned-model-a")"
dump "a directory launched in for the first time" "$first_launch"
expect_has "$first_launch" -F "pinned-model-a" "the first launch in a directory did not take the last model selection"
if ! grep -qF "\"$keyA\"" "$cfg/config.json"; then
	note "config.json"
	cat "$cfg/config.json"
	fail "the first launch did not pin the selection as the directory's own entry"
fi

# (b) a knob cycled here is scoped to this directory.
open_settings "$base"
tmux send-keys -t "$base" -l "retry"
sleep 0.4
tmux send-keys -t "$base" Enter
sleep 0.5
cycled="$(pane "$base")"
dump "Error retry cycled in the first directory" "$cycled"
expect_has "$cycled" -E "Error retry +5" "Enter did not cycle Error retry from 3 to 5"
tmux send-keys -t "$base" Escape
sleep 0.3
tmux send-keys -t "$base" Escape
sleep 0.4
tmux send-keys -t "$base" -l "/quit"
tmux send-keys -t "$base" Enter
sleep 0.6
tmux kill-session -t "$base" 2>/dev/null

if [ ! -f "$cfg/settings.json" ]; then
	fail "no settings.json was written to the config home"
else
	note "settings.json"
	cat "$cfg/settings.json"
	if ! grep -qF "\"$keyA\"" "$cfg/settings.json"; then
		fail "settings.json is not keyed by the directory the knob was cycled in"
	fi
	if ! grep -q '"error_retry": *5' "$cfg/settings.json"; then
		fail "settings.json does not record the changed value"
	fi
	# Every key above the `projects` map is the seed and must be untouched.
	if ! awk '
		/"projects"/ { in_projects = 1 }
		/"error_retry"/ { if (!in_projects) found_at_top = 1 }
		END { exit found_at_top }
	' "$cfg/settings.json"; then
		fail "the cycled value was written to the file's top level instead of the directory's entry"
	fi
fi

# (d) second directory: adopts the same last model, keeps its own defaults.
start_dir "$base2" "$dirB"
second_launch="$(screen_with "$base2" "pinned-model-a")"
dump "a second directory, launched in for the first time" "$second_launch"
expect_has "$second_launch" -F "pinned-model-a" "the second directory did not take the last model selection"
open_settings "$base2"
b_retry="$(row_value "$base2" "retry")"
b_ck="$(row_value "$base2" "checkpoints")"
b_hooks="$(row_value "$base2" "hooks")"
note "the second directory's Error retry / Checkpoints / Hooks rows"
printf '%s\n' "$b_retry" | grep -E "Error retry" || true
printf '%s\n' "$b_ck" | grep -E "Checkpoints" || true
printf '%s\n' "$b_hooks" | grep -E "Hooks" || true
expect_has "$b_retry" -E "Error retry +3" "the first directory's Error retry leaked into the second (expected the default 3)"
expect_has "$b_ck" -E "Checkpoints +false" "Checkpoints should default to false"
expect_has "$b_hooks" -E "Hooks +true" "Hooks should default to true"
tmux send-keys -t "$base2" Escape
sleep 0.4
tmux send-keys -t "$base2" -l "/quit"
tmux send-keys -t "$base2" Enter
sleep 0.6
tmux kill-session -t "$base2" 2>/dev/null
if ! grep -qF "\"$keyB\"" "$cfg/config.json"; then
	note "config.json"
	cat "$cfg/config.json"
	fail "the second directory's launch did not pin its own entry"
fi

# (d) the last selection moves on (what a /model switch elsewhere does): a
# third, new directory picks up the new model; the pinned first keeps its own —
# and its changed knob.
cat >"$cfg/config.json" <<CONFIG
{
  "provider": "deadend",
  "model": "pinned-model-b",
  "projects": {
    "$keyA": { "provider": "deadend", "model": "pinned-model-a" },
    "$keyB": { "provider": "deadend", "model": "pinned-model-a" }
  }
}
CONFIG

start_dir "$base" "$dirA"
first_again="$(screen_with "$base" "pinned-model-a")"
open_settings "$base"
first_again_retry="$(row_value "$base" "retry")"
note "the first directory relaunched after the last selection moved"
printf '%s\n' "$first_again"
printf '%s\n' "$first_again_retry" | grep -E "Error retry" || true
expect_has "$first_again" -F "pinned-model-a" "a pinned directory followed the last selection instead of keeping its own model"
expect_has "$first_again_retry" -E "Error retry +5" "the directory's own Error retry did not survive the restart"
tmux send-keys -t "$base" Escape
sleep 0.4
tmux send-keys -t "$base" -l "/quit"
tmux send-keys -t "$base" Enter
sleep 0.6
tmux kill-session -t "$base" 2>/dev/null

start_dir "$base3" "$dirC"
third_launch="$(screen_with "$base3" "pinned-model-b")"
dump "a third directory takes the moved last selection" "$third_launch"
expect_has "$third_launch" -F "pinned-model-b" "a new directory did not take the newest last selection"
tmux send-keys -t "$base3" -l "/quit"
tmux send-keys -t "$base3" Enter
sleep 0.6
tmux kill-session -t "$base3" 2>/dev/null
rm -rf "$cfg" "$dirA" "$dirB" "$dirC"
