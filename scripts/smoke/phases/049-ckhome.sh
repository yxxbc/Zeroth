#!/usr/bin/env bash
# Phase 49 — checkpoints REFUSE a home-directory cwd

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# The "zeroth hangs in ~" report (docs/state/checkpoint.md). The session-start
# snapshot runs `git add -A` over the whole cwd before the first frame paints,
# so with cwd = home it hashed the entire home directory: a blank raw-mode
# terminal for minutes, and hundreds of MB per snapshot. `checkpoint::cwd_scope`
# now turns the store off when the cwd IS home (or an ancestor of it, or a
# filesystem root) — even with an explicit ZEROTH_CHECKPOINTS=1 — while a
# project directory BELOW home keeps checkpointing as before.
#
# The assertion reads the store directory itself: empty after a home-cwd
# launch, populated after a project-cwd launch.
S49="${S}_ckhome"
home="$(mktemp -d "$SMOKE_TMP/home49.XXXXXX")"
store="$(mktemp -d "$SMOKE_TMP/ck49.XXXXXX")"
sessions="$(mktemp -d "$SMOKE_TMP/cksess.XXXXXX")"
mkdir -p "$home/proj"
app="env $CFG_ENV ZEROTH_CHECKPOINTS=1 ZEROTH_CHECKPOINTS_DIR=$store ZEROTH_SESSIONS_DIR=$sessions HOME=$home ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN_ABS"

entries() { ls -A "$store" 2>/dev/null | wc -l | tr -d ' '; }
# up — waits for the footer, which only appears once startup has finished
# (whether the init ran or was skipped).
up() {
	local i
	for i in $(seq 1 40); do
		tmux capture-pane -t "$S49" -p | grep -qF "dummy_model_name" && return 0
		sleep 0.1
	done
	return 1
}

# The home-cwd launch: the store must stay empty.
tmux new-session -d -s "$S49" -x 80 -y 24 -c "$home" "$app"
ready=0
up && ready=1
at_home="$(entries)"
tmux send-keys -t "$S49" C-c # quit; the composer is empty
sleep 0.3
tmux kill-session -t "$S49" 2>/dev/null

# The contrast launch: a project dir UNDER that same home must still fill it,
# which is what proves the guard is scoped rather than a blanket disable. The
# session-start snapshot creates the store before the loop turns.
tmux new-session -d -s "$S49" -x 80 -y 24 -c "$home/proj" "$app"
under_home=0
for _ in $(seq 1 40); do
	[ "$(entries)" -gt 0 ] && {
		under_home=1
		break
	}
	sleep 0.1
done
tmux kill-session -t "$S49" 2>/dev/null

echo "==== Phase 49: home-cwd store entries=$at_home (want 0), project-cwd store created=$under_home (want 1) ===="

[ "$ready" = 1 ] || fail "precondition — the app did not start in the home-cwd launch"
[ "$at_home" = 0 ] || fail "a home-directory cwd initialized the checkpoint store (it must never snapshot ~)"
[ "$under_home" = 1 ] || fail "a project dir under home did not checkpoint (the guard must be scoped to ~ itself, not everything under it)"
