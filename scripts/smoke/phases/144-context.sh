#!/usr/bin/env bash
# Phase 144 — the `/context` page: what fills the context window

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# docs/architecture/context-usage.md defines /context: a read-only page that
# takes the composer's place and accounts for the window category by category
# (system prompt, built-in tool schemas, the project's AGENTS.md, the skills
# and agent-type listings, the conversation), followed by free space, the
# auto-compact reserve, and the provider's reported usage (in/out tokens and
# the cache-hit share).
#
# The backend here is a local OpenAI-compatible stub: one model with a 200k
# window, and every reply carries a usage frame — no cached prompt tokens on
# the first request, 86% from cache on the next. A skill, a project guide and
# the built-in agent types are planted so each category has content.
#   (a) the palette offers /context, and it opens before any turn: every
#       legend row, free space and the reserve, the largest slice selected
#       with its breakdown beside it, and usage still empty;
#   (b) ↓ walks the rows and each selection's breakdown names its costs;
#   (c) Ctrl+D shows the raw context above the page, Esc returns to the page,
#       and a second Esc closes it to the composer and footer;
#   (d) with two turns done, the usage rows show the last request's tokens,
#       the provider's cache share and the running session total; Ctrl+O over
#       the page returns to it on Esc (no rewind armed); a 9-row pane windows
#       the legend around its highlight without flowing; a long third reply
#       grows the conversation's run on the bar (its cells in the accent,
#       counted from raw SGR bytes) to its own share of the window, no matter
#       how many slivers precede it; and /clear drops the last-request row
#       while the since-launch total remains;
# then against the offline dummy:
#   (e) /context opens during a turn with the status line above it, and the
#       page re-counts as the turn streams beneath.
SESS144="${S}_context"
CTX_PORT="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"

python3 - "$CTX_PORT" <<'PY' &
import json, sys
from http.server import BaseHTTPRequestHandler, HTTPServer

port = int(sys.argv[1])
state = {"calls": 0}

LONG_REPLY = "The context window fills as the conversation grows. " * 700

class Stub(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path.startswith("/v1/models"):
            doc = json.dumps({"data": [{"id": "stub-model", "context_length": 200000}]}).encode()
            self.send_response(200)
            self.send_header("content-type", "application/json")
            self.send_header("content-length", str(len(doc)))
            self.end_headers()
            self.wfile.write(doc)
        else:
            self.send_response(404)
            self.end_headers()

    def do_POST(self):
        raw = self.rfile.read(int(self.headers.get("content-length") or 0))
        state["calls"] += 1
        prompt = max(1, len(raw) // 4)
        cached = 0 if state["calls"] == 1 else int(prompt * 0.86)
        text = LONG_REPLY if b"a long answer please" in raw else "A short reply from the stub."
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.end_headers()
        frames = [
            {"choices": [{"index": 0, "delta": {"content": text}}]},
            {"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]},
            {"choices": [], "usage": {"prompt_tokens": prompt, "completion_tokens": 42,
                                      "prompt_tokens_details": {"cached_tokens": cached}}},
        ]
        for frame in frames:
            self.wfile.write(f"data: {json.dumps(frame)}\n\n".encode())
        self.wfile.write(b"data: [DONE]\n\n")

    def log_message(self, *_args):
        pass

HTTPServer(("127.0.0.1", port), Stub).serve_forever()
PY
CTX_STUB=$!
smoke_on_exit kill "$CTX_STUB"

# Wait for the stub to accept connections (~3s at most).
for _ in $(seq 1 30); do
	if python3 -c "import socket, sys; s = socket.socket(); s.settimeout(0.2); sys.exit(0 if s.connect_ex(('127.0.0.1', $CTX_PORT)) == 0 else 1)" 2>/dev/null; then
		break
	fi
	sleep 0.1
done

CTX_PROVIDERS="$SMOKE_TMP/providers.toml"
cat >"$CTX_PROVIDERS" <<TOML
[providers.stub]
name = "Stub"

[providers.stub.kwargs]
api_base = "http://127.0.0.1:$CTX_PORT/v1"
TOML

# One entry per category: a skill under the suite's (otherwise empty) skills
# root, and an AGENTS.md in the working directory. The suite disables project
# docs, so this launch turns them back on.
mkdir -p "$SMOKE_SKILLS/haiku-writer"
cat >"$SMOKE_SKILLS/haiku-writer/SKILL.md" <<'SKILL'
---
name: haiku-writer
description: Write a haiku about the code you just changed.
---
Write three lines of five, seven and five syllables.
SKILL
CTX_DIR="$(work_dir ctx)"
printf '# Contributor guide\n\nRun the tests before every commit.\n' >"$CTX_DIR/AGENTS.md"
CTX_APP="env NO_PROXY=127.0.0.1 no_proxy=127.0.0.1 $CFG_ENV_NOHIST ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS ZEROTH_PROJECT_DOC_MAX_BYTES=32768 ZEROTH_PROVIDERS_FILE=$CTX_PROVIDERS ZEROTH_PROVIDER=stub ZEROTH_MODEL=stub-model STUB_API_KEY=smoke-144 $BIN_ABS"

# select_row SESSION LABEL — press ↓ (at most 11 times) until LABEL's legend
# row is highlighted (its detail heading reads `LABEL · …`), and print the
# page. Returns 1 when the row never came up, still printing the page.
select_row() {
	local step
	for step in 1 2 3 4 5 6 7 8 9 10 11; do
		if pane_has "$1" -F "❯ ■ $2 "; then
			pane "$1"
			return 0
		fi
		keys "$1" Down
		sleep 0.2
	done
	pane "$1"
	return 1
}

# legend_tokens PAGE LABEL — the count on LABEL's legend row ("37", "3.2k").
legend_tokens() {
	sed -nE "s/.*$2 +([0-9.]+k?).*/\1/p" <<<"$1" | head -n 1
}

# accent_cells SESSION R;G;B — count the `█` cells the window bar paints in
# that truecolour, reading the raw SGR bytes from `capture-pane -e`. One
# category's run is exactly the run painted in its colour.
accent_cells() {
	tmux capture-pane -t "$1" -p -e | python3 -c '
import re, sys

want = sys.argv[1]
ESCAPE = re.compile(r"\x1b\[([0-9;]*)m")


def pixels(line):
    """Count █ characters drawn while the foreground is `want`."""
    fg, total, pos = None, 0, 0
    while pos < len(line):
        m = ESCAPE.match(line, pos)
        if m:
            fields, k = m.group(1).split(";"), 0
            while k < len(fields):
                if fields[k] == "38" and fields[k + 1:k + 2] == ["2"]:
                    fg = ";".join(fields[k + 2:k + 5])
                    k += 5
                elif fields[k] == "38" and fields[k + 1:k + 2] == ["5"]:
                    fg = None
                    k += 3
                else:
                    if fields[k] in ("", "0", "39"):
                        fg = None
                    k += 1
            pos = m.end()
            continue
        nxt = line.find("\x1b", pos)
        if nxt < 0:
            nxt = len(line)
        if fg == want:
            total += line.count("█", pos, nxt)
        pos = nxt
    return total


for raw in sys.stdin:
    plain = re.sub(r"\x1b\[[0-9;]*m", "", raw).strip()
    if len(plain) < 10 or set(plain) - set("█░╱"):
        continue
    print(pixels(raw))
    break
' "$2"
}

# ---- (a) the palette lists /context, and it opens before any turn ----
launch -c "$CTX_DIR" "$SESS144" 110 40 "$CTX_APP"
wait_for 10 "$SESS144" -F "stub-model · ~/ctx" || fail "the stub provider's model never reached the footer"

type_text "$SESS144" "/cont"
palette="$(wait_pane 5 "$SESS144" -F "Show what fills the context window")" ||
	fail "/context is missing from the slash-command palette"
dump "the palette filtered to /cont" "$palette"
keys "$SESS144" Enter

opening="$(wait_pane 5 "$SESS144" -F "Context usage")" || fail "/context did not open the page"
dump "the page before any turn" "$opening"
expect_has "$opening" -E "stub-model · ≈[0-9.]+k? of 200k tokens" \
	"the page's subtitle does not name the model, the estimate and the 200k window"

for legend_row in "System prompt" "System tools" "Project docs" "Skills" "Agent types" "Messages" \
	"Free space" "Auto-compact"; do
	expect_has "$opening" -E "[■□╱] $legend_row +[0-9.]+k? +[<0-9.]+%" \
		"the legend has no '$legend_row' row with tokens and a share"
done
expect_has "$opening" -E "Auto-compact +20k +10\.0%" \
	"the auto-compact reserve is not the last 10% of the window"

# The biggest slice is the one selected on open, with its parts on the right.
expect_has "$opening" -E "❯ ■ System tools" "the largest slice (the tool schemas) did not open selected"
expect_has "$opening" -E "System tools · [0-9]+ tools" "the selected slice's detail heading is missing"
expect_has "$opening" -E "bash +[0-9.]+k?" "the tool detail does not list bash's schema cost"
expect_has "$opening" -F "Last request" "the usage rows are missing"
expect_has "$opening" -F "no usage reported yet" "the usage rows claim a request before any was made"
expect_lacks "$opening" -F "stub-model · ~/ctx" "the footer is still showing under the page"

# ---- (b) ↓ walks the rows, each selection's parts beside it ----
if page="$(select_row "$SESS144" "Project docs")"; then
	expect_has "$page" -F "Project docs · 1 file" "the project-docs detail does not count AGENTS.md"
	expect_has "$page" -E "AGENTS\.md +[0-9]+" "the project-docs detail does not name AGENTS.md"
else
	fail "↓ never selected the Project docs row"
fi
if page="$(select_row "$SESS144" "Skills")"; then
	expect_has "$page" -F "Skills · 1 skill" "the skills detail does not count the planted skill"
	expect_has "$page" -E "haiku-writer +[0-9]+" "the skills detail does not name the planted skill"
else
	fail "↓ never selected the Skills row"
fi
if page="$(select_row "$SESS144" "Agent types")"; then
	dump "the agent-types detail" "$page"
	expect_has "$page" -E "general-purpose +[0-9]+" "the agent-types detail does not list general-purpose"
else
	fail "↓ never selected the Agent types row"
fi

# ---- (c) Ctrl+D over the page and back; Esc closes it ----
keys "$SESS144" C-d
raw="$(wait_pane 5 "$SESS144" -F "C O N T E X T")" || fail "Ctrl+D did not open the raw context over the page"
keys "$SESS144" Escape
page_back="$(wait_pane 5 "$SESS144" -F "Context usage")" || fail "Esc from Ctrl+D did not come back to the page"
dump "back from Ctrl+D" "$page_back"

keys "$SESS144" Escape
closed="$(wait_pane 5 "$SESS144" -F "stub-model · ~/ctx")" || fail "Esc did not close the page back to the composer"
dump "the page closed" "$closed"
expect_lacks "$closed" -F "Context usage" "the page is still on screen after Esc"

# ---- (d) two turns: tokens in/out, the cache hit and the running total ----
submit "$SESS144" "first question"
wait_summaries 20 "$SESS144" 1 -S -200 >/dev/null || fail "the first turn against the stub never settled"
submit "$SESS144" "second question"
wait_summaries 20 "$SESS144" 2 -S -200 >/dev/null || fail "the second turn against the stub never settled"

submit "$SESS144" "/context"
usage="$(wait_pane 5 "$SESS144" -F "Since launch")" || fail "the reopened page has no Since launch row"
dump "the page after two turns" "$usage"
expect_has "$usage" -E "Last request +[0-9.]+k? in · 42 out" "the last request's tokens in/out are missing"
expect_has "$usage" -E "Cache hit +[█░]+ +86%" "the cache-hit meter does not show the provider's 86%"
expect_has "$usage" -E "Since launch +2 requests · [0-9.]+k? in · 84 out" "the running total does not add both requests"
expect_lacks "$usage" -F "no usage reported yet" "the usage rows still read as empty after two requests"
expect_has "$usage" -E "■ Messages +[0-9.]+k?" "the Messages row is missing after two turns"

# An overlay above the page is a look, not a rewind: with user messages
# present, Esc must come back to the page rather than arm Esc-Esc.
keys "$SESS144" C-o
wait_for 5 "$SESS144" -F "Transcript" || fail "Ctrl+O did not open the transcript over the page"
keys "$SESS144" Escape
looked="$(wait_pane 5 "$SESS144" -F "Context usage")" ||
	fail "Esc from the transcript over the page did not come back to it (a rewind began?)"
dump "back from Ctrl+O" "$looked"

# On a pane too short for the full legend, the list scrolls around the
# highlight while the title row and the hint stay put — nothing flows into
# scrollback.
tmux resize-window -t "$SESS144" -x 110 -y 9
short="$(wait_pane 5 "$SESS144" -E "[↑↓] [0-9]+ more (above|below)")" ||
	fail "a 9-row pane did not window the legend"
dump "the page on a 9-row pane" "$short"
expect_has "$short" -E "Context usage · ≈[0-9.]+k? of 200k tokens" "the short page lost its title row"
expect_has "$short" -E "❯ (■|□|╱) " "the short page lost its highlighted row"
expect_has "$short" -F "↑↓ select" "the short page lost its hint"

tmux resize-window -t "$SESS144" -x 110 -y 40
wait_for 5 "$SESS144" -F "Since launch" || fail "the page did not grow back with the pane"
keys "$SESS144" Escape
wait_for 5 "$SESS144" -F "stub-model · ~/ctx" || fail "Esc did not close the reopened page"

# The bar reflects the conversation: a long reply must expand the Messages
# run — its cells in Zeroth's sky accent — to its fair share of the 200k
# window across the 106-cell bar. The small slices ahead of it (system
# prompt, project doc, listings) each take one visible cell from free space;
# previously the conversation paid for all of them and ended up cells short.
submit "$SESS144" "a long answer please"
# The page is an overlay over the whole screen in the one mode the program
# ships, so the turn's summary is not on screen to wait for: the settle signal
# is the status line clearing. The summary itself is asserted after Esc.
turn_over() { ! pane_has "$SESS144" -F "esc to interrupt"; }
poll 30 turn_over || fail "the long answer from the stub never settled"

submit "$SESS144" "/context"
long_page="$(wait_pane 5 "$SESS144" -F "Since launch")" || fail "/context did not reopen after the long answer"
dump "the page after a long answer" "$long_page"
msg_tokens="$(legend_tokens "$long_page" "Messages")"
want_cells="$(awk -v t="$msg_tokens" 'BEGIN {
	n = t + 0; if (t ~ /k$/) n *= 1000
	c = int(n * 106 / 200000 + 0.5); if (c < 1) c = 1; print c }')"
got_cells="$(accent_cells "$SESS144" "127;233;245")"
note "the conversation's ${msg_tokens:-?} tokens are ${got_cells:-?} cells on the bar (its own share: $want_cells)"
[ "${want_cells:-0}" -ge 3 ] || fail "the long answer left the conversation too small to measure (${msg_tokens:-?} tokens)"
if [ -z "$got_cells" ] || [ "$got_cells" -lt $((want_cells - 1)) ] || [ "$got_cells" -gt $((want_cells + 1)) ]; then
	fail "the conversation's run is ${got_cells:-missing} cells, not its own share of the window ($want_cells)"
fi

keys "$SESS144" Escape
closed_long="$(wait_pane 5 "$SESS144" -F "stub-model · ~/ctx")" || fail "Esc did not close the page after the long answer"
expect_has "$closed_long" -E "^$SUMMARY_RE" "the long answer left no settled summary in the conversation"

# The last request described the conversation that /clear deletes; the
# session's spend must survive.
conversation_gone() { ! pane_has "$SESS144" -S -200 -- -F "second question"; }
submit "$SESS144" "/clear"
poll 5 conversation_gone || fail "/clear did not clear the conversation"

submit "$SESS144" "/context"
cleared="$(wait_pane 5 "$SESS144" -F "Context usage")" || fail "/context did not open after /clear"
dump "the page after /clear" "$cleared"
expect_has "$cleared" -F "no usage reported yet" "the last request outlived the conversation /clear removed"
expect_has "$cleared" -E "Since launch +3 requests" "/clear reset the total since launch"
keys "$SESS144" Escape
wait_for 5 "$SESS144" -F "stub-model · ~/ctx" || fail "Esc did not close the page after /clear"
tmux kill-session -t "$SESS144" 2>/dev/null

# ---- (e) the dummy, mid-turn: the status line above, the page live ----
SESS144D="${S}_contextdummy"
launch -c "$CTX_DIR" "$SESS144D" 100 40 "env $CFG_ENV_NOHIST ZEROTH_STARTUP_DELAY_MS=2500 $BIN_ABS"
submit "$SESS144D" "$USER_MSG"
wait_for 5 "$SESS144D" -F "esc to interrupt" || fail "the dummy's turn never started"
submit "$SESS144D" "/context"
mid="$(wait_pane 5 "$SESS144D" -F "Context usage")" || fail "/context did not open mid-turn"
dump "the page mid-turn" "$mid"
expect_has "$mid" -F "esc to interrupt" "the running turn's status line is not above the page"
mid_tokens="$(legend_tokens "$mid" "Messages")"
expect_ne "${mid_tokens:-}" "" "the mid-turn page has no Messages count"

under_page_over() { ! pane_has "$SESS144D" -F "esc to interrupt"; }
poll 20 under_page_over || fail "the dummy's turn never settled under the page"
settled_page="$(wait_pane 5 "$SESS144D" -F "Context usage")" || fail "the page closed itself when the turn ended"
dump "the page after the turn settled" "$settled_page"
settled_tokens="$(legend_tokens "$settled_page" "Messages")"
expect_ne "$settled_tokens" "$mid_tokens" "the page did not re-count the conversation as the turn streamed"

keys "$SESS144D" Escape
wait_for 5 "$SESS144D" -F "dummy_model_name ·" || fail "Esc did not close the page after the dummy's turn"
tmux kill-session -t "$SESS144D" 2>/dev/null
