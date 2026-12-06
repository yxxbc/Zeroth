#!/usr/bin/env bash
# Phase 26 — a large BRACKETED PASTE collapses to a compact "[Pasted Content N chars]" plac

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# A large bracketed paste is summarized, not dumped: the composer should hold a
# "[Pasted Content N chars]" placeholder (docs/input/paste.md). Since term::init
# turns bracketed paste on, tmux's `paste-buffer -p` wraps the buffer in the
# ESC[200~/ESC[201~ markers and the app receives a single Event::Paste. That
# differs from phase 6, where `send-keys -l` types raw keystrokes one by one.
paste_sess="${S}_paste"
launch "$paste_sess" 80 24

# 1500 characters — comfortably past the 1000-char placeholder threshold.
big_text="$(printf '%*s' 1500 '' | tr ' ' 'P')"
tmux set-buffer -- "$big_text"
tmux paste-buffer -p -t "$paste_sess"
pasted="$(wait_pane 2 "$paste_sess" -F "[Pasted Content 1500 chars]")"
dump "captured pane (large bracketed paste → placeholder)" "$pasted"

# Backspace must delete the placeholder as one atom rather than nibbling at
# its ~27 characters.
keys "$paste_sess" BSpace
placeholder_gone() { ! pane_has "$paste_sess" -F "[Pasted Content"; }
poll 2 placeholder_gone
after_backspace="$(pane "$paste_sess")"
dump "captured pane (after one Backspace — placeholder gone)" "$after_backspace"

# The /model picker's type-to-search field must also accept a bracketed paste
# (docs/providers/llm.md): model ids get copied far more often than typed, and
# a swallowed paste used to do nothing. This dummy backend has no provider
# key, so the picker shows its /login hint; what matters is that the pasted id
# shows up in the search field (echoed on the `❯` filter row), not the draft.
type_text "$paste_sess" "/model"
sleep 0.3
keys "$paste_sess" Enter
sleep 0.6
tmux set-buffer -- "openai/gpt-4o-mini"
tmux paste-buffer -p -t "$paste_sess"
model_pasted="$(wait_pane 2.5 "$paste_sess" -F "openai/gpt-4o-mini")"
dump "captured pane (bracketed paste into the /model search)" "$model_pasted"
tmux kill-session -t "$paste_sess" 2>/dev/null

note "a large bracketed paste collapses to the '[Pasted Content N chars]' placeholder rather than dumping raw text (docs/input/paste.md)"
expect_has "$pasted" -F "[Pasted Content 1500 chars]" \
	"a large bracketed paste did not collapse into the '[Pasted Content 1500 chars]' composer placeholder"
expect_lacks "$pasted" -E 'P{20,}' \
	"the pasted text appeared in full instead of behind the placeholder"
expect_lacks "$after_backspace" -F "[Pasted Content" \
	"one Backspace failed to remove the whole '[Pasted Content …]' placeholder (atomic delete regressed)"
expect_has "$model_pasted" -F "openai/gpt-4o-mini" \
	"a bracketed paste into the /model search never reached the filter (swallowed paste regressed)"
expect_has "$model_pasted" -F "No provider set up yet" \
	"the /model picker was not open when the paste arrived (this phase tested nothing)"
