#!/usr/bin/env bash
# Phase 85 — the VIEW FLOW

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# View flow (docs/ui/view-flow.md). When a framed page is taller than the
# terminal — the /hooks detail for a command wrapping over dozens of box rows —
# the paint anchors the page's bottom: the hint and closing rule remain on
# screen. The rows that do not fit at the top spill into the terminal's real
# scrollback, so scrolling up reveals the whole page. Going back purges and
# rebuilds, leaving no flowed row behind, and leaving the menu brings the
# composer back.
flow_sess="${S}_viewflow"
flow_cfg="$(mktemp -d)"
filler="$(printf 'lorem-ipsum-filler-%03d ' {1..220})"
hook_cmd="echo FLOW_TOP_OF_COMMAND ${filler}FLOW_DEEP_MARKER_85 done"
printf '{ "hooks": { "PreToolUse": [ { "matcher": "Bash", "hooks": [ { "type": "command", "command": "%s" } ] } ] } }' \
	"$hook_cmd" >"$flow_cfg/hooks.json"
flow_app="env ZEROTH_TUI=inline ZEROTH_PROJECT_CONFIG=0 ZEROTH_CONFIG_DIR=$flow_cfg ZEROTH_CHECKPOINTS=0 ZEROTH_HISTORY_FILE=/dev/null ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN"

# The startup review asks about the hook first. Its command is taller than the
# screen and is cut to fit at that first frame, not flowed (docs/state/config-review.md).
launch -n "$flow_sess" 100 24 "$flow_app"
trust_hooks "$flow_sess"

# /hooks → PreToolUse → its matchers → its hooks → the screen-tall detail page.
type_text "$flow_sess" "/hooks"
sleep 0.4
keys "$flow_sess" Enter
sleep 0.5
keys "$flow_sess" Enter
sleep 0.4
keys "$flow_sess" Enter
sleep 0.4
keys "$flow_sess" Enter
sleep 0.8

visible="$(pane "$flow_sess")"
with_scrollback="$(pane "$flow_sess" -S -200)"
dump "the screen-tall detail page (visible pane)" "$visible"

# The screen holds the page's tail: the hint and the bottom rule.
expect_has "$visible" -F "Esc to go back" "the detail tail (Esc to go back) is not on screen"
if ! printf '%s\n' "$visible" | tail -1 | grep -qF "──"; then
	fail "the bottom rule is not the last screen row"
fi
# The fixture must really overflow: the page top is off screen…
expect_lacks "$visible" -F "Hook details" \
	"the page fits the pane; the fixture must overflow for this phase to test the flow"
# …while the scrolled-back terminal holds it whole — title, field block, and
# the boxed command's opening and deepest words.
for needle in "Hook details" "Event:    PreToolUse" "FLOW_TOP_OF_COMMAND" "FLOW_DEEP_MARKER_85"; do
	expect_has "$with_scrollback" -F "$needle" "the flowed page is missing '$needle' from scrollback+screen"
done

# Esc back to the hooks level: the shrink purges and rebuilds, so the flowed
# rows are gone from scrollback (the deep marker cannot hide inside the list's
# one-row truncated command) and the smaller page paints in place.
keys "$flow_sess" Escape
sleep 0.6
back="$(pane "$flow_sess" -S -400)"
dump "back at the hooks level after the flow" "$(printf '%s\n' "$back" | tail -24)"
expect_has "$back" -F "PreToolUse - Matcher: Bash" \
	"Esc from the flowed detail did not return to the hooks level"
expect_lacks "$back" -F "FLOW_DEEP_MARKER_85" "stale flowed rows survived the back-navigation purge"

# Esc out the rest of the way: the composer and footer return, and neither the
# menu nor the flowed page leaves a trace anywhere in the terminal.
keys "$flow_sess" Escape
sleep 0.2
keys "$flow_sess" Escape
sleep 0.2
keys "$flow_sess" Escape
sleep 0.6
closed="$(pane "$flow_sess" -S -400)"
dump "closed back to the composer" "$(printf '%s\n' "$closed" | tail -12)"
expect_has "$closed" -F "dummy_model_name" "the composer (and its footer) did not come back"
for stale in "Hook details" "FLOW_TOP_OF_COMMAND" "Open a hook to trust it"; do
	expect_lacks "$closed" -F "$stale" "'$stale' survived the close (the purge should have wiped it)"
done
tmux kill-session -t "$flow_sess" 2>/dev/null || true
rm -rf "$flow_cfg"
