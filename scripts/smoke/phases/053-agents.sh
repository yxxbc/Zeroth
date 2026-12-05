#!/usr/bin/env bash
# Phase 53 — the Agent tool

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Agent 工具（docs/agents/agent-tool.md）——dummy 的脚本化双 agent 演示。
# 提到 "agents" 的提示会宣告一个前台 agent 组：它“运行”期间（AGENT_DELAY），
# 状态条显示蓝色 `● Running 2 agents…` 树，每个 agent 带 `⎿ Initializing…`，
# 页脚花名册列出 `● main` 和两条 `◯ general-purpose …`；落定时提交
# `● 2 agents finished (ctrl+o to expand)` 树与 `⎿ Done` 行；Ctrl+O 转录把
# 每个 agent 展开成 `● Agent({description})`，带 `⎿ Prompt:` 块和
# `⎿ Done (…)` 页脚；停留期结束后花名册行扫除。
SESSION="${S}_agents"
launch "$SESSION" 100 44
submit "$SESSION" "call agents for the weather"

# 组“运行”期间每 0.05s 抓一帧，等运行树、main 行和初始化行同框。
await_live_group() {
	local frame=""
	for _ in $(seq 1 120); do # 该组“运行” AGENT_DELAY（1.6s）
		frame="$(tmux capture-pane -t "$SESSION" -p)"
		if printf '%s' "$frame" | grep -qF "Running 2 agents…" &&
			printf '%s' "$frame" | grep -qF "● main" &&
			printf '%s' "$frame" | grep -qF "Initializing…"; then
			break
		fi
		sleep 0.05
	done
	printf '%s' "$frame"
}
LIVE_FRAME="$(await_live_group)"
echo "==== Phase 53: captured pane (live agent group tree + footer roster) ===="
printf '%s\n' "$LIVE_FRAME"

# 等组落定并提交闭合文字。
await_group_done() {
	local frame=""
	for _ in $(seq 1 200); do
		frame="$(tmux capture-pane -t "$SESSION" -p)"
		if printf '%s' "$frame" | grep -qF "2 agents finished (ctrl+o to expand)"; then
			break
		fi
		sleep 0.05
	done
	printf '%s' "$frame"
}
DONE_FRAME="$(await_group_done)"
echo "==== Phase 53: captured pane (committed agent group cell) ===="
printf '%s\n' "$DONE_FRAME"

# Ctrl+O 转录把每个 agent 展开成提示词 + Done 页脚。
tmux send-keys -t "$SESSION" C-o
sleep 0.5
OVERLAY_FRAME="$(tmux capture-pane -t "$SESSION" -p)"
echo "==== Phase 53: captured pane (Ctrl+O agent cells) ===="
printf '%s\n' "$OVERLAY_FRAME"
tmux send-keys -t "$SESSION" q
sleep 0.4

# 组落定后花名册还会停留一阵，随后扫除。
await_roster_swept() {
	local frame=""
	for _ in $(seq 1 900); do # AGENT_LINGER 为 30s
		frame="$(tmux capture-pane -t "$SESSION" -p)"
		if ! printf '%s' "$frame" | grep -qF "● main"; then
			break
		fi
		sleep 0.05
	done
	printf '%s' "$frame"
}
SWEPT_FRAME="$(await_roster_swept)"
tmux kill-session -t "$SESSION" 2>/dev/null
echo "==== Phase 53: the Agent tool — live tree, committed cell, Ctrl+O expansion, roster sweep ===="
if [ -z "$LIVE_FRAME" ]; then
	fail "the live agent group tree + footer roster never showed"
fi
expect_has "$DONE_FRAME" -F "├ Fetch current weather and time in Warsaw" "the committed group cell lacks the Warsaw tree row"
expect_has "$DONE_FRAME" -F "⎿  Done" "the committed group cell lacks the ⎿ Done status rows"
expect_has "$OVERLAY_FRAME" -F "● Agent(Fetch current weather and time in Warsaw)" "the Ctrl+O transcript lacks the expanded Agent cell"
expect_has "$OVERLAY_FRAME" -F "⎿  Prompt:" "the Ctrl+O Agent cell lacks its Prompt: block"
if [ -z "$SWEPT_FRAME" ]; then
	fail "the finished agents never swept off the roster"
fi
