#!/usr/bin/env bash
# Phase 111b — the `/theme` picker

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# `/theme` (docs/ui/theme.md), end to end.
#
# The page itself: a title over a dim subtitle, the catalogue of themes with the
# `→` marker on the selection under the search line's `❯` (a ten-row window
# above an `(n/total)` counter), a five-swatch sample on every listed row, and
# the highlighted theme previewed on REAL cells — a user bubble, an Edit diff
# and a reply carrying a code line — under its own title and subtitle. Where
# the preview lives depends on the terminal: beside the list at 90 columns,
# stacked under it at 64, and dropped for a compact three-row list once the
# page no longer fits vertically. Moving the marker moves the preview and the
# caption with it.
#
# The switch: Enter persists `{config}/theme.json`, raises a toast, and
# triggers a PURGE REBUILD, so rows already in scrollback are recoloured —
# checked on the raw SGR bytes, where the banner's `/login` hint changes from
# Zeroth's cyan to Dracula's. A second process against the same config home
# then launches in the saved theme.
S111="${S}_theme"
cfg="$(mktemp -d)"
app="env ZEROTH_PROJECT_CONFIG=0 ZEROTH_CONFIG_DIR=$cfg ZEROTH_CHECKPOINTS=0 ZEROTH_SKILLS_DIR=$SMOKE_SKILLS ZEROTH_HISTORY_FILE=/dev/null ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN"

# The two accents as SGR truecolor parameters: Zeroth's cyan (#7FE9F5, the
# default) and Dracula's (#8BE9FD).
CYAN_DEFAULT="38;2;127;233;245"
CYAN_DRACULA="38;2;139;233;253"

# frame [capture opts] — the pane's text (or its escapes, with -e). The `${@+…}`
# form matters: an empty argument would be read as a target.
frame() { tmux capture-pane -t "$S111" -p ${@+"$@"}; }
# one_row_holds A B — true when a single row of the last capture holds both.
# count_rows PATTERN — how many rows of the last capture match.
one_row_holds() { frame | grep -F "$1" | grep -qF "$2"; }
count_rows() { frame | grep -cE "$1"; }
# expect_all TEXT… — every string is on the captured page.
expect_all() {
	local want
	for want in "$@"; do
		expect_has "$page" -F -- "$want" "the page is missing '$want'"
	done
}
# hint_has SGR — the banner's `/login` hint wears this truecolor.
hint_has() { frame -e | grep -F "/login" | grep -qF "$1"; }
# hint_dump — print the hint rows with escapes visible, for a failure.
hint_dump() { frame -e | grep -F "/login" | cat -v >&2; }

tmux new-session -d -s "$S111" -x 90 -y 34 "$app"
sleep 0.8
page="$(frame -e)"
echo "==== Phase 111: the banner hint wears the default theme's accent ===="
hint_has "$CYAN_DEFAULT" || {
	fail "the banner's /login hint is not in Zeroth's cyan accent at launch"
	hint_dump
}

tmux send-keys -t "$S111" -l "/theme"
sleep 0.4
page="$(frame)"
echo "==== Phase 111: the palette filtered to /theme ===="
printf '%s\n' "$page"
expect_has "$page" -F "Choose the colour theme" "/theme is missing from the slash-command palette"

tmux send-keys -t "$S111" Enter
sleep 0.5
page="$(frame)"
echo "==== Phase 111: the picker open (zeroth highlighted, the real-cell preview) ===="
printf '%s\n' "$page"
expect_all \
	"Select theme" "The interface's colours — applies in every directory" \
	"→ zeroth" "macchiato" "frappe" "latte" "onedark" "dracula" "nord" "gruvbox" "solarized" "monokai" "(1/11)" \
	"❯ Rename the greeting in greet.py" "● Edit(greet.py)" "Updated greet.py (+1 -1)" \
	'-    print("Hello, world")' '+    print(f"Hello, {name}")' "● Done — greet.py greets by name now:" \
	"Zeroth" "Brand cyan, violet and deep indigo (the default)" \
	"↑/↓ to navigate · Type to search · Enter to choose · Esc to cancel"

# Ten rows wear their five-swatch sample — that is the window's size.
[ "$(count_rows '^ *(→ )?[a-z]+ +●●●●●')" -eq 10 ] ||
	fail "the ten listed theme rows do not wear their swatches"
# Exactly one row wears the ✓: the session's theme, on the highlighted row.
[ "$(count_rows '✓')" -eq 1 ] && one_row_holds "→ zeroth" "✓" ||
	fail "the ✓ does not sit on the zeroth row alone"
# At 90 columns a theme row and the preview's Edit header share a terminal row.
one_row_holds "●●●●●" "● Edit(greet.py)" || fail "the preview is not beside the list at 90 columns"

# ↓ to macchiato: marker, preview and caption all follow.
tmux send-keys -t "$S111" Down
sleep 0.4
page="$(frame)"
echo "==== Phase 111: ↓ previews macchiato ===="
printf '%s\n' "$page"
expect_all "→ macchiato" "Catppuccin Macchiato" "The medium-dark flavour"

# 64 columns: the preview stacks under the list, its caption on rows of its
# own — and no single row carries both.
tmux resize-window -t "$S111" -x 64 -y 40
sleep 0.6
page="$(frame)"
echo "==== Phase 111: 64 columns stack the preview under the list ===="
printf '%s\n' "$page"
expect_all "→ macchiato" "● Edit(greet.py)"
one_row_holds "●●●●●" "● Edit(greet.py)" && fail "the preview stayed beside the list at 64 columns"
expect_has "$page" -E '^  Catppuccin Macchiato *$' "the stacked caption's title is not on a row of its own"

# Too short for the whole page: the compact one keeps the header, the search
# line, three theme rows and the hint on screen, and the preview yields.
# (Anchoring the page to the bottom instead kept only the preview and pushed
# the theme names into scrollback.)
tmux resize-window -t "$S111" -x 90 -y 14
sleep 0.6
page="$(frame)"
echo "==== Phase 111: a 14-row terminal keeps the theme choices on screen ===="
printf '%s\n' "$page"
expect_all "Select theme" "→ macchiato" "zeroth" "frappe" "↓ 8 more below" "↑/↓ to navigate · Type to search"
expect_has "$page" -E '^  ❯ *$' "the short page lost its search line"
expect_lacks "$page" -F "● Edit(greet.py)" "the short page still shows the preview"
[ "$(count_rows '●●●●●')" -eq 3 ] || fail "the short page does not show exactly three theme rows"

tmux resize-window -t "$S111" -x 90 -y 34
sleep 0.6
page="$(frame)"
one_row_holds "●●●●●" "● Edit(greet.py)" || {
	fail "the preview did not return beside the list back at 90 columns"
	printf '%s\n' "$page" >&2
}

# Typing narrows to dracula; Enter switches.
tmux send-keys -t "$S111" -l "drac"
sleep 0.3
page="$(frame)"
expect_has "$page" -F "→ dracula" "'drac' did not narrow the list to dracula"
expect_lacks "$page" -E '^ *(→ )?macchiato +●' "'drac' left other themes in the list"

tmux send-keys -t "$S111" Enter
sleep 0.8
page="$(frame)"
echo "==== Phase 111: after Enter — the toast, the recoloured banner ===="
printf '%s\n' "$page"
expect_has "$page" -F "Theme: dracula" "the switch was not confirmed with a toast"
grep -qF '"theme": "dracula"' "$cfg/theme.json" 2>/dev/null ||
	fail "theme.json was not written (or holds the wrong theme)"
# The purge rebuild recoloured the banner already on screen: Dracula's cyan in,
# Zeroth's sky out.
hint_has "$CYAN_DRACULA" || {
	fail "the banner hint was not recoloured into Dracula's accent"
	hint_dump
}
hint_has "$CYAN_DEFAULT" && fail "the banner hint still carries Zeroth's accent after the switch"
expect_has "$page" -F "dummy_model_name ·" "the composer and footer did not come back after the switch"

submit "$S111" "/quit"
sleep 0.6
tmux kill-session -t "$S111" 2>/dev/null

# The persistence half: a fresh process on the same config home starts in
# Dracula — the hint is cyan before any key — and opens the picker seated on
# dracula wearing the ✓.
tmux new-session -d -s "$S111" -x 90 -y 34 "$app"
sleep 0.8
hint_has "$CYAN_DRACULA" || {
	fail "a fresh launch did not paint the banner in the saved theme"
	hint_dump
}
tmux send-keys -t "$S111" -l "/theme"
sleep 0.3
tmux send-keys -t "$S111" Enter
sleep 0.5
page="$(frame)"
echo "==== Phase 111: a fresh launch keeps the saved theme ===="
printf '%s\n' "$page"
expect_has "$page" -F "→ dracula" "the saved theme did not seat the highlight on dracula after a relaunch"
one_row_holds "→ dracula" "✓" || fail "the saved theme does not wear the ✓ after a relaunch"

tmux kill-session -t "$S111" 2>/dev/null
rm -rf "$cfg"
