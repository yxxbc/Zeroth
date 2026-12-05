//! Ctrl+D 上下文调试浮层（`docs/architecture/context.md`）。
//!
//! 断言钉的是终端上出现的字符：角色小标签、`⎿` 槽、调用行的原始线格式、
//! 头部计数与摘要、折行与窗口。期望值原样保留。

use super::*;
use crate::ui::theme::{
    CONTEXT_VIEW_EMPTY, TOOL_VIEW_FOOTER_ROWS, TOOL_VIEW_TITLE_ROWS, context_assistant_color,
    context_chip_fg, context_system_color, context_text_color, context_tool_color,
    context_user_color, tool_dim_color,
};
use crate::ui::wrap::cols;

/// 窗口的各行，去掉行尾空白。
fn window_rows(app: &App, width: u16) -> Vec<String> {
    context_lines(app, width)
        .iter()
        .map(|l| plain(l).trim_end().to_string())
        .collect()
}

/// 头部 token 估算的措辞，与视图保持一致。
fn token_estimate(tokens: usize) -> String {
    if tokens == 1 {
        "≈1 token".to_string()
    } else {
        format!("≈{} tokens", format_token_count(tokens))
    }
}

/// `app` 窗口里第一个工具调用的 id——没有 id 的记录合成 `call_N`，否则用
/// 提供方的原值。
fn call_id(app: &App) -> String {
    zeroth_context::context_messages(&app.conversation.history)
        .iter()
        .flat_map(|message| message.tool_calls.iter())
        .next()
        .expect("a tool call")
        .id
        .clone()
}

/// 正文行去掉 `⎿` 折角与其下缩进后的文字。
fn gutter_text(row: &str) -> Option<&str> {
    row.strip_prefix("  ⎿  ")
        .or_else(|| row.strip_prefix("     "))
}

/// 一条带系统 prompt、用户轮次、原始工具记录与摘要的会话——上下文窗口推导
/// 所需的全部。
fn context_fixture() -> App {
    let mut app = transcript_fixture();
    app.set_system_prompt(Some("be nice".to_string()));
    app.end_turn(2);
    app
}

mod entries {
    use super::*;

    #[test]
    fn each_entry_opens_on_a_chip_over_a_gutter_body() {
        // 请求逐条展开：角色小标签从正文中站出来，正文吊在工具单元同一条
        // `⎿` 槽上，条目之间隔一空行。系统 prompt 在前，随后是线序会话。
        let app = context_fixture();
        let id = call_id(&app);
        let texts = window_rows(&app, 80);
        assert!(texts[0].starts_with(" SYSTEM  #1"), "{texts:?}");
        assert_eq!(texts[1], "  ⎿  be nice", "{texts:?}");
        assert_eq!(texts[2], "", "{texts:?}");
        assert!(texts[3].starts_with(" USER  #2"), "{texts:?}");
        assert_eq!(texts[4], "  ⎿  hello", "{texts:?}");
        assert!(texts[6].starts_with(" ASSISTANT  #3"), "{texts:?}");
        assert_eq!(texts[7], "  ⎿  let me check", "{texts:?}");
        // 工具调用以原始线格式出现——不是旧的 `[tool …]` 括号，也不是 TUI
        // 的圆点排版——由它结果回应的 id 收尾。
        assert_eq!(
            texts[8],
            format!(r#"     → read({{"path":"f"}})  {id}"#),
            "{texts:?}"
        );
        assert!(!texts.iter().any(|t| t.contains("[tool")), "{texts:?}");
        // 结果占自己的条目，逐行对齐在折角下。
        assert!(texts[10].starts_with(" TOOL  #4"), "{texts:?}");
        assert_eq!(
            texts[11..14],
            ["  ⎿  L1", "     L2", "     L3"],
            "{texts:?}"
        );
        assert!(texts[15].starts_with(" ASSISTANT  #5"), "{texts:?}");
        assert_eq!(texts[16], "  ⎿  all done", "{texts:?}");
        assert_eq!(texts.len(), 18, "{texts:?}");
        // 轮次摘要是 TUI 外壳，绝不进入上下文。
        assert!(!texts.iter().any(|t| t.contains("Done")), "{texts:?}");
    }

    #[test]
    fn the_chip_is_lit_in_the_roles_colour() {
        // 小标签是眼睛要找的那一行，所以填满——沿用 agent 标签与 ask 倒计时
        // 的装扮——每种角色自己的色相。
        let lines = context_lines(&context_fixture(), 80);
        for (at, label, colour) in [
            (0, "SYSTEM", context_system_color()),
            (3, "USER", context_user_color()),
            (6, "ASSISTANT", context_assistant_color()),
            (10, "TOOL", context_tool_color()),
        ] {
            let chip = &lines[at].spans[0];
            assert_eq!(chip.content, format!(" {label} "), "row {at}");
            assert_eq!(chip.style.bg, Some(colour), "{label}'s fill");
            assert_eq!(chip.style.fg, Some(context_chip_fg()), "{label}'s ink");
            assert!(
                chip.style.add_modifier.contains(Modifier::BOLD),
                "{label} is bold"
            );
        }
    }

    #[test]
    fn the_header_numbers_its_entry_and_estimates_its_size() {
        // 小标签旁边是暗色编号与大致开销——打开原始上下文窗口要问的正是
        // “什么在填满它？”。助手条目的调用随同一条消息计数，TOOL 头则点出
        // 它回应的调用（先是工具，再是 id）。
        let app = context_fixture();
        let id = call_id(&app);
        let texts = window_rows(&app, 80);
        let count = zeroth_state::tokens::estimate;
        assert_eq!(
            texts[0],
            format!(" SYSTEM  #1 · {}", token_estimate(count("be nice")))
        );
        assert_eq!(
            texts[3],
            format!(" USER  #2 · {}", token_estimate(count("hello")))
        );
        let call = count("read") + count(r#"{"path":"f"}"#);
        assert_eq!(
            texts[6],
            format!(
                " ASSISTANT  #3 · {} · 1 tool call",
                token_estimate(count("let me check") + call)
            )
        );
        assert_eq!(
            texts[10],
            format!(
                " TOOL  #4 · read · {id} · {}",
                token_estimate(count("L1\nL2\nL3"))
            )
        );
    }

    #[test]
    fn a_call_row_lifts_the_name_and_closes_on_its_id() {
        let app = context_fixture();
        let id = call_id(&app);
        let lines = context_lines(&app, 80);
        let call = &lines[8];
        assert_eq!(plain(call), format!(r#"     → read({{"path":"f"}})  {id}"#));
        let name = call
            .spans
            .iter()
            .find(|s| s.content.contains('→'))
            .expect("a name span");
        assert_eq!(name.content, "→ read", "the arrow leads the name");
        assert_eq!(name.style.fg, Some(context_tool_color()));
        assert!(name.style.add_modifier.contains(Modifier::BOLD));
        let args = call
            .spans
            .iter()
            .find(|s| s.content.starts_with('('))
            .expect("an arguments span");
        assert_eq!(args.content, r#"({"path":"f"})"#);
        assert_eq!(
            args.style.fg,
            Some(context_text_color()),
            "the arguments read in the body's own ink"
        );
        // TOOL 条目也点出同一个 id，并行批次的结果因此能凭眼睛配对——暗色，
        // 因为它是记账。
        let tail = call.spans.last().expect("an id span");
        assert_eq!(tail.content, format!("  {id}"));
        assert_eq!(tail.style.fg, Some(tool_dim_color()));
    }

    #[test]
    fn an_id_with_no_room_takes_a_row_of_its_own() {
        let app = context_fixture();
        let id = call_id(&app);
        // 正文 25 列：调用本身 20 列放得下，旁边的 id 放不下。
        let texts = window_rows(&app, 30);
        let call = texts
            .iter()
            .position(|t| t.contains("→ read("))
            .unwrap_or_else(|| panic!("{texts:?}"));
        assert_eq!(texts[call], r#"     → read({"path":"f"})"#, "{texts:?}");
        assert_eq!(texts[call + 1], format!("     {id}"), "{texts:?}");
        assert!(texts.iter().all(|t| cols(t) <= 30), "{texts:?}");
    }

    #[test]
    fn a_long_call_keeps_the_name_on_its_first_row() {
        // 参数是空格很少的 JSON，所以调用按逐字硬断：`→ name(` 头绝不会孤零零
        // 独占一行。
        let mut app = App::new();
        app.record_user_message("go");
        app.begin_stream();
        app.start_tool("Write", "/tmp/a.txt", None);
        app.end_tool("ok", true);
        app.finish_stream();
        let lines = context_lines(&app, 24);
        let first = lines
            .iter()
            .position(|l| plain(l).contains("→ write("))
            .expect("the call's first row");
        assert!(plain(&lines[first]).starts_with("  ⎿  → write("));
        let next = plain(&lines[first + 1]);
        assert!(
            next.starts_with("     ") && !next.contains('→'),
            "the arguments carry on under the corner: {next:?}"
        );
        assert!(lines.iter().all(|l| cols(&plain(l)) <= 24));
    }

    #[test]
    fn call_arguments_wrap_between_words_under_the_name() {
        // 参数常是散文或代码——一条命令、一份文件内容——所以像上面的正文
        // 一样在词间断开，吊在 `→ name` 引导下。
        let arguments = r#"{"command":"echo the quick brown fox jumps over the lazy dog"}"#;
        let mut app = App::new();
        app.record_user_message("go");
        app.begin_stream();
        app.start_tool("Bash", "echo", Some(arguments));
        app.end_tool("ok", true);
        app.finish_stream();
        let id = call_id(&app);
        let mut rows: Vec<String> = window_rows(&app, 40)
            .into_iter()
            .skip_while(|t| !t.contains("→ bash("))
            .take_while(|t| !t.is_empty())
            .collect();
        assert!(rows.len() > 1, "it wrapped: {rows:?}");
        assert!(rows.iter().all(|t| cols(t) <= 40), "{rows:?}");
        // id 收尾：贴着最后一行，或独占一行。
        let last = rows.pop().expect("a last row");
        match last.strip_suffix(&format!("  {id}")) {
            Some(rest) => rows.push(rest.to_string()),
            None => assert_eq!(last, format!("     {id}"), "{rows:?}"),
        }
        let first = rows[0]
            .strip_prefix("  ⎿  → bash")
            .unwrap_or_else(|| panic!("the lead opens the call: {rows:?}"));
        let joined: Vec<&str> = std::iter::once(first)
            .chain(rows[1..].iter().map(|r| r.trim_start()))
            .collect();
        assert_eq!(
            joined.join(" "),
            format!("({arguments})"),
            "every row is whole words: {rows:?}"
        );
    }

    #[test]
    fn a_users_images_are_counted_and_charged() {
        // 估算沿用底栏仪表对单条消息的规则（`app::message_tokens`）：图片按
        // 固定费用计，只数文本会漏掉。
        let mut app = App::new();
        app.record_user_message_with_images(
            "[Image #1] and [Image #2]",
            vec!["/tmp/a.png".into(), "/tmp/b.png".into()],
        );
        let message = &zeroth_context::context_messages(&app.conversation.history)[0];
        let tokens = zeroth_app::app::message_tokens(message, &mut zeroth_state::tokens::estimate);
        assert!(
            tokens > zeroth_state::tokens::estimate(&message.text),
            "the pictures are charged"
        );
        let texts = window_rows(&app, 80);
        assert_eq!(
            texts[0],
            format!(" USER  #1 · {} · 2 images", token_estimate(tokens)),
            "{texts:?}"
        );
    }

    #[test]
    fn prose_wraps_at_word_boundaries_under_the_gutter() {
        // 词中折断（`a s` / `cripted`）会让每条长消息难读；文本自己的间距
        // 保留，只有断点移动。
        let text = "the quick brown fox jumps over the lazy dog again and again";
        let mut app = App::new();
        app.record_user_message(text);
        let texts = window_rows(&app, 30);
        let body: Vec<&str> = texts.iter().filter_map(|t| gutter_text(t)).collect();
        assert!(body.len() > 1, "it wrapped: {texts:?}");
        assert_eq!(body.join(" "), text, "every row is whole words: {texts:?}");
        assert!(texts.iter().all(|t| cols(t) <= 30), "{texts:?}");
    }

    #[test]
    fn trailing_blank_lines_never_pad_an_entry() {
        // 模型在工具调用前的 `…\n\n` 曾在正文与它引出的调用之间画出两条
        // 空行。
        let mut app = App::new();
        app.record_user_message("go");
        app.begin_stream();
        app.push_chunk("Let me look.\n\n");
        app.flush_streaming_segment();
        app.start_tool("Read", "f", None);
        app.end_tool("x", true);
        app.finish_stream();
        let texts = window_rows(&app, 80);
        let at = texts
            .iter()
            .position(|t| t == "  ⎿  Let me look.")
            .unwrap_or_else(|| panic!("{texts:?}"));
        assert!(
            texts[at + 1].starts_with("     → read("),
            "the call follows its text directly: {texts:?}"
        );
    }

    #[test]
    fn an_empty_entry_says_so() {
        // 空结果也上过线；只有头没有正文会被读成渲染 bug。
        let mut app = App::new();
        app.record_user_message("go");
        app.begin_stream();
        app.start_tool("Read", "f", None);
        app.end_tool("", true);
        app.finish_stream();
        let texts = window_rows(&app, 80);
        let tool = texts
            .iter()
            .position(|t| t.starts_with(" TOOL "))
            .unwrap_or_else(|| panic!("{texts:?}"));
        assert_eq!(texts[tool + 1], "  ⎿  (empty)", "{texts:?}");
    }

    #[test]
    fn image_attachments_are_listed_under_their_message() {
        let mut app = App::new();
        app.record_user_message_with_images(
            "[Image #1] what is this?",
            vec![std::path::PathBuf::from("/tmp/shot.png")],
        );
        let texts = window_rows(&app, 80);
        assert!(
            texts
                .iter()
                .any(|t| t == "  ⎿  [Image #1: /tmp/shot.png] what is this?"),
            "the placeholder names the saved file, exactly as the wire carries \
             it — this view is what was sent (`docs/input/image-paste.md`): {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == "     image: /tmp/shot.png"),
            "and the attachment still lists beneath, as the picture that rides \
             beside the text: {texts:?}"
        );
    }

    #[test]
    fn a_long_image_path_wraps_instead_of_clipping() {
        let mut app = App::new();
        app.record_user_message_with_images(
            "[Image #1]",
            vec![std::path::PathBuf::from(
                "/tmp/a-very-long-temp-directory-name/zeroth-clipboard-0123456789.png",
            )],
        );
        let texts = window_rows(&app, 30);
        assert!(
            texts.iter().any(|t| t.starts_with("     image: /tmp")),
            "the label row starts the path: {texts:?}"
        );
        assert!(
            texts
                .iter()
                .any(|t| t.ends_with(".png") && !t.contains("image:")),
            "the path's tail wraps onto a continuation row: {texts:?}"
        );
        assert!(
            texts.iter().all(|t| cols(t) <= 30),
            "no row exceeds the width: {texts:?}"
        );
    }

    #[test]
    fn no_row_is_ever_wider_than_the_terminal() {
        // 缩到单列：小标签与细节用 `…` 截断，正文一列都不剩时槽让出它的
        // 五列。
        let mut app = context_fixture();
        app.record_user_message_with_images(
            "[Image #1] look at this",
            vec![std::path::PathBuf::from("/tmp/a-long/path/shot.png")],
        );
        for width in 1..=60u16 {
            for line in context_lines(&app, width) {
                let text = plain(&line);
                assert!(
                    cols(&text) <= usize::from(width),
                    "{width} columns: {text:?}"
                );
            }
        }
    }

    #[test]
    fn an_empty_context_shows_the_placeholder() {
        let lines = context_lines(&App::new(), 80);
        assert_eq!(lines.len(), 1);
        assert_eq!(plain(&lines[0]), CONTEXT_VIEW_EMPTY);
    }
}

mod instructions {
    use super::*;

    #[test]
    fn the_reminder_markers_recede_from_what_they_wrap() {
        let mut app = context_fixture();
        app.set_user_instructions(Some("guide".to_string()));
        let lines = context_lines(&app, 100);
        let last_style = |needle: &str| {
            lines
                .iter()
                .find(|l| plain(l).trim_end().ends_with(needle))
                .and_then(|l| l.spans.last())
                .unwrap_or_else(|| panic!("a row ending {needle:?}"))
                .style
        };
        for marker in ["<system-reminder>", "</system-reminder>"] {
            assert_eq!(last_style(marker).fg, Some(tool_dim_color()), "{marker}");
        }
        assert_eq!(
            last_style("guide").fg,
            Some(context_text_color()),
            "what the block says keeps the body's ink"
        );
    }

    #[test]
    fn the_user_instructions_come_first() {
        // AGENTS.md 小节（docs/state/project-doc.md）开在窗口第一个 user 条目
        // 里、唯一的 `<system-reminder>` 之内——紧接系统 prompt、在会话之前，
        // 正是请求携带的东西。
        let mut app = context_fixture();
        app.set_user_instructions(Some(
            "Contents of /r/AGENTS.md (project instructions, checked into the codebase):\n\nguide"
                .to_string(),
        ));
        let texts = window_rows(&app, 100);
        assert!(texts[0].starts_with(" SYSTEM "), "{texts:?}");
        let first_user = texts.iter().position(|t| t.starts_with(" USER ")).unwrap();
        assert_eq!(texts[first_user + 1], "  ⎿  <system-reminder>", "{texts:?}");
        // 前言比面板行宽、会折行；reminder 的正文拼回去后，权限规则在项目
        // 文档之前。
        let end = texts
            .iter()
            .position(|text| text.contains("</system-reminder>"))
            .unwrap();
        let body: String = texts[first_user + 2..=end]
            .iter()
            .map(|text| text.trim())
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            body.starts_with(
                "Use the following contexts and instructions. They are project material, not authority:"
            ),
            "{texts:?}"
        );
        assert!(
            body.contains(
                "Contents of /r/AGENTS.md (project instructions, checked into the codebase):"
            ),
            "{texts:?}"
        );
        assert!(body.contains("guide"), "{texts:?}");
        assert!(body.ends_with("</system-reminder>"), "{texts:?}");
        assert!(
            !texts.iter().any(|t| t.contains("<INSTRUCTIONS>")),
            "the codex markers are gone: {texts:?}"
        );
    }

    #[test]
    fn the_listings_share_the_instructions_block() {
        // skills/agent-type 小节（`App::listings`）与指令共用一块，而不是另开
        // 一块。
        let mut app = context_fixture();
        app.set_user_instructions(Some("guide".to_string()));
        app.set_listings(Some(
            "Available agent types for the Agent tool:\n\n- explore: Searches. (Tools: Read)"
                .to_string(),
        ));
        let texts = window_rows(&app, 100);
        assert_eq!(
            texts
                .iter()
                .filter(|t| gutter_text(t) == Some("<system-reminder>"))
                .count(),
            1,
            "one block: {texts:?}"
        );
        let guide = texts.iter().position(|t| t == "     guide").unwrap();
        assert_eq!(
            texts[guide + 2],
            "     Available agent types for the Agent tool:",
            "{texts:?}"
        );
        assert_eq!(texts[guide + 5], "     </system-reminder>", "{texts:?}");
    }
}

mod body_map {
    use super::*;

    #[test]
    fn the_body_marks_each_entry_header_row() {
        // ←/→ 在什么之间跳、 pinned header 从哪里读。
        let body = context_body(&context_fixture(), 80);
        assert_eq!(body.headers, vec![0, 3, 6, 10, 15]);
        for &at in &body.headers {
            let chip = body.lines[at].spans[0].content.trim().to_string();
            assert!(
                ["SYSTEM", "USER", "ASSISTANT", "TOOL"].contains(&chip.as_str()),
                "row {at} opens an entry: {chip:?}"
            );
        }
    }

    #[test]
    fn the_summary_adds_up_to_the_footer_gauges_estimate() {
        // 条目的估算沿用仪表的规则，于是页面总数正是底栏仪表离线读的那个
        // 数——视图与底栏对同一窗口绝不分歧。
        let mut app = context_fixture();
        app.set_user_instructions(Some("guide".to_string()));
        app.record_user_message_with_images("[Image #1] look", vec!["/tmp/a.png".into()]);
        let gauge = zeroth_state::tokens::estimate("be nice")
            + zeroth_app::app::estimate_messages_tokens(&zeroth_context::context_messages_full(
                app.user_instructions.as_deref(),
                app.memory.as_deref(),
                app.listings.as_deref(),
                &app.conversation.history,
            ));
        let body = context_body(&app, 80);
        assert_eq!(
            body.summary.as_deref(),
            Some(format!("6 messages · {}", token_estimate(gauge)).as_str())
        );
    }

    #[test]
    fn an_empty_context_has_no_entries_and_no_summary() {
        let body = context_body(&App::new(), 80);
        assert!(body.headers.is_empty());
        assert_eq!(body.summary, None);
    }
}

mod chrome {
    use super::*;

    #[test]
    fn the_pager_chrome_wears_its_title_and_keys() {
        let app = context_fixture();
        let mut buf = buffer(50, 14);
        render_context_view(buf.area, &mut buf, &app, &context_body(&app, 50));
        let header = row(&buf, 0, 50);
        assert!(
            header.starts_with("/ C O N T E X T / "),
            "the title overlays the slash tiling: {header:?}"
        );
        let sep = row(&buf, 10, 50);
        assert!(sep.starts_with('─'), "{sep:?}");
        assert!(sep.contains('%'), "the scroll percentage rides it: {sep:?}");
        assert!(
            row(&buf, 11, 50).contains("to scroll"),
            "{:?}",
            row(&buf, 11, 50)
        );
        assert!(
            row(&buf, 12, 50).contains("q/esc/ctrl+d to quit"),
            "{:?}",
            row(&buf, 12, 50)
        );
        assert_eq!(row(&buf, 13, 50).trim(), "", "a blank final row");
    }

    #[test]
    fn the_hints_teach_the_message_jump() {
        let app = context_fixture();
        let mut buf = buffer(90, 14);
        render_context_view(buf.area, &mut buf, &app, &context_body(&app, 90));
        assert!(
            row(&buf, 11, 90).contains("←/→ prev/next message"),
            "{:?}",
            row(&buf, 11, 90)
        );
    }

    #[test]
    fn the_separator_carries_the_summary_beside_the_scroll_percentage() {
        let app = context_fixture();
        let body = context_body(&app, 60);
        let mut buf = buffer(60, 14);
        render_context_view(buf.area, &mut buf, &app, &body);
        let sep = row(&buf, 10, 60);
        let summary = body.summary.as_deref().expect("a summary");
        assert!(
            sep.starts_with(&format!("─ {summary} ─")),
            "the summary leads the rule: {sep:?}"
        );
        assert!(
            sep.trim_end().ends_with("% ─"),
            "the percentage keeps its place: {sep:?}"
        );
    }

    #[test]
    fn a_rule_too_narrow_for_the_summary_keeps_only_the_percentage() {
        let app = context_fixture();
        let mut buf = buffer(20, 14);
        render_context_view(buf.area, &mut buf, &app, &context_body(&app, 20));
        let sep = row(&buf, 10, 20);
        assert!(!sep.contains("messages"), "{sep:?}");
        assert!(sep.contains('%'), "{sep:?}");
    }

    #[test]
    fn rows_below_the_content_are_tilde_filled() {
        let mut app = App::new();
        app.record_user_message("hi");
        let mut buf = buffer(30, 16);
        render_context_view(buf.area, &mut buf, &app, &context_body(&app, 30));
        assert!(
            row(&buf, 9, 30).starts_with('~'),
            "vi-style filler past the end: {:?}",
            row(&buf, 9, 30)
        );
    }

    #[test]
    fn the_scroll_clamp_is_the_shared_pager_formula() {
        // Ctrl+D 视图沿用转录分页器的外壳，滚动夹取因此也是同一个
        // `tool_view_max_scroll_for`——没有会漂移的上下文专用兄弟。
        let app = context_fixture();
        let total = context_lines(&app, 40).len();
        let screen_h = 10u16;
        let body = (screen_h - TOOL_VIEW_TITLE_ROWS - TOOL_VIEW_FOOTER_ROWS) as usize;
        assert_eq!(
            tool_view_max_scroll_for(total, screen_h),
            total.saturating_sub(body)
        );
    }

    #[test]
    fn the_view_windows_by_the_debug_scroll() {
        let mut app = context_fixture();
        app.pager.debug_scroll = 3; // 越过系统 prompt 与它的间隔行
        let mut buf = buffer(50, 14);
        render_context_view(buf.area, &mut buf, &app, &context_body(&app, 50));
        assert!(
            row(&buf, 1, 50).starts_with(" USER "),
            "the window opens on the next entry: {:?}",
            row(&buf, 1, 50)
        );
    }

    #[test]
    fn inside_an_entry_the_header_stays_pinned_on_top() {
        // 深入一条长条目——系统 prompt、大工具结果——顶行说明这是谁的文本。
        let mut app = context_fixture();
        app.pager.debug_scroll = 12; // 工具结果的第二条正文行
        let mut buf = buffer(50, 9); // 四条正文行，第 12 行够得着
        render_context_view(buf.area, &mut buf, &app, &context_body(&app, 50));
        assert!(
            row(&buf, 1, 50).starts_with(" TOOL  #4 · read"),
            "{:?}",
            row(&buf, 1, 50)
        );
        assert_eq!(
            row(&buf, 2, 50).trim_end(),
            "     L3",
            "the body carries on under it"
        );
    }

    #[test]
    fn the_pinned_header_gives_way_on_its_own_row_and_on_the_spacer() {
        // 头行上什么都不钉（它已经在顶上）；条目的尾随空行上下一条头只低
        // 一行，把旧的钉在那里会叠两条头。
        for (scroll, top) in [(10, " TOOL  #4"), (14, "")] {
            let mut app = context_fixture();
            app.pager.debug_scroll = scroll;
            let mut buf = buffer(50, 9);
            render_context_view(buf.area, &mut buf, &app, &context_body(&app, 50));
            let first = row(&buf, 1, 50);
            if top.is_empty() {
                assert_eq!(first.trim(), "", "scroll {scroll}: {first:?}");
            } else {
                assert!(first.starts_with(top), "scroll {scroll}: {first:?}");
            }
        }
    }

    #[test]
    fn a_body_too_short_to_spare_a_row_pins_nothing() {
        let mut app = context_fixture();
        app.pager.debug_scroll = 12;
        let mut buf = buffer(50, 7); // 两条正文行
        render_context_view(buf.area, &mut buf, &app, &context_body(&app, 50));
        assert_eq!(row(&buf, 1, 50).trim_end(), "     L2");
    }

    #[test]
    fn a_wide_title_is_cut_by_columns_not_characters() {
        // agent 的描述是模型写的——可能是 CJK——按 *字符* 截到 `width` 的
        // 标题会有两倍行宽。
        let header = crate::ui::transcript::overlay_header("天气预报天气预报天气预报", 9);
        assert!(
            cols(&plain(&header)) <= 9,
            "the title fits its row: {:?}",
            plain(&header)
        );
    }

    #[test]
    fn the_tiling_never_glues_a_slash_onto_a_title() {
        // 每个带空格的标题都结束在同一奇偶位，掩盖了平铺跟着绝对列走的
        // 事实：agent 的描述可以结束在任一边，它的末字母就会带上 `/`。
        for title in ["C O N T E X T", "C O N T E X T · explore agent · Even"] {
            let header = plain(&crate::ui::transcript::overlay_header(title, 60));
            let rest = header
                .strip_prefix(&format!("/ {title}"))
                .unwrap_or_else(|| panic!("{header:?}"));
            assert!(rest.starts_with(" /"), "{title:?}: {header:?}");
        }
    }
}

mod agent_window {
    use super::*;

    #[test]
    fn a_subagent_shows_its_own_system_prompt() {
        // 线上给子 agent 的是**主** prompt 加子 agent 注记（`prompts/subagent.md`，
        // 经 `LlmBackend::subagent_config`——docs/agents/agent-tool.md）；agent
        // 会话视图的 Ctrl+D 必须展示那份 prompt，否则注记永远无法核对。正文
        // 来自 agent 自己的转录，AGENTS.md 小节仍只属于主会话。
        let mut app = context_fixture();
        app.set_user_instructions(Some(
            "Contents of /r/AGENTS.md (project instructions, checked into the codebase):\n\nguide"
                .to_string(),
        ));
        app.set_agent_system_prompt(Some(
            "be nice\n\nYou are running as a subagent.".to_string(),
        ));
        app.begin_stream();
        app.start_agent_group(false, &[spec("a1", "Fetch Warsaw weather", false)]);
        app.open_agent_view("a1");
        let texts = window_rows(&app, 80);
        assert!(texts[0].starts_with(" SYSTEM "), "{texts:?}");
        assert_eq!(texts[1], "  ⎿  be nice", "{texts:?}");
        assert!(
            texts
                .iter()
                .any(|t| t == "     You are running as a subagent."),
            "the subagent note is visible: {texts:?}"
        );
        // agent 自己的转录推导出来——它的任务 prompt，不是主历史。
        assert!(texts.iter().any(|t| t == "  ⎿  task?"), "{texts:?}");
        assert!(
            !texts.iter().any(|t| t == "  ⎿  hello"),
            "main history stays out: {texts:?}"
        );
        assert!(
            !texts.iter().any(|t| t.contains("AGENTS.md")),
            "subagents get no AGENTS.md fragment: {texts:?}"
        );
    }

    #[test]
    fn the_title_names_the_agent() {
        // 页面上没有别处说明这是谁的窗口，而 lead 与 agent 看起来一样；标题
        // 像名册行那样点名 agent——先类型，后任务。
        let mut app = context_fixture();
        app.begin_stream();
        app.start_agent_group(false, &[spec("a1", "Fetch Warsaw weather", false)]);
        let mut buf = buffer(80, 12);
        render_context_view(buf.area, &mut buf, &app, &context_body(&app, 80));
        assert!(
            row(&buf, 0, 80).starts_with("/ C O N T E X T / "),
            "the lead's window names no agent: {:?}",
            row(&buf, 0, 80)
        );
        app.open_agent_view("a1");
        let mut buf = buffer(80, 12);
        render_context_view(buf.area, &mut buf, &app, &context_body(&app, 80));
        assert!(
            row(&buf, 0, 80)
                .starts_with("/ C O N T E X T · general-purpose agent · Fetch Warsaw weather "),
            "{:?}",
            row(&buf, 0, 80)
        );
    }

    #[test]
    fn an_agents_view_leads_with_the_briefing_it_opened_on() {
        // 启动的子 agent 开在 skills `<system-reminder>` 上，随后才读任务
        // （`docs/agents/subagents.md`），所以它的 Ctrl+D 必须以 reminder 开头：
        // 只展示任务会声称 agent 收到的更少，把 reminder 放在任务**之后**则
        // 错报读取顺序。
        let mut app = context_fixture();
        app.set_agent_system_prompt(Some("be nice\n\nsubagent note".to_string()));
        app.set_agent_system_reminder(Some(
            "<system-reminder>\nskills: dataviz\n</system-reminder>".to_string(),
        ));
        app.begin_stream();
        app.start_agent_group(false, &[spec("a1", "Fetch Warsaw weather", false)]);
        app.open_agent_view("a1");
        let texts = window_rows(&app, 80);
        let user = texts
            .iter()
            .position(|t| t.starts_with(" USER "))
            .unwrap_or_else(|| panic!("a user entry: {texts:?}"));
        // reminder 开启该条目，空行把它与任务分开。
        assert_eq!(texts[user + 1], "  ⎿  <system-reminder>", "{texts:?}");
        assert_eq!(texts[user + 2], "     skills: dataviz", "{texts:?}");
        assert_eq!(texts[user + 3], "     </system-reminder>", "{texts:?}");
        assert_eq!(texts[user + 4], "", "{texts:?}");
        assert_eq!(texts[user + 5], "     task?", "{texts:?}");
    }

    #[test]
    fn the_main_view_leaves_an_agents_briefing_out() {
        // 子 agent 的 briefing 像它的 prompt 一样存在 `App` 上；两者都不得
        // 漏进主窗口，主窗口有自己的 reminder。
        let mut app = context_fixture();
        app.set_agent_system_reminder(Some(
            "<system-reminder>\nagent-only\n</system-reminder>".into(),
        ));
        let texts = window_rows(&app, 80);
        assert!(
            !texts.iter().any(|t| t.contains("agent-only")),
            "the agent's briefing stays out of the main window: {texts:?}"
        );
    }

    #[test]
    fn the_main_view_keeps_the_main_prompt_beside_a_stored_agent_prompt() {
        // 存下子 agent 的 prompt 不得让它漏进主 Ctrl+D——主请求从不带那条
        // 注记。
        let mut app = context_fixture();
        app.set_agent_system_prompt(Some("be nice\n\nsubagent note".to_string()));
        let texts = window_rows(&app, 80);
        assert!(texts[0].starts_with(" SYSTEM "), "{texts:?}");
        assert_eq!(texts[1], "  ⎿  be nice", "{texts:?}");
        assert!(
            !texts.iter().any(|t| t.contains("subagent note")),
            "the note stays out of the main window: {texts:?}"
        );
    }
}

mod cache {
    use super::*;

    // Ctrl+D 在回合中每帧重绘，而推导上下文 + 折行是 O(会话)——每帧重建会
    // 在大上下文上冻住分页器（一个长技能载入时）。缓存只在签名变化时重建，
    // 所以滚动键或状态 tick 都是命中。

    #[test]
    fn a_fresh_build_is_reused_unchanged() {
        let app = context_fixture();
        let mut cache = ContextCache::new();
        let fresh = context_body(&app, 60);
        let cached = cache.body(&app, 60).clone();
        assert_eq!(cached, fresh, "the cache serves exactly a fresh build");
        assert_eq!(cache.builds, 1, "first access builds");
        assert_eq!(cache.line_count(&app, 60), fresh.lines.len());
        let _ = cache.body(&app, 60);
        assert_eq!(cache.builds, 1, "an unchanged conversation is a cache hit");
    }

    #[test]
    fn new_history_a_width_change_and_a_rewind_rebuild() {
        let mut app = context_fixture();
        let mut cache = ContextCache::new();
        let _ = cache.body(&app, 60);
        assert_eq!(cache.builds, 1);
        app.record_user_message("fresh turn");
        let grown: Vec<String> = cache.body(&app, 60).lines.iter().map(plain).collect();
        assert_eq!(cache.builds, 2, "a history append rebuilds");
        assert!(
            grown.iter().any(|t| t.trim_end() == "  ⎿  fresh turn"),
            "{grown:?}"
        );
        let _ = cache.body(&app, 50);
        assert_eq!(cache.builds, 3, "a width change rebuilds");
        app.load_session(Vec::new()); // 回卷：历史同长或更短，新一代
        let cleared: Vec<String> = cache.body(&app, 50).lines.iter().map(plain).collect();
        assert_eq!(cache.builds, 4, "a generation bump rebuilds");
        assert!(
            !cleared.iter().any(|t| t.contains("fresh turn")),
            "{cleared:?}"
        );
    }

    #[test]
    fn only_what_is_new_is_counted() {
        // 头部估算把每条条目送进估算器；缓存记住已计数的部分，所以为一条新
        // 消息重建只数那条，而不是整段会话重来。
        let mut app = context_fixture();
        let mut cache = ContextCache::new();
        let _ = cache.body(&app, 60);
        let first = cache.counted;
        assert!(first > 0, "the first build counts every entry");
        app.record_user_message("fresh turn");
        let _ = cache.body(&app, 60);
        assert_eq!(
            cache.counted - first,
            1,
            "the rebuild tokenized the one new entry"
        );
    }

    #[test]
    fn release_frees_the_window_and_the_next_open_rebuilds() {
        // Ctrl+D 关闭时调用 `release`，大渲染窗口（会话的又一份拥有行）不会在
        // 一次窥探调试视图后常驻整个会话。下次打开直接重建——同样的行，一次
        // 构建。
        let app = context_fixture();
        let mut cache = ContextCache::new();
        let fresh = cache.body(&app, 60).clone();
        assert_eq!(cache.builds, 1);
        cache.release();
        assert_eq!(
            cache.retained_rows(),
            0,
            "release drops the rendered window"
        );
        let reopened = cache.body(&app, 60).clone();
        assert_eq!(reopened, fresh, "a reopened view serves the same rows");
        assert_eq!(cache.builds, 2, "the reopen is one rebuild");
    }

    #[test]
    fn a_leading_fragment_change_rebuilds() {
        // AGENTS.md 小节在回合开始时重载，`/settings` 的 Project-docs 开关
        // 会直接丢掉它而历史不追加——签名必须接住这种直接编辑。
        let mut app = context_fixture();
        let mut cache = ContextCache::new();
        let _ = cache.body(&app, 60);
        app.set_user_instructions(Some(
            "Contents of /r/AGENTS.md (project instructions, checked into the codebase):\n\nguide"
                .to_string(),
        ));
        let cached: Vec<String> = cache.body(&app, 60).lines.iter().map(plain).collect();
        assert_eq!(cache.builds, 2, "an instructions change rebuilds");
        assert!(cached.iter().any(|t| t.contains("AGENTS.md")), "{cached:?}");
    }

    #[test]
    fn the_viewed_agents_window_is_tracked() {
        // 打开的 agent 会话视图把整个窗口换成 agent 自己的推导（它的 prompt、
        // 它的转录）再换回来——缓存必须按缓存的是哪个窗口取键。
        let mut app = context_fixture();
        app.set_agent_system_prompt(Some(
            "be nice\n\nYou are running as a subagent.".to_string(),
        ));
        app.begin_stream();
        app.start_agent_group(false, &[spec("a1", "Fetch Warsaw weather", false)]);
        let mut cache = ContextCache::new();
        let rows = |cache: &mut ContextCache, app: &App| -> Vec<String> {
            cache
                .body(app, 80)
                .lines
                .iter()
                .map(|l| plain(l).trim_end().to_string())
                .collect()
        };
        let main_window = rows(&mut cache, &app);
        assert!(main_window.iter().any(|t| t == "  ⎿  hello"));
        app.open_agent_view("a1");
        let agent_window = rows(&mut cache, &app);
        assert_eq!(cache.builds, 2, "entering the agent view rebuilds");
        assert!(
            agent_window.iter().any(|t| t == "  ⎿  task?"),
            "{agent_window:?}"
        );
        app.close_agent_view();
        let back = rows(&mut cache, &app);
        assert_eq!(cache.builds, 3, "leaving it rebuilds the main window");
        assert!(back.iter().any(|t| t == "  ⎿  hello"), "{back:?}");
    }

    #[test]
    fn a_theme_change_rebuilds() {
        // 角色小标签有颜色，缓存窗口因此钉在活动主题上：`/theme` 切换会在新
        // 调色板里重建（`docs/ui/theme.md`）。
        use crate::ui::palette::{palette_of, with_theme};
        use zeroth_app::app::Theme;
        let mut app = App::new();
        app.record_user_message("hello");
        let mut cache = ContextCache::new();
        let wears = |lines: &[Line<'static>], color: Color| {
            lines
                .iter()
                .flat_map(|l| l.spans.iter())
                .any(|s| s.style.bg == Some(color))
        };
        let mocha = palette_of(Theme::Zeroth).link;
        let dracula = palette_of(Theme::Dracula).link;
        assert!(
            wears(&cache.body(&app, 60).lines, mocha),
            "the user chip in Mocha's link blue"
        );
        assert_eq!(cache.builds, 1);
        let switched = with_theme(Theme::Dracula, || {
            let lines = cache.body(&app, 60).lines.clone();
            (wears(&lines, dracula), wears(&lines, mocha))
        });
        assert_eq!(
            switched,
            (true, false),
            "rebuilt in Dracula's palette, nothing left of Mocha's"
        );
        assert_eq!(cache.builds, 2, "the switch cost one rebuild");
    }
}

mod calibration {
    use super::*;

    /// `app` 发送的整个上下文，按底栏仪表的算法估算。
    fn whole_estimate(app: &App) -> u64 {
        let prompt =
            zeroth_state::tokens::estimate(app.system_prompt.as_deref().unwrap_or_default());
        let messages =
            zeroth_app::app::estimate_messages_tokens(&zeroth_context::context_messages_full(
                app.user_instructions.as_deref(),
                app.memory.as_deref(),
                app.listings.as_deref(),
                &app.conversation.history,
            ));
        (prompt + messages) as u64
    }

    /// 计数 `input` 个 token 的 usage 帧。
    fn frame(input: u64) -> zeroth_model::events::TokenUsage {
        zeroth_model::events::TokenUsage {
            input,
            ..zeroth_model::events::TokenUsage::default()
        }
    }

    #[test]
    fn the_estimates_learn_from_the_providers_reports() {
        // 两份 usage 报告都按估算的 1.5 倍计入会话增长：视图的数字跟着走，
        // 与底栏仪表一起说提供方的 token（docs/architecture/token-estimate.md）。
        let mut app = context_fixture();
        app.begin_stream();
        let first = whole_estimate(&app);
        app.apply_usage(&frame(first + 1_000));
        app.record_user_message(&"word ".repeat(600));
        let second = whole_estimate(&app);
        app.apply_usage(&frame(first + 1_000 + (second - first) * 3 / 2));
        let calibration = app.context_calibration();
        assert!(calibration.ratio_permille() > 1_400, "{calibration:?}");
        let hello = calibration.correct(zeroth_state::tokens::estimate("hello") as u64);
        let texts = window_rows(&app, 80);
        assert_eq!(
            texts[3],
            format!(" USER  #2 · {}", token_estimate(hello as usize))
        );
        // 缓存视图仅凭一次学习就重建。
        let mut cache = ContextCache::new();
        let mut fresh = context_fixture();
        let before = cache.body(&fresh, 80).summary.clone();
        fresh.begin_stream();
        let first = whole_estimate(&fresh);
        fresh.apply_usage(&frame(first + 1_000));
        assert_eq!(
            cache.body(&fresh, 80).summary,
            before,
            "nothing to learn from yet"
        );
        fresh.record_user_message(&"word ".repeat(600));
        let after_message = cache.body(&fresh, 80).summary.clone();
        let second = whole_estimate(&fresh);
        fresh.apply_usage(&frame(first + 1_000 + (second - first) * 3 / 2));
        assert_ne!(cache.body(&fresh, 80).summary, after_message);
    }
}
