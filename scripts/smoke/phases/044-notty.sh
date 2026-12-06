#!/usr/bin/env bash
# Phase 44 — shell children are DETACHED from the controlling terminal (crate::subprocess, 

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# A `!` shell command must not inherit the TUI's controlling terminal. The
# canonical offender is sudo's password prompt, which opens /dev/tty: if that
# open succeeds the prompt paints over the interface and then waits on the
# keyboard the event loop is using. So the runner re-execs the binary's
# detached-exec helper: the child calls setsid() into a session with no
# controlling terminal, and opening /dev/tty fails immediately with ENXIO.
#
# To keep this deterministic without sudo (or when the runner is root), the
# probe redirects printf output to /dev/tty. If the child were still attached,
# the marker would appear on screen and the command would exit 0; detached, the
# redirection dies at once. printf assembles the marker from pieces so that the
# echoed command line itself never spells it.
SESS44="${S}_notty"
launch "$SESS44" 80 24
submit "$SESS44" "!printf 'LEAK%s\\n' _MARK > /dev/tty"
cell="$(wait_pane 6 "$SESS44" -S -40 -- -F "exit status:")"
dump "pane after '! printf … > /dev/tty' (detached — fails, never prints)" "$cell"
tmux kill-session -t "$SESS44" 2>/dev/null

# strerror(ENXIO) is chosen by libc, not by us, and differs between platforms:
# Linux prints "No such device or address", macOS prints "Device not
# configured". Either wording proves the open failed. LEAK_MARK on screen would
# prove the opposite.
if ! has "$cell" -E "No such device or address|Device not configured"; then
	fail "the /dev/tty open did not fail (the shell child still has a controlling terminal, so a sudo prompt would hijack the TUI)"
fi
expect_has "$cell" -F "exit status:" \
	"the '! … > /dev/tty' cell never resolved (the command blocked — the sudo-hang bug)"
expect_lacks "$cell" -F "LEAK_MARK" \
	"the marker printed over the TUI (the child wrote straight to /dev/tty)"
