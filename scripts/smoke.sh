#!/usr/bin/env bash
# scripts/smoke.sh — 在真实终端（tmux）里驱动 TUI，并对它画出的内容做断言。
# 这是终端 I/O 边界（src/main.rs、src/tui/、term.rs）唯一的自动化覆盖，因此
# 它只做断言，不靠肉眼：每个阶段都轮询等待预期状态，不符就非零退出，所以
# 这套件可以直接当 CI 或 pre-commit 的闸门。
#
# 套件本身是 PHASE 的运行器。每个阶段对应 scripts/smoke/phases/ 下的一个
# 文件——`NNN-slug.sh`，一个自包含场景：source scripts/smoke/lib.sh，拥有
# 独立的 tmux server、配置目录和临时树，也可以单独执行
# （`bash scripts/smoke/phases/055-permissions.sh`）。运行器负责发现阶段、
# 在线程池里并行执行、为每个阶段留日志，最后逐行输出结果和汇总。带 `serial`
# 标签的阶段（在负载高的机器上会失真的计时测量）等并行池排空后再逐个跑。
# 详见 docs/ops/smoke.md。
#
#   scripts/smoke.sh                      # 全部，并行
#   scripts/smoke.sh -j 2                 # 两个 worker
#   scripts/smoke.sh --serial             # 按阶段顺序逐个跑
#   scripts/smoke.sh 55 66 107b           # 只跑这些阶段
#   scripts/smoke.sh 50-60 permission     # 范围 + 名称子串
#   scripts/smoke.sh --skip 116           # 排除某些阶段
#   scripts/smoke.sh --failed             # 只重跑上次失败的
#   scripts/smoke.sh --sweep-leaked       # 列出（加 --yes 则删除）旧运行泄漏进 ~/.zeroth 的 rollout
#   scripts/smoke.sh --list               # 阶段列表、标签、上次耗时
#   scripts/smoke.sh -v                   # 打印每个阶段的完整日志，而不只是失败
#   scripts/smoke.sh target/release/zeroth   # 指定别的二进制（默认 target/debug）
set -uo pipefail

SMOKE_HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=smoke/lib.sh
. "$SMOKE_HERE/smoke/lib.sh"

usage() {
	cat <<'EOF'
usage: scripts/smoke.sh [BIN] [options] [SELECTOR…]

  BIN                 the binary to drive (default: target/debug/zeroth)
  SELECTOR            a phase id (55, 107b), a range (50-60) or a name
                      substring (permission); several may be given
  -j, --jobs N        parallel workers (default: 2× the CPU count, at most 8; SMOKE_JOBS)
      --serial        one phase at a time, in phase order (= -j 1)
  -o, --only SPEC     select phases (same grammar as SELECTOR; comma-separated)
  -s, --skip SPEC     deselect phases
      --failed        run only the phases that failed in the previous run
      --sweep-leaked  list the rollouts older runs of this suite left in your own
                      sessions dir (they show up in /resume); --yes deletes them
  -l, --list          list the phases and exit
  -v, --verbose       print every phase's whole log as it finishes
  -k, --keep          keep each phase's temp tree (SMOKE_KEEP=1)
      --timeout SECS  kill a phase that runs longer than this (default 600)
  -h, --help          this text

Logs land in target/smoke/logs/NNN-slug.log (SMOKE_OUT overrides the dir);
target/smoke/times remembers each phase's duration to schedule the longest
first next time, and target/smoke/failed feeds --failed.
EOF
}

worker_count="${SMOKE_JOBS:-}"
picked=()
dropped=()
show_list=0
loud=0
keep_trees="${SMOKE_KEEP:-}"
phase_timeout="${SMOKE_TIMEOUT:-600}"
last_failures=0
sweep_mode=0
confirmed=0
bin_arg=""
while [ $# -gt 0 ]; do
	case "$1" in
	-j | --jobs)
		worker_count="$2"
		shift 2
		;;
	-j*)
		worker_count="${1#-j}"
		shift
		;;
	--serial)
		worker_count=1
		shift
		;;
	-o | --only)
		picked+=("$2")
		shift 2
		;;
	-s | --skip)
		dropped+=("$2")
		shift 2
		;;
	--failed)
		last_failures=1
		shift
		;;
	--sweep-leaked)
		sweep_mode=1
		shift
		;;
	--yes)
		confirmed=1
		shift
		;;
	-l | --list)
		show_list=1
		shift
		;;
	-v | --verbose)
		loud=1
		shift
		;;
	-k | --keep)
		keep_trees=1
		shift
		;;
	--timeout)
		phase_timeout="$2"
		shift 2
		;;
	-h | --help)
		usage
		exit 0
		;;
	--)
		shift
		while [ $# -gt 0 ]; do
			picked+=("$1")
			shift
		done
		;;
	-*)
		echo "smoke: unknown option '$1'" >&2
		usage >&2
		exit 2
		;;
	*)
		# 第一个可执行文件参数视为被测二进制（沿袭最初的约定）；其余都当
		# 阶段选择器。
		if [ -z "$bin_arg" ] && [ -f "$1" ] && [ -x "$1" ]; then
			bin_arg="$1"
		else
			picked+=("$1")
		fi
		shift
		;;
	esac
done

# --- --sweep-leaked：清理旧套件留在真实 sessions 目录里的 rollout ---
# 在套件把 ZEROTH_SESSIONS_DIR 指进临时树之前（以及应用把会话收进配置目录
# 之前），每个阶段的对话都会写进开发者自己的 `~/.zeroth/sessions`——每跑一次
# 就是几百段 dummy 后端的对话，还会出现在本仓库的 /resume 列表里。识别依据是
# `session_meta` 行中的离线模型名（`stream::dummy` 与 `stream::stall`），真实
# provider 不会用这些名字。默认只列出，删除需要 --yes。
if [ "$sweep_mode" -eq 1 ]; then
	sweep_root="${ZEROTH_SESSIONS_DIR:-${ZEROTH_CONFIG_DIR:-$HOME/.zeroth}/sessions}"
	if [ ! -d "$sweep_root" ]; then
		echo "smoke: no sessions dir at $sweep_root — nothing to sweep"
		exit 0
	fi
	leaked=()
	while IFS= read -r f; do
		if head -c 800 "$f" | grep -qE '"model":"(dummy_model_name|stall_model)"'; then
			leaked+=("$f")
		fi
	done < <(find "$sweep_root" -type f -name 'rollout-*.jsonl' | sort)
	if [ "${#leaked[@]}" -eq 0 ]; then
		echo "smoke: no leaked smoke rollouts under $sweep_root"
		exit 0
	fi
	printf '%s\n' "${leaked[@]}"
	if [ "$confirmed" -eq 1 ]; then
		rm -f -- "${leaked[@]}"
		find "$sweep_root" -mindepth 1 -type d -empty -delete 2>/dev/null
		echo "smoke: deleted ${#leaked[@]} leaked smoke rollout(s) from $sweep_root"
	else
		echo "smoke: ${#leaked[@]} leaked smoke rollout(s) under $sweep_root — re-run with --yes to delete them"
	fi
	exit 0
fi

out_dir="${SMOKE_OUT:-$SMOKE_ROOT/target/smoke}"
log_dir="$out_dir/logs"
times_file="$out_dir/times"
failed_file="$out_dir/failed"

if [ -z "$worker_count" ]; then
	# 套件大部分时间在等待（应用每 45ms 流一块，shell 每 100ms 采样一次），
	# 所以两倍 CPU 数一般能填满；超过 8 之后挂钟时间由最长的几个阶段决定，
	# 再加 worker 只会徒增负载。
	worker_count="$(nproc 2>/dev/null || sysctl -n hw.ncpu 2>/dev/null || echo 2)"
	worker_count=$((worker_count * 2))
	[ "$worker_count" -gt 8 ] && worker_count=8
fi
[ "$worker_count" -ge 1 ] 2>/dev/null || worker_count=1

if [ -t 1 ] && [ -z "${NO_COLOR:-}" ]; then
	C_OK=$'\033[32m' C_FAIL=$'\033[31m' C_DIM=$'\033[2m' C_BOLD=$'\033[1m' C_OFF=$'\033[0m'
else
	C_OK="" C_FAIL="" C_DIM="" C_BOLD="" C_OFF=""
fi

# --- 发现并筛选阶段 ----------------------------------------------------------
discovered=()
while IFS= read -r f; do discovered+=("$f"); done < <(find "$SMOKE_PHASES_DIR" -maxdepth 1 -name '[0-9]*.sh' | sort)
if [ "${#discovered[@]}" -eq 0 ]; then
	echo "smoke: no phases found under $SMOKE_PHASES_DIR" >&2
	exit 2
fi

# selector_hits FILE SPEC — 选择器项是否命中该阶段？支持三种写法：id（55、
# 107b）、数字范围（50-60，只比较数字部分）、slug 或标题的大小写不敏感子串。
selector_hits() {
	local file="$1" spec="$2" id num slug title lo hi
	id="$(smoke_phase_id "$file")"
	num="${id%%[a-z]*}"
	slug="$(smoke_phase_slug "$file")"
	case "$spec" in
	"$id") return 0 ;;
	*[!0-9a-z-]*) ;; # 名称子串，留到下面匹配
	[0-9]*-[0-9]*)
		lo="${spec%-*}"
		hi="${spec#*-}"
		[ "$num" -ge "$lo" ] && [ "$num" -le "$hi" ] && return 0
		return 1
		;;
	[0-9]*)
		[ "$spec" = "$num" ] && return 0
		return 1
		;;
	esac
	title="$(smoke_phase_title "$file")"
	printf '%s %s' "$slug" "$title" | grep -qiF -- "$spec"
}
phase_chosen() { # FILE → 0 表示选择器保留了该阶段
	local file="$1" spec item keep=1
	if [ "${#picked[@]}" -gt 0 ]; then
		keep=0
		for spec in "${picked[@]}"; do
			for item in ${spec//,/ }; do
				selector_hits "$file" "$item" && keep=1
			done
		done
	fi
	[ "$keep" -eq 1 ] || return 1
	for spec in ${dropped[@]+"${dropped[@]}"}; do
		for item in ${spec//,/ }; do
			selector_hits "$file" "$item" && return 1
		done
	done
	return 0
}

if [ "$last_failures" -eq 1 ]; then
	if [ ! -s "$failed_file" ]; then
		echo "smoke: nothing failed in the previous run" >&2
		exit 0
	fi
	while IFS= read -r id; do [ -n "$id" ] && picked+=("$id"); done <"$failed_file"
fi

selected=()
for f in "${discovered[@]}"; do
	phase_chosen "$f" && selected+=("$f")
done
if [ "${#selected[@]}" -eq 0 ]; then
	echo "smoke: no phase matches the selection" >&2
	exit 2
fi

# last_duration ID → 上一轮该阶段的耗时，没有则输出空串。用途：把最长的
# 阶段排在前面（线程池装得更满），以及给 --list 做标注。
last_duration() {
	[ -f "$times_file" ] || return 0
	awk -v id="$1" '$1 == id { t = $2 } END { if (t != "") print t }' "$times_file"
}

if [ "$show_list" -eq 1 ]; then
	printf '%s%-6s %-30s %-8s %6s%s  %s\n' "$C_BOLD" "id" "slug" "tags" "last" "$C_OFF" "title"
	for f in "${selected[@]}"; do
		id="$(smoke_phase_id "$f")"
		t="$(last_duration "$id")"
		printf '%-6s %-30s %-8s %6s  %s\n' "$id" "$(smoke_phase_slug "$f")" "$(smoke_phase_tags "$f")" "${t:+${t}s}" "$(smoke_phase_title "$f")"
	done
	exit 0
fi

# --- 被测二进制 ---------------------------------------------------------------
BIN="${bin_arg:-${SMOKE_BIN:-$SMOKE_ROOT/target/debug/zeroth}}"
if [ ! -x "$BIN" ]; then
	echo "FAIL: binary not found at $BIN (run: cargo build)" >&2
	exit 1
fi
export SMOKE_BIN
SMOKE_BIN="$(smoke_abs_path "$BIN")"
[ -n "$keep_trees" ] && export SMOKE_KEEP=1
if ! command -v tmux >/dev/null 2>&1; then
	echo "FAIL: tmux is required to drive the TUI" >&2
	exit 1
fi

# 在计时类阶段开始前，先把二进制的页面预热一遍。`cargo build` 会留下约 28 MiB
# 的全新 debug 二进制，第一次 exec 时每个页面都要重新缺页装入——本机要 2.3–3.5
# 秒，CI 上更久。有五个阶段断言延迟（6、32、48、133、134），最先开跑的那个会
# 把这笔缺页开销算进自己的测量：Phase 133 曾把冷启动读成“首帧在等 SessionStart
# hook”，每次构建后都稳定失败。跑一次 `--version` 就把文件读一遍，不写任何
# 东西，后面的阶段都能享受热页面缓存。
"$SMOKE_BIN" --version >/dev/null 2>&1

mkdir -p "$log_dir"

# --- 调度 ---------------------------------------------------------------------
# 开工前先看机器扛不扛得住（AGENTS.md §0.4）：整套跑十几分钟，四个 worker 会
# 把每个核顶到 1 以上。`load_guard.sh` 只在每核负载 >0.75 或系统已降频时才等，
# 凉下来就立刻返回；CI 上不等（那台机器是借来的，且没有风扇可烧），
# `ZEROTH_NO_LOAD_GUARD=1` 也可手动跳过。
if [ -z "${CI:-}" ] && [ -z "${ZEROTH_NO_LOAD_GUARD:-}" ] &&
	[ -x "$SMOKE_ROOT/scripts/load_guard.sh" ]; then
	"$SMOKE_ROOT/scripts/load_guard.sh" --budget 600 ||
		echo "smoke: the machine stayed busy; starting anyway (scripts/load_guard.sh --budget 600)" >&2
fi

# 两条队列：并行池（已知耗时长的先跑），以及按阶段顺序执行的 serial 阶段。
parallel_queue=()
serial_queue=()
for f in "${selected[@]}"; do
	case " $(smoke_phase_tags "$f") " in
	*" serial "*) serial_queue+=("$f") ;;
	*) parallel_queue+=("$f") ;;
	esac
done
if [ "${#parallel_queue[@]}" -gt 1 ] && [ -f "$times_file" ]; then
	ordered=()
	while IFS= read -r f; do ordered+=("$f"); done < <(
		for f in "${parallel_queue[@]}"; do
			t="$(last_duration "$(smoke_phase_id "$f")")"
			printf '%s\t%s\n' "${t:-99999}" "$f"
		done | sort -t "$(printf '\t')" -k1,1nr -k2,2 | cut -f2-
	)
	parallel_queue=("${ordered[@]}")
fi

total=$(("${#parallel_queue[@]}" + "${#serial_queue[@]}"))
finished=0
passed=0
failed_ids=()
skipped_ids=()
suite_start="$(date +%s)"
fresh_times="$(mktemp)"
: >"$fresh_times"
# 必须显式初始化：在 5.1 之前的 bash 上，`set -u` 时只声明未赋值的数组
# 会被 `${#a[@]}` 当成“未绑定变量”。
declare -A worker_file=() worker_start=() worker_log=()
has_setsid=0
command -v setsid >/dev/null 2>&1 && has_setsid=1

spawn_phase() { # FILE — 在独立进程组里启动一个阶段
	local file="$1" id log pid
	id="$(smoke_phase_id "$file")"
	log="$log_dir/$(basename "$file" .sh).log"
	if [ "$has_setsid" -eq 1 ]; then
		setsid bash "$file" >"$log" 2>&1 &
	else
		bash "$file" >"$log" 2>&1 &
	fi
	pid=$!
	worker_file[$pid]="$file"
	worker_start[$pid]="$(date +%s)"
	worker_log[$pid]="$log"
}

# 清掉某阶段 fixture 可能残留的一切：它私有的 tmux server、仍在引用临时树的
# 进程，以及临时树本身。该函数幂等——正常路径下什么也找不到，因为
# `smoke_finish` 已经收过尾了。`$id` 是阶段的短 id（`SMOKE_PHASE`），也正是其
# `mktemp -d` 临时树名字里携带的部分。
clean_fixture() {
	local id="$1" dir
	for dir in "${TMPDIR:-/tmp}"/smoke-"$id".*; do
		[ -d "$dir" ] || continue
		command tmux -S "$dir/tmux.sock" kill-server 2>/dev/null
		# 应用进程是 pane 的子进程，可能比 server 活得久；用树路径匹配，
		# 只有本阶段启动的命令才带这个路径。
		pkill -f -- "$dir" 2>/dev/null
		sleep 0.2
		pkill -9 -f -- "$dir" 2>/dev/null
		rm -rf "$dir"
	done
}

record_result() { # PID RC — 输出一行结果（失败时附 FAIL 行 / 日志路径）
	local pid="$1" rc="$2" file id slug secs tag colour
	file="${worker_file[$pid]}"
	id="$(smoke_phase_id "$file")"
	slug="$(smoke_phase_slug "$file")"
	secs=$(($(date +%s) - worker_start[$pid]))
	finished=$((finished + 1))
	# 阶段内部的 bash 中止（未绑定变量、语法错误）无论退出码如何都算失败：
	# 它后面的检查根本没跑。
	if [ "$rc" -eq 0 ] && grep -qE '^[^ ]*: line [0-9]+: ' "${worker_log[$pid]}"; then
		rc=3
	fi
	# 阶段**必须**自己打印结论——`smoke_finish` 负责写 `PASS:`/`dropped:`/
	# `FAIL:` 行，并以对应状态退出。没有结论说明 teardown 没跑：阶段替换掉了
	# EXIT trap（写成 `trap … EXIT` 而不是 `smoke_on_exit`），于是它的 fixture
	# 和 tmux server 还留在机器上，死亡前打印的 FAIL 行也没被计入。这种情况
	# 按阶段失败处理，不能因为退出码是 0 就当成功。
	if [ "$rc" -eq 0 ] && ! grep -qE '^(PASS|dropped|FAIL): Phase ' "${worker_log[$pid]}"; then
		echo "FAIL: Phase $id printed no verdict — its EXIT trap was replaced (use smoke_on_exit), so its teardown never ran" >>"${worker_log[$pid]}"
		rc=4
	fi
	# 不管发生什么，私有 fixture 都要清掉：跳过了自身 teardown 的阶段绝不能
	# 让 tmux server（及其下的应用）继续跑到套件结束，甚至跑到开发者下次构建。
	clean_fixture "$id"
	printf '%s\t%s\n' "$id" "$secs" >>"$fresh_times"
	if [ "$rc" -eq 77 ]; then
		# “此平台不适用”（`smoke_skip`），既不算通过也不算失败：macOS 上
		# 跳过剪贴板阶段的运行，不能被读成这些阶段通过了。
		skipped_ids+=("$id")
		tag="skip"
		colour="$C_DIM"
	elif [ "$rc" -eq 0 ]; then
		passed=$((passed + 1))
		tag="ok  "
		colour="$C_OK"
	else
		failed_ids+=("$id")
		tag="FAIL"
		colour="$C_FAIL"
	fi
	printf '%s%s%s [%3d/%3d] %-5s %-30s %s%4ds%s\n' "$colour" "$tag" "$C_OFF" "$finished" "$total" "$id" "$slug" "$C_DIM" "$secs" "$C_OFF"
	if [ "$loud" -eq 1 ]; then
		sed 's/^/    │ /' "${worker_log[$pid]}"
	elif [ "$rc" -eq 77 ]; then
		# 跳过原因直接写在结果行上；日志路径只是给好奇的人看的，不是唯一
		# 能看到原因的地方。
		grep -E '^==== Phase [0-9a-z]+: skipping — ' "${worker_log[$pid]}" | sed "s/^/    ${C_DIM}│${C_OFF} /"
	elif [ "$rc" -ne 0 ]; then
		grep -E '^(FAIL|ABORT):|^[^ ]*: line [0-9]+: ' "${worker_log[$pid]}" | sed "s/^/    ${C_FAIL}│${C_OFF} /"
		printf '    %s→ %s%s\n' "$C_DIM" "${worker_log[$pid]}" "$C_OFF"
	fi
	unset "worker_file[$pid]" "worker_start[$pid]" "worker_log[$pid]"
}

collect_workers() { # 回收所有已结束的 worker，并执行超时限制
	local pid now
	now="$(date +%s)"
	for pid in "${!worker_file[@]}"; do
		if ! kill -0 "$pid" 2>/dev/null; then
			wait "$pid"
			record_result "$pid" "$?"
		elif [ $((now - worker_start[$pid])) -gt "$phase_timeout" ]; then
			echo "smoke: Phase $(smoke_phase_id "${worker_file[$pid]}") exceeded ${phase_timeout}s — killing it" >&2
			if [ "$has_setsid" -eq 1 ]; then kill -TERM -- "-$pid" 2>/dev/null; else kill -TERM "$pid" 2>/dev/null; fi
			sleep 3
			if [ "$has_setsid" -eq 1 ]; then kill -KILL -- "-$pid" 2>/dev/null; else kill -KILL "$pid" 2>/dev/null; fi
			wait "$pid"
			record_result "$pid" 124
		fi
	done
}

stop_on_signal() { # Ctrl+C：停掉 worker（各自负责拆掉自己的 server）
	local pid
	trap - INT TERM
	echo >&2
	echo "smoke: interrupted — stopping ${#worker_file[@]} running phase(s)" >&2
	for pid in "${!worker_file[@]}"; do
		if [ "$has_setsid" -eq 1 ]; then kill -TERM -- "-$pid" 2>/dev/null; else kill -TERM "$pid" 2>/dev/null; fi
	done
	wait 2>/dev/null
	rm -f "$fresh_times"
	exit 130
}
trap stop_on_signal INT TERM

drain_queue() { # worker_count FILE… — 最多用 worker_count 个 worker 跑这些文件
	local jobs="$1" f
	shift
	for f in "$@"; do
		while [ "${#worker_file[@]}" -ge "$jobs" ]; do
			sleep 0.2
			collect_workers
		done
		spawn_phase "$f"
	done
	while [ "${#worker_file[@]}" -gt 0 ]; do
		sleep 0.2
		collect_workers
	done
}

printf '%ssmoke:%s %d phase(s), %d worker(s), binary %s\n' "$C_BOLD" "$C_OFF" "$total" "$worker_count" "$SMOKE_BIN"
[ "${#parallel_queue[@]}" -gt 0 ] && drain_queue "$worker_count" "${parallel_queue[@]}"
[ "${#serial_queue[@]}" -gt 0 ] && drain_queue 1 "${serial_queue[@]}"

# --- 记账与汇总 ---------------------------------------------------------------
# 把本轮耗时合并到历史记录上（本轮没跑的阶段保留旧值），并记录失败列表供
# --failed 使用。
{
	[ -f "$times_file" ] && cat "$times_file"
	cat "$fresh_times"
} | awk -F '\t' '{ t[$1] = $2 } END { for (k in t) printf "%s\t%s\n", k, t[k] }' | sort >"$times_file.tmp" && mv "$times_file.tmp" "$times_file"
if [ "${#failed_ids[@]}" -gt 0 ]; then
	printf '%s\n' "${failed_ids[@]}" >"$failed_file"
else
	: >"$failed_file"
fi
rm -f "$fresh_times"

elapsed=$(($(date +%s) - suite_start))
printf '\n%s==== smoke: %d passed, %d failed, %d skipped of %d in %dm%02ds (-j %d) ====%s\n' \
	"$C_BOLD" "$passed" "${#failed_ids[@]}" "${#skipped_ids[@]}" "$total" $((elapsed / 60)) $((elapsed % 60)) "$worker_count" "$C_OFF"
if [ "${#skipped_ids[@]}" -gt 0 ]; then
	printf '%sskipped:%s %s\n' "$C_DIM" "$C_OFF" "${skipped_ids[*]}"
fi
if [ "$total" -gt 3 ]; then
	printf '%sslowest:%s ' "$C_DIM" "$C_OFF"
	sort -t "$(printf '\t')" -k2,2nr "$times_file" | head -5 | awk -F '\t' '{ printf "%s (%ss) ", $1, $2 } END { print "" }'
fi
if [ "${#failed_ids[@]}" -gt 0 ]; then
	printf '%sfailed:%s %s\n' "$C_FAIL" "$C_OFF" "${failed_ids[*]}"
	printf '%slogs:%s   %s/\n' "$C_DIM" "$C_OFF" "$log_dir"
	printf '%sre-run:%s scripts/smoke.sh --failed\n' "$C_DIM" "$C_OFF"
	exit 1
fi
if [ $((passed + ${#skipped_ids[@]})) -ne "$total" ]; then
	echo "FAIL: only $passed of $total phases reported a pass, and ${#skipped_ids[@]} skipped" >&2
	exit 1
fi
if [ "${#skipped_ids[@]}" -gt 0 ]; then
	echo "PASS: every phase that applies here drove the real binary in tmux and its assertions held (${#skipped_ids[@]} skipped: ${skipped_ids[*]})"
else
	echo "PASS: every phase drove the real binary in tmux and its assertions held"
fi
exit 0
