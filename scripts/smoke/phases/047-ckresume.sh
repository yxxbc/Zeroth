#!/usr/bin/env bash
# Phase 47 — /resume resets the CODE to the saved session's checkpoint

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

store_root="$(mktemp -d "$SMOKE_TMP/ck.XXXXXX")"
session_root="$(mktemp -d "$SMOKE_TMP/cksess.XXXXXX")"

# docs/state/checkpoint.md. Launch 1 records a session whose `!` shell turn
# leaves the file at v1, then the process exits. While it is down, the file is
# DIVERGED on disk, as if later work had touched it. Launch 2 runs /resume on
# that session, which must put the file back at v1 — transcript and code in
# agreement again. Both launches share the same cwd, so the isolated store
# (keyed by cwd) still has the v1 commit to restore.
sid="${S}_ckresume"
work_root="$(mktemp -d "$SMOKE_TMP/work47.XXXXXX")"
work_file="$work_root/file.txt"
printf 'pristine\n' >"$work_file"
ck_app="env $CFG_ENV ZEROTH_CHECKPOINTS=1 ZEROTH_CHECKPOINTS_DIR=$store_root ZEROTH_SESSIONS_DIR=$session_root ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN_ABS"

launch -c "$work_root" "$sid" 80 24 "$ck_app"
submit "$sid" "$USER_MSG" # a user message so the picker lists the session
wait_for 20.1 "$sid" -S -40 -- -E "$SUMMARY_RE"
submit "$sid" "!echo v1 > file.txt" # the session's final code state

# Wait until the shell TURN ends (Running gone), so the {v1} checkpoint gets
# recorded.
v1_written() {
	[ "$(cat "$work_file" 2>/dev/null)" = "v1" ] || return 1
	! pane_has "$sid" -S -20 -- -F "Running"
}
poll 12 v1_written
# Then let the checkpoint flush into the session file.
sleep 0.5
keys "$sid" C-c # quit launch 1 (empty composer)
sleep 0.4
tmux kill-session -t "$sid" 2>/dev/null

printf 'divergent\n' >"$work_file" # later work diverges the code on disk
ckr_diverged="$(cat "$work_file" 2>/dev/null)"

launch -c "$work_root" "$sid" 80 24 "$ck_app"
type_text "$sid" "/resume"
sleep 0.3
keys "$sid" Enter # open the picker
sleep 0.6
keys "$sid" Enter # resume the highlighted session → restore its final checkpoint

v1_restored() { [ "$(cat "$work_file" 2>/dev/null)" = "v1" ]; }
poll 9 v1_restored
ckr_restored="$(cat "$work_file" 2>/dev/null)"
note "working file diverged='$ckr_diverged', after resume='$ckr_restored'"
tmux kill-session -t "$sid" 2>/dev/null

if [ "$ckr_diverged" != "divergent" ]; then
	fail "the working file was not diverged before resume (precondition; file is '$ckr_diverged')"
fi
if [ "$ckr_restored" != "v1" ]; then
	fail "/resume did not reset the code to the session's checkpoint (file is '$ckr_restored', expected 'v1')"
fi
