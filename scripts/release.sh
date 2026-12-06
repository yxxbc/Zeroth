#!/usr/bin/env bash
# scripts/release.sh — cut, package, verify and publish a release
# (docs/ops/release.md). This file is only a dispatcher: every step lives under
# scripts/release/ as its own script that sources scripts/release/lib.sh, the
# same runner-over-steps shape the smoke suite uses. .github/workflows/release.yml
# calls these very commands, which is what lets a release be rehearsed end to end
# on a laptop before anything is tagged or pushed.
#
#   scripts/release.sh version                   # the version Cargo.toml names
#   scripts/release.sh check [TAG]               # Cargo.toml, Cargo.lock, the README badge and CHANGELOG.md agree (and with TAG)
#   scripts/release.sh gate [REPO] [COMMIT]      # the commit's CI passed (Gate: reuse the evidence, not a second run)
#   scripts/release.sh build [TARGET]            # a packaged binary + checksum into dist/ (default: the host target)
#   scripts/release.sh verify [DIST]             # every asset in dist/: checksums, layout, CPU, `--version`
#   scripts/release.sh notes VERSION             # the release notes: CHANGELOG.md's section + the compare link
#   scripts/release.sh publish VERSION [DIST]    # the GitHub release (gh), or --dry-run to see the commands
#   scripts/release.sh download VERSION [DIST]   # a published release's assets back into dist/, verified (no gh)
#   scripts/release.sh prepare VERSION           # bump the version everywhere, roll the changelog, ready to tag
#   scripts/release.sh selftest                  # the tooling's own fixture-driven tests
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
STEPS="check gate build verify notes publish download prepare selftest"

# The help text is this file's own header comment, ending where the shell code
# starts — so the usage above cannot drift away from the commands below.
usage() {
	awk 'NR > 1 && /^set -euo/ { exit } NR > 1 { sub(/^# ?/, ""); print }' "${BASH_SOURCE[0]}"
}

if [ $# -eq 0 ]; then
	usage
	exit 0
fi
cmd="$1"
shift

# Steps are separate scripts; anything in STEPS is exec'd, never parsed here.
case " $STEPS " in
*" $cmd "*)
	exec bash "$HERE/release/$cmd.sh" "$@"
	;;
esac

case "$cmd" in
version)
	# shellcheck source-path=SCRIPTDIR
	# shellcheck source=release/lib.sh
	. "$HERE/release/lib.sh"
	manifest_version
	;;
-h | --help | help)
	usage
	;;
*)
	usage >&2
	printf '\nrelease.sh: unknown command %q\n' "$cmd" >&2
	exit 2
	;;
esac
