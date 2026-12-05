#!/usr/bin/env bash
# 测量 Ctrl+V 粘贴图片给运行中的 TUI 增加多少常驻内存
#（docs/architecture/memory.md，“Pasting a screenshot”；docs/input/image-paste.md，“Measuring”）。
#
# 让真实二进制跑在 tmux + 虚拟 X server 里，由 `clipboard_owner` 示例像截图
# 工具那样把截图尺寸的 PNG 放上剪贴板（image/png，INCR 分段），每次粘贴后从
# /proc 采样 VmRSS / VmHWM；带 `send` 时，每轮把图片发给（dummy）模型之后再
# 采样一次。
#
#   Xvfb :99 -screen 0 1280x800x24 &
#   cargo build && cargo build --example clipboard_owner
#   scripts/paste_mem.sh [bin] [WxH] [pastes] [protocol] [send]
#
#   bin       target/debug/zeroth
#   WxH       1920x1080（服务端提供的图片尺寸）
#   pastes    3
#   protocol  halfblocks | kitty | sixel | iterm2（ZEROTH_IMAGE_PROTOCOL）
#   send      0 | 1 — 每张粘贴的图片也发送一轮
#
# `PASTE_MEM_DISPLAY` 选择 X display（默认 :99）。
set -uo pipefail

project="$(cd "$(dirname "$0")/.." && pwd)"
binary="${1:-$project/target/debug/zeroth}"
geometry="${2:-1920x1080}"
pastes="${3:-3}"
protocol="${4:-halfblocks}"
do_send="${5:-0}"
width="${geometry%x*}"
height="${geometry#*x}"
owner="$project/target/debug/examples/clipboard_owner"
export DISPLAY="${PASTE_MEM_DISPLAY:-:99}"

for path in "$binary" "$owner"; do
	if [ ! -x "$path" ]; then
		echo "paste_mem: $path not found — cargo build && cargo build --example clipboard_owner" >&2
		exit 2
	fi
done
if ! command -v tmux >/dev/null; then
	echo "paste_mem: tmux is required" >&2
	exit 2
fi

cfg="$(mktemp -d)"
session="paste_mem_$$"
# 已收尾轮次的总结，动词不限：第 i 轮就是第 i 条总结行，而不是某个动词的第 i
# 条（与 scripts/smoke/lib.sh 中的行一致；`app::tests::turn` 把所有副本都钉在
# `STATUS_VERBS` 上）。
SUMMARY_RE='(Worked|Generated|Pondered|Cooked|Brewed|Crunched|Conjured|Churned|Computed|Synthesized) for [0-9]'
cleanup() {
	tmux kill-session -t "$session" 2>/dev/null
	[ -n "${clip_pid:-}" ] && kill "$clip_pid" 2>/dev/null
	rm -rf "$cfg"
}
trap cleanup EXIT

"$owner" "$width" "$height" >/dev/null 2>&1 &
clip_pid=$!
sleep 1.5
run_env="ZEROTH_CONFIG_DIR=$cfg ZEROTH_DUMMY=1 ZEROTH_CHECKPOINTS=0 ZEROTH_PROJECT_CONFIG=0 ZEROTH_HISTORY_FILE=/dev/null ZEROTH_IMAGE_PROTOCOL=$protocol ZEROTH_IMAGE_CELL_SIZE=10x20 ZEROTH_STARTUP_DELAY_MS=100 DISPLAY=$DISPLAY"
tmux new-session -d -s "$session" -x 140 -y 45 "env $run_env $binary"
sleep 1.5
pane_pid="$(tmux list-panes -t "$session" -F '#{pane_pid}')"
app_pid="$(pgrep -P "$pane_pid" | head -1)"
app_pid="${app_pid:-$pane_pid}"

rss() {
	awk '/VmRSS/{r=$2} /VmHWM/{h=$2} END{printf "RSS %6.1f MB  peak %6.1f MB", r/1024, h/1024}' /proc/"$app_pid"/status
}

echo "bin=$binary picture=${width}x${height} protocol=$protocol pid=$app_pid"
echo "startup:   $(rss)"
for round in $(seq 1 "$pastes"); do
	tmux send-keys -t "$session" C-v
	for _ in $(seq 1 100); do
		if tmux capture-pane -t "$session" -p | grep -q "\[Image #$round\]"; then break; fi
		sleep 0.1
	done
	sleep 0.5
	echo "paste $round:   $(rss)"
	if [ "$do_send" = 1 ]; then
		tmux send-keys -t "$session" -l " describe"
		tmux send-keys -t "$session" Enter
		for _ in $(seq 1 100); do
			if [ "$(tmux capture-pane -t "$session" -p -S -400 | grep -cE "^$SUMMARY_RE")" -ge "$round" ]; then break; fi
			sleep 0.1
		done
		sleep 0.5
		echo "  sent $round: $(rss)"
	fi
done
if tmux capture-pane -t "$session" -p -S -200 | grep -q "Failed to paste"; then
	echo "!! a paste FAILED:" >&2
	tmux capture-pane -t "$session" -p -S -200 | grep "Failed to paste" | head -2 >&2
	exit 1
fi
