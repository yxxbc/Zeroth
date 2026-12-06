#!/usr/bin/env bash
# Phase 107f — a picture whose file is gone holds no blank rows, and draws again once it is back

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# docs/ui/images.md, the vanished-file bug. The agent reads a screenshot it
# saved under /tmp; the machine reboots and /tmp is gone with it; resuming the
# session then painted a screenful of blank rows between the `Read image` cell
# and the reply. The cell's fact line still states the picture's size, so rows
# were reserved, but with no file there was nothing to paint into them. The
# boundary now re-checks every picture the conversation displays whenever the
# conversation is laid out from history — a --resume/--continue load and all
# purge rebuilds — and a missing picture reserves nothing.
#
# The seeded rollout reads `shot.png`, a 100x60 PNG that is NOT on disk, and a
# later message carries a Ctrl+V paste whose file IS present — the shared look
# is what restores a resumed paste's size, because a paste has no fact line to
# carry it. Half-blocks at a 5x10 cell, so either picture, when it draws, is
# exactly 6 rows (the Phase 107 footprint):
#
# 1. `--resume {id}` commits the transcript at startup, no rebuild: one blank
#    row between the read and its reply, as if no picture existed, and the
#    paste drawn under its bubble;
# 2. the `/resume` picker loads via the purge rebuild: same result, and so
#    does the Ctrl+O transcript built over it;
# 3. the file is written back and a resize rebuild draws the picture again;
# 4. the file is deleted mid-session and a resize rebuild takes its rows with
#    it, instead of leaving a blank block for the purge to leave unfilled.
sid="${S}_imagegone"
img_root="$(mktemp -d "$SMOKE_TMP/imagegone.XXXXXX")"
sessions_root="$(mktemp -d "$SMOKE_TMP/imggonesess.XXXXXX")"
day_dir="$sessions_root/2026/07/23"
mkdir -p "$day_dir"

# Phase 107's fixture: a 100x60 colour gradient crossed by a white diagonal.
# Its half-block rows are visible glyphs to `capture-pane`; a flat colour
# would paint as coloured spaces, which a plain capture cannot distinguish
# from blanks.
png_b64='iVBORw0KGgoAAAANSUhEUgAAAGQAAAA8CAIAAAAfXYiZAAADYUlEQVR4Ae3AA6AkWZbG8f937o3IzKdyS2Oubdu2bdu2bdu2bWmMnpZKr54yMyLu+Xa3anqmhztr1a/aLvqjQguy0IIstCALLchCK7QgCy3IQguy0IIstEILstCCLLQgCy3IQguy0AotyEILstCCLLQgC63Qgiy0IAstyEILstCCLLRCC7LQgiy0IAstyEIrtCALLchCC7LQgiy0IAut0IIstCALLchCC7KQBQIKBBQIKBBQIKBAgYACAQUCCgQUqOr+JCpX/QsAqFSu+pcBUKk80P7+6x3f/lWuei4AVDoeaPvkb5SOq54bAJXKVf8yACqVF+Kuu9765ht+gqsAqFReiBtu+elSuQoAKh1X/csAqFRedE984ns85lHfw/9DAFQqL7pHvdj3ReX/IwAqlav+ZQBUOv7N/vzPP/QVX/7r+f8AgErl3+zlX/kbo/L/AgCVylX/MgAqlf8ov/3bn/h6r/1F/J8EQKXjP8prv8GXlo7/mwCoVK76lwFQqfwn+bmf+7y3fotP5f8GACqV/yRv8TafUSr/RwBQ6bjqXwZApfJf4wd/8Kvf/V0/kv+lAKhU/mu863t+dFT+twKgUrnqXwZApeO/xbd8y3d8yAe9D/9bAFCp/Lf4oA97v6j8rwFApXLVvwyASuV/gq/4ih/5xI97e/7HAqDS8T/Bx33yO5WO/7kAqFSu+pcBUKn8D/TZn/2Ln/fZb8T/HABUKv8Dffbnv2mp/A8CQKXjqn8ZAJXK/3wf93G/91Vf8Wr8NwKgUvmf7yu+5jWi8t8JgErlqn8ZAJWO/3U+8AP/+tu/9SX5rwRApfK/zrd+50tH5b8UAJXKVf8yACqV/+3e9V2f8iM/+BD+UwFQ6fjf7gd/7OGl4z8XAJXKVf8yACqV/2Pe4i3u/cWfO81/LAAqlf9jfu6Xri2V/2AAVDqu+pcBUKn83/bar330u789598JgErl/7bf/v2NqPx7AVCpXPUvA6DS8f/Ky72c/+ovxL8WAJXK/yt/8TeKyr8aAJXKVf8yACqV/88e9Sg/5YniXwRApeP/syc+TaXjXwZApXLVvwyASuWqZ7nhBt97l3heAFQqVz3LXfepVJ4PACodV/3LAKhUrnpBtrd9uC8AACqVq16Q/aWiAgBApXLVvwyAfwRqc6dvjMnyQgAAAABJRU5ErkJggg=='
printf '%s' "$png_b64" | base64 -d >"$img_root/pasted.png"
rollout="$day_dir/rollout-2026-07-23T10-00-00-107f0000.jsonl"
{
	printf '{"timestamp":"2026-07-23T10:00:00.000Z","type":"session_meta","payload":{"id":"smoke-107f","timestamp":"2026-07-23T10:00:00.000Z","cwd":"%s","model":"dummy_model_name","originator":"zeroth","version":"0.1.0"}}\n' "$img_root"
	printf '{"timestamp":"2026-07-23T10:00:01.000Z","type":"message","payload":{"role":"user","text":"look at shot.png","timestamp":"10:00 AM"}}\n'
	printf '{"timestamp":"2026-07-23T10:00:02.000Z","type":"tool","payload":{"name":"Read","args":"%s/shot.png","ok":true,"output":"Read image (PNG, 100x60, 922 B)","timestamp":"10:00 AM","shell":false,"truncated":false,"arguments":"{\\"path\\":\\"%s/shot.png\\"}"}}\n' "$img_root" "$img_root"
	printf '{"timestamp":"2026-07-23T10:00:03.000Z","type":"message","payload":{"role":"assistant","text":"That is the desktop.","timestamp":"10:00 AM"}}\n'
	printf '{"timestamp":"2026-07-23T10:00:04.000Z","type":"message","payload":{"role":"user","text":"[Image #1] and this one","timestamp":"10:01 AM","images":["%s/pasted.png"]}}\n' "$img_root"
	printf '{"timestamp":"2026-07-23T10:00:05.000Z","type":"message","payload":{"role":"assistant","text":"A gradient.","timestamp":"10:01 AM"}}\n'
} >"$rollout"
img_env="$CFG_ENV_NOHIST ZEROTH_SESSIONS_DIR=$sessions_root ZEROTH_IMAGE_PROTOCOL=halfblocks ZEROTH_IMAGE_CELL_SIZE=5x10 ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS"

# rows_span CAPTURE START END [nonblank] — count the lines between the line
# containing START and the line containing END. START/END are plain
# substrings (index, not regex), so punctuation in them is literal. With
# `nonblank` set only non-empty lines count. The END line itself is excluded;
# START's own line is too.
rows_span() {
	printf '%s\n' "$1" | awk -v start="$2" -v end="$3" -v only_nonblank="${4:-0}" '
		!active && index($0, start) { active = 1; next }
		active && index($0, end) { exit }
		active && (!only_nonblank || NF) { n++ }
		END { print n + 0 }
	'
}
# Every row between the `Read image` cell and the reply, blanks included:
# 1 when the picture is absent (just the item's spacer), 8 when it is present
# (spacer, 6 picture rows, spacer). The bug showed 8 blank rows.
read_to_reply_rows() { rows_span "$1" "Read image (PNG, 100x60" "That is the desktop"; }
# Only the picture's own (non-blank) rows under the read.
picture_rows_under_read() { rows_span "$1" "Read image (PNG, 100x60" "That is the desktop" 1; }
# The pasted picture's non-blank rows under its bubble.
paste_rows() { rows_span "$1" "[Image #1] and this one" "A gradient" 1; }

# 1. `--resume {id}`: the startup load commits the transcript beneath the
#    banner, without a rebuild.
launch -c "$img_root" "$sid" 100 30 "env $img_env $BIN_ABS --resume 107f0000"
gone_cli_loaded=0
if wait_for 6 "$sid" -S -60 -- -F "A gradient"; then
	gone_cli_loaded=1
fi
resumed_cli="$(pane "$sid" -S -60)"
resumed_cli_between="$(read_to_reply_rows "$resumed_cli")"
resumed_cli_paste="$(paste_rows "$resumed_cli")"
dump "--resume with the read's file gone — rows between: $resumed_cli_between, paste rows: $resumed_cli_paste" "$resumed_cli"
tmux kill-session -t "$sid" 2>/dev/null

# 2. The `/resume` picker loads the same session through a purge rebuild.
launch -c "$img_root" "$sid" 100 30 "env $img_env $BIN_ABS"
type_text "$sid" "/resume"
sleep 0.3
keys "$sid" Enter
gone_listed=0
# The picker derives its title from the first user message: "look at shot"
# (docs/state/resume.md).
if wait_for 4 "$sid" -F "look at shot"; then
	gone_listed=1
fi
keys "$sid" Enter # load it
gone_picker_loaded=0
if wait_for 6 "$sid" -S -60 -- -F "A gradient"; then
	gone_picker_loaded=1
fi
resumed_picker="$(pane "$sid" -S -60)"
resumed_picker_between="$(read_to_reply_rows "$resumed_picker")"
resumed_picker_paste="$(paste_rows "$resumed_picker")"
dump "/resume with the read's file gone — rows between: $resumed_picker_between, paste rows: $resumed_picker_paste" "$resumed_picker"

# The Ctrl+O transcript, built through its own cache, must agree. It opens
# pinned to the bottom, so jump Home before measuring.
keys "$sid" C-o
gone_overlay_open=0
if wait_for 4 "$sid" -F "Transcript"; then
	gone_overlay_open=1
fi
keys "$sid" Home
overlay_frame=""
overlay_shows_no_gap() {
	overlay_frame="$(pane "$sid")"
	[ "$(read_to_reply_rows "$overlay_frame")" -eq 1 ]
}
poll 3 overlay_shows_no_gap
resumed_overlay_between="$(read_to_reply_rows "$overlay_frame")"
dump "Ctrl+O over the resumed session — rows between: $resumed_overlay_between" "$overlay_frame"
keys "$sid" C-o
wait_for 4 "$sid" -F "dummy_model_name ·" || fail "Ctrl+O did not close"

# 3. The file comes back; the resize rebuild finds it and draws it.
printf '%s' "$png_b64" | base64 -d >"$img_root/shot.png"
tmux resize-window -t "$sid" -x 96 -y 30
back_frame=""
back_picture_drawn() {
	back_frame="$(pane "$sid" -S -60)"
	[ "$(picture_rows_under_read "$back_frame")" -eq 6 ]
}
poll 4 back_picture_drawn
back_picture_rows="$(picture_rows_under_read "$back_frame")"
dump "the file written back, a resize rebuilt — picture rows: $back_picture_rows" "$back_frame"

# 4. The file disappears again mid-session: the next rebuild drops the
#    encoded picture with the scrollback, so its rows must go too.
rm -f "$img_root/shot.png"
tmux resize-window -t "$sid" -x 100 -y 30
again_frame=""
again_rows_gone() {
	again_frame="$(pane "$sid" -S -60)"
	[ "$(read_to_reply_rows "$again_frame")" -eq 1 ]
}
poll 4 again_rows_gone
again_between="$(read_to_reply_rows "$again_frame")"
dump "the file deleted, a resize rebuilt — rows between: $again_between" "$again_frame"

if [ "$gone_cli_loaded" != 1 ] || [ "$gone_listed" != 1 ] || [ "$gone_picker_loaded" != 1 ]; then
	fail "precondition — the seeded session did not load (--resume=$gone_cli_loaded listed=$gone_listed picker=$gone_picker_loaded)"
fi
expect_eq "$resumed_cli_between" 1 "--resume held blank rows for a picture whose file is gone"
expect_eq "$resumed_picker_between" 1 "the /resume picker held blank rows for a picture whose file is gone"
expect_eq "$resumed_cli_paste" 0 "--resume drew unexpected rows for a pasted picture"
expect_eq "$resumed_picker_paste" 0 "the /resume picker drew unexpected rows for a pasted picture"
expect_eq "$gone_overlay_open" 1 "precondition — Ctrl+O did not open the transcript"
expect_eq "$resumed_overlay_between" 1 "the Ctrl+O transcript held blank rows for a picture whose file is gone"
expect_eq "$back_picture_rows" 6 "the picture did not draw again once its file was back"
expect_eq "$again_between" 1 "a rebuild after the file was deleted kept a blank block where the picture was"
