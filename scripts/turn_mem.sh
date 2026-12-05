#!/usr/bin/env bash
# 测量一段“粘贴过图片”的对话，每轮给运行中的 TUI 带来多少内存开销
#（docs/architecture/memory.md，“Every turn re-sent the picture”）。
#
# `paste_mem.sh` 量的是粘贴当下；本脚本是它的姊妹篇，量粘贴之后的每一轮。
# 它让真实二进制跑在 tmux + 虚拟 X server 中，由 `clipboard_owner` 示例提供
# 一张截图尺寸的 PNG；先粘贴一次并发送，然后发 N 条纯文本追问，而图片始终
# 留在上下文里——每条追问都会把它重发一遍——每一步之后从 /proc 采样
# VmRSS / VmHWM 以及常驻的 `[heap]`、匿名映射总量。若每轮都有残留，RSS
# 一列会持续攀升。
#
#   Xvfb :99 -screen 0 1280x800x24 &
#   cargo build && cargo build --example clipboard_owner
#   scripts/turn_mem.sh [bin] [WxH] [followups] [protocol]
#
#   bin        target/debug/zeroth
#   WxH        1920x1200（服务端提供的图片尺寸）
#   followups  5
#   protocol   halfblocks | kitty | sixel | iterm2（ZEROTH_IMAGE_PROTOCOL）
#
# 默认由 dummy 后端作答（它不会编码图片，因此作为对照组）。`LIVE=1` 则改用
# 真实 provider：在环境中设置 `ZEROTH_PROVIDER`、`ZEROTH_MODEL`（须支持视觉）
# 以及该 provider 的密钥变量——它们会原样传入。
# `TURN_MEM_DISPLAY` 选择 X display（默认 :99）。
set -uo pipefail

project="$(cd "$(dirname "$0")/.." && pwd)"
binary="${1:-$project/target/debug/zeroth}"
geometry="${2:-1920x1200}"
followups="${3:-5}"
protocol="${4:-halfblocks}"
width="${geometry%x*}"
height="${geometry#*x}"
owner="$project/target/debug/examples/clipboard_owner"
export DISPLAY="${TURN_MEM_DISPLAY:-:99}"

for path in "$binary" "$owner"; do
	if [ ! -x "$path" ]; then
		echo "turn_mem: $path not found — cargo build && cargo build --example clipboard_owner" >&2
		exit 2
	fi
done
if ! command -v tmux >/dev/null; then
	echo "turn_mem: tmux is required" >&2
	exit 2
fi
if [ "${LIVE:-0}" = 1 ] && { [ -z "${ZEROTH_PROVIDER:-}" ] || [ -z "${ZEROTH_MODEL:-}" ]; }; then
	echo "turn_mem: LIVE=1 needs ZEROTH_PROVIDER, ZEROTH_MODEL and the provider's key in the environment" >&2
	exit 2
fi

cfg="$(mktemp -d)"
session="turn_mem_$$"
cleanup() {
	tmux kill-session -t "$session" 2>/dev/null
	[ -n "${clip_pid:-}" ] && kill "$clip_pid" 2>/dev/null
	rm -rf "$cfg"
}
trap cleanup EXIT

# 启动剪贴板所有者，让它提供指定尺寸的图片
"$owner" "$width" "$height" >/dev/null 2>&1 &
clip_pid=$!
sleep 1.5
run_env="ZEROTH_CONFIG_DIR=$cfg ZEROTH_CHECKPOINTS=0 ZEROTH_PROJECT_CONFIG=0 ZEROTH_HISTORY_FILE=/dev/null ZEROTH_IMAGE_PROTOCOL=$protocol ZEROTH_IMAGE_CELL_SIZE=10x20 ZEROTH_STARTUP_DELAY_MS=100 DISPLAY=$DISPLAY"
if [ "${LIVE:-0}" != 1 ]; then
	run_env="$run_env ZEROTH_DUMMY=1"
fi
tmux new-session -d -s "$session" -x 140 -y 45 "env $run_env $binary"
sleep 2
pane_pid="$(tmux list-panes -t "$session" -F '#{pane_pid}')"
app_pid="$(pgrep -P "$pane_pid" | head -1)"
app_pid="${app_pid:-$pane_pid}"

rss() {
	awk '/VmRSS/{r=$2} /VmHWM/{h=$2} END{printf "RSS %6.1f MB  peak %6.1f MB", r/1024, h/1024}' /proc/"$app_pid"/status
}
maps() {
	# brk 堆、匿名映射（线程 arena 和大块分配）以及其余部分（二进制、库、
	# 文件）各自的常驻字节数。
	awk '/^[0-9a-f]+-[0-9a-f]+ /{name=$6; if(name=="")name="[anon]"} /^Rss:/{ if(name=="[heap]")h+=$2; else if(name=="[anon]")a+=$2; else o+=$2 } END{printf "heap %6.1f MB  anon %6.1f MB  other %6.1f MB", h/1024, a/1024, o/1024}' /proc/"$app_pid"/smaps
}
# 轮末总结形如 `{verb} for {n}s[ · …]`，动词每轮可能不同。
finished_turns() {
	tmux capture-pane -t "$session" -p -S -2000 | grep -cE "^[A-Z][a-z]+( [a-z]+)? for [0-9]+s( ·.*)?$"
}
await_turn() {
	local target="$1"
	for _ in $(seq 1 900); do
		if [ "$(finished_turns)" -ge "$target" ]; then return 0; fi
		sleep 0.2
	done
	echo "!! timed out waiting for turn $target" >&2
	tmux capture-pane -t "$session" -p -S -60 >&2
	return 1
}

echo "bin=$binary picture=${width}x${height} protocol=$protocol live=${LIVE:-0} pid=$app_pid"
echo "startup:      $(rss)   $(maps)"
tmux send-keys -t "$session" C-v
for _ in $(seq 1 100); do
	if tmux capture-pane -t "$session" -p | grep -q "\[Image #1\]"; then break; fi
	sleep 0.1
done
sleep 0.5
echo "paste:        $(rss)   $(maps)   file $(du -b "$cfg"/image-cache/*/1.png 2>/dev/null | cut -f1) bytes"
tmux send-keys -t "$session" -l " Reply with the single word OK."
tmux send-keys -t "$session" Enter
await_turn 1 || exit 1
sleep 1
echo "send image:   $(rss)   $(maps)"
for round in $(seq 1 "$followups"); do
	tmux send-keys -t "$session" -l "Reply with the single word OK ($round)."
	tmux send-keys -t "$session" Enter
	await_turn $((round + 1)) || exit 1
	sleep 1
	echo "followup $round:   $(rss)   $(maps)"
done
if tmux capture-pane -t "$session" -p -S -400 | grep -q "Failed to paste"; then
	echo "!! a paste FAILED:" >&2
	tmux capture-pane -t "$session" -p -S -400 | grep "Failed to paste" | head -2 >&2
	exit 1
fi
