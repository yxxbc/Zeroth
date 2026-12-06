#!/usr/bin/env bash
# Phase 95 — the AGENT SESSION VIEW streams like the main one

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# A subagent's session view has a streaming strip of its own, and it must
# stream exactly the way the main conversation does (docs/agents/
# agent-view-streaming.md). It used to paint the final row of a *batch* render
# while handing its commits to a StreamRender, which holds a forming table
# back as a whole. The visible result: a subagent mid-table showed only the
# block's bottom border, and none of the rows above it existed anywhere on
# screen — the reported "streaming disappears inside the subagent TUI".
#
# The `agent-stream` demo launches a background subagent whose round thinks,
# then builds a comparison table, then issues a parallel two-file Write
# batch. The phase therefore checks, in the agent's own view:
#   a. the live `● Thinking…` block is visible;
#   b. mid-stream, while the agent still says it is working, the forming grid
#      rows (`│ Python`, `│ Rust`) are on screen, not merely its border;
#   c. the parallel write batch commits both cells with no resize;
#   d. once the table closes it is committed exactly once, and the thought
#      settles into its `Thought for …` cell.
stream_sess="${S}_agentstream"

launch "$stream_sess" 100 34
submit "$stream_sess" "launch a subagent that streams a table"

# The demo registers the subagent on the footer roster.
wait_for 25 "$stream_sess" -F "Stream a comparison table" ||
	fail "the subagent demo never put its row on the footer roster"

# ↓ opens the roster on `● main`; a second ↓ steps to the agent, and Enter
# opens its session view. The demo leaves a pre-roll long enough for this.
keys "$stream_sess" Down
sleep 0.2
keys "$stream_sess" Down
sleep 0.2
keys "$stream_sess" Enter
sleep 0.3
agent_view="$(pane "$stream_sess")"
dump "the agent session view" "$(printf '%s\n' "$agent_view" | sed -n '1,20p')"
expect_has "$agent_view" -F "Compare four languages" \
	"the agent session view did not open on the agent's own transcript"

# (a) The live thinking block. Capture the frame as soon as it appears.
thinking_frame=""
if ! wait_for 25 "$stream_sess" -F "● Thinking…"; then
	fail "the subagent's live '● Thinking…' block never showed in its session view"
else
	thinking_frame="$(pane "$stream_sess")"
	dump "the subagent's live thinking block" \
		"$(printf '%s\n' "$thinking_frame" | grep -A 4 "● Thinking…" | sed -n '1,5p')"
fi

# (b) The forming grid, sampled only while the agent's own status still says
# it is working. A broken strip would show only `└────┴…┘` at this point.
forming_grid() {
	local f
	f="$(pane "$stream_sess")"
	has "$f" -F "Working…" && has "$f" -F "│ Python" && has "$f" -F "│ Rust"
}
if poll 25 forming_grid; then
	grid_frame="$(pane "$stream_sess")"
	dump "the forming grid in the agent view's strip" \
		"$(printf '%s\n' "$grid_frame" | grep -E "│|┌|└" | sed -n '1,12p')"
else
	fail "the forming table never showed in the agent view's strip: the streaming rows are on screen nowhere (the reported bug)"
	note "the last frame seen"
	pane "$stream_sess" >&2
fi

# (c) The parallel `write` batch must commit its cells at once. The file tools
# answer through the two-text split (StreamEvent::ToolAnswered), which the
# view's commit arm did not list, so the cells used to stop at the transcript
# until a resize rebuilt the view. Read the pane before anything resizes it.
wait_for 25 "$stream_sess" -S -200 -- -F "Wrote 3 lines to notes/sources.md"
writes="$(pane "$stream_sess" -S -200)"
for cell in "Write(notes/languages.md)" "Wrote 3 lines to notes/languages.md" \
	"Write(notes/sources.md)" "Wrote 3 lines to notes/sources.md"; do
	expect_has "$writes" -F "$cell" \
		"the subagent's parallel write batch never committed '$cell' to scrollback (it needs a resize to appear)"
done
dump "the subagent's committed write cells" \
	"$(printf '%s\n' "$writes" | grep -A 3 -F "Write(notes/" | sed -n '1,10p')"

# (d) The table is committed exactly once when it closes, and the round's
# thought has settled into a proper cell.
wait_for 20 "$stream_sess" -F "Four rows, one grid."
sleep 0.6
settled="$(pane "$stream_sess" -S -200)"
expect_eq "$(printf '%s' "$settled" | grep -cF "│ Python")" "1" \
	"the committed table appears more than once in scrollback (expected exactly 1)"
expect_has "$settled" -F "Thought for" \
	"the subagent's settled 'Thought for …' cell is missing from its transcript"

tmux kill-session -t "$stream_sess" 2>/dev/null
note "the agent session view streams its frontier like the main one"
