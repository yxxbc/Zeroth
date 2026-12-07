#!/usr/bin/env bash
# Phase 146 — collapsed read/search groups, and Verbose output unfolding them

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# The read/search group (docs/ui/tool-groups.md), in the DEFAULT view. Every
# other phase exports ZEROTH_VERBOSE=1 so each call keeps its own cell; this one
# drops it, so a run of listings, searches and reads is one cell. The offline
# `explore` demo lists the folder, thinks, then searches and reads in one
# parallel round, thinks again, then runs the script — the first call that is no
# read, and therefore the one that closes the group.
#
# What that must look like, top to bottom:
#
#   live    the group's cell stays open through the thought between the rounds
#           — `Listing 1 directory… (ctrl+o to expand)` over `⎿  $ ls -la`. The
#           thought itself opens no `● Thinking…` block; the status line's
#           "Thinking for Ns" clause is the only sign of it, and nothing it says
#           streams into the strip while the group is open.
#   joining the parallel round's three calls take the `⎿` hint row ONE AFTER
#           ANOTHER — search, then file, then README — each held long enough to
#           read, never jumping to the last.
#   settled one line above the script's own cell:
#           `Ran 1 search, read 2 files, listed 1 directory (ctrl+o to expand)`,
#           with no cell for any read, no `Thought for` line for either thought,
#           and no bullet (a settled line starts at the edge, like the turn
#           summary).
#   Ctrl+O  every call whole, and both thoughts' text.
#   resize  the rebuild from history folds the WHOLE finished turn into one line
#           (`⎿ Ran N tools · …`, docs/ui/redesign.md §1.3.4) — the scrollback
#           committed live keeps the group line (inline commits are immutable);
#           the rebuild is the canonical shape, and Ctrl+O still expands it.
#   /settings → Verbose output → true rebuilds with a cell per call, keeps both
#           thoughts in their places, and persists the row to settings.json.
#   mid-run turned back OFF during a second run, the listing already committed as
#           a cell becomes the open group, so the run still ends as one line
#           rather than one line for the listing and another for the reads.
S146="${S}_toolgroups"
GROUP="Ran 1 search, read 2 files, listed 1 directory (ctrl+o to expand)"
# This phase's app string is the shared one with ZEROTH_VERBOSE taken out.
app="env ${CFG_ENV_NOHIST/ ZEROTH_VERBOSE=1/} ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN"
case "$app" in
*ZEROTH_VERBOSE*) fail "the launch string still sets ZEROTH_VERBOSE: $app" ;;
esac

# The three per-call cells that must NOT survive the group, and the calls a
# transcript does show.
GROUPED=("✓ Bash(ls -la)" "✓ Read(about.py)" '✓ Search "card()" · .' "✓ Bash(head -n 20 README.md)")
CALLS=("Bash(ls -la)" "Read(about.py)" 'Search "card()" · .' "Bash(head -n 20 README.md)" "Bash(python3 about.py)")
THOUGHTS=("One script and a README." "card() builds the line, and the README says to run it.")

# occurrences CONTENT LITERAL — how many rows hold it.
occurrences() { grep -cF "$2" <<<"$1"; }
# rows_matching CONTENT ERE — how many rows match.
rows_matching() { grep -cE "$2" <<<"$1"; }
# row_of CONTENT LITERAL — the 1-based row of its first occurrence, or empty.
row_of() { grep -nF "$2" <<<"$1" | head -1 | cut -d: -f1; }
# expect_once CONTENT LITERAL MESSAGE — exactly one row holds it.
expect_once() {
	local seen
	seen="$(occurrences "$1" "$2")"
	[ "$seen" = 1 ] || fail "$3 (saw $seen)"
}
# expect_absent CONTENT LITERAL MESSAGE
expect_absent() {
	expect_lacks "$1" -F "$2" "$3"
}
# expect_present CONTENT LITERAL MESSAGE
expect_present() {
	expect_has "$1" -F "$2" "$3"
}
# in_order CONTENT FIRST SECOND MESSAGE — both rows exist and FIRST comes first.
in_order() {
	local a b
	a="$(row_of "$1" "$2")"
	b="$(row_of "$1" "$3")"
	if [ -z "$a" ] || [ -z "$b" ] || [ "$a" -ge "$b" ]; then
		fail "$4 (rows ${a:-none}, ${b:-none})"
	fi
}

launch "$S146" 100 44 "env -u ZEROTH_VERBOSE ${app#env }"
submit "$S146" "explore the project for me"

# --- live: the open group, caught inside the thought between the rounds ------
live="$(wait_pane 15 "$S146" -E "· Thinking for [1-9]")" ||
	fail "the explore demo never reached its thought between the rounds"
dump "captured pane (the open group while the model thinks)" "$live"
expect_present "$live" "Listing 1 directory… (ctrl+o to expand)" "the open group's live cell is not up while the model thinks"
expect_present "$live" '  ⎿  $ ls -la' "the live group cell does not name the command it ran"
expect_absent "$live" "Bash(ls -la)" "the listing got a cell of its own"
expect_absent "$live" "Thinking…" "a thinking block opened under the open group"
expect_absent "$live" "${THOUGHTS[0]}" "the thought streamed into the strip while the group was open"

# --- the parallel round joins, and its values take the hint row in turn -----
grown="$(wait_pane 15 "$S146" -F "Running 1 search, reading 2 files, listing 1 directory…")" ||
	fail "the parallel round's search and reads never joined the open group"
dump "captured pane (the group after the parallel round)" "$grown"

wait_for 10 "$S146" -F "  ⎿  \$ grep -rn 'card()' ." ||
	fail "the parallel round's first call (the search) never took the hint row"
stepped="$(wait_pane 5 "$S146" -F "  ⎿  about.py")" ||
	fail "the hint row skipped the parallel round's second call (the read of about.py)"
dump "captured pane (the hint row on the round's second call)" "$stepped"
expect_absent "$stepped" "  ⎿  \$ head -n 20 README.md" "the hint row showed two calls at once"
wait_for 5 "$S146" -F "  ⎿  \$ head -n 20 README.md" ||
	fail "the hint row never reached the parallel round's last call (the README)"

# --- settled: one line, then the call that closed the group ------------------
wait_summaries 25 "$S146" 1 >/dev/null || fail "the explore demo never finished"
settled="$(pane "$S146" -S -400)"
dump "captured pane + scrollback (the group closed by the script run)" "$settled"
expect_once "$settled" "$GROUP" "the closed group is not exactly one settled line"
for cell in "${GROUPED[@]}"; do
	expect_absent "$settled" "$cell" "a read inside the group kept a cell of its own: $cell"
done
expect_absent "$settled" "Listing 1 directory" "the open group's live cell was left behind in scrollback"
[ "$(rows_matching "$settled" "^ *Thought for [0-9]+s")" = 0 ] ||
	fail "a thought the model had while the group was open shows in the conversation"
expect_present "$settled" "Bash(python3 about.py)" "the script run lost its own cell"
in_order "$settled" "$GROUP" "Bash(python3 about.py)" "the group's line and the call that closed it are out of order"
expect_absent "$settled" "● $GROUP" "the settled group line kept a bullet"
expect_once "$settled" "$GROUP" "the settled group line is not at the edge, where the turn summary starts"

# --- Ctrl+O: every call whole, and both thoughts -----------------------------
keys "$S146" C-o
wait_for 5 "$S146" -F "Transcript" || fail "Ctrl+O did not open the transcript"
keys "$S146" Home
sleep 0.4
top="$(pane "$S146")"
keys "$S146" End
sleep 0.4
bottom="$(pane "$S146")"
dump "the transcript, top" "$top"
dump "the transcript, bottom" "$bottom"
transcript="$top
$bottom"
for cell in "${CALLS[@]}"; do
	expect_present "$transcript" "$cell" "Ctrl+O does not expand $cell"
done
for text in "${THOUGHTS[@]}"; do
	expect_present "$transcript" "$text" "Ctrl+O does not show the thought: $text"
done
keys "$S146" q
wait_for 5 "$S146" -E '^❯' || fail "q did not close the transcript"

# --- resize: the rebuild folds the finished turn into one line ---------------
tmux resize-window -t "$S146" -x 90 -y 44
sleep 1.0
resized="$(pane "$S146" -S -400)"
dump "captured pane + scrollback (after a resize rebuild)" "$resized"
expect_once "$resized" "Ran 5 tools" "the resize rebuild did not paint the finished turn as its one line"
expect_present "$resized" "ctrl+o to expand" "the collapsed turn lost its expand hint"
expect_absent "$resized" "Read(about.py)" "the resize rebuild unfolded the group"
expect_absent "$resized" "Ran 1 search, read 2 files" "the resize rebuild kept the group line beside the turn line"

# --- /settings → Verbose output → true --------------------------------------
type_text "$S146" "/settings"
sleep 0.3
keys "$S146" Enter
wait_for 3 "$S146" -F "Type to search" || fail "/settings did not open"
type_text "$S146" "verbose"
menu="$(wait_pane 3 "$S146" -E "→ Verbose output +false")" ||
	fail "the Verbose output row does not read false in a session that never set it"
dump "/settings filtered to the Verbose output row" "$menu"
keys "$S146" Enter
wait_for 3 "$S146" -F "Verbose output: true" || fail "no 'Verbose output: true' toast after Enter"
keys "$S146" Escape
sleep 0.3
keys "$S146" Escape
sleep 1.0
verbose="$(pane "$S146" -S -400)"
dump "captured pane + scrollback (Verbose output on)" "$verbose"
for cell in "${CALLS[@]}"; do
	expect_present "$verbose" "$cell" "Verbose output did not give $cell its own cell back"
done
expect_absent "$verbose" "$GROUP" "Verbose output left the collapsed line on screen"
# Unfolded, the group is a tree: a thought from inside it is a child row, indented
# two columns, so the anchor has to allow leading space.
[ "$(rows_matching "$verbose" "^[[:space:]]*Thought for [0-9]+s")" = 2 ] ||
	fail "Verbose output lost a thought"
in_order "$verbose" "$(grep -m1 -E '^[[:space:]]*Thought for [0-9]+s' <<<"$verbose")" \
	"$(grep -F 'Search "card()" · .' <<<"$verbose" | tail -1)" \
	"Verbose output did not put the thought between the rounds back above the search"
wait_file 5 "$SMOKE_CFG/settings.json" -E '"verbose": *true' ||
	fail "the Verbose output row did not persist to settings.json: $(cat "$SMOKE_CFG/settings.json" 2>/dev/null)"

keys "$S146" C-c
wait_gone 10 "$S146" || fail "the app did not quit on Ctrl+C"

# --- Verbose output turned OFF while a turn runs ----------------------------
# (docs/ui/tool-groups.md, *Verbose output*.) The listing has already committed
# as a cell; the rebuild the row triggers must hold it as the open group so the
# reads after it can still join.
S146B="${S}_toolgroups_midturn"
launch "$S146B" 100 44 "env ${CFG_ENV_NOHIST} ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN"
submit "$S146B" "explore the project for me"
wait_for 15 "$S146B" -F "Thinking…" || fail "the second run never reached its thought between the rounds"
expect_present "$(pane "$S146B")" "Bash(ls -la)" "Verbose output on did not give the listing its own cell"
type_text "$S146B" "/settings"
sleep 0.3
keys "$S146B" Enter
wait_for 3 "$S146B" -F "Type to search" || fail "/settings did not open mid-turn"
type_text "$S146B" "verbose"
wait_pane 3 "$S146B" -E "→ Verbose output +true" >/dev/null ||
	fail "the Verbose output row does not read true in a verbose session"
keys "$S146B" Enter
wait_for 3 "$S146B" -F "Verbose output: false" || fail "no 'Verbose output: false' toast after Enter"
# The first Esc clears the query, the second closes the menu; neither reaches
# the running turn.
keys "$S146B" Escape
sleep 0.3
keys "$S146B" Escape
wait_summaries 25 "$S146B" 1 >/dev/null || fail "the explore demo never finished after the switch"
midturn="$(pane "$S146B" -S -400)"
dump "captured pane + scrollback (Verbose output turned off mid-turn)" "$midturn"
expect_absent "$midturn" "Conversation interrupted" "closing /settings interrupted the turn"
expect_once "$midturn" "$GROUP" "the run did not end as one line covering the listing from before the switch"
expect_absent "$midturn" "Listed 1 directory (ctrl+o" "the listing from before the switch settled as a line of its own"
expect_absent "$midturn" "Bash(ls -la)" "the listing kept the cell it had before the switch"

keys "$S146B" C-c
wait_gone 10 "$S146B" || fail "the app did not quit on Ctrl+C"
