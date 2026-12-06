#!/usr/bin/env bash
# Phase 38 — a parallel tool-call batch shows ⎿ Waiting… siblings and tails the running call's output

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Two assertions share one drive. First (phase 38): a prompt containing
# "parallel" tells the dummy to announce a three-call `Bash(ping …)` batch
# before running it (docs/tools/parallel-tools.md). While the first call
# executes, the others sit above the composer as dim `⎿ Waiting…` cells, so the
# batch is on screen in full. The state is transient (pre-stream pause, opening
# text, thinking, then tools), hence a generous poll on a tall session. Other
# phases use the default two-call batch.
batch_sess="${S}_batch"
launch "$batch_sess" 90 40

# Phase 39 reads the pane's raw byte stream rather than sampled frames; the
# recorder starts before the turn so no byte is missed.
raw_stream="$SMOKE_TMP/parallel-raw.XXXXXX"
raw_file="$(mktemp "$raw_stream")"
tmux pipe-pane -t "$batch_sess" -o "cat >> $raw_file"

submit "$batch_sess" "run three pings in parallel"
batch_frame="$(wait_pane 20 "$batch_sess" -S -50 -- -F "Waiting…")"
dump "captured pane (parallel batch — a running Bash(ping) cell + ⎿ Waiting… siblings)" "$batch_frame"

expect_has "$batch_frame" -F "Waiting…" \
	"the queued calls of a parallel batch never rendered as '⎿ Waiting…'"

pending_cells="$(printf '%s\n' "$batch_frame" | grep -cF "Bash(ping")"
if [ "${pending_cells:-0}" -lt 2 ]; then
	fail "saw ${pending_cells:-0} 'Bash(ping …)' cell(s) at once; the running call plus a waiting sibling need at least 2"
fi

# Second (phase 39): the executing Bash(ping) cell tails its output — recent
# lines under the `⎿` gutter and a `+N lines (Ns)` footer naming the call's
# timeout (docs/ui/tool-streaming.md). The footer lives only while the output
# overflows the peek window before the call resolves, and this scripted batch
# keeps it on screen for well under a tenth of a second. A capture-pane poll
# samples too slowly and misses it now and then; the pipe-pane recording keeps
# every byte, so the row is caught however fast it is painted — and it is the
# genuine footer that gets asserted, elapsed next to the tool's default 2m
# timeout (the scripted call names none).
poll 20 grep -qaE '\+[0-9]+ lines \([0-9]+s · wait 2m\)' "$raw_file"
tail_footer="$(grep -aoE '\+[0-9]+ lines \([0-9]+s · wait 2m\)' "$raw_file" | head -4)"
tmux pipe-pane -t "$batch_sess" # stop recording
dump "the running cell's tail footer, off the pane's raw byte stream" "$tail_footer"
echo "==== Phase 39: the pane at the end of the batch ===="
tmux capture-pane -t "$batch_sess" -p -S -60
rm -f "$raw_file"
tmux kill-session -t "$batch_sess" 2>/dev/null

expect_has "$tail_footer" -E '\+[0-9]+ lines \([0-9]+s · wait 2m\)' \
	"a running Bash(ping) cell did not tail its streamed output (no '+N lines (Ns · wait 2m)' footer)"
