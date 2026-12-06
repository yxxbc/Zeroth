#!/usr/bin/env bash
# Phase 153 — zeroth -p on a terminal prints the run and leaves the terminal as it was

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Headless mode driven from a real tty (docs/cli/headless.md). Piped-mode
# coverage lives in cargo test (tests/headless.rs); the part only a terminal can
# prove is that a headless run leaves its terminal untouched:
#
#   * `zeroth -p --verbose` under tmux prints the run's log and its answer,
#     exits 0, and `stty -g` is identical before and after;
#   * the raw byte stream (pipe-pane) carries none of the escapes a viewport
#     would write — no cursor query, no alternate screen, no hidden cursor, no
#     bracketed paste, no synchronized update.
#
# The pane is then reused for the two flags `-p` shares with the TUI, checked on
# the TUI itself (`--permission-mode` and `-C` in the footer), and for a launch
# whose terminal can never answer the cursor query: that one must name the
# problem and point at `-p`, never print the io::Error's Debug form.
S153="${S}_headless"
hl_work="$(work_dir headless)"
hl_raw="$SMOKE_TMP/raw153.txt"
hl_app="env $CFG_ENV_NOHIST ZEROTH_DUMMY=1 ZEROTH_STARTUP_DELAY_MS=0 ZEROTH_CHUNK_DELAY_MS=0 $BIN_ABS"

tmux new-session -d -s "$S153" -c "$hl_work" -x 100 -y 40 \
	"sleep 0.5; before=\$(stty -g); $hl_app -p --verbose \"$USER_MSG\"; code=\$?; after=\$(stty -g); \
	if [ \"\$before\" = \"\$after\" ]; then echo HL_TTY_KEPT; else echo HL_TTY_CHANGED; fi; \
	echo HL_EXIT=\$code; sleep 60"
# The half-second above gives pipe-pane time to attach before the first byte.
tmux pipe-pane -t "$S153" -o "cat > $hl_raw"

hl_pane="$(wait_pane 30 "$S153" -S -80 -- -F "HL_EXIT=")" || fail "the headless run never exited"
tmux pipe-pane -t "$S153"
dump "zeroth -p --verbose \"$USER_MSG\" on a tty" "$hl_pane"
tmux kill-session -t "$S153" 2>/dev/null

# The TUI side of the shared flags. Launched from the fixture home so that `-C`
# is what moves the session — the footer must name the work dir, not the home.
S153T="${S}_headlesstui"
launch -c "$SMOKE_HOME" "$S153T" 100 30 "$APP_ABS --permission-mode master -C $hl_work"
hl_tui="$(wait_pane 10 "$S153T" -F "master")" || fail "the TUI never showed --permission-mode's mode"
dump "the TUI under --permission-mode master -C ~/headless" "$hl_tui"
keys "$S153T" C-c
tmux kill-session -t "$S153T" 2>/dev/null

# The failing launch: stdout is /dev/null, so the cursor query can never be
# answered (docs/cli/headless.md *Why it was missing*). Expect exit 1, a stderr
# that explains and names `-p`, restored tty modes, and no `Os { … }`.
S153N="${S}_headlessnotty"
hl_nt_err="$SMOKE_TMP/notty153.txt"
tmux new-session -d -s "$S153N" -c "$hl_work" -x 100 -y 40 \
	"before=\$(stty -g); $hl_app \"$USER_MSG\" >/dev/null 2>$hl_nt_err </dev/null; code=\$?; after=\$(stty -g); \
	if [ \"\$before\" = \"\$after\" ]; then echo NT_TTY_KEPT; else echo NT_TTY_CHANGED; fi; \
	echo NT_EXIT=\$code; sleep 60"
hl_nt="$(wait_pane 30 "$S153N" -F "NT_EXIT=")" || fail "the launch with no answering terminal never exited"
tmux kill-session -t "$S153N" 2>/dev/null
dump "zeroth \"$USER_MSG\" with stdout away from the pane (stderr)" "$(cat "$hl_nt_err")"

# --- the checks -------------------------------------------------------------
expect_has "$hl_tui" -E "~/headless +master" "the footer does not show -C's directory beside --permission-mode's mode"

expect_has "$hl_pane" -F "HL_EXIT=0" "the headless run did not exit 0"
expect_has "$hl_pane" -F "HL_TTY_KEPT" "the headless run left the terminal's modes changed"
expect_has "$hl_pane" -F "● Read(about.py)" "the run's log does not name its tool calls"
expect_has "$hl_pane" -F "Done in " "the run's log does not close on its footer"
expect_has "$hl_pane" -F "/login" "the answer never reached the terminal"
expect_lacks "$hl_pane" -F "────" "the headless run drew the TUI's input box"

# None of the viewport's escapes may appear in the raw stream.
for esc in '[6n' '[?1049h' '[?25l' '[?2004h' '[?2026h'; do
	if grep -qF "$(printf '\033')$esc" "$hl_raw"; then
		fail "the headless run wrote the terminal escape ESC$esc"
	fi
done

expect_has "$hl_nt" -F "NT_EXIT=1" "a launch whose terminal never answered did not exit 1"
expect_has "$hl_nt" -F "NT_TTY_KEPT" "a launch whose terminal never answered left the pane's modes changed"
expect_has "$(cat "$hl_nt_err")" -F "could not start the interface" "a launch with no answering terminal did not say why it stopped"
expect_has "$(cat "$hl_nt_err")" -F " -p \"your prompt\"" "a launch with no answering terminal did not name print mode"
expect_lacks "$(cat "$hl_nt_err")" -F "Os {" "a launch with no answering terminal printed the error's Debug form"

smoke_finish
