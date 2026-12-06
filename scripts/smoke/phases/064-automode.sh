#!/usr/bin/env bash
# Phase 64 — auto, the default permission mode, then master and manual

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Permission modes, walked end to end (docs/state/permissions.md). Most phases
# export ZEROTH_PERMISSION_MODE=manual before they launch; the first launches
# here deliberately do not, so the session begins in the built-in default,
# auto, and the footer proves it before anyone touches a key. Under auto the
# dummy's "auto permission" demo resolves by itself: the read-only listing
# skips the classifier (so it gets no note), the test run is approved by the
# offline heuristic and shows a dim '⎿ Allowed by auto mode classifier' line,
# and the delete is turned down with 'Denied by auto mode classifier'. No
# prompt opens and the default is never persisted. A single Shift+Tab moves to
# master, which keeps both commands quiet and writes "master"; another moves to
# manual, which must now be written explicitly because an absent mode means
# auto — a relaunch in the same directory then returns in manual. Finally a
# launch seeded with ZEROTH_PERMISSION_MODE=edit comes up in edit, and a
# command rule approved there saves only the allowlist: the stored mode stays
# manual.
MODE_SESSION="${S}_automode"
MODE_DIR="$SMOKE_TMP/cfg64"
MODE_FILE="$MODE_DIR/permissions.json"
mkdir -p "$MODE_DIR"
MODE_ENV="ZEROTH_PROJECT_CONFIG=0 ZEROTH_CONFIG_DIR=$MODE_DIR ZEROTH_CHECKPOINTS=0 ZEROTH_HISTORY_FILE=/dev/null ZEROTH_STARTUP_DELAY_MS=300"
DEFAULT_LAUNCH="env -u ZEROTH_PERMISSION_MODE $MODE_ENV $BIN"
SEEDED_LAUNCH="env ZEROTH_PERMISSION_MODE=edit $MODE_ENV $BIN"

# footer_mode CAPTURE MODE MESSAGE — the footer ends in MODE.
footer_mode() { expect_has "$1" -E "dummy_model_name · .*$2\$" "$3"; }
# occurrences NEEDLE HAYSTACK — how many lines carry NEEDLE.
occurrences() { grep -cF "$1" <<<"$2"; }

launch "$MODE_SESSION" 100 44 "$DEFAULT_LAUNCH"
first_screen="$(pane "$MODE_SESSION")"
dump "a fresh session, before any key" "$first_screen"
footer_mode "$first_screen" auto \
	"with no saved mode and no seed the session did not start in auto, the default"

submit "$MODE_SESSION" "auto permission demo"
auto_result="$(wait_pane 15 "$MODE_SESSION" -F "the delete was blocked")" ||
	fail "the auto-mode demo never resolved both classifier verdicts"
dump "auto — the classifier decided, no prompt opened" "$auto_result"
expect_has "$auto_result" -F "Bash(ls -la)" "the read-only command's cell is missing"
expect_has "$auto_result" -F "Bash(pytest -q)" "the classifier-allowed command's cell is missing"
expect_has "$auto_result" -F "Allowed by auto mode classifier" "the allowed cell lacks its classifier note row"
# The read-only listing is never shown to the classifier, so its span in the
# transcript must be free of the approval note (permissions.md).
listing_span="$(sed -n '/Bash(ls -la)/,/Bash(pytest -q)/p' <<<"$auto_result")"
expect_lacks "$listing_span" -F "Allowed by auto mode classifier" "the read-only listing went through the classifier"
expect_has "$auto_result" -F "Denied by auto mode classifier" "the delete was not denied by the classifier"
expect_has "$auto_result" -F "Reason:" "the denied cell lacks the classifier's reason line"
if [ -f "$MODE_FILE" ] && grep -qF '"mode"' "$MODE_FILE"; then
	fail "starting in the default wrote a mode to permissions.json: $(cat "$MODE_FILE")"
fi

# One Shift+Tab: auto becomes master.
keys "$MODE_SESSION" BTab
master_view="$(wait_pane 5 "$MODE_SESSION" -E "master\s*$")" ||
	fail "one Shift+Tab step from auto did not land the footer on master"
expect_has "$master_view" -F "Mode: master" "the master toast is missing"
wait_file 5 "$MODE_FILE" -F '"mode": "master"' ||
	fail "the master mode did not persist to permissions.json"
submit "$MODE_SESSION" "auto permission demo again"
master_result="$(wait_pane 15 "$MODE_SESSION" -F "all three commands ran to completion")" ||
	fail "the master-mode demo never completed"
dump "master — every command ran without a prompt" "$master_result"

# A second Shift+Tab: manual, which has to be written out.
keys "$MODE_SESSION" BTab
wait_for 5 "$MODE_SESSION" -E "manual\s*$" ||
	fail "a second Shift+Tab step did not land the footer on manual"
wait_file 5 "$MODE_FILE" -F '"mode": "manual"' ||
	fail "manual was not written to permissions.json — absent means auto now, so it would read back as auto"
history="$(pane "$MODE_SESSION" -S -400)"
expect_lacks "$history" -F "Do you want to proceed?" "a permission prompt opened in auto/master mode"
expect_eq "$(occurrences "Denied by auto mode classifier" "$history")" "1" \
	"master mode denied (or re-denied) a command; only auto's single denial may exist"
expect_eq "$(occurrences "Allowed by auto mode classifier" "$history")" "1" \
	"master mode noted a classifier approval; only auto's single note may exist"
keys "$MODE_SESSION" C-c
wait_gone 10 "$MODE_SESSION" || fail "the app did not quit on Ctrl+C"

# A restart in the same directory must find the saved manual mode.
launch "$MODE_SESSION" 100 44 "$DEFAULT_LAUNCH"
restarted="$(pane "$MODE_SESSION")"
dump "relaunched in the same directory" "$restarted"
footer_mode "$restarted" manual "a project saved in manual did not come back in manual after a restart"
keys "$MODE_SESSION" C-c
wait_gone 10 "$MODE_SESSION" || fail "the relaunched app did not quit on Ctrl+C"

# A seeded launch: the seed wins over the saved manual, for this run only.
launch "$MODE_SESSION" 100 44 "$SEEDED_LAUNCH"
seeded="$(pane "$MODE_SESSION")"
footer_mode "$seeded" edit "ZEROTH_PERMISSION_MODE=edit did not seed the run over the saved manual"
# Edit mode governs file changes, not commands, so the demo's listing still
# asks (the read-only fast path belongs to auto). Choosing option 2 records a
# rule while the gate is running on the seed; the test run prompts and is
# allowed once; the delete is refused.
submit "$MODE_SESSION" "auto permission demo"
wait_for 10 "$MODE_SESSION" -F "Do you want to proceed?" ||
	fail "edit mode did not ask about the demo's listing"
keys "$MODE_SESSION" 2
wait_file 5 "$MODE_FILE" -F '"ls *"' ||
	fail "option 2 on the listing did not save its rule"
wait_for 10 "$MODE_SESSION" -F "don't ask again for: pytest" ||
	fail "the test run's prompt never opened after the listing's rule"
keys "$MODE_SESSION" 1
wait_for 10 "$MODE_SESSION" -F "don't ask again for: rm" ||
	fail "the delete's prompt never opened after the test run's"
keys "$MODE_SESSION" 3
seeded_result="$(wait_pane 15 "$MODE_SESSION" -F "the delete was blocked")" ||
	fail "the seeded demo never finished"
dump "seeded edit — one rule saved, the delete refused" "$seeded_result"
keys "$MODE_SESSION" C-c
wait_gone 10 "$MODE_SESSION" || fail "the seeded app did not quit on Ctrl+C"
note "permissions.json after the seeded run"
cat "$MODE_FILE" 2>/dev/null
expect_file_has "$MODE_FILE" -F '"mode": "manual"' "a rule saved under the seed overwrote the saved mode — the seed reached the file"
expect_file_lacks "$MODE_FILE" -F '"mode": "edit"' "the ZEROTH_PERMISSION_MODE seed was saved to permissions.json"
