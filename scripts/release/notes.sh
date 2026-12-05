#!/usr/bin/env bash
# scripts/release/notes.sh — 输出某个版本的发布说明（markdown，写到 stdout）。
#
#   scripts/release.sh notes 0.1.0
#
# 正文原样取自 CHANGELOG.md 的 `## [X.Y.Z]` 小节——changelog 是描述发布的唯一
# 位置，说明因此不会与它脱节——包括小节开头可能有的加粗行，那里写着发布名称
#（`**Zeroth Initial Release**`）。这一行保持原样，不提升为标题：发布由 tag
# 命名，读者在这里第一次见到名字，而加粗文字压在条目之上，又不会盖过下面的
# `###` 小节。之后附上与前一个版本的 compare 链接（若是首个版本，则给出该 tag
# 的提交列表）。
#
# 不再附加别的内容，因为 release 页面自己能把其余信息呈现得更好：它会在说明
# 正下方列出上传的资产（含 SHA256SUMS），再写一张资产表就是把同样的事实重复
# 一遍；安装命令是 README 的第一条；GitHub 还会根据 release 的提交自动渲染
# 一个 **Contributors** 区块（头像等）夹在正文和资产之间，所以这里再写一行
# 贡献者名单，等于把那个区块用纯文本重写一遍，还正好压在真区块上方。workflow
# 会把本脚本的输出写进 release 和 job summary。
set -euo pipefail
# shellcheck source-path=SCRIPTDIR
# shellcheck source=lib.sh
. "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/lib.sh"

version="${1:-}"
if [ $# -ne 1 ] || [ -z "$version" ]; then
	die "usage: scripts/release.sh notes VERSION"
fi
is_semver "$version" || die "notes: '$version' is not a semver version"
repo="$(manifest_repository)"
tag="$(tag_of "$version")"

body="$(changelog_section "$version")"
[ -n "$body" ] || die "notes: CHANGELOG.md has no [$version] section (or it is empty)"
printf '%s\n' "$body"

prev="$(changelog_previous "$version")"
if [ -n "$prev" ]; then
	printf '\n**Full changelog**: %s/compare/v%s...%s\n' "$repo" "$prev" "$tag"
else
	printf '\n**Full changelog**: %s/commits/%s\n' "$repo" "$tag"
fi
