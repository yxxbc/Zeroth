#!/usr/bin/env bash
# Phase 168 — the automation row: an armed loop is VISIBLE, counts down, and a
# cancelled one leaves nothing behind

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# The bug this phase guards (docs/ui/schedule.md): the frontend showed nothing.
# A session armed for a wakeup, an idle one, and a just-cancelled one looked
# identical, so automation the user could not see could not be trusted — and a
# cancellation was only legible if the armed state had been legible first.
#
# The phase runs on the dummy backend: `/loop 90s …` arms a real timer, the row
# must appear with its countdown, the countdown must actually move (proving the
# strip is redrawn while the session waits — the 500 ms re-arm), and
# `/loop off` must take the row away with it.
S168="${S}_schedule"

tmux new-session -d -s "$S168" -x 100 -y 24 \
	"env $CFG_ENV ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN"
sleep 0.5
wait_pane 15 "$S168" -F "Zeroth" >/dev/null || fail "the session did not paint its banner"

# `⟳` is the loop glyph; the row also carries the tag, the countdown and the
# round. Wait on the glyph: it is style-independent and locale-independent.
submit "$S168" "/loop 90s say hi"
armed="$(wait_pane 20 "$S168" -S -120 -- -F "⟳")"
echo "==== Phase 168: the row appears ===="
printf '%s\n' "$armed" | grep -F "⟳" | tail -2
row() {
	printf '%s\n' "$1" | grep -F "⟳" | tail -1
}
armed_row="$(row "$armed")"
expect_has "$armed_row" -E "loop" "the row did not name the loop"
expect_has "$armed_row" -E "next wakeup in" "the row did not show the countdown"
expect_has "$armed_row" -E "round [0-9]+ of [0-9]+" "the row did not show the round"
expect_has "$armed_row" -E "every 1m 30s" "the row did not show the interval"

# The countdown must MOVE: the strip is redrawn while the session sits idle
# waiting on the timer (SCHEDULE_FRAME_INTERVAL), not only when a key arrives.
# Read the seconds out of both rows and compare them as numbers.
seconds_of() {
	printf '%s\n' "$1" |
		grep -oE "[0-9]+m [0-9]+s|[0-9]+s" |
		head -1 |
		awk -F'[ms]' '{ if (NF==3) print $1*60+$2; else print $1 }'
}
first_secs="$(seconds_of "$armed_row")"
[ -n "$first_secs" ] || fail "the countdown has no seconds to read ('$armed_row')"
# A fixed span is the point here: we are waiting for *time* to pass so the
# countdown has to move. `poll` with a predicate that never holds is the
# suite's way to wait a span without a bare `sleep`.
poll 2.5 false || true
later_row="$(row "$(pane "$S168" -S -120)")"
echo "==== Phase 168: the countdown moves ===="
printf '%s\n' "$later_row"
later_secs="$(seconds_of "$later_row")"
[ -n "$later_secs" ] || fail "the row lost its countdown ('$later_row')"
if [ "$later_secs" -ge "$first_secs" ]; then
	fail "the countdown did not tick ($first_secs -> $later_secs)"

fi

# Cancelling must remove the row — and its reserved line with it. `/loop off`
# is the user-facing form of the model's `schedule_wakeup stop=true`.
submit "$S168" "/loop off"
# Wait for the confirmation, then look for the row in the whole pane.
off_pane="$(wait_pane 15 "$S168" -S -160 -- -E "(?i)loop (stopped|off)")"
sleep 0.6
after="$(pane "$S168" -S -120)"
echo "==== Phase 168: after /loop off ===="
printf '%s\n' "$after" | tail -10
if printf '%s\n' "$after" | grep -qF "⟳"; then
	fail "the automation row survived the cancellation"
fi
if printf '%s\n' "$after" | grep -qF "next wakeup in"; then
	fail "the countdown survived the cancellation"
fi

smoke_finish "Phase 168 — an armed loop is visible and counts down; cancelling it removes the row"
