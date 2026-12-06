#!/usr/bin/env bash
# Phase 139 — the pickers on a short terminal

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Composer-replacing pickers on a terminal too short for their full page
# (docs/ui/view-flow.md, *A page that sheds rows before it flows*). Anchoring
# such a page to the bottom kept its tail — a description, a preview, the
# hint — and pushed the search line and highlighted row into scrollback, so
# the row Enter would act on was gone. Now each picker drops what its choices
# do not need and keeps its title, the search line, three rows between the
# ↑/↓ overflow slots, and the hint. /donate and /secrets keep their
# highlighted entry; the AskUserQuestion modal keeps its question
# (docs/tools/ask.md). Everything is driven on a 12-row pane. Where a catalog
# keeps growing, counts are matched loosely so a new feature does not break
# this phase instead of its own.
wide_sess="${S}_shortpages"

# Eight secrets for /secrets to window (docs/state/secrets.md).
python3 - "$SMOKE_CFG/secrets.json" <<'PY'
import json
import sys

secrets = [{"name": "SMOKE_%d" % i, "value": "smoke-value-%d" % i,
            "context": "Smoke secret %d" % i} for i in range(8)]
with open(sys.argv[1], "w", encoding="utf-8") as out:
    json.dump({"secrets": secrets}, out, indent=2)
PY
chmod 600 "$SMOKE_CFG/secrets.json"

# dump_pane LABEL SESSION [capture options] — echo the phase heading and the
# captured pane, so a failure log shows the frame under test.
dump_pane() {
	local label="$1" session="$2"
	shift 2
	dump "$label" "$(pane "$session" "$@")"
}

launch "$wide_sess" 90 12

# /settings: three settings between the slots, the highlighted one visible,
# no counter and no description.
submit "$wide_sess" "/settings"
settings_pane="$(wait_pane 5 "$wide_sess" -F "Enter/Space to change")"
dump_pane "/settings on 12 rows" "$wide_sess"
settings_pane="$(pane "$wide_sess")" # re-capture for the checks below
expect_has "$settings_pane" -E '^  ❯ *$' "/settings lost its search line on 12 rows"
expect_has "$settings_pane" -E '^  Settings *$' "/settings lost its title on 12 rows"
expect_has "$settings_pane" -E '^  → Hide thinking +' "/settings lost its highlighted row on 12 rows"
expect_has "$settings_pane" -E '^  ↓ [0-9]+ more below$' "/settings does not name the rows under its window"
expect_lacks "$settings_pane" -E '\([0-9]+/[0-9]+\)' "/settings still shows its counter on 12 rows"
expect_lacks "$settings_pane" -F "chain-of-thought" "/settings still shows its description on 12 rows"

# Scroll far past the window: the point is that the view follows the
# selection and that both overflow rows say what they hide — not that a
# particular catalog entry lands on a particular row. Twelve Downs is well
# clear of the top.
keys "$wide_sess" Down Down Down Down Down Down Down Down Down Down Down Down
sleep 0.4
settings_walk="$(pane "$wide_sess")"
dump_pane "/settings after twelve ↓" "$wide_sess"
settings_walk="$(pane "$wide_sess")"
expect_has "$settings_walk" -E '^  → ' "the /settings window lost its highlighted row after scrolling"
expect_has "$settings_walk" -E '^  ↑ [0-9]+ more above$' "/settings does not name the rows over its window"
expect_has "$settings_walk" -E '^  ↓ [0-9]+ more below$' "/settings lost the row naming what is under its window"
keys "$wide_sess" Escape
sleep 0.4
expect_has "$(pane "$wide_sess")" -F "dummy_model_name" "Esc did not close /settings back to the composer"

# /spinner: beside the list its full page is fifteen rows, so on 12 the live
# preview goes and three styles remain between the slots.
submit "$wide_sess" "/spinner"
spinner_pane="$(wait_pane 5 "$wide_sess" -F "Enter to choose")"
dump_pane "/spinner on 12 rows" "$wide_sess"
spinner_pane="$(pane "$wide_sess")"
expect_has "$spinner_pane" -E '^  ❯ *$' "/spinner lost its search line on 12 rows"
expect_has "$spinner_pane" -E '^  → gravity' "/spinner lost its highlighted row on 12 rows"
expect_has "$spinner_pane" -E '^  ↓ [0-9]+ more below$' "/spinner does not name the rows under its window"
expect_lacks "$spinner_pane" -F "Working" "/spinner still shows its live preview on 12 rows"
keys "$wide_sess" Escape
sleep 0.4
expect_has "$(pane "$wide_sess")" -F "dummy_model_name" "Esc did not close /spinner back to the composer"

# /login's API-key list: the counter and the where-keys-are-saved note yield.
submit "$wide_sess" "/login"
wait_pane 5 "$wide_sess" -F "Sign in with an API key" >/dev/null
keys "$wide_sess" Down Enter
login_pane="$(wait_pane 5 "$wide_sess" -F "esc back")"
dump_pane "/login's provider list on 12 rows" "$wide_sess"
login_pane="$(pane "$wide_sess")"
expect_has "$login_pane" -E '^  ❯ *$' "/login lost its filter line on 12 rows"
expect_has "$login_pane" -E '^  → .+ · (✔|◯) ' "/login lost its highlighted provider on 12 rows"
# The provider list is paginated: the footer reports a page number, not
# "N more rows".
expect_has "$login_pane" -E '^ *\([0-9]+/[0-9]+\)$' "/login does not name the page it is on"
expect_lacks "$login_pane" -F "Keys are saved to" "/login still shows its note on 12 rows"
# One Esc goes back to the sign-in fork, another closes it — sent separately,
# because two ESC bytes in one write read as a single Alt+Esc.
keys "$wide_sess" Escape
wait_pane 5 "$wide_sess" -F "Sign in with an API key" >/dev/null
keys "$wide_sess" Escape
wait_pane 5 "$wide_sess" -F "dummy_model_name" >/dev/null ||
	fail "Esc did not close /login back to the composer"

# /donate: only the highlighted address, its numbered label directly under
# the top rule, above the caution and hint — no overflow rows, which would
# leave the first address hugging a blank rule (docs/ui/donate.md).
submit "$wide_sess" "/donate"
donate_pane="$(wait_pane 5 "$wide_sess" -F "enter/c copy address")"
dump_pane "/donate on 12 rows" "$wide_sess"
donate_pane="$(pane "$wide_sess")"
expect_has "$donate_pane" -E '^  ❯ 1\. XKO' "/donate lost its highlighted label on 12 rows"
expect_has "$donate_pane" -F "Network: X Layer" "/donate lost the highlighted address's networks on 12 rows"
expect_lacks "$donate_pane" -F " more below" "/donate still counts the other addresses on 12 rows"
expect_has "$donate_pane" -F "cannot be recovered" "/donate lost its caution on 12 rows"
expect_lacks "$donate_pane" -F "Support" "/donate still shows its title on 12 rows"
keys "$wide_sess" Escape
sleep 0.4
expect_has "$(pane "$wide_sess")" -F "dummy_model_name" "Esc did not close /donate back to the composer"

# /secrets: eight secrets on 12 rows — three between the slots under the
# title and blurb, masks still aligned (docs/state/secrets.md).
submit "$wide_sess" "/secrets"
secrets_pane="$(wait_pane 5 "$wide_sess" -F "c copy placeholder")"
dump_pane "/secrets on 12 rows" "$wide_sess"
secrets_pane="$(pane "$wide_sess")"
expect_has "$secrets_pane" -E '^  ❯ <secret:SMOKE_0> ' "/secrets lost its highlighted secret on 12 rows"
expect_has "$secrets_pane" -F "<secret:SMOKE_2>  ••••••••  Smoke secret 2" "/secrets lost its mask column on 12 rows"
expect_has "$secrets_pane" -E '^  ↓ 6 more below$' "/secrets does not count the secrets under its window"
expect_has "$secrets_pane" -E '^  Secrets$' "/secrets lost its title on 12 rows"
expect_lacks "$secrets_pane" -F "<secret:SMOKE_3>" "/secrets shows more than its window on 12 rows"
keys "$wide_sess" Down Down Down Down Down
sleep 0.4
secrets_walk="$(pane "$wide_sess")"
dump_pane "/secrets after five ↓" "$wide_sess"
secrets_walk="$(pane "$wide_sess")"
expect_has "$secrets_walk" -E '^  ❯ <secret:SMOKE_5>' "the /secrets window did not follow the selection"
expect_has "$secrets_walk" -E '^  ↑ 4 more above$' "/secrets does not count the secrets over its window"
expect_has "$secrets_walk" -E '^  ↓ 2 more below$' "/secrets lost the row counting the secrets under its window"
keys "$wide_sess" Escape
sleep 0.4
expect_has "$(pane "$wide_sess")" -F "dummy_model_name" "Esc did not close /secrets back to the composer"

# The AskUserQuestion modal (docs/tools/ask.md): the coffee question drops its
# descriptions and two of its five rows, keeping the chip strip (the last
# thing to yield), the question, the highlighted option and the hint.
submit "$wide_sess" "ask me some questions"
ask_pane="$(wait_pane 10 "$wide_sess" -F "What's your favorite way to drink coffee?")" ||
	fail "the dummy's ask modal never opened"
dump_pane "the ask modal on 12 rows" "$wide_sess"
ask_pane="$(pane "$wide_sess")"
expect_has "$ask_pane" -E '^ ❯ 1\. Black' "the ask modal lost its highlighted option on 12 rows"
expect_has "$ask_pane" -E '^ ↓ 2 more below$' "the ask modal does not count the rows under its window"
expect_has "$ask_pane" -F "Esc to cancel" "the ask modal lost its hint on 12 rows"
expect_has "$ask_pane" -F "Coffee style" "the ask modal lost its chip strip on 12 rows"
expect_lacks "$ask_pane" -F "No milk" "the ask modal still shows its descriptions on 12 rows"

# The preview question: the notes line yields and the panel is cut to the
# options' height, so the question and every option remain on screen.
keys "$wide_sess" Tab
sleep 0.3
keys "$wide_sess" Tab
preview_pane="$(wait_pane 5 "$wide_sess" -F "Which code style do you prefer")" ||
	fail "Tab did not reach the preview question"
dump_pane "the ask modal's preview page on 12 rows" "$wide_sess"
preview_pane="$(pane "$wide_sess")"
expect_has "$preview_pane" -E '^ ❯ 1\. Arrow function' "the preview page lost its highlighted option on 12 rows"
expect_has "$preview_pane" -F "3. One-liner" "the preview page lost an option on 12 rows"
expect_has "$preview_pane" -F "const greet = (name) => {" "the preview page lost its panel on 12 rows"
expect_has "$preview_pane" -F "n to add notes" "the preview page's hint no longer offers notes"
expect_lacks "$preview_pane" -F "Notes: press n" "the preview page still shows its notes line on 12 rows"
keys "$wide_sess" Escape
wait_pane 10 "$wide_sess" -S -60 -- -F "User declined to answer questions" >/dev/null ||
	fail "Esc did not decline the questions"
tmux kill-session -t "$wide_sess" 2>/dev/null

# The search-line pickers on 7 rows (docs/ui/view-flow.md, *Below the compact
# page*). Bottom-anchoring the compact page pushed its search line — and the
# caret clamped onto a list row — into scrollback, then the highlighted row.
# Now the page drops its ↑/↓ rows, its rules and list rows instead, leaving
# the search line on screen with the caret on it, the highlighted row beneath,
# the hint under that. On seven rows both rules still fit because the frame
# pads neither: the search line sits directly under the top rule.
for skill in alpha beta; do
	mkdir -p "$SMOKE_SKILLS/$skill"
	printf -- '---\nname: %s\ndescription: The %s skill.\n---\nBody.\n' "$skill" "$skill" >"$SMOKE_SKILLS/$skill/SKILL.md"
done

tiny_sess="${S}_tiny"
launch "$tiny_sess" 90 7

# caret_on_search_line LABEL CONTENT QUERY — the caret must sit on the search
# line (on row `row - 1` of the terminal, x after the prompt plus the query).
caret_on_search_line() {
	local label="$1" content="$2" query="$3" row caret
	row="$(grep -n -x -F "  ❯${query:+ $query}" <<<"$content" | head -1 | cut -d: -f1)"
	if [ -z "$row" ]; then
		fail "$label: the search line is not on screen"
		return
	fi
	caret="$(tmux display-message -p -t "$tiny_sess" '#{cursor_x},#{cursor_y}')"
	expect_eq "$caret" "$((4 + ${#query})),$((row - 1))" "$label: the caret is not on the search line"
}

# close_picker LABEL — Esc back to the composer.
close_picker() {
	keys "$tiny_sess" Escape
	wait_pane 5 "$tiny_sess" -F "dummy_model_name" >/dev/null ||
		fail "Esc did not close $1 back to the composer"
}

submit "$tiny_sess" "/theme"
wait_pane 5 "$tiny_sess" -F "Enter to choose" >/dev/null
keys "$tiny_sess" Down Down Down Down Down
theme_pane="$(wait_pane 5 "$tiny_sess" -E '^  → dracula')"
dump_pane "/theme on 7 rows" "$tiny_sess"
theme_pane="$(pane "$tiny_sess")"
expect_has "$(head -1 <<<"$theme_pane")" -F "──────────" "/theme on 7 rows lost its top rule"
expect_eq "$(sed -n 2p <<<"$theme_pane")" "  ❯" "/theme on 7 rows does not put its search line under the rule"
expect_has "$theme_pane" -E '^    onedark ' "/theme on 7 rows lost the theme above the highlighted one"
expect_has "$theme_pane" -E '^    nord ' "/theme on 7 rows lost the theme below the highlighted one"
expect_has "$theme_pane" -F "↑/↓ to navigate" "/theme on 7 rows lost its hint"
caret_on_search_line "/theme on 7 rows" "$theme_pane" ""
# What was typed survives over a search that matches nothing.
type_text "$tiny_sess" "zzz"
nomatch_pane="$(wait_pane 5 "$tiny_sess" -F "No matching themes")"
dump_pane "/theme matching nothing on 7 rows" "$tiny_sess"
nomatch_pane="$(pane "$tiny_sess")"
caret_on_search_line "/theme matching nothing on 7 rows" "$nomatch_pane" "zzz"
keys "$tiny_sess" Escape # clears the search
sleep 0.3
close_picker /theme

# Picker, highlighted row, hint: one table drives the three search-line
# pickers, and each gets its caret check and a clean close.
for spec in "/settings:→ Hide thinking:Enter/Space to change" \
	"/spinner:→ gravity:Enter to choose" "/skills:→ alpha:Space to toggle"; do
	cmd="${spec%%:*}"
	rest="${spec#*:}"
	row="${rest%%:*}"
	hint="${rest#*:}"
	submit "$tiny_sess" "$cmd"
	picker_pane="$(wait_pane 5 "$tiny_sess" -F "$hint")"
	dump_pane "$cmd on 7 rows" "$tiny_sess"
	picker_pane="$(pane "$tiny_sess")"
	expect_has "$picker_pane" -F "$row" "$cmd on 7 rows lost its highlighted row"
	caret_on_search_line "$cmd on 7 rows" "$picker_pane" ""
	close_picker "$cmd"
done

# /login's root has no search line — its three rows are a question — so on 7
# rows its gaps yield while its title, every way in and the hint stay.
submit "$tiny_sess" "/login"
login_root="$(wait_pane 5 "$tiny_sess" -F "Sign in with an API key")"
dump_pane "/login on 7 rows" "$tiny_sess"
login_root="$(pane "$tiny_sess")"
expect_eq "$(sed -n 2p <<<"$login_root")" "  Select login method" "/login on 7 rows does not put its title under the rule"
expect_has "$login_root" -E '^  → Sign in with an API key$' "/login on 7 rows lost its highlighted row"
expect_has "$login_root" -E '^    Sign in with a local model$' "/login on 7 rows lost a way in"
expect_has "$login_root" -F "escape/ctrl+c cancel" "/login on 7 rows lost its hint"
keys "$tiny_sess" Down Enter
login_providers="$(wait_pane 5 "$tiny_sess" -F "esc back")"
dump_pane "/login's provider list on 7 rows" "$tiny_sess"
login_providers="$(pane "$tiny_sess")"
expect_eq "$(sed -n 2p <<<"$login_providers")" "  ❯" "/login's provider list on 7 rows does not put its filter line under the rule"
expect_has "$login_providers" -E '^  → .+ · (✔|◯) ' "/login's provider list on 7 rows lost its highlighted provider"
caret_on_search_line "/login's provider list on 7 rows" "$login_providers" ""
keys "$tiny_sess" Escape
wait_pane 5 "$tiny_sess" -F "Sign in with an API key" >/dev/null
close_picker /login
tmux kill-session -t "$tiny_sess" 2>/dev/null

# /model: a stub provider offers twelve models, and the compact page keeps
# three of them, the search line, and the highlighted model's name line.
model_port="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"
python3 - "$model_port" <<'PY' &
import json
import sys
from http.server import BaseHTTPRequestHandler, HTTPServer

models = [{"id": "stub/model-%02d" % i, "name": "Stub: Model %d" % i}
          for i in range(12)]


class Stub(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path.startswith("/v1/models"):
            data = json.dumps({"data": models}).encode()
            self.send_response(200)
            self.send_header("content-type", "application/json")
            self.send_header("content-length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)
        else:
            self.send_response(404)
            self.end_headers()

    def log_message(self, *_args):
        pass


HTTPServer(("127.0.0.1", int(sys.argv[1])), Stub).serve_forever()
PY
model_stub=$!
smoke_on_exit kill "$model_stub"

# model_server_up — the stub accepts connections.
model_server_up() {
	python3 -c "import socket, sys; s = socket.socket(); s.settimeout(0.2); sys.exit(0 if s.connect_ex(('127.0.0.1', $model_port)) == 0 else 1)" 2>/dev/null
}
poll 3 model_server_up

model_providers="$SMOKE_TMP/providers.toml"
cat >"$model_providers" <<TOML
[providers.stub]
name = "Stub"
api_key_env = "STUB_API_KEY"

[providers.stub.kwargs]
api_base = "http://127.0.0.1:$model_port/v1"
TOML

launch "$wide_sess" 90 12 "env NO_PROXY=127.0.0.1 no_proxy=127.0.0.1 ZEROTH_PROVIDERS_FILE=$model_providers STUB_API_KEY=smoke-138 $APP"
submit "$wide_sess" "/model"
model_pane="$(wait_pane 10 "$wide_sess" -F "stub/model-01")"
dump_pane "/model on 12 rows" "$wide_sess"
model_pane="$(pane "$wide_sess")"
expect_has "$model_pane" -E '^  ❯ *$' "/model lost its search line on 12 rows"
expect_has "$model_pane" -E '^  Select model *$' "/model lost its title on 12 rows"
expect_has "$model_pane" -E '^  → stub/model-00 \[stub\]' "/model lost its highlighted model on 12 rows"
expect_has "$model_pane" -E '^  ↓ 9 more below$' "/model does not name the models under its window"
expect_has "$model_pane" -F "Stub: Model 0" "/model's compact page lost the highlighted model's name"
expect_lacks "$model_pane" -E '\([0-9]+/[0-9]+\)' "/model still shows its counter on 12 rows"
keys "$wide_sess" Escape
sleep 0.4
tmux kill-session -t "$wide_sess" 2>/dev/null

# …and on 7 rows the search line sits under the top rule, the name line in
# the hint's place.
launch "$wide_sess" 90 7 "env NO_PROXY=127.0.0.1 no_proxy=127.0.0.1 ZEROTH_PROVIDERS_FILE=$model_providers STUB_API_KEY=smoke-138 $APP"
submit "$wide_sess" "/model"
model_tiny="$(wait_pane 10 "$wide_sess" -F "stub/model-01")"
dump_pane "/model on 7 rows" "$wide_sess"
model_tiny="$(pane "$wide_sess")"
expect_eq "$(sed -n 2p <<<"$model_tiny")" "  ❯" "/model on 7 rows does not put its search line under the rule"
expect_has "$model_tiny" -E '^  → stub/model-00 \[stub\]' "/model on 7 rows lost its highlighted model"
expect_has "$model_tiny" -F "Stub: Model 0" "/model on 7 rows lost the highlighted model's name"
expect_eq "$(tmux display-message -p -t "$wide_sess" '#{cursor_x},#{cursor_y}')" "4,1" "/model on 7 rows: the caret is not on the search line"
keys "$wide_sess" Escape
sleep 0.4
tmux kill-session -t "$wide_sess" 2>/dev/null
