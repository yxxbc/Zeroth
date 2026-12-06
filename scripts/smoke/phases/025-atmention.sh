#!/usr/bin/env bash
# Phase 25 — `@` file-path mentions

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# The `@` file picker (docs/input/file-search.md). A `@query` in the composer
# opens a picker under the box with the workspace files that fuzzy-match the
# query, produced by a background walk-and-rank worker. Rows are columned —
# `→ name  parent/  File|Dir` — five at a time over a `(n/total)` counter that
# counts every match, with the highlight on the middle row. Enter drops the
# highlighted path into the composer in place of the `@token`. The worker runs
# per query, so a file created after startup still shows up. The session runs
# in a temp directory with a known tree, which keeps the match set predictable.
AT_SESSION="${S}_atmention"
tree="$(mktemp -d)"
mkdir -p "$tree/subdir"
: >"$tree/alpha_smoke.txt"
: >"$tree/readme_notes.md"
: >"$tree/subdir/beta_smoke.txt"

# Twelve `pick_NN.txt` files that only `@pick_` matches, one score and one
# length apiece, so their ranking is purely by name (pick_01 … pick_12). That
# is more than the best-eight cap the worker used to apply.
for slot in 01 02 03 04 05 06 07 08 09 10 11 12; do
	: >"$tree/pick_$slot.txt"
done

# The session starts inside $tree, so the binary has to be named absolutely
# (the shared $APP is relative to the checkout).
at_app="env $CFG_ENV ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN_ABS"
launch -c "$tree" "$AT_SESSION" 80 24 "$at_app"

send() { tmux send-keys -t "$AT_SESSION" "$@"; }
snap() { pane "$AT_SESSION"; }

# The visible entries in listing order, one space-separated line.
entry_order() {
	printf '%s\n' "$1" | grep -E '^(→ |  )[^ ]+ +[^ ]+ +(File|Dir)$' |
		sed -E 's/^(→ |  )([^ ]+) .*/\2/' | tr '\n' ' '
}

# A bare `@` reads like a directory listing: the cwd's own entries first, the
# directory ahead of the files, the nested file last — sixteen entries opening
# on subdir/ and ending on beta_smoke.txt.
send -l "@"
bare_open="$(wait_pane 3 "$AT_SESSION" -E '^  \(1/16\)$')"
dump "a bare @ lists the workspace" "$bare_open"

send Up
bare_wrapped="$(wait_pane 3 "$AT_SESSION" -E '^  \(16/16\)$')"
dump "a bare @ wrapped to its last entry" "$bare_wrapped"

# Esc closes the picker; Backspace removes the lone `@` on its own, sent apart
# so the app never sees the pair as one Alt+Backspace.
send Escape
sleep 0.2
send BSpace
sleep 0.3

send -l "see @alpha"
picker_open="$(wait_pane 3 "$AT_SESSION" -F "alpha_smoke.txt")"
dump "@ file picker open" "$picker_open"

# Enter accepts the highlighted file: the `@alpha` token becomes its path plus
# a trailing space.
send Enter
sleep 0.3
composer="$(snap)"
dump "the path inserted into the composer" "$composer"

# A file made after startup (as the agent would when asked) must be findable
# by a later search: the worker re-walks the cwd per query instead of serving
# a list cached at launch.
: >"$tree/gamma_new.txt"
send -l " @gamma"
fresh_picker="$(wait_pane 3 "$AT_SESSION" -F "gamma_new.txt")"
dump "@ picker lists a file created after startup" "$fresh_picker"

# Every match is sent back now, five at a time over a counter covering all
# twelve. ↓↓ walks the highlight to the middle row while the list scrolls; ↑
# from the first wraps all the way to the twelfth.
send -l " @pick_"
many_open="$(wait_pane 3 "$AT_SESSION" -E '^  \(1/12\)$')"
dump "@ picker over twelve matches" "$many_open"

send Down Down Down
centered="$(wait_pane 3 "$AT_SESSION" -E '^  \(4/12\)$')"
dump "@ picker with its highlight centered" "$centered"

send Up Up Up Up
wrapped="$(wait_pane 3 "$AT_SESSION" -E '^  \(12/12\)$')"
dump "@ picker wrapped to its last match" "$wrapped"

tmux kill-session -t "$AT_SESSION" 2>/dev/null
rm -rf "$tree"

# The matching file is listed above the box while the picker is open…
expect_has "$picker_open" -F "alpha_smoke.txt" "typing '@alpha' listed no matching file in the picker"
# …and the picker floats, leaving the footer on its row.
expect_has "$picker_open" -F "dummy_model_name" "the footer vanished while the picker was open"

expect_has "$composer" -F "❯ see alpha_smoke.txt" "Enter did not insert the highlighted path (expected '❯ see alpha_smoke.txt')"
expect_has "$composer" -F "dummy_model_name ·" "the footer did not return after the picker accepted a file"

# The columned layout: marker, name, the `./` parent column, the kind label.
expect_has "$picker_open" -E "→ alpha_smoke\.txt +\./ +File" "the picker row is not the columned '→ name  ./  File' layout"

expect_has "$fresh_picker" -F "gamma_new.txt" "a file created after startup never appeared (stale startup index)"

# Every match, five rows at a time, over a counter that counts all of them.
pick_cells() {
	printf '%s\n' "$1" | grep -E '^(→ |  )pick_[0-9]+\.txt +\./ +File' || true
}
expect_eq "$(pick_cells "$many_open" | wc -l | tr -d ' ')" "5" "the picker shows a number of its twelve matches other than five"
expect_has "$many_open" -E '^→ pick_01\.txt ' "the picker does not open on its best match"
expect_lacks "$many_open" -F "pick_06.txt" "the picker's five-row window shows a sixth match"
expect_has "$many_open" -E '^  \(1/12\)$' "the picker's counter does not cover all twelve matches"

# Centered: ↓↓↓ puts pick_04 on the middle row and scrolls pick_01 away.
expect_has "$(pick_cells "$centered" | sed -n 3p)" -E '^→ pick_04\.txt ' "the picker's highlight is not on the middle row"
expect_has "$(pick_cells "$centered" | sed -n 1p)" -E '^  pick_02\.txt ' "the picker's window did not scroll to keep the highlight centered"
expect_lacks "$centered" -F "pick_01.txt" "the picker still shows its first match with the highlight past the middle"

# Wrapped: the twelfth match is reachable and sits flush with the window's
# bottom.
expect_has "$(pick_cells "$wrapped" | sed -n 5p)" -E '^→ pick_12\.txt ' "↑ from the first match did not wrap to the twelfth"
expect_lacks "$wrapped" -F "pick_07.txt" "the picker's window did not follow the highlight to the end of the list"

# A bare `@`: the cwd's own entries first, the directory before the files,
# instead of shortest-path-first mixing the levels.
expect_eq "$(entry_order "$bare_open")" "subdir alpha_smoke.txt pick_01.txt pick_02.txt pick_03.txt " \
	"a bare @ does not open on the cwd's own entries with the directory first"
expect_has "$bare_wrapped" -E '^→ beta_smoke\.txt +subdir/ +File$' "a bare @ does not end on the nested file"
