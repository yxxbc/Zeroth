#!/usr/bin/env bash
# Phase 51 — AUTO-compact + the footer context gauge

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Auto-compaction, and the gauge that shows why (docs/architecture/compact.md).
#
# `ZEROTH_CONTEXT_WINDOW=100` forces a window so small that the idle footer
# already draws the six-cell bar at 0%. One turn's estimate then blows past the
# 90% threshold, and the loop starts the summarization turn ON ITS OWN — no
# `/compact` is typed here. What commits is the marker cell carrying the
# `· {before} → {after} tokens[ · {elapsed}] · auto` clause (the duration only
# appears once the summarization turn took a second or more), with the
# conversation above it untouched.
S51="${S}_autocompact"
# A short `~/work` cwd keeps the footer's gauge tail on one row (see work_dir).
launch -c "$(work_dir)" "$S51" 100 24 "env ZEROTH_CONTEXT_WINDOW=100 $APP_ABS"

idle="$(pane "$S51")"
dump "idle footer gauge under a forced 100-token window" "$idle"

submit "$S51" "$USER_MSG"

# No keypress after this one: the marker appearing is the loop acting alone.
# The budget covers the demo turn (which now streams a thinking phase too,
# docs/ui/thinking-stream.md), the auto-compact turn's startup pause and its
# summary stream. Generous on purpose — at ~10 s the demo turn alone could spend
# it, and the phase would fail on speed rather than behaviour.
auto="$(wait_pane 25 "$S51" -S -80 -- -E "tokens( · [0-9]+[hms][0-9ms ]*)? · auto")"
dump "auto-compact after one turn" "$auto"
tmux kill-session -t "$S51" 2>/dev/null

expect_has "$idle" -E '▱▱▱▱▱▱ 0%' "the footer does not show the context gauge under ZEROTH_CONTEXT_WINDOW"
expect_has "$auto" -F "Context compacted" "no auto-compaction happened past the 90% threshold"
expect_has "$auto" -E "tokens( · [0-9]+[hms][0-9ms ]*)? · auto" \
	"the marker cell is missing the '· {before} → {after} tokens[ · {elapsed}] · auto' clause"
expect_has "$auto" -F "$USER_MSG" "the transcript above the auto marker was not preserved"
