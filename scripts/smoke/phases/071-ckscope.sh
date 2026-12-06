#!/usr/bin/env bash
# Phase 71 — checkpoints refuse the directories that are not projects, and say so

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Where checkpoints must decline to run, and how loudly
# (docs/state/checkpoint.md). Phase 49 covers the home directory; this phase
# covers the three cases behind "zeroth takes seconds to boot":
#
#   (a) a shared scratch parent — `/tmp`, everyone's junk. Measured at 9.7 s to
#       first frame over a 235 MB tree.
#   (b) zeroth's own state directory — with the store inside the work tree each
#       snapshot hashed the earlier ones back in, which is the reported 2 GB
#       `.zeroth`.
#   (c) a tree past the cost budget — forced here with a tiny
#       ZEROTH_CHECKPOINT_MAX_BYTES instead of writing 128 MiB.
#
# Each refusal must both disable the store and say why in a toast. A guard that
# goes quiet is what made the original report hard to place.
S71="${S}_ckscope"
ck_session="$(mktemp -d "$SMOKE_TMP/cksess.XXXXXX")"
ck_root="$(mktemp -d "$SMOKE_TMP/ck71.XXXXXX")"
ck_project="$(mktemp -d "$SMOKE_TMP/work71.XXXXXX")"
printf 'print("hi")\n' >"$ck_project/app.py"
ck_app="env HOME=$SMOKE_REAL_HOME $CFG_ENV ZEROTH_CHECKPOINTS=1 ZEROTH_CHECKPOINTS_DIR=$ck_root ZEROTH_SESSIONS_DIR=$ck_session ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN_ABS"

# Starts the app in a directory, waits for the footer, and reports the refusal
# toast (if any) and how many entries the store gained. The store root can be
# overridden per call so that (e) can point it inside the project.
probe() { # probe LABEL DIRECTORY COMMAND [STORE-ROOT]
	local label="$1" dir="$2" cmd="$3" root="${4:-$ck_root}"
	started=0 frame="" entries=0
	tmux new-session -d -s "$S71" -x 100 -y 24 -c "$dir" "$cmd"
	started=0
	for _ in $(seq 1 60); do
		tmux capture-pane -t "$S71" -p | grep -qF "dummy_model_name" && {
			started=1
			break
		}
		sleep 0.1
	done
	frame="$(tmux capture-pane -t "$S71" -p)"
	entries="$(ls -A "$root" 2>/dev/null | wc -l | tr -d ' ')"
	tmux kill-session -t "$S71" 2>/dev/null
	echo "==== Phase 71 ($label): ready=$started store_entries=$entries ===="
	printf '%s\n' "$frame" | grep -F "Checkpoints off" || echo "     (no refusal toast)"
	[ "$started" = 1 ] || fail "($label) the app did not start"
}

# (a) `/tmp` — refused before the store is even created.
probe "shared scratch parent" /tmp "$ck_app"
[ "$entries" = 0 ] || fail "launching in /tmp initialized the checkpoint store (a shared scratch dir must never be snapshot)"
expect_has "$frame" -F "shared scratch directory" "no 'Checkpoints off — a shared scratch directory…' toast in /tmp"

# (b) zeroth's own state directory ($SMOKE_CFG via ZEROTH_CONFIG_DIR) — the
# self-inclusion case, refused from either side.
probe "own state directory" "$SMOKE_CFG" "$ck_app"
[ "$entries" = 0 ] || fail "launching in the state dir initialized the store (the store would snapshot itself)"
expect_has "$frame" -F "own state directory" "no 'Checkpoints off — this is zeroth's own state directory' toast"

# (c) past the cost budget — the guard no denylist can express. The store is
# created (the probe needs it) but must end up holding no commit.
probe "over the cost budget" "$ck_project" "ZEROTH_CHECKPOINT_MAX_BYTES=1 $ck_app"
expect_has "$frame" -F "too big to snapshot" "no 'Checkpoints off — … too big to snapshot per turn' toast over the budget"
store_dir="$ck_root/$(printf '%s' "$ck_project" | sed 's/[^a-zA-Z0-9]/-/g')"
git --git-dir="$store_dir" rev-parse HEAD >/dev/null 2>&1 &&
	fail "an over-budget tree was snapshot anyway (the probe must refuse before 'git add -A')"
expect_lacks "$frame" -F "Snapshotting" "a refused tree announced a snapshot it will not take"

# (d) the control: the same directory, default budget. It checkpoints, and its
# cold session-start snapshot announces itself above the banner
# (`Snapshotting 1 file (12 B) for checkpoints…` — docs/state/checkpoint.md,
# "Saying so").
probe "in-budget project (control)" "$ck_project" "$ck_app"
git --git-dir="$store_dir" rev-parse HEAD >/dev/null 2>&1 ||
	fail "an ordinary project did not snapshot (the guards must be scoped, not a blanket disable)"
expect_lacks "$frame" -F "Checkpoints off" "an ordinary project raised a refusal toast"
expect_has "$frame" -F "Snapshotting 1 file (" "the cold session-start snapshot never announced itself (docs/state/checkpoint.md 'Saying so')"

# (e) a checkpoints root pointed INSIDE the project — the mechanism behind the
# 2 GB `.zeroth`. Without an anchored self-exclude, every `git add -A` restages
# the objects of the snapshots before it and the tracked set compounds turn by
# turn. The project must NOT lose its checkpoints over this: the store keeps
# itself out of its own snapshots. Two launches, so the second snapshot has the
# first one's objects available to restage.
nested_project="$(mktemp -d "$SMOKE_TMP/work71b.XXXXXX")"
printf 'print("hi")\n' >"$nested_project/app.py"
nested_root="$nested_project/.ck"
nested_app="env HOME=$SMOKE_REAL_HOME $CFG_ENV ZEROTH_CHECKPOINTS=1 ZEROTH_CHECKPOINTS_DIR=$nested_root ZEROTH_SESSIONS_DIR=$ck_session ZEROTH_STARTUP_DELAY_MS=$SMOKE_STARTUP_MS $BIN_ABS"

probe "store inside the project" "$nested_project" "$nested_app" "$nested_root"
expect_has "$frame" -F "Snapshotting 1 file (" "the cold first launch never announced its snapshot"

# A relaunch finds a warm store and nothing new, so the files>0 gate keeps it
# quiet.
probe "store inside the project (2)" "$nested_project" "$nested_app" "$nested_root"
expect_lacks "$frame" -F "Snapshotting" "a warm store announced a snapshot with nothing new"

nested_store="$nested_root/$(printf '%s' "$nested_project" | sed 's/[^a-zA-Z0-9]/-/g')"
nested_tracked="$(git --git-dir="$nested_store" --work-tree="$nested_project" ls-files 2>/dev/null)"
echo "==== Phase 71 (store inside the project): tracked=$(printf '%s' "$nested_tracked" | tr '\n' ' ') ===="
expect_has "$nested_tracked" -x "app.py" "a project holding its own checkpoints root lost its snapshots (the self-exclude must cost it nothing)"
expect_lacks "$nested_tracked" "^\.ck/" "the store staged its own objects (the compounding that made .zeroth 2 GB)"
