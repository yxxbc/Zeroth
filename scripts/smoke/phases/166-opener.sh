#!/usr/bin/env bash
# Phase 166 — a file:// click opens the target as a PATH, and a failing opener says so

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# docs/ui/links.md *Opening a link*. On Debian + XFCE a click on a file tool's
# header did nothing: `xdg-open` dispatches a `file://` URI by its **scheme
# handler** (`x-scheme-handler/file`, which a browser can own) while a bare path
# goes by **content type** (`inode/directory` → the file manager), and the
# launch's stderr went to /dev/null so a refusal was invisible — a click that
# "did nothing" looked the same as a click that never landed.
#
# Proved here, with the opener replaced by a stand-in that records its argv
# (`ZEROTH_OPENER`, the Phase 113 recorder pattern):
#   - a click on a file tool header hands the stand-in the decoded absolute PATH
#     — no `file://`, no `%20`;
#   - a failing opener lands as a red toast instead of nothing happening.
#
# Two sessions, one click each: a click can scroll the conversation window, so
# reusing the first session's row would aim the second click at a moved target.
#
# The click is an SGR mouse press+release on a header's own row, found from the
# pane, so nothing depends on the layout above it. A click is the screen-owning
# mode's (`Session::on_mouse` returns early unless `accepts_pointer()`), and the
# suite pins inline for every other phase — so this one asks for full screen.

OPENER_LOG="$SMOKE_TMP/opener.log"
OPENER="$SMOKE_TMP/opener.sh"
recording_opener() {
	printf '#!/bin/sh\nprintf "%%s\\n" "$1" >> %s\n' "$OPENER_LOG" >"$OPENER"
	chmod +x "$OPENER"
	: >"$OPENER_LOG"
}
WORK="$(work_dir opener)"
# 点击的目标必须真实存在：打开前会先查文件（`src/open.rs::existing_local`），
# 不存在的路径直接报“找不到文件”，不会启动打开程序——那样这条阶段就测不到
# 打开程序拿到的 argv。演示后端只是“读”了这个名字，并不落盘，所以先建一个。
printf '#!/usr/bin/env python3\nNAME = "zeroth"\n' >"$WORK/about.py"

# row_of_header PANE — the first file-tool header's one-based row.
row_of_header() {
	printf '%s\n' "$1" | awk '/ (Read|Write|Edit)\(/ { print NR; exit }'
}
# col_of_header PANE ROW — just past the `(`, one-based.
col_of_header() {
	printf '%s\n' "$1" | sed -n "$2p" | awk '{ print index($0, "(") + 2 }'
}
# click_row SESSION COL ROW — an SGR press + release at that cell.
click_row() {
	tmux send-keys -t "$1" -l "$(printf '\033[<0;%s;%sM\033[<0;%s;%sm' "$2" "$3" "$2" "$3")"
}

# start_turn SESSION — launch, run the default dummy turn, and echo the settled
# pane.
start_turn() {
	local sess="$1"
	local app
	app="env $CFG_ENV_NOHIST ZEROTH_PERMISSIONS=0 ZEROTH_OPENER=$OPENER ZEROTH_TUI=full $BIN_ABS"
	launch -c "$WORK" "$sess" 100 40 "$app"
	submit "$sess" "$USER_MSG"
	if ! wait_settled 25 "$sess" -S -200 -- -F "Two commands away" >/dev/null; then
		# 长回复在流式中会锚定在回合开头（`docs/ui/redesign.md` §1.8），
		# 末段标记因此可能折到屏幕下方；先按 Ctrl+End 回到底部再判定，
		# 仍然等不到才算这一回合真的没有结束。
		tmux send-keys -t "$sess" C-End
		if ! wait_settled 10 "$sess" -S -200 -- -F "Two commands away" >/dev/null; then
			fail "the dummy turn never settled in $sess"
		fi
	fi
	tmux capture-pane -p -t "$sess"
}

# --- half one: the opener is handed a decoded PATH -------------------------
recording_opener
S_PATH="${S}_path"
pane="$(start_turn "$S_PATH")"
row="$(row_of_header "$pane")"
if [ -z "$row" ]; then
	dump "the settled pane (no file-tool header)" "$pane"
	fail "the dummy turn painted no file-tool header to click"
else
	col="$(col_of_header "$pane" "$row")"
	click_row "$S_PATH" "$col" "$row"
	# The launch is a worker thread; give it a moment to reach the stand-in.
	for _ in $(seq 1 50); do [ -s "$OPENER_LOG" ] && break; sleep 0.1; done
	opened="$(head -1 "$OPENER_LOG")"
	echo "==== Phase 166: the opener's argv ===="
	cat "$OPENER_LOG"
	expect_ne "$opened" "" "clicking a file header never reached the opener"
	case "$opened" in
	file://*)
		fail "the opener was handed a file:// URI (the scheme-handler bug): $opened"
		;;
	/*) ;; # an absolute path, what a content-type dispatcher needs
	*) fail "the opener was not handed an absolute path: $opened" ;;
	esac
	case "$opened" in
	*%*) fail "the path was not percent-decoded: $opened" ;;
	esac
	expect_has "$opened" -F "about.py" "the opened path does not name the written file"
fi
tmux kill-session -t "$S_PATH" 2>/dev/null

# --- half two: a failing opener is a visible failure ------------------------
# The stand-in records that it was reached *and* fails, so a missing toast can
# be told apart from a missing click.
printf '#!/bin/sh\nprintf "%%s\\n" "$1" >> %s\necho "no method available for opening" >&2\nexit 3\n' \
	"$OPENER_LOG" >"$OPENER"
chmod +x "$OPENER"
: >"$OPENER_LOG"
S_FAIL="${S}_fail"
pane="$(start_turn "$S_FAIL")"
row="$(row_of_header "$pane")"
if [ -z "$row" ]; then
	fail "the second session painted no file-tool header to click"
else
	col="$(col_of_header "$pane" "$row")"
	click_row "$S_FAIL" "$col" "$row"
	for _ in $(seq 1 50); do [ -s "$OPENER_LOG" ] && break; sleep 0.1; done
	if [ ! -s "$OPENER_LOG" ]; then
		dump "the pane (the failed click)" "$pane"
		fail "the click never reached the opener"
	fi
	if ! wait_for 10 "$S_FAIL" -F "Opening failed"; then
		dump "the pane after a failing opener" "$(tmux capture-pane -p -t "$S_FAIL")"
		fail "a failed launch raised no 'Opening failed' toast"
	else
		# The row is cut at the pane's width, so the assertion is on its head:
		# `Opening failed: <the opener's path>` — the opener that failed, which
		# is what a user needs to see first.
		toast="$(tmux capture-pane -p -t "$S_FAIL")"
		expect_has "$toast" -E "Opening failed: .*opener\.sh" \
			"the toast does not name the opener that failed"
	fi
fi
tmux kill-session -t "$S_FAIL" 2>/dev/null
rm -f "$OPENER" "$OPENER_LOG"
