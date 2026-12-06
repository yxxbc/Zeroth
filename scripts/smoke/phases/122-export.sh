#!/usr/bin/env bash
# Phase 122 — the `/export` page

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# This phase needs a clipboard-less environment: it reads back the app's
# OSC 52 fallback from tmux's paste buffer. A macOS GUI login has a real
# pasteboard, so the native path wins, no OSC 52 is ever written, and forcing
# the fallback would mean clobbering the developer's clipboard — something the
# suite never does. Skip loudly instead of failing a mechanism this machine
# cannot reach; `tests/clipboard_macos.rs` covers the native half (CI runs it
# on macOS with `--ignored`).
if [ "$(uname -s)" = Darwin ] && command -v launchctl >/dev/null 2>&1 &&
	[ "$(launchctl managername 2>/dev/null)" = Aqua ]; then
	smoke_skip "a GUI login has a native clipboard, so the OSC 52 fallback this phase reads cannot fire (set-clipboard would not see it)"
fi

# `/export` (docs/export.md) is `/copy` for the whole conversation: a
# read-only two-row page — `❯ 1. Copy to clipboard` and `2. Save to file`,
# with the highlighted row's description under the list and a key hint — that
# closes on the pick. The app is launched in a throwaway cwd so a saved file
# lands where the phase can read it. Empty conversation first: `/export` must
# toast `Nothing to export`, not write an empty file. Then a reply settles,
# `/export` opens the page, ↓ moves the `❯` to the file row whose description
# names the file's shape, and Enter writes
# `conversation-YYYY-MM-DD-HHMMSS.txt` into the cwd. The toast names that
# file; the file opens with the same startup banner the terminal showed and
# contains the user's message and the hand-off, with no trailing whitespace on
# any row, and the composer returns. A second `/export` picks the clipboard
# row: headless (the suite unsets the display variables) arboard has no
# clipboard server, so the OSC 52 fallback drops the text into tmux's paste
# buffer — Phase 28's trick.
exp_sess="${S}_export"
exp_dir="$(mktemp -d "$SMOKE_TMP/export.XXXXXX")"
launch -c "$exp_dir" "$exp_sess" 90 40 "$APP_ABS"
# tmux has to capture OSC 52 from the app into its own paste buffer (Phase 28).
tmux set-option -g set-clipboard on

# open_page — type `/export` at the composer and pick it from the palette.
open_page() {
	type_text "$exp_sess" "/export"
	sleep 0.3
	keys "$exp_sess" Enter
}

type_text "$exp_sess" "/export"
sleep 0.4
exp_palette="$(pane "$exp_sess")"
dump "the palette filtered to /export" "$exp_palette"
expect_has "$exp_palette" -F "Copy or save the conversation as plain text" "/export is missing from the slash-command palette"

# An empty conversation: a toast, no page, no file.
keys "$exp_sess" Enter
exp_empty="$(wait_pane 3 "$exp_sess" -F "Nothing to export")"
dump "/export with nothing to export" "$exp_empty"
expect_has "$exp_empty" -F "Nothing to export" "/export on an empty conversation did not toast 'Nothing to export'"
expect_lacks "$exp_empty" -F "Export conversation" "/export opened its page over an empty conversation"
if ls "$exp_dir"/conversation-*.txt >/dev/null 2>&1; then
	fail "/export wrote a file for an empty conversation"
fi

# Let a reply settle: its closing hand-off is committed and the screen still.
submit "$exp_sess" "hello there"
# The dummy streams in 45 ms chunks; on a loaded Mac the scripted reply (text
# plus Read/Edit/Bash) can take more than 15 s to reach its hand-off.
exp_settled="$(wait_settled 30 "$exp_sess" -F "$SETTLED_REPLY")"
dump "the reply settled" "$exp_settled"
expect_has "$exp_settled" -F "$SETTLED_REPLY" "the dummy reply never settled"

# The open page: title, blurb, both rows, the clipboard row's description, the
# hint — and the composer's footer hidden underneath.
open_page
exp_page="$(wait_pane 3 "$exp_sess" -F "Export conversation")"
dump "the page open (clipboard highlighted)" "$exp_page"
for text in "Export conversation" "as plain text" \
	"❯ 1. Copy to clipboard" "  2. Save to file" \
	"Copies the transcript to the system clipboard." \
	"↑↓ navigate  enter select  esc close"; do
	expect_has "$exp_page" -F "$text" "the open page is missing '$text'"
done
expect_lacks "$exp_page" -F "dummy_model_name ·" "the footer is still on screen under the page"
# Each row is exactly its label, once leading/trailing blanks are trimmed.
for label in "❯ 1. Copy to clipboard" "2. Save to file"; do
	if ! sed 's/^[[:space:]]*//; s/[[:space:]]*$//' <<<"$exp_page" | grep -qxF "$label"; then
		fail "the row '$label' carries something after the label"
	fi
done

# ↓ hands the ❯ to the file row; its description now names the file's shape
# and the directory it lands in.
keys "$exp_sess" Down
sleep 0.4
exp_file_row="$(pane "$exp_sess")"
dump "↓ highlights the file row" "$exp_file_row"
expect_has "$exp_file_row" -F "❯ 2. Save to file" "↓ did not move the ❯ to the file row"
expect_lacks "$exp_file_row" -F "❯ 1. Copy" "the clipboard row still wears the ❯ after ↓"
expect_has "$exp_file_row" -F "Writes conversation-YYYY-MM-DD-HHMMSS.txt into" "the file row's description does not name the file's shape"
expect_lacks "$exp_file_row" -F "Copies the transcript" "the clipboard row's description is still showing under the file row"

# Enter saves: the toast names the file, the page closes, the composer returns.
keys "$exp_sess" Enter
exp_saved="$(wait_pane 3 "$exp_sess" -E "Saved the conversation to conversation-[0-9]{4}-[0-9]{2}-[0-9]{2}-[0-9]{6}\.txt")"
dump "after Enter on the file row — the toast" "$exp_saved"
expect_has "$exp_saved" -E "Saved the conversation to conversation-[0-9]{4}-[0-9]{2}-[0-9]{2}-[0-9]{6}\.txt" "Enter on the file row did not confirm with a toast naming the file"
expect_lacks "$exp_saved" -F "Export conversation" "the pick did not close the page"
expect_has "$exp_saved" -F "dummy_model_name ·" "the composer and footer did not come back after the pick"

# The file sits in the cwd under the name the toast gave, opens with the
# startup banner as the terminal did (title row first, hint row under it),
# carries the user's message and the reply's hand-off, has no row with
# trailing whitespace (on screen a user bubble and banner rows are padded to
# full width), and ends with a newline.
exp_file="$(ls "$exp_dir"/conversation-*.txt 2>/dev/null | head -1)"
note "the exported file ($exp_file)"
if [ -z "$exp_file" ]; then
	fail "no conversation-*.txt landed in the cwd"
else
	cat "$exp_file"
	exp_name="$(basename "$exp_file")"
	expect_has "$exp_saved" -F "$exp_name" "the toast named a different file than the one written"
	if ! grep -qE '^conversation-[0-9]{4}-[0-9]{2}-[0-9]{2}-[0-9]{6}\.txt$' <<<"$exp_name"; then
		fail "the file name is not conversation-YYYY-MM-DD-HHMMSS.txt: $exp_name"
	fi
	expect_file_has "$exp_file" -F "❯ hello there" "the file does not hold the user's message"
	expect_file_has "$exp_file" -F "$SETTLED_REPLY" "the file does not hold the reply"
	if [ -z "$(head -1 "$exp_file" | tr -d '[:space:]')" ]; then
		fail "the file does not open on the banner's first row"
	fi
	# The title shares a row with the mascot art; which row depends on the
	# banner's metadata count, so it only has to be in the opening block,
	# not literally line 1.
	if ! head -3 "$exp_file" | grep -qF "$HEADER_MARK (v"; then
		fail "the file does not open with the startup banner's title row"
	fi
	expect_file_has "$exp_file" -F "Connect a model → /login" "the file does not carry the banner's hint row"
	if [ "$(grep -nF "Connect a model → /login" "$exp_file" | head -1 | cut -d: -f1)" -ge "$(grep -nF "❯ hello there" "$exp_file" | head -1 | cut -d: -f1)" ]; then
		fail "the banner does not sit above the conversation in the file"
	fi
	if grep -qE '[[:space:]]$' "$exp_file"; then
		fail "a row of the file carries trailing whitespace"
	fi
	if [ "$(tail -c1 "$exp_file" | od -An -c | tr -d ' ')" != '\n' ]; then
		fail "the file does not end in a newline"
	fi
fi

# A second /export, Enter on the clipboard row: the toast, the page closed,
# and the OSC 52 fallback landing the same text in tmux's buffer.
while tmux delete-buffer 2>/dev/null; do :; done
open_page
wait_pane 3 "$exp_sess" -F "Export conversation" >/dev/null || fail "the second /export did not open the page"
keys "$exp_sess" Enter
exp_copied="$(wait_pane 3 "$exp_sess" -F "Copied the conversation to clipboard")"
dump "after Enter on the clipboard row — the toast" "$exp_copied"
expect_has "$exp_copied" -F "Copied the conversation to clipboard" "Enter on the clipboard row did not confirm the copy"
expect_lacks "$exp_copied" -F "Export conversation" "the clipboard pick did not close the page"
exp_clip="$(tmux show-buffer 2>/dev/null)"
dump "tmux clipboard buffer (the OSC 52 fallback landed here)" "$exp_clip"
expect_has "$exp_clip" -F "❯ hello there" "the clipboard does not hold the user's message"
expect_has "$exp_clip" -F "$SETTLED_REPLY" "the clipboard does not hold the reply"
expect_has "$exp_clip" -F "$HEADER_MARK (v" "the clipboard does not open with the startup banner"
if [ -n "$exp_file" ] && [ "$exp_clip" != "$(cat "$exp_file")" ]; then
	fail "the clipboard and the file disagree about the conversation"
fi

# Esc closes an open page without picking anything — and writes no third file.
open_page
wait_pane 3 "$exp_sess" -F "Export conversation" >/dev/null || fail "the third /export did not open the page"
keys "$exp_sess" Escape
sleep 0.4
exp_closed="$(pane "$exp_sess")"
dump "after Esc" "$exp_closed"
expect_lacks "$exp_closed" -F "Export conversation" "the page is still on screen after Esc"
expect_has "$exp_closed" -F "dummy_model_name ·" "the composer and footer did not come back after Esc"
exp_count="$(ls "$exp_dir"/conversation-*.txt 2>/dev/null | wc -l | tr -d ' ')"
expect_eq "$exp_count" "1" "the cwd holds a different number of export files than the one pick wrote"
tmux kill-session -t "$exp_sess" 2>/dev/null
