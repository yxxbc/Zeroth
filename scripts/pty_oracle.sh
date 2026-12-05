#!/usr/bin/env bash
# 交互式 shell 屏幕与 tmux 的差分校验（docs/tools/interactive-shell.md）：
# 让程序在会话自己的模拟器里跑，用 `examples/pty_oracle.rs` 录下它写出的每一个
# 字节；再把这些字节回放进一个 120x40 的 tmux 窗格，最后比对两块屏幕与光标。
# 一旦出现差异，就说明某个转义序列被一方的模拟器读懂了、另一方没有。
#
#   cargo build --example pty_oracle
#   scripts/pty_oracle.sh 'btop' [steps.jsonl|-] [outdir]
#
# 屏幕一致时退出码为 0，不一致时为 1。
set -euo pipefail

command=${1:?usage: pty_oracle.sh <command> [steps.jsonl|-] [outdir]}
steps=${2:--}
outdir=${3:-$(mktemp -d)}
repo_root=$(cd "$(dirname "$0")/.." && pwd)
oracle_bin=$repo_root/target/debug/examples/pty_oracle
mkdir -p "$outdir"

"$oracle_bin" "$command" "$steps" "$outdir/raw.bin" >"$outdir/ours.txt" 2>"$outdir/ours.err"

socket="pty-oracle-$$"
conf="$outdir/tmux.conf"
printf 'set -g status off\nset -g default-size 120x40\n' >"$conf"
# `raw -echo`：录下的字节原样到达 tmux——不会把 `\n` 补成 `\r\n`，字节里
# 那些查询得到的答复也不会被回显回来。
tmux -L "$socket" -f "$conf" new-session -d -x 120 -y 40 \
    "stty raw -echo; cat '$outdir/raw.bin'; touch '$outdir/replayed'; sleep 60"
# 等回放落盘（最多 100 次 × 0.05s）。
for ((attempt = 0; attempt < 100; attempt++)); do
    [ -e "$outdir/replayed" ] && break
    sleep 0.05
done
sleep 0.2
# `-e` 会把画线单元标成 SO/SI；普通抓屏只会显示它们对应的字母。
tmux -L "$socket" capture-pane -e -p -t 0 >"$outdir/tmux.txt"
tmux -L "$socket" display -p -t 0 '#{cursor_y} #{cursor_x} #{alternate_on}' >"$outdir/tmux.cursor"
tmux -L "$socket" kill-server 2>/dev/null || true

python3 - "$outdir" <<'PY'
import sys
from pathlib import Path

out = Path(sys.argv[1])

# SO（0x0e）到 SI（0x0f）之间，DEC 特殊图形字符集把 ASCII 字母画成线条和
# 符号；下面给出 `_` 到 `~` 的对应字符。
SHIFTED = " ◆▒␉␌␍␊°±␤␋┘┐┌└┼⎺⎻─⎼⎽├┤┴┬│≤≥π≠£·"
GLYPHS = {chr(ord("_") + n): ch for n, ch in enumerate(SHIFTED)}


def to_text(raw, shifted):
    """把 tmux `-e` 抓屏还原成文本：丢掉转义，按 SO..SI 画出线条单元。
    该状态会跨行延续，所以一并返回。"""
    chars = []
    pos = 0
    while pos < len(raw):
        ch = raw[pos]
        if ch == "\x1b":
            pos += 1
            if pos < len(raw) and raw[pos] == "[":
                # CSI：跳过参数字节，直到终止符（@ .. ~）。
                pos += 1
                while pos < len(raw) and not ("@" <= raw[pos] <= "~"):
                    pos += 1
            elif pos < len(raw) and raw[pos] == "]":
                # OSC：跳过负载，直到 BEL 或 ST。
                while pos < len(raw) and raw[pos] not in "\x07\x1b":
                    pos += 1
                if pos < len(raw) and raw[pos] == "\x1b":
                    pos += 1
            pos += 1
            continue
        if ch == "\x0e":
            shifted = True
        elif ch == "\x0f":
            shifted = False
        else:
            chars.append(GLYPHS.get(ch, ch) if shifted else ch)
        pos += 1
    return "".join(chars), shifted


def read_rows(name):
    """读取一份抓屏，去掉行尾空白和末尾空行。"""
    rows = []
    shifted = False
    for raw in (out / name).read_text(errors="replace").split("\n"):
        line, shifted = to_text(raw, shifted)
        rows.append(line.rstrip())
    while rows and not rows[-1]:
        rows.pop()
    return rows


tmux_rows = read_rows("tmux.txt")
ours_rows = read_rows("ours.txt")
cursor_y, cursor_x, alternate = (out / "tmux.cursor").read_text().split()
ours_err = (out / "ours.err").read_text()
print(f"tmux cursor ({int(cursor_y) + 1}, {int(cursor_x) + 1}) alternate {alternate == '1'}; ours: {ours_err.strip()}")

differ = 0
width = max(len(tmux_rows), len(ours_rows))
for row in range(width):
    tmux_line = tmux_rows[row] if row < len(tmux_rows) else ""
    ours_line = ours_rows[row] if row < len(ours_rows) else ""
    if tmux_line != ours_line:
        differ += 1
        print(f"line {row + 1}:\n  tmux: {tmux_line!r}\n  ours: {ours_line!r}")
print(f"{differ} line(s) differ ({out})")
sys.exit(1 if differ else 0)
PY
