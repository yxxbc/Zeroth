#!/usr/bin/env bash
# Phase 132 — herdr pane state: idle, working, blocked, a failed turn's hold, the resume command, the release

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# herdr integration (docs/architecture/herdr.md). When a launch sees
# HERDR_ENV=1, a pane id and a socket path, it reports the agent's progress to
# that socket: a single pane.report_agent request whenever the state changes —
# idle at startup, working during a turn, blocked while a permission prompt
# holds the user, and (after a failed turn) blocked until the user clears it —
# then idle at the end. Each request carries the command that resumes the
# session: bare `zeroth` while no conversation file exists, `zeroth --resume
# <id>` afterwards, and bare `zeroth` again once /clear starts fresh. Quitting
# sends pane.release_agent as the final request. A `!` command deliberately
# runs without the pane id, so anything it spawns cannot take the pane over.
# A small Python server plays herdr: one request per connection, every line
# appended to a log, every line answered {"type":"ok"}. The fixture clears all
# HERDR_* variables, so only these launches ever report.
H_SESSION="${S}_herdr"
H_SOCKET="$SMOKE_TMP/herdr.sock"
H_REQLOG="$SMOKE_TMP/herdr-requests.jsonl"
python3 - "$H_SOCKET" "$H_REQLOG" <<'PY' &
import json, socket, sys

def one_request(conn):
    buf = b""
    while not buf.endswith(b"\n"):
        try:
            piece = conn.recv(4096)
        except OSError:
            return None
        if not piece:
            return None
        buf += piece
    return buf.decode().rstrip("\n")

sock_path, log_path = sys.argv[1], sys.argv[2]
listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
listener.bind(sock_path)
listener.listen(16)
while True:
    conn, _ = listener.accept()
    with conn:
        conn.settimeout(5)
        line = one_request(conn)
        if line is None:  # a request that never finished its line is dropped
            continue
        with open(log_path, "a") as out:
            out.write(line + "\n")
        try:
            request_id = json.loads(line).get("id", "")
        except ValueError:
            request_id = ""
        answer = json.dumps({"id": request_id, "result": {"type": "ok"}}) + "\n"
        conn.sendall(answer.encode())
PY
H_STUB_PID=$!
smoke_on_exit kill "$H_STUB_PID"
poll 5 test -S "$H_SOCKET" || fail "the herdr stub never bound its socket"
# The first word of the resume command is what herdr types into the pane's
# shell, so `zeroth` must be findable on PATH. A symlink into the fixture's
# own bin directory provides it.
mkdir -p "$SMOKE_TMP/bin"
ln -s "$BIN_ABS" "$SMOKE_TMP/bin/zeroth"
# PATH is quoted for tmux's shell: a developer's PATH can hold a space
# (`~/Library/Application Support/…`), and an unquoted `env PATH=…` splits
# there and the app never starts. `$SMOKE_TMP` never contains one.
H_PANE_VARS="HERDR_ENV=1 HERDR_PANE_ID=w1:p3 HERDR_SOCKET_PATH=$H_SOCKET PATH=\"$SMOKE_TMP/bin:$PATH\""
H_LAUNCH="env $CFG_ENV_NOHIST $H_PANE_VARS ZEROTH_STARTUP_DELAY_MS=1500 $BIN"

# --- reading the request log ------------------------------------------------
# request_total — how many requests have been logged.
request_total() {
	if [ -f "$H_REQLOG" ]; then wc -l <"$H_REQLOG" | tr -d ' '; else echo 0; fi
}
# request_rows [FROM] — requests from line FROM (1-based) on, each printed as
# `{method} {state|-} {seq} {message|-} {resume argv joined by +|-}`.
request_rows() {
	python3 - "$H_REQLOG" "${1:-1}" <<'PY'
import json, sys
log, start = sys.argv[1], int(sys.argv[2])
try:
    raw = open(log).read().splitlines()
except FileNotFoundError:
    raw = []
for line in raw[start - 1:]:
    req = json.loads(line)
    params = req["params"]
    message = params.get("message") or "-"
    argv = params.get("resume_argv") or []
    fields = [req["method"], str(params.get("state", "-")),
              str(params.get("seq", "-")), message.replace(" ", "_"),
              "+".join(argv) if argv else "-"]
    print(" ".join(fields))
PY
}
# state_chain [FROM] — the states from line FROM on with consecutive repeats
# collapsed (the 30 s keepalive repeats the current state), the release shown
# as `release`.
state_chain() {
	request_rows "${1:-1}" | awk '{
		now = ($1 == "pane.release_agent") ? "release" : $2
		if (now != was) printf "%s%s", (shown++ ? " " : ""), now
		was = now
	}'
}
final_state() { state_chain "${1:-1}" | awk '{ print $NF }'; }
# Predicates for `poll`; each call rereads the log.
was_reported() { state_chain "${1:-1}" | grep -qw "$2"; }
total_at_least() { [ "$(request_total)" -ge "$1" ]; }
total_above() { [ "$(request_total)" -gt "$1" ]; }
ends_in() { [ "$(final_state "$1")" = "$2" ]; }
# seqs_rise [FROM] — every seq after the first is strictly larger.
seqs_rise() {
	request_rows "${1:-1}" | awk 'NR > 1 && $3 <= while_ago { bad = 1 } { while_ago = $3 } END { exit bad ? 1 : 0 }'
}

# (a) The launch claims the pane: one idle report, the pane id verbatim,
# `zeroth` as both source and agent, a microsecond seq that doubles as the
# request id, and a bare `zeroth` resume command because nothing has been
# recorded yet — a herdr restart would bring back the same fresh session.
launch "$H_SESSION" 100 44 "$H_LAUNCH"
poll 10 total_at_least 1 || fail "no report reached the herdr socket after launch"
note "the launch's report"
cat "$H_REQLOG" 2>/dev/null
if ! python3 - "$H_REQLOG" <<'PY'; then
import json, sys

def need(condition, what):
    if not condition:
        raise AssertionError(what)

report = json.loads(open(sys.argv[1]).readline())
params = report["params"]
need(report["method"] == "pane.report_agent", report)
need(params["pane_id"] == "w1:p3", params)
need(params["source"] == "zeroth" and params["agent"] == "zeroth", params)
need(params["state"] == "idle", params)
need(isinstance(params["seq"], int) and params["seq"] > 10**15, params)
need(report["id"] == "zeroth:%d" % params["seq"], report)
need(params["resume_argv"] == ["zeroth"], params)
for absent in ("message", "agent_session_id"):
    need(absent not in params, (absent, params))
PY
	fail "the launch's report is not idle for pane w1:p3 from zeroth with a microsecond seq and a bare resume command"
fi

# (b) A turn whose write waits for a permission prompt: working, then blocked
# naming the question, then working again once answered, then idle at the
# end. From the first message onward every report resumes the recorded
# session.
submit "$H_SESSION" "permission demo please"
poll 15 was_reported 1 blocked || fail "the permission prompt never reported blocked"
prompt_capture="$(wait_pane 10 "$H_SESSION" -F "Do you want to create hello.py?")"
note "the permission prompt"
printf '%s\n' "$prompt_capture"
tmux send-keys -t "$H_SESSION" 1
poll 15 ends_in 1 idle || fail "the turn's end never reported idle"
settled="$(wait_summaries 10 "$H_SESSION" 1)"
note "the settled turn + every request so far"
printf '%s\n' "$settled"
request_rows
expect_eq "$(state_chain)" "idle working blocked working idle" "the states one turn with a permission prompt reports"
blocked_message="$(request_rows | awk '$2 == "blocked" { print $4; exit }')"
expect_eq "$blocked_message" "Create_file:_hello.py" "the blocked report's message (spaces shown as _)"
rollout="$(find "$SMOKE_SESSIONS" -name 'rollout-*.jsonl' -print -quit 2>/dev/null)"
SESSION_ID=""
if [ -n "$rollout" ]; then
	SESSION_ID="$(basename "$rollout" | sed -E 's/^rollout-[0-9-]{10}T[0-9-]{8}-(.*)\.jsonl$/\1/')"
fi
[ -n "$SESSION_ID" ] || fail "the turn recorded no rollout file"
resume_word="zeroth+--resume+$SESSION_ID"
resumed_rows="$(request_rows 2 | awk -v want="$resume_word" '$5 == want' | wc -l | tr -d ' ')"
expect_eq "$resumed_rows" "$(( $(request_total) - 1 ))" "every report after the first message resumes session $SESSION_ID with zeroth --resume $SESSION_ID"
seqs_rise || fail "the seqs do not strictly increase — herdr drops a report that does not outrank the last"

# A `!` command runs without the pane's id: a nested agent's herdr hook must
# not claim the pane (herdr would then drop every later report), while the
# marker and socket stay visible so herdr's own CLI still works.
submit "$H_SESSION" '!printf "pane=%s env=%s sock=%s\n" "${HERDR_PANE_ID-unset}" "${HERDR_ENV-unset}" "${HERDR_SOCKET_PATH:+set}"'
env_capture="$(wait_pane 10 "$H_SESSION" -F "pane=unset env=1 sock=set")" ||
	fail "a ! command inherited the herdr pane id (or lost herdr's marker or socket)"
note "a ! command's view of the herdr variables"
printf '%s\n' "$env_capture" | grep -F "pane=" | tail -1
poll 10 ends_in 1 idle || fail "the ! command's end never reported idle"

# (c) Quitting returns the pane: a release, last, outranking everything
# before it.
quit_mark="$(request_total)"
submit "$H_SESSION" "/quit"
wait_gone 5 "$H_SESSION" || fail "the app did not exit on /quit"
poll 5 total_above "$quit_mark" || fail "the quit sent nothing to herdr"
note "the quit's requests"
request_rows "$((quit_mark + 1))"
expect_eq "$(state_chain "$((quit_mark + 1))")" "release" "the quit's one request is the release"
seqs_rise || fail "the release does not outrank the reports before it"
RELEASE_SEQ="$(request_rows | awk 'END { print $3 }')"

# (d) Resuming that session: the first report already carries the resume
# command, and its seq must outrank the previous process's release or herdr
# drops every report from the new one.
resume_mark="$(request_total)"
launch "$H_SESSION" 100 44 "env $CFG_ENV_NOHIST $H_PANE_VARS ZEROTH_STARTUP_DELAY_MS=200 $BIN --resume $SESSION_ID"
poll 10 total_above "$resume_mark" || fail "the resumed session reported nothing"
first_report="$(request_rows "$((resume_mark + 1))" | head -1)"
note "the resumed launch's first report"
printf '%s\n' "$first_report"
expect_eq "$(printf '%s' "$first_report" | awk '{ print $2, $5 }')" "idle $resume_word" "the resumed launch's first report: idle, with its resume command"
if [ "$(printf '%s' "$first_report" | awk '{ print $3 }')" -le "$RELEASE_SEQ" ]; then
	fail "the relaunch's seq does not outrank the previous process's release"
fi
submit "$H_SESSION" "/quit"
wait_gone 5 "$H_SESSION" || fail "the resumed app did not exit on /quit"

# (e) ZEROTH_HERDR=0 silences reporting for one run: a full turn and a quit
# inside the pane, and the socket hears nothing.
off_mark="$(request_total)"
launch "$H_SESSION" 100 30 "env $CFG_ENV_NOHIST $H_PANE_VARS ZEROTH_HERDR=0 ZEROTH_STARTUP_DELAY_MS=200 $BIN"
submit "$H_SESSION" "hello there"
wait_summaries 15 "$H_SESSION" 1 >/dev/null || fail "the turn with herdr support off never settled"
submit "$H_SESSION" "/quit"
wait_gone 5 "$H_SESSION" || fail "the app with herdr support off did not exit"
expect_eq "$(request_total)" "$off_mark" "requests sent with ZEROTH_HERDR=0"

# (f) A herdr socket nobody listens on costs nothing: the turn completes and
# the quit is prompt.
launch "$H_SESSION" 100 30 "env $CFG_ENV_NOHIST HERDR_ENV=1 HERDR_PANE_ID=w1:p3 HERDR_SOCKET_PATH=$SMOKE_TMP/absent.sock ZEROTH_STARTUP_DELAY_MS=200 $BIN"
submit "$H_SESSION" "hello there"
dead_capture="$(wait_summaries 15 "$H_SESSION" 1)" || fail "the turn against a dead herdr socket never settled"
note "a turn against a dead herdr socket"
printf '%s\n' "$dead_capture"
submit "$H_SESSION" "/quit"
wait_gone 3 "$H_SESSION" || fail "the quit hung on a dead herdr socket"

# (g) A turn that fails on a backend error keeps the pane blocked, naming the
# failure (idle would tell herdr the work finished), until the user moves
# past it. A /clear replaces the conversation, and its report looks like a
# fresh launch again rather than the session just cleared. The real backend
# runs here against a stub provider that rejects every request with a 400 and
# is never retried.
H_PROVIDER_PORT="$(python3 - <<'PY'
import socket
with socket.socket() as probe:  # bound only long enough to learn a free port
    probe.bind(("127.0.0.1", 0))
    print(probe.getsockname()[1])
PY
)"
python3 - "$H_PROVIDER_PORT" <<'PY' &
import sys
from http.server import BaseHTTPRequestHandler, HTTPServer

class Refusing(BaseHTTPRequestHandler):
    def answer(self, status, payload):
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_GET(self):
        self.answer(200, b'{"object":"list","data":[{"id":"stub-model"}]}')

    def do_POST(self):
        self.rfile.read(int(self.headers.get("content-length") or 0))
        self.answer(400, b'{"error":{"message":"smoke132 refused"}}')

    def log_message(self, *_args):
        pass

HTTPServer(("127.0.0.1", int(sys.argv[1])), Refusing).serve_forever()
PY
H_PROVIDER_PID=$!
smoke_on_exit kill "$H_PROVIDER_PID"
H_PROVIDER_TOML="$SMOKE_TMP/providers132.toml"
{
	printf '[providers.stub]\n'
	printf 'name = "Stub"\n\n'
	printf '[providers.stub.kwargs]\n'
	printf 'api_base = "http://127.0.0.1:%s/v1"\n' "$H_PROVIDER_PORT"
} >"$H_PROVIDER_TOML"
FAILED_MARK="$(request_total)"
launch "$H_SESSION" 100 30 "env NO_PROXY=127.0.0.1 no_proxy=127.0.0.1 $CFG_ENV_NOHIST $H_PANE_VARS ZEROTH_PROVIDERS_FILE=$H_PROVIDER_TOML ZEROTH_PROVIDER=stub ZEROTH_MODEL=stub-model STUB_API_KEY=stand-in $BIN_ABS"
poll 10 total_above "$FAILED_MARK" || fail "the real-backend launch reported nothing"
submit "$H_SESSION" "smoke132 fail"
failure_capture="$(wait_pane 15 "$H_SESSION" -F "smoke132 refused")" || fail "the refused turn never showed its error"
note "the failed turn"
printf '%s\n' "$failure_capture"
poll 10 ends_in "$((FAILED_MARK + 1))" blocked || fail "the failed turn did not report blocked"
request_rows "$((FAILED_MARK + 1))"
expect_eq "$(state_chain "$((FAILED_MARK + 1))")" "idle working blocked" "the states a launch and one failed turn report"
failure_message="$(request_rows "$((FAILED_MARK + 1))" | awk '$2 == "blocked" { print $4; exit }')"
case "$failure_message" in
Turn_failed:*smoke132*) ;;
*) fail "the failed turn's blocked message does not name the failure (got '$failure_message')" ;;
esac
# The hold lasts past the turn: the loop keeps running and nothing quietly
# reports idle behind the user's back.
held_total="$(request_total)"
wait_settled 5 "$H_SESSION" -F "smoke132 refused" >/dev/null
expect_eq "$(final_state "$((FAILED_MARK + 1))")" "blocked" "the state once the failed turn settled"
expect_eq "$(request_total)" "$held_total" "reports sent while the failure stood"
submit "$H_SESSION" "/clear"
poll 10 ends_in 1 idle || fail "/clear never released the failed turn's hold"
cleared_row="$(request_rows | tail -1)"
note "the report after /clear"
printf '%s\n' "$cleared_row"
expect_eq "$(printf '%s' "$cleared_row" | awk '{ print $2, $5 }')" "idle zeroth" "the report after /clear: idle, resuming as a fresh launch"
submit "$H_SESSION" "/quit"
wait_gone 5 "$H_SESSION" || fail "the real-backend app did not exit on /quit"
poll 5 ends_in 1 release || fail "the real-backend quit did not release the pane"
