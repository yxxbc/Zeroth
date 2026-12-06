#!/usr/bin/env bash
# Phase 79 — the `$` SKILL PICKER

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Typing `$` in the composer opens the skill band (docs/input/skill-mentions.md).
# It lists what discovery found — name column, description column — five rows at
# a time under an `(n/total)` counter, with the highlight riding the middle row
# as ↑/↓ scroll it, exactly like the `/` palette's window. Typing narrows on the
# name; Tab completes the mention in place (`$alpha-skill `, sigil kept) and
# hands the footer back. A submitted turn that carries a mention then plays the
# skill load: offline the dummy answers with the skills demo, on a live model the
# Skill tool's description is what makes it call `skill`.
S79="${S}_skillmention"
skills_root="$(mktemp -d)"
config_home="$(mktemp -d)"

# Seven skills: alpha and beta carry the real descriptions the checks look for,
# charlie…golf only have to fill the band past its five rows. Discovery sorts by
# folder name, so the first two open the list and golf-skill closes it.
mkdir -p "$skills_root/alpha-skill" "$skills_root/beta-skill"
printf -- '---\nname: alpha-skill\ndescription: The first demo skill, for the smoke suite only\n---\nAlpha body.\n' >"$skills_root/alpha-skill/SKILL.md"
printf -- '---\nname: beta-skill\ndescription: The second demo skill, for the smoke suite only\n---\nBeta body.\n' >"$skills_root/beta-skill/SKILL.md"
for filler in charlie delta echo foxtrot golf; do
	mkdir -p "$skills_root/$filler-skill"
	printf -- '---\nname: %s-skill\ndescription: Fills the band past its window, for the smoke suite only\n---\nFiller body.\n' \
		"$filler" >"$skills_root/$filler-skill/SKILL.md"
done

# The band's rows: a marker (or its inset), a name, then the description column.
band_rows() { printf '%s\n' "$1" | grep -E '^(→ |  )[a-z]+-skill +[A-Z]' || true; }
band_count() { band_rows "$1" | wc -l | tr -d ' '; }
# The counter reads `n/total`; empty when the band is closed.
band_counter() { printf '%s\n' "$1" | sed -nE 's/^  \(([0-9]+)\/([0-9]+)\)$/\1\/\2/p' | tail -1; }
# The k-th row of the band, by position.
band_row() { band_rows "$1" | sed -n "${2}p"; }

launch "$S79" 90 32 "env ZEROTH_PROJECT_CONFIG=0 ZEROTH_CONFIG_DIR=$config_home ZEROTH_CHECKPOINTS=0 ZEROTH_HISTORY_FILE=/dev/null ZEROTH_SKILLS_DIR=$skills_root ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN"

# A bare `$` lists discovery's findings with their descriptions.
tmux send-keys -t "$S79" -l '$'
sleep 0.4
band_open="$(tmux capture-pane -t "$S79" -p)"
dump "the band on a bare \$" "$band_open"
for want in "alpha-skill" "The first demo skill" "beta-skill" "The second demo skill"; do
	expect_has "$band_open" -F "$want" "the \$ band is missing '$want'"
done
[ "$(band_count "$band_open")" = 5 ] ||
	fail "the \$ band lists $(band_count "$band_open") skills, not the five it is capped at"
expect_lacks "$band_open" -F "golf-skill" "the \$ band shows its seventh skill in its first window"
expect_eq "$(band_counter "$band_open")" "1/7" "the \$ band's counter on a bare \$"

# ↑ from the first entry wraps to the last: the window follows the highlight,
# the leading skills scroll out, and the counter reads the last of them all.
tmux send-keys -t "$S79" Up
sleep 0.4
band_wrapped="$(tmux capture-pane -t "$S79" -p)"
dump "the band wrapped to its last skill" "$band_wrapped"
expect_has "$band_wrapped" -E '^→ golf-skill ' "↑ from the first skill did not wrap the highlight to the last"
expect_lacks "$band_wrapped" -F "alpha-skill" "the \$ band's window did not follow the highlight to the last skill"
expect_eq "$(band_counter "$band_wrapped")" "7/7" "the \$ band's counter after wrapping to the last skill"

# ↓ wraps back to the first, and three more steps park the highlight on the
# middle row — the palette's window. The list scrolls under it: alpha-skill
# leaves the top, foxtrot-skill arrives below. (An edge-pinned window would
# keep alpha-skill on screen and the arrow on the fourth row.)
tmux send-keys -t "$S79" Down
wait_for 3 "$S79" -E '^  \(1/7\)$' || fail "↓ from the last skill did not wrap the \$ band back to the first"
tmux send-keys -t "$S79" Down Down Down
band_centered="$(wait_pane 3 "$S79" -E '^  \(4/7\)$')"
dump "the band with its highlight centered" "$band_centered"
expect_has "$(band_row "$band_centered" 3)" -E '^→ delta-skill ' "the \$ band's highlight is not on its middle row"
expect_has "$(band_row "$band_centered" 1)" -E '^  beta-skill ' "the \$ band's window did not scroll to keep its highlight centered"
expect_lacks "$band_centered" -F "alpha-skill" "the \$ band kept its first skill in view with the highlight past the middle"
expect_has "$band_centered" -E '^  foxtrot-skill ' "the \$ band did not scroll the next skill in under its centered highlight"

# Typing narrows on the name…
tmux send-keys -t "$S79" -l "alp"
sleep 0.4
band_narrow="$(tmux capture-pane -t "$S79" -p)"
dump "the band narrowed to \$alp" "$band_narrow"
expect_has "$band_narrow" -F "alpha-skill" "the narrowed band lost the match"
expect_lacks "$band_narrow" -F "beta-skill" "'alp' still lists beta-skill"
expect_eq "$(band_counter "$band_narrow")" "1/1" "the narrowed \$ band's counter"

# …and Tab completes the mention in place, sigil kept, so typing can continue.
tmux send-keys -t "$S79" Tab
sleep 0.4
band_done="$(tmux capture-pane -t "$S79" -p)"
dump "the completed mention" "$band_done"
expect_has "$band_done" -F '❯ $alpha-skill' "Tab did not complete the mention into the composer"
expect_has "$band_done" -F "dummy_model_name" "the footer did not come back after the band closed"

# A submitted mention plays the skill load — the dummy's skills demo answers it
# with the cell (never the body), just like a live model calling `skill`.
submit "$S79" "load it please"
wait_for 24 "$S79" -S -80 -- -E "$SUMMARY_RE"
mention_turn="$(tmux capture-pane -t "$S79" -p -S -80)"
dump "the submitted mention's turn" "$mention_turn"
expect_has "$mention_turn" -E "Skill\(dataviz\)" "the submitted mention played no skill load"
expect_has "$mention_turn" -F "Successfully loaded skill" "the skill cell is missing its loaded row"

tmux kill-session -t "$S79" 2>/dev/null
rm -rf "$config_home" "$skills_root"
