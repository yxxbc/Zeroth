#!/usr/bin/env bash
# Phase 5 — after a reply finishes, the input box stays flush at the BOTTOM

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# The composer must remain pinned to the last row once a reply completes. While
# a reply streams, the strip above the box (the preview and its gap) can push
# that box down to the edge of a small terminal; when the strip disappears the
# box has to stay where it was instead of floating up and leaving empty rows
# underneath. A 40x12 pane makes a single exchange taller than the screen,
# which is the only way to observe the regression.
SESS5="${S}_bottom"
launch "$SESS5" 40 12
submit "$SESS5" "hello there"

# Settle: wait for the closing paragraph to be committed, and for two
# consecutive captures to agree, so the bottom rows are measured in the final
# layout rather than mid-stream.
pane5="$(wait_settled 12 "$SESS5" -F "$SETTLED_REPLY")"
echo "==== captured pane (box settled at the bottom after the reply) ===="
printf '%s\n' "$pane5"

# Number of empty rows at the foot of the pane: walk upwards from the last row
# and stop at the first one that still holds a visible character. Only ASCII
# blanks and tabs count as empty; the box's multibyte rule is content.
blanks5="$(printf '%s\n' "$pane5" | awk '
	{ row[NR] = $0 }
	END {
		n = 0
		for (i = NR; i >= 1; i--) {
			line = row[i]
			gsub(/[ \t]/, "", line)
			if (line != "") break
			n++
		}
		print n
	}')"
tmux kill-session -t "$SESS5" 2>/dev/null

if ! has "$pane5" -F "$SETTLED_REPLY"; then
	fail "the reply never finished on the short terminal (Phase 5 could not settle)"
else
	# A finished turn swaps the live status line for its committed summary,
	# so the past-tense receipt has to be present.
	expect_has "$pane5" -E "^$SUMMARY_RE" "the committed turn summary ('Worked for Ns') was not shown after the reply finished"
	if [ "${blanks5:-99}" -ne 0 ]; then
		fail "$blanks5 blank row(s) left below the input box after the reply settled — the box should stay flush at the bottom"
	fi
fi
