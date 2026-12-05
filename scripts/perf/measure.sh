#!/usr/bin/env bash
# measure.sh — the performance budget's ruler.
#
# Reports, for one zeroth binary:
#   * file size (bytes)
#   * idle resident memory and physical footprint
#   * per-scenario physical footprint / RSS / CPU time after one dummy turn
#
# The numbers are what docs/ops/performance.md quotes. Run it on the machine the
# budget names; macOS uses vmmap's *physical footprint* (Activity Monitor's
# "Memory"), Linux uses VmRSS from /proc. CPU is cumulative process CPU time,
# so a 10 s gap with no change is 0 %.
#
# Usage:
#   scripts/perf/measure.sh [--bin PATH] [--scenarios idle,markdown,todo,stream]
#                           [--wait SECONDS] [--json]
#
# Defaults to target/release/zeroth. The dummy backend (ZEROTH_DUMMY=1) is
# forced so a scenario needs no provider, key or network.
#
# Needs: bash 4+, tmux, and (macOS) vmmap. Linux needs /proc only.

set -euo pipefail

BIN="target/release/zeroth"
SCENARIOS="idle,markdown,todo"
WAIT_SECONDS=12
JSON=0

while [ $# -gt 0 ]; do
	case "$1" in
	--bin) BIN="$2"; shift 2 ;;
	--scenarios) SCENARIOS="$2"; shift 2 ;;
	--wait) WAIT_SECONDS="$2"; shift 2 ;;
	--json) JSON=1; shift ;;
	-h | --help)
		sed -n '2,24p' "$0" | sed 's/^# \{0,1\}//'
		exit 0
		;;
	*)
		echo "measure.sh: unknown argument: $1" >&2
		exit 2
		;;
	esac
done

case "$BIN" in
/*) ;;
*) BIN="$(pwd)/$BIN" ;;
esac

if [ ! -x "$BIN" ]; then
	echo "measure.sh: not executable: $BIN (build it first: cargo build --release)" >&2
	exit 1
fi
if ! command -v tmux >/dev/null 2>&1; then
	echo "measure.sh: tmux is required to drive the TUI" >&2
	exit 1
fi
if ! command -v bash >/dev/null 2>&1; then
	echo "measure.sh: bash is required" >&2
	exit 1
fi

file_size() {
	# BSD stat first; GNU stat has no -f.
	stat -f%z "$1" 2>/dev/null || stat -c%s "$1"
}

# Physical footprint: the OS's own "memory" number (dirty + compressed), which
# excludes clean shared-library pages that RSS counts.
footprint_kb() {
	local pid="$1"
	if [ "$(uname -s)" = Darwin ]; then
		vmmap -summary "$pid" 2>/dev/null |
			awk '/^Physical footprint:/ {gsub("K","",$3); print $3; exit}'
	else
		awk '/^VmRSS:/ {print $2; exit}' "/proc/$pid/status" 2>/dev/null
	fi
}

rss_kb() {
	local pid="$1"
	ps -o rss= -p "$pid" 2>/dev/null | tr -d ' '
}

# Cumulative CPU time in centiseconds, so a difference over a sleep is the
# average percent of one core.
cpu_cs() {
	local pid="$1"
	if [ "$(uname -s)" = Darwin ]; then
		# `m:ss.cc` or `h:mm:ss.cc` — centiseconds are the last field.
		ps -o time= -p "$pid" 2>/dev/null | awk -F'[:.]' '
			NF == 2 { print $1 * 100 + $2 }
			NF == 3 { print $1 * 6000 + $2 * 100 + $3 }
			NF == 4 { print $1 * 360000 + $2 * 6000 + $3 * 100 + $4 }
		'
	else
		awk '{print $14 + $15}' "/proc/$pid/stat" 2>/dev/null
	fi
}

tmp_root="$(mktemp -d "${TMPDIR:-/tmp}/zeroth-perf.XXXXXX")"
socket="zeroth-perf-$$"
cleanup() {
	tmux -L "$socket" kill-server 2>/dev/null || true
	rm -rf "$tmp_root"
}
trap cleanup EXIT

run_scenario() {
	local name="$1" prompt="$2" wait="$3"
	local cfg="$tmp_root/$name"
	mkdir -p "$cfg/cfg" "$cfg/sessions" "$cfg/skills" "$cfg/agents"

	tmux -L "$socket" kill-server 2>/dev/null || true
	local envs=(
		"ZEROTH_CONFIG_DIR=$cfg/cfg"
		"ZEROTH_SESSIONS_DIR=$cfg/sessions"
		"ZEROTH_SKILLS_DIR=$cfg/skills"
		"ZEROTH_AGENTS_DIR=$cfg/agents"
		ZEROTH_CHECKPOINTS=0
		ZEROTH_PROJECT_CONFIG=0
		ZEROTH_UPDATE_CHECK=0
		ZEROTH_TIPS=0
		ZEROTH_PERMISSION_MODE=manual
		ZEROTH_TUI=inline
		ZEROTH_HISTORY_FILE=/dev/null
		ZEROTH_STARTUP_DELAY_MS=100
		ZEROTH_CHUNK_DELAY_MS=5
		ZEROTH_DUMMY=1
	)
	if [ "$name" = stream ]; then
		# 1,000 chunks over 20 s: the streaming CPU row
		# (`docs/ops/litemiyu-benchmark.md`).
		envs+=("ZEROTH_BENCH_STREAM=1000x20000" "ZEROTH_STARTUP_DELAY_MS=0")
	fi
	tmux -L "$socket" new-session -d -x 120 -y 40 \
		"env ${envs[*]} '$BIN'; sleep 300"
	sleep 3

	local pane child pid
	pane="$(tmux -L "$socket" list-panes -F '#{pane_pid}' | head -1)"
	child="$(pgrep -P "$pane" 2>/dev/null | head -1 || true)"
	pid="${child:-}"
	if [ -z "$pid" ]; then
		echo "measure.sh: no zeroth process for '$name'" >&2
		tmux -L "$socket" capture-pane -p 2>/dev/null | tail -5 >&2 || true
		return 1
	fi

	# Idle: let startup work settle, then a 10 s quiet window.
	sleep 2
	local idle_fp idle_rss t1 t2 cpu_pct
	idle_fp="$(footprint_kb "$pid")"
	idle_rss="$(rss_kb "$pid")"
	t1="$(cpu_cs "$pid")"
	sleep 10
	t2="$(cpu_cs "$pid")"
	cpu_pct="$(awk -v a="$t1" -v b="$t2" 'BEGIN { printf "%.1f", (b - a) / 10.0 }')"

	local turn_fp="$idle_fp" turn_rss="$idle_rss" turn_cpu="0.0" turn_cpu_ms=0
	if [ -n "$prompt" ]; then
		tmux -L "$socket" send-keys -l "$prompt"
		tmux -L "$socket" send-keys Enter
		sleep "$wait"
		turn_fp="$(footprint_kb "$pid")"
		turn_rss="$(rss_kb "$pid")"
		local t3 t4
		t3="$(cpu_cs "$pid")"
		sleep 2
		t4="$(cpu_cs "$pid")"
		# CPU time spent while the turn ran, over the wait.
		turn_cpu="$(awk -v a="$t2" -v b="$t4" -v w="$((wait + 2))" \
			'BEGIN { printf "%.1f", (b - a) / w }')"
		turn_cpu_ms="$(( (t4 - t2) * 10 ))"
	fi

	tmux -L "$socket" kill-server 2>/dev/null || true

	if [ "$JSON" = 1 ]; then
		printf '{"scenario":"%s","idle_footprint_kb":%s,"idle_rss_kb":%s,"idle_cpu_pct":%s,"turn_footprint_kb":%s,"turn_rss_kb":%s,"turn_cpu_pct":%s,"turn_cpu_ms":%s}\n' \
			"$name" "${idle_fp:-0}" "${idle_rss:-0}" "$cpu_pct" "${turn_fp:-0}" "${turn_rss:-0}" "$turn_cpu" "$turn_cpu_ms"
	else
		printf '%-10s idle %6sK fp %6sK rss  %5s%% cpu   |  turn %6sK fp %6sK rss  %5s%% cpu  %5s ms\n' \
			"$name" "${idle_fp:-?}" "${idle_rss:-?}" "$cpu_pct" \
			"${turn_fp:-?}" "${turn_rss:-?}" "$turn_cpu" "$turn_cpu_ms"
	fi
}

if [ "$JSON" = 0 ]; then
	printf 'binary %s  %s bytes (%.2f MiB)\n' "$BIN" "$(file_size "$BIN")" \
		"$(awk -v b="$(file_size "$BIN")" 'BEGIN { print b / 1048576 }')"
fi

IFS=',' read -r -a list <<<"$SCENARIOS"
for name in "${list[@]}"; do
	case "$name" in
	idle) run_scenario idle "" 0 ;;
	markdown) run_scenario markdown "markdown" "$WAIT_SECONDS" ;;
	todo) run_scenario todo "todo list" "$WAIT_SECONDS" ;;
	table) run_scenario table "table" "$WAIT_SECONDS" ;;
	explore) run_scenario explore "explore the repo" "$WAIT_SECONDS" ;;
	stream) run_scenario stream "bench stream" 22 ;;
	*)
		echo "measure.sh: unknown scenario: $name" >&2
		exit 2
		;;
	esac
done
