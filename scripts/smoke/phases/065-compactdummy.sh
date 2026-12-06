#!/usr/bin/env bash
# Phase 65 — /compact NEVER reaches the network when the session is running the DUMMY

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# `/compact` must not build a real summarization request when the session is in
# the dummy (docs/architecture/compact.md). The trap it guards: a key that
# resolves is all `is_usable()` checks, so a configured provider with no model
# selection could build a one-off backend for "dummy_model_name", fire
# `POST /chat/completions`, and turn the turn red instead of committing the
# marker.
#
# The repro is entirely offline: the provider's base is the discard port, so a
# request that went out would be refused at once and never leave the machine.
# What must hold is that the footer names the dummy (proving the fallback the
# phase depends on) and that `/compact` still lands the cyan
# `● Context compacted` cell rather than a `request failed` notice.
S65="${S}_compactdummy"
work="$(mktemp -d "$SMOKE_TMP/compactdummy.XXXXXX")"

cat >"$work/providers.toml" <<'PROVIDERS'
[providers.deadend]
name = "Dead End"
api_model_base = "http://127.0.0.1:9/v1"

[providers.deadend.kwargs]
api_base = "http://127.0.0.1:9/v1"
PROVIDERS

# A key resolves, but ZEROTH_MODEL is unset: the session stays on the dummy
# while `active_model` is still "dummy_model_name" — exactly the state that used
# to defeat the guard.
app="env ZEROTH_PROJECT_CONFIG=0 ZEROTH_CONFIG_DIR=$work/cfg ZEROTH_SESSIONS_DIR=$work/sessions ZEROTH_HISTORY_FILE=/dev/null ZEROTH_CHECKPOINTS=0 ZEROTH_PROVIDERS_FILE=$work/providers.toml ZEROTH_API_KEY=not-a-real-key ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN"

launch "$S65" 80 24 "$app"
footer="$(pane "$S65")"

# One settled dummy turn first: every dummy reply ends on the hand-off
# paragraph, and /compact needs something to summarize.
submit "$S65" "$USER_MSG"
wait_for 10 "$S65" -F "esc to interrupt" >/dev/null
settled() { ! pane_has "$S65" -F "esc to interrupt"; }
poll 20 settled || fail "the dummy turn never finished"
keys "$S65" C-End
wait_for 5 "$S65" -S -40 -- -E "^$SUMMARY_RE"

type_text "$S65" "/compact"
sleep 0.3
keys "$S65" Enter

# Either outcome ends the wait: the cell, or the failure the bug produced.
compacted=""
for _ in $(seq 1 80); do
	compacted="$(pane "$S65" -S -40)"
	printf '%s' "$compacted" | grep -qF "Context compacted" && break
	printf '%s' "$compacted" | grep -qF "request failed" && break
	sleep 0.1
done
dump "/compact while the session runs the dummy" "$compacted"

expect_has "$footer" -F "dummy_model_name" "the session did not fall back to the dummy (the phase tested nothing)"
expect_lacks "$compacted" -F "request failed" "/compact sent a real request while the session runs the dummy"
expect_has "$compacted" -F "Context compacted" "the '● Context compacted' cell never committed on the dummy"

tmux kill-session -t "$S65" 2>/dev/null
rm -rf "$work"
