#!/usr/bin/env bash
# 在 tmux 里对着**真实** provider 驱动 TUI，并断言实时流式显示没有散架：
# 回复能流进 scrollback，一轮对话以总结收尾，流式中途按 Esc 中断后会话仍然
# 正常，流式中途改变窗口尺寸会重排且不 panic，`[PROMPT]` 命令行快捷方式能
# 从命令行起一轮真实对话（`--resume {id}` 还能接着跑）。
#
# 离线的 `smoke.sh` 用 dummy 后端验证终端边界；本脚本是它在流式管线上的
# 实测姊妹版——真实 SSE 分块边界、真实 markdown（代码围栏、表格、emoji/CJK）、
# 真实首 token 延迟。每跑一次花费几分钱。
#
#   OPENROUTER_API_KEY=sk-or-… scripts/live_smoke.sh [target/debug/zeroth]
#
# `ZEROTH_LIVE_PROVIDER` 可选 providers.toml 中的任一 provider（默认
# openrouter）；其密钥从该 provider 的默认变量读取——`<ID_UPPERCASE>_API_KEY`，
# 例如 `a0_venice` 读 `A0_VENICE_API_KEY`——模型由 `ZEROTH_LIVE_MODEL` 指定
#（默认 openai/gpt-4o-mini，只有 OpenRouter 提供，换 provider 时必须显式指定）。
#
#   ZEROTH_LIVE_PROVIDER=a0_venice A0_VENICE_API_KEY=sk-a0-… \
#   ZEROTH_LIVE_MODEL=llama-3.3-70b scripts/live_smoke.sh
#   ZEROTH_LIVE_PROVIDER=venice VENICE_API_KEY=… \
#   ZEROTH_LIVE_MODEL=llama-3.3-70b scripts/live_smoke.sh
set -uo pipefail

provider="${ZEROTH_LIVE_PROVIDER:-openrouter}"
key_name="$(printf '%s' "$provider" | tr '[:lower:]-' '[:upper:]_')_API_KEY"
api_key="${!key_name:-}"
if [ -z "$api_key" ]; then
	echo "live_smoke: set $key_name to run (never committed)" >&2
	exit 2
fi
if [ "$provider" != "openrouter" ] && [ -z "${ZEROTH_LIVE_MODEL:-}" ]; then
	echo "live_smoke: set ZEROTH_LIVE_MODEL to a model $provider serves" >&2
	exit 2
fi

binary="${1:-target/debug/zeroth}"
if [ ! -x "$binary" ]; then
	echo "live_smoke: $binary not found — cargo build first" >&2
	exit 2
fi
model="${ZEROTH_LIVE_MODEL:-openai/gpt-4o-mini}"
base="zeroth_live_$$"
# 已落盘的轮次总结，动词取决于这一轮最终以什么动作结束：实时对话可能超过
# 30 秒、停在更靠后的动词上（与 scripts/smoke/lib.sh 中的行一致；
# `app::tests::turn` 把所有副本都钉在 `STATUS_VERBS` 上）。
SUMMARY_RE='(Worked|Generated|Pondered|Cooked|Brewed|Crunched|Conjured|Churned|Computed|Synthesized) for [0-9]'

# 独立的配置目录，确保运行不会碰到（也不会被）真实的 ~/.zeroth 影响；
# checkpoints/history/project-config 全关以保证封闭性；sessions 目录也放在
# 其中（Phase L4 要 resume 一个）；provider 用环境变量注入密钥。工具关闭：
# 这里的每个阶段都只关心流式**文本**，而模型若用 `bash` 调用来回答“打印
# ZEBRAFISH”，就会停在权限询问上（在 Venice 上用 gpt-4o-mini 实测过）。
cfg="$(mktemp -d)"
sessions=( "$base" "${base}_int" "${base}_resize" "${base}_prompt" )
cleanup() {
	local name
	for name in "${sessions[@]}"; do tmux kill-session -t "$name" 2>/dev/null; done
	rm -rf "$cfg" 2>/dev/null
}
trap cleanup EXIT

launch="env ZEROTH_CONFIG_DIR=$cfg ZEROTH_SESSIONS_DIR=$cfg/sessions ZEROTH_CHECKPOINTS=0 \
ZEROTH_PROJECT_CONFIG=0 ZEROTH_HISTORY_FILE=/dev/null ZEROTH_TOOLS=0 \
ZEROTH_PROVIDER=$provider ZEROTH_MODEL=$model $key_name=$api_key $binary"

fail() {
	echo "FAIL: $1" >&2
	shift
	local extra
	for extra in "$@"; do
		printf '%s\n' "--- $extra" >&2
	done
	exit 1
}

# 抓取 pane 及其 scrollback，轮询到出现 $2，最多等 $3 秒。
await_text() {
	local session="$1" needle="$2" limit="${3:-90}" screen=""
	local tries=$((limit * 2)) _
	for _ in $(seq 1 "$tries"); do
		screen="$(tmux capture-pane -t "$session" -p -S -400 2>/dev/null)"
		if printf '%s' "$screen" | grep -qF "$needle"; then
			printf '%s' "$screen"
			return 0
		fi
		sleep 0.5
	done
	printf '%s' "$screen"
	return 1
}

# 抓取 pane 及其 scrollback，轮询到累计 $2 条总结行（即这么多轮已收尾）。
await_done() {
	local session="$1" want="$2" limit="${3:-90}" screen=""
	local tries=$((limit * 2)) _
	for _ in $(seq 1 "$tries"); do
		screen="$(tmux capture-pane -t "$session" -p -S -400 2>/dev/null)"
		if [ "$(printf '%s\n' "$screen" | grep -cE "^$SUMMARY_RE")" -ge "$want" ]; then
			printf '%s' "$screen"
			return 0
		fi
		sleep 0.5
	done
	printf '%s' "$screen"
	return 1
}

assert_alive() {
	printf '%s' "$1" | grep -q "panicked at" && fail "$2: the binary panicked" "$1"
	return 0
}

echo "live_smoke: provider $provider, model $model"

# --- Phase L1：一段“酷刑”回复流式输出、渲染并收尾 ---------------------------
tmux new-session -d -s "$base" -x 100 -y 30 "$launch"
sleep 1.5
PROMPT1="Reply with exactly: a level-2 heading; one paragraph containing a **bold** phrase and the bare URL https://example.com/live ; a fenced python code block of 6 lines; a GFM pipe table (leading pipes) with 2 columns and 2 data rows, one cell holding 🎮 and one holding 世界; and a closing line. No other text."
tmux send-keys -t "$base" -l "$PROMPT1"
sleep 0.3
tmux send-keys -t "$base" Enter

screen="$(await_done "$base" 1 120)" || fail "L1: the turn never settled" "$screen"
assert_alive "$screen" "L1"
printf '%s' "$screen" | grep -qF "❯ Reply with exactly" || fail "L1: the user echo committed" "$screen"
# 流式 markdown 确实渲染出来了：表格成了网格，围栏被隐藏（若出现裸 ``` 说明
# 渲染器崩了）。
printf '%s' "$screen" | grep -q "│" || fail "L1: the streamed table rendered as a grid" "$screen"
printf '%s' "$screen" | grep -qF '```' && fail "L1: a raw fence leaked into the render" "$screen"
printf '%s' "$screen" | grep -qF "世界" || fail "L1: the CJK cell survived" "$screen"
printf '%s' "$screen" | grep -qF "https://example.com/live" || fail "L1: the URL rendered" "$screen"
# 会话底栏显示真实模型——证明确实走的是实时后端。
view="$(tmux capture-pane -t "$base" -p)"
printf '%s' "$view" | grep -qF "$model" || fail "L1: the footer names the live model" "$view"
echo "PASS: L1 live torture reply streamed and settled"
tmux kill-session -t "$base" 2>/dev/null

# --- Phase L2：Esc 干净地中断实时流 ------------------------------------------
interrupt="${base}_int"
tmux new-session -d -s "$interrupt" -x 100 -y 30 "$launch"
sleep 1.5
tmux send-keys -t "$interrupt" -l "Concatenate ZEBRA and FISH into one word and print it, then count from 1 to 300, one number per line. No other text."
sleep 0.3
tmux send-keys -t "$interrupt" Enter
# 等到回复内容真正开始流：拼接词只存在于模型输出里——回显的提问是拆开写的，
# 状态行的 token 计数也伪造不出来（若在首个分块前按 Esc，按设计会走
# interrupt-UNDO 路径：没有提示，消息回到输入框）。
screen="$(await_text "$interrupt" "ZEBRAFISH" 60)" || fail "L2: the stream never started" "$screen"
tmux send-keys -t "$interrupt" Escape
screen="$(await_text "$interrupt" "Conversation interrupted" 20)" || fail "L2: no interrupt notice" "$screen"
assert_alive "$screen" "L2"
# 应用仍然活着且空闲：输入提示还在屏幕上。
view="$(tmux capture-pane -t "$interrupt" -p)"
printf '%s' "$view" | grep -qF "$model" || fail "L2: the session survived the interrupt" "$view"
echo "PASS: L2 Esc interrupted the live stream cleanly"
tmux kill-session -t "$interrupt" 2>/dev/null

# --- Phase L3：流式中途 resize，重排且不 panic -------------------------------
resize_sess="${base}_resize"
tmux new-session -d -s "$resize_sess" -x 100 -y 30 "$launch"
sleep 1.5
tmux send-keys -t "$resize_sess" -l "Write a 150-word paragraph about rivers, then a fenced rust code block of 10 lines. No other text."
sleep 0.3
tmux send-keys -t "$resize_sess" Enter
screen="$(await_text "$resize_sess" "river" 60)" || fail "L3: the stream never started" "$screen"
# 流式中途做两次实时 resize：先变窄，再变宽（走 purge-rebuild 路径）。
tmux resize-window -t "$resize_sess" -x 60 -y 24 2>/dev/null || tmux set-option -t "$resize_sess" -g default-size 60x24
sleep 1
tmux resize-window -t "$resize_sess" -x 100 -y 30 2>/dev/null
screen="$(await_done "$resize_sess" 1 120)" || fail "L3: the turn never settled after resizes" "$screen"
assert_alive "$screen" "L3"
echo "PASS: L3 mid-stream resizes reflowed and the turn settled"
tmux kill-session -t "$resize_sess" 2>/dev/null

# --- Phase L4：[PROMPT] 命令行快捷方式起一轮真实对话，--resume {id} "…" 接着
# 跑（docs/cli/cli.md）---------------------------------------------------------
prompt_sess="${base}_prompt"
# 用独立的 sessions 目录（L1–L3 把各自的记录写进了共享目录），这样下面检查
# 只有一个 rollout 文件时，只统计本阶段的对话；APP 中后出现的 `env` 赋值会
# 覆盖前面的同名变量。
l4_sessions="$cfg/sessions-l4"
launch_l4="$launch"
launch_l4="${launch_l4/ $binary/ ZEROTH_SESSIONS_DIR=$l4_sessions $binary}"
tmux new-session -d -s "$prompt_sess" -x 100 -y 30 "$launch_l4 \"Reply with exactly the single word PROMPTOK and nothing else.\"; echo LIVE_APP_EXITED; sleep 60"
screen="$(await_done "$prompt_sess" 1 120)" || fail "L4: the command-line prompt's turn never settled" "$screen"
assert_alive "$screen" "L4"
printf '%s' "$screen" | grep -qF "❯ Reply with exactly the single word PROMPTOK" || fail "L4: the prompt was not committed as the user bubble" "$screen"
printf '%s' "$screen" | grep -q "PROMPTOK" || fail "L4: the reply to the command-line prompt never streamed" "$screen"
tmux send-keys -t "$prompt_sess" C-c
screen="$(await_text "$prompt_sess" "LIVE_APP_EXITED" 20)" || fail "L4: the app did not exit on Ctrl+C" "$screen"
printf '%s' "$screen" | grep -qF "Resume this session with:" || fail "L4: no resume hint after the shortcut's session" "$screen"
resume_id="$(printf '%s\n' "$screen" | sed -n 's/.*--resume \([a-f0-9-]*\).*/\1/p' | tail -1)"
[ -n "$resume_id" ] || fail "L4: no --resume {id} line under the hint" "$screen"
tmux kill-session -t "$prompt_sess" 2>/dev/null
tmux new-session -d -s "$prompt_sess" -x 100 -y 30 "$launch_l4 --resume $resume_id \"Now reply with exactly the single word RESUMEOK and nothing else.\"; echo LIVE_APP_EXITED; sleep 60"
screen="$(await_text "$prompt_sess" "RESUMEOK" 120)" || fail "L4: the resumed session's prompt turn never streamed" "$screen"
assert_alive "$screen" "L4"
printf '%s' "$screen" | grep -qF "❯ Reply with exactly the single word PROMPTOK" || fail "L4: --resume {id} did not reload the first turn above the new one" "$screen"
# 重新载入的 transcript 已经带上第一轮的总结，所以新轮次的收尾是第二条总结——
# 要计数，不能只匹配一条。
screen="$(await_done "$prompt_sess" 2 120)" || fail "L4: the resumed prompt turn never settled (the reloaded summary and the new one should both show)" "$screen"
[ "$(find "$l4_sessions" -type f -name 'rollout-*.jsonl' | wc -l | tr -d ' ')" = "1" ] || fail "L4: the prompt turns should append to ONE rollout file"
echo "PASS: L4 the command-line prompt ran live and --resume {id} continued it"
tmux kill-session -t "$prompt_sess" 2>/dev/null

echo "live_smoke: all phases passed"
