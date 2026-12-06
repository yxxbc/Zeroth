#!/usr/bin/env bash
# Phase 113 — the FILE TOOL HEADER'S PATH IS A file:// LINK

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# The path in a file tool header is wrapped in an OSC 8 hyperlink pointing at
# the file's absolute file:// URI (docs/ui/links.md *The file tool header*).
# The visible row still reads `● Read(about.py)`; only the path's cells carry
# the escape. So this phase asserts twice: the pane still shows the plain
# headers, and the RAW byte stream (recorded with pipe-pane) carries one open
# with the URI, one close, and no SGR 58 colour — the link id must travel
# inside the escape, never as the carrier's underline colour.
S113="${S}_filelink"
raw="$SMOKE_TMP/filelink.$RANDOM.raw"
tmux new-session -d -s "$S113" -x 80 -y 40 "$APP"
tmux pipe-pane -t "$S113" -o "cat >> $raw"
sleep 0.4
submit "$S113" "$USER_MSG"
wait_for 15 "$S113" -S -200 -- -F "$SETTLED_REPLY"
sleep 0.5

frame="$(tmux capture-pane -t "$S113" -p -S -200)"
dump "the default turn's Read/Edit cells (headers unchanged)" "$(printf '%s\n' "$frame" | grep -F "about.py" | head -6)"
for header in "● Read(about.py)" "● Edit(about.py)"; do
	expect_has "$frame" -F "$header" "'$header' is missing from the pane"
done

# The target is the launch directory's about.py: the dummy passes a relative
# path, so it resolves against $PWD. When nothing in $PWD needs escaping the
# URI is spelled literally; otherwise only its shape can be pinned.
target="file://$PWD/about.py"
raw_has() { grep -aqF "$1" "$raw"; }
case "$PWD" in
*[!A-Za-z0-9/._~-]*)
	grep -aqE $']8;id=az[0-9]+;file:///[^\x1b]*/about\\.py\x1b' "$raw" ||
		fail "no OSC 8 open carries a file:// URI ending in /about.py"
	;;
*)
	raw_has ";${target}"$'\x1b' || fail "no OSC 8 open carries ${target} in the raw stream"
	;;
esac
raw_has $'\x1b]8;;\x1b' || fail "the OSC 8 close is missing from the raw stream"
if grep -aqF $'\x1b[58;' "$raw"; then
	fail "the link-id carrier leaked as an SGR 58 underline colour"
fi

# Only the path may sit inside a file:// link: whatever text run follows each
# open (past cursor and style escapes) has to be `about.py`, never a corner row
# or the `Read N lines` head.
inside="$(tr -d '\n' <"$raw" |
	grep -aoE $']8;id=az[0-9]+;file://[^\x1b]*\x1b\\\\(\x1b\\[[0-9;?]*[A-Za-z])*[^\x1b]+' |
	sed -E $'s/.*\x1b\\\\//; s/\x1b\\[[0-9;?]*[A-Za-z]//g')"
dump "the text runs inside file:// links" "$(printf '%s\n' "$inside" | sort | uniq -c | head -6)"
expect_has "$inside" -F "about.py" "the path text is not what the file:// link wraps"
expect_lacks "$inside" -E '⎿|Read [0-9]+ lines|Updated' "a corner row rode inside the file:// link"

tmux kill-session -t "$S113" 2>/dev/null
rm -f "$raw"
