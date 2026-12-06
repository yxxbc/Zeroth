#!/usr/bin/env bash
# Phase 129 — a provider that cannot be reached is waited for, and the turn resumes when it is back

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# The lost-connection wait (docs/providers/offline.md). Point the real backend
# at a loopback port with nothing listening and every connect is refused
# instantly — exactly what a provider looks like from a machine with no route
# to it. The turn must survive: the status line switches to the amber
# `Waiting for internet…` verb with its `offline for Ns` clause, and beneath it
# hangs `No connection to 127.0.0.1:{port} — trying again · N attempts`, whose
# count keeps climbing as the backend retries. Then a stub chat-completions
# server binds that port, the network "returns", and the very next attempt
# succeeds: the reply streams, the turn settles normally, and every trace of
# the wait is gone. A second act interrupts a wait with Esc: with nothing
# streamed the submission is rolled back and the text is merely a draft in the
# composer again, with no notice committed (docs/input/interrupt.md).
OFF="${S}_offline"
cfg="$(mktemp -d "$SMOKE_TMP/offline-cfg.XXXXXX")"
cwd="$(work_dir offline)"

# Bind port 0, read back what the kernel chose, and release it: the port is
# free now, so connects refuse until our stub claims it.
pick_port() {
	python3 - <<'PY'
import socket
probe = socket.socket()
probe.bind(("127.0.0.1", 0))
print(probe.getsockname()[1])
PY
}
port="$(pick_port)"

write_provider() { # write_provider PORT
	cat >"$cfg/providers.toml" <<PROVIDERS
[providers.flaky]
name = "Flaky"
api_model_base = "http://127.0.0.1:$1/v1"

[providers.flaky.kwargs]
api_base = "http://127.0.0.1:$1/v1"
PROVIDERS
}
write_provider "$port"

# A key resolves for the provider and a saved selection points at it (the
# Phase 118 trick), so startup brings the real backend up on the stub's model.
cat >"$cfg/config.json" <<'CONFIG'
{ "provider": "flaky", "model": "stub-model" }
CONFIG

# Keep the loopback request away from any developer HTTPS proxy.
off_env="-u HTTPS_PROXY -u https_proxy -u HTTP_PROXY -u http_proxy -u ALL_PROXY -u all_proxy ZEROTH_UPDATE_CHECK=0 ZEROTH_PROJECT_CONFIG=0 ZEROTH_CONFIG_DIR=$cfg ZEROTH_SESSIONS_DIR=$cfg/sessions ZEROTH_HISTORY_FILE=/dev/null ZEROTH_CHECKPOINTS=0 ZEROTH_SKILLS_DIR=$SMOKE_SKILLS ZEROTH_AGENTS_DIR=$SMOKE_AGENTS ZEROTH_PROVIDERS_FILE=$cfg/providers.toml ZEROTH_API_KEY=not-a-real-key ZEROTH_TIPS=0"
off_app="env $off_env $BIN_ABS"

# ---- act one: wait it out, then the provider returns ----
launch -c "$cwd" "$OFF" 100 30 "$off_app"
wait_for 5 "$OFF" -F "stub-model" ||
	fail "the footer never named the stub model (the real backend did not activate)"
submit "$OFF" "$USER_MSG"
waiting="$(wait_pane 10 "$OFF" -F "Waiting for internet…")" ||
	fail "the status line never showed the wait (did the refused connect fail the turn instead?)"
dump "the wait, first announcement" "$waiting"

# The second attempt arrives after the 1s backoff, so the count advances while
# the opening stretch of the outage is still on screen.
ticking="$(wait_pane 10 "$OFF" -E "· [2-9][0-9]* attempts")" ||
	fail "the attempt count never moved on from 1"
dump "the wait, a later attempt" "$ticking"

note "the stub provider comes up on port $port"
python3 - "$port" <<'PY' &
import json, sys
from http.server import BaseHTTPRequestHandler, HTTPServer

listen_port = int(sys.argv[1])
PIECES = ("Back ", "online — ", "the reply ", "streams ", "as before.")


def event(text, finish):
    return "data: " + json.dumps({
        "id": "stub",
        "object": "chat.completion.chunk",
        "model": "stub-model",
        "choices": [{
            "index": 0,
            "delta": {"role": "assistant", "content": text},
            "finish_reason": finish,
        }],
    }) + "\n\n"


class Stub(BaseHTTPRequestHandler):
    def do_POST(self):
        self.rfile.read(int(self.headers.get("content-length") or 0))
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.end_headers()
        for part in PIECES:
            self.wfile.write(event(part, None).encode())
            self.wfile.flush()
        self.wfile.write(event("", "stop").encode())
        self.wfile.write(b"data: [DONE]\n\n")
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


HTTPServer(("127.0.0.1", listen_port), Stub).serve_forever()
PY
server=$!
smoke_on_exit "kill $server 2>/dev/null"

# Give the stub up to ~3s to start accepting.
tries=0
until python3 -c "import socket, sys; s = socket.socket(); s.settimeout(0.2); sys.exit(0 if s.connect_ex(('127.0.0.1', $port)) == 0 else 1)"; do
	tries=$((tries + 1))
	[ "$tries" -ge 30 ] && break
	sleep 0.1
done

# Within the 5s cap the next attempt gets through: the reply streams and the
# turn settles like any other.
resumed="$(wait_pane 20 "$OFF" -F "streams as before.")" ||
	fail "the reply never streamed once the provider was back"
settled="$(wait_pane 10 "$OFF" -E "^$SUMMARY_RE")" ||
	fail "the turn never settled after the reply"
dump "the provider is back; the turn settled" "$settled"

note "the wait — the verb, the clause, the row, the count, and the recovery"
expect_has "$waiting" -E "Waiting for internet… \([0-9]+s · ↑ [0-9]+ tokens · offline for [0-9]+s · esc to interrupt\)" \
	"the status line does not read as the wait with its offline clause"
expect_lacks "$waiting" -F "Working…" "the turn's own verb showed beside the wait"
expect_has "$waiting" -E "⎿ +\(*·\)* +No connection to 127\.0\.0\.1:$port — trying again · 1 attempt$" \
	"the row under the line does not name the host with its first attempt"
expect_lacks "$waiting" -F "retrying" "a lost connection was counted as a bounded retry"
expect_lacks "$waiting" -F "request failed" "the refused connect failed the turn"
expect_has "$ticking" -E "No connection to 127\.0\.0\.1:$port — trying again · [2-9][0-9]* attempts" \
	"the attempt count did not tick"
expect_has "$resumed" -F "Back online — the reply streams as before." "the reply did not stream whole"
expect_lacks "$settled" -F "Waiting for internet" "the wait outlived the request that got through"
expect_lacks "$settled" -F "No connection to" "the row outlived the request that got through"
expect_lacks "$settled" -F "Conversation interrupted" "the recovery was reported as an interrupt"
expect_lacks "$settled" -F "could not reach" "the wait surfaced as an error"
kill "$server" 2>/dev/null
tmux kill-session -t "$OFF" 2>/dev/null

# ---- act two: Esc during a wait undoes the submission ----
OFF2="${S}_offline_esc"
port2="$(pick_port)"
write_provider "$port2"
launch -c "$cwd" "$OFF2" 100 30 "$off_app"
wait_for 5 "$OFF2" -F "stub-model" || fail "the second launch never named the stub model"
submit "$OFF2" "is anyone there"
wait_pane 10 "$OFF2" -F "Waiting for internet…" >/dev/null || fail "the second wait never showed"
keys "$OFF2" Escape
undone="$(wait_settled 10 "$OFF2" -F "❯ is anyone there")" ||
	fail "Esc did not hand the unsent message back to the composer"
dump "Esc mid-wait: the submission undone" "$undone"

note "Esc while waiting — the undo, no notice, no trace of the wait"
expect_has "$undone" -F "❯ is anyone there" "the message is not back in the composer"
expect_lacks "$undone" -F "Conversation interrupted" "a notice was committed for a turn that streamed nothing"
expect_lacks "$undone" -F "Waiting for internet" "the status line outlived the interrupt"
expect_lacks "$undone" -F "No connection to" "the row outlived the interrupt"
expect_lacks "$undone" -F "esc to interrupt" "the turn is still in flight after Esc"
expect_eq "$(count_msg_lines "$undone" "is anyone there")" "1" "the message should appear exactly once: in the composer, not as a committed bubble too"
