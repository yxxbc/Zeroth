#!/usr/bin/env bash
# Phase 87 — CLICKABLE LINKS

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Clickable links (docs/ui/links.md). A URL wider than its row hard-breaks over
# display rows — in this 26-column pane the reply's
# `https://github.com/yxxbc/zeroth` splits exactly the way the bug report showed
# — and the terminal's own per-row URL detection then opened only the first
# fragment. The fix puts every painted fragment under an OSC 8 hyperlink that
# carries the FULL target.
#
# An escape paints nothing, so the assertions read the RAW byte stream captured
# with pipe-pane, before tmux interprets it. Three things have to hold: an OSC 8
# open with the whole URL, its close, and no SGR 58 anywhere — the link id is
# carried inside the escape, and leaking it as an underline colour draws garbage
# on terminals that support it. The second half runs the same turn with
# `ZEROTH_HYPERLINKS=0`: no escape at all, and an identical visible wrap, so
# turning links off can never move the layout.
S87="${S}_links"

# record SESSION FILE — start the session's app into FILE as raw bytes.
record() { tmux pipe-pane -t "$1" -o "cat >> $2"; }

# --- links on ---------------------------------------------------------------
raw="$(mktemp "$SMOKE_TMP/links.XXXXXX")"
tmux new-session -d -s "$S87" -x 26 -y 40 "$APP"
record "$S87" "$raw"
sleep 0.4
submit "$S87" "$USER_MSG"

# Wait for the REPLY's hyperlink, not just any open: the demo's Read/Edit
# headers are file:// links too, and they land with the tool cells well before
# the reply — breaking on the first open captured the pane mid tool-loop.
for _ in $(seq 1 120); do
	grep -aqE ']8;id=az[0-9]+;https://github\.com/yxxbc/zeroth' "$raw" && break
	sleep 0.1
done
sleep 1.0

pane="$(pane "$S87" -S -200)"
dump "the 26-col pane wraps the URL (tail)" "$(printf '%s\n' "$pane" | tail -30)"
# Reduced to 24 columns of content, the URL cannot fit one row: the split
# prefix is there and the whole URL is not.
expect_has "$pane" -F "https://github.com/yxxbc" "the reply's wrapped URL prefix is missing from the pane"
expect_lacks "$pane" -F "https://github.com/yxxbc/zeroth" "the URL fits one row; narrow the pane so this phase tests the split"

# What the screen cannot show is in the bytes: the open carrying the whole URL
# (ESC ] 8 ; id=azN ; url ESC \), and its close.
grep -aqE $']8;id=az[0-9]+;https://github\\.com/yxxbc/zeroth\x1b' "$raw" ||
	fail "no OSC 8 open carries the full URL in the raw stream"
grep -aqF $'\x1b]8;;\x1b' "$raw" || fail "the OSC 8 close is missing from the raw stream"
# The id carrier is stripped at the paint boundary; a leaked SGR 58 would draw
# stray underlines.
if grep -aqF $'\x1b[58;' "$raw"; then
	fail "the link-id carrier leaked as an SGR 58 underline colour"
fi
tmux kill-session -t "$S87" 2>/dev/null

# --- links off: no escapes, same wrap ---------------------------------------
raw_off="$(mktemp "$SMOKE_TMP/links.XXXXXX")"
tmux new-session -d -s "$S87" -x 26 -y 40 \
	"env ZEROTH_HYPERLINKS=0 $CFG_ENV_NOHIST ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN"
record "$S87" "$raw_off"
sleep 0.4
submit "$S87" "$USER_MSG"
pane_off="$(wait_pane 12 "$S87" -S -200 -- -F "https://github.com/yxxbc")"
dump "gate off — same wrap, no escapes" "$(printf '%s\n' "$pane_off" | tail -12)"
expect_has "$pane_off" -F "https://github.com/yxxbc" "the wrapped URL is missing with the gate off"

grep -aqF "]8;" "$raw_off" && fail "ZEROTH_HYPERLINKS=0 still emitted OSC 8"
if grep -aqF $'\x1b[58;' "$raw_off"; then
	fail "the carrier leaked as SGR 58 with the gate off"
fi

tmux kill-session -t "$S87" 2>/dev/null
rm -f "$raw" "$raw_off"
