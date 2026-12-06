#!/usr/bin/env bash
# Phase 98 — a subagent's PERMISSION PROMPT is about the conversation ON SCREEN

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Gated subagents (docs/tools/subagents.md). The dummy's "subagent permission
# demo" runs two gated Bash calls inside a general-purpose agent, one at a time.
# The parent cell line has to open with `Agent(` and the nested commands must
# show as `Bash` cells under it, each summarised on the `⎿` line with the
# agent's name. The phase then walks the permission cycle itself: Enter allows
# the first command (its stashed `pwd` unlocked), Enter again allows the second,
# and Esc afterwards restores the main conversation with nothing lost.
SUBC_SESSION="${S}_agentperm"
launch "$SUBC_SESSION" 100 34

submit "$SUBC_SESSION" "subagent permission demo"

if ! wait_for 20 "$SUBC_SESSION" -F "Run ls -la via subagent"; then
	fail "the gated subagent demo never put its row on the footer roster"
fi
roster="$(pane "$SUBC_SESSION")"
dump "the subagent run on the footer roster" "$roster"

# ↓↓ moves off the composer onto the roster row; Enter opens the agent view.
tmux send-keys -t "$SUBC_SESSION" Down
sleep 0.2
tmux send-keys -t "$SUBC_SESSION" Down
sleep 0.2
tmux send-keys -t "$SUBC_SESSION" Enter

if ! wait_for 6 "$SUBC_SESSION" -F "─ Run ls -la via subagent ─"; then
	fail "the agent view never opened"
fi

agent_view="$(wait_pane 20 "$SUBC_SESSION" -F "Do you want to proceed?")"
dump "inside the agent view: the gated command's prompt" "$agent_view"

subagent_prompt_answer=0
tmux send-keys -t "$SUBC_SESSION" Enter
sleep 0.6

second_prompt="$(wait_pane 20 "$SUBC_SESSION" -F "don't ask again for: pwd")"
dump "the second gated command in the agent view" "$second_prompt"

tmux send-keys -t "$SUBC_SESSION" Enter
sleep 0.8

tmux send-keys -t "$SUBC_SESSION" Escape
sleep 0.8

agent_back="$(pane "$SUBC_SESSION")"
dump "Esc back to the main conversation" "$agent_back"
expect_has "$agent_back" -F "subagent permission demo" "Esc did not return to the main conversation"

expect_has "$roster" -F "Agent(Run ls -la via subagent)" "the roster cell does not carry the Agent( summary"
expect_has "$agent_view" -F "● Bash(ls -la)" "the nested call is not shown as a Bash cell"
expect_lacks "$agent_view" -F "Unhandled" "the agent view reports an unhandled nested tool"
expect_has "$agent_view" -F "● Bash(pwd)" "the next nested call is not shown as a Bash cell"
nested_waiting="$(printf '%s\n' "$agent_view" | grep -cF "⎿  Waiting…")"
if [ "$nested_waiting" -ne 2 ]; then
	fail "expected both nested calls to be waiting (2 cells), saw $nested_waiting"
fi
expect_lacks "$agent_view" -F "Agent(Run ls -la via subagent)" "the whole task is still one collapsible cell rather than an expanded agent view"
expect_has "$agent_view" -F "Bash command · from the general-purpose agent" "the tool cell lost its agent annotation"
expect_has "$second_prompt" -F "● Bash(pwd)" "the second prompt lost the call it is about"

tmux kill-session -t "$SUBC_SESSION" 2>/dev/null
echo "==== Phase 98: a subagent's prompt asks about the screen it opens on ===="
