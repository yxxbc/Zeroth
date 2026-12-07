#!/usr/bin/env python3
"""量出「代码引用了、但仓库里没有」的文档路径。

    scripts/docs_audit.py              # 汇总 + 前 20 条
    scripts/docs_audit.py --明细       # 全部缺失项，按目录分组
    scripts/docs_audit.py --check      # 有缺失就退出 1（给 CI 用）

为什么要有它：代码里到处写着 ``docs/tools/hooks.md``、``docs/state/permissions.md``，
而 `AGENTS.md §1` 让每个新会话先读目标文件开头引用的那份文档。文档不存在时，
这条约定就变成"自己去代码里重新发现行为"——每换一个会话重来一次，也正是同一个
坑被踩第二遍的原因。

这个脚本不判断文档写得好不好，只判断**引用是否兑现**。
"""

import argparse
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent

# 扫描这些后缀的文本里的 docs/... 路径。
SUFFIXES = {".rs", ".sh", ".md", ".toml", ".yml", ".yaml"}
# 跳过：构建产物、依赖、以及被忽略的内部文档目录之外的东西。
SKIP_DIRS = {"target", "node_modules", ".git", "dist", ".venv", "__pycache__"}

REFERENCE = re.compile(r"docs/[A-Za-z0-9_./-]+\.md")


def scanned_files() -> list[pathlib.Path]:
    found = []
    for path in ROOT.rglob("*"):
        if not path.is_file() or path.suffix not in SUFFIXES:
            continue
        rel = path.relative_to(ROOT)
        if any(part in SKIP_DIRS for part in rel.parts):
            continue
        found.append(path)
    return found


def missing() -> dict[str, set[str]]:
    """缺失的文档路径 → 引用它的文件（相对路径）。"""
    gaps: dict[str, set[str]] = {}
    for path in scanned_files():
        try:
            text = path.read_text(errors="replace")
        except OSError:
            continue
        rel = path.relative_to(ROOT).as_posix()
        for ref in REFERENCE.findall(text):
            if (ROOT / ref).is_file():
                continue
            gaps.setdefault(ref, set()).add(rel)
    return gaps


def by_area(gaps: dict[str, set[str]]) -> dict[str, int]:
    areas: dict[str, int] = {}
    for ref in gaps:
        area = ref.rsplit("/", 1)[0]
        areas[area] = areas.get(area, 0) + 1
    return dict(sorted(areas.items(), key=lambda item: -item[1]))


def main() -> int:
    parser = argparse.ArgumentParser(description="找出引用存在、文档不存在的路径")
    parser.add_argument("--明细", dest="detail", action="store_true", help="列出每一条")
    parser.add_argument("--check", action="store_true", help="有缺失就以 1 退出")
    args = parser.parse_args()

    gaps = missing()
    if not gaps:
        print("每个 docs/ 引用都能落到一个真实文件。")
        return 0

    areas = by_area(gaps)
    referenced = len(gaps) + 0
    print(f"缺失文档 {referenced} 个，分布在 {len(areas)} 个目录：")
    for area, count in areas.items():
        print(f"  {count:3d}  {area}/")
    print()
    if args.detail:
        for ref in sorted(gaps):
            users = ", ".join(sorted(gaps[ref]))
            print(f"{ref}\n    被引用：{users}")
    else:
        print("前 20 条（用 --明细 看全部）：")
        for ref in sorted(gaps)[:20]:
            print(f"  {ref}  ← {len(gaps[ref])} 处引用")
    return 1 if args.check else 0


if __name__ == "__main__":
    sys.exit(main())
