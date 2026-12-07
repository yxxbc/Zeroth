#!/usr/bin/env bash
# Phase 99 — a BAND OPENED UNDER A TALL STREAMING PREVIEW keeps the composer

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# docs/ui/table-streaming.md, "The preview slot is budgeted". The strip's
# preview used to be capped against a FIXED chrome allowance (box, status
# line, footer), so a forming table always ate the region's entire slack.
# Open `/`, `?` or `@` mid-table on a small terminal and the band asked for
# rows the terminal did not own: the constraint solver gave them to the strip
# and the textarea vanished until the turn ended — the reported bug. The
# budget now pays every other row the region owes first and the preview
# tail-follows into whatever is left, so box, band and status line coexist.
# This phase drives the reported size, once with each of the three bands.
sid="${S}_bandpreview"
for band_key in "/" "?" "@s"; do
	tmux kill-session -t "$sid" 2>/dev/null
	launch "$sid" 51 24
	submit "$sid" "response again but now with table"

	# The block must be genuinely taller than the region's slack: at 51
	# columns each record renders as four stacked lines, and the preview slot
	# is capped at `PREVIEW_MAX_ROWS` (10) so the whole terminal stays
	# scrollable — the fifth record fills it. Wait for that record by name:
	# an early one (`Shell Command`, record four) drops out of the tail as
	# later records stream, and a late one (`Regex`) lands too close to the
	# turn's end for the band to open mid-stream.
	if ! wait_for 25 "$sid" -F "Name: JavaScript"; then
		fail "the table demo never streamed past the region's slack"
	fi

	type_text "$sid" "$band_key"
	sleep 0.5
	band_pane="$(pane "$sid")"
	dump "Phase 99: '$band_key' opened mid-table on a 51x24 pane" "$band_pane"

	# The composer survives: its prompt row, plus both rules of the box.
	expect_has "$band_pane" -E '^❯' "'$band_key' mid-table squeezed the composer off the screen"
	# count_rules works in byte mode (the suite's POSIX locale makes `─+`
	# repeat the glyph's last byte); a rule row is one made only of `─`.
	band_rules="$(count_rules "$band_pane")"
	if [ "$band_rules" -ne 2 ]; then
		fail "the box lost a rule under the '$band_key' band ($band_rules of 2)"
	fi
	# Neither the band nor the turn's status line may be traded away.
	expect_has "$band_pane" -F "Working…" "the status line went missing under the '$band_key' band"

	# The first entry of the `?` band, in either wording: under 53 columns
	# it drops `for`/`to` to save two columns (docs/ui/shortcuts.md), and
	# that is exactly what leaves the strip rows to preview the table.
	case "$band_key" in
	"/") band_probe="/clear" ;;
	"?") band_probe="^  / (for )?commands " ;;
	*) band_probe="Dir" ;;
	esac
	expect_has "$band_pane" -E "$band_probe" "the '$band_key' band did not open"

	# The preview yielded, not the composer: the forming block is still
	# there, tail-following into the rows that remain.
	expect_has "$band_pane" -E "(Code Snippet|│)" "the forming table vanished from the strip entirely"
done
tmux kill-session -t "$sid" 2>/dev/null
note "a band opened under a tall streaming preview keeps the composer"
