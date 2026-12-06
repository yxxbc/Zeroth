#!/usr/bin/env bash
# Phase 125 — the spinner tip

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# The spinner tip (docs/ui/tips.md) appears only after a turn has been running
# for a while: for the first seconds the status line stands alone, then a dim
# `⎿  Tip: …` row settles directly below it, with the status slot's blank gap
# under that. It belongs to the turn and disappears with it — it must never
# become a scrollback row. Consecutive turns advance through the catalog, and
# the position is persisted per user in tips.json, so a relaunch resumes the
# walk. `/settings` → Show tips switches the row off and writes that to
# tips.json, never settings.json. ZEROTH_TIPS seeds the row for one run either
# way and is never persisted.
#
# lib.sh exports ZEROTH_TIPS=0, so these launches explicitly unset it and let
# tips.json decide. The stub holds each turn still for a long pre-stream pause
# (6 s), which keeps the strip quiet long enough to read; Esc then undoes the
# turn (nothing has streamed yet, docs/input/interrupt.md) rather than waiting
# for a reply. One turn is allowed to run to its summary, exercising the
# commit path.
tip_sess="${S}_tips"
tips_env="env -u ZEROTH_TIPS ZEROTH_CONFIG_DIR=$SMOKE_CFG ZEROTH_SESSIONS_DIR=$SMOKE_SESSIONS ZEROTH_CHECKPOINTS=0 ZEROTH_SKILLS_DIR=$SMOKE_SKILLS ZEROTH_AGENTS_DIR=$SMOKE_AGENTS ZEROTH_PROJECT_CONFIG=0 ZEROTH_UPDATE_CHECK=0 ZEROTH_HISTORY_FILE=/dev/null ZEROTH_STARTUP_DELAY_MS=6000"
tips_app="$tips_env $BIN"
tips_json="$SMOKE_CFG/tips.json"
tip_row="⎿  Tip: "

# Read the catalog in walk order from the source, so edits to (or a reorder
# of) `tips::TIPS` move this phase with it.
mapfile -t tip_catalog < <(
	sed -n '/^pub const TIPS: &\[&str\] = &\[/,/^\];/p' "$SMOKE_ROOT/crates/zeroth-model/src/tips.rs" |
		sed -n 's/^    "\(.*\)",$/\1/p' | sed 's/\\"/"/g'
)
if [ "${#tip_catalog[@]}" -lt 4 ]; then
	fail "could not read the tip catalog out of src/tips.rs (${#tip_catalog[@]} entries)"
fi

# rows_below CONTENT NEEDLE COUNT — the COUNT rows following the first row
# that contains NEEDLE (fixed string).
rows_below() {
	printf '%s\n' "$1" | awk -v pat="$2" -v n="$3" 'found && n-- > 0 { print } !found && index($0, pat) { found = 1 }'
}

# await_tip SESSION INDEX LABEL — wait for a tip row, then verify it is catalog
# entry INDEX, sitting directly under the status line over the slot's blank gap
# and the box rule. Prints the frame.
await_tip() {
	local session="$1" index="$2" label="$3" frame below clock
	frame="$(wait_pane 10 "$session" -F "$tip_row")"
	dump "$label" "$frame"
	below="$(rows_below "$frame" "esc to interrupt" 3)"
	expect_eq "$(sed -n 1p <<<"$below")" "  $tip_row${tip_catalog[$index]}" \
		"$label: the row under the status line is not tip #$index"
	expect_eq "$(sed -n 2p <<<"$below")" "" "$label: no blank gap under the tip"
	if ! sed -n 3p <<<"$below" | grep -qE '^(─)+$'; then
		fail "$label: the box's rule does not follow the tip's gap"
	fi
	# The delay was honored: the clock next to the tip reads at least 3s.
	clock="$(grep -F "esc to interrupt" <<<"$frame" | sed -n 's/.*… (\([0-9]*\)s · .*/\1/p' | head -1)"
	if [ -z "$clock" ] || [ "$clock" -lt 3 ]; then
		fail "$label: the tip showed before the turn had run three seconds (clock '${clock:-?}s')"
	fi
}

# await_no_tip SESSION LABEL — wait until the turn's clock reaches 4s or more,
# then verify no tip row is anywhere on screen.
await_no_tip() {
	local session="$1" label="$2" frame
	frame="$(wait_pane 10 "$session" -E '… \([4-9]s · ')"
	dump "$label" "$frame"
	expect_has "$frame" -E '… \([4-9]s · ' "$label: the turn never reached four seconds"
	expect_lacks "$frame" -F "$tip_row" "$label: a tip showed"
}

# turn_finished SESSION — no status line remains in the pane.
turn_finished() { ! pane_has "$1" -F "esc to interrupt"; }

# abort_turn SESSION — Esc still-running turn (the undo puts the message back
# in the composer), wait for the strip to vanish, then Ctrl+C the draft away.
abort_turn() {
	keys "$1" Escape
	if ! poll 5 turn_finished "$1"; then
		fail "Esc did not end the turn in $1"
	fi
	keys "$1" C-c
	sleep 0.2
}

# close_app SESSION — quit and wait for the pane to die.
close_app() {
	submit "$1" "/quit"
	wait_gone 5 "$1" || fail "the app in $1 did not quit"
}

# ---------------------------------------------------------------------------
note "ZEROTH_TIPS=0 keeps a turn tipless and tips.json untouched"
launch "$tip_sess" 100 40 "$tips_env ZEROTH_TIPS=0 $BIN"
submit "$tip_sess" "hello there"
await_no_tip "$tip_sess" "a turn past the delay with ZEROTH_TIPS=0"
abort_turn "$tip_sess"
close_app "$tip_sess"
if [ -e "$tips_json" ]; then
	fail "tips.json was written by a session that showed no tip: $(cat "$tips_json")"
fi

# ---------------------------------------------------------------------------
note "a fresh config home: no tip at first, the first tip after three seconds"
launch "$tip_sess" 100 40 "$tips_app"
submit "$tip_sess" "hello there"
turn_start="$(wait_pane 5 "$tip_sess" -F "esc to interrupt")"
dump "the turn's first moments" "$turn_start"
expect_has "$turn_start" -F "esc to interrupt" "the turn's status line never showed"
expect_lacks "$turn_start" -F "$tip_row" "a tip showed in the turn's first moments"
await_tip "$tip_sess" 0 "the first turn, past the delay"
# The first turn reaches its summary, so the tip leaves with the strip and
# commits no row.
poll 40 turn_finished "$tip_sess" || fail "the first turn never settled"
keys "$tip_sess" C-End
turn_done="$(wait_summaries 5 "$tip_sess" 1 -S -200)"
dump "the first turn settled (with scrollback)" "$turn_done"
expect_has "$turn_done" -E "^$SUMMARY_RE" "the first turn never settled"
expect_lacks "$turn_done" -F "$tip_row" "a tip row reached scrollback or outlived the turn"
if ! wait_file 3 "$tips_json" -F '"next": 1'; then
	fail "tips.json does not record the walk's next position: $(cat "$tips_json" 2>/dev/null)"
fi

note "the next turn opens on the next tip"
submit "$tip_sess" "hello again"
await_tip "$tip_sess" 1 "the second turn"
abort_turn "$tip_sess"
wait_file 3 "$tips_json" -F '"next": 2' || fail "the second tip did not move the walk on"
close_app "$tip_sess"

# ---------------------------------------------------------------------------
note "a relaunch carries the walk on"
launch "$tip_sess" 100 40 "$tips_app"
submit "$tip_sess" "one more"
await_tip "$tip_sess" 2 "the relaunch's first turn"
abort_turn "$tip_sess"

note "/settings → Show tips turns the row off, per user"
type_text "$tip_sess" "/settings"
sleep 0.3
keys "$tip_sess" Enter
wait_for 3 "$tip_sess" -F "Type to search" || fail "/settings did not open"
type_text "$tip_sess" "tips"
menu_rows="$(wait_pane 3 "$tip_sess" -E "Show tips +true")"
dump "/settings filtered to the Show tips row" "$menu_rows"
expect_has "$menu_rows" -E "Show tips +true" "the Show tips row does not read true on a fresh config"
keys "$tip_sess" Space
switched="$(wait_pane 3 "$tip_sess" -F "Show tips: false")"
dump "after Space on the Show tips row" "$switched"
expect_has "$switched" -F "Show tips: false" "no 'Show tips: false' toast after Space"
# First Esc clears the query; the second closes the menu.
keys "$tip_sess" Escape
sleep 0.2
keys "$tip_sess" Escape
wait_for 3 "$tip_sess" -F "dummy_model_name ·" || fail "the menu did not close back to the composer"
wait_file 3 "$tips_json" -F '"enabled": false' || fail "tips.json does not record the switch: $(cat "$tips_json" 2>/dev/null)"
expect_file_has "$tips_json" -F '"next": 3' "the switch's write lost the walk's position"
if [ -f "$SMOKE_CFG/settings.json" ] && grep -q "tips" "$SMOKE_CFG/settings.json"; then
	fail "the per-user switch leaked into settings.json: $(cat "$SMOKE_CFG/settings.json")"
fi
submit "$tip_sess" "and now?"
await_no_tip "$tip_sess" "a turn with Show tips off"
abort_turn "$tip_sess"
close_app "$tip_sess"

# ---------------------------------------------------------------------------
note "the switch survives a relaunch"
launch "$tip_sess" 100 40 "$tips_app"
submit "$tip_sess" "still off?"
await_no_tip "$tip_sess" "the relaunch with tips.json off"
abort_turn "$tip_sess"
close_app "$tip_sess"

note "ZEROTH_TIPS=1 seeds the row on for a run, never saved"
launch "$tip_sess" 100 40 "$tips_env ZEROTH_TIPS=1 $BIN"
submit "$tip_sess" "on for this run"
await_tip "$tip_sess" 3 "a turn under ZEROTH_TIPS=1"
abort_turn "$tip_sess"
close_app "$tip_sess"
expect_file_has "$tips_json" -F '"enabled": false' "the environment's seed was written to tips.json"
expect_file_has "$tips_json" -F '"next": 4' "the run under the override did not move the walk on"
