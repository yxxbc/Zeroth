#!/usr/bin/env bash
# scripts/load_guard.sh — 在开一份重活之前，先看这台机器现在扛不扛得住。
#
#   scripts/load_guard.sh              # 能开就立刻返回 0，不能开就等到能开
#   scripts/load_guard.sh --check      # 只看一眼，不等；不能开就返回 1
#   scripts/load_guard.sh --budget 1800  # 最多等半小时，超时就返回 1
#
# 为什么需要它：`cargo test` 会把所有核跑满，`scripts/smoke.sh` 还要再开一堆
# tmux + 被驱动进程。单个任务几十分钟没问题；问题是**一个接一个地续上**，让机器
# 在几小时里一直贴着满载跑。持续满载本身不是损坏（芯片有热保护会自己降频），
# 但它把风扇、供电与温度长期压在上限附近，长期寿命上的余量就是这么一点点没的。
# 所以这里的规矩不是“别跑”，而是“跑一阵，等机器凉下来，再跑”。
#
# 判据（默认值都可用环境变量覆盖）：
#
#   * 每核负载 —— 1 分钟负载平均值 ÷ 核数。> 0.75 视为满载：等；0.5–0.75 视为
#     偏忙：放行但打印警告（说明别再加并行）；< 0.35 才算凉下来，可以开始。
#   * 热降频 —— macOS 的 `pmset -g therm` 若报出 `CPU_Speed_Limit < 100`，说明
#     系统已经在降频自保：无论负载数字是多少都等。
#   * 内存压力 —— macOS 的 `kern.memorystatus_vm_pressure_level` 到 2（警告）
#     就等：此时一次完整编译会把系统推入换页，冒烟相位的计时断言会开始无缘无
#     故地红（这不是产品 bug）。1 是正常，4 是危急。
#
# 等待不是死循环里的 sleep：每次重测负载/温度，最多 `--budget` 秒，然后如实
# 返回 1，让调用方决定是报错还是跳过。
#
# 退出码：0 可以开工；1 现在不行（--check），或等到预算用完仍不行。
set -uo pipefail

QUIET=0
BUDGET=1800
MAX_LOAD="${ZEROTH_LOAD_MAX:-0.75}"
COOL_LOAD="${ZEROTH_LOAD_COOL:-0.35}"
POLL=10

while [ $# -gt 0 ]; do
	case "$1" in
	--check) BUDGET=0 ;;
	--budget)
		BUDGET="${2:?--budget needs seconds}"
		shift
		;;
	--quiet) QUIET=1 ;;
	-h | --help)
		sed -n '2,/^set -uo/p' "$0" | sed '$d' | sed 's/^# \{0,1\}//'
		exit 0
		;;
	*)
		echo "load_guard: unknown argument '$1'" >&2
		exit 2
		;;
	esac
	shift
done

say() { [ "$QUIET" = 1 ] || echo "load_guard: $*" >&2; }

# 每秒核数：macOS 与 Linux 都认 `sysctl -n hw.ncpu`；再不行用 nproc。
cores() {
	local n
	n="$(sysctl -n hw.ncpu 2>/dev/null || nproc 2>/dev/null || echo 1)"
	[ "$n" -ge 1 ] 2>/dev/null && printf '%s' "$n" || printf '1'
}

# 1 分钟负载平均值，纯数字（macOS 给的是 `{ 4.80 8.63 12.57 }`）。
load1() {
	local raw
	raw="$(sysctl -n vm.loadavg 2>/dev/null || cat /proc/loadavg 2>/dev/null)"
	# 先按空格切开，取第一个看起来像小数的词。
	printf '%s\n' "$raw" | tr '{}' '  ' | awk '{
		for (i = 1; i <= NF; i++) if ($i ~ /^[0-9]+(\.[0-9]+)?$/) { print $i; exit }
	}'
}

# 热降频：macOS 报 `CPU_Speed_Limit = 80`；没有该字段（或不是 macOS）视为 100。
# 内存压力等级：1 正常、2 警告、4 危急；没有这个 sysctl（Linux）视为 1。
memory_pressure() {
	local level
	level="$(sysctl -n kern.memorystatus_vm_pressure_level 2>/dev/null)"
	printf '%s' "${level:-1}"
}

speed_limit() {
	command -v pmset >/dev/null 2>&1 || {
		printf '100'
		return
	}
	local limit
	limit="$(pmset -g therm 2>/dev/null | sed -n 's/.*CPU_Speed_Limit *= *\([0-9][0-9]*\).*/\1/p' | head -1)"
	printf '%s' "${limit:-100}"
}

# 每核负载与核数，一行给日志用。
state() {
	local n l
	n="$(cores)"
	l="$(load1)"
	printf '%s %s' "${l:-0}" "$n"
}

per_core() { # per_core LOAD CORES → 每核负载，保留两位
	awk -v l="$1" -v n="$2" 'BEGIN{ printf "%.2f", l / n }'
}

deadline=$((SECONDS + BUDGET))
waited=0

while :; do
	read -r load n <<EOF
$(state)
EOF
	[ -n "${load:-}" ] || load=0
	pct="$(per_core "$load" "$n")"
	limit="$(speed_limit)"
	pressure="$(memory_pressure)"

	hot=0
	awk -v p="$pct" -v m="$MAX_LOAD" 'BEGIN{ exit !(p > m) }' && hot=1
	[ "$limit" -lt 100 ] 2>/dev/null && hot=2
	[ "${pressure:-1}" -ge 2 ] 2>/dev/null && hot=3

	if [ "$hot" = 0 ]; then
		awk -v p="$pct" -v c="$COOL_LOAD" 'BEGIN{ exit !(p > c) }' &&
			say "load ${load} on ${n} cores (${pct}/core) — 偏忙，放行但别再并行加活"
		[ "$waited" -gt 0 ] && say "等了 ${waited}s，现在可以开工（${pct}/core）"
		exit 0
	fi

	if [ "$hot" = 3 ]; then
		say "内存压力 ${pressure}（警告及以上），等它回到 1 再开重活"
	elif [ "$hot" = 2 ]; then
		say "系统已在降频自保（CPU_Speed_Limit=${limit}%），等它退下去"
	else
		say "每核负载 ${pct}（${load}/${n} 核）超过 ${MAX_LOAD}，等降到 ${COOL_LOAD} 以下"
	fi

	if [ "$SECONDS" -ge "$deadline" ]; then
		if [ "$BUDGET" -eq 0 ]; then
			exit 1
		fi
		say "等了 ${waited}s 仍未凉下来，放弃（预算 ${BUDGET}s）"
		exit 1
	fi

	sleep "$POLL"
	waited=$((waited + POLL))
done
