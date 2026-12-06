#!/usr/bin/env bash
# Phase 72 — LIFECYCLE HOOKS

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# The user's own commands wedged into the tool loop (docs/tools/hooks.md). The
# dummy's `hooks` scenario plays both halves of the contract through the real
# rendering path, so the refusal text here is the one `llm::hooks::block_texts`
# produces for a live hooks.json — the same function the runner calls.
#
#   PreToolUse  a destructive command is refused. Its cell must show no output
#               of its own, and must name the event, the hook and the
#               hooks.json the hook is configured in (docs/tools/hooks.md,
#               *What the user sees*).
#   PostToolUse an allowed call keeps its own output under a dim provenance row
#               naming the event. The instruction meant for the model rides
#               ToolCall::context_output and must never reach scrollback.
#   Stop        a cell reading `● Ran 1 Stop hook (ctrl+o to expand)` commits
#               under the reply with the hook's feedback beneath it, and the
#               round that feedback bought follows. The hook's command itself
#               belongs to Ctrl+O, not to the inline cell.
S72="${S}_hooks"
launch "$S72" 100 30
submit "$S72" "show me the hooks demo"
frame="$(wait_pane 20 "$S72" -S -200 -- -E "$SUMMARY_RE")"
dump "pane + scrollback (lifecycle hooks)" "$frame"

# The COUNT lines under the first row containing LITERAL. Reading them
# explicitly is what lets a multi-row cell be checked row by row; a plain
# `grep -F` of a multi-line literal would match each row on its own. The anchor
# is a substring, not a regex: it is full of `(`, `)` and `+`.
below() { # below LITERAL COUNT
	printf '%s\n' "$frame" | awk -v lit="$1" -v n="$2" \
		'index($0, lit) { for (i = 0; i < n && (getline line) > 0; i++) print line; exit }'
}

expect_has "$frame" -F "Blocked by PreToolUse hook: no destructive deletes outside ./tmp" \
	"the PreToolUse block never rendered its refusal cell, or the cell no longer names its event"
expect_has "$frame" -F "Context added by PostToolUse hook" \
	"the PostToolUse hook left no dim provenance row naming its event on the cell it annotated"
expect_has "$frame" -F "drwxr-xr-x" "the allowed call lost its own output"
# The cell is the transcript's record; the model-only instruction is not.
expect_lacks "$frame" -F "Do not retry the same call" "the model-facing instruction was committed to scrollback"
expect_has "$frame" -F "● Ran 1 Stop hook (ctrl+o to expand)" "the Stop hook left no cell inline — its block was invisible again"
expect_has "$frame" -F "so this paragraph is the round it" "the Stop hook's block bought no continuation round"
expect_lacks "$frame" -F "hooks/stop.sh" "the Stop hook's command reached the inline cell — it belongs to Ctrl+O"

# A refused call wears `✗` rather than `●` (docs/ui/tool-streaming.md), so the
# anchor is the command itself. Its three rows follow in order: the refusal
# line, the hook, the file.
blocked="$(below 'Bash(rm -rf build/)' 3)"
expect_has "$(printf '%s\n' "$blocked" | sed -n 1p)" -F "Blocked by PreToolUse hook" \
	"the blocked call produced output of its own; it must never have run (saw: $blocked)"
expect_has "$(printf '%s\n' "$blocked" | sed -n 2p)" -F "Hook: ~/.zeroth/hooks/no-deletes.sh" \
	"the refusal cell did not name the hook that refused (saw: $blocked)"
expect_has "$(printf '%s\n' "$blocked" | sed -n 3p)" -F "Config: ~/.zeroth/hooks.json" \
	"the refusal cell did not name the hooks.json its hook is configured in (saw: $blocked)"
stop_row="$(below '● Ran 1 Stop hook (ctrl+o to expand)' 1)"
expect_has "$stop_row" -F "⎿  Stop hook feedback: Before you finish, explain what a Stop hook does." \
	"the Stop hook's cell lost the feedback row under its header (saw: $stop_row)"

# Ctrl+O: the transcript, top (the refusal is kept) and bottom (the expanded
# cell). Expanded, the cell is three rows — the command and how long it ran,
# the hooks.json, then what it said. The refusal cell names that same
# hooks.json, so these rows must be read where they are, not grepped for.
keys "$S72" C-o
sleep 0.6
keys "$S72" Home
sleep 0.3
overlay_top="$(tmux capture-pane -t "$S72" -p)"
dump "overlay top (the hook block in the transcript)" "$overlay_top"
expect_has "$overlay_top" -F "Blocked by PreToolUse hook" "the Ctrl+O transcript lost the hook's refusal"

keys "$S72" End
sleep 0.3
overlay_tail="$(tmux capture-pane -t "$S72" -p)"
dump "overlay tail (the Stop hook's expanded cell)" "$overlay_tail"
expanded="$(printf '%s\n' "$overlay_tail" | awk '/● Ran 1 Stop hook *$/ { for (i = 0; i < 3 && (getline line) > 0; i++) print line; exit }')"
expect_has "$(printf '%s\n' "$expanded" | sed -n 1p)" -E "⎿  ~/\.zeroth/hooks/stop\.sh \([0-9.]+m?s\)" \
	"the Ctrl+O cell lost the hook that ran, or how long it ran (saw: $expanded)"
expect_has "$(printf '%s\n' "$expanded" | sed -n 2p)" -F "Config: ~/.zeroth/hooks.json" \
	"the Ctrl+O cell lost the hooks.json its hook is configured in (saw: $expanded)"
expect_has "$(printf '%s\n' "$expanded" | sed -n 3p)" -F "⎿  Stop hook feedback: Before you finish" \
	"the Ctrl+O cell lost what the hook said (saw: $expanded)"

keys "$S72" q
sleep 0.3
tmux kill-session -t "$S72" 2>/dev/null || true
