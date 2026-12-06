#!/usr/bin/env bash
# Phase 120 — full-screen Git change review

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Every Git action stays inside a throwaway fixture. The viewer is read-only,
# so the fixture's index, patches and file bytes are captured before and after
# the review and compared — that boundary is checked as well.
REVIEW_REPO="$(work_dir review)"
git -C "$REVIEW_REPO" init -q
git -C "$REVIEW_REPO" config user.name "Smoke Test"
git -C "$REVIEW_REPO" config user.email "smoke@example.invalid"

python3 - "$REVIEW_REPO" <<'PY'
import sys
from pathlib import Path

repo = Path(sys.argv[1])
(repo / "alpha-worktree.txt").write_text("".join(f"unchanged line {n:02d}\n" for n in range(1, 71)))
(repo / "beta-staged.txt").write_text("STAGED BEFORE\n")
PY
git -C "$REVIEW_REPO" add alpha-worktree.txt beta-staged.txt
git -C "$REVIEW_REPO" commit -qm "Initial review fixture"

python3 - "$REVIEW_REPO" <<'PY'
import sys
from pathlib import Path

repo = Path(sys.argv[1])
alpha = repo / "alpha-worktree.txt"
rows = alpha.read_text().splitlines()
rows[1] = "WORKTREE AFTER first hunk"
for slot in range(2, 7):
    rows[slot] = f"WORKTREE changed companion {slot:02d}"
rows[59] = "WORKTREE AFTER final hunk"
alpha.write_text("\n".join(rows) + "\n")

beta = repo / "beta-staged.txt"
beta.write_text("STAGED AFTER\nLONG " + "x" * 100 + " HORIZONTAL END\n")
(repo / "gamma-untracked.txt").write_text("".join(f"UNTRACKED review line {n:02d}\n" for n in range(1, 81)))
PY
git -C "$REVIEW_REPO" add beta-staged.txt

# What the review must leave untouched. `cksum` is POSIX and enough for a
# "nothing was written" check (sha256sum is GNU-only; docs/smoke.md, Portability).
repo_snapshot() {
	git -C "$REVIEW_REPO" status --porcelain=v1
	git -C "$REVIEW_REPO" diff --cached --binary
	git -C "$REVIEW_REPO" diff --binary
	cksum "$REVIEW_REPO/alpha-worktree.txt" "$REVIEW_REPO/beta-staged.txt" "$REVIEW_REPO/gamma-untracked.txt"
}
before_review="$(repo_snapshot)"

# A capture-based negative check for the polling spots below.
screen_lacks() { lacks "$(pane "$1")" -F "$2"; }

S120="${S}_diff"
launch -c "$REVIEW_REPO" "$S120" 120 34 "$APP_ABS"

# ---- palette entry and the opening screen ----
type_text "$S120" "/diff"
sleep "$SMOKE_TYPE_SETTLE"
palette_view="$(wait_pane 3 "$S120" -F "Review Git changes")"
dump "/diff in the palette" "$palette_view"
expect_has "$palette_view" -F "/diff" "the slash palette does not list /diff"

keys "$S120" Enter
opened="$(wait_pane 8 "$S120" -F "gamma-untracked.txt")"
dump "all changes" "$opened"
for part in "Git changes" "Files" "Patch" "alpha-worktree.txt" "beta-staged.txt" "gamma-untracked.txt"; do
	expect_has "$opened" -F "$part" "the review is missing '$part'"
done
expect_eq "$(tmux display-message -p -t "$S120" '#{alternate_on}')" "1" "/diff did not use the alternate screen"
expect_lacks "$opened" -F "dummy_model_name" "the conversation footer leaked into the full-screen review"

# ---- filters (toolbar order: 1 All, 2 Unstaged, 3 Staged, 4 Untracked) ----
keys "$S120" 2
unstaged="$(wait_pane 3 "$S120" -F "WORKTREE AFTER first hunk")"
dump "unstaged changes" "$unstaged"
expect_has "$unstaged" -F "WORKTREE AFTER first hunk" "2 did not show the unstaged patch"
expect_lacks "$unstaged" -F "beta-staged.txt" "the unstaged filter includes a staged-only file"
expect_lacks "$unstaged" -F "gamma-untracked.txt" "the unstaged filter includes an untracked file"

# ---- patch focus, hunk jumps, focus swap ----
keys "$S120" Enter
patch_focus="$(wait_pane 3 "$S120" -F "Patch focus")"
expect_has "$patch_focus" -F "Patch focus" "Enter did not focus the patch"
keys "$S120" n n
next_hunk="$(wait_pane 3 "$S120" -F "WORKTREE AFTER final hunk")"
expect_has "$next_hunk" -F "WORKTREE AFTER final hunk" "n did not reveal the next hunk"
keys "$S120" N
previous_hunk="$(wait_pane 3 "$S120" -F "WORKTREE AFTER first hunk")"
expect_has "$previous_hunk" -F "WORKTREE AFTER first hunk" "N did not return to the previous hunk"
keys "$S120" Tab
files_focus="$(wait_pane 3 "$S120" -F "Files focus")"
expect_has "$files_focus" -F "Files focus" "Tab did not return focus to the file list"

# ---- staged view and horizontal scrolling ----
keys "$S120" 3
staged="$(wait_pane 3 "$S120" -F "STAGED AFTER")"
dump "staged changes" "$staged"
expect_has "$staged" -F "STAGED BEFORE" "the staged patch omits the removed content"
expect_has "$staged" -F "STAGED AFTER" "3 did not show the staged patch"
expect_lacks "$staged" -F "alpha-worktree.txt" "the staged filter includes an unstaged-only file"
expect_lacks "$staged" -F "gamma-untracked.txt" "the staged filter includes an untracked file"

for _ in $(seq 1 20); do keys "$S120" Right; done
scrolled_right="$(wait_pane 3 "$S120" -F "HORIZONTAL END")"
expect_has "$scrolled_right" -F "HORIZONTAL END" "Right did not reveal the end of a long patch line"
for _ in $(seq 1 20); do keys "$S120" Left; done
scrolled_back="$(wait_pane 3 "$S120" -F "STAGED AFTER")"
expect_has "$scrolled_back" -F "STAGED AFTER" "Left did not return to the start of patch lines"

# ---- untracked view, End/Home and page jumps ----
keys "$S120" 4
untracked="$(wait_pane 3 "$S120" -F "UNTRACKED review line 01")"
expect_has "$untracked" -F "UNTRACKED review line 01" "4 did not show untracked file contents"
expect_lacks "$untracked" -F "alpha-worktree.txt" "the untracked filter includes a tracked file"

keys "$S120" Enter End
patch_end="$(wait_pane 3 "$S120" -F "UNTRACKED review line 80")"
expect_has "$patch_end" -F "UNTRACKED review line 80" "End did not reach the end of the patch"

keys "$S120" Home NPage
poll 3 screen_lacks "$S120" "UNTRACKED review line 01" || true
paged_down="$(pane "$S120")"
expect_lacks "$paged_down" -F "UNTRACKED review line 01" "PgDn did not scroll the patch"

keys "$S120" PPage Home
patch_start="$(wait_pane 3 "$S120" -F "UNTRACKED review line 01")"
expect_has "$patch_start" -F "UNTRACKED review line 01" "PgUp/Home did not return to the start of the patch"

# ---- filename search: ordinary letters are text, not review shortcuts ----
keys "$S120" 1 /
type_text "$S120" "gamma"
poll 3 screen_lacks "$S120" "alpha-worktree.txt" || true
search_view="$(wait_pane 3 "$S120" -F "UNTRACKED review line 01")"
expect_lacks "$search_view" -F "alpha-worktree.txt" "filename search did not filter the file list"
expect_lacks "$search_view" -F "beta-staged.txt" "filename search retained an unrelated path"

keys "$S120" Enter /
keys "$S120" Escape
expect_eq "$(tmux display-message -p -t "$S120" '#{alternate_on}')" "1" "Esc in filename search closed the review"
search_cancelled="$(wait_pane 3 "$S120" -F "alpha-worktree.txt")"
expect_has "$search_cancelled" -F "alpha-worktree.txt" "Esc did not clear the filename search"

keys "$S120" /
type_text "$S120" "missing-file"
search_empty="$(wait_pane 3 "$S120" -F "No matching files")"
expect_has "$search_empty" -F "No matching files" "an unmatched filename query has no empty state"

keys "$S120" Enter /
for _ in $(seq 1 12); do keys "$S120" BSpace; done
keys "$S120" Enter
search_cleared="$(wait_pane 3 "$S120" -F "alpha-worktree.txt")"
expect_has "$search_cleared" -F "beta-staged.txt" "clearing the filename query did not restore the file list"

keys "$S120" ']'
next_file="$(wait_pane 3 "$S120" -F "STAGED AFTER")"
expect_has "$next_file" -F "STAGED AFTER" "] did not select the next file"
keys "$S120" '['
previous_file="$(wait_pane 3 "$S120" -F "WORKTREE AFTER first hunk")"
expect_has "$previous_file" -F "WORKTREE AFTER first hunk" "[ did not select the previous file"

# ---- resizing is an I/O path of its own ----
tmux resize-window -t "$S120" -x 64 -y 18
narrow="$(wait_pane 3 "$S120" -F "Git changes")"
dump "resized review" "$narrow"
expect_has "$narrow" -F "Git changes" "the review disappeared on resize"

tmux resize-window -t "$S120" -x 80 -y 24
standard="$(wait_pane 3 "$S120" -F "Files")"
dump "standard 80-column review" "$standard"
expect_has "$standard" -F "Files" "the standard-width review did not restore the file pane"

tmux resize-window -t "$S120" -x 120 -y 34
wait_for 3 "$S120" -F "gamma-untracked.txt" || fail "the review did not recover its wide layout"

keys "$S120" q
closed="$(wait_pane 3 "$S120" -F "dummy_model_name")"
expect_has "$closed" -F "dummy_model_name" "q did not restore the conversation"
expect_eq "$(tmux display-message -p -t "$S120" '#{alternate_on}')" "0" "closing /diff left the terminal on its alternate screen"
expect_eq "$(repo_snapshot)" "$before_review" "reviewing changed the Git index or working files"

# ---- refresh sees a file created after opening; Ctrl+C closes, not quits ----
submit "$S120" "/diff"
wait_for 8 "$S120" -F "gamma-untracked.txt" || fail "the review did not reopen"
printf 'REFRESH NEW FILE\n' >"$REVIEW_REPO/delta-refresh.txt"
keys "$S120" r
refreshed="$(wait_pane 8 "$S120" -F "delta-refresh.txt")"
expect_has "$refreshed" -F "delta-refresh.txt" "r did not reload changes created after opening"

keys "$S120" C-c
ctrl_c_view="$(wait_pane 3 "$S120" -F "dummy_model_name")"
expect_has "$ctrl_c_view" -F "dummy_model_name" "Ctrl+C quit the app instead of closing the review"

# ---- a turn keeps streaming under the alternate screen ----
# The rollout summary is the completion signal, visible without leaving /diff.
# No earlier turn in this phase has written a summary.
submit "$S120" "$USER_MSG"
wait_for 6 "$S120" -F "Happy" || fail "the dummy turn never began streaming"
submit "$S120" "/diff"
turn_review="$(wait_pane 8 "$S120" -F "Git changes")"
expect_has "$turn_review" -F "Git changes" "/diff did not open during a running turn"
poll 30 grep -rqF --include='*.jsonl' '"type":"summary"' "$SMOKE_SESSIONS" || fail "the running turn did not finish while /diff was open"
expect_eq "$(tmux display-message -p -t "$S120" '#{alternate_on}')" "1" "finishing the turn unexpectedly closed the review"

keys "$S120" q
returned="$(wait_pane 3 "$S120" -S -80 -- -F "$SETTLED_REPLY")"
dump "conversation restored after a turn finished under /diff" "$returned"
expect_has "$returned" -F "$SETTLED_REPLY" "the completed reply was not restored after closing /diff"
expect_has "$returned" -E "$SUMMARY_RE" "the completed turn's summary was not restored after closing /diff"
expect_lacks "$returned" -F "esc to interrupt" "closing /diff left a stale streaming status"
tmux kill-session -t "$S120" 2>/dev/null

# ---- a clean initialized repo still opens the review ----
CLEAN_REPO="$(work_dir clean)"
git -C "$CLEAN_REPO" init -q
S120C="${S}_diffclean"
launch -c "$CLEAN_REPO" "$S120C" 100 28 "$APP_ABS"
CLEAN_RAW="$SMOKE_TMP/diff-clean.raw"
tmux pipe-pane -t "$S120C" -o "cat > $CLEAN_RAW"
submit "$S120C" "/diff"
clean_view="$(wait_pane 8 "$S120C" -F "Working tree clean")"
expect_has "$clean_view" -F "Working tree clean" "a clean unborn repository did not show its empty state"
poll 3 grep -aqF 'Working tree clean' "$CLEAN_RAW" || fail "the valid-repo terminal recording never reached the review"
tmux pipe-pane -t "$S120C"
# Positive control for the non-Git recording below.
expect_file_has "$CLEAN_RAW" -aF $'\033[?1049h' "a valid repository did not record its alternate-screen entry"

keys "$S120C" Escape
clean_closed="$(wait_pane 3 "$S120C" -F "dummy_model_name")"
expect_has "$clean_closed" -F "dummy_model_name" "Esc did not close the clean review"
tmux kill-session -t "$S120C" 2>/dev/null

# ---- a plain folder gets a neutral info toast and stays in chat ----
PLAIN_DIR="$(work_dir plain)"
S120N="${S}_diffplain"
launch -c "$PLAIN_DIR" "$S120N" 100 28 "$APP_ABS"
PLAIN_RAW="$SMOKE_TMP/diff-nonrepo.raw"
tmux pipe-pane -t "$S120N" -o "cat > $PLAIN_RAW"
submit "$S120N" "/diff"
nonrepo="$(wait_pane 8 "$S120N" -iE '^  (/diff|not a git repository)')"
nonrepo_styled="$(pane "$S120N" -e)"
# Wait for the toast in the recording before testing it: alternate_on=0 alone
# would miss a review that entered and left the alternate screen in a flash.
poll 3 grep -aiqE 'git repository|git working tree' "$PLAIN_RAW" || fail "the non-Git terminal recording never reached its toast"
tmux pipe-pane -t "$S120N"
dump "outside a Git worktree" "$nonrepo"
expect_has "$nonrepo" -E '^  Not a Git repository\.$' "a non-Git directory did not show only the concise Git info toast"
expect_lacks "$nonrepo" -F "fatal:" "the non-Git toast exposed Git's raw fatal diagnostic"
# Zeroth's default theme puts info toasts in its dim foreground (#7f849c),
# the footer's neutral grey; errors would be red instead.
if ! printf '%s\n' "$nonrepo_styled" | grep -F 'Not a Git repository.' | grep -qF '38;2;108;112;149'; then
	fail "the non-Git notice is not styled as a neutral info toast"
fi
if grep -aqF $'\033[?1049h' "$PLAIN_RAW"; then
	fail "a non-Git /diff entered the alternate screen before rejecting the directory"
fi
expect_has "$nonrepo" -F "dummy_model_name" "a rejected /diff did not leave the conversation usable"
expect_eq "$(tmux display-message -p -t "$S120N" '#{alternate_on}')" "0" "a non-Git directory entered the alternate screen"
[ ! -e "$PLAIN_DIR/.git" ] || fail "/diff initialized a Git repository"
tmux kill-session -t "$S120N" 2>/dev/null
