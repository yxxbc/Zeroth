#!/usr/bin/env bash
# Phase 135 — a spinner keeps its row in a running command's cell, launch and bashwait alike

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# docs/tools/interactive-shell.md, "Streaming the running cell": the bump this
# phase pins is flicker on a REAL backend with a stub provider. `bash` starts a
# program that draws npm's progress spinner — each frame is cursorTo(0),
# clearLine, then the glyph, i.e. three writes every 80 ms. The initial call
# returns while that program still runs, and a `bashwait` then waits on it.
#
# The running cell used to alternate between the spinner and `⎿ Running…`,
# which moved the box up and down by a row:
#   * the wait suppressed the spinner's row on the frame that matched the one
#     the launch report had already shown the model, and
#   * a sample landing between a frame's erase and its glyph read as blank.
#
# The cell is sampled every 15 ms: it must show the spinner at least five
# times and must never return to `Running…` after the spinner was seen.
spin_sess="${S}_spinnercell"
spin_dir="$(work_dir spincell)"
spin_py="$spin_dir/spinner.py"

cat >"$spin_py" <<'PY'
import os, sys, time

GLYPHS = "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏"
STDOUT, STDERR = 1, 2
os.write(STDOUT, b"installing deps\n")

stop_at = time.time() + float(sys.argv[1])
tick = 0
while time.time() < stop_at:
    # npm 10's Progress draw: columnTo(0), clearLine(1), then the frame —
    # deliberately three writes so a sampler can catch the gap.
    os.write(STDERR, b"\x1b[1G")
    os.write(STDERR, b"\x1b[0K")
    os.write(STDERR, GLYPHS[tick % len(GLYPHS)].encode())
    tick += 1
    time.sleep(0.08)
os.write(STDERR, b"\x1b[1G\x1b[0K")
os.write(STDOUT, b"added 5 packages\n")
PY

# A chat-completions stub that plays the model: bash(spinner, wait 4), then
# bashwait(session, wait 5), then bashkill(session) — each step keyed off the
# tool calls already present in the transcript.
spin_port="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"
python3 - "$spin_port" <<'PY' &
import json, re, sys
from http.server import BaseHTTPRequestHandler, HTTPServer

PORT = int(sys.argv[1])
SESSION_ID = re.compile(r"session (b[0-9a-z]{8})")
def reply_text(value):
    if isinstance(value, list):
        return " ".join(p.get("text", "") for p in value if isinstance(p, dict))
    return value or ""

def stream_of(chunks):
    body = "".join("data: %s\n\n" % json.dumps(c) for c in chunks)
    return (body + "data: [DONE]\n\n").encode()

def call_frames(fn_name, fn_args, turn):
    call = {
        "index": 0,
        "id": "call_135_%d" % turn,
        "type": "function",
        "function": {"name": fn_name, "arguments": json.dumps(fn_args)},
    }
    return [
        {"choices": [{"delta": {"tool_calls": [call]}}]},
        {"choices": [{"delta": {}, "finish_reason": "tool_calls"}]},
    ]

def plain_frames(say):
    return [
        {"choices": [{"delta": {"content": say}}]},
        {"choices": [{"delta": {}, "finish_reason": "stop"}]},
    ]

class Stub(BaseHTTPRequestHandler):
    def do_GET(self):
        self.emit(b'{"object":"list","data":[{"id":"stub-model"}]}', "application/json")

    def do_POST(self):
        raw = self.rfile.read(int(self.headers.get("content-length") or 0))
        messages = json.loads(raw.decode()).get("messages", [])
        turn = len(messages)
        used = [c["function"]["name"]
                for m in messages for c in (m.get("tool_calls") or [])]
        session = None
        for m in messages:
            if m.get("role") != "tool":
                continue
            m_match = SESSION_ID.search(reply_text(m.get("content")))
            if m_match:
                session = m_match.group(1)
                break

        last_is_user = bool(messages) and messages[-1].get("role") == "user"
        if last_is_user:
            frames = call_frames("bash", {
                "command": "python3 spinner.py 30",
                "description": "Install deps",
                "wait": 4,
            }, turn)
        elif session and "bashwait" not in used:
            frames = call_frames("bashwait", {"session_id": session, "wait": 5}, turn)
        elif session and "bashkill" not in used:
            frames = call_frames("bashkill", {"session_id": session}, turn)
        else:
            frames = plain_frames("Done.")
        self.emit(stream_of(frames), "text/event-stream")

    def emit(self, payload, content_type):
        self.send_response(200)
        self.send_header("content-type", content_type)
        self.send_header("content-length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def log_message(self, *ignored):
        return

HTTPServer(("127.0.0.1", PORT), Stub).serve_forever()
PY
stub_pid=$!
smoke_on_exit kill "$stub_pid"

providers="$SMOKE_TMP/providers135.toml"
printf '[providers.stub]\nname = "Stub"\n\n[providers.stub.kwargs]\napi_base = "http://127.0.0.1:%s/v1"\n' \
	"$spin_port" >"$providers"
# Permissions off: these two calls must run unasked, so only the spinner moves.
spin_app="env NO_PROXY=127.0.0.1 no_proxy=127.0.0.1 $CFG_ENV_NOHIST ZEROTH_PERMISSIONS=0 ZEROTH_PROVIDERS_FILE=$providers ZEROTH_PROVIDER=stub ZEROTH_MODEL=stub-model STUB_API_KEY=stand-in $BIN_ABS"
launch -c "$spin_dir" "$spin_sess" 120 40 "$spin_app"
submit "$spin_sess" "smoke135 install"

# Sampler: every 15 ms, look at the newest `Bash(…)`/`BashWait(…)` cell and
# record which call it is and what its body shows — the glyph, `Running…`, or
# neither. Stops when `Done.` appears anywhere (the turn settled).
samples="$SMOKE_TMP/samples135.tsv"
python3 - "$SMOKE_TMUX_SOCKET" "$spin_sess" "$samples" <<'PY'
import re, subprocess, sys, time

tmux_socket, target, out_path = sys.argv[1:]
SPINNER = re.compile("[⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏]")
CELL_HEAD = re.compile(r"\b(BashWait|Bash)\(")
deadline = time.time() + 40

def capture():
    done = subprocess.run(
        ["tmux", "-S", tmux_socket, "-f", "/dev/null", "capture-pane", "-t", target, "-p"],
        capture_output=True, text=True,
    )
    return done.stdout.split("\n")

def body_below(rows, head):
    """The cell's body rows: from just under its head down to the first blank."""
    cell = []
    for line in rows[head + 1:]:
        stripped = line.strip()
        if not stripped:
            break
        cell.append(stripped)
    return " | ".join(cell)

def classify(body):
    if "Running…" in body:
        return "running"
    if SPINNER.search(body):
        return "spinner"
    return "other"

with open(out_path, "w", encoding="utf-8") as sink:
    while time.time() < deadline:
        rows = capture()
        if any("Done." in line for line in rows):
            break
        heads = [n for n, line in enumerate(rows) if CELL_HEAD.search(line)]
        if heads:
            head = heads[-1]
            call = "BashWait" if "BashWait(" in rows[head] else "Bash"
            body = body_below(rows, head)
            sink.write("%s\t%s\t%s\n" % (call, classify(body), body))
        time.sleep(0.015)
PY

settled="$(wait_settled 30 "$spin_sess" -S -80 -- -F "Done.")" || fail "the turn never settled"
dump "the settled turn" "$settled"

# sample_count CALL STATE — samples recorded in STATE for CALL's newest cell.
sample_count() {
	awk -F'\t' -v call="$1" -v want="$2" '$1 == call && $2 == want { n++ } END { print n + 0 }' "$samples"
}
# relapses CALL — samples after the cell showed the spinner that read
# `Running…` again.
relapses() {
	awk -F'\t' -v call="$1" '
		$1 != call { next }
		$2 == "spinner" { seen = 1; next }
		$2 == "running" && seen { n++ }
		END { print n + 0 }
	' "$samples"
}

for call in Bash BashWait; do
	spins="$(sample_count "$call" spinner)"
	backs="$(sample_count "$call" running)"
	note "$call: $spins spinner samples, $backs on Running…, $(relapses "$call") after the spinner showed"
	[ "$spins" -ge 5 ] || fail "the $call cell never showed the spinner turning"
	expect_eq "$(relapses "$call")" "0" "the $call cell fell back to Running… after showing the spinner"
done
expect_has "$settled" -F "● BashWait(python3" "the wait's cell is missing"
