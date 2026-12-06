#!/usr/bin/env bash
# Phase 128 — an unanswered question times out and the agent carries on

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# The AskUserQuestion modal counts idle seconds (ZEROTH_ASK_TIMEOUT_SECS=8).
# The demo asks two questions: an answer starts the clock again, a stray key
# restarts it too, and only true silence lets it expire. On expiry the red
# "User did not finish answering within 8s" cell must keep the answer that was
# given, the turn must continue to its closing reply, a draft typed before the
# modal must return to the composer, and Ctrl+D must show the model read the
# keep-working result — never the decline's stop-and-wait text.
ask_sess="${S}_asktimeout"
ask_app="env $CFG_ENV_NOHIST ZEROTH_STARTUP_DELAY_MS=800 ZEROTH_ASK_TIMEOUT_SECS=8 $BIN"
launch "$ask_sess" 100 44 "$ask_app"
submit "$ask_sess" "ask me some questions"
sleep 0.3
type_text "$ask_sess" "a draft typed while it asks"

modal="$(wait_pane 10 "$ask_sess" -F "Timeout: ")" || fail "the modal's countdown never appeared"
dump "countdown in the modal's closing rule" "$modal"

# "2" chooses Latte on the first question; the same key restarts the idle clock.
type_text "$ask_sess" "2"
sleep 4
before_expiry="$(pane "$ask_sess")"
keys "$ask_sess" Down
restarted="$(wait_pane 3 "$ask_sess" -F "Timeout: 0:08")" ||
	fail "a keypress did not restart the idle clock (no 0:08 after Down)"
dump "Down restarted the countdown" "$restarted"

# The original deadline has passed, but the Down key reset it, so it stays open.
sleep 6
still_open="$(pane "$ask_sess")"
dump "still waiting after the first deadline" "$still_open"

# Left alone, it expires and the turn proceeds.
carried="$(wait_pane 15 "$ask_sess" -F "$SETTLED_REPLY")" ||
	fail "the turn did not continue after the timeout"
settled="$(wait_settled 10 "$ask_sess" -F "a draft typed while it asks")" ||
	fail "the draft did not return to the composer"
dump "timed out, turn continued, draft restored" "$settled"

keys "$ask_sess" C-d
context="$(wait_pane 5 "$ask_sess" -F "is not available")"
dump "Ctrl+D: the tool result the model received" "$context"
# The context page wraps under the ⎿ gutter; collapse newlines and indentation
# to single spaces before matching a sentence that crosses rows.
flat_context="$(printf '%s' "$context" | tr '\n' ' ' | tr -s ' ')"
keys "$ask_sess" C-d
tmux kill-session -t "$ask_sess" 2>/dev/null

note "AskUserQuestion idle timeout: countdown, key restart, expiry, result cell, carry-on, draft"
expect_has "$modal" -F "What's your favorite way to drink coffee?" "the modal displayed the wrong question"
expect_has "$before_expiry" -E "Timeout: 0:0[3-5]" "the countdown did not tick down while idle"
expect_has "$still_open" -F "Timeout: " "the question expired at the deadline the keypress replaced"
expect_has "$carried" -F "User did not finish answering within 8s" "the timeout cell's headline is missing"
expect_has "$carried" -F "→ Latte" "the timeout cell lost the answer given before the user left"
expect_has "$carried" -F "carrying on without you" "the demo did not continue after the timeout"
expect_has "$settled" -F "❯ a draft typed while it asks" "the composer draft was not restored"
expect_lacks "$settled" -F "Timeout: " "the countdown survived its question"
expect_has "$flat_context" -F "did not respond for 8s and is not available. Continue working with the answers below" \
	"the model did not receive the keep-working result"
expect_has "$flat_context" -F "Latte" "the model did not receive the answer given before the user left"
expect_lacks "$flat_context" -F "STOP what you are doing" "the model received the decline's stop-and-wait text instead"
