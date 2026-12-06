#!/usr/bin/env bash
# Phase 144 — a subagent's progress updates: on its live row, and in the lead's agentoutput report

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# docs/agents/agent-progress.md, end to end against a stub provider. The lead
# starts a single FOREGROUND agent. The agent's opening reply is frozen after
# its first sentence so the lead's live cell can be read while the agent is
# still talking — `⎿  Agent: …`, the row that previously named only calls.
# Once released, the agent runs a command, reports, runs a second, then
# answers. The lead follows up with `agentoutput`, and the report — both the
# lead's AgentOutput cell and the tool result visible in the stub's next
# request — has to list the agent's two updates at the points where it said
# them, interleaved with its calls. Previously the forwarder erased the
# agent's words at every call, so the report had only the calls.
S144="${S}_agentprogress"
WORK="$(work_dir progress)"
STUB_LOG="$SMOKE_TMP/stub144.log"
HELD="$SMOKE_TMP/held144"
GO="$SMOKE_TMP/go144"
STUB_PORT="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"

python3 - "$STUB_PORT" "$STUB_LOG" "$HELD" "$GO" <<'PY' &
import json, os, re, sys, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

port = int(sys.argv[1])
log_path, held_path, go_path = sys.argv[2], sys.argv[3], sys.argv[4]
lock = threading.Lock()


def message_text(message):
    content = message.get("content")
    if isinstance(content, list):
        return " ".join(part.get("text", "") for part in content if isinstance(part, dict))
    return content or ""


def answer(words):
    return [{"choices": [{"delta": {"content": words}}]}]


def stop(reason):
    return [{"choices": [{"delta": {}, "finish_reason": reason}]}]


def call(name, arguments, seq):
    tool_call = {"index": 0, "id": "call_144_%d" % seq, "type": "function",
                 "function": {"name": name, "arguments": json.dumps(arguments)}}
    return [{"choices": [{"delta": {"tool_calls": [tool_call]}}]}] + stop("tool_calls")


class Stub(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_GET(self):
        listing = b'{"object":"list","data":[{"id":"stub-model"}]}'
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(listing)))
        self.end_headers()
        self.wfile.write(listing)

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers.get("content-length") or 0)).decode())
        messages = request.get("messages", [])
        # Subagents never nest, so only the lead has the `agent` tool.
        lead = any((tool.get("function") or {}).get("name") == "agent"
                   for tool in request.get("tools") or [])
        with lock, open(log_path, "a") as sink:
            sink.write(json.dumps({"lead": lead, "messages": messages}) + "\n")

        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("connection", "close")
        self.end_headers()

        newest = messages[-1]
        answered = sum(1 for message in messages if message.get("role") == "tool")
        if not lead:
            # Agent turns: talk, call, talk, call, conclude.
            if answered == 0:
                self.emit(answer("I'll list the work directory first."))
                open(held_path, "w").close()  # the script reads the live row now
                give_up = time.time() + 60
                while not os.path.exists(go_path) and time.time() < give_up:
                    time.sleep(0.05)
                self.emit(call("bash", {"command": "echo listing",
                                        "description": "List the work directory"}, len(messages)))
            elif answered == 1:
                self.emit(answer("The directory is empty.\n\nChecking the date next."))
                self.emit(call("bash", {"command": "echo dated",
                                        "description": "Print the date"}, len(messages)))
            else:
                self.emit(answer("Surveyed: the directory is empty."))
                self.emit(stop("stop"))
        elif newest.get("role") == "user" and "smoke144 survey" in message_text(newest):
            self.emit(call("agent", {"description": "Survey the work directory",
                                     "prompt": "Survey the work directory.",
                                     "run_in_background": False}, len(messages)))
        elif newest.get("role") == "tool" and "agentsend continues this conversation" in message_text(newest):
            agent = re.search(r"\[agent (\S+) — agentsend continues", message_text(newest)).group(1)
            self.emit(call("agentoutput", {"agent_id": agent}, len(messages)))
        else:
            self.emit(answer("All done."))
            self.emit(stop("stop"))
        self.wfile.write(b"data: [DONE]\n\n")
        self.wfile.flush()

    def emit(self, chunks):
        for chunk in chunks:
            self.wfile.write(("data: %s\n\n" % json.dumps(chunk)).encode())
        self.wfile.flush()

    def log_message(self, *_args):
        pass


ThreadingHTTPServer(("127.0.0.1", port), Stub).serve_forever()
PY
STUB_PID=$!
smoke_on_exit kill "$STUB_PID"

PROVIDER_FILE="$SMOKE_TMP/provider-144.toml"
cat >"$PROVIDER_FILE" <<EOF
[providers.stub]
name = "Stub"

[providers.stub.kwargs]
api_base = "http://127.0.0.1:$STUB_PORT/v1"
EOF

# No permission gate, so the agent's commands run unasked; NO_PROXY keeps a
# developer's proxy away from the loopback stub.
APP_CMD="env NO_PROXY=127.0.0.1 no_proxy=127.0.0.1 $CFG_ENV_NOHIST ZEROTH_PERMISSIONS=0 ZEROTH_PROVIDERS_FILE=$PROVIDER_FILE ZEROTH_PROVIDER=stub ZEROTH_MODEL=stub-model STUB_API_KEY=stand-in $BIN_ABS"
launch -c "$WORK" "$S144" 120 40 "$APP_CMD"

# ---- while the agent speaks, the lead's live row repeats its words ----
submit "$S144" "smoke144 survey"
poll 30 test -e "$HELD" || fail "the agent's first request never reached the stub"
live="$(wait_pane 20 "$S144" -F "⎿  Agent: I'll list the work directory first.")" ||
	fail "the lead's live agent cell never showed what the agent was saying"
dump "the lead's live cell while the agent talks" "$live"
# The bullet is omitted from the needle: a running cell's `●` blinks
# (docs/ui/tool-pulse.md).
expect_has "$live" -F "Agent(Survey the work directory)" "the lone agent's live cell is missing"
touch "$GO"

# ---- the agentoutput report echoes both of the agent's updates ----
main="$(wait_settled 60 "$S144" -S -300 -- -F 'All done.')" ||
	fail "the lead's turn never ended"
dump "the lead's transcript" "$main"
expect_has "$main" -F "● AgentOutput(Survey the work directory)" \
	"the agentoutput cell is missing or not named by the agent's task"
expect_has "$main" -E "Done \(agent a[0-9a-z]{8} · Survey the work directory · [0-9]+s · 2 tool uses\)" \
	"the report's frame is missing"
expect_has "$main" -F "Agent: I'll list the work directory first." \
	"the AgentOutput cell does not show what the agent said before its first call"
expect_has "$main" -F "Bash(echo listing)" "the AgentOutput cell lost the agent's first call"

python3 - "$STUB_LOG" <<'PY' || fail "the report the lead read is wrong (see above)"
import json, sys

requests = [json.loads(line) for line in open(sys.argv[1]) if line.strip()]


def flat_text(message):
    content = message.get("content")
    if isinstance(content, list):
        return " ".join(part.get("text", "") for part in content if isinstance(part, dict))
    return content or ""


lead_messages = [entry["messages"] for entry in requests if entry["lead"]]
reports = [flat_text(message)
           for messages in lead_messages
           for message in messages
           if message.get("role") == "tool" and flat_text(message).startswith("Done (agent ")]
if not reports:
    print("FAIL: no lead request carried the agentoutput report")
    sys.exit(1)
report = reports[-1]
print(report)

expected = [
    "Agent: I'll list the work directory first.\n",
    "Bash(echo listing)\n",
    "Agent: The directory is empty.\n  Checking the date next.\n",
    "Bash(echo dated)\n",
    "Final response:\nSurveyed: the directory is empty.",
]
positions = [report.find(piece) for piece in expected]
if -1 in positions or positions != sorted(positions):
    print("FAIL: the report does not list the agent's updates among its calls: %r" % (positions,))
    sys.exit(1)
PY
tmux kill-session -t "$S144" 2>/dev/null
note "a subagent's progress updates — its live row, the lead's agentoutput report"
smoke_finish
