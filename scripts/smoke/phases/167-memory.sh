#!/usr/bin/env bash
# Phase 167 — /remember appends to agent memory, and the next turn carries it

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Agent memory (`docs/state/agent-memory.md`), the load + `/remember` slice:
#
#   * a bare `/remember` answers with the usage line, writing nothing;
#   * `/remember <fact>` inside a repository writes `{root}/.zeroth/memory.md`,
#     under the `Notes` section, with the `[u] ` marker;
#   * the file is read back into the next turn's context — the Ctrl+D view
#     names it, so a model in a later session would see the fact;
#   * launched in the home directory there is no project file: the fact goes
#     to the user file `{config_home}/memory.md` instead.
#
# The fact lands in a git repo built under the phase's temp tree, so the
# project root is unambiguous and nothing touches the developer's own memory.
S167="${S}_memory"
repo="$SMOKE_HOME/repo167"
mkdir -p "$repo/.git"
work="$repo/src"
mkdir -p "$work"
# `smoke_on_exit`，不是 `trap … EXIT`：后者会覆盖 `smoke_begin` 装的
# `smoke_finish`，teardown 就不再跑，私有 tmux 服务器和 zeroth 进程会留在机器上。
smoke_on_exit 'rm -rf "$repo"'

tmux new-session -d -s "$S167" -x 100 -y 32 -c "$work" \
	"env $CFG_ENV_NOHIST ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN"
sleep 0.5

# A bare `/remember` is a usage toast — nothing is written.
blank="$work/../.zeroth/memory.md"
submit "$S167" "/remember"
usage="$(wait_pane 8 "$S167" -- -F "Usage: /remember")"
echo "==== Phase 167: a bare /remember is a usage line ===="
printf '%s\n' "$usage" | tail -6
expect_has "$usage" -F "Usage: /remember" "the usage line did not show"
[ ! -e "$blank" ] || fail "a bare /remember wrote a file"

# A real fact writes the project file under the repo root (the walk-up from
# `repo/src` finds `repo/.git`).
fact="cargo build before cargo test"
submit "$S167" "/remember $fact"
toast="$(wait_pane 10 "$S167" -- -F "Remembered in")"
echo "==== Phase 167: /remember confirms ===="
printf '%s\n' "$toast" | tail -8
expect_has "$toast" -F "Remembered in" "the /remember toast did not appear"

memory="$repo/.zeroth/memory.md"
[ -f "$memory" ] || fail "the project memory file was not created at $memory"
body="$(cat "$memory" 2>/dev/null)"
echo "==== Phase 167: the project memory file ===="
printf '%s\n' "$body"
expect_has "$body" -F "# Project memory" "the project file has no title"
expect_has "$body" -F -e "- [u] $fact" "the fact is not recorded under the user marker"
expect_has "$body" -F "## Notes" "the fact did not land in Notes"

# The next turn's context carries it: Ctrl+D's context view names the file.
keys "$S167" C-d
context="$(wait_pane 10 "$S167" -- -F ".zeroth/memory.md")"
echo "==== Phase 167: the fact is in the context window ===="
printf '%s\n' "$context" | tail -20
expect_has "$context" -F ".zeroth/memory.md" "the context view did not name the memory file"
expect_has "$context" -F "$fact" "the context view did not carry the fact"
keys "$S167" Escape

# Launched in the home directory the project layer is off: the fact goes to
# the user file under the throwaway config home instead.
S167H="${S}_memory_home"
tmux new-session -d -s "$S167H" -x 100 -y 32 -c "$SMOKE_HOME" \
	"env $CFG_ENV_NOHIST ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN"
sleep 0.5
submit "$S167H" "/remember prefers diffs before prose"
home_toast="$(wait_pane 10 "$S167H" -- -F "Remembered in")"
echo "==== Phase 167: /remember in the home directory ===="
printf '%s\n' "$home_toast" | tail -8
expect_has "$home_toast" -F "Remembered in" "the home-dir /remember did not confirm"

user_memory="$SMOKE_CFG/memory.md"
[ -f "$user_memory" ] || fail "the user memory file was not created at $user_memory"
user_body="$(cat "$user_memory" 2>/dev/null)"
echo "==== Phase 167: the user memory file ===="
printf '%s\n' "$user_body"
expect_has "$user_body" -F "# User memory" "the user file has no title"
expect_has "$user_body" -F "prefers diffs before prose" "the fact is not in the user file"
[ ! -e "$SMOKE_HOME/.zeroth/memory.md" ] || fail "a home-dir /remember wrote a project file"

