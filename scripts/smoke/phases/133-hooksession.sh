#!/usr/bin/env bash
# Phase 133 — the session's lifecycle-hook events through a real backend

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Lifecycle events (docs/tools/hooks.md) need a real backend, so the app here
# talks to a stub provider that rejects every request with a 400: the turn
# fails once, never retried. Each hooked event appends one JSON payload line
# to a log. What is proven, in Claude Code's vocabulary:
#   - SessionStart is held back while the startup review asks about the hooks
#     (docs/state/config-review.md), then fires as the session opens, before
#     any prompt, in the background (a sleeping handler does not delay the
#     first frame). A turn sent while it runs waits for it: that turn's
#     UserPromptSubmit comes after, and the SessionStart context reaches the
#     request the provider receives.
#   - session_id is the conversation's own id, the one `--resume` accepts:
#     the rollout file is named after it, the first prompt's payload already
#     names that transcript, and /clear moves on (SessionEnd names the old id,
#     SessionStart the new one).
#   - a turn that ends in an error fires StopFailure, carrying the error kind.
#   - quitting fires SessionEnd last; the offline demo fires neither end.
#   - a bare --resume fires nothing while its picker is up. Dismissed, the
#     fresh conversation begins (`startup`); picked, the resumed conversation
#     begins (`resume`, with its own id) and the fresh one, never begun, gets
#     no SessionEnd.
sess_port="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"
sess_bodies="$SMOKE_TMP/bodies133.jsonl"

python3 - "$sess_port" "$sess_bodies" <<'PY' &
import sys
from http.server import BaseHTTPRequestHandler, HTTPServer

BODY_LOG = sys.argv[2]


class Stub(BaseHTTPRequestHandler):
    def reply(self, status, payload):
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_GET(self):
        self.reply(200, b'{"object":"list","data":[{"id":"stub-model"}]}')

    def do_POST(self):
        request = self.rfile.read(int(self.headers.get("content-length") or 0))
        # One request per line: the newlines inside the JSON are flattened so
        # the body log stays line-addressable for grep.
        with open(BODY_LOG, "ab") as sink:
            sink.write(request.replace(b"\n", b" ") + b"\n")
        self.reply(400, b'{"error":{"message":"smoke133 refused"}}')

    def log_message(self, *_args):
        pass


HTTPServer(("127.0.0.1", int(sys.argv[1])), Stub).serve_forever()
PY
sess_stub=$!
smoke_on_exit kill "$sess_stub"

sess_providers="$SMOKE_TMP/providers133.toml"
printf '[providers.stub]\nname = "Stub"\n\n[providers.stub.kwargs]\napi_base = "http://127.0.0.1:%s/v1"\n' "$sess_port" >"$sess_providers"

sess_log="$SMOKE_TMP/events133.jsonl"
sess_hooks="$SMOKE_TMP/hooks133.json"
sess_record="cat >> $sess_log; echo >> $sess_log"
cat >"$sess_hooks" <<HOOKS
{"hooks": {
  "SessionStart": [{"hooks": [{"type": "command",
    "command": "sleep 2; $sess_record; echo smoke133-session-context"}]}],
  "UserPromptSubmit": [{"hooks": [{"type": "command", "command": "$sess_record"}]}],
  "StopFailure": [{"hooks": [{"type": "command", "command": "$sess_record"}]}],
  "SessionEnd": [{"hooks": [{"type": "command", "command": "$sess_record"}]}]
}}
HOOKS

sess_env="$CFG_ENV_NOHIST ZEROTH_HOOKS=1 ZEROTH_HOOKS_FILE=$sess_hooks"
sess_real="env NO_PROXY=127.0.0.1 no_proxy=127.0.0.1 $sess_env ZEROTH_PROVIDERS_FILE=$sess_providers ZEROTH_PROVIDER=stub ZEROTH_MODEL=stub-model STUB_API_KEY=stand-in $BIN_ABS"

# event_lines — one `Event:qualifier:session_id` per logged event, in order.
event_lines() {
	[ -f "$sess_log" ] || return 0
	python3 - "$sess_log" <<'PY'
import json
import sys

for raw in open(sys.argv[1], encoding="utf-8"):
    raw = raw.strip()
    if not raw:
        continue
    event = json.loads(raw)
    qualifier = (event.get("source") or event.get("reason")
                 or event.get("error") or "")
    print("{}:{}:{}".format(event["hook_event_name"], qualifier,
                            event["session_id"]))
PY
}

# event_field N FIELD — FIELD of the Nth payload (1-based); "null" for null.
event_field() {
	python3 - "$sess_log" "$1" "$2" <<'PY'
import json
import sys

rows = [json.loads(line) for line in open(sys.argv[1], encoding="utf-8")
        if line.strip()]
value = rows[int(sys.argv[2]) - 1].get(sys.argv[3])
print("null" if value is None else value)
PY
}

# no_scratchpad — none of the logged payloads may advertise the retired agent
# scratchpad. Checked before each scenario wipes the log.
no_scratchpad() {
	if ! python3 - "$sess_log" <<'PY_CHECK'
import json
import sys

rows = [json.loads(line) for line in open(sys.argv[1], encoding="utf-8")
        if line.strip()]
sys.exit(0 if rows and all("scratchpad_dir" not in row for row in rows) else 1)
PY_CHECK
	then
		fail "a lifecycle-hook payload still carries the retired scratchpad_dir"
	fi
}

has_event() { event_lines | grep -q "^$1"; }
# count_event PREFIX N — at least N events starting with PREFIX; a function so
# a poll recounts each try.
count_event() { [ "$(event_lines | grep -c "^$1")" -ge "$2" ]; }

sess_first="${S}_hooksession"
first_frame_start="$(smoke_now_ms)"
# The first frame is the startup review asking about these hooks
# (docs/state/config-review.md).
launch -w "Esc to continue without trusting" "$sess_first" 100 30 "$sess_real"
first_frame_ms=$(( $(smoke_now_ms) - first_frame_start ))
note "first frame after ${first_frame_ms} ms (SessionStart sleeps 2 s)"
if [ "$first_frame_ms" -ge 1900 ]; then
	fail "the first frame waited on the SessionStart hook (${first_frame_ms} ms)"
fi

# Nothing may run while the review asks: SessionStart stays held — well past
# its handler's own 2 s sleep — until the hooks are trusted.
sleep 2.5
if has_event "SessionStart"; then
	fail "SessionStart fired while the startup review was still asking"
fi
trust_hooks "$sess_first"

# SessionStart fires as the session opens — before any prompt is sent.
poll 8 has_event "SessionStart:startup" || fail "SessionStart never fired once the hooks were trusted (no prompt was sent)"
startup_line="$(event_lines | sed -n 1p)"
first_id="${startup_line##*:}"
# Retired scratchpads must not be advertised to lifecycle hooks.
no_scratchpad

submit "$sess_first" "smoke133 hello"
wait_pane 20 "$sess_first" -F "smoke133 refused" >/dev/null || fail "the refused turn never showed its error"
poll 10 has_event "StopFailure" || fail "the failed turn fired no StopFailure"
note "events after the failed turn"
event_lines
expect_eq "$(event_lines | sed -n 2p)" "UserPromptSubmit::$first_id" "the first turn's prompt event: on the conversation SessionStart announced"
expect_eq "$(event_lines | sed -n 3p)" "StopFailure:invalid_request:$first_id" "the failed turn's StopFailure, typed by the 400"
first_transcript="$(event_field 2 transcript_path)"
case "$first_transcript" in
*"$first_id"*.jsonl) ;;
*) fail "the first prompt's payload does not name its transcript, by its id (got '$first_transcript')" ;;
esac
[ -f "$first_transcript" ] || fail "the transcript the first prompt names does not exist: $first_transcript"
expect_file_has "$sess_bodies" -F "smoke133-session-context" "the SessionStart context never reached the first request"

# /clear ends this conversation and starts another with a new id — and a
# prompt sent while its SessionStart still sleeps must wait for it.
: >"$sess_bodies"
submit "$sess_first" "/clear"
sleep 0.3
submit "$sess_first" "smoke133 again"
wait_pane 20 "$sess_first" -F "smoke133 refused" >/dev/null || fail "the second refused turn never showed its error"
poll 10 count_event StopFailure 2 || fail "the second failed turn fired no StopFailure"
note "events after /clear and a second turn"
event_lines
expect_eq "$(event_lines | sed -n 4p)" "SessionEnd:clear:$first_id" "/clear's SessionEnd names the conversation that ended"
clear_line="$(event_lines | sed -n 5p)"
second_id="${clear_line##*:}"
case "$clear_line" in
SessionStart:clear:*) ;;
*) fail "the event after /clear's SessionEnd is not SessionStart(clear) (got '$clear_line')" ;;
esac
expect_ne "$second_id" "$first_id" "the conversation /clear began kept the old id"
expect_eq "$(event_lines | sed -n 6p)" "UserPromptSubmit::$second_id" "the prompt sent during SessionStart(clear) waited for it"
expect_file_has "$sess_bodies" -F "smoke133-session-context" "SessionStart(clear)'s context never reached the turn that waited for it"

submit "$sess_first" "/quit"
wait_gone 5 "$sess_first" || fail "the app did not exit on /quit"
note "events after the quit"
event_lines
expect_eq "$(event_lines | tail -1)" "SessionEnd:prompt_input_exit:$second_id" "the quit's SessionEnd, last, on the cleared-to conversation"
expect_eq "$(event_lines | wc -l | tr -d ' ')" "8" "events in the real-backend session"

# --resume with no pick boots into its picker, and it is the pick that begins
# a conversation, so nothing fires while the picker is up. Dismiss it and the
# fresh conversation it lands in begins at that moment.
no_scratchpad
rm -f "$sess_log"
sess_picker="${S}_hooksession_picker"
launch -w "R E S U M E" "$sess_picker" 100 30 "$sess_real --resume"
sleep 2.5
expect_eq "$(event_lines | wc -l | tr -d ' ')" "0" "session events while a bare --resume's picker was still up"
keys "$sess_picker" Escape
poll 8 has_event "SessionStart:startup" || fail "dismissing a bare --resume's picker fired no SessionStart(startup)"
fresh_line="$(event_lines | sed -n 1p)"
fresh_id="${fresh_line##*:}"
submit "$sess_picker" "/quit"
wait_gone 5 "$sess_picker" || fail "the app did not exit on /quit after the dismissed picker"
note "events after a dismissed picker and a quit"
event_lines
expect_eq "$(event_lines | tr '\n' ' ')" "SessionStart:startup:$fresh_id SessionEnd:prompt_input_exit:$fresh_id " "a dismissed picker's conversation: begun, then ended at the quit"

# Picked instead, the resumed conversation begins under the id `--resume`
# accepts, and the fresh conversation the boot held never started — so no
# SessionEnd announces it.
no_scratchpad
rm -f "$sess_log"
sess_pick="${S}_hooksession_pick"
launch -w "R E S U M E" "$sess_pick" 100 30 "$sess_real --resume"
wait_pane 5 "$sess_pick" -F "smoke133 again" >/dev/null || fail "the picker never listed the recorded conversations"
keys "$sess_pick" Enter
poll 8 has_event "SessionStart:resume" || fail "picking a conversation fired no SessionStart(resume)"
picked_line="$(event_lines | sed -n 1p)"
picked_id="${picked_line##*:}"
case "$picked_id" in
"$first_id" | "$second_id") ;;
*) fail "SessionStart(resume) names '$picked_id', neither recorded conversation ($first_id, $second_id)" ;;
esac
submit "$sess_pick" "/quit"
wait_gone 5 "$sess_pick" || fail "the app did not exit on /quit after the pick"
note "events after a pick and a quit"
event_lines
expect_eq "$(event_lines | tr '\n' ' ')" "SessionStart:resume:$picked_id SessionEnd:prompt_input_exit:$picked_id " "a picked conversation: resumed under its own id, ended at the quit, no end for the fresh one"

# The offline demo runs no hooks, so neither session event fires. An end
# without its start was the old bug.
no_scratchpad
rm -f "$sess_log"
sess_offline="${S}_hooksession_dummy"
launch "$sess_offline" 100 30 "env $sess_env $BIN_ABS"
sleep 3
submit "$sess_offline" "/quit"
wait_gone 5 "$sess_offline" || fail "the offline app did not exit on /quit"
expect_eq "$(event_lines | wc -l | tr -d ' ')" "0" "session events the offline demo fired"
