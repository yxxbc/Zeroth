#!/usr/bin/env bash
# Phase 27 — Ctrl+V image paste

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Ctrl+V pulls an image off the desktop clipboard
# (docs/input/image-paste.md). The happy path needs a real clipboard server and
# is covered by the attach_image unit tests, which hand the reader a path
# directly. Here the suite has unset DISPLAY, WAYLAND_DISPLAY and XAUTHORITY, so
# even a desktop session behaves like a container or an SSH shell and the paste
# must refuse GRACEFULLY: a red "Failed to paste image" notice lands in
# scrollback, the refusal names what is missing on THIS platform (a macOS
# session is not a GUI login; elsewhere DISPLAY/WAYLAND_DISPLAY is the knob) and
# what works instead (read the image by path), and the composer keeps taking
# keys afterwards — no hang, no crash.
S27="${S}_imagepaste"
launch "$S27" 80 24

tmux send-keys -t "$S27" C-v
# Wait on the notice's last words so the capture holds the whole thing: the row
# wraps at 80 columns.
notice="$(wait_pane 4 "$S27" -S -20 -- -F "read its path")"
dump "Ctrl+V with no clipboard — graceful notice" "$notice"

tmux send-keys -t "$S27" -l "still alive"
sleep 0.3
after="$(tmux capture-pane -t "$S27" -p)"
dump "composer responsive after the failed paste" "$after"

tmux kill-session -t "$S27" 2>/dev/null

expect_has "$notice" -F "Failed to paste image" "Ctrl+V with no clipboard did not show a 'Failed to paste image' notice"
expect_has "$notice" -F "no desktop clipboard" "a paste with no display must say there is no desktop clipboard, not report a failed X11 probe"

# Name the knob the user actually has on this OS (clipboard::NO_DISPLAY_REASON
# on Unix, clipboard::macos on Darwin). Phrase-level assertions, because the
# notice wraps.
case "$(uname -s)" in
Darwin) missing="GUI" ;;
*) missing="WAYLAND_DISPLAY" ;;
esac
expect_has "$notice" -F "$missing" "the refusal must name what is missing, since fixing that is the fix (docs/input/image-paste.md)"
expect_has "$notice" -F "read its path" "the refusal must say what works instead: read the image by path"
expect_has "$after" -F "still alive" "the composer was unresponsive after a failed image paste (Ctrl+V hung or crashed the app)"
