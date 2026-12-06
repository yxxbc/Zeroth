#!/usr/bin/env bash
# Phase 146 — a reply that comes back empty or cut off is continued, one that never comes ends red

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# docs/architecture/unfinished-replies.md describes the stall: a round that
# produced only reasoning — no reply text and no tool call — was accepted as
# the answer, so the turn ended on its summary and the user had to type
# `continue`. A stub chat-completions server plays the model behind the real
# backend, and three prompts exercise the contract:
#
#   1. `smoke146 empty` — the first request reasons and stops empty. One
#      continuation request must follow, carrying the system note "Your last
#      response was empty"; the turn then recovers. The inline view stays
#      clean, Ctrl+O shows the note, Ctrl+D shows it where the model read it.
#   2. `smoke146 cut` — the first request reasons and stops on the output cap.
#      The continuation must say it was "cut off at the output token limit".
#   3. `smoke146 never` — every request reasons and stops empty. Three tries,
#      then the turn ends on the red give-up notice naming `/model`, with no
#      summary of its own.
#
# The stub also logs, per request, which prompt it answers, how many
# continuation notes follow it, and the last message's text.
unfinished_sess="${S}_emptyreply"
unfinished_dir="$(work_dir emptyreply)"
unfinished_log="$SMOKE_TMP/emptyreply.log"
unfinished_port="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"

python3 - "$unfinished_port" "$unfinished_log" <<'PY' &
import json, sys, threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PORT, LOG = int(sys.argv[1]), sys.argv[2]
write_lock = threading.Lock()
MARK = "smoke146 "
CONTINUED = "Your last response was"
TITLE_SYSTEM = "Summarize the conversation topic"

def as_text(message):
    content = message.get("content")
    if isinstance(content, list):
        return " ".join(p.get("text", "") for p in content if isinstance(p, dict))
    return content or ""

def delta(**fields):
    return {"choices": [{"delta": fields}]}

def done(reason):
    return {"choices": [{"delta": {}, "finish_reason": reason}]}

def is_title_call(messages):
    """The background session-title request is not part of the turn."""
    return bool(messages) and messages[0].get("role") == "system" \
        and TITLE_SYSTEM in as_text(messages[0])

class Stub(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_GET(self):
        self.wire(200, b'{"object":"list","data":[{"id":"stub-model"}]}', "application/json")

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("content-length") or 0)).decode())
        messages = body.get("messages", [])
        if is_title_call(messages):
            # Answer the title job, but keep it out of the turn log and the
            # scenario counters: it answers no prompt of ours.
            self.wire(200, self.sse([delta(content="Empty reply demo"), done("stop")]),
                      "text/event-stream")
            return

        transcript = "\n".join(as_text(m) for m in messages)
        at = transcript.rfind(MARK)
        scene = transcript[at + len(MARK):].split()[0] if at >= 0 else ""
        continuations = transcript.count(CONTINUED, at) if at >= 0 else 0
        with write_lock, open(LOG, "a") as sink:
            sink.write(json.dumps({
                "mode": scene,
                "asked": continuations,
                "last": as_text(messages[-1]) if messages else "",
            }) + "\n")

        first_round = continuations == 0
        if scene == "never":
            frames = [delta(reasoning_content="Looking at the model first."), done("stop")]
        elif scene == "empty" and first_round:
            frames = [delta(reasoning_content="Looking at the model first."), done("stop")]
        elif scene == "cut" and first_round:
            frames = [delta(reasoning_content="Weighing every option at great length."), done("length")]
        elif scene == "empty":
            frames = [delta(content="Recovered after an empty reply."), done("stop")]
        else:
            frames = [delta(content="Recovered after a cut-off reply."), done("stop")]
        self.wire(200, self.sse(frames), "text/event-stream")

    def sse(self, frames):
        return ("".join("data: %s\n\n" % json.dumps(f) for f in frames)
                + "data: [DONE]\n\n").encode()

    def wire(self, status, data, kind):
        self.send_response(status)
        self.send_header("content-type", kind)
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *_ignored):
        return

ThreadingHTTPServer(("127.0.0.1", PORT), Stub).serve_forever()
PY
stub_pid=$!
smoke_on_exit kill "$stub_pid"

# Wait until the stub accepts a connection (readiness, not a fixed sleep).
stub_ready() {
	python3 -c "import socket, sys; s = socket.socket(); s.settimeout(0.2); sys.exit(0 if s.connect_ex(('127.0.0.1', $unfinished_port)) == 0 else 1)"
}
poll 5 stub_ready || fail "the stub server never started listening"

unfinished_cfg="$SMOKE_TMP/providers146.toml"
cat >"$unfinished_cfg" <<EOF
[providers.stub]
name = "Stub"

[providers.stub.kwargs]
api_base = "http://127.0.0.1:$unfinished_port/v1"
EOF
# Thinking display on: the empty round's reasoning settles into a visible
# cell, matching the report that prompted this phase.
unfinished_app="env NO_PROXY=127.0.0.1 no_proxy=127.0.0.1 $CFG_ENV_NOHIST ZEROTH_PERMISSIONS=0 ZEROTH_SHOW_THINKING=1 ZEROTH_PROVIDERS_FILE=$unfinished_cfg ZEROTH_PROVIDER=stub ZEROTH_MODEL=stub-model STUB_API_KEY=stand-in $BIN_ABS"

# turns_for MODE — how many turn requests answered the `smoke146 MODE` prompt.
turns_for() {
	awk -v want="\"mode\": \"$1\"" 'index($0, want) { n++ } END { print n + 0 }' "$unfinished_log"
}
# newest_last MODE — the final message of the newest request for that prompt.
newest_last() {
	python3 - "$unfinished_log" "$1" <<'PY'
import json, sys
rows = [json.loads(line) for line in open(sys.argv[1]) if line.strip()]
matching = [row for row in rows if row["mode"] == sys.argv[2]]
print(matching[-1]["last"] if matching else "")
PY
}

launch -c "$unfinished_dir" "$unfinished_sess" 100 34 "$unfinished_app"

# ---- 1. the model stops empty, and is told to continue ---------------------
submit "$unfinished_sess" "smoke146 empty"
recovered="$(wait_pane 20 "$unfinished_sess" -F "Recovered after an empty reply.")" ||
	fail "the turn never got past the empty reply (did it end there?)"
recovered="$(wait_summaries 10 "$unfinished_sess" 1)" || fail "the recovered turn never settled"
dump "an empty reply, continued" "$recovered"

note "an empty reply is continued, not taken for the answer"
expect_eq "$(turns_for empty)" "2" "the empty reply should be followed by exactly one more request"
expect_has "$(newest_last empty)" -F "[system] Your last response was empty" \
	"the request after the empty reply did not carry the continuation prompt"
expect_has "$recovered" -F "Thought for" "the empty round's thought never settled into its cell"
expect_lacks "$recovered" -F "stopped without replying" "a recovered turn showed the give-up notice"

# The inline view keeps the note out; Ctrl+O is where it belongs.
expect_lacks "$recovered" -F "Empty reply" "the continuation leaked into the inline view"
keys "$unfinished_sess" C-o
shown="$(wait_pane 5 "$unfinished_sess" -F "Empty reply")" ||
	fail "the Ctrl+O transcript does not show the continuation"
dump "the Ctrl+O transcript" "$shown"
expect_has "$shown" -F "[system] Your last response was empty" \
	"the transcript does not show what the model was told"
keys "$unfinished_sess" C-o
wait_for 5 "$unfinished_sess" -F "stub-model" || fail "Ctrl+O did not return to the conversation"

# Ctrl+D shows the same note in the position the model read it, tagged as
# the app's own words.
keys "$unfinished_sess" C-d
context="$(wait_pane 5 "$unfinished_sess" -F "C O N T E X T")" ||
	fail "Ctrl+D did not open the context view"
dump "the Ctrl+D context" "$context"
# The page wraps at its width under the ⎿ gutter. Flatten every whitespace
# run — both the row breaks and the gutter indent — before matching.
context_flat="$(printf '%s' "$context" | tr '\n' ' ' | tr -s ' ')"
expect_has "$context_flat" -F "[system] Your last response was empty: it had no reply and no tool call." \
	"the derived context does not carry the prompt the model read"
keys "$unfinished_sess" C-d
wait_for 5 "$unfinished_sess" -F "stub-model" || fail "Ctrl+D did not return to the conversation"

# ---- 2. the model is cut off at the output cap -----------------------------
submit "$unfinished_sess" "smoke146 cut"
cut_pane="$(wait_pane 20 "$unfinished_sess" -F "Recovered after a cut-off reply.")" ||
	fail "the turn never got past the cut-off reply"
cut_pane="$(wait_summaries 10 "$unfinished_sess" 2 -S -300)" || fail "the second turn never settled"
dump "a reply cut off at the output cap, continued" "$cut_pane"

note "a reply cut off at the output cap is continued"
expect_eq "$(turns_for cut)" "2" "the cut-off reply should be followed by exactly one more request"
expect_has "$(newest_last cut)" -F "cut off at the output token limit" \
	"the request after the cut-off reply did not say why it was continued"

# ---- 3. the model never replies at all ------------------------------------
submit "$unfinished_sess" "smoke146 never"
gave_up="$(wait_pane 30 "$unfinished_sess" -F "stopped without replying")" ||
	fail "a model that never replies did not end on the give-up notice"
dump "a model that never replies" "$gave_up"

note "a model that never replies ends red after its continuations"
expect_eq "$(turns_for never)" "3" "the loop should try three times in all, then stop"
expect_eq "$(count_summaries "$(pane "$unfinished_sess" -S -300)")" "2" \
	"the failed turn should end on its red notice, not on a summary"
expect_has "$gave_up" -F "/model" "the give-up notice names no way out"

tmux kill-session -t "$unfinished_sess" 2>/dev/null

# Two phases share id 146 (this one and 146-toolgroups), and the runner's
# post-phase fixture sweep is keyed on that id: it removes every
# smoke-146.* tree still on disk. If this short phase exits while its
# namesake is still driving the app, that sweep would tear the other phase's
# tmux server down mid-run. All our own work is done by now, so wait for the
# sibling's tree to go away first (the normal case — no sibling — costs only
# the grace period).
tmp_parent="${SMOKE_TMP%/*}"
sleep 2
for _ in $(seq 1 600); do
	sibling=0
	for dir in "$tmp_parent"/smoke-146.*; do
		[ -d "$dir" ] && [ "$dir" != "$SMOKE_TMP" ] && sibling=1
	done
	[ "$sibling" -eq 0 ] && break
	sleep 0.5
done
