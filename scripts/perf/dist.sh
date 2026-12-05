#!/usr/bin/env bash
# dist.sh — build the shipped binary the way the benchmark measures it.
#
# The recipe is LiteMiyu's (`docs/ops/litemiyu-benchmark.md`):
#   * the `dist` profile: fat LTO, one codegen unit, `opt-level = "s"`,
#     `strip = "symbols"`, `panic = "abort"`;
#   * `build-std` with `optimize_for_size`, so `std` is compiled for size
#     (~650 kB by the rival's measurement) and there are no unwind tables;
#   * dependency and std source paths remapped out of the binary (panic
#     locations would otherwise carry this machine's home directory).
#
# `RUSTC_BOOTSTRAP=1` lets the pinned stable Cargo accept the two unstable
# build-std variables; the toolchain is not changed, and the `rust-src`
# component must be installed (`rust-toolchain.toml` lists it).
#
# Usage:
#   scripts/perf/dist.sh [--target TRIPLE] [--no-build-std]
#
# The default target is the host. A musl target adds the toolchain's lld, as
# the rival's release does.

set -euo pipefail

TARGET="$(rustc -vV | awk '/^host:/ {print $2}')"
BUILD_STD=1
while [ $# -gt 0 ]; do
	case "$1" in
	--target) TARGET="$2"; shift 2 ;;
	--no-build-std) BUILD_STD=0; shift ;;
	-h | --help) sed -n '2,24p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
	*) echo "dist.sh: unknown argument: $1" >&2; exit 2 ;;
	esac
done

if ! rustc --print sysroot | xargs -I{} test -d {}/lib/rustlib/src/rust/library; then
	echo "dist.sh: rust-src is missing; run: rustup component add rust-src" >&2
	exit 1
fi

# Point every panic location at a path without the builder's home directory.
SOURCES=()
while IFS= read -r src; do
	[ -n "$src" ] && SOURCES+=("$src")
done < <(ls -d "${CARGO_HOME:-$HOME/.cargo}"/registry/src/*/ 2>/dev/null || true)
REMAP=()
for src in "${SOURCES[@]}"; do
	REMAP+=("--remap-path-prefix=${src}=")
done
SYSROOT_STD="$(rustc --print sysroot)/lib/rustlib/src/rust"
REMAP+=("--remap-path-prefix=${SYSROOT_STD}/=")

export RUSTFLAGS="${REMAP[*]}"
if [ "$BUILD_STD" = 1 ]; then
	export RUSTC_BOOTSTRAP=1
	export CARGO_UNSTABLE_BUILD_STD="std,panic_abort"
	# `panic = "immediate-abort"` was measured at 5.72 MiB (2026-12-04) but
	# needs nightly Cargo and makes a stable `cargo check` fail; this stays
	# stable, and `optimize_for_size` is the supported size lever.
	export CARGO_UNSTABLE_BUILD_STD_FEATURES="optimize_for_size"
fi

ARGS=(build --profile dist --bin zeroth --target "$TARGET")
case "$TARGET" in
*-musl)
	# The rival links musl targets with the toolchain's rust-lld; the
	# wrapper lives next to the host's gcc-ld.
	HOST="$(rustc -vV | awk '/^host:/ {print $2}')"
	WRAPPER="$(rustc --print sysroot)/lib/rustlib/${HOST}/bin/gcc-ld"
	if [ -d "$WRAPPER" ]; then
		export RUSTFLAGS="$RUSTFLAGS -C link-arg=-fuse-ld=lld -C link-arg=-B${WRAPPER}"
	fi
	;;
esac

echo "dist.sh: $TARGET build-std=$BUILD_STD"
cargo "${ARGS[@]}" "$@"

BIN="target/${TARGET}/dist/zeroth"
# A host build lands in target/dist/zeroth (no --target directory).
[ -f "$BIN" ] || BIN="target/dist/zeroth"
printf 'dist.sh: %s  %s bytes (%.2f MiB)\n' "$BIN" "$(stat -f%z "$BIN" 2>/dev/null || stat -c%s "$BIN")" \
	"$(stat -f%z "$BIN" 2>/dev/null | awk '{print $1/1048576}' || stat -c%s "$BIN" | awk '{print $1/1048576}')"
