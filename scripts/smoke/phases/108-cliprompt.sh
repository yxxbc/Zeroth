#!/usr/bin/env bash
# Phase 108 — the [PROMPT] CLI shortcut and the --help page

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Two surfaces meet here (docs/cli/cli.md).
#
# The trailing [PROMPT]: `zeroth "hello there"` boots straight into that turn —
# bubble, streamed reply and Done summary, with no key pressed — and quitting
# still prints the resume hint. `--resume {id} "again please"` reloads the
# transcript and runs the prompt as the next turn in the SAME rollout file;
# `-c "…"` does the same for the newest session here.
#
# The --help page: on a tty it opens on `Zeroth` in the bold-cyan heading
# escape and carries the [PROMPT] argument; through a pipe the same words
# arrive with no escape at all; a grammar error ends in clap's trailer with
# exit 2.
#
# The pane has to outlive the app to keep what it prints after restore, so each
# launch is wrapped in a shell that parks the pane open afterwards.
S108="${S}_cliprompt"
sessions="$(mktemp -d "$SMOKE_TMP/cliprompt.XXXXXX")"
app="env $CFG_ENV_NOHIST ZEROTH_SESSIONS_DIR=$sessions ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN"

# park CMD — run CMD in a pane-sized shell that stays open once it exits.
park() { printf '%s; echo CLI_APP_EXITED; sleep 60' "$1"; }
pane_now() { tmux capture-pane -t "$S108" -p "$@"; }

tmux new-session -d -s "$S108" -x 80 -y 24 "$(park "$app \"$USER_MSG\"")"
first="$(wait_summaries 20.1 "$S108" 1 -S -60)" # settles with no key pressed
dump "zeroth \"$USER_MSG\" — the turn ran from the command line" "$first"

tmux send-keys -t "$S108" C-c # quit; the composer is empty
wait_for 4 "$S108" -F "CLI_APP_EXITED"
after_quit="$(pane_now -S -80)"
hint_id="$(printf '%s\n' "$after_quit" | sed -n 's/.*--resume \([a-f0-9-]*\).*/\1/p' | tail -1)"
tmux kill-session -t "$S108" 2>/dev/null

# --resume {id} "prompt": the transcript comes back and the prompt runs next,
# so the pane holds two summaries.
tmux new-session -d -s "$S108" -x 80 -y 24 "$(park "$app --resume $hint_id \"again please\"")"
resumed="$(wait_summaries 20.1 "$S108" 2 -S -100)"
sleep 0.3
dump "--resume {id} \"again please\" — reloaded, then the prompt's turn" "$resumed"
tmux kill-session -t "$S108" 2>/dev/null

# -c "prompt": the newest session here, plus a third turn.
tmux new-session -d -s "$S108" -x 80 -y 24 "$(park "$app -c \"and once more\"")"
continued="$(wait_summaries 20.1 "$S108" 3 -S -140)"
sleep 0.3
rollouts="$(find "$sessions" -type f -name 'rollout-*.jsonl' | wc -l | tr -d ' ')"
dump "-c \"and once more\" (rollout files: $rollouts)" "$(printf '%s\n' "$continued" | tail -20)"
tmux kill-session -t "$S108" 2>/dev/null

# The help page on a real tty. tmux re-encodes the binary's `ESC[1;36m` as its
# own `ESC[1m ESC[36m`, so the assertion looks for the cyan `36m` immediately
# before the word rather than for the binary's exact sequence.
tmux new-session -d -s "$S108" -x 100 -y 40 "$(park "$BIN --help")"
wait_for 4 "$S108" -F "CLI_APP_EXITED"
help_styled="$(pane_now -e -S -400)"
help_text="$(pane_now -S -400)"
dump "--help on the pane's tty" "$(printf '%s\n' "$help_text" | head -24)"
tmux kill-session -t "$S108" 2>/dev/null

# The same page with NO_COLOR set. The suite unsets NO_COLOR for its own
# fixtures — colour is what nine assertions read — which would leave the
# behaviour it honours untested. Pinned here, where it is ours: cli::colour_enabled
# must fall back to HelpStyle::Plain, keeping every word and dropping every escape.
tmux new-session -d -s "$S108" -x 100 -y 40 "$(park "env NO_COLOR=1 $BIN --help")"
wait_for 4 "$S108" -F "CLI_APP_EXITED"
help_plain_styled="$(pane_now -e -S -400)"
help_plain="$(pane_now -S -400)"
dump "--help on a tty under NO_COLOR=1" "$(printf '%s\n' "$help_plain" | head -6)"
tmux kill-session -t "$S108" 2>/dev/null

# …and through a pipe: the same words, no escape anywhere.
piped="$("$BIN" --help 2>&1)"
piped_status=$?
grammar="$("$BIN" fix "the bug" 2>&1)"
grammar_status=$?
dump "a grammar error → exit $grammar_status" "$grammar"
rm -rf "$sessions" 2>/dev/null

# --- the checks -------------------------------------------------------------
expect_has "$first" -F "❯ $USER_MSG" "the command-line prompt was not committed as the user bubble"
expect_has "$first" -F "$EXPECT_REPLY" "the command-line prompt's turn never streamed its reply"
expect_has "$first" -E "^$SUMMARY_RE" "the command-line prompt's turn never settled"

expect_has "$after_quit" -F "Resume this session with:" "quitting the shortcut's session printed no resume hint"
[ -n "$hint_id" ] || fail "no '--resume {id}' line under the hint"

expect_has "$resumed" -F "❯ $USER_MSG" "--resume {id} \"prompt\" did not reload the first turn"
expect_has "$resumed" -F "❯ again please" "--resume {id} \"prompt\" did not run the prompt as the next turn"
[ "$(count_summaries "$resumed")" -ge 2 ] || fail "the resumed session's prompt turn never settled"

expect_has "$continued" -F "❯ and once more" "-c \"prompt\" did not run the prompt as the next turn"
[ "$rollouts" = 1 ] || fail "the prompt turns should append to the SAME rollout file, found $rollouts files"

title_line="$(printf '%s\n' "$help_text" | head -1)"
[ "$title_line" = "Zeroth" ] || fail "--help on a tty does not open on 'Zeroth' (got '$title_line')"
expect_has "$help_styled" -F "36mZeroth" "--help on a tty does not wear the bold-cyan heading escape on its title"
expect_has "$help_styled" -F "36mUsage:" "--help on a tty does not wear the heading escape on 'Usage:'"
expect_has "$help_text" -F "[PROMPT]" "--help does not name the [PROMPT] argument"

plain_title="$(printf '%s\n' "$help_plain" | head -1)"
[ "$plain_title" = "Zeroth" ] || fail "--help under NO_COLOR=1 does not open on 'Zeroth'"
expect_has "$help_plain" -F "Usage:" "--help under NO_COLOR=1 lost its 'Usage:' section"
if printf '%s' "$help_plain_styled" | grep -qE "3[0-9]m|1m"; then
	fail "--help under NO_COLOR=1 still wears an SGR escape"
	printf '%s\n' "$help_plain_styled" | head -4 | cat -v >&2
fi

[ "$piped_status" = 0 ] || fail "piped --help should exit 0 (exit $piped_status)"
piped_title="$(printf '%s\n' "$piped" | head -1)"
[ "$piped_title" = "Zeroth" ] || fail "piped --help should open on 'Zeroth' (got '$piped_title')"
expect_lacks "$piped" -F "$(printf '\033')" "piped --help carries an escape sequence"

[ "$grammar_status" = 2 ] || fail "a grammar error should exit 2, got $grammar_status"
expect_has "$grammar" -F "error: unexpected argument: the bug" "the grammar error does not lead with clap's 'error:' line naming the culprit"
expect_has "$grammar" -F "For more information, try '--help'." "the grammar error does not close on the --help pointer"
