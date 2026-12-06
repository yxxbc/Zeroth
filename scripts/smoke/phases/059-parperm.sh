#!/usr/bin/env bash
# Phase 59 — the conversation stays VISIBLE through a batch's back-to-back prompts

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# The batch's two gated Bash calls fire with no pause between the first cell
# resolving and the second request arriving — the hardest timing the covering
# prompt has to survive. While each prompt is up, everything above it must be
# real conversation (just-sent message, previous turn, both ⎿ Waiting cells,
# then the first call's finished cell), and the close must purge-rebuild into a
# whole screen: box flush at the bottom, every message exactly once.
S59="${S}_parperm"
launch "$S59" 80 44

# until_pane has|lacks MARKER — sample the pane until MARKER appears (or is
# gone), printing the capture that satisfied it. A turn counts as settled only
# once the status line has been seen: on a loaded machine the pre-first-frame
# screen also lacks it, and breaking there races the turn.
until_pane() {
	local want="$1" marker="$2" cap="" i
	for ((i = 0; i < 300; i++)); do
		cap="$(tmux capture-pane -t "$S59" -p)"
		if [ "$want" = has ]; then
			printf '%s' "$cap" | grep -qF "$marker" && { printf '%s\n' "$cap"; return 0; }
		else
			printf '%s' "$cap" | grep -qF "$marker" || { printf '%s\n' "$cap"; return 0; }
		fi
		sleep 0.05
	done
	printf '%s\n' "$cap"
	return 1
}

# Three turns first, so the composer sits flush at the bottom: a short
# conversation's prompt would fit below and cover nothing.
for msg in "hello there" "tell me more about it" "and a little more"; do
	submit "$S59" "$msg"
	wait_for 20 "$S59" -F "esc to interrupt"
	sleep 0.6
	until_pane lacks "esc to interrupt" >/dev/null
	sleep 0.3
done

submit "$S59" "parallel permission demo"
prompt1="$(until_pane has "Do you want to proceed?")"
dump "pane with the first prompt (sudo whoami) open" "$prompt1"

tmux send-keys -t "$S59" -l "1"
prompt2="$(until_pane has "Ping google.com 4 times")"
dump "pane with the second prompt (ping) open" "$prompt2"

tmux send-keys -t "$S59" -l "1"
until_pane has "Both commands are done" >/dev/null
until_pane lacks "esc to interrupt" >/dev/null
sleep 0.5
final="$(tmux capture-pane -t "$S59" -p)"
dump "final pane (the conversation must be whole)" "$final"

# The footer is the box's last row: row 44 of 44 means it is back flush.
footer_row="$(printf '%s\n' "$final" | grep -nF 'dummy_model_name ·' | tail -1 | cut -d: -f1)"
history="$(tmux capture-pane -t "$S59" -p -S -200)"
echoed="$(printf '%s\n' "$history" | grep -cF '❯ parallel permission demo')"

tmux kill-session -t "$S59" 2>/dev/null

# --- the checks -------------------------------------------------------------
if [ -z "$prompt1" ]; then
	fail "the first permission prompt never showed"
fi
# The previous turn is pinned by its REPLY, not its user message: with three
# demo turns on a 30-row pane the older rows live in real scrollback (Phase 58
# covers that with `-S`). What matters here is that the rows above the prompt
# are visible conversation, not a covered void.
expect_has "$prompt1" -F "❯ parallel permission demo" "the just-sent user message is hidden while the first prompt is up"
expect_has "$prompt1" -F "$SETTLED_REPLY" "the previous turn is hidden while the first prompt is up"
waiting="$(printf '%s\n' "$prompt1" | grep -cF "⎿  Waiting…")"
[ "$waiting" -ge 2 ] || fail "the batch's two pending calls don't both show ⎿ Waiting… ($waiting seen)"

if [ -z "$prompt2" ]; then
	fail "the second permission prompt never showed"
fi
expect_has "$prompt2" -F "❯ parallel permission demo" "the user message is hidden while the second prompt is up"
expect_has "$prompt2" -F "a terminal is required" "the first call's finished cell is hidden while the second prompt is up"

[ "${footer_row:-0}" = 44 ] || fail "after the prompts the footer sits on row ${footer_row:-none} of 44 (the box is not back flush at the bottom)"
expect_has "$final" -F "a terminal is required" "the first call's cell is missing from the final conversation"
[ "${echoed:-0}" = 1 ] || fail "'❯ parallel permission demo' appears $echoed times in scrollback+screen (the close rebuild lost or duplicated a row)"
