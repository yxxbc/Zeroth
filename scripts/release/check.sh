#!/usr/bin/env bash
# scripts/release/check.sh — everything a version is written in agrees.
#
#   scripts/release.sh check            # the tree is consistent with itself
#   scripts/release.sh check v0.1.0     # …and the tag names that version
#
# Every mismatch is reported before the command fails, so one run tells you all
# of what to fix. The release workflow calls this first on a tag push (it passes
# $GITHUB_REF_NAME); CI calls it on every push without a tag. A bump in
# Cargo.toml with no changelog entry — or the reverse — therefore never makes it
# to a tag.
#
# The rules (docs/ops/release.md):
#
#   1. Cargo.toml's [package] version is semver.
#   2. Cargo.lock records the same version for the crate. `--locked` would
#      refuse to build otherwise; this says so in one line first.
#   3. Every README's version badge — both the URL label and the alt text —
#      says the same version.
#   4. CHANGELOG.md carries a `## [X.Y.Z] - YYYY-MM-DD` section for it, with a
#      body and a `[X.Y.Z]: url` link reference.
#   5. CHANGELOG.md keeps its `## [Unreleased]` section and link.
#   6. Given a TAG: the tag is `vX.Y.Z` for that version, and `[Unreleased]` is
#      empty — anything left there was written for this release and never
#      rolled into it.
set -euo pipefail
# shellcheck source-path=SCRIPTDIR
# shellcheck source=lib.sh
. "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/lib.sh"

tag="${1:-}"
# On a tag push the workflow names the tag instead of passing it.
if [ -z "$tag" ] && [ "${GITHUB_REF_TYPE:-}" = tag ]; then
	tag="${GITHUB_REF_NAME:-}"
fi

version="$(manifest_version)"
name="$(manifest_name)"
changelog="$(changelog_path)"

if [ -z "$version" ]; then
	die "Cargo.toml: no [package] version found under $RELEASE_ROOT"
fi

# --- 1. the manifest --------------------------------------------------------
if is_semver "$version"; then
	ok "Cargo.toml: $name $version"
else
	fail "Cargo.toml: version '$version' is not semver (X.Y.Z, optionally -pre or +build)"
fi

# --- 2. the lockfile --------------------------------------------------------
locked="$(lock_version "$name")"
if [ "$locked" = "$version" ]; then
	ok "Cargo.lock: $name $locked"
else
	fail "Cargo.lock records $name ${locked:-<none>}, Cargo.toml says $version — run scripts/release.sh prepare, or cargo update --workspace"
fi

# --- 3. the badges ----------------------------------------------------------
badges_agree() { # badges_agree FILE — true when URL label and alt both match
	local file="$1" label alt
	label="$(readme_badge_version "$file")"
	alt="$(readme_alt_version "$file")"
	[ "$label" = "$version" ] && [ "$alt" = "$version" ] || {
		# Remember which README disagreed and how, for the failure line below.
		badge_said="${label:-<none>}|${alt:-<none>}"
		return 1
	}
}
while read -r readme; do
	[ -f "$RELEASE_ROOT/$readme" ] || continue
	if badges_agree "$RELEASE_ROOT/$readme"; then
		ok "$readme: version badge $version"
	else
		local_label="${badge_said%%|*}"
		local_alt="${badge_said##*|}"
		fail "$readme: version badge says '$local_label' (alt '$local_alt'), Cargo.toml says $version"
	fi
done < <(readme_badge_files)

# --- 4 and 5. the changelog -------------------------------------------------
if [ ! -f "$changelog" ]; then
	fail "CHANGELOG.md is missing"
else
	released_on="$(changelog_date "$version")"
	if [ -z "$released_on" ]; then
		fail "CHANGELOG.md: no '## [$version] - YYYY-MM-DD' section — write the release's entry (scripts/release.sh prepare rolls [Unreleased] into one)"
	elif [ -z "$(changelog_section "$version")" ]; then
		fail "CHANGELOG.md: the [$version] section is empty"
	else
		ok "CHANGELOG.md: [$version] - $released_on"
	fi
	if [ -z "$(changelog_link "$version")" ]; then
		fail "CHANGELOG.md: no '[$version]: <url>' link reference at the bottom"
	fi

	if ! grep -q '^## \[Unreleased\]$' "$changelog"; then
		fail "CHANGELOG.md: no '## [Unreleased]' section"
	elif [ -z "$(changelog_link Unreleased)" ]; then
		fail "CHANGELOG.md: no '[Unreleased]: <url>' link reference"
	else
		ok "CHANGELOG.md: [Unreleased] section and link present"
	fi
fi

# --- 6. the tag -------------------------------------------------------------
if [ -n "$tag" ]; then
	expected="$(tag_of "$version")"
	if [ "$tag" = "$expected" ]; then
		ok "tag $tag names $version"
	else
		fail "tag '$tag' does not name Cargo.toml's version $version (expected $expected)"
	fi
	if [ -f "$changelog" ] && [ -n "$(changelog_section Unreleased)" ]; then
		fail "CHANGELOG.md: [Unreleased] still has entries — roll them into [$version] before tagging"
	fi
fi

finish "release check passed for $name $version${tag:+ ($tag)}"
