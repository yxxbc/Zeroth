#!/usr/bin/env bash
# Phase 126 — the `/secrets` page and placeholder secrets

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Placeholder secrets, end to end (docs/state/secrets.md). The user stores a
# credential — name, value, context line — and the agent refers to it as
# `<secret:NAME>`; the raw value must never reach the screen, the rollout, or
# the model. The script walks the palette entry, the empty page, the add form
# (a human-typed name normalized to ROOT style, its placeholder previewed,
# the value pasted and masked one dot per character, the context line), the
# save and its toast, the on-disk file, a relaunch, `!` command expansion and
# redaction, a typo'd placeholder that must be refused, the value typed
# directly into commands/messages/[PROMPT], the Ctrl+D reminder, a real
# backend against a stub provider, the edit form (value not loaded), and a
# two-step delete. Across all of it, the value may never surface.
vault_sess="${S}_secrets"
SECRET_VALUE="s3cr3t-demo-value-42"
# Fingerprints via POSIX `cksum` (present on macOS and Linux; sha256sum is not
# guaranteed). Two different inputs are hashed so one command's output cannot
# accidentally satisfy the other, and an unexpanded placeholder matches none.
fingerprint() { printf '%s' "$1" | cksum | cut -d' ' -f1; }
VALUE_FP="$(fingerprint "$SECRET_VALUE")"
TYPED_FP="$(fingerprint "typed:$SECRET_VALUE")"
STORE_FILE="$SMOKE_CFG/secrets.json"

assert_no_leak() { # LABEL → screen capture with -400 scrollback must lack the value
	local screen
	screen="$(pane "$vault_sess" -S -400)"
	if printf '%s\n' "$screen" | grep -qF "$SECRET_VALUE"; then
		dump "value leaked: $1" "$screen"
		fail "the secret value is visible on screen ($1)"
	fi
}

# Pager pages of the current context view, once Home has moved to the top.
all_context_pages() { # SESSION
	local sess="$1" pages
	keys "$sess" Home
	sleep 0.5
	pages="$(pane "$sess")"
	for _ in 1 2 3 4; do
		keys "$sess" NPage
		sleep 0.4
		pages+=$'\n'"$(pane "$sess")"
	done
	printf '%s' "$pages"
}

launch "$vault_sess" 90 40
type_text "$vault_sess" "/secrets"
palette_frame="$(wait_pane 5 "$vault_sess" -F "Store credentials the agent uses but never sees")" ||
	fail "/secrets is absent from the slash palette"
dump "palette filtered to /secrets" "$palette_frame"
keys "$vault_sess" Enter
empty_page="$(wait_pane 5 "$vault_sess" -F "+ Add a secret")"
dump "the empty secrets page" "$empty_page"
while IFS= read -r wanted; do
	expect_has "$empty_page" -F "$wanted" "empty page lacks '$wanted'"
done <<'PAGE'
Secrets
Credentials the agent uses by placeholder
No secrets yet
❯ + Add a secret
enter add a secret
PAGE

# Add form: type a name the way a human would say it.
keys "$vault_sess" Enter
wait_for 5 "$vault_sess" -F "New secret" || fail "the add row did not open the form"
type_text "$vault_sess" "demo token"
name_form="$(wait_pane 5 "$vault_sess" -F "Use it as <secret:DEMO_TOKEN>")" ||
	fail "the typed name did not normalize or preview its placeholder"
dump "form with the name typed" "$name_form"
expect_has "$name_form" -F "DEMO_TOKEN" "the name was not normalized to DEMO_TOKEN"
keys "$vault_sess" Enter
# Paste (bracketed) the value: the field shows one bullet per character.
tmux set-buffer -b secret "$SECRET_VALUE"
tmux paste-buffer -p -b secret -t "$vault_sess"
bullet_mask="$(printf '%*s' "${#SECRET_VALUE}" '' | sed 's/ /•/g')"
value_form="$(wait_pane 5 "$vault_sess" -F "$bullet_mask")" ||
	fail "the pasted value is not masked one dot per character"
dump "form with the pasted value" "$value_form"
assert_no_leak "value field"
keys "$vault_sess" Enter
type_text "$vault_sess" "Demo token for the smoke test"
sleep "$SMOKE_TYPE_SETTLE"
keys "$vault_sess" Enter
saved_page="$(wait_pane 5 "$vault_sess" -F "<secret:DEMO_TOKEN>  ••••••••  Demo token for the smoke test")" ||
	fail "the saved secret is not listed with its fixed mask and context"
dump "list after saving" "$saved_page"
expect_has "$saved_page" -F "Saved <secret:DEMO_TOKEN>" "no save confirmation toast"
assert_no_leak "list"

# On disk: mode 0600, and this is the one place the value is allowed.
if [ ! -f "$STORE_FILE" ]; then
	fail "secrets.json was never written"
else
	expect_eq "$(smoke_file_mode "$STORE_FILE")" "600" "secrets.json is not owner-only"
	expect_file_has "$STORE_FILE" -F "\"name\": \"DEMO_TOKEN\"" "secrets.json is missing the name"
	expect_file_has "$STORE_FILE" -F "$SECRET_VALUE" "secrets.json is missing the value"
fi

# Relaunch: the row is still there.
keys "$vault_sess" Escape
sleep 0.3
keys "$vault_sess" C-c
wait_gone 5 "$vault_sess" || fail "the app did not exit"
launch "$vault_sess" 90 40
type_text "$vault_sess" "/secrets"
sleep "$SMOKE_TYPE_SETTLE"
keys "$vault_sess" Enter
after_relaunch="$(wait_pane 5 "$vault_sess" -F "<secret:DEMO_TOKEN>")" ||
	fail "the secret vanished across a relaunch"
dump "list after relaunch" "$after_relaunch"
keys "$vault_sess" Escape
wait_for 5 "$vault_sess" -E '^❯' || fail "Esc did not restore the composer"

# A `!` command: expansion happens for the shell, so only the real value
# fingerprints to VALUE_FP, and the echoed output is masked back.
submit "$vault_sess" "!printf '%s' '<secret:DEMO_TOKEN>' | cksum | cut -d' ' -f1"
hashed="$(wait_pane 10 "$vault_sess" -F "$VALUE_FP")" || fail "the placeholder did not expand in a ! command"
dump "! command fingerprinting the expanded value" "$hashed"
submit "$vault_sess" "!printf 'token=%s\\n' '<secret:DEMO_TOKEN>'"
echoed="$(wait_pane 10 "$vault_sess" -F "token=<secret:DEMO_TOKEN>")" || fail "the echoed value was not masked"
dump "! command echoing the value" "$echoed"
assert_no_leak "a ! command's output"

# A typo in the placeholder must run nothing: it would otherwise reach the
# shell as literal text. The refusal names the secrets that do exist.
submit "$vault_sess" "!printf 'ran-%s\\n' '<secret:DEMO_TOKN>'"
unknown="$(wait_pane 10 "$vault_sess" -F "Not run: <secret:DEMO_TOKN> is not a stored secret")" ||
	fail "a ! command with an unknown secret name was not refused"
dump "! command with a typo'd secret name" "$unknown"
expect_has "$unknown" -F "Stored: <secret:DEMO_TOKEN>" "the refusal did not list the stored secret"
if printf '%s\n' "$unknown" | grep -qF "ran-<secret:DEMO_TOKN>"; then
	fail "the refused command executed anyway"
fi

# A value typed literally where the placeholder belongs still runs as the
# value — only the typed text fingerprints to TYPED_FP — while the header is
# rewritten to the placeholder and a toast explains the rewrite.
HIDE_NOTICE="Hid the value of <secret:DEMO_TOKEN> from the agent"
submit "$vault_sess" "!printf 'typed:%s' '$SECRET_VALUE' | cksum | cut -d' ' -f1"
toast="$(wait_pane 3 "$vault_sess" -F "$HIDE_NOTICE")" || fail "no toast reported that a typed value was hidden"
dump "toast for a value typed into a ! command" "$toast"
typed_cmd="$(wait_pane 10 "$vault_sess" -F "$TYPED_FP")" ||
	fail "a ! command typed with the literal value did not receive it"
dump "! command typed with the literal value" "$typed_cmd"
expect_has "$typed_cmd" -F "! printf 'typed:%s' '<secret:DEMO_TOKEN>' | cksum | cut -d' ' -f1" \
	"the typed ! command is not displayed with the placeholder"
assert_no_leak "a ! command typed with the value"

# A message typed with the value must reach the bubble, rollout and ↑ recall
# as the placeholder. Wait for the previous toast to expire first so a stale
# one cannot stand in for this message's toast.
toast_expired() { ! pane_has "$vault_sess" -F "$HIDE_NOTICE"; }
poll 6 toast_expired || fail "the ! command's toast never went away"
submit "$vault_sess" "keep this one safe: $SECRET_VALUE"
wait_for 3 "$vault_sess" -F "$HIDE_NOTICE" || fail "no toast reported that a value typed into a message was hidden"
sent_turn="$(wait_summaries 30 "$vault_sess" 1 -S -400)" || fail "the turn after a literal-value message never settled"
dump "message typed with the literal value" "$sent_turn"
expect_has "$sent_turn" -F "❯ keep this one safe: <secret:DEMO_TOKEN>" \
	"the typed message did not reach the bubble as its placeholder"
assert_no_leak "message typed with the value"
grep -rqF "keep this one safe: <secret:DEMO_TOKEN>" "$SMOKE_SESSIONS" 2>/dev/null ||
	fail "the rollout does not contain the typed message with its placeholder"
if grep -rqF "$SECRET_VALUE" "$SMOKE_SESSIONS" 2>/dev/null; then
	fail "the rollout contains the literal value"
fi
composer_has_message() { # the composer is the bottom-most `❯` row
	[ "$(pane "$vault_sess" | grep '^❯' | tail -1)" = "❯ keep this one safe: <secret:DEMO_TOKEN>" ]
}
keys "$vault_sess" Up
poll 5 composer_has_message || fail "↑ did not recall the message with its placeholder"
dump "↑ recall of the message" "$(pane "$vault_sess")"
assert_no_leak "↑ recall"
keys "$vault_sess" C-c
wait_for 5 "$vault_sess" -E '^❯[[:space:]]*$' || fail "Ctrl+C did not clear the recalled draft"

# The [PROMPT] argument is typed text too: a launch given the literal value
# must open with a placeholder bubble under the same toast. Watch from the
# first frame, since the toast appears during boot.
prompt_sess="${vault_sess}_prompt"
launch -n "$prompt_sess" 90 40 "$APP 'keep the prompt safe: $SECRET_VALUE'"
prompt_toast="$(wait_pane 6 "$prompt_sess" -F "$HIDE_NOTICE")" || fail "no toast reported that a [PROMPT] value was hidden"
dump "toast for a [PROMPT] typed with the value" "$prompt_toast"
prompt_turn="$(wait_summaries 30 "$prompt_sess" 1 -S -200)" || fail "the [PROMPT] turn never settled"
dump "the turn started by a [PROMPT] containing the value" "$prompt_turn"
expect_has "$prompt_turn" -F "❯ keep the prompt safe: <secret:DEMO_TOKEN>" \
	"the [PROMPT] did not reach the bubble as its placeholder"
expect_lacks "$prompt_turn" -F "$SECRET_VALUE" "the [PROMPT]'s literal value is on screen"
tmux kill-session -t "$prompt_sess" 2>/dev/null

# The Ctrl+D reminder lists placeholder and context, never the value. Memory
# makes the reminder longer than a viewport, so page through it.
keys "$vault_sess" C-d
sleep 0.8
context="$(all_context_pages "$vault_sess")"
dump "the derived context" "$context"
expect_has "$context" -F "is one of the user's credentials" "the reminder has no secrets section"
expect_has "$context" -F "<secret:DEMO_TOKEN>: Demo token for the smoke test" "the reminder does not list the secret"
if printf '%s\n' "$context" | grep -qF "$SECRET_VALUE"; then
	fail "the derived context contains the literal value"
fi
keys "$vault_sess" q
wait_for 5 "$vault_sess" -E '^❯' || fail "the context view did not close"

# ---- real backend, stub provider ----
# A second launch drives the real backend and executor against a stub HTTP
# provider: secrets load from disk at startup, the reminder leads the first
# request, the store reaches the backend, the composer redactor handles the
# typed value, and the stub's log proves no request ever carried it. The model
# asks for a bash call with the placeholder: the permission prompt shows the
# placeholder, the command writes the real value to a file, the result cell
# masks it back. Then a call naming an unknown secret is refused before it can
# prompt or run, and the model is told which names exist.
live_sess="${vault_sess}_real"
workdir="$(work_dir secrets)"
stub_log="$SMOKE_TMP/stub.log"
out_path="$workdir/token.out"
wrong_marker="$workdir/wrong-ran"
stub_port="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"
python3 - "$stub_port" "$stub_log" "$out_path" "$wrong_marker" <<'PY' &
import json
import sys
from http.server import BaseHTTPRequestHandler, HTTPServer

port, log_path, out_file, marker = int(sys.argv[1]), sys.argv[2], sys.argv[3], sys.argv[4]
GOOD_CMD = "printf 'token=%s\\n' '<secret:DEMO_TOKEN>' | tee " + out_file
BAD_CMD = "touch " + marker + " && echo '<secret:DEMO_TOKN>'"


def sse_body(chunks):
    text = "".join("data: %s\n\n" % json.dumps(c) for c in chunks) + "data: [DONE]\n\n"
    return text.encode()


def message_text(msg):
    content = msg.get("content")
    if isinstance(content, list):
        return " ".join(p.get("text", "") for p in content if isinstance(p, dict))
    return content or ""


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        self.reply(b'{"object":"list","data":[{"id":"stub-model"}]}', "application/json")

    def do_POST(self):
        length = int(self.headers.get("content-length") or 0)
        raw = self.rfile.read(length).decode()
        with open(log_path, "a") as log_file:
            log_file.write(raw.replace("\n", " ") + "\n")
        messages = json.loads(raw).get("messages", [])
        if messages and messages[-1].get("role") == "tool":
            chunks = [
                {"choices": [{"delta": {"content": "Done."}}]},
                {"choices": [{"delta": {}, "finish_reason": "stop"}]},
            ]
        else:
            command = BAD_CMD if "wrong name" in message_text(messages[-1]) else GOOD_CMD
            call = {
                "index": 0,
                "id": "call_126_%d" % len(messages),
                "type": "function",
                "function": {
                    "name": "bash",
                    "arguments": json.dumps(
                        {"command": command, "description": "Use the demo token"}),
                },
            }
            chunks = [
                {"choices": [{"delta": {"tool_calls": [call]}}]},
                {"choices": [{"delta": {}, "finish_reason": "tool_calls"}]},
            ]
        self.reply(sse_body(chunks), "text/event-stream")

    def reply(self, payload, kind):
        self.send_response(200)
        self.send_header("content-type", kind)
        self.send_header("content-length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def log_message(self, *_args):
        pass


HTTPServer(("127.0.0.1", port), Handler).serve_forever()
PY
stub_pid=$!
smoke_on_exit kill "$stub_pid"
providers_file="$SMOKE_TMP/providers.toml"
cat >"$providers_file" <<EOF
[providers.stub]
name = "Stub"

[providers.stub.kwargs]
api_base = "http://127.0.0.1:$stub_port/v1"
EOF
# NO_PROXY keeps a local HTTP proxy out of loopback. This launch keeps a real
# input-history file so ↑ recall can prove the placeholder, not the value.
history_file="$SMOKE_TMP/history.jsonl"
live_app="env NO_PROXY=127.0.0.1 no_proxy=127.0.0.1 $CFG_ENV_NOHIST ZEROTH_HISTORY_FILE=$history_file ZEROTH_PROVIDERS_FILE=$providers_file ZEROTH_PROVIDER=stub ZEROTH_MODEL=stub-model STUB_API_KEY=stand-in $BIN_ABS"
launch -c "$workdir" "$live_sess" 100 40 "$live_app"
submit "$live_sess" "use the demo token, it is $SECRET_VALUE"
ask="$(wait_pane 15 "$live_sess" -F "Bash command")" || fail "the stub's bash call raised no permission prompt"
dump "the permission prompt" "$ask"
expect_has "$ask" -F "<secret:DEMO_TOKEN>" "the permission prompt lacks the placeholder"
expect_lacks "$ask" -F "$SECRET_VALUE" "the permission prompt shows the literal value"
head -1 "$stub_log" | grep -qF 'use the demo token, it is <secret:DEMO_TOKEN>' ||
	fail "the first request did not carry the message as its placeholder"
keys "$live_sess" Enter
done_pane="$(wait_settled 20 "$live_sess" -F "Done.")" || fail "the stub turn never settled"
dump "settled stub turn" "$done_pane"
expect_has "$done_pane" -F "token=<secret:DEMO_TOKEN>" "the result cell did not mask the output"
if ! grep -qx "token=$SECRET_VALUE" "$out_path" 2>/dev/null; then
	fail "the command did not receive the real value (got: $(cat "$out_path" 2>/dev/null))"
fi
request_count="$(wc -l <"$stub_log" 2>/dev/null || echo 0)"
[ "$request_count" -ge 2 ] || fail "the stub saw $request_count request(s); expected the tool round and its answer"
grep -qF 'token=<secret:DEMO_TOKEN>' "$stub_log" ||
	fail "the tool result the model read is not masked"
head -1 "$stub_log" | grep -qF '<secret:DEMO_TOKEN>: Demo token for the smoke test' ||
	fail "the first request's reminder does not name the stored secret"
grep -qF 'use the demo token, it is <secret:DEMO_TOKEN>' "$history_file" 2>/dev/null ||
	fail "the input history did not store the message with its placeholder"
if grep -qF "$SECRET_VALUE" "$history_file" 2>/dev/null; then
	fail "the input history stored the literal value"
fi

# Unknown placeholder: refused before the prompt, so the refusal appears
# immediately; a prompt would have left it hanging.
submit "$live_sess" "now try the wrong name"
denied="$(wait_settled 15 "$live_sess" -F "Not run: <secret:DEMO_TOKN> is not a stored secret")" ||
	fail "the call naming an unknown secret was not refused"
dump "the refused call" "$denied"
expect_lacks "$denied" -F "Bash command" "the refused call raised a permission prompt"
[ -e "$wrong_marker" ] && fail "the refused command ran"
grep -qF 'is not a stored secret. Stored: <secret:DEMO_TOKEN>.' "$stub_log" ||
	fail "the model was not told which secret names are stored"
if grep -qF "$SECRET_VALUE" "$stub_log"; then
	fail "a provider request carried the literal value"
fi

# Nowhere: transcript, scrollback, or rollout.
scrollback="$(pane "$live_sess" -S -500)"
expect_lacks "$scrollback" -F "$SECRET_VALUE" "the scrollback holds the literal value"
keys "$live_sess" C-o
transcript_view="$(wait_pane 5 "$live_sess" -F "Transcript")" || fail "Ctrl+O did not open the transcript"
dump "Ctrl+O transcript" "$transcript_view"
expect_lacks "$transcript_view" -F "$SECRET_VALUE" "the transcript holds the literal value"
keys "$live_sess" q
if grep -rqF "$SECRET_VALUE" "$SMOKE_SESSIONS" 2>/dev/null; then
	fail "the rollout recorded the literal value"
fi
tmux kill-session -t "$live_sess" 2>/dev/null

# Editing must not reload the value into the form.
type_text "$vault_sess" "/secrets"
sleep "$SMOKE_TYPE_SETTLE"
keys "$vault_sess" Enter
wait_for 5 "$vault_sess" -F "<secret:DEMO_TOKEN>" || fail "the secrets page did not reopen"
keys "$vault_sess" Enter
edit_form="$(wait_pane 5 "$vault_sess" -F "Edit <secret:DEMO_TOKEN>")" || fail "Enter on the row did not open the edit form"
dump "the edit form" "$edit_form"
expect_has "$edit_form" -F "leave empty to keep the current value" "the edit form loaded the value"
keys "$vault_sess" Escape
sleep 0.3

# Delete asks for confirmation.
keys "$vault_sess" d
confirm="$(wait_pane 5 "$vault_sess" -F "Delete <secret:DEMO_TOKEN>?")" || fail "d did not ask before deleting"
dump "the delete confirmation" "$confirm"
keys "$vault_sess" d
deleted="$(wait_pane 5 "$vault_sess" -F "No secrets yet")" || fail "the second d did not delete"
dump "the list after deletion" "$deleted"
expect_has "$deleted" -F "Deleted <secret:DEMO_TOKEN>" "no delete confirmation toast"
if grep -qF "DEMO_TOKEN" "$STORE_FILE" 2>/dev/null; then
	fail "the deleted secret is still present in secrets.json"
fi
assert_no_leak "the whole session"
keys "$vault_sess" Escape
tmux kill-session -t "$vault_sess" 2>/dev/null
