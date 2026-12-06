#!/usr/bin/env bash
# Phase 15 — scrollback commits are FLICKER-FREE

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Every live-region clear that a commit emits has to sit inside a
# synchronized-update frame (docs/ui/flicker.md). The recording below is the raw
# byte stream of one whole streaming turn, taken with pipe-pane; each
# ESC[J / ESC[0J clear is located and the ones outside a
# ESC[?2026h … ESC[?2026l block are counted. A terminal that honours mode 2026
# then can never be shown the boxless intermediate state.
#
# Before the fix, `insert_before` cleared the region outside any sync block and
# repainted the box on a later flush — that was the streaming blink, and the
# pre-fix recording shows every clear outside. The recording is closed before
# quitting on purpose: restore()'s teardown clear is legitimately bare.
S15="${S}_sync"
recording="$(mktemp)"
launch "$S15" 80 24
tmux pipe-pane -t "$S15" -o "cat > $recording"

submit "$S15" "hello there"
wait_for 20.1 "$S15" -S -60 -- -E "$SUMMARY_RE" # up to ~20s: text + thinking + tools

tmux pipe-pane -t "$S15" # stop recording before the teardown clear
sleep 0.2
tmux send-keys -t "$S15" C-c # quit (an idle Esc would arm backtrack instead)
sleep 0.2
tmux kill-session -t "$S15" 2>/dev/null

# Split the stream so that each sync-begin, sync-end and clear marker owns a
# line, then walk the markers in order: a clear seen while depth is 0 — after at
# least one frame has opened — is a clear outside the protected region.
tally="$(sed -e $'s/\x1b\[?2026h/\\\n@SYNC@\\\n/g' \
	-e $'s/\x1b\[?2026l/\\\n@ENDS@\\\n/g' \
	-e $'s/\x1b\[0\{0,1\}J/\\\n@CLRJ@\\\n/g' "$recording" | awk '
	/@SYNC@/ { open = 1; frames++; next }
	/@ENDS@/ { open = 0; next }
	/@CLRJ@/ { clears++; if (frames > 0 && !open) bare++ }
	END { printf "frames=%d total=%d outside=%d", frames + 0, clears + 0, bare + 0 }')"
rm -f "$recording"

echo "==== Phase 15: live-region clears in the raw output stream — $tally ===="

# Two things must hold. The recording has to contain synchronized frames at all
# (frames=0 means the draw path never ran, or the recorder broke). And no clear
# may fall outside a frame.
# A commit does not clear the region any more — it repaints in place, so
# total=0 is the intended shape (docs/ui/slow-stream.md; Phase 121 pins the
# count); liveness is read from the frames, not from the clears.
case "$tally" in
frames=0*)
	fail "the recorded turn shows no synchronized frames — the draw path did not run (recording broken?)"
	;;
esac
case "$tally" in
*outside=0) ;;
*)
	fail "live-region clears OUTSIDE a synchronized-update frame ($tally) — scrollback commits can flicker the box"
	;;
esac
