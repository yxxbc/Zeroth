#!/usr/bin/env bash
# Phase 141 — /login's "Sign in with a local model": each address tested, then saved

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# /login → Sign in with a local model (docs/providers/local-models.md), exercised
# against local stand-ins for the servers: one LM Studio offering a language
# model and an embedding model through its native /api/v1/models; a second one
# demanding a token (401 unless `Bearer sk-lm-smoke` arrives); an LM Studio
# predating 0.4 (no native listing, only /v1/models); one that rejects every
# prompt as longer than its loaded context; and an Ollama answering /api/tags
# and /api/show. Matching the real product, an LM Studio stub answers an
# unknown path with 200 and an error object, never a 404. Against the real
# binary the phase proves:
#   (a) /login offers a third route; its local list holds the local servers,
#       and the API-key list stops offering the local Ollama a key;
#   (b) an address nobody answers is refused in red on the page and stored
#       nowhere, leaving the page open for a correction;
#   (c) the running stub passes, closes on a `Connected to LM Studio` toast,
#       writes LMSTUDIO_HOST to .env, and /model lists its language model —
#       never the embedding one;
#   (d) a token-protected server asks on the same page, reports a rejected
#       token, and saves address plus token once one is accepted;
#   (e) Ollama travels the same path and saves OLLAMA_HOST;
#   (f) a pre-0.4 LM Studio, whose native listing is an error object on a 200,
#       is reached through /v1/models;
#   (g) LM Studio's port entered as Ollama's is refused, and the saved
#       OLLAMA_HOST survives;
#   (h) a session on LM Studio's model, once its server is gone, ends the turn
#       on the test's sentence rather than `Waiting for internet…`
#       (docs/providers/offline.md);
#   (i) in a session exporting LMSTUDIO_HOST, a working address saved through
#       /login says the exported variable overrides it instead of confirming
#       a connection the session will not use;
#   (j) a prompt beyond LM Studio's loaded context — a bare string frame in
#       the stream — ends with advice to raise the context, not an empty
#       reply;
#   (k) llama.cpp saves LLAMACPP_HOST and lists its model via /v1/models.
LOC_SESSION="${S}_local"
LOC_LOG="$SMOKE_TMP/local.log"

spare_port() {
	python3 - <<'PY'
import socket
with socket.socket() as probe:
    probe.bind(("127.0.0.1", 0))
    print(probe.getsockname()[1])
PY
}
PORT_LIVE="$(spare_port)"
PORT_GUARDED="$(spare_port)"
PORT_OLLAMA="$(spare_port)"
PORT_LEGACY="$(spare_port)"
PORT_OVERFLOW="$(spare_port)"
PORT_LLAMA="$(spare_port)"
# Bound and released: nothing listens here, so a connect is refused at once.
PORT_DEAD="$(spare_port)"

# serve_stub MODE PORT — one stand-in server in the background, stopped at exit.
serve_stub() {
	python3 - "$1" "$2" "$LOC_LOG" <<'PY' &
import json, sys
from http.server import BaseHTTPRequestHandler, HTTPServer

mode, port, log_file = sys.argv[1], int(sys.argv[2]), sys.argv[3]
BEARER = "Bearer sk-lm-smoke"
LMSTUDIO_CATALOG = {"models": [
    {"type": "llm", "publisher": "qwen", "key": "qwen/qwen3-8b", "display_name": "Qwen3 8B",
     "loaded_instances": [{"id": "qwen/qwen3-8b", "config": {"context_length": 8192}}],
     "max_context_length": 131072, "format": "gguf",
     "capabilities": {"vision": False, "trained_for_tool_use": True}},
    {"type": "embedding", "publisher": "nomic-ai", "key": "text-embedding-nomic-embed-text-v1.5",
     "display_name": "Nomic Embed Text v1.5", "loaded_instances": [],
     "max_context_length": 2048, "format": "gguf"},
]}


class LocalStub(BaseHTTPRequestHandler):
    def send_json(self, status, body):
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def record(self):
        token = self.headers.get("authorization")
        with open(log_file, "a") as out:
            out.write("%s %s %s %s\n" % (mode, self.command, self.path, token))

    def no_route(self):
        # The real LM Studio returns 200 with an error object for a path it
        # does not serve ("Returning 200 anyway"); Ollama returns 404.
        if mode.startswith("lmstudio"):
            self.send_json(200, {
                "error": "Unexpected endpoint or method. (%s %s)" % (self.command, self.path)})
        else:
            self.send_json(404, {"error": "not found"})

    def do_GET(self):
        self.record()
        if mode == "lmstudio-token" and self.headers.get("authorization") != BEARER:
            return self.send_json(401, {"error": "Missing or invalid API token"})
        if self.path == "/v1/models":
            if mode == "llama.cpp":
                return self.send_json(200, {"object": "list", "data": [
                    {"id": "local-gguf", "object": "model", "owned_by": "llamacpp"}]})
            if mode == "lmstudio-old":
                return self.send_json(200, {"object": "list", "data": [
                    {"id": "qwen2.5-7b-instruct", "object": "model", "owned_by": "organization_owner"}]})
        if self.path == "/api/v1/models" and mode.startswith("lmstudio") and mode != "lmstudio-old":
            return self.send_json(200, LMSTUDIO_CATALOG)
        if self.path == "/api/tags" and mode == "ollama":
            return self.send_json(200, {"models": [
                {"name": "qwen3:8b", "model": "qwen3:8b", "details": {"family": "qwen3"}}]})
        self.no_route()

    def do_POST(self):
        self.rfile.read(int(self.headers.get("content-length") or 0))
        self.record()
        if mode == "ollama" and self.path == "/api/show":
            return self.send_json(200, {
                "capabilities": ["completion", "tools"], "parameters": "",
                "details": {"family": "qwen3"},
                "model_info": {"general.architecture": "qwen3", "qwen3.context_length": 40960}})
        if mode == "lmstudio-overflow" and self.path == "/v1/chat/completions":
            # A prompt beyond the loaded context: LM Studio emits one frame
            # holding only a JSON string, then closes the stream.
            frame = ('data: "The number of tokens to keep from the initial prompt '
                     'is greater than the context length."\n\n').encode()
            self.send_response(200)
            self.send_header("content-type", "text/event-stream")
            self.send_header("content-length", str(len(frame)))
            self.end_headers()
            self.wfile.write(frame)
            return
        self.no_route()

    def log_message(self, *_args):
        pass


HTTPServer(("127.0.0.1", port), LocalStub).serve_forever()
PY
	smoke_on_exit kill "$!"
}
serve_stub lmstudio "$PORT_LIVE"
serve_stub lmstudio-token "$PORT_GUARDED"
serve_stub ollama "$PORT_OLLAMA"
serve_stub lmstudio-old "$PORT_LEGACY"
serve_stub lmstudio-overflow "$PORT_OVERFLOW"
serve_stub llama.cpp "$PORT_LLAMA"

# await_listener PORT — give a stub up to ~3 s to accept a connection.
await_listener() {
	local tries=30
	until python3 - "$1" <<'PY' 2>/dev/null
import socket, sys
probe = socket.socket()
probe.settimeout(0.2)
sys.exit(0 if probe.connect_ex(("127.0.0.1", int(sys.argv[1]))) == 0 else 1)
PY
	do
		tries=$((tries - 1))
		[ "$tries" -gt 0 ] || return 1
		sleep 0.1
	done
}
for port in "$PORT_LIVE" "$PORT_GUARDED" "$PORT_OLLAMA" "$PORT_LEGACY" "$PORT_OVERFLOW" "$PORT_LLAMA"; do
	await_listener "$port"
done

LOC_APP="env NO_PROXY=127.0.0.1 no_proxy=127.0.0.1 $APP"
KEY_STORE="$SMOKE_CFG/.env"

# stored_key VAR VALUE — does the key store hold VAR=VALUE?
stored_key() { [ -f "$KEY_STORE" ] && grep -qxF "$1=$2" "$KEY_STORE"; }
# erase_chars SESSION COUNT — Backspace COUNT times.
erase_chars() {
	local left="$2"
	while [ "$left" -gt 0 ]; do
		keys "$1" BSpace
		left=$((left - 1))
	done
	sleep 0.2
}
# local_page SESSION SERVER DOWNS — /login → Sign in with a local model → walk
# DOWNS rows down the server list, open the page, and print it.
local_page() {
	local step
	submit "$1" "/login"
	wait_for 5 "$1" -F "Sign in with a local model" || fail "/login did not open"
	keys "$1" Home Down # first row: API key; second: local model
	sleep 0.2
	keys "$1" Enter
	wait_for 5 "$1" -F "enter connect" || fail "Sign in with a local model did not open the server list"
	for (( step = 0; step < $3; step++ )); do
		keys "$1" Down
	done
	sleep 0.2
	keys "$1" Enter
	wait_pane 5 "$1" -F "Enter your $2 server URL"
}

# ---- (a) a third route in, and the local servers out of the API-key list ----
launch "$LOC_SESSION" 100 32 "$LOC_APP"
submit "$LOC_SESSION" "/login"
login_root="$(wait_pane 5 "$LOC_SESSION" -F "Sign in with a local model")" || fail "/login's root does not offer a local model"
dump "the /login root" "$login_root"
for entry in "Sign in with an API key" "Sign in with an API key" "Sign in with a local model"; do
	expect_has "$login_root" -F "$entry" "the /login root did not show \"$entry\""
done
# The first row, `Sign in with an API key`, is highlighted: Enter goes straight in.
keys "$LOC_SESSION" Enter
api_key_list="$(wait_pane 5 "$LOC_SESSION" -F "Keys are saved to")" || fail "the API-key list did not open"
dump "the API-key list" "$api_key_list"
expect_has "$api_key_list" -F "Ollama Cloud" "Ollama Cloud, a pasted key, left the API-key list"
expect_lacks "$api_key_list" -F "Ollama · " "the local Ollama is still offered a key field"
expect_lacks "$api_key_list" -F "LM Studio" "LM Studio is offered a key field"
expect_lacks "$api_key_list" -F "llama.cpp" "llama.cpp is offered a key field"
keys "$LOC_SESSION" Escape
sleep 0.3
keys "$LOC_SESSION" Home Down
sleep 0.2
keys "$LOC_SESSION" Enter
server_list="$(wait_pane 5 "$LOC_SESSION" -F "enter connect")" || fail "Sign in with a local model did not open the server list"
dump "the local server list" "$server_list"
expect_has "$server_list" -F "LM Studio · ◯ unconfigured" "LM Studio is not an unconfigured row"
expect_has "$server_list" -F "llama.cpp · ◯ unconfigured" "llama.cpp is not an unconfigured row"
expect_has "$server_list" -F "Ollama · ◯ unconfigured" "the local Ollama is not an unconfigured row"
expect_lacks "$server_list" -F "Ollama Cloud" "a pasted-key provider is offered as a local server"

# ---- (b) an address nobody answers is refused and never stored ----
keys "$LOC_SESSION" Down
sleep 0.2
keys "$LOC_SESSION" Enter
lm_page="$(wait_pane 5 "$LOC_SESSION" -F "Enter your LM Studio server URL")" || fail "LM Studio's page did not open"
dump "LM Studio's page" "$lm_page"
expect_has "$lm_page" -F "❯ http://127.0.0.1:1234" "the field does not offer LM Studio's own address"
expect_has "$lm_page" -F "Install it from https://lmstudio.ai/download" "the page does not say where LM Studio comes from"
dead_addr="127.0.0.1:$PORT_DEAD"
type_text "$LOC_SESSION" "$dead_addr"
sleep 0.2
keys "$LOC_SESSION" Enter
refused_page="$(wait_pane 15 "$LOC_SESSION" -F "Nothing is answering at $dead_addr")" ||
	fail "an address nothing answers at was not refused on the page"
dump "a refused address" "$refused_page"
expect_has "$refused_page" -F "is LM Studio's server running?" "the refusal does not say what to check"
expect_has "$refused_page" -F "Enter your LM Studio server URL" "the refusal closed the page"
if [ -f "$KEY_STORE" ] && grep -q "^LMSTUDIO_HOST=" "$KEY_STORE"; then
	fail "a refused address was saved"
fi

# ---- (c) the live stub passes: stored, and listed by /model ----
erase_chars "$LOC_SESSION" "${#dead_addr}"
live_addr="127.0.0.1:$PORT_LIVE"
type_text "$LOC_SESSION" "$live_addr"
sleep 0.2
keys "$LOC_SESSION" Enter
pass_page="$(wait_pane 15 "$LOC_SESSION" -F "Connected to LM Studio")" || fail "a passing address did not confirm"
dump "a passing address" "$pass_page"
expect_has "$pass_page" -F "Connected to LM Studio — 1 model · run /model to use it" \
	"the confirmation does not count the one language model"
expect_lacks "$pass_page" -F "Enter your LM Studio server URL" "a passing test left the page open"
stored_key LMSTUDIO_HOST "$live_addr" || fail "LMSTUDIO_HOST=$live_addr was not saved to .env"
grep -qF "lmstudio GET /api/v1/models" "$LOC_LOG" || fail "the test did not read LM Studio's native listing"
submit "$LOC_SESSION" "/model"
model_picker="$(wait_pane 10 "$LOC_SESSION" -F "qwen/qwen3-8b")" || fail "/model did not list the saved server's model"
dump "/model over the saved server" "$model_picker"
expect_has "$model_picker" -E "qwen/qwen3-8b +\[lmstudio\]" "the model is not tagged with LM Studio"
expect_lacks "$model_picker" -F "text-embedding" "/model offers LM Studio's embedding model"
expect_lacks "$model_picker" -F "unavailable" "a provider fetch failed"
keys "$LOC_SESSION" Escape
sleep 0.3

# ---- (d) a token-protected server: ask, reject, then save both values ----
lm_page="$(local_page "$LOC_SESSION" "LM Studio" 1)" || fail "LM Studio's page did not reopen"
dump "LM Studio's page, pointed at" "$lm_page"
expect_has "$lm_page" -F "❯ $live_addr" "the field does not offer the saved address"
guarded_addr="127.0.0.1:$PORT_GUARDED"
type_text "$LOC_SESSION" "$guarded_addr"
sleep 0.2
keys "$LOC_SESSION" Enter
token_prompt="$(wait_pane 15 "$LOC_SESSION" -F "Enter your LM Studio API token")" ||
	fail "a server answering 401 did not ask for its token"
dump "the token step" "$token_prompt"
expect_has "$token_prompt" -F "LM Studio at $guarded_addr wants an API token." "the token step does not say who asks"
type_text "$LOC_SESSION" "wrong"
sleep 0.2
keys "$LOC_SESSION" Enter
rejected="$(wait_pane 15 "$LOC_SESSION" -F "refused that token")" || fail "a refused token was not said"
dump "a refused token" "$rejected"
expect_lacks "$rejected" -F "wrong" "the token is shown in the clear"
erase_chars "$LOC_SESSION" 5
type_text "$LOC_SESSION" "sk-lm-smoke"
sleep 0.2
keys "$LOC_SESSION" Enter
# (c)'s confirmation says the same words and a toast lives 4 s, so waiting on
# the toast could return before this test finished: wait on the save first
# (the token is written last), then on the page closing.
poll 15 stored_key LM_API_TOKEN "sk-lm-smoke" || fail "LM_API_TOKEN was not saved beside the address"
stored_key LMSTUDIO_HOST "$guarded_addr" || fail "LMSTUDIO_HOST=$guarded_addr was not saved"
token_page_closed() { ! pane_has "$LOC_SESSION" -F "Enter your LM Studio API token"; }
poll 5 token_page_closed || fail "a passing token left the page open"
grep -qF "lmstudio-token GET /api/v1/models Bearer sk-lm-smoke" "$LOC_LOG" ||
	fail "the token never rode the test's request as a bearer"

# ---- (e) Ollama: same page, its own variable ----
lm_page="$(local_page "$LOC_SESSION" "Ollama" 2)" || fail "Ollama's page did not open"
dump "Ollama's page" "$lm_page"
expect_has "$lm_page" -F "❯ http://127.0.0.1:11434" "the field does not offer Ollama's own address"
ollama_addr="127.0.0.1:$PORT_OLLAMA"
type_text "$LOC_SESSION" "$ollama_addr"
sleep 0.2
keys "$LOC_SESSION" Enter
wait_for 15 "$LOC_SESSION" -F "Connected to Ollama — 1 model" || fail "the Ollama stub did not pass"
stored_key OLLAMA_HOST "$ollama_addr" || fail "OLLAMA_HOST=$ollama_addr was not saved"
grep -qF "ollama POST /api/show" "$LOC_LOG" || fail "the Ollama test did not read the model's show record"

# ---- (f) a pre-0.4 LM Studio: its native listing is an error on a 200 ----
lm_page="$(local_page "$LOC_SESSION" "LM Studio" 1)" || fail "LM Studio's page did not reopen"
legacy_addr="127.0.0.1:$PORT_LEGACY"
type_text "$LOC_SESSION" "$legacy_addr"
sleep 0.2
keys "$LOC_SESSION" Enter
# Taken as a listing, the error object looks like a server with no models —
# which passes and saves as well, so the save proves nothing. Only the
# fallback request tells the two apart.
poll 15 stored_key LMSTUDIO_HOST "$legacy_addr" || fail "an LM Studio before 0.4 did not pass"
grep -qF "lmstudio-old GET /v1/models" "$LOC_LOG" ||
	fail "the older LM Studio was not listed through /v1/models (its error body read as no models?)"
legacy_view="$(pane "$LOC_SESSION")"
dump "an LM Studio before 0.4" "$legacy_view"
expect_lacks "$legacy_view" -F "no models to chat with" "the older LM Studio was confirmed as having no models"

# ---- (g) LM Studio's port entered as Ollama's is not an Ollama ----
lm_page="$(local_page "$LOC_SESSION" "Ollama" 2)" || fail "Ollama's page did not reopen"
type_text "$LOC_SESSION" "$live_addr"
sleep 0.2
keys "$LOC_SESSION" Enter
impostor="$(wait_pane 15 "$LOC_SESSION" -F "answered, but not as Ollama")" ||
	fail "LM Studio's port passed as an Ollama (its error object read as no models?)"
dump "LM Studio's port on Ollama's page" "$impostor"
stored_key OLLAMA_HOST "$ollama_addr" || fail "a server that is not Ollama replaced the saved OLLAMA_HOST"
tmux kill-session -t "$LOC_SESSION" 2>/dev/null

# ---- (h) the server goes away: advice in seconds, not an internet wait ----
# A saved selection on LM Studio's model (the trick from Phase 129) with its
# host pointed at the dead port; the process environment outranks the .env
# store, so the refused connect must surface as the test's sentence on the
# bounded retry — the offline wait would never end.
STOPPED_SESSION="${S}_local_stopped"
printf '{ "provider": "lmstudio", "model": "qwen/qwen3-8b" }\n' >"$SMOKE_CFG/config.json"
launch "$STOPPED_SESSION" 100 32 "env LMSTUDIO_HOST=$dead_addr $LOC_APP"
# The footer leads with the model's brand mark (docs/brand-icons.md): the qwen
# family wears ◉, so the `[lmstudio]` bracket is not what is painted. The
# model name is the stable part of the row.
wait_for 10 "$STOPPED_SESSION" -F "qwen3-8b" || fail "the session did not start on LM Studio's model"
submit "$STOPPED_SESSION" "hello"
stopped_page="$(wait_pane 30 "$STOPPED_SESSION" -F "is LM Studio's server running?")" ||
	fail "a stopped LM Studio was not reported (still waiting as if offline?)"
dump "a stopped LM Studio mid-session" "$stopped_page"
expect_has "$stopped_page" -F "Nothing is answering at $dead_addr" "the advice does not name the server"
expect_lacks "$stopped_page" -F "Waiting for internet" "a stopped local server was waited out as an outage"

# ---- (i) an exported variable overrides the save, and the notice says so ----
lm_page="$(local_page "$STOPPED_SESSION" "LM Studio" 1)" || fail "LM Studio's page did not open over the exported host"
dump "LM Studio's page, the host exported" "$lm_page"
expect_has "$lm_page" -F "❯ $dead_addr" "the field does not offer the exported address in force"
type_text "$STOPPED_SESSION" "$live_addr"
sleep 0.2
keys "$STOPPED_SESSION" Enter
overridden="$(wait_pane 15 "$STOPPED_SESSION" -F "which overrides it")" ||
	fail "a save the exported LMSTUDIO_HOST overrides was confirmed as if it would be used"
dump "a save the environment overrides" "$overridden"
expect_has "$overridden" -F "Saved — unset LMSTUDIO_HOST in your environment, which overrides it" \
	"the notice does not name the variable to unset"
expect_lacks "$overridden" -F "Connected to LM Studio" "the overridden save was confirmed"
stored_key LMSTUDIO_HOST "$live_addr" || fail "the overridden address was not saved for when the variable is unset"
tmux kill-session -t "$STOPPED_SESSION" 2>/dev/null

# ---- (j) a prompt past the loaded context: advice, not an empty reply ----
OVERFLOW_SESSION="${S}_local_overflow"
launch "$OVERFLOW_SESSION" 100 32 "env LMSTUDIO_HOST=127.0.0.1:$PORT_OVERFLOW $LOC_APP"
wait_for 10 "$OVERFLOW_SESSION" -F "qwen3-8b" || fail "the overflow session did not start on LM Studio's model"
submit "$OVERFLOW_SESSION" "hello"
overflow_page="$(wait_pane 15 "$OVERFLOW_SESSION" -F "context window too small")" ||
	fail "LM Studio's overflow frame was not surfaced (an empty reply?)"
dump "a prompt longer than LM Studio's loaded context" "$overflow_page"
expect_has "$overflow_page" -F "context-length 32768" "the advice does not say how to load the model larger"
grep -qF "lmstudio-overflow POST /v1/chat/completions" "$LOC_LOG" || fail "the turn never reached the stub"
tmux kill-session -t "$OVERFLOW_SESSION" 2>/dev/null

# ---- (k) llama.cpp takes the same local flow and OpenAI-compatible listing ----
LLAMA_SESSION="${S}_local_llama"
launch "$LLAMA_SESSION" 100 32 "env LMSTUDIO_HOST=127.0.0.1:$PORT_LIVE $LOC_APP"
lm_page="$(local_page "$LLAMA_SESSION" "llama.cpp" 0)" || fail "llama.cpp's page did not open"
expect_has "$lm_page" -F "❯ http://127.0.0.1:8080" "the field does not offer llama.cpp's own address"
llama_addr="127.0.0.1:$PORT_LLAMA"
type_text "$LLAMA_SESSION" "$llama_addr"
sleep 0.2
keys "$LLAMA_SESSION" Enter
wait_for 15 "$LLAMA_SESSION" -F "Connected to llama.cpp — 1 model" || fail "the llama.cpp stub did not pass"
stored_key LLAMACPP_HOST "$llama_addr" || fail "LLAMACPP_HOST=$llama_addr was not saved to .env"
grep -qF "llama.cpp GET /v1/models" "$LOC_LOG" || fail "the test did not read llama.cpp's listing"
submit "$LLAMA_SESSION" "/model"
model_picker="$(wait_pane 10 "$LLAMA_SESSION" -F "local-gguf")" || fail "/model did not list llama.cpp's model"
# With several configured servers the picker groups by provider heading
# instead of tagging rows. Filtering to this model restores the single-
# provider tag (docs/providers/llm.md), whatever order the servers answered in.
erase_chars "$LLAMA_SESSION" 32
type_text "$LLAMA_SESSION" "local-gguf"
model_picker="$(wait_pane 10 "$LLAMA_SESSION" -E "local-gguf +\[llamacpp\]")" || fail "the filtered model is not tagged with llama.cpp"
dump "llama.cpp's filtered model" "$model_picker"
expect_has "$model_picker" -E "local-gguf +\[llamacpp\]" "the model is not tagged with llama.cpp"
tmux kill-session -t "$LLAMA_SESSION" 2>/dev/null
note "Sign in with a local model tests and saves LM Studio, Ollama and llama.cpp addresses, and explains refusals, overrides and context overflow"
