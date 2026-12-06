#!/usr/bin/env bash
# Phase 138b — a long file line shows whole in the write and read cells, never cut at three rows

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Long-line handling for file cells, docs/ui/long-lines.md §7. Numbered
# read/write/edit cells once clipped every line at three rows and put `…` at
# the end of the third; a paragraph, an HTML tag, or a string literal lost its
# tail while streaming and stayed lost after commit. Now a file cell shows a
# line through to its end as long as the ten-row peek can hold it; only a line
# needing more than ten rows is cut on the tenth (docs/ui/long-lines.md §8,
# phase 138c). A line taller than a streaming write's ten-row window scrolls
# through instead of being truncated.
#
# The exercise uses the real backend against a stub provider. Its model first
# writes notes.md — a title, a blank line, and one 467-character paragraph
# ending in END138B, which at 100 columns begins the paragraph's sixth row —
# fed a few characters at a time, then reads the file back. What must hold:
#   - while streaming, the cell displays more of the paragraph than the old
#     three-row cut, and no body row ends in `…`;
#   - after commit, both the `Write` and the following `Read` cell show the
#     paragraph's final word, and no file row is cut.

free_port="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"
python3 - "$free_port" <<'PY' &
import json, sys, time
from http.server import BaseHTTPRequestHandler, HTTPServer

PORT = int(sys.argv[1])

# 460 filler columns make five rows in the cell's 92-column body at a width of
# 100, so END138B opens row six intact.
PARAGRAPH = ("lorem ipsum dolor sit amet " * 30)[:460] + "END138B"
ARGS = {
    "write": json.dumps({"path": "notes.md", "content": "# Notes\n\n" + PARAGRAPH + "\n"}),
    "read": json.dumps({"path": "notes.md"}),
}


def event(payload):
    return ("data: %s\n\n" % json.dumps(payload)).encode()


def tool_call(slot, ident, name, arguments):
    return {"index": slot, "id": ident, "type": "function",
            "function": {"name": name, "arguments": arguments}}


class Stub(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def _head(self, content_type, size=None):
        self.send_response(200)
        self.send_header("content-type", content_type)
        if size is not None:
            self.send_header("content-length", str(size))
        else:
            self.send_header("connection", "close")
        self.end_headers()

    def do_GET(self):
        body = b'{"object":"list","data":[{"id":"stub-model"}]}'
        self._head("application/json", len(body))
        self.wfile.write(body)

    def do_POST(self):
        raw = self.rfile.read(int(self.headers.get("content-length") or 0)).decode()
        tool_replies = sum(1 for msg in json.loads(raw).get("messages", []) if msg.get("role") == "tool")
        self._head("text/event-stream")

        if tool_replies == 0:
            self.wfile.write(event({"choices": [{"delta": {"content": "Writing the notes now.\n\n"}}]}))
            self.wfile.write(event({"choices": [{"delta": {"tool_calls": [tool_call(0, "call_138b_w", "write", "")]}}]}))
            # Deliver the write arguments in small slices so the cell can be
            # watched while the file content streams in.
            for pos in range(0, len(ARGS["write"]), 6):
                self.wfile.write(event({"choices": [{"delta": {
                    "tool_calls": [{"index": 0, "function": {"arguments": ARGS["write"][pos:pos + 6]}}]}}]}))
                self.wfile.flush()
                time.sleep(0.02)
            self.wfile.write(event({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}))
        elif tool_replies == 1:
            self.wfile.write(event({"choices": [{"delta": {
                "tool_calls": [tool_call(0, "call_138b_r", "read", ARGS["read"])]}}]}))
            self.wfile.write(event({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}))
        else:
            self.wfile.write(event({"choices": [{"delta": {"content": "Done."}}]}))
            self.wfile.write(event({"choices": [{"delta": {}, "finish_reason": "stop"}]}))

        self.wfile.write(b"data: [DONE]\n\n")
        self.wfile.flush()

    def log_message(self, *_ignored):
        pass


HTTPServer(("127.0.0.1", PORT), Stub).serve_forever()
PY
stub_pid=$!
smoke_on_exit kill "$stub_pid"

provider_cfg="$SMOKE_TMP/providers138b.toml"
printf '[providers.stub]\nname = "Stub"\n\n[providers.stub.kwargs]\napi_base = "http://127.0.0.1:%s/v1"\n' \
	"$free_port" >"$provider_cfg"
work="$(work_dir longline)"
# Permissions off for this fixture: both file tools run without a prompt.
ll_app="env NO_PROXY=127.0.0.1 no_proxy=127.0.0.1 $CFG_ENV_NOHIST ZEROTH_PERMISSIONS=0 ZEROTH_PROVIDERS_FILE=$provider_cfg ZEROTH_PROVIDER=stub ZEROTH_MODEL=stub-model STUB_API_KEY=stand-in $BIN_ABS"
ll_sess="${S}_writelongline"
launch -c "$work" "$ll_sess" 100 40 "$ll_app"
submit "$ll_sess" "smoke138b write the notes and read them back"

# Poll the newest Write cell while the turn runs. For each sample record three
# things in the TSV: the corner row, the count of body rows holding the
# paragraph, and whether any body row ends in the old cut's `…`.
sample_log="$SMOKE_TMP/samples138b.tsv"
python3 - "$SMOKE_TMUX_SOCKET" "$ll_sess" "$sample_log" <<'PY'
import subprocess, sys, time

socket_path, target, destination = sys.argv[1:]
deadline = time.time() + 40


def capture():
    return subprocess.run(
        ["tmux", "-S", socket_path, "-f", "/dev/null", "capture-pane", "-t", target, "-p"],
        capture_output=True, text=True).stdout.split("\n")


def write_cell(rows):
    starts = [n for n, row in enumerate(rows) if "Write(notes.md)" in row]
    if not starts:
        return None
    tail = rows[starts[-1] + 1:]
    corner = tail[0].strip() if tail else ""
    body = []
    for row in tail[1:]:
        if not row.strip():
            break
        body.append(row.rstrip())
    shown = sum(1 for row in body if "lorem" in row or "END138B" in row)
    clipped = int(any(row.endswith("…") for row in body))
    return corner, shown, clipped


with open(destination, "w", encoding="utf-8") as sink:
    while time.time() < deadline:
        rows = capture()
        if any("Done." in row for row in rows):
            break
        cell = write_cell(rows)
        if cell:
            sink.write("%s\t%s\t%s\n" % cell)
        time.sleep(0.02)
PY

settled="$(wait_settled 30 "$ll_sess" -S -80 -- -F "Done.")" || fail "the turn never settled"
dump "the settled turn" "$settled"
expect_has "$settled" -F "Wrote 3 lines to notes.md" "the streamed write ran and committed"
expect_has "$settled" -F "Read(notes.md)" "the read ran and committed"
expect_has "$settled" -F "Read 3 lines" "the read cell shows its summary"
expect_eq "$(grep -c -F 'END138B' <<<"$settled")" "2" \
	"the paragraph's last word shows in both the write cell and the read cell"
expect_lacks "$settled" -E '^ {6,}[^ ].*…$' "a file row is still cut short with a …"

# Streaming samples: any cell that got past the old three-row cut, and how many
# carried a cut row.
rows_shown() { awk -F'\t' '$1 ~ /^⎿  Writing/ && $2 > 3' "$sample_log" | wc -l | tr -d ' '; }
rows_cut() { awk -F'\t' '$3 == 1' "$sample_log" | wc -l | tr -d ' '; }
note "$(wc -l <"$sample_log" | tr -d ' ') samples, $(rows_shown) streaming past three paragraph rows, $(rows_cut) with a cut row"
[ "$(rows_shown)" -ge 1 ] || fail "the streaming cell never showed more than three rows of the paragraph"
expect_eq "$(rows_cut)" "0" "a streaming cell ended a row of the file with the old cut's …"

smoke_finish
