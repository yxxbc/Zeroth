#!/usr/bin/env bash
# Phase 42 — BACKGROUND SHELLS

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# BACKGROUND SHELLS (docs/tools/background.md). A long-running `!` command can
# be pushed into the background with Ctrl+B. From there the cell settles onto
# the fixed row `⎿ Running in the background (↓ to manage)`, the footer picks
# up `· 1 shell`, and ↓ LIGHTS THAT COUNT in cyan while the rest of the footer
# stays as it was — no band opens yet; Enter does that. The manager's list page
# leads (another Enter) to a details page whose output box tails the still-live
# stream. Pressing `x` stops the shell and commits the red `was stopped by the
# user` notice; with no shell left the manager dismisses itself, returning the
# composer and the shell-less footer rather than lingering on an empty
# `No tasks currently running` page.
BG="${S}_background"

# One short command line (the notice headline has to fit a single row at 80
# columns), with the slow stream itself in a script file. The file lives at
# the tree root so the displayed path stays short.
stream="$SMOKE_TMP/b.sh"
cat >"$stream" <<'EOS'
n=0
while [ "$n" -lt 400 ]; do
	printf 'bgline%s\n' "$n"
	n=$((n + 1))
	sleep 0.05
done
EOS

# Run it from the short `~/work` cwd: this phase asserts the footer TAIL
# (`· 1 shell`), which a deep checkout path would push off an 80-column row.
launch -c "$(work_dir)" "$BG" 80 24 "$APP_ABS"
submit "$BG" "!sh $stream"

# The Ctrl+B hint is deliberately late (TOOL_BACKGROUND_HINT_DELAY, 3s). Early
# on the command is plainly executing — its `⎿ Running…` row is up — yet the
# hint must still be absent: a command that finishes at once should never
# flash it.
sleep 0.6
early_frame="$(pane "$BG")"
dump "early in the run — Running… but no Ctrl+B hint yet" "$early_frame"

# A few seconds in, the running `!` cell grows its live-only Ctrl+B hint.
hint_frame="$(wait_pane 8 "$BG" -F "(ctrl+b to run in background)")"
dump "running ! command with the Ctrl+B hint" "$hint_frame"

# Ctrl+B hands the child to the registry: the cell resolves to the fixed
# backgrounded row and the footer starts counting shells.
keys "$BG" C-b
wait_for 3 "$BG" -F "Running in the background (↓ to manage)"
wait_for 3 "$BG" -F "· 1 shell"
cell_frame="$(pane "$BG")"
dump "cell resolved backgrounded + footer count" "$cell_frame"

# ↓ from the empty composer FOCUSES the footer's shell count instead of
# opening anything — it lights up on the default theme's accent, Catppuccin
# Zeroth's sky `#89DCEB`, SGR `48;2;127;233;245` (captured with -e;
# docs/ui/theme.md, `ui/palette.rs`) — while the model/cwd segments hold
# their place and no band appears.
keys "$BG" Down
sleep 0.3
focus_frame="$(pane "$BG")"
focus_ansi="$(pane "$BG" -e)"
dump "↓ lights the footer's shell indicator (no band yet)" "$focus_frame"

# Enter steps into the manager band, on its list page.
keys "$BG" Enter
sleep 0.3
list_frame="$(pane "$BG")"
dump "the ↓ manager list" "$list_frame"

# A second Enter opens the details page; its output box tails the stream.
keys "$BG" Enter
wait_for 3 "$BG" -F "Shell details"
wait_for 3 "$BG" -F "bgline"
details_frame="$(pane "$BG")"
dump "the details page with live output" "$details_frame"

# The box keeps following the stream: the newest visible line number advances.
newest() { printf '%s\n' "$1" | grep -oE 'bgline[0-9]+' | tail -1; }
seq_before="$(newest "$details_frame")"
seq_after="$seq_before"
try=0
while [ "$try" -lt 30 ]; do
	later_frame="$(pane "$BG")"
	seq_after="$(newest "$later_frame")"
	if [ -n "$seq_after" ] && [ "$seq_after" != "$seq_before" ]; then
		break
	fi
	try=$((try + 1))
	sleep 0.2
done

# `x` stops the shell: the red notice commits and, every shell now gone, the
# manager shuts itself so the composer's prompt row comes back.
keys "$BG" x
manager_gone() {
	pane_has "$BG" -S -40 -- -F "was stopped by the user" &&
		! pane_has "$BG" -S -40 -- -F "Shell details"
}
poll 4 manager_gone
stopped_frame="$(pane "$BG" -S -40)"
dump "stopped notice + the band closed behind it" "$stopped_frame"

# No Esc required — the band left on its own and the footer stopped counting.
sleep 0.3
closed_frame="$(pane "$BG")"
tmux kill-session -t "$BG" 2>/dev/null

expect_lacks "$early_frame" -F "(ctrl+b to run in background)" "the Ctrl+B hint showed immediately (it must wait a few seconds so a fast command never flashes it)"
expect_has "$early_frame" -F "Running…" "the ! command was not visibly running early in its run (can't trust the no-hint check)"
expect_has "$hint_frame" -F "(ctrl+b to run in background)" "the running ! command never showed the Ctrl+B hint (even after the delay)"
expect_has "$cell_frame" -F "Running in the background (↓ to manage)" "Ctrl+B did not resolve the cell as backgrounded"
expect_has "$cell_frame" -F "· 1 shell" "the footer never counted the running background shell"

# ↓ must only focus the count. In the one screen mode the program ships the
# count lives on the session bar (docs/ui/redesign.md §1.11), so the whole bar
# row still reads `● main · 1 shell` while the count wears the accent fill, and
# the status row beneath it is untouched — the manager is nowhere on screen yet.
expect_has "$focus_frame" -F "● main · 1 shell" "↓ did not keep the bar row (● main · 1 shell) while highlighting the shell count"
expect_has "$focus_frame" -E 'dummy_model_name · .*manual' "↓ disturbed the status row beneath the bar"
expect_lacks "$focus_frame" -F "1 active shell" "↓ opened the manager band outright (it must light the footer indicator and wait for Enter)"
expect_has "$focus_ansi" '48;2;127;233;245' "the focused shell indicator is not painted on the cyan background"

expect_has "$list_frame" -F "Background" "Enter on the lit indicator did not open the manager list (title)"
expect_has "$list_frame" -F "1 active shell" "the manager list is missing its active-shell count"
expect_has "$list_frame" -F "(running)" "the manager list does not mark the shell as running"
expect_has "$list_frame" -F "↑/↓ to select · Enter to view · x to stop · Esc to close" "the manager list is missing its key hints"

expect_has "$details_frame" -F "Shell details" "the details page is missing its title"
expect_has "$details_frame" -F "Status:   running" "the details page does not report the shell as running"
expect_has "$details_frame" -F "Runtime:" "the details page is missing the runtime field"
expect_has "$details_frame" -F "Showing" "the details page has no output box"
if [ -z "$seq_after" ] || [ "$seq_after" = "$seq_before" ]; then
	fail "the details output box did not stream (stuck at ${seq_before:-nothing})"
fi

expect_has "$stopped_frame" -F "was stopped by the user" "stopping the shell committed no notice"
expect_lacks "$closed_frame" -F "No tasks currently running" "stopping the last shell left the manager on its empty page"
expect_lacks "$closed_frame" -F "Shell details" "stopping the last shell left the details page open"
expect_lacks "$closed_frame" -F "active shell" "stopping the last shell left the manager band open"
expect_has "$closed_frame" -E 'dummy_model_name · ' "the composer/footer did not come back after the band closed"
expect_lacks "$closed_frame" -F "· 1 shell" "the footer still counts a shell after the stop"
