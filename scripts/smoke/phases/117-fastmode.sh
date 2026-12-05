#!/usr/bin/env bash
# Phase 117 — no per-tier speed command on a model that lists no tier

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Fast mode is a per-tier palette command (docs/providers/fast-mode.md): every
# speed tier the active model's listing names becomes a row of its own —
# `/fast`, `/ultrafast`, whatever a record lists — spliced in after /model,
# and nothing about a tier is hardcoded. The offline dummy lists no tier, so
# it must show NO such row: typing `/fast` matches nothing, Enter is
# swallowed rather than sent as a message, and nothing claims a tier that was
# never listed — no footer word, no `Speed:` toast.

# ---- half one: a model listing no tier lists no tier command ----
S117="${S}_fast"
launch "$S117" 80 24
type_text "$S117" "/fast"
sleep 0.4
none_palette="$(tmux capture-pane -t "$S117" -p)"
dump "the dummy's palette on /fast" "$none_palette"
expect_has "$none_palette" -F "No matching commands" "the dummy's palette offered something for /fast"
expect_lacks "$none_palette" -E "${PALETTE_ROW}fast" "the palette lists a /fast row on a model that lists no tier"
expect_lacks "$none_palette" -F "increased usage" "the palette describes a tier the model never listed"
keys "$S117" Enter
sleep 0.6
none_enter="$(tmux capture-pane -t "$S117" -p)"
dump "Enter on the unmatched /fast" "$none_enter"
expect_has "$none_enter" -F "❯ /fast" "the unmatched draft did not stay in the composer"
expect_lacks "$none_enter" -F "esc to interrupt" "/fast was sent to the model as a message"
expect_lacks "$none_enter" -F "Speed:" "a tier was reported switched on a model that lists none"
expect_lacks "$none_enter" -F "dummy_model_name fast" "the footer wears a tier the model does not list"
# The draft stays, so the band stays open (`No matching commands`) and, as
# every band does, displaces the footer; Esc closes it and the footer is
# back, wearing no tier word.
keys "$S117" Escape
sleep 0.4
none_footer="$(tmux capture-pane -t "$S117" -p)"
dump "the footer after the band closes" "$none_footer"
expect_has "$none_footer" -F "dummy_model_name ·" "the footer is gone"
expect_lacks "$none_footer" -F "dummy_model_name fast" "the footer wears a tier the model does not list"
tmux kill-session -t "$S117" 2>/dev/null
