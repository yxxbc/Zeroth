#!/usr/bin/env bash
# Phase 67 — the `/settings` MENU

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# `/settings` exposes the per-session knobs that used to require environment
# variables before launch. It reuses the `/model` picker's inline frame: a
# searchable list whose rows cycle on Enter or Space. This phase walks the
# whole loop — palette entry, opening frame and value column, a search past the
# five-row window, cycling a value, the confirmation toast, closing back to the
# composer — and then starts a second process on the same config home to prove
# the change was persisted.
settings_a="${S}_settings"
settings_home="$(mktemp -d "$SMOKE_TMP/settings.XXXXXX")"
settings_app="env ZEROTH_PROJECT_CONFIG=0 ZEROTH_CONFIG_DIR=$settings_home ZEROTH_CHECKPOINTS=0 ZEROTH_HISTORY_FILE=/dev/null ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN"
launch "$settings_a" 90 30 "$settings_app"

# A bare `/set` token filters the palette down to the command.
type_text "$settings_a" "/set"
palette_frame="$(wait_pane 5 "$settings_a" -F "Open settings menu")"
dump "palette filtered to /settings" "$palette_frame"
expect_has "$palette_frame" -F "Open settings menu" "/settings never appeared in the slash palette"
keys "$settings_a" Enter
menu_open="$(wait_pane 5 "$settings_a" -F "Type to search · Enter/Space to change · Esc to cancel")"
dump "settings menu, freshly opened" "$menu_open"
# Only rows guaranteed to sit in the opening window: the list is capped at
# SETTINGS_MENU_MAX_ROWS (five) and scrolls with the selection, so later rows
# are deliberately represented by the search check that follows rather than a
# fixed expectation that every future knob would break.
while IFS= read -r wanted; do
	expect_has "$menu_open" -F "$wanted" "opening settings frame lacks '$wanted'"
done <<'ROWS'
Settings
Changes take effect at once and persist across sessions
Hide thinking
Image width
Show images
Type to search · Enter/Space to change · Esc to cancel
ROWS
expect_lacks "$menu_open" -F "Error retry" "the opening window showed a row beyond its five-row cap"

# A row outside the window is still found through search.
type_text "$settings_a" "max tool"
found_tail="$(wait_pane 5 "$settings_a" -F "Max tool calls")"
dump "settings search: 'max tool'" "$found_tail"
expect_has "$found_tail" -F "Max tool calls" "a setting below the window could not be reached by search"

# Reset the query before the next search.
for _ in 1 2 3 4 5 6 7 8; do keys "$settings_a" BSpace; done
sleep 0.4
expect_has "$menu_open" -E "^  → Hide thinking +false" "the first row is not selected/shown with its value in the value column"
# Assert the counter's shape, not its total: new knobs must not break this
# phase, only their own phase.
expect_has "$menu_open" -E "\(1/[0-9]+\)" "the (n/total) position counter never appeared"

type_text "$settings_a" "retry"
search_retry="$(wait_pane 5 "$settings_a" -F "(1/1)")"
dump "settings search: 'retry'" "$search_retry"
expect_has "$search_retry" -F "(1/1)" "searching 'retry' did not reduce the list to one row"
expect_lacks "$search_retry" -F "Hide thinking" "non-matching rows survived the search"
keys "$settings_a" Enter
cycled="$(wait_pane 5 "$settings_a" -E "Error retry +5")"
dump "after Enter cycled Error retry" "$cycled"
expect_has "$cycled" -E "Error retry +5" "Enter did not move Error retry from 3 to 5"

# First Esc clears the query; the second closes the menu.
keys "$settings_a" Escape
sleep 0.3
keys "$settings_a" Escape
closed="$(wait_pane 5 "$settings_a" -F "Error retry: 5")"
dump "back at the composer with the confirmation toast" "$closed"
expect_lacks "$closed" -F "Enter/Space to change" "the settings menu stayed open after Esc"
expect_has "$closed" -F "Error retry: 5" "closing did not toast the new value"
expect_has "$closed" -F "❯" "the composer did not return"
type_text "$settings_a" "/quit"
keys "$settings_a" Enter
sleep 0.6
tmux kill-session -t "$settings_a" 2>/dev/null

# Persistence: only the touched key may be recorded, and a fresh process must
# open the menu already showing the new value.
settings_json="$settings_home/settings.json"
if [ ! -f "$settings_json" ]; then
	fail "the config home has no settings.json"
elif ! grep -q '"error_retry": *5' "$settings_json"; then
	echo "==== Phase 67: settings.json ===="
	cat "$settings_json"
	fail "settings.json does not carry the changed error_retry"
elif grep -q 'hide_thinking\|auto_compact' "$settings_json"; then
	echo "==== Phase 67: settings.json ===="
	cat "$settings_json"
	fail "settings.json persisted untouched defaults (only user changes belong there)"
fi

settings_b="${S}_settings2"
launch "$settings_b" 90 30 "$settings_app"
type_text "$settings_b" "/settings"
wait_for 5 "$settings_b" -F "Open settings menu" || fail "the palette did not offer /settings in the second process"
keys "$settings_b" Enter
wait_for 5 "$settings_b" -F "Type to search" || fail "the settings menu did not open in the second process"
# Error retry is below the opening window; reach it the way a user would.
type_text "$settings_b" "retry"
restored="$(wait_pane 5 "$settings_b" -E "Error retry +5")"
dump "second process reads the persisted value" "$restored"
expect_has "$restored" -E "Error retry +5" "the saved setting was lost across a restart"
tmux kill-session -t "$settings_b" 2>/dev/null
rm -rf "$settings_home"
