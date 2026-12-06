#!/usr/bin/env bash
# Phase 111 — the agent session view's footer GAUGES THAT AGENT'S CONTEXT

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Inside a subagent's session view the footer must gauge THAT agent
# (docs/agents/agent-context-gauge.md). Under a forced window the footer draws
# the six-cell bar and a percentage; the bug was that the segment kept showing
# the LEAD's context while an agent's view was on screen.
#
# The `agent-stream` demo launches one background subagent whose round plays on
# the agent channel with no usage frame — the dummy scripts none — so there are
# two moments to pin:
#
#   fresh    entering the view shows a TRUE ZERO: nothing has counted the
#            agent's context yet, and it is certainly not the lead's number;
#   settled  once the agent's round ends, the gauge is the tokenizer estimate
#            over ITS transcript — non-zero, and different from the main
#            footer's, because it measures a different conversation.
S111="${S}_agentgauge"
# A short `~/work` cwd keeps the footer's gauge tail inside one row (work_dir).
launch -c "$(work_dir)" "$S111" 100 34 "env ZEROTH_CONTEXT_WINDOW=1000 $APP_ABS"

submit "$S111" "launch a subagent that streams a table"
wait_for 20 "$S111" -F "Stream a comparison table" # the roster row appears with the launch

# The roster walk: ↓ onto `● main`, ↓ onto the agent, Enter into its view.
# The demo's pre-roll leaves time for it (Phase 95 walks the same path).
keys "$S111" Down
sleep 0.2
keys "$S111" Down
sleep 0.2
keys "$S111" Enter
sleep 0.3

# The footer's bar-and-percentage segment, from the last capture.
gauge() { tmux capture-pane -t "$S111" -p | grep -E '[▰▱]{6} [0-9]+%' | tail -1; }
percent_of() { printf '%s' "$1" | grep -oE '[0-9]+%' | tail -1; }

fresh="$(gauge)"
echo "==== Phase 111: the agent view's footer before its first settle ===="
printf '%s\n' "$fresh"
expect_has "$fresh" -E '▱▱▱▱▱▱ 0%' "a just-opened agent view's gauge is not the agent's true zero (the lead's count leaked in): '$fresh'"

# The agent's round ends: its table closes and the receipt lands.
wait_for 30 "$S111" -S -200 -- -F "Four rows, one grid."
sleep 0.6
settled="$(gauge)"
echo "==== Phase 111: the agent view's footer once the agent settled ===="
printf '%s\n' "$settled"
agent_used="$(percent_of "$settled")"
[ -n "$agent_used" ] && [ "$agent_used" != "0%" ] ||
	fail "the settled agent's gauge shows no estimate of its own transcript: '$settled'"

# Back out through the roster (↓ onto the viewed agent's row, ↑ onto `● main`,
# Enter leaves the view). The agent's completion starts a follow-up turn on the
# main conversation, so let that settle before reading the gauge.
keys "$S111" Down
sleep 0.2
keys "$S111" Up
sleep 0.2
keys "$S111" Enter
sleep 0.5
for _ in $(seq 1 300); do
	pane_has "$S111" -F "esc to interrupt" || break
	sleep 0.1
done
sleep 0.3

main="$(gauge)"
echo "==== Phase 111: the main footer back in the main view ===="
printf '%s\n' "$main"
main_used="$(percent_of "$main")"
[ -n "$main_used" ] && [ "$main_used" != "0%" ] ||
	fail "the main footer lost its gauge after leaving the agent view: '$main'"
[ "$agent_used" != "$main_used" ] ||
	fail "the agent view's gauge ($agent_used) is the main session's ($main_used): the footer is not following the conversation on screen"

tmux kill-session -t "$S111" 2>/dev/null
echo "==== Phase 111: the agent session view's footer gauges the viewed agent's own context ===="
