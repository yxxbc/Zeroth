#!/usr/bin/env bash
# Phase 112 — the `/donate` page

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# This phase reads the OSC 52 fallback out of tmux's paste buffer, which needs a
# session with NO native clipboard. A macOS GUI login has a pasteboard: the
# native path wins, nothing is written as OSC 52, and forcing the fallback would
# mean overwriting the developer's real clipboard — which the suite never does.
# So skip loudly instead of failing a check this machine cannot exercise; the
# macOS half is `tests/clipboard_macos.rs`, which CI runs with `--ignored`.
if [ "$(uname -s)" = Darwin ] && command -v launchctl >/dev/null 2>&1 &&
	[ "$(launchctl managername 2>/dev/null)" = Aqua ]; then
	smoke_skip "a GUI login has a native clipboard, so the OSC 52 fallback this phase reads cannot fire (set-clipboard would not see it)"
fi

# What `/donate` must show (docs/ui/donate.md), and what it must not:
#
#   a gradient `♥ Support Zeroth` title over a dim blurb;
#   three off-chain links — Afdian, Email, WeChat — as clickable rows;
#   ONE address row, `❯ 1. XKO  X Layer`: ticker, coin, nothing after it;
#   the address in a rounded box, its network captioned on the row right under
#   that box (`Network: X Layer`), and an amber caution naming what goes wrong
#   on any other network;
#   `c` copies the highlighted address (toast names the coin; the address lands
#   verbatim in the paste buffer) without closing the page;
#   a digit past the one row changes nothing;
#   Esc returns the composer and its footer.
#
# The old multi-chain list is gone outright — not folded — so its coins and
# addresses must not appear at all.
S112="${S}_donate"
ADDRESS="XKO456c0e87173789d770d6a031ba320863dce6d2cc"
CAUTION="Send each coin only over a network listed under its address — a transfer on any other network cannot be recovered."
REMOVED=(
	"Bitcoin" "Ethereum" "Solana"
	"bc1qhwamfrwuhz64pk00l75ykfff2ang22ns64chf7"
	"0xEAf6fbabB9DBE7a23BfE22A7A6c4aCe02063524b"
	"Gwhv5c6uAa6aAz1MjwzV9QJpbm7CJWy2kuCeZ75mFc94"
)
# Rows with their surrounding whitespace trimmed — the shape assertions that
# care about a row's exact content use this, never a substring.
trimmed() { sed 's/^[[:space:]]*//; s/[[:space:]]*$//' <<<"$1"; }
# The same, joined into one line, for prose that wraps.
unwrapped() { trimmed "$1" | paste -sd' ' -; }
# The row immediately above / below the one holding ADDRESS.
above_address() { grep -B1 -F "$ADDRESS" <<<"$1" | head -1; }
below_address() { grep -A1 -F "$ADDRESS" <<<"$1" | tail -1; }

tmux new-session -d -s "$S112" -x 90 -y 40 "$APP"
# tmux has to capture OSC 52 into its own buffer (Phase 28's trick).
tmux set-option -g set-clipboard on
sleep 0.5

type_text "$S112" "/donate"
sleep 0.4
palette="$(pane "$S112")"
dump "the palette filtered to /donate" "$palette"
expect_has "$palette" -F "Support the project: links and the X Layer address" "/donate is missing from the slash-command palette"

keys "$S112" Enter
sleep 0.5
page="$(pane "$S112")"
dump "the page open (XKO highlighted)" "$page"
for want in "♥ Support Zeroth" "Free and open source" \
	"Afdian" "afdian.com/a/xynrin" "Email" "xynrin@icloud.com" \
	"WeChat" "github.com/yxxbc/zeroth#sponsorship" \
	"❯ 1. XKO  X Layer" "$ADDRESS" "Network: X Layer" \
	"↑↓ navigate  enter/c copy address  esc close"; do
	expect_has "$page" -F "$want" "the open page is missing '$want'"
done
for gone in "${REMOVED[@]}"; do
	expect_lacks "$page" -F "$gone" "the page still shows the removed '$gone'"
done

# The caution wraps at the pane width, so a phrase of it can straddle a row
# break; read it off the rows joined back together.
if ! grep -qF "$CAUTION" <<<"$(unwrapped "$page")"; then
	fail "the open page is missing the wrong-network caution, whole"
fi
# The address row is exactly the ticker and the coin — no network clause after
# the coin, which is what the caption underneath is for.
if ! trimmed "$page" | grep -qxF "❯ 1. XKO  X Layer"; then
	fail "the XKO row carries something after the coin"
fi
# The box: ╭ opens above the address, ╰ closes below it, and the network
# caption is the row after that — so someone who found an address and the box
# around it has the network in the same glance.
grep -qF "╭" <<<"$(above_address "$page")" || fail "no rounded top over the XKO address"
grep -qF "╰" <<<"$(below_address "$page")" || fail "no rounded bottom under the XKO address"
caption="$(grep -A2 -F "$ADDRESS" <<<"$page" | tail -1 | sed 's/^[[:space:]]*//; s/[[:space:]]*$//')"
[ "$caption" = "Network: X Layer" ] || fail "the XKO network caption is not directly under its box (saw '$caption')"

# The page takes the composer's place, so the footer is not on screen.
expect_lacks "$page" -F "dummy_model_name ·" "the footer is still on screen under the page"

# `c` copies the highlighted address. Empty the buffer first, so what is read
# back can only be what this keypress put there.
while tmux delete-buffer 2>/dev/null; do :; done
type_text "$S112" "c"
copied="$(wait_pane 3 "$S112" -F "Copied the XKO address to clipboard")"
dump "after c — the toast" "$copied"
expect_has "$copied" -F "Copied the XKO address to clipboard" "c did not confirm the copy with a toast naming the coin"
clip="$(tmux show-buffer 2>/dev/null)"
dump "tmux paste buffer (where the OSC 52 fallback lands)" "$clip"
[ "$clip" = "$ADDRESS" ] || fail "the clipboard does not hold the XKO address verbatim"
expect_has "$copied" -F "❯ 1. XKO" "copying closed the page"

# `2` names no row: the page stays, the highlight stays, nothing is drafted.
type_text "$S112" "2"
sleep 0.4
after_two="$(pane "$S112")"
dump "2 names no row" "$after_two"
expect_has "$after_two" -F "❯ 1. XKO  X Layer" "a digit past the last row moved the ❯"
expect_has "$after_two" -F "♥ Support Zeroth" "a digit past the last row closed the page"

# Esc closes it: composer and footer return, the address is gone from screen.
keys "$S112" Escape
sleep 0.4
closed="$(pane "$S112")"
dump "after Esc" "$closed"
expect_has "$closed" -F "dummy_model_name ·" "the composer and footer did not come back after Esc"
expect_lacks "$closed" -F "$ADDRESS" "the page is still on screen after Esc"

tmux kill-session -t "$S112" 2>/dev/null
