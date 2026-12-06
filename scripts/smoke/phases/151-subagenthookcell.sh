#!/usr/bin/env bash
# Phase 151 — a subagent's SubagentStart hooks leave their cell on its own transcript

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# The hook-run cell from docs/tools/hooks.md, exercised end to end against a
# stub provider. One foreground agent is launched by the lead, and before its
# first round two SubagentStart hooks fire on the agent's own thread: the first
# briefs it through plain stdout (that event's context), the second exits 2,
# which cannot block anything at that point. Desired outcomes:
#   * the agent's first request contains the briefing, wrapped and labelled,
#     and never the exit-2 reason — that reason belongs to the user;
#   * the agent's session view carries `● Ran 2 SubagentStart hooks` beneath
#     the task it opened on: a context row, then the reason as a message;
#   * that cell stays on the agent's transcript; the lead never sees it.
S151="${S}_subagenthookcell"
WORKDIR="$(work_dir subagenthook)"
STUB_LOG="$SMOKE_TMP/hookstub151.log"
HOLD_FILE="$SMOKE_TMP/hold151"
RELEASE="$SMOKE_TMP/release151"
STUB_PORT="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"

python3 - "$STUB_PORT" "$STUB_LOG" "$HOLD_FILE" "$RELEASE" <<'PY' &
import json, os, sys, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

port, log_path, hold_path, go_path = int(sys.argv[1]), sys.argv[2], sys.argv[3], sys.argv[4]
write_lock = threading.Lock()


def body_text(message):
    content = message.get("content")
    if isinstance(content, list):
        return " ".join(item.get("text", "") for item in content if isinstance(item, dict))
    return content or ""


def frame(delta, finish=None):
    choice = {"delta": delta}
    if finish is not None:
        choice["finish_reason"] = finish
    return {"choices": [choice]}


def spoken(words):
    return [frame({"content": words})]


def end(reason):
    return [frame({}, reason)]


def tool_call(name, args):
    call = {"index": 0, "id": "call_151", "type": "function",
            "function": {"name": name, "arguments": json.dumps(args)}}
    return [frame({"tool_calls": [call]})] + end("tool_calls")


class Stub(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_GET(self):
        payload = b'{"object":"list","data":[{"id":"stub-model"}]}'
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_POST(self):
        length = int(self.headers.get("content-length") or 0)
        request = json.loads(self.rfile.read(length).decode())
        messages = request.get("messages", [])
        # The lead is the only caller offered the `agent` tool; subagents
        # cannot nest, so its absence identifies the agent's request.
        from_lead = any((tool.get("function") or {}).get("name") == "agent"
                        for tool in request.get("tools") or [])
        with write_lock, open(log_path, "a") as sink:
            sink.write(json.dumps({"lead": from_lead, "messages": messages}) + "\n")

        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("connection", "close")
        self.end_headers()

        newest = messages[-1]
        if not from_lead:
            # Park until the script has inspected the agent's session view.
            open(hold_path, "w").close()
            give_up = time.time() + 60
            while not os.path.exists(go_path) and time.time() < give_up:
                time.sleep(0.05)
            frames = spoken("Surveyed: nothing to report.") + end("stop")
        elif newest.get("role") == "user" and "smoke151 brief" in body_text(newest):
            frames = tool_call("agent", {"description": "Survey the repo",
                                         "prompt": "Survey the repo.",
                                         "run_in_background": False})
        else:
            frames = spoken("All done.") + end("stop")

        for chunk in frames:
            self.wfile.write(("data: %s\n\n" % json.dumps(chunk)).encode())
        self.wfile.write(b"data: [DONE]\n\n")
        self.wfile.flush()

    def log_message(self, *_args):
        pass


ThreadingHTTPServer(("127.0.0.1", port), Stub).serve_forever()
PY
STUB_PID=$!
smoke_on_exit kill "$STUB_PID"

PROVIDER_FILE="$SMOKE_TMP/provider-151.toml"
cat >"$PROVIDER_FILE" <<EOF
[providers.stub]
name = "Stub"

[providers.stub.kwargs]
api_base = "http://127.0.0.1:$STUB_PORT/v1"
EOF

HOOK_FILE="$SMOKE_TMP/hooks-151.json"
cat >"$HOOK_FILE" <<'HOOKS'
{"hooks": {
  "SubagentStart": [{"hooks": [
    {"type": "command", "command": "echo 'smoke151 the repo root is /srv/app'"},
    {"type": "command", "command": "echo 'smoke151 no deploys on Fridays' >&2; exit 2"}]}]
}}
HOOKS

# Untrusted-config bootstrap: no permission gate, hooks on, and NO_PROXY so a
# developer's proxy cannot intercept the loopback stub.
APP_CMD="env NO_PROXY=127.0.0.1 no_proxy=127.0.0.1 $CFG_ENV_NOHIST ZEROTH_PERMISSIONS=0 ZEROTH_HOOKS=1 ZEROTH_HOOKS_FILE=$HOOK_FILE ZEROTH_PROVIDERS_FILE=$PROVIDER_FILE ZEROTH_PROVIDER=stub ZEROTH_MODEL=stub-model STUB_API_KEY=stand-in $BIN_ABS"

# rows_below TEXT HEADER N — the N lines following the first line of TEXT
# that contains HEADER.
rows_below() {
	printf '%s\n' "$1" | awk -v head="$2" -v take="$3" '
		index($0, head) { for (i = 0; i < take && (getline row) > 0; i++) print row; exit }'
}

launch -n -c "$WORKDIR" "$S151" 120 50 "$APP_CMD"
trust_hooks "$S151"
submit "$S151" "smoke151 brief"
poll 30 test -e "$HOLD_FILE" || fail "the agent's first request never reached the stub"

# The agent-read request: briefing present, user-only reason absent.
expect_file_has "$STUB_LOG" -F "SubagentStart hook additional context: smoke151 the repo root is /srv/app" \
	"the agent never read its SubagentStart hook's context"
if grep -q -F "smoke151 no deploys on Fridays" "$STUB_LOG"; then
	fail "a SubagentStart hook's exit-2 reason reached the agent"
fi

# ---- the agent's session view: hooks' cell under its task ----
# Down opens the roster on `● main`; Down again lands on the agent; Enter opens
# its session view (the walk from phase 96).
HOOK_CELL="● Ran 2 SubagentStart hooks (ctrl+o to expand)"
keys "$S151" Down
sleep 0.15
keys "$S151" Down
sleep 0.15
keys "$S151" Enter
wait_for 10 "$S151" -E '^❯ Survey the repo\.' || fail "the agent's session view did not open"
agent_view="$(wait_pane 10 "$S151" -S -200 -- -F "$HOOK_CELL")" ||
	fail "the agent's session view shows no SubagentStart cell"
dump "the agent's session view, its hooks' cell under its task" "$agent_view"

cell_rows="$(rows_below "$agent_view" "$HOOK_CELL" 2)"
first_row="$(printf '%s\n' "$cell_rows" | sed -n 1p)"
second_row="$(printf '%s\n' "$cell_rows" | sed -n 2p)"
expect_has "$first_row" -F "⎿  Context added by SubagentStart hook" \
	"the cell lost its context row (saw: $cell_rows)"
expect_has "$second_row" -F "⎿  smoke151 no deploys on Fridays" \
	"the exit-2 reason is not a message row under the cell (saw: $cell_rows)"

task_line="$(printf '%s\n' "$agent_view" | grep -nF '❯ Survey the repo.' | cut -d: -f1 | head -1)"
cell_line="$(printf '%s\n' "$agent_view" | grep -nF "$HOOK_CELL" | cut -d: -f1 | head -1)"
if [ -z "$task_line" ] || [ -z "$cell_line" ] || [ "$task_line" -ge "$cell_line" ]; then
	fail "the SubagentStart cell is not under the agent's task (task ${task_line:-none}, cell ${cell_line:-none})"
fi

touch "$RELEASE"
wait_pane 30 "$S151" -S -300 -- -F "Surveyed: nothing to report." >/dev/null ||
	fail "the agent never answered in its session view"

# ---- back with the lead: the cell belongs to the agent alone ----
keys "$S151" Escape
lead_view="$(wait_settled 40 "$S151" -S -300 -- -F 'All done.')" || fail "the lead's turn never ended"
dump "the lead's conversation" "$lead_view"
expect_lacks "$lead_view" -F "SubagentStart hook" "the agent's hook cell showed on the lead's conversation"

tmux kill-session -t "$S151" 2>/dev/null
