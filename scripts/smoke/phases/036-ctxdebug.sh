#!/usr/bin/env bash
# Phase 36 — Ctrl+D opens the CONTEXT-DEBUG view

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# The context-debug view (docs/architecture/context.md) is the provider-side
# context window itself, on the alternate screen. Every entry wears a role
# chip (` USER `, ` ASSISTANT `, ` TOOL `) and hangs its text on the `⎿`
# gutter; the conversation appears verbatim, and tool calls appear the way the
# provider receives them: an assistant `→ name(args)` request closed with its
# call id, followed by a TOOL result entry naming that id. The bottom rule
# counts messages, → advances to the next entry, and q returns to the chat.
# The demo's calls form one parallel batch, so one assistant entry carries
# them all and the TOOL results sit beneath its arguments
# (docs/providers/prompt-caching.md) — past the first page of a 24-row
# terminal, which is why the result check pages through the view.
ctx_sess="${S}_context_debug"
# Run in a work dir, not the repo: a developer's own `.zeroth/memory.md` is project
# memory, and it rides in the system prompt under test. Reading it here would make
# the view's content depend on the checkout.
launch -c "$(work_dir ctxdebug)" "$ctx_sess" 80 24 "$APP_ABS"
submit "$ctx_sess" "hello there"
wait_for 20 "$ctx_sess" -E "^$SUMMARY_RE" # settle the turn so the tool batch is in history
keys "$ctx_sess" C-d
sleep 0.4
keys "$ctx_sess" Home # the view opens at the bottom, so rewind to the top first
sleep 0.3
ctx_first="$(pane "$ctx_sess")"
dump "Ctrl+D context-debug view" "$ctx_first"

# Collect every page top-to-bottom: the batch's results follow the entire
# assistant entry, and its `edit` arguments alone fill a page.
ctx_pages="$ctx_first"
for _ in $(seq 1 6); do
	keys "$ctx_sess" NPage
	sleep 0.2
	ctx_pages+=$'\n'"$(pane "$ctx_sess")"
done

# → opens the next message at the top of the body (the row under the title),
# used twice: the assistant entry, then the first tool result.
keys "$ctx_sess" Home
sleep 0.2
keys "$ctx_sess" Right
sleep 0.3
ctx_next="$(pane "$ctx_sess" | sed -n 2p)"
keys "$ctx_sess" Right
sleep 0.3
ctx_next2="$(pane "$ctx_sess" | sed -n 2p)"
keys "$ctx_sess" q # close the view
sleep 0.4
ctx_returned="$(pane "$ctx_sess")"
tmux kill-session -t "$ctx_sess" 2>/dev/null

expect_has "$ctx_first" -F "C O N T E X T" "Ctrl+D did not open the context-debug view (its slash-tiled title is missing)"
expect_has "$ctx_first" -E "^ USER  #1 · " "the context view is missing the user entry's role chip"
expect_has "$ctx_first" -E "^  ⎿  hello there" "the user message is not hung on the ⎿ gutter"
expect_has "$ctx_first" -F "hello there" "the context view is missing the user message's raw text"
expect_has "$ctx_first" -F 'read({"path":"about.py"})' "the context view is missing the native tool call (→ read(...))"
expect_has "$ctx_pages" -E "^ TOOL  #3 · read · call_0 · " "the TOOL result entry is missing, or does not name the call it answers"
expect_has "$ctx_first" -E 'read\(\{"path":"about\.py"\}\)  call_0$' "the read call does not close on the id its result names"
expect_has "$ctx_first" -E "^─ [0-9]+ messages · ≈[0-9.k]+ tokens ─" "the bottom rule does not count the messages"
expect_has "$ctx_first" -F "←/→ prev/next message" "the key hints do not teach the message step"
expect_has "$ctx_next" -E "^ ASSISTANT  #2 · " "→ did not open the next message at the top (got: $ctx_next)"
expect_has "$ctx_next2" -E "^ TOOL  #3 · read · " "a second → did not open the message after it (got: $ctx_next2)"
expect_lacks "$ctx_pages" -F "[tool " "the context view still shows the old bracketed tool record"
expect_has "$ctx_first" -F "q/esc/ctrl+d to quit" "the context view's key-hint row is missing"
expect_lacks "$ctx_returned" -F "C O N T E X T" "q did not close the context-debug view"
expect_has "$ctx_returned" -E "$SUMMARY_RE" "the conversation did not repaint after closing the context-debug view"
