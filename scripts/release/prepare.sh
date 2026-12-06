#!/usr/bin/env bash
# scripts/release/prepare.sh — bump the version everywhere it is written, and
# roll CHANGELOG.md's [Unreleased] into the release's own section.
#
#   scripts/release.sh prepare 0.2.0
#
# Six files carry the version, and all six are rewritten in place: Cargo.toml's
# [package] entry, Cargo.lock's record for the crate (byte for byte what
# `cargo update --workspace` writes), and each README's badge — the shields URL
# label and its alt text. CHANGELOG.md keeps its `## [Unreleased]` heading,
# empty, above a new `## [X.Y.Z] - <today>` that inherits the old body, and its
# link block gains the version's compare link (the tag link, for a first
# release) with [Unreleased] pointed past it.
#
# It refuses to start on a version that is not semver, is the current one,
# already has a changelog section or a local tag, or whose [Unreleased] is empty
# — the notes would be empty too. It finishes by running `check` and printing
# the commit, tag and push that hand the rest to the workflow.
#
# RELEASE_DATE=YYYY-MM-DD pins the date (the selftest does that).
#
# The awk programs are single-quoted on purpose: their `$0` is awk's, not the
# shell's.
# shellcheck disable=SC2016
set -euo pipefail
# shellcheck source-path=SCRIPTDIR
# shellcheck source=lib.sh
. "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/lib.sh"

version="${1:-}"
[ -n "$version" ] || die "usage: scripts/release.sh prepare VERSION"
is_semver "$version" || die "prepare: '$version' is not a semver version (X.Y.Z, optionally -pre)"
channel_of_version "$version" >/dev/null ||
	die "prepare: '$version' is not one of the three channels: X.Y.Z (latest), X.Y.Z-rc.N (rc), X.Y.Z-dev.DATE.N (dev)"

current="$(manifest_version)"
name="$(manifest_name)"
repo="$(manifest_repository)"
tag="$(tag_of "$version")"
today="${RELEASE_DATE:-$(date -u +%Y-%m-%d)}"
changelog="$(changelog_path)"

# --- the refusals, all before anything is written ---------------------------
[ "$version" != "$current" ] || die "prepare: $version is already the current version"
[ -z "$(changelog_date "$version")" ] || die "prepare: CHANGELOG.md already has a [$version] section"
if git -C "$RELEASE_ROOT" rev-parse --is-inside-work-tree >/dev/null 2>&1 &&
	[ -n "$(git -C "$RELEASE_ROOT" tag -l "$tag")" ]; then
	die "prepare: the tag $tag already exists"
fi
grep -q '^## \[Unreleased\]$' "$changelog" ||
	die "prepare: CHANGELOG.md has no '## [Unreleased]' section to roll"
[ -n "$(changelog_section Unreleased)" ] ||
	die "prepare: CHANGELOG.md's [Unreleased] section is empty — write the release's entries first"

# --- rewriting ---------------------------------------------------------------
# rewrite FILE FILTER [ARGS…] — replace FILE with FILTER's output, atomically.
# Through a temp file rather than `sed -i`, whose spelling differs between GNU
# and BSD.
rewrite() {
	local file="$1" tmp
	shift
	tmp="$(mktemp)"
	"$@" <"$file" >"$tmp"
	mv "$tmp" "$file"
}

# Cargo.toml: only the version inside [package], never a dependency's.
rewrite "$RELEASE_ROOT/Cargo.toml" awk -v v="$version" '
	/^\[/ { in_pkg = ($0 == "[package]") }
	in_pkg && !done && /^version[ \t]*=/ { print "version = \"" v "\""; done = 1; next }
	{ print }
'

# Cargo.lock: the one entry whose name is this crate.
rewrite "$RELEASE_ROOT/Cargo.lock" awk -v name="$name" -v v="$version" '
	/^\[\[package\]\]/ { pkg = "" }
	/^name = / { pkg = $0; sub(/^name = "/, "", pkg); sub(/"$/, "", pkg) }
	/^version = / && pkg == name && !done { print "version = \"" v "\""; done = 1; next }
	{ print }
'

# Every README's badge, in its two spellings: the shields URL (which escapes a
# `-` as `--`) and the alt text.
old_badge="$(badge_escape "$current")"
new_badge="$(badge_escape "$version")"
while read -r readme; do
	[ -f "$RELEASE_ROOT/$readme" ] || continue
	rewrite "$RELEASE_ROOT/$readme" sed \
		-e "s|img\.shields\.io/badge/Version-$old_badge-|img.shields.io/badge/Version-$new_badge-|" \
		-e "s|alt=\"Version: $current\"|alt=\"Version: $version\"|"
done < <(readme_badge_files)

# CHANGELOG.md. A first release links to the tag; every later one to the
# compare against the version before it.
previous="$(changelog_versions | sed -n '1p')"
if [ -n "$previous" ]; then
	section_link="$repo/compare/v$previous...$tag"
else
	section_link="$repo/releases/tag/$tag"
fi
rewrite "$changelog" awk -v v="$version" -v d="$today" -v repo="$repo" -v link="$section_link" '
	state == 0 && /^## \[Unreleased\]$/ { print; print ""; print "## [" v "] - " d; state = 1; next }
	state == 1 { if ($0 ~ /^[ \t]*$/) next; print ""; state = 2 }
	/^\[Unreleased\]: / { print "[Unreleased]: " repo "/compare/" "v" v "...HEAD"; print "[" v "]: " link; next }
	{ print }
'

ok "$name $current → $version ($today) in Cargo.toml, Cargo.lock, the READMEs and CHANGELOG.md"
bash "$RELEASE_LIB_DIR/check.sh"

cat >&2 <<EOF

Next, from $RELEASE_ROOT:
  git add Cargo.toml Cargo.lock README.md CHANGELOG.md
  git commit -m "Release $tag"
  git tag -a $tag -m "$name $tag"
  git push origin HEAD $tag          # the tag push runs .github/workflows/release.yml
EOF
