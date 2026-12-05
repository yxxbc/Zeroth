#!/usr/bin/env bash
# scripts/release/build.sh — 编译单个目标平台的 release 二进制，并打成发布资产。
#
#   scripts/release.sh build                              # 宿主机目标
#   scripts/release.sh build aarch64-unknown-linux-gnu    # 交叉编译
#   scripts/release.sh build x86_64-apple-darwin --dist out/
#
# 编译命令与 Cargo.toml 对发布包的描述一致：
# `cargo build --profile dist --locked --target T`。dist 配置在 release 基础上
# 启用了 fat LTO、压缩到单个 codegen unit，并关闭增量缓存：构建更慢，换来更小
# 更快的二进制（docs/ops/binary-size.md）；`release` 配置则保留开发者常用的
# 快速增量重建（docs/ops/build-time.md）。产物由 lib.sh 的 package_dist 放到
# dist/，命名为 {name}-v{version}-{target}.tar.gz，旁边附 .sha256。
#
# 在 Linux 上交叉编译 GNU 目标时，需要目标平台的 gcc（oniguruma 和 ring 的 C
# 源码要靠它编译，链接同样需要）：只要 PATH 上有 `aarch64-linux-gnu-gcc`，这里
# 就会设置链接器与 cc crate 的变量，同时尊重调用方已经导出的值。macOS 目标之间
# 可以任意互编（Apple 的 clang 本身就是通用交叉编译器），但它们在 Linux 上无法构建。
set -euo pipefail
# shellcheck source-path=SCRIPTDIR
# shellcheck source=lib.sh
. "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/lib.sh"

triple=""
out_dir="$RELEASE_ROOT/dist"
while [ $# -gt 0 ]; do
	case "$1" in
	--dist)
		out_dir="$2"
		shift 2
		;;
	-h | --help)
		sed -n '2,/^set -euo/p' "${BASH_SOURCE[0]}" | sed '$d' | sed 's/^# \{0,1\}//'
		exit 0
		;;
	-*)
		die "build: unknown option $1"
		;;
	*)
		[ -z "$triple" ] || die "build: one target at a time (got '$triple' and '$1')"
		triple="$1"
		shift
		;;
	esac
done
[ -n "$triple" ] || triple="$(host_target)"
host="$(host_target)"
rel="$(manifest_version)"
app="$(manifest_name)"
cargo_target_dir="${CARGO_TARGET_DIR:-$RELEASE_ROOT/target}"

# 仅当调用方没有设置时，才补上这个环境变量。
default_env() {
	local var="$1" value="$2"
	if [ -z "${!var:-}" ]; then
		export "$var=$value"
		info "$var=$value"
	fi
}

# 交叉编译时按目标平台设置工具链，并拒绝不可能的宿主组合。
if [ "$triple" != "$host" ]; then
	case "$triple" in
	*-unknown-linux-gnu)
		case "$host" in *-unknown-linux-*) ;; *) die "build: $triple cross-compiles from Linux only (host: $host)" ;; esac
		cpu="${triple%%-*}"
		gcc_prefix="$cpu-linux-gnu"
		command -v "$gcc_prefix-gcc" >/dev/null 2>&1 || die "build: $triple needs $gcc_prefix-gcc on PATH — on Debian/Ubuntu: apt-get install gcc-$(printf '%s' "$cpu" | tr _ -)-linux-gnu libc6-dev-$(case "$cpu" in aarch64) printf arm64 ;; x86_64) printf amd64 ;; *) printf '%s' "$cpu" ;; esac)-cross"
		var_suffix="$(printf '%s' "$triple" | tr 'a-z-' 'A-Z_')"
		cc_suffix="$(printf '%s' "$triple" | tr - _)"
		# 链接器和 cc/ar crate 都指向目标平台的 GNU 工具链
		default_env "CARGO_TARGET_${var_suffix}_LINKER" "$gcc_prefix-gcc"
		default_env "CC_$cc_suffix" "$gcc_prefix-gcc"
		default_env "AR_$cc_suffix" "$gcc_prefix-ar"
		;;
	*-apple-darwin)
		case "$host" in *-apple-darwin) ;; *) die "build: $triple builds on macOS only (host: $host)" ;; esac
		;;
	*)
		warn "build: no cross-compilation rule for $triple — trusting the environment"
		;;
	esac
fi

# 有 rustup 就确保目标标准库已安装
if command -v rustup >/dev/null 2>&1; then
	# `grep -q` 接在管道后面时，pipefail 会让它的退出码受上游竞争影响；
	# 把输出喂进 grep 而不是管进它，判断的才是 grep 自己的结论。
	if ! grep -qx "$triple" < <(rustup target list --installed 2>/dev/null); then
		info "rustup target add $triple"
		rustup target add "$triple"
	fi
fi

info "cargo build --profile dist --locked --target $triple"
(cd "$RELEASE_ROOT" && cargo build --profile dist --locked --target "$triple")

built="$cargo_target_dir/$triple/dist/$app"
[ -x "$built" ] || die "build: expected the binary at $built"
asset="$(package_dist "$built" "$rel" "$triple" "$out_dir")"
ok "built $asset ($(du -h "$asset" | awk '{ print $1 }'))"
