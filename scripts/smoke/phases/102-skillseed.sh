#!/usr/bin/env bash
# Phase 102 — the built-in SKILL is seeded as a real, editable directory

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# the built-in SKILL is seeded as a real, editable directory
# (docs/tools/skills.md). `frontend-design` is a `skills/<name>/SKILL.md` under the user
# config home, not a string in the binary, so the same three things are
# filesystem behaviour no unit test can see: the first launch has to WRITE it
# — the whole directory, its `LICENSE.txt` included, since that attribution
# travels with the seeded copy — a later
# launch must never clobber a copy the user edited, and a deleted file has to
# come back. The fourth is the difference from the agent definitions: an
# ZEROTH_SKILLS_DIR override is NEVER seeded into (it says "these are the
# skills, and only these" — and this suite's own hermetic sessions depend on
# that dir staying exactly as empty as it was made).
S102="${S}_skillseed"
SK_CFG="$(mktemp -d)"
SK_HOME="$(mktemp -d)"
# No ZEROTH_SKILLS_DIR here — the override is what this phase must see
# switched off. HOME is redirected instead so the walk's `~/.claude/skills` row
# finds nothing and the run stays hermetic on a machine that has real skills.
APP_SK="env ZEROTH_PROJECT_CONFIG=0 HOME=$SK_HOME ZEROTH_CONFIG_DIR=$SK_CFG ZEROTH_CHECKPOINTS=0 ZEROTH_AGENTS_DIR=$SMOKE_AGENTS ZEROTH_HISTORY_FILE=/dev/null ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN"
tmux kill-session -t "$S102" 2>/dev/null
tmux new-session -d -s "$S102" -x 100 -y 24 "$APP_SK"
sleep 1.2
# The seed runs before the walk, so the session that installed it can use it —
# a skill that appeared only on the *second* launch would be missing from
# exactly the session that just installed the app.
tmux send-keys -t "$S102" -l "/skills"
sleep 0.3
tmux send-keys -t "$S102" Enter
sleep 0.7
skillseed_menu="$(tmux capture-pane -t "$S102" -p)"
echo "==== Phase 102: /skills on the first launch ===="
printf '%s\n' "$skillseed_menu"
expect_has "$skillseed_menu" -F "frontend-design" "the first launch's /skills does not list frontend-design"
expect_has "$skillseed_menu" -F "zeroth-project" "the first launch's /skills does not list zeroth-project"
if printf '%s' "$skillseed_menu" | grep -q "web-search"; then
	fail "web-search is still seeded as a skill — search is the native web_search/web_fetch tools now"
fi
tmux send-keys -t "$S102" Escape
sleep 0.3
submit "$S102" "/quit"
sleep 0.6
tmux kill-session -t "$S102" 2>/dev/null
echo "==== Phase 102: seeded skill directory ===="
ls -1 "$SK_CFG/skills/frontend-design" 2>&1
for seeded in SKILL.md LICENSE.txt; do
	if [ ! -f "$SK_CFG/skills/frontend-design/$seeded" ]; then
		fail "the first launch did not seed frontend-design/$seeded"
	fi
done
if ! grep -q "^name: frontend-design" "$SK_CFG/skills/frontend-design/SKILL.md" 2>/dev/null; then
	fail "the seeded SKILL.md has no name field"
fi
if ! grep -q "^name: zeroth-project" "$SK_CFG/skills/zeroth-project/SKILL.md" 2>/dev/null; then
	fail "the first launch did not seed zeroth-project/SKILL.md"
fi
for seeded in SKILL.md LICENSE.txt; do
	if ! cmp -s "$SMOKE_ROOT/prompts/skills/frontend-design/$seeded" "$SK_CFG/skills/frontend-design/$seeded"; then
		fail "the first launch did not seed the authored frontend-design/$seeded"
	fi
done
# Search is no longer a skill: the native tools replace it, so the seeded
# directory must not come back for an install that still has the old copy.
if [ -d "$SK_CFG/skills/web-search" ]; then
	fail "the first launch seeded skills/web-search, which is retired"
fi
# Edit files, delete seeded references, relaunch: edits survive and deleted
# built-in files are repaired — a seed that overwrote would discard the
# user's own copy on every restart.
printf '%s\n' "---" "name: frontend-design" "description: MINE-NOT-YOURS." "---" >"$SK_CFG/skills/frontend-design/SKILL.md"
printf '%s\n' "---" "name: zeroth-project" "description: MY-PROJECT-NOTES." "---" >"$SK_CFG/skills/zeroth-project/SKILL.md"
rm -f "$SK_CFG/skills/frontend-design/LICENSE.txt"
tmux new-session -d -s "$S102" -x 100 -y 24 "$APP_SK"
sleep 1.2
submit "$S102" "/quit"
sleep 0.6
tmux kill-session -t "$S102" 2>/dev/null
if ! grep -q "MINE-NOT-YOURS" "$SK_CFG/skills/frontend-design/SKILL.md" 2>/dev/null; then
	fail "the relaunch clobbered an edited SKILL.md"
fi
if ! grep -q "MY-PROJECT-NOTES" "$SK_CFG/skills/zeroth-project/SKILL.md" 2>/dev/null; then
	fail "the relaunch clobbered an edited zeroth-project/SKILL.md"
fi
if [ ! -f "$SK_CFG/skills/frontend-design/LICENSE.txt" ]; then
	fail "a deleted built-in file did not come back on the next launch"
fi
# And the override is left alone: an explicit skills root is the user's set,
# and every other phase in this suite runs against one that must stay empty.
SK_OVERRIDE="$(mktemp -d)"
SK_CFG2="$(mktemp -d)"
tmux new-session -d -s "$S102" -x 100 -y 24 "env ZEROTH_PROJECT_CONFIG=0 HOME=$SK_HOME ZEROTH_CONFIG_DIR=$SK_CFG2 ZEROTH_CHECKPOINTS=0 ZEROTH_SKILLS_DIR=$SK_OVERRIDE ZEROTH_AGENTS_DIR=$SMOKE_AGENTS ZEROTH_HISTORY_FILE=/dev/null ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN"
sleep 1.2
submit "$S102" "/quit"
sleep 0.6
tmux kill-session -t "$S102" 2>/dev/null
if [ -n "$(ls -A "$SK_OVERRIDE" 2>/dev/null)" ]; then
	fail "the seed wrote into an ZEROTH_SKILLS_DIR override"
	ls -1 "$SK_OVERRIDE" >&2
fi
if [ -e "$SK_CFG2/skills" ]; then
	fail "the override run seeded the config home behind its back"
fi
rm -rf "$SK_CFG" "$SK_CFG2" "$SK_HOME" "$SK_OVERRIDE"
echo "==== Phase 102: the built-in skill seeds once, survives an edit, comes back if deleted, and never touches an override root ===="
