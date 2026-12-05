#!/usr/bin/env bash
# 针对“重绘时隐藏光标”修复的定向 Red→Green 探针（背景见 term.rs：整帧重绘期间
# 隐藏硬件光标，避免 resize/reflow 时 kitty 的光标拖影从顶部划出）。
# 做法是让真实二进制跑在 tmux 里，完成一轮对话，然后在改变终端尺寸期间录下
# 原始输出流（pipe-pane，与 smoke.sh 的 Phase 15 相同）。改变尺寸会触发 Purge
# reflow：先把光标归位到顶部（ESC[H），再清屏（ESC[2J/ESC[3J）。断言 reflow
# 在清屏之前隐藏光标（ESC[?25l），并在之后重新显示（ESC[?25h）。
#
# 修复前：reflow 只在末尾显示光标，resize 帧里根本不会出现 ESC[?25l，探针失败
# （Red）。修复后：帧以 Hide 开头，探针通过（Green）。
#
# 用法：scripts/cursor_hide_check.sh [二进制路径]
set -uo pipefail

BIN="${1:-target/debug/zeroth}"
if [ ! -x "$BIN" ]; then
	echo "FAIL: binary not found at $BIN (run: cargo build)" >&2
	exit 1
fi

S="curhide_$$"
# 一轮对话结束时会提交一句总结，动词取决于当轮实际动作（与 scripts/smoke/lib.sh
# 中的正则一致；app::tests::turn 把每一份副本都钉在 STATUS_VERBS 上）。
SUMMARY_RE='(Worked|Generated|Pondered|Cooked|Brewed|Crunched|Conjured|Churned|Computed|Synthesized) for [0-9]'
CFG="$(mktemp -d)"
RAW="$(mktemp)"
cleanup() {
	tmux kill-session -t "$S" 2>/dev/null
	rm -rf "$CFG" 2>/dev/null
	rm -f "$RAW" 2>/dev/null
}
trap cleanup EXIT

APP="env ZEROTH_CONFIG_DIR=$CFG ZEROTH_STARTUP_DELAY_MS=200 $BIN"

tmux new-session -d -s "$S" -x 80 -y 24 "$APP"
sleep 0.5
# 先跑完一轮，让屏幕上有真实对话内容、输入框沉到底部——此时 resize reflow
# 需要移动的光标距离最长，是拖影最容易出现的场景。
tmux send-keys -t "$S" -l "hello there"
sleep 0.2
tmux send-keys -t "$S" Enter
done_seen=0
for _ in $(seq 1 80); do # 最多等约 8 秒，直到总结出现
	if tmux capture-pane -t "$S" -p | grep -qE "^$SUMMARY_RE"; then
		done_seen=1
		break
	fi
	sleep 0.1
done
if [ "$done_seen" -ne 1 ]; then
	echo "FAIL: precondition — the turn never finished, cannot probe the resize reflow" >&2
	exit 1
fi

# 开始录制应用的原始输出，然后连续改变宽和高（宽高都变才会触发 Purge reflow，
# 它会从历史重建界面，并先把光标归位到顶部）。
tmux pipe-pane -t "$S" -o "cat > $RAW"
sleep 0.2
tmux resize-window -t "$S" -x 100 -y 30
sleep 0.6
tmux resize-window -t "$S" -x 72 -y 20
sleep 0.6
tmux pipe-pane -t "$S" # 停止录制

# 把原始流切成 token：每个光标 Hide/Show 和每次清屏/归位各占一行（NR 顺序即
# 流中顺序），之后只需比较这些行号的先后。
read -r result < <(sed \
	-e $'s/\x1b\[?25l/\\\n@HIDE@\\\n/g' \
	-e $'s/\x1b\[?25h/\\\n@SHOW@\\\n/g' \
	-e $'s/\x1b\[2J/\\\n@CLR@\\\n/g' \
	-e $'s/\x1b\[3J/\\\n@CLR@\\\n/g' \
	-e $'s/\x1b\[H/\\\n@HOME@\\\n/g' \
	"$RAW" | awk '
	/@HIDE@/ { hide++; if (first_hide == 0) first_hide = NR; next }
	/@SHOW@/ { show++; if (first_show == 0) first_show = NR; last_show = NR; next }
	/@CLR@/  { clr++;  if (first_clr  == 0) first_clr  = NR; next }
	/@HOME@/ { home++; if (first_home == 0) first_home = NR; next }
	END {
		printf "hide=%d show=%d clr=%d home=%d first_hide=%d first_clr=%d first_home=%d last_show=%d",
			hide+0, show+0, clr+0, home+0,
			first_hide+0, first_clr+0, first_home+0, last_show+0
	}')

echo "resize reflow raw-stream tokens: $result"
eval "$result"

status=0
if [ "${clr:-0}" -eq 0 ] && [ "${home:-0}" -eq 0 ]; then
	echo "FAIL: precondition — the resize produced no clear/home in the captured stream (did the reflow run?)" >&2
	status=1
fi
if [ "${hide:-0}" -eq 0 ]; then
	echo "FAIL: the resize reflow never HID the cursor (no ESC[?25l) — kitty's cursor-trail will streak from the top" >&2
	status=1
fi
# 隐藏必须发生在清屏/归位之前，否则终端会把可见光标拖到顶部。
earliest_move=0
if [ "${first_clr:-0}" -ne 0 ]; then earliest_move="$first_clr"; fi
if [ "${first_home:-0}" -ne 0 ] && { [ "$earliest_move" -eq 0 ] || [ "$first_home" -lt "$earliest_move" ]; }; then
	earliest_move="$first_home"
fi
if [ "${hide:-0}" -ne 0 ] && [ "$earliest_move" -ne 0 ] && [ "${first_hide:-0}" -gt "$earliest_move" ]; then
	echo "FAIL: the cursor was hidden ($first_hide) only AFTER the screen was homed/cleared ($earliest_move) — the trail already fired" >&2
	status=1
fi
# 末尾还要重新显示（回到输入框位置），不能一直藏着。
if [ "${show:-0}" -eq 0 ]; then
	echo "FAIL: the resize reflow never SHOWED the cursor again (ESC[?25h) — the composer cursor would stay hidden" >&2
	status=1
fi
if [ "${hide:-0}" -ne 0 ] && [ "${last_show:-0}" -ne 0 ] && [ "${first_hide:-0}" -gt "${last_show:-0}" ]; then
	echo "FAIL: the final Show came before the Hide — the cursor is left hidden after the reflow" >&2
	status=1
fi

if [ "$status" -eq 0 ]; then
	echo "PASS: the resize reflow hides the cursor before homing/clearing the screen and reshows it at the end (no cursor-trail streak)."
fi
exit "$status"
