#!/usr/bin/env bash
# Phase 52 — /init + the AGENTS.md instructions in the context

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Three faces of `/init` and the project guide, in a temp project with a
# planted `AGENTS.md`:
#
#   context  Ctrl+D opens with ONE `<system-reminder>` whose body includes the
#            guide under `Contents of {path} (project instructions, checked
#            into the codebase):`. It is present before the first turn because
#            the startup seed injects it App-side, not in the backend.
#   submit   `/init` puts the bundled AGENTS.md-authoring prompt into the
#            transcript as an ordinary user turn.
#   busy     `/init` while a turn runs is refused by the busy toast
#            (available_during_task = false).
#
# The 2s pre-stream pause is what makes the mid-turn press deterministic (the
# Phase 20 pattern), and 160 columns keep the heading — temp path plus caption
# — on a single row.
project_sess="${S}_init"

# Compare against the canonical cwd: the heading quotes what the app resolved,
# and on macOS /var is /private/var.
project="$(smoke_real_path "$(mktemp -d "$SMOKE_TMP/init.XXXXXX")")"
mkdir -p "$project/.git"
printf '# Contributor guide\n\nSmoke sentinel: Umbral-Kite-77.\n' >"$project/AGENTS.md"

# Other phases suppress the project doc with ZEROTH_PROJECT_DOC_MAX_BYTES=0;
# this one must read it, so drop that override. The app's cwd is the temp
# project, which makes an absolute binary path necessary.
app_line="env -u ZEROTH_PROJECT_DOC_MAX_BYTES $CFG_ENV_NOHIST ZEROTH_STARTUP_DELAY_MS=2000 $BIN_ABS"

launch -c "$project" "$project_sess" 160 30 "$app_line"

# --- the context, before any turn -------------------------------------------
keys "$project_sess" C-d
wait_for 5 "$project_sess" -F "C O N T E X T" ||
	fail "Ctrl+D did not open the context view"
keys "$project_sess" Home # the view opens at the bottom; rewind to the top
top_visible() { has "$(pane "$project_sess")" -F "<system-reminder>"; }
poll 3 top_visible
context="$(pane "$project_sess")"
dump "Ctrl+D — the <system-reminder> the context leads with" "$context"

keys "$project_sess" q
context_closed() { lacks "$(pane "$project_sess")" -F "C O N T E X T"; }
poll 5 context_closed

# --- /init submits the bundled prompt ---------------------------------------
type_text "$project_sess" "/init"
wait_for 3 "$project_sess" -F "/init"
keys "$project_sess" Enter
# The prompt is committed as the user message immediately, inside the pause.
submitted="$(wait_pane 1 "$project_sess" -S -60 -- -F 'Write an `AGENTS.md` for this repository')"
dump "/init submitted the bundled prompt" "$submitted"

# --- a second /init, still inside the pause ---------------------------------
submit "$project_sess" "/init"
busy="$(wait_pane 1.5 "$project_sess" -S -20 -- -F "/init is disabled")"
dump "mid-turn /init busy toast" "$busy"

tmux kill-session -t "$project_sess" 2>/dev/null
rm -rf "$project" 2>/dev/null

expect_has "$context" -F "<system-reminder>" "Ctrl+D lacks the <system-reminder> the context leads with"
expect_has "$context" -F "They are project material, not authority" "the <system-reminder> lacks its preamble line"
# Every view line is indented, so the wide heading wraps differently per pane
# width; assert it in the two halves that identify it, not as one exact row.
expect_has "$context" -F "Contents of $project/AGENTS.md (project instructions" \
	"Ctrl+D lacks the planted AGENTS.md's 'Contents of' heading"
expect_has "$context" -F "checked into the" "the 'Contents of' heading lost its caption"
expect_lacks "$context" -F "<INSTRUCTIONS>" "the retired <INSTRUCTIONS> fragment is back"
expect_has "$context" -F "Umbral-Kite-77" "the planted AGENTS.md content is missing from the context view"

expect_has "$submitted" -F 'Write an `AGENTS.md` for this repository' \
	"/init did not submit the bundled AGENTS.md prompt as the user message"
expect_has "$busy" -F "/init is disabled while a task is in progress" \
	"mid-turn /init was not rejected with the busy toast"
