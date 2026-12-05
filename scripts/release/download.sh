#!/usr/bin/env bash
# scripts/release/download.sh — 把已发布的 release 拉回本地 dist 目录，
# 复原成 `build` 留下的样子，并立即验证。
#
#   scripts/release.sh download 0.12.0                # 下载到 dist/
#   scripts/release.sh download 0.12.0 out/           # 下载到 out/
#   scripts/release.sh download 0.12.0 --from URL     # 换一个仓库根，或用替身代替 github.com
#
# 一个 release 由它的 SHA256SUMS 定义：先取这个文件，再逐项下载它列出的资产，
# 地址是 {repository}/releases/download/vX.Y.Z/。repository 默认来自 Cargo.toml，
# 除非 --from 指定了别的根。下载工具优先 curl，没有就用 wget：整个过程不需要
# gh，也不需要 GitHub 账号。SHA256SUMS 里每个资产自己的那一行会写成旁边的
# .sha256——这正是 `build` 产出、并由 `verify` 用来约束每个归档的文件——然后
# 交给 verify 全面检查：校验和、目录布局、CPU 架构，宿主机对应的归档还会跑
# `--version`。目标目录必须是空的或尚不存在，避免下载内容混进别的 dist；在
# SHA256SUMS 读完、且其中每个名字都是纯文件名之前，不会往目录里写任何东西。
set -euo pipefail
# shellcheck source-path=SCRIPTDIR
# shellcheck source=lib.sh
. "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/lib.sh"

rel=""
dest=""
root_url=""
while [ $# -gt 0 ]; do
	case "$1" in
	--from)
		[ $# -ge 2 ] || die "download: --from needs a URL"
		root_url="$2"
		shift 2
		;;
	-h | --help)
		sed -n '2,/^set -euo/p' "${BASH_SOURCE[0]}" | sed '$d' | sed 's/^# \{0,1\}//'
		exit 0
		;;
	-*)
		die "download: unknown option $1"
		;;
	*)
		if [ -z "$rel" ]; then
			rel="$1"
		elif [ -z "$dest" ]; then
			dest="$1"
		else
			die "download: unexpected argument $1"
		fi
		shift
		;;
	esac
done
[ -n "$rel" ] || die "usage: scripts/release.sh download VERSION [DIST] [--from URL]"
is_semver "$rel" || die "download: '$rel' is not a semver version"
[ -n "$dest" ] || dest="$RELEASE_ROOT/dist"
[ -n "$root_url" ] || root_url="$(manifest_repository)"
root_url="${root_url%/}"
tag="$(tag_of "$rel")"
download_base="$root_url/releases/download/$tag"

# fetch URL FILE — 把 URL 的内容取到 FILE（`-` 表示 stdout）；HTTP 出错即失败。
if command -v curl >/dev/null 2>&1; then
	fetch() { curl -fsSL --retry 2 -o "$2" "$1"; }
elif command -v wget >/dev/null 2>&1; then
	fetch() { wget -q -O "$2" "$1"; }
else
	die "download: neither curl nor wget is installed"
fi

# 目标目录要么不存在，要么为空
if [ -d "$dest" ] && [ -n "$(ls -A "$dest")" ]; then
	die "download: $dest is not empty — download into an empty or new directory"
fi

manifest_text="$(fetch "$download_base/SHA256SUMS" -)" ||
	die "download: no SHA256SUMS at $download_base — is $tag published?"

# 每一行都形如 `<hex>  <name>`，且 name 必须是纯文件名：带斜杠或以点开头
# 的名字属于路径，一律不下载。
entries=0
while read -r digest member; do
	[ -n "$digest$member" ] || continue
	[[ "$digest" =~ ^[0-9a-f]{64}$ ]] ||
		die "download: SHA256SUMS has a line that is not '<sha256>  <name>': $digest $member"
	case "$member" in
	"" | .* | */*)
		die "download: SHA256SUMS names '$member', which is not an asset's file name"
		;;
	esac
	entries=$((entries + 1))
done <<<"$manifest_text"
[ "$entries" -gt 0 ] || die "download: the SHA256SUMS at $download_base lists no assets"

mkdir -p "$dest"
printf '%s\n' "$manifest_text" >"$dest/SHA256SUMS"

# 逐个资产下载，并把其校验和写成旁边的 .sha256
while read -r digest member; do
	[ -n "$digest$member" ] || continue
	fetch "$download_base/$member" "$dest/$member" ||
		die "download: could not fetch $download_base/$member"
	printf '%s  %s\n' "$digest" "$member" >"$dest/$member.sha256"
	ok "$member"
done <"$dest/SHA256SUMS"

bash "$RELEASE_LIB_DIR/verify.sh" "$dest" --version "$rel"
