#!/usr/bin/env bash
# Phase 165 — a hostile environment still gets a working screen

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Three environments a terminal agent meets in the wild — a container, a
# sandboxed build, a machine whose disk filled up — and the rule each one has to
# keep (AGENTS.md §0.4's "keeps running" clause, and docs/architecture/memory.md
# for the third):
#
#   read-only config home   the app starts anyway. What it cannot write, it says
#                           out loud (the agents/skills roots it could not
#                           create) instead of dying in setup; the composer is
#                           there and a turn runs.
#   missing TMPDIR          likewise: the scratch tree cannot be made, so the
#                           session carries on without it rather than refusing to
#                           start.
#   read-only working dir   a turn that needs to write fails per tool, with the
#                           error in the cell, and the turn still settles.
#
# None of these may hang, panic, or leave the terminal in raw mode with no
# screen. That is what makes the difference between "degraded" and "broken".
S165="${S}_fragile"

# A path (or its parent) that exists but refuses writes, the way a container's
# read-only mount does.
frozen() {
	mkdir -p "$1"
	chmod 500 "$1"
}
thaw() { chmod 700 "$1" 2>/dev/null || true; }

# --- 1. a read-only config home ---------------------------------------------
ro_home="$SMOKE_TMP/frozen-home"
frozen "$ro_home"
s1="${S}_rohome"
# The suite's own fixture, with ONE thing made hostile: the config home.
launch "$s1" 100 30 "env $CFG_ENV_NOHIST ZEROTH_CONFIG_DIR=$ro_home/cfg ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN_ABS"
screen="$(pane "$s1")"
dump "a read-only config home" "$screen"
expect_has "$screen" -F "❯" "a read-only config home left the app with no composer"
# Nothing is lost by the config home being frozen in this fixture: the suite
# keeps skills, agents and sessions inside its own writable tree, so what cannot
# be written is only trust.json and the theme — both optional. The property here
# is that the app runs at all, not that it complains about the optional.

# A turn still runs. The dummy's demo writes files, so it does not have to
# succeed — only settle, with the composer back.
submit "$s1" "$USER_MSG"
settled="$(wait_settled 60 "$s1" -S -120 -- -E "$SUMMARY_RE")" ||
	fail "a turn never settled with a read-only config home"
dump "a turn on a read-only config home" "$settled"
expect_has "$settled" -E "$SUMMARY_RE" "the turn's summary never committed on a read-only config home"
tmux kill-session -t "$s1" 2>/dev/null
thaw "$ro_home"

# --- 2. no usable TMPDIR -----------------------------------------------------
s2="${S}_notmp"
launch "$s2" 100 30 "env $CFG_ENV_NOHIST TMPDIR=$SMOKE_TMP/does-not-exist ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN_ABS"
screen="$(pane "$s2")"
dump "a missing TMPDIR" "$screen"
expect_has "$screen" -F "❯" "a missing TMPDIR left the app with no composer"
expect_has "$screen" -F "dummy_model_name" "a missing TMPDIR left the app without a footer"
tmux kill-session -t "$s2" 2>/dev/null

# --- 3. a read-only working directory ---------------------------------------
ro_work="$SMOKE_TMP/frozen-work"
frozen "$ro_work"
s3="${S}_rowork"
launch -c "$ro_work" "$s3" 100 30 "env $CFG_ENV_NOHIST ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN_ABS"
screen="$(pane "$s3")"
dump "a read-only working directory" "$screen"
expect_has "$screen" -F "❯" "a read-only working directory left the app with no composer"
submit "$s3" "$USER_MSG"
after="$(wait_settled 60 "$s3" -S -120 -- -E "$SUMMARY_RE")" ||
	fail "a turn never settled on a read-only working directory"
dump "a turn on a read-only working directory" "$after"
# The failure belongs in the tool's own cell, not in a crash: the turn must
# still end on its summary.
expect_has "$after" -E "$SUMMARY_RE" "the turn's summary never committed on a read-only working directory"
tmux kill-session -t "$s3" 2>/dev/null
thaw "$ro_work"

# --- 4. no TERM at all ------------------------------------------------------
# A terminal is the one thing this program cannot do without, so the absence
# has to be SAID, on stderr, with the way out — not a blank screen and no exit.
# (The cursor-query failure reaches the same door a pipe does; Phase 153 covers
# that side.)
noterm="$SMOKE_TMP/noterm.txt"
tmux new-session -d -s "${S}_noterm" -x 100 -y 30 \
	"env -u TERM $CFG_ENV_NOHIST $BIN_ABS >$noterm 2>&1; echo EXIT=\$? >>$noterm; sleep 30"
poll 10 grep -q 'EXIT=' "$noterm" || fail "a launch with no TERM neither drew a screen nor exited"
said="$(cat "$noterm")"
dump "a launch with no TERM" "$said"
tmux kill-session -t "${S}_noterm" 2>/dev/null
expect_has "$said" -F "EXIT=1" "a launch with no TERM did not exit 1"
expect_has "$said" -F "could not start the interface" "a launch with no TERM did not say why it stopped"
expect_has "$said" -F ' -p "your prompt"' "a launch with no TERM did not name print mode as the way out"

smoke_finish
