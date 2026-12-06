#!/usr/bin/env bash
# Phase 51 — AUTO-compact + the footer context gauge

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# The footer carries a six-cell context bar and a percentage. Give the dummy a
# deliberately tiny window (ZEROTH_CONTEXT_WINDOW=100) and a single exchange
# blows past the 90% compaction threshold, at which point the loop runs the
# summarization turn unprompted — no /compact is ever typed. The committed
# marker then reads `· {before} → {after} tokens[ · {elapsed}] · auto` (the
# elapsed clause shows up only when summarization took a full second), while
# the conversation above it stays intact.
compact_sess="${S}_autocompact"

# A short `~/work` cwd leaves room for the gauge on the footer's right.
launch -c "$(work_dir)" "$compact_sess" 100 24 "env ZEROTH_CONTEXT_WINDOW=100 $APP_ABS"

idle_gauge="$(pane "$compact_sess")"
dump "idle footer gauge under a forced 100-token window" "$idle_gauge"

submit "$compact_sess" "hello there"

# The budget has to cover the demo turn (with its thinking phase), the
# auto-compact turn's startup pause, and its summary stream — a slow machine
# must not turn this into a speed test. Poll straight for the auto-tagged cell.
compacted="$(wait_pane 25 "$compact_sess" -S -80 -- -E "tokens( · [0-9]+[hms][0-9ms ]*)? · auto")"
dump "auto-compact after one turn" "$compacted"

tmux kill-session -t "$compact_sess" 2>/dev/null
note "footer gauge + threshold-triggered auto-compact"

expect_has "$idle_gauge" -E '▱▱▱▱▱▱ 0%' "the footer does not show the context gauge under ZEROTH_CONTEXT_WINDOW"
expect_has "$compacted" -F "Context compacted" "no auto-compaction happened past the 90% threshold"
expect_has "$compacted" -E "tokens( · [0-9]+[hms][0-9ms ]*)? · auto" "the marker cell is missing the '· {before} → {after} tokens[ · {elapsed}] · auto' clause"
expect_has "$compacted" -F "hello there" "the transcript above the auto marker was not preserved"
