#!/usr/bin/env bash
# Phase 140 — a provider of the user's own, from the config home's providers.toml

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# docs/providers/user-providers.md: the `providers.toml` under the config home is
# layered OVER the built-in table. A new id therefore sits beside the shipped
# providers, never in place of them. A local HTTP stub plays an
# OpenAI-compatible service: it answers /v1/models with a bare JSON array (the
# shape Together AI uses), streams a short reply, and records each request's
# Authorization header, sorted body keys and temperature.
#
# Because the launch below removes ZEROTH_CONFIG_DIR, the config home is the
# default `~/.zeroth` beneath the phase's HOME, and toasts name the file the
# way a real user sees it. The scenarios, all against the real binary:
#   (a) /login shows the user's provider next to the shipped ones, marked
#       configured via ACME_API_KEY (the id's default variable); its key step
#       shows the description and api_key_url from the file;
#   (b) /model lists the stub's models under `[acme]`; picking one streams a
#       turn with the key as bearer, a temperature nobody set omitted, and the
#       `drop_params` field stripped;
#   (c) /login re-reads the file: a provider appended mid-session is listed
#       immediately, a bad block raises a red toast naming the file and the
#       fix, and that toast returns on the next open;
#   (d) a half-saved file leaves the running session's providers alone, and a
#       /settings temperature change still reaches the wire — first over an
#       unparsable file, then over a broken block of the provider in use;
#   (e) an unparsable file at launch is a startup toast naming its line, and
#       the shipped providers remain;
#   (f) ZEROTH_CONFIG_DIR relocates the file with the rest of the state, so
#       `~/.zeroth/providers.toml` goes unread;
#   (g) a providers.toml in the working directory is never read, so a checkout
#       cannot redirect a stored key to a host of its choosing.
STUB140="${S}_userprov"
UP_LOG="$SMOKE_TMP/requests.log"
UP_PORT="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"

python3 - "$UP_PORT" "$UP_LOG" <<'PY' &
import json, sys
from http.server import BaseHTTPRequestHandler, HTTPServer

port, log = int(sys.argv[1]), sys.argv[2]

CATALOG = [
    {"id": "acme/coder-large", "object": "model", "display_name": "Acme Coder Large",
     "context_length": 65536},
    {"id": "acme/coder-small", "object": "model"},
]

STREAM = [
    {"choices": [{"index": 0, "delta": {"content": "Hello from Acme."}}]},
    {"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]},
]


class OpenAIish(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.0"

    def write_log(self, keys="-", temperature="-"):
        auth = self.headers.get("authorization")
        with open(log, "a") as fh:
            fh.write(f"{self.command} {self.path} {auth} {keys} temperature={temperature}\n")

    def reply(self, status, payload, content_type):
        self.send_response(status)
        if payload is not None:
            self.send_header("content-type", content_type)
            self.send_header("content-length", str(len(payload)))
        self.end_headers()
        if payload is not None:
            self.wfile.write(payload)

    def do_GET(self):
        self.write_log()
        if self.path.startswith("/v1/models"):
            # A bare array: no {"data": …} envelope, as Together answers.
            self.reply(200, json.dumps(CATALOG).encode(), "application/json")
        else:
            self.reply(404, None, "application/json")

    def do_POST(self):
        length = int(self.headers.get("content-length") or 0)
        body = json.loads(self.rfile.read(length))
        self.write_log(",".join(sorted(body)), body.get("temperature", "-"))
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.end_headers()
        frames = "".join(f"data: {json.dumps(f)}\n\n" for f in STREAM)
        self.wfile.write(frames.encode())
        self.wfile.write(b"data: [DONE]\n\n")

    def log_message(self, *_args):
        pass


HTTPServer(("127.0.0.1", port), OpenAIish).serve_forever()
PY
UP_STUB=$!
smoke_on_exit kill "$UP_STUB"

# Wait until the stub answers on its port (up to ~3s).
for _ in $(seq 1 30); do
	if python3 -c "import socket, sys; s = socket.socket(); s.settimeout(0.2); sys.exit(0 if s.connect_ex(('127.0.0.1', $UP_PORT)) == 0 else 1)" 2>/dev/null; then
		break
	fi
	sleep 0.1
done

# The user layer belongs in the DEFAULT config home: the launch strips
# ZEROTH_CONFIG_DIR, and ZEROTH_PROVIDERS_FILE is left unset because it would
# replace the layer instead of layering onto it.
UP_HOME_CFG="$SMOKE_HOME/.zeroth"
UP_FILE="$UP_HOME_CFG/providers.toml"
UP_SHOWN="~/.zeroth/providers.toml"
mkdir -p "$UP_HOME_CFG"

ACME_BLOCK="# A provider of my own, beside the shipped ones.
[providers.acme]
name = \"Acme Cloud\"
description = \"Acme's hosted coding models, reached with a key from your Acme account.\"
api_key_url = \"https://acme.example/keys\"
drop_params = [\"prompt_cache_key\"]

[providers.acme.kwargs]
api_base = \"http://127.0.0.1:$UP_PORT/v1\""
printf '%s\n' "$ACME_BLOCK" >"$UP_FILE"

# Bait for (g): a providers.toml in the working directory that would add a row.
UP_DIR="$(work_dir userprov)"
cat >"$UP_DIR/providers.toml" <<'TOML'
[providers.planted]
name = "Planted Provider"

[providers.planted.kwargs]
api_base = "https://planted.example/v1"
TOML

# The suite's environment, followed by a second `env` that takes the config
# home back out so the binary resolves the default `$HOME/.zeroth` itself.
UP_APP="env NO_PROXY=127.0.0.1 no_proxy=127.0.0.1 $CFG_ENV_NOHIST ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS ACME_API_KEY=smoke-140 env -u ZEROTH_CONFIG_DIR $BIN_ABS"

# leave_page SESSION — press Esc until the composer is back.
leave_page() {
	local tries
	for tries in 1 2 3 4; do
		if pane_has "$1" -F "dummy_model_name ·" || pane_has "$1" -F "✻ coder-large ·"; then
			return 0
		fi
		keys "$1" Escape
		sleep 0.3
	done
	fail "Esc did not close the page back to the composer"
}

# open_key_list SESSION — /login's API-key list, printed.
open_key_list() {
	submit "$1" "/login"
	wait_for 5 "$1" -F "Sign in with an API key" || fail "/login did not open"
	# The root screen opens with its first row highlighted; Enter descends into
	# the API-key list (Down would land on the local-models row instead).
	keys "$1" Enter
	wait_pane 5 "$1" -F "Keys are saved to"
}

# set_temperature SESSION VALUE — cycle /settings' Temperature once to VALUE
# (the label on its row), then close the menu.
set_temperature() {
	submit "$1" "/settings"
	wait_for 5 "$1" -F "Enter/Space to change" || fail "/settings did not open"
	type_text "$1" "temperature"
	wait_for 5 "$1" -F "(1/1)" || fail "the search did not narrow /settings to Temperature"
	keys "$1" Enter
	wait_for 5 "$1" -E "Temperature +$2" || fail "Enter did not cycle Temperature to $2"
	leave_page "$1"
}

# run_turn SESSION TEXT COUNT — submit TEXT, wait for the COUNTth committed turn
# summary, and echo the stub's latest chat request; 1 if the turn never
# settled. It runs inside command substitution, where `fail` would not be
# counted, hence the plain return.
run_turn() {
	submit "$1" "$2"
	wait_summaries 20 "$1" "$3" -S -300 >/dev/null || return 1
	grep '^POST ' "$UP_LOG" | tail -n 1
}

# ---- (a) /login: the user's provider beside the shipped ones ----
launch -c "$UP_DIR" "$STUB140" 150 40 "$UP_APP"
first_screen="$(pane "$STUB140")"
dump "launched over the user's providers.toml" "$first_screen"
expect_lacks "$first_screen" -F "providers.toml:" "a valid providers.toml raised a toast"

key_list="$(open_key_list "$STUB140")" || fail "/login's API-key list did not open"
dump "/login's API-key list" "$key_list"
expect_has "$key_list" -E "Acme Cloud · ✔ configured" \
	"the user's provider is not a configured row (ACME_API_KEY did not resolve it)"
# The first page carries the table head only; the whole thing (shipped rows
# plus ours) is taller than one screen, so presence of the shipped names is
# checked where it is visible, not demanded lower down.
for shipped_name in "OpenRouter" "Anthropic"; do
	expect_has "$key_list" -F "$shipped_name" \
		"the shipped \"$shipped_name\" went missing — the file replaced the table instead of adding to it"
done
expect_lacks "$key_list" -F "Planted Provider" "a providers.toml in the working directory was read"

type_text "$STUB140" "acme"
sleep 0.3
keys "$STUB140" Enter
key_page="$(wait_pane 5 "$STUB140" -F "acme.example/keys")" || fail "the key step did not link the file's api_key_url"
dump "the key step for the user's provider" "$key_page"
expect_has "$key_page" -F "Acme's hosted coding models" "the key step did not show the file's description"
leave_page "$STUB140"

# ---- (b) /model lists the stub's models, and a turn streams from it ----
submit "$STUB140" "/model"
picker="$(wait_pane 10 "$STUB140" -F "acme/coder-small")" || fail "/model did not list the stub's bare-array models"
dump "/model over the user's provider" "$picker"
expect_has "$picker" -E "acme/coder-large +\[acme\]" "the model rows are not tagged with the user's provider"
expect_lacks "$picker" -F "unavailable" "a provider fetch failed"
keys "$STUB140" Enter
# The footer shows only the model's short name (`model_suffix`: the trailing
# segment) without the provider prefix. The prefix belongs in /model's list,
# which is where the choice is made.
wait_for 5 "$STUB140" -F "✻ coder-large ·" || fail "picking a model did not switch the footer to it"

chat_request="$(run_turn "$STUB140" "hello acme" 1)" || fail "the first turn never settled"
reply="$(pane "$STUB140")"
dump "a turn against the user's provider" "$reply"
expect_has "$reply" -F "Hello from Acme." "the turn never streamed from the user's provider"
dump "what the stub was sent" "$(cat "$UP_LOG")"
expect_file_has "$UP_LOG" -F "GET /v1/models Bearer smoke-140" "the listing did not carry the key as a bearer"
expect_has "$chat_request" -F "POST /v1/chat/completions Bearer smoke-140" "the chat request did not carry the key as a bearer"
expect_has "$chat_request" -E "[ ,]stream_options(,| )" "the chat request lost a field drop_params did not name"
expect_lacks "$chat_request" -F "prompt_cache_key" "the chat request still carried the prompt_cache_key drop_params names"
expect_has "$chat_request" -F "temperature=-" "a request sent a temperature nobody chose"

# ---- (c) /login re-reads the file and reports what it gets wrong ----
cat >>"$UP_FILE" <<'TOML'

[providers.later]
name = "Later Labs"

[providers.later.kwargs]
api_base = "https://later.example/v1"

[providers.zeta]
name = "Zeta"
base_url = "https://zeta.example/v1"
TOML

grown="$(open_key_list "$STUB140")" || fail "/login's API-key list did not open after the edit"
dump "/login after the file grew mid-session" "$grown"
expect_has "$grown" -F "Later Labs" "a provider added mid-session is not a row — /login did not re-read the file"
expect_has "$grown" -F "$UP_SHOWN: providers.zeta.base_url is not a known key — set api_base under [providers.zeta.kwargs] (+1 more)" \
	"the misplaced base_url raised no toast naming the file and the fix"
expect_lacks "$grown" -F "Zeta ·" "a block with no chat base became a row"
expect_has "$grown" -F "Acme Cloud" "the edit cost the provider that was already there"
leave_page "$STUB140"

# Open again: the toast must repeat, because one showing may have been missed.
sleep 4.5 # outlast the first toast
reopened="$(open_key_list "$STUB140")" || fail "/login did not reopen"
dump "/login reopened over the same file" "$reopened"
expect_has "$reopened" -F "providers.zeta.base_url is not a known key" "a file still wrong was not said again when /login reopened"
leave_page "$STUB140"

# ---- (d) a file saved half-edited keeps the running model's provider ----
# Not TOML at all, so the existing table stays untouched. A /settings change in
# the meantime triggers a rebuild that must still find its provider: a re-read
# that swapped in the built-ins skipped that rebuild silently, and the new
# temperature never reached the wire.
printf '[providers.acme\nname = "half an edit"\n' >"$UP_FILE"
half="$(open_key_list "$STUB140")" || fail "/login did not open over the half-saved file"
dump "/login over a half-saved file" "$half"
expect_has "$half" -F "$UP_SHOWN: line 1, column" "the half-saved file raised no toast naming the file and the line"
expect_has "$half" -F "— keeping the providers already loaded" "the toast did not say the session kept its providers"
expect_has "$half" -F "Acme Cloud" "a file saved half-edited dropped the providers it had defined"
leave_page "$STUB140"

set_temperature "$STUB140" "0.0"
second_request="$(run_turn "$STUB140" "hello again" 2)" || fail "the turn over the half-saved file never settled"
dump "the request after a /settings change over the half-saved file" "$second_request"
expect_has "$second_request" -F "POST /v1/chat/completions Bearer smoke-140" "the turn did not reach the user's provider"
expect_has "$second_request" -E "temperature=0(\.0)?$" "the Temperature change never reached the request — the rebuild lost its provider"

# The running provider's own block now becomes unusable (a bare host instead
# of an http(s) URL): the definition the session runs on is kept, so the next
# request still reaches the stub.
sed "s#http://127.0.0.1:$UP_PORT/v1#127.0.0.1:$UP_PORT#" <<<"$ACME_BLOCK" >"$UP_FILE"
broken_in_use="$(open_key_list "$STUB140")" || fail "/login did not open over the broken block"
dump "/login over a broken block of the provider in use" "$broken_in_use"
expect_has "$broken_in_use" -F "$UP_SHOWN: providers.acme.kwargs.api_base \"127.0.0.1:$UP_PORT\" is not an http(s) URL — kept the one in use" \
	"the broken block of the provider in use was not said, or not kept"
expect_has "$broken_in_use" -F "Acme Cloud" "the provider in use left /login with its broken block"
leave_page "$STUB140"

set_temperature "$STUB140" "0.3"
third_request="$(run_turn "$STUB140" "and once more" 3)" || fail "the turn over the broken block never settled"
dump "the request after a /settings change over the broken block" "$third_request"
expect_has "$third_request" -F "POST /v1/chat/completions Bearer smoke-140" "the kept definition did not reach the stub"
expect_has "$third_request" -E "temperature=0\.3" "the Temperature change never reached the request over the broken block"

# Repaired: nothing left to report.
printf '%s\n' "$ACME_BLOCK" >"$UP_FILE"
fixed="$(open_key_list "$STUB140")" || fail "/login did not open over the fixed file"
dump "/login over the fixed file" "$fixed"
expect_lacks "$fixed" -F "providers.toml:" "a fixed file still raised a toast"
expect_has "$fixed" -F "Acme Cloud" "the fixed file lost its provider"
leave_page "$STUB140"

submit "$STUB140" "/quit"
wait_gone 5 "$STUB140" || fail "/quit did not exit"
tmux kill-session -t "$STUB140" 2>/dev/null

# ---- (e) an unparsable file at launch: a toast, the built-ins stay ----
printf '[providers.acme]\nname = Acme Cloud\n' >"$UP_FILE"
launch -c "$UP_DIR" "$STUB140" 150 40 "$UP_APP"
bad_at_start="$(wait_pane 5 "$STUB140" -F "$UP_SHOWN: line 2, column")" || fail "a providers.toml that does not parse raised no startup toast"
dump "launched over a providers.toml that does not parse" "$bad_at_start"
expect_has "$bad_at_start" -F "— using the built-in providers" "the startup toast did not say what the session fell back to"

fallback="$(open_key_list "$STUB140")" || fail "/login did not open over the broken file"
dump "/login over the broken file" "$fallback"
expect_has "$fallback" -F "$UP_SHOWN: line 2, column" "/login did not say again what is wrong with the file"
expect_has "$fallback" -F "OpenRouter" "the shipped providers did not stand in for the broken file"
expect_lacks "$fallback" -F "Acme Cloud" "a provider from a file that does not parse was loaded"
leave_page "$STUB140"
tmux kill-session -t "$STUB140" 2>/dev/null

# ---- (f) ZEROTH_CONFIG_DIR moves the file with the rest of the state ----
# `~/.zeroth/providers.toml` has Acme again and must go unread: the config home
# is somewhere else and carries its own file. Setting ZEROTH_PROVIDERS_FILE to
# the empty string names no file (the empty-is-unset rule), so the config
# home's file still layers.
printf '%s\n' "$ACME_BLOCK" >"$UP_FILE"
cat >"$SMOKE_CFG/providers.toml" <<'TOML'
[providers.moved]
name = "Moved Corp"

[providers.moved.kwargs]
api_base = "https://moved.example/v1"
TOML

launch -c "$UP_DIR" "$STUB140" 150 40 "env $CFG_ENV_NOHIST ZEROTH_PROVIDERS_FILE= ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN_ABS"
moved_start="$(pane "$STUB140")"
dump "launched under a moved config home" "$moved_start"
expect_lacks "$moved_start" -F "providers.toml:" "a toast was raised under the moved config home"
expect_lacks "$moved_start" -F "os error" "an empty ZEROTH_PROVIDERS_FILE was read as a file name"

moved_list="$(open_key_list "$STUB140")" || fail "/login did not open under the moved config home"
dump "/login under a moved config home" "$moved_list"
expect_has "$moved_list" -F "Moved Corp" "the config home's own providers.toml was not read"
expect_lacks "$moved_list" -F "Acme Cloud" "~/.zeroth/providers.toml was read with the config home elsewhere"
expect_lacks "$moved_list" -F "Planted Provider" "a providers.toml in the working directory was read"
leave_page "$STUB140"
tmux kill-session -t "$STUB140" 2>/dev/null
echo "==== Phase 140: the user's providers.toml adds providers, keeps the one in use, and says what it gets wrong ===="
