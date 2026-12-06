#!/usr/bin/env bash
# Phase 123 — Esc mid-batch keeps a red cell for EVERY call (running and waiting): on screen, through a rebuild, and in the context

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Esc lands in the middle of a parallel batch (docs/input/interrupt.md,
# docs/tools/parallel-tools.md "Interrupting a batch"). The dummy's "parallel"
# prompt declares three `Bash(ping …)` calls up front, and its chunks are
# slowed so that when Esc arrives the first call still runs and its two
# siblings still read `⎿ Waiting…`.
#
# The contract: each of the three commits a red `⎿ Interrupted by user` cell,
# in batch order and above the `Conversation interrupted` notice, and the
# turn's receipt closes the round beneath the notice. Two regressions are
# covered: dropping the waiting siblings (no cell, and nothing for the next
# request to know about), and committing nothing until a rebuild — the notice
# arrived behind the resolved call while the commit path only inspected the
# finish of history, so the live pane showed just the notice.
#
# The same check then runs from the other side: a cold purge rebuild from
# history must agree with the live commit (each cell exactly once), and Ctrl+D
# must show all three calls, every one answered. Finally the reported variant:
# Esc on the batch's own permission prompt, where both calls still wait.
batch_sess="${S}_batchint"
perm_sess="${S}_batchperm"
BATCH_CMDS=("ping -c 20 google.com" "ping -c 20 facebook.com" "ping -c 20 x.invalid")

# first_row TEXT NEEDLE — 1-based row of the first line holding NEEDLE (0 if
# absent).
first_row() {
	printf '%s\n' "$1" | awk -v needle="$2" 'row == 0 && index($0, needle) { row = NR } END { print row + 0 }'
}
# count_of TEXT NEEDLE — number of lines holding NEEDLE as a literal.
count_of() {
	printf '%s\n' "$1" | grep -cF -- "$2"
}
# receipt_row TEXT — first row holding a committed turn summary, 0 if none.
receipt_row() {
	printf '%s\n' "$1" | awk -v re="$SUMMARY_RE" 'row == 0 && $0 ~ "^" re { row = NR } END { print row + 0 }'
}
# check_cells LABEL TEXT COUNT — each named command has one cell, and the
# text holds COUNT `Interrupted by user` rows.
check_cells() {
	local label="$1" frame="$2" want="$3" cmd copies
	expect_eq "$(count_of "$frame" "Interrupted by user")" "$want" \
		"$label: expected $want '⎿ Interrupted by user' rows, one per call"
	for cmd in "${BATCH_CMDS[@]}"; do
		copies="$(count_of "$frame" "Bash($cmd)")"
		expect_eq "$copies" "1" "$label: the 'Bash($cmd)' cell appears $copies times, expected exactly once"
	done
}

# ---- part 1: Esc while the batch runs ----
launch "$batch_sess" 90 40 \
	"env $CFG_ENV_NOHIST ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS ZEROTH_CHUNK_DELAY_MS=400 $BIN"
submit "$batch_sess" "run three pings in parallel"
wait_for 25 "$batch_sess" -F "Waiting…" ||
	fail "the parallel batch never showed a ⎿ Waiting… sibling"
keys "$batch_sess" Escape
interrupted="$(wait_settled 5 "$batch_sess" -S -60 -- -F "Conversation interrupted")"
dump "after Esc mid-batch, before any rebuild" "$interrupted"

# Every call keeps its cell: the running one and both waiting siblings.
expect_has "$interrupted" -F "Conversation interrupted" \
	"Esc mid-batch did not commit the 'Conversation interrupted' notice"
expect_lacks "$interrupted" -F "Waiting…" "a ⎿ Waiting… cell survived the interrupt (a sibling still live)"
expect_lacks "$interrupted" -F "Running…" "a ⎿ Running… cell survived the interrupt"
expect_lacks "$interrupted" -F "esc to interrupt" "the live status line is still showing after the interrupt"
for cmd in "${BATCH_CMDS[@]}"; do
	expect_has "$interrupted" -F "Bash($cmd)" "the interrupted batch lost its 'Bash($cmd)' cell"
done
expect_eq "$(count_of "$interrupted" "Interrupted by user")" "3" \
	"each of the three calls resolves to its own '⎿ Interrupted by user' row"

# …in batch order, above the notice, which is above the receipt.
row_google="$(first_row "$interrupted" "Bash(ping -c 20 google.com)")"
row_facebook="$(first_row "$interrupted" "Bash(ping -c 20 facebook.com)")"
row_invalid="$(first_row "$interrupted" "Bash(ping -c 20 x.invalid)")"
row_notice="$(first_row "$interrupted" "Conversation interrupted")"
if ! [ "${row_google:-0}" -gt 0 ] || ! [ "${row_google:-0}" -lt "${row_facebook:-0}" ] ||
	! [ "${row_facebook:-0}" -lt "${row_invalid:-0}" ] || ! [ "${row_invalid:-0}" -lt "${row_notice:-0}" ]; then
	fail "the interrupted cells are not in batch order above the notice (google=$row_google facebook=$row_facebook x.invalid=$row_invalid notice=$row_notice)"
fi
row_receipt="$(receipt_row "$interrupted")"
if ! [ "${row_receipt:-0}" -gt "${row_notice:-0}" ]; then
	fail "the interrupted batch's receipt does not sit under the notice (notice=$row_notice receipt=$row_receipt)"
fi
expect_has "$interrupted" -E "^${SUMMARY_RE}[0-9]*s · ≈[0-9][0-9.]*k? tokens$" \
	"the receipt does not carry the turn's estimated tally"

# Ctrl+D replays the whole round: three calls, three answers, no receipt.
keys "$batch_sess" C-d
context="$(wait_settled 5 "$batch_sess" -- -F "C O N T E X T")"
dump "Ctrl+D: the context the next request derives" "$context"
keys "$batch_sess" C-d # close (an idle Esc would arm a backtrack instead)
expect_eq "$(count_of "$context" '→ bash(')" "3" \
	"Ctrl+D does not carry every call of the interrupted batch"
expect_eq "$(count_of "$context" "Interrupted by user")" "3" \
	"Ctrl+D does not answer every interrupted call"
expect_has "$context" -F "[error] Conversation interrupted" "Ctrl+D lost the interrupt notice"
expect_lacks "$context" -E "$SUMMARY_RE" "the receipt reached the model's context — a summary is chrome"

# A width change purge-rebuilds scrollback from history (invariant 3); it
# must agree with the live commit exactly.
tmux resize-window -t "$batch_sess" -x 80 -y 40
rebuilt="$(wait_settled 5 "$batch_sess" -S -200 -- -F "Conversation interrupted")"
dump "after a resize rebuild (scrollback included)" "$rebuilt"
tmux kill-session -t "$batch_sess" 2>/dev/null

check_cells "the rebuild" "$rebuilt" 3
expect_eq "$(count_of "$rebuilt" "Conversation interrupted")" "1" \
	"the rebuild does not show the notice exactly once"
expect_eq "$(count_summaries "$rebuilt")" "1" "the rebuild does not show the receipt exactly once"

# ---- part 2: Esc on the batch's permission prompt ----
# The approve seam runs before a call's ToolStart, so while the first call
# asks both cells still read `⎿ Waiting…`. Closing the prompt purge-rebuilds
# from history — which is why this variant used to show only the first cell.
launch "$perm_sess" 90 40
submit "$perm_sess" "parallel permission demo"
asking="$(wait_pane 20 "$perm_sess" -S -60 -- -F "Do you want to proceed?")"
dump "the batch's first permission prompt" "$asking"
expect_eq "$(count_of "$asking" "Waiting…")" "2" \
	"while the first call asks, both cells of the batch read ⎿ Waiting…"

keys "$perm_sess" Escape
cancelled="$(wait_settled 5 "$perm_sess" -S -60 -- -F "Conversation interrupted")"
dump "after Esc on the prompt" "$cancelled"
keys "$perm_sess" C-d
perm_context="$(wait_settled 5 "$perm_sess" -- -F "C O N T E X T")"
dump "Ctrl+D after Esc on the prompt" "$perm_context"
keys "$perm_sess" C-d
tmux kill-session -t "$perm_sess" 2>/dev/null

expect_has "$cancelled" -F "Conversation interrupted" "Esc on the prompt did not interrupt the turn"
expect_lacks "$cancelled" -F "Waiting…" "a ⎿ Waiting… cell survived Esc on the prompt"
expect_lacks "$cancelled" -F "Do you want to proceed?" "the permission prompt is still open"
for cmd in "sudo whoami" "ping -c 4 google.com"; do
	expect_has "$cancelled" -F "Bash($cmd)" "Esc on the prompt lost the 'Bash($cmd)' cell"
done
expect_eq "$(count_of "$cancelled" "Interrupted by user")" "2" \
	"the asked-about call and its sibling each resolve to '⎿ Interrupted by user'"
expect_eq "$(count_summaries "$cancelled")" "1" \
	"Esc on the prompt does not leave exactly one receipt under the notice"
expect_has "$perm_context" -F 'bash({"command":"sudo whoami"})' \
	"Ctrl+D lost the call the prompt asked about"
expect_has "$perm_context" -F 'bash({"command":"ping -c 4 google.com"})' \
	"Ctrl+D lost the waiting sibling — the model would never know it asked for it"
expect_eq "$(count_of "$perm_context" "Interrupted by user")" "2" \
	"Ctrl+D does not answer both calls of the cancelled batch"
