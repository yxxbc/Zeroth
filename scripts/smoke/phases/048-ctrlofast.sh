#!/usr/bin/env bash
# Phase 48 — Ctrl+O on a resumed CODE-HEAVY session opens WARM and ATOMIC

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Opening the transcript of a resumed, code-heavy conversation has to be warm
# and atomic (docs/ui/tool-view-performance.md). This phase plants a rollout
# containing three Write calls, each about a thousand numbered HTML lines
# (~110 KB of the syntax-highlight-heavy shape). Resuming makes the loop bottom
# pre-render the transcript, and enter_overlay merely queues the screen switch
# so the first overlay frame is flushed together with the switch. Two visible
# guarantees follow: Ctrl+O must display the transcript quickly, and no capture
# taken during the switch may ever catch a blank screen (the old flushed-blank
# window). Going back must leave the composer intact.
#
# The rollout lives in a throwaway sessions dir so nothing leaks between runs.

SESS48="${S}_ctrlofast"
ROLL48="$(mktemp -d "$SMOKE_TMP/ctrlo.XXXXXX")"

plant_rollout() {
	local day="$ROLL48/2026/07/23"
	local t n line body
	mkdir -p "$day"
	{
		printf '{"timestamp":"2026-07-23T10:00:00.000Z","type":"session_meta","payload":{"id":"smoke-48","timestamp":"2026-07-23T10:00:00.000Z","cwd":"%s","model":"dummy_model_name","originator":"zeroth","version":"0.1.0"}}\n' "$PWD"
		printf '{"timestamp":"2026-07-23T10:00:01.000Z","type":"message","payload":{"role":"user","text":"resumed ctrlo html app","timestamp":"10:00 AM"}}\n'

		for t in 1 2 3; do
			# Each tool body starts with a size note, then 1000 lines shaped
			# like `<gutter> <div ...>`: a right-aligned 4-column number and
			# an HTML tag. That is the numbered-file cell the overlay
			# highlights via the .html extension. No quote or backslash
			# appears in the content, so it drops into the JSON string as-is.
			body="Created /tmp/buddies${t}.html (1000 lines)"
			for n in $(seq 1 1000); do
				body="$body\\n$(printf '%4d' "$n") <div class=b${n}>buddy ${n} of file ${t}</div>"
			done
			printf '{"timestamp":"2026-07-23T10:00:02.000Z","type":"tool","payload":{"name":"Write","args":"/tmp/buddies%s.html","ok":true,"output":"%s","timestamp":"10:00 AM","shell":false,"truncated":false}}\n' "$t" "$body"
		done

		printf '{"timestamp":"2026-07-23T10:00:03.000Z","type":"message","payload":{"role":"assistant","text":"All three buddy files saved and animated.","timestamp":"10:00 AM"}}\n'
	} >"$day/rollout-2026-07-23T10-00-00-48484848.jsonl"
}
plant_rollout

launch "$SESS48" 100 30 "env $CFG_ENV_NOHIST ZEROTH_SESSIONS_DIR=$ROLL48 ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN"

# Open the picker. The seeded session shares the cwd, so the Cwd filter keeps
# it; its preview row is the readiness marker.
type_text "$SESS48" "/resume"
sleep 0.3
keys "$SESS48" Enter
listed=0
wait_for 4 "$SESS48" -F "resumed ctrlo html app" && listed=1

# Load it and wait for the inline repaint to show the collapsed Write cell.
keys "$SESS48" Enter
loaded=0
wait_for 6 "$SESS48" -S -60 -- -F "buddies3.html" && loaded=1

# Give the loop-bottom warm-up after the load a moment to finish.
sleep 1.0

start_ms="$(smoke_now_ms)"
keys "$SESS48" C-o

saw_blank=0
open_ms=""
for _ in $(seq 1 200); do
	# Sample as tightly as possible: none of these frames may be blank.
	frame="$(tmux capture-pane -t "$SESS48" -p)"
	if [ "$(printf '%s' "$frame" | grep -cve '^[[:space:]]*$')" -eq 0 ]; then
		saw_blank=1
	fi
	if printf '%s' "$frame" | grep -q "Transcript"; then
		open_ms=$(( $(smoke_now_ms) - start_ms ))
		break
	fi
	sleep 0.01
done

# The overlay follows the tail on open, so the last reply of the resumed
# conversation should be in view — evidence the content rendered, not only the
# frame around it.
tail_shown=0
if has "$(tmux capture-pane -t "$SESS48" -p)" -F "All three buddy files saved"; then
	tail_shown=1
fi

keys "$SESS48" C-o
back=0
wait_for 4 "$SESS48" -F "dummy_model_name" && back=1

echo "==== Phase 48: resumed code-heavy Ctrl+O — listed=$listed loaded=$loaded open_ms=${open_ms:-none} blank_capture=$saw_blank tail=$tail_shown back=$back ===="
tmux capture-pane -t "$SESS48" -p | grep -v '^$' | tail -4
tmux kill-session -t "$SESS48" 2>/dev/null

if [ "$listed" != 1 ] || [ "$loaded" != 1 ]; then
	fail "precondition — the seeded code-heavy session did not list/load (listed=$listed loaded=$loaded)"
fi
if [ -z "$open_ms" ]; then
	fail "Ctrl+O never showed the transcript overlay"
elif [ "$open_ms" -gt 2000 ]; then
	fail "Ctrl+O took ${open_ms}ms on the resumed session (warm open must not rebuild the transcript)"
fi
if [ "$saw_blank" != 0 ]; then
	fail "a capture during the Ctrl+O switch was a BLANK screen (the switch must land with the frame in one flush)"
fi
if [ "$tail_shown" != 1 ]; then
	fail "the overlay did not show the resumed conversation's tail content"
fi
if [ "$back" != 1 ]; then
	fail "the return from Ctrl+O did not restore the inline view"
fi
