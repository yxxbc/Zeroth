//! 实时状态行与已提交摘要的测试
//! （`docs/ui/status-indicator.md`）。

use super::*;
use crate::ui::message::compaction_full_lines;
use crate::ui::palette::with_theme;
use crate::ui::theme::{
    INDENT, SHIMMER_SWEEP, SPINNER_SPAN_COUNT, ai_color, header_gradient_end,
    header_gradient_start, shimmer_highlight, spinner_bars_high, spinner_pulse_bright,
    spinner_tail_color, status_color, status_detail_color, status_done_color, status_offline_color,
    status_retry_color, status_thinking_color, tool_diff_add_color, tool_diff_del_color,
    tool_dim_color, tool_pulse_dim,
};
use crate::ui::wrap::cols;
use zeroth_app::app::{STATUS_VERBS, VERB_ROTATION};
use zeroth_app::app::{Spinner, Theme};
use zeroth_model::status::OfflineInfo;

// ===== 共享的小工具 =====

/// 一条只带动词和秒数的已提交摘要，其余字段留空。
fn turn_summary(verb: &'static str, secs: u64) -> TurnSummary {
    TurnSummary {
        verb,
        timestamp: String::new(),
        secs,
        shells: 0,
        tokens: 0,
        estimated: 0,
        cached: 0,
        cache_write: 0,
    }
}

/// 摘要的第一行文本。
fn summary_head(summary: &TurnSummary, width: u16) -> String {
    plain(&summary_lines(summary, width)[0])
}

/// `status_line` 的纯文本。
fn bar_text(tokens: usize, arrow: TokenArrow, secs: u64, thinking: Option<u64>) -> String {
    plain(&status_line(&status(tokens, arrow, secs, thinking), 200))
}

/// span 前景色的 RGB 三元组；不是 RGB 就 panic。
fn rgb3(span: &Span) -> (u8, u8, u8) {
    match span.style.fg {
        Some(Color::Rgb(r, g, b)) => (r, g, b),
        other => panic!("expected an RGB fg, got {other:?}"),
    }
}

/// 页面标题装扮把 `text` 的每个字符染成什么颜色——`page_title_spans` 的
/// 各段展开——用来逐字符对照状态动词。
fn title_colours(text: &str) -> Vec<Option<Color>> {
    crate::ui::header::page_title_spans(text)
        .iter()
        .flat_map(|span| span.content.chars().map(move |_| span.style.fg))
        .collect()
}

/// 行里内容恰好是 `needle` 的第一个 span。
fn span_in<'a>(line: &'a Line<'static>, needle: &str) -> &'a Span<'static> {
    line.spans
        .iter()
        .find(|span| span.content.as_ref() == needle)
        .unwrap_or_else(|| panic!("no span reads {needle:?}"))
}

/// 行里内容包含 `needle` 的第一个 span。
fn span_holding<'a>(line: &'a Line<'static>, needle: &str) -> &'a Span<'static> {
    line.spans
        .iter()
        .find(|span| span.content.contains(needle))
        .unwrap_or_else(|| panic!("no span mentions {needle:?}"))
}

/// 页头横幅渐变的两端。
fn gradient_ends() -> (Color, Color) {
    (header_gradient_start(), header_gradient_end())
}

/// 颜色里的红色通道；非 RGB 就 panic。
fn red_channel(colour: Option<Color>) -> u8 {
    match colour {
        Some(Color::Rgb(r, _, _)) => r,
        other => panic!("expected an RGB fg, got {other:?}"),
    }
}

/// 一个已经想完的思考块。
fn settled_thought(text: &str, tokens: usize) -> HistoryItem {
    HistoryItem::Reasoning(zeroth_model::types::Reasoning {
        text: text.to_string(),
        secs: 0,
        tokens,
        timestamp: String::new(),
    })
}

/// spinner 占 `SPINNER_SPAN_COUNT` 个 span，动词的逐字符 span 紧随其后。
const VERB_AT: usize = SPINNER_SPAN_COUNT;

/// 带重试读数的实时状态（动词仍是 "Working"）。
fn retrying_status(attempt: u32, max: u32, tokens: usize) -> TurnStatus {
    let mut value = status(tokens, TokenArrow::Up, 5, None);
    value.retry = Some(RetryInfo { attempt, max });
    value
}

/// 等待主机回来的实时状态；`began` 与 `elapsed` 分别是断线开始和此刻的
/// 回合钟读数。
fn offline_status(host: &str, attempts: u32, began: u64, elapsed: u64) -> TurnStatus {
    let mut value = status(42, TokenArrow::Up, elapsed, None);
    value.offline = Some(OfflineInfo {
        host: host.into(),
        attempts,
        began: Duration::from_secs(began),
    });
    value
}

/// `styled_status_line` 在 `ms` 时画出的 spinner 部分，去掉末尾分隔符与
/// 其后的动词。
fn frame_text(spinner: Spinner, ms: u64) -> String {
    let mut value = status(0, TokenArrow::Down, 0, None);
    value.elapsed = Duration::from_millis(ms);
    plain(&styled_status_line(&value, None, spinner, 200))
        .chars()
        .take_while(|&c| c != 'W')
        .collect::<String>()
        .trim_end()
        .to_string()
}

/// `ms` 时状态行的第一个 span（单格样式是字形格，彗星是左墙）。
fn leading_span(spinner: Spinner, ms: u64) -> Span<'static> {
    let mut value = status(0, TokenArrow::Down, 0, None);
    value.elapsed = Duration::from_millis(ms);
    styled_status_line(&value, None, spinner, 200).spans[0].clone()
}

/// 轨道样式在 `ms` 时的前八个 span，一格一个。
fn track_cells(spinner: Spinner, ms: u64) -> Vec<Span<'static>> {
    let mut value = status(0, TokenArrow::Down, 0, None);
    value.elapsed = Duration::from_millis(ms);
    styled_status_line(&value, None, spinner, 200).spans[..8].to_vec()
}

// ===== 评审提示 =====

/// 一条 "Worked" 摘要，用来结束带工具的回合。
fn worked_summary() -> HistoryItem {
    HistoryItem::Summary(turn_summary("Worked", 2))
}

/// `/project` 下改过一个文件、并以摘要结尾的应用。
fn edit_then_summary(path: &str, output: &str, state: ToolStatus) -> App {
    let mut app = App::new();
    app.set_path_display(PathDisplay::new("/project", None));
    app.conversation
        .history
        .push(HistoryItem::Tool(tool("Edit", path, state, output)));
    app.conversation.history.push(worked_summary());
    app
}

/// 会话视图在该应用上的所有行文本。
fn conversation_text(app: &App, width: u16) -> Vec<String> {
    conversation_lines(&app.conversation.history, width, app.path_display(), false)
        .iter()
        .map(plain)
        .collect()
}

/// 把路径显示切到带 scratchpad 的项目。
fn with_scratchpad(mut app: App) -> App {
    app.set_path_display(
        PathDisplay::new("/project", None).with_scratchpad(Some("/project/scratch".into())),
    );
    app
}

const DIFF_HINT: &str = "Review the current worktree with /diff";

#[test]
fn review_hint_follows_a_successful_project_edit_once() {
    let mut app = edit_then_summary(
        "/project/a.rs",
        "Updated a.rs (+1 -1)\n1 +new",
        ToolStatus::Ok,
    );
    app.conversation.history.insert(
        0,
        HistoryItem::Tool(tool(
            "Write",
            "/project/b.rs",
            ToolStatus::Ok,
            "Wrote 2 lines to b.rs\n1 new",
        )),
    );

    let painted = conversation_text(&app, 80);
    assert_eq!(
        painted.iter().filter(|row| row.contains(DIFF_HINT)).count(),
        1,
        "the hint appears exactly once: {painted:?}"
    );
    // 有工具的回合由 C11 承担回执，不再画 `Worked for`；「去看改动」紧跟
    // 摘要行。
    let summary = painted
        .iter()
        .position(|row| row.contains("Ran 2 tools"))
        .expect("the collapsed summary row");
    assert_eq!(painted[summary + 1], DIFF_HINT);
}

#[test]
fn review_hint_is_shared_by_inline_and_transcript() {
    let app = edit_then_summary(
        "/project/a.rs",
        "Updated a.rs (+1 -1)\n1 +new",
        ToolStatus::Ok,
    );
    let expanded: Vec<String> = transcript_lines(&app, 80).iter().map(plain).collect();
    assert_eq!(
        expanded
            .iter()
            .filter(|row| row.contains(DIFF_HINT))
            .count(),
        1,
        "the transcript carries the same one hint: {expanded:?}"
    );
}

#[test]
fn review_hint_excludes_failed_noop_external_and_scratchpad_edits() {
    let cases = [
        ("/project/a.rs", "edit failed", ToolStatus::Failed),
        ("/project/a.rs", "No changes to a.rs", ToolStatus::Ok),
        (
            "/project-other/a.rs",
            "Updated a.rs (+1 -1)",
            ToolStatus::Ok,
        ),
        (
            "/project/scratch/a.rs",
            "Updated a.rs (+1 -1)",
            ToolStatus::Ok,
        ),
    ];
    for (path, output, state) in cases {
        let app = with_scratchpad(edit_then_summary(path, output, state));
        assert!(
            !conversation_text(&app, 80)
                .iter()
                .any(|row| row.contains("/diff")),
            "{path} must not earn the hint"
        );
    }
}

#[test]
fn review_hint_is_suppressed_by_an_error_and_does_not_leak_into_the_next_turn() {
    let mut app = edit_then_summary("/project/a.rs", "Updated a.rs (+1 -1)", ToolStatus::Ok);
    app.conversation.history.insert(
        1,
        HistoryItem::Message(Message {
            role: Role::Error,
            text: "Conversation interrupted".into(),
            timestamp: String::new(),
            images: Vec::new(),
        }),
    );
    assert!(
        !conversation_text(&app, 80)
            .iter()
            .any(|row| row.contains("/diff")),
        "an error in the turn removes the hint"
    );

    app.conversation.history.remove(1);
    app.conversation.history.push(worked_summary());
    let painted = conversation_text(&app, 80);
    assert_eq!(
        painted.iter().filter(|row| row.contains("/diff")).count(),
        1,
        "the next turn gets its hint back: {painted:?}"
    );
}

#[test]
fn review_hint_keeps_edits_before_a_steering_message_and_wraps() {
    let mut app = edit_then_summary("/project/a.rs", "Updated a.rs (+1 -1)", ToolStatus::Ok);
    app.conversation.history.insert(
        1,
        HistoryItem::Message(Message {
            role: Role::User,
            text: "also check this".into(),
            timestamp: String::new(),
            images: Vec::new(),
        }),
    );

    let painted = conversation_text(&app, 20);
    assert!(
        painted.iter().all(|row| cols(row) <= 20),
        "no row overflows: {painted:?}"
    );
    let words = painted
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        words.contains(DIFF_HINT),
        "steering did not erase the review hint: {painted:?}"
    );
}

#[test]
fn review_hint_recovers_after_a_previous_failed_turn() {
    let mut app = edit_then_summary("/project/a.rs", "Updated a.rs (+1 -1)", ToolStatus::Ok);
    app.conversation
        .history
        .insert(0, msg(Role::User, "new task"));
    app.conversation
        .history
        .insert(0, msg(Role::Error, "previous request failed"));

    let painted = conversation_text(&app, 80);
    assert!(
        painted.iter().any(|row| row.contains(DIFF_HINT)),
        "an earlier failure does not poison a fresh turn: {painted:?}"
    );
}

#[test]
fn review_hint_resolves_relative_scratchpad_and_traversal_paths() {
    for path in ["scratch/a.rs", "src/../scratch/a.rs", "../external/a.rs"] {
        let app = with_scratchpad(edit_then_summary(
            path,
            "Updated a.rs (+1 -1)",
            ToolStatus::Ok,
        ));
        assert!(
            !conversation_text(&app, 80)
                .iter()
                .any(|row| row.contains("/diff")),
            "{path} must not suggest project review"
        );
    }

    let mut unknown = edit_then_summary("/project/a.rs", "Updated a.rs (+1 -1)", ToolStatus::Ok);
    unknown.set_path_display(PathDisplay::VERBATIM);
    assert!(
        !conversation_text(&unknown, 80)
            .iter()
            .any(|row| row.contains("/diff")),
        "a verbatim display cannot tell project from outside"
    );
}

#[test]
fn review_hint_includes_actual_empty_file_creation_reports() {
    for output in ["Wrote 0 lines to empty.rs", "Created empty.rs (0 lines)"] {
        let mut app = edit_then_summary("/project/empty.rs", output, ToolStatus::Ok);
        let HistoryItem::Tool(created) = &mut app.conversation.history[0] else {
            unreachable!()
        };
        created.name = "Write".into();
        let painted = conversation_text(&app, 80);
        assert!(
            painted.iter().any(|row| row.contains("/diff")),
            "{output}: an empty file is still a change: {painted:?}"
        );
    }
}

#[test]
fn edit_cell_colours_the_summary_counts() {
    let painted = tool_lines(
        &tool("Edit", "a.rs", ToolStatus::Ok, "Updated a.rs (+6 -2)\n1 +x"),
        80,
        &PathDisplay::VERBATIM,
    );
    let summary = &painted[1];
    for (count, ink) in [("+6", tool_diff_add_color()), ("-2", tool_diff_del_color())] {
        let span = span_in(summary, count);
        assert_eq!(span.style.fg, Some(ink), "the {count} count's ink");
    }
}

#[test]
fn transcript_shows_no_stamp_on_assistant_tool_or_summary_items() {
    let mut reply = msg(Role::Assistant, "hello");
    if let HistoryItem::Message(message) = &mut reply {
        message.timestamp = STAMP.to_string();
    }
    let mut call = tool("Read", "f", ToolStatus::Ok, "out");
    call.timestamp = STAMP.to_string();
    let stamp_call = HistoryItem::Tool(call);
    let stamp_summary = HistoryItem::Summary(TurnSummary {
        timestamp: STAMP.to_string(),
        ..turn_summary("Done", 12)
    });

    let mut app = App::new();
    app.conversation.history = vec![reply, stamp_call, stamp_summary];
    let all: String = transcript_lines(&app, 60)
        .iter()
        .map(plain)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !all.contains(STAMP),
        "a stamp belongs only on a user message: {all:?}"
    );
}

#[test]
fn the_interrupt_hint_follows_the_active_language() {
    // 界面第一条 i18n 键：`ZEROTH_LANG=zh` 下同一条状态行。
    let zh = zeroth_state::i18n::with_lang(zeroth_state::i18n::Lang::Zh, || {
        plain(&styled_status_line(
            &status(0, TokenArrow::Down, 0, None),
            None,
            Spinner::Comet,
            200,
        ))
    });
    assert!(zh.contains("esc 中断"), "{zh}");
    assert!(!zh.contains("esc to interrupt"), "{zh}");
}

// ===== 状态行的文字 =====

#[test]
fn status_line_just_submitted_shows_only_the_verb_and_seconds() {
    // 哪些子句出现与样式无关；彗星首帧最容易读，所以这里点名它。
    let comet = styled_status_line(
        &status(0, TokenArrow::Down, 0, None),
        None,
        Spinner::Comet,
        200,
    );
    let text = plain(&comet);
    assert_eq!(
        text, "(●•·   ) Working… (0s · esc to interrupt)",
        "the freshly submitted state, comet on frame zero"
    );
    assert!(!text.contains("tokens"), "a zero tally gets no clause");
    assert!(!text.contains("Thinking"), "and no thinking clause");
}

#[test]
fn format_elapsed_is_bare_seconds_under_a_minute() {
    for (secs, want) in [(0, "0s"), (5, "5s"), (59, "59s")] {
        assert_eq!(format_elapsed(secs), want, "{secs} seconds");
    }
}

#[test]
fn format_elapsed_combines_minutes_and_seconds() {
    // 秒数在一分钟内持续跳动，计时器看起来就不会像卡住。
    for (secs, want) in [
        (60, "1m 0s"),
        (90, "1m 30s"),
        (600, "10m 0s"),
        (3_599, "59m 59s"),
    ] {
        assert_eq!(format_elapsed(secs), want, "{secs} seconds");
    }
}

#[test]
fn format_elapsed_combines_hours_and_minutes_past_an_hour() {
    for (secs, want) in [
        (3_600, "1h 0m"),
        (3_661, "1h 1m"),
        (7_200, "2h 0m"),
        (7_380, "2h 3m"),
        (90_000, "25h 0m"),
    ] {
        assert_eq!(format_elapsed(secs), want, "{secs} seconds");
    }
}

#[test]
fn format_timeout_drops_the_zero_parts_a_limit_has_no_use_for() {
    // 运行中的 `bash` 用 `(22s · wait 1m 50s)` 这样的子句标出工具超时。
    // 限额取整：默认的 120 000 ms 写作 `2m`，绝不写 `2m 0s`——只有会动的
    // 耗时才保留秒。
    for (ms, want) in [
        (120_000, "2m"),
        (110_000, "1m 50s"),
        (600_000, "10m"),
        (30_000, "30s"),
        (3_600_000, "1h"),
        (3_661_000, "1h 1m 1s"),
    ] {
        assert_eq!(format_timeout(ms), want, "{ms} ms");
    }
}

#[test]
fn format_timeout_keeps_a_sub_second_remainder() {
    // 模型可以给任意毫秒数；把限额四舍五入就是误报，因此保留小数，只去掉
    // 末尾的零。
    for (ms, want) in [
        (1_500, "1.5s"),
        (250, "0.25s"),
        (61_001, "1m 1.001s"),
        (0, "0s"),
    ] {
        assert_eq!(format_timeout(ms), want, "{ms} ms");
    }
}

#[test]
fn status_line_humanizes_a_long_elapsed_into_minutes_and_seconds() {
    let text = bar_text(100, TokenArrow::Down, 90, None);
    assert!(
        text.contains("(1m 30s · ↓ 100 tokens"),
        "past a minute the clock reads m/s: {text:?}"
    );
    assert!(
        !text.contains("(90s"),
        "and never falls back to bare seconds: {text:?}"
    );
}

#[test]
fn status_line_humanizes_the_thinking_clause_too() {
    // 200s → 3m 20s，思考 75s → 1m 15s。
    let text = bar_text(150, TokenArrow::Down, 200, Some(75));
    assert!(text.contains("(3m 20s "), "the elapsed: {text:?}");
    assert!(
        text.contains("Thinking for 1m 15s"),
        "the thinking clause: {text:?}"
    );
}

#[test]
fn summary_humanizes_a_long_turn() {
    assert_eq!(
        summary_head(&turn_summary("Done", 3_661), 80),
        "Done for 1h 1m"
    );
}

#[test]
fn status_line_shows_the_token_tally_with_a_down_arrow() {
    let text = bar_text(100, TokenArrow::Down, 1, None);
    assert!(
        text.ends_with("Working… (1s · ↓ 100 tokens · esc to interrupt)"),
        "{text:?}"
    );
}

#[test]
fn format_token_count_humanizes_thousands_and_millions() {
    // 真实用量能到六位数——状态行里一个裸整数已经不好读了。
    for (count, want) in [
        (0, "0"),
        (999, "999"),
        (1_000, "1k"),
        (8_063, "8.1k"),
        (15_049, "15k"),
        (154_302, "154.3k"),
        (2_000_000, "2M"),
        (1_234_567, "1.2M"),
    ] {
        assert_eq!(format_token_count(count), want, "{count} tokens");
    }
}

#[test]
fn status_line_humanizes_a_large_token_tally() {
    let text = bar_text(8_063, TokenArrow::Down, 1, None);
    assert!(
        text.contains("↓ 8.1k tokens"),
        "the tally compacts above a thousand: {text:?}"
    );
}

#[test]
fn summary_lines_append_the_real_token_usage() {
    // 后端报告了用量的回合，把用量和缓存份额一起落进摘要——后者是缓存
    // 生效的可见证据。
    let mut summary = TurnSummary {
        tokens: 8_203,
        cached: 8_063,
        ..turn_summary("Done", 12)
    };
    assert_eq!(
        summary_head(&summary, 80),
        "Done for 12s · 8.2k tokens (8.1k cached)"
    );

    // 预热缓存的回合也要说明：显式缓存的服务方按高价收这次写入。
    summary.cache_write = 1_204;
    assert_eq!(
        summary_head(&summary, 80),
        "Done for 12s · 8.2k tokens (8.1k cached · 1.2k written)",
        "both halves when both apply"
    );
    summary.cached = 0;
    assert_eq!(
        summary_head(&summary, 80),
        "Done for 12s · 8.2k tokens (1.2k written)",
        "a zero half is omitted"
    );
    summary.cache_write = 0;
    assert_eq!(
        summary_head(&summary, 80),
        "Done for 12s · 8.2k tokens",
        "no parenthetical when nothing was cached or written"
    );
    summary.tokens = 0;
    assert_eq!(
        summary_head(&summary, 80),
        "Done for 12s",
        "a usage-less turn keeps the bare summary"
    );
}

#[test]
fn summary_lines_mark_an_estimated_share_with_approx() {
    // 被 Esc 截断的回合从未报告用量，那份份额是应用自己估的：行内只给一个
    // 总数，并按 /context 页标记自算计数的方式标记。
    let mut summary = TurnSummary {
        tokens: 20_000,
        estimated: 4_300,
        cached: 8_000,
        ..turn_summary("Worked", 8)
    };
    assert_eq!(
        summary_head(&summary, 80),
        "Worked for 8s · ≈24.3k tokens (8k cached)",
        "the frames' tokens plus the cut round's estimate, one marked total"
    );
    summary.tokens = 0;
    summary.cached = 0;
    assert_eq!(
        summary_head(&summary, 80),
        "Worked for 8s · ≈4.3k tokens",
        "nothing reported (the offline demo): all of it estimated"
    );
    summary.estimated = 0;
    summary.tokens = 24_300;
    assert_eq!(
        summary_head(&summary, 80),
        "Worked for 8s · 24.3k tokens",
        "nothing estimated reads bare"
    );
}

#[test]
fn status_line_flips_to_an_up_arrow_after_a_tool() {
    let text = bar_text(200, TokenArrow::Up, 1, None);
    assert!(text.contains("↑ 200 tokens"), "up after a tool: {text:?}");
    assert!(!text.contains('↓'), "not the down arrow: {text:?}");
}

#[test]
fn status_line_shows_thinking_only_while_thinking() {
    let thinking = bar_text(150, TokenArrow::Down, 1, Some(0));
    assert!(
        thinking.ends_with("Working… (1s · ↓ 150 tokens · Thinking for 0s · esc to interrupt)"),
        "{thinking:?}"
    );
    let idle = bar_text(150, TokenArrow::Down, 1, None);
    assert!(
        !idle.contains("Thinking"),
        "dropped once thinking ends: {idle:?}"
    );
}

#[test]
fn status_line_shows_the_retry_count_between_tokens_and_the_hint() {
    let text = plain(&status_line(&retrying_status(2, 3, 42), 200));
    assert!(
        text.ends_with("Working… (5s · ↑ 42 tokens · retrying 2/3 · esc to interrupt)"),
        "the retry clause sits between the tally and the hint: {text:?}"
    );
}

#[test]
fn status_line_shows_the_retry_count_even_with_no_tokens_yet() {
    // 首字节之前就失败的连接只计入输入；子句仍然显示。
    let text = plain(&status_line(&retrying_status(1, 3, 0), 200));
    assert!(text.contains("· retrying 1/3 ·"), "{text:?}");
}

#[test]
fn status_line_has_no_retry_clause_when_not_retrying() {
    let text = bar_text(42, TokenArrow::Down, 5, None);
    assert!(!text.contains("retrying"), "{text:?}");
}

#[test]
fn the_retry_clause_stands_out_in_its_own_colour() {
    let line = status_line(&retrying_status(1, 3, 0), 200);
    let retry = span_holding(&line, "retrying");
    assert_eq!(
        retry.style.fg,
        Some(status_retry_color()),
        "the warning colour, not the dim metric grey"
    );
    assert_ne!(
        status_retry_color(),
        status_detail_color(),
        "warnings differ from metrics"
    );
}

#[test]
fn status_line_always_ends_with_the_interrupt_hint() {
    // 提示在任何阶段都是最后的暗色子句。
    let samples = [
        status(0, TokenArrow::Down, 0, None),
        status(100, TokenArrow::Down, 1, None),
        status(150, TokenArrow::Down, 1, Some(0)),
    ];
    for value in samples {
        let text = plain(&status_line(&value, 200));
        assert!(text.ends_with(" · esc to interrupt)"), "{text:?}");
    }
}

// ===== 彗星 spinner 的细节 =====

#[test]
fn status_spinner_comet_sweeps_between_the_walls_and_its_tail_whips() {
    // 彗星每 80 ms 一帧：头拖着渐隐的尾扫向右墙，反弹（尾巴甩到身后），
    // 再扫回左墙，然后循环。
    let frame_at = |ms: u64| {
        let mut value = status(0, TokenArrow::Down, 0, None);
        value.elapsed = Duration::from_millis(ms);
        plain(&styled_status_line(&value, None, Spinner::Comet, 200))
            .chars()
            .take_while(|&c| c != 'W')
            .collect::<String>()
    };

    let cases = [
        (
            0,
            "(●•·   )",
            "head flush at the left wall, tail trailing right",
        ),
        (
            80,
            "(•●    )",
            "moving right, the faint tail under the head",
        ),
        (160, "(·•●   )", "the full tail streams out behind the head"),
        (400, "(   ·•●)", "head out at the right wall"),
        (
            480,
            "(    ●•)",
            "bounced — the tail whips around to trail rightward",
        ),
        (720, "( ●•·  )", "sweeping back toward the left wall"),
    ];
    for (ms, want, why) in cases {
        assert_eq!(frame_at(ms).trim_end(), want, "at {ms} ms: {why}");
    }
    assert_eq!(
        frame_at(800),
        frame_at(0),
        "the sweep loops after a whole ten-frame cycle"
    );
}

#[test]
fn status_line_has_a_white_comet_fading_tail_shimmering_verb_and_dim_metrics() {
    let line = styled_status_line(
        &status(0, TokenArrow::Down, 0, None),
        None,
        Spinner::Comet,
        200,
    );
    // 白色的粗体彗星头，尾巴由中灰渐隐到暗色详情灰，两侧是暗色墙。
    let head = span_in(&line, "●");
    assert_eq!(head.style.fg, Some(status_color()), "white head");
    assert!(
        head.style.add_modifier.contains(Modifier::BOLD),
        "the head is bold"
    );
    assert_eq!(
        status_color(),
        ai_color(),
        "the status white is the text white"
    );

    let mid = span_in(&line, "•");
    assert_eq!(
        mid.style.fg,
        Some(spinner_tail_color()),
        "the tail's middle is mid grey"
    );
    let faint = span_in(&line, "·");
    assert_eq!(
        faint.style.fg,
        Some(status_detail_color()),
        "the tail's end fades into the dim detail grey"
    );

    // 渐隐是单调的：头比中段亮，中段比尾端亮。
    let (heavy, medium, light) = (
        red_channel(head.style.fg),
        red_channel(mid.style.fg),
        red_channel(faint.style.fg),
    );
    assert!(
        heavy > medium && medium > light,
        "the tail fades behind the head: {heavy} > {medium} > {light}"
    );

    assert_eq!(line.spans[0].content.as_ref(), "(", "left wall span");
    assert_eq!(
        line.spans[0].style.fg,
        Some(status_detail_color()),
        "the left wall is dim"
    );
    assert_eq!(
        line.spans[SPINNER_SPAN_COUNT - 1].content.as_ref(),
        ") ",
        "the right wall carries the separator space"
    );
    assert_eq!(
        line.spans[SPINNER_SPAN_COUNT - 1].style.fg,
        Some(status_detail_color()),
        "the right wall is dim"
    );

    // 动词每字符一个加粗 span；耗时 0 时光带不在词上，每个字符都停在页面
    // 标题的装扮里。
    let verb = "Working…";
    let verb_spans = &line.spans[VERB_AT..VERB_AT + verb.chars().count()];
    assert_eq!(
        verb_spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect::<String>(),
        verb,
        "one span per verb character"
    );
    assert_eq!(
        verb_spans.iter().map(|s| s.style.fg).collect::<Vec<_>>(),
        title_colours(verb),
        "at rest the verb wears the title gradient"
    );
    for span in verb_spans {
        assert!(
            span.style.add_modifier.contains(Modifier::BOLD),
            "every verb character is bold"
        );
    }
    assert_eq!(
        line.spans.last().unwrap().style.fg,
        Some(status_detail_color()),
        "the trailing metrics are dim"
    );
}

#[test]
fn every_verb_swap_happens_with_the_shimmer_band_off_the_word() {
    // 轮换正好是整数个扫掠，因此每次换词都落在扫掠起点：旧词最后一帧、
    // 换词帧、新词下一帧都把每个字符画在静止态。词绝不会在波峰下改变。
    assert_eq!(VERB_ROTATION.as_millis() % SHIMMER_SWEEP.as_millis(), 0);
    let frame = Duration::from_millis(32);
    let mut subject = App::new();
    subject.begin_stream();

    for index in 1..=STATUS_VERBS.len() {
        let swap = VERB_ROTATION * u32::try_from(index).expect("a short table");
        let previous = STATUS_VERBS[index - 1];
        let incoming = STATUS_VERBS[index % STATUS_VERBS.len()];
        for (elapsed, expected) in [
            (swap - frame, previous),
            (swap, incoming),
            (swap + frame, incoming),
        ] {
            subject.set_status_times(elapsed, None);
            let value = subject.status().expect("a turn in flight");
            assert_eq!(value.verb, expected.working, "the verb at {elapsed:?}");

            let line = styled_status_line(value, None, Spinner::Comet, 200);
            let cells = value.verb.chars().count() + 1; // + the `…`
            let rest = title_colours(&format!("{}…", value.verb));
            for (i, span) in line.spans[VERB_AT..VERB_AT + cells].iter().enumerate() {
                assert_eq!(
                    span.style.fg, rest[i],
                    "{:?} lit at {elapsed:?}: {span:?}",
                    value.verb
                );
            }
        }
    }
}

#[test]
fn status_verb_wave_peaks_where_the_band_is_and_moves_with_time() {
    // "Working…" 有八个字符 → 周期 = 8 + 2·10 = 28；padding 是 10，因此
    // elapsed ≈ 10/28 · 2 s ≈ 715 ms 时波峰落在字符 0。字符 0 被抬离静止
    // 色，字符 7 在光带之外，仍在静止态。
    let rest = title_colours("Working…");
    fn distance_to_highlight(fg: Option<Color>) -> u32 {
        let (r, g, b) = rgb_of(fg.expect("a coloured char"));
        let (hr, hg, hb) = rgb_of(shimmer_highlight());
        u32::from(r.abs_diff(hr)) + u32::from(g.abs_diff(hg)) + u32::from(b.abs_diff(hb))
    }

    let mut at_crest = status(0, TokenArrow::Down, 0, None);
    at_crest.elapsed = SHIMMER_SWEEP * 10 / 28 + Duration::from_millis(5);
    let line = status_line(&at_crest, 200);
    let first = line.spans[VERB_AT].style.fg;
    assert!(
        distance_to_highlight(first) < distance_to_highlight(rest[0]),
        "the crest pulls its character toward the highlight: {first:?} vs rest {:?}",
        rest[0]
    );
    assert_eq!(
        line.spans[VERB_AT + 7].style.fg,
        rest[7],
        "characters off the band rest at their own colour"
    );

    // 半个扫掠之后光带移走：字符 0 回到静止态。
    let mut moved_on = status(0, TokenArrow::Down, 0, None);
    moved_on.elapsed = at_crest.elapsed + SHIMMER_SWEEP / 2;
    assert_eq!(
        status_line(&moved_on, 200).spans[VERB_AT].style.fg,
        rest[0],
        "time carried the wave off character 0"
    );
}

#[test]
fn the_status_verb_rests_in_the_page_titles_dress_in_every_theme() {
    // 两次波峰之间——扫掠的大部分时间——动词与 `/mcp`、`/skills` 标题的
    // 装扮相同：加粗、覆着当前主题的横幅渐变、横跨自身宽度。任务的
    // activeForm 也是动词，同样这样穿。
    for theme in Theme::ALL {
        with_theme(theme, || {
            for verb in ["Working", "Setting up project structure"] {
                let decorated = styled_status_line(
                    &status(0, TokenArrow::Down, 0, None),
                    Some(verb),
                    Spinner::Comet,
                    200,
                );
                let flat = format!("{verb}…");
                let cells = &decorated.spans[VERB_AT..VERB_AT + flat.chars().count()];
                let painted: String = cells.iter().map(|s| s.content.as_ref()).collect();
                assert_eq!(painted, flat, "{theme:?}: the verb is intact");
                assert_eq!(
                    cells.iter().map(|s| s.style.fg).collect::<Vec<_>>(),
                    title_colours(&flat),
                    "{theme:?}: {verb:?} wears the title gradient"
                );
                assert!(
                    cells
                        .iter()
                        .all(|s| s.style.add_modifier.contains(Modifier::BOLD)),
                    "{theme:?}: and the title's weight"
                );
            }
        });
    }
}

#[test]
fn the_thinking_clause_wears_the_thinking_colour() {
    // 模型思考时，说明这一点的子句用调色板的紫色（页脚的思考模式也用它），
    // 其余指标保持暗色。
    let line = status_line(&status(150, TokenArrow::Down, 1, Some(4)), 200);
    let clause = span_holding(&line, "Thinking for");
    assert_eq!(
        clause.style.fg,
        Some(status_thinking_color()),
        "purple clause"
    );
    let metrics = line
        .spans
        .iter()
        .filter(|s| s.content.contains("tokens") || s.content.contains("esc to interrupt"));
    for span in metrics {
        assert_eq!(span.style.fg, Some(status_detail_color()), "{span:?}");
    }
    for theme in Theme::ALL {
        with_theme(theme, || {
            let thinking = status_thinking_color();
            for other in [status_detail_color(), status_retry_color()] {
                assert_ne!(thinking, other, "{theme:?}: {thinking:?} vs {other:?}");
            }
        });
    }
}

// ===== 已提交摘要与对话行 =====

#[test]
fn summary_lines_is_a_single_dim_bulletless_line() {
    let painted = summary_lines(&turn_summary("Done", 20), 80);
    assert_eq!(painted.len(), 1, "one line");
    assert_eq!(plain(&painted[0]), "Done for 20s");
    assert!(!plain(&painted[0]).contains('●'), "no bullet");
    assert_eq!(
        painted[0].spans[0].style.fg,
        Some(status_done_color()),
        "dim"
    );
}

#[test]
fn conversation_lines_renders_a_committed_turn_summary() {
    let history = [
        msg(Role::Assistant, "all done"),
        HistoryItem::Summary(turn_summary("Done", 7)),
    ];
    let texts: Vec<String> = conversation_lines(&history, 80, &PathDisplay::VERBATIM, true)
        .iter()
        .map(|line| plain(line).trim_end().to_string())
        .collect();
    assert!(texts.contains(&"● all done".to_string()), "{texts:?}");
    assert!(
        texts.contains(&"Done for 7s".to_string()),
        "the summary flows inline: {texts:?}"
    );
}

#[test]
fn settled_one_liners_start_at_the_edge_like_the_turn_summary() {
    // 一步完成后留下的东西——想完的思考、读完的读取/搜索组——是一行暗色、
    // 无项目符号的文本，起于边缘、与回合摘要同列。只有单元格的 `●` 才把行
    // 向内缩两列。
    let history = [
        settled_thought("hmm", 16),
        HistoryItem::Tool(tool("Bash", "ls", ToolStatus::Ok, "src")),
        HistoryItem::Summary(TurnSummary {
            tokens: 10_000,
            estimated: 1_000,
            cached: 9_000,
            ..turn_summary("Conjured", 4)
        }),
    ];
    let rows: Vec<String> = conversation_lines(&history, 80, &PathDisplay::VERBATIM, false)
        .iter()
        .map(plain)
        .filter(|row| !row.is_empty())
        .collect();
    // 回合已结束（末尾有 `Summary`）：整棵工具树收成 C11 一行，取代
    // `Conjured for 4s`。
    assert_eq!(rows, ["  Ran 1 tool · 0s · ctrl+o to expand"]);
    // 与旧的回合结语同列：两个空格起。
    let first = conversation_lines(&history, 80, &PathDisplay::VERBATIM, false);
    let row = plain(&first[0]);
    assert!(row.starts_with("  Ran 1 tool"), "{row:?}");
}

#[test]
fn render_live_shell_run_shows_running_elapsed_and_hides_the_status_line() {
    // `!` 运行完全抑制 spinner 状态行，把耗时放进 `⎿ Running… (Ns)`
    // 预览：条带就是预览格（运行行加上仅实时可见的 Ctrl+B 提示）加空行，
    // 然后是输入框上框线——没有状态行，也没有 `esc to interrupt`。
    let mut subject = App::new();
    subject.begin_shell("sleep 30");
    subject.set_status_times(Duration::from_secs(3), None);
    // 越过提示延迟，让 Ctrl+B 那一行出现。
    subject.set_command_elapsed(Some(Duration::from_secs(3)));
    let mut canvas = buffer(40, 6);
    render_live(canvas.area, &mut canvas, &subject);

    assert_eq!(
        row(&canvas, 0, 40).trim_end(),
        "  ⎿  Running… (3s)",
        "the preview carries the elapsed the status line would have shown"
    );
    assert_eq!(
        row(&canvas, 1, 40).trim(),
        "(ctrl+b to run in background)",
        "the live cell offers the background handoff"
    );
    assert!(
        row(&canvas, 2, 40).trim().is_empty(),
        "a blank gap follows the preview"
    );
    assert_eq!(
        canvas[(0, 3)].symbol(),
        "─",
        "the top rule sits right under the gap — no status row in between"
    );
    let all: String = (0..6).map(|y| row(&canvas, y, 40)).collect();
    assert!(
        !all.contains("esc to interrupt"),
        "a shell run has no status line, hence no interrupt hint: {all:?}"
    );
    assert_eq!(
        all.matches("Running…").count(),
        1,
        "`Running…` appears in the preview only: {all:?}"
    );
}

#[test]
fn the_transcript_expands_the_compaction_summary_dim_below_the_marker() {
    let painted = compaction_full_lines(&bare_compaction("kept the gist"), 80);
    let marker = plain(&painted[0]);
    assert_eq!(marker, format!("● {COMPACTED_NOTICE}"));
    let body = plain(&painted[1]);
    assert_eq!(body, format!("{INDENT}kept the gist"));
    assert_eq!(
        painted[1].spans[1].style.fg,
        Some(tool_dim_color()),
        "the summary body is dim"
    );
}

#[test]
fn an_empty_compaction_summary_expands_to_just_the_marker() {
    assert_eq!(compaction_full_lines(&bare_compaction(""), 80).len(), 1);
}

#[test]
fn summary_lines_append_the_still_running_shell_count() {
    let mut summary = TurnSummary {
        shells: 3,
        ..turn_summary("Done", 22)
    };
    let line = |count: &TurnSummary| summary_head(count, 80);
    assert_eq!(line(&summary), "Done for 22s · 3 shells still running");
    summary.shells = 1;
    assert_eq!(
        line(&summary),
        "Done for 22s · 1 shell still running",
        "one shell is singular"
    );
    summary.shells = 0;
    assert_eq!(line(&summary), "Done for 22s", "none left to mention");
}

// ===== 离线等待 =====

#[test]
fn a_waiting_status_line_wears_the_offline_verb_and_how_long_the_host_is_gone() {
    // 动词说明回合此刻在做什么；子句——重试子句的孪生，占同一槽位——说明
    // 已等多久，读自回合自己的钟。
    let waiting = offline_status("api.venice.ai", 3, 20, 65);
    let text = plain(&status_line(&waiting, 200));
    assert!(
        text.ends_with(
            "Waiting for internet… (1m 5s · ↑ 42 tokens · offline for 45s · esc to interrupt)"
        ),
        "{text:?}"
    );
    assert!(
        !text.contains("Working"),
        "the offline verb replaces the turn's own: {text:?}"
    );
}

#[test]
fn the_offline_verb_outranks_a_task_verb_and_shimmers_in_amber() {
    // 任务的 activeForm 说明模型在做什么；主机失联时它只能等待，等待因此
    // 占住动词槽。耗时 0 时光带不在文本上，每个字符停在警告琥珀色，而
    // 不是灰色基色。
    let waiting = offline_status("api.venice.ai", 1, 0, 0);
    let line = status_line_with_verb(&waiting, Some("Setting up project structure"), 200);
    let text = plain(&line);
    assert!(
        text.contains("Waiting for internet…") && !text.contains("Setting up"),
        "{text:?}"
    );

    let verb_len = "Waiting for internet…".chars().count();
    let verb = &line.spans[VERB_AT..VERB_AT + verb_len];
    assert!(
        verb.iter()
            .all(|s| s.style.fg == Some(status_offline_color())),
        "the verb rests on the warning colour: {:?}",
        verb.iter().map(|s| s.style.fg).collect::<Vec<_>>()
    );
    assert!(
        !title_colours("Waiting for internet…").contains(&Some(status_offline_color())),
        "the offline verb is set apart from an ordinary one by colour"
    );
    let clause = span_holding(&line, "offline for");
    assert_eq!(
        clause.style.fg,
        Some(status_offline_color()),
        "the clause is amber"
    );
}

#[test]
fn a_status_line_not_waiting_has_no_offline_clause() {
    let text = bar_text(5, TokenArrow::Down, 3, None);
    assert!(!text.contains("offline"), "{text:?}");
    assert!(!text.contains("Waiting for internet"), "{text:?}");
}

// ===== 宽度 =====

#[test]
fn the_status_line_clamps_to_the_width_with_an_ellipsis() {
    // 状态行按设计就是一条不换行的条带：宽度不够时用暗色 `…` 降级，
    // 而不是悄悄裁掉思考子句和 esc 提示。
    let busy = status(12_345, TokenArrow::Down, 150, Some(75));
    let wide = plain(&status_line(&busy, 200));
    assert!(
        wide.contains("esc to interrupt"),
        "a wide terminal keeps the whole line: {wide:?}"
    );

    let narrow = plain(&status_line(&busy, 40));
    assert!(
        crate::ui::wrap::cols(&narrow) <= 40,
        "never overflows the width: {narrow:?}"
    );
    assert!(narrow.ends_with('…'), "the cut is marked: {narrow:?}");
    assert!(narrow.contains("Working"), "the verb survives: {narrow:?}");
}

#[test]
fn the_turn_summary_wraps_to_the_width() {
    // 已提交摘要是永久滚动区，它的 token/缓存/shell 子句是回合的回执：
    // 窄终端整段折行，而不是丢掉尾部。
    let summary = TurnSummary {
        shells: 2,
        tokens: 1_500_000,
        cached: 1_200_000,
        ..turn_summary("Done", 95)
    };
    let painted = summary_lines(&summary, 30);
    assert!(painted.len() > 1, "the summary wrapped: {painted:?}");
    for line in &painted {
        let shown = plain(line);
        assert!(
            crate::ui::wrap::cols(shown.trim_end()) <= 30,
            "a row leaked past the width: {shown:?}"
        );
        assert!(
            line.spans
                .iter()
                .all(|s| s.style.fg == Some(status_done_color())),
            "a row lost the summary's dim dress: {line:?}"
        );
    }
    let all = painted
        .iter()
        .map(plain)
        .collect::<Vec<_>>()
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert_eq!(
        all, "Done for 1m 35s · 1.5M tokens (1.2M cached) · 2 shells still running",
        "nothing lost, nothing reordered"
    );
}

// ===== spinner 样式（docs/ui/spinner.md） =====

/// 盲文帧第 `i` 格的点数。
fn dot_count(frame: &str, i: usize) -> u32 {
    let c = frame.chars().nth(i).expect("a cell");
    assert!(
        ('\u{2800}'..='\u{28FF}').contains(&c),
        "{c:?} is not a braille cell"
    );
    (c as u32 - 0x2800).count_ones()
}

#[test]
fn the_default_status_line_is_the_gravity_track() {
    // `status_line` 与 `status_line_with_verb` 用的是目录的*默认*样式，
    // 无论默认是什么——每个动画相位都逐字节相同。
    let mut value = status(42, TokenArrow::Down, 3, None);
    for ms in [0u64, 80, 400, 715] {
        value.elapsed = Duration::from_millis(ms);
        assert_eq!(
            status_line(&value, 200),
            styled_status_line(&value, None, Spinner::Gravity, 200),
            "at {ms} ms"
        );
        assert_eq!(
            status_line_with_verb(&value, Some("Testing"), 200),
            styled_status_line(&value, Some("Testing"), Spinner::Gravity, 200),
            "with a verb override at {ms} ms"
        );
    }
    // 未选样式的新会话实际打开的就是它：贴左墙、落在地上的球。
    value.elapsed = Duration::ZERO;
    let text = plain(&status_line(&value, 200));
    assert!(
        text.starts_with("⣤⣀⣀⣀⣀⣀⣀⣀ Working…"),
        "the default line wears the gravity track: {text:?}"
    );
}

#[test]
fn every_style_animates_in_single_width_fixed_width_frames() {
    // 宽字形会把动词和其后的指标挤歪，宽度不同的帧还会让它们抖动：每种
    // 样式的每一帧都与首帧同宽，每个字形占一列。
    for spinner in Spinner::ALL {
        let first = frame_text(spinner, 0);
        assert!(!first.is_empty(), "{}: empty frame", spinner.name());
        let base = crate::ui::wrap::cols(&first);
        for ms in (0..2_400).step_by(10) {
            let frame = frame_text(spinner, ms);
            let measured = crate::ui::wrap::cols(&frame);
            assert_eq!(
                measured,
                frame.chars().count(),
                "{} at {ms} ms: wide glyph in {frame:?}",
                spinner.name()
            );
            assert_eq!(
                measured,
                base,
                "{} at {ms} ms: {frame:?} drifted from the width of {first:?}",
                spinner.name()
            );
        }
    }
}

#[test]
fn each_style_opens_the_line_with_its_own_first_frame() {
    // 重力球贴左墙、落地：两个点列填满首格下半，地板从其余格下延伸。
    let first_frames = [
        (Spinner::Dots, "⠋"),
        (Spinner::Line, "|"),
        (Spinner::Bars, "▁"),
        (Spinner::Pulse, "●"),
        (Spinner::Blocks, "▙"),
        (Spinner::Sparkle, "·"),
        (Spinner::Gravity, "⣤⣀⣀⣀⣀⣀⣀⣀"),
        (Spinner::Comet, "(●•·   )"),
    ];
    for (spinner, expected) in first_frames {
        assert_eq!(frame_text(spinner, 0), expected, "{}", spinner.name());

        let mut value = status(0, TokenArrow::Down, 0, None);
        value.elapsed = Duration::ZERO;
        let text = plain(&styled_status_line(&value, None, spinner, 200));
        assert!(
            text.starts_with(&format!("{expected} Working… (0s · esc to interrupt)")),
            "{}: one separator space before the verb: {text:?}",
            spinner.name()
        );
    }
}

#[test]
fn a_one_cell_style_puts_the_glyph_and_its_separator_in_one_span() {
    // 彗星占八个 span（每格一个）；单格样式只占一个——字形和末尾的分隔
    // 符——因此动词的 shimmer span 从下标 1 开始，那一格是白色粗体头。
    let span = leading_span(Spinner::Dots, 0);
    assert_eq!(span.content.as_ref(), "⠋ ");
    assert_eq!(span.style.fg, Some(status_color()), "the white head");
    assert!(
        span.style.add_modifier.contains(Modifier::BOLD),
        "bold head"
    );

    let mut value = status(0, TokenArrow::Down, 0, None);
    value.elapsed = Duration::ZERO;
    let line = styled_status_line(&value, None, Spinner::Dots, 200);
    assert_eq!(
        line.spans[1].content.as_ref(),
        "W",
        "the verb follows at once"
    );
}

#[test]
fn the_sparkle_blooms_into_a_star_and_back_in_the_banner_gradient() {
    // 120 ms 一帧：· ✢ ✳ ✶ ✻ ✽ ✻ ✶ ✳ ✢——火花张开成重星再收拢，颜色
    // 跟着页头的青 → 蓝渐变走。
    let frames: Vec<String> = (0..10)
        .map(|i| frame_text(Spinner::Sparkle, i * 120))
        .collect();
    assert_eq!(
        frames,
        ["·", "✢", "✳", "✶", "✻", "✽", "✻", "✶", "✳", "✢"],
        "the bloom and its fade"
    );
    assert_eq!(frame_text(Spinner::Sparkle, 1200), "·", "loops after 1.2 s");

    let spark = leading_span(Spinner::Sparkle, 0);
    let star = leading_span(Spinner::Sparkle, 600);
    let (cyan, blue) = gradient_ends();
    assert_eq!(spark.style.fg, Some(cyan), "the spark is cyan");
    assert_eq!(star.style.fg, Some(blue), "the full star is blue");
    assert!(
        spark.style.add_modifier.contains(Modifier::BOLD),
        "and bold"
    );
}

#[test]
fn the_pulse_dot_breathes_dim_to_bright_without_moving() {
    // 一个字形，按运行中项目符号的节奏以升余弦呼吸着色：谷底暗、峰顶白，
    // 半个周期后重复——是胀缩而不是闪烁。
    assert_eq!(frame_text(Spinner::Pulse, 0), "●");
    assert_eq!(frame_text(Spinner::Pulse, 500), "●");

    let (dr, dg, db) = rgb_of(tool_pulse_dim());
    assert_eq!(
        leading_span(Spinner::Pulse, 0).style.fg,
        Some(Color::Rgb(dr, dg, db)),
        "the breath starts dim"
    );
    assert_eq!(
        leading_span(Spinner::Pulse, 500).style.fg,
        Some(spinner_pulse_bright()),
        "half a breath later it crests at the text colour"
    );
    let bright = rgb_of(spinner_pulse_bright()).0;
    let quarter = rgb3(&leading_span(Spinner::Pulse, 250)).0;
    assert!(dr < quarter && quarter < bright, "the swell is gradual");
}

#[test]
fn the_bars_rise_and_fall_brightening_with_height() {
    let frames: Vec<String> = (0..14).map(|i| frame_text(Spinner::Bars, i * 60)).collect();
    assert_eq!(frames.concat(), "▁▂▃▄▅▆▇█▇▆▅▄▃▂", "a level meter bouncing");

    let low = rgb3(&leading_span(Spinner::Bars, 0)).0;
    let high = rgb3(&leading_span(Spinner::Bars, 7 * 60)).0;
    assert!(low < high, "the full bar is brightest: {low} vs {high}");
    assert_eq!(
        leading_span(Spinner::Bars, 7 * 60).style.fg,
        Some(spinner_bars_high()),
        "…and that is the text colour"
    );
}

#[test]
fn the_blocks_turn_through_the_banner_gradient() {
    // 吉祥物自己的象限字形顺时针旋转，缺失的象限绕圈移动，颜色取自横幅
    // 渐变。
    let frames: Vec<String> = (0..4)
        .map(|i| frame_text(Spinner::Blocks, i * 150))
        .collect();
    assert_eq!(frames, ["▙", "▛", "▜", "▟"]);

    let (cyan, blue) = gradient_ends();
    assert_eq!(
        leading_span(Spinner::Blocks, 0).style.fg,
        Some(cyan),
        "start of the wash"
    );
    assert_eq!(
        leading_span(Spinner::Blocks, 450).style.fg,
        Some(blue),
        "end of the wash"
    );
}

#[test]
fn the_classic_styles_step_one_glyph_per_interval() {
    let dots: Vec<String> = (0..10).map(|i| frame_text(Spinner::Dots, i * 80)).collect();
    assert_eq!(dots.concat(), "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏");

    let line: Vec<String> = (0..4).map(|i| frame_text(Spinner::Line, i * 100)).collect();
    assert_eq!(line.concat(), "|/-\\");
    assert_eq!(frame_text(Spinner::Dots, 800), "⠋", "dots loop after 0.8 s");
}

#[test]
fn the_gravity_ball_hops_along_the_floor_and_touches_down_at_each_wall() {
    // 八格盲文轨道：底点行铺一条地板，一个 2×2 点的球匀速来回（每
    // SPINNER_GRAVITY_SWEEP 一个往返），同时沿抛物线跳（每
    // SPINNER_GRAVITY_HOP 一跳）——一个往返四跳，因此恰好碰到每面墙时
    // 落地。
    let cases = [
        (0, "⣤⣀⣀⣀⣀⣀⣀⣀", "t=0: on the floor against the left wall"),
        (
            1_200,
            "⣀⣀⣀⣀⣀⣀⣀⣤",
            "half a sweep: on the floor at the right wall",
        ),
        (2_400, "⣤⣀⣀⣀⣀⣀⣀⣀", "a full sweep later it is back"),
        (
            150,
            "⣘⣃⣀⣀⣀⣀⣀⣀",
            "a quarter hop in: the ball is up, one dot column in",
        ),
        (
            300,
            "⣀⣘⣃⣀⣀⣀⣀⣀",
            "the apex: the ball straddles two cells, floor intact",
        ),
    ];
    for (ms, expected, why) in cases {
        assert_eq!(
            frame_text(Spinner::Gravity, ms),
            expected,
            "at {ms} ms: {why}"
        );
    }
    // 每一帧都在每格下方保留地板。
    for ms in (0..2_400).step_by(30) {
        let frame = frame_text(Spinner::Gravity, ms);
        for (i, c) in frame.chars().enumerate() {
            let floor = (c as u32 - 0x2800) & 0xC0;
            assert_eq!(floor, 0xC0, "at {ms} ms cell {i} lost its floor: {frame}");
        }
    }
}

#[test]
fn the_gravity_ball_wears_the_gradient_over_a_dim_floor() {
    let (cyan, blue) = gradient_ends();
    let at_left = track_cells(Spinner::Gravity, 0);
    assert_eq!(
        at_left[0].style.fg,
        Some(cyan),
        "the ball at the left wall is cyan"
    );
    for span in &at_left[1..] {
        assert_eq!(
            span.style.fg,
            Some(status_detail_color()),
            "the bare floor is dim: {:?}",
            span.content
        );
    }

    let at_right = track_cells(Spinner::Gravity, 1_200);
    assert_eq!(
        at_right[7].style.fg,
        Some(blue),
        "the ball at the right wall is blue"
    );
    assert_eq!(
        at_right[7].content.as_ref(),
        "⣤ ",
        "the last cell carries the separator space"
    );
}

#[test]
fn the_wave_rolls_down_the_track_and_reflects_off_the_walls() {
    // 每个点列一个点沿八格走正弦（每格恰好两点），一个波长横跨轨道；相位
    // 来回，扫掠两端反向——每程都走整数个波长，反向帧就是起始帧。
    let start = frame_text(Spinner::Wave, 0);
    for i in 0..8 {
        assert_eq!(dot_count(&start, i), 2, "cell {i} of {start}");
    }

    let turn = frame_text(Spinner::Wave, 1_700);
    assert_eq!(
        turn, start,
        "at the turn (three wavelengths on) the wave is back in phase"
    );
    assert_ne!(start, frame_text(Spinner::Wave, 200), "the wave moves");
    assert_eq!(
        frame_text(Spinner::Wave, 1_700 - 200),
        frame_text(Spinner::Wave, 1_700 + 200),
        "the crawl back retraces the crawl out"
    );
    assert_eq!(
        frame_text(Spinner::Wave, 3_400),
        start,
        "a full sweep later it is back where it started"
    );
}

#[test]
fn the_wave_wears_the_gradient_across_the_track() {
    let (cyan, blue) = gradient_ends();
    let spans = track_cells(Spinner::Wave, 0);
    assert_eq!(spans[0].style.fg, Some(cyan), "cyan at the left");
    assert_eq!(spans[7].style.fg, Some(blue), "blue at the right");
    let reds: Vec<u8> = spans.iter().map(|s| red_channel(s.style.fg)).collect();
    assert!(
        reds.windows(2).all(|w| w[0] <= w[1]),
        "the wash runs monotonically across the track: {reds:?}"
    );
}

#[test]
fn render_live_wears_the_session_spinner_on_the_status_row() {
    // 条带的状态行按会话选中的样式构建，用的正是选择器预览的渲染器。
    let mut subject = App::new();
    subject.set_spinner(Spinner::Dots);
    subject.begin_stream();
    // 3.2 秒：40 个点帧之后回到第一帧（40 ≡ 0 mod 10）。
    subject.set_status_times(Duration::from_millis(3_200), None);
    let mut canvas = buffer(60, 5);
    render_live(canvas.area, &mut canvas, &subject);

    assert_eq!(
        row(&canvas, 0, 60).trim_end(),
        "⠋ Working… (3s · esc to interrupt)",
        "the status row opens with the chosen dots spinner"
    );
    assert_eq!(canvas[(0, 0)].fg, status_color(), "the white head");
}
