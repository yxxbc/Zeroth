#!/usr/bin/env bash
# Phase 11 — `?` from an empty composer toggles the shortcuts band above the box, laid out to fit the terminal

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# The `?` overlay from docs/ui/shortcuts.md has three rules to pin down: an
# empty composer opens the shortcuts band over the input box, a second `?`
# takes it away, and a composer that already holds text simply gets the
# character. The band reshapes itself to the pane's width, so each width gets
# a session of its own further down.
main_sid="${S}_shortcuts"
launch "$main_sid" 80 24
type_text "$main_sid" "?"
open_80="$(wait_pane 3 "$main_sid" -F "ctrl+c to quit")"
dump "the shortcuts band open on an 80-column pane" "$open_80"

type_text "$main_sid" "?"
sleep 0.3
hidden_80="$(pane "$main_sid")"

type_text "$main_sid" "really?"
sleep 0.3
draft_80="$(pane "$main_sid")"
dump "after typing a draft containing '?'" "$draft_80"
tmux kill-session -t "$main_sid" 2>/dev/null

# The phrase "for commands" belongs to the band alone, so seeing it is the
# cheapest way to tell an open band from a closed one.
expect_has "$open_80" -F "for commands" "'?' with an empty composer did not open the shortcuts band"
# An 80-column pane lays the band out as three separate columns of six
# entries each, read top to bottom: the sigils and history, editing plus the
# running turn, then the views, modes and exits. The block is inset two
# columns like the footer it replaces, with three columns between entries,
# so the longest row lands on column 80.
expect_has "$open_80" -E '^  / for commands {13}shift\+enter for newline {3}ctrl\+o for transcript$' "the 80-column band's first row is not three columns, inset two, three apart"
expect_has "$open_80" -E '^  ↑ for input history {8}alt\+↑ to edit queue {7}esc to quit$' "the 80-column band does not read down its columns"
expect_has "$open_80" -E '^  ctrl\+r to search history {3}ctrl\+b to background {6}ctrl\+c to quit$' "the 80-column band's sixth row is not its last three entries"
expect_has "$open_80" -E '^  @ for file paths ' "the band does not list the @ file picker"
expect_lacks "$open_80" -E '^(/ for|\$ for|esc to|ctrl\+)' "a shortcuts row still starts flush against the edge"
expect_lacks "$hidden_80" -F "for commands" "a second '?' did not close the shortcuts band"
# Opening the overlay must not steal the footer's row from the session.
expect_has "$open_80" -F "dummy_model_name" "the session footer vanished while the shortcuts band is open"
expect_has "$hidden_80" -F "dummy_model_name ·" "the session footer is missing after the shortcuts band closed"
expect_has "$draft_80" -F "❯ really?" "'?' inside a draft was not typed as a literal character"
expect_lacks "$draft_80" -F "for commands" "typing a draft ending in '?' re-opened the shortcuts band"

# band_frame — open `?` in a freshly launched session, capture the band and
# close the session again. Sets band_frame to the frame that satisfied the
# open marker; the dump goes to the log like every other section's.
band_frame=""
show_band() { # SESSION COLS ROWS MARKER LOG-TITLE
	launch "$1" "$2" "$3"
	type_text "$1" "?"
	band_frame="$(wait_pane 3 "$1" -F "$4")"
	dump "$5" "$band_frame"
	tmux kill-session -t "$1" 2>/dev/null
}

# Extra width buys columns, not rows: a 120-column pane splits the band into
# four columns of five rows (5, 5, 4, 4 — the short columns sit bottom right)
# spaced six apart.
show_band "${S}_shortcuts_wide" 120 20 "ctrl+c to quit" "the shortcuts band on a 120-column pane"
expect_has "$band_frame" -E '^  / for commands {11}ctrl\+r to search history {6}alt\+↑ to edit queue {9}ctrl\+t to cycle thinking$' "the 120-column band's first row is not four columns six apart"
expect_has "$band_frame" -E '^  \$ for skills {13}ctrl\+w/u/k to kill text {7}ctrl\+d for llm context {6}ctrl\+c to quit$' "the 120-column band's fourth row does not end on the way out"
expect_has "$band_frame" -E '^  ↑ for input history {6}tab to queue next turn$' "the 120-column band's last row is not the first two columns' fifth entries"

# Below 53 columns the long labels no longer make two columns, so each one
# sheds its `for`/`to` and the band keeps two columns of nine rows. That is
# what stops the full eighteen-row list from crowding a streaming reply out
# of the strip (Phase 99 covers that failure directly).
show_band "${S}_shortcuts_terse" 50 24 "ctrl+c quit" "the shortcuts band on a 50-column pane"
expect_has "$band_frame" -E '^  / commands {17}tab queue next turn$' "the 50-column band's first row is not two terse columns"
expect_has "$band_frame" -E '^  ctrl\+w/u/k kill text {7}ctrl\+c quit$' "the 50-column band's ninth row is not its last two entries"
expect_lacks "$band_frame" -E '^  [/!@$] for ' "the 50-column band kept the full wording"

# Narrower than 46 and even the terse columns fail to fit: the band falls
# back to a single entry per row in full wording, each entry complete. A
# fixed second column used to slice the last word at the edge
# (`shift+tab for perm`); 30 rows leave room for all eighteen.
show_band "${S}_shortcuts_narrow" 40 30 "ctrl+c to quit" "the shortcuts band on a 40-column pane"
for narrow_entry in '/ for commands' '! for shell command' '@ for file paths' 'shift\+tab for permissions' 'ctrl\+w/u/k to kill text' 'ctrl\+b to background' 'ctrl\+c to quit'; do
	expect_has "$band_frame" -E "^  ${narrow_entry}\$" "the narrow band does not list '$narrow_entry' whole on a row of its own"
done
expect_lacks "$band_frame" -E 'for commands +[!s]' "the narrow band kept a second column and cut it at the edge"

# When the pane is too short to hold the band at all, the band takes only the
# rows the region can spare (the composer keeps its own) and closes with a
# tally of the entries left out, rather than silently clipping the bottom of
# the list — which is where the exit hint lives.
show_band "${S}_shortcuts_short" 40 10 "more" "the shortcuts band on a 40x10 pane"
expect_has "$band_frame" -E '^❯' "the short band squeezed the composer off the screen"
expect_has "$band_frame" -E '^  / for commands$' "the short band lost its first entry"
expect_has "$band_frame" -E '^  … \+12 more$' "the short band does not end on a count of the twelve entries it left out"
