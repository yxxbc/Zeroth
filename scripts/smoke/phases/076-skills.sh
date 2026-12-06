#!/usr/bin/env bash
# Phase 76 — the `Skill` tool loads an authored SKILL.md

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# The `Skill` tool (docs/tools/skills.md) shows one compact cell — a
# `● Skill(dataviz)` header and a green `⎿  Successfully loaded skill` row —
# and nothing more, even though the model is handed the skill's full body.
# That separation is the point: a long skill must not flood the transcript
# every time it is used. The body belongs to the model, so Ctrl+D (the derived
# context) shows it, the Ctrl+O transcript keeps only the cell, and the
# inline conversation shows neither.
skill_sess="${S}_skill_cell"
# A work dir, not the repo: the developer's own `.zeroth/memory.md` is project
# memory and would otherwise appear in this phase's derived context.
launch -n -c "$(work_dir skills)" "$skill_sess" 100 30 "$APP_ABS; echo CLI_APP_EXITED; sleep 60"
sleep 0.5
submit "$skill_sess" "load a skill for me"
wait_for 24 "$skill_sess" -S -80 -- -E "$SUMMARY_RE"
skill_inline="$(pane "$skill_sess" -S -80)"
dump "the skill cell" "$skill_inline"
expect_has "$skill_inline" -E "● Skill\(dataviz\)" "no '● Skill(dataviz)' cell header"
expect_has "$skill_inline" -F "Successfully loaded skill" "the cell is missing its 'Successfully loaded skill' row"
# The body went to the model, not the chat: neither line may surface here.
expect_lacks "$skill_inline" -F "Base directory for this skill" "the skill body leaked into the inline conversation"
expect_lacks "$skill_inline" -F "references/palette.md" "the skill body's text leaked into the inline conversation"

# Ctrl+D must carry the body: that is literally what the model received (the
# ToolOutcome::context split described in docs/tools/skills.md).
keys "$skill_sess" C-d
sleep 0.6
# The context view opens on its last message and takes the whole screen, so
# no `-S` scrollback can reach rows above the viewport. The base-directory
# header is the entry's first row; jump Home before reading.
keys "$skill_sess" Home
sleep 0.3
skill_context="$(pane "$skill_sess" -S -400)"
dump "the Ctrl+D context" "$skill_context"
for needle in "Base directory for this skill" "references/palette.md"; do
	expect_has "$skill_context" -F "$needle" "the context view is missing '$needle'"
done

# Ctrl+O is different on purpose: the transcript records what happened, so it
# keeps the cell and drops the body. That matches the two-text split used
# elsewhere (a rejected call shows its display line, not the instruction it
# carried) and keeps a huge skill out of the render cache.
keys "$skill_sess" q
sleep 0.5
keys "$skill_sess" C-o
sleep 0.6
skill_transcript="$(pane "$skill_sess" -S -400)"
dump "the Ctrl+O transcript" "$skill_transcript"
expect_has "$skill_transcript" -E "● Skill\(dataviz\)" "the transcript lost the skill cell"
expect_has "$skill_transcript" -F "Successfully loaded skill" "the transcript lost the cell's resolved row"
expect_lacks "$skill_transcript" -F "Base directory for this skill" "the transcript dumped the skill body (that belongs to ctrl+d)"

keys "$skill_sess" q
sleep 0.5
skill_restored="$(pane "$skill_sess")"
expect_has "$skill_restored" -F "dummy_model_name" "the composer did not come back after the overlays"
tmux kill-session -t "$skill_sess" 2>/dev/null || true
