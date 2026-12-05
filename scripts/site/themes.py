#!/usr/bin/env python3
"""Generate assets/web/themes.css from the product's own palette tables.

The page paints itself with the same roles the TUI paints with, so the file
is derived rather than hand-copied: read the eleven `Palette` tables in
crates/zeroth-ui/src/ui/palette.rs, name them from
crates/zeroth-app/src/app/theme.rs, and emit one `html[data-theme]` block each.

    python3 scripts/site/themes.py

`ANSI` names the terminal's own sixteen colours, which a browser cannot
read; those rows fall back to a neutral dark ANSI set.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PALETTE = ROOT / "crates/zeroth-ui/src/ui/palette.rs"
THEMES = ROOT / "crates/zeroth-app/src/app/theme.rs"
OUT = ROOT / "assets/web/themes.css"

# The ground each theme is designed for. The Palette has no background role:
# the TUI paints on the terminal's own background, so the page needs the
# theme's base colour from its design system.
GROUNDS = {
    # The product palette replaced Catppuccin Mocha as the default
    # (`docs/ui/redesign.md` §1.7). A Palette has no background role — the TUI
    # paints on the terminal's own ground — so the site needs one value from
    # the design system: the deep indigo between `on_accent` (#0B0C16) and
    # `tool_bg` (#191A2E).
    "ZEROTH": "#0F1020",
    "MACCHIATO": "#24273A",
    "FRAPPE": "#303446",
    "LATTE": "#EFF1F5",
    "ONE_DARK": "#282C34",
    "DRACULA": "#282A36",
    "NORD": "#2E3440",
    "GRUVBOX": "#282828",
    "SOLARIZED": "#002B36",
    "MONOKAI": "#272822",
    "ANSI": "#0D1117",
}

ANSI_FALLBACK = {
    "Reset": "#C9D1D9",
    "Gray": "#8B949E",
    "DarkGray": "#6E7681",
    "Cyan": "#39C5CF",
    "Black": "#0D1117",
    "Blue": "#58A6FF",
    "Green": "#3FB950",
    "Red": "#F85149",
    "Yellow": "#D29922",
    "Magenta": "#BC8CFF",
}

FIELDS = [
    "text",
    "text_muted",
    "tool_ink",
    "dim",
    "border",
    "user_fg",
    "user_bg",
    "tool_bg",
    "selection_bg",
    "accent",
    "on_accent",
    "link",
    "success",
    "error",
    "warning",
    "purple",
    "diff_add_bg",
    "diff_del_bg",
    "diff_add_mark_bg",
    "diff_del_mark_bg",
    "pulse_dim",
]

# The page's own roles, one CSS custom property per palette field.
VARS = {
    "text": "--fg",
    "text_muted": "--muted",
    "dim": "--dim",
    "border": "--line",
    "accent": "--accent",
    "link": "--accent-2",
    "purple": "--purple",
    "success": "--ok",
    "error": "--err",
    "warning": "--warn",
    "diff_add_bg": "--add",
    "diff_del_bg": "--del",
    "diff_add_mark_bg": "--add-mark",
    "diff_del_mark_bg": "--del-mark",
}

# The three dots a swatch shows: accent, link, purple.
SWATCH = ("accent", "link", "purple")

NIGHT = "#04060D"
DAY = "#FFFFFF"


def parse_palettes(source: str) -> dict[str, dict[str, str]]:
    tables: dict[str, dict[str, str]] = {}
    for name, body in re.findall(r"const (\w+): Palette = Palette \{(.*?)\n\};", source, re.S):
        values: dict[str, str] = {}
        for field in FIELDS:
            rgb = re.search(rf"\b{field}:\s*Color::Rgb\(([^)]*)\)", body)
            if rgb:
                parts = [int(part.strip(), 16) for part in rgb.group(1).split(",")]
                values[field] = "#%02X%02X%02X" % tuple(parts)
                continue
            named = re.search(rf"\b{field}:\s*Color::(\w+)", body)
            if not named:
                sys.exit(f"{name}.{field}: no colour in the palette table")
            values[field] = ANSI_FALLBACK[named.group(1)]
        tables[name] = values
    return tables


def parse_names(source: str) -> dict[str, tuple[str, str]]:
    """`MOCHA` -> ("mocha", "Catppuccin Mocha") from the Theme enum."""

    def arms(function: str) -> dict[str, str]:
        body = re.search(rf"pub const fn {function}\(self\).*?\{{(.*?)\n    \}}", source, re.S)
        if not body:
            sys.exit(f"Theme::{function} not found")
        return dict(re.findall(r'Self::(\w+) => "([^"]+)"', body.group(1)))

    names = arms("name")
    titles = arms("title")
    order = re.search(r"pub const ALL: \[Self; \d+\] = \[(.*?)\];", source, re.S)
    if not order:
        sys.exit("Theme::ALL not found")
    variants = re.findall(r"Self::(\w+)", order.group(1))
    return {
        variant.upper().replace("_", ""): (
            names.get(variant, variant.lower()),
            titles.get(variant, variant),
        )
        for variant in variants
    }


def rgb(hex_color: str) -> tuple[int, int, int]:
    return tuple(int(hex_color[i : i + 2], 16) for i in (1, 3, 5))  # type: ignore[return-value]


def mix(a: str, b: str, t: float) -> str:
    """`a` toward `b` by `t`, as a hex colour."""
    left, right = rgb(a), rgb(b)
    return "#%02X%02X%02X" % tuple(
        round(x + (y - x) * t) for x, y in zip(left, right)
    )


def luminance(hex_color: str) -> float:
    """WCAG relative luminance. The sRGB channels are linearised first: the
    raw encoded values are not linear in light, and skipping the step made
    every computed contrast ratio optimistic (a 4.6 that measured 4.4 in the
    browser)."""
    channels = []
    for channel in rgb(hex_color):
        c = channel / 255
        channels.append(c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4)
    r, g, b = channels
    return 0.2126 * r + 0.7152 * g + 0.0722 * b


def contrast(a: str, b: str) -> float:
    """WCAG contrast ratio between two hex colours."""
    la, lb = sorted((luminance(a), luminance(b)), reverse=True)
    return (la + 0.05) / (lb + 0.05)


# The text roles the page paints small copy with. Each also gets an `-ink`
# variant mixed toward `--fg` just far enough to clear 4.5:1 on both the page
# ground and the slightly darker alternating plate. Shapes (borders, fills,
# gradients) keep the raw role: Latte's cyan is right for a stripe and wrong
# for 10 px text.
INK_ROLES = {
    "dim": "dim",
    "muted": "text_muted",
    "accent": "accent",
    "link": "link",
    "success": "success",
    "warning": "warning",
    "purple": "purple",
    "error": "error",
}

def ink(role: str, grounds: list[str], light: bool) -> str:
    """`role`, lifted toward white (dark themes) or sunk toward black (light
    ones) by the smallest step that clears 4.5:1 on every ground.

    Toward white/black rather than toward `--fg`: `--fg` is the *text* colour,
    so mixing into it collapses every role to the same grey the moment the
    palette's own text is the only thing that passes (Solarized does exactly
    that). Lifting the hue keeps the role recognisable.
    """
    target = "#000000" if light else "#FFFFFF"
    # 4.55, not 4.5: the value is written back as `#RRGGBB`, and rounding to
    # integer channels can shave a hundredth off the ratio.
    for step in range(0, 101):
        candidate = mix(role, target, step / 100)
        if all(contrast(candidate, ground) >= 4.55 for ground in grounds):
            return candidate
    return target


def main() -> None:
    palettes = parse_palettes(PALETTE.read_text())
    names = parse_names(THEMES.read_text())
    # `OneDark` in the enum, `ONE_DARK` in the palette tables.
    tables = {const.replace("_", ""): const for const in palettes}

    lines = [
        "/* Generated by scripts/site/themes.py from",
        "   crates/zeroth-ui/src/ui/palette.rs — do not edit by hand.",
        "   One block per Theme::ALL entry, in picker order. */",
        "",
    ]

    for key, (slug, title) in names.items():
        const = tables[key]
        values = palettes[const]
        ground = GROUNDS[const]
        light = luminance(ground) > 0.5
        # A dark theme keeps its hue but drops to night; a light one lifts.
        deep = mix(ground, DAY, 0.55) if light else mix(ground, NIGHT, 0.55)
        lines.append(f"/* {title} */")
        lines.append(f'html[data-theme="{slug}"] {{')
        lines.append(f"  color-scheme: {'light' if light else 'dark'};")
        lines.append(f"  --bg: {ground};")
        lines.append(f"  --deep: {deep};")
        # Cards and panels sit one step *deeper* than the ground: the site's
        # paper theme hardcodes white; a dark palette that kept white left the
        # sample terminal card white-on-white. Deeper, not lighter, so the text
        # roles stay on the same side of the contrast line they were picked for.
        panel = DAY if light else mix(ground, NIGHT, 0.5)
        lines.append(f"  --panel: {panel};")
        # `Color::Reset` means "the terminal's own ground". The named-colour
        # fallback turns it into a light grey, which for a diff background is
        # the *text* colour — a 1:1 row. Where the palette says Reset, use the
        # ground the page is already painting.
        if values["diff_add_bg"] == ANSI_FALLBACK["Reset"]:
            values["diff_add_bg"] = ground
        if values["diff_del_bg"] == ANSI_FALLBACK["Reset"]:
            values["diff_del_bg"] = ground
        # The diff rows' body text is `--fg` on these tints. Solarized's
        # green tint leaves the foreground at 4.0:1, so a dark theme's diff
        # ground is pulled toward night until the foreground clears the line.
        if not light:
            for field in ("diff_add_bg", "diff_del_bg"):
                for step in range(1, 101):
                    candidate = mix(values[field], NIGHT, step / 100)
                    if contrast(values["text"], candidate) >= 4.6:
                        values[field] = candidate
                        break
        lines.append(f"  --star: {values['dim'] if light else values['text_muted']};")
        for field, var in VARS.items():
            lines.append(f"  {var}: {values[field]};")
        # Text variants: the same hue, lifted until small copy is legible on
        # the page, the alternating plate (`--deep` at 36%) *and* the card
        # ground — a card is a lighter panel, which is exactly where a lifted
        # dim used to slide back under 4.5:1.
        # Four grounds the text roles actually land on: the page, the
        # alternating plate, a card, and the highlighted matrix column (an
        # 8% `--fg` wash over the page).
        grounds = [
            ground,
            mix(deep, ground, 0.36),
            panel,
            mix(ground, values["text"], 0.08),
        ]
        for var, field in INK_ROLES.items():
            lines.append(f"  --{var}-ink: {ink(values[field], grounds, light)};")
        # The diff rows' gutters and signs sit on `--add`/`--del`, not on the
        # page — their own ink, computed against those grounds alone.
        # `--add`/`--del` are pale in the light themes and dark in the dark
        # ones, so the row's ink flips with the ground rather than the theme.
        for diff_var, diff_ground in (
            ("diff-add", values["diff_add_bg"]),
            ("diff-del", values["diff_del_bg"]),
        ):
            diff_light = luminance(diff_ground) > 0.5
            lines.append(
                f"  --{diff_var}-ink: {ink(values['dim'], [diff_ground], diff_light)};"
            )
        lines.append("}")
        lines.append("")

    lines.append("/* Swatch dots: accent, link, purple. */")
    for key, (slug, _) in names.items():
        values = palettes[tables[key]]
        dots = " ".join(
            f"--sw-{index + 1}: {values[field]};"
            for index, field in enumerate(SWATCH)
        )
        # The swatch label is 9.6 px on the swatch's own ground; Latte's cyan
        # is 2.5:1 there. `--sw-txt` is `--sw-1` lifted the same way the ink
        # roles are.
        swatch_ground = GROUNDS[tables[key]]
        swatch_text = ink(
            values["accent"], [swatch_ground], luminance(swatch_ground) > 0.5
        )
        lines.append(
            f'.swatch[data-theme="{slug}"] '
            f"{{ --sw-bg: {swatch_ground}; --sw-txt: {swatch_text}; {dots} }}"
        )
    lines.append("")

    OUT.write_text("\n".join(lines))
    print(f"themes.py: {len(names)} themes -> {OUT.relative_to(ROOT)}")


if __name__ == "__main__":
    main()
