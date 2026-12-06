#!/usr/bin/env bash
# Phase 127 — the environment block names the user

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# The environment block (docs/architecture/environment.md) is assembled once at
# startup by the boundary layer (tui::host) and rides inside the system prompt as
# `## Environment`: date, os, user, cwd, in that order. The dummy backend sends
# no system prompt at all, so this phase stands a small OpenAI-compatible stub
# in front of the real backend: it advertises one model, answers one streamed
# reply, and appends every chat body it receives to a JSONL log. After the turn
# the request is read back out of that log and the block's `User` line is checked
# against `id`: the account name, `uid N` when it has none, and `(root)` when uid
# 0 runs under another name — the agent has to know whether it is root. Ctrl+D
# shows the same line where the user can read it.
#
# `/cd` then moves the block together with the tools
# (docs/state/change-directory.md): the boundary recomposes it, so the request
# made AFTER the move must name the new directory, not the launch one.
S127="${S}_environment"
reqs="$SMOKE_TMP/requests.jsonl"
port="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"

python3 - "$port" "$reqs" <<'PY' &
import json, sys
from http.server import BaseHTTPRequestHandler, HTTPServer

port, log = int(sys.argv[1]), sys.argv[2]


class Stub(BaseHTTPRequestHandler):
    def do_GET(self):
        if not self.path.startswith("/v1/models"):
            self.send_response(404)
            self.end_headers()
            return
        body = json.dumps({"data": [{"id": "stub-model", "context_length": 32000}]}).encode()
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        raw = self.rfile.read(int(self.headers.get("content-length") or 0))
        with open(log, "ab") as out:
            out.write(raw + b"\n")
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.end_headers()
        for frame in ({
            "choices": [{"index": 0, "delta": {"content": "Stub reply."}}],
        }, {
            "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
        }):
            self.wfile.write(("data: %s\n\n" % json.dumps(frame)).encode())
        self.wfile.write(b"data: [DONE]\n\n")

    def log_message(self, *_args):
        pass


HTTPServer(("127.0.0.1", port), Stub).serve_forever()
PY
stub_pid=$!
smoke_on_exit kill "$stub_pid"

for _ in $(seq 1 30); do
	# 0 means the stub is listening already.
	python3 -c "import socket,sys; s=socket.socket(); s.settimeout(0.2); sys.exit(0 if s.connect_ex(('127.0.0.1',$port))==0 else 1)" 2>/dev/null && break
	sleep 0.1
done

providers="$SMOKE_TMP/providers.toml"
cat >"$providers" <<TOML
[providers.stub]
name = "Stub"
api_key_env = "STUB_API_KEY"

[providers.stub.kwargs]
api_base = "http://127.0.0.1:$port/v1"
TOML

# The expected `User` value comes from `id`, not from the app's own reads: uid 0
# is root under any name, every other uid goes by its name, and a nameless
# account falls back to its number.
uid="$(id -u)"
uname_="$(id -un 2>/dev/null)" || uname_="${USER:-${LOGNAME:-}}"
if [ "$uid" = 0 ]; then
	case "$uname_" in
	"" | root) want_user="root" ;;
	*) want_user="$uname_ (root)" ;;
	esac
elif [ -n "$uname_" ] && [ "$uname_" != root ]; then
	want_user="$uname_"
else
	want_user="uid $uid"
fi

start_dir="$(work_dir)"
# The app resolves its cwd physically (a /tmp symlink is followed), so pin the
# same value here.
start_cwd="$(cd "$start_dir" && pwd -P)"

launch -c "$start_dir" "$S127" 100 40 \
	"env NO_PROXY=127.0.0.1 no_proxy=127.0.0.1 ZEROTH_PROVIDERS_FILE=$providers ZEROTH_PROVIDER=stub ZEROTH_MODEL=stub-model STUB_API_KEY=smoke-127 $APP_ABS"
submit "$S127" "$USER_MSG"
wait_pane 10 "$S127" -F "Stub reply." >/dev/null || fail "the stub's reply never streamed in"

# wire_block — the `## Environment` section of the newest logged chat request
# that carries one, cut at the following `## ` section (the scratchpad's). Not
# simply the newest request: a turn also fires a side request (the session
# title) whose system prompt is not the agent's. Reads $reqs.
wire_block() {
	python3 - "$reqs" <<'PY'
import json, sys

bodies = [line for line in open(sys.argv[1]) if line.strip()]
for raw in reversed(bodies):
    for message in json.loads(raw).get("messages") or []:
        if message.get("role") != "system":
            continue
        content = message.get("content") or ""
        if isinstance(content, list):
            content = "".join(part.get("text", "") for part in content)
        at = content.find("## Environment")
        if at >= 0:
            print(content[at:].split("\n\n## ")[0])
            sys.exit(0)
sys.exit("no logged chat request carries an environment block")
PY
}
# log_lines — how many chat bodies the stub has seen so far.
log_lines() { wc -l <"$reqs"; }

block="$(wire_block)" || fail "no environment block reached the wire"
dump "the environment block on the wire" "$block"

# Each line of prompts/environment.md is a `- Label: value` pair.
expect_has "$block" -xF -e "- User: $want_user" "the block does not name the user as '- User: $want_user'"
expect_has "$block" -xF -e "- Working directory: $start_cwd" "the block does not name the cwd as '- Working directory: $start_cwd'"
expect_has "$block" -xE -e '- Date: [A-Z][a-z]+day [0-9]{4}-[0-9]{2}-[0-9]{2}' "the block has no weekday-and-ISO date line"

labels="$(printf '%s\n' "$block" | sed -n -E 's/^- (Date|OS|User|Working directory): .*/\1/p' | paste -sd' ' -)"
expect_eq "$labels" "Date OS User Working directory" "the block's lines are out of order"

# Ctrl+D renders the same line in the context inspector.
keys "$S127" C-d
debug="$(wait_pane 5 "$S127" -F -e "- User: $want_user")" || fail "Ctrl+D does not show '- User: $want_user'"
dump "Ctrl+D" "$debug"
keys "$S127" Escape

# `/cd` → the next request names the new directory.
moved="$start_dir/moved"
mkdir -p "$moved"
moved_cwd="$(cd "$moved" && pwd -P)"
submit "$S127" "/cd $moved"
wait_pane 5 "$S127" -- -F "Working directory:" >/dev/null || fail "/cd never toasted the move"

seen_before="$(log_lines)"
submit "$S127" "second message"
# Poll for the arrival of that request; a fixed sleep would race a slow turn.
for _ in $(seq 1 100); do
	[ "$(log_lines)" -gt "$seen_before" ] && break
	sleep 0.1
done
[ "$(log_lines)" -gt "$seen_before" ] || fail "the turn after /cd never reached the stub"

after="$(wire_block)" || fail "the request after /cd carried no environment block"
dump "the environment block after /cd" "$after"
expect_has "$after" -xF -e "- Working directory: $moved_cwd" "the environment block did not follow /cd"
expect_lacks "$after" -xF -e "- Working directory: $start_cwd" "the environment block still names the launch directory after /cd"
