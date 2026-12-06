#!/usr/bin/env bash
# Phase 100 — the built-in AGENT DEFINITIONS are seeded as real, editable files

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# docs/agents/subagents.md: `general-purpose` and `explore` are no longer a
# `match` compiled into the binary — they are `agents/*.md` in the user config
# home. That moves several things to boundary I/O, checked here rather than in
# a unit test:
#   * the first launch WRITES both defaults, including the comments teaching
#     the `tools:` / `model:` keys;
#   * a later launch never overwrites a file the user edited (re-seeding it
#     would throw their own agent away on every restart);
#   * a deleted default is recreated, because the `agent` schema's default
#     type must still resolve;
#   * a definition that fails to parse is reported at startup, naming the file
#     and the reason.
SESS100="${S}_agentseed"
CFG100="$(mktemp -d)"
mkdir -p "$CFG100/agents"

# Plant an unparsable file before the first launch, so one launch must both
# seed the defaults and complain about this one.
printf 'just a body, no frontmatter at all\n' >"$CFG100/agents/broken.md"

SEED_ENV="env ZEROTH_PROJECT_CONFIG=0 ZEROTH_CONFIG_DIR=$CFG100 ZEROTH_CHECKPOINTS=0 ZEROTH_SKILLS_DIR=$SMOKE_SKILLS ZEROTH_HISTORY_FILE=/dev/null ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN"

seed_launch() {
	local cols="$1"
	tmux kill-session -t "$SESS100" 2>/dev/null
	tmux new-session -d -s "$SESS100" -x "$cols" -y 24 "$SEED_ENV"
}

# 160 columns is deliberate. The toast quotes the file's full path, and this
# config home is a `mktemp -d` under $TMPDIR — on macOS a long
# `/var/folders/…` path. A narrower pane would elide the end of the line,
# exactly where the reason is printed.
seed_launch 160
sleep 1.2

startup="$(tmux capture-pane -t "$SESS100" -p)"
dump "the startup toast names the definition that would not parse" "$startup"
expect_has "$startup" -F "broken.md" \
	"a definition that will not parse said nothing at startup"
expect_has "$startup" -F "frontmatter" \
	"the toast does not say WHY the definition was refused"

submit "$SESS100" "/quit"
sleep 0.6

echo "==== Phase 100: seeded agent definitions ===="
ls -1 "$CFG100/agents" 2>&1

for builtin in general-purpose explore; do
	[ -f "$CFG100/agents/$builtin.md" ] ||
		fail "the first launch did not seed $builtin.md"
done

# Two audiences read a seeded file: the model reads the frontmatter, and the
# user reads the comments. A file documenting neither key cannot be edited
# with confidence.
definition_has() {
	local file="$CFG100/agents/$1"
	shift
	has "$(cat "$file" 2>/dev/null)" "$@"
}

definition_has general-purpose.md -q "^name: general-purpose" ||
	fail "the seeded general-purpose.md has no name field"
definition_has general-purpose.md -q '^# `tools:`' ||
	fail "the seeded default does not document the tools key"
# `explore` is the read-only agent: Write and Edit must be absent from its
# allowlist.
definition_has explore.md -q "^tools: Bash, Read, Skill$" ||
	fail "explore.md is not the read-only allowlist"
# The user's broken file was already there; seeding must leave it alone.
definition_has broken.md -qF "no frontmatter at all" ||
	fail "the seed overwrote a file that was already there"

# Edit one default, delete the other, relaunch. Afterwards the edit has to
# survive and the deleted file has to be back.
printf '%s\n' "---" "name: explore" "description: MINE-NOT-YOURS." "---" >"$CFG100/agents/explore.md"
rm -f "$CFG100/agents/general-purpose.md"

seed_launch 100
sleep 1.2
submit "$SESS100" "/quit"
sleep 0.6
tmux kill-session -t "$SESS100" 2>/dev/null

has "$(cat "$CFG100/agents/explore.md" 2>/dev/null)" -q "MINE-NOT-YOURS" ||
	fail "the relaunch clobbered an edited agent definition"
[ -f "$CFG100/agents/general-purpose.md" ] ||
	fail "a deleted default was not re-seeded on the next launch"

rm -rf "$CFG100"
echo "==== Phase 100: the built-in agent definitions seed once, survive an edit, come back if deleted, and a broken one is reported ===="
