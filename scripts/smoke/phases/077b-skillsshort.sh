#!/usr/bin/env bash
# Phase 77b — the `/skills` menu on a short terminal

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# The /skills page has a fixed height, so a terminal shorter than the page used
# to anchor it at the bottom and let the search line and the top of the list
# slide into scrollback — the row Enter would flip could end up off screen.
# On a short terminal the page now gives up its parts in an order: first the
# description and the counter, then the header. What stays is the search line,
# a three-row window bracketed by two overflow slots, and the hint line.
# Six planted skills give the window something to hide. The phase opens the
# menu on 14 rows (compact page, header still there), moves the highlight into
# the middle (both slots name their hidden rows), shrinks to 11 rows (now the
# header goes too), flips the highlighted skill, and grows to 30 rows, where
# the full page must be back.
PHASE77B="${S}_skillsshort"
menu_cfg="$(mktemp -d)"
menu_skills="$(mktemp -d)"

plant_skill() {
	local id="$1"
	mkdir -p "$menu_skills/$id-skill"
	cat >"$menu_skills/$id-skill/SKILL.md" <<SKILL
---
name: $id-skill
description: The $id demo skill, for the smoke suite only
---
Body.
SKILL
}
for skill_id in alpha bravo charlie delta echo foxtrot; do
	plant_skill "$skill_id"
done

menu_app="env ZEROTH_PROJECT_CONFIG=0 ZEROTH_CONFIG_DIR=$menu_cfg ZEROTH_CHECKPOINTS=0 ZEROTH_HISTORY_FILE=/dev/null ZEROTH_SKILLS_DIR=$menu_skills ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN"
launch "$PHASE77B" 90 14 "$menu_app"

screen() { tmux capture-pane -t "$PHASE77B" -p; }

tmux send-keys -t "$PHASE77B" -l "/skills"
sleep 0.3
tmux send-keys -t "$PHASE77B" Enter
sleep 0.6
compact="$(screen)"
dump "the menu on a 14-row terminal (compact page, header kept)" "$compact"

expect_has "$compact" -E "^  Skills *$" "the compact page drew no header title"
expect_has "$compact" -F "6 skills · 6 enabled" "the compact page's header lost its enabled count"
expect_has "$compact" -E '^  ❯ *$' "the compact page has no search line"
expect_has "$compact" -E "→ alpha-skill +✔ enabled" "the compact page does not highlight the first skill"
expect_has "$compact" -F "↓ 3 more below" "the compact page does not name the rows below its window"
expect_has "$compact" -F "Type to search · Space to toggle · Esc to cancel" "the compact page has no hint line"
expect_lacks "$compact" -F "The alpha demo skill" "the compact page still carries a description"
expect_lacks "$compact" -F "(1/6)" "the compact page still carries the position counter"
compact_rows="$(printf '%s\n' "$compact" | grep -cE '(✔|◯) (enabled|disabled)')"
if [ "$compact_rows" -ne 3 ]; then
	fail "the compact page drew $compact_rows skill rows instead of three"
fi

# ↓↓↓ pushes the highlight into the middle of the list; the window follows it
# and both overflow slots name what they are hiding.
tmux send-keys -t "$PHASE77B" Down Down Down
sleep 0.4
middle="$(screen)"
dump "after ↓↓↓ (the window rides the selection)" "$middle"
expect_has "$middle" -F "↑ 2 more above" "the middle window does not name the rows above it"
expect_has "$middle" -E "→ delta-skill +✔ enabled" "the highlight did not move with ↓"
expect_has "$middle" -F "↓ 1 more below" "the middle window does not name the row below it"

# 11 rows: the header is the next to go; the search line and the choices stay.
# (The headed compact page needs twelve rows, its frame padding excluded.)
tmux resize-window -t "$PHASE77B" -x 90 -y 11
sleep 0.6
short="$(screen)"
dump "an 11-row terminal (the header yields too)" "$short"
expect_lacks "$short" -E "^  Skills *$" "the header survived 11 rows"
expect_has "$short" -E '^  ❯ *$' "the search line did not survive 11 rows"
expect_has "$short" -E "→ delta-skill +✔ enabled" "the highlighted skill did not survive 11 rows"
expect_has "$short" -F "Type to search" "the hint did not survive 11 rows"

# Enter flips the highlighted row right there on the compact page.
tmux send-keys -t "$PHASE77B" Enter
sleep 0.5
toggled="$(screen)"
dump "Enter on the compact page" "$toggled"
expect_has "$toggled" -E "→ delta-skill +◯ disabled" "Enter did not flip the highlighted row on the compact page"

# Back to 30 rows: the full page, description and counter included, showing a
# five-row window around the highlighted skill.
tmux resize-window -t "$PHASE77B" -x 90 -y 30
sleep 0.6
tall="$(screen)"
dump "30 rows (the whole page again)" "$tall"
for wanted in "(4/6)" "The delta demo skill, for the smoke suite only" "6 skills · 5 enabled" \
	"bravo-skill" "foxtrot-skill"; do
	expect_has "$tall" -F -- "$wanted" "the full page is missing '$wanted'"
done
expect_lacks "$tall" -F "alpha-skill" "the full page lists a skill outside its five-row window"
expect_lacks "$tall" -F "more below" "the full page still names hidden rows"

tmux kill-session -t "$PHASE77B" 2>/dev/null
rm -rf "$menu_cfg" "$menu_skills"
