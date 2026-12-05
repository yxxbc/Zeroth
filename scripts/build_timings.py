#!/usr/bin/env python3
"""按耗时排出一次 `cargo build --timings` 的编译单元（见 docs/ops/build-time.md）。

    cargo build --release --timings
    scripts/build_timings.py                # 取 target/cargo-timings/ 下最新的 html
    scripts/build_timings.py report.html 30 # 指定报告，只看前 30 个单元

cargo 生成的 HTML 报告把每个单元的起始时刻与持续时间以 JSON 形式内嵌在
页面里。这里把它们按持续时间从长到短列出来，便于一眼看出哪些 crate 值得
瘦身；随后再给出串行总耗时（近似 CPU 秒数）与挂钟耗时，两者的比值就是
这台机器实际达到的并行度。带 `[build]` 标记的是构建脚本自身的运行
（多半是一次 C 编译），而不是该 crate 的 rustc 阶段。
"""

import glob
import json
import os
import re
import sys


def main() -> int:
    # 数字参数视为“只看前 N 个”，其余按位置当作报告路径
    numbers = [int(a) for a in sys.argv[1:] if a.isdigit()]
    top = numbers[0] if numbers else 25
    paths = [a for a in sys.argv[1:] if not a.isdigit()]

    if paths:
        report_path = paths[0]
    else:
        candidates = sorted(
            glob.glob("target/cargo-timings/cargo-timing-*.html"),
            key=os.path.getmtime,
        )
        if not candidates:
            print("no target/cargo-timings/*.html — run `cargo build --timings` first", file=sys.stderr)
            return 1
        report_path = candidates[-1]

    with open(report_path, encoding="utf-8") as handle:
        page = handle.read()

    block = re.search(r"const UNIT_DATA = (\[.*?\]);", page, re.S)
    if block is None:
        print(f"{report_path}: no UNIT_DATA block — not a cargo timing report?", file=sys.stderr)
        return 1

    units = json.loads(block.group(1))
    if not units:
        print("nothing was compiled (everything was fresh)")
        return 0

    cpu_seconds = sum(unit["duration"] for unit in units)
    wall_seconds = max(unit["start"] + unit["duration"] for unit in units)

    # 耗时长的排前面
    units.sort(key=lambda unit: -unit["duration"])

    print(f"{'dur(s)':>7} {'start':>7}  unit")
    for unit in units[:top]:
        build_script = "" if unit["mode"] == "todo" else " [build]"
        target = f" ({unit['target']})" if unit.get("target") else ""
        print(
            f"{unit['duration']:7.1f} {unit['start']:7.1f}  "
            f"{unit['name']} v{unit['version']}{build_script}{target}"
        )

    speedup = cpu_seconds / wall_seconds
    print(
        f"\n{len(units)} units · serial sum {cpu_seconds:.0f}s · wall {wall_seconds:.0f}s"
        f" · parallelism {speedup:.2f}x   ({report_path})"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
