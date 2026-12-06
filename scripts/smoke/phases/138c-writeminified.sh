#!/usr/bin/env bash
# Phase 138c — a minified line past the file peek's tenth row is cut there, never painted whole

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# docs/ui/long-lines.md §8. The numbered read/write/edit cells each used to
# show every line their peek began to its very end. A stylesheet whose fourth
# line held the whole sheet minified therefore painted that single line over
# more than a hundred rows, below a `… +6 lines` hint describing what came
# after it. The peek now caps itself at ten rows: a line that fits is shown
# whole, and a line that outgrows the rows is cut on the tenth with a `…`.
#
# The real backend is pointed at a stub provider whose model produces exactly
# that shape — lines 1–3 short, line 4 around twelve thousand columns ending in
# END138C, lines 5–10 short — streams the write arguments in small pieces, then
# reads the file back and answers. The phase proves:
#   - neither the streaming cell nor its head after the content lands ever
#     shows more than ten body rows;
#   - the committed Write cell and the Read cell after it each show exactly ten
#     body rows, the tenth ending in `…`, over `… +6 lines (ctrl+o to expand)`,
#     with line 4's final word never inline;
#   - Ctrl+O still shows line 4 through to END138C.

pick_port() {
	python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])'
}

STUB_PORT="$(pick_port)"
python3 - "$STUB_PORT" <<'STUB_PY' &
import json
import sys
import time
from http.server import BaseHTTPRequestHandler, HTTPServer

LISTEN_PORT = int(sys.argv[1])

# Line 4 packs the whole sheet on one line; the surrounding lines stay short.
SHEET = ("*{box-sizing:border-box}body{margin:0;min-width:360px}button{font:inherit;cursor:pointer}"
         ".site-header{height:80px;max-width:1440px;padding:0 54px;margin:auto;display:flex}") * 75
STYLESHEET = [
    "@import url('https://fonts.googleapis.com/css2?family=DM+Sans:wght@400;500;700&family=Manrope:wght@400;600;800&display=swap');",
    "",
    ":root{font-family:'DM Sans',sans-serif;color:#272932;background:#fafbfc;--purple:#6c5ce7;--line:#e8e9ee}",
    SHEET + ".end{content:'END138C'}",
    "@keyframes pulse{50%{opacity:.4}}",
    "@keyframes fadeIn{from{opacity:0}}",
    "@keyframes slideUp{from{transform:translateY(8px)}}",
    "@keyframes toastIn{from{opacity:0}}",
    "@media(max-width:900px){.workspace{grid-template-columns:1fr}}",
    "@media(max-width:600px){.site-header{padding:0 18px}}",
]
WRITE_ARGS = json.dumps({"path": "src/styles.css", "content": "\n".join(STYLESHEET) + "\n"})
READ_ARGS = json.dumps({"path": "src/styles.css"})
PIECE = 240


def event(payload):
    return ("data: %s\n\n" % json.dumps(payload)).encode()


def tool_call(index, call_id, name, arguments):
    return {"index": index, "id": call_id, "type": "function",
            "function": {"name": name, "arguments": arguments}}


class Provider(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_GET(self):
        body = b'{"object":"list","data":[{"id":"stub-model"}]}'
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def _open_stream(self):
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("connection", "close")
        self.end_headers()

    def _emit(self, payload):
        self.wfile.write(event(payload))

    def do_POST(self):
        size = int(self.headers.get("content-length") or 0)
        messages = json.loads(self.rfile.read(size).decode()).get("messages", [])
        tool_results = sum(1 for m in messages if m.get("role") == "tool")
        self._open_stream()
        if tool_results == 0:
            self._emit({"choices": [{"delta": {"content": "Writing the stylesheet now.\n\n"}}]})
            self._emit({"choices": [{"delta": {"tool_calls": [tool_call(0, "call_138c_w", "write", "")]}}]})
            for start in range(0, len(WRITE_ARGS), PIECE):
                piece = {"index": 0, "function": {"arguments": WRITE_ARGS[start:start + PIECE]}}
                self._emit({"choices": [{"delta": {"tool_calls": [piece]}}]})
                self.wfile.flush()
                time.sleep(0.02)
            self._emit({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]})
        elif tool_results == 1:
            self._emit({"choices": [{"delta": {"tool_calls": [tool_call(0, "call_138c_r", "read", READ_ARGS)]}}]})
            self._emit({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]})
        else:
            self._emit({"choices": [{"delta": {"content": "Done."}}]})
            self._emit({"choices": [{"delta": {}, "finish_reason": "stop"}]})
        self.wfile.write(b"data: [DONE]\n\n")
        self.wfile.flush()

    def log_message(self, *_args):
        pass


HTTPServer(("127.0.0.1", LISTEN_PORT), Provider).serve_forever()
STUB_PY
stub_pid=$!
smoke_on_exit kill "$stub_pid"

provider_toml="$SMOKE_TMP/stub-provider-138c.toml"
printf '[providers.stub]\nname = "Stub"\n\n[providers.stub.kwargs]\napi_base = "http://127.0.0.1:%s/v1"\n' "$STUB_PORT" >"$provider_toml"

work="$(work_dir minified)"
mkdir -p "$work/src"
# Ungated: the write and the read both run without asking.
mw_app="env NO_PROXY=127.0.0.1 no_proxy=127.0.0.1 $CFG_ENV_NOHIST ZEROTH_PERMISSIONS=0 ZEROTH_PROVIDERS_FILE=$provider_toml ZEROTH_PROVIDER=stub ZEROTH_MODEL=stub-model STUB_API_KEY=stand-in $BIN_ABS"
MW_SESSION="${S}_writeminified"
launch -c "$work" "$MW_SESSION" 100 40 "$mw_app"
submit "$MW_SESSION" "smoke138c write the stylesheet and read it back"

# Watch the newest Write cell for as long as the turn lasts: record its corner
# row and count how many body rows follow it before the blank row (or the
# expand hint) that closes the cell.
sample_log="$SMOKE_TMP/write-samples-138c.tsv"
python3 - "$SMOKE_TMUX_SOCKET" "$MW_SESSION" "$sample_log" <<'SAMPLE_PY'
import subprocess
import sys
import time

socket_path, target, log_path = sys.argv[1:]
stop_at = time.time() + 40


def pane_rows():
    done = subprocess.run(
        ["tmux", "-S", socket_path, "-f", "/dev/null", "capture-pane", "-t", target, "-p"],
        capture_output=True, text=True)
    return done.stdout.split("\n")


def measure(rows, head):
    tail = rows[head + 1:]
    corner = tail[0].strip() if tail else ""
    body = 0
    for row in tail[1:]:
        if not row.strip() or "ctrl+o to expand" in row:
            break
        body += 1
    return corner, body


with open(log_path, "w", encoding="utf-8") as sink:
    while time.time() < stop_at:
        rows = pane_rows()
        if any("Done." in row for row in rows):
            break
        heads = [n for n, row in enumerate(rows) if "Write(src/styles.css)" in row]
        if heads:
            sink.write("%s\t%d\n" % measure(rows, heads[-1]))
        time.sleep(0.02)
SAMPLE_PY

settled="$(wait_settled 30 "$MW_SESSION" -S -80 -- -F "Done.")" || fail "the turn never settled"
dump "the settled turn" "$settled"
expect_has "$settled" -F "Wrote 10 lines to src/styles.css" "the streamed write ran and committed"
expect_has "$settled" -F "Read 10 lines" "the read ran and committed"

# Every body row between a cell's corner row and its expand hint.
cell_body() {
	awk -v corner="$1" '
		index($0, corner) { open = 1; next }
		open && /ctrl\+o to expand/ { exit }
		open { print }
	' <<<"$settled"
}
for corner in "Wrote 10 lines to src/styles.css" "Read 10 lines"; do
	body="$(cell_body "$corner")"
	dump "the body under '$corner'" "$body"
	expect_eq "$(grep -c '' <<<"$body")" "10" "the cell under '$corner' is not ten rows"
	expect_has "$(tail -n 1 <<<"$body")" -E '…$' "the cell under '$corner' does not close its tenth row with a …"
done
expect_eq "$(grep -c -F '… +6 lines (ctrl+o to expand)' <<<"$settled")" "2" \
	"each cell's hint should count lines 5–10"
expect_lacks "$settled" -F "END138C" "line 4 was painted inline to its last word"
expect_lacks "$settled" -F "@keyframes" "a line after the cut one was started"

# Streaming and waiting never took the cell past its ten rows.
sample_count="$(wc -l <"$sample_log" | tr -d ' ')"
tallest="$(awk -F'\t' 'BEGIN { m = 0 } $2 > m { m = $2 } END { print m }' "$sample_log")"
note "$sample_count samples, the tallest body $tallest rows"
[ "$sample_count" -ge 1 ] || fail "the Write cell was never sampled while it streamed"
[ "$tallest" -le 10 ] || fail "the streaming cell showed $tallest body rows, past its ten"

# Ctrl+O keeps the line the peek cut, all the way to its end.
keys "$MW_SESSION" C-o
overlay="$(wait_pane 5 "$MW_SESSION" -F "END138C")" || fail "Ctrl+O does not show line 4's last word"
dump "Ctrl+O" "$overlay"
expect_has "$overlay" -F "Transcript" "Ctrl+O did not open the transcript"

smoke_finish
