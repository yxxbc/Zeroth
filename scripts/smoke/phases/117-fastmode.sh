#!/usr/bin/env bash
# Phase 117 — no per-tier speed command on a model that lists no tier

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Speed tiers are per-model (docs/providers/fast-mode.md): every tier the active
# model's listing names becomes a palette row of its own — `/fast`,
# `/ultrafast`, whatever the record says — spliced in right after `/model`.
# Nothing about a tier is hardcoded. The offline dummy lists none, so it must
# show no such row at all: `/fast` matches nothing, Enter is swallowed rather
# than sent, and nothing claims a tier that was never listed.
S117="${S}_fast"
launch "$S117" 80 24

# --- the palette offers nothing ---------------------------------------------
type_text "$S117" "/fast"
sleep 0.4
palette="$(pane "$S117")"
dump "the dummy's palette on /fast" "$palette"
expect_has "$palette" -F "No matching commands" "the dummy's palette offered something for /fast"
expect_lacks "$palette" -E "${PALETTE_ROW}fast" "the palette lists a /fast row on a model that lists no tier"
expect_lacks "$palette" -F "increased usage" "the palette describes a tier the model never listed"

# --- Enter is swallowed, not sent -------------------------------------------
keys "$S117" Enter
sleep 0.6
after_enter="$(pane "$S117")"
dump "Enter on the unmatched /fast" "$after_enter"
expect_has "$after_enter" -F "❯ /fast" "the unmatched draft did not stay in the composer"
expect_lacks "$after_enter" -F "esc to interrupt" "/fast was sent to the model as a message"
expect_lacks "$after_enter" -F "Speed:" "a tier was reported switched on a model that lists none"
expect_lacks "$after_enter" -F "dummy_model_name fast" "the footer wears a tier the model does not list"

# --- the band closes and the footer is back, wearing no tier ----------------
# The draft survived, so the band stayed open — and an open band displaces the
# footer. Esc closes it.
keys "$S117" Escape
sleep 0.4
footer="$(pane "$S117")"
dump "the footer after the band closes" "$footer"
expect_has "$footer" -F "dummy_model_name ·" "the footer is gone"
expect_lacks "$footer" -F "dummy_model_name fast" "the footer wears a tier the model does not list"

tmux kill-session -t "$S117" 2>/dev/null
