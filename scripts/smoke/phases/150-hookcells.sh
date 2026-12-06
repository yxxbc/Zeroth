#!/usr/bin/env bash
# Phase 150 — every hook at a turn's edge shows what it said, through a real backend

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Covers the hook-run cell (docs/tools/hooks.md, *The hook-run cell*) on the
# real path — runner, agent loop, loop commit — which the offline demo never
# reaches. A stub provider answers with a numbered line, except that it
# refuses the prompt asking to fail; every turn-level event in hooks.json has
# something to say. The points checked:
#   - SessionStart's systemMessage and UserPromptSubmit's added context each
#     appear as a cell beneath the prompt that triggered them;
#   - a blocking Stop hook becomes a `● Ran 2 Stop hooks` cell under the reply,
#     with the feedback the agent acts on directly beneath the header, and the
#     failing sibling's red error row naming it; the round it caused follows;
#   - the second firing (only the broken sibling talks now) gets its own cell
#     before the turn ends;
#   - the model sees the feedback and the context, but nothing meant solely
#     for the user (the message, the errors);
#   - Ctrl+O lists both Stop hooks with durations, and the error row under the
#     broken one does not restate its name;
#   - a turn that dies on an error shows the StopFailure cell above the red
#     error;
#   - a /compact shows its PreCompact and PostCompact cells above the
#     `Context compacted` line (the compact turn's loop branch).
session="${S}_hookcells"
work="$(work_dir hookcells)"
bodies="$SMOKE_TMP/bodies150.jsonl"
block_marker="$SMOKE_TMP/stop150.blocked"
stub_port="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"

python3 - "$stub_port" "$bodies" <<'PY' &
import json, sys
from http.server import BaseHTTPRequestHandler, HTTPServer

listen_port, log_path = int(sys.argv[1]), sys.argv[2]
served = 0


def stream(frames):
    payload = "".join("data: %s\n\n" % json.dumps(f) for f in frames)
    return (payload + "data: [DONE]\n\n").encode()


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
        global served
        raw = self.rfile.read(int(self.headers.get("content-length") or 0))
        with open(log_path, "ab") as log:
            log.write(raw.replace(b"\n", b" ") + b"\n")
        # Refuse the turn that asks to fail — but not the /compact that comes
        # after it: that request contains the prompt in its history while
        # carrying no tools, and must be answered.
        parsed = json.loads(raw)
        if b"smoke150 fail" in raw and "tools" in parsed:
            self.reply(400, b'{"error":{"message":"smoke150 refused"}}', "application/json")
            return
        served += 1
        frames = [
            {"choices": [{"delta": {"content": "Answer %d." % served}}]},
            {"choices": [{"delta": {}, "finish_reason": "stop"}]},
        ]
        self.reply(200, stream(frames), "text/event-stream")

    def log_message(self, *_args):
        pass


HTTPServer(("127.0.0.1", listen_port), Stub).serve_forever()
PY
stub_pid=$!
smoke_on_exit kill "$stub_pid"

providers="$SMOKE_TMP/providers150.toml"
printf '[providers.stub]\nname = "Stub"\n\n[providers.stub.kwargs]\napi_base = "http://127.0.0.1:%s/v1"\n' "$stub_port" >"$providers"

hooks_file="$SMOKE_TMP/hooks150.json"
cat >"$hooks_file" <<HOOKS
{"hooks": {
  "SessionStart": [{"hooks": [{"type": "command",
    "command": "printf '%s' '{\"systemMessage\":\"smoke150 session hooks ready\"}'"}]}],
  "UserPromptSubmit": [{"hooks": [{"type": "command",
    "command": "echo 'smoke150 branch: main'"}]}],
  "Stop": [{"hooks": [
    {"type": "command",
     "command": "[ -f $block_marker ] && exit 0; touch $block_marker; echo 'smoke150 run the tests first' >&2; exit 2"},
    {"type": "command", "command": "echo 'smoke150 notifier offline' >&2; exit 1"}]}],
  "StopFailure": [{"hooks": [{"type": "command",
    "command": "echo 'smoke150 pager unreachable' >&2; exit 1"}]}],
  "PreCompact": [{"hooks": [{"type": "command",
    "command": "echo 'smoke150 keep the API notes'"}]}],
  "PostCompact": [{"hooks": [{"type": "command",
    "command": "printf '%s' '{\"systemMessage\":\"smoke150 summary archived\"}'"}]}]
}}
HOOKS

app="env NO_PROXY=127.0.0.1 no_proxy=127.0.0.1 $CFG_ENV_NOHIST ZEROTH_HOOKS=1 ZEROTH_HOOKS_FILE=$hooks_file ZEROTH_PROVIDERS_FILE=$providers ZEROTH_PROVIDER=stub ZEROTH_MODEL=stub-model STUB_API_KEY=stand-in $BIN_ABS"

# The line immediately after the first line of PANE containing HEADER.
line_under() {
	printf '%s\n' "$1" | awk -v needle="$2" 'index($0, needle) { if ((getline next_line) > 0) print next_line; exit }'
}
# The COUNT lines starting at the first line of PANE containing HEADER.
lines_from() { # lines_from PANE HEADER COUNT
	printf '%s\n' "$1" | awk -v needle="$2" -v want="$3" 'index($0, needle) { for (i = 0; i < want && (getline next_line) > 0; i++) print next_line; exit }'
}

launch -n -c "$work" "$session" 120 60 "$app"
trust_hooks "$session"
submit "$session" "smoke150 go"
turn_frame="$(wait_settled 30 "$session" -S -200 -- -E "$SUMMARY_RE")" || fail "the turn never settled"
dump "the turn, its hooks' cells and the round the Stop hook bought" "$turn_frame"

expect_has "$(line_under "$turn_frame" "● Ran 1 SessionStart hook (ctrl+o to expand)")" -F \
	"⎿  smoke150 session hooks ready" "the SessionStart hook's message left no cell under the prompt"
expect_has "$(line_under "$turn_frame" "● Ran 1 UserPromptSubmit hook (ctrl+o to expand)")" -F \
	"⎿  Context added by UserPromptSubmit hook" "the UserPromptSubmit hook's context left no cell under the prompt"

# First Stop firing: the feedback row first (the agent continues on it), the
# failed sibling's error row second.
stop_cell="$(lines_from "$turn_frame" "● Ran 2 Stop hooks (ctrl+o to expand)" 2)"
expect_has "$(printf '%s\n' "$stop_cell" | sed -n 1p)" -F "⎿  Stop hook feedback: smoke150 run the tests first" \
	"the Stop hook's block left no feedback row under its cell (saw: $stop_cell)"
# Collapsed, the rows identify their hooks by what broke.
expect_has "$(printf '%s\n' "$stop_cell" | sed -n 2p)" -F "⎿  Stop hook error: echo 'smoke150 notifier offline' >&2; exit 1 failed (exit 1): smoke150 notifier offline" \
	"the broken Stop hook left no error row naming it (saw: $stop_cell)"

# The turn's running order: answer, the block's cell, its follow-up round,
# the second firing's cell (error only), the receipt.
order="$(printf '%s\n' "$turn_frame" | grep -n -E "Answer 1\.|Answer 2\.|● Ran 2 Stop hooks|$SUMMARY_RE" | cut -d: -f2- | sed -E 's/^● //; s/ \(ctrl\+o to expand\)//; s/ for [0-9].*//')"
note "the turn's order"
printf '%s\n' "$order"
expect_eq "$(printf '%s\n' "$order" | tr '\n' '|')" "Answer 1.|Ran 2 Stop hooks|Answer 2.|Ran 2 Stop hooks|$(printf '%s\n' "$order" | tail -1)|" \
	"the Stop hook's cells out of order with the rounds"

second_cell="$(printf '%s\n' "$turn_frame" | awk '/Answer 2\./ {after = 1} after && index($0, "● Ran 2 Stop hooks") {if ((getline row) > 0) print row; exit}')"
expect_has "$second_cell" -F "Stop hook error:" "the second firing's cell lost its error row (saw: $second_cell)"
expect_lacks "$second_cell" -F "Stop hook feedback" "the second firing blocked nothing, yet its cell shows feedback"

# What the model got: the feedback and the added context — never what was the
# user's alone.
expect_file_has "$bodies" -F "Stop hook feedback: smoke150 run the tests first" "the model never read the Stop hook's feedback"
expect_file_has "$bodies" -F "smoke150 branch: main" "the model never read the UserPromptSubmit hook's context"
if grep -q -F "smoke150 notifier offline" "$bodies"; then
	fail "a broken hook's error reached the model"
fi
if grep -q -F "smoke150 session hooks ready" "$bodies"; then
	fail "a hook's message to the user reached the model"
fi

# Ctrl+O expands the first Stop cell: both hooks, each with its duration.
keys "$session" C-o
sleep 0.8
keys "$session" Home
sleep 0.3
overlay_frame="$(pane "$session")"
dump "the Ctrl+O transcript" "$overlay_frame"
expanded="$(printf '%s\n' "$overlay_frame" | awk '/● Ran 2 Stop hooks *$/ {for (i = 0; i < 8 && (getline row) > 0; i++) print row; exit}')"
# With a long temp path beneath it (canonical /private/var/...), the cell
# elides the hook's command line, so the marker's name may be cut: check the
# command's shape and its time, not the path's tail.
expect_has "$(printf '%s\n' "$expanded" | sed -n 1p)" -E "⎿  \[ -f .* \([0-9.]+m?s\)$" \
	"the expanded cell lost the blocking hook or its time (saw: $expanded)"
expect_has "$(printf '%s\n' "$expanded" | sed -n 2p)" -F "Config: " "the expanded cell lost the hook's hooks.json (saw: $expanded)"
expect_has "$expanded" -E "⎿  echo 'smoke150 notifier offline' >&2; exit 1 \([0-9.]+m?s\)" \
	"the expanded cell lost the broken hook or its time (saw: $expanded)"
# Beneath the broken hook's own row, its error row does not name it again.
expect_has "$expanded" -F "⎿  Stop hook error: failed (exit 1): smoke150 notifier offline" \
	"the expanded cell lost the broken hook's error row (saw: $expanded)"
expect_lacks "$expanded" -F "Stop hook error: echo" "the expanded cell names the broken hook twice (saw: $expanded)"
keys "$session" q
sleep 0.3

# A turn that ends on an error shows the StopFailure cell above the red error.
submit "$session" "smoke150 fail"
failed_frame="$(wait_settled 30 "$session" -S -200 -- -F "smoke150 refused")" || fail "the refused turn never ended"
dump "the refused turn" "$failed_frame"
expect_has "$(line_under "$failed_frame" "● Ran 1 StopFailure hook (ctrl+o to expand)")" -F \
	"⎿  StopFailure hook error: echo 'smoke150 pager unreachable' >&2; exit 1 failed (exit 1): smoke150 pager unreachable" \
	"the StopFailure hook's error left no cell naming it"
failure_lines="$(printf '%s\n' "$failed_frame" | grep -n -E "● Ran 1 StopFailure hook|smoke150 refused" | cut -d: -f1 | tr '\n' ' ')"
read -r cell_line error_line _ <<<"$failure_lines"
if [ -z "$cell_line" ] || [ -z "$error_line" ] || [ "$cell_line" -ge "$error_line" ]; then
	fail "the StopFailure cell is not above the red error (lines: $failure_lines)"
fi

# A /compact: the summarization turn's hooks, their cells above the
# `Context compacted` line it ends on.
submit "$session" "/compact"
compact_frame="$(wait_settled 30 "$session" -S -200 -- -F "Context compacted")" || fail "the compaction never finished"
dump "the compaction" "$compact_frame"
expect_has "$(line_under "$compact_frame" "● Ran 1 PreCompact hook (ctrl+o to expand)")" -F \
	"⎿  Context added by PreCompact hook" "the PreCompact hook's instructions left no cell"
expect_has "$(line_under "$compact_frame" "● Ran 1 PostCompact hook (ctrl+o to expand)")" -F \
	"⎿  smoke150 summary archived" "the PostCompact hook's message left no cell"
compact_order="$(printf '%s\n' "$compact_frame" | grep -E "● Ran 1 PreCompact hook|● Ran 1 PostCompact hook|Context compacted" | sed -E 's/^● //; s/ \(ctrl\+o to expand\)//; s/ ·.*//' | tr '\n' '|')"
expect_eq "$compact_order" "Ran 1 PreCompact hook|Ran 1 PostCompact hook|Context compacted|" \
	"the compact hooks' cells are not above the compaction's line"
expect_file_has "$bodies" -F "smoke150 keep the API notes" "the summarization never read the PreCompact hook's instructions"

tmux kill-session -t "$session" 2>/dev/null || true
