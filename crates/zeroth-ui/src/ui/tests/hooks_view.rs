//! `/hooks` 菜单的渲染（`docs/tools/hooks-menu.md`）。

use super::*;
use crate::ui::theme::{
    HOOKS_DETAIL_HINT, HOOKS_DISABLED_NOTE, HOOKS_EMPTY, HOOKS_HINT, HOOKS_MARKER,
    HOOKS_MENU_MAX_ROWS, model_meta_color, model_selected_color,
};
use zeroth_model::hooks::{HooksFile, HooksOverview};
use zeroth_model::input::{KeyCode, KeyEvent, KeyModifiers};

/// PreToolUse：一条带两个 hook 的 `bash` 行（其中一个带状态消息）与一条
/// 单 hook 的 matcher 行；PostToolUse：一个不带 matcher 的 hook。
const FIXTURE: &str = r#"{
  "hooks": {
    "PreToolUse": [
      { "matcher": "bash",
        "hooks": [
          { "type": "command", "command": "./guard.sh",
            "statusMessage": "checking…" },
          { "type": "command", "command": "./lint.sh" }
        ] },
      { "hooks": [ { "type": "command", "command": "./always.sh" } ] }
    ],
    "Stop": [
      { "hooks": [ { "type": "command", "command": "./done.sh" } ] }
    ]
  }
}"#;

fn overview() -> HooksOverview {
    HooksOverview::from_file(&HooksFile::parse(FIXTURE).expect("fixture parses"))
}

fn menu_app() -> App {
    let mut app = App::new();
    app.open_hooks_menu(overview(), Some("~/.zeroth/hooks.json".into()), true);
    app
}

fn tap(app: &mut App, code: KeyCode) {
    app.on_key(KeyEvent::new(code, KeyModifiers::NONE));
}

/// 构建出的正文，右侧留白裁掉。
fn page_lines(app: &App, width: u16) -> Vec<String> {
    hooks_view_lines(app, width)
        .iter()
        .map(|l| plain(l).trim_end().to_string())
        .collect()
}

fn line_index(rows: &[String], needle: &str) -> usize {
    rows.iter()
        .position(|line| line.contains(needle))
        .unwrap_or_else(|| panic!("no line contains {needle:?}: {rows:#?}"))
}

/// 某行是不是编号列表行（`{marker}{n}. …`）——按"数字点"的形状判断，
/// 散文里的句号与计数行因此不会误中。
fn numbered_row(line: &str) -> bool {
    let text = line.trim_start().trim_start_matches(['❯', '↑', '↓', ' ']);
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    digits > 0 && text[digits..].starts_with('.')
}

#[test]
fn every_level_hugs_its_frame() {
    // 每一级的标题紧贴顶横线，按键提示紧贴底横线，块与块之间从不叠两个
    // 空行（`docs/ui/view-flow.md`）：框紧贴内容，一个窄终端能为菜单造出的
    // 每一页都如此。
    let mut app = menu_app();
    assert_frame_hugs_content("the events level", &hooks_view_lines(&app, 78));
    tap(&mut app, KeyCode::Enter);
    assert_frame_hugs_content("the matchers level", &hooks_view_lines(&app, 78));
    tap(&mut app, KeyCode::Enter);
    assert_frame_hugs_content("the hooks level", &hooks_view_lines(&app, 78));
    tap(&mut app, KeyCode::Enter);
    assert_frame_hugs_content("the detail page", &hooks_view_lines(&app, 78));

    let mut empty = menu_app();
    tap(&mut empty, KeyCode::Down); // PostToolUse — nothing configured
    tap(&mut empty, KeyCode::Enter);
    assert_frame_hugs_content("an empty event", &hooks_view_lines(&empty, 78));

    let mut off = App::new();
    off.open_hooks_menu(overview(), Some("~/.zeroth/hooks.json".into()), false);
    assert_frame_hugs_content("the disabled note", &hooks_view_lines(&off, 78));
}

#[test]
fn the_events_level_is_framed_with_title_count_info_and_hint() {
    let app = menu_app();
    let page = page_lines(&app, 78);
    assert!(page.first().expect("frame").starts_with('─'), "top rule");
    assert!(page.last().expect("frame").starts_with('─'), "bottom rule");
    assert_eq!(page[1], "  Hooks");
    assert_eq!(page[2], "  4 hooks configured");
    assert!(
        page[4].starts_with("  ℹ Open a hook to trust it"),
        "the info banner: {:?}",
        page[4]
    );
    let hint = line_index(&page, HOOKS_HINT);
    assert_eq!(page[hint], format!("  {HOOKS_HINT}"));
    assert!(page[hint - 1].is_empty(), "a gap over the hint");
    assert!(
        page[hint + 1].starts_with('─'),
        "the hint closes the page, straight over the rule"
    );
}

#[test]
fn the_events_rows_are_numbered_marked_and_counted() {
    let app = menu_app();
    let page = page_lines(&app, 78);
    let first = line_index(&page, "PreToolUse (3)");
    assert!(
        page[first].starts_with(&format!("  {HOOKS_MARKER}1.")),
        "the selected first row wears the marker: {:?}",
        page[first]
    );
    assert!(
        page[first].contains("Before tool execution"),
        "the summary rides the description column: {:?}",
        page[first]
    );
    let second = line_index(&page, "PostToolUse");
    assert!(
        page[second].starts_with("    2."),
        "unselected rows get marker-width spaces: {:?}",
        page[second]
    );
    assert!(
        !page[second].contains('('),
        "a zero-count event drops the count suffix: {:?}",
        page[second]
    );
}

#[test]
fn the_events_list_windows_five_rows_with_overflow_markers() {
    let mut app = menu_app();
    let first = page_lines(&app, 78);
    let rows: Vec<&String> = first.iter().filter(|l| numbered_row(l)).collect();
    assert_eq!(rows.len(), HOOKS_MENU_MAX_ROWS, "five visible rows");
    assert!(
        rows[HOOKS_MENU_MAX_ROWS - 1].starts_with("  ↓ 5."),
        "more rows below — ↓ dresses the window's last row: {:?}",
        rows[HOOKS_MENU_MAX_ROWS - 1]
    );
    assert!(
        !first.iter().any(|l| l.contains('↑')),
        "nothing above the first window"
    );
    // 选中第 4 行时窗口居中：第 2–6 行，两个箭头都在——`❯` 骑在选中的行上，
    // 而 `↓` 数的是下方藏起来的行。
    for _ in 0..3 {
        tap(&mut app, KeyCode::Down);
    }
    let scrolled = page_lines(&app, 78);
    assert!(
        scrolled.iter().any(|l| l.starts_with("  ↑ 2.")),
        "↑ on the window's first row: {scrolled:#?}"
    );
    assert!(
        scrolled
            .iter()
            .any(|l| l.starts_with(&format!("  {HOOKS_MARKER}4."))),
        "the selection keeps its absolute number: {scrolled:#?}"
    );
    assert!(
        scrolled.iter().any(|l| l.starts_with("  ↓ 6.")),
        "↓ on the window's last row: {scrolled:#?}"
    );
    assert!(!scrolled.iter().any(|l| l.contains("1.  PreToolUse")));
}

#[test]
fn the_description_column_aligns_across_the_visible_rows() {
    let app = menu_app();
    let page = page_lines(&app, 100);
    // 按显示列计，而非字节偏移——选中行的 `❯` 是三列宽（标记 + 空格），
    // 于是 `Would run:` 从它之后的第 4 列起算。
    let column = |line: &str, needle: &str| {
        crate::ui::wrap::cols(&line[..line.find(needle).expect("the summary is on the row")])
    };
    let a = &page[line_index(&page, "Before tool execution")];
    let b = &page[line_index(&page, "After tool execution")];
    assert_eq!(
        column(a, "Before tool execution"),
        column(b, "After tool execution"),
        "summaries line up in a column:\n{a}\n{b}"
    );
}

#[test]
fn the_matchers_level_titles_the_event_and_lists_sourced_rows() {
    let mut app = menu_app();
    tap(&mut app, KeyCode::Enter);
    let page = page_lines(&app, 90);
    assert_eq!(page[1], "  PreToolUse - Matchers");
    assert!(
        page[2].starts_with("  Input to command is the tool call"),
        "the event description sits under the title: {:?}",
        page[2]
    );
    assert!(
        page.iter().any(|l| l.contains("Exit code 2")),
        "the exit-code semantics are spelled out"
    );
    let bash = line_index(&page, "[User] bash");
    assert!(
        page[bash].starts_with(&format!("  {HOOKS_MARKER}1. [User] bash")),
        "{:?}",
        page[bash]
    );
    assert!(page[bash].contains("2 hooks"), "{:?}", page[bash]);
    let all = line_index(&page, "[User] (all)");
    assert!(page[all].starts_with("    2. [User] (all)"));
    assert!(page[all].contains("1 hook"), "{:?}", page[all]);
    assert!(page.iter().any(|l| l.contains(HOOKS_HINT)));
}

#[test]
fn the_hooks_level_lists_handlers_with_the_source_header() {
    let mut app = menu_app();
    tap(&mut app, KeyCode::Enter);
    tap(&mut app, KeyCode::Enter);
    let page = page_lines(&app, 90);
    assert_eq!(page[1], "  PreToolUse - Matcher: bash");
    let first = line_index(&page, "[command] checking…");
    assert!(
        page[first].starts_with(&format!("  {HOOKS_MARKER}1.")),
        "the status message stands in for the command: {:?}",
        page[first]
    );
    assert!(page[first].contains("User Settings"), "{:?}", page[first]);
    let second = line_index(&page, "[command] ./lint.sh");
    assert!(page[second].starts_with("    2."));
}

#[test]
fn a_matcherless_event_titles_bare_and_descends_straight_to_its_hooks() {
    let mut app = menu_app();
    tap(&mut app, KeyCode::Char('9')); // Stop
    let page = page_lines(&app, 90);
    assert_eq!(page[1], "  Stop", "no `- Matcher:` suffix");
    assert!(page.iter().any(|l| l.contains("[command] ./done.sh")));
}

#[test]
fn an_event_with_nothing_configured_shows_the_empty_state() {
    let mut app = menu_app();
    tap(&mut app, KeyCode::Down); // PostToolUse
    tap(&mut app, KeyCode::Enter);
    let page = page_lines(&app, 90);
    assert_eq!(page[1], "  PostToolUse - Matchers");
    let empty = line_index(&page, HOOKS_EMPTY);
    assert!(
        page[empty + 2].contains("To add hooks, edit hooks.json"),
        "{:?}",
        page.get(empty + 2)
    );
    assert!(
        !page.iter().any(|l| numbered_row(l)),
        "no numbered rows in the empty state: {page:#?}"
    );
    assert!(
        page.iter().any(|l| l.contains(HOOKS_DETAIL_HINT))
            && !page.iter().any(|l| l.contains(HOOKS_HINT)),
        "nothing to confirm in the empty state — Esc is the only key: {page:#?}"
    );
}

#[test]
fn the_detail_page_shows_fields_the_boxed_command_and_the_note() {
    let mut app = menu_app();
    tap(&mut app, KeyCode::Enter); // matchers
    tap(&mut app, KeyCode::Enter); // bash hooks
    tap(&mut app, KeyCode::Enter); // first hook's details
    let page = page_lines(&app, 78);
    assert_eq!(page[1], "  Hook details");
    assert_eq!(page[3], "  Event:    PreToolUse");
    assert_eq!(page[4], "  Matcher:  bash");
    assert_eq!(page[5], "  Type:     command");
    assert_eq!(page[6], "  Source:   User settings (~/.zeroth/hooks.json)");
    let label = line_index(&page, "Command:");
    assert!(page[label + 1].starts_with("  ╭") && page[label + 1].ends_with('╮'));
    assert!(
        page[label + 2].starts_with("  │ ./guard.sh"),
        "the box holds the REAL command, never the status message: {:?}",
        page[label + 2]
    );
    assert!(page[label + 3].starts_with("  ╰") && page[label + 3].ends_with('╯'));
    assert!(
        page.iter().any(|l| l.contains("Status message: checking…")),
        "{page:#?}"
    );
    assert!(
        page.iter()
            .any(|l| l.contains("To modify or remove this hook")),
        "{page:#?}"
    );
    let hint = line_index(&page, HOOKS_DETAIL_HINT);
    assert!(
        !page.iter().any(|l| l.contains(HOOKS_HINT)),
        "the detail page has nothing to confirm"
    );
    assert!(
        page[hint + 1].starts_with('─'),
        "the hint closes the page, straight over the rule"
    );
}

#[test]
fn a_matcherless_detail_omits_the_matcher_row() {
    let mut app = menu_app();
    tap(&mut app, KeyCode::Char('9')); // Stop → hooks
    tap(&mut app, KeyCode::Enter); // its one hook's details
    let page = page_lines(&app, 78);
    assert_eq!(page[3], "  Event:    Stop");
    assert_eq!(
        page[4], "  Type:     command",
        "a matcher the engine ignores is not presented as if it filtered"
    );
    assert!(!page.iter().any(|l| l.contains("Matcher:")));
}

#[test]
fn a_long_command_truncates_in_its_row_but_wraps_in_the_detail_box() {
    let long = "jq -re '.tool_input.command | test(\"rm -rf\") | not' >/dev/null \
                || { echo 'no recursive deletes' >&2; exit 2; }";
    let file = HooksFile::parse(&format!(
        r#"{{"hooks":{{"PreToolUse":[{{"matcher":"bash","hooks":[
             {{"type":"command","command":{cmd}}}]}}]}}}}"#,
        cmd = serde_json::to_string(long).unwrap()
    ))
    .unwrap();
    let mut app = App::new();
    app.open_hooks_menu(HooksOverview::from_file(&file), None, true);
    tap(&mut app, KeyCode::Enter);
    tap(&mut app, KeyCode::Enter);
    let rows = page_lines(&app, 78);
    let row = &rows[line_index(&rows, "[command] jq -re")];
    assert!(
        row.contains('…') && row.ends_with("User Settings"),
        "the row keeps its source column by eliding the command: {row:?}"
    );
    tap(&mut app, KeyCode::Enter);
    let detail = page_lines(&app, 78);
    let boxed: Vec<&String> = detail.iter().filter(|l| l.starts_with("  │")).collect();
    assert!(
        boxed.len() >= 2,
        "the command wraps across box rows: {detail:#?}"
    );
    let joined = boxed
        .iter()
        .map(|l| {
            l.trim_start_matches("  │ ")
                .trim_end_matches(" │")
                .trim_end()
        })
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        joined.contains("no recursive deletes"),
        "nothing truncated away: {joined:?}"
    );
}

#[test]
fn the_disabled_note_shows_only_when_configured_hooks_are_off() {
    let mut off = App::new();
    off.open_hooks_menu(overview(), None, false);
    let page_off = page_lines(&off, 90);
    line_index(&page_off, HOOKS_DISABLED_NOTE);

    let on = menu_app();
    assert!(
        !page_lines(&on, 90)
            .iter()
            .any(|l| l.contains(HOOKS_DISABLED_NOTE))
    );

    let mut empty_off = App::new();
    empty_off.open_hooks_menu(HooksOverview::from_file(&HooksFile::default()), None, false);
    assert!(
        !page_lines(&empty_off, 90)
            .iter()
            .any(|l| l.contains(HOOKS_DISABLED_NOTE)),
        "nothing configured — nothing to warn about"
    );
    assert!(
        page_lines(&empty_off, 90)
            .iter()
            .any(|l| l.contains("0 hooks configured"))
    );
}

#[test]
fn narrow_widths_wrap_the_disabled_note_instead_of_clipping() {
    // 红字提示的可操作尾巴（"enable them in /settings"）过去会在较窄的终端
    // 上被硬切，把告诉用户该去哪的名字切掉……
    let mut off = App::new();
    off.open_hooks_menu(overview(), None, false);
    let rows = page_lines(&off, 40);
    assert!(
        rows.join(" ").contains("/settings"),
        "the actionable tail survives a 40-col terminal: {rows:#?}"
    );
}

#[test]
fn the_empty_state_hint_wraps_at_narrow_widths() {
    // "To add hooks, edit hooks.json directly…" 是一句指引，不是状态消息：它
    // 折行，并且与它的标题紧邻。
    let file = HooksFile::parse(
        r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"./x.sh"}]}]}}"#,
    )
    .unwrap();
    let mut app = App::new();
    app.open_hooks_menu(HooksOverview::from_file(&file), None, true);
    tap(&mut app, KeyCode::Char('1')); // PreToolUse — nothing configured
    let rows = page_lines(&app, 40);
    line_index(&rows, HOOKS_EMPTY);
    // 把折行后的各行逐词接回去——续行的缩进会把文字拆散。
    let all = rows
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        all.contains("directly or ask"),
        "the how-to-fix tail survives: {rows:#?}"
    );
}

#[test]
fn the_detail_page_wraps_the_status_message_and_marks_a_cut_source() {
    let message = "Checking the sandbox policy for recursive deletes before \
                   the command is allowed to run";
    let file = HooksFile::parse(&format!(
        r#"{{"hooks":{{"PreToolUse":[{{"matcher":"bash","hooks":[
             {{"type":"command","command":"./guard.sh","statusMessage":{msg}}}]}}]}}}}"#,
        msg = serde_json::to_string(message).unwrap()
    ))
    .unwrap();
    let mut app = App::new();
    app.open_hooks_menu(
        HooksOverview::from_file(&file),
        Some("~/.config/deeply/nested/path/to/zeroth/hooks.json".into()),
        true,
    );
    tap(&mut app, KeyCode::Enter); // matchers
    tap(&mut app, KeyCode::Enter); // bash hooks
    tap(&mut app, KeyCode::Enter); // the hook's details
    let rows = page_lines(&app, 44);
    // 用户写的状态消息整段折行，而不是被裁掉……
    let all = rows
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        all.contains("allowed to run"),
        "the status message's tail survives: {rows:#?}"
    );
    // ……而 Source 路径——按设计只有一行——用 `…` 标出自己的截断。
    let source = &rows[line_index(&rows, "Source:")];
    assert!(source.ends_with('…'), "a cut field says so: {source:?}");
}

#[test]
fn every_built_hooks_row_fits_its_width() {
    // 比区域更宽的行会在缓冲右缘被静默裁掉，所以每个页面（完整页、紧凑页、
    // 详情页）的每一行都必须不溢出。
    use crate::ui::wrap::cols;
    for width in [26u16, 30, 40, 60, 78] {
        let mut app = App::new();
        app.open_hooks_menu(
            overview(),
            Some("~/.config/deeply/nested/path/to/zeroth/hooks.json".into()),
            false,
        );
        for step in 0..4 {
            for row in page_lines(&app, width) {
                assert!(
                    cols(&row) <= width as usize,
                    "a {}-col row leaked past width {width} at level {step}: {row:?}",
                    cols(&row)
                );
            }
            tap(&mut app, KeyCode::Enter); // walk events → matchers → hooks → detail
        }
    }
}

#[test]
fn every_level_title_wears_the_title_dress() {
    // `Hooks`、`PreToolUse - Matchers`、hook 列表、`Hook details`：
    // 打开菜单时的页面顺序，标题紧贴顶横线，提示紧贴底横线。
    let mut app = menu_app();
    for level in ["events", "matchers", "hooks", "detail"] {
        let lines = hooks_view_lines(&app, 78);
        assert!(
            wears_the_title_dress(&lines[1]),
            "{level}: {:?}",
            plain(&lines[1])
        );
        tap(&mut app, KeyCode::Enter);
    }
}

#[test]
fn the_selection_and_chrome_wear_the_picker_familys_colours() {
    let app = menu_app();
    let lines = hooks_view_lines(&app, 78);
    let title = &lines[1];
    assert!(
        wears_the_title_dress(title),
        "the title wears the theme's gradient, like every page's: {title:?}"
    );
    let selected = lines
        .iter()
        .find(|l| plain(l).contains("PreToolUse (3)"))
        .expect("the selected row");
    assert!(
        selected
            .spans
            .iter()
            .any(|s| s.style.fg == Some(model_selected_color())),
        "the selected row lights up in the palette accent"
    );
    let count = &lines[2];
    assert_eq!(
        count.spans[1].style.fg,
        Some(model_meta_color()),
        "the count line is dim"
    );
}

#[test]
fn the_height_is_the_built_lines_and_none_when_closed() {
    let app = menu_app();
    let lines = hooks_view_lines(&app, 78).len() as u16;
    assert_eq!(hooks_menu_height(&app, 78, 200), Some(lines));
    assert_eq!(
        hooks_menu_height(&app, 78, 10),
        Some(10),
        "clamped to the terminal"
    );
    assert_eq!(hooks_menu_height(&App::new(), 78, 200), None);
}

#[test]
fn render_paints_the_lines_and_the_cursor_hides_seated_on_the_selection() {
    let app = menu_app();
    let height = hooks_menu_height(&app, 78, 200).unwrap();
    let mut buf = buffer(78, height);
    render_hooks_menu(buf.area, &mut buf, &app);
    assert!(row(&buf, 0, 78).starts_with('─'));
    assert!(row(&buf, 1, 78).contains("Hooks"));
    // 整个菜单没有任何文本输入——权限提示的规则：光标只有在能打字时才出现
    // 在条目上。
    assert!(
        !crate::ui::cursor_visible(&app),
        "a menu has nothing for a cursor to point at"
    );
    let area = Rect::new(0, 0, 78, height);
    let marker_row = (0..height)
        .find(|&y| row(&buf, y, 78).trim_start().starts_with('❯'))
        .expect("the selected row wears the marker");
    assert_eq!(
        cursor_position(area, &app),
        (2, marker_row),
        "the seat is the highlighted row's marker"
    );
}

/// 取自用户文件的样本，`trusted` 里的 hook 视为受信——用户为它打出的
/// 确认把一切都变成了真实的。
fn trusted_app(trusted: &'static [&'static str]) -> App {
    let source = std::path::Path::new("/home/u/.zeroth/hooks.json");
    let overview = HooksOverview::from_file(
        &HooksFile::parse(FIXTURE)
            .expect("fixture parses")
            .with_source(source),
    )
    .with_trust(&|_, hook| trusted.contains(&hook.command.as_str()));
    let mut app = App::new();
    app.open_hooks_menu(overview, Some("~/.zeroth/hooks.json".into()), true);
    app
}

#[test]
fn the_events_page_says_how_many_hooks_are_not_trusted() {
    let page = page_lines(&trusted_app(&["./guard.sh"]), 80);
    let note = line_index(&page, "3 hooks are not trusted and do not run");
    assert!(
        note < line_index(&page, "PreToolUse"),
        "the note heads the page"
    );
    // 只有一个 hook 时读作单数。
    let page = page_lines(
        &trusted_app(&["./guard.sh", "./lint.sh", "./always.sh"]),
        80,
    );
    line_index(
        &page,
        "1 hook is not trusted and does not run — open it and press Enter",
    );
    let all = &["./guard.sh", "./lint.sh", "./always.sh", "./done.sh"];
    assert!(
        !page_lines(&trusted_app(all), 80)
            .iter()
            .any(|l| l.contains("not trusted")),
        "nothing to say when every hook is trusted"
    );
}

#[test]
fn an_untrusted_hook_is_marked_and_its_page_offers_to_trust_it() {
    let mut app = trusted_app(&["./guard.sh"]);
    tap(&mut app, KeyCode::Enter); // PreToolUse
    tap(&mut app, KeyCode::Enter); // bash
    let list = page_lines(&app, 80);
    assert!(
        !list[line_index(&list, "checking…")].contains("not trusted"),
        "the trusted hook wears no badge"
    );
    assert!(list[line_index(&list, "./lint.sh")].contains("⚠ not trusted"));
    tap(&mut app, KeyCode::Down);
    tap(&mut app, KeyCode::Enter); // ./lint.sh's page
    let page = page_lines(&app, 80);
    assert!(page[line_index(&page, "Trust:")].contains("⚠ not trusted"));
    line_index(&page, "Enter to trust · Esc to go back");
    tap(&mut app, KeyCode::Enter); // trust it
    let page = page_lines(&app, 80);
    assert!(page[line_index(&page, "Trust:")].contains("✔ trusted"));
    line_index(&page, "Enter to stop trusting · Esc to go back");
}

#[test]
fn a_hook_with_no_file_shows_no_trust_row() {
    let mut app = menu_app();
    for _ in 0..3 {
        tap(&mut app, KeyCode::Enter);
    }
    let page = page_lines(&app, 80);
    assert!(!page.iter().any(|l| l.contains("Trust:")), "{page:#?}");
    line_index(&page, HOOKS_DETAIL_HINT);
}
