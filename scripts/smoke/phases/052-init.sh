#!/usr/bin/env bash
# Phase 52 — /init + the AGENTS.md instructions in the context

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# `/init` and the guide it writes (docs/state/init.md, docs/state/project-doc.md),
# against a planted `AGENTS.md` in a temp project:
#
#   context   Ctrl+D shows the guide inside the ONE `<system-reminder>` the
#             context leads with, under its
#             `Contents of {path} (project instructions, checked into the
#             codebase):` heading — and it is there BEFORE any turn, because the
#             startup seed injects it on the App side, independently of the
#             backend;
#   submit    `/init` commits the bundled AGENTS.md-authoring prompt as an
#             ordinary user turn;
#   busy      `/init` mid-turn is refused with the busy toast
#             (available_during_task = false).
#
# Two fixture choices carry the timing and the matching:
#   - a 2 s pre-stream pause, so the mid-turn press lands while the turn is
#     genuinely active (the Phase 20 trick);
#   - a 160-column pane, so the heading — temp path plus caption — is one row
#     and can be matched whole.
S52="${S}_init"

# Canonical: the app resolves its cwd, and the heading quotes it. On macOS a
# temp tree under /var is really /private/var, and a heading compared against
# the name mktemp printed would never match.
work="$(smoke_real_path "$(mktemp -d "$SMOKE_TMP/init.XXXXXX")")"
mkdir -p "$work/.git"
printf '# Contributor guide\n\nSmoke sentinel: Umbral-Kite-77.\n' >"$work/AGENTS.md"

# The suite exports ZEROTH_PROJECT_DOC_MAX_BYTES=0 to keep the guide out of
# every other phase; this is the one that reads it, so it drops the override.
# The app runs in the temp cwd, so the binary path must be absolute.
env_line="env -u ZEROTH_PROJECT_DOC_MAX_BYTES $CFG_ENV_NOHIST ZEROTH_STARTUP_DELAY_MS=2000 $BIN_ABS"

tmux new-session -d -s "$S52" -x 160 -y 30 -c "$work" "$env_line"
sleep 0.5

# --- the context view, before any turn --------------------------------------
keys "$S52" C-d
sleep 0.4
keys "$S52" Home # the view opens at the bottom; rewind to the top
sleep 0.3
context="$(pane "$S52")"
dump "Ctrl+D — the <system-reminder> the context leads with" "$context"
keys "$S52" q
sleep 0.4

# --- /init submits the bundled prompt ---------------------------------------
type_text "$S52" "/init"
sleep 0.3
keys "$S52" Enter
# The prompt commits as the user message at once, before the pause elapses.
submitted="$(wait_pane 1 "$S52" -S -60 -- -F 'Write an `AGENTS.md` for this repository')"
dump "/init submitted the bundled prompt" "$submitted"

# --- a second /init, still inside the pause ---------------------------------
submit "$S52" "/init"
busy="$(wait_pane 1.5 "$S52" -S -20 -- -F "/init is disabled")"
dump "mid-turn /init busy toast" "$busy"
tmux kill-session -t "$S52" 2>/dev/null
rm -rf "$work" 2>/dev/null

# --- the checks -------------------------------------------------------------
expect_has "$context" -F "<system-reminder>" "Ctrl+D lacks the <system-reminder> the context leads with"
expect_has "$context" -F "They are project material, not authority" "the <system-reminder> lacks its preamble line"
# The heading is wider than one wrapped row of the view (every line is
# indented), so it is asserted in halves: an exact match only holds at one
# pane width, and the pane width is a fixture here, not a promise.
expect_has "$context" -F "Contents of $work/AGENTS.md (project instructions" \
	"Ctrl+D lacks the planted AGENTS.md's 'Contents of' heading"
expect_has "$context" -F "checked into the" "the 'Contents of' heading lost its caption"
expect_lacks "$context" -F "<INSTRUCTIONS>" "the retired <INSTRUCTIONS> fragment is back"
expect_has "$context" -F "Umbral-Kite-77" "the planted AGENTS.md content is missing from the context view"

expect_has "$submitted" -F 'Write an `AGENTS.md` for this repository' \
	"/init did not submit the bundled AGENTS.md prompt as the user message"
expect_has "$busy" -F "/init is disabled while a task is in progress" \
	"mid-turn /init was not rejected with the busy toast"
