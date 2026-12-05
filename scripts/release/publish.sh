#!/usr/bin/env bash
# scripts/release/publish.sh — 用 dist/ 中的产物为某个版本创建 GitHub release。
#
#   scripts/release.sh publish 0.1.0                     # 用 dist/，说明取自 CHANGELOG.md
#   scripts/release.sh publish 0.1.0 out/ --notes notes.md
#   scripts/release.sh publish 0.1.0 --dry-run           # 只打印 gh 命令，不碰任何东西
#
# 前提是 `gh` 已登录（CI 里由 workflow 注入 GH_TOKEN），且 tag 已经推到远端——
# `--verify-tag` 会拒绝现场创建 tag。下面的顺序保证上传中途失败也不会留下烂摊子：
# 先复核产物，用各资产的校验和拼出 SHA256SUMS，然后一次调用把 release 建成草稿
# （同时带上说明和全部资产），最后才转为正式发布（非预发布版本会标记为 latest）。
# 已发布的 release 绝不改动——这里把 release 视为不可变，修复意味着发新版本——
# 只有遗留的草稿（上传途中挂掉的那种）会被替换掉。
set -euo pipefail
# shellcheck source-path=SCRIPTDIR
# shellcheck source=lib.sh
. "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/lib.sh"

rel=""
out_dir=""
notes_file=""
preview=0
while [ $# -gt 0 ]; do
	case "$1" in
	--notes)
		notes_file="$2"
		shift 2
		;;
	--dry-run)
		preview=1
		shift
		;;
	-h | --help)
		sed -n '2,/^set -euo/p' "${BASH_SOURCE[0]}" | sed '$d' | sed 's/^# \{0,1\}//'
		exit 0
		;;
	-*)
		die "publish: unknown option $1"
		;;
	*)
		case "$rel$out_dir" in
		"")
			rel="$1"
			;;
		*)
			if [ -n "$out_dir" ]; then
				die "publish: unexpected argument $1"
			fi
			out_dir="$1"
			;;
		esac
		shift
		;;
	esac
done
[ -n "$rel" ] || die "usage: scripts/release.sh publish VERSION [DIST] [--notes FILE] [--dry-run]"
is_semver "$rel" || die "publish: '$rel' is not a semver version"
[ -n "$out_dir" ] || out_dir="$RELEASE_ROOT/dist"
[ -d "$out_dir" ] || die "publish: no directory at $out_dir"
tag="$(tag_of "$rel")"
repo="$(repo_slug)"

# 东西还没离开本机之前，先把资产验一遍。
bash "$RELEASE_LIB_DIR/verify.sh" "$out_dir" --version "$rel"

shopt -s nullglob
write_sha256sums "$out_dir" >/dev/null
info "wrote $out_dir/SHA256SUMS"

if [ -z "$notes_file" ]; then
	notes_file="$(mktemp)"
	bash "$RELEASE_LIB_DIR/notes.sh" "$rel" >"$notes_file"
	info "rendered the notes from CHANGELOG.md into $notes_file"
fi
[ -s "$notes_file" ] || die "publish: notes file $notes_file is empty"

# 各资产的 .sha256 继续留在 dist 里（verify 会逐个读取），但上传的只有归档
# 和唯一的 SHA256SUMS：如果连四个校验和文件也一起传，构建产物在资产列表里
# 会被挤到下面；而 install.sh 正是靠 SHA256SUMS 来校验的。
uploads=("$out_dir"/*.tar.gz "$out_dir/SHA256SUMS")
create_cmd=(gh release create "$tag" -R "$repo" --draft --verify-tag --title "$tag" --notes-file "$notes_file")
edit_cmd=()
if is_prerelease "$rel"; then
	create_cmd+=(--prerelease)
	edit_cmd=(gh release edit "$tag" -R "$repo" --draft=false)
else
	edit_cmd=(gh release edit "$tag" -R "$repo" --draft=false --latest)
fi

if [ "$preview" -eq 1 ]; then
	info "dry run — would run:"
	{
		printf '  '
		printf '%q ' "${create_cmd[@]}" "${uploads[@]}"
		printf '\n  '
		printf '%q ' "${edit_cmd[@]}"
		printf '\n'
	} >&2
	ok "dry run complete: $tag with ${#uploads[@]} files (nothing published)"
	exit 0
fi

command -v gh >/dev/null 2>&1 || die "publish: gh (the GitHub CLI) is not installed"
if draft_state="$(gh release view "$tag" -R "$repo" --json isDraft --jq .isDraft 2>/dev/null)"; then
	if [ "$draft_state" = "false" ]; then
		die "publish: $repo already has a published release $tag — releases are immutable; cut a new version instead"
	fi
	warn "replacing the leftover draft release $tag"
	gh release delete "$tag" -R "$repo" --yes
fi

info "creating $tag as a draft with ${#uploads[@]} files"
"${create_cmd[@]}" "${uploads[@]}"
info "publishing $tag"
"${edit_cmd[@]}"
url="$(gh release view "$tag" -R "$repo" --json url --jq .url)"
ok "published $url"
