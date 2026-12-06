#!/usr/bin/env bash
# Phase 134b — a trusted project hook reached through $ZEROTH_PROJECT_DIR runs from a subdirectory

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# A project's hooks.json points at its script the documented way —
# "${ZEROTH_PROJECT_DIR}/.zeroth/hooks/guard.sh" — and the session starts in a
# SUBDIRECTORY of the repository (docs/tools/hooks.md). The variable used to
# resolve to the cwd, so the command named a file that was not there, the hook
# failed open and the refused command ran anyway. Three things follow from the
# fix, and this phase pins all three:
#
#   * $ZEROTH_PROJECT_DIR is the repository root (the root the project layer
#     reads `.zeroth/` from), while the hook's own process still runs in the
#     cwd;
#   * the guard actually guards: `rm -rf build/` leaves the tree alone;
#   * both what the model reads back and what the cell shows name the hook and
#     the project's hooks.json, the file spelled from the phase's home as
#     `~/projrepo/…` (docs/tools/hooks.md, *What the user sees*).
#
# A stub provider asks for that one `bash` call and records the tool result it
# is handed back, so the model's view can be asserted too.
S134B="${S}_projecthookdir"

# Canonical on purpose: the app resolves the cwd it is launched in, and the
# hook quotes that path back. On macOS `$TMPDIR` is `/var/…` behind
# `/private/var/…`, and a path spelled the other way would never match the row.
repo="$(smoke_real_path "$(work_dir projrepo)")"
git -C "$repo" init -q
mkdir -p "$repo/.zeroth/hooks" "$repo/src/build"
: >"$repo/src/build/keep"

cat >"$repo/.zeroth/hooks/guard.sh" <<'SH'
#!/bin/sh
# Refuse any command line that carries a destructive delete; say where we ran.
payload="$(cat)"
case "$payload" in
*"rm -rf"*)
	echo "no destructive deletes (ran in $PWD)" >&2
	exit 2
	;;
esac
exit 0
SH
chmod +x "$repo/.zeroth/hooks/guard.sh"

cat >"$repo/.zeroth/hooks.json" <<'JSON'
{"hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [
  {"type": "command", "command": "${ZEROTH_PROJECT_DIR}/.zeroth/hooks/guard.sh"}]}]}}
JSON

# --- the stub provider -------------------------------------------------------
tool_results="$SMOKE_TMP/tool-results134b.jsonl"
port="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"
python3 - "$port" "$tool_results" <<'PY' &
import json
import sys
from http.server import BaseHTTPRequestHandler, HTTPServer

PORT, RESULTS = int(sys.argv[1]), sys.argv[2]


def event_stream(frames):
    """The SSE body for a list of chunk objects, terminated the usual way."""
    text = "".join("data: %s\n\n" % json.dumps(frame) for frame in frames)
    return (text + "data: [DONE]\n\n").encode()


def finish(content=None, reason="stop"):
    """A final chunk, optionally carrying text."""
    delta = {"content": content} if content is not None else {}
    return {"choices": [{"index": 0, "delta": delta, "finish_reason": reason}]}


def bash_call(command):
    """One streamed tool call asking for `command`."""
    call = {
        "index": 0,
        "id": "call_134b",
        "type": "function",
        "function": {"name": "bash", "arguments": json.dumps({"command": command})},
    }
    return {"choices": [{"index": 0, "delta": {"tool_calls": [call]}}]}


class Stub(BaseHTTPRequestHandler):
    """One model: `stub-model`. First turn asks for the delete, then says Done."""

    def do_GET(self):
        self.reply(b'{"object":"list","data":[{"id":"stub-model"}]}', "application/json")

    def do_POST(self):
        length = int(self.headers.get("content-length") or 0)
        request = json.loads(self.rfile.read(length).decode())
        last = (request.get("messages") or [{}])[-1]
        if last.get("role") == "tool":
            with open(RESULTS, "a", encoding="utf-8") as log:
                log.write(json.dumps({"content": last.get("content")}) + "\n")
            frames = [finish("Done.", "stop")]
        else:
            frames = [bash_call("rm -rf build/"), finish(reason="tool_calls")]
        self.reply(event_stream(frames), "text/event-stream")

    def reply(self, body, content_type):
        self.send_response(200)
        self.send_header("content-type", content_type)
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_args):
        pass


HTTPServer(("127.0.0.1", PORT), Stub).serve_forever()
PY
stub_pid=$!
smoke_on_exit kill "$stub_pid"

providers="$SMOKE_TMP/providers134b.toml"
printf '[providers.stub]\nname = "Stub"\n\n[providers.stub.kwargs]\napi_base = "http://127.0.0.1:%s/v1"\n' "$port" >"$providers"

# The project layer is ON here (the fixture env turns it off for hermeticity),
# no user-level hooks file exists, and the mode is `master` so that the command
# would run unasked if the hook failed to guard it.
app="env NO_PROXY=127.0.0.1 no_proxy=127.0.0.1 $CFG_ENV_NOHIST ZEROTH_PROJECT_CONFIG=1 ZEROTH_HOOKS=1 ZEROTH_HOOKS_FILE=$SMOKE_TMP/no-user-hooks.json ZEROTH_PROVIDERS_FILE=$providers ZEROTH_PROVIDER=stub ZEROTH_MODEL=stub-model STUB_API_KEY=stand-in ZEROTH_PERMISSION_MODE=master $BIN_ABS"

# Launched in the subdirectory, so the startup review asks about the project's
# hook before the composer appears (docs/state/config-review.md).
launch -n -c "$repo/src" "$S134B" 120 40 "$app"
trust_hooks "$S134B"
submit "$S134B" "clean the build"
pane="$(wait_settled 30 "$S134B" -S -200 -- -F "Done.")" || fail "the turn never settled"
dump "the turn, launched in $repo/src" "$pane"

# The cell wraps its message, so the path it quotes is matched on its own: a
# single-line assertion only holds while the temp path stays short.
expect_has "$pane" -F "Blocked by PreToolUse hook: no destructive deletes (ran in" \
	"the project's guard never ran from the subdirectory, or did not run in the cwd"
expect_has "$pane" -F "$repo/src)" "the hook's cell does not name the cwd it ran in"
expect_has "$pane" -F 'Hook: ${ZEROTH_PROJECT_DIR}/.zeroth/hooks/guard.sh' \
	"the refusal cell did not name the project's hook"
expect_has "$pane" -F "Config: ~/projrepo/.zeroth/hooks.json" \
	"the refusal cell did not name the project's hooks.json from the user's home"
[ -e "$repo/src/build/keep" ] || fail "the refused rm -rf ran: the project hook did not guard it"

model_saw="$(python3 - "$tool_results" <<'PY'
import json, sys
for line in open(sys.argv[1], encoding="utf-8"):
    print(json.loads(line)["content"])
PY
)" 2>/dev/null
dump "what the model read back" "$model_saw"
expect_has "$model_saw" -F "Blocked by PreToolUse hook: no destructive deletes" "the model was not told the hook refused"
expect_has "$model_saw" -F 'Hook: ${ZEROTH_PROJECT_DIR}/.zeroth/hooks/guard.sh' "the model was not told which hook refused"
expect_has "$model_saw" -F "Config: $repo/.zeroth/hooks.json" "the model was not told the project hooks.json the hook is configured in"

tmux kill-session -t "$S134B" 2>/dev/null || true
