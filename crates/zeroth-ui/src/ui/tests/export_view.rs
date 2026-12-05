//! `/export` 页面，以及它生成的纯文本导出
//! （`docs/ui/export.md`）。

use super::*;
use crate::ui::export_view::{export_menu_rows, export_view_lines};
use crate::ui::theme::{model_meta_color, model_selected_color};
use crate::ui::wrap::cols;
use zeroth_app::app::ExportTarget;

/// 带会话信息、一段对话，且已打开导出页的 app——最常见的形态。
fn session_with_page() -> App {
    let mut state = with_session();
    state.record_user_message("hello");
    state.open_export_picker();
    state
}

/// 高亮落在第 `selected` 行的导出页。
fn page_at(selected: usize) -> App {
    let mut state = session_with_page();
    state.menus.export_picker.as_mut().expect("open").selected = selected;
    state
}

/// 页面每行的纯文本。
fn page_rows(app: &App, width: u16) -> Vec<String> {
    export_view_lines(app, width).iter().map(plain).collect()
}

/// 是否为一整行横线。
fn is_horizontal_rule(row: &str) -> bool {
    let row = row.trim();
    !row.is_empty() && row.chars().all(|c| c == '─')
}

// ===== 页面本身 =====

#[test]
fn the_title_uses_the_shared_title_dress() {
    let rows = export_view_lines(&session_with_page(), 80);
    let title = rows
        .iter()
        .find(|line| plain(line).contains("Export conversation"))
        .expect("the title row");
    assert!(wears_the_title_dress(title), "{title:?}");
}

#[test]
fn a_closed_page_builds_nothing() {
    assert!(export_view_lines(&with_session(), 80).is_empty());
    assert_eq!(export_picker_height(&with_session(), 80, 200), None);
}

#[test]
fn the_frame_holds_title_blurb_rows_description_and_hint() {
    let rows = page_rows(&session_with_page(), 80);
    assert!(
        is_horizontal_rule(rows.first().expect("a top rule")),
        "top rule"
    );
    assert!(
        is_horizontal_rule(rows.last().expect("a bottom rule")),
        "bottom rule"
    );
    for expected in [
        "Export conversation",
        "as plain text",
        "❯ 1. Copy to clipboard",
        "  2. Save to file",
        "Copies the transcript to the system clipboard",
        "↑↓ navigate  enter select  esc close",
    ] {
        assert!(
            rows.iter().any(|row| row.contains(expected)),
            "{expected:?} is on the page: {rows:?}"
        );
    }
}

#[test]
fn each_row_carries_only_its_label() {
    // 列表里只有两个选项，一眼就能读完；每个选项做什么写在列表下方的
    // 说明里，而不是挂在行尾当从句。
    let rows = page_rows(&session_with_page(), 80);
    for expected in ["❯ 1. Copy to clipboard", "2. Save to file"] {
        assert!(
            rows.iter().any(|row| row.trim() == expected),
            "the row reads {expected:?} and nothing more: {rows:?}"
        );
    }
}

#[test]
fn the_description_tracks_the_highlight_and_names_file_and_directory() {
    // 列表下方是当前高亮行的说明（与 `/settings` 同一形状）：剪贴板行说明
    // 文字会去哪；文件行给出文件名的样式和落地的目录——即页脚展示的会话
    // cwd，用户在文件生成之前就知道该去哪里找。
    let clipboard = page_rows(&page_at(0), 100);
    assert!(
        clipboard
            .iter()
            .any(|row| row.contains("Copies the transcript to the system clipboard")),
        "{clipboard:?}"
    );
    assert!(
        !clipboard.iter().any(|row| row.contains("conversation-")),
        "the clipboard row says nothing about a file: {clipboard:?}"
    );
    let file = page_rows(&page_at(1), 100);
    assert!(
        file.iter()
            .any(|row| row.contains("conversation-YYYY-MM-DD-HHMMSS.txt")),
        "the file row names the file's shape: {file:?}"
    );
    assert!(
        file.iter().any(|row| row.contains("~/zeroth")),
        "the file row names the directory: {file:?}"
    );
    assert!(
        !file
            .iter()
            .any(|row| row.contains("Copies the transcript to the system clipboard")),
        "only the highlighted row's description shows: {file:?}"
    );
    // 边界尚未注入会话信息时，目录还没有可展示的形式——页面只能尽力描述。
    let mut bare_app = App::new();
    bare_app.record_user_message("hello");
    bare_app.open_export_picker();
    bare_app
        .menus
        .export_picker
        .as_mut()
        .expect("open")
        .selected = 1;
    let bare: Vec<String> = export_view_lines(&bare_app, 100)
        .iter()
        .map(plain)
        .collect();
    assert!(
        bare.iter().any(|row| row.contains("the working directory")),
        "{bare:?}"
    );
}

#[test]
fn the_selected_row_is_lit_whole() {
    // 调色板的规则：选中行整行用强调色点亮，另一行保持暗色墨迹。
    // 这里直接从 span 读取颜色，两种高亮位置都检查。
    for selected in 0..2 {
        let rows = export_view_lines(&page_at(selected), 80);
        for (i, label) in ["Copy to clipboard", "Save to file"].iter().enumerate() {
            let line = rows
                .iter()
                .find(|l| plain(l).contains(label))
                .unwrap_or_else(|| panic!("{label} row"));
            let marked = plain(line).contains('❯');
            assert_eq!(marked, i == selected, "{label}: the ❯ marks the selection");
            let span = line
                .spans
                .iter()
                .find(|s| s.content.contains(label))
                .expect("the label span");
            if i == selected {
                assert_eq!(span.style.fg, Some(model_selected_color()));
                assert!(span.style.add_modifier.contains(Modifier::BOLD));
            } else {
                assert_ne!(span.style.fg, Some(model_selected_color()));
            }
        }
        // 无论高亮在哪一行，列表下方的说明都保持暗色。
        let description = rows
            .iter()
            .find(|l| plain(l).contains("Copies the transcript") || plain(l).contains("Writes "))
            .expect("the description row");
        for span in description
            .spans
            .iter()
            .filter(|s| !s.content.trim().is_empty())
        {
            assert_eq!(span.style.fg, Some(model_meta_color()));
        }
    }
}

#[test]
fn the_page_stays_within_its_width() {
    for width in [20u16, 24, 40, 60, 80, 120] {
        for selected in 0..2 {
            for line in export_view_lines(&page_at(selected), width) {
                assert!(
                    cols(&plain(&line)) <= width as usize,
                    "width {width} selection {selected}: {:?} overflows",
                    plain(&line)
                );
            }
        }
    }
}

#[test]
fn no_two_blank_rows_are_ever_stacked() {
    for width in [30u16, 80] {
        for selected in 0..2 {
            let app = page_at(selected);
            let rows: Vec<String> = page_rows(&app, width)
                .iter()
                .map(|row| row.trim_end().to_string())
                .collect();
            for pair in rows.windows(2) {
                assert!(
                    !(pair[0].is_empty() && pair[1].is_empty()),
                    "width {width} selection {selected} stacked two blank rows: {rows:?}"
                );
            }
            // 也不许空行贴住横线：标题开启边框，提示收束边框。
            assert_frame_hugs_content(
                &format!("width {width} selection {selected}"),
                &export_view_lines(&app, width),
            );
        }
    }
}

#[test]
fn height_equals_the_line_count_clamped_to_the_terminal() {
    let app = session_with_page();
    let count = export_view_lines(&app, 80).len() as u16;
    assert_eq!(export_menu_rows(&app, 80), count);
    assert_eq!(
        export_picker_height(&app, 80, 200),
        Some(count),
        "an idle app has no strip above the page"
    );
    assert_eq!(
        export_picker_height(&app, 80, 6),
        Some(6),
        "clamped to a short terminal"
    );
}

#[test]
fn the_page_flows_like_the_rest_of_its_family() {
    // 终端太矮时，页面贴在底部，被跳过的那截顶部流入滚屏
    // （`docs/ui/view-flow.md`）。页面必须和 /donate 一样可流动，否则标题
    // 会被悄悄裁掉。
    let app = session_with_page();
    let page = export_view_lines(&app, 80).len();
    let flow = crate::ui::view_flow(&app, 80, 6, 1000).expect("flows on a 6-row terminal");
    assert_eq!(flow.lines.len(), page - 6, "the skipped top flows");
}

#[test]
fn render_paints_every_line_and_seats_the_cursor_on_the_marker() {
    let app = session_with_page();
    let height = export_picker_height(&app, 80, 200).unwrap();
    let mut buf = buffer(80, height);
    render_export_picker(buf.area, &mut buf, &app);
    assert!(row(&buf, 0, 80).starts_with('─'));
    let painted: Vec<String> = (0..height).map(|y| row(&buf, y, 80)).collect();
    for expected in ["Copy to clipboard", "Save to file"] {
        assert!(
            painted.iter().any(|r| r.contains(expected)),
            "{expected} painted: {painted:?}"
        );
    }
    // 页面没有任何文本输入——遵循 /donate 的规则：完全不显示硬件光标，
    // 但 *座位* 仍跟着高亮的 ❯ 行移动。
    assert!(
        !cursor_visible(&app),
        "a read-only page has nothing for a cursor to point at"
    );
    let area = Rect::new(0, 0, 80, height);
    let marker_row = (0..height)
        .find(|&y| row(&buf, y, 80).trim_start().starts_with('❯'))
        .expect("the selected row wears the marker");
    assert_eq!(
        cursor_position(area, &app),
        (2, marker_row),
        "the seat is the highlighted row's marker"
    );
    // 高亮换行，座位也跟着换。
    let app = page_at(1);
    let mut buf = buffer(80, height);
    render_export_picker(buf.area, &mut buf, &app);
    let moved_marker = (0..height)
        .find(|&y| row(&buf, y, 80).trim_start().starts_with('❯'))
        .expect("the marker moved");
    assert_eq!(moved_marker, marker_row + 1);
    assert_eq!(cursor_position(area, &app), (2, moved_marker));
}

// ===== 导出文本 =====

/// 导出的各行，去掉末尾换行。
fn exported_rows(app: &App, width: u16) -> Vec<String> {
    let text = export_text(app, width);
    assert!(
        text.ends_with('\n'),
        "the export ends in a newline: {text:?}"
    );
    assert!(
        !text.ends_with("\n\n"),
        "…exactly one, no trailing blank rows: {text:?}"
    );
    text.lines().map(str::to_string).collect()
}

#[test]
fn export_text_renders_the_transcript_in_order_as_plain_text() {
    // Ctrl+O 展示的内容，落成文本：每条消息、每次工具调用的**完整**输出，
    // 按发生顺序排列——只去掉样式，别的一概不变。
    let app = transcript_fixture();
    let rows = exported_rows(&app, 80);
    let position = |needle: &str| {
        rows.iter()
            .position(|row| row.contains(needle))
            .unwrap_or_else(|| panic!("{needle:?} is in the export: {rows:?}"))
    };
    assert!(rows.iter().any(|row| row == "❯ hello"), "{rows:?}");
    assert!(rows.iter().any(|row| row == "● let me check"), "{rows:?}");
    assert!(rows.iter().any(|row| row == "● Read(f)"), "{rows:?}");
    assert!(rows.iter().any(|row| row == "● all done"), "{rows:?}");
    assert!(position("hello") < position("let me check"));
    assert!(position("let me check") < position("Read(f)"));
    assert!(position("Read(f)") < position("L1"));
    assert!(position("L1") < position("L2") && position("L2") < position("L3"));
    assert!(position("L3") < position("all done"));
    // 必须与转录自身的文字完全一致：Ctrl+O 在本宽度下构建的每一行——包括
    // 旗帜——都去掉单元格携带的填充，尾部空行丢弃。
    let mut expected: Vec<String> = transcript_lines(&app, 80)
        .iter()
        .map(|l| plain(l).trim_end().to_string())
        .collect();
    while expected.last().is_some_and(String::is_empty) {
        expected.pop();
    }
    assert_eq!(
        rows, expected,
        "the export is the transcript's rows verbatim"
    );
    // 旗帜打头：标题行位于开场块中，先于第一个空行和第一条消息。
    // 标题占据哪一行美术取决于旗帜的元数据行数——无会话信息时两行，
    // 叠在三行吉祥物上——所以只能说“在对话之前”，而不是“第 0 行”。
    let title = position("Zeroth (v");
    let first_blank = rows
        .iter()
        .position(String::is_empty)
        .expect("a blank under the banner");
    assert!(
        title < first_blank && first_blank < position("❯ hello"),
        "{rows:?}"
    );
}

#[test]
fn export_text_starts_with_the_startup_banner() {
    // 导出就是 Ctrl+O 页面自上而下的文本——而该页面以终端启动时的旗帜
    // 开场：吉祥物旁边写着 `Zeroth (v…)`、cwd、`/ commands   @ files
    //   ? shortcuts` 提示，空一行，然后才是对话。
    let mut app = with_session();
    app.record_user_message("hello");
    let rows = exported_rows(&app, 80);
    let position = |needle: &str| {
        rows.iter()
            .position(|row| row.contains(needle))
            .unwrap_or_else(|| panic!("{needle:?} is in the export: {rows:?}"))
    };
    assert!(
        !rows[0].trim().is_empty(),
        "the export opens on the banner's first row: {rows:?}"
    );
    let banner = position("Zeroth (v");
    let hello = position("❯ hello");
    assert!(banner < hello, "{rows:?}");
    assert_eq!(
        rows[hello - 1],
        "",
        "one blank between the banner and the conversation"
    );
    assert!(
        rows[..hello].iter().all(|row| row == row.trim_end()),
        "the banner rows lose their screen padding too: {rows:?}"
    );
}

#[test]
fn export_text_has_no_trailing_whitespace_anywhere() {
    // 用户气泡在屏幕上会补齐整行宽度，时间戳右对齐；写进文本文件后，
    // 这些填充只是会被 diff 看见的噪声。
    let app = transcript_fixture();
    for row in exported_rows(&app, 80) {
        assert_eq!(row, row.trim_end(), "{row:?}");
    }
}

#[test]
fn export_text_keeps_the_live_tail() {
    // 回合进行中，导出也要带上 Ctrl+O 正在展示的东西：尚未完成的回复
    // 和正在运行的工具。
    let mut app = App::new();
    app.record_user_message("q");
    app.begin_stream();
    app.push_chunk("partial answer");
    app.flush_streaming_segment();
    app.start_tool("Bash", "ls", None);
    let rows = exported_rows(&app, 80);
    assert!(
        rows.iter().any(|row| row.contains("partial answer")),
        "{rows:?}"
    );
    assert!(rows.iter().any(|row| row == "● Bash(ls)"), "{rows:?}");
}

#[test]
fn export_text_wraps_to_the_requested_width() {
    // 导出文本就是终端宽度下的转录——所见即所得——所以长回复在该宽度
    // 换行，且没有一行越界。
    let mut app = App::new();
    app.record_user_message("q");
    app.begin_stream();
    app.push_chunk(&"word ".repeat(60));
    app.finish_stream();
    for width in [40u16, 80] {
        let rows = exported_rows(&app, width);
        assert!(
            rows.iter().all(|row| cols(row) <= width as usize),
            "width {width}: {rows:?}"
        );
        assert!(
            rows.iter().filter(|row| row.contains("word")).count() > 1,
            "the reply wrapped at {width}: {rows:?}"
        );
    }
}

#[test]
fn export_text_in_an_agent_view_is_that_agents_transcript() {
    // 导出针对的是屏幕上正在看的对话：在子 agent 的会话视图里，那就是
    // 该 agent 自己的转录，而不是主 agent 的（沿用 `/copy` 规则，
    // `docs/agents/agent-view-streaming.md`）。
    let mut app = with_session();
    app.record_user_message("lead question");
    app.begin_stream();
    app.start_agent_group(
        false,
        &[zeroth_model::events::AgentSpec {
            id: "a1".into(),
            description: "Fetch Warsaw".into(),
            agent_type: "general-purpose".into(),
            prompt: "warsaw?".into(),
            background: false,
            call_id: None,
            arguments: None,
        }],
    );
    app.apply_agent_event(
        "a1",
        &zeroth_model::events::StreamEvent::Chunk("agent answer".to_string()),
    );
    app.open_agent_view("a1");
    let text = export_text(&app, 80);
    assert!(text.contains("warsaw?"), "the agent's prompt: {text:?}");
    assert!(text.contains("agent answer"), "the agent's reply: {text:?}");
    assert!(
        !text.contains("lead question"),
        "never the lead's conversation: {text:?}"
    );
    assert!(
        text.contains("Zeroth (v") && text.find("Zeroth (v") < text.find("warsaw?"),
        "the agent's page opens with the banner too: {text:?}"
    );
    let _ = ExportTarget::File;
}
