#!/usr/bin/env bash
# scripts/release/verify.sh — 上传之前，确认 dist/ 里的产物确实可以随发布出门。
#
#   scripts/release.sh verify                      # 检查 dist/，版本取自 Cargo.toml
#   scripts/release.sh verify out/ --version 0.1.0
#
# 对每个归档逐一核对：文件名必须是本次版本的 {name}-v{version}-{target}.tar.gz；
# 旁边的 .sha256 点名该归档且哈希吻合；归档内只有一个与文件名同 stem 的顶层目录，
# 目录里恰好是二进制、LICENSE、README.md、CHANGELOG.md，别的一概不许有；二进制
# 可执行，且 `file` 报告的格式与 CPU 架构符合目标平台（防止交叉编译时误把宿主机
# 产物打进去）；如果本机跑得动，`--version` 必须输出 `{name} {version}`。
# 若存在 SHA256SUMS，它要和每个资产的 .sha256 一致，并覆盖全部归档。dist/ 里
# 不应出现其他文件——哪怕 `publish` 只上传归档和 SHA256SUMS，多出来的东西也
# 说明打包环节出了问题。所有问题都会先全部列出，最后统一失败。
set -euo pipefail
# shellcheck source-path=SCRIPTDIR
# shellcheck source=lib.sh
. "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/lib.sh"

target_dir=""
forced_version=""
while [ $# -gt 0 ]; do
	case "$1" in
	--version)
		forced_version="$2"
		shift 2
		;;
	-h | --help)
		sed -n '2,/^set -euo/p' "${BASH_SOURCE[0]}" | sed '$d' | sed 's/^# \{0,1\}//'
		exit 0
		;;
	-*)
		die "verify: unknown option $1"
		;;
	*)
		if [ -n "$target_dir" ]; then
			die "verify: one dist directory (got '$target_dir' and '$1')"
		fi
		target_dir="$1"
		shift
		;;
	esac
done
[ -n "$target_dir" ] || target_dir="$RELEASE_ROOT/dist"
[ -d "$target_dir" ] || die "verify: no directory at $target_dir — run scripts/release.sh build first"
[ -n "$forced_version" ] || forced_version="$(manifest_version)"
app="$(manifest_name)"
local_triple="$(host_target)"

shopt -s nullglob
staging="$(mktemp -d)"
trap 'rm -rf "$staging"' EXIT

# 先把 tar 的成员列表摊平：去掉目录末尾的斜杠，排序去重。
archive_members() {
	tar -tzf "$1" | sed 's#/$##' | sort -u
}

# 归档应有的成员：stem 目录本身，加上资产文件清单中的每一项。
wanted_members() {
	local stem="$1"
	{
		printf '%s\n' "$stem"
		local item
		for item in $(asset_files); do
			printf '%s/%s\n' "$stem" "$item"
		done
	} | sort -u
}

# `file` 描述里应出现的词全部命中才算通过。
cpu_matches() {
	local description="$1" words="$2" word lowered
	for word in $(printf '%s' "$words" | tr '|' ' '); do
		lowered="$(printf '%s' "$word" | tr '[:upper:]' '[:lower:]')"
		case "$description" in
		*"$word"* | *"$lowered"*) ;;
		*) return 1 ;;
		esac
	done
	return 0
}

assets=0
for tarball in "$target_dir"/*.tar.gz; do
	file_name="$(basename "$tarball")"
	stem="${file_name%.tar.gz}"

	triple="$(asset_target "$file_name" "$forced_version")" || {
		fail "$file_name: not an asset of $app $forced_version (expected $(asset_archive "$forced_version" '<target>'))"
		continue
	}

	if ! check_sha256 "$tarball"; then
		fail "$file_name: .sha256 is missing, names another file, or does not match"
	fi

	actual="$(archive_members "$tarball")"
	wanted="$(wanted_members "$stem")"
	if [ "$actual" != "$wanted" ]; then
		fail "$file_name: unexpected layout —
    have: $(printf '%s' "$actual" | tr '\n' ' ')
    want: $(printf '%s' "$wanted" | tr '\n' ' ')"
		continue
	fi

	rm -rf "$staging/unpack"
	mkdir -p "$staging/unpack"
	tar -xzf "$tarball" -C "$staging/unpack"
	payload="$staging/unpack/$stem/$app"
	if [ ! -x "$payload" ]; then
		fail "$file_name: $stem/$app is not executable"
		continue
	fi

	# 二进制格式检查：没有对应规则时只告警，不拦截。
	if format_words="$(binary_format_words "$triple")"; then
		file_description="$(file -b "$payload")"
		cpu_matches "$file_description" "$format_words" ||
			fail "$file_name: binary is not a $triple build — file says: $file_description"
	else
		warn "$file_name: no format rule for $triple — skipping the CPU check"
	fi

	if [ "$triple" = "$local_triple" ]; then
		if reported="$("$payload" --version 2>&1)" && [ "$reported" = "$app $forced_version" ]; then
			ok "$file_name: $(platform_label "$triple") — \`$app --version\` → $reported"
		else
			fail "$file_name: \`$app --version\` printed '${reported:-<nothing>}', expected '$app $forced_version'"
		fi
	else
		ok "$file_name: $(platform_label "$triple") — checksum, layout and CPU (not run: host is $local_triple)"
	fi
	assets=$((assets + 1))
done
[ "$assets" -gt 0 ] || fail "no $app-v$forced_version-*.tar.gz archives in $target_dir"

# 每个 .sha256 旁边都要有归档；SHA256SUMS 则要与它们全部吻合。
for checksum_file in "$target_dir"/*.sha256; do
	[ -f "${checksum_file%.sha256}" ] || fail "$(basename "$checksum_file"): no archive beside it"
done

if [ -f "$target_dir/SHA256SUMS" ]; then
	rows=0
	while read -r digest member; do
		[ -n "$digest" ] || continue
		if [ ! -f "$target_dir/$member" ]; then
			fail "SHA256SUMS names $member, which is not in $target_dir"
		elif [ "$digest" != "$(sha256_of "$target_dir/$member")" ]; then
			fail "SHA256SUMS: $member's hash does not match the file"
		fi
		rows=$((rows + 1))
	done <"$target_dir/SHA256SUMS"
	tarballs=0
	for tarball in "$target_dir"/*.tar.gz; do
		tarballs=$((tarballs + 1))
		grep -qF "  $(basename "$tarball")" "$target_dir/SHA256SUMS" ||
			fail "SHA256SUMS does not list $(basename "$tarball")"
	done
	[ "$rows" -eq "$tarballs" ] && ok "SHA256SUMS covers all $tarballs archive(s)"
fi

# dist/ 里只应留下发布所需的东西。
for entry in "$target_dir"/*; do
	case "$(basename "$entry")" in
	*.tar.gz | *.tar.gz.sha256 | SHA256SUMS) ;;
	*) fail "$(basename "$entry"): stray file in $target_dir — publish uploads everything here" ;;
	esac
done

finish "verified $assets asset(s) for $app $forced_version in $target_dir"
