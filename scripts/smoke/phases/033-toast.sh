#!/usr/bin/env bash
# Phase 33 — transient TOASTS above the box

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# A toast is a one-line status message that clears itself after a few seconds
# instead of committing a scrollback bullet (docs/ui/toast.md). This phase pins
# both halves of that contract and three mid-turn cases:
#
#   /copy   — the confirmation APPEARS and then VANISHES (a committed message
#             would still be there five seconds later).
#   /resume — refuses to run mid-turn, and says so in a toast rather than a
#             bullet.
#   /model  — no longer refuses: it opens its inline picker, replacing ONLY the
#             composer, so the running turn's status line stays above it (the
#             reported bug was the picker taking the whole region;
#             docs/providers/llm.md, the ↓ manager band's rule).
#   /login  — opens the same way over the same live turn, on the sign-in fork.
#
# A 2s startup delay widens the pre-stream pause so each mid-turn key reliably
# lands while the turn is still active.
S33="${S}_toast"
launch "$S33" 80 24 "env $CFG_ENV ZEROTH_STARTUP_DELAY_MS=2000 $BIN"

# One finished turn first: /copy needs something to confirm.
submit "$S33" "hello there"
previous=""
for _ in $(seq 1 90); do # up to ~18s — the reply landed AND the screen stopped moving
	current="$(tmux capture-pane -t "$S33" -p)"
	if printf '%s' "$current" | grep -qF "$SETTLED_REPLY" && [ "$current" = "$previous" ]; then
		break
	fi
	previous="$current"
	sleep 0.2
done

slash() { # slash COMMAND — type it, let the composer settle, then send it
	tmux send-keys -t "$S33" -l "$1"
	sleep 0.3
	tmux send-keys -t "$S33" Enter
}

slash "/copy"
toast_shown="$(wait_pane 2 "$S33" -F "Copied last message to clipboard")"
dump "pane with the /copy toast shown" "$toast_shown"

# Past the ~4s TTL the row must be gone again — that is what makes it a toast.
sleep 5
toast_cleared="$(tmux capture-pane -t "$S33" -p)"
dump "pane ~5s later (the toast has cleared)" "$toast_cleared"

# Mid-turn the running turn must be protected from /resume, and the refusal is
# a toast.
submit "$S33" "second question"
sleep 0.3 # inside the 2s pre-stream pause: the turn is active
slash "/resume"
toast_resume="$(wait_pane 1.5 "$S33" -F "/resume is disabled while a task is in progress")"
dump "pane with the mid-turn /resume toast" "$toast_resume"

# /model opens its picker instead of refusing. No provider key is configured in
# the smoke environment, so the picker lands on its needs-login hint — proof it
# opened. The status line above it proves it took the composer slot only.
slash "/model"
toast_model="$(wait_pane 1.5 "$S33" -F "run /login to add one")"
dump "pane with /model opened mid-turn" "$toast_model"

# /login opens over the same live turn, on the flow's ROOT (Phase 103 asks how
# you sign in before listing providers, so the provider step's `Keys are saved
# to` hint belongs to a later page and is not what appears here).
tmux send-keys -t "$S33" Escape
sleep 0.3
slash "/login"
toast_login=""
for _ in $(seq 1 15); do
	toast_login="$(tmux capture-pane -t "$S33" -p)"
	printf '%s' "$toast_login" | grep -qF "Sign in with an API key" && break
	sleep 0.1
done
dump "pane with /login opened mid-turn" "$toast_login"

tmux kill-session -t "$S33" 2>/dev/null

expect_has "$toast_shown" -F "Copied last message to clipboard" \
	"/copy did not show the 'Copied last message to clipboard' toast"
expect_lacks "$toast_cleared" -F "Copied last message to clipboard" \
	"the toast did NOT self-clear after its TTL (a transient toast must vanish, not persist like a scrollback bullet)"
expect_has "$toast_resume" -F "/resume is disabled while a task is in progress" \
	"mid-turn /resume did not show the disabled toast"
expect_has "$toast_model" -F "run /login to add one" \
	"mid-turn /model did not open the inline picker (it should no longer be blocked while a task runs)"
expect_has "$toast_model" -F "esc to interrupt" \
	"the mid-turn /model picker hid the status indicator — it must replace the composer only, keeping the streaming strip above it"
expect_has "$toast_login" -F "Sign in with an API key" \
	"mid-turn /login did not open the inline onboarding flow"
expect_has "$toast_login" -F "esc to interrupt" \
	"the mid-turn /login flow hid the status indicator — it must replace the composer only"
