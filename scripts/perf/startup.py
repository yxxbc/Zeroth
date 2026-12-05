#!/usr/bin/env python3
"""startup.py — measure Zeroth's startup in a real pty, the way the rival does.

The report is two timestamps per run, both from just before `exec`:

* **first** — the first byte the program writes to the terminal;
* **ready** — the first frame that shows the `❯` input box (the prompt is
  drawn with the first frame; the key reader is already live behind it).

It answers the one question `InlineViewport::init` blocks on — the `ESC[6n`
cursor-position report — with `ESC[1;1R`, so the measurement does not include a
two-second timeout that a dumb pty would otherwise pay. It runs in a 120×40
window, the benchmark's size, with the smoke suite's environment (dummy
backend, no update check, no tips, no persistent history) so no provider or
network is involved.

The tmux harness in `measure.sh` adds ~21 ms of `tmux new-session` + capture
spawn to every run; this script is the number to compare with LiteMiyu's
`ready` (16.8 ms warm P90). See `docs/ops/startup.md`.

Usage:
    scripts/perf/startup.py [--bin PATH] [--runs N] [--json]
"""

from __future__ import annotations

import argparse
import fcntl
import json
import os
import pty
import select
import shutil
import statistics
import struct
import sys
import tempfile
import termios
import time

COLS, ROWS = 120, 40
PROMPT = "❯".encode()


def once(
    binary: str, args: list[str], env: dict, settle_ms: int = 10
) -> tuple[float | None, float | None]:
    pid, fd = pty.fork()
    if pid == 0:  # child
        try:
            os.execve(binary, [binary] + args, env)
        except BaseException:
            os._exit(127)
    try:
        fcntl.ioctl(
            fd,
            termios.TIOCSWINSZ,
            struct.pack("HHHH", ROWS, COLS, 0, 0),
        )
        t0 = time.perf_counter()
        buf = b""
        first = None
        ready = None
        answered = False
        saw_frame = False
        deadline = t0 + 5.0
        while time.perf_counter() < deadline:
            r, _, _ = select.select([fd], [], [], 0.05)
            if not r:
                continue
            try:
                chunk = os.read(fd, 65536)
            except OSError:
                break
            if not chunk:
                break
            now = time.perf_counter()
            if first is None:
                first = now - t0
            buf += chunk
            if not answered and b"\x1b[6n" in buf:
                os.write(fd, b"\x1b[1;1R")
                answered = True
            if b"\x1b[?2026h" in chunk:
                saw_frame = True
            # `ready`: the composer is on screen. Zeroth draws `❯`; the rival
            # has no glyph we can key on, so the comparable signal is the
            # cursor being shown at the end of the first synchronized frame.
            if ready is None and (
                PROMPT in buf or (saw_frame and b"\x1b[?25h" in buf)
            ):
                ready = now - t0
                break
        return first, ready
    finally:
        # Give the program (and any env-gated timing line) time to settle
        # before SIGKILL; it cannot change the timestamps already recorded.
        time.sleep(settle_ms / 1000.0)
        # The TUI may ignore SIGTERM in raw mode; kill it and reap without
        # waiting on a handler that needs the loop to wake.
        for sig in (15, 9):
            try:
                os.kill(pid, sig)
            except ProcessLookupError:
                break
            time.sleep(0.02)
        try:
            os.waitpid(pid, os.WNOHANG)
        except ChildProcessError:
            pass
        os.close(fd)


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--bin", default="target/aarch64-apple-darwin/dist/zeroth")
    ap.add_argument("--runs", type=int, default=7)
    ap.add_argument("--json", action="store_true")
    ap.add_argument("--settle-ms", type=int, default=10, help="wait after ready before SIGKILL")
    ap.add_argument("--env", action="append", default=[], metavar="K=V")
    ap.add_argument("rest", nargs=argparse.REMAINDER, help="arguments passed to the binary")
    args = ap.parse_args()

    binary = os.path.abspath(args.bin)
    if not os.access(binary, os.X_OK):
        print(f"startup.py: not executable: {binary}", file=sys.stderr)
        return 2

    home = tempfile.mkdtemp(prefix="zeroth-startup.")
    env = dict(os.environ)
    env.update(
        {
            "ZEROTH_TUI": "inline",
            "ZEROTH_CONFIG_DIR": os.path.join(home, "cfg"),
            "ZEROTH_SESSIONS_DIR": os.path.join(home, "sessions"),
            "ZEROTH_SKILLS_DIR": os.path.join(home, "skills"),
            "ZEROTH_AGENTS_DIR": os.path.join(home, "agents"),
            "ZEROTH_HISTORY_FILE": "/dev/null",
            "ZEROTH_CHECKPOINTS": "0",
            "ZEROTH_PROJECT_CONFIG": "0",
            "ZEROTH_UPDATE_CHECK": "0",
            "ZEROTH_TIPS": "0",
            "ZEROTH_LANG": "en",
            "ZEROTH_DUMMY": "1",
        }
    )
    for key in ("ZEROTH_CONFIG_DIR", "ZEROTH_SESSIONS_DIR", "ZEROTH_SKILLS_DIR", "ZEROTH_AGENTS_DIR"):
        os.makedirs(env[key], exist_ok=True)
    for pair in args.env:
        key, _, value = pair.partition("=")
        env[key] = value

    try:
        once(binary, args.rest, env, args.settle_ms)  # warm-up: first-run config, page cache
        firsts, readies = [], []
        for _ in range(args.runs):
            first, ready = once(binary, args.rest, env, args.settle_ms)
            if first is not None:
                firsts.append(first * 1000)
            if ready is not None:
                readies.append(ready * 1000)
    finally:
        shutil.rmtree(home, ignore_errors=True)

    def stats(values):
        if not values:
            return None
        values = sorted(values)
        return {
            "median": round(statistics.median(values), 1),
            "p90": round(values[min(len(values) - 1, int(len(values) * 0.9))], 1),
            "runs": len(values),
        }

    result = {"bin": binary, "first_ms": stats(firsts), "ready_ms": stats(readies)}
    if args.json:
        print(json.dumps(result))
    else:
        print(f"{binary}")
        for label, key in (("first byte", "first_ms"), ("ready ❯", "ready_ms")):
            s = result[key]
            if s:
                print(f"  {label}: median {s['median']} ms, p90 {s['p90']} ms ({s['runs']} runs)")
            else:
                print(f"  {label}: no measurement")
    return 0 if readies else 1


if __name__ == "__main__":
    raise SystemExit(main())
