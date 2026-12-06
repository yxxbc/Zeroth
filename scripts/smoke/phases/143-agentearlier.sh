#!/usr/bin/env bash
# Phase 143 — a wait that reports the user's next run still hands the lead the first run's answer

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# docs/agents/agent-tools.md, "A report covers one run", over the REAL backend
# with a stub provider. The lead starts a background agent to build the
# frontend and then waits for it via `agentoutput`. While the agent is writing
# its final reply, the user sends it another message from its session view;
# the message arrives after the run's last drain, so the agent's thread begins
# the next run the moment this one ends (docs/input/queue.md). The wait sees
# the agent at work again and reports that second run, while the first run's
# ending is delivered as an ordinary notice. That report used to consume the
# notice unread, so the lead never saw the answer to the task it had actually
# given. What must hold now:
#
#   1. the wait result carries the second run's answer, followed by the first's
#      under the "earlier" introduction;
#   2. no lead request carries the first answer as a separate notice, nor the
#      "user resumed" note (the report covers both);
#   3. the main conversation commits neither notice's cell, and Ctrl+D shows
#      the earlier answer inside the report.
#
# The stub withholds the agent's first reply until the user's message has been
# queued in its session view. The script touches a marker file once the queued
# echo is on screen, which is the moment the backend may answer.
earlier_sess="${S}_agentearlier"
earlier_dir="$(work_dir earlier)"
earlier_log="$SMOKE_TMP/stub143.log"
reply_held="$SMOKE_TMP/held143"
user_typed="$SMOKE_TMP/typed143"
earlier_port="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"

python3 - "$earlier_port" "$earlier_log" "$reply_held" "$user_typed" <<'PY' &
import json, os, re, sys, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PORT, LOG, HELD, TYPED = int(sys.argv[1]), sys.argv[2], sys.argv[3], sys.argv[4]
log_lock = threading.Lock()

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
            "index": 0, "id": "call_143_%d" % turn, "type": "function",
            "function": {"name": name, "arguments": json.dumps(arguments)},
        }]}}]},
        {"choices": [{"delta": {}, "finish_reason": "tool_calls"}]},
    ]

def is_lead(body):
    # `agent` is only ever offered to the lead; subagents cannot nest.
    return any((tool.get("function") or {}).get("name") == "agent"
               for tool in body.get("tools") or [])

def await_user_message():
    """Announce the held first reply and wait for the queued user message."""
    open(HELD, "w").close()
    deadline = time.time() + 60
    while not os.path.exists(TYPED) and time.time() < deadline:
        time.sleep(0.05)

def agent_frames(messages):
    if any("also add tests" in as_text(m) for m in messages):
        return say("Added tests in tests/.")
    await_user_message()
    return say("Frontend created with React.")

def lead_frames(messages):
    last = messages[-1]
    if last.get("role") == "user" and "smoke143 build" in as_text(last):
        return invoke("agent", {
            "description": "Create the frontend",
            "prompt": "Write the frontend.",
        }, len(messages))
    if last.get("role") == "tool" and "launched as" in as_text(last):
        agent_id = re.search(r"launched as (\S+) and working", as_text(last)).group(1)
        return invoke("agentoutput", {"agent_id": agent_id, "wait": 120}, len(messages))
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
        frames = lead_frames(messages) if lead else agent_frames(messages)
        self.reply(200, sse(frames), "text/event-stream")

    def reply(self, status, data, kind):
        self.send_response(status)
        self.send_header("content-type", kind)
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *_ignored):
        return

ThreadingHTTPServer(("127.0.0.1", PORT), Stub).serve_forever()
PY
stub_pid=$!
smoke_on_exit kill "$stub_pid"

earlier_cfg="$SMOKE_TMP/providers143.toml"
cat >"$earlier_cfg" <<EOF
[providers.stub]
name = "Stub"

[providers.stub.kwargs]
api_base = "http://127.0.0.1:$earlier_port/v1"
EOF
# No permission gate anywhere here — nothing may wait on a person. NO_PROXY
# keeps a developer proxy off the loopback.
earlier_app="env NO_PROXY=127.0.0.1 no_proxy=127.0.0.1 $CFG_ENV_NOHIST ZEROTH_PERMISSIONS=0 ZEROTH_PROVIDERS_FILE=$earlier_cfg ZEROTH_PROVIDER=stub ZEROTH_MODEL=stub-model STUB_API_KEY=stand-in $BIN_ABS"
launch -c "$earlier_dir" "$earlier_sess" 120 60 "$earlier_app"

# ---- the lead launches the agent and waits on it ---------------------------
submit "$earlier_sess" "smoke143 build"
poll 30 test -e "$reply_held" || fail "the agent's first reply never reached the stub"
waiting_pane="$(wait_pane 20 "$earlier_sess" -S -200 -- -F 'AgentOutput')" ||
	fail "the lead never started waiting on the agent"
dump "the lead waits on its agent" "$waiting_pane"

# ---- the user messages the agent while it writes its last reply ------------
# The roster opens on `● main`; one ↓ steps onto the agent, Enter opens its
# session view (Phase 96's walk).
keys "$earlier_sess" Down
sleep 0.15
keys "$earlier_sess" Down
sleep 0.15
keys "$earlier_sess" Enter
wait_for 10 "$earlier_sess" -E '^❯ Write the frontend\.' ||
	fail "the agent's session view did not open"
submit "$earlier_sess" "also add tests"
queued_pane="$(wait_pane 10 "$earlier_sess" -S -200 -- -F '  ❯ also add tests')" ||
	fail "the message never showed queued behind the agent's running reply"
dump "the message waits behind the agent's last reply" "$queued_pane"
touch "$user_typed"
agent_view="$(wait_pane 30 "$earlier_sess" -S -300 -- -F 'Added tests in tests/.')" ||
	fail "the agent never ran the user's message as its next run"
dump "the agent's own session" "$agent_view"

# ---- back in the main conversation ----------------------------------------
keys "$earlier_sess" Escape
main_pane="$(wait_settled 40 "$earlier_sess" -S -300 -- -F 'All done.')" ||
	fail "the lead's turn never ended"
dump "the main conversation" "$main_pane"
expect_lacks "$main_pane" -F 'Agent "Create the frontend" finished' \
	"the first run's answer committed a notice cell of its own, after the report that carries it"
expect_lacks "$main_pane" -F 'was resumed by user' \
	"the resume note committed a cell though the report covered the run it announced"

# The lead's derived context: the earlier answer sits inside the report.
keys "$earlier_sess" C-d
wait_for 5 "$earlier_sess" -F "C O N T E X T" || fail "Ctrl+D did not open the context view"
ctx_pane="$(wait_pane 5 "$earlier_sess" -F "Before this run it had ended an earlier one")" ||
	fail "Ctrl+D does not show the earlier answer the report carries"
dump "Ctrl+D" "$ctx_pane"
keys "$earlier_sess" q
wait_for 5 "$earlier_sess" -E '^❯' || fail "the context view did not close"

python3 - "$earlier_log" <<'PY' || fail "the requests the stub saw are wrong (see above)"
import json, sys

records = [json.loads(line) for line in open(sys.argv[1]) if line.strip()]

def text(message):
    content = message.get("content")
    if isinstance(content, list):
        return " ".join(part.get("text", "") for part in content if isinstance(part, dict))
    return content or ""

problems = []

def check(condition, complaint):
    if not condition:
        problems.append(complaint)

lead_requests = [r["messages"] for r in records if r["lead"]]
reports = [msg for m in lead_requests for msg in m
           if msg.get("role") == "tool"
           and "Final response:\nAdded tests in tests/." in text(msg)]
check(bool(reports), "no lead request carried the wait's report of the second run")

if reports:
    report = text(reports[-1])
    pieces = (
        "Final response:\nAdded tests in tests/.",
        "[Before this run it had ended an earlier one, whose notice had not reached you:]",
        "Final response:\nFrontend created with React.",
    )
    positions = [report.find(piece) for piece in pieces]
    check(-1 not in positions and positions == sorted(positions),
          "the report does not carry the first answer after its own: %r" % report)

# No lead request may carry the notices the report already covers.
for index, messages in enumerate(lead_requests):
    for msg in messages:
        if msg.get("role") == "user" and "[background agent]" in text(msg):
            problems.append("lead request %d carried a notice the report covered: %r"
                            % (index, text(msg)))

for problem in problems:
    print("FAIL:", problem)
sys.exit(1 if problems else 0)
PY
tmux kill-session -t "$earlier_sess" 2>/dev/null
note "a wait that reports the user's next run still hands the lead the first run's answer"
