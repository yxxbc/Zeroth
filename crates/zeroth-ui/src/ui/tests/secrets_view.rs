//! `/secrets` 页（`docs/state/secrets.md`）：列表与表单，值在构造器里就被
//! 遮蔽。
//!
//! 这些断言盯的是终端上最终出现的字符——列表的遮罩列、表单的字段、短终端下
//! 的窗口与角落——任何一处位移都会被它们逮住。

use super::*;
use crate::ui::secrets_view::{secrets_menu_rows, secrets_view_lines};
use crate::ui::theme::{
    SECRETS_ADD_ROW, SECRETS_EMPTY, SECRETS_FIELD_COL, SECRETS_LIST_MASK, SECRETS_VALUE_KEEP,
    error_color,
};
use zeroth_model::input::{KeyCode, KeyEvent, KeyModifiers};
use zeroth_model::secrets::SecretMeta;

/// 表单测试里敲进去的取值。
const VALUE: &str = "hunter22";

/// 足够放下整页的终端高度。
const TALL: u16 = 200;

/// 按下一个键。
fn tap(app: &mut App, code: KeyCode) {
    app.on_key(KeyEvent::new(code, KeyModifiers::NONE));
}

/// 逐字符敲入一段文字。
fn type_text(app: &mut App, text: &str) {
    for c in text.chars() {
        tap(app, KeyCode::Char(c));
    }
}

/// 一条密钥的元信息。
fn entry(name: &str, context: &str) -> SecretMeta {
    SecretMeta {
        name: name.to_string(),
        context: context.to_string(),
    }
}

/// `secrets` 之上打开的页面。
fn page_over(secrets: &[(&str, &str)]) -> App {
    let mut app = with_session();
    app.set_secret_metas(secrets.iter().map(|(n, c)| entry(n, c)).collect());
    app.open_secrets_page();
    app
}

/// 打完名字与取值的"新增密钥"表单。
fn new_form(name: &str, value: &str) -> App {
    let mut app = page_over(&[]);
    tap(&mut app, KeyCode::Enter);
    type_text(&mut app, name);
    tap(&mut app, KeyCode::Tab);
    type_text(&mut app, value);
    app
}

/// 把取值敲进表单但不提交（焦点仍在名字上时先移开）。
fn form_with_value(name: &str, value: &str) -> App {
    let mut app = new_form(name, value);
    tap(&mut app, KeyCode::Tab);
    tap(&mut app, KeyCode::Enter);
    app
}

/// 页面各行的文字（80 列）。
fn page_text(app: &App, width: u16) -> Vec<String> {
    secrets_view_lines(app, width, TALL)
        .iter()
        .map(plain)
        .collect()
}

/// 某行是不是一条横线。
fn is_rule(text: &str) -> bool {
    let trimmed = text.trim();
    !trimmed.is_empty() && trimmed.chars().all(|c| c == '─')
}

/// 含 `needle` 的那一行。
fn row_with<'a>(texts: &'a [String], needle: &str) -> &'a str {
    texts
        .iter()
        .find(|text| text.contains(needle))
        .unwrap_or_else(|| panic!("{needle:?} is on the page: {texts:?}"))
}

/// 每一行都不超过 `width` 列。
fn assert_no_row_wider(texts: &[String], width: u16) {
    for text in texts {
        assert!(
            crate::ui::wrap::cols(text) <= usize::from(width),
            "{width}: {text:?}"
        );
    }
}

mod page_shape {
    use super::*;

    #[test]
    fn every_page_hugs_its_frame() {
        // 标题紧贴顶横线；提示——或顶替它的删除问句——紧贴底横线；列表与
        // 表单都一样。
        let mut confirming = page_over(&[("TOKEN", "")]);
        tap(&mut confirming, KeyCode::Char('d'));
        let mut editing = page_over(&[("TOKEN", "The staging key")]);
        tap(&mut editing, KeyCode::Enter);
        let refused = form_with_value("TOKEN", "abc");
        let cases = [
            ("an empty list", page_over(&[])),
            ("a list", page_over(&[("TOKEN", "The staging key")])),
            ("the delete question", confirming),
            ("a new secret's form", new_form("TOKEN", VALUE)),
            ("an edit's form", editing),
            ("a refused form", refused),
        ];
        for (what, app) in cases {
            assert_frame_hugs_content(what, &secrets_view_lines(&app, 80, TALL));
        }
    }

    #[test]
    fn a_closed_page_builds_nothing() {
        assert!(secrets_view_lines(&with_session(), 80, TALL).is_empty());
        assert_eq!(secrets_picker_height(&with_session(), 80, 200), None);
    }

    #[test]
    fn both_titles_wear_the_title_dress() {
        // 列表的 `Secrets` 与表单的 `New secret`——所有页标题共用的装扮
        // （`docs/ui/theme.md`）。
        let mut app = page_over(&[]);
        let list_title = secrets_view_lines(&app, 80, TALL)
            .into_iter()
            .find(|line| plain(line).trim() == "Secrets")
            .expect("the list title");
        assert!(wears_the_title_dress(&list_title), "{list_title:?}");
        tap(&mut app, KeyCode::Enter);
        let form_title = secrets_view_lines(&app, 80, TALL)
            .into_iter()
            .find(|line| plain(line).trim() == "New secret")
            .expect("the form title");
        assert!(wears_the_title_dress(&form_title), "{form_title:?}");
    }

    #[test]
    fn height_is_the_line_count_clamped_to_the_terminal() {
        let app = page_over(&[("TOKEN", "")]);
        let lines = u16::try_from(secrets_view_lines(&app, 80, TALL).len()).unwrap();
        assert_eq!(secrets_menu_rows(&app, 80, TALL), lines);
        assert_eq!(secrets_picker_height(&app, 80, 200), Some(lines));
        assert_eq!(secrets_picker_height(&app, 80, 6), Some(6));
    }

    #[test]
    fn a_running_turn_keeps_its_strip_above_the_page() {
        let mut app = page_over(&[("TOKEN", "")]);
        app.begin_stream();
        app.push_chunk("streaming…");
        let lines = u16::try_from(secrets_view_lines(&app, 80, TALL).len()).unwrap();
        assert!(
            secrets_picker_height(&app, 80, 200).unwrap() > lines,
            "the strip's rows ride above the page"
        );
    }

    #[test]
    fn the_page_flows_like_its_family() {
        let app = page_over(&[("A", ""), ("B", ""), ("C", "")]);
        // 即便最小的页面也比 6 行的终端高。
        let page = secrets_view_lines(&app, 80, 6).len();
        let flow = crate::ui::view_flow(&app, 80, 6, 1000).expect("flows on a 6-row terminal");
        assert_eq!(flow.lines.len(), page - 6, "the skipped top flows");
    }
}

mod listing {
    use super::*;

    #[test]
    fn the_list_shows_each_placeholder_a_fixed_mask_and_its_context() {
        let app = page_over(&[
            ("ROOT_PASSWORD", "Root password for staging"),
            ("TOKEN", ""),
        ]);
        let texts = page_text(&app, 80);
        assert!(is_rule(texts.first().unwrap()), "top rule: {texts:?}");
        assert!(is_rule(texts.last().unwrap()), "bottom rule: {texts:?}");
        let first = row_with(&texts, "<secret:ROOT_PASSWORD>");
        assert!(first.contains('❯'), "the first row is highlighted: {first}");
        assert!(first.contains(SECRETS_LIST_MASK), "{first}");
        assert!(first.contains("Root password for staging"), "{first}");
        let second = row_with(&texts, "<secret:TOKEN>");
        assert!(!second.contains('❯'), "{second}");
        // 遮罩固定不变：它只说明"有值"，从不透露有多长。
        for row in [first, second] {
            assert_eq!(
                row.matches('•').count(),
                SECRETS_LIST_MASK.chars().count(),
                "{row}"
            );
        }
        // 不论占位名长短，各行的遮罩都对齐在同一列。
        let mask_column =
            |row: &str| crate::ui::wrap::cols(&row[..row.find(SECRETS_LIST_MASK).unwrap()]);
        assert_eq!(mask_column(first), mask_column(second), "{texts:?}");
        row_with(&texts, SECRETS_ADD_ROW);
    }

    #[test]
    fn an_empty_store_says_how_to_start_on_the_add_row() {
        let texts = page_text(&page_over(&[]), 80);
        let joined = texts.join("\n");
        assert!(
            joined.contains(SECRETS_EMPTY.split_whitespace().next().unwrap()),
            "{texts:?}"
        );
        assert!(row_with(&texts, SECRETS_ADD_ROW).contains('❯'), "{texts:?}");
    }

    #[test]
    fn the_delete_question_replaces_the_hint_in_red() {
        let mut app = page_over(&[("TOKEN", "")]);
        tap(&mut app, KeyCode::Char('d'));
        let lines = secrets_view_lines(&app, 80, TALL);
        let question = lines
            .iter()
            .find(|line| plain(line).contains("Delete <secret:TOKEN>?"))
            .expect("the question is asked");
        assert!(
            question
                .spans
                .iter()
                .any(|span| span.style.fg == Some(error_color())),
            "in red: {question:?}"
        );
    }

    #[test]
    fn an_edit_names_its_secret_and_invites_keeping_the_value() {
        let mut app = page_over(&[("TOKEN", "The staging key")]);
        tap(&mut app, KeyCode::Enter);
        let texts = page_text(&app, 80);
        row_with(&texts, "Edit <secret:TOKEN>");
        row_with(&texts, SECRETS_VALUE_KEEP);
        row_with(&texts, "The staging key");
    }

    #[test]
    fn the_name_previews_its_placeholder() {
        let mut app = page_over(&[]);
        tap(&mut app, KeyCode::Enter);
        type_text(&mut app, "root password");
        let texts = page_text(&app, 80);
        row_with(&texts, "ROOT_PASSWORD");
        row_with(&texts, "Use it as <secret:ROOT_PASSWORD>");
    }

    #[test]
    fn a_long_context_wraps_inside_the_field() {
        let context = "one two three four five six seven eight nine ten eleven twelve";
        let mut app = page_over(&[("TOKEN", context)]);
        tap(&mut app, KeyCode::Enter);
        let texts = page_text(&app, 40);
        let words: String = texts
            .iter()
            .filter(|text| !is_rule(text))
            .flat_map(|text| text.split_whitespace())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            words.contains(context),
            "the whole context is shown: {texts:?}"
        );
    }
}

mod form {
    use super::*;

    #[test]
    fn the_form_masks_the_value_one_dot_per_character() {
        let texts = page_text(&new_form("TOKEN", VALUE), 80);
        let value_row = row_with(&texts, "Value");
        assert_eq!(value_row.matches('•').count(), VALUE.len(), "{value_row}");
        assert!(
            texts.iter().all(|text| !text.contains(VALUE)),
            "the value never reaches a line: {texts:?}"
        );
    }

    #[test]
    fn a_long_value_never_widens_the_page() {
        let long = "x".repeat(300);
        for width in [30_u16, 50, 80] {
            let app = new_form("TOKEN", &long);
            for line in secrets_view_lines(&app, width, TALL) {
                let text = plain(&line);
                assert!(
                    crate::ui::wrap::cols(&text) <= usize::from(width),
                    "{width}: {text:?}"
                );
                assert!(!text.contains("xxxx"), "{text}");
            }
        }
    }

    #[test]
    fn a_refusal_shows_in_red_under_the_fields() {
        let app = form_with_value("TOKEN", "abc");
        let lines = secrets_view_lines(&app, 80, TALL);
        let error = lines
            .iter()
            .find(|line| plain(line).contains("Values need at least 4 characters."))
            .expect("the reason is shown");
        assert!(
            error
                .spans
                .iter()
                .any(|span| span.style.fg == Some(error_color())),
            "{error:?}"
        );
    }

    #[test]
    fn the_hint_says_what_enter_does_on_each_field() {
        let mut app = page_over(&[]);
        tap(&mut app, KeyCode::Enter);
        assert!(page_text(&app, 80).iter().any(|t| t.contains("enter next")));
        tap(&mut app, KeyCode::Tab);
        tap(&mut app, KeyCode::Tab);
        assert!(page_text(&app, 80).iter().any(|t| t.contains("enter save")));
    }

    #[test]
    fn the_value_never_reaches_a_painted_cell() {
        let app = new_form("TOKEN", VALUE);
        let height = secrets_picker_height(&app, 80, 200).unwrap();
        let mut buf = buffer(80, height);
        render_secrets_picker(buf.area, &mut buf, &app);
        for y in 0..height {
            assert!(!row(&buf, y, 80).contains(VALUE));
        }
    }
}

mod width {
    use super::*;

    #[test]
    fn no_row_is_wider_than_the_terminal() {
        let context = "a context line that goes on and on well past any narrow terminal width";
        let mut app = page_over(&[("A_FAIRLY_LONG_SECRET_NAME_FOR_THE_TEST", context)]);
        for width in [16_u16, 24, 40, 80] {
            assert_no_row_wider(&page_text(&app, width), width);
        }
        tap(&mut app, KeyCode::Enter);
        for width in [16_u16, 24, 40, 80] {
            assert_no_row_wider(&page_text(&app, width), width);
        }
    }
}

mod cursor {
    use super::*;

    #[test]
    fn the_list_hides_the_cursor_on_its_marker() {
        let app = page_over(&[("A", ""), ("B", "")]);
        let height = secrets_picker_height(&app, 80, 200).unwrap();
        let mut buf = buffer(80, height);
        render_secrets_picker(buf.area, &mut buf, &app);
        assert!(!cursor_visible(&app), "a list has nothing to type into");
        let marker_row = (0..height)
            .find(|&y| row(&buf, y, 80).trim_start().starts_with('❯'))
            .expect("the highlighted row wears the marker");
        assert_eq!(
            cursor_position(Rect::new(0, 0, 80, height), &app),
            (2, marker_row)
        );
    }

    #[test]
    fn the_form_shows_the_cursor_at_the_end_of_the_focused_field() {
        let mut app = page_over(&[]);
        tap(&mut app, KeyCode::Enter);
        type_text(&mut app, "AB");
        assert!(cursor_visible(&app), "the form is typed into");
        let height = secrets_picker_height(&app, 80, 200).unwrap();
        let area = Rect::new(0, 0, 80, height);
        let mut buf = buffer(80, height);
        render_secrets_picker(buf.area, &mut buf, &app);
        let name_row = (0..height)
            .find(|&y| row(&buf, y, 80).contains("Name"))
            .unwrap();
        assert_eq!(
            cursor_position(area, &app),
            (SECRETS_FIELD_COL + 2, name_row)
        );
        tap(&mut app, KeyCode::Tab);
        type_text(&mut app, "abc");
        let mut buf = buffer(80, height);
        render_secrets_picker(buf.area, &mut buf, &app);
        let value_row = (0..height)
            .find(|&y| row(&buf, y, 80).contains("Value"))
            .unwrap();
        assert_eq!(
            cursor_position(area, &app),
            (SECRETS_FIELD_COL + 3, value_row),
            "one mask glyph per character typed"
        );
    }

    #[test]
    fn a_short_list_seats_the_hidden_cursor_on_its_marker() {
        let mut app = open_many(8);
        for _ in 0..4 {
            tap(&mut app, KeyCode::Down);
        }
        // 12 行终端会预留的区域：紧凑页，整页。
        let height = secrets_picker_height(&app, 90, 12).unwrap();
        assert!(height <= 12, "{height}");
        let area = Rect::new(0, 0, 90, height);
        let mut buf = buffer(90, height);
        render_secrets_picker(area, &mut buf, &app);
        let marker_row = (0..height)
            .find(|&y| row(&buf, y, 90).trim_start().starts_with('❯'))
            .expect("the highlighted row is painted");
        assert!(row(&buf, marker_row, 90).contains("<secret:SECRET_4>"));
        assert_eq!(cursor_position(area, &app), (2, marker_row));
    }
}

// --- 短终端把高亮的密钥留在屏上 ---

/// `n` 条密钥（`SECRET_0`、`SECRET_1`……）之上打开的列表。
fn open_many(n: usize) -> App {
    let names: Vec<String> = (0..n).map(|i| format!("SECRET_{i}")).collect();
    let secrets: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "a context")).collect();
    page_over(&secrets)
}

/// `height` 行终端上的整页，裁掉右侧留白。
fn page_at(app: &App, width: u16, height: u16) -> Vec<String> {
    secrets_view_lines(app, width, height)
        .iter()
        .map(|line| plain(line).trim_end().to_string())
        .collect()
}

/// 比 `texts` 少一行的高度。
fn short_of(texts: &[String]) -> u16 {
    u16::try_from(texts.len()).expect("rows") - 1
}

fn has_title(texts: &[String]) -> bool {
    texts.iter().any(|text| text.trim() == "Secrets")
}

/// 戴着 `❯` 的那一行。
fn highlighted(texts: &[String]) -> &str {
    texts
        .iter()
        .find(|text| text.trim_start().starts_with('❯'))
        .unwrap_or_else(|| panic!("a row is highlighted: {texts:#?}"))
}

/// 页面列出了几条密钥。
fn listed(texts: &[String]) -> usize {
    texts
        .iter()
        .filter(|text| text.contains("<secret:"))
        .count()
}

mod short_page {
    use super::*;

    #[test]
    fn every_short_secrets_page_hugs_its_frame() {
        // 不论什么高度造出哪一页——整页列表、带标题的窗口、窗口本身——都
        // 没有空行贴住横线，`↑` 位也不例外：没有标题时它会直接坐在顶横线下，
        // 所以那一页不要溢出位（`docs/ui/view-flow.md` 的「框紧贴内容」）。
        for width in [40_u16, 90] {
            for n in [0_usize, 1, 2, 5, 12] {
                let mut app = open_many(n);
                for selected in 0..=n {
                    for height in 1..=30_u16 {
                        assert_frame_hugs_content(
                            &format!("width {width} n {n} at {selected} on {height} rows"),
                            &secrets_view_lines(&app, width, height),
                        );
                    }
                    tap(&mut app, KeyCode::Down);
                }
            }
        }
    }

    #[test]
    fn many_secrets_on_a_short_terminal_keep_the_highlighted_one_on_screen() {
        // 整页列出每一条密钥。在比它矮的终端上锚底时，它留着最后几行与提示，
        // 把标题和前几条密钥——包括高亮的那条——流出屏幕顶部。放不下之后，
        // 列表在 ↑/↓ 溢出位之间绕选中项开三行的窗。
        let app = open_many(8);
        let whole = page_at(&app, 90, TALL);
        assert_eq!(listed(&whole), 8, "{whole:#?}");
        assert!(whole.len() > 12, "{whole:#?}");
        let texts = page_at(&app, 90, 12);
        assert!(texts.len() <= 12, "fits: {texts:#?}");
        assert!(
            highlighted(&texts).contains("<secret:SECRET_0>"),
            "{texts:#?}"
        );
        assert_eq!(listed(&texts), 3, "three rows of the list: {texts:#?}");
        assert!(texts.iter().any(|t| t == "  ↓ 6 more below"), "{texts:#?}");
        assert!(
            texts.iter().any(|t| t.contains("esc close")),
            "the hint stays: {texts:#?}"
        );
        assert!(
            is_rule(&texts[0]) && is_rule(texts.last().expect("rows")),
            "{texts:#?}"
        );
    }

    #[test]
    fn the_window_follows_the_selection_and_names_what_it_hides() {
        let mut app = open_many(8);
        for _ in 0..5 {
            tap(&mut app, KeyCode::Down);
        }
        let texts = page_at(&app, 90, 12);
        assert!(
            highlighted(&texts).contains("<secret:SECRET_5>"),
            "{texts:#?}"
        );
        assert!(texts.iter().any(|t| t == "  ↑ 4 more above"), "{texts:#?}");
        assert!(texts.iter().any(|t| t == "  ↓ 2 more below"), "{texts:#?}");
        // 新增行是列表的最后一行，窗口能够到它。
        for _ in 0..3 {
            tap(&mut app, KeyCode::Down);
        }
        let texts = page_at(&app, 90, 12);
        assert!(highlighted(&texts).contains(SECRETS_ADD_ROW), "{texts:#?}");
        assert!(texts.iter().any(|t| t == "  ↑ 6 more above"), "{texts:#?}");
    }

    #[test]
    fn the_header_stays_while_it_fits_and_yields_after_the_list_shrinks() {
        // codex 的顺序：列表先缩成窗口，然后页头（标题与说明）才让位。
        let app = open_many(8);
        let whole = page_at(&app, 90, TALL);
        let headed = page_at(&app, 90, short_of(&whole));
        assert!(headed.len() < whole.len(), "{headed:#?}");
        assert!(has_title(&headed), "the header stays: {headed:#?}");
        assert_eq!(listed(&headed), 3, "{headed:#?}");
        let headless = page_at(&app, 90, short_of(&headed));
        assert!(headless.len() < headed.len(), "{headless:#?}");
        assert!(!has_title(&headless), "the header goes: {headless:#?}");
        assert_eq!(listed(&headless), 3, "{headless:#?}");
        assert!(
            highlighted(&headless).contains("<secret:SECRET_0>"),
            "{headless:#?}"
        );
    }

    #[test]
    fn a_handful_of_secrets_keeps_every_row_when_only_the_header_must_go() {
        // 两条密钥加新增行整整齐齐装进窗口：溢出位留白，什么都没被藏起来。
        let app = open_many(2);
        let whole = page_at(&app, 90, TALL);
        let texts = page_at(&app, 90, short_of(&whole));
        assert!(texts.len() < whole.len(), "{texts:#?}");
        assert!(!has_title(&texts), "{texts:#?}");
        assert_eq!(listed(&texts), 2, "{texts:#?}");
        assert!(
            texts.iter().any(|t| t.contains(SECRETS_ADD_ROW)),
            "{texts:#?}"
        );
        assert!(
            !texts.iter().any(|t| t.contains(" more ")),
            "nothing hidden: {texts:#?}"
        );
    }

    #[test]
    fn an_empty_store_drops_its_header_on_a_short_terminal() {
        // 空库存的说明已经足够交代密钥是干什么用的；标题与简介先它而去。
        let app = page_over(&[]);
        let whole = page_at(&app, 80, TALL);
        let texts = page_at(&app, 80, short_of(&whole));
        assert!(texts.len() < whole.len(), "{texts:#?}");
        assert!(!has_title(&texts), "{texts:#?}");
        let note = SECRETS_EMPTY.split_whitespace().next().unwrap();
        assert!(texts.iter().any(|t| t.contains(note)), "{texts:#?}");
        assert!(highlighted(&texts).contains(SECRETS_ADD_ROW), "{texts:#?}");
    }

    #[test]
    fn every_short_secrets_page_fits_holds_its_height_and_never_stacks_blanks() {
        for width in [40_u16, 60, 90] {
            for n in [0_usize, 1, 2, 3, 5, 12] {
                let mut app = open_many(n);
                let smallest = page_at(&app, width, 1).len();
                for height in [8_u16, 10, 12, 14, 18, 24] {
                    let mut heights = Vec::new();
                    for selected in 0..=n {
                        let texts = page_at(&app, width, height);
                        let context = format!("width {width} n {n} height {height} at {selected}");
                        if usize::from(height) >= smallest {
                            assert!(texts.len() <= usize::from(height), "{context}: {texts:#?}");
                        }
                        assert!(
                            texts
                                .windows(2)
                                .all(|pair| !(pair[0].is_empty() && pair[1].is_empty())),
                            "{context}: two blank rows stack: {texts:#?}"
                        );
                        highlighted(&texts);
                        heights.push(texts.len());
                        tap(&mut app, KeyCode::Down);
                    }
                    assert!(
                        heights.windows(2).all(|pair| pair[0] == pair[1]),
                        "width {width} n {n} height {height}: one height at every selection: {heights:?}"
                    );
                    for _ in 0..=n {
                        tap(&mut app, KeyCode::Up);
                    }
                }
            }
        }
    }
}
