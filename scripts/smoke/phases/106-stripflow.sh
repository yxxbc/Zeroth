#!/usr/bin/env bash
# Phase 106 — the STRIP FLOW

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# The streaming strip flow (docs/ui/strip-flow.md). The strip is the live
# region's only elastic child; rows it could not afford used to be discarded
# outright. On a short terminal a running command lost its `+N lines (Ns)`
# footer and ctrl+b hint, then its output, then its header, and past that even
# the spinner status line — none of it retrievable. Now the strip anchors at
# its bottom and anything it cannot paint FLOWS, frozen, into the terminal's
# real scrollback: the newest rows stay on screen, the head stays reachable by
# scrolling up. When the turn ends the frozen rows are purged and the real
# cells commit once each.
STRIP_SESSION="${S}_stripflow"
# 12 rows leaves room for the composer, the footer and the status line, but
# not for a three-cell batch — the exact regime the bug was reported in.
launch "$STRIP_SESSION" 80 12
submit "$STRIP_SESSION" "run three pings in parallel"

# Wait for the batch to be announced (a couple of seconds in) and for both the
# strip's tail and the status line to be up, then freeze that frame plus the
# scrollback behind it.
strip_head=""
strip_scroll=""
strip_caught() {
	strip_head="$(pane "$STRIP_SESSION")"
	has "$strip_head" -F "esc to interrupt" && has "$strip_head" -F "Waiting…" || return 1
	strip_scroll="$(pane "$STRIP_SESSION" -S -80)"
}
poll 20 strip_caught
echo "==== Phase 106: the squeezed strip mid-batch (visible pane) ===="
printf '%s\n' "$strip_head"

# The anchor keeps the strip's TAIL: the last queued sibling, and the spinner
# status line below it that a starved strip used to clip.
for marker in "Bash(ping -c 20 x.invalid)" "esc to interrupt"; do
	expect_has "$strip_head" -F "$marker" "'$marker' is not on the squeezed screen"
done

# The strip really did overflow: its running head is off the visible screen…
expect_lacks "$strip_head" -F "Bash(ping -c 20 google.com)" "the strip fits the pane; the fixture must overflow for this phase to test the flow"

# …yet present in the terminal's scrollback together with the conversation that
# precedes it — and exactly once, since a flow re-committed every frame would be
# a purge-and-rebuild at 30fps.
echo "==== Phase 106: the flowed strip head in scrollback ===="
printf '%s\n' "$strip_scroll" | tail -18
for marker in "Bash(ping -c 20 google.com)" "run three pings in parallel"; do
	if ! printf '%s' "$strip_scroll" | grep -qF "$marker"; then
		fail "the flowed strip head is missing '$marker' from scrollback+screen"
		printf '%s\n' "$strip_scroll" >&2
	fi
done

# The head's running row travels with it, matched as a whole cell row
# (`⎿  Running… (Ns · wait 2m)`; the live row carries both the command's clock
# and its wait — docs/ui/tool-streaming.md) rather than as a substring, which
# the demo's own narration also contains.
if ! printf '%s\n' "$strip_scroll" | grep -qE '^[[:space:]]*⎿[[:space:]]+Running… \([0-9]+s · wait 2m\)[[:space:]]*$'; then
	fail "the flowed head lost the running call's '⎿ Running… (Ns · wait 2m)' row"
	printf '%s\n' "$strip_scroll" >&2
fi

head_copies="$(printf '%s\n' "$strip_scroll" | grep -cF "Bash(ping -c 20 google.com)" || true)"
if [ "$head_copies" != "1" ]; then
	fail "the flowed head is in scrollback $head_copies times, expected exactly 1"
fi

# Turn's end: the flow clears, the frozen rows are purged, and the three cells
# commit once each, leaving nothing of the strip behind.
done_pane="$(wait_pane 30 "$STRIP_SESSION" -S -120 -- -E "$SUMMARY_RE")"
echo "==== Phase 106: the turn resolved, the frozen rows purged ===="
printf '%s\n' "$done_pane" | tail -16
expect_lacks "$done_pane" -F "esc to interrupt" "the frozen status line survived the turn (the purge should have wiped the strip)"

# Whole-row checks for the live cell rows: this demo's closing narration quotes
# `⎿ Waiting…` mid-sentence, so a substring match would trip over the prose.
for stale in "Waiting…" "Running…"; do
	expect_lacks "$done_pane" -E "^[[:space:]]*⎿[[:space:]]+${stale}( \\([^)]*\\))?[[:space:]]*\$" "a frozen '⎿ $stale' row survived the turn (the purge should have wiped the strip)"
done
for cell in "Bash(ping -c 20 google.com)" "Bash(ping -c 20 facebook.com)" "Bash(ping -c 20 x.invalid)"; do
	committed="$(printf '%s\n' "$done_pane" | grep -cF "$cell" || true)"
	if [ "$committed" != "1" ]; then
		fail "'$cell' committed $committed times, expected exactly 1"
	fi
done
expect_has "$done_pane" -F "run three pings in parallel" "the conversation did not survive the flow-exit rebuild"

tmux kill-session -t "$STRIP_SESSION" 2>/dev/null
