#!/usr/bin/env bash
# Phase 37 — the input history PERSISTS across sessions

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# History survives a restart (docs/input/history-persistence.md). One process
# submits a unique line; because ZEROTH_HISTORY_FILE points into the fixture,
# that line lands in a JSONL file we control. A second process is started
# against the same file and must find the line both via ↑ recall and via Ctrl+R
# search — both read the same seeded InputHistory::entries list.
history_file="$(mktemp -u "$SMOKE_TMP/history.XXXXXX").jsonl"
history_app="env $CFG_ENV ZEROTH_HISTORY_FILE=$history_file ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN"
marker="persist_across_sessions_42"

first_sess="${S}_persist"
launch "$first_sess" 80 24 "$history_app"
submit "$first_sess" "$marker"

# The write happens on the next event-loop tick, so wait for the file to gain
# the record instead of assuming a fixed delay.
if ! wait_file 4 "$history_file" -F "$marker"; then
	fail "the submitted message never reached the history file (append is broken)"
fi
recorded="$(cat "$history_file" 2>/dev/null)"
dump "history file after session A" "$recorded"

keys "$first_sess" C-c # composer is empty → this quits session A
sleep 0.3
tmux kill-session -t "$first_sess" 2>/dev/null

# Simulate a torn append: a line of invalid UTF-8. Loading must be lossy and
# skip only that record, keeping the rest — under the old read_to_string path
# this one byte would erase the entire history and session B below would fail.
printf '\377\376 torn-not-valid-utf8\n' >>"$history_file"

second_sess="${S}_persist_b"
launch "$second_sess" 80 24 "$history_app"

keys "$second_sess" Up
sleep 0.3
recalled="$(pane "$second_sess")"
dump "session B — Up recalls the persisted message" "$recalled"

keys "$second_sess" C-c # drop the recalled draft so Ctrl+R starts clean
sleep 0.2
keys "$second_sess" C-r
sleep 0.2
type_text "$second_sess" "persist_across"
sleep 0.3
searched="$(pane "$second_sess")"
dump "session B — Ctrl+R finds the persisted message" "$searched"

keys "$second_sess" Escape
sleep 0.2
tmux kill-session -t "$second_sess" 2>/dev/null
rm -f "$history_file"

note "the input history persists across sessions (docs/input/history-persistence.md)"
expect_has "$recorded" -F "\"text\":\"$marker\"" \
	"the history file has no JSONL record for the submitted message"
expect_has "$recalled" -F "$marker" \
	"a fresh session's Up did not recall the earlier session's message (seed/persistence broken)"
expect_has "$searched" -F "reverse-i-search:" \
	"Ctrl+R did not show its reverse-i-search line in the fresh session"
expect_has "$searched" -F "$marker" \
	"the Ctrl+R search missed the persisted message in the fresh session"
