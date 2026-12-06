#!/usr/bin/env bash
# Phase 134 — a Notification hook fires as the permission prompt reaches the screen, and keeps its place

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Against a stub backend whose "model" asks for one `bash` call, answer the
# permission prompt while a hooks.json records PreToolUse, Notification and
# PostToolUse. What this phase establishes (docs/tools/hooks.md):
#   - Notification(permission_prompt) fires for the prompt on screen;
#   - it does not delay the prompt: the answer goes through immediately and
#     the command runs right away, while the notifier is still sleeping;
#   - it holds its place in the sequence: the call's PostToolUse waits for it,
#     so the log reads PreToolUse, Notification, PostToolUse, the order in
#     which things really happened. When the notifier ran loose beside the
#     conversation it used to arrive last, after the call it was announcing.
notify_sess="${S}_hooknotify"
notify_work="$(work_dir notify)"
notify_log="$SMOKE_TMP/events134.jsonl"
notify_stamp="$SMOKE_TMP/ran134"
notify_port="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"

python3 - "$notify_port" "$notify_stamp" <<'PY' &
import json
import sys
from http.server import BaseHTTPRequestHandler, HTTPServer

PORT = int(sys.argv[1])
STAMP = sys.argv[2]


def sse_body(chunks):
    data = "".join("data: " + json.dumps(chunk) + "\n\n" for chunk in chunks)
    return (data + "data: [DONE]\n\n").encode()


def reply_chunks(payload):
    messages = json.loads(payload).get("messages") or [{}]
    if messages[-1].get("role") != "user":
        return [{"choices": [{"delta": {"content": "Done."}}]},
                {"choices": [{"delta": {}, "finish_reason": "stop"}]}]
    command = ("python3 -c 'import time; print(int(time.time() * 1000))' > %s; "
               "echo smoke134-ran" % STAMP)
    arguments = {"command": command, "description": "Mark the run"}
    call = {"index": 0, "id": "call_134", "type": "function",
            "function": {"name": "bash", "arguments": json.dumps(arguments)}}
    return [{"choices": [{"delta": {"tool_calls": [call]}}]},
            {"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}]


class Stub(BaseHTTPRequestHandler):
    def write_body(self, payload, media_type):
        self.send_response(200)
        self.send_header("content-type", media_type)
        self.send_header("content-length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_GET(self):
        self.write_body(b'{"object":"list","data":[{"id":"stub-model"}]}',
                        "application/json")

    def do_POST(self):
        length = int(self.headers.get("content-length") or 0)
        request = self.rfile.read(length).decode()
        self.write_body(sse_body(reply_chunks(request)), "text/event-stream")

    def log_message(self, *_args):
        pass


HTTPServer(("127.0.0.1", PORT), Stub).serve_forever()
PY
notify_stub=$!
smoke_on_exit kill "$notify_stub"

notify_providers="$SMOKE_TMP/providers134.toml"
printf '[providers.stub]\nname = "Stub"\n\n[providers.stub.kwargs]\napi_base = "http://127.0.0.1:%s/v1"\n' "$notify_port" >"$notify_providers"

notify_hooks="$SMOKE_TMP/hooks134.json"
record_cmd="cat >> $notify_log; echo >> $notify_log"
cat >"$notify_hooks" <<HOOKS
{"hooks": {
  "PreToolUse": [{"hooks": [{"type": "command", "command": "$record_cmd"}]}],
  "Notification": [{"matcher": "permission_prompt",
    "hooks": [{"type": "command", "command": "sleep 4; $record_cmd"}]}],
  "PostToolUse": [{"hooks": [{"type": "command", "command": "$record_cmd"}]}]
}}
HOOKS

notify_app="env NO_PROXY=127.0.0.1 no_proxy=127.0.0.1 $CFG_ENV_NOHIST ZEROTH_HOOKS=1 ZEROTH_HOOKS_FILE=$notify_hooks ZEROTH_PROVIDERS_FILE=$notify_providers ZEROTH_PROVIDER=stub ZEROTH_MODEL=stub-model STUB_API_KEY=stand-in $BIN_ABS"

# notify_events — the recorded event names, in log order.
notify_events() {
	[ -f "$notify_log" ] || return 0
	python3 - "$notify_log" <<'PY'
import json
import sys

for line in open(sys.argv[1], encoding="utf-8"):
    if line.strip():
        print(json.loads(line)["hook_event_name"])
PY
}

# notify_count_at_least N — N or more events logged. A function so a poll
# recounts on every try (an inline "$(…)" would be fixed before the first).
notify_count_at_least() { [ "$(notify_events | wc -l | tr -d ' ')" -ge "$1" ]; }

# notify_field EVENT FIELD — FIELD from the first logged EVENT.
notify_field() {
	python3 - "$notify_log" "$1" "$2" <<'PY'
import json
import sys

for line in open(sys.argv[1], encoding="utf-8"):
    if not line.strip():
        continue
    event = json.loads(line)
    if event["hook_event_name"] == sys.argv[2]:
        print(event.get(sys.argv[3]))
        break
PY
}

launch -n -c "$notify_work" "$notify_sess" 120 40 "$notify_app"
trust_hooks "$notify_sess"
submit "$notify_sess" "smoke134 notify"
notify_prompt="$(wait_pane 20 "$notify_sess" -F "Bash command")" || fail "the permission prompt never opened"
dump "the permission prompt" "$notify_prompt"

# Answer right away — option 1, Yes — while the notifier still sleeps.
notify_answered="$(smoke_now_ms)"
keys "$notify_sess" Enter
notify_done="$(wait_settled 30 "$notify_sess" -S -200 -- -F "Done.")" || fail "the turn never settled"
dump "the settled turn" "$notify_done"

poll 10 notify_count_at_least 3 || fail "the hooks never all recorded"
note "events"
notify_events

expect_eq "$(notify_events | tr '\n' ' ')" "PreToolUse Notification PostToolUse " \
	"the call's hooks out of order — the notification must keep its place"
expect_eq "$(notify_field Notification notification_type)" "permission_prompt" "the notification's type"
expect_eq "$(notify_field Notification message)" "Zeroth needs your permission to use Bash" \
	"the notification's message"

[ -s "$notify_stamp" ] || fail "the approved command never ran"
notify_ran_at="$(cat "$notify_stamp" 2>/dev/null || echo 0)"
notify_delay_ms=$((notify_ran_at - notify_answered))
note "the command ran ${notify_delay_ms} ms after the answer (the notifier sleeps 4 s)"
if [ "$notify_delay_ms" -ge 2000 ]; then
	fail "the notifier held the prompt up: the command ran ${notify_delay_ms} ms after the answer"
fi
