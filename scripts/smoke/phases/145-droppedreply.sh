#!/usr/bin/env bash
# Phase 145 — a reply whose connection drops mid-stream starts over, the partial withdrawn

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# A connection lost under a reply (docs/providers/offline.md, *A connection
# lost mid-reply*). The user saw `request failed: request or response body
# error: error reading a body from connection: Connection timed out (os error
# 110)` — a turn killed half-way. Here a stub chat-completions server answers
# the first request with a thought and a couple of finished lines, then closes
# the socket mid-body (a chunked response where the terminating chunk never
# comes — the body read fails exactly as it would on a timeout or reset). The
# turn must survive: the retry takes back everything that attempt streamed,
# including the settled `Thought for` cell and the committed lines, from the
# screen, the scrollback and the rollout; the status line reads `retrying 1/3`
# with a toast explaining the disappearance; and the second answer streams the
# complete reply exactly once.
first="${S}_droppedreply"
cfg="$(mktemp -d "$SMOKE_TMP/droppedreply-cfg.XXXXXX")"
home="$(work_dir droppedreply)"
req_log="$SMOKE_TMP/droppedreply-requests.log"
port="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"

cat >"$cfg/providers.toml" <<PROVIDERS
[providers.flaky]
name = "Flaky"
api_model_base = "http://127.0.0.1:$port/v1"

[providers.flaky.kwargs]
api_base = "http://127.0.0.1:$port/v1"
PROVIDERS
cat >"$cfg/config.json" <<'CONFIG'
{ "provider": "flaky", "model": "stub-model" }
CONFIG

python3 - "$port" "$req_log" <<'PY' &
import json, sys, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

listen_port, log_path = int(sys.argv[1]), sys.argv[2]
counter_lock = threading.Lock()
requests_seen = 0


SUMMARY_PROMPT = "Summarize the conversation topic"


def body_text(message):
    content = message.get("content")
    if isinstance(content, list):
        return " ".join(part.get("text", "") for part in content if isinstance(part, dict))
    return content or ""


def is_title_request(messages):
    return bool(messages) and SUMMARY_PROMPT in body_text(messages[0])


def sse(delta, reason=None):
    return ("data: " + json.dumps({
        "id": "stub",
        "object": "chat.completion.chunk",
        "model": "stub-model",
        "choices": [{"index": 0, "delta": delta, "finish_reason": reason}],
    }) + "\n\n").encode()


class Stub(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def chunk(self, payload):
        self.wfile.write(b"%x\r\n%s\r\n" % (len(payload), payload))
        self.wfile.flush()

    def begin_stream(self):
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("transfer-encoding", "chunked")
        self.end_headers()

    def do_POST(self):
        global requests_seen
        raw = self.rfile.read(int(self.headers.get("content-length") or 0))
        body = json.loads(raw.decode())
        messages = body.get("messages", [])
        # The session-title worker asks the same provider for a short title
        # and is not one of the chat requests under test.
        if is_title_request(messages):
            self.begin_stream()
            self.chunk(sse({"content": "Parser talk."}))
            self.chunk(sse({}, "stop"))
            self.chunk(b"data: [DONE]\n\n")
            self.wfile.write(b"0\r\n\r\n")
            self.wfile.flush()
            return
        with counter_lock:
            requests_seen += 1
            nth = requests_seen
        with open(log_path, "a") as trace:
            trace.write(f"post {nth}\n")
        self.close_connection = True

        if nth == 1:
            # A thought, two completed lines and the beginning of a third —
            # then the socket dies under the reply, its terminating chunk
            # never written.
            self.begin_stream()
            self.chunk(sse({"role": "assistant", "reasoning_content": "Pondering draft one."}))
            for text in (
                "Draft one: the parser reads tokens.\n",
                "Draft one: then it builds a tree.\n",
                "Draft one: and then",
            ):
                self.chunk(sse({"content": text}))
            time.sleep(3)
            return

        # The retry: pause so the status line has time to show `retrying`.
        time.sleep(2)
        self.begin_stream()
        for text in ("Second attempt: ", "the whole reply ", "streams once."):
            self.chunk(sse({"content": text}))
        self.chunk(sse({}, "stop"))
        self.chunk(b"data: [DONE]\n\n")
        self.wfile.write(b"0\r\n\r\n")
        self.wfile.flush()

    def do_GET(self):
        body = json.dumps({"data": [{"id": "stub-model"}]}).encode()
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_args):
        pass


ThreadingHTTPServer(("127.0.0.1", listen_port), Stub).serve_forever()
PY
server=$!
smoke_on_exit "kill $server 2>/dev/null"

# Wait for the stub to accept connections (about 3s at most).
for _ in $(seq 1 30); do
	python3 -c "import socket, sys; s = socket.socket(); s.settimeout(0.2); sys.exit(0 if s.connect_ex(('127.0.0.1', $port)) == 0 else 1)" && break
	sleep 0.1
done

# Keep loopback away from any developer HTTPS proxy. Thinking display is on so
# the first attempt's thought can settle into a visible cell.
drop_env="-u HTTPS_PROXY -u https_proxy -u HTTP_PROXY -u http_proxy -u ALL_PROXY -u all_proxy ZEROTH_UPDATE_CHECK=0 ZEROTH_PROJECT_CONFIG=0 ZEROTH_CONFIG_DIR=$cfg ZEROTH_SESSIONS_DIR=$cfg/sessions ZEROTH_HISTORY_FILE=/dev/null ZEROTH_CHECKPOINTS=0 ZEROTH_SKILLS_DIR=$SMOKE_SKILLS ZEROTH_AGENTS_DIR=$SMOKE_AGENTS ZEROTH_PROVIDERS_FILE=$cfg/providers.toml ZEROTH_API_KEY=not-a-real-key ZEROTH_TIPS=0 ZEROTH_SHOW_THINKING=1"

launch -c "$home" "$first" 100 30 "env $drop_env $BIN_ABS"
wait_for 5 "$first" -F "stub-model" ||
	fail "the footer never named the stub model (the real backend did not activate)"
submit "$first" "explain the parser"

partial="$(wait_pane 10 "$first" -F "Draft one: then it builds a tree.")" ||
	fail "the first attempt's reply never reached the screen"
dump "the first attempt, streaming" "$partial"
retrying="$(wait_pane 15 "$first" -F "retrying 1/3")" ||
	fail "the dropped reply was never retried (did it fail the turn instead?)"
dump "the connection lost: the partial withdrawn, the request sent again" "$retrying"
settled="$(wait_pane 15 "$first" -E "^$SUMMARY_RE")" ||
	fail "the turn never settled after the retry"
dump "the second attempt's reply, the turn settled" "$settled"
history="$(pane "$first" -S -400)"

note "a reply whose connection drops mid-stream starts over"
expect_has "$partial" -F "Thought for" "the first attempt's thought never settled into its cell"
expect_has "$partial" -F "Draft one: the parser reads tokens." "the first attempt's finished line never committed"
expect_lacks "$retrying" -F "Draft one" "the withdrawn reply stayed on screen"
expect_lacks "$retrying" -F "Thought for" "the withdrawn attempt's thought stayed on screen"
expect_has "$retrying" -F "Connection lost mid-reply — starting it over" "no toast said why the reply went"
expect_lacks "$retrying" -F "request failed" "the dropped connection failed the turn"
expect_has "$settled" -F "Second attempt: the whole reply streams once." "the retried reply did not stream whole"
expect_lacks "$settled" -F "retrying" "the retry clause outlived the request that got through"
expect_lacks "$settled" -F "Conversation interrupted" "the restart was reported as an interrupt"
expect_lacks "$history" -F "Draft one" "the withdrawn reply survived in scrollback"
expect_lacks "$history" -F "Thought for" "the withdrawn thought survived in scrollback"
expect_lacks "$history" -F "request failed" "an error reached scrollback"
expect_eq "$(grep -cF "Second attempt: the whole reply streams once." <<<"$history")" "1" \
	"the reply should appear exactly once"
expect_eq "$(grep -c "^post" "$req_log")" "2" "the request should be sent exactly twice"

# The rollout tracks history: the popped thought is gone from the file, the
# reply that made it through is present.
poll 5 grep -rqF "streams once." "$cfg/sessions" ||
	fail "the reply never reached the rollout"
if grep -rqF "Pondering draft one" "$cfg/sessions"; then
	fail "the withdrawn thought survived in the rollout"
fi
kill "$server" 2>/dev/null
tmux kill-session -t "$first" 2>/dev/null

# ---- act two: a subagent's reply drops while its session view is open ----
# The lead starts one foreground agent. The agent's first request streams two
# completed lines and is held there; the script opens the agent's view, then
# releases the hold so the connection dies the same way. The view withdraws
# the partial and explains why, the retry streams the agent's full reply once,
# and the lead's next request carries exactly that reply as the agent's answer
# — the forwarder's own record is withdrawn as well, never with the partial
# glued to the reply that replaced it.
second="${S}_droppedagent"
agent_home="$(work_dir droppedagent)"
agent_log="$SMOKE_TMP/droppedagent.log"
held_flag="$SMOKE_TMP/held145"
go_flag="$SMOKE_TMP/go145"
agent_port="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"

python3 - "$agent_port" "$agent_log" "$held_flag" "$go_flag" <<'PY' &
import json, os, sys, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

listen_port, log_path, held_path, go_path = int(sys.argv[1]), sys.argv[2], sys.argv[3], sys.argv[4]
counter_lock = threading.Lock()
agent_requests = 0


def body_text(message):
    content = message.get("content")
    if isinstance(content, list):
        return " ".join(part.get("text", "") for part in content if isinstance(part, dict))
    return content or ""


SUMMARY_PROMPT = "Summarize the conversation topic"


def is_title_request(messages):
    return bool(messages) and SUMMARY_PROMPT in body_text(messages[0])


def spoken(words):
    return {"choices": [{"delta": {"content": words}}]}


def finished(reason):
    return {"choices": [{"delta": {}, "finish_reason": reason}]}


class Stub(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_GET(self):
        payload = b'{"object":"list","data":[{"id":"stub-model"}]}'
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def chunk(self, payload):
        self.wfile.write(b"%x\r\n%s\r\n" % (len(payload), payload))
        self.wfile.flush()

    def emit(self, sequence, cut=False):
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("transfer-encoding", "chunked")
        self.end_headers()
        for frame in sequence:
            self.chunk(("data: %s\n\n" % json.dumps(frame)).encode())
        if cut:
            return
        self.chunk(b"data: [DONE]\n\n")
        self.wfile.write(b"0\r\n\r\n")
        self.wfile.flush()

    def do_POST(self):
        global agent_requests
        raw = self.rfile.read(int(self.headers.get("content-length") or 0))
        body = json.loads(raw.decode())
        messages = body.get("messages", [])
        # A title request from the session-title worker is not a chat turn.
        if is_title_request(messages):
            self.emit([spoken("Parser survey."), finished("stop")])
            return
        # `agent` is offered to the lead only; subagents never nest.
        is_lead = any(
            (tool.get("function") or {}).get("name") == "agent"
            for tool in body.get("tools") or []
        )
        with counter_lock, open(log_path, "a") as sink:
            sink.write(json.dumps({"lead": is_lead, "messages": messages}) + "\n")
        self.close_connection = True

        if not is_lead:
            with counter_lock:
                agent_requests += 1
                nth = agent_requests
            if nth == 1:
                # Two finished lines and a third begun; hold the connection
                # open until the script has read them in the session view,
                # then let it die mid-reply.
                self.send_response(200)
                self.send_header("content-type", "text/event-stream")
                self.send_header("transfer-encoding", "chunked")
                self.end_headers()
                for words in (
                    "Agent draft one: line A.\n",
                    "Agent draft one: line B.\n",
                    "Agent draft one: and",
                ):
                    self.chunk(("data: %s\n\n" % json.dumps(spoken(words))).encode())
                open(held_path, "w").close()
                deadline = time.time() + 60
                while not os.path.exists(go_path) and time.time() < deadline:
                    time.sleep(0.05)
                return
            time.sleep(1.5)
            self.emit([spoken("The agent's whole reply."), finished("stop")])
        elif "smoke145 agent" in body_text(messages[-1]):
            call = {
                "index": 0,
                "id": "call_145",
                "type": "function",
                "function": {
                    "name": "agent",
                    "arguments": json.dumps({
                        "description": "Survey the parser",
                        "prompt": "Survey the parser.",
                        "run_in_background": False,
                    }),
                },
            }
            self.emit([
                {"choices": [{"delta": {"tool_calls": [call]}}]},
                finished("tool_calls"),
            ])
        else:
            self.emit([spoken("All done."), finished("stop")])

    def log_message(self, *_args):
        pass


ThreadingHTTPServer(("127.0.0.1", listen_port), Stub).serve_forever()
PY
agent_server=$!
smoke_on_exit "kill $agent_server 2>/dev/null"

agent_providers="$SMOKE_TMP/providers145.toml"
cat >"$agent_providers" <<EOF
[providers.stub]
name = "Stub"

[providers.stub.kwargs]
api_base = "http://127.0.0.1:$agent_port/v1"
EOF
agent_app="env NO_PROXY=127.0.0.1 no_proxy=127.0.0.1 $CFG_ENV_NOHIST ZEROTH_PERMISSIONS=0 ZEROTH_PROVIDERS_FILE=$agent_providers ZEROTH_PROVIDER=stub ZEROTH_MODEL=stub-model STUB_API_KEY=stand-in $BIN_ABS"
launch -c "$agent_home" "$second" 120 40 "$agent_app"
submit "$second" "smoke145 agent"
poll 30 test -e "$held_flag" || fail "the agent's first request never reached the stub"

# The roster walk: ↓ on `● main`, ↓ onto the agent, Enter to open its view.
# Every step polls for the state it should have produced instead of sleeping
# past it: a ↓ that lands before the roster paints opens the roster, and the
# walk would then end on `main` — reported as "the view never showed the
# partial reply", which hides the actual cause. The `❯` row marker is the
# stable signal; the footer hint's last words change once an agent settles
# (`x to stop` → `x to clear`), so polling on the hint misleads.
keys "$second" Down
wait_for 5 "$second" -F "❯ ● main" || fail "↓ did not open the roster on main"
keys "$second" Down
wait_for 5 "$second" -E '❯ ◯ general-purpose' || fail "↓ did not step onto the agent's row"
keys "$second" Enter
viewing="$(wait_pane 10 "$second" -F "Agent draft one: line B.")" ||
	fail "the agent's session view never showed its partial reply"
dump "the agent's session view, its reply streaming" "$viewing"
expect_has "$viewing" -E '^❯ Survey the parser\.' "the agent's session view did not open"

# Release the hold: the connection drops under the reply.
touch "$go_flag"
agent_retrying="$(wait_pane 15 "$second" -F "retrying 1/3")" ||
	fail "the agent's dropped reply was never retried"
dump "the agent's connection lost: its partial withdrawn" "$agent_retrying"
answered="$(wait_pane 15 "$second" -F "The agent's whole reply.")" ||
	fail "the agent's retried reply never reached its session view"
dump "the agent's whole reply" "$answered"
agent_history="$(pane "$second" -S -400)"

keys "$second" Escape
lead_done="$(wait_settled 30 "$second" -S -300 -- -F 'All done.')" ||
	fail "the lead's turn never ended"
dump "the lead, after the agent answered" "$lead_done"

note "a subagent's reply whose connection drops mid-stream starts over"
expect_lacks "$agent_retrying" -F "Agent draft one" "the withdrawn reply stayed in the agent's session view"
expect_has "$agent_retrying" -F "Connection lost mid-reply — starting it over" \
	"no toast said why the agent's reply went"
expect_lacks "$agent_history" -F "Agent draft one" "the withdrawn reply survived in the session view's scrollback"
expect_eq "$(grep -cF "The agent's whole reply." <<<"$agent_history")" "1" \
	"the agent's reply should appear exactly once in its session view"
expect_lacks "$lead_done" -F "request failed" "an error reached the lead's conversation"

python3 - "$agent_log" <<'PY' || fail "the agent's answer the lead read is wrong (see above)"
import json, sys

with open(sys.argv[1]) as source:
    calls = [json.loads(line) for line in source if line.strip()]


def body_text(message):
    content = message.get("content")
    if isinstance(content, list):
        return " ".join(part.get("text", "") for part in content if isinstance(part, dict))
    return content or ""


subagent_calls = [call for call in calls if not call["lead"]]
if len(subagent_calls) != 2:
    print("FAIL: the agent's request should be sent exactly twice, got %d" % len(subagent_calls))
    sys.exit(1)

forwarded = [
    body_text(message)
    for call in calls if call["lead"]
    for message in call["messages"]
    if message.get("role") == "tool" and "The agent's whole reply." in body_text(message)
]
if not forwarded:
    print("FAIL: no lead request carried the agent's answer")
    sys.exit(1)
if "draft one" in forwarded[-1]:
    print("FAIL: the lead was handed the withdrawn partial: %r" % forwarded[-1])
    sys.exit(1)
PY
tmux kill-session -t "$second" 2>/dev/null
