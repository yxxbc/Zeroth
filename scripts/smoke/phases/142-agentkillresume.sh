#!/usr/bin/env bash
# Phase 142 — the lead's agentkill takes back the note that the user resumed the run

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Following docs/agents/agent-tools.md, "A resume is news when it starts": the
# news that an agent is running lasts only until the lead learns that run has
# ended. This is Phase 141's setup over the REAL backend with a stub provider,
# except that the round the lead happens to be in when the user restarts the
# failed agent answers `agentkill` — before the lead has read the "running
# again" note. The kill's report is itself the run's end, and a stop the lead
# made gets no notice, so that note used to reach the lead immediately after
# the kill result, openly contradicting it. The kill now retracts it.
#
# Two outcomes are asserted:
#   1. the lead's request after the kill carries the kill report, which names
#      the user's message, and no request anywhere carries the note;
#   2. the main conversation has no `was resumed by user` cell — nobody read a
#      note nobody owes — and Ctrl+D shows no note either.
#
# Timing is enforced by the stub: the lead's post-failure round is parked
# until the revived agent's request arrives, and that request is parked until
# the lead's request after the kill, so the kill always hits a live run.
killresume_sess="${S}_agentkillresume"
killresume_dir="$(work_dir killresume)"
killresume_log="$SMOKE_TMP/stub142.log"
killresume_port="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"

python3 - "$killresume_port" "$killresume_log" <<'PY' &
import json, re, sys, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PORT, LOG = int(sys.argv[1]), sys.argv[2]
log_lock = threading.Lock()
agent_awake = threading.Event()
kill_done = threading.Event()

def as_text(message):
    content = message.get("content")
    if isinstance(content, list):
        return " ".join(p.get("text", "") for p in content if isinstance(p, dict))
    return content or ""

def sse(chunks):
    return ("".join("data: %s\n\n" % json.dumps(c) for c in chunks)
            + "data: [DONE]\n\n").encode()

def say(words):
    return [
        {"choices": [{"delta": {"content": words}}]},
        {"choices": [{"delta": {}, "finish_reason": "stop"}]},
    ]

def invoke(name, arguments, turn):
    return [
        {"choices": [{"delta": {"tool_calls": [{
            "index": 0, "id": "call_142_%d" % turn, "type": "function",
            "function": {"name": name, "arguments": json.dumps(arguments)},
        }]}}]},
        {"choices": [{"delta": {}, "finish_reason": "tool_calls"}]},
    ]

def is_lead(body):
    # Subagents are never handed the `agent` tool, so its presence marks the
    # lead's own requests.
    return any((tool.get("function") or {}).get("name") == "agent"
               for tool in body.get("tools") or [])

def agent_reply(messages):
    if not any("continue with React" in as_text(m) for m in messages):
        return None
    agent_awake.set()
    kill_done.wait(60)  # stay at work until the lead's kill actually lands
    return say("Frontend created with React.")

def lead_reply(messages):
    last = messages[-1]
    turn = len(messages)
    if last.get("role") == "user" and "smoke142 build" in as_text(last):
        return invoke("agent", {
            "description": "Create the frontend",
            "prompt": "Write the frontend.",
            "run_in_background": False,
        }, turn)
    if last.get("role") == "tool" and "[agent failed:" in as_text(last):
        # The lead continues its round by stopping the agent the user is
        # restarting — before it could read the note announcing the restart.
        agent_id = re.search(r"\[agent (\S+) — agentsend", as_text(last)).group(1)
        agent_awake.wait(60)
        time.sleep(1.0)
        return invoke("agentkill", {"agent_id": agent_id}, turn)
    kill_done.set()
    return say("All done.")

class Stub(BaseHTTPRequestHandler):
    def do_GET(self):
        self.reply(200, b'{"object":"list","data":[{"id":"stub-model"}]}', "application/json")

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("content-length") or 0)).decode())
        messages = body.get("messages", [])
        lead = is_lead(body)
        with log_lock, open(LOG, "a") as sink:
            sink.write(json.dumps({"lead": lead, "messages": messages}) + "\n")
        if not lead:
            frames = agent_reply(messages)
            if frames is None:
                self.reply(400, b'{"error":{"message":"smoke142 refused the request"}}',
                           "application/json")
                return
        else:
            frames = lead_reply(messages)
        self.reply(200, sse(frames), "text/event-stream")

    def reply(self, status, data, kind):
        try:
            self.send_response(status)
            self.send_header("content-type", kind)
            self.send_header("content-length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)
        except (BrokenPipeError, ConnectionResetError):
            pass  # the stopped agent's request was let go by its run

    def log_message(self, *_ignored):
        return

ThreadingHTTPServer(("127.0.0.1", PORT), Stub).serve_forever()
PY
stub_pid=$!
smoke_on_exit kill "$stub_pid"

killresume_cfg="$SMOKE_TMP/providers142.toml"
cat >"$killresume_cfg" <<EOF
[providers.stub]
name = "Stub"

[providers.stub.kwargs]
api_base = "http://127.0.0.1:$killresume_port/v1"
EOF
# Nothing here waits on a person: permissions stay off. NO_PROXY keeps any
# developer proxy away from the loopback address.
killresume_app="env NO_PROXY=127.0.0.1 no_proxy=127.0.0.1 $CFG_ENV_NOHIST ZEROTH_PERMISSIONS=0 ZEROTH_PROVIDERS_FILE=$killresume_cfg ZEROTH_PROVIDER=stub ZEROTH_MODEL=stub-model STUB_API_KEY=stand-in $BIN_ABS"
launch -c "$killresume_dir" "$killresume_sess" 120 60 "$killresume_app"

# ---- the foreground subagent fails; the lead carries on ----
submit "$killresume_sess" "smoke142 build"
failed_pane="$(wait_pane 30 "$killresume_sess" -S -200 -- -E 'Failed')" ||
	fail "the foreground subagent never resolved as failed"
dump "the lead read the failure and went on" "$failed_pane"

# ---- the user restarts the failed agent from its own session ---------------
# The roster opens on `● main`; one ↓ steps to the agent, Enter opens its
# session view (the walk from Phase 96).
keys "$killresume_sess" Down
sleep 0.15
keys "$killresume_sess" Down
sleep 0.15
keys "$killresume_sess" Enter
wait_for 10 "$killresume_sess" -E '^❯ Write the frontend\.' ||
	fail "the failed agent's session view did not open"
submit "$killresume_sess" "continue with React"
revived_view="$(wait_pane 10 "$killresume_sess" -S -200 -- -E '^❯ continue with React')" ||
	fail "the message never started the agent again"
dump "the revived agent's own session" "$revived_view"

# ---- back in the main conversation, the lead stops the revived run ---------
keys "$killresume_sess" Escape
main_pane="$(wait_settled 40 "$killresume_sess" -S -300 -- -F 'All done.')" ||
	fail "the lead's turn never ended"
dump "the main conversation" "$main_pane"
expect_has "$main_pane" -F 'AgentKill' "the lead's stop has no cell"
expect_lacks "$main_pane" -F 'was resumed by user' \
	"a resume cell committed for a note the lead's stop took back unread"

# The derived context: the stop's report is there, the retracted note is not.
keys "$killresume_sess" C-d
wait_for 5 "$killresume_sess" -F "C O N T E X T" || fail "Ctrl+D did not open the context view"
ctx_pane="$(wait_pane 5 "$killresume_sess" -F "Stopped (agent")" ||
	fail "Ctrl+D does not show the stop's report"
dump "Ctrl+D" "$ctx_pane"
expect_lacks "$ctx_pane" -F "is running again" "Ctrl+D shows the note the stop took back"
keys "$killresume_sess" q
wait_for 5 "$killresume_sess" -E '^❯' || fail "the context view did not close"

python3 - "$killresume_log" <<'PY' || fail "the requests the stub saw are wrong (see above)"
import json, sys

records = [json.loads(line) for line in open(sys.argv[1]) if line.strip()]

def text(message):
    content = message.get("content")
    if isinstance(content, list):
        return " ".join(part.get("text", "") for part in content if isinstance(part, dict))
    return content or ""

def is_stop_report(message):
    return message.get("role") == "tool" and "Stopped (agent" in text(message)

problems = []

def check(condition, complaint):
    if not condition:
        problems.append(complaint)

lead_requests = [r["messages"] for r in records if r["lead"]]

# (1) Some lead request carried the kill report, and it named the user's words.
after_kill = next((m for m in lead_requests
                   if any(is_stop_report(msg) for msg in m)), None)
check(after_kill is not None, "no lead request carried the kill's report")
if after_kill is not None:
    report = next(text(msg) for msg in after_kill if is_stop_report(msg))
    check("— message from the user: continue with React —" in report,
          "the kill's report does not name the user's message: %r" % report)

# (2) No lead request, ever, carried the retracted note.
for index, messages in enumerate(lead_requests):
    for msg in messages:
        if "is running again" in text(msg):
            problems.append("lead request %d carried the note the stop took back: %r"
                            % (index, text(msg)))

for problem in problems:
    print("FAIL:", problem)
sys.exit(1 if problems else 0)
PY
tmux kill-session -t "$killresume_sess" 2>/dev/null
note "the lead's agentkill takes back the note that the user resumed the run"
