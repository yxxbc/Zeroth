#!/usr/bin/env bash
# Phase 77 — the `/skills` MENU

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# The /skills menu (docs/tools/skills.md) mirrors /settings: pages' header, a
# `Skills` title above a `{n} skills · {k} enabled` count, rows with a `✔`/`◯`
# value marker, `→` row pointers under the `❯` search line, and toggling on
# Space or Enter. The phase plants a real skills directory (the rest of the
# suite runs without skills and points ZEROTH_SKILLS_DIR at this one), opens
# from the palette, checks the frame/rows/value column, disables one skill,
# checks the toast + flipped row + count, then restarts against the same
# config home to prove the state was persisted.
menu_sess="${S}_skillsmenu"
cfg_home="$(mktemp -d)"
skills_root="$(mktemp -d)"

plant_skill() {
	local slug="$1" blurb="$2" body="$3"
	mkdir -p "$skills_root/$slug"
	{
		printf -- '---\n'
		printf 'name: %s\n' "$slug"
		printf 'description: %s\n' "$blurb"
		printf -- '---\n%s\n' "$body"
	} >"$skills_root/$slug/SKILL.md"
}
plant_skill alpha-skill "The first demo skill, for the smoke suite only" "Alpha body."
plant_skill beta-skill "The second demo skill, for the smoke suite only" "Beta body."

menu_app="env ZEROTH_PROJECT_CONFIG=0 ZEROTH_CONFIG_DIR=$cfg_home ZEROTH_CHECKPOINTS=0 ZEROTH_HISTORY_FILE=/dev/null ZEROTH_SKILLS_DIR=$skills_root ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN"
launch "$menu_sess" 90 32 "$menu_app"

# A partial token (`/skil`) should narrow the palette to /skills.
type_text "$menu_sess" "/skil"
sleep 0.4
palette="$(pane "$menu_sess")"
dump "the palette filtered to /skills" "$palette"
expect_has "$palette" -F "Browse skills and enable or disable each one" \
	"/skills does not appear in the slash-command palette"

keys "$menu_sess" Enter
sleep 0.6
opened="$(pane "$menu_sess")"
dump "the skills menu open" "$opened"

menu_marks=(
	"alpha-skill"
	"beta-skill"
	"(1/2)"
	"The first demo skill, for the smoke suite only"
	"Type to search · Space to toggle · Esc to cancel"
)
for mark in "${menu_marks[@]}"; do
	expect_has "$opened" -F "$mark" "the skills menu is missing '$mark'"
done
expect_has "$opened" -E "^  Skills *$" "the skills menu does not open on its title"
expect_has "$opened" -F "2 skills · 2 enabled" "the header's skill/enabled counts are wrong"
expect_has "$opened" -E "^  → alpha-skill +✔ enabled" \
	"the first row is not marked under the search prompt with its value in the value column"
expect_has "$opened" -E "^    \(1/2\)$" "the counter is not indented under the skill names"

# Enter toggles the highlighted row off and raises a confirmation toast.
keys "$menu_sess" Enter
sleep 0.6
toggled="$(pane "$menu_sess")"
dump "after Enter disabled the highlighted skill" "$toggled"
expect_has "$toggled" -E "alpha-skill +◯ disabled" "Enter did not flip alpha-skill to disabled"
expect_has "$toggled" -F "Skill alpha-skill: disabled" "the toggle has no toast confirmation above the box"
expect_has "$toggled" -E "beta-skill +✔ enabled" "the toggle changed a sibling row's value too"
expect_has "$toggled" -F "2 skills · 1 enabled" "the header count did not follow the toggle"

# The menu survives toggles; Esc returns to the composer.
keys "$menu_sess" Escape
sleep 0.5
closed="$(pane "$menu_sess")"
expect_lacks "$closed" -F "Space to toggle" "Esc did not close the skills menu"
expect_has "$closed" -F "dummy_model_name" "the composer (and its footer) did not come back"

tmux kill-session -t "$menu_sess" 2>/dev/null
dump "skills.json on disk" "$(cat "$cfg_home/skills.json" 2>/dev/null || echo "(no file)")"
if ! grep -qF "alpha-skill" "$cfg_home/skills.json" 2>/dev/null; then
	fail "the disabled skill was not written to skills.json"
fi

# A fresh process on the same config home must open with alpha-skill already off.
launch "$menu_sess" 90 32 "$menu_app"
type_text "$menu_sess" "/skills"
sleep 0.3
keys "$menu_sess" Enter
sleep 0.6
reopened="$(pane "$menu_sess")"
dump "a fresh process shows the persisted state" "$reopened"
expect_has "$reopened" -E "alpha-skill +◯ disabled" "the disabled skill did not survive a restart"
expect_has "$reopened" -E "beta-skill +✔ enabled" "the restart lost the ENABLED skill's state"
expect_has "$reopened" -F "2 skills · 1 enabled" "the restart's header miscounted the skills that are on"

tmux kill-session -t "$menu_sess" 2>/dev/null
rm -rf "$cfg_home" "$skills_root"
