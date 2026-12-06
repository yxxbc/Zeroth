#!/usr/bin/env bash
# Phase 93 — the Ctrl+D view's CLASSIFIER PAGE

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Auto mode's reviewer decides from a small task context — the user's recent
# requests plus a one-liner per action — and that context is invisible
# everywhere else: the request itself is silent and the tool cell reports only
# the outcome (docs/state/permissions.md). So the Ctrl+D overlay carries a
# second tab for it. This phase walks the whole overlay: it opens on the LLM
# page, Tab reaches the classifier page (title, the hint back, and the mode
# note that must always be present), Tab returns, and closing restores screen
# and scrollback byte for byte. The dummy backend keeps no classifier log (its
# offline auto demo answers from the pure `auto_verdict` heuristic), so the
# classifier body here is the placeholder; the live block is covered by the
# classifier unit tests and tests/live_openrouter.rs.

S93="${S}_classifier"
launch "$S93" 90 24
submit "$S93" "hello"

if ! wait_summaries 15 "$S93" 1 >/dev/null; then
	fail "the reply never finished, so the round trip proves nothing"
fi
sleep 0.3

# One local vocabulary for the whole walk: capture the screen, wait for a
# fixed string on it, and test for the absence of one.
frame93() { tmux capture-pane -t "$S93" -p "$@"; }
await93() { wait_pane 10 "$S93" -F "$1" >/dev/null; }
gone93() { lacks "$(frame93)" -F "$1"; }

plain_before="$(frame93)"
scroll_before="$(frame93 -S -60)"

# --- open on the LLM page, flip to the classifier, flip back ---
keys "$S93" C-d
await93 "C O N T E X T" || fail "Ctrl+D did not open on the LLM context page"
llm_page="$(frame93)"
expect_has "$llm_page" -F "C O N T E X T" "Ctrl+D did not open on the LLM context page"
expect_has "$llm_page" -F "tab for classifier context" "the LLM page never advertises its other half"

keys "$S93" Tab
await93 "C L A S S I F I E R" || fail "Tab did not flip to the classifier page"
classifier_page="$(frame93)"
dump "Ctrl+D, Tab — the classifier page" "$classifier_page"
expect_has "$classifier_page" -F "C L A S S I F I E R" "Tab did not flip to the classifier page"
expect_has "$classifier_page" -F "tab for llm context" "the classifier page never points back"
# The mode note is unconditional, so the page can never look as though the
# classifier is deciding when it is not. The suite pins manual mode, whose note
# says the log exists but is only consulted in auto.
expect_has "$classifier_page" -E "auto mode|disabled" "no mode note above the block"

keys "$S93" Tab
await93 "C O N T E X T" || fail "Tab did not flip back to the LLM context page"

# --- close, and prove the round trip left the terminal untouched ---
keys "$S93" C-d
wait_for 10 "$S93" -E '^❯' || fail "Ctrl+D did not close back onto the composer"
sleep 0.3

plain_after="$(frame93)"
scroll_after="$(frame93 -S -60)"
if [ "$plain_before" != "$plain_after" ]; then
	fail "the Ctrl+D round trip changed the screen"
	printf 'before:\n%s\nafter:\n%s\n' "$plain_before" "$plain_after" >&2
fi
if [ "$scroll_before" != "$scroll_after" ]; then
	fail "the Ctrl+D round trip lost or doubled scrollback rows"
fi

# --- the open page is remembered, and q closes from it ---
keys "$S93" C-d
await93 "C O N T E X T" || fail "Ctrl+D did not reopen the overlay"
keys "$S93" Tab
await93 "C L A S S I F I E R" || fail "Tab did not flip to the classifier page on the second visit"
keys "$S93" C-d
wait_for 10 "$S93" -E '^❯' || fail "the overlay did not close after the second visit"
keys "$S93" C-d
await93 "C L A S S I F I E R" || fail "the view did not reopen on the page it was left on"

keys "$S93" -l "q"
poll 10 gone93 "C L A S S I F I E R" || fail "q did not close the view from the classifier page"

tmux kill-session -t "$S93" 2>/dev/null
