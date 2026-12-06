#!/usr/bin/env bash
# Phase 45 — the startup header banner

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# docs/ui/header.md: every fresh session paints a header at the top of
# scrollback — the gradient mascot, the title, the working directory, the hint.
# That banner is chrome, not part of `history`. Two consequences are checked
# here: a full repaint must re-emit it (resizing changes the width, which
# purges scrollback and rebuilds from history — which cannot contain the
# header), and /clear must show it again as a fresh-start banner. The title
# word "Zeroth" is the marker because it appears in both the mascot and the
# narrow badge tiers. Nothing borderless is added by the design, so Phases 16
# and 17 remain unaffected.
HDR="${S}_header"
launch "$HDR" 80 24

# Capture the pane after letting a redraw land. The brief pause is intentional:
# these checks are about what is on screen once the repaint has happened, not
# about racing a poll against a transient frame.
snap() {
	sleep "${1:-0.5}"
	tmux capture-pane -t "$HDR" -p
}

at_start="$(tmux capture-pane -t "$HDR" -p)"
dump "startup header banner" "$at_start"

tmux resize-window -t "$HDR" -x 50 -y 24
at_narrow="$(snap 0.6)"
tmux resize-window -t "$HDR" -x 80 -y 24
after_resize="$(snap 0.6)"
dump "header after a 80→50→80 resize round-trip" "$after_resize"

submit "$HDR" "/clear"
after_clear="$(snap 0.5)"
dump "header re-shown after /clear" "$after_clear"

# Ctrl+O opens the overlay transcript; the banner should top that transcript,
# and returning must put it back on the inline screen. The pre-fix return
# rebuilt the inline view from history alone, dropping a banner that lives
# outside history.
keys "$HDR" C-o
over_empty="$(snap 0.5)"
dump "Ctrl+O overlay — the banner tops the empty transcript" "$over_empty"

keys "$HDR" C-o
back_empty="$(snap 0.5)"
dump "banner still on the inline screen after the Ctrl+O return" "$back_empty"

# The reported repro: a real conversation with tool output, then the round
# trip. Give the pane enough rows for banner plus whole turn, because the
# inline return re-caps the banner to the visible area.
tmux resize-window -t "$HDR" -x 80 -y 45
sleep 0.6
submit "$HDR" "hello there"
wait_for 20.1 "$HDR" -E "$SUMMARY_RE"

keys "$HDR" C-o
sleep 0.5
keys "$HDR" Home
sleep 0.3
over_conv="$(tmux capture-pane -t "$HDR" -p)"
dump "Ctrl+O overlay — the banner atop a real conversation" "$over_conv"

keys "$HDR" C-o
sleep 0.5

# A demo turn is taller than 24 rows, so after the return the repaint shows the
# turn's tail and the banner sits just above the visible area, in scrollback.
# Read both (`-S`): the point is that the banner is still present and still
# exactly one copy. The count below is the substantive assertion.
with_scrollback="$(tmux capture-pane -t "$HDR" -p -S -80)"
banner_copies="$(printf '%s\n' "$with_scrollback" | grep -cF "$HEADER_TITLE_MARK")"
dump "banner + conversation after the Ctrl+O round trip" "$with_scrollback"
tmux kill-session -t "$HDR" 2>/dev/null

expect_has "$at_start" -F "$HEADER_MARK" \
	"the startup header banner did not show ('$HEADER_MARK' missing)"
expect_has "$at_narrow" -F "$HEADER_MARK" \
	"the header did not survive a width shrink to 50 (not re-emitted on the Purge rebuild)"
expect_has "$after_resize" -F "$HEADER_MARK" \
	"the header did not survive a resize round-trip"
expect_has "$after_clear" -F "$HEADER_MARK" \
	"the header did not re-show after /clear"
expect_has "$over_empty" -F "$HEADER_MARK" \
	"the Ctrl+O transcript does not open with the banner"
expect_has "$back_empty" -F "$HEADER_MARK" \
	"the header vanished on the Ctrl+O return (the InPlace repaint dropped the banner)"
expect_has "$over_conv" -F "$HEADER_MARK" \
	"the Ctrl+O transcript of a real conversation is missing the banner at its top"
if [ "${banner_copies:-0}" != "1" ]; then
	fail "after a Ctrl+O round trip over a real conversation the banner should appear exactly once (saw ${banner_copies:-0})"
fi
expect_has "$with_scrollback" -F "Happy to help" \
	"the conversation itself did not survive the Ctrl+O round trip beneath the banner"
