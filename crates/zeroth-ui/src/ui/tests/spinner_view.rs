//! 内联 `/spinner` 选择器视图的测试（`docs/ui/spinner.md`）。

use super::*;
use crate::ui::palette::palette_of;
use crate::ui::spinner_view::{spinner_menu_rows, spinner_view_lines};
use crate::ui::wrap::cols;
use zeroth_app::app::{Spinner, Theme, VERB_ROTATION};

/// 标准终端：宽到足以显示并排页。
const WIDE: u16 = 80;
/// 过窄的终端：预览堆叠在列表下方。
const NARROW: u16 = 60;
/// 足够高的终端：在以上任意宽度下都放得下整页。
const TALL: u16 = 200;

/// 带会话信息且选择器已打开的 App（普通形态）。
fn open_ui() -> App {
    let mut subject = with_session();
    subject.open_spinner_picker();
    subject
}

fn rendered(subject: &App, width: u16) -> Vec<String> {
    sheet_at(subject, width, TALL)
}

/// `height` 行终端上的页面，转成去掉尾空白的纯文本行。
fn sheet_at(subject: &App, width: u16, height: u16) -> Vec<String> {
    spinner_view_lines(subject, width, height)
        .iter()
        .map(|l| plain(l).trim_end().to_string())
        .collect()
}

fn highlight_row(subject: &mut App, i: usize) {
    subject
        .menus
        .spinner_picker
        .as_mut()
        .expect("open")
        .selected = i;
}

/// `text` 是否为 `name` 的列表行：越过缩进与 `→` 标记后以该名字开头
/// （仅仅提到同一个词的说明或预览行不算）。
fn is_row_for(flat_text: &str, name: &str) -> bool {
    let t = flat_text.trim_start();
    let t = t.strip_prefix("→ ").unwrap_or(t);
    t.starts_with(name) && t[name.len()..].chars().next().is_none_or(|c| c == ' ')
}

/// `name` 在页面中的行下标。
fn entry_index(rendered: &[String], name: &str) -> usize {
    rendered
        .iter()
        .position(|t| is_row_for(t, name))
        .unwrap_or_else(|| panic!("no row for {name}: {rendered:#?}"))
}

/// `name` 在页面中的那一行。
fn entry_for<'a>(rendered: &'a [String], name: &str) -> &'a String {
    &rendered[entry_index(rendered, name)]
}

/// `needle` 在 `text` 中起始的显示列。
fn column_of(flat_text: &str, needle: &str) -> usize {
    let at = flat_text
        .find(needle)
        .unwrap_or_else(|| panic!("{needle:?} not in {flat_text:?}"));
    cols(&flat_text[..at])
}

/// 承载示例状态行的行。
fn sample(rendered: &[String]) -> &String {
    rendered
        .iter()
        .find(|t| t.contains("Working…"))
        .unwrap_or_else(|| panic!("no preview line: {rendered:?}"))
}

/// `width` 下预览是否**并排**在列表旁：示例状态行与某个样式的行同行。
fn sits_beside(subject: &App, width: u16) -> bool {
    rendered(subject, width)
        .iter()
        .any(|t| Spinner::ALL.iter().any(|s| is_row_for(t, s.name())) && t.contains("Working…"))
}

/// 命名 `name` 的列表行中，状态字形起始的显示列。
fn glyph_column(rendered: &[String], name: &str) -> usize {
    let row = entry_for(rendered, name);
    let after = row.find(name).expect("the name") + name.len();
    let glyph = row[after..].trim_start();
    cols(row) - cols(glyph)
}

#[test]
fn the_page_is_titled_and_its_five_rows_wear_the_pickers_arrow() {
    // 标题下压一行说明 spinner 是什么的暗色文字，空行、搜索行、空行，
    // 随后是围绕高亮样式的五个样式——高亮行的 `→` 位于页面上唯一的 `❯`
    // 之下——再下面是计数。
    for width in [WIDE, NARROW] {
        let painted = spinner_view_lines(&open_ui(), width, TALL);
        let rendered: Vec<String> = painted
            .iter()
            .map(|line| plain(line).trim_end().to_string())
            .collect();
        assert_eq!(rendered[1], "  Select spinner", "{rendered:#?}");
        assert!(wears_the_title_dress(&painted[1]), "{:?}", painted[1]);
        assert!(
            rendered[2].starts_with("  The status line's animation"),
            "{rendered:#?}"
        );
        let search = rendered
            .iter()
            .position(|t| t == "  ❯")
            .expect("the search line");
        assert_eq!(rendered[search + 1], "", "a gap under it: {rendered:#?}");
        let first = search + 2;
        assert!(rendered[first].starts_with("    comet "), "{rendered:#?}");
        assert!(
            rendered[first + 1].starts_with("  → gravity "),
            "{rendered:#?}"
        );
        assert!(
            rendered[first + 4].starts_with("    dots "),
            "{rendered:#?}"
        );
        assert!(
            rendered[first + 5].starts_with(&format!("    (2/{})", Spinner::ALL.len())),
            "the counter closes the five rows: {rendered:#?}"
        );
        assert_eq!(
            rendered.iter().filter(|t| t.contains('❯')).count(),
            1,
            "one ❯, the search prompt's: {rendered:#?}"
        );
    }
}

#[test]
fn closed_builds_nothing() {
    assert!(spinner_view_lines(&with_session(), 80, TALL).is_empty());
    assert_eq!(spinner_picker_height(&with_session(), 80, 200), None);
}

#[test]
fn the_page_is_framed_with_search_rows_preview_and_hint() {
    for width in [WIDE, NARROW] {
        let rendered = rendered(&open_ui(), width);
        let is_frame_line = |t: &String| !t.trim().is_empty() && t.trim().chars().all(|c| c == '─');
        assert!(
            is_frame_line(rendered.first().expect("a top rule")),
            "top rule"
        );
        assert!(
            is_frame_line(rendered.last().expect("a bottom rule")),
            "bottom rule"
        );
        assert_eq!(
            rendered[1], "  Select spinner",
            "the title sits straight under the top rule: {rendered:#?}"
        );
        assert_eq!(
            rendered[4], "  ❯",
            "the ❯ search line under the header: {rendered:#?}"
        );
        for spinner in Spinner::ALL.iter().take(5) {
            entry_for(&rendered, spinner.name());
        }
        assert!(
            entry_for(&rendered, "gravity").starts_with("  → gravity"),
            "the open seats the marker on gravity, the default: {rendered:#?}"
        );
        let title = rendered
            .iter()
            .position(|t| t.contains("Gravity"))
            .expect("the highlighted style's name captions the preview");
        assert!(
            rendered[title + 1].contains(Spinner::Gravity.description()),
            "its description on the row under it: {rendered:#?}"
        );
        // 实时预览：把高亮样式（默认重力）渲染成完整状态行，复用状态行
        // 自己的渲染器。
        assert!(
            sample(&rendered).contains("⣤⣀⣀⣀⣀⣀⣀⣀ Working… (0s · esc to interrupt)"),
            "the sample status line wears the gravity track: {rendered:#?}"
        );
        assert!(
            rendered
                .iter()
                .any(|t| t.trim().starts_with("↑/↓ to navigate · Type to search")),
            "the key hint leads with navigation: {rendered:#?}"
        );
        assert!(
            rendered.iter().any(|t| t.contains("(2/9)")),
            "the (n/total) counter says where the window stands: {rendered:#?}"
        );
    }
}

#[test]
fn rows_wear_the_pickers_marker_and_indent() {
    // 选择器家族的形状，与 /theme 一致：选中行由缩进、强调色 `→` 与加粗
    // 名称组成；其余行用等宽空白占住标记位，名称因此齐平。
    let mut subject = open_ui();
    highlight_row(&mut subject, 4); // dots
    for width in [WIDE, NARROW] {
        let painted = spinner_view_lines(&subject, width, TALL);
        let rendered: Vec<String> = painted.iter().map(plain).collect();
        assert!(
            entry_for(&rendered, "dots").starts_with("  → dots"),
            "{rendered:#?}"
        );
        for name in ["wave", "sparkle", "blocks", "pulse"] {
            assert!(
                entry_for(&rendered, name).starts_with(&format!("    {name}")),
                "{name} is indented under the marker: {rendered:#?}"
            );
        }
        let row = &painted[entry_index(&rendered, "dots")];
        let marker = row
            .spans
            .iter()
            .find(|s| s.content == "→ ")
            .expect("the marker span");
        assert_eq!(
            marker.style.fg,
            Some(palette_of(Theme::Zeroth).accent),
            "the marker wears the active accent"
        );
        let name = row
            .spans
            .iter()
            .find(|s| s.content == "dots")
            .expect("the name span");
        assert!(name.style.add_modifier.contains(Modifier::BOLD), "{name:?}");
    }
}

#[test]
fn every_row_carries_its_own_live_glyph() {
    // 列表是实时目录：每行都按共享帧时钟绘制自己的样式，样式可一眼比较。
    // 窗口只显示五行，因此逐个高亮把每行带进视野。
    for width in [WIDE, NARROW] {
        let mut subject = open_ui();
        let mut row_of = |name: &str| {
            let at = Spinner::ALL
                .iter()
                .position(|spinner| spinner.name() == name)
                .expect("a style");
            highlight_row(&mut subject, at);
            entry_for(&rendered(&subject, width), name).clone()
        };
        let comet = row_of("comet");
        assert!(comet.contains("(●•·   )"), "{comet:?}");
        // 开场时的两条盲文轨道：左墙贴地的球，以及波浪的八个双点格。
        let gravity = row_of("gravity");
        assert!(gravity.contains("⣤⣀⣀⣀⣀⣀⣀⣀"), "{gravity:?}");
        let is_braille = |c: char| ('\u{2800}'..='\u{28FF}').contains(&c);
        let wave = row_of("wave");
        assert_eq!(
            wave.chars().filter(|&c| is_braille(c)).count(),
            8,
            "the wave is eight braille cells: {wave:?}"
        );
        for (name, glyph) in [
            ("dots", '⠋'),
            ("blocks", '▙'),
            ("pulse", '●'),
            ("bars", '▁'),
            ("line", '|'),
        ] {
            let row = row_of(name);
            assert!(row.contains(glyph), "{name}: {row:?}");
        }
    }
}

#[test]
fn a_wide_terminal_lays_the_preview_beside_the_list() {
    // codex 式并排选择器，与 /theme 一致：左列列表，右列是高亮样式的
    // 说明与示例状态行，所有预览行从同一列开始。
    let rendered = rendered(&open_ui(), WIDE);
    let comet = entry_for(&rendered, "comet");
    assert!(
        comet.contains("Gravity"),
        "the caption's title sits beside the first row: {rendered:#?}"
    );
    let column = column_of(comet, "Gravity");
    for (row, piece) in [
        ("gravity", Spinner::Gravity.description()),
        ("sparkle", "⣤⣀⣀⣀⣀⣀⣀⣀ Working… (0s · esc to interrupt)"),
    ] {
        let flat_text = entry_for(&rendered, row);
        assert!(
            flat_text.contains(piece),
            "{piece:?} beside {row}: {rendered:#?}"
        );
        assert_eq!(
            column_of(flat_text, piece),
            column,
            "{piece:?} on the preview column: {rendered:#?}"
        );
    }
    let wave = entry_for(&rendered, "wave");
    assert_eq!(
        cols(wave),
        glyph_column(&rendered, "wave") + 8,
        "a gap between the caption and the sample: {rendered:#?}"
    );
}

#[test]
fn a_narrow_terminal_stacks_the_preview_under_the_list() {
    let subject = open_ui();
    assert!(sits_beside(&subject, WIDE), "a standard terminal");
    assert!(!sits_beside(&subject, NARROW), "a narrow one stacks");
    // 堆叠时预览隔一个空行挂在列表下方、缩进两列：说明、空行、示例状态行。
    let rendered = rendered(&subject, NARROW);
    let caption = rendered
        .iter()
        .position(|t| t.trim_start() == "Gravity")
        .unwrap_or_else(|| panic!("the caption: {rendered:#?}"));
    assert_eq!(rendered[caption], "  Gravity", "{rendered:#?}");
    assert_eq!(
        rendered[caption + 1],
        format!("  {}", Spinner::Gravity.description()),
        "{rendered:#?}"
    );
    assert_eq!(
        rendered[caption - 1],
        "",
        "a gap over the caption: {rendered:#?}"
    );
    assert_eq!(
        rendered[caption - 2],
        "    (2/9)",
        "the list's counter just above the gap: {rendered:#?}"
    );
    assert_eq!(
        rendered[caption + 2],
        "",
        "a gap over the sample: {rendered:#?}"
    );
    assert_eq!(
        rendered[caption + 3],
        "  ⣤⣀⣀⣀⣀⣀⣀⣀ Working… (0s · esc to interrupt)",
        "{rendered:#?}"
    );
}

#[test]
fn the_layout_switches_once_and_beside_the_list_the_sample_reads_whole() {
    // 只有一个断点：达到它的宽度一律并排，低于它一律堆叠。断点处示例
    // 状态行仍能完整读出，并排页因此无论在哪布局都保持同一形状。
    let subject = open_ui();
    let switch = (20u16..400)
        .find(|&w| sits_beside(&subject, w))
        .expect("some width lays the preview beside the list");
    assert!(switch <= WIDE, "a standard terminal gets it: {switch}");
    for width in 20u16..switch {
        assert!(
            !sits_beside(&subject, width),
            "width {width} is under the switch"
        );
    }
    let tall = spinner_view_lines(&subject, 400, TALL).len();
    for width in switch..400 {
        assert!(
            sits_beside(&subject, width),
            "width {width} is past the switch"
        );
        assert_eq!(
            spinner_view_lines(&subject, width, TALL).len(),
            tall,
            "width {width} changed the side-by-side page's height"
        );
    }
    assert!(
        sample(&rendered(&subject, switch)).contains("Working… (0s · esc to interrupt)"),
        "the sample reads whole at {switch}"
    );
}

#[test]
fn the_preview_column_holds_still_as_the_list_moves_and_filters() {
    // 列表列宽按整个目录计算，↑/↓ 与搜索都不会让预览左右移动。
    let mut subject = open_ui();
    let column_of = |subject: &App| {
        let rendered = rendered(subject, WIDE);
        let spinner = subject.highlighted_spinner().expect("a highlight");
        let description = spinner.description();
        let row = rendered
            .iter()
            .find(|t| t.contains(description))
            .unwrap_or_else(|| panic!("the {spinner:?} caption: {rendered:#?}"));
        column_of(row, description)
    };
    let home = column_of(&subject);
    for i in 0..Spinner::ALL.len() {
        highlight_row(&mut subject, i);
        assert_eq!(column_of(&subject), home, "selection {i} moved the preview");
    }
    for query in ["co", "braille", "track", "a"] {
        let picker = subject.menus.spinner_picker.as_mut().expect("open");
        picker.query = query.to_string();
        picker.selected = 0;
        assert_eq!(
            column_of(&subject),
            home,
            "query {query:?} moved the preview"
        );
    }
}

#[test]
fn the_glyph_column_holds_still_as_a_search_narrows_the_list() {
    // 名称列同样按整个目录定宽，无论搜索留下哪些行，实时 spinner 都停在
    // 同一列。
    let mut subject = open_ui();
    let home = glyph_column(&rendered(&subject, WIDE), "dots");
    // （绝不只匹配裸名字：搜索行 `❯ dots` 会被误认成它的列表行。）
    for query in ["dot", "braille", "classic"] {
        let picker = subject.menus.spinner_picker.as_mut().expect("open");
        picker.query = query.to_string();
        picker.selected = 0;
        assert_eq!(
            glyph_column(&rendered(&subject, WIDE), "dots"),
            home,
            "query {query:?} moved the glyphs"
        );
    }
}

#[test]
fn the_caption_is_a_bold_title_over_a_dim_description() {
    // /theme 式说明：高亮样式名作加粗标题，其下用外框的暗色写描述。
    let mut subject = open_ui();
    highlight_row(&mut subject, 6); // pulse
    for width in [WIDE, NARROW] {
        let painted = spinner_view_lines(&subject, width, TALL);
        let at = painted
            .iter()
            .position(|l| l.spans.iter().any(|s| s.content == "Pulse"))
            .expect("the title row");
        let title = painted[at]
            .spans
            .iter()
            .find(|s| s.content == "Pulse")
            .expect("the title span");
        assert!(
            title.style.add_modifier.contains(Modifier::BOLD),
            "{title:?}"
        );
        let blurb = painted[at + 1]
            .spans
            .iter()
            .find(|s| s.content.contains(Spinner::Pulse.description()))
            .unwrap_or_else(|| panic!("the description span: {:?}", painted[at + 1]));
        assert!(
            !blurb.style.add_modifier.contains(Modifier::BOLD),
            "{blurb:?}"
        );
        assert_eq!(
            blurb.style.fg,
            Some(palette_of(Theme::Zeroth).dim),
            "the description is the frame's dim"
        );
    }
}

#[test]
fn a_standard_terminal_shows_every_caption_whole() {
    // 80 列终端并排时，预览列是标准终端下最窄的宽度；每个样式的描述仍须
    // 完整可读——默认样式尤其如此。
    let mut subject = open_ui();
    for (i, spinner) in Spinner::ALL.iter().enumerate() {
        highlight_row(&mut subject, i);
        let rendered = rendered(&subject, WIDE);
        assert!(
            rendered.iter().any(|t| t.contains(spinner.description())),
            "{spinner:?}'s caption: {rendered:#?}"
        );
        assert!(
            !rendered
                .iter()
                .any(|t| t.contains('…') && !t.contains("Working…")),
            "nothing on the page is cut: {rendered:#?}"
        );
    }
}

#[test]
fn the_preview_walks_the_verbs_like_a_first_turn() {
    // 示例是第一回合的行，因此会像真实回合那样随时钟切到下一个动词
    // （docs/ui/status-indicator.md）——浏览半分钟就能看到长回合的样子。
    let mut subject = open_ui();
    subject.set_pulse(VERB_ROTATION + Duration::from_millis(120));
    let rendered = rendered(&subject, 80);
    assert!(
        rendered.iter().any(|t| t.contains("Generating… (30s ·")),
        "the preview moved on to the second verb: {rendered:?}"
    );
}

#[test]
fn the_rows_and_the_preview_tick_with_the_frame_clock() {
    let mut subject = open_ui();
    subject.set_pulse(Duration::from_millis(3_120)); // 3.12 s after the open
    for width in [WIDE, NARROW] {
        let rendered = rendered(&subject, width);
        assert!(
            entry_for(&rendered, "sparkle").contains('✻'),
            "sparkle 26 frames on (3120 / 120 = 26 ≡ 6 mod 10): {rendered:?}"
        );
        assert!(
            entry_for(&rendered, "comet").contains("( ●•·  )"),
            "the comet 39 frames on (3120 / 80 = 39 ≡ 9 mod 10): {rendered:?}"
        );
        let sample = sample(&rendered);
        assert!(
            sample.contains("Working… (3s ·"),
            "the preview's seconds count from the open: {sample:?}"
        );
        // 预览与其自身列表行使用同一帧的高亮样式——从那一行读取而不是写死，
        // 钉住的是两者的配对，而不是轨道的 3.12 秒帧。
        let track: String = entry_for(&rendered, "gravity")
            .chars()
            .filter(|&c| ('\u{2800}'..='\u{28FF}').contains(&c))
            .collect();
        assert_eq!(
            track.chars().count(),
            8,
            "the gravity row's track: {rendered:?}"
        );
        assert!(
            sample.contains(&format!("{track} Working…")),
            "the preview's ball is on the same frame as its row ({track:?}): {sample:?}"
        );
    }
}

#[test]
fn the_preview_follows_the_selection() {
    let mut subject = open_ui();
    highlight_row(&mut subject, 4); // dots
    for width in [WIDE, NARROW] {
        let rendered = rendered(&subject, width);
        let sample = sample(&rendered);
        assert!(
            sample.contains("⠋ Working…"),
            "the dots style previews: {sample:?}"
        );
        assert!(
            rendered
                .iter()
                .any(|t| t.contains(Spinner::Dots.description())),
            "…with its description: {rendered:?}"
        );
        assert!(
            !rendered
                .iter()
                .any(|t| t.contains(Spinner::Gravity.description())),
            "the default's description left with the selection: {rendered:?}"
        );
    }
}

#[test]
fn the_page_height_is_stable_across_selections_and_ticks() {
    // 各样式宽度不同（彗星占八格，其余一格），但高度必须相同：移动选中或
    // 推进时钟都不能让外框移动（/settings 的恒定输出规则），无论并排还是
    // 堆叠。
    let mut subject = open_ui();
    for width in [WIDE, NARROW] {
        highlight_row(&mut subject, 0);
        let h0 = spinner_view_lines(&subject, width, TALL).len();
        for i in 1..Spinner::ALL.len() {
            highlight_row(&mut subject, i);
            assert_eq!(
                spinner_view_lines(&subject, width, TALL).len(),
                h0,
                "width {width}: selection {i} changed the page height"
            );
        }
        for ms in [40u64, 333, 999, 12_345] {
            subject.set_pulse(Duration::from_millis(ms));
            assert_eq!(
                spinner_view_lines(&subject, width, TALL).len(),
                h0,
                "width {width}: the clock at {ms} ms changed the page height"
            );
        }
    }
}

#[test]
fn the_active_style_wears_the_check_and_the_open_seats_on_it() {
    let mut subject = with_session();
    subject.set_spinner(Spinner::Blocks);
    subject.open_spinner_picker();
    for width in [WIDE, NARROW] {
        let rendered = rendered(&subject, width);
        assert!(
            entry_for(&rendered, "blocks").contains('✓'),
            "blocks carries the ✓: {rendered:?}"
        );
        assert_eq!(
            rendered.iter().filter(|t| t.contains('✓')).count(),
            1,
            "only the active row is marked: {rendered:?}"
        );
        assert!(
            entry_for(&rendered, "blocks").starts_with("  → blocks"),
            "the highlight seats on the active style: {rendered:?}"
        );
    }
}

#[test]
fn an_unmatched_search_collapses_to_placeholder_and_hint() {
    // 无匹配时既无列表、说明，也无预览——页面于是收成两个空行之间的
    // 占位符，而不是一整片空行（/mascot 选择器沿用 /model 的规则）。
    let mut subject = open_ui();
    subject.menus.spinner_picker.as_mut().expect("open").query = "zzz".to_string();
    let rendered = rendered(&subject, 80);
    let is_frame_line = |t: &str| !t.is_empty() && t.chars().all(|c| c == '─');
    assert_eq!(
        rendered.len(),
        10,
        "the collapsed page is 10 rows: {rendered:?}"
    );
    assert!(is_frame_line(&rendered[0]), "{rendered:?}");
    assert_eq!(
        rendered[1], "  Select spinner",
        "the header stays: {rendered:?}"
    );
    assert_eq!(rendered[3], "", "{rendered:?}");
    assert!(rendered[4].contains('❯'), "the search line: {rendered:?}");
    assert_eq!(rendered[5], "", "{rendered:?}");
    assert!(
        rendered[6].contains("No matching spinners"),
        "the placeholder: {rendered:?}"
    );
    assert_eq!(
        rendered[7], "",
        "one gap under the placeholder: {rendered:?}"
    );
    assert!(
        rendered[8].contains("Type to search"),
        "the hint: {rendered:?}"
    );
    assert!(is_frame_line(&rendered[9]), "{rendered:?}");
}

#[test]
fn every_page_hugs_its_frame() {
    // 搜索行紧贴上框线，按键提示紧贴下框线，无论搜索显示了什么。
    let mut subject = open_ui();
    for width in [WIDE, NARROW] {
        for query in ["", "co", "zzz"] {
            let picker = subject.menus.spinner_picker.as_mut().expect("open");
            picker.query = query.to_string();
            picker.selected = 0;
            assert_frame_hugs_content(
                &format!("the picker at {width} searching {query:?}"),
                &spinner_view_lines(&subject, width, TALL),
            );
        }
    }
}

#[test]
fn no_page_ever_stacks_two_blank_rows() {
    let mut subject = open_ui();
    for width in [WIDE, NARROW] {
        for query in ["", "co", "zzz"] {
            let picker = subject.menus.spinner_picker.as_mut().expect("open");
            picker.query = query.to_string();
            picker.selected = 0;
            let rendered = rendered(&subject, width);
            for pair in rendered.windows(2) {
                assert!(
                    !(pair[0].is_empty() && pair[1].is_empty()),
                    "width {width} query {query:?} stacked two blank rows: {rendered:#?}"
                );
            }
        }
    }
}

#[test]
fn the_page_never_exceeds_the_width() {
    let mut subject = open_ui();
    for width in [24u16, 40, 60, 71, 72, 80, 120] {
        for i in 0..Spinner::ALL.len() {
            highlight_row(&mut subject, i);
            for line in spinner_view_lines(&subject, width, TALL) {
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
fn height_is_the_line_count_clamped_to_the_terminal() {
    let subject = open_ui();
    let painted = spinner_view_lines(&subject, 80, TALL).len() as u16;
    assert_eq!(spinner_menu_rows(&subject, 80, TALL), painted);
    assert_eq!(
        spinner_picker_height(&subject, 80, 200),
        Some(painted),
        "an idle app has no strip above the picker"
    );
    assert_eq!(
        spinner_picker_height(&subject, 80, 10),
        Some(9),
        "a short terminal gets the page that fits it — the compact one"
    );
}

#[test]
fn the_picker_never_flows_its_page() {
    let subject = open_ui();
    for width in [WIDE, NARROW] {
        for height in (1..=21).chain([TALL]) {
            assert!(
                crate::ui::view_flow(&subject, width, height, 1000).is_none(),
                "{width}x{height}: a rung fits"
            );
        }
    }
}

#[test]
fn a_tick_never_churns_the_page() {
    // 页面按 32 毫秒节奏动画。若页面会流动，就得按选中而非按行签名，避免
    // 某一帧整屏重建（现在仍如此——`FlowSign::Frozen`）；而档位让这个问题
    // 不存在：页面在任何高度都放得下，且一 tick 内高度不变。
    let mut subject = open_ui();
    for height in (1..=21).chain([TALL]) {
        let before = sheet_at(&subject, 80, height).len();
        subject.set_pulse(Duration::from_millis(480));
        assert_eq!(
            sheet_at(&subject, 80, height).len(),
            before,
            "{height} rows"
        );
        assert!(
            crate::ui::view_flow(&subject, 80, height, 1000).is_none(),
            "{height} rows"
        );
    }
}

// --- 紧凑页：矮终端也要把选项留在屏上 ---

fn is_frame_line(flat_text: &str) -> bool {
    !flat_text.is_empty() && flat_text.chars().all(|c| c == '─')
}

#[test]
fn a_short_terminal_keeps_the_spinner_choices_on_screen() {
    // 整页并排十五行、堆叠二十行；终端更矮时预览让位，页头、搜索行、
    // 溢出槽之间的三个样式与提示留在屏上（若整页贴底，则会保住预览，反而
    // 让搜索行与高亮样式流走）。
    let subject = open_ui();
    assert_eq!(sheet_at(&subject, WIDE, TALL).len(), 15, "beside the list");
    assert_eq!(sheet_at(&subject, NARROW, TALL).len(), 20, "stacked");
    for width in [WIDE, NARROW] {
        let rendered = sheet_at(&subject, width, 12);
        assert_eq!(rendered.len(), 12, "the compact page: {rendered:#?}");
        assert!(is_frame_line(&rendered[0]), "{rendered:#?}");
        assert_eq!(rendered[1], "  Select spinner", "the header: {rendered:#?}");
        assert_eq!(rendered[4], "  ❯", "the search line: {rendered:#?}");
        assert_eq!(rendered[5], "", "nothing above comet: {rendered:#?}");
        assert!(rendered[6].starts_with("    comet"), "{rendered:#?}");
        assert!(
            rendered[7].starts_with("  → gravity"),
            "the open seats on it: {rendered:#?}"
        );
        assert!(rendered[8].starts_with("    wave"), "{rendered:#?}");
        assert_eq!(rendered[9], "  ↓ 6 more below", "{rendered:#?}");
        assert!(rendered[10].contains("Enter to choose"), "{rendered:#?}");
        assert!(is_frame_line(&rendered[11]), "{rendered:#?}");
        assert!(
            !rendered.iter().any(|t| t.contains("Working")),
            "no preview: {rendered:#?}"
        );
        assert!(
            !rendered.iter().any(|t| t.contains("Gravity")),
            "no caption: {rendered:#?}"
        );
    }
}

#[test]
fn the_compact_spinner_window_rides_the_selection_and_holds_still() {
    // 字形列按整个目录定宽，视图内三行变化时它也纹丝不动。
    let mut subject = open_ui();
    let col = glyph_column(&sheet_at(&subject, 80, 12), "gravity");
    for i in 0..Spinner::ALL.len() {
        highlight_row(&mut subject, i);
        let rendered = sheet_at(&subject, 80, 12);
        assert_eq!(rendered.len(), 12, "selection {i} moved the frame");
        let name = Spinner::ALL[i].name();
        assert_eq!(
            glyph_column(&rendered, name),
            col,
            "selection {i} moved the glyphs: {rendered:#?}"
        );
    }
    highlight_row(&mut subject, 5); // blocks
    let rendered = sheet_at(&subject, 80, 12);
    assert_eq!(rendered[5], "  ↑ 4 more above", "{rendered:#?}");
    assert!(rendered[7].starts_with("  → blocks"), "{rendered:#?}");
    assert_eq!(rendered[9], "  ↓ 2 more below", "{rendered:#?}");
}

#[test]
fn the_whole_spinner_page_returns_once_it_fits() {
    let subject = open_ui();
    let has_preview = |rendered: &[String]| rendered.iter().any(|t| t.contains("Working"));
    for width in [WIDE, NARROW] {
        let whole = u16::try_from(sheet_at(&subject, width, TALL).len()).expect("rows");
        assert!(
            has_preview(&sheet_at(&subject, width, whole)),
            "{width}: whole at its own height"
        );
        assert!(
            !has_preview(&sheet_at(&subject, width, whole - 1)),
            "{width}: compact a row short"
        );
    }
}

#[test]
fn the_cursor_sits_on_the_compact_spinner_search_line() {
    // 12 行时紧凑页保留页头，11 行时页头已让位。
    let subject = open_ui();
    for (rows, search, sheet) in [(12, 4, 12), (11, SEARCH_ROW, 9)] {
        let height = spinner_picker_height(&subject, 80, rows).expect("open");
        assert_eq!(height, sheet, "the compact page");
        let viewport = Rect::new(0, 1, 80, height);
        let (_, y) = crate::ui::cursor_position(viewport, &subject);
        assert_eq!(y, 1 + search, "{rows} rows: on the search line");
        assert!(
            crate::ui::view_flow(&subject, 80, rows, 1000).is_none(),
            "nothing flows"
        );
    }
}

// --- 比紧凑页更矮的终端仍保留搜索行 ---

#[test]
fn a_tiny_terminal_keeps_the_spinner_search_line() {
    let subject = open_ui();
    for width in [WIDE, NARROW] {
        assert_sheds_to_its_search_line(
            |height| sheet_at(&subject, width, height),
            "",
            "→ gravity",
            "Enter to choose",
        );
        for height in 1..=10 {
            assert_caret_on_search_line(&subject, &sheet_at(&subject, width, height), width, "");
        }
    }
    let mut subject = open_ui();
    subject.menus.spinner_picker.as_mut().expect("open").query = "zzz".to_string();
    assert_sheds_to_its_search_line(
        |height| sheet_at(&subject, 80, height),
        "zzz",
        "No matching spinners",
        "Enter to choose",
    );
}
