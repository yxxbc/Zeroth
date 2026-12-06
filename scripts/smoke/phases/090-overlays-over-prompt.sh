#!/usr/bin/env bash
# Phase 90 — the READ-ONLY OVERLAYS stay reachable from a permission prompt

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# A permission prompt is modal: it swallows every key so the blocked tool
# thread cannot be answered by accident (docs/state/permissions.md). The two
# exceptions are Ctrl+O (transcript) and Ctrl+D (raw context) — the very views
# you need to decide what to answer. Both open on top of the prompt, and both
# round trips must leave the terminal untouched. That matters because this
# inline region can grow to the height of the screen and push chat one-way
# into scrollback; a return that repainted at the wrong seat would either
# leave the prompt above a blank band or duplicate the rows that flowed.
# Three heights are driven: the region floating with spare rows, seated flush
# at the bottom, and flush while its page flows its top into scrollback
# (docs/ui/view-flow.md). Each case asserts the seat it is named for, so a
# case cannot silently degrade into a copy of another. Screen and scrollback
# are compared byte for byte before and after. The transcript exit is Esc —
# the key that would otherwise arm the edit-previous rewind — so the trip also
# exercises the guard that keeps a parked tool thread's history un-rewindable
# (docs/input/backtrack.md). The context view leaves via its own Ctrl+D.
# Phase 62 makes the mirror-image check, with the overlay up when the request
# lands.

# po_round_trip SESSION ROWS CUE LABEL SEAT(flush|floating)
po_round_trip() {
	local sess="$1" rows="$2" cue="$3" label="$4" seat="$5"
	local screen_open before before_sb before_row back_row after_sb
	local transcript context_ctx restored_o restored_d sb_restored
	local flush_line

	launch -n "$sess" 100 "$rows" "$APP_PERM"
	sleep 0.4
	submit "$sess" "$cue"
	if ! wait_for 12 "$sess" -F "Do you want to create"; then
		fail "($label) the permission prompt never showed"
		tmux kill-session -t "$sess" 2>/dev/null
		return
	fi
	sleep 0.4

	before="$(pane "$sess")"
	before_sb="$(pane "$sess" -S -100)"
	# The prompt's closing rule is the last rule on screen. Catch where it
	# sits before the trip and hold each geometry to its name: a flush case
	# that had drifted upward would make "came back flush" meaningless, and a
	# floating case that had grown to the bottom would just repeat the flush
	# case.
	before_row="$(grep -nF '────' <<<"$before" | tail -1 | cut -d: -f1)"
	# Flush means one of the last two rows: when the page fits, the inline
	# layout keeps the final row for the composer itself (so on 28 rows the
	# closing rule is row 27); when the page overflows, it is the very last
	# row. The range covers both while still forcing "floating" to stay clear
	# of the bottom.
	flush_line=$((rows - 1))
	if [ "$seat" = flush ] && [ "${before_row:-0}" -lt "$flush_line" ]; then
		fail "($label) the prompt is not flush at the bottom before the trip (closing rule on row ${before_row:-none} of $rows, wanted $flush_line or later), so the return check proves nothing"
	fi
	if [ "$seat" = floating ] && [ "${before_row:-0}" -ge "$flush_line" ]; then
		fail "($label) the prompt already reaches row $rows, so this is not the floating geometry it is meant to cover"
	fi

	# Ctrl+O: the transcript over the still-open prompt.
	keys "$sess" C-o
	sleep 0.7
	screen_open="$(pane "$sess")"
	# Esc is the exit here: under an open prompt it must only close the
	# overlay, never arm the edit-previous preview.
	keys "$sess" Escape
	sleep 0.9
	restored_o="$(pane "$sess")"
	sb_restored="$(pane "$sess" -S -100)"
	back_row="$(grep -nF '────' <<<"$restored_o" | tail -1 | cut -d: -f1)"
	if [ "$seat" = flush ] && [ "${back_row:-0}" -lt "$flush_line" ]; then
		fail "($label) after the return the prompt's closing rule sits on row ${back_row:-none} of $rows: it is stranded above a band of blank rows"
	fi

	# Ctrl+D: the raw LLM context, same round trip.
	keys "$sess" C-d
	sleep 0.7
	context_ctx="$(pane "$sess")"
	keys "$sess" C-d
	sleep 0.9
	restored_d="$(pane "$sess")"
	after_sb="$(pane "$sess" -S -100)"
	dump "($label) captured pane (the transcript over the prompt)" "$screen_open"

	expect_has "$screen_open" -F "Transcript" "($label) Ctrl+O did not open the transcript over the prompt"
	# Reading the transcript is how you judge the pending call, so the call
	# must be there.
	expect_has "$screen_open" -F "Waiting…" "($label) the transcript hides the call the prompt is asking about"
	# Esc leaving the overlay must not arm a backtrack preview — rewinding
	# would cut away the history the parked tool thread is waiting on. The
	# hint row, driven by the same `modal_open` predicate, promises exactly
	# this.
	expect_has "$screen_open" -F "q/esc/ctrl+o to quit" "($label) the overlay offers 'esc to edit prev' under an open prompt: Esc would arm a rewind of the history a parked tool thread is waiting on"
	expect_has "$restored_o" -F "Do you want to create" "($label) Esc from the overlay did not land back on the still-open prompt"
	expect_has "$context_ctx" -F "C O N T E X T" "($label) Ctrl+D did not open the context view over the prompt"
	if [ "$before" != "$restored_o" ]; then
		fail "($label) the Ctrl+O round trip changed the screen under the prompt"
		diff <(printf '%s\n' "$before") <(printf '%s\n' "$restored_o") >&2
	fi
	if [ "$restored_o" != "$restored_d" ]; then
		fail "($label) the Ctrl+D round trip changed the screen under the prompt"
		diff <(printf '%s\n' "$restored_o") <(printf '%s\n' "$restored_d") >&2
	fi
	if [ "$before_sb" != "$sb_restored" ] || [ "$before_sb" != "$after_sb" ]; then
		fail "($label) the round trips lost or doubled rows in the scrollback"
		diff <(printf '%s\n' "$before_sb") <(printf '%s\n' "$after_sb") >&2
	fi

	# And the prompt still answers afterwards, restoring the draft too.
	keys "$sess" -l "1"
	if ! wait_for 12 "$sess" -S -80 -- -F "Wrote 8 lines to hello.py"; then
		fail "($label) the prompt no longer resolves after the overlay round trips"
	fi
	tmux kill-session -t "$sess" 2>/dev/null
}

# 44 rows: chat and prompt fit with room to spare, so the region floats and
# nothing has flowed one-way; the return has no scrolling to reverse.
po_round_trip "${S}_permoverlay" 44 "permission demo please" "region floating" floating
# 28 rows: still one page, but the region now touches the screen bottom — the
# seat a mistimed return strands above a blank band. Chat plus prompt is 29
# rows, so growing the region pushes one row of chat into scrollback.
po_round_trip "${S}_permoverlayfit" 28 "permission demo please" "page fits, flush" flush
# 18 rows: taller than the terminal, so the page's top flows into real
# scrollback (docs/ui/view-flow.md) — the geometry the close's purge rebuild
# exists for, and the only one that exercises the flow signature across a
# round trip.
po_round_trip "${S}_permoverlaytall" 18 "permission demo please" "page flows" flush
echo "==== Phase 90: Ctrl+O / Ctrl+D open over a permission prompt and give the screen back unchanged ===="
