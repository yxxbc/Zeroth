#!/usr/bin/env bash
# Phase 46 — Esc-Esc BACKTRACK resets the CODE, not just the transcript

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# docs/state/checkpoint.md. Every turn snapshots the working directory into an
# isolated git store (never the user's real .git); rewinding to an earlier
# user message puts the files back as they were at that point. The dummy
# backend makes this deterministic: a pristine file, a text turn that touches
# nothing, then a `!` shell turn that MUTATES the file. Backtracking to the
# first user message must leave the file pristine again.
sid="${S}_ckbacktrack"
store_root="$(mktemp -d "$SMOKE_TMP/ck.XXXXXX")"
session_root="$(mktemp -d "$SMOKE_TMP/cksess.XXXXXX")"
work_root="$(mktemp -d "$SMOKE_TMP/work46.XXXXXX")"
work_file="$work_root/file.txt"
printf 'pristine\n' >"$work_file"

# The app is started in a temp cwd (-c), so $BIN has to be absolute; a
# relative one would resolve inside the temp dir and fail. Checkpoints are
# switched back on here (CFG_ENV turns them off) — safe because this cwd is
# throwaway, so a restore's git clean can never reach the real repo.
ck_app="env $CFG_ENV ZEROTH_CHECKPOINTS=1 ZEROTH_CHECKPOINTS_DIR=$store_root ZEROTH_SESSIONS_DIR=$session_root ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN_ABS"
launch -c "$work_root" "$sid" 80 24 "$ck_app"
submit "$sid" "$USER_MSG"
wait_for 20.1 "$sid" -S -40 -- -E "$SUMMARY_RE" # text turn 1 settles (checkpoint {pristine})

# The `!` shell turn mutates the file. Wait for the TURN to end — the file is
# written and the Running row is gone — not merely for the write.
submit "$sid" "!echo mutated > file.txt"
shell_turn_finished() {
	[ "$(cat "$work_file" 2>/dev/null)" = "mutated" ] || return 1
	! pane_has "$sid" -S -20 -- -F "Running"
}
poll 12 shell_turn_finished
ckb_mutated="$(cat "$work_file" 2>/dev/null)"

# StreamDone → dispatch_after_turn still needs its beat to snapshot and flush
# the {mutated} checkpoint.
sleep 0.5
keys "$sid" Escape # idle Esc primes the backtrack
sleep 0.3
keys "$sid" Escape # second Esc previews the sole user message
sleep 0.4
keys "$sid" Enter # rewind to before it → restore checkpoint {pristine}

pristine_again() { [ "$(cat "$work_file" 2>/dev/null)" = "pristine" ]; }
poll 9 pristine_again
ckb_restored="$(cat "$work_file" 2>/dev/null)"
note "working file after mutate='$ckb_mutated', after backtrack='$ckb_restored'"
tmux kill-session -t "$sid" 2>/dev/null

if [ "$ckb_mutated" != "mutated" ]; then
	fail "the ! shell turn did not mutate the working file (precondition; file is '$ckb_mutated')"
fi
if [ "$ckb_restored" != "pristine" ]; then
	fail "Esc-Esc backtrack did not reset the code to the checkpoint (file is '$ckb_restored', expected 'pristine')"
fi
