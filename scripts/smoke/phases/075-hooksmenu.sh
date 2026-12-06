#!/usr/bin/env bash
# Phase 75 — the /hooks MENU

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# The /hooks browser (docs/tools/hooks-menu.md) over a planted hooks.json whose
# hooks were trusted at the startup review (docs/state/config-review.md).
# The road down is: palette entry → framed events list (title, "{N} hooks
# configured", the ℹ banner, per-event counts and summaries in an aligned
# column, a ↓ overflow marker past the five-row window) → matchers → hooks →
# the detail page (aligned field block, trust state, the real command inside a
# rounded box word-wrapped, and the modify note). Esc then climbs one level at
# a time, the fourth press landing back in the composer.
HOOKS_SESSION="${S}_hooksmenu"
hook_cfg="$(mktemp -d)"
cat >"$hook_cfg/hooks.json" <<'HOOKS_JSON'
{
  "hooks": {
    "PreToolUse": [
      { "matcher": "Bash",
        "hooks": [ { "type": "command",
          "command": "jq -re '.tool_input.command | test(\"rm -rf\") | not' >/dev/null || { echo 'no recursive deletes' >&2; exit 2; }" } ] }
    ],
    "Stop": [
      { "hooks": [ { "type": "command", "command": "./notify.sh" } ] }
    ]
  }
}
HOOKS_JSON

hook_app="env ZEROTH_PROJECT_CONFIG=0 ZEROTH_CONFIG_DIR=$hook_cfg ZEROTH_CHECKPOINTS=0 ZEROTH_HOOKS=1 ZEROTH_HISTORY_FILE=/dev/null ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN"
launch -n "$HOOKS_SESSION" 100 35 "$hook_app"
trust_hooks "$HOOKS_SESSION"

grab() { pane "$HOOKS_SESSION"; }
enter() { tmux send-keys -t "$HOOKS_SESSION" Enter; }
expect_each() { # frame label pattern...
	local frame="$1" where="$2" pattern
	shift 2
	for pattern in "$@"; do
		expect_has "$frame" -F "$pattern" "$where is missing '$pattern'"
	done
}

tmux send-keys -t "$HOOKS_SESSION" -l "/hooks"
sleep 0.4
palette="$(grab)"
echo "==== Phase 75: the palette filtered to /hooks ===="
printf '%s\n' "$palette"
expect_has "$palette" -F "Browse hooks and trust or stop trusting each one" "/hooks is missing from the slash-command palette"

enter
sleep 0.6
events="$(grab)"
echo "==== Phase 75: the events level ===="
printf '%s\n' "$events"
expect_each "$events" "the events level" \
	"Hooks" "2 hooks configured" "Open a hook to trust it" \
	"PreToolUse (1)" "Before tool execution" "↓ 5." \
	"Enter to confirm · Esc to cancel"
expect_has "$events" -F "❯ 1." "the first event row is not marked selected"

# Enter on PreToolUse shows its matchers.
enter
sleep 0.4
matchers="$(grab)"
echo "==== Phase 75: the matchers level ===="
printf '%s\n' "$matchers"
expect_each "$matchers" "the matchers level" \
	"PreToolUse - Matchers" "Input to command is the tool call" \
	"[User] Bash" "1 hook"

# Enter on the matcher shows the hooks it carries.
enter
sleep 0.4
hook_list="$(grab)"
echo "==== Phase 75: the hooks level ===="
printf '%s\n' "$hook_list"
expect_each "$hook_list" "the hooks level" \
	"PreToolUse - Matcher: Bash" "[command] jq -re" "User Settings"

# Enter once more opens the read-only detail page.
enter
sleep 0.4
detail="$(grab)"
echo "==== Phase 75: the detail page ===="
printf '%s\n' "$detail"
expect_each "$detail" "the detail page" \
	"Hook details" "Event:    PreToolUse" "Matcher:  Bash" \
	"Type:     command" "Source:   User settings (" "Trust:    ✔ trusted" \
	"Command:" "│ jq -re" "To modify or remove this hook" \
	"Enter to stop trusting · Esc to go back"

# The command is intact but wrapped to the box width, so a phrase can break
# across rows ('no recursive / deletes'). Unwrap the borders first — strip the
# leading `  │ ` and trailing `│`, then join — and test the joined text.
box_text="$(printf '%s\n' "$detail" | sed -n 's/^  │ \(.*\)│[[:space:]]*$/\1/p' |
	sed 's/[[:space:]]*$//' | tr '\n' ' ')"
expect_has "$box_text" -F "no recursive deletes" "the boxed command lost 'no recursive deletes' (got: $box_text)"
expect_lacks "$detail" -F "Enter to confirm" "the detail page offers to confirm (Enter toggles trust there)"

# One Esc per level on the way back out.
tmux send-keys -t "$HOOKS_SESSION" Escape
sleep 0.3
back_at_hooks="$(grab)"
expect_has "$back_at_hooks" -F "PreToolUse - Matcher: Bash" "Esc from the details did not return to the hooks level"
tmux send-keys -t "$HOOKS_SESSION" Escape
sleep 0.2
tmux send-keys -t "$HOOKS_SESSION" Escape
sleep 0.2
tmux send-keys -t "$HOOKS_SESSION" Escape
sleep 0.5
closed="$(grab)"
echo "==== Phase 75: closed back to the composer ===="
printf '%s\n' "$closed"
expect_lacks "$closed" -F "Open a hook to trust it" "Esc from the events level did not close the menu"
expect_has "$closed" -F "dummy_model_name" "the composer (and its footer) did not come back"

tmux kill-session -t "$HOOKS_SESSION" 2>/dev/null || true
rm -rf "$hook_cfg"
