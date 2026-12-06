#!/usr/bin/env bash
# scripts/smoke/selftest.sh — tests for the smoke suite's pure helpers.
#
#   bash scripts/smoke/selftest.sh
#
# Two groups are covered. The first reads a phase's identity out of its file
# name and header (`smoke_phase_id`, `smoke_phase_slug`, `smoke_phase_title`,
# `smoke_phase_tags`), plus the runner's `selector_hits` / `phase_chosen`
# built on them. Those decide which phases a query runs, and they fail
# quietly: a reader that returns nothing never errors, it just selects the
# wrong set. BSD `sed` did exactly that — it rejects the `{s/…/p}` form with
# "bad flag in substitute command: '}'", so titles came back empty, queries
# matched only file-name slugs, and a phase's `serial` tag (which keeps a
# timing-sensitive phase out of the parallel pool) disappeared. GNU sed takes
# both forms, which is why CI's macOS job (`smoke-readers-bsd`) is the one
# that catches the regression; here the cases protect everything else.
#
# The second group pins the portability shims: `stat`, `sed -i` and
# `sha256sum` differ between GNU and BSD, and macOS hides its temp tree
# behind `/private`. The cases run against fixtures with known answers, so a
# shim that silently returns nothing fails here instead of turning a phase
# assertion into a false pass.
#
# Only bash, sed, grep and python3 are needed (python3 is already a suite
# dependency, for the clock and braille helpers).
set -uo pipefail
# shellcheck source-path=SCRIPTDIR
# shellcheck disable=SC1091
. "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/lib.sh"
set +e

# Fixtures need somewhere to live; without the guard a failed mktemp would
# leave the variable empty and write to /phases.
WORK="$(mktemp -d)" || exit 1
trap 'rm -rf "$WORK"' EXIT

c_red='' c_green='' c_dim='' c_off=''
if [ -t 1 ] && [ -z "${NO_COLOR:-}" ]; then
	c_red=$'\033[31m' c_green=$'\033[32m' c_dim=$'\033[2m' c_off=$'\033[0m'
fi
N_OK=0
N_BAD=0
ok() { N_OK=$((N_OK + 1)); printf '  %sok%s  %s\n' "$c_green" "$c_off" "$*"; }
ng() { N_BAD=$((N_BAD + 1)); printf '  %sFAIL%s %s\n' "$c_red" "$c_off" "$*"; }
banner() { printf '%s%s%s\n' "$c_dim" "$*" "$c_off"; }
# check LABEL WANT GOT
check() {
	if [ "$2" = "$3" ]; then
		ok "$1"
	else
		ng "$1 — want '$2', got '$3'"
	fi
}

# phase FILE LINE… — write a fixture phase: shebang, then the given lines.
phase() {
	local file="$1"
	shift
	{
		printf '#!/usr/bin/env bash\n'
		printf '%s\n' "$@"
	} >"$file"
}

# ---------------------------------------------------------------------------
# Identity readers: a fixture is a filename plus its first comment lines.
# ---------------------------------------------------------------------------
mkdir -p "$WORK/phases"
PERM="$WORK/phases/055-permission.sh"
phase "$PERM" \
	'# Phase 55 — the permission prompt, and what it says' \
	'# smoke: tags=serial,slow' \
	'' \
	'. lib.sh'
# Letter-suffixed id, title after a plain hyphen.
HYPHEN="$WORK/phases/107b-imagetransmit.sh"
phase "$HYPHEN" '# Phase 107b - image transmit'
# No phase header at all: the reader stays silent, and the slug substitutes
# at the call site (`smoke_begin`), not here.
BARE="$WORK/phases/064-automode.sh"
phase "$BARE" '# drives the auto mode classifier'

banner "file name and header yield id, slug and title"
check "zero padding is stripped from the id" "55" "$(smoke_phase_id "$PERM")"
check "a letter suffix stays on the id" "107b" "$(smoke_phase_id "$HYPHEN")"
check "the slug follows the id" "permission" "$(smoke_phase_slug "$PERM")"
check "the em-dash title is read" \
	"the permission prompt, and what it says" "$(smoke_phase_title "$PERM")"
check "a hyphen also separates the title" \
	"image transmit" "$(smoke_phase_title "$HYPHEN")"
check "no header means no title" "" "$(smoke_phase_title "$BARE")"

banner "tags are read and comma-split"
# `serial` must survive: it is what keeps a timing-sensitive phase out of the
# parallel pool, and an empty reader would schedule it there.
check "tags become space-separated" "serial slow" "$(smoke_phase_tags "$PERM")"
check "a missing tags line means no tags" "" "$(smoke_phase_tags "$HYPHEN")"

# A header that appears later, and one that must not be mistaken for a phase
# header (no `# Phase N`).
LATE="$WORK/phases/009-quit.sh"
phase "$LATE" \
	'# quit the app' \
	'# Phase 9 — quit'
banner "the header is found where it is, and only when it matches"
check "a later header line still wins" "quit" "$(smoke_phase_title "$LATE")"

# ---------------------------------------------------------------------------
# The selector on top of the readers. A multi-word query is split and ANY
# word may answer, so an empty title shrinks the answerable set to slugs.
# ---------------------------------------------------------------------------
THEME="$WORK/phases/111b-theme.sh"
phase "$THEME" '# Phase 111b — the /theme picker'

# Load the runner's own implementation, so a regression on either side is
# caught by the same tests.
load_selector() {
	local name
	for name in selector_hits phase_chosen; do
		eval "$(sed -n "/^$name()/,/^}/p" "$SMOKE_LIB_DIR/../smoke.sh")" 2>/dev/null
		declare -F "$name" >/dev/null || return 1
	done
}

banner "a multi-word query ORs its words across slug and title"
if ! load_selector; then
	ng "selector_hits/phase_chosen could not be loaded from scripts/smoke.sh"
else
	# `prompt` occurs in the title only; the slug is `permission`.
	check "a title word finds its phase" "0" \
		"$(selector_hits "$PERM" prompt; echo $?)"
	check "an id finds its phase" "0" "$(selector_hits "$PERM" 55; echo $?)"
	check "a slug word finds its phase" "0" "$(selector_hits "$THEME" theme; echo $?)"
	# `picker` appears in neither slug, only in the theme phase's title.
	check "a word only in the title finds its phase" "0" \
		"$(selector_hits "$THEME" picker; echo $?)"
	# `picked`/`dropped` are globals phase_chosen reads. The query keeps a
	# phase if any word answers — `picker` reaches the theme phase by title,
	# `quit` reaches the quit phase by slug, and the permission phase answers
	# neither. Pinned so an AND cannot creep in and narrow selections.
	# shellcheck disable=SC2034
	picked=("picker quit") dropped=()
	check "the first word keeps its phase" "0" \
		"$(phase_chosen "$THEME"; echo $?)"
	check "the second word keeps its phase" "0" \
		"$(phase_chosen "$LATE"; echo $?)"
	check "a phase no word answers is dropped" "1" \
		"$(phase_chosen "$PERM"; echo $?)"
fi

# ---------------------------------------------------------------------------
# Portability shims, each against a fixture whose answer is known.
# ---------------------------------------------------------------------------
banner "file metadata and path helpers on this platform"
FIX="$WORK/fixture.bin"
printf '0123456789' >"$FIX"
chmod 640 "$FIX"
BIN_FIX="$WORK/zeroth"
: >"$BIN_FIX"
check "size in bytes" "10" "$(smoke_file_size "$FIX")"
check "permission bits in octal" "640" "$(smoke_file_mode "$FIX")"

# The two path helpers differ on purpose:
#   smoke_real_path — for paths the app resolves and compares (work dir, HOME,
#     temp root), so `/var/…` and `/private/var/…` stop being two names for one
#     directory;
#   smoke_abs_path — for the binary, which must keep the spelling it was given:
#     with mbx `target/` symlinks into the build cache, and `zeroth update`
#     reads the `target/…/debug` in that path to tell a checkout from an
#     install. Phase 116 once saw a resolved path, took the checkout's build
#     for a release, and installed over it.
LINK="$WORK/zeroth-link"
ln -s "$BIN_FIX" "$LINK"
ABS_LINK="$(smoke_abs_path "$LINK")"
case "$ABS_LINK" in
*/zeroth-link) ok "the binary path keeps the name it was given" ;;
*) ng "the binary path was resolved — got '$ABS_LINK'" ;;
esac
check "real path follows the leaf" "$(realpath "$LINK")" "$(smoke_real_path "$LINK")"
check "real path follows a directory" "$(realpath "$WORK")" "$(smoke_real_path "$WORK")"
# A relative name must become absolute — phases need that before launching in
# a temp cwd. Which prefix it takes (macOS `/var` vs `/private/var`) is the
# platform's business, so assert only the shape.
REL="$(cd "$WORK" && smoke_abs_path ./zeroth)"
case "$REL" in
/*/zeroth) ok "a relative path becomes absolute ($REL)" ;;
*) ng "a relative path becomes absolute — got '$REL'" ;;
esac

# `sed -i`'s backup suffix differs between GNU and BSD; phases rewrite in
# place through this instead.
printf 'last_ping_version: "%s"\n' "0.1.2" >"$FIX"
smoke_sed_in_place 's/last_ping_version: "[^"]*"/last_ping_version: "0.0.0"/' "$FIX"
check "an in-place rewrite works without sed -i" \
	'last_ping_version: "0.0.0"' "$(cat "$FIX")"
smoke_sed_in_place 's/nothing-matches/x/' "$FIX"
check "an in-place rewrite leaves non-matching files alone" \
	'last_ping_version: "0.0.0"' "$(cat "$FIX")"

# ---------------------------------------------------------------------------
# Clock and braille counter: BSD `date` has no %N (it prints "N" or nothing),
# and a byte-range `LC_ALL=C grep` is rejected by BSD/toybox grep. Pin the
# replacements with the shapes phases feed them.
# ---------------------------------------------------------------------------
banner "the portable clock and braille counter"
ms_first="$(smoke_now_ms)"
ms_second="$(smoke_now_ms)"
case "$ms_first" in
'' | *[!0-9]*) ng "smoke_now_ms is not an integer: '$ms_first'" ;;
*)
	if [ "$ms_second" -ge "$ms_first" ]; then
		ok "smoke_now_ms is a non-decreasing integer clock"
	else
		ng "smoke_now_ms went backwards: $ms_first -> $ms_second"
	fi
	;;
esac
check "eight braille cells among prose" "8" \
	"$(smoke_braille_cells '  → gravity   ⣀⣀⣀⣀⣀⣘⣃⣀ ✓    A ball hopping')"
check "no braille cells in plain prose" "0" \
	"$(smoke_braille_cells 'plain ascii and — an em dash')"
check "braille cells can be read from stdin" "2" \
	"$(printf '⠋ ⠙\n' | smoke_braille_cells)"

printf '\n%d passed, %d failed\n' "$N_OK" "$N_BAD"
[ "$N_BAD" -eq 0 ]
