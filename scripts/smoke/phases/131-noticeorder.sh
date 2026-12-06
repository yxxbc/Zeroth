#!/usr/bin/env bash
# Phase 131 — a background notice lands where the model read it, and a call into a session that just ended reports the exit

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# The race is documented in docs/tools/background.md ("Where a notice lands")
# and docs/tools/bash-tools.md ("One notice per exit"). We drive the REAL
# backend against a deliberately slow stub provider, and watch two moments:
#
# 1. `bash` returns from a command parked at `Password: `. The stub then spends
#    six seconds composing a `bashsend` for it, and the command exits on its
#    own in the meantime. The tool result must be the exit report — `Exit
#    code: 0` above the output and "Nothing was typed" — and the later
#    `[background] … completed` note must NOT be emitted, neither on the wire
#    nor on screen. The old code answered "No running session … its final
#    output was already reported" and then let the unread note trail in.
# 2. A `wait: 0` job finishes while the stub is busy writing the next call.
#    The model sees the job's note only at the top of the following round,
#    i.e. after that call's result; the transcript, Ctrl+D and the next
#    turn's request must all preserve that order. The notice cell used to
#    settle at the call's ToolStart, ahead of it, so every later context
#    claimed the model had already read the note.
notice_sess="${S}_noticeorder"
notice_dir="$(work_dir notices)"
notice_log="$SMOKE_TMP/stub131.log"
notice_port="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"

python3 - "$notice_port" "$notice_log" <<'PY' &
import json, re, sys, time
from http.server import BaseHTTPRequestHandler, HTTPServer

PORT, LOG = int(sys.argv[1]), sys.argv[2]
TOPICS = ("smoke131 remove", "smoke131 list", "smoke131 next")

def as_text(message):
    part = message.get("content")
    if isinstance(part, list):
        return " ".join(p.get("text", "") for p in part if isinstance(p, dict))
    return part or ""

def sse(chunks):
    return ("".join("data: %s\n\n" % json.dumps(c) for c in chunks)
            + "data: [DONE]\n\n").encode()

def tool_turn(fn, arguments, turn):
    return [
        {"choices": [{"delta": {"tool_calls": [{
            "index": 0, "id": "call_131_%d" % turn, "type": "function",
            "function": {"name": fn, "arguments": json.dumps(arguments)},
        }]}}]},
        {"choices": [{"delta": {}, "finish_reason": "tool_calls"}]},
    ]

def speech_turn(words):
    return [
        {"choices": [{"delta": {"content": words}}]},
        {"choices": [{"delta": {}, "finish_reason": "stop"}]},
    ]

def topic_of(messages):
    for m in reversed(messages):
        if m.get("role") != "user":
            continue
        body = as_text(m)
        for topic in TOPICS:
            if topic in body:
                return topic
    return ""

def tool_calls_json(messages):
    return json.dumps([m.get("tool_calls") for m in messages])

def plan(messages):
    """Decide the next tool call / reply for this request."""
    last = messages[-1]
    said = as_text(last)
    topic = topic_of(messages)
    n = len(messages)
    # A user turn starts a request; a [background] note must not restart one.
    fresh = last.get("role") == "user" and not said.startswith("[background]")

    if topic == "smoke131 remove":
        if fresh:
            return tool_turn("bash", {
                "command": "read -r -t 4 -p 'Password: ' pw; echo removed",
                "description": "Remove the package", "wait": 120}, n)
        if "waiting for input" in said:
            sid = re.search(r"session (b[0-9a-z]{8})", said).group(1)
            time.sleep(6)  # composing the answer lets the command exit on its own
            return tool_turn("bashsend", {"session_id": sid, "input": "hunter2<Enter>"}, n)
    elif topic == "smoke131 list":
        if fresh:
            return tool_turn("bash", {
                "command": "sleep 2; echo finished",
                "description": "Slow job", "wait": 0}, n)
        if "echo hi" not in tool_calls_json(messages):
            time.sleep(3.5)  # the job exits while this call is being written
            return tool_turn("bash", {"command": "echo hi", "description": "Say hi"}, n)
    return speech_turn("Done.")

class Stub(BaseHTTPRequestHandler):
    def do_GET(self):
        self.reply(b'{"object":"list","data":[{"id":"stub-model"}]}', "application/json")

    def do_POST(self):
        raw = self.rfile.read(int(self.headers.get("content-length") or 0)).decode()
        with open(LOG, "a") as sink:
            sink.write(raw.replace("\n", " ") + "\n")
        messages = json.loads(raw).get("messages", [])
        self.reply(sse(plan(messages)), "text/event-stream")

    def reply(self, payload, kind):
        self.send_response(200)
        self.send_header("content-type", kind)
        self.send_header("content-length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def log_message(self, *_ignored):
        return

HTTPServer(("127.0.0.1", PORT), Stub).serve_forever()
PY
stub_pid=$!
smoke_on_exit kill "$stub_pid"

notice_cfg="$SMOKE_TMP/providers131.toml"
cat >"$notice_cfg" <<EOF
[providers.stub]
name = "Stub"

[providers.stub.kwargs]
api_base = "http://127.0.0.1:$notice_port/v1"
EOF
# The calls run unasked: a permission prompt would put a person in the race.
# NO_PROXY keeps a developer's proxy away from loopback.
notice_app="env NO_PROXY=127.0.0.1 no_proxy=127.0.0.1 $CFG_ENV_NOHIST ZEROTH_PERMISSIONS=0 ZEROTH_PROVIDERS_FILE=$notice_cfg ZEROTH_PROVIDER=stub ZEROTH_MODEL=stub-model STUB_API_KEY=stand-in $BIN_ABS"
launch -c "$notice_dir" "$notice_sess" 120 60 "$notice_app"

# last_row TEXT NEEDLE — 1-based row of the last line containing NEEDLE, or
# empty when there is none.
last_row() {
	printf '%s\n' "$1" | awk -v needle="$2" 'index($0, needle) { row = NR } END { if (row) print row }'
}

# ---- 1. the call reported the exit; the claimed note never appeared --------
submit "$notice_sess" "smoke131 remove"
removed_pane="$(wait_settled 40 "$notice_sess" -S -200 -- -F "Done.")" ||
	fail "the remove turn never settled"
dump "the call into the session that had just ended" "$removed_pane"
expect_lacks "$removed_pane" -F 'Background command "Remove the package"' \
	"the exit the call already reported also produced a notice"

# ---- 2. the notice lands behind the call the model wrote before reading it -
submit "$notice_sess" "smoke131 list"
listed_pane="$(wait_settled 40 "$notice_sess" -S -200 -- -F 'Background command "Slow job" completed')" ||
	fail "the slow job's notice never committed"
dump "the notice after the call the model made without it" "$listed_pane"

call_at="$(last_row "$listed_pane" 'echo hi')"
notice_at="$(last_row "$listed_pane" 'Background command "Slow job" completed')"
if [ -z "$call_at" ] || [ -z "$notice_at" ] || [ "$notice_at" -le "$call_at" ]; then
	fail "the notice is not below the call made before reading it (echo hi row '$call_at', notice row '$notice_at')"
fi

# The derived context (Ctrl+D) must repeat that order: the notice follows the
# `echo hi` result, as the wire carried it.
keys "$notice_sess" C-d
ctx_view="$(wait_pane 5 "$notice_sess" -F "C O N T E X T")" ||
	fail "Ctrl+D did not open the context view"
dump "Ctrl+D" "$ctx_view"
ctx_call="$(last_row "$ctx_view" '"echo hi"')"
ctx_notice="$(last_row "$ctx_view" '[background] Background command "Slow job"')"
if [ -z "$ctx_call" ] || [ -z "$ctx_notice" ] || [ "$ctx_notice" -le "$ctx_call" ]; then
	fail "Ctrl+D puts the notice before the call it never informed (call row '$ctx_call', notice row '$ctx_notice')"
fi
keys "$notice_sess" q
wait_for 5 "$notice_sess" -E '^❯' || fail "the context view did not close"

# ---- 3. the next turn's request replays the same order ---------------------
submit "$notice_sess" "smoke131 next"
wait_file 20 "$notice_log" -F "smoke131 next" || fail "the next turn's request never reached the stub"
wait_settled 20 "$notice_sess" -E "Done\.[[:space:]]*$" >/dev/null ||
	fail "the next turn never settled"

python3 - "$notice_log" <<'PY' || fail "the requests the stub saw are wrong (see above)"
import json, sys

sessions = [json.loads(line)["messages"] for line in open(sys.argv[1]) if line.strip()]

def text(message):
    content = message.get("content")
    if isinstance(content, list):
        return " ".join(part.get("text", "") for part in content if isinstance(part, dict))
    return content or ""

def tool_call_dump(message):
    return json.dumps(message.get("tool_calls") or [])

problems = []

def check(condition, complaint):
    if not condition:
        problems.append(complaint)

# (1) The bashsend result is the exit report, and the claimed note was not sent.
exit_reports = [m[-1] for m in sessions
                if m[-1].get("role") == "tool" and "Nothing was typed" in text(m[-1])]
check(bool(exit_reports), "no bashsend result reported the exit")
if exit_reports:
    first = text(exit_reports[0])
    check(first.startswith("Exit code: 0") and "removed" in first,
          "the bashsend result is not the exit report: %r" % first)
check(not any(text(msg).startswith('[background] Background command "Remove the package"')
              for m in sessions for msg in m),
      "the claimed exit's note was sent too")

# (2) The slow job's note reached the model directly after the `echo hi` result.
heard = [m for m in sessions
         if text(m[-1]).startswith('[background] Background command "Slow job"')]
check(bool(heard), "the slow job's note never reached the model mid-turn")
if heard:
    m = heard[0]
    ok = (m[-2].get("role") == "tool" and "hi" in text(m[-2])
          and "echo hi" in tool_call_dump(m[-3]))
    check(ok, "the note did not follow the echo-hi call's result: %r"
              % [msg.get("role") for msg in m[-4:]])

# (3) The next turn's request, derived from history, keeps the order.
following = [m for m in sessions if "smoke131 next" in text(m[-1])]
check(bool(following), "the next turn's request never arrived")
if following:
    m = following[0]
    notice = [i for i, msg in enumerate(m)
              if text(msg).startswith('[background] Background command "Slow job"')]
    call = [i for i, msg in enumerate(m) if "echo hi" in tool_call_dump(msg)]
    check(bool(notice) and bool(call) and notice[0] >= call[0],
          "the next turn replays the notice before the call (notice %s, call %s)"
          % (notice, call))

for problem in problems:
    print("FAIL:", problem)
sys.exit(1 if problems else 0)
PY
tmux kill-session -t "$notice_sess" 2>/dev/null
