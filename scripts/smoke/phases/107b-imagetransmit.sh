#!/usr/bin/env bash
# Phase 107b — the Ctrl+O overlay must TRANSMIT the picture, not just place it

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# A graphics placement is owned by the screen it was created on, and the kitty
# protocol transmits an image — which creates that placement — once per
# encoded protocol object (docs/ui/images.md). Carrying one across the switch
# to the alternate screen painted the transcript with unicode placeholders
# aimed at a placement that existed only on the primary screen: reserved rows
# with nothing in them. `capture-pane` cannot spot that, because placeholders
# are ordinary cells, so this phase reads the raw byte stream through
# `pipe-pane` and requires a kitty transmit — `ESC _ G … a=T` — on *each* side
# of the switch.
tx_sess="${S}_imagetransmit"
tx_imgdir="$(mktemp -d "$SMOKE_TMP/imagetx.XXXXXX")"
tx_sessions="$(mktemp -d "$SMOKE_TMP/imgtxsess.XXXXXX")"
tx_raw="$(mktemp -d "$SMOKE_TMP/imgraw.XXXXXX")/raw.bin"
mkdir -p "$tx_sessions/2026/07/23"
base64 -d >"$tx_imgdir/shot.png" <<'PNG64'
iVBORw0KGgoAAAANSUhEUgAAAGQAAAA8CAIAAAAfXYiZAAADYUlEQVR4Ae3AA6AkWZbG8f937o3I
zKdyS2Oubdu2bdu2bdu2bWmMnpZKr54yMyLu+Xa3anqmhztr1a/aLvqjQguy0IIstCALLchCK7Qg
Cy3IQguy0IIstEILstCCLLQgCy3IQguy0AotyEILstCCLLQgC63Qgiy0IAstyEILstCCLLRCC7LQ
giy0IAstyEIrtCALLchCC7LQgiy0IAut0IIstCALLchCC7KQBQIKBBQIKBBQIKBAgYACAQUCCgQU
qOr+JCpX/QsAqFSu+pcBUKk80P7+6x3f/lWuei4AVDoeaPvkb5SOq54bAJXKVf8yACqVF+Kuu976
5ht+gqsAqFReiBtu+elSuQoAKh1X/csAqFRedE984ns85lHfw/9DAFQqL7pHvdj3ReX/IwAqlav+
ZQBUOv7N/vzPP/QVX/7r+f8AgErl3+zlX/kbo/L/AgCVylX/MgAqlf8ov/3bn/h6r/1F/J8EQKXj
P8prv8GXlo7/mwCoVK76lwFQqfwn+bmf+7y3fotP5f8GACqV/yRv8TafUSr/RwBQ6bjqXwZApfJf
4wd/8Kvf/V0/kv+lAKhU/mu863t+dFT+twKgUrnqXwZApeO/xbd8y3d8yAe9D/9bAFCp/Lf4oA97
v6j8rwFApXLVvwyASuV/gq/4ih/5xI97e/7HAqDS8T/Bx33yO5WO/7kAqFSu+pcBUKn8D/TZn/2L
n/fZb8T/HABUKv8Dffbnv2mp/A8CQKXjqn8ZAJXK/3wf93G/91Vf8Wr8NwKgUvmf7yu+5jWi8t8J
gErlqn8ZAJWO/3U+8AP/+tu/9SX5rwRApfK/zrd+50tH5b8UAJXKVf8yACqV/+3e9V2f8iM/+BD+
UwFQ6fjf7gd/7OGl4z8XAJXKVf8yACqV/2Pe4i3u/cWfO81/LAAqlf9jfu6Xri2V/2AAVDqu+pcB
UKn83/bar330u789598JgErl/7bf/v2NqPx7AVCpXPUvA6DS8f/Ky72c/+ovxL8WAJXK/yt/8TeK
yr8aAJXKVf8yACqV/88e9Sg/5YniXwRApeP/syc+TaXjXwZApXLVvwyASuWqZ7nhBt97l3heAFQq
Vz3LXfepVJ4PACodV/3LAKhUrnpBtrd9uC8AACqVq16Q/aWiAgBApXLVvwyAfwRqc6dvjMnyQgAA
AABJRU5ErkJggg==
PNG64

tx_rollout="$tx_sessions/2026/07/23/rollout-2026-07-23T10-00-00-10710711.jsonl"
{
	printf '{"timestamp":"2026-07-23T10:00:00.000Z","type":"session_meta","payload":{"id":"smoke-107b","timestamp":"2026-07-23T10:00:00.000Z","cwd":"%s","model":"dummy_model_name","originator":"zeroth","version":"0.1.0"}}\n' "$tx_imgdir"
	printf '{"timestamp":"2026-07-23T10:00:01.000Z","type":"message","payload":{"role":"user","text":"look at shot.png","timestamp":"10:00 AM"}}\n'
	printf '{"timestamp":"2026-07-23T10:00:02.000Z","type":"tool","payload":{"name":"Read","args":"%s/shot.png","ok":true,"output":"Read image (PNG, 100x60, 2 KB)","timestamp":"10:00 AM","shell":false,"truncated":false,"arguments":"{\\"path\\":\\"%s/shot.png\\"}"}}\n' "$tx_imgdir" "$tx_imgdir"
	printf '{"timestamp":"2026-07-23T10:00:03.000Z","type":"message","payload":{"role":"assistant","text":"A colour gradient with a white diagonal.","timestamp":"10:00 AM"}}\n'
} >"$tx_rollout"

tx_env="$CFG_ENV_NOHIST ZEROTH_SESSIONS_DIR=$tx_sessions ZEROTH_IMAGE_PROTOCOL=kitty ZEROTH_IMAGE_CELL_SIZE=5x10 ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS"
launch -c "$tx_imgdir" "$tx_sess" 100 30 "env $tx_env $BIN_ABS"
tmux pipe-pane -t "$tx_sess" -o "cat >> $tx_raw"
sleep 0.3

# Load the seeded session through the resume picker. Wait on the picker's own
# title and on the loaded session rather than sleeping past them: the runner's
# Linux CI starts the app a good deal slower than a laptop does.
type_text "$tx_sess" "/resume"
keys "$tx_sess" Enter
wait_for 20 "$tx_sess" -- -F "R E S U M E" || fail "precondition — /resume never showed its picker"
# Narrow the list to the seeded session by its own text before selecting: the
# app may already have a rollout of this very session in the list, and on a
# loaded runner that row can sort above the seeded one.
type_text "$tx_sess" "shot"
sleep 0.4
keys "$tx_sess" Enter
wait_for 20 "$tx_sess" -- -E '^❯' || fail "precondition — the picker never handed the composer back"

# Did the session actually load? Its Read result is the marker. A reload is
# asynchronous — the composer returns before the transcript is repainted — so
# this waits on the cell itself, with a cap long enough for a loaded CI runner.
# If the first pick did not take (a second session in the list, a keystroke
# swallowed while the app was still starting), the retry opens the picker again
# and picks once more rather than failing the precondition.
tx_loaded=0
inline_image_seen() { pane_has "$tx_sess" -S -80 -- -F "Read image (PNG, 100x60"; }
if poll 20 inline_image_seen; then
	tx_loaded=1
else
	type_text "$tx_sess" "/resume"
	keys "$tx_sess" Enter
	wait_for 20 "$tx_sess" -- -F "R E S U M E" || true
	keys "$tx_sess" Enter
	poll 20 inline_image_seen && tx_loaded=1
fi
sleep 0.8

# Byte offset of the primary screen's output right before the switch.
tx_boundary="$(smoke_file_size "$tx_raw" 2>/dev/null || echo 0)"
keys "$tx_sess" C-o
sleep 1.5

# A kitty transmit looks like `ESC _ G <controls, incl. a=T> ; <base64> ESC \`.
# Count them separately on each side of the recorded offset.
count_transmits() { grep -ao "$(printf '\033')_G[^;]*a=T" 2>/dev/null | wc -l; }
tx_on_primary="$(head -c "$tx_boundary" "$tx_raw" | count_transmits)"
tx_on_alternate="$(tail -c +$((tx_boundary + 1)) "$tx_raw" | count_transmits)"

# One upload per screen, not one per keypress: a picture is megabytes on the
# wire (raw RGBA; 4.5 MB of base64 for a 120x35-cell image), so re-uploading
# on the way out — or on every reopen — is exactly the flicker the per-screen
# cache prevents. Returning is free because the overlay never touched the
# primary screen's store; reopening is free because a virtually placed image
# survives the 1049 switch.
tx_back_boundary="$(smoke_file_size "$tx_raw" 2>/dev/null || echo 0)"
keys "$tx_sess" C-o
sleep 1.5
tx_on_return="$(tail -c +$((tx_back_boundary + 1)) "$tx_raw" | count_transmits)"
tx_reopen_boundary="$(smoke_file_size "$tx_raw" 2>/dev/null || echo 0)"
keys "$tx_sess" C-o
sleep 1.5
tx_on_reopen="$(tail -c +$((tx_reopen_boundary + 1)) "$tx_raw" | count_transmits)"

echo "==== Phase 107b: kitty transmits — inline=$tx_on_primary overlay=$tx_on_alternate back=$tx_on_return reopen=$tx_on_reopen (cell seen=$tx_loaded) ===="
tmux kill-session -t "$tx_sess" 2>/dev/null
rm -rf "$tx_imgdir" "$tx_sessions" "$(dirname "$tx_raw")"

if [ "$tx_loaded" != 1 ]; then
	fail "precondition — the seeded image session never loaded"
fi
if [ "$tx_on_primary" -lt 1 ]; then
	fail "the inline commit never transmitted the picture to the terminal"
fi
if [ "$tx_on_alternate" -lt 1 ]; then
	fail "the Ctrl+O overlay placed the picture without transmitting it for the alternate screen; it draws nothing there"
fi
if [ "$tx_on_return" -ne 0 ]; then
	fail "returning from the overlay re-uploaded the picture ($tx_on_return transmits); the primary screen's encoding must survive the round trip"
fi
if [ "$tx_on_reopen" -ne 0 ]; then
	fail "reopening the overlay re-uploaded the picture ($tx_on_reopen transmits); a virtually-placed image survives the 1049 switch, so each screen uploads once"
fi
