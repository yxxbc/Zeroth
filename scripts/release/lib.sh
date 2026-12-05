#!/usr/bin/env bash
# scripts/release/lib.sh — 发布工具链的共享底座。
#
# scripts/release/ 下的每一步都会 source 本文件，scripts/release.sh 负责把
# 子命令路由到各步骤。这里不跑 cargo、不调 gh、不碰网络：它只定义规则——
# 版本语法、各个可能记录版本号的文件读取器（Cargo.toml、Cargo.lock、README
# 徽章、CHANGELOG.md）、资产命名、归档布局、校验和约定。所有函数都是参数与
# $RELEASE_ROOT 下目录树的纯函数，正因如此，scripts/release/selftest.sh 才能
# 拿 fixture 树逐条驱动这些规则，而不必依赖当前 checkout。详见
# docs/ops/release.md。
#
# 可移植性：GitHub 的 macOS runner 可能只给 bash 3.2，因此这里不能依赖 bash 4
# 特性（没有 `${var,,}`、关联数组或 mapfile），也不能用 `sed -i`（GNU 与 BSD
# 对参数的处理不一致），更不能写只有 gawk 支持的 awk。

[ -n "${RELEASE_LIB_LOADED:-}" ] && return 0
RELEASE_LIB_LOADED=1

set -euo pipefail

RELEASE_LIB_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# 读取器工作的根目录：默认是当前 checkout，自测时换成 fixture。
RELEASE_ROOT="${RELEASE_ROOT:-$(cd "$RELEASE_LIB_DIR/../.." && pwd)}"

# ---------------------------------------------------------------------------
# 日志——全部走 stderr，保证步骤的 stdout 仍然可供机器读取
#（`version` 只打一行，`notes` 输出 markdown）。
# ---------------------------------------------------------------------------
if [ -t 2 ] && [ -z "${NO_COLOR:-}" ]; then
	_c_red=$'\033[31m' _c_green=$'\033[32m' _c_yellow=$'\033[33m' _c_dim=$'\033[2m' _c_off=$'\033[0m'
else
	_c_red='' _c_green='' _c_yellow='' _c_dim='' _c_off=''
fi
info() { printf '%s· %s%s\n' "$_c_dim" "$*" "$_c_off" >&2; }
ok() { printf '%s✔ %s%s\n' "$_c_green" "$*" "$_c_off" >&2; }
warn() { printf '%s! %s%s\n' "$_c_yellow" "$*" "$_c_off" >&2; }
die() {
	printf '%s✘ %s%s\n' "$_c_red" "$*" "$_c_off" >&2
	exit 1
}

# 需要一次汇报全部问题（让一次 `check` 就列出所有不符项）的检查，用 `fail`
# 逐条记录，最后用 `finish` 收口。
FAILS=0
fail() {
	printf '%s✘ %s%s\n' "$_c_red" "$*" "$_c_off" >&2
	FAILS=$((FAILS + 1))
}
finish() {
	if [ "$FAILS" -gt 0 ]; then
		printf '%s%s check(s) failed%s\n' "$_c_red" "$FAILS" "$_c_off" >&2
		exit 1
	fi
	ok "${1:-all checks passed}"
}

# ---------------------------------------------------------------------------
# 版本语法：semver，以及给版本加 `v` 前缀的 tag。
# ---------------------------------------------------------------------------
SEMVER_RE='^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-[0-9A-Za-z.-]+)?(\+[0-9A-Za-z.-]+)?$'
is_semver() { [[ "$1" =~ $SEMVER_RE ]]; }
# 带连字符的版本（如 `0.2.0-rc.1`）是预发布：发布时打上预发布标记，且不设为
# latest。
is_prerelease() { [[ "$1" == *-* ]]; }

# 版本属于哪个渠道——项目的版本号只有三种形态：
#
#   X.Y.Z                  latest（正式版）
#   X.Y.Z-rc.N             rc（预览版，候选发布）
#   X.Y.Z-dev.DATE.N       dev（开发版，两轮之间）
#
# 输出渠道名；任何别的预发布前缀都返回非零，`prepare` 据此拒绝它——一个
# 自造的 `-foo.1` 会被安装器当成未知渠道，谁都不该发出这种 tag。
channel_of_version() {
	local version="$1" head
	is_semver "$version" || return 1
	if ! is_prerelease "$version"; then
		printf 'latest\n'
		return 0
	fi
	head="${version#*-}"
	head="${head%%.*}"
	case "$head" in
	rc | dev) printf '%s\n' "$head" ;;
	*) return 1 ;;
	esac
}
tag_of() { printf 'v%s\n' "$1"; }
# `v1.2.3` → `1.2.3`；其他形式都不是发布 tag。
version_of_tag() {
	local tag="$1"
	[[ "$tag" == v* ]] || return 1
	is_semver "${tag#v}" || return 1
	printf '%s\n' "${tag#v}"
}
# 供下面 sed/awk 模式使用的、正则安全的版本写法。
version_re() { printf '%s\n' "$1" | sed 's/[][\.*^$/+]/\\&/g'; }

# ---------------------------------------------------------------------------
# Cargo.toml / Cargo.lock。
# ---------------------------------------------------------------------------
# 取 [package] 下第一条 `key = "value"`，绝不会误读依赖项里靠后的
# `version = "…"`。
manifest_field() {
	local key="$1"
	awk -v key="$key" '
		/^\[/ { in_pkg = ($0 == "[package]") }
		in_pkg && $0 ~ ("^" key "[ \t]*=") {
			s = $0
			sub(/^[^"]*"/, "", s)
			sub(/".*$/, "", s)
			print s
			exit
		}
	' "$RELEASE_ROOT/Cargo.toml"
}
manifest_version() { manifest_field version; }
manifest_name() { manifest_field name; }
# `repository` URL，去掉末尾斜杠与 `.git`。
manifest_repository() {
	local url
	url="$(manifest_field repository)"
	url="${url%/}"
	url="${url%.git}"
	printf '%s\n' "$url"
}
# 给 `gh -R` 用的 `owner/repo`。
repo_slug() {
	local url
	url="$(manifest_repository)"
	printf '%s\n' "${url#https://github.com/}"
}

# Cargo.lock 为某个 package 记录的版本（crate 自身的条目必须同步，否则
# `--locked` 会拒绝构建）。
lock_version() {
	local name="$1"
	awk -v name="$name" '
		/^\[\[package\]\]/ { blk = 1; n = ""; next }
		blk && /^name = / { n = $0; sub(/^name = "/, "", n); sub(/"$/, "", n) }
		blk && /^version = / && n == name {
			v = $0
			sub(/^version = "/, "", v)
			sub(/"$/, "", v)
			print v
			exit
		}
	' "$RELEASE_ROOT/Cargo.lock"
}

# ---------------------------------------------------------------------------
# README 的版本徽章。shields.io 会把标签里的 `-` 转义成 `--`，所以预发布
# 版本 `0.2.0-rc.1` 在徽章 URL 中写作 `0.2.0--rc.1`；alt 文本则保持原样。
# 两处都要读，且必须一致。
# ---------------------------------------------------------------------------
badge_escape() { printf '%s\n' "${1//-/--}"; }
# 相对 RELEASE_ROOT 的、带版本徽章的 README。
readme_badge_files() { printf '%s\n' README.md; }
readme_badge_version() {
	sed -n '/img\.shields\.io\/badge\/Version-/{s/.*img\.shields\.io\/badge\/Version-\(.*\)-[0-9A-Fa-f]\{6\}?style=.*/\1/p;q;}' "${1:-$RELEASE_ROOT/README.md}" | sed 's/--/-/g'
}
readme_alt_version() {
	sed -n '/alt="Version: /{s/.*alt="Version: \([^"]*\)".*/\1/p;q;}' "${1:-$RELEASE_ROOT/README.md}"
}

# ---------------------------------------------------------------------------
# CHANGELOG.md — 遵循 Keep a Changelog：顶部是 `## [Unreleased]`，每个版本
# 一个 `## [X.Y.Z] - YYYY-MM-DD` 小节，底部是 `[X.Y.Z]: url` 链接引用块。
# ---------------------------------------------------------------------------
changelog_path() { printf '%s/CHANGELOG.md\n' "$RELEASE_ROOT"; }



# 本仓库的发布版本，最新的在前。带日期的 0.0.0 小节是 fork 的开发基线；
# 它下面的标题属于继承来的历史，不是本仓库的 tag，不参与发布比较。
changelog_versions() {
	sed '/^## \[0\.0\.0\] - /,$d' "$(changelog_path)" |
		sed -n 's/^## \[\([0-9][^]]*\)\] - [0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]$/\1/p'
}
# 某版本标题上的日期——标题缺失或格式不对时为空（没有日期的标题不算发布）。
changelog_date() {
	local re
	re="$(version_re "$1")"
	sed -n "s/^## \[$re\] - \([0-9]\{4\}-[0-9]\{2\}-[0-9]\{2\}\)$/\1/p" "${2:-$(changelog_path)}"
}
# 比给定版本更早一次发布的版本：它标题之后的那一条。
changelog_previous() {
	changelog_versions | awk -v v="$1" 'found { print; exit } $0 == v { found = 1 }'
}
# 某个小节的正文——标题到下一个标题（或链接块）之间的内容，首尾空行去掉。
# 同样支持 `Unreleased`。
changelog_section() {
	awk -v version="$1" '
		/^## \[/ {
			if (in_sec) exit
			hdr = $0
			sub(/^## \[/, "", hdr)
			sub(/\].*$/, "", hdr)
			if (hdr == version) { in_sec = 1; next }
		}
		in_sec && /^\[[^]]+\]: / { exit }
		in_sec { lines[n++] = $0 }
		END {
			s = 0; e = n - 1
			while (s <= e && lines[s] ~ /^[ \t]*$/) s++
			while (e >= s && lines[e] ~ /^[ \t]*$/) e--
			for (i = s; i <= e; i++) print lines[i]
		}
	' "${2:-$(changelog_path)}"
}
# 某版本 `[X.Y.Z]: url` 引用所指向的 URL。
changelog_link() {
	local re
	re="$(version_re "$1")"
	sed -n "s/^\[$re\]: \(.*\)$/\1/p" "${2:-$(changelog_path)}"
}

# ---------------------------------------------------------------------------
# 资产。每个目标平台一个归档——
# `zeroth-v0.1.0-x86_64-unknown-linux-gnu.tar.gz`，内含同名目录，目录里放
# 二进制、LICENSE、README.md 和 CHANGELOG.md——归档旁附 `sha256sum -c` 形式的
# `.sha256`。
# ---------------------------------------------------------------------------
asset_stem() { printf '%s-v%s-%s\n' "$(manifest_name)" "$1" "$2"; }
asset_archive() { printf '%s.tar.gz\n' "$(asset_stem "$1" "$2")"; }
# 从资产名中取出目标平台；名字必须携带指定版本，否则失败——这样任何误入
# 的文件都无法冒充资产。
asset_target() {
	local name="$1" version="$2" prefix
	prefix="$(manifest_name)-v$version-"
	name="${name%.tar.gz}"
	[[ "$name" == "$prefix"* ]] || return 1
	[ -n "${name#"$prefix"}" ] || return 1
	printf '%s\n' "${name#"$prefix"}"
}
# 归档内必须包含的内容，相对于顶层目录。
ASSET_FILES="zeroth LICENSE README.md CHANGELOG.md"
asset_files() {
	local f
	for f in $ASSET_FILES; do
		if [ "$f" = zeroth ]; then manifest_name; else printf '%s\n' "$f"; fi
	done
}

# 目标平台在发布说明资产表中的那一行。
platform_label() {
	case "$1" in
	x86_64-unknown-linux-gnu) printf 'Linux x86_64 (glibc)\n' ;;
	aarch64-unknown-linux-gnu) printf 'Linux arm64 (glibc)\n' ;;
	x86_64-unknown-linux-musl) printf 'Linux x86_64 (static, musl)\n' ;;
	aarch64-unknown-linux-musl) printf 'Linux arm64 (static, musl)\n' ;;
	x86_64-apple-darwin) printf 'macOS Intel\n' ;;
	aarch64-apple-darwin) printf 'macOS Apple silicon\n' ;;
	*) printf '%s\n' "$1" ;;
	esac
}

# `file` 对目标平台二进制应给出的描述——对象格式与 CPU——用来在发布前发现
# 交叉编译悄悄产出了宿主机二进制的状况（过期产物、链接器配错等）。
# `|` 分隔的每个词都必须出现（不区分大小写）。
binary_format_words() {
	case "$1" in
	x86_64-unknown-linux-*) printf 'ELF 64-bit|x86-64\n' ;;
	aarch64-unknown-linux-*) printf 'ELF 64-bit|aarch64\n' ;;
	x86_64-apple-darwin) printf 'Mach-O 64-bit|x86_64\n' ;;
	aarch64-apple-darwin) printf 'Mach-O 64-bit|arm64\n' ;;
	*) return 1 ;;
	esac
}

# 当前机器的三元组，取自 uname——不需要 rustc，这样只下载了资产的机器也能
# 跑 `verify`。
host_target() {
	local os arch
	os="$(uname -s)"
	arch="$(uname -m)"
	case "$arch" in
	x86_64 | amd64) arch=x86_64 ;;
	aarch64 | arm64) arch=aarch64 ;;
	esac
	case "$os" in
	Linux) printf '%s-unknown-linux-gnu\n' "$arch" ;;
	Darwin) printf '%s-apple-darwin\n' "$arch" ;;
	*) printf '%s-unknown-%s\n' "$arch" "$(printf '%s' "$os" | tr '[:upper:]' '[:lower:]')" ;;
	esac
}

# ---------------------------------------------------------------------------
# 校验和——有 `sha256sum` 就用它，macOS 上用 `shasum -a 256`。
# ---------------------------------------------------------------------------
sha256_of() {
	if command -v sha256sum >/dev/null 2>&1; then
		sha256sum "$1" | awk '{ print $1 }'
	else
		shasum -a 256 "$1" | awk '{ print $1 }'
	fi
}
# PATH → PATH.sha256，内容为 `<hex>  <basename>`，正是 `sha256sum -c`
#（以及 `shasum -a 256 -c`）能够回读的行。
write_sha256() {
	local path="$1"
	printf '%s  %s\n' "$(sha256_of "$path")" "$(basename "$path")" >"$path.sha256"
}
# 当 PATH.sha256 以 basename 指向 PATH 且哈希一致时返回真。
check_sha256() {
	local path="$1" want name
	[ -f "$path.sha256" ] || return 1
	read -r want name <"$path.sha256" || return 1
	[ "$name" = "$(basename "$path")" ] || return 1
	[ "$want" = "$(sha256_of "$path")" ]
}

# ---------------------------------------------------------------------------
# 打包。
# ---------------------------------------------------------------------------
# (dir, member, out.tar.gz)：把 member 目录归档，抹去构建者的 uid/gid，条目
# 按名字排序，gzip 不写入时间戳——配合 package_dist 固定每个条目的 mtime，
# 相同输入在 GNU tar 与 BSD tar（macOS，靠 COPYFILE_DISABLE 排除 `._*`
# AppleDouble 条目）上会得到同样的字节。
tar_reproducible() {
	local dir="$1" member="$2" out="$3"
	# 同 build.sh：`grep -q` 要读输入，不要接在管道末尾（pipefail 下的竞争）。
	if grep -q GNU < <(tar --version 2>/dev/null); then
		COPYFILE_DISABLE=1 tar --owner=0 --group=0 --numeric-owner --sort=name -cf - -C "$dir" "$member" | gzip -n -9 >"$out"
	else
		COPYFILE_DISABLE=1 tar --uid 0 --gid 0 --uname '' --gname '' -cf - -C "$dir" "$member" | gzip -n -9 >"$out"
	fi
}

# 生成并归档一个资产：DIST/{stem}.tar.gz，内含 {stem}/，其中有二进制
#（权限 755）以及来自 $RELEASE_ROOT 的 LICENSE、README.md、CHANGELOG.md，
# 最后写 .sha256。打印归档路径。
package_dist() {
	local bin="$1" version="$2" target="$3" dist="$4"
	local stem stage archive f
	[ -f "$bin" ] || die "no binary at $bin"
	stem="$(asset_stem "$version" "$target")"
	mkdir -p "$dist"
	stage="$(mktemp -d)"
	mkdir -p "$stage/$stem"
	cp "$bin" "$stage/$stem/$(manifest_name)"
	chmod 755 "$stage/$stem/$(manifest_name)"
	for f in LICENSE README.md CHANGELOG.md; do
		[ -f "$RELEASE_ROOT/$f" ] || die "missing $RELEASE_ROOT/$f — every asset ships it"
		cp "$RELEASE_ROOT/$f" "$stage/$stem/"
	done
	# 所有条目都用二进制自身的 mtime（即构建时刻）。`cp` 会给每个副本盖上
	# *当前* 时间，若不统一，同一个二进制隔一秒打两次包，差异就只有时间戳——
	# 下面的可复现性检查一旦跨过秒边界就会抓到它。
	touch -r "$bin" "$stage/$stem" "$stage/$stem"/*
	archive="$dist/$stem.tar.gz"
	rm -f "$archive" "$archive.sha256"
	tar_reproducible "$stage" "$stem" "$archive"
	rm -rf "$stage"
	write_sha256 "$archive"
	printf '%s\n' "$archive"
}
# 把 DIST 下各资产的校验和汇总成发布时随归档一起上传的 `sha256sum -c` 文件，
# 也就是 `install.sh` 读取的文件——因此任何模拟已发布 release 的东西都需要
# 它，而不只是 package_dist 写出的逐资产文件。它放在这里，是因为这段逻辑
# 曾在 `publish`、自测 fixture 和 smoke 的替身 release 里各有一份，而恰恰是
# 缺失的那一份弄坏了安装器。没有逐资产文件的 dist——比如已发布状态的、只剩
# 归档和 SHA256SUMS——无和可汇，应当拒绝，而不是给出空的 SHA256SUMS（或在
# 没有文件名时把 `cat` 的 stdin 读进来）；`download` 会把这些逐资产文件补回。
write_sha256sums() {
	local dist="$1" sums
	# 没有匹配时，glob 要么保持原样（默认），要么整个消失（`publish` 的
	# nullglob）；两种情形都不指向真实文件。
	sums=("$dist"/*.tar.gz.sha256)
	if [ "${#sums[@]}" -eq 0 ] || [ ! -e "${sums[0]}" ]; then
		die "no per-asset .sha256 files in $dist to gather into SHA256SUMS — scripts/release.sh build writes one beside each archive"
	fi
	cat "${sums[@]}" | sort -k 2 >"$dist/SHA256SUMS"
	printf '%s\n' "$dist/SHA256SUMS"
}
