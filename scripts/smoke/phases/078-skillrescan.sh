#!/usr/bin/env bash
# smoke: tags=serial
# Phase 78 — skills are RE-WALKED every turn

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Skill discovery must run at the START of every turn, not once at launch.
# Otherwise a skill dropped into the skills tree during a session — or one the
# agent writes itself — remains invisible until a restart. The phase launches
# against an EMPTY skills directory, confirms the `/skills` page shows its
# "No skills found" placeholder, plants a SKILL.md while the app is running,
# takes one turn, and checks both surfaces: the derived context (Ctrl+D) and
# the `/skills` menu now know the new skill. The context listing is the strict
# one — it reads the Skills row's availability, which a rescan must refresh
# before re-deriving, or the listing arrives one turn late.
rescan_sess="${S}_skillrescan"
rescan_cfg="$(mktemp -d "$SMOKE_TMP/skillcfg.XXXXXX")"
rescan_skills="$(mktemp -d "$SMOKE_TMP/skills.XXXXXX")"
rescan_app="env ZEROTH_PROJECT_CONFIG=0 ZEROTH_CONFIG_DIR=$rescan_cfg ZEROTH_CHECKPOINTS=0 ZEROTH_HISTORY_FILE=/dev/null ZEROTH_SKILLS_DIR=$rescan_skills ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN"
launch "$rescan_sess" 90 32 "$rescan_app"

# No skill on disk yet: the page explains where one would go.
type_text "$rescan_sess" "/skills"
sleep 0.3
keys "$rescan_sess" Enter
empty_menu="$(wait_pane 5 "$rescan_sess" -F "No skills found. Add one at:")"
dump "the skills page with nothing installed" "$empty_menu"
expect_has "$empty_menu" -F "No skills found. Add one at:" "an empty skills tree did not show the placeholder page"
keys "$rescan_sess" Escape
wait_for 5 "$rescan_sess" -E '^❯' || fail "the skills page did not close"

# Plant a skill under the running process.
mkdir -p "$rescan_skills/late-skill"
cat >"$rescan_skills/late-skill/SKILL.md" <<'SKILL'
---
name: late-skill
description: Planted mid-session by the smoke suite
---
Body added while the app runs.
SKILL

# The next turn re-walks the roots when it starts.
submit "$rescan_sess" "hello there"
wait_for 24 "$rescan_sess" -S -80 -- -E "$SUMMARY_RE"

# Ctrl+D: the listing must be present in THIS turn's context. The pager opens
# tail-following and the reminder is long (memory comes first), so jump Home and
# page through the message rather than trusting a single viewport.
keys "$rescan_sess" C-d
sleep 0.8
keys "$rescan_sess" Home
sleep 0.5
context_pages="$(pane "$rescan_sess")"
for _ in 1 2 3 4; do
	keys "$rescan_sess" NPage
	sleep 0.4
	context_pages+=$'\n'"$(pane "$rescan_sess")"
done
dump "the derived context after the rescan (all sampled pages)" "$context_pages"
expect_has "$context_pages" -F "The following skills are available for use with the Skill tool" \
	"the mid-session skill is missing from the context listing header"
expect_has "$context_pages" -F "late-skill: Planted mid-session by the smoke suite" \
	"the mid-session skill is missing from the context listing"
keys "$rescan_sess" q
wait_for 5 "$rescan_sess" -E '^❯' || fail "the context view did not close"

# The menu, with no restart, lists it too.
type_text "$rescan_sess" "/skills"
sleep 0.3
keys "$rescan_sess" Enter
menu_after="$(wait_pane 5 "$rescan_sess" -E "late-skill +✔ enabled")"
dump "the skills page after the rescan" "$menu_after"
expect_has "$menu_after" -E "late-skill +✔ enabled" "the new skill never appeared in the /skills menu"
expect_has "$menu_after" -F "1 skill · 1 enabled" "the menu header did not count the new skill"
tmux kill-session -t "$rescan_sess" 2>/dev/null
rm -rf "$rescan_cfg" "$rescan_skills"
