#!/usr/bin/env bash
# Phase 121 — a SLOW token-by-token markdown stream never flickers, duplicates or rewrites a row
# smoke: tags=serial

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# A model that emits a few tokens a second stresses the inline renderer in a
# way a fast one never does: every transient markdown state — half-open `**`,
# a lone fence backtick, an empty heading, a table header before its delimiter,
# a wrapped code line — stays on screen for hundreds of milliseconds, leaving
# plenty of time for a row already committed to scrollback to be contradicted
# by the live strip above the box. The dummy's markdown tour streams all block
# kinds token by token (`stream::tokens`) at ZEROTH_CHUNK_DELAY_MS, and this
# phase watches the turn three ways:
#   1. scrollback must be append-only — each sample is a prefix of the next, so
#      a committed row never changes or shifts;
#   2. no content row may appear twice at a settled instant — the strip holds
#      only what scrollback does not, so committing a still-previewed row would
#      duplicate it until the next token. A duplicate counts only after two
#      consecutive samples (a mid-frame capture can read a synchronized update
#      half-parsed);
#   3. the raw byte log (`tmux pipe-pane`): every live-region clear must sit
#      inside a synchronized-update frame (Phase 15's rule, over a turn far
#      longer than Phase 15's).
# Afterwards the settled transcript must contain each phrase once, in document
# order, with the box flush at the bottom. A second 40x12 session runs faster:
# there the Rust signature wraps to three rows, the table degrades to records,
# and the preview slot is only a couple of rows.
slow_sess="${S}_slowstream"
narrow_sess="${S}_slownarrow"
raw_stream="$SMOKE_TMP/slow.raw"
slow_prompt="stream some markdown to me"
# One distinctive phrase per content line, in document order. Each must land
# exactly once; a wrapped line carries its phrase on its first row only.
TOUR_LINES=(
	"A markdown tour, streamed slowly"
	"I'm the built-in demo backend, and this reply"
	"## Inline styles"
	"Prose with"
	"## Lists"
	"A bullet long enough to wrap"
	"A bullet carrying"
	"A nested bullet under that one"
	"And one level deeper still"
	"An ordered item"
	"A second one, with"
	"A two-digit ordinal"
	"A finished task"
	"An open task"
	"A blockquote spanning"
	"two source lines, both dimmed"
	"## Code"
	"def fibonacci"
	"The n-th Fibonacci number"
	"a, b = 0, 1"
	"for _ in range"
	"a, b = b, a + b"
	"return a  # the blank line above"
	"fn very_long_function_name"
	"format!("
	"## A table"
	"Element"
	"Heading"
	"Fence"
	"Table"
	"### The end"
	"Every block kind, at a pace"
	"Two commands away"
)

tour_file="$SMOKE_TMP/tour-lines"
printf '%s\n' "${TOUR_LINES[@]}" >"$tour_file"
# Report every phrase seen more than once as `|phrase(count)` in one awk pass.
repeated_phrases() { # CAPTURE → duplicates, or empty
	printf '%s\n' "$1" | awk -v list="$tour_file" '
		BEGIN { while ((getline phrase < list) > 0) phrases[++total] = phrase }
		{ for (i = 1; i <= total; i++) if (index($0, phrases[i])) seen[i]++ }
		END { for (i = 1; i <= total; i++) if (seen[i] > 1) printf "|%s(%d)", phrases[i], seen[i] }'
}

launch "$slow_sess" 80 24 "env $CFG_ENV_NOHIST ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS ZEROTH_CHUNK_DELAY_MS=${SMOKE_SLOW_CHUNK_MS:-90} $BIN"
launch "$narrow_sess" 40 12 "env $CFG_ENV_NOHIST ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS ZEROTH_CHUNK_DELAY_MS=${SMOKE_NARROW_CHUNK_MS:-45} $BIN"
tmux pipe-pane -t "$slow_sess" -o "cat > $raw_stream"
submit "$slow_sess" "$slow_prompt"
submit "$narrow_sess" "$slow_prompt"
wait_for 5 "$slow_sess" -F "esc to interrupt" || fail "the slow turn never began"

# ---- observe the wide session ---------------------------------------------
# Captures go to FILES: `$(…)` strips trailing newlines, and the blank rows
# under a box that is not yet at the screen bottom are exactly that. Splitting
# a command substitution would leak visible rows into "history" and make a
# still scrollback look rewritten.
capture_file="$SMOKE_TMP/slow.capture"
history_file="$SMOKE_TMP/slow.history"
history_before="$SMOKE_TMP/slow.history.prev"
: >"$history_before"

last_footer() { printf '%s\n' "$1" | grep -nF 'dummy_model_name' | tail -1 | cut -d: -f1; }
samples=0
rewrites=0
dupe_samples=0
sticky_dupes=""
last_dupes=""
previous_footer=0
footer_climbs=0
while :; do
	# One capture per sample holds scrollback and screen together; split at
	# the pane's height. Two separate captures could straddle a scroll and
	# count the departing row twice.
	tmux capture-pane -t "$slow_sess" -p -S - >"$capture_file"
	head -n -24 "$capture_file" >"$history_file"
	screen="$(tail -n 24 "$capture_file")"
	samples=$((samples + 1))

	# 1. Scrollback is append-only: the previous sample is a prefix.
	prior_rows=$(wc -l <"$history_before")
	if [ "$prior_rows" -gt 0 ] &&
		! head -n "$prior_rows" "$history_file" | cmp -s - "$history_before"; then
		rewrites=$((rewrites + 1))
		if [ "$rewrites" -le 2 ]; then
			note "scrollback mutated (sample $samples); was:"
			tail -n 5 "$history_before"
			note "now:"
			head -n "$prior_rows" "$history_file" | tail -n 5
			note "visible screen at that sample:"
			printf '%s\n' "$screen"
		fi
	fi
	cp "$history_file" "$history_before"

	# 1b. The box must never move UP while the reply streams. The live region
	# is content-anchored: commits push the footer down until it reaches the
	# bottom and it stays there. A strip that briefly dropped its preview slot
	# between tokens used to lift the box two rows and drop it a token later —
	# the bounce a slow model makes visible at every closing fence.
	footer_now=$(last_footer "$screen")
	if [ "${footer_now:-0}" -gt 0 ] && [ "$footer_now" -lt "$previous_footer" ]; then
		# A torn frame — scrolled but not yet repainted — can show the old
		# footer one row high. Re-check a beat later: a real hop persists for
		# at least a chunk delay; a tear lasts microseconds.
		sleep 0.03
		recheck="$(tmux capture-pane -t "$slow_sess" -p)"
		footer_recheck=$(last_footer "$recheck")
		if [ "${footer_recheck:-0}" -gt 0 ] && [ "$footer_recheck" -lt "$previous_footer" ]; then
			footer_climbs=$((footer_climbs + 1))
			if [ "$footer_climbs" -le 2 ]; then
				note "box climbed from row $previous_footer to row $footer_recheck (sample $samples):"
				printf '%s\n' "$recheck"
			fi
		else
			footer_now="$footer_recheck"
		fi
	fi
	previous_footer="${footer_now:-$previous_footer}"

	# 2. No content row twice across scrollback + screen.
	dupes="$(repeated_phrases "$(cat "$capture_file")")"
	# Keep a periodic mid-stream frame for diagnosis (roughly every 4s).
	if [ $((samples % 60)) -eq 1 ]; then
		dump "mid-stream frame (sample $samples)" "$screen"
	fi
	if [ -n "$dupes" ]; then
		if [ "$dupes" = "$last_dupes" ]; then
			sticky_dupes="$dupes"
			note "a duplicated row persisted across two samples: $dupes"
			printf '%s\n' "$screen"
		else
			dupe_samples=$((dupe_samples + 1))
		fi
	fi
	last_dupes="$dupes"

	if printf '%s' "$screen" | grep -qE "^$SUMMARY_RE"; then
		break
	fi
	if [ "$samples" -gt 2400 ]; then
		fail "the slow turn exceeded the sampling budget"
		break
	fi
	sleep 0.05
done
tmux pipe-pane -t "$slow_sess"
final_all="$(tmux capture-pane -t "$slow_sess" -p -S -)"
final_screen="$(tmux capture-pane -t "$slow_sess" -p)"
dump "settled wide session (visible screen)" "$final_screen"
note "samples=$samples scrollback mutations=$rewrites box climbs=$footer_climbs transient duplicate samples=$dupe_samples sticky duplicates='${sticky_dupes}'"

# ---- 3. the raw byte stream ------------------------------------------------
sync_stats=$(sed -e $'s/\x1b\[?2026h/\\\n@SYNC@\\\n/g' \
	-e $'s/\x1b\[?2026l/\\\n@ENDSYNC@\\\n/g' \
	-e $'s/\x1b\[0\{0,1\}J/\\\n@ERASE@\\\n/g' "$raw_stream" | awk '
	/@SYNC@/ { depth = 1; opened = 1; frames++; next }
	/@ENDSYNC@/ { depth = 0; next }
	/@ERASE@/ { clears++; if (opened && depth == 0) stray++ }
	END { printf "frames=%d clears=%d outside=%d", frames + 0, clears + 0, stray + 0 }')
raw_bytes=$(wc -c <"$raw_stream")
note "raw stream: $raw_bytes bytes; $sync_stats"

# ---- wide-session assertions ----------------------------------------------
if [ "$rewrites" -ne 0 ]; then
	fail "scrollback rewrote itself $rewrites time(s) during the slow stream (a committed row changed or moved)"
fi
if [ -n "$sticky_dupes" ]; then
	fail "a content row stayed duplicated for two consecutive samples: $sticky_dupes"
fi
if [ "$footer_climbs" -ne 0 ]; then
	fail "the box climbed upward $footer_climbs time(s): the strip dropped rows between tokens instead of holding its place"
fi
case "$sync_stats" in
frames=0*) fail "the byte log contains no synchronized frames at all (recording broken?)" ;;
esac
case "$sync_stats" in
*outside=0) ;;
*) fail "a live-region clear happened outside a synchronized-update frame ($sync_stats)" ;;
esac
# A commit must repaint the region in place and clear only rows the previous
# region left below it — it must never blank the box first, or a terminal
# without synchronized output could present a boxless frame.
case "$sync_stats" in
*clears=0\ *) ;;
*) fail "a commit blanked the live region before repainting ($sync_stats): a terminal without mode 2026 could show it boxless" ;;
esac
expect_has "$final_screen" -E "^$SUMMARY_RE" "the slow turn never settled"

# Every phrase once, in document order.
previous_row=0
for phrase in "${TOUR_LINES[@]}"; do
	hits=$(printf '%s\n' "$final_all" | grep -cF -- "$phrase")
	if [ "$hits" -ne 1 ]; then
		fail "'$phrase' occurs $hits time(s) in the settled transcript (want exactly one)"
		continue
	fi
	row=$(printf '%s\n' "$final_all" | grep -nF -- "$phrase" | head -1 | cut -d: -f1)
	if [ "$row" -le "$previous_row" ]; then
		fail "'$phrase' is out of document order (row $row after row $previous_row)"
	fi
	previous_row=$row
done

# The box is flush at the bottom: the footer occupies the pane's last row.
footer_row=$(last_footer "$final_screen")
if [ "${footer_row:-0}" -lt 24 ]; then
	fail "after the slow turn the footer is on row ${footer_row:-none} of the 24-row pane (the box rose off the bottom)"
fi
expect_eq "$(count_bare_prompts "$final_screen")" 1 "expected exactly one composer prompt after the slow turn"
expect_eq "$(count_rules "$final_screen")" 2 "expected exactly one input box (two rules) after the slow turn"

# All grid rows share one width (emoji cells are two columns).
grid_widths="$(printf '%s\n' "$final_all" | grep -E '^[[:space:]]*(│|┌|├|└)' | sed 's/^[[:space:]]*//' | awk '{
	row = $0
	gsub(/│|┌|┐|└|┘|├|┤|┬|┴|┼|─/, "#", row)
	gsub(/✅/, "##", row)
	print length(row)
}' | sort -u | tr '\n' ' ')"
if [ "$(printf '%s' "$grid_widths" | wc -w)" -ne 1 ]; then
	fail "the streamed table's grid rows differ in width (${grid_widths})"
fi

# ---- the narrow session ----------------------------------------------------
narrow_all="$(wait_pane 120 "$narrow_sess" -S - -- -E "^$SUMMARY_RE")"
narrow_screen="$(tmux capture-pane -t "$narrow_sess" -p)"
dump "settled narrow session (visible screen)" "$narrow_screen"
expect_has "$narrow_screen" -E "^$SUMMARY_RE" "the narrow turn never settled"
for phrase in "A markdown tour" "def fibonacci" "fn very_long_function_name" "Two commands away"; do
	hits=$(printf '%s\n' "$narrow_all" | grep -cF -- "$phrase")
	if [ "$hits" -ne 1 ]; then
		fail "narrow: '$phrase' occurs $hits time(s) in the settled transcript (want exactly one)"
	fi
done
narrow_footer=$(last_footer "$narrow_screen")
if [ "${narrow_footer:-0}" -lt 12 ]; then
	fail "narrow: the footer is on row ${narrow_footer:-none} of the 12-row pane after the turn"
fi
expect_eq "$(count_bare_prompts "$narrow_screen")" 1 "narrow: expected exactly one composer prompt after the turn"
tmux kill-session -t "$slow_sess" 2>/dev/null
tmux kill-session -t "$narrow_sess" 2>/dev/null
