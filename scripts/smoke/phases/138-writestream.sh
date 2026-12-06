#!/usr/bin/env bash
# Phase 138 — a write streams into its cell: the newest ten rows while it arrives, the first ten once it has

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Write streaming (docs/ui/write-streaming.md). A `write` call carries the
# longest content a model produces in a turn, and it used to appear only after
# the whole round finished. Now the cell goes up as soon as the call is named
# and the content streams into it:
#
#   mid-stream   the newest rows are shown under a `Writing N lines…` corner
#                that counts them — never the file's first line again once
#                more than ten have arrived;
#   committed    the FIRST ten rows, under `… +N lines (ctrl+o to expand)`.
#                That is the peek a committed cell renders anyway, so the cell
#                does not change shape when the call resolves.
#
# Both halves are driven twice: through the offline dummy (its file-change
# demo), and through the real backend against a stub provider that streams a
# 30-line write a few characters at a time — completion slots, backend pieces
# and the boundary's flush, end to end.

# --- the offline demo --------------------------------------------------------
S138="${S}_writestream"
launch "$S138" 100 40 "env $CFG_ENV_NOHIST ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS ZEROTH_CHUNK_DELAY_MS=40 $BIN"
submit "$S138" "write fizzbuzz for me"

streaming="$(wait_pane 30 "$S138" -E 'Writing 1[2-5] lines…')" ||
	fail "the demo's write never streamed past ten lines"
dump "the demo's write, mid-stream" "$streaming"
expect_has "$streaming" -F "Write(fizzbuzz.py)" "the streaming cell names its file"
expect_lacks "$streaming" -F '1 #!/usr/bin/env python3' \
	"past ten lines the window shows the newest rows, not the file's first"

committed="$(wait_settled 40 "$S138" -S -80 -- -E "$SUMMARY_RE")" || fail "the demo turn never settled"
expect_has "$committed" -F "Wrote 16 lines to fizzbuzz.py" "the write committed"
expect_has "$committed" -F '1 #!/usr/bin/env python3' "the committed cell shows the file's head"
expect_lacks "$committed" -F "Writing " "no streaming corner survives the commit"
expect_has "$committed" -F "Review the current worktree with /diff" \
	"the successful project-write turn has no worktree review hint"

# --- the real backend, against a stub provider -------------------------------
live_port="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"
python3 - "$live_port" <<'PY' &
import json
import sys
import time
from http.server import BaseHTTPRequestHandler, HTTPServer

PORT = int(sys.argv[1])
CONTENT = "".join("row %02d = %d\n" % (i, i * i) for i in range(1, 31))
PIECE = 6      # characters per completion chunk
PAUSE = 0.03   # long enough that the visible window actually moves


def chunk(payload):
    return ("data: %s\n\n" % json.dumps(payload)).encode()


def delta(**fields):
    """One completion chunk carrying `fields` as the choice's delta."""
    return chunk({"choices": [{"index": 0, "delta": fields}]})


def finish(reason):
    return delta(finish_reason=reason)


class Stub(BaseHTTPRequestHandler):
    """A two-turn model: ask for the write, then answer Done."""

    protocol_version = "HTTP/1.1"

    def do_GET(self):
        self.reply(b'{"object":"list","data":[{"id":"stub-model"}]}', "application/json")

    def do_POST(self):
        length = int(self.headers.get("content-length") or 0)
        messages = json.loads(self.rfile.read(length).decode()).get("messages", [])
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("connection", "close")
        self.end_headers()
        if messages[-1].get("role") == "user":
            self.wfile.write(delta(content="Writing the table now.\n\n"))
            # The call is named first; its arguments then arrive a few
            # characters at a time, slowly enough for the window to be caught
            # in motion.
            arguments = json.dumps({"path": "squares.py", "content": CONTENT})
            self.wfile.write(delta(tool_calls=[{
                "index": 0, "id": "call_138", "type": "function",
                "function": {"name": "write", "arguments": ""},
            }]))
            for at in range(0, len(arguments), PIECE):
                self.wfile.write(delta(tool_calls=[{
                    "index": 0, "function": {"arguments": arguments[at:at + PIECE]},
                }]))
                self.wfile.flush()
                time.sleep(PAUSE)
            self.wfile.write(finish("tool_calls"))
        else:
            self.wfile.write(delta(content="Done."))
            self.wfile.write(finish("stop"))
        self.wfile.write(b"data: [DONE]\n\n")
        self.wfile.flush()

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

providers="$SMOKE_TMP/providers138.toml"
printf '[providers.stub]\nname = "Stub"\n\n[providers.stub.kwargs]\napi_base = "http://127.0.0.1:%s/v1"\n' "$live_port" >"$providers"
work="$(work_dir writestream)"
# No permission gate here: the write runs unasked once the round ends.
live_app="env NO_PROXY=127.0.0.1 no_proxy=127.0.0.1 $CFG_ENV_NOHIST ZEROTH_PERMISSIONS=0 ZEROTH_PROVIDERS_FILE=$providers ZEROTH_PROVIDER=stub ZEROTH_MODEL=stub-model STUB_API_KEY=stand-in $BIN_ABS"
S138L="${S}_writestreamlive"
launch -c "$work" "$S138L" 100 40 "$live_app"
submit "$S138L" "smoke138 write the squares"

# Sample the newest Write cell while the turn runs: its corner row, and the
# first and last line numbers its body is showing. One TSV row per sample.
samples="$SMOKE_TMP/samples138.tsv"
python3 - "$SMOKE_TMUX_SOCKET" "$S138L" "$samples" <<'PY'
import re
import subprocess
import sys
import time

socket_path, target, out = sys.argv[1:]
numbered = re.compile(r"^\s+(\d+) row ")
deadline = time.time() + 40


def pane():
    return subprocess.run(
        ["tmux", "-S", socket_path, "-f", "/dev/null", "capture-pane", "-t", target, "-p"],
        capture_output=True, text=True,
    ).stdout.split("\n")


with open(out, "w", encoding="utf-8") as log:
    while time.time() < deadline:
        rows = pane()
        if any("Done." in row for row in rows):
            break
        headers = [at for at, row in enumerate(rows) if "Write(squares.py)" in row]
        if not headers:
            time.sleep(0.02)
            continue
        cell = rows[headers[-1] + 1:]
        corner = cell[0].strip() if cell else ""
        numbers = [int(hit.group(1)) for row in cell[1:] for hit in [numbered.match(row)] if hit]
        if numbers:
            log.write("%s\t%d\t%d\n" % (corner, numbers[0], numbers[-1]))
        time.sleep(0.02)
PY

live="$(wait_settled 30 "$S138L" -S -80 -- -F "Done.")" || fail "the live turn never settled"
dump "the live turn" "$live"
expect_has "$live" -F "Wrote 30 lines to squares.py" "the streamed write ran and committed"
expect_has "$live" -F "+20 lines (ctrl+o to expand)" "the committed cell shows its head over the hint"
expect_has "$live" -F "Writing the table now." "the text before the call kept its place"

# What the window did, read back out of the samples. Three shapes matter:
# how often it was seen past ten lines, whether its bottom row ever moved, and
# whether it ever showed line 1 in that state.
count_samples() { awk -F'\t' "$1" "$samples" | wc -l | tr -d ' '; }
past_ten="$(count_samples '$1 ~ /^⎿  Writing [0-9]+ lines…$/ && $3 > 10')"
bottom_from_one="$(count_samples '$1 ~ /^⎿  Writing/ && $3 > 10 && $2 == 1')"
distinct_bottoms="$(awk -F'\t' '$1 ~ /^⎿  Writing/ && $3 > 10 { print $3 }' "$samples" | sort -un | wc -l | tr -d ' ')"
# The committed head is read off the settled pane, not the samples: the sampler
# stops at `Done.`, and on a loaded machine the commit can land just after it.
head_shown=0
printf '%s\n' "$live" | grep -qE '^ *1 row 01 = 1$' && head_shown=1

note "$past_ten samples past ten lines, $distinct_bottoms distinct bottom rows, committed head=$head_shown"
[ "$past_ten" -ge 5 ] || fail "the live write never streamed past ten lines on screen"
[ "$distinct_bottoms" -ge 5 ] || fail "the window's bottom row never moved down the file"
expect_eq "$bottom_from_one" "0" "a window past ten lines still showed line 1"
[ "$head_shown" -ge 1 ] || fail "the finished cell never showed lines 1 to 10"

smoke_finish
