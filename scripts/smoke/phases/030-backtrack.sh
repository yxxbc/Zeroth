#!/usr/bin/env bash
# Phase 30 — Esc-Esc BACKTRACK

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Two finished exchanges, then the backtrack gesture (docs/input/backtrack.md):
# the first idle Esc arms it (the footer swaps the quit hint for the edit hint),
# the second opens the transcript as a preview, one more Esc walks the
# highlight to the older message, and Enter rewinds — back inline, the transcript
# truncated from that message on (here: all of it), the text returned to the
# composer. Resubmitting must stream a fresh turn all the way to turn 3's
# summary, which is what proves the loop survived the rewind.
S30="${S}_backtrack"
launch "$S30" 80 24

submit "$S30" "alpha question"
wait_for 20.1 "$S30" -S -40 -- -F "$SUMMARY_TURN1"
submit "$S30" "beta question"
wait_for 20.1 "$S30" -S -40 -- -F "$SUMMARY_TURN2"

tmux send-keys -t "$S30" Escape # arm
sleep 0.3
armed="$(tmux capture-pane -t "$S30" -p)"
dump "first Esc — backtrack armed, hint in the footer slot" "$armed"

tmux send-keys -t "$S30" Escape # preview
sleep 0.4
preview="$(tmux capture-pane -t "$S30" -p)"
dump "second Esc — transcript preview with backtrack hints" "$preview"

tmux send-keys -t "$S30" Escape # step older: beta → alpha
sleep 0.3
tmux send-keys -t "$S30" Enter # rewind
sleep 0.6
rewound="$(tmux capture-pane -t "$S30" -p)"
dump "Enter — rewound, the first message back in the composer" "$rewound"
# The rewind purges scrollback too (docs/input/backtrack.md, as /resume and a
# resize do). With "alpha question" held in the composer, any copy of
# "beta question" found above the fold means the dropped exchange lingered.
rewound_scroll="$(tmux capture-pane -t "$S30" -p -S -120)"

tmux send-keys -t "$S30" Enter # resubmit the recalled draft
resent="$(wait_pane 30 "$S30" -S -40 -- -F "$SUMMARY_TURN3")"
dump "rewound message resubmitted — a fresh turn streamed" "$resent"

expect_has "$armed" -F "esc again to edit previous message" \
	"the first idle Esc did not show the backtrack hint in the footer slot (did the app quit?)"
expect_has "$preview" -F "Transcript" \
	"the second Esc did not open the transcript overlay as the backtrack preview"
expect_has "$preview" -F "enter to edit message" \
	"the preview's key-hint row does not show the backtrack hints"
expect_has "$rewound" -F "❯ alpha question" \
	"after Enter the composer does not hold the rewound first message"
expect_lacks "$rewound" -F "beta question" \
	"the second exchange survived the rewind on the repainted screen"
expect_lacks "$rewound_scroll" -F "beta question" \
	"the rewound exchange lingered in scrollback (backtrack must Purge-rebuild, not overwrite in place)"
expect_has "$resent" -F "$SUMMARY_TURN3" \
	"resubmitting the rewound message never streamed to turn 3's '$SUMMARY_TURN3 …' summary"

tmux kill-session -t "$S30" 2>/dev/null
