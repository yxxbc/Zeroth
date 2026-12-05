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

fn hint_summary() -> HistoryItem {
    HistoryItem::Summary(TurnSummary {
        verb: "Worked",
        secs: 2,
        timestamp: String::new(),
        shells: 0,
        tokens: 0,
        estimated: 0,
        cached: 0,
        cache_write: 0,
    })
}

fn hint_fixture(path: &str, output: &str, state: ToolStatus) -> App {
    let mut subject = App::new();
    subject.set_path_display(PathDisplay::new("/project", None));
    subject
        .conversation
        .history
        .push(HistoryItem::Tool(tool("Edit", path, state, output)));
    subject.conversation.history.push(hint_summary());
    subject
}

fn hint_rows(subject: &App, width: u16) -> Vec<String> {
    conversation_lines(
        &subject.conversation.history,
        width,
        subject.path_display(),
        false,
    )
    .iter()
    .map(plain)
    .collect()
}

#[test]
fn review_hint_follows_a_successful_project_edit_once() {
    let mut subject = hint_fixture(
        "/project/a.rs",
        "Updated a.rs (+1 -1)\n1 +new",
        ToolStatus::Ok,
    );
    subject.conversation.history.insert(
        0,
        HistoryItem::Tool(tool(
            "Write",
            "/project/b.rs",
            ToolStatus::Ok,
            "Wrote 2 lines to b.rs\n1 new",
        )),
    );
    let painted = hint_rows(&subject, 80);
    assert_eq!(
        painted
            .iter()
            .filter(|s| s.contains("Review the current worktree with /diff"))
            .count(),
        1,
        "{painted:?}"
    );
    // 有工具的回合由 C11 承担回执（`docs/ui/redesign.md` §1.3.4），
    // 不再画 `Worked for`；「去看改动」紧跟摘要行。
    let summary = painted
        .iter()
        .position(|s| s.contains("Ran 2 tools"))
        .expect("the collapsed summary row");
    assert_eq!(
        painted[summary + 1],
        "Review the current worktree with /diff"
    );
}

#[test]
fn review_hint_is_shared_by_inline_and_transcript() {
    let subject = hint_fixture(
        "/project/a.rs",
        "Updated a.rs (+1 -1)\n1 +new",
        ToolStatus::Ok,
    );
    let expanded: Vec<String> = transcript_lines(&subject, 80).iter().map(plain).collect();
    assert_eq!(
        expanded
            .iter()
            .filter(|s| s.contains("Review the current worktree with /diff"))
            .count(),
        1,
        "{expanded:?}"
    );
}

#[test]
fn review_hint_excludes_failed_noop_external_and_scratchpad_edits() {
    for (path, output, state) in [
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
    ] {
        let mut subject = hint_fixture(path, output, state);
        subject.set_path_display(
            PathDisplay::new("/project", None).with_scratchpad(Some("/project/scratch".into())),
        );
        assert!(
            !hint_rows(&subject, 80).iter().any(|s| s.contains("/diff")),
            "{path}"
        );
    }
}

#[test]
fn review_hint_is_suppressed_by_an_error_and_does_not_leak_into_the_next_turn() {
    let mut subject = hint_fixture("/project/a.rs", "Updated a.rs (+1 -1)", ToolStatus::Ok);
    subject.conversation.history.insert(
        1,
        HistoryItem::Message(Message {
            role: Role::Error,
            text: "Conversation interrupted".into(),
            timestamp: String::new(),
            images: Vec::new(),
        }),
    );
    assert!(!hint_rows(&subject, 80).iter().any(|s| s.contains("/diff")));
    subject.conversation.history.remove(1);
    subject.conversation.history.push(hint_summary());
    let painted = hint_rows(&subject, 80);
    assert_eq!(
        painted.iter().filter(|s| s.contains("/diff")).count(),
        1,
        "{painted:?}"
    );
}

#[test]
fn review_hint_keeps_edits_before_a_steering_message_and_wraps() {
    let mut subject = hint_fixture("/project/a.rs", "Updated a.rs (+1 -1)", ToolStatus::Ok);
    subject.conversation.history.insert(
        1,
        HistoryItem::Message(Message {
            role: Role::User,
            text: "also check this".into(),
            timestamp: String::new(),
            images: Vec::new(),
        }),
    );
    let painted = hint_rows(&subject, 20);
    assert!(painted.iter().all(|s| cols(s) <= 20), "{painted:?}");
    assert!(
        painted
            .join(" ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .contains("Review the current worktree with /diff"),
        "{painted:?}"
    );
}

#[test]
fn review_hint_recovers_after_a_previous_failed_turn() {
    let mut subject = hint_fixture("/project/a.rs", "Updated a.rs (+1 -1)", ToolStatus::Ok);
    subject
        .conversation
        .history
        .insert(0, msg(Role::User, "new task"));
    subject
        .conversation
        .history
        .insert(0, msg(Role::Error, "previous request failed"));
    let painted = hint_rows(&subject, 80);
    assert!(
        painted
            .iter()
            .any(|s| s.contains("Review the current worktree with /diff")),
        "{painted:?}"
    );
}

#[test]
fn review_hint_resolves_relative_scratchpad_and_traversal_paths() {
    for path in ["scratch/a.rs", "src/../scratch/a.rs", "../external/a.rs"] {
        let mut subject = hint_fixture(path, "Updated a.rs (+1 -1)", ToolStatus::Ok);
        subject.set_path_display(
            PathDisplay::new("/project", None).with_scratchpad(Some("/project/scratch".into())),
        );
        assert!(
            !hint_rows(&subject, 80).iter().any(|s| s.contains("/diff")),
            "{path} must not suggest project review"
        );
    }
    let mut unknown = hint_fixture("/project/a.rs", "Updated a.rs (+1 -1)", ToolStatus::Ok);
    unknown.set_path_display(PathDisplay::VERBATIM);
    assert!(!hint_rows(&unknown, 80).iter().any(|s| s.contains("/diff")));
}

#[test]
fn review_hint_includes_actual_empty_file_creation_reports() {
    for output in ["Wrote 0 lines to empty.rs", "Created empty.rs (0 lines)"] {
        let mut subject = hint_fixture("/project/empty.rs", output, ToolStatus::Ok);
        let HistoryItem::Tool(created) = &mut subject.conversation.history[0] else {
            unreachable!()
        };
        created.name = "Write".into();
        let painted = hint_rows(&subject, 80);
        assert!(
            painted.iter().any(|s| s.contains("/diff")),
            "{output}: {painted:?}"
        );
    }
}

#[test]
fn edit_cell_colours_the_summary_counts() {
    let output = "Updated a.rs (+6 -2)\n1 +x";
    let painted = tool_lines(
        &tool("Edit", "a.rs", ToolStatus::Ok, output),
        80,
        &PathDisplay::VERBATIM,
    );
    let summary = &painted[1];
    let plus = summary
        .spans
        .iter()
        .find(|s| s.content.as_ref() == "+6")
        .unwrap();
    assert_eq!(plus.style.fg, Some(tool_diff_add_color()));
    let minus = summary
        .spans
        .iter()
        .find(|s| s.content.as_ref() == "-2")
        .unwrap();
    assert_eq!(minus.style.fg, Some(tool_diff_del_color()));
}

#[test]
fn transcript_shows_no_stamp_on_assistant_tool_or_summary_items() {
    let mut subject = App::new();
    subject.conversation.history = vec![
        HistoryItem::Message(Message {
            role: Role::Assistant,
            text: "hello".to_string(),
            timestamp: STAMP.to_string(),
            images: Vec::new(),
        }),
        HistoryItem::Tool(ToolCall {
            name: "Read".to_string(),
            args: "f".to_string(),
            status: ToolStatus::Ok,
            output: "out".to_string(),
            timestamp: STAMP.to_string(),
            shell: false,
            truncated: false,
            context_output: None,
            arguments: None,
            approval_note: None,
            batch: None,
            call_id: None,
            position: None,
            run: zeroth_model::events::ToolRun::default(),
        }),
        HistoryItem::Summary(TurnSummary {
            verb: "Done",
            secs: 12,
            timestamp: STAMP.to_string(),
            shells: 0,
            tokens: 0,
            estimated: 0,
            cached: 0,
            cache_write: 0,
        }),
    ];
    let all: String = transcript_lines(&subject, 60)
        .iter()
        .map(plain)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !all.contains(STAMP),
        "only the user message shows a stamp: {all:?}"
    );
}

#[test]
fn the_interrupt_hint_follows_the_active_language() {
    // 界面第一条 i18n 键：`ZEROTH_LANG=zh` 下同一条状态行
    // （`src/i18n.rs`、`docs/research/i18n.md`）。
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

#[test]
fn status_line_just_submitted_shows_only_the_verb_and_seconds() {
    // 显示哪些子句与样式无关，而彗星帧最容易读——因此这里点名该样式，
    // 而不是搭默认样式的便车（`the_default_status_line_is_the_gravity_track`）。
    let line = styled_status_line(
        &status(0, TokenArrow::Down, 0, None),
        None,
        Spinner::Comet,
        200,
    );
    let flat_text = plain(&line);
    assert_eq!(
        flat_text, "(●•·   ) Working… (0s · esc to interrupt)",
        "the bare just-submitted state, comet on the first frame"
    );
    assert!(
        !flat_text.contains("tokens"),
        "no token clause while the tally is 0"
    );
    assert!(!flat_text.contains("Thinking"), "no thinking clause");
}

#[test]
fn format_elapsed_is_bare_seconds_under_a_minute() {
    assert_eq!(format_elapsed(0), "0s");
    assert_eq!(format_elapsed(5), "5s");
    assert_eq!(format_elapsed(59), "59s");
}

#[test]
fn format_elapsed_combines_minutes_and_seconds() {
    // 秒数在一分钟内持续跳动，“working…” 计时器因此永远不会像卡住。
    assert_eq!(format_elapsed(60), "1m 0s");
    assert_eq!(format_elapsed(90), "1m 30s");
    assert_eq!(format_elapsed(600), "10m 0s");
    assert_eq!(format_elapsed(3_599), "59m 59s");
}

#[test]
fn format_elapsed_combines_hours_and_minutes_past_an_hour() {
    assert_eq!(format_elapsed(3_600), "1h 0m");
    assert_eq!(format_elapsed(3_661), "1h 1m");
    assert_eq!(format_elapsed(7_200), "2h 0m");
    assert_eq!(format_elapsed(7_380), "2h 3m");
    assert_eq!(format_elapsed(90_000), "25h 0m");
}

#[test]
fn format_timeout_drops_the_zero_parts_a_limit_has_no_use_for() {
    // 运行中的 `bash` 单元格用 `(22s · wait 1m 50s)` 子句在跳动的耗时旁
    // 标出命令超时（docs/ui/tool-streaming.md）。限额读数取整：工具默认
    // 120 000 ms 写作 `2m`，绝不写 `2m 0s`——耗时因为会动才保留秒。
    assert_eq!(format_timeout(120_000), "2m");
    assert_eq!(format_timeout(110_000), "1m 50s");
    assert_eq!(format_timeout(600_000), "10m");
    assert_eq!(format_timeout(30_000), "30s");
    assert_eq!(format_timeout(3_600_000), "1h");
    assert_eq!(format_timeout(3_661_000), "1h 1m 1s");
}

#[test]
fn format_timeout_keeps_a_sub_second_remainder() {
    // 模型可能发来任意毫秒数；把限额四舍五入就是误报，因此保留小数，
    // 只去掉末尾的零。
    assert_eq!(format_timeout(1_500), "1.5s");
    assert_eq!(format_timeout(250), "0.25s");
    assert_eq!(format_timeout(61_001), "1m 1.001s");
    assert_eq!(format_timeout(0), "0s");
}

#[test]
fn status_line_humanizes_a_long_elapsed_into_minutes_and_seconds() {
    let flat_text = plain(&status_line(&status(100, TokenArrow::Down, 90, None), 200));
    assert!(
        flat_text.contains("(1m 30s · ↓ 100 tokens"),
        "the elapsed reads m/s past a minute: {flat_text:?}"
    );
    assert!(
        !flat_text.contains("(90s"),
        "no bare-seconds form past a minute: {flat_text:?}"
    );
}

#[test]
fn status_line_humanizes_the_thinking_clause_too() {
    // 耗时 200s → 3m 20s，思考 75s → 1m 15s。
    let flat_text = plain(&status_line(
        &status(150, TokenArrow::Down, 200, Some(75)),
        200,
    ));
    assert!(
        flat_text.contains("(3m 20s "),
        "elapsed humanized: {flat_text:?}"
    );
    assert!(
        flat_text.contains("Thinking for 1m 15s"),
        "thinking clause humanized: {flat_text:?}"
    );
}

#[test]
fn summary_humanizes_a_long_turn() {
    let summary = TurnSummary {
        verb: "Done",
        secs: 3_661,
        timestamp: String::new(),
        shells: 0,
        tokens: 0,
        estimated: 0,
        cached: 0,
        cache_write: 0,
    };
    assert_eq!(plain(&summary_lines(&summary, 80)[0]), "Done for 1h 1m");
}

#[test]
fn status_line_shows_the_token_tally_with_a_down_arrow() {
    let flat_text = plain(&status_line(&status(100, TokenArrow::Down, 1, None), 200));
    assert!(
        flat_text.ends_with("Working… (1s · ↓ 100 tokens · esc to interrupt)"),
        "{flat_text:?}"
    );
}

#[test]
fn format_token_count_humanizes_thousands_and_millions() {
    // 真实用量能到六位数（每个代理回合都重新计整份上下文）——单行状态里
    // 裸整数已经不便阅读。
    assert_eq!(format_token_count(0), "0");
    assert_eq!(format_token_count(999), "999");
    assert_eq!(format_token_count(1_000), "1k");
    assert_eq!(format_token_count(8_063), "8.1k");
    assert_eq!(format_token_count(15_049), "15k");
    assert_eq!(format_token_count(154_302), "154.3k");
    assert_eq!(format_token_count(2_000_000), "2M");
    assert_eq!(format_token_count(1_234_567), "1.2M");
}

#[test]
fn status_line_humanizes_a_large_token_tally() {
    // 真实用量一旦把计数推过一千，状态行改用紧凑形式（小估算仍显示裸数）。
    let flat_text = plain(&status_line(&status(8_063, TokenArrow::Down, 1, None), 200));
    assert!(
        flat_text.contains("↓ 8.1k tokens"),
        "the tally reads compact: {flat_text:?}"
    );
}

#[test]
fn summary_lines_append_the_real_token_usage() {
    // 后端报告了用量的回合会把它随摘要一起提交——旁边的缓存份额就是
    // 缓存生效的可见证据。
    let mut summary = TurnSummary {
        verb: "Done",
        secs: 12,
        timestamp: String::new(),
        shells: 0,
        tokens: 8_203,
        estimated: 0,
        cached: 8_063,
        cache_write: 0,
    };
    assert_eq!(
        plain(&summary_lines(&summary, 80)[0]),
        "Done for 12s · 8.2k tokens (8.1k cached)"
    );
    // *预热*缓存的回合也要说明：显式缓存的服务方对这次写入按高价计费，
    // 只写 `8.2k tokens` 的回执会让首回合看起来像缓存毫无作用。
    summary.cache_write = 1_204;
    assert_eq!(
        plain(&summary_lines(&summary, 80)[0]),
        "Done for 12s · 8.2k tokens (8.1k cached · 1.2k written)",
        "both halves when both apply"
    );
    summary.cached = 0;
    assert_eq!(
        plain(&summary_lines(&summary, 80)[0]),
        "Done for 12s · 8.2k tokens (1.2k written)",
        "a zero half is omitted"
    );
    summary.cache_write = 0;
    assert_eq!(
        plain(&summary_lines(&summary, 80)[0]),
        "Done for 12s · 8.2k tokens",
        "no parenthetical when nothing was cached or written"
    );
    summary.tokens = 0;
    assert_eq!(
        plain(&summary_lines(&summary, 80)[0]),
        "Done for 12s",
        "a usage-less turn (the dummy) keeps the bare summary"
    );
}

#[test]
fn summary_lines_mark_an_estimated_share_with_approx() {
    // 被打断回合的回执（docs/input/interrupt.md）：被 Esc 截断的那轮从未
    // 报告用量，因此这份份额是应用自己的估算。行内只显示一个总数，并按
    // /context 页标记自算计数的方式标记，回执上的裸数字因此总来自服务方。
    let mut summary = TurnSummary {
        verb: "Worked",
        secs: 8,
        timestamp: String::new(),
        shells: 0,
        tokens: 20_000,
        estimated: 4_300,
        cached: 8_000,
        cache_write: 0,
    };
    assert_eq!(
        plain(&summary_lines(&summary, 80)[0]),
        "Worked for 8s · ≈24.3k tokens (8k cached)",
        "the frames' tokens and the cut round's estimate, one marked total"
    );
    summary.tokens = 0;
    summary.cached = 0;
    assert_eq!(
        plain(&summary_lines(&summary, 80)[0]),
        "Worked for 8s · ≈4.3k tokens",
        "nothing reported (the offline demo): all of it estimated"
    );
    summary.tokens = 24_300;
    summary.estimated = 0;
    assert_eq!(
        plain(&summary_lines(&summary, 80)[0]),
        "Worked for 8s · 24.3k tokens",
        "nothing estimated reads bare"
    );
}

#[test]
fn status_line_flips_to_an_up_arrow_after_a_tool() {
    let flat_text = plain(&status_line(&status(200, TokenArrow::Up, 1, None), 200));
    assert!(
        flat_text.contains("↑ 200 tokens"),
        "up arrow after a tool: {flat_text:?}"
    );
    assert!(
        !flat_text.contains('↓'),
        "not the down arrow: {flat_text:?}"
    );
}

#[test]
fn status_line_shows_thinking_only_while_thinking() {
    let thinking = plain(&status_line(
        &status(150, TokenArrow::Down, 1, Some(0)),
        200,
    ));
    assert!(
        thinking.ends_with("Working… (1s · ↓ 150 tokens · Thinking for 0s · esc to interrupt)"),
        "{thinking:?}"
    );
    let not = plain(&status_line(&status(150, TokenArrow::Down, 1, None), 200));
    assert!(
        !not.contains("Thinking"),
        "dropped once thinking ends: {not:?}"
    );
}

#[test]
fn status_line_shows_the_retry_count_between_tokens_and_the_hint() {
    let flat_text = plain(&status_line(&status_retrying(2, 3, 42), 200));
    assert!(
        flat_text.ends_with("Working… (5s · ↑ 42 tokens · retrying 2/3 · esc to interrupt)"),
        "the retry clause sits after the tokens and before the hint: {flat_text:?}"
    );
}

#[test]
fn status_line_shows_the_retry_count_even_with_no_tokens_yet() {
    // 首字节前就失败的连接只有输入计入；子句仍然显示。
    let flat_text = plain(&status_line(&status_retrying(1, 3, 0), 200));
    assert!(flat_text.contains("· retrying 1/3 ·"), "{flat_text:?}");
}

#[test]
fn status_line_has_no_retry_clause_when_not_retrying() {
    let flat_text = plain(&status_line(&status(42, TokenArrow::Down, 5, None), 200));
    assert!(!flat_text.contains("retrying"), "{flat_text:?}");
}

#[test]
fn the_retry_clause_stands_out_in_its_own_colour() {
    let line = status_line(&status_retrying(1, 3, 0), 200);
    let retry = line
        .spans
        .iter()
        .find(|s| s.content.contains("retrying"))
        .expect("a span carrying the retry clause");
    assert_eq!(
        retry.style.fg,
        Some(status_retry_color()),
        "the retry clause uses the warning colour, not the dim metric grey"
    );
    assert_ne!(
        status_retry_color(),
        status_detail_color(),
        "the retry colour is distinct from the dim metrics"
    );
}

#[test]
fn status_line_always_ends_with_the_interrupt_hint() {
    // codex 的可发现性提示，在任何阶段都是详情最后的暗色子句
    // （docs/input/interrupt.md）。
    for status in [
        status(0, TokenArrow::Down, 0, None),
        status(100, TokenArrow::Down, 1, None),
        status(150, TokenArrow::Down, 1, Some(0)),
    ] {
        let flat_text = plain(&status_line(&status, 200));
        assert!(flat_text.ends_with(" · esc to interrupt)"), "{flat_text:?}");
    }
}

#[test]
fn status_spinner_comet_sweeps_between_the_walls_and_its_tail_whips() {
    // 彗星 spinner 每 SPINNER_INTERVAL（80 ms）推进一帧：头拖着渐隐的尾
    // 扫向右墙，反弹（尾巴在身后甩回），再扫回左墙（紧贴 `(`，用上最左
    // 一格），然后循环。
    let frame_at = |ms: u64| {
        let mut s = status(0, TokenArrow::Down, 0, None);
        s.elapsed = Duration::from_millis(ms);
        let flat_text = plain(&styled_status_line(&s, None, Spinner::Comet, 200));
        flat_text
            .chars()
            .take_while(|&c| c != 'W')
            .collect::<String>()
    };
    assert_eq!(
        frame_at(0).trim_end(),
        "(●•·   )",
        "head flush at the left wall, tail trailing right"
    );
    assert_eq!(
        frame_at(80).trim_end(),
        "(•●    )",
        "one frame later — moving right, the tail behind (its faint end under the head)"
    );
    assert_eq!(
        frame_at(160).trim_end(),
        "(·•●   )",
        "the full tail streams out behind the head"
    );
    assert_eq!(
        frame_at(400).trim_end(),
        "(   ·•●)",
        "head out at the right wall"
    );
    assert_eq!(
        frame_at(480).trim_end(),
        "(    ●•)",
        "bounced — the tail whips around to trail rightward"
    );
    assert_eq!(
        frame_at(720).trim_end(),
        "( ●•·  )",
        "sweeping back toward the left wall"
    );
    assert_eq!(
        frame_at(800),
        frame_at(0),
        "the sweep loops after a full 10-frame cycle"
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
    // spinner：白色加粗的彗星头拖着一条尾巴，由中灰渐隐到暗色详情灰，
    // 两侧是暗色墙。
    let head = line
        .spans
        .iter()
        .find(|s| s.content.as_ref() == "●")
        .expect("the comet's head span");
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
    let mid = line
        .spans
        .iter()
        .find(|s| s.content.as_ref() == "•")
        .expect("the tail's mid span");
    assert_eq!(
        mid.style.fg,
        Some(spinner_tail_color()),
        "mid-grey tail cell"
    );
    let faint = line
        .spans
        .iter()
        .find(|s| s.content.as_ref() == "·")
        .expect("the tail's faint span");
    assert_eq!(
        faint.style.fg,
        Some(status_detail_color()),
        "the tail's end fades to the dim detail grey"
    );
    // 渐隐单调：头比中段亮，中段比尾端亮。
    let grey = |c: Option<Color>| match c {
        Some(Color::Rgb(r, _, _)) => r,
        other => panic!("expected an RGB fg, got {other:?}"),
    };
    assert!(
        grey(head.style.fg) > grey(mid.style.fg) && grey(mid.style.fg) > grey(faint.style.fg),
        "the tail fades behind the head"
    );
    assert_eq!(line.spans[0].content.as_ref(), "(", "the left wall span");
    assert_eq!(
        line.spans[0].style.fg,
        Some(status_detail_color()),
        "dim left wall"
    );
    assert_eq!(
        line.spans[SPINNER_SPAN_COUNT - 1].content.as_ref(),
        ") ",
        "the right wall carries the separator space"
    );
    assert_eq!(
        line.spans[SPINNER_SPAN_COUNT - 1].style.fg,
        Some(status_detail_color()),
        "dim right wall"
    );
    // 动词每个字符一个加粗 span（shimmer）；耗时 0 时光带不在词上，每个
    // 字符都停在页面标题的装扮里——横跨动词自身宽度的横幅渐变。
    let verb = "Working…";
    let verb_spans = &line.spans[VERB_START..VERB_START + verb.chars().count()];
    assert_eq!(
        verb_spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect::<String>(),
        verb,
        "per-char verb spans"
    );
    assert_eq!(
        verb_spans.iter().map(|s| s.style.fg).collect::<Vec<_>>(),
        title_dress_colours(verb),
        "the verb rests in the title gradient"
    );
    for span in verb_spans {
        assert!(
            span.style.add_modifier.contains(Modifier::BOLD),
            "verb chars are bold"
        );
    }
    assert_eq!(
        line.spans.last().unwrap().style.fg,
        Some(status_detail_color()),
        "dim metrics"
    );
}

#[test]
fn every_verb_swap_happens_with_the_shimmer_band_off_the_word() {
    // 轮换正好是整数个扫掠，因此每次换词都落在扫掠起点：旧词的最后一帧
    // （边界前的一次重新武装）、换词帧与新词的下一帧都把每个字符画在静止
    // 态——表中每次换词都是如此，词绝不会在波峰下改变
    // （docs/ui/status-indicator.md）。
    assert_eq!(VERB_ROTATION.as_millis() % SHIMMER_SWEEP.as_millis(), 0);
    let frame = Duration::from_millis(32);
    let mut subject = App::new();
    subject.begin_stream();
    for step in 1..=STATUS_VERBS.len() {
        let swap = VERB_ROTATION * u32::try_from(step).expect("a short table");
        let incoming = STATUS_VERBS[step % STATUS_VERBS.len()];
        for (elapsed, expected) in [
            (swap - frame, STATUS_VERBS[step - 1]),
            (swap, incoming),
            (swap + frame, incoming),
        ] {
            subject.set_status_times(elapsed, None);
            let status = subject.status().expect("a turn in flight");
            assert_eq!(status.verb, expected.working, "the verb at {elapsed:?}");
            let line = styled_status_line(status, None, Spinner::Comet, 200);
            let verb_cells = status.verb.chars().count() + 1; // + the `…`
            let rest = title_dress_colours(&format!("{}…", status.verb));
            for (i, span) in line.spans[VERB_START..VERB_START + verb_cells]
                .iter()
                .enumerate()
            {
                assert_eq!(
                    span.style.fg, rest[i],
                    "{:?} lit at {elapsed:?}: {span:?}",
                    status.verb
                );
            }
        }
    }
}

#[test]
fn status_verb_wave_peaks_where_the_band_is_and_moves_with_time() {
    // "Working…" 有 8 个字符 → 周期 = 8 + 2·10 = 28。pos = padding（10）
    // 即 elapsed = 10/28 · 2 s ≈ 715 ms 时波峰落在字符 0：字符 0 被抬离
    // 静止色、趋向高亮，而字符 7（相距 7 个字符——在光带之外）恰在静止态。
    let rest = title_dress_colours("Working…");
    let toward_highlight = |fg: Option<Color>| {
        let (r, g, b) = rgb_of(fg.expect("a coloured char"));
        let (hr, hg, hb) = rgb_of(shimmer_highlight());
        r.abs_diff(hr) as u32 + g.abs_diff(hg) as u32 + b.abs_diff(hb) as u32
    };
    let mut at_crest = status(0, TokenArrow::Down, 0, None);
    at_crest.elapsed = SHIMMER_SWEEP * 10 / 28 + Duration::from_millis(5);
    let crest_on_first = status_line(&at_crest, 200);
    let first = crest_on_first.spans[VERB_START].style.fg;
    assert!(
        toward_highlight(first) < toward_highlight(rest[0]),
        "the crest lifts its char toward the highlight: {first:?} vs rest {:?}",
        rest[0]
    );
    assert_eq!(
        crest_on_first.spans[VERB_START + 7].style.fg,
        rest[7],
        "off-band chars sit at their resting colour"
    );

    // 半个扫掠之后光带移走：字符 0 回到静止态。
    let mut moved_on = status(0, TokenArrow::Down, 0, None);
    moved_on.elapsed = at_crest.elapsed + SHIMMER_SWEEP / 2;
    assert_eq!(
        status_line(&moved_on, 200).spans[VERB_START].style.fg,
        rest[0],
        "the wave moved off char 0 as time advanced"
    );
}

#[test]
fn the_status_verb_rests_in_the_page_titles_dress_in_every_theme() {
    // docs/ui/status-indicator.md：两次波峰之间——扫掠的大部分时间——动词
    // 与 `/mcp`、`/skills` 标题的装扮完全相同：加粗，覆着当前主题的横幅
    // 渐变、横跨自身宽度，因此像那些标题一样跟随 `/theme`。任务的
    // activeForm 也是动词，同样在自己的宽度上穿这身装扮。
    for theme in Theme::ALL {
        with_theme(theme, || {
            for verb in ["Working", "Setting up project structure"] {
                let line = styled_status_line(
                    &status(0, TokenArrow::Down, 0, None),
                    Some(verb),
                    Spinner::Comet,
                    200,
                );
                let flat_text = format!("{verb}…");
                let spans = &line.spans[VERB_START..VERB_START + flat_text.chars().count()];
                assert_eq!(
                    spans.iter().map(|s| s.content.as_ref()).collect::<String>(),
                    flat_text
                );
                assert_eq!(
                    spans.iter().map(|s| s.style.fg).collect::<Vec<_>>(),
                    title_dress_colours(&flat_text),
                    "{theme:?}: {verb:?}"
                );
                assert!(
                    spans
                        .iter()
                        .all(|s| s.style.add_modifier.contains(Modifier::BOLD)),
                    "{theme:?}: bold like a title"
                );
            }
        });
    }
}

#[test]
fn the_thinking_clause_wears_the_thinking_colour() {
    // 模型思考时，说明这一点的子句带颜色——调色板的紫色，页脚思考模式
    // 也用它（docs/ui/footer.md）——其余指标保持暗色。
    let line = status_line(&status(150, TokenArrow::Down, 1, Some(4)), 200);
    let clause = line
        .spans
        .iter()
        .find(|s| s.content.contains("Thinking for"))
        .expect("the thinking clause");
    assert_eq!(clause.style.fg, Some(status_thinking_color()));
    for span in line
        .spans
        .iter()
        .filter(|s| s.content.contains("tokens") || s.content.contains("esc to interrupt"))
    {
        assert_eq!(span.style.fg, Some(status_detail_color()), "{span:?}");
    }
    for theme in Theme::ALL {
        with_theme(theme, || {
            assert_ne!(
                status_thinking_color(),
                status_detail_color(),
                "{theme:?}: it stands out from the dim metrics"
            );
            assert_ne!(
                status_thinking_color(),
                status_retry_color(),
                "{theme:?}: and never reads as the retry warning"
            );
        });
    }
}

#[test]
fn summary_lines_is_a_single_dim_bulletless_line() {
    let summary = TurnSummary {
        verb: "Done",
        secs: 20,
        timestamp: String::new(),
        shells: 0,
        tokens: 0,
        estimated: 0,
        cached: 0,
        cache_write: 0,
    };
    let painted = summary_lines(&summary, 80);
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
        HistoryItem::Summary(TurnSummary {
            verb: "Done",
            secs: 7,
            timestamp: String::new(),
            shells: 0,
            tokens: 0,
            estimated: 0,
            cached: 0,
            cache_write: 0,
        }),
    ];
    let texts: Vec<String> = conversation_lines(&history, 80, &PathDisplay::VERBATIM, true)
        .iter()
        .map(|l| plain(l).trim_end().to_string())
        .collect();
    assert!(texts.iter().any(|t| t == "● all done"));
    assert!(
        texts.iter().any(|t| t == "Done for 7s"),
        "the summary flows inline: {texts:?}"
    );
}

#[test]
fn settled_one_liners_start_at_the_edge_like_the_turn_summary() {
    // 一步完成后留下的东西——想完的思考、读完的读取/搜索组——是一行暗色、
    // 无项目符号的文本，起于边缘、与回合摘要同列。只有单元格的 `●` 才把行
    // 向内缩两列；这些都已不再是单元格，因此都不保留项目符号宽度的内缩。
    let history = [
        HistoryItem::Reasoning(zeroth_model::types::Reasoning {
            text: "hmm".to_string(),
            secs: 0,
            tokens: 16,
            timestamp: String::new(),
        }),
        HistoryItem::Tool(tool("Bash", "ls", ToolStatus::Ok, "src")),
        HistoryItem::Summary(TurnSummary {
            verb: "Conjured",
            secs: 4,
            timestamp: String::new(),
            shells: 0,
            tokens: 10_000,
            estimated: 1_000,
            cached: 9_000,
            cache_write: 0,
        }),
    ];
    let rows: Vec<String> = conversation_lines(&history, 80, &PathDisplay::VERBATIM, false)
        .iter()
        .map(plain)
        .filter(|row| !row.is_empty())
        .collect();
    // 回合已结束（末尾有 `Summary`）：整棵工具树收成 C11 一行，取代
    // `Conjured for 4s`（`docs/ui/redesign.md` §1.3.4）。
    assert_eq!(rows, ["  Ran 1 tool · 0s · ctrl+o to expand"]);
    // 摘要行和旧的回合结语同列：两个空格起。
    let first = conversation_lines(&history, 80, &PathDisplay::VERBATIM, false);
    let row = plain(&first[0]);
    assert!(row.starts_with("  Ran 1 tool"), "{row:?}");
}

#[test]
fn render_live_shell_run_shows_running_elapsed_and_hides_the_status_line() {
    // `!` shell 运行会完全抑制 spinner 状态行，并把耗时放进
    // `⎿ Running… (Ns)` 预览（需求 3）：条带就是预览单元格——运行行加上
    // 仅实时可见的 Ctrl+B 提示（docs/tools/background.md）——再加空行，
    // 然后是外框上框线——没有状态行，也没有 `esc to interrupt` 提示。
    // 见 docs/input/shell-command.md。
    let mut subject = App::new();
    subject.begin_shell("sleep 30");
    subject.set_status_times(Duration::from_secs(3), None);
    // 越过提示延迟，使 Ctrl+B 提示行出现（docs/tools/background.md）。
    subject.set_command_elapsed(Some(Duration::from_secs(3)));
    let mut canvas = buffer(40, 6); // preview (2) + gap + (two rules + one input)
    render_live(canvas.area, &mut canvas, &subject);

    assert_eq!(
        row(&canvas, 0, 40).trim_end(),
        "  ⎿  Running… (3s)",
        "the running preview carries the elapsed the status line would have"
    );
    assert_eq!(
        row(&canvas, 1, 40).trim(),
        "(ctrl+b to run in background)",
        "the live cell hints the Ctrl+B background handoff"
    );
    assert!(
        row(&canvas, 2, 40).trim().is_empty(),
        "blank gap row below the preview"
    );
    assert_eq!(
        canvas[(0, 3)].symbol(),
        "─",
        "the box's top rule sits right under the preview gap — no status line between"
    );
    let all: String = (0..6).map(|y| row(&canvas, y, 40)).collect();
    assert!(
        !all.contains("esc to interrupt"),
        "a shell run shows no status line (and so no interrupt hint): {all:?}"
    );
    assert_eq!(
        all.matches("Running…").count(),
        1,
        "`Running…` appears only in the preview, not also in a status line"
    );
}

#[test]
fn the_transcript_expands_the_compaction_summary_dim_below_the_marker() {
    let compaction = bare_compaction("kept the gist");
    let painted = compaction_full_lines(&compaction, 80);
    assert_eq!(plain(&painted[0]), format!("● {COMPACTED_NOTICE}"));
    assert_eq!(plain(&painted[1]), format!("{INDENT}kept the gist"));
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
        verb: "Done",
        secs: 22,
        timestamp: String::new(),
        shells: 3,
        tokens: 0,
        estimated: 0,
        cached: 0,
        cache_write: 0,
    };
    assert_eq!(
        plain(&summary_lines(&summary, 80)[0]),
        "Done for 22s · 3 shells still running"
    );
    summary.shells = 1;
    assert_eq!(
        plain(&summary_lines(&summary, 80)[0]),
        "Done for 22s · 1 shell still running",
        "singular for one shell"
    );
    summary.shells = 0;
    assert_eq!(plain(&summary_lines(&summary, 80)[0]), "Done for 22s");
}

/// span 前景色的 RGB 三元组（非 RGB 颜色会 panic）。
fn span_rgb(span: &Span) -> (u8, u8, u8) {
    match span.style.fg {
        Some(Color::Rgb(r, g, b)) => (r, g, b),
        other => panic!("expected an RGB fg, got {other:?}"),
    }
}

/// 页面统一标题装扮下每个字符的颜色，按 `text` 逐字符给出——
/// [`page_title_spans`](crate::ui::header::page_title_spans) 的各段展开——
/// 以便逐字符把状态动词与 `/mcp`、`/skills` 标题对照。
fn title_dress_colours(flat_text: &str) -> Vec<Option<Color>> {
    crate::ui::header::page_title_spans(flat_text)
        .iter()
        .flat_map(|span| span.content.chars().map(move |_| span.style.fg))
        .collect()
}

/// spinner 占据状态行的前 [`SPINNER_SPAN_COUNT`] 个 span；闪烁动词的
/// 逐字符 span 紧随其后。
const VERB_START: usize = SPINNER_SPAN_COUNT;

/// 带重试指示的实时状态（动词固定为 "Working"）。
fn status_retrying(attempt: u32, max: u32, tokens: usize) -> TurnStatus {
    let mut s = status(tokens, TokenArrow::Up, 5, None);
    s.retry = Some(RetryInfo { attempt, max });
    s
}

/// 等待断线恢复的实时状态（动词固定为 "Working"）：`began`/`elapsed`
/// 分别是断线开始时与现在的回合时钟读数。
fn status_offline(host: &str, attempts: u32, began: u64, elapsed: u64) -> TurnStatus {
    let mut s = status(42, TokenArrow::Up, elapsed, None);
    s.offline = Some(OfflineInfo {
        host: host.into(),
        attempts,
        began: Duration::from_secs(began),
    });
    s
}

#[test]
fn a_waiting_status_line_wears_the_offline_verb_and_how_long_the_host_is_gone() {
    // docs/providers/offline.md：动词说明回合此刻在做什么，子句——重试
    // 子句的孪生，占同一槽位——说明已等多久，读自回合自己的时钟。
    let flat_text = plain(&status_line(
        &status_offline("api.venice.ai", 3, 20, 65),
        200,
    ));
    assert!(
        flat_text.ends_with(
            "Waiting for internet… (1m 5s · ↑ 42 tokens · offline for 45s · esc to interrupt)"
        ),
        "{flat_text:?}"
    );
    assert!(
        !flat_text.contains("Working"),
        "the offline verb replaces the turn's own: {flat_text:?}"
    );
}

#[test]
fn the_offline_verb_outranks_a_task_verb_and_shimmers_in_amber() {
    // 任务的 activeForm 说明模型在做什么；主机失联时它只能等待，因此等待
    // 占据动词槽。耗时 0 时光带不在文本上，每个动词字符都停在基色——警告
    // 琥珀色，而不是灰色基色。
    let line = status_line_with_verb(
        &status_offline("api.venice.ai", 1, 0, 0),
        Some("Setting up project structure"),
        200,
    );
    let flat_text = plain(&line);
    assert!(
        flat_text.contains("Waiting for internet…") && !flat_text.contains("Setting up"),
        "{flat_text:?}"
    );
    let verb_len = "Waiting for internet…".chars().count();
    let verb = &line.spans[VERB_START..VERB_START + verb_len];
    assert!(
        verb.iter()
            .all(|s| s.style.fg == Some(status_offline_color())),
        "the verb rests on the warning colour: {:?}",
        verb.iter().map(|s| s.style.fg).collect::<Vec<_>>()
    );
    assert!(
        !title_dress_colours("Waiting for internet…").contains(&Some(status_offline_color())),
        "the offline verb is told apart from an ordinary one by colour"
    );
    let clause = line
        .spans
        .iter()
        .find(|s| s.content.contains("offline for"))
        .expect("the offline clause");
    assert_eq!(clause.style.fg, Some(status_offline_color()));
}

#[test]
fn a_status_line_not_waiting_has_no_offline_clause() {
    let flat_text = plain(&status_line(&status(5, TokenArrow::Down, 3, None), 200));
    assert!(!flat_text.contains("offline"), "{flat_text:?}");
    assert!(!flat_text.contains("Waiting for internet"), "{flat_text:?}");
}

#[test]
fn the_status_line_clamps_to_the_width_with_an_ellipsis() {
    // 状态行按设计就是一条动画条带行（STATUS_ROWS 固定，其 shimmer/spinner
    // span 绝不能提交）——因此它不折行，而是用暗色 `…` 降级；再也不会出现
    // 窄屏下悄悄裁掉思考子句与 esc 提示的静默裁剪。
    let wide = status_line(&status(12_345, TokenArrow::Down, 150, Some(75)), 200);
    assert!(
        plain(&wide).contains("esc to interrupt"),
        "a wide terminal keeps the whole line: {:?}",
        plain(&wide)
    );
    let narrow = status_line(&status(12_345, TokenArrow::Down, 150, Some(75)), 40);
    let flat_text = plain(&narrow);
    assert!(
        crate::ui::wrap::cols(&flat_text) <= 40,
        "never overflows the width: {flat_text:?}"
    );
    assert!(flat_text.ends_with('…'), "the cut says so: {flat_text:?}");
    assert!(
        flat_text.contains("Working"),
        "the verb survives: {flat_text:?}"
    );
}

#[test]
fn the_turn_summary_wraps_to_the_width() {
    // 已提交摘要是永久滚动区——它的 token/缓存/shell 子句是回合的回执，
    // 窄终端因此整段折行，而不是丢掉尾部（旧的 `_width` 被忽略了）。
    let summary = TurnSummary {
        verb: "Done",
        secs: 95,
        timestamp: String::new(),
        shells: 2,
        tokens: 1_500_000,
        estimated: 0,
        cached: 1_200_000,
        cache_write: 0,
    };
    let painted = summary_lines(&summary, 30);
    assert!(painted.len() > 1, "the summary wrapped: {painted:?}");
    for line in &painted {
        assert!(
            crate::ui::wrap::cols(plain(line).trim_end()) <= 30,
            "no row leaks past the width: {:?}",
            plain(line)
        );
        assert!(
            line.spans
                .iter()
                .all(|s| s.style.fg == Some(status_done_color())),
            "every row keeps the summary's dim dress: {line:?}"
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

/// `styled_status_line` 在 `ms` 时为 `spinner` 打开的那一帧——动词之前的
/// 文本，去掉末尾分隔符。
fn styled_frame(spinner: Spinner, ms: u64) -> String {
    let mut s = status(0, TokenArrow::Down, 0, None);
    s.elapsed = Duration::from_millis(ms);
    let flat_text = plain(&styled_status_line(&s, None, spinner, 200));
    flat_text
        .chars()
        .take_while(|&c| c != 'W')
        .collect::<String>()
        .trim_end()
        .to_string()
}

/// `spinner` 在 `ms` 时状态行的第一个 span（一格样式是 spinner 字形格；
/// 彗星样式是左墙）。
fn first_span(spinner: Spinner, ms: u64) -> Span<'static> {
    let mut s = status(0, TokenArrow::Down, 0, None);
    s.elapsed = Duration::from_millis(ms);
    styled_status_line(&s, None, spinner, 200).spans[0].clone()
}

#[test]
fn the_default_status_line_is_the_gravity_track() {
    // `status_line` / `status_line_with_verb` 用的是目录的*默认*样式，
    // 无论默认是什么（docs/ui/spinner.md）——在动画的每个相位都逐字节
    // 相同。
    let mut s = status(42, TokenArrow::Down, 3, None);
    for ms in [0u64, 80, 400, 715] {
        s.elapsed = Duration::from_millis(ms);
        assert_eq!(
            status_line(&s, 200),
            styled_status_line(&s, None, Spinner::Gravity, 200),
            "at {ms} ms"
        );
        assert_eq!(
            status_line_with_verb(&s, Some("Testing"), 200),
            styled_status_line(&s, Some("Testing"), Spinner::Gravity, 200),
            "with a verb override at {ms} ms"
        );
    }
    // ……未选样式的新会话实际打开的就是它：贴左墙、落在地上的球。
    s.elapsed = Duration::ZERO;
    assert!(
        plain(&status_line(&s, 200)).starts_with("⣤⣀⣀⣀⣀⣀⣀⣀ Working…"),
        "the default line wears the gravity track: {:?}",
        plain(&status_line(&s, 200))
    );
}

#[test]
fn every_style_animates_in_single_width_fixed_width_frames() {
    // 宽字形会把动词及其后的指标挤歪（docs/ui/table-streaming.md
    // "Wide glyphs"），宽度不同的帧还会让它们抖动——因此每种样式的每一帧
    // 都与首帧同宽，每个字形占一列。
    for spinner in Spinner::ALL {
        let first = styled_frame(spinner, 0);
        assert!(!first.is_empty(), "{}: empty frame", spinner.name());
        for ms in (0..2_400).step_by(10) {
            let frame = styled_frame(spinner, ms);
            assert_eq!(
                crate::ui::wrap::cols(&frame),
                frame.chars().count(),
                "{} at {ms} ms: wide glyph in {frame:?}",
                spinner.name()
            );
            assert_eq!(
                crate::ui::wrap::cols(&frame),
                crate::ui::wrap::cols(&first),
                "{} at {ms} ms: {frame:?} is not the width of {first:?}",
                spinner.name()
            );
        }
    }
}

#[test]
fn each_style_opens_the_line_with_its_own_first_frame() {
    let expect = [
        (Spinner::Comet, "(●•·   )"),
        // 贴左墙、落地的球——它的两个点列填满首格下半，地板从其余格下
        // 延伸。
        (Spinner::Gravity, "⣤⣀⣀⣀⣀⣀⣀⣀"),
        (Spinner::Sparkle, "·"),
        (Spinner::Dots, "⠋"),
        (Spinner::Blocks, "▙"),
        (Spinner::Pulse, "●"),
        (Spinner::Bars, "▁"),
        (Spinner::Line, "|"),
    ];
    for (spinner, frame) in expect {
        assert_eq!(styled_frame(spinner, 0), frame, "{}", spinner.name());
        let mut s = status(0, TokenArrow::Down, 0, None);
        s.elapsed = Duration::ZERO;
        let flat_text = plain(&styled_status_line(&s, None, spinner, 200));
        assert!(
            flat_text.starts_with(&format!("{frame} Working… (0s · esc to interrupt)")),
            "{}: one separator space between the spinner and the verb: {flat_text:?}",
            spinner.name()
        );
    }
}

#[test]
fn a_one_cell_style_puts_the_glyph_and_its_separator_in_one_span() {
    // 彗星占八个 span（每格一个）；一格样式只占一个——字形加末尾分隔
    // 符——因此动词的 shimmer span 从下标 1 开始，该格是白色加粗的头。
    let span = first_span(Spinner::Dots, 0);
    assert_eq!(span.content.as_ref(), "⠋ ");
    assert_eq!(span.style.fg, Some(status_color()), "the white head");
    assert!(
        span.style.add_modifier.contains(Modifier::BOLD),
        "bold head"
    );
    let mut s = status(0, TokenArrow::Down, 0, None);
    s.elapsed = Duration::ZERO;
    let line = styled_status_line(&s, None, Spinner::Dots, 200);
    assert_eq!(
        line.spans[1].content.as_ref(),
        "W",
        "the verb follows at once"
    );
}

#[test]
fn the_sparkle_blooms_into_a_star_and_back_in_the_banner_gradient() {
    // 120 ms 十帧：· ✢ ✳ ✶ ✻ ✽ ✻ ✶ ✳ ✢——火花张开成重型星形再收拢，
    // 颜色随绽放走页头的青 → 蓝渐变（docs/ui/header.md），主题强调色因此
    // 也搭上状态行。
    let frames: Vec<String> = (0..10)
        .map(|i| styled_frame(Spinner::Sparkle, i * 120))
        .collect();
    assert_eq!(
        frames,
        ["·", "✢", "✳", "✶", "✻", "✽", "✻", "✶", "✳", "✢"],
        "the bloom and its fade"
    );
    assert_eq!(
        styled_frame(Spinner::Sparkle, 1200),
        "·",
        "loops after 1.2 s"
    );
    let spark = first_span(Spinner::Sparkle, 0);
    let star = first_span(Spinner::Sparkle, 600);
    let (r0, g0, b0) = rgb_of(header_gradient_start());
    let (r1, g1, b1) = rgb_of(header_gradient_end());
    assert_eq!(
        spark.style.fg,
        Some(Color::Rgb(r0, g0, b0)),
        "the spark is cyan"
    );
    assert_eq!(
        star.style.fg,
        Some(Color::Rgb(r1, g1, b1)),
        "the full star is blue"
    );
    assert!(spark.style.add_modifier.contains(Modifier::BOLD));
}

#[test]
fn the_pulse_dot_breathes_dim_to_bright_without_moving() {
    // 单个字形，按运行中项目符号的节奏以升余弦呼吸着色
    // （docs/ui/spinner.md）——呼吸谷底暗、峰顶白，半个周期后重复——因此
    // 它是胀缩而非闪烁。
    assert_eq!(styled_frame(Spinner::Pulse, 0), "●");
    assert_eq!(styled_frame(Spinner::Pulse, 500), "●");
    let (dr, dg, db) = rgb_of(tool_pulse_dim());
    assert_eq!(
        first_span(Spinner::Pulse, 0).style.fg,
        Some(Color::Rgb(dr, dg, db)),
        "the breath starts dim"
    );
    assert_eq!(
        first_span(Spinner::Pulse, 500).style.fg,
        Some(spinner_pulse_bright()),
        "half a breath later it is at the crest — the text colour"
    );
    let r = rgb_of(spinner_pulse_bright()).0;
    let quarter = span_rgb(&first_span(Spinner::Pulse, 250)).0;
    assert!(dr < quarter && quarter < r, "the swell is gradual");
}

#[test]
fn the_bars_rise_and_fall_brightening_with_height() {
    let frames: Vec<String> = (0..14)
        .map(|i| styled_frame(Spinner::Bars, i * 60))
        .collect();
    assert_eq!(frames.concat(), "▁▂▃▄▅▆▇█▇▆▅▄▃▂", "a level meter bouncing");
    let low = span_rgb(&first_span(Spinner::Bars, 0)).0;
    let high = span_rgb(&first_span(Spinner::Bars, 7 * 60)).0;
    assert!(low < high, "the full bar is the brightest: {low} vs {high}");
    assert_eq!(
        first_span(Spinner::Bars, 7 * 60).style.fg,
        Some(spinner_bars_high()),
        "…and it is the text colour"
    );
}

#[test]
fn the_blocks_turn_through_the_banner_gradient() {
    // 吉祥物自己的象限字形（docs/ui/mascot.md）顺时针旋转，缺失的象限
    // 绕圈移动，颜色取横幅渐变。
    let frames: Vec<String> = (0..4)
        .map(|i| styled_frame(Spinner::Blocks, i * 150))
        .collect();
    assert_eq!(frames, ["▙", "▛", "▜", "▟"]);
    let (r0, g0, b0) = rgb_of(header_gradient_start());
    let (r1, g1, b1) = rgb_of(header_gradient_end());
    assert_eq!(
        first_span(Spinner::Blocks, 0).style.fg,
        Some(Color::Rgb(r0, g0, b0))
    );
    assert_eq!(
        first_span(Spinner::Blocks, 450).style.fg,
        Some(Color::Rgb(r1, g1, b1))
    );
}

#[test]
fn the_classic_styles_step_one_glyph_per_interval() {
    let dots: Vec<String> = (0..10)
        .map(|i| styled_frame(Spinner::Dots, i * 80))
        .collect();
    assert_eq!(dots.concat(), "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏");
    let line: Vec<String> = (0..4)
        .map(|i| styled_frame(Spinner::Line, i * 100))
        .collect();
    assert_eq!(line.concat(), "|/-\\");
    assert_eq!(
        styled_frame(Spinner::Dots, 800),
        "⠋",
        "dots loop after 0.8 s"
    );
}

/// 盲文帧第 `i` 格的点数。
fn braille_dots(frame: &str, i: usize) -> u32 {
    let c = frame.chars().nth(i).expect("a cell");
    assert!(
        ('\u{2800}'..='\u{28FF}').contains(&c),
        "{c:?} is not a braille cell"
    );
    (c as u32 - 0x2800).count_ones()
}

/// 轨道样式在 `ms` 时的帧 span——状态行前八个 span，每格一个。
fn track_spans(spinner: Spinner, ms: u64) -> Vec<Span<'static>> {
    let mut s = status(0, TokenArrow::Down, 0, None);
    s.elapsed = Duration::from_millis(ms);
    styled_status_line(&s, None, spinner, 200).spans[..8].to_vec()
}

#[test]
fn the_gravity_ball_hops_along_the_floor_and_touches_down_at_each_wall() {
    // 八格盲文轨道：底点行铺一条地板，一个 2×2 点的球以恒定速度来回
    // （每 SPINNER_GRAVITY_SWEEP 一个往返），同时沿抛物线跳（每
    // SPINNER_GRAVITY_HOP 一跳）——一个往返四跳，因此恰在碰到每面墙时
    // 落地。
    assert_eq!(
        styled_frame(Spinner::Gravity, 0),
        "⣤⣀⣀⣀⣀⣀⣀⣀",
        "t=0: on the floor against the left wall"
    );
    assert_eq!(
        styled_frame(Spinner::Gravity, 1_200),
        "⣀⣀⣀⣀⣀⣀⣀⣤",
        "half a sweep: on the floor against the right wall"
    );
    assert_eq!(
        styled_frame(Spinner::Gravity, 2_400),
        "⣤⣀⣀⣀⣀⣀⣀⣀",
        "a full sweep later it is back where it started"
    );
    assert_eq!(
        styled_frame(Spinner::Gravity, 150),
        "⣘⣃⣀⣀⣀⣀⣀⣀",
        "a quarter hop in: the ball is up in the top two dot rows, one dot column in"
    );
    assert_eq!(
        styled_frame(Spinner::Gravity, 300),
        "⣀⣘⣃⣀⣀⣀⣀⣀",
        "the apex: the whole ball in the top two dot rows, straddling two cells, the floor intact under it"
    );
    // 每一帧都在每格下方保留地板。
    for ms in (0..2_400).step_by(30) {
        let frame = styled_frame(Spinner::Gravity, ms);
        for (i, c) in frame.chars().enumerate() {
            let bits = c as u32 - 0x2800;
            assert_eq!(
                bits & 0xC0,
                0xC0,
                "at {ms} ms cell {i} lost its floor: {frame}"
            );
        }
    }
}

#[test]
fn the_gravity_ball_wears_the_gradient_over_a_dim_floor() {
    let (r0, g0, b0) = rgb_of(header_gradient_start());
    let (r1, g1, b1) = rgb_of(header_gradient_end());
    let at_left = track_spans(Spinner::Gravity, 0);
    assert_eq!(
        at_left[0].style.fg,
        Some(Color::Rgb(r0, g0, b0)),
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
    let at_right = track_spans(Spinner::Gravity, 1_200);
    assert_eq!(
        at_right[7].style.fg,
        Some(Color::Rgb(r1, g1, b1)),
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
    // 每个点列一个点沿八格走正弦（因此每格恰好两点），一个波长横跨
    // 轨道；相位来回，爬行在扫掠两端反向——且每程都走整数个波长，反向处
    // 的帧就是起始帧，没有接缝。
    let start = styled_frame(Spinner::Wave, 0);
    for i in 0..8 {
        assert_eq!(braille_dots(&start, i), 2, "cell {i} of {start}");
    }
    let later = styled_frame(Spinner::Wave, 200);
    assert_ne!(start, later, "the wave moves");
    assert_eq!(
        styled_frame(Spinner::Wave, 1_700),
        start,
        "at the turn (3 wavelengths on) the wave is back in phase"
    );
    assert_eq!(
        styled_frame(Spinner::Wave, 1_700 - 200),
        styled_frame(Spinner::Wave, 1_700 + 200),
        "the crawl back retraces the crawl out"
    );
    assert_eq!(
        styled_frame(Spinner::Wave, 3_400),
        start,
        "a full sweep later it is back where it started"
    );
}

#[test]
fn the_wave_wears_the_gradient_across_the_track() {
    let (r0, g0, b0) = rgb_of(header_gradient_start());
    let (r1, g1, b1) = rgb_of(header_gradient_end());
    let spans = track_spans(Spinner::Wave, 0);
    assert_eq!(
        spans[0].style.fg,
        Some(Color::Rgb(r0, g0, b0)),
        "cyan at the left"
    );
    assert_eq!(
        spans[7].style.fg,
        Some(Color::Rgb(r1, g1, b1)),
        "blue at the right"
    );
    let reds: Vec<u8> = spans.iter().map(|s| span_rgb(s).0).collect();
    assert!(
        reds.windows(2).all(|w| w[0] <= w[1]),
        "the wash runs monotonically across the track: {reds:?}"
    );
}

#[test]
fn render_live_wears_the_session_spinner_on_the_status_row() {
    // 条带的状态行按会话选中的样式构建——`/spinner` 存在的唯一意义——
    // 用的正是选择器预览所用的渲染器。
    let mut subject = App::new();
    subject.set_spinner(Spinner::Dots);
    subject.begin_stream();
    // 3.2 秒：40 个点帧之后——回到第一帧（40 ≡ 0 mod 10）。
    subject.set_status_times(Duration::from_millis(3_200), None);
    let mut canvas = buffer(60, 5); // status + gap + (two rules + one input)
    render_live(canvas.area, &mut canvas, &subject);
    assert_eq!(
        row(&canvas, 0, 60).trim_end(),
        "⠋ Working… (3s · esc to interrupt)",
        "the status row opens with the dots spinner"
    );
    assert_eq!(canvas[(0, 0)].fg, status_color(), "the white head");
}
