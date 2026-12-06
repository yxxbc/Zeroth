#!/usr/bin/env bash
# Phase 141 — a failed subagent the user messages back to work is news the lead hears at once

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# The reported bug (docs/agents/agent-tools.md, *A resume is news when it
# starts*), exercised on the REAL backend with a stub provider. The lead starts
# a foreground subagent to build the frontend; the subagent's request is
# refused, the lead reads `[agent failed: …]` and carries on. The user then
# opens the failed agent's view, tells it to continue, and it does — but the
# lead used to learn about that only when the new run ENDED, so meanwhile it
# still believed the agent was dead (and might start the work itself). The
# revive now reaches the lead immediately:
#
#   1. the lead's in-flight turn reads the note at the next round boundary,
#      right after the call it was making when the user spoke; the note names
#      the failure, quotes the user's message, and says it came from the user
#      rather than the lead;
#   2. the main conversation displays `● Agent "Create the frontend" was
#      resumed by user` where the lead read it — below that call's cell;
#   3. Ctrl+D shows the note inside the lead's context, and the revived run's
#      completion still arrives as a notice when it ends.
#
# The stub holds the lead's post-failure round until the revived agent's
# request arrives, guaranteeing that the revive lands while the turn runs.
session="${S}_agentrevive"
work="$(work_dir revive)"
stub_log="$SMOKE_TMP/stub141.log"
stub_port="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"

python3 - "$stub_port" "$stub_log" <<'PY' &
import json, sys, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

listen_port, log_path = int(sys.argv[1]), sys.argv[2]
write_lock = threading.Lock()
revived = threading.Event()


def event_stream(frames):
    payload = "".join("data: %s\n\n" % json.dumps(frame) for frame in frames)
    return (payload + "data: [DONE]\n\n").encode()


def message_text(message):
    content = message.get("content")
    if isinstance(content, list):
        return " ".join(part.get("text", "") for part in content if isinstance(part, dict))
    return content or ""


def plain_answer(words):
    return [
        {"choices": [{"delta": {"content": words}}]},
        {"choices": [{"delta": {}, "finish_reason": "stop"}]},
    ]


def tool_call(name, arguments, nth):
    call = {
        "index": 0,
        "id": "call_141_%d" % nth,
        "type": "function",
        "function": {"name": name, "arguments": json.dumps(arguments)},
    }
    return [
        {"choices": [{"delta": {"tool_calls": [call]}}]},
        {"choices": [{"delta": {}, "finish_reason": "tool_calls"}]},
    ]


class Stub(BaseHTTPRequestHandler):
    def reply(self, code, payload, content_type):
        self.send_response(code)
        self.send_header("content-type", content_type)
        self.send_header("content-length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_GET(self):
        self.reply(200, b'{"object":"list","data":[{"id":"stub-model"}]}', "application/json")

    def do_POST(self):
        raw = self.rfile.read(int(self.headers.get("content-length") or 0))
        body = json.loads(raw.decode())
        messages = body.get("messages", [])
        # `agent` is offered to the lead only — subagents never nest.
        is_lead = any(
            (tool.get("function") or {}).get("name") == "agent"
            for tool in body.get("tools") or []
        )
        with write_lock, open(log_path, "a") as sink:
            sink.write(json.dumps({"lead": is_lead, "messages": messages}) + "\n")

        last = messages[-1]
        depth = len(messages)

        if not is_lead:
            if any("continue with React" in message_text(m) for m in messages):
                revived.set()
                time.sleep(0.5)
                self.reply(200, event_stream(plain_answer("Frontend created with React.")), "text/event-stream")
                return
            self.reply(400, b'{"error":{"message":"smoke141 refused the request"}}', "application/json")
            return

        if last.get("role") == "user" and "smoke141 build" in message_text(last):
            frames = tool_call(
                "agent",
                {
                    "description": "Create the frontend",
                    "prompt": "Write the frontend.",
                    "run_in_background": False,
                },
                depth,
            )
        elif last.get("role") == "tool" and "[agent failed:" in message_text(last):
            # The lead presses on with its turn — and is still running when
            # the user messages the failed agent.
            revived.wait(60)
            time.sleep(1.0)
            frames = tool_call(
                "bash",
                {"command": "echo checked", "description": "Check the tree"},
                depth,
            )
        else:
            frames = plain_answer("All done.")
        self.reply(200, event_stream(frames), "text/event-stream")

    def log_message(self, *_args):
        pass


ThreadingHTTPServer(("127.0.0.1", listen_port), Stub).serve_forever()
PY
stub_pid=$!
smoke_on_exit kill "$stub_pid"

providers="$SMOKE_TMP/providers141.toml"
cat >"$providers" <<EOF
[providers.stub]
name = "Stub"

[providers.stub.kwargs]
api_base = "http://127.0.0.1:$stub_port/v1"
EOF

# Permissions off so the lead's `echo` does not sit waiting for a human, and
# NO_PROXY to keep any developer proxy away from loopback.
app="env NO_PROXY=127.0.0.1 no_proxy=127.0.0.1 $CFG_ENV_NOHIST ZEROTH_PERMISSIONS=0 ZEROTH_PROVIDERS_FILE=$providers ZEROTH_PROVIDER=stub ZEROTH_MODEL=stub-model STUB_API_KEY=stand-in $BIN_ABS"
launch -c "$work" "$session" 120 60 "$app"

# ---- the subagent fails; the lead keeps going ----
submit "$session" "smoke141 build"
failed="$(wait_pane 30 "$session" -S -200 -- -E 'Failed')" ||
	fail "the foreground subagent never resolved as failed"
dump "the lead read the failure and went on" "$failed"

# ---- the user brings the failed agent back ----
# Down opens the roster on `● main`, a second Down moves onto the agent, Enter
# opens its session view (the same walk Phase 96 uses).
# Poll each step's own state, as in Phase 145's walk, so a key that arrives
# before the roster paints fails at the step that sent it.
# The `❯` row marker is the stable signal here: the footer hint's last words
# change once an agent settles (`x to stop` → `x to clear`), so polling on the
# hint would fail a walk that actually worked.
keys "$session" Down
wait_for 5 "$session" -F "❯ ● main" || fail "↓ did not open the roster on main"
keys "$session" Down
wait_for 5 "$session" -E '❯ ◯ general-purpose' || fail "↓ did not step onto the agent's row"
keys "$session" Enter
wait_for 10 "$session" -E '^❯ Write the frontend\.' ||
	fail "the failed agent's session view did not open"
submit "$session" "continue with React"
view="$(wait_pane 30 "$session" -S -200 -- -F "Frontend created with React.")" ||
	fail "the revived agent never answered in its session view"
dump "the revived agent's own session" "$view"

# ---- back out to the main conversation ----
keys "$session" Escape
main="$(wait_settled 40 "$session" -S -300 -- -F 'Agent "Create the frontend" finished')" ||
	fail "the revived run's completion notice never committed"
dump "the main conversation" "$main"
expect_has "$main" -F '● Agent "Create the frontend" was resumed by user' \
	"the main conversation shows no resume cell"
call_row="$(printf '%s\n' "$main" | grep -nF 'echo checked' | head -1 | cut -d: -f1)"
resume_row="$(printf '%s\n' "$main" | grep -nF 'was resumed by user' | head -1 | cut -d: -f1)"
if [ -z "$call_row" ] || [ -z "$resume_row" ] || [ "$resume_row" -le "$call_row" ]; then
	fail "the resume cell is not below the call the lead made before reading it (call row '$call_row', resume row '$resume_row')"
fi
expect_lacks "$main" -F "continue with React" \
	"the user's message to the agent was rendered in the main conversation (the note is context, not a cell)"

# ---- Ctrl+D: the note is in the lead's context ----
# The view opens on its tail, which is where the note sits.
keys "$session" C-d
wait_for 5 "$session" -F "C O N T E X T" || fail "Ctrl+D did not open the context view"
context="$(wait_pane 5 "$session" -F "is running again")" ||
	fail "Ctrl+D does not show the resume note in the lead's context"
dump "Ctrl+D" "$context"
keys "$session" q
wait_for 5 "$session" -E '^❯' || fail "the context view did not close"

# ---- what the stub actually received ----
python3 - "$stub_log" <<'PY' || fail "the requests the stub saw are wrong (see above)"
import json, sys

with open(sys.argv[1]) as source:
    calls = [json.loads(line) for line in source if line.strip()]


def body_text(message):
    content = message.get("content")
    if isinstance(content, list):
        return " ".join(part.get("text", "") for part in content if isinstance(part, dict))
    return content or ""


def carries_note(message):
    return "is running again" in body_text(message)


NOTES = (
    '[background agent] Agent "Create the frontend"',
    "after it failed",
    "these came from the user, not from you",
    "- continue with React",
)

problems = []
lead_calls = [call["messages"] for call in calls if call["lead"]]
with_note = next((msgs for msgs in lead_calls if any(carries_note(m) for m in msgs)), None)
if with_note is None:
    problems.append("no lead request ever carried the resume note")
else:
    note_at = next(i for i, m in enumerate(with_note) if carries_note(m))
    note = with_note[note_at]
    missing = [wanted for wanted in NOTES if wanted not in body_text(note)]
    if missing:
        problems.append("the resume note lacks %r: %r" % (missing, body_text(note)))
    if note.get("role") != "user":
        problems.append("the resume note is not a user-role message: %r" % note.get("role"))

    # Mid-turn delivery: the note follows the result of the call the lead was
    # making when the user spoke, inside the turn that had read the failure.
    tool_at = [
        i for i, m in enumerate(with_note)
        if m.get("role") == "tool" and "checked" in body_text(m)
    ]
    failure_at = [
        i for i, m in enumerate(with_note)
        if m.get("role") == "tool" and "[agent failed:" in body_text(m)
    ]
    if not tool_at or note_at != tool_at[-1] + 1:
        problems.append(
            "the note did not follow the echo call's result (note %d, results %s)" % (note_at, tool_at)
        )
    if not failure_at or failure_at[-1] > note_at:
        problems.append(
            "the note did not come after the failure the lead read (note %d, failure %s)" % (note_at, failure_at)
        )
    earlier = lead_calls[:lead_calls.index(with_note)]
    if any(carries_note(m) for msgs in earlier for m in msgs):
        problems.append("an earlier request carried the note")
for problem in problems:
    print("FAIL:", problem)
sys.exit(1 if problems else 0)
PY
tmux kill-session -t "$session" 2>/dev/null
note "a failed subagent the user messages back to work is news the lead hears at once"
