//! 已提交的对话行与重绘助手。

use super::*;
use crate::ui::theme::{ai_color, error_color, list_marker_color, system_color, user_bg_color};
use crate::ui::wrap::cols;

/// 渲染行的纯文本，去掉每行的尾部空白。
fn texts_of(lines: &[Line]) -> Vec<String> {
    lines
        .iter()
        .map(|l| plain(l).trim_end().to_owned())
        .collect()
}

/// 内联会话的纯文字，行间以换行相连。
fn inline_text(history: &[HistoryItem], width: u16) -> String {
    texts_of(&conversation_lines(
        history,
        width,
        &PathDisplay::VERBATIM,
        true,
    ))
    .join("\n")
}

/// Ctrl+O transcript 的纯文字行。
fn transcript_texts(app: &App, width: u16) -> Vec<String> {
    texts_of(&transcript_lines(app, width))
}

/// `repaint_lines` 的纯文字行。
fn repainted(history: &[HistoryItem], width: u16, cap: usize) -> Vec<String> {
    repaint_lines(history, width, cap, &PathDisplay::VERBATIM, true)
        .iter()
        .map(plain)
        .collect()
}

/// `repaint_tail` 的纯文字行，使用标准的路径显示与展开设置。
fn tail_rows(
    history: &[HistoryItem],
    partial: Option<&str>,
    render: &mut StreamRender,
    width: u16,
    cap: usize,
) -> Vec<String> {
    repaint_tail(
        history,
        partial,
        render,
        width,
        cap,
        &PathDisplay::VERBATIM,
        true,
    )
    .iter()
    .map(plain)
    .collect()
}

#[test]
fn ordered_markers_are_tinted() {
    let drawn = message_lines(Role::Assistant, "1. item", 40);
    let marker = drawn[0]
        .spans
        .iter()
        .find(|s| s.content.contains("1."))
        .expect("the ordered marker span");
    assert_eq!(marker.style.fg, Some(list_marker_color()));
}

// --- message_lines 行为 ---

#[test]
fn assistant_bullet() {
    let drawn = message_lines(Role::Assistant, "hello", 80);
    assert_eq!(drawn.len(), 1);
    assert_eq!(plain(&drawn[0]), "● hello");
}

#[test]
fn user_bullet() {
    let drawn = message_lines(Role::User, "hello", 80);
    assert_eq!(plain(&drawn[0]).trim_end(), "❯ hello");
}

#[test]
fn continuation_indent() {
    // 8 列宽 → 6 列内容，于是 "hello world" 折成两行。
    let drawn = message_lines(Role::Assistant, "hello world", 8);
    assert!(drawn.len() >= 2, "two rows: {drawn:#?}");
    assert_eq!(plain(&drawn[0]), "● hello");
    assert_eq!(plain(&drawn[1]), "  world");
}

#[test]
fn assistant_bullet_colour() {
    let drawn = message_lines(Role::Assistant, "hi", 80);
    assert_eq!(drawn[0].spans[0].style.fg, Some(ai_color()));
}

#[test]
fn errors_get_red_bullet() {
    let drawn = message_lines(Role::Error, "stream failed", 80);
    assert_eq!(drawn.len(), 1);
    assert!(plain(&drawn[0]).contains("stream failed"));
    assert_eq!(
        drawn[0].spans[0].style.fg,
        Some(error_color()),
        "an error speaks in red, not the assistant's white"
    );
    assert_ne!(
        error_color(),
        ai_color(),
        "error and assistant must not share a hue"
    );
}

#[test]
fn user_bg_on_every_row() {
    let drawn = message_lines(Role::User, "hi there long enough to wrap", 10);
    for row in &drawn {
        assert_eq!(
            row.style.bg,
            Some(user_bg_color()),
            "each wrapped row keeps the user background"
        );
    }
}

#[test]
fn user_spans_cover_width() {
    let width = 20u16;
    let drawn = message_lines(Role::User, "hi", width);
    for row in &drawn {
        let glyphs: usize = row.spans.iter().map(|s| s.content.chars().count()).sum();
        assert_eq!(
            glyphs as u16, width,
            "spans stretch edge to edge so the tint reaches the margin"
        );
    }
}

#[test]
fn cjk_padding_uses_columns() {
    // 补白按终端列而非字符数来算：一行 CJK 用户消息同样铺满整行，深色底
    // 才不会短一截。
    let width = 20u16;
    let drawn = message_lines(Role::User, "你好", width);
    for row in &drawn {
        let occupied: usize = row.spans.iter().map(|s| cols(s.content.as_ref())).sum();
        assert_eq!(
            occupied as u16, width,
            "a CJK user row fills the full display width"
        );
    }
}

#[test]
fn inline_hides_stamps() {
    // “只在 Ctrl+O”不变量：即便历史项存着时间戳，内联重绘路径也绝不携带。
    let history = stamped_history();
    let inline = inline_text(&history, 80);
    assert!(
        !inline.contains(STAMP),
        "no timestamp may reach the inline view: {inline:?}"
    );
}

#[test]
fn hook_note_visibility() {
    // 普通视图里不显示 hook 笔记（docs/tools/hooks.md）：内联重绘整项跳过，
    // Ctrl+O transcript 则在原始文字上画出标签。
    let note = HistoryItem::HookNote(zeroth_model::types::HookNote {
        timestamp: String::new(),
        report: None,
        text: "Stop hook feedback:\ntests are red".to_string(),
        label: "Stop hook".to_string(),
    });
    let history = [msg(Role::User, "hi"), note.clone()];
    let inline = inline_text(&history, 80);
    assert!(
        !inline.contains("Stop hook"),
        "a note without a cell is inline-invisible: {inline:?}"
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
fn hook_report_cell() {
    // docs/tools/hooks.md 的 *The hook-run cell*：带 hook 报告的笔记位于回复与
    // 它引出的续写之间，是一个 `● Ran 1 Stop hook` 单元，与其它单元一样带
    // 间隔行；Ctrl+O 展示跑过的 hook，取代旧的“标签压原始文字”笔记。
    let report = zeroth_model::hooks::HookReport {
        warnings: Vec::new(),
        event: "Stop".to_string(),
        hooks: vec![zeroth_model::hooks::RanHook {
            said: vec![zeroth_model::hooks::HookSaid::Feedback(
                "Stop hook feedback: tests are red".to_string(),
            )],
            millis: 40,
            config: Some("~/.zeroth/hooks.json".to_string()),
            command: "./stop.sh".to_string(),
        }],
    };
    let note = HistoryItem::HookNote(zeroth_model::types::HookNote {
        label: "Stop hook".to_string(),
        report: Some(report),
        text: "Stop hook feedback: tests are red\nHook: ./stop.sh".to_string(),
        timestamp: String::new(),
    });
    let history = [
        msg(Role::User, "hi"),
        msg(Role::Assistant, "done"),
        note,
        msg(Role::Assistant, "fixed"),
    ];
    assert_eq!(
        texts_of(&conversation_lines(
            &history,
            80,
            &PathDisplay::VERBATIM,
            true,
        )),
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
    let anchor = transcript
        .iter()
        .position(|row| row == "● Ran 1 Stop hook")
        .unwrap_or_else(|| panic!("the expanded cell, hint-less: {transcript:?}"));
    assert_eq!(
        transcript[anchor..anchor + 4],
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
fn turn_ends_with_blank() {
    let history = [msg(Role::User, "hi"), msg(Role::Assistant, "hello")];
    assert_eq!(
        texts_of(&conversation_lines(
            &history,
            80,
            &PathDisplay::VERBATIM,
            true,
        )),
        vec!["❯ hi", "", "● hello", ""]
    );
}

#[test]
fn note_owns_following_card() {
    // 报告过的 bug：助手段落以段落分隔（`…\n\n`）收尾、紧跟着一条工具调用
    // 时，重绘只应在两者之间留**一行**——不是三行。这行间隔就是回合树的
    // 树干。
    let history = [
        msg(Role::User, "go"),
        msg(Role::Assistant, "I'll do it.\n\n"),
        HistoryItem::Tool(tool("Bash", "ls", ToolStatus::Ok, "out")),
    ];
    let texts = texts_of(&conversation_lines(
        &history,
        80,
        &PathDisplay::VERBATIM,
        true,
    ));
    let prose = texts
        .iter()
        // 工具前那句是回合旁白（C2b）：空心 `▹`，而不是正式答复的 `●`。
        .position(|t| t == "▹ I'll do it.")
        .unwrap_or_else(|| panic!("assistant text present: {texts:?}"));
    let card = texts
        .iter()
        .position(|t| t.contains("Bash(ls)"))
        .unwrap_or_else(|| panic!("tool header present: {texts:?}"));
    assert_eq!(
        card - prose,
        1,
        "a note and the card it introduces share no separator row: {texts:?}"
    );
    assert_eq!(
        texts[prose + 1],
        "    ╰─ ✓ Bash(ls)",
        "the card hangs at level 2 beneath its note: {texts:?}"
    );
}

#[test]
fn tool_between_messages() {
    let history = [
        msg(Role::User, "hi"),
        HistoryItem::Tool(tool("Bash", "ls", ToolStatus::Ok, "a\nb")),
        msg(Role::Assistant, "done"),
    ];
    let texts = texts_of(&conversation_lines(
        &history,
        80,
        &PathDisplay::VERBATIM,
        true,
    ));
    // 用户、空行、工具页头、工具预览、工具提示、空行、助手、空行。
    assert_eq!(texts.first().map(String::as_str), Some("❯ hi"));
    assert!(
        texts.iter().any(|t| t.contains("Bash(ls)")),
        "tool header is present in order: {texts:?}"
    );
    assert!(texts.iter().any(|t| t == "● done"));
}

#[test]
fn repaint_cap_keeps_tail() {
    // 行依次是 "❯ one"、"● two"、""：上限 2 保留最后两行。
    let history = [msg(Role::User, "one"), msg(Role::Assistant, "two")];
    assert_eq!(repainted(&history, 80, 2), vec!["● two", ""]);
}

#[test]
fn repaint_fits() {
    let history = [msg(Role::User, "hi")];
    assert_eq!(repainted(&history, 80, 100).len(), 2); // 消息 + 空行
}

#[test]
fn repaint_empty() {
    assert!(repainted(&[], 80, 10).is_empty());
}

#[test]
fn tail_keeps_committed() {
    // 流式进行中的重绘（从 Ctrl+O 浮层返回）：尾部必须带上流已经提交进
    // scrollback 的行——只从历史重绘会让部分回复凭空消失，直到下一个 chunk
    // 到来（先消失再闪烁的 bug）。
    let width = 30;
    let history = [msg(Role::User, "hi")];
    let partial = "first line of the reply\nsecond line still growing";
    let mut render = StreamRender::new();
    let committed: Vec<String> = render.commit(partial, width).iter().map(plain).collect();
    assert!(!committed.is_empty(), "the completed first line is stable");
    let tail = tail_rows(&history, Some(partial), &mut render, width, 100);
    let mut want = repainted(&history, width, 100);
    want.extend(committed);
    assert_eq!(tail, want);
}

#[test]
fn tail_then_commit_no_gap() {
    // 浮层期间到达的 chunk 在重绘之后立刻提交：提交前 + 提交后 + finish
    // 必须精确重建整条回复——一行不丢，一行不重（bug 的 scrollback 重复
    // 那一半）。
    let width = 24;
    let before = "streamed before the overlay opened\nand a second line\n";
    let full = format!("{before}plus lines that arrived\nwhile the overlay was up\nstill going");
    let mut render = StreamRender::new();
    let mut inserted: Vec<String> = render.commit(before, width).iter().map(plain).collect();
    // 浮层往返：尾部只重绘已经提交的内容（空历史让比较直接）。
    assert_eq!(
        tail_rows(&[], Some(&full), &mut render, width, 100),
        inserted,
        "the tail repaints the committed rows only"
    );
    // 随后的提交只发出浮层期间新增的那部分。
    inserted.extend(render.commit(&full, width).iter().map(plain));
    inserted.extend(render.finish(&full, width).iter().map(plain));
    let want: Vec<String> = message_lines(Role::Assistant, &full, width)
        .iter()
        .map(plain)
        .collect();
    assert_eq!(inserted, want);
}

#[test]
fn tail_without_stream() {
    let history = [msg(Role::User, "one"), msg(Role::Assistant, "two")];
    let mut render = StreamRender::new();
    assert_eq!(
        tail_rows(&history, None, &mut render, 80, 2),
        vec!["● two", ""]
    );
}

#[test]
fn tail_cap_newest() {
    // 行预算作用在合并后的尾部上——历史与部分回复一起——保留最新的行，
    // 与屏幕的做法一致。
    let width = 80;
    let history = [msg(Role::User, "one")];
    let partial = "alpha\nbeta\ngamma";
    let mut render = StreamRender::new();
    let _ = render.commit(partial, width);
    let tail = tail_rows(&history, Some(partial), &mut render, width, 2);
    assert_eq!(tail.len(), 2);
    assert!(
        tail[1].contains("beta"),
        "the newest stream rows survive the cap: {tail:?}"
    );
}

#[test]
fn width_change_no_stale() {
    // 宽度变化会重建渲染缓存：新宽度下没有任何“已提交”行，于是尾部不带
    // 旧宽度的行，随后的提交按新宽度重新换行输出整条回复。
    let partial = "one two three four five six seven\nnext";
    let mut render = StreamRender::new();
    let _ = render.commit(partial, 20);
    assert!(
        tail_rows(&[], Some(partial), &mut render, 40, 100).is_empty(),
        "no stale-width rows repainted"
    );
    let recommitted: Vec<String> = render.commit(partial, 40).iter().map(plain).collect();
    let want: Vec<String> = message_lines(Role::Assistant, partial, 40)
        .iter()
        .map(plain)
        .collect();
    assert_eq!(recommitted[..], want[..recommitted.len()]);
}

#[test]
fn system_notice_cyan() {
    let drawn = message_lines(Role::System, "a notice", 80);
    assert_eq!(drawn[0].spans[0].style.fg, Some(system_color()));
    assert_ne!(
        system_color(),
        ai_color(),
        "a notice is visibly not an AI reply"
    );
}

#[test]
fn compaction_marker_cell() {
    // 内联单元是的 "Context compacted" 信息行，穿着本项目的系统通知装扮
    // （青色 ●）。没有 token 信息时就只给通知。
    let drawn = compaction_lines(&bare_compaction("s"), 80);
    assert_eq!(drawn.len(), 1);
    assert_eq!(plain(&drawn[0]), format!("● {COMPACTED_NOTICE}"));
    assert_eq!(drawn[0].spans[0].style.fg, Some(system_color()));
}

#[test]
fn compaction_shrink_auto() {
    // 量规信息挂在单元上：`· {before} → {after} tokens`，自动压缩时再追加
    // `· auto`（docs/architecture/compact.md）。
    let compaction = zeroth_model::types::Compaction {
        before: 88_000,
        after: 2_100,
        auto: true,
        ..bare_compaction("s")
    };
    let text = plain(&compaction_lines(&compaction, 120)[0]);
    assert!(text.starts_with(&format!("● {COMPACTED_NOTICE}")), "{text}");
    assert!(text.contains("88k → 2.1k tokens"), "{text}");
    assert!(text.ends_with("· auto"), "{text}");
}

#[test]
fn manual_compaction_no_auto() {
    let compaction = zeroth_model::types::Compaction {
        before: 1_000,
        after: 300,
        ..bare_compaction("s")
    };
    let text = plain(&compaction_lines(&compaction, 120)[0]);
    assert!(text.contains("1k → 300 tokens"), "{text}");
    assert!(!text.contains("auto"), "{text}");
}

#[test]
fn compaction_duration() {
    // `● Context compacted · 2.1k → 507 tokens · 36s · auto`——摘要那个回合
    // 的耗时挂在单元上（超过一分钟就人性化），0（旧 rollout）则隐藏这个短
    // 句（docs/architecture/compact.md）。
    let compaction = zeroth_model::types::Compaction {
        before: 2_100,
        after: 507,
        secs: 36,
        auto: true,
        ..bare_compaction("s")
    };
    let text = plain(&compaction_lines(&compaction, 120)[0]);
    assert!(text.contains("2.1k → 507 tokens · 36s · auto"), "{text}");
    let long = zeroth_model::types::Compaction {
        secs: 96,
        auto: false,
        ..compaction
    };
    let text = plain(&compaction_lines(&long, 120)[0]);
    assert!(text.ends_with("tokens · 1m 36s"), "{text}");
}

#[test]
fn compaction_collapsed() {
    // 内联重绘只显示单行单元加间隔——摘要正文只在 Ctrl+O 里。
    let history = vec![HistoryItem::Compaction(bare_compaction("kept the gist"))];
    let drawn = conversation_lines(&history, 80, &PathDisplay::VERBATIM, true);
    assert_eq!(drawn.len(), 2, "marker + spacer: {:?}", drawn.len());
    assert_eq!(plain(&drawn[0]), format!("● {COMPACTED_NOTICE}"));
}

#[test]
fn shell_cell_flush() {
    // `! pwd` 页头与它的 `⎿` 输出之间不留空白——它们是一个单元（运行中的
    // 预览同样贴住）。
    let mut invocation = tool("pwd", "", ToolStatus::Ok, "/home");
    invocation.shell = true;
    let history = vec![msg(Role::Shell, "pwd"), HistoryItem::Tool(invocation)];
    assert_eq!(
        texts_of(&conversation_lines(
            &history,
            40,
            &PathDisplay::VERBATIM,
            true,
        )),
        vec!["! pwd", "  ⎿  /home", ""]
    );
}

// --- 字面角色保留文字自身的空白（docs/input/textarea.md）---

#[test]
fn literal_spacing_preserved() {
    // 输入什么就回显什么：输入框原样显示连续空格与行首缩进，变成气泡后也
    // 必须一致，而不是把 `a    b` 压成 `a b`、丢掉缩进。
    let drawn = message_lines(Role::User, "a    b\n    indented", 40);
    assert_eq!(plain(&drawn[0]).trim_end(), "❯ a    b");
    assert_eq!(plain(&drawn[1]).trim_end(), "      indented");
}

#[test]
fn shell_spacing_preserved() {
    // `! echo "a   b"` 是命令——里面的空格是数据。
    let drawn = message_lines(Role::Shell, "echo \"a   b\"", 40);
    assert_eq!(plain(&drawn[0]).trim_end(), "! echo \"a   b\"");
}

#[test]
fn tabs_expand() {
    // 制表符画出来占零格（ratatui 丢弃控制字符）却按一格计量，深色行因此
    // 比边缘短一列；于是像代码块那样展开，记录本身不改。
    let drawn = message_lines(Role::User, "a\tb", 20);
    assert_eq!(plain(&drawn[0]).trim_end(), "❯ a    b");
    let total: usize = drawn[0]
        .spans
        .iter()
        .map(|s| cols(s.content.as_ref()))
        .sum();
    assert_eq!(total, 20, "the background still fills the row");
}

#[test]
fn word_boundary_wrap() {
    // 12 列宽 → 10 列内容：消息在空格处断行，每条续行都从词首开始，和以前
    // 一样。
    let drawn = message_lines(Role::User, "hello world again", 12);
    assert_eq!(texts_of(&drawn), vec!["❯ hello", "  world", "  again"]);
}

// --- 回合旁白 C2b（docs/ui/redesign.md §1.3.1）---

#[test]
fn narration_vs_final_marks() {
    // 同一回合里：工具前那句话是旁白（`▹`），工具后收尾的是正式答复
    // （`●`）。
    let history = [
        msg(Role::User, "go"),
        msg(Role::Assistant, "I'll look first."),
        HistoryItem::Tool(tool("Bash", "ls", ToolStatus::Ok, "out")),
        msg(Role::Assistant, "Done."),
    ];
    let texts = texts_of(&conversation_lines(
        &history,
        80,
        &PathDisplay::VERBATIM,
        true,
    ));
    assert!(texts.iter().any(|t| t == "▹ I'll look first."), "{texts:?}");
    assert!(texts.iter().any(|t| t == "● Done."), "{texts:?}");
}

#[test]
fn trailing_tool_next_turn() {
    let history = [
        msg(Role::User, "go"),
        msg(Role::Assistant, "All done."),
        HistoryItem::Tool(tool("Bash", "ls", ToolStatus::Ok, "out")),
    ];
    // 末尾那条工具属于下一个回合，不算这条消息的后继工具。
    let texts = texts_of(&conversation_lines(
        &history,
        80,
        &PathDisplay::VERBATIM,
        true,
    ));
    assert!(texts.iter().any(|t| t == "▹ All done."), "{texts:?}");
}

#[test]
fn between_turns_is_final() {
    // 用户又发来一条消息 → 上一回合的收尾是最终答复，而不是旁白。
    let history = [
        msg(Role::User, "a"),
        msg(Role::Assistant, "Reply a."),
        msg(Role::User, "b"),
        msg(Role::Assistant, "Reply b."),
    ];
    let texts = texts_of(&conversation_lines(
        &history,
        80,
        &PathDisplay::VERBATIM,
        true,
    ));
    assert!(texts.iter().any(|t| t == "● Reply a."), "{texts:?}");
    assert!(texts.iter().any(|t| t == "● Reply b."), "{texts:?}");
    assert!(!texts.iter().any(|t| t.starts_with('▹')), "{texts:?}");
}
