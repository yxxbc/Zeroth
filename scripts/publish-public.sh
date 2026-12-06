#!/usr/bin/env bash
# 将公开展示文件（README、LICENSE、assets、workflows）同步到无源码的公开分支，并支持本地打包上传 Release。
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

MODE="${1:-sync}"

build_public_branch() {
  local tmp_dir
  tmp_dir="$(mktemp -d)"

  git worktree prune >/dev/null 2>&1 || true
  git branch -D public-showcase >/dev/null 2>&1 || true
  git worktree add --detach "$tmp_dir" HEAD >/dev/null
  (
    cd "$tmp_dir"
    git checkout --orphan public-showcase >/dev/null 2>&1
    git rm -rf --cached . >/dev/null 2>&1 || true
    find . -mindepth 1 -maxdepth 1 ! -name '.git' -exec rm -rf {} +

    for item in README.md LICENSE THIRD_PARTY.md assets .github; do
      if [ -e "$ROOT_DIR/$item" ]; then
        cp -R "$ROOT_DIR/$item" "$tmp_dir/$item"
      fi
    done

    git add -A
    git commit -m "docs: publish public showcase without source code" >/dev/null
  )
  git worktree remove --force "$tmp_dir" >/dev/null 2>&1 || true
  rm -rf "$tmp_dir"
  echo "已生成无源码公开分支: public-showcase"
  echo "如需推送到远端主分支，请执行: git push origin public-showcase:main --force"
}

publish_release() {
  local tag="${2:?用法: $0 release <tag>}"
  export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/opt/homebrew/opt/util-linux/bin:$PATH"
  cargo build --profile dist
  local bin_path="$ROOT_DIR/target/dist/zeroth"
  local arch
  arch="$(uname -m)"
  local os
  os="$(uname -s | tr '[:upper:]' '[:lower:]')"
  local pkg="/tmp/zeroth-${tag}-${os}-${arch}.tar.gz"
  tar -czf "$pkg" -C "$(dirname "$bin_path")" "$(basename "$bin_path")"
  gh release create "$tag" "$pkg" --repo yxxbc/Zeroth --title "Zeroth $tag" --notes "Release $tag" || \
    gh release upload "$tag" "$pkg" --repo yxxbc/Zeroth --clobber
  echo "已上传 Release 产物: $pkg -> yxxbc/Zeroth ($tag)"
}

case "$MODE" in
  sync)
    build_public_branch
    ;;
  release)
    publish_release "$@"
    ;;
  *)
    echo "用法: $0 [sync | release <tag>]" >&2
    exit 1
    ;;
esac
