#!/usr/bin/env bash
# Phase 107d — a picture REWRITTEN IN PLACE draws its new bytes, not the cached ones

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# docs/ui/images.md, the changed-file bug. The agent downloads a picture,
# displays it, converts it in place (same path, same pixel size) and reads it
# again: the new cell must show the NEW picture. Encoded pictures are cached
# per placement, and a placement is keyed on (path, cols, rows), so a rewrite
# at the same size hit the stale entry and repainted the old bytes — the
# reported "still the colour cat after it went black and white" failure. The
# store now records the file state (size and mtime) it encoded from, and
# re-encodes whenever that state differs.
#
# The drive matches Phase 107's: a handcrafted rollout with an image `read` of
# a solid RED 100x60 PNG is resumed under half-blocks at a 5x10 cell, so the
# picture becomes real coloured cells that `capture-pane -e` can read. The
# file is then overwritten by a solid BLUE PNG of identical size (equal byte
# length as well, so only mtime separates them), and Ctrl+O opens the
# transcript — one fresh paint of the same placement that the suite can drive
# without a purge (a purge would drop the cache anyway). Half-blocks share one
# cache entry between the two screens, so the overlay hits exactly the cache
# entry a re-read's new cell would hit inline. It must draw blue.
sid="${S}_imagerefresh"
img_root="$(mktemp -d "$SMOKE_TMP/imagerefresh.XXXXXX")"
sessions_root="$(mktemp -d "$SMOKE_TMP/imgrefsess.XXXXXX")"
day_dir="$sessions_root/2026/07/23"
mkdir -p "$day_dir"
# Two solid 100x60 PNGs, 154 bytes apiece.
red_b64='iVBORw0KGgoAAAANSUhEUgAAAGQAAAA8CAIAAAAfXYiZAAAAYUlEQVR42u3QQQ0AAAgAoetfWiv4dmwkoCmOFMiSJUuWLBTIkiVLliwUyJIlS5YsFMiSJUuWLBTIkiVLliwUyJIlS5YsFMiSJUuWLBTIkiVLliwUyJIlS5YsFMiSJUvWUwvLB1nqu2gyFwAAAABJRU5ErkJggg=='
blue_b64='iVBORw0KGgoAAAANSUhEUgAAAGQAAAA8CAIAAAAfXYiZAAAAYUlEQVR42u3QQQ0AAAgAoetfWiv4dmwkoBrOFMiSJUuWLBTIkiVLliwUyJIlS5YsFMiSJUuWLBTIkiVLliwUyJIlS5YsFMiSJUuWLBTIkiVLliwUyJIlS5YsFMiSJUvWSwsXNVnq7UnP2gAAAABJRU5ErkJggg=='
printf '%s' "$red_b64" | base64 -d >"$img_root/shot.png"
# Stamp an mtime decades in the past so the rewrite below is guaranteed to be
# a different file state, regardless of clock granularity or startup speed.
touch -d '2001-01-01 00:00:00' "$img_root/shot.png"

img_file="$day_dir/rollout-2026-07-23T10-00-00-107d0000.jsonl"
{
	printf '{"timestamp":"2026-07-23T10:00:00.000Z","type":"session_meta","payload":{"id":"smoke-107d","timestamp":"2026-07-23T10:00:00.000Z","cwd":"%s","model":"dummy_model_name","originator":"zeroth","version":"0.1.0"}}\n' "$img_root"
	printf '{"timestamp":"2026-07-23T10:00:01.000Z","type":"message","payload":{"role":"user","text":"look at shot.png","timestamp":"10:00 AM"}}\n'
	printf '{"timestamp":"2026-07-23T10:00:02.000Z","type":"tool","payload":{"name":"Read","args":"%s/shot.png","ok":true,"output":"Read image (PNG, 100x60, 154 B)","timestamp":"10:00 AM","shell":false,"truncated":false,"arguments":"{\\"path\\":\\"%s/shot.png\\"}"}}\n' "$img_root" "$img_root"
	printf '{"timestamp":"2026-07-23T10:00:03.000Z","type":"message","payload":{"role":"assistant","text":"A solid square.","timestamp":"10:00 AM"}}\n'
} >"$img_file"
img_env="$CFG_ENV_NOHIST ZEROTH_SESSIONS_DIR=$sessions_root ZEROTH_IMAGE_PROTOCOL=halfblocks ZEROTH_IMAGE_CELL_SIZE=5x10 ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS"

launch -c "$img_root" "$sid" 100 30 "env $img_env $BIN_ABS"
type_text "$sid" "/resume"
sleep 0.3
keys "$sid" Enter
img_listed=0
wait_for 4 "$sid" -F "look at shot" && img_listed=1
keys "$sid" Enter # load it
img_loaded=0
wait_for 6 "$sid" -S -60 -- -F "Read image (PNG, 100x60" && img_loaded=1
sleep 0.6

# block_fg CAPTURE — the foreground colour of each coloured run on the
# picture's rows. Find the picture's rows structurally (Phase 107's cut):
# locate `Read image` and the reply under it on the SGR-stripped text, then
# emit the colour sequences from the `-e` capture between those rows. A run of
# same-coloured half-block cells opens with ESC[38;2;R;G;Bm, one run per row of
# a solid picture, since tmux coalesces equal cells into a single escape.
block_fg() {
	local raw="$1" plain first last
	plain="$(printf '%s\n' "$raw" | sed -E $'s/\x1b\\[[0-9;?]*[A-Za-z]//g')"
	first="$(printf '%s\n' "$plain" | awk '/Read image \(PNG, 100x60/ { print NR; exit }')"
	last="$(printf '%s\n' "$plain" | awk '/A solid square/ { print NR; exit }')"
	case "${first:-x}${last:-x}" in
	*x* | "") return 0 ;;
	esac
	[ "$last" -gt "$first" ] || return 0
	printf '%s\n' "$raw" | sed -n "$((first + 1)),$((last - 1))p" | grep -oE '38;2;[0-9]+;[0-9]+;[0-9]+m'
}

inline_fg="$(block_fg "$(pane "$sid" -e -S -60)")"
inline_red_rows="$(printf '%s\n' "$inline_fg" | grep -c '^38;2;255;0;0m$')"
inline_blue_rows="$(printf '%s\n' "$inline_fg" | grep -c '^38;2;0;0;255m$')"
note "inline (red fixture) — listed=$img_listed loaded=$img_loaded red_rows=$inline_red_rows blue_rows=$inline_blue_rows"

# The agent's conversion: same path, same size, new bytes.
printf '%s' "$blue_b64" | base64 -d >"$img_root/shot.png"
sleep 0.3

# Ctrl+O repaints the same placement from the file as it is now.
keys "$sid" C-o
overlay_fg=""
overlay_ready() {
	local capture
	capture="$(pane "$sid" -e)"
	# Before the transcript is up the pane still shows the inline screen,
	# whose six picture rows were painted red before the rewrite — enough to
	# stop this wait on the wrong screen.
	printf '%s\n' "$capture" | sed -E $'s/\x1b\\[[0-9;?]*[A-Za-z]//g' | grep -qF "Transcript" || return 1
	overlay_fg="$(block_fg "$capture")"
	[ "$(printf '%s\n' "$overlay_fg" | grep -c '38;2;')" -ge 6 ]
}
poll 4 overlay_ready
overlay_red_rows="$(printf '%s\n' "$overlay_fg" | grep -c '^38;2;255;0;0m$')"
overlay_blue_rows="$(printf '%s\n' "$overlay_fg" | grep -c '^38;2;0;0;255m$')"
note "Ctrl+O after the rewrite — red_rows=$overlay_red_rows blue_rows=$overlay_blue_rows"
pane "$sid" | grep -v '^$' | head -12
keys "$sid" C-o
sleep 0.5
tmux kill-session -t "$sid" 2>/dev/null
rm -rf "$img_root" "$sessions_root"

if [ "$img_listed" != 1 ] || [ "$img_loaded" != 1 ]; then
	fail "precondition — the seeded image session did not list/load (listed=$img_listed loaded=$img_loaded)"
fi
if [ "$inline_red_rows" -lt 6 ] || [ "$inline_blue_rows" -ne 0 ]; then
	fail "precondition — the red fixture did not paint red half-block rows inline (red=$inline_red_rows blue=$inline_blue_rows)"
fi
if [ "$overlay_blue_rows" -lt 6 ]; then
	fail "the picture was rewritten in place but the transcript drew $overlay_blue_rows blue rows — the stale encoding was served instead of the file as it is now"
fi
if [ "$overlay_red_rows" -ne 0 ]; then
	fail "the transcript still shows $overlay_red_rows red rows of the picture that was overwritten"
fi
