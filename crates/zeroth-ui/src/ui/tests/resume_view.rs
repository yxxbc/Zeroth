//! `/resume` 选择器的测试（说明见 `docs/state/resume.md`）。

use super::*;
use crate::ui::theme::{RESUME_AGE_WIDTH, menu_dim_color, menu_selected_color, resume_selected_bg};

/// 按给定宽度、固定 12 行高渲染一次选择器，返回画好的缓冲。
fn paint(app: &App, width: u16) -> Buffer {
    let mut screen = buffer(width, 12);
    render_resume_picker(screen.area, &mut screen, app);
    screen
}

// --- restore_cursor_row：退出后 shell 提示符落在哪一行 ---

#[test]
fn restore_cursor_row_lands_just_below_a_top_anchored_box() {
    // 盒子占 24 行屏幕的第 0..3 行 → 提示符回到第 3 行，而不是屏幕底部
    //（后者会留下 20 行空白）。
    assert_eq!(restore_cursor_row(0, 3, 24), Some(3));
}

#[test]
fn picker_header_tiles_the_title_with_slashes() {
    let app = resume_app(&["hello"]);
    let screen = paint(&app, 40);
    let head = row(&screen, 0, 40);
    assert!(head.starts_with("/ R E S U M E"), "{head:?}");
    // 斜线一直铺到右缘（沿用 transcript 分页器的斜线标题样式）。
    assert!(head.trim_end().ends_with('/'), "{head:?}");
}

#[test]
fn search_row_swaps_placeholder_for_the_query() {
    let mut app = resume_app(&["hello"]);
    let screen = paint(&app, 40);
    assert!(row(&screen, 2, 40).contains("Type to search"));
    app.overlays.resume_picker.as_mut().unwrap().query = "wrap".into();
    let screen = paint(&app, 40);
    assert!(row(&screen, 2, 40).contains("Search: wrap"));
}

#[test]
fn row_shows_marker_age_preview_and_lights_selection() {
    let mut app = resume_app(&["first message", "second message"]);
    app.overlays.resume_picker.as_mut().unwrap().selected = 1;
    let screen = paint(&app, 40);
    let top = row(&screen, 4, 40);
    let lit = row(&screen, 5, 40);
    assert!(top.starts_with("  5m ago"), "{top:?}");
    assert!(top.contains("first message"), "{top:?}");
    assert!(lit.starts_with("❯ 5m ago"), "{lit:?}");
    assert!(lit.contains("second message"), "{lit:?}");
    // 时间列固定宽度；在 ASCII 标记行上量，
    // 因为 `find` 按字节索引，而 `❯` 是多字节字符。
    assert_eq!(top.find("first message"), Some(2 + RESUME_AGE_WIDTH));
    // 选中行整体点亮，其余压暗——调色板的“用颜色表示选择”约定。
    assert_eq!(screen[(0, 5)].fg, menu_selected_color());
    assert_eq!(screen[(4, 5)].fg, menu_selected_color(), "age too");
    assert_eq!(screen[(4, 4)].fg, menu_dim_color(), "unselected rows dim");
}

#[test]
fn separator_reports_position_and_total() {
    let mut app = resume_app(&["one", "two", "three"]);
    app.overlays.resume_picker.as_mut().unwrap().selected = 1;
    let screen = paint(&app, 40);
    // 底部装饰：分隔线 + 提示 + 留白 ⇒ 分隔线在 h-3。
    let footer = row(&screen, 9, 40);
    assert!(footer.contains("─"), "{footer:?}");
    assert!(footer.contains(" 2/3 "), "{footer:?}");
    assert!(row(&screen, 10, 40).contains("enter resume"));
}

#[test]
fn empty_store_reads_no_sessions_yet() {
    let app = resume_app(&[]);
    let screen = paint(&app, 40);
    assert!(row(&screen, 4, 40).contains("No sessions yet"));
}

#[test]
fn unmatched_query_reads_no_results() {
    let mut app = resume_app(&["hello"]);
    app.overlays.resume_picker.as_mut().unwrap().query = "zzz".into();
    let screen = paint(&app, 40);
    assert!(row(&screen, 4, 40).contains("No results for your search"));
    let footer = row(&screen, 9, 40);
    assert!(
        !footer.contains('/') || !footer.contains("1/"),
        "no count: {footer:?}"
    );
}

#[test]
fn long_preview_is_cut_to_the_page_width() {
    let app = resume_app(&["a very long preview that cannot possibly fit"]);
    let screen = paint(&app, 24);
    let text = row(&screen, 4, 24);
    assert!(text.starts_with("❯ 5m ago"), "{text:?}");
    assert!(!text.contains("possibly"), "truncated: {text:?}");
}

#[test]
fn toolbar_sits_at_the_search_rows_right_edge() {
    let app = resume_app(&["hello"]);
    let screen = paint(&app, 80);
    let bar = row(&screen, 2, 80);
    assert!(bar.contains("Type to search"), "{bar:?}");
    // 的工具栏：生效值加方括号，两组标签对都显示。
    assert!(bar.contains("Filter: [Cwd] All"), "{bar:?}");
    assert!(bar.contains("Sort: [Updated] Created"), "{bar:?}");
    assert!(bar.trim_end().ends_with("Created"), "right-aligned");
}

#[test]
fn brackets_track_filter_and_sort_toggles() {
    let mut app = resume_app(&["hello"]);
    {
        let picker = app.overlays.resume_picker.as_mut().unwrap();
        picker.filter = zeroth_app::app::ResumeFilter::All;
        picker.sort = zeroth_app::app::ResumeSort::Created;
    }
    let screen = paint(&app, 80);
    let bar = row(&screen, 2, 80);
    assert!(bar.contains("Filter:  Cwd [All]"), "{bar:?}");
    assert!(bar.contains("Sort:  Updated [Created]"), "{bar:?}");
}

#[test]
fn narrow_search_row_uses_compact_toolbar() {
    let app = resume_app(&["hello"]);
    let screen = paint(&app, 50);
    let bar = row(&screen, 2, 50);
    // 的紧凑形式：标签加当前生效值。
    assert!(bar.contains("Filter:[Cwd]"), "{bar:?}");
    assert!(bar.contains("Sort:[Updated]"), "{bar:?}");
    // 连紧凑形式都放不下：工具栏整体去掉，搜索行保留。
    let screen = paint(&app, 30);
    let bar = row(&screen, 2, 30);
    assert!(bar.contains("Type to search"), "{bar:?}");
    assert!(!bar.contains("Filter:"), "{bar:?}");
}

#[test]
fn selection_tint_spans_the_row() {
    let mut app = resume_app(&["first message", "second message"]);
    app.overlays.resume_picker.as_mut().unwrap().selected = 1;
    let screen = paint(&app, 40);
    // 底色铺满整个选中行——从标记格到文字之后的补白
    //……
    assert_eq!(screen[(0, 5)].bg, resume_selected_bg());
    assert_eq!(screen[(20, 5)].bg, resume_selected_bg());
    assert_eq!(screen[(39, 5)].bg, resume_selected_bg());
    // ……未选中行保持普通背景。
    assert_ne!(screen[(0, 4)].bg, resume_selected_bg());
}

#[test]
fn age_column_follows_the_active_sort() {
    // 每行只显示当前排序键的时间：夹具里的行更新于 5 分钟前，但
    // 创建于 2 小时前。
    let mut app = resume_app(&["hello"]);
    let screen = paint(&app, 40);
    assert!(
        row(&screen, 4, 40).contains("5m ago"),
        "Updated sort: mtime age"
    );
    app.overlays.resume_picker.as_mut().unwrap().sort = zeroth_app::app::ResumeSort::Created;
    let screen = paint(&app, 40);
    assert!(
        row(&screen, 4, 40).contains("2h ago"),
        "Created sort: start age"
    );
}

#[test]
fn window_follows_a_selection_near_the_end() {
    let names: Vec<String> = (0..30).map(|i| format!("message number {i}")).collect();
    let views: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut app = resume_app(&views);
    app.overlays.resume_picker.as_mut().unwrap().selected = 29;
    let screen = paint(&app, 40);
    let window: String = (4..9).map(|y| row(&screen, y, 40)).collect();
    assert!(
        window.contains("message number 29"),
        "the window follows the selection: {window:?}"
    );
}

#[test]
fn window_centers_the_selection() {
    // 12 行屏幕给选择器留下 5 行正文（第 4..9 行）。列表中段时高亮停在
    // 中间行，上方与下方的会话都留在视野内，每按一次 ↓ 就滚入下一条——
    // 这是 `/model` 列表的 `centered_window`，不是贴边的 `menu_window`
    //（后者把高亮钉在底行，藏住了后面内容）。
    let names: Vec<String> = (0..30).map(|i| format!("message number {i}")).collect();
    let views: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut app = resume_app(&views);
    for selected in [15, 16] {
        app.overlays.resume_picker.as_mut().unwrap().selected = selected;
        let screen = paint(&app, 40);
        let window: Vec<String> = (4..9).map(|y| row(&screen, y, 40)).collect();
        assert!(
            window[2].starts_with("❯ "),
            "the selection rides the middle row: {window:?}"
        );
        for (offset, text) in window.iter().enumerate() {
            let expected = format!("message number {}", selected + offset - 2);
            assert!(
                text.trim_end().ends_with(&expected),
                "row {offset} shows session {expected:?}: {window:?}"
            );
        }
    }
}

// ===== /resume 会话选择器（docs/state/resume.md） =====

/// 打开选择器的应用：每个 preview 对应一个会话，时间统一为
/// 更新于 `5m ago`、创建于 `2h ago`，cwd 记为选择器自己的目录，路径依次
/// 为 `s0`、`s1`、……
fn resume_app(previews: &[&str]) -> App {
    let mut app = App::new();
    app.open_resume_picker(
        previews
            .iter()
            .enumerate()
            .map(|(i, preview)| zeroth_model::session::SessionSummary {
                path: std::path::PathBuf::from(format!("s{i}")),
                updated_secs: 300,
                created_secs: 7_200,
                cwd: "/repo".into(),
                cwd_exists: true,
                preview: (*preview).into(),
                ..Default::default()
            })
            .collect(),
        "/repo".into(),
    );
    app
}

#[test]
fn cut_preview_ends_with_an_ellipsis() {
    // 在单行列表里 preview 是用户区分会话的依据——被截断时必须明确
    // 显示省略号，而不是停在半个词上。
    let app = resume_app(&["a very long preview that cannot possibly fit"]);
    let screen = paint(&app, 24);
    let text = row(&screen, 4, 24);
    assert!(text.trim_end().ends_with('…'), "{text:?}");
}

#[test]
fn a_session_held_elsewhere_is_marked_in_use() {
    // 一个 rollout 只能有一个写者：正被别的进程开着的会话必须当场可见，
    // 而不是等用户选中回车后才被租约拒绝（`docs/state/resume.md`）。
    let mut app = resume_app(&["busy session"]);
    app.overlays
        .resume_picker
        .as_mut()
        .unwrap()
        .held
        .insert(std::path::PathBuf::from("s0"), 4242);
    let screen = paint(&app, 40);
    let text = row(&screen, 4, 40);
    assert!(text.contains("[in use]"), "{text:?}");
    // 宽屏的预览窗格说明原因，而不只是挂一个标签。
    let wide = paint(&app, 100);
    let mut explained = false;
    for y in 0..12 {
        if row(&wide, y, 100).contains("Open in another process") {
            explained = true;
        }
    }
    assert!(explained, "the preview pane names the holder");
}

// --- 鼠标：点击会话行（docs/state/resume.md） ------------------------------

#[test]
fn click_resolves_the_row_under_the_pointer() {
    // 正文是匹配项上的窗口，因此点击必须经过绘制时同一个窗口换算——
    // 不能直接当成匹配下标。
    let app = resume_app(&["one", "two", "three"]);
    let page = ratatui::layout::Rect::new(0, 0, 40, 12);
    // 正文从第 4 行开始（标题、空隙、搜索、空隙），高 12 - 7 = 5 行。
    assert_eq!(resume_row_at(&app, page, 4, 3), Some(0));
    assert_eq!(resume_row_at(&app, page, 5, 3), Some(1));
    assert_eq!(resume_row_at(&app, page, 6, 3), Some(2));
    assert_eq!(
        resume_row_at(&app, page, 7, 3),
        None,
        "past the last session"
    );
    assert_eq!(resume_row_at(&app, page, 3, 3), None, "the search line");
    assert_eq!(resume_row_at(&app, page, 0, 3), None, "the title");
    assert_eq!(
        resume_row_at(&app, page, 5, 40),
        None,
        "past the page's right edge"
    );
}

#[test]
fn click_accounts_for_the_scrolled_window() {
    // 会话多于行数：窗口以选中项为中心，所以首行并不对应第 0 个匹配。
    // 点击必须扣掉这段偏移。
    let names: Vec<String> = (0..20).map(|i| format!("session {i}")).collect();
    let views: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut app = resume_app(&views);
    if let Some(picker) = app.overlays.resume_picker.as_mut() {
        picker.selected = 10;
    }
    let page = ratatui::layout::Rect::new(0, 0, 40, 12);
    let body_h = 5usize;
    let start = super::super::menu::centered_window(20, 10, body_h);
    assert!(start > 0, "the fixture must actually scroll");
    assert_eq!(
        resume_row_at(&app, page, 4, 3),
        Some(start),
        "the first body row is the window's first match"
    );
    assert_eq!(resume_row_at(&app, page, 4 + 4, 3), Some(start + 4));
}

#[test]
fn empty_picker_offers_no_click_target() {
    let app = resume_app(&[]);
    let page = ratatui::layout::Rect::new(0, 0, 40, 12);
    assert_eq!(resume_row_at(&app, page, 4, 3), None);
}

#[test]
fn wide_screen_renders_split_preview_and_ignores_right_pane_clicks() {
    let mut app = App::new();
    app.open_resume_picker_for_project(
        vec![zeroth_model::session::SessionSummary {
            path: std::path::PathBuf::from("s0"),
            updated_secs: 300,
            created_secs: 7_200,
            cwd: "/old/moved/repo".into(),
            project_id: "git-remote:github.com/org/repo".into(),
            project_name: "repo".into(),
            model: "claude-sonnet".into(),
            message_count: 4,
            cwd_exists: false,
            snippet: vec![zeroth_model::session::SessionSnippet {
                is_user: true,
                text: "check why moved folder failed".into(),
            }],
            preview: "fix moved folder".into(),
        }],
        "/new/repo".into(),
        "git-remote:github.com/org/repo".into(),
        "repo".into(),
    );
    let mut screen = buffer(110, 16);
    render_resume_picker(screen.area, &mut screen, &app);
    let body_line = row(&screen, 4, 110);
    assert!(
        body_line.contains("│"),
        "宽屏应渲染左右分栏竖线: {body_line:?}"
    );
    let full_text: String = (0..16)
        .map(|y| row(&screen, y, 110))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(full_text.contains("Project:"), "{full_text}");
    assert!(full_text.contains("(moved)"), "{full_text}");
    assert!(full_text.contains("claude-sonnet"), "{full_text}");
    assert!(full_text.contains("You: check why moved"), "{full_text}");
    // 点击右侧预览窗格不选中任何会话行。
    assert_eq!(resume_row_at(&app, screen.area, 4, 80), None);
    // 点击左侧会话行可正确命中。
    assert_eq!(resume_row_at(&app, screen.area, 4, 5), Some(0));
}

#[test]
fn all_filter_renders_group_headers_and_skips_them_on_click() {
    let mut app = resume_app(&["first task"]);
    app.overlays.resume_picker.as_mut().unwrap().filter = zeroth_app::app::ResumeFilter::All;
    let screen = paint(&app, 60);
    let header = row(&screen, 4, 60);
    assert!(header.contains("▾ repo"), "{header:?}");
    assert_eq!(
        resume_row_at(&app, screen.area, 4, 5),
        None,
        "分组头不可点击"
    );
    assert_eq!(
        resume_row_at(&app, screen.area, 5, 5),
        Some(0),
        "会话行可点击"
    );
}
