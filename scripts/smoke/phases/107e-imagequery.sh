#!/usr/bin/env bash
# Phase 107e — a terminal the environment cannot name is asked whether it draws kitty graphics

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# When neither TERM nor TERM_PROGRAM identifies a graphics-capable terminal,
# startup must ASK instead of guessing (docs/ui/images.md, "Detecting the
# terminal"). herdr reports TERM=xterm-256color and TERM_PROGRAM=herdr even
# though its emulator speaks kitty, so environment-only detection used to draw
# images as half blocks there. `InlineViewport::init` now sends the kitty
# graphics query and XTVERSION ahead of the cursor-position query in the same
# startup read; a terminal answers in order, ending with the cursor report.
#
# tmux cannot be that terminal (it ignores the kitty query, and a multiplexer
# is never asked), so this phase emulates it on a pty: the master side answers
# like the terminal under test and records every byte the app emits. Each run
# resumes the same rollout (which holds an image read) and counts kitty image
# transmissions (`ESC _ G … a=T`) versus half-block glyphs in the byte log:
#
#   1. herdr's real answer (OK, libghostty, cursor) → kitty graphics, with the
#      query wrapped in a pushed/popped title (tmux would file an unknown APC
#      as the pane title);
#   2. total silence → half blocks;
#   3. WezTerm, naming itself after OK but drawing no placeholders → half
#      blocks;
#   4. a tmux session → not asked at all;
#   5. keys typed during the read → land in the composer;
#   6. no cursor report → the two-second startup failure, tty restored.
PLAYER="$SMOKE_TMP/terminal.py"
cat >"$PLAYER" <<'PY'
"""Emulate the terminal under test: answer startup queries, record all output."""
import argparse
import fcntl
import os
import select
import struct
import subprocess
import termios
import time

parser = argparse.ArgumentParser()
parser.add_argument("--graphics", choices=("ok", "quiet"), default="quiet")
parser.add_argument("--xtversion", default="")
parser.add_argument("--type-ahead", default="")
parser.add_argument("--mute-cursor", action="store_true")
parser.add_argument("--lifetime", type=float, default=3.0)
parser.add_argument("--transcript", required=True)
parser.add_argument("--verdict", required=True)
parser.add_argument("rest", nargs=argparse.REMAINDER)
opts = parser.parse_args()
argv = opts.rest[1:] if opts.rest[:1] == ["--"] else opts.rest

MASTER, SLAVE = os.openpty()
fcntl.ioctl(SLAVE, termios.TIOCSWINSZ, struct.pack("HHHH", 30, 100, 1000, 600))


def become_session_leader():
    os.setsid()
    fcntl.ioctl(0, termios.TIOCSCTTY, 0)


child = subprocess.Popen(argv, stdin=SLAVE, stdout=SLAVE, stderr=SLAVE,
                         preexec_fn=become_session_leader, close_fds=True)

TOKENS = ((b"\x1b[6n", "cursor"), (b"\x1b_G", "kitty"), (b"\x1b[>q", "version"))


class Terminal:
    """Consume app output and answer each complete startup query in order."""

    def __init__(self, opts):
        self.opts = opts
        self.seen = b""
        self.scan = 0
        self.asked = []
        self.typed = False

    def absorb(self, chunk):
        self.seen += chunk
        self._answer_ready()

    def _answer_ready(self):
        while True:
            pending = []
            for token, tag in TOKENS:
                at = self.seen.find(token, self.scan)
                if at >= 0:
                    pending.append((at, tag))
            if not pending:
                return
            at, tag = min(pending)
            if tag == "kitty":
                stop = self.seen.find(b"\x1b\\", at)
                if stop < 0:
                    return  # wait for the rest of the APC string
                self.scan = stop + 2
                if b"a=q" not in self.seen[at:stop]:
                    continue  # an image going out, not a query
                self.asked.append("kitty")
                reply = b"\x1b_Gi=31;OK\x1b\\" if self.opts.graphics == "ok" else b""
            elif tag == "version":
                self.scan = at + len(b"\x1b[>q")
                self.asked.append("version")
                reply = b"\x1bP>|" + self.opts.xtversion.encode() + b"\x1b\\" if self.opts.xtversion else b""
            else:
                self.scan = at + len(b"\x1b[6n")
                self.asked.append("cursor")
                reply = b"" if self.opts.mute_cursor else b"\x1b[1;1R"
            if self.opts.type_ahead and not self.typed:
                # The question arrives after raw mode is on, so these bytes
                # reach the app's input reader instead of being echoed.
                self.typed = True
                os.write(MASTER, self.opts.type_ahead.encode())
                time.sleep(0.2)
            os.write(MASTER, reply)


terminal = Terminal(opts)
started = time.time()
left_at = None
with open(opts.transcript, "wb") as transcript:
    while time.time() - started < opts.lifetime:
        if left_at is None and child.poll() is not None:
            left_at = time.time() - started
        ready, _, _ = select.select([MASTER], [], [], 0.05)
        if ready:
            data = os.read(MASTER, 65536)
            transcript.write(data)
            terminal.absorb(data)
        elif left_at is not None:
            break
if child.poll() is None:
    child.terminate()
    child.wait()

# Read the final termios off the MASTER: on macOS the app's exit tears down
# the pty, so tcgetattr(slave) fails with ENOTTY while Linux still answers.
# Both descriptors share one termios; try the slave, fall back to the master.
try:
    tty_attrs = termios.tcgetattr(SLAVE)
except termios.error:
    tty_attrs = termios.tcgetattr(MASTER)
with open(opts.verdict, "w") as verdict:
    verdict.write("asked=%s\n" % ",".join(terminal.asked))
    verdict.write("exit=%s\n" % (child.returncode if left_at is not None else "running"))
    verdict.write("exited_after=%s\n" % ("%.1f" % left_at if left_at is not None else "-"))
    verdict.write("canonical=%d\n" % int(bool(tty_attrs[3] & termios.ICANON) and bool(tty_attrs[3] & termios.ECHO)))
PY

PLAY_DIR="$(mktemp -d "$SMOKE_TMP/terminal.XXXXXX")"
base64 -d >"$PLAY_DIR/shot.png" <<'PNG64'
iVBORw0KGgoAAAANSUhEUgAAAGQAAAA8CAIAAAAfXYiZAAADYUlEQVR4Ae3AA6AkWZbG8f937o3I
zKdyS2Oubdu2bdu2bdu2bWmMnpZKr54yMyLu+Xa3anqmhztr1a/aLvqjQguy0IIstCALLchCK7Qg
Cy3IQguy0IIstEILstCCLLQgCy3IQguy0AotyEILstCCLLQgC63Qgiy0IAstyEILstCCLLRCC7LQ
giy0IAstyEIrtCALLchCC7LQgiy0IAut0IIstCALLchCC7KQBQIKBBQIKBBQIKBAgYACAQUCCgQU
qOr+JCpX/QsAqFSu+pcBUKk80P7+6x3f/lWuei4AVDoeaPvkb5SOq54bAJXKVf8yACqVF+Kuu976
5ht+gqsAqFReiBtu+elSuQoAKh1X/csAqFRedE984ns85lHfw/9DAFQqL7pHvdj3ReX/IwAqlav+
ZQBUOv7N/vzPP/QVX/7r+f8AgErl3+zlX/kbo/L/AgCVylX/MgAqlf8ov/3bn/h6r/1F/J8EQKXj
P8prv8GXlo7/mwCoVK76lwFQqfwn+bmf+7y3fotP5f8GACqV/yRv8TafUSr/RwBQ6bjqXwZApfJf
4wd/8Kvf/V0/kv+lAKhU/mu863t+dFT+twKgUrnqXwZApeO/xbd8y3d8yAe9D/9bAFCp/Lf4oA97
v6j8rwFApXLVvwyASuV/gq/4ih/5xI97e/7HAqDS8T/Bx33yO5WO/7kAqFSu+pcBUKn8D/TZn/2L
n/fZb8T/HABUKv8Dffbnv2mp/A8CQKXjqn8ZAJXK/3wf93G/91Vf8Wr8NwKgUvmf7yu+5jWi8t8J
gErlqn8ZAJWO/3U+8AP/+tu/9SX5rwRApfK/zrd+50tH5b8UAJXKVf8yACqV/+3e9V2f8iM/+BD+
UwFQ6fjf7gd/7OGl4z8XAJXKVf8yACqV/2Pe4i3u/cWfO81/LAAqlf9jfu6Xri2V/2AAVDqu+pcB
UKn83/bar330u789598JgErl/7bf/v2NqPx7AVCpXPUvA6DS8f/Ky72c/+ovxL8WAJXK/yt/8TeK
yr8aAJXKVf8yACqV/88e9Sg/5YniXwRApeP/syc+TaXjXwZApXLVvwyASuWqZ7nhBt97l3heAFQq
Vz3LXfepVJ4PACodV/3LAKhUrnpBtrd9uC8AACqVq16Q/aWiAgBApXLVvwyAfwRqc6dvjMnyQgAA
AABJRU5ErkJggg==
PNG64
session_day="$SMOKE_SESSIONS/2026/07/23"
mkdir -p "$session_day"
{
	printf '{"timestamp":"2026-07-23T10:00:00.000Z","type":"session_meta","payload":{"id":"smoke-107e","timestamp":"2026-07-23T10:00:00.000Z","cwd":"%s","model":"dummy_model_name","originator":"zeroth","version":"0.1.0"}}\n' "$PLAY_DIR"
	printf '{"timestamp":"2026-07-23T10:00:01.000Z","type":"message","payload":{"role":"user","text":"look at shot.png","timestamp":"10:00 AM"}}\n'
	printf '{"timestamp":"2026-07-23T10:00:02.000Z","type":"tool","payload":{"name":"Read","args":"%s/shot.png","ok":true,"output":"Read image (PNG, 100x60, 2 KB)","timestamp":"10:00 AM","shell":false,"truncated":false,"arguments":"{\\"path\\":\\"%s/shot.png\\"}"}}\n' "$PLAY_DIR" "$PLAY_DIR"
	printf '{"timestamp":"2026-07-23T10:00:03.000Z","type":"message","payload":{"role":"assistant","text":"A colour gradient with a white diagonal.","timestamp":"10:00 AM"}}\n'
} >"$session_day/rollout-2026-07-23T10-00-00-10710715.jsonl"

# play NAME [harness opts…] [-- VAR=VALUE…] — one app session under the emulated
# terminal. The environment starts empty (`env -i`), then gets only herdr's two
# identity variables and the suite's hermetic config, so nothing else can hint
# at a graphics protocol. Bytes land in NAME.bytes; the verdict in NAME.verdict.
play() {
	local name="$1"
	shift
	local harness=() overrides=()
	while [ $# -gt 0 ] && [ "$1" != "--" ]; do
		harness+=("$1")
		shift
	done
	[ $# -gt 0 ] && shift
	overrides=("$@")
	# shellcheck disable=SC2086 # CFG_ENV_NOHIST expands to a list of assignments
	(cd "$PLAY_DIR" && env -i HOME="$HOME" PATH="$PATH" TERM=xterm-256color TERM_PROGRAM=herdr \
		$CFG_ENV_NOHIST ZEROTH_IMAGE_CELL_SIZE=5x10 ${overrides[@]+"${overrides[@]}"} \
		python3 -I "$PLAYER" --transcript "$SMOKE_TMP/$name.bytes" --verdict "$SMOKE_TMP/$name.verdict" \
		${harness[@]+"${harness[@]}"} -- "$BIN_ABS" --resume 10710715)
}
# One at a time. Six debug binaries on a two-core runner starved the first and
# fourth (`asked=''`: no startup query inside the 3 s window), and the job went
# red twice on commits whose phase passed locally — the same one-observation
# mistake as treating a slow build as a product bug.
play herdr --graphics ok --xtversion libghostty
play silent
play wezterm --graphics ok --xtversion "WezTerm 20240203-110809-5046fc22"
play tmux --graphics ok --xtversion libghostty -- TMUX=/tmp/tmux-0/default,1,0
play typed --graphics ok --xtversion libghostty --type-ahead "hello from before"
play mute --graphics ok --xtversion libghostty --mute-cursor --lifetime 4

field_of() { sed -n "s/^$2=//p" "$SMOKE_TMP/$1.verdict" 2>/dev/null; }
# BSD wc pads its count; strip whitespace so numbers compare on either OS.
occurrences() { grep -ao -- "$2" "$SMOKE_TMP/$1.bytes" 2>/dev/null | wc -l | tr -d '[:space:]'; }
kitty_transmits() { occurrences "$1" "$(printf '\033')_G[^;]*a=T"; }
# Match whole glyphs: under the C locale a bracket expression would also hit
# UTF-8 continuation bytes of box-drawing characters.
half_blocks() { occurrences "$1" '▀\|▄'; }
QUERY_BYTES="$(printf '\033[22;0t\033_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\033\\\033[23;0t\033[>q\033[6n')"

# 1. herdr's answer is believed and drawn with kitty graphics.
expect_eq "$(field_of herdr asked)" "kitty,version,cursor" "the herdr-like terminal was not questioned in order"
expect_eq "$(grep -acF -- "$QUERY_BYTES" "$SMOKE_TMP/herdr.bytes")" "1" \
	"startup did not send the titled kitty query, XTVERSION, then the cursor query"
[ "$(kitty_transmits herdr)" -ge 1 ] || fail "herdr's OK did not switch the picture to kitty graphics (no ESC _ G … a=T)"
# 2. silence keeps half blocks (the mascot is shared, so compare counts).
expect_eq "$(field_of silent asked)" "kitty,version,cursor" "the silent terminal was not questioned"
expect_eq "$(kitty_transmits silent)" "0" "a terminal that answered nothing got kitty graphics"
[ "$(half_blocks silent)" -gt "$(half_blocks herdr)" ] ||
	fail "the silent terminal's picture is not half blocks ($(half_blocks silent) vs herdr $(half_blocks herdr))"
# 3. WezTerm answers OK but names itself; it draws no placeholders.
expect_eq "$(kitty_transmits wezterm)" "0" "WezTerm's OK was trusted despite its name"
# 4. tmux is never asked about graphics; only the cursor query goes out.
expect_eq "$(field_of tmux asked)" "cursor" "the app questioned tmux about graphics"
expect_eq "$(kitty_transmits tmux)" "0" "the app drew kitty graphics under tmux"
# 5. Keys typed during the startup read reach the composer, and the answers
# afterwards still work.
[ "$(occurrences typed 'hello from before')" -ge 1 ] ||
	fail "keys typed during the startup read never reached the composer"
[ "$(kitty_transmits typed)" -ge 1 ] || fail "type-ahead between answers broke the kitty handshake"
# 6. No cursor report: the old two-second failure, with the tty restored.
expect_eq "$(field_of mute exit)" "1" "a terminal that never reported its cursor did not abort startup"
case "$(field_of mute exited_after)" in
1.9 | 2.* | 3.0) ;;
*) fail "startup gave up after $(field_of mute exited_after)s instead of about 2s" ;;
esac
expect_eq "$(field_of mute canonical)" "1" "a failed startup left the tty out of canonical mode"
[ "$(occurrences mute 'could not be read')" -ge 1 ] ||
	fail "a failed startup did not report that the cursor position was unreadable"
