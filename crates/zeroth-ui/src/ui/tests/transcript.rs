//! Coverage for the Ctrl+O pager overlay, its cache, and the transcript walks
//! (`docs/ui/tool-view-performance.md`, `docs/input/backtrack.md`).

use super::*;
use crate::ui::theme::{
    QUEUED_INDENT, TOOL_VIEW_FOOTER_ROWS, TOOL_VIEW_TITLE, TOOL_VIEW_TITLE_ROWS, timestamp_color,
};
use crate::ui::transcript::scroll_into_view;
use crate::ui::wrap::cols;
use zeroth_app::app::Theme;

/// Trimmed plain text of every line, for row-level comparisons.
fn plain_rows(lines: &[Line]) -> Vec<String> {
    lines
        .iter()
        .map(|line| plain(line).trim_end().to_string())
        .collect()
}

/// The overlay's rows at `width`, trimmed.
fn overlay_rows(app: &App, width: u16) -> Vec<String> {
    plain_rows(&transcript_lines(app, width))
}

/// Rows `app` draws below the banner and its spacer.
fn rows_below_banner(app: &App, width: u16) -> Vec<String> {
    let skip = header_lines(app, width).len() + 1;
    plain_rows(&transcript_lines(app, width))
        .into_iter()
        .skip(skip)
        .collect()
}

/// A `Role::Shell` history message with no clock stamp.
fn shell_header(text: &str) -> HistoryItem {
    HistoryItem::Message(Message {
        role: Role::Shell,
        text: text.to_owned(),
        timestamp: String::new(),
        images: Vec::new(),
    })
}

/// Every row the buffer holds, joined with newlines.
fn buffer_dump(buf: &Buffer, width: u16) -> String {
    (0..buf.area.height)
        .map(|y| row(buf, y, width))
        .collect::<Vec<_>>()
        .join("\n")
}

/// `true` when some row contains `needle`.
fn any_row_has(rows: &[String], needle: &str) -> bool {
    rows.iter().any(|r| r.contains(needle))
}

fn position_of(rows: &[String], needle: &str) -> usize {
    rows.iter()
        .position(|r| r.contains(needle))
        .unwrap_or_else(|| panic!("no row mentions {needle}: {rows:?}"))
}

#[test]
fn overlay_walk_keeps_message_and_tool_order() {
    let app = transcript_fixture();
    let rows = overlay_rows(&app, 80);

    // All three conversation segments survive the move to the overlay.
    for header in ["❯ hello", "● let me check", "● all done"] {
        assert!(rows.iter().any(|r| r == header), "lost {header}: {rows:?}");
    }
    // Tool output is never collapsed here.
    assert!(rows.iter().any(|r| r == "● Read(f)"), "{rows:?}");
    for line in ["L1", "L2", "L3"] {
        assert!(
            any_row_has(&rows, line),
            "output line {line} missing: {rows:?}"
        );
    }
    // Chronology: user, text, tool with output, text.
    assert!(position_of(&rows, "hello") < position_of(&rows, "let me check"));
    assert!(position_of(&rows, "let me check") < position_of(&rows, "Read(f)"));
    assert!(position_of(&rows, "L3") < position_of(&rows, "all done"));
}

#[test]
fn overlay_includes_the_live_reply_and_running_tool() {
    let mut app = App::new();
    app.record_user_message("q");
    app.begin_stream();
    app.push_chunk("partial answer");
    assert!(
        any_row_has(&overlay_rows(&app, 80), "partial answer"),
        "the in-progress reply should be visible"
    );

    app.flush_streaming_segment();
    app.start_tool("Bash", "ls", None);
    let rows = overlay_rows(&app, 80);
    assert!(rows.iter().any(|r| r == "● Bash(ls)"), "{rows:?}");
    assert!(
        rows.iter().any(|r| r.to_lowercase().contains("running")),
        "a running tool needs its state row: {rows:?}"
    );
}

#[test]
fn queued_backlog_renders_after_the_live_tail() {
    let mut app = App::new();
    app.record_user_message("q");
    app.begin_stream();
    app.push_chunk("partial");
    app.composer.queued.push_back(batch(&["world"]));
    app.composer
        .queued
        .push_back(QueuedTurn::Shell("ls".into()));

    let rows = overlay_rows(&app, 80);
    assert!(
        position_of(&rows, "partial") < position_of(&rows, "❯ world"),
        "queued entries belong below the live tail: {rows:?}"
    );
    assert!(
        position_of(&rows, "❯ world") < position_of(&rows, "! ls"),
        "queue order should be preserved: {rows:?}"
    );
    let user_at = position_of(&rows, "❯ world");
    assert_eq!(
        rows[user_at],
        format!("{QUEUED_INDENT}❯ world"),
        "queued users copy the inline strip's inset"
    );
    assert_eq!(
        rows[user_at + 1].trim(),
        "",
        "one blank row separates queued entries"
    );
}

#[test]
fn empty_overlay_opens_with_placeholder_under_the_banner() {
    let app = App::new();
    let lines = transcript_lines(&app, 80);
    let first_body = header_lines(&app, 80).len() + 1;
    let text = plain(&lines[first_body]).to_lowercase();
    assert!(text.contains("nothing"), "placeholder missing: {text:?}");
}

#[test]
fn cached_build_is_reused_for_scrolling_and_rebuilt_on_change() {
    let mut app = transcript_fixture();
    let mut cache = TranscriptCache::new();

    assert_eq!(cache.lines(&app, 80), transcript_lines(&app, 80).as_slice());
    assert_eq!(cache.builds, 1, "the first read must build");

    // Viewport-only work (scrolling) never rebuilds.
    cache.line_count(&app, 80);
    cache.lines(&app, 80);
    cache.selection(&app, 80);
    assert_eq!(cache.builds, 1, "scrolling should hit the cache");

    app.record_user_message("a brand new question");
    assert_eq!(cache.lines(&app, 80), transcript_lines(&app, 80).as_slice());
    assert_eq!(cache.builds, 2, "new history must invalidate");

    assert_eq!(cache.lines(&app, 40), transcript_lines(&app, 40).as_slice());
    assert_eq!(cache.builds, 3, "resizing must invalidate");

    cache.clear();
    cache.lines(&app, 40);
    assert_eq!(cache.builds, 1, "clear() drops the counter too");
}

#[test]
fn running_bash_output_invalidates_the_cache() {
    let mut app = App::new();
    app.begin_stream();
    app.start_tool("Bash", "make", None);
    let mut cache = TranscriptCache::new();
    let _ = cache.lines(&app, 80);
    let builds_before = cache.builds;

    app.push_tool_output("compiling module_a\n");
    let lines = cache.lines(&app, 80).to_vec();
    assert!(
        cache.builds > builds_before,
        "streamed output must rebuild the overlay"
    );
    let shown: Vec<String> = lines.iter().map(plain).collect();
    assert!(
        shown.iter().any(|l| l.contains("compiling module_a")),
        "new streamed rows are missing: {shown:?}"
    );

    // Another chunk behaves the same and stays equal to a fresh build.
    let builds_before = cache.builds;
    app.push_tool_output("compiling module_b\n");
    assert_eq!(cache.lines(&app, 80), transcript_lines(&app, 80).as_slice());
    assert!(
        cache.builds > builds_before,
        "every chunk should refresh the cache"
    );
}

#[test]
fn in_place_screen_redraw_invalidates_the_cache() {
    let mut app = App::new();
    app.begin_stream();
    app.start_tool("Bash", "sudo pacman -Syy", None);
    app.push_tool_screen("", " extra  45%");
    let mut cache = TranscriptCache::new();
    let _ = cache.lines(&app, 80);

    app.push_tool_screen("", " extra  46%");
    let texts: Vec<String> = cache.lines(&app, 80).iter().map(plain).collect();
    assert!(
        texts.iter().any(|l| l.contains("46%")) && !texts.iter().any(|l| l.contains("45%")),
        "the redrawn screen should replace the old frame: {texts:?}"
    );
}

#[test]
fn commits_append_but_never_re_render_the_frozen_prefix() {
    let mut app = transcript_fixture();
    let mut cache = TranscriptCache::new();
    let _ = cache.lines(&app, 80);
    let first_render = cache.item_renders;
    assert_eq!(
        first_render,
        app.conversation.history.len(),
        "each history item should render exactly once on the initial build"
    );

    app.record_user_message("appended later");
    assert_eq!(cache.lines(&app, 80), transcript_lines(&app, 80).as_slice());
    assert_eq!(
        cache.item_renders,
        first_render + 1,
        "only the appended item may render"
    );

    let _ = cache.lines(&app, 80);
    assert_eq!(
        cache.item_renders,
        first_render + 1,
        "a scroll must not render anything"
    );
}

#[test]
fn streaming_reply_leaves_history_rows_alone() {
    let mut app = transcript_fixture();
    let mut cache = TranscriptCache::new();
    let _ = cache.lines(&app, 80);
    let renders_before = cache.item_renders;

    app.begin_stream();
    for chunk in ["stream", "ing 1", " and 2"] {
        app.push_chunk(chunk);
        assert_eq!(cache.lines(&app, 80), transcript_lines(&app, 80).as_slice());
    }
    assert_eq!(
        cache.item_renders, renders_before,
        "chunks may only touch the live tail"
    );
}

#[test]
fn stepping_the_backtrack_selection_restyles_without_rendering() {
    let mut app = transcript_fixture();
    app.record_user_message("second question");
    let mut cache = TranscriptCache::new();
    let _ = cache.lines(&app, 80);
    let renders_before = cache.item_renders;

    for ordinal in [Some(1), Some(0), None, Some(1)] {
        app.composer.backtrack.selected = ordinal;
        assert_eq!(
            cache.lines(&app, 80),
            transcript_lines(&app, 80).as_slice(),
            "ordinal {ordinal:?} should match a fresh walk"
        );
        assert_eq!(
            cache.selection(&app, 80),
            transcript_selection(&app, 80),
            "ordinal {ordinal:?} should produce the same range"
        );
    }
    assert_eq!(
        cache.item_renders, renders_before,
        "highlighting is a restyle, never a render"
    );
}

#[test]
fn same_length_history_replacement_invalidates_the_cache() {
    let mut app = App::new();
    app.record_user_message("first try");
    let mut cache = TranscriptCache::new();
    let _ = cache.lines(&app, 80);

    app.begin_stream();
    assert_eq!(
        app.interrupt_turn(0),
        Some(zeroth_app::app::InterruptedTurn::Undone),
        "an interrupt with no output should undo the submission"
    );
    app.record_user_message("second try");
    let lines = cache.lines(&app, 80).to_vec();
    assert_eq!(lines, transcript_lines(&app, 80), "stale rows were served");

    let flat: String = lines.iter().map(plain).collect::<Vec<_>>().join("\n");
    assert!(flat.contains("second try"), "{flat:?}");
    assert!(!flat.contains("first try"), "{flat:?}");
}

#[test]
fn warm_prebuilds_every_item_for_a_free_open() {
    let mut app = transcript_fixture();
    let mut cache = TranscriptCache::new();
    cache.warm(&app, 80);
    let renders_after_warm = cache.item_renders;
    assert_eq!(
        renders_after_warm,
        app.conversation.history.len(),
        "warm should render every item"
    );
    assert_eq!(cache.lines(&app, 80), transcript_lines(&app, 80).as_slice());
    assert_eq!(
        cache.item_renders, renders_after_warm,
        "opening after warm should render nothing"
    );

    // Replacing the session history makes the next warm rebuild.
    let loaded = transcript_fixture().conversation.history.clone();
    app.load_session(loaded);
    cache.warm(&app, 80);
    assert_eq!(cache.lines(&app, 80), transcript_lines(&app, 80).as_slice());

    // A closed-overlay resize defers the width rebuild…
    let renders_after_load = cache.item_renders;
    cache.warm(&app, 40);
    assert_eq!(
        cache.item_renders, renders_after_load,
        "warm should not pay for a width change"
    );
    // …until the first real access at the new width.
    assert_eq!(cache.lines(&app, 40), transcript_lines(&app, 40).as_slice());
}

#[test]
fn compact_pager_matches_the_renderer_at_every_viewport() {
    let mut app = transcript_fixture();
    app.begin_stream();
    app.start_tool("Write", "tasks.tsx", None);
    let code = "const task = <button title=\"你好 👩‍💻\">Done</button>;\n".repeat(80);
    app.end_tool(&zeroth_tools::write_report("tasks.tsx", &code), true);
    app.push_chunk("A [link](https://example.com) and **a live reply**.");
    let mut cache = TranscriptCache::new();

    for theme in [Theme::default(), Theme::Ansi, Theme::Dracula] {
        with_theme(theme, || {
            for width in [1, 17, 80, 120] {
                cache.warm(&app, width);
                let lines = transcript_lines(&app, width);
                for height in [1, 3, 4, 12, 40] {
                    for scroll in [0, 5, lines.len() / 2, usize::MAX] {
                        app.pager.tool_scroll = scroll;
                        let mut expected = buffer(width, height);
                        render_tool_view(expected.area, &mut expected, &app, &lines);
                        let mut actual = buffer(width, height);
                        cache.render(actual.area, &mut actual, &app);
                        assert_eq!(actual, expected, "{width}x{height} at scroll {scroll}");
                        assert!(
                            cache.expanded.is_none(),
                            "the pager should own only compact rows"
                        );
                    }
                }
            }
        });
    }

    cache.warm(&app, 120);
    let renders_before = cache.item_renders;
    let mut actual = buffer(120, 40);
    cache.render(actual.area, &mut actual, &app);
    assert_eq!(
        cache.item_renders, renders_before,
        "scrolling must reuse the warm prefix"
    );
}

#[test]
fn owned_rows_and_backtracking_agree_with_the_renderer() {
    let mut app = transcript_fixture();
    let mut cache = TranscriptCache::new();
    cache.lines(&app, 80);
    assert!(cache.expanded.is_some(), "owned access exposes every row");

    for ordinal in [Some(0), None] {
        app.composer.backtrack.selected = ordinal;
        let mut expected = buffer(80, 24);
        render_tool_view(
            expected.area,
            &mut expected,
            &app,
            &transcript_lines(&app, 80),
        );
        let mut actual = buffer(80, 24);
        cache.render(actual.area, &mut actual, &app);
        assert_eq!(actual, expected);
        assert!(cache.expanded.is_none(), "the pager should drop owned rows");
    }
    assert_eq!(cache.lines(&app, 80), transcript_lines(&app, 80));

    app.record_user_message("appended after owned access");
    cache.warm(&app, 80);
    assert!(
        cache.expanded.is_none(),
        "a commit should invalidate owned rows"
    );
    assert_eq!(cache.lines(&app, 80), transcript_lines(&app, 80));
}

#[test]
fn pager_paints_title_body_and_full_output() {
    let app = transcript_fixture();
    let mut buf = buffer(40, 24);
    let lines = transcript_lines(&app, buf.area.width);
    render_tool_view(buf.area, &mut buf, &app, &lines);
    let all = buffer_dump(&buf, 40);

    assert!(all.contains(TOOL_VIEW_TITLE), "no title: {all:?}");
    assert!(
        all.contains(zeroth_model::APP_VERSION),
        "banner missing: {all:?}"
    );
    assert!(all.contains("hello"), "user row missing: {all:?}");
    assert!(
        all.contains("let me check") && all.contains("all done"),
        "assistant rows missing: {all:?}"
    );
    assert!(all.contains("Read(f)"), "tool header missing: {all:?}");
    assert!(
        all.contains("L1") && all.contains("L2"),
        "tool output missing: {all:?}"
    );
}

#[test]
fn pager_chrome_has_tiled_title_separator_and_hints() {
    let app = transcript_fixture();
    let mut buf = buffer(40, 24);
    let lines = transcript_lines(&app, buf.area.width);
    render_tool_view(buf.area, &mut buf, &app, &lines);

    let title = row(&buf, 0, 40);
    assert!(
        title.starts_with("/ Transcript / / "),
        "slash tiling lost: {title:?}"
    );

    // Rows 1..=19 are body; the separator lands at 24 - 4.
    let separator = row(&buf, 20, 40);
    assert!(separator.starts_with('─'), "{separator:?}");
    assert!(
        separator.contains(" 100% "),
        "a fitting transcript pins at 100%: {separator:?}"
    );
    assert!(
        separator.ends_with('─'),
        "one dash should follow the percentage: {separator:?}"
    );

    let keys = row(&buf, 21, 40);
    assert!(
        keys.contains("to scroll") && keys.contains("pgup/pgdn"),
        "{keys:?}"
    );
    let closing = row(&buf, 22, 40);
    assert!(closing.contains("q/esc/ctrl+o to quit"), "{closing:?}");
    assert_eq!(row(&buf, 23, 40).trim(), "", "last row should be blank");
}

#[test]
fn body_below_content_is_tilde_filled() {
    let mut app = App::new();
    app.record_user_message("hi");
    let mut buf = buffer(40, 24);
    let lines = transcript_lines(&app, buf.area.width);
    render_tool_view(buf.area, &mut buf, &app, &lines);

    // Banner chrome + message + spacer occupy the top of the 19-row body.
    let chrome = header_lines(&app, 40).len() + 1;
    let message_row = 1 + chrome as u16;
    let shown = row(&buf, message_row, 40);
    assert!(shown.contains("❯ hi"), "{shown:?}");
    for y in (message_row + 2)..=19 {
        assert_eq!(row(&buf, y, 40).trim_end(), "~", "row {y} should be filler");
    }
}

#[test]
fn separator_percentage_follows_scroll() {
    let mut app = App::new();
    app.start_tool("Read", "f", None);
    let output = (0..20)
        .map(|i| format!("line{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    app.end_tool(&output, true);

    let mut buf = buffer(40, 12);
    let lines = transcript_lines(&app, buf.area.width);
    render_tool_view(buf.area, &mut buf, &app, &lines);
    let at_top = row(&buf, 8, 40);
    assert!(at_top.contains(" 0% "), "{at_top:?}");

    app.pager.tool_scroll = usize::MAX;
    let mut buf = buffer(40, 12);
    let lines = transcript_lines(&app, buf.area.width);
    render_tool_view(buf.area, &mut buf, &app, &lines);
    let at_bottom = row(&buf, 8, 40);
    assert!(at_bottom.contains(" 100% "), "{at_bottom:?}");
}

#[test]
fn scrolling_reveals_later_output_and_hides_the_first_line() {
    let mut app = App::new();
    app.start_tool("Read", "f", None);
    let output = (0..20)
        .map(|i| format!("line{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    app.end_tool(&output, true);
    app.nav.view = zeroth_model::types::View::ToolOutput;
    app.pager.tool_scroll = 9;

    let mut buf = buffer(40, 8);
    let lines = transcript_lines(&app, buf.area.width);
    render_tool_view(buf.area, &mut buf, &app, &lines);
    let all = buffer_dump(&buf, 40);
    assert!(
        !all.contains("line0"),
        "line0 should be scrolled away: {all:?}"
    );
    assert!(all.contains("line"), "later output should remain: {all:?}");
}

#[test]
fn max_scroll_discounts_the_pager_chrome() {
    let app = transcript_fixture();
    let total = transcript_lines(&app, 40).len();
    let screen_height = 10u16;
    let body = (screen_height - TOOL_VIEW_TITLE_ROWS - TOOL_VIEW_FOOTER_ROWS) as usize;
    assert_eq!(
        tool_view_max_scroll(&app, 40, screen_height),
        total.saturating_sub(body)
    );
}

#[test]
fn user_stamp_gets_its_own_right_aligned_row() {
    let mut app = App::new();
    app.conversation.history = stamped_history();
    let width = 60u16;
    let texts: Vec<String> = transcript_lines(&app, width).iter().map(plain).collect();

    let header = texts
        .iter()
        .position(|t| t.trim_end() == "❯ hi")
        .expect("the user header should not carry the stamp");
    assert_eq!(
        texts[header + 1].trim_end(),
        "",
        "a blank row should sit between message and stamp"
    );
    let stamp = &texts[header + 2];
    assert_eq!(stamp.trim(), STAMP, "the stamp should stand alone");
    assert_eq!(
        cols(stamp),
        width as usize,
        "the stamp should touch the right edge: {stamp:?}"
    );
}

#[test]
fn user_stamp_uses_the_dim_timestamp_colour() {
    let mut app = App::new();
    app.conversation.history = stamped_history();
    let stamp_line = transcript_lines(&app, 60)
        .into_iter()
        .find(|l| plain(l).trim() == STAMP)
        .expect("no user stamp row");
    let span = stamp_line
        .spans
        .iter()
        .find(|s| s.content.contains(STAMP))
        .expect("no stamp span");
    assert_eq!(span.style.fg, Some(timestamp_color()));
}

#[test]
fn no_stamp_row_when_the_clock_was_never_injected() {
    let mut app = App::new();
    app.conversation.history = vec![msg(Role::User, "hi"), msg(Role::Assistant, "hello")];
    assert_eq!(rows_below_banner(&app, 60), vec!["❯ hi", "", "● hello", ""]);
}

#[test]
fn shell_cell_in_overlay_has_dark_header_and_full_output() {
    let mut app = App::new();
    let output = ('a'..='f')
        .map(|c| c.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    let mut call = tool("ls", "", ToolStatus::Ok, &output);
    call.shell = true;
    app.conversation.history = vec![shell_header("ls"), HistoryItem::Tool(call)];

    let texts = overlay_rows(&app, 60);
    assert!(
        texts.contains(&"! ls".to_string()),
        "dark header: {texts:?}"
    );
    assert!(
        !texts.iter().any(|t| t.starts_with("● ls")),
        "the overlay should not add a bullet header: {texts:?}"
    );
    assert!(texts.contains(&"  ⎿  a".to_string()), "{texts:?}");
    assert!(
        texts.contains(&"     f".to_string()),
        "the last output row was capped: {texts:?}"
    );
    assert!(
        !any_row_has(&texts, "ctrl+o to expand"),
        "an expand view needs no expand hint: {texts:?}"
    );
}

#[test]
fn shell_cell_keeps_output_flush_in_the_overlay() {
    let mut call = tool("pwd", "", ToolStatus::Ok, "/home");
    call.shell = true;
    let mut app = App::new();
    app.conversation.history = vec![shell_header("pwd"), HistoryItem::Tool(call)];
    assert_eq!(rows_below_banner(&app, 40), vec!["! pwd", "  ⎿  /home", ""]);
}

#[test]
fn running_shell_output_starts_directly_under_its_header() {
    let mut app = App::new();
    app.begin_shell("sleep 5");
    let texts = overlay_rows(&app, 40);
    let header = texts
        .iter()
        .position(|t| t == "! sleep 5")
        .expect("the shell header should be present");
    assert_eq!(
        texts[header + 1],
        "  ⎿  Running…",
        "running output should be flush: {texts:?}"
    );
}

#[test]
fn backend_tools_keep_a_blank_spacer() {
    let app = transcript_fixture();
    let texts = overlay_rows(&app, 80);
    let message = texts
        .iter()
        .position(|t| t == "● let me check")
        .expect("the assistant message should be present");
    assert_eq!(texts[message + 1], "", "backend tools get a spacer");
    assert_eq!(texts[message + 2], "● Read(f)", "then the tool header");
}

#[test]
fn selected_message_is_reversed_row_by_row() {
    let mut app = backtrack_app();
    app.composer.backtrack.selected = Some(0);
    let lines = transcript_lines(&app, 40);
    let range = transcript_selection(&app, 40).expect("no selection range");
    assert!(
        plain(&lines[range.start]).contains("first"),
        "the range should start at the selected message"
    );
    for (index, line) in lines.iter().enumerate() {
        let reversed = line.style.add_modifier.contains(Modifier::REVERSED);
        assert_eq!(
            reversed,
            range.contains(&index),
            "row {index} reversal should match the range"
        );
    }
}

#[test]
fn selection_tracks_the_stepped_ordinal() {
    let mut app = backtrack_app();
    app.composer.backtrack.selected = Some(1);
    let lines = transcript_lines(&app, 40);
    let range = transcript_selection(&app, 40).expect("no selection range");
    assert!(
        plain(&lines[range.start]).contains("second"),
        "the range should follow the second entry"
    );
}

#[test]
fn no_selection_means_no_reversed_rows() {
    let app = backtrack_app();
    assert!(transcript_selection(&app, 40).is_none());
    for line in transcript_lines(&app, 40) {
        assert!(!line.style.add_modifier.contains(Modifier::REVERSED));
    }
}

#[test]
fn scroll_into_view_only_moves_an_offscreen_target() {
    assert_eq!(scroll_into_view(10, &(2..4), 5), 2, "above: align at top");
    assert_eq!(scroll_into_view(0, &(8..10), 5), 5, "below: minimal move");
    assert_eq!(scroll_into_view(2, &(3..6), 5), 2, "visible: stay");
    assert_eq!(scroll_into_view(0, &(4..20), 5), 4, "taller: align at top");
}

#[test]
fn backtrack_scroll_targets_the_selected_range() {
    let mut app = backtrack_app();
    app.composer.backtrack.selected = Some(0);
    app.pager.tool_scroll = 50;
    let scroll = backtrack_scroll(&app, 40, 24).expect("expected a scroll decision");
    let range = transcript_selection(&app, 40).unwrap();
    assert_eq!(scroll, range.start, "should scroll to the highlight");
    assert!(
        backtrack_scroll(&App::new(), 40, 24).is_none(),
        "no selection means no scroll"
    );
}

#[test]
fn previewing_swaps_the_hint_row() {
    let mut app = backtrack_app();
    let mut buf = buffer(80, 16);
    let lines = transcript_lines(&app, buf.area.width);
    render_tool_view(buf.area, &mut buf, &app, &lines);
    let idle = buffer_dump(&buf, 80);
    assert!(
        idle.contains("q/ctrl+o to quit") && idle.contains("esc to edit prev"),
        "idle hints should mention both quits: {idle:?}"
    );

    app.composer.backtrack.selected = Some(1);
    let mut buf = buffer(80, 16);
    let lines = transcript_lines(&app, buf.area.width);
    render_tool_view(buf.area, &mut buf, &app, &lines);
    let preview = buffer_dump(&buf, 80);
    assert!(
        preview.contains("enter to edit message"),
        "preview hints should mention editing: {preview:?}"
    );
    assert!(
        !preview.contains("q/esc/ctrl+o to quit"),
        "the quit hint should step aside: {preview:?}"
    );
}

#[test]
fn both_walks_paint_background_notices() {
    let mut app = App::new();
    app.conversation
        .history
        .push(HistoryItem::Background(bg_notice(Some(0), false)));

    let inline: Vec<String> =
        conversation_lines(&app.conversation.history, 80, &PathDisplay::VERBATIM, true)
            .iter()
            .map(plain)
            .collect();
    assert!(
        any_row_has(&inline, "completed (exit code 0)"),
        "inline walk lost the notice: {inline:?}"
    );
    let overlay: Vec<String> = transcript_lines(&app, 80).iter().map(plain).collect();
    assert!(
        any_row_has(&overlay, "completed (exit code 0)"),
        "overlay walk lost the notice: {overlay:?}"
    );
}

#[test]
fn agent_overlays_use_the_agents_transcript_and_context() {
    let mut app = App::new();
    app.begin_stream();
    app.start_agent_group(false, &[spec("a1", "Fetch Warsaw", false)]);
    for event in [
        zeroth_model::events::StreamEvent::ToolStart {
            call_id: None,
            name: "Bash".into(),
            args: "curl wttr.in".into(),
            detail: None,
            arguments: None,
        },
        zeroth_model::events::StreamEvent::ToolEnd {
            call_id: None,
            output: "+19°C".into(),
            ok: true,
            truncated: false,
            run: zeroth_model::events::ToolRun::default(),
        },
    ] {
        app.apply_agent_event("a1", &event);
    }
    assert!(
        agent_transcript_lines(&app, 80).is_none(),
        "without an agent view the main cache path should render"
    );

    app.open_agent_view("a1");
    let texts: Vec<String> = agent_transcript_lines(&app, 80)
        .expect("the agent view should own a transcript")
        .iter()
        .map(plain)
        .collect();
    assert!(any_row_has(&texts, "task?"), "prompt missing: {texts:?}");
    assert!(texts.iter().any(|t| t.starts_with("● Bash(curl wttr.in)")));
    assert!(any_row_has(&texts, "+19°C"));

    // A settled turn records a receipt; 59 s in, the second for 6.1k tokens.
    app.set_agent_runtime("a1", Duration::from_secs(59));
    for event in [
        zeroth_model::events::StreamEvent::Usage(zeroth_model::events::TokenUsage {
            input: 6000,
            output: 100,
            cached: 2800,
            ..zeroth_model::events::TokenUsage::default()
        }),
        zeroth_model::events::StreamEvent::StreamDone,
    ] {
        app.apply_agent_event("a1", &event);
    }
    let settled: Vec<String> = agent_transcript_lines(&app, 80)
        .expect("a settled agent should still render")
        .iter()
        .map(plain)
        .collect();
    assert!(
        settled
            .iter()
            .any(|t| t == "Generated for 59s · 6.1k tokens (2.8k cached)"),
        "the turn receipt should land on the agent transcript: {settled:?}"
    );

    // Ctrl+D derives context from the agent: its prompt is the user entry.
    let ctx: Vec<String> = context_lines(&app, 80).iter().map(plain).collect();
    assert!(any_row_has(&ctx, "task?"), "{ctx:?}");
    assert!(
        any_row_has(&ctx, "→ bash("),
        "the agent's tool call should replay: {ctx:?}"
    );
}

#[test]
fn quit_hint_reports_what_esc_actually_does() {
    // Esc only quits when there is no backtrack target, a turn is active, or a
    // modal/agent view is up. The hint row reads the same predicate.
    let hint_row = |app: &App| {
        let mut buf = buffer(60, 12);
        let lines = transcript_lines(app, 60);
        render_tool_view(buf.area, &mut buf, app, &lines);
        // Separator at 8, keys at 9, the closing hint at 10.
        row(&buf, 10, 60)
    };

    let idle = backtrack_app();
    assert!(idle.overlay_esc_backtracks());
    let hint = hint_row(&idle);
    assert!(
        hint.contains("q/ctrl+o to quit") && hint.contains("esc to edit prev"),
        "idle with a target should offer edit-prev: {hint:?}"
    );
    assert!(
        !hint.contains("q/esc/ctrl+o"),
        "esc must not be advertised as quitting here: {hint:?}"
    );

    let empty = App::new();
    assert!(!empty.overlay_esc_backtracks());
    let empty_hint = hint_row(&empty);
    assert!(
        empty_hint.contains("q/esc/ctrl+o to quit"),
        "no target means the classic hint: {empty_hint:?}"
    );

    // transcript_fixture is mid-turn, so no preview is possible.
    let streaming = transcript_fixture();
    assert!(streaming.turn_active() && !streaming.overlay_esc_backtracks());
    let streaming_hint = hint_row(&streaming);
    assert!(
        streaming_hint.contains("q/esc/ctrl+o to quit"),
        "a running turn means esc quits: {streaming_hint:?}"
    );

    // A parked tool thread's permission prompt also blocks the preview.
    let mut asking = backtrack_app();
    asking.open_permission(zeroth_model::permission::PermissionRequest {
        call_id: None,
        id: "p1".to_string(),
        kind: zeroth_model::permission::PermissionKind::Bash,
        target: "rm -rf /".to_string(),
        body: String::new(),
        detail: None,
        agent: Some("explorer".to_string()),
        agent_id: None,
    });
    assert!(
        !asking.turn_active(),
        "a background request leaves the turn idle"
    );
    assert!(!asking.overlay_esc_backtracks());
    let asking_hint = hint_row(&asking);
    assert!(
        asking_hint.contains("q/esc/ctrl+o to quit"),
        "a permission prompt means esc quits: {asking_hint:?}"
    );

    let mut preview = backtrack_app();
    preview.composer.backtrack.selected = Some(0);
    let preview_hint = hint_row(&preview);
    assert!(
        preview_hint.contains("enter to edit message"),
        "an active preview swaps in backtrack keys: {preview_hint:?}"
    );
}

#[test]
fn overlay_shows_a_message_handed_to_the_running_turn() {
    let mut app = App::new();
    app.record_user_message("go");
    app.begin_stream();
    app.push_chunk("working");
    app.steered.push_back("also check the tests".to_string());
    let text = plain_rows(TranscriptCache::default().lines(&app, 40)).join("\n");
    assert!(
        text.contains("❯ also check the tests"),
        "the steered message should be visible:\n{text}"
    );
}

#[test]
fn queueing_into_steered_invalidates_the_cache() {
    let mut app = App::new();
    app.record_user_message("go");
    app.begin_stream();
    app.push_chunk("working");
    let mut cache = TranscriptCache::default();
    let before = plain_rows(cache.lines(&app, 40)).join("\n");
    assert!(!before.contains("❯ later"));

    app.steered.push_back("later".to_string());
    let after = plain_rows(cache.lines(&app, 40)).join("\n");
    assert!(
        after.contains("❯ later"),
        "the cached page should refresh after queueing:\n{after}"
    );
}

#[test]
fn agent_overlay_shows_a_queued_chat_message() {
    let mut app = App::new();
    app.begin_stream();
    app.start_agent_group(false, &[spec("a1", "Fetch Manila weather", false)]);
    app.queue_agent_chat("a1", "also add Elixir");
    app.open_agent_view("a1");
    let text = plain_rows(&agent_transcript_lines(&app, 40).expect("agent view should be open"))
        .join("\n");
    assert!(
        text.contains("❯ also add Elixir"),
        "the agent's pending chat is missing:\n{text}"
    );
}

#[test]
fn agent_overlay_shows_a_tab_follow_up() {
    let mut app = App::new();
    app.begin_stream();
    app.start_agent_group(false, &[spec("a1", "Fetch Manila weather", false)]);
    app.open_agent_view("a1");
    app.queue_agent_followup("and then Elixir");
    let text = plain_rows(&agent_transcript_lines(&app, 40).expect("agent view should be open"))
        .join("\n");
    assert!(
        text.contains("❯ and then Elixir"),
        "the queued follow-up turn is missing:\n{text}"
    );
}

#[test]
fn theme_switch_re_renders_the_frozen_prefix() {
    use crate::ui::palette::{palette_of, with_theme};
    let app = transcript_fixture();
    let mut cache = TranscriptCache::new();
    let header_colour = |lines: &[Line<'static>]| {
        lines
            .iter()
            .find(|l| plain(l).contains("Read("))
            .expect("no tool header")
            .spans[0]
            .style
            .fg
    };

    let zeroth = header_colour(cache.lines(&app, 80));
    assert_eq!(zeroth, Some(palette_of(Theme::Zeroth).success));
    let dracula = with_theme(Theme::Dracula, || header_colour(cache.lines(&app, 80)));
    assert_eq!(
        dracula,
        Some(palette_of(Theme::Dracula).success),
        "items should be repainted in the new palette"
    );
    assert_eq!(
        header_colour(cache.lines(&app, 80)),
        zeroth,
        "and switch back again"
    );
}

#[test]
fn streaming_write_is_shown_whole_and_follows_new_pieces() {
    let mut app = App::new();
    app.begin_stream();
    app.push_tool_call_fragment(&zeroth_model::events::ToolCallFragment {
        index: 0,
        name: "write".to_string(),
        arguments: r#"{"path":"a.py","content":"first\nsecond\n"#.to_string(),
    });
    let mut cache = TranscriptCache::new();
    let texts: Vec<String> = cache.lines(&app, 80).iter().map(plain).collect();
    assert!(texts.iter().any(|row| row == "● Write(a.py)"), "{texts:#?}");
    assert!(
        texts.iter().any(|row| row.ends_with("1 first")),
        "{texts:#?}"
    );

    app.push_tool_call_fragment(&zeroth_model::events::ToolCallFragment {
        index: 0,
        name: String::new(),
        arguments: r#"third\n"#.to_string(),
    });
    let texts: Vec<String> = cache.lines(&app, 80).iter().map(plain).collect();
    assert!(
        texts.iter().any(|row| row.ends_with("3 third")),
        "the new piece should refresh the overlay: {texts:#?}"
    );
    assert_eq!(cache.lines(&app, 80), transcript_lines(&app, 80).as_slice());
}

#[test]
fn queued_write_renders_every_line_of_its_file() {
    let mut app = App::new();
    app.begin_stream();
    let content: String = (1..=14).map(|i| format!("row {i}\n")).collect();
    let arguments = serde_json::json!({ "path": "a.py", "content": content }).to_string();
    app.push_tool_call_fragment(&zeroth_model::events::ToolCallFragment {
        index: 0,
        name: "write".to_string(),
        arguments,
    });
    app.start_tool_batch(&[zeroth_model::events::ToolCallSummary {
        call_id: None,
        name: "Write".to_string(),
        args: "a.py".to_string(),
    }]);

    let texts: Vec<String> = transcript_lines(&app, 80).iter().map(plain).collect();
    assert!(texts.iter().any(|row| row == "  ⎿  Waiting…"), "{texts:#?}");
    assert!(
        texts.iter().any(|row| row.ends_with("14 row 14")),
        "the inline peek should not cap the overlay: {texts:#?}"
    );
}

#[test]
fn expanded_item_uses_the_transcript_form() {
    let history = vec![HistoryItem::Tool(tool(
        "Bash",
        "printf",
        ToolStatus::Ok,
        "one\ntwo\nthree\nfour\nfive\nsix\n",
    ))];
    let paths = zeroth_model::tools::PathDisplay::VERBATIM;
    let collapsed = conversation_lines(&history, 60, &paths, false);
    let expanded = conversation_lines_expanded(&history, 60, &paths, false, |_| true, |_, _, _| {});
    let has_tail =
        |lines: &[ratatui::text::Line<'static>]| lines.iter().any(|row| plain(row).contains("six"));

    assert!(
        !has_tail(&collapsed),
        "the collapsed peek should hide the tail"
    );
    assert!(
        has_tail(&expanded),
        "the expanded item should show all lines"
    );
    assert!(is_expandable(&history[0]));
}

#[test]
fn reclaiming_a_steer_repaints_its_pending_label() {
    let mut app = App::new();
    app.steered.push_back("same message".into());
    let mut cache = TranscriptCache::default();
    let before = plain_rows(cache.lines(&app, 80)).join("\n");
    assert!(before.contains("Pending current turn"), "{before}");

    app.reclaim_steered();
    let after = plain_rows(cache.lines(&app, 80)).join("\n");
    assert!(after.contains("Queued next turn"), "{after}");
    assert!(!after.contains("Pending current turn"), "{after}");
    assert_eq!(cache.lines(&app, 80), transcript_lines(&app, 80).as_slice());
}

// --- collapsed turn summaries (docs/ui/redesign.md §1.3.4) ---

/// A zero-value `Summary` that only serves to close a turn.
fn closed_turn() -> HistoryItem {
    HistoryItem::Summary(zeroth_model::status::TurnSummary {
        verb: "Worked",
        secs: 7,
        timestamp: String::new(),
        shells: 0,
        tokens: 0,
        estimated: 0,
        cached: 0,
        cache_write: 0,
    })
}

#[test]
fn single_tool_turn_still_collapses_to_one_row() {
    // One tool is no tree; drawing rails would only be noise.
    let history = [
        super::msg(Role::User, "do it"),
        super::msg(Role::Assistant, "on it"),
        HistoryItem::Tool(super::tool("Bash", "cargo test", ToolStatus::Ok, "ok")),
        closed_turn(),
    ];
    let rows: Vec<String> = conversation_lines(&history, 80, &PathDisplay::VERBATIM, false)
        .iter()
        .map(plain)
        .collect();
    assert!(
        any_row_has(&rows, "Ran 1 tool · 0s · ctrl+o to expand"),
        "{rows:?}"
    );
    for gone in ["cargo test", "Worked for", "├─", "╰─"] {
        assert!(
            !any_row_has(&rows, gone),
            "{gone} should be collapsed away: {rows:?}"
        );
    }
}

#[test]
fn live_turn_keeps_its_tree() {
    // No `Summary` means still running, and the live tail needs the tree.
    let history = [
        super::msg(Role::User, "do it"),
        HistoryItem::Tool(super::tool("Bash", "cargo test", ToolStatus::Running, "")),
    ];
    let rows: Vec<String> = conversation_lines(&history, 80, &PathDisplay::VERBATIM, false)
        .iter()
        .map(plain)
        .collect();
    assert!(any_row_has(&rows, "cargo test"), "{rows:?}");
    assert!(!any_row_has(&rows, "Ran 1 tool"), "{rows:?}");
}

#[test]
fn failed_turn_collapses_into_a_red_summary() {
    let history = [
        super::msg(Role::User, "do it"),
        HistoryItem::Tool(super::tool(
            "Bash",
            "cargo test",
            ToolStatus::Failed,
            "boom",
        )),
        HistoryItem::Tool(super::tool("Read", "src/main.rs", ToolStatus::Ok, "x")),
        closed_turn(),
    ];
    let styled = conversation_lines(&history, 80, &PathDisplay::VERBATIM, false);
    let summary = styled
        .iter()
        .map(plain)
        .find(|r| r.contains("failed"))
        .expect("no red summary row");
    assert!(summary.contains("✗ 1 failed"), "{summary}");
    assert!(summary.contains("Ran 2 tools"), "{summary}");

    let failed_span = styled
        .iter()
        .flat_map(|line| line.spans.iter())
        .find(|span| span.content.contains("1 failed"))
        .expect("no failed-count span");
    assert_eq!(
        failed_span.style.fg,
        Some(crate::ui::theme::error_color()),
        "the summary row should be red"
    );
}

#[test]
fn expanding_a_turn_restores_the_whole_tree() {
    // The turn's expand identity is its first tool index, here 2.
    let history = [
        super::msg(Role::User, "do it"),
        super::msg(Role::Assistant, "on it"),
        HistoryItem::Tool(super::tool("Bash", "cargo test", ToolStatus::Ok, "ok")),
        closed_turn(),
    ];
    let rows: Vec<String> = conversation_lines_carded(
        &history,
        80,
        &PathDisplay::VERBATIM,
        false,
        |index| index == 2,
        |_, _| None,
        |_, _, _| {},
    )
    .iter()
    .map(plain)
    .collect();
    assert!(any_row_has(&rows, "cargo test"), "{rows:?}");
    assert!(
        !any_row_has(&rows, "Worked for"),
        "the receipt belongs to C11, not a second line: {rows:?}"
    );
    assert!(
        any_row_has(&rows, "Ran 1 tool"),
        "the header remains the collapse target: {rows:?}"
    );
}

#[test]
fn a_turn_prints_only_one_ctrl_o_hint() {
    // Two folded cells in one turn describe the same affordance; a second
    // hint is pure noise (docs/ui/redesign.md §1.12).
    let history = [
        super::msg(Role::User, "go"),
        HistoryItem::Tool(super::tool("Read", "a.py", ToolStatus::Ok, "x")),
        HistoryItem::Tool(super::tool("Read", "b.py", ToolStatus::Ok, "y")),
    ];
    let rows: Vec<String> = conversation_lines(&history, 80, &PathDisplay::VERBATIM, false)
        .iter()
        .map(plain)
        .collect();
    let hints: Vec<&String> = rows.iter().filter(|r| r.contains("ctrl+o")).collect();
    assert_eq!(hints.len(), 1, "one hint per turn: {rows:?}");
    assert!(
        hints[0].contains("Read 2 files") || hints[0].contains("Read 1 file"),
        "{rows:?}"
    );
}

#[test]
fn each_new_turn_gets_its_own_hint() {
    let history = [
        super::msg(Role::User, "one"),
        HistoryItem::Tool(super::tool("Read", "a.py", ToolStatus::Ok, "x")),
        super::msg(Role::User, "two"),
        HistoryItem::Tool(super::tool("Read", "b.py", ToolStatus::Ok, "y")),
    ];
    let rows: Vec<String> = conversation_lines(&history, 80, &PathDisplay::VERBATIM, false)
        .iter()
        .map(plain)
        .collect();
    assert_eq!(
        rows.iter().filter(|r| r.contains("ctrl+o")).count(),
        2,
        "each turn keeps a hint of its own: {rows:?}"
    );
}

#[test]
fn a_finished_turn_keeps_its_answer_beside_one_collapsed_row() {
    // 用户报告：工作完之后，答复旁边仍然摊着一整棵工具树，注意力全被过程
    // 吃掉。正常回合的形状是「旁白 · 工具… · 最终答复 · 回执」——过程收成
    // 一行，答复紧跟在它下面，中间只留一个空行。
    let history = [
        super::msg(Role::User, "do it"),
        super::msg(Role::Assistant, "on it"),
        HistoryItem::Tool(super::tool("Bash", "cargo test", ToolStatus::Ok, "ok")),
        HistoryItem::Tool(super::tool(
            "Edit",
            "/project/a.rs",
            ToolStatus::Ok,
            "+1 -1",
        )),
        super::msg(Role::Assistant, "All green: the suite passes."),
        closed_turn(),
    ];
    let rows: Vec<String> = conversation_lines(&history, 80, &PathDisplay::VERBATIM, false)
        .iter()
        .map(plain)
        .collect();
    let at = rows
        .iter()
        .position(|row| row.contains("Ran 2 tools"))
        .unwrap_or_else(|| panic!("no collapsed row: {rows:?}"));
    assert!(
        !rows[at].contains("ctrl+o") || rows[at].contains("Ran 2 tools"),
        "{rows:?}"
    );
    // 过程不在：命令、diff、树的分支线都不该出现。
    for gone in ["cargo test", "+1 -1", "├─", "╰─"] {
        assert!(!any_row_has(&rows, gone), "{gone} leaked: {rows:?}");
    }
    // 旁白仍在（它不是过程），答复在折叠行下面一个空行处。
    assert!(any_row_has(&rows, "on it"), "{rows:?}");
    assert_eq!(rows[at + 1], "", "one blank row between process and answer");
    assert!(
        rows[at + 2].contains("All green: the suite passes."),
        "the answer follows the collapsed row: {rows:?}"
    );
    // 回执由折叠行承担，`Worked for` 不再画。
    assert!(!any_row_has(&rows, "Worked for"), "{rows:?}");
}

#[test]
fn a_running_turn_with_a_note_still_shows_its_tree() {
    // 旁白之后工具还没收口（没有回执）：树照常，因为过程还在继续。
    let history = [
        super::msg(Role::User, "do it"),
        super::msg(Role::Assistant, "on it"),
        HistoryItem::Tool(super::tool("Bash", "cargo test", ToolStatus::Running, "")),
    ];
    let rows: Vec<String> = conversation_lines(&history, 80, &PathDisplay::VERBATIM, false)
        .iter()
        .map(plain)
        .collect();
    assert!(any_row_has(&rows, "cargo test"), "{rows:?}");
    assert!(!any_row_has(&rows, "Ran "), "{rows:?}");
}

#[test]
fn a_turn_with_several_tool_rounds_folds_each_round_and_keeps_the_notes() {
    // 用户看到的形状：一个回合里模型想一下、说一句旁白、调几个工具，再想、
    // 再说、再调工具，最后才给答复。每一轮工具都该各自收成一行；旁白留在
    // 原位。只认第一轮会让后面的工具树一直摊着。
    let thought = |text: &str| {
        HistoryItem::Reasoning(zeroth_model::types::Reasoning {
            text: text.to_string(),
            secs: 1,
            tokens: 12,
            timestamp: String::new(),
        })
    };
    let history = [
        super::msg(Role::User, "test it"),
        thought("first"),
        super::msg(Role::Assistant, "on it"),
        HistoryItem::Tool(super::tool(
            "Bash",
            "git status --short",
            ToolStatus::Ok,
            "0",
        )),
        HistoryItem::Tool(super::tool("Read", "docs.md", ToolStatus::Ok, "x")),
        thought("second"),
        super::msg(Role::Assistant, "running more reads"),
        HistoryItem::Tool(super::tool("Grep", "fn main", ToolStatus::Ok, "3 hit")),
        super::msg(Role::Assistant, "All checks pass."),
        closed_turn(),
    ];
    let rows: Vec<String> = conversation_lines(&history, 90, &PathDisplay::VERBATIM, false)
        .iter()
        .map(plain)
        .collect();
    let folds: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| row.contains("Ran 2 tools") || row.contains("Ran 1 tool"))
        .map(|(at, _)| at)
        .collect();
    assert_eq!(folds.len(), 2, "one fold row per tool round: {rows:?}");
    for gone in ["git status --short", "docs.md", "fn main", "├─", "╰─"] {
        assert!(!any_row_has(&rows, gone), "{gone} leaked: {rows:?}");
    }
    for kept in ["on it", "running more reads", "All checks pass."] {
        assert!(any_row_has(&rows, kept), "{kept} missing: {rows:?}");
    }
    // 顺序是「旁白、折叠、旁白、折叠、答复」。
    let pos = |needle: &str| rows.iter().position(|row| row.contains(needle));
    let (note1, note2, answer) = (
        pos("on it").unwrap(),
        pos("running more reads").unwrap(),
        pos("All checks pass.").unwrap(),
    );
    assert!(note1 < folds[0], "{rows:?}");
    assert!(folds[0] < note2, "{rows:?}");
    assert!(folds[1] < answer, "{rows:?}");
}
