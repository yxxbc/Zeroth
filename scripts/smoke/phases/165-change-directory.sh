#!/usr/bin/env bash
# Phase 165 — /cd moves the tools' working directory, not the conversation

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# `/cd` (docs/state/change-directory.md). The session launches in one
# directory, moves to a second with `/cd <path>`, and from then on:
#
#   * the model's `bash` runs there (`pwd` in a `!` command is the check the
#     phase can make without a model — the `!` shell reads the same handle);
#   * the footer names the new directory, `~`-relative;
#   * the conversation, its history and the rollout are untouched — the
#     transcript above the move is still there, and the session file still
#     records the LAUNCH directory (so `--continue` in the original directory
#     still finds it).
#
# A path that is not a directory is refused and moves nothing: that is the
# second half of the phase, so a bad `/cd` can never look like a good one.
S165="${S}_cd"
# Short paths on purpose: the footer `…`-cuts at the pane's width, and an
# assertion on a truncated directory would test the clamp rather than the
# move. `/tmp` is short everywhere the suite runs.
first="/tmp/zd165a"
second="/tmp/zd165b"
rm -rf "$first" "$second"
mkdir -p "$first" "$second"
# macOS 的 `/tmp` 是符号链接：应用把它规范化成 `/private/tmp/...`，`!pwd` 和
# rollout 里出现的都是规范形式。两种拼写都接受，断言的是「移动了没有」，不是
# 这台机器的挂载点长什么样。
real_first="$(cd "$first" && pwd -P)"
real_second="$(cd "$second" && pwd -P)"
# 任一种拼写都算数：`$1` 是要匹配的那一行。
has_either() {
	case "$1" in
	*"$second"* | *"$real_second"*) return 0 ;;
	*) return 1 ;;
	esac
}
# `smoke_on_exit`，不是 `trap … EXIT`：后者会覆盖 `smoke_begin` 装的
# `smoke_finish`，teardown 就不再跑，私有 tmux 服务器和 zeroth 进程会留在机器上。
smoke_on_exit 'rm -rf "$first" "$second"'

# The launch directory is the app's cwd; `-C` is the CLI's chdir, run before
# anything reads the working directory (docs/cli/cli.md).
tmux new-session -d -s "$S165" -x 90 -y 30 -c "$first" \
	"env $CFG_ENV_NOHIST ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN"
sleep 0.5

# The banner's cwd row and the footer both name the launch directory.
# 窄于预算的 cwd 在 footer 里压成 `…/尾段`（docs/ui/redesign.md P5），所以断言尾段。
launch_pane="$(wait_pane 10 "$S165" -- -E "zd165a")"
echo "==== Phase 165: the launch directory is on screen ===="
printf '%s\n' "$launch_pane" | tail -8
expect_has "$launch_pane" -E "zd165a" "the banner/footer did not name the launch directory"

# A `!pwd` before the move: the shell reads the process cwd.
submit "$S165" "!pwd"
before_move="$(wait_pane 8 "$S165" -S -60 -- -F "$first")"
echo "==== Phase 165: ! pwd before the move ===="
printf '%s\n' "$before_move" | tail -10
expect_has "$before_move" -E "⎿  $first" "the ! shell did not run in the launch directory"

# Move. The toast names the new directory, the footer follows, and the
# transcript above the move stays where it was.
submit "$S165" "/cd $second"
moved="$(wait_pane 8 "$S165" -S -80 -- -F "Working directory: ")"
echo "==== Phase 165: after /cd ===="
printf '%s\n' "$moved" | tail -14
if ! has_either "$moved"; then
	fail "the /cd toast named neither '$second' nor '$real_second'"
fi
expect_has "$moved" -F "Working directory: " "the /cd toast did not name the new directory"
expect_has "$moved" -F "zd165b" "the footer did not follow the move"
expect_has "$moved" -F "! pwd" "the conversation was not kept across /cd"

# A `!pwd` after the move runs in the new directory — the same handle the
# model's tools read.
submit "$S165" "!pwd"
# 等的是 `!pwd` 自己的输出行（`⎿ /…/zd165b`），不是命令行回显。
after_move="$(wait_pane 8 "$S165" -S -80 -- -E '⎿  /(private/)?tmp/zd165b')"
echo "==== Phase 165: ! pwd after the move ===="
printf '%s\n' "$after_move" | tail -12
# The output line is the new directory, not the old one: the last `⎿` row of
# the pane is the one to read, since both `pwd`s printed a directory.
last_gutter="$(printf '%s\n' "$after_move" | grep -E '^  ⎿  /' | tail -1)"
if [ "$last_gutter" != "  ⎿  $second" ] && [ "$last_gutter" != "  ⎿  $real_second" ]; then
	fail "the ! shell did not follow /cd (its last ⎿ row reads '$last_gutter', expected '  ⎿  $second' or '$real_second')"
fi

# A path that is not a directory is refused, and nothing moves.
submit "$S165" "/cd $first/does-not-exist"
refused="$(wait_pane 8 "$S165" -S -80 -- -F "Cannot move to")"
echo "==== Phase 165: a refused /cd ===="
printf '%s\n' "$refused" | tail -8
expect_has "$refused" -F "Cannot move to" "a missing /cd path was not refused"
expect_has "$refused" -F "zd165b" "a refused /cd moved the session anyway"

# A bare `/cd` explains the shape rather than moving.
submit "$S165" "/cd"
usage="$(wait_pane 8 "$S165" -S -80 -- -F "Usage: /cd")"
echo "==== Phase 165: a bare /cd ===="
printf '%s\n' "$usage" | tail -8
expect_has "$usage" -F "Usage: /cd <path>" "a bare /cd did not print the usage line"

tmux kill-session -t "$S165" 2>/dev/null

# The rollout still records the LAUNCH directory: the conversation is filed
# where it started, so `--continue` there finds it. (The meta line is written
# at the first item, before any `/cd` this phase issued.)
rollout_meta="$(cat "$SMOKE_SESSIONS"/*/*/*/rollout-*.jsonl 2>/dev/null | grep -F '"type":"session_meta"' | head -1)"
echo "==== Phase 165: the rollout meta ===="
printf '%s\n' "$rollout_meta"
case "$rollout_meta" in
*"\"cwd\":\"$first\""* | *"\"cwd\":\"$real_first\""*) ;;
*) fail "the rollout recorded the moved directory instead of the launch one" ;;
esac
case "$rollout_meta" in
*"\"cwd\":\"$second\""* | *"\"cwd\":\"$real_second\""*)
	fail "the rollout meta recorded the /cd directory — the conversation must stay filed where it started"
	;;
esac
