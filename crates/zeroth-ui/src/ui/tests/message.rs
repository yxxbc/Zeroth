//! 已提交的对话行与重绘助手。

use super::*;
use crate::ui::theme::{ai_color, error_color, list_marker_color, system_color, user_bg_color};
use crate::ui::wrap::cols;

/// 会话行的纯文本，逐行去掉尾部空白。
fn trimmed_texts(lines: &[Line]) -> Vec<String> {
    lines
        .iter()
        .map(|l| plain(l).trim_end().to_string())
        .collect()
}

/// 内联会话的纯文本，拼成多行字符串。
fn inline_text(history: &[HistoryItem], width: u16) -> String {
    trimmed_texts(&conversation_lines(
        history,
        width,
        &PathDisplay::VERBATIM,
        true,
    ))
    .join("\n")
}

/// Ctrl+O transcript 的纯文本，逐行去掉尾部空白。
fn transcript_texts(app: &App, width: u16) -> Vec<String> {
    trimmed_texts(&transcript_lines(app, width))
}

#[test]
fn ordered_list_number_is_colored() {
    let lines = message_lines(Role::Assistant, "1. item", 40);
    let num = lines[0]
        .spans
        .iter()
        .find(|s| s.content.contains("1."))
        .expect("the ordered marker span");
    assert_eq!(num.style.fg, Some(list_marker_color()));
}

// --- message_lines 行为 ---

#[test]
fn message_lines_prefixes_assistant_bullet() {
    let lines = message_lines(Role::Assistant, "hello", 80);
    assert_eq!(lines.len(), 1);
    assert_eq!(plain(&lines[0]), "● hello");
}

#[test]
fn message_lines_prefixes_user_bullet() {
    let lines = message_lines(Role::User, "hello", 80);
    assert_eq!(plain(&lines[0]).trim_end(), "❯ hello");
}

#[test]
fn message_lines_indents_wrapped_continuation_lines() {
    // 宽度 8 → 内容宽 6 → "hello"/"world" 分成两行。
    let lines = message_lines(Role::Assistant, "hello world", 8);
    assert!(lines.len() >= 2);
    assert_eq!(plain(&lines[0]), "● hello");
    assert_eq!(plain(&lines[1]), "  world");
}

#[test]
fn message_lines_colours_the_bullet() {
    let lines = message_lines(Role::Assistant, "hi", 80);
    assert_eq!(lines[0].spans[0].style.fg, Some(ai_color()));
}

#[test]
fn message_lines_renders_errors_with_a_red_bullet() {
    let lines = message_lines(Role::Error, "stream failed", 80);
    assert_eq!(lines.len(), 1);
    assert!(plain(&lines[0]).contains("stream failed"));
    assert_eq!(
        lines[0].spans[0].style.fg,
        Some(error_color()),
        "the error bullet is red, not white"
    );
    assert_ne!(
        error_color(),
        ai_color(),
        "error colour differs from assistant"
    );
}

#[test]
fn message_lines_applies_background_to_user_lines() {
    let lines = message_lines(Role::User, "hi there long enough to wrap", 10);
    for line in &lines {
        assert_eq!(
            line.style.bg,
            Some(user_bg_color()),
            "every user line has the background"
        );
    }
}

#[test]
fn message_lines_user_spans_fill_the_full_width() {
    let width = 20u16;
    let lines = message_lines(Role::User, "hi", width);
    for line in &lines {
        let span_chars: usize = line.spans.iter().map(|s| s.content.chars().count()).sum();
        assert_eq!(
            span_chars as u16, width,
            "spans cover full width so background extends edge-to-edge"
        );
    }
}

#[test]
fn message_lines_pads_user_lines_to_full_display_width() {
    // 补齐必须按终端列而不是字符：CJK 用户行依旧铺满整行，深色背景才不会
    // 短一截。
    let width = 20u16;
    let lines = message_lines(Role::User, "你好", width);
    for line in &lines {
        let total: usize = line.spans.iter().map(|s| cols(s.content.as_ref())).sum();
        assert_eq!(total as u16, width, "user line fills full display width");
    }
}

#[test]
fn inline_conversation_never_shows_the_timestamp() {
    // “只在 Ctrl+O”不变量：内联重绘路径绝不携带时间戳，即使历史项里
    // 存着。
    let history = stamped_history();
    let inline = inline_text(&history, 80);
    assert!(
        !inline.contains(STAMP),
        "timestamps never leak into the inline view: {inline:?}"
    );
}

#[test]
fn a_hook_note_is_invisible_inline_and_expanded_in_the_transcript() {
    // Claude Code 在普通视图里也不显示这些（docs/tools/hooks.md）：内联重绘
    // 整项跳过，Ctrl+O transcript 则在原始文字上画出标签。
    let note = HistoryItem::HookNote(zeroth_model::types::HookNote {
        label: "Stop hook".to_string(),
        text: "Stop hook feedback:\ntests are red".to_string(),
        report: None,
        timestamp: String::new(),
    });
    let history = [msg(Role::User, "hi"), note.clone()];
    let inline = inline_text(&history, 80);
    assert!(
        !inline.contains("Stop hook"),
        "cell-less inline: {inline:?}"
    );
    let mut app = zeroth_app::app::App::new();
    app.conversation.history.extend(history);
    let transcript = transcript_texts(&app, 80).join("\n");
    assert!(
        transcript.contains("● Stop hook") && transcript.contains("tests are red"),
        "the transcript is the record: {transcript:?}"
    );
}

#[test]
fn a_hook_note_with_a_report_is_its_cell_inline_and_expanded_in_the_transcript() {
    // docs/tools/hooks.md 的 *The hook-run cell*：带着 hook 报告的笔记在回复
    // 与它换来的续写之间，是 `● Ran 1 Stop hook` 单元，像每个单元一样带
    // 间隔行；Ctrl+O 展示跑过的 hook，取代旧版“标签压原始文字”的笔记。
    let report = zeroth_model::hooks::HookReport {
        event: "Stop".to_string(),
        hooks: vec![zeroth_model::hooks::RanHook {
            command: "./stop.sh".to_string(),
            config: Some("~/.zeroth/hooks.json".to_string()),
            millis: 40,
            said: vec![zeroth_model::hooks::HookSaid::Feedback(
                "Stop hook feedback: tests are red".to_string(),
            )],
        }],
        warnings: Vec::new(),
    };
    let note = HistoryItem::HookNote(zeroth_model::types::HookNote {
        label: "Stop hook".to_string(),
        text: "Stop hook feedback: tests are red\nHook: ./stop.sh".to_string(),
        report: Some(report),
        timestamp: String::new(),
    });
    let history = [
        msg(Role::User, "hi"),
        msg(Role::Assistant, "done"),
        note,
        msg(Role::Assistant, "fixed"),
    ];
    let inline = trimmed_texts(&conversation_lines(
        &history,
        80,
        &PathDisplay::VERBATIM,
        true,
    ));
    assert_eq!(
        inline,
        vec![
            "❯ hi",
            "",
            "● done",
            "",
            "● Ran 1 Stop hook (ctrl+o to expand)",
            "  ⎿  Stop hook feedback: tests are red",
            "",
            "● fixed",
            "",
        ]
    );
    let mut app = zeroth_app::app::App::new();
    app.conversation.history.extend(history);
    let transcript = transcript_texts(&app, 80);
    let at = transcript
        .iter()
        .position(|row| row == "● Ran 1 Stop hook")
        .unwrap_or_else(|| panic!("the expanded cell, hint-less: {transcript:?}"));
    assert_eq!(
        transcript[at..at + 4],
        [
            "● Ran 1 Stop hook",
            "  ⎿  ./stop.sh (40ms)",
            "     Config: ~/.zeroth/hooks.json",
            "  ⎿  Stop hook feedback: tests are red",
        ]
    );
    assert!(
        !transcript.iter().any(|row| row == "● Stop hook"),
        "the cell replaces the old note heading: {transcript:?}"
    );
}

#[test]
fn conversation_lines_lays_out_a_turn_with_a_trailing_blank() {
    let history = [msg(Role::User, "hi"), msg(Role::Assistant, "hello")];
    let texts = trimmed_texts(&conversation_lines(
        &history,
        80,
        &PathDisplay::VERBATIM,
        true,
    ));
    // 用户行、空行、助手行，回复后的空白间隔。
    assert_eq!(texts, vec!["❯ hi", "", "● hello", ""]);
}

#[test]
fn a_note_owns_the_tool_card_under_it() {
    // 用户报告的 bug：助手段落以段落分隔（`…\n\n`）结尾、后面紧跟工具调用
    // 时，重绘必须在两者之间只留**一行**分隔——不是三行。现在这条分隔就是
    // 回合树的树干。
    let history = [
        msg(Role::User, "go"),
        msg(Role::Assistant, "I'll do it.\n\n"),
        HistoryItem::Tool(tool("Bash", "ls", ToolStatus::Ok, "out")),
    ];
    let texts = trimmed_texts(&conversation_lines(
        &history,
        80,
        &PathDisplay::VERBATIM,
        true,
    ));
    let text_idx = texts
        .iter()
        // 工具前的那段话是回合旁白（C2b）：空心 `▹`，不是正式答复的 `●`。
        .position(|t| t == "▹ I'll do it.")
        .unwrap_or_else(|| panic!("assistant text present: {texts:?}"));
    let tool_idx = texts
        .iter()
        .position(|t| t.contains("Bash(ls)"))
        .unwrap_or_else(|| panic!("tool header present: {texts:?}"));
    // 旁白是这一段动作的标题：不留树干行，下面的卡直接缩进挂在它下面。
    assert_eq!(
        tool_idx - text_idx,
        1,
        "no separator row between a note and the card it introduces: {texts:?}"
    );
    assert_eq!(
        texts[text_idx + 1],
        "    ╰─ ✓ Bash(ls)",
        "the card sits at level 2, under its note: {texts:?}"
    );
}

#[test]
fn conversation_lines_renders_a_tool_call_between_messages() {
    let history = [
        msg(Role::User, "hi"),
        HistoryItem::Tool(tool("Bash", "ls", ToolStatus::Ok, "a\nb")),
        msg(Role::Assistant, "done"),
    ];
    let texts = trimmed_texts(&conversation_lines(
        &history,
        80,
        &PathDisplay::VERBATIM,
        true,
    ));
    // 用户、空行、工具页头、工具预览、工具提示、空行、助手、空行
    assert_eq!(texts.first().map(String::as_str), Some("❯ hi"));
    assert!(
        texts.iter().any(|t| t.contains("Bash(ls)")),
        "tool header is present in order: {texts:?}"
    );
    assert!(texts.iter().any(|t| t == "● done"));
}

#[test]
fn repaint_lines_keeps_only_the_last_max_rows() {
    // 行依次是："❯ one"、"● two"、"" → 保留最后两行。
    let history = [msg(Role::User, "one"), msg(Role::Assistant, "two")];
    let texts: Vec<String> = repaint_lines(&history, 80, 2, &PathDisplay::VERBATIM, true)
        .iter()
        .map(plain)
        .collect();
    assert_eq!(texts, vec!["● two", ""]);
}

#[test]
fn repaint_lines_returns_everything_when_it_fits() {
    let history = [msg(Role::User, "hi")];
    assert_eq!(
        repaint_lines(&history, 80, 100, &PathDisplay::VERBATIM, true).len(),
        2
    ); // 消息 + 空行
}

#[test]
fn repaint_lines_of_empty_history_is_empty() {
    assert!(repaint_lines(&[], 80, 10, &PathDisplay::VERBATIM, true).is_empty());
}

#[test]
fn repaint_tail_repaints_the_partial_reply_rows_already_committed() {
    // 流式进行中的重绘（从 Ctrl+O 浮层返回）：尾部必须携带流已经提交进
    // scrollback 的行——只从历史重绘会把部分回复清空，直到下一个 chunk
    // 到达（先消失再闪烁的 bug）。
    let width = 30;
    let history = [msg(Role::User, "hi")];
    let partial = "first line of the reply\nsecond line still growing";
    let mut render = StreamRender::new();
    let committed: Vec<String> = render.commit(partial, width).iter().map(plain).collect();
    assert!(!committed.is_empty(), "the completed first line is stable");

    let tail: Vec<String> = repaint_tail(
        &history,
        Some(partial),
        &mut render,
        width,
        100,
        &PathDisplay::VERBATIM,
        true,
    )
    .iter()
    .map(plain)
    .collect();
    let mut expected: Vec<String> =
        repaint_lines(&history, width, 100, &PathDisplay::VERBATIM, true)
            .iter()
            .map(plain)
            .collect();
    expected.extend(committed);
    assert_eq!(tail, expected);
}

#[test]
fn repaint_tail_then_commit_catches_up_without_duplicate_or_gap() {
    // 浮层期间到达的 chunk 在重绘后立刻提交：提交前 ++ 提交后 ++ finish
    // 必须精确重建整条回复——一行不丢，一行不重复（bug 的
    // scrollback 重复那一半）。
    let width = 24;
    let before = "streamed before the overlay opened\nand a second line\n";
    let full = format!("{before}plus lines that arrived\nwhile the overlay was up\nstill going");
    let mut render = StreamRender::new();
    let mut inserted: Vec<String> = render.commit(before, width).iter().map(plain).collect();

    // 浮层往返：尾部只重绘已经提交的内容（空历史让比较直接）……
    let tail: Vec<String> = repaint_tail(
        &[],
        Some(&full),
        &mut render,
        width,
        100,
        &PathDisplay::VERBATIM,
        true,
    )
    .iter()
    .map(plain)
    .collect();
    assert_eq!(tail, inserted, "the tail repaints the committed rows only");
    // ……随后的提交只发出浮层期间新增的部分。
    inserted.extend(render.commit(&full, width).iter().map(plain));
    inserted.extend(render.finish(&full, width).iter().map(plain));

    let expected: Vec<String> = message_lines(Role::Assistant, &full, width)
        .iter()
        .map(plain)
        .collect();
    assert_eq!(inserted, expected);
}

#[test]
fn repaint_tail_without_a_stream_matches_repaint_lines() {
    let history = [msg(Role::User, "one"), msg(Role::Assistant, "two")];
    let mut render = StreamRender::new();
    let tail: Vec<String> = repaint_tail(
        &history,
        None,
        &mut render,
        80,
        2,
        &PathDisplay::VERBATIM,
        true,
    )
    .iter()
    .map(plain)
    .collect();
    assert_eq!(tail, vec!["● two", ""]);
}

#[test]
fn repaint_tail_cap_keeps_the_newest_rows_including_the_partial() {
    // 行预算作用在合并后的尾部——历史与部分回复一起——保留最新的行，与
    // 屏幕的做法一致。
    let width = 80;
    let history = [msg(Role::User, "one")];
    let partial = "alpha\nbeta\ngamma";
    let mut render = StreamRender::new();
    let _ = render.commit(partial, width);
    let tail: Vec<String> = repaint_tail(
        &history,
        Some(partial),
        &mut render,
        width,
        2,
        &PathDisplay::VERBATIM,
        true,
    )
    .iter()
    .map(plain)
    .collect();
    assert_eq!(tail.len(), 2);
    assert!(
        tail[1].contains("beta"),
        "newest stream rows kept: {tail:?}"
    );
}

#[test]
fn repaint_tail_after_a_width_change_carries_no_stale_rows() {
    // 宽度变化会重建渲染缓存：新宽度下没有任何“已提交”行，于是尾部不带
    // 旧宽度的行，随后的提交按新宽度重新换行输出整条回复。
    let partial = "one two three four five six seven\nnext";
    let mut render = StreamRender::new();
    let _ = render.commit(partial, 20);
    let tail = repaint_tail(
        &[],
        Some(partial),
        &mut render,
        40,
        100,
        &PathDisplay::VERBATIM,
        true,
    );
    assert!(tail.is_empty(), "no stale-width rows repainted");
    let recommitted: Vec<String> = render.commit(partial, 40).iter().map(plain).collect();
    let expected: Vec<String> = message_lines(Role::Assistant, partial, 40)
        .iter()
        .map(plain)
        .collect();
    assert_eq!(recommitted[..], expected[..recommitted.len()]);
}

#[test]
fn message_lines_renders_a_system_notice_with_a_cyan_bullet() {
    let lines = message_lines(Role::System, "a notice", 80);
    assert_eq!(lines[0].spans[0].style.fg, Some(system_color()));
    assert_ne!(system_color(), ai_color(), "distinct from an AI reply");
}

#[test]
fn compaction_lines_render_the_cyan_marker_cell() {
    // 内联单元是 codex 的 "Context compacted" 信息行，穿着本项目的系统
    // 通知装扮（青色 ●）。没有 token 信息 → 只给通知。
    let lines = compaction_lines(&bare_compaction("s"), 80);
    assert_eq!(lines.len(), 1);
    assert_eq!(plain(&lines[0]), format!("● {COMPACTED_NOTICE}"));
    assert_eq!(lines[0].spans[0].style.fg, Some(system_color()));
}

#[test]
fn the_compaction_cell_appends_the_token_shrink_and_auto_tag() {
    // 量规信息挂在单元上：`· {before} → {after} tokens`，自动压缩时再加
    // `· auto`（docs/architecture/compact.md）。
    let compaction = zeroth_model::types::Compaction {
        summary: "s".into(),
        before: 88_000,
        after: 2_100,
        auto: true,
        secs: 0,
        timestamp: String::new(),
    };
    let text = plain(&compaction_lines(&compaction, 120)[0]);
    assert!(text.starts_with(&format!("● {COMPACTED_NOTICE}")), "{text}");
    assert!(text.contains("88k → 2.1k tokens"), "{text}");
    assert!(text.ends_with("· auto"), "{text}");
}

#[test]
fn a_manual_compaction_cell_shows_the_shrink_without_the_auto_tag() {
    let compaction = zeroth_model::types::Compaction {
        summary: "s".into(),
        before: 1_000,
        after: 300,
        auto: false,
        secs: 0,
        timestamp: String::new(),
    };
    let text = plain(&compaction_lines(&compaction, 120)[0]);
    assert!(text.contains("1k → 300 tokens"), "{text}");
    assert!(!text.contains("auto"), "{text}");
}

#[test]
fn the_compaction_cell_appends_its_duration_between_the_shrink_and_the_auto_tag() {
    // `● Context compacted · 2.1k → 507 tokens · 36s · auto`——摘要那回合的
    // 耗时挂在单元上（超过一分钟就人性化），0（旧 rollout）则隐藏该短句
    //（docs/architecture/compact.md）。
    let compaction = zeroth_model::types::Compaction {
        summary: "s".into(),
        before: 2_100,
        after: 507,
        auto: true,
        secs: 36,
        timestamp: String::new(),
    };
    let text = plain(&compaction_lines(&compaction, 120)[0]);
    assert!(text.contains("2.1k → 507 tokens · 36s · auto"), "{text}");
    let mut long = compaction;
    long.secs = 96;
    long.auto = false;
    let text = plain(&compaction_lines(&long, 120)[0]);
    assert!(text.ends_with("tokens · 1m 36s"), "{text}");
}

#[test]
fn conversation_lines_keep_the_compaction_marker_collapsed() {
    // 内联重绘只显示单行单元 + 间隔——摘要正文只在 Ctrl+O 里。
    let history = vec![HistoryItem::Compaction(bare_compaction("kept the gist"))];
    let lines = conversation_lines(&history, 80, &PathDisplay::VERBATIM, true);
    assert_eq!(lines.len(), 2, "marker + spacer: {:?}", lines.len());
    assert_eq!(plain(&lines[0]), format!("● {COMPACTED_NOTICE}"));
}

#[test]
fn conversation_lines_keep_the_shell_cell_flush() {
    // `! pwd` 页头与它的 `⎿` 输出之间没有空白间隔——它们是一个单元（运行中
    // 的预览同样贴住）。
    let mut t = tool("pwd", "", ToolStatus::Ok, "/home");
    t.shell = true;
    let history = vec![
        HistoryItem::Message(Message {
            role: Role::Shell,
            text: "pwd".to_string(),
            timestamp: String::new(),
            images: Vec::new(),
        }),
        HistoryItem::Tool(t),
    ];
    let texts = trimmed_texts(&conversation_lines(
        &history,
        40,
        &PathDisplay::VERBATIM,
        true,
    ));
    assert_eq!(texts, vec!["! pwd", "  ⎿  /home", ""]);
}

// --- 字面角色保留文字自身的空白（docs/input/textarea.md）---

#[test]
fn user_messages_keep_their_spacing() {
    // 输入什么就回显什么：输入框按原样显示连续空格与行首缩进，它变成的
    // 气泡也必须一致，而不是把 `a    b` 压成 `a b`、丢掉缩进。
    let lines = message_lines(Role::User, "a    b\n    indented", 40);
    assert_eq!(plain(&lines[0]).trim_end(), "❯ a    b");
    assert_eq!(plain(&lines[1]).trim_end(), "      indented");
}

#[test]
fn a_shell_header_keeps_the_commands_spacing() {
    // `! echo "a   b"` 是命令——它的空格是数据。
    let lines = message_lines(Role::Shell, "echo \"a   b\"", 40);
    assert_eq!(plain(&lines[0]).trim_end(), "! echo \"a   b\"");
}

#[test]
fn user_messages_expand_tabs_for_display() {
    // 制表符绘出来占零格（ratatui 丢弃控制字符）却按一格计量，深色行会
    // 比边缘短一列；于是像代码块那样展开，记录本身不动。
    let lines = message_lines(Role::User, "a\tb", 20);
    assert_eq!(plain(&lines[0]).trim_end(), "❯ a    b");
    let total: usize = lines[0]
        .spans
        .iter()
        .map(|s| cols(s.content.as_ref()))
        .sum();
    assert_eq!(total, 20, "the background still fills the row");
}

#[test]
fn user_messages_still_wrap_at_word_boundaries() {
    // 宽度 12 → 内容 10：消息在空格处断行，每条续行都从词首开始，和以前
    // 一样。
    let lines = message_lines(Role::User, "hello world again", 12);
    assert_eq!(trimmed_texts(&lines), vec!["❯ hello", "  world", "  again"]);
}

// --- 回合旁白 C2b（docs/ui/redesign.md §1.3.1）---

#[test]
fn the_interim_note_wears_the_hollow_mark_and_the_final_reply_the_solid_one() {
    // 同一回合里：工具前那句是旁白（`▹`），工具后收尾的是正式答复（`●`）。
    let history = [
        msg(Role::User, "go"),
        msg(Role::Assistant, "I'll look first."),
        HistoryItem::Tool(tool("Bash", "ls", ToolStatus::Ok, "out")),
        msg(Role::Assistant, "Done."),
    ];
    let texts = trimmed_texts(&conversation_lines(
        &history,
        80,
        &PathDisplay::VERBATIM,
        true,
    ));
    assert!(texts.iter().any(|t| t == "▹ I'll look first."), "{texts:?}");
    assert!(texts.iter().any(|t| t == "● Done."), "{texts:?}");
}

#[test]
fn a_reply_with_no_tool_after_it_stays_a_final_answer() {
    let history = [
        msg(Role::User, "go"),
        msg(Role::Assistant, "All done."),
        HistoryItem::Tool(tool("Bash", "ls", ToolStatus::Ok, "out")),
    ];
    // 末尾那条工具属于下一个回合，不算这条消息的后继工具。
    let texts = trimmed_texts(&conversation_lines(
        &history,
        80,
        &PathDisplay::VERBATIM,
        true,
    ));
    assert!(texts.iter().any(|t| t == "▹ All done."), "{texts:?}");
}

#[test]
fn a_note_between_two_user_turns_is_a_final_answer() {
    // 用户又发了一条消息 → 上一回合的收尾是最终答复，不是旁白。
    let history = [
        msg(Role::User, "a"),
        msg(Role::Assistant, "Reply a."),
        msg(Role::User, "b"),
        msg(Role::Assistant, "Reply b."),
    ];
    let texts = trimmed_texts(&conversation_lines(
        &history,
        80,
        &PathDisplay::VERBATIM,
        true,
    ));
    assert!(texts.iter().any(|t| t == "● Reply a."), "{texts:?}");
    assert!(texts.iter().any(|t| t == "● Reply b."), "{texts:?}");
    assert!(!texts.iter().any(|t| t.starts_with('▹')), "{texts:?}");
}
