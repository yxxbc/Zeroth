#!/usr/bin/env bash
# Phase 107 — INLINE IMAGES

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Inline images (docs/ui/images.md). A handcrafted rollout holds a tool `Read`
# of a real PNG in the cwd; resuming that session must paint the picture on the
# terminal — starting at the left margin, one blank row below the cell — and
# Ctrl+O must paint the same picture in the transcript. Half-blocks are pinned
# as the protocol (coloured cells, visible to capture-pane) and 5x10 as the cell
# size, so the footprint is fixed: a 100x60 image is 20 columns by 6 rows.
# Finally /settings → Show images is cycled off: the rebuild must drop the
# picture, keep the tool cell, and put both back when cycled on again.
IMG_SESSION="${S}_images"
img_home="$(mktemp -d "$SMOKE_TMP/imgfile.XXXXXX")"
img_sessions="$(mktemp -d "$SMOKE_TMP/imgroll.XXXXXX")"
img_day="$img_sessions/2026/07/23"
mkdir -p "$img_day"

base64 -d >"$img_home/shot.png" <<'PNG_B64'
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
PNG_B64

rollout="$img_day/rollout-2026-07-23T10-00-00-10710710.jsonl"
{
	printf '{"timestamp":"2026-07-23T10:00:00.000Z","type":"session_meta","payload":{"id":"smoke-107","timestamp":"2026-07-23T10:00:00.000Z","cwd":"%s","model":"dummy_model_name","originator":"zeroth","version":"0.1.0"}}\n' "$img_home"
	printf '{"timestamp":"2026-07-23T10:00:01.000Z","type":"message","payload":{"role":"user","text":"look at shot.png","timestamp":"10:00 AM"}}\n'
	printf '{"timestamp":"2026-07-23T10:00:02.000Z","type":"tool","payload":{"name":"Read","args":"%s/shot.png","ok":true,"output":"Read image (PNG, 100x60, 2 KB)","timestamp":"10:00 AM","shell":false,"truncated":false,"arguments":"{\\"path\\":\\"%s/shot.png\\"}"}}\n' "$img_home" "$img_home"
	printf '{"timestamp":"2026-07-23T10:00:03.000Z","type":"message","payload":{"role":"assistant","text":"A colour gradient with a white diagonal.","timestamp":"10:00 AM"}}\n'
} >"$rollout"

img_env="$CFG_ENV_NOHIST ZEROTH_SESSIONS_DIR=$img_sessions ZEROTH_IMAGE_PROTOCOL=halfblocks ZEROTH_IMAGE_CELL_SIZE=5x10 ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS"
launch -c "$img_home" "$IMG_SESSION" 100 30 "env $img_env $BIN_ABS"

tmux send-keys -t "$IMG_SESSION" -l "/resume"
sleep 0.3
tmux send-keys -t "$IMG_SESSION" Enter

# The resume row is titled from the session (session::title_of, docs/state/resume.md),
# not from the raw first message: "look at shot.png" becomes "look at shot".
wait_for 4 "$IMG_SESSION" -F "look at shot" || fail "the seeded session never appeared in /resume"
tmux send-keys -t "$IMG_SESSION" Enter
wait_for 6 "$IMG_SESSION" -S -60 -- -F "Read image (PNG, 100x60" ||
	fail "the seeded session did not load"
sleep 0.6
img_pane="$(pane "$IMG_SESSION" -S -60)"

# The picture lives between the tool cell's row and the assistant's reply. Its
# rows are counted structurally instead of by block glyphs: grep's byte-wise
# classes cannot size those runs in the C locale. A 100x60 PNG at 5x10 is
# exactly six rows.
picture_block() {
	awk '
		index($0, "Read image (PNG, 100x60") { inside = 1; next }
		inside && index($0, "A colour gradient") { exit }
		inside { print }
	' <<<"$1"
}
picture_height() { picture_block "$1" | grep -cve '^[[:space:]]*$'; }

img_rows="$(picture_height "$img_pane")"

# The rows begin at column 0: nothing is indented under the cell's `⎿` gutter.
img_flush=0
if [ -n "$(picture_block "$img_pane" | grep -ve '^[[:space:]]*$' | grep -ve '^[[:space:]]')" ]; then
	img_flush=1
fi

# Exactly one blank row separates the cell from the picture: the row right
# after the cell's row is empty, neither glued nor indented.
img_gap=0
if printf '%s\n' "$img_pane" | awk 'found { print; exit } index($0, "Read image (PNG, 100x60") { found = 1 }' |
	grep -qE '^[[:space:]]*$'; then
	img_gap=1
fi

echo "==== Phase 107: inline image — rows=$img_rows flush=$img_flush gap=$img_gap ===="
printf '%s\n' "$img_pane" | grep -v '^$' | tail -12

# Ctrl+O opens the transcript with the same picture.
tmux send-keys -t "$IMG_SESSION" C-o
img_overlay=0
overlay_ready() {
	local frame
	frame="$(pane "$IMG_SESSION")"
	has "$frame" -F "Transcript" && [ "$(picture_height "$frame")" -ge 6 ]
}
poll 4 overlay_ready && img_overlay=1
sleep 0.4
tmux send-keys -t "$IMG_SESSION" C-o
sleep 0.6

# Cycle Show images from /settings. The row is found by typing, never by its
# position, so a knob added above it cannot move the target. The first Esc
# clears the search, the second closes the settings page.
toggle_images() { # expected state -> 0 if the row showed exactly that
	local want="$1" frame
	tmux send-keys -t "$IMG_SESSION" -l "/settings"
	sleep 0.3
	tmux send-keys -t "$IMG_SESSION" Enter
	sleep 0.5
	tmux send-keys -t "$IMG_SESSION" -l "images"
	sleep 0.3
	frame="$(pane "$IMG_SESSION")"
	tmux send-keys -t "$IMG_SESSION" Enter
	sleep 1.0
	tmux send-keys -t "$IMG_SESSION" Escape
	sleep 0.3
	tmux send-keys -t "$IMG_SESSION" Escape
	sleep 0.8
	has "$frame" -E "→ Show images +$want"
}

img_row_seen=0
if toggle_images true; then img_row_seen=1; fi

img_after="$(pane "$IMG_SESSION" -S -60)"
img_gone=1
if [ "$(picture_height "$img_after")" -ne 0 ]; then
	img_gone=0
fi
img_cell_kept=0
if printf '%s' "$img_after" | grep -qF "Read image (PNG, 100x60"; then
	img_cell_kept=1
fi
echo "==== Phase 107: off — overlay=$img_overlay row_seen=$img_row_seen gone=$img_gone cell_kept=$img_cell_kept ===="

# And back on: the rebuild must redraw the picture. Leaving the knob off would
# persist to the shared config home's settings.json and blank the pictures the
# phases after this one (107b, 107c) expect to see.
img_row_off=0
if toggle_images false; then img_row_off=1; fi

img_back_rows="$(picture_height "$(pane "$IMG_SESSION" -S -60)")"
echo "==== Phase 107: back on — row_off_seen=$img_row_off rows=$img_back_rows ===="

tmux kill-session -t "$IMG_SESSION" 2>/dev/null
rm -rf "$img_home" "$img_sessions"

if [ "$img_rows" -ne 6 ]; then
	fail "a 100x60 image at a 5x10 cell should take 6 rows, not $img_rows"
fi
if [ "$img_flush" != 1 ]; then
	fail "the picture is indented; it has to start at column 0"
fi
if [ "$img_gap" != 1 ]; then
	fail "the tool cell and the picture are not separated by a blank row"
fi
if [ "$img_overlay" != 1 ]; then
	fail "the Ctrl+O transcript did not draw the picture"
fi
if [ "$img_row_seen" != 1 ]; then
	fail "/settings has no live Show images row"
fi
if [ "$img_gone" != 1 ]; then
	fail "the picture survived turning Show images off"
fi
if [ "$img_cell_kept" != 1 ]; then
	fail "the rebuild dropped the tool cell together with the picture"
fi
if [ "$img_row_off" != 1 ]; then
	fail "/settings still shows Show images as true after the toggle"
fi
if [ "$img_back_rows" -ne 6 ]; then
	fail "turning Show images back on did not redraw the picture ($img_back_rows rows)"
fi
