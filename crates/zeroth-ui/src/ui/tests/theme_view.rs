//! 内联 `/theme` 选择器视图（`docs/ui/theme.md`）。
//!
//! 断言钉的是最终画出的字符与颜色：列表标记、值列、预览的并排/上下堆叠、
//! 每行的色块、折行与矮终端窗口。期望值原样保留。

use super::*;
use crate::ui::palette::{active_theme, palette_of};
use crate::ui::theme_view::{theme_menu_rows, theme_view_lines};
use crate::ui::wrap::cols;
use zeroth_app::app::Theme;

/// 放得下并排页面的终端宽度。
const WIDE: u16 = 100;
/// 放不下并排页面的宽度：预览堆到列表下面。
const NARROW: u16 = 60;
/// 任何宽度下都放得下整页的终端高度。
const TALL: u16 = 200;
/// 两种宽度下都放不下整页（并排页 21 行、堆叠页 33 行），但放得下保留页头
/// 的紧凑页（12 行）的终端高度。
const SHORT: u16 = 15;

/// 页头之下 `❯` 搜索行所在的行：顶边（0）、标题（1）、副标题（2）、间隔
/// （3）、搜索（4）。
const THEME_SEARCH_ROW: u16 = 4;

/// 带会话信息、选择器已打开的应用（常见形态）。
fn picker_app() -> App {
    let mut app = with_session();
    app.open_theme_picker();
    app
}

/// 把高亮移到 `selected`。
fn move_highlight(app: &mut App, selected: usize) {
    app.menus.theme_picker.as_mut().expect("open").selected = selected;
}

/// 整页的纯文本行。
fn page_text(app: &App, width: u16) -> Vec<String> {
    page_text_at(app, width, TALL)
}

/// `height` 行高的终端上整页的纯文本行，去掉行尾空白。
fn page_text_at(app: &App, width: u16, height: u16) -> Vec<String> {
    theme_view_lines(app, width, height)
        .iter()
        .map(|line| plain(line).trim_end().to_string())
        .collect()
}

/// `text` 是不是 `name` 的列表行：越过缩进与 `→` 后以名字开头（提到同一个
/// 词的说明或预览行不算）。
fn is_theme_row(text: &str, name: &str) -> bool {
    let rest = text.trim_start();
    let rest = rest.strip_prefix("→ ").unwrap_or(rest);
    rest.starts_with(name) && rest[name.len()..].chars().next().is_none_or(|c| c == ' ')
}

/// `name` 在页面上的行号。
fn theme_row_index(texts: &[String], name: &str) -> usize {
    texts
        .iter()
        .position(|t| is_theme_row(t, name))
        .unwrap_or_else(|| panic!("no row for {name}: {texts:#?}"))
}

/// 页面上 `name` 的那一行。
fn theme_row<'a>(texts: &'a [String], name: &str) -> &'a String {
    &texts[theme_row_index(texts, name)]
}

/// `name` 那一行的带样式版本。
fn theme_line<'a>(lines: &'a [Line<'static>], name: &str) -> &'a Line<'static> {
    lines
        .iter()
        .find(|l| is_theme_row(&plain(l), name))
        .unwrap_or_else(|| panic!("no row for {name}"))
}

/// `needle` 在 `text` 里起始的显示列。
fn display_column(text: &str, needle: &str) -> usize {
    let at = text
        .find(needle)
        .unwrap_or_else(|| panic!("{needle:?} not in {text:?}"));
    cols(&text[..at])
}

/// `width` 下预览是否在列表**旁边**：有某一行同时带着主题行的色块与预览的
/// `Edit` 头。
fn preview_beside(app: &App, width: u16) -> bool {
    page_text(app, width)
        .iter()
        .any(|t| t.contains("●●●●●") && t.contains("Edit(greet.py)"))
}

/// 预览的 `● Edit(greet.py)` 头行。
fn edit_head<'a>(lines: &'a [Line<'static>]) -> &'a Line<'static> {
    lines
        .iter()
        .find(|l| plain(l).contains("Edit(greet.py)"))
        .expect("the preview's Edit header")
}

/// `line` 上第一个工具/回复圆点（`● `）的颜色——绝不是裸 `●` 色块。
fn dot_colour(line: &Line<'static>) -> Option<Color> {
    line.spans
        .iter()
        .find(|s| s.content == "● ")
        .and_then(|s| s.style.fg)
}

mod list_page {
    use super::*;

    #[test]
    fn the_page_is_titled_and_ten_rows_wear_the_pickers_arrow() {
        // 标题之下是一行暗色说明主题改变什么，间隔、搜索行、间隔，然后十一
        // 个主题中的十个，它们的 `→` 正对 `❯`——页面上唯一的 `❯` 是搜索
        // 提示——最后是计数器。
        for width in [WIDE, NARROW] {
            let lines = theme_view_lines(&picker_app(), width, TALL);
            let texts: Vec<String> = lines
                .iter()
                .map(|line| plain(line).trim_end().to_string())
                .collect();
            assert_eq!(texts[1], "  Select theme", "{texts:#?}");
            assert!(wears_the_title_dress(&lines[1]), "{:?}", lines[1]);
            assert_eq!(
                texts[2], "  The interface's colours — applies in every directory",
                "{texts:#?}"
            );
            let search = texts
                .iter()
                .position(|t| t == "  ❯")
                .expect("the search line");
            assert_eq!(texts[search - 1], "", "a gap over it: {texts:#?}");
            assert_eq!(texts[search + 1], "", "a gap under it: {texts:#?}");
            let first = search + 2;
            assert!(texts[first].starts_with("  → zeroth "), "{texts:#?}");
            assert!(texts[first + 1].starts_with("    macchiato "), "{texts:#?}");
            assert!(texts[first + 4].starts_with("    onedark "), "{texts:#?}");
            assert!(texts[first + 9].starts_with("    monokai "), "{texts:#?}");
            assert!(
                texts[first + 10].starts_with(&format!("    (1/{})", Theme::ALL.len())),
                "the counter closes the ten rows: {texts:#?}"
            );
            assert_eq!(
                texts
                    .iter()
                    .filter(|t| t.contains('❯') && !t.contains("Rename"))
                    .count(),
                1,
                "one ❯, the search prompt's: {texts:#?}"
            );
            assert!(
                !texts
                    .iter()
                    .any(|t| t.contains("more below") || t.contains("more above")),
                "the counter, not overflow rows: {texts:#?}"
            );
        }
    }

    #[test]
    fn closed_builds_nothing() {
        assert!(theme_view_lines(&with_session(), 80, TALL).is_empty());
        assert_eq!(theme_picker_height(&with_session(), 80, 200), None);
    }

    #[test]
    fn the_page_is_framed_with_search_rows_preview_and_hint() {
        for width in [WIDE, NARROW] {
            let texts = page_text(&picker_app(), width);
            let is_rule = |t: &String| !t.trim().is_empty() && t.trim().chars().all(|c| c == '─');
            assert!(is_rule(texts.first().expect("a top rule")), "top rule");
            assert!(is_rule(texts.last().expect("a bottom rule")), "bottom rule");
            assert_eq!(
                texts[1], "  Select theme",
                "the title sits straight under the top rule: {texts:#?}"
            );
            assert_eq!(
                texts[usize::from(THEME_SEARCH_ROW)].trim_end(),
                "  ❯",
                "the ❯ search line under the header: {texts:#?}"
            );
            assert!(
                theme_row(&texts, "zeroth").starts_with("  → zeroth"),
                "the open seats the marker on the default: {texts:#?}"
            );
            let title = texts
                .iter()
                .position(|t| t.contains("Zeroth"))
                .expect("the highlighted theme's title captions the preview");
            assert!(
                texts[title + 1].contains("Brand cyan, violet and deep indigo (the default)"),
                "its blurb on the row under it: {texts:#?}"
            );
            assert!(
                texts.iter().any(|t| t
                    .trim()
                    .starts_with("↑/↓ to navigate · Type to search · Enter to choose")),
                "the key hint leads with navigation: {texts:#?}"
            );
            assert!(
                texts.iter().any(|t| t.contains("(1/11)")),
                "the (n/total) counter says where the window stands: {texts:#?}"
            );
        }
    }

    #[test]
    fn rows_wear_the_pickers_marker_and_indent() {
        // 选择器家族的形状：选中行是缩进、强调 `→` 与名字；其余行留出标记的
        // 宽度，名字因此对齐在它下面——标记也对齐在搜索行 `❯` 下面。
        let mut app = picker_app();
        move_highlight(&mut app, 2);
        for width in [WIDE, NARROW] {
            let lines = theme_view_lines(&app, width, TALL);
            let texts: Vec<String> = lines.iter().map(plain).collect();
            assert!(
                theme_row(&texts, "frappe").starts_with("  → frappe"),
                "{texts:#?}"
            );
            for name in ["zeroth", "macchiato", "latte", "onedark"] {
                assert!(
                    theme_row(&texts, name).starts_with(&format!("    {name}")),
                    "{name} is indented under the marker: {texts:#?}"
                );
            }
            let marker = theme_line(&lines, "frappe")
                .spans
                .iter()
                .find(|s| s.content == "→ ")
                .expect("the marker span");
            assert_eq!(
                marker.style.fg,
                Some(palette_of(Theme::Zeroth).accent),
                "the marker wears the active accent"
            );
        }
    }

    #[test]
    fn the_counter_says_where_the_window_stands() {
        // 十行里的十一行：搜索行下一个间隔、各行，以及每个选中下都有的
        // `(n/total)` 计数器，列表列因此同高、框永远不动。
        let mut app = picker_app();
        let first = usize::from(THEME_SEARCH_ROW) + 2;
        for width in [WIDE, NARROW] {
            move_highlight(&mut app, 0);
            let top: Vec<String> = page_text(&app, width)
                .iter()
                .map(|t| t.trim_end().to_string())
                .collect();
            assert_eq!(
                top[first - 1],
                "",
                "the gap under the search line: {top:#?}"
            );
            assert_eq!(theme_row_index(&top, "zeroth"), first, "{top:#?}");
            assert_eq!(theme_row_index(&top, "monokai"), first + 9, "{top:#?}");
            assert!(top[first + 10].starts_with("    (1/11)"), "{top:#?}");
            assert!(
                !top.iter().any(|t| is_theme_row(t, "ansi")),
                "ansi is past the window: {top:#?}"
            );

            move_highlight(&mut app, Theme::ALL.len() - 1);
            let end: Vec<String> = page_text(&app, width)
                .iter()
                .map(|t| t.trim_end().to_string())
                .collect();
            assert_eq!(theme_row_index(&end, "macchiato"), first, "{end:#?}");
            assert!(
                end[first + 9].starts_with("  → ansi"),
                "the selection on the last row: {end:#?}"
            );
            assert!(end[first + 10].starts_with("    (11/11)"), "{end:#?}");
            assert!(
                !end.iter().any(|t| is_theme_row(t, "zeroth")),
                "zeroth is scrolled off: {end:#?}"
            );
            assert!(
                !end.iter()
                    .chain(&top)
                    .any(|t| t.contains("more above") || t.contains("more below")),
                "no overflow rows on the whole page: {end:#?}"
            );
        }
    }

    #[test]
    fn stacked_the_list_is_set_off_from_the_caption_by_a_gap() {
        // 列表下方是计数器，然后说明之前总有一空行——计数器绝不贴着标题。
        let mut app = picker_app();
        for selected in [0, Theme::ALL.len() - 1] {
            move_highlight(&mut app, selected);
            let texts: Vec<String> = page_text(&app, NARROW)
                .iter()
                .map(|t| t.trim_end().to_string())
                .collect();
            let title = app.highlighted_theme().expect("a highlight").title();
            let caption = texts
                .iter()
                .position(|t| t.trim_start() == title)
                .unwrap_or_else(|| panic!("the caption: {texts:#?}"));
            assert_eq!(texts[caption - 1], "", "a gap over the caption: {texts:#?}");
            assert!(
                texts[caption - 2].starts_with(&format!("    ({}/11)", selected + 1)),
                "the list's counter just above the gap: {texts:#?}"
            );
        }
    }

    #[test]
    fn a_wide_terminal_lays_the_preview_beside_the_list() {
        // codex 的主题选择器：列表在左、高亮主题的样例在右，每条预览行都从
        // 同一列开始。
        let texts = page_text(&picker_app(), WIDE);
        let zeroth = theme_row(&texts, "zeroth");
        assert!(
            zeroth.contains("Zeroth"),
            "the title sits beside the first row: {texts:#?}"
        );
        let column = display_column(zeroth, "Zeroth");
        for (row, piece) in [
            (
                "macchiato",
                "Brand cyan, violet and deep indigo (the default)",
            ),
            ("latte", "❯ Rename the greeting in greet.py"),
            ("onedark", "● Edit(greet.py)"),
            ("monokai", "● Done — greet.py greets by name now:"),
        ] {
            let text = theme_row(&texts, row);
            assert!(text.contains(piece), "{piece:?} beside {row}: {texts:#?}");
            assert_eq!(
                display_column(text, piece),
                column,
                "{piece:?} on the preview column"
            );
        }
        // 十行与计数器的高度大约等于样例：列表列收在计数器上，恰在样例代码
        // 行之上。
        let code = texts
            .iter()
            .position(|t| t.contains("greet(\"Zeroth\")"))
            .expect("the sample's code line");
        assert!(
            texts[code - 1].trim_start().starts_with("(1/11)"),
            "the counter sits just above the sample's last row: {texts:#?}"
        );
    }

    #[test]
    fn a_standard_terminal_gets_the_side_by_side_page_and_a_narrow_one_stacks() {
        let app = picker_app();
        assert!(preview_beside(&app, 80), "an 80-column terminal");
        assert!(preview_beside(&app, WIDE));
        assert!(!preview_beside(&app, NARROW), "a 60-column terminal stacks");
        // 堆叠时预览吊在列表下，内缩两列，先是标题与简介。
        let texts = page_text(&app, NARROW);
        let caption = texts
            .iter()
            .position(|t| t.contains("Zeroth"))
            .expect("the caption");
        let counter = texts
            .iter()
            .position(|t| t.trim_start().starts_with("(1/11)"))
            .expect("the counter");
        assert!(caption > counter, "under the list: {texts:#?}");
        assert_eq!(texts[caption].trim_end(), "  Zeroth", "{texts:#?}");
        assert_eq!(
            texts[caption + 1].trim_end(),
            "  Brand cyan, violet and deep indigo (the default)",
            "{texts:#?}"
        );
        let bubble = texts
            .iter()
            .position(|t| t.contains("Rename the greeting"))
            .expect("the bubble");
        assert!(bubble > caption, "{texts:#?}");
        assert!(texts[bubble].starts_with("  ❯ Rename"), "{texts:#?}");
    }

    #[test]
    fn the_layout_switches_once_and_the_beside_sample_never_wraps() {
        // 一个断点：从它往上的每个宽度都并排，以下都堆叠。断点正是样例仍放
        // 得下不折行的宽度，所以并排页在每个得到它的宽度上同高。
        let app = picker_app();
        let switch = (20u16..400)
            .find(|&w| preview_beside(&app, w))
            .expect("some width lays the preview beside the list");
        for width in 20u16..switch {
            assert!(
                !preview_beside(&app, width),
                "width {width} is under the switch"
            );
        }
        let tall = theme_view_lines(&app, 400, TALL).len();
        for width in switch..400 {
            assert!(
                preview_beside(&app, width),
                "width {width} is past the switch"
            );
            assert_eq!(
                theme_view_lines(&app, width, TALL).len(),
                tall,
                "width {width} wrapped the preview beside the list"
            );
        }
    }

    #[test]
    fn the_preview_column_holds_still_as_the_list_moves_and_filters() {
        // 列表列按整个目录定宽，↑/↓ 或搜索都不会让预览横向移动。
        let mut app = picker_app();
        let column_of = |app: &App| {
            let texts = page_text(app, WIDE);
            let theme = app.highlighted_theme().expect("a highlight");
            let caption = texts
                .iter()
                .find(|t| t.contains(theme.title()))
                .unwrap_or_else(|| panic!("the {theme:?} caption: {texts:#?}"));
            display_column(caption, theme.title())
        };
        let home = column_of(&app);
        for i in 0..Theme::ALL.len() {
            move_highlight(&mut app, i);
            assert_eq!(column_of(&app), home, "selection {i} moved the preview");
        }
        for query in ["ca", "nord", "drac", "ansi"] {
            let picker = app.menus.theme_picker.as_mut().expect("open");
            picker.query = query.to_string();
            picker.selected = 0;
            assert_eq!(column_of(&app), home, "query {query:?} moved the preview");
        }
    }
}

mod preview {
    use super::*;

    #[test]
    fn the_caption_is_codexs_bold_title_over_a_dim_subtitle() {
        // 高亮主题的标题加粗，下面一行是它描述剩下的部分——标题不重复、首
        // 字母大写——用页框的暗色：codex 的 `Select Syntax Theme` 页头，点名
        // 预览所穿的主题。
        let mut app = picker_app();
        move_highlight(&mut app, 7); // gruvbox
        for width in [WIDE, NARROW] {
            let lines = theme_view_lines(&app, width, TALL);
            let at = lines
                .iter()
                .position(|l| plain(l).contains("Gruvbox Dark"))
                .expect("the title row");
            let title = lines[at]
                .spans
                .iter()
                .find(|s| s.content == "Gruvbox Dark")
                .expect("the title span");
            assert!(
                title.style.add_modifier.contains(Modifier::BOLD),
                "{title:?}"
            );
            let blurb = lines[at + 1]
                .spans
                .iter()
                .find(|s| s.content.contains("Retro groove, warm and earthy"))
                .unwrap_or_else(|| panic!("the subtitle span: {:?}", lines[at + 1]));
            assert!(
                !blurb.style.add_modifier.contains(Modifier::BOLD),
                "{blurb:?}"
            );
            assert_eq!(
                blurb.style.fg,
                Some(palette_of(Theme::Zeroth).dim),
                "the subtitle is the frame's dim"
            );
            assert!(
                !plain(&lines[at + 1]).contains("Gruvbox Dark —"),
                "the title is not repeated: {:?}",
                lines[at + 1]
            );
        }
    }

    #[test]
    fn a_standard_terminal_shows_every_caption_whole() {
        // 说明折成两行后放得进预览列：80 列下每个标题、以及除终端主题那条
        // 长副标题外的每条副标题都完整可读；100 列下全部完整。
        let mut app = picker_app();
        for (width, cut) in [(80u16, vec![Theme::Ansi]), (WIDE, vec![])] {
            for (i, theme) in Theme::ALL.iter().enumerate() {
                move_highlight(&mut app, i);
                let texts = page_text(&app, width);
                assert!(
                    texts.iter().any(|t| t.contains(theme.title())),
                    "{theme:?}'s title at {width}: {texts:#?}"
                );
                let whole = !texts.iter().any(|t| t.contains('…'));
                assert_eq!(
                    whole,
                    !cut.contains(theme),
                    "{theme:?}'s caption at {width}: {texts:#?}"
                );
            }
        }
    }

    #[test]
    fn the_preview_is_the_sample_conversations_real_cells() {
        // 一条用户气泡、Edit diff 单元（头、上下文行、删除与新增行），以及带
        // 内联代码和围栏代码行的回复——都经会话自己的构造器，无论列表旁还是
        // 列表下。
        for width in [WIDE, NARROW] {
            let texts = page_text(&picker_app(), width);
            for expect in [
                "❯ Rename the greeting in greet.py",
                "● Edit(greet.py)",
                "⎿  Updated greet.py (+1 -1)",
                "def greet(name):",
                "-    print(\"Hello, world\")",
                "+    print(f\"Hello, {name}\")",
                "● Done — greet.py greets by name now:",
                "greet(\"Zeroth\")  # Hello, Zeroth",
            ] {
                assert!(
                    texts.iter().any(|t| t.contains(expect)),
                    "width {width} is missing {expect:?}: {texts:#?}"
                );
            }
        }
    }

    #[test]
    fn every_row_wears_its_own_swatch() {
        // 每行五个色块，分别取该主题自己的 accent、link、success、warning、
        // error——从它自己的调色板读，绝不是活动主题的，所以 Dracula 的行在
        // Mocha 活跃时仍是 Dracula 的颜色。列表旁时预览圆点共享同一行，但
        // 圆点是 `● `、色块是裸 `●`。
        let mut app = picker_app();
        for width in [WIDE, NARROW] {
            for (i, theme) in Theme::ALL.iter().enumerate() {
                // 高亮它，窗口才会展示这一行。
                move_highlight(&mut app, i);
                let lines = theme_view_lines(&app, width, TALL);
                let p = palette_of(*theme);
                let swatches: Vec<Color> = theme_line(&lines, theme.name())
                    .spans
                    .iter()
                    .filter(|s| s.content == "●")
                    .filter_map(|s| s.style.fg)
                    .collect();
                assert_eq!(
                    swatches,
                    [p.accent, p.link, p.success, p.warning, p.error],
                    "{theme:?}'s swatches at width {width}"
                );
            }
        }
        assert_eq!(active_theme(), Theme::Zeroth, "the swatches leak nothing");
    }

    #[test]
    fn the_preview_wears_the_highlighted_theme_and_the_frame_the_active_one() {
        for width in [WIDE, NARROW] {
            let mut app = picker_app();
            let zeroth = theme_view_lines(&app, width, TALL);
            assert_eq!(
                dot_colour(edit_head(&zeroth)),
                Some(palette_of(Theme::Zeroth).success),
                "the Edit bullet is Mocha's green while Mocha is highlighted"
            );
            move_highlight(&mut app, 4); // onedark，语法配色与 Zeroth 不同
            let onedark = theme_view_lines(&app, width, TALL);
            assert_eq!(
                dot_colour(edit_head(&onedark)),
                Some(palette_of(Theme::OneDark).success),
                "…and One Dark's green once One Dark is highlighted"
            );
            // 代码行用高亮主题自己的代码主题着色，两份预览的 `def` 关键字因此
            // 不同。
            let keyword = |lines: &[Line<'static>]| {
                lines
                    .iter()
                    .find(|l| plain(l).contains("def greet(name):"))
                    .expect("the context row")
                    .spans
                    .iter()
                    .find(|s| s.content.contains("def"))
                    .expect("the keyword segment")
                    .style
                    .fg
            };
            assert!(keyword(&zeroth).is_some());
            assert_ne!(keyword(&zeroth), keyword(&onedark), "two code themes");
            // 预览周围的框仍在**活动**主题：两页的 `❯` 提示都是 Mocha 的
            // accent，且什么也没漏。
            let prompt =
                |lines: &[Line<'static>]| lines[usize::from(THEME_SEARCH_ROW)].spans[1].style.fg;
            assert_eq!(prompt(&zeroth), Some(palette_of(Theme::Zeroth).accent));
            assert_eq!(prompt(&onedark), Some(palette_of(Theme::Zeroth).accent));
            assert_eq!(active_theme(), Theme::Zeroth);
            assert!(
                page_text(&app, width)
                    .iter()
                    .any(|t| t.contains("Atom's classic palette, this TUI's original look")),
                "…under One Dark's caption"
            );
        }
    }

    #[test]
    fn the_diff_rows_wear_the_highlighted_themes_tints() {
        let mut app = picker_app();
        move_highlight(&mut app, 3); // latte
        let p = palette_of(Theme::Latte);
        for width in [WIDE, NARROW] {
            let lines = theme_view_lines(&app, width, TALL);
            let removed = lines
                .iter()
                .find(|l| plain(l).contains("-    print(\"Hello, world\")"))
                .expect("the removed row");
            assert!(
                removed
                    .spans
                    .iter()
                    .any(|s| s.style.bg == Some(p.diff_del_bg)
                        || s.style.bg == Some(p.diff_del_mark_bg)),
                "the removed row is tinted in Latte's red: {removed:?}"
            );
            let added = lines
                .iter()
                .find(|l| plain(l).contains("+    print(f\"Hello, {name}\")"))
                .expect("the added row");
            assert!(
                added
                    .spans
                    .iter()
                    .any(|s| s.style.bg == Some(p.diff_add_bg)
                        || s.style.bg == Some(p.diff_add_mark_bg)),
                "the added row is tinted in Latte's green: {added:?}"
            );
            let bubble = lines
                .iter()
                .find(|l| plain(l).contains("Rename the greeting"))
                .expect("the user bubble");
            assert!(
                bubble.spans.iter().any(|s| s.style.bg == Some(p.user_bg)),
                "the bubble is Latte's pale ground: {bubble:?}"
            );
        }
    }

    #[test]
    fn the_bubble_ground_stays_in_the_preview_column() {
        // 气泡的底色在会话里是行样式；列表旁时它被折到气泡自己的 span 上，
        // 因此绝不会刷到共享同一行的主题行。
        let texts = page_text(&picker_app(), WIDE);
        let lines = theme_view_lines(&picker_app(), WIDE, TALL);
        let column = display_column(theme_row(&texts, "zeroth"), "Zeroth");
        let bubble = lines
            .iter()
            .find(|l| plain(l).contains("Rename the greeting"))
            .expect("the user bubble");
        assert_eq!(bubble.style.bg, None, "no line-wide ground: {bubble:?}");
        let user_bg = palette_of(Theme::Zeroth).user_bg;
        let mut at = 0;
        let mut grounded = 0;
        for span in &bubble.spans {
            if span.style.bg == Some(user_bg) {
                assert!(
                    at >= column,
                    "a grounded span left of the preview: {bubble:?}"
                );
                grounded += 1;
            } else if at < column {
                assert_eq!(span.style.bg, None, "the list row is unpainted: {span:?}");
            }
            at += cols(&span.content);
        }
        assert!(grounded > 0, "the bubble keeps its ground: {bubble:?}");
    }

    #[test]
    fn the_page_height_is_stable_across_selections() {
        // 每个主题的样例形状相同，计数器上的窗口同高，所以移动选择不得移动
        // 页框（/settings 的 always-emit 规则）——即使移到 ANSI 主题，它的
        // 单元格不带 RGB。
        for width in [WIDE, 80, NARROW] {
            let mut app = picker_app();
            let h0 = theme_view_lines(&app, width, TALL).len();
            for i in 1..Theme::ALL.len() {
                move_highlight(&mut app, i);
                assert_eq!(
                    theme_view_lines(&app, width, TALL).len(),
                    h0,
                    "selection {i} changed the page height at width {width}"
                );
            }
        }
    }

    #[test]
    fn the_side_by_side_page_is_the_shorter_one() {
        let app = picker_app();
        assert!(
            theme_view_lines(&app, WIDE, TALL).len() < theme_view_lines(&app, NARROW, TALL).len(),
            "laying the preview beside the list saves its rows"
        );
    }

    #[test]
    fn the_active_theme_wears_the_check_and_the_open_seats_on_it() {
        let mut app = with_session();
        app.set_theme(Theme::Nord);
        app.open_theme_picker();
        for width in [WIDE, NARROW] {
            let texts = page_text(&app, width);
            assert!(
                theme_row(&texts, "nord").contains('✓'),
                "nord carries the ✓: {texts:#?}"
            );
            // 窗口已把 `zeroth` 滚出顶部；它展示的行里只有 nord 带标记。
            assert_eq!(
                texts.iter().filter(|t| t.contains('✓')).count(),
                1,
                "only the active row is marked: {texts:#?}"
            );
            assert!(
                theme_row(&texts, "nord").starts_with("  → nord"),
                "the highlight seats on the active theme: {texts:#?}"
            );
        }
    }
}

mod pages {
    use super::*;

    #[test]
    fn an_unmatched_search_collapses_to_placeholder_and_hint() {
        let mut app = picker_app();
        app.menus.theme_picker.as_mut().expect("open").query = "zzz".to_string();
        for width in [WIDE, NARROW] {
            let texts: Vec<String> = page_text(&app, width)
                .iter()
                .map(|t| t.trim_end().to_string())
                .collect();
            let is_rule = |t: &str| !t.is_empty() && t.chars().all(|c| c == '─');
            assert_eq!(texts.len(), 10, "the collapsed page is 10 rows: {texts:#?}");
            assert!(is_rule(&texts[0]), "{texts:#?}");
            assert_eq!(texts[1], "  Select theme", "the header stays: {texts:#?}");
            assert_eq!(texts[3], "", "{texts:#?}");
            assert!(texts[4].contains('❯'), "the search line: {texts:#?}");
            assert_eq!(texts[5], "", "{texts:#?}");
            assert!(
                texts[6].contains("No matching themes"),
                "the placeholder: {texts:#?}"
            );
            assert_eq!(texts[7], "", "one gap under the placeholder: {texts:#?}");
            assert!(texts[8].contains("↑/↓ to navigate"), "the hint: {texts:#?}");
            assert!(is_rule(&texts[9]), "{texts:#?}");
        }
    }

    #[test]
    fn every_page_hugs_its_frame() {
        // 搜索行紧贴顶边，按键提示紧贴底边，无论搜索展示什么。
        let mut app = picker_app();
        for query in ["", "ca", "zzz"] {
            let picker = app.menus.theme_picker.as_mut().expect("open");
            picker.query = query.to_string();
            picker.selected = 0;
            assert_frame_hugs_content(
                &format!("the picker searching {query:?}"),
                &theme_view_lines(&app, 80, TALL),
            );
        }
    }

    #[test]
    fn no_page_ever_stacks_two_blank_rows() {
        let mut app = picker_app();
        for width in [WIDE, NARROW] {
            for query in ["", "ca", "nord", "zzz"] {
                let len = {
                    let picker = app.menus.theme_picker.as_mut().expect("open");
                    picker.query = query.to_string();
                    app.theme_rows().len().max(1)
                };
                for i in 0..len {
                    move_highlight(&mut app, i);
                    let texts: Vec<String> = page_text(&app, width)
                        .iter()
                        .map(|t| t.trim_end().to_string())
                        .collect();
                    for pair in texts.windows(2) {
                        assert!(
                            !(pair[0].is_empty() && pair[1].is_empty()),
                            "width {width} query {query:?} selection {i} stacked two blank rows: {texts:#?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn the_page_never_exceeds_the_width() {
        let mut app = picker_app();
        for width in [24u16, 40, 60, 70, 71, 72, 73, 80, 100, 120, 200] {
            for i in 0..Theme::ALL.len() {
                move_highlight(&mut app, i);
                for line in theme_view_lines(&app, width, TALL) {
                    assert!(
                        cols(&plain(&line)) <= width as usize,
                        "width {width} selection {i}: {:?} overflows",
                        plain(&line)
                    );
                }
            }
        }
    }

    #[test]
    fn the_height_is_the_line_count_clamped_to_the_terminal() {
        let app = picker_app();
        let lines = theme_view_lines(&app, 80, TALL).len() as u16;
        assert_eq!(theme_menu_rows(&app, 80, TALL), lines);
        assert_eq!(
            theme_picker_height(&app, 80, 200),
            Some(lines),
            "an idle app has no strip above the picker"
        );
        assert_eq!(
            theme_picker_height(&app, 80, 10),
            Some(9),
            "a short terminal gets the page that fits it — the compact one"
        );
    }

    #[test]
    fn a_short_terminal_keeps_the_theme_choices_on_screen() {
        // codex 的短面板规则：预览先让位，搜索行、三行主题与提示才能在整页
        // 放不下的地方保留——底部锚定以前只把预览留在屏上，却把主题名流进
        // 回滚缓冲。
        for width in [WIDE, NARROW] {
            let texts = page_text_at(&picker_app(), width, SHORT);
            assert!(texts.len() <= usize::from(SHORT), "fits: {texts:#?}");
            assert_eq!(
                texts[usize::from(THEME_SEARCH_ROW)].trim_end(),
                "  ❯",
                "the search line under the header: {texts:#?}"
            );
            assert!(
                theme_row(&texts, "zeroth").starts_with("  → zeroth"),
                "{texts:#?}"
            );
            assert_eq!(
                texts.iter().filter(|t| t.contains("●●●●●")).count(),
                3,
                "three theme rows: {texts:#?}"
            );
            assert!(
                texts.iter().any(|t| t.trim_start() == "↓ 8 more below"),
                "the rest named under them: {texts:#?}"
            );
            assert!(
                texts.iter().any(|t| t.contains("↑/↓ to navigate")),
                "the hint: {texts:#?}"
            );
            assert!(
                !texts.iter().any(|t| t.contains("Edit(greet.py)")),
                "no preview: {texts:#?}"
            );
            assert!(
                !texts.iter().any(|t| t.contains("Zeroth")),
                "no caption: {texts:#?}"
            );
        }
    }

    #[test]
    fn the_compact_page_is_codexs_short_picker() {
        // 横线、页头与其间隔、搜索行及其正下方的 `↑` 槽（codex 的搜索行
        // 盖着箭头）、三行、紧贴提示上方的 `↓` 槽、横线——两条横线旁都没有
        // 空行。两个槽始终在——那侧没藏东西时为空——所以每个选中下页面同高，
        // 空槽正是页面本该留的间隔。
        let texts = page_text_at(&picker_app(), NARROW, SHORT);
        let is_rule = |t: &str| !t.is_empty() && t.chars().all(|c| c == '─');
        assert_eq!(texts.len(), 12, "{texts:#?}");
        assert!(is_rule(&texts[0]), "{texts:#?}");
        assert_eq!(texts[1], "  Select theme", "the header stays: {texts:#?}");
        assert_eq!(texts[3], "", "{texts:#?}");
        assert_eq!(texts[4], "  ❯", "the search line: {texts:#?}");
        assert_eq!(texts[5], "", "nothing above the first row: {texts:#?}");
        assert!(texts[6].starts_with("  → zeroth"), "{texts:#?}");
        assert!(texts[7].starts_with("    macchiato"), "{texts:#?}");
        assert!(texts[8].starts_with("    frappe"), "{texts:#?}");
        assert_eq!(texts[9], "  ↓ 8 more below", "{texts:#?}");
        assert!(
            texts[10].starts_with("  ↑/↓ to navigate · Type to search"),
            "{texts:#?}"
        );
        assert!(is_rule(&texts[11]), "{texts:#?}");
        // 再矮一行，页头让位：搜索行紧贴横线。
        let texts = page_text_at(&picker_app(), NARROW, 11);
        assert_eq!(texts.len(), 9, "{texts:#?}");
        assert_eq!(texts[1], "  ❯", "the search line: {texts:#?}");
        assert_eq!(texts[2], "", "nothing above the first row: {texts:#?}");
        assert!(texts[3].starts_with("  → zeroth"), "{texts:#?}");
        assert_eq!(texts[6], "  ↓ 8 more below", "{texts:#?}");
        assert!(is_rule(&texts[8]), "{texts:#?}");
    }

    #[test]
    fn the_compact_window_keeps_the_selection_in_its_middle() {
        let mut app = picker_app();
        move_highlight(&mut app, 5); // dracula：两侧各一行，其余点名
        let middle = page_text_at(&app, NARROW, SHORT);
        assert_eq!(middle[5], "  ↑ 4 more above", "{middle:#?}");
        assert!(middle[6].starts_with("    onedark"), "{middle:#?}");
        assert!(middle[7].starts_with("  → dracula"), "{middle:#?}");
        assert!(middle[8].starts_with("    nord"), "{middle:#?}");
        assert_eq!(middle[9], "  ↓ 4 more below", "{middle:#?}");
        move_highlight(&mut app, Theme::ALL.len() - 1); // ansi：窗口钉在末尾
        let end = page_text_at(&app, NARROW, SHORT);
        assert_eq!(end[5], "  ↑ 8 more above", "{end:#?}");
        assert!(end[6].starts_with("    solarized"), "{end:#?}");
        assert!(end[7].starts_with("    monokai"), "{end:#?}");
        assert!(end[8].starts_with("  → ansi"), "{end:#?}");
        assert_eq!(end[9], "", "nothing below the last row: {end:#?}");
    }

    #[test]
    fn the_compact_page_holds_still_across_selections() {
        for width in [WIDE, NARROW] {
            let mut app = picker_app();
            let h0 = theme_view_lines(&app, width, SHORT).len();
            for i in 1..Theme::ALL.len() {
                move_highlight(&mut app, i);
                assert_eq!(
                    theme_view_lines(&app, width, SHORT).len(),
                    h0,
                    "selection {i} moved the compact frame at width {width}"
                );
            }
        }
    }

    #[test]
    fn the_whole_page_returns_once_it_fits() {
        // 紧凑页只给放不下整页的终端：整页自己的高度上它就是整页，矮一行
        // 就是紧凑页。
        let app = picker_app();
        let has_preview = |texts: &[String]| texts.iter().any(|t| t.contains("Edit(greet.py)"));
        for width in [WIDE, NARROW] {
            let whole = u16::try_from(theme_view_lines(&app, width, TALL).len()).expect("rows");
            assert!(
                has_preview(&page_text_at(&app, width, whole)),
                "width {width}: the whole page at its own height"
            );
            assert!(
                !has_preview(&page_text_at(&app, width, whole - 1)),
                "width {width}: compact one row short of it"
            );
        }
    }

    #[test]
    fn a_compact_page_fits_and_never_overflows_or_stacks_blanks() {
        let mut app = picker_app();
        for width in [24u16, 40, NARROW, WIDE] {
            for query in ["", "ca", "nord"] {
                let len = {
                    let picker = app.menus.theme_picker.as_mut().expect("open");
                    picker.query = query.to_string();
                    app.theme_rows().len()
                };
                for i in 0..len {
                    move_highlight(&mut app, i);
                    let texts = page_text_at(&app, width, SHORT);
                    assert!(
                        texts.len() <= usize::from(SHORT),
                        "width {width} query {query:?} selection {i} overflows the height: {texts:#?}"
                    );
                    for text in &texts {
                        assert!(
                            cols(text) <= usize::from(width),
                            "width {width} query {query:?} selection {i}: {text:?} overflows"
                        );
                    }
                    for pair in texts.windows(2) {
                        assert!(
                            !(pair[0].is_empty() && pair[1].is_empty()),
                            "width {width} query {query:?} selection {i} stacked two blank rows: {texts:#?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn the_cursor_sits_on_the_compact_pages_search_line() {
        use zeroth_model::input::{KeyCode, KeyEvent, KeyModifiers};
        let mut app = picker_app();
        for c in "ca".chars() {
            app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        let height = theme_picker_height(&app, NARROW, SHORT).expect("open");
        assert!(height <= SHORT, "the compact page fits the terminal");
        let area = Rect::new(0, SHORT - height, NARROW, height);
        let (x, y) = crate::ui::cursor_position(area, &app);
        assert_eq!(y, area.y + THEME_SEARCH_ROW, "on the search line");
        // 缩进（2）+ `❯ `（2）+ 两个字符的查询。
        assert_eq!(x, 2 + 2 + 2);
    }

    #[test]
    fn the_picker_never_flows_its_page() {
        // 紧凑页的存在就是为了让矮终端把页面留在屏上，底下的阶梯一路减到
        // 只剩搜索行：无论高度多少，上面的内容都不流进回滚缓冲。
        let app = picker_app();
        for width in [WIDE, NARROW] {
            for height in (1..=12).chain([SHORT, TALL]) {
                assert!(
                    crate::ui::view_flow(&app, width, height, 1000).is_none(),
                    "width {width}: a rung fits {height} rows"
                );
            }
        }
    }

    #[test]
    fn the_picker_renders_the_page_its_height_reserves() {
        // 12 行终端上选择器预留紧凑页的行，绘制恰好填满：搜索行、主题名、
        // 提示与底边都在屏上。
        let app = picker_app();
        let height = theme_picker_height(&app, 80, 12).expect("open");
        let area = Rect::new(0, 0, 80, height);
        let mut buf = Buffer::empty(area);
        render_theme_picker(area, &mut buf, &app);
        let rows: Vec<String> = (0..height).map(|y| row(&buf, y, 80)).collect();
        let last = rows.last().expect("rows");
        assert!(
            last.trim().chars().all(|c| c == '─') && !last.trim().is_empty(),
            "the closing rule sits on the last row: {rows:#?}"
        );
        assert!(
            rows.iter().any(|r| r.trim() == "❯"),
            "the search line: {rows:#?}"
        );
        assert!(
            rows.iter().any(|r| r.contains("→ zeroth")),
            "the theme names: {rows:#?}"
        );
        assert!(
            rows.iter().any(|r| r.contains("↑/↓ to navigate")),
            "the hint: {rows:#?}"
        );
    }

    #[test]
    fn an_area_shorter_than_the_compact_page_paints_a_rung_whole() {
        // 比紧凑页还矮的区域曾被画成它的尾巴，搜索行流走；现在得到更小的
        // 阶梯并整段绘制：搜索行开启，高亮主题与它两侧的行居中，提示与底边
        // 收尾。
        let app = picker_app();
        let area = Rect::new(0, 0, 80, 6);
        let mut buf = Buffer::empty(area);
        render_theme_picker(area, &mut buf, &app);
        let rows: Vec<String> = (0..6)
            .map(|y| row(&buf, y, 80).trim_end().to_string())
            .collect();
        assert_eq!(rows[0], "  ❯", "the search line opens it: {rows:#?}");
        assert!(rows[1].starts_with("  → zeroth"), "{rows:#?}");
        assert!(rows[3].starts_with("    frappe"), "{rows:#?}");
        assert!(rows[4].contains("↑/↓ to navigate"), "the hint: {rows:#?}");
        assert!(
            rows[5].chars().all(|c| c == '─') && !rows[5].is_empty(),
            "the closing rule sits on the last row: {rows:#?}"
        );
    }

    #[test]
    fn a_tiny_terminal_keeps_the_search_line_and_the_highlight() {
        // 上报的画面：七行上紧凑页的顶部流进回滚缓冲——搜索行、光标被夹到
        // `onedark`——六行时连高亮主题也没了。页面改为逐行丢弃可选项，搜索行
        // 永不消失。
        let mut app = picker_app();
        move_highlight(&mut app, 5);
        for width in [WIDE, NARROW] {
            assert_sheds_to_its_search_line(
                |height| page_text_at(&app, width, height),
                "",
                "→ dracula",
                "↑/↓ to navigate",
            );
            for height in 1..=10 {
                assert_caret_on_search_line(&app, &page_text_at(&app, width, height), width, "");
            }
        }
    }

    #[test]
    fn on_seven_rows_the_search_line_sits_under_the_top_rule() {
        // 上报的七行：搜索行、高亮主题两侧的三行主题与提示，由两条横线
        // 框住——页框不给任何一侧补白，七行恰好容下全部。
        let mut app = picker_app();
        move_highlight(&mut app, 5);
        let texts = page_text_at(&app, WIDE, 7);
        let is_rule = |t: &str| !t.is_empty() && t.chars().all(|c| c == '─');
        assert_eq!(texts.len(), 7, "{texts:#?}");
        assert!(is_rule(&texts[0]), "{texts:#?}");
        assert_eq!(texts[1], "  ❯", "{texts:#?}");
        assert!(texts[2].starts_with("    onedark"), "{texts:#?}");
        assert!(texts[3].starts_with("  → dracula"), "{texts:#?}");
        assert!(texts[4].starts_with("    nord"), "{texts:#?}");
        assert!(texts[5].contains("↑/↓ to navigate"), "{texts:#?}");
        assert!(is_rule(&texts[6]), "{texts:#?}");
    }

    #[test]
    fn a_tiny_terminal_keeps_what_was_typed_over_no_match() {
        let mut app = picker_app();
        app.menus.theme_picker.as_mut().expect("open").query = "zzz".to_string();
        assert_sheds_to_its_search_line(
            |height| page_text_at(&app, WIDE, height),
            "zzz",
            THEME_NO_MATCH_TEXT,
            "↑/↓ to navigate",
        );
        for height in 1..=10 {
            assert_caret_on_search_line(&app, &page_text_at(&app, WIDE, height), WIDE, "zzz");
        }
    }
}

const THEME_NO_MATCH_TEXT: &str = "No matching themes";
