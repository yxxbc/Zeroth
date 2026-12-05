//! `/context` 页面（`docs/architecture/context-usage.md`）。

use super::*;

use std::sync::Arc;

use zeroth_kernel::stream::TokenUsage;
use zeroth_model::context::ToolDefinition;
use zeroth_model::context_usage::{Breakdown, Category, UsageLedger};

/// schema 为 `size` 个 `x` 的工具定义。
fn tool(name: &str, size: usize) -> ToolDefinition {
    ToolDefinition {
        name: name.to_string(),
        schema: "x".repeat(size),
    }
}

/// 带系统提示、工具集和一小段对话的 App。
fn session() -> App {
    let mut app = App::new();
    app.set_system_prompt(Some("# System prompt\n\nBe terse.".to_string()));
    app.set_tool_definitions(Arc::from(vec![tool("bash", 4_000), tool("read", 2_000)]));
    app.record_user_message("hello there");
    app
}

/// 打开着的页面。
fn page(app: &App) -> &ContextUsagePage {
    app.menus.context_usage.as_ref().expect("the page is open")
}

/// 页面高亮的行。
fn selected_row(app: &App) -> ContextUsageRow {
    page(app).selected
}

/// 页面给 `category` 记的 token 数（窗口里没有它时为零）。
fn tokens(app: &App, category: Category) -> usize {
    page(app)
        .breakdown
        .slice(category)
        .map_or(0, |slice| slice.tokens)
}

/// 某个分类的普通行 —— 让断言只说“哪一行被选中”。
fn slice(category: Category) -> ContextUsageRow {
    ContextUsageRow::Slice(category)
}

// ===== 命令 =====

#[test]
fn the_palette_lists_context_right_after_compact() {
    let names: Vec<&str> = COMMANDS.iter().map(|c| c.name.as_ref()).collect();
    let context = names
        .iter()
        .position(|n| *n == "context")
        .expect("/context is registered");
    assert_eq!(
        names[context - 1],
        "compact",
        "the window's two commands sit together"
    );
    assert_eq!(
        COMMANDS[context].description,
        "Show what fills the context window"
    );
    assert_eq!(COMMANDS[context].effect, CommandEffect::Context);
}

#[test]
fn slash_context_opens_the_page_idle_and_mid_turn() {
    for mid_turn in [false, true] {
        let mut app = session();
        if mid_turn {
            app.begin_stream();
        }
        app.shortcuts_open = true;
        type_str(&mut app, "/context");
        assert_eq!(
            app.on_key(key(KeyCode::Enter)),
            Action::OpenContextUsage,
            "mid-turn {mid_turn}"
        );
        assert!(app.menus.context_usage.is_some(), "mid-turn {mid_turn}");
        assert!(app.editor.input.is_empty(), "the command token is consumed");
        assert!(app.command_menu.is_none());
        assert!(!app.shortcuts_open, "the bands sharing the composer close");
    }
}

#[test]
fn the_page_opens_on_the_largest_category() {
    // 屏幕上的第一个答案应当是“什么占了我的上下文？”。
    let mut app = session();
    app.open_context_usage();
    assert_eq!(selected_row(&app), slice(Category::SystemTools));
    // 比其它一切加起来都大的对话，就是它打开时选中的行。
    let mut app = App::new();
    app.record_user_message(&"word ".repeat(400));
    app.open_context_usage();
    assert_eq!(selected_row(&app), slice(Category::Messages));
}

#[test]
fn the_page_counts_the_window_the_session_sends() {
    let mut app = session();
    app.set_user_instructions(Some(format!(
        "{}\n\nContents of /repo/AGENTS.md (project instructions, checked into the codebase):\n\nUse TDD.",
        zeroth_fs::project_doc::INSTRUCTIONS_PREAMBLE
    )));
    app.set_listings(Some(zeroth_kernel::skills::skill_section(
        "- dataviz: Charts",
    )));
    app.open_context_usage();
    let order: Vec<Category> = page(&app)
        .breakdown
        .slices
        .iter()
        .map(|s| s.category)
        .collect();
    assert_eq!(
        order,
        [
            Category::SystemPrompt,
            Category::SystemTools,
            Category::ProjectDocs,
            Category::Skills,
            Category::Messages,
        ]
    );
    // 工具 schema 按发送的内容计，消息按派生后的内容计。
    assert_eq!(
        tokens(&app, Category::SystemTools),
        count_tokens(&"x".repeat(4_000)) + count_tokens(&"x".repeat(2_000))
    );
    assert_eq!(
        tokens(&app, Category::Messages),
        count_tokens("hello there")
    );
}

// ===== 行 =====

#[test]
fn the_conversations_parts_name_what_the_user_did_not_type() {
    // 应用通知以 user 角色文本随下一条输入消息合并发送；页面把它单独计数，
    // 依据派生过程记录的来源，而不是当成用户说的话。
    let mut app = session();
    app.conversation.history.push(HistoryItem::Message(Message {
        role: Role::System,
        text: "Copied last message to clipboard".to_string(),
        timestamp: String::new(),
        images: Vec::new(),
    }));
    app.record_user_message("next");
    app.open_context_usage();
    let parts = &page(&app)
        .breakdown
        .slice(Category::Messages)
        .expect("listed")
        .parts;
    let notices = parts
        .iter()
        .find(|part| part.label == "App notices")
        .expect("the notice is its own part");
    assert_eq!(
        notices.tokens,
        count_tokens("[system] Copied last message to clipboard")
    );
    assert!(parts.iter().any(|part| part.label == "Your messages"));
}

#[test]
fn the_rows_are_the_slices_then_the_room_left() {
    let mut app = session();
    app.open_context_usage();
    let slices = vec![
        slice(Category::SystemPrompt),
        slice(Category::SystemTools),
        slice(Category::Messages),
    ];
    // 不知道窗口：没资格谈剩余空间。
    assert_eq!(app.context_usage_rows(), slices);
    assert_eq!(app.context_usage_window(), None);
    assert_eq!(app.context_usage_threshold(), None);
    // 有窗口：先是剩余空间，再是自动压缩留出的余量。
    app.set_context_window(Some(200_000));
    let mut with_room = slices.clone();
    with_room.extend([ContextUsageRow::Free, ContextUsageRow::AutoCompact]);
    assert_eq!(app.context_usage_rows(), with_room);
    assert_eq!(app.context_usage_window(), Some(200_000));
    assert_eq!(app.context_usage_threshold(), Some(180_000));
    // 关掉自动压缩：不留余量，也就没有那一行。
    app.settings.auto_compact = false;
    let mut free_only = slices;
    free_only.push(ContextUsageRow::Free);
    assert_eq!(app.context_usage_rows(), free_only);
    assert_eq!(app.context_usage_threshold(), None);
}

// ===== 按键 =====

#[test]
fn arrows_move_the_highlight_wrapping_and_home_end_jump() {
    let mut app = session();
    app.set_context_window(Some(200_000));
    app.open_context_usage();
    let rows = app.context_usage_rows();
    app.menus.context_usage.as_mut().expect("open").selected = rows[0];
    assert_eq!(app.on_key(key(KeyCode::Down)), Action::None);
    assert_eq!(selected_row(&app), rows[1]);
    app.on_key(key(KeyCode::Up));
    app.on_key(key(KeyCode::Up));
    assert_eq!(
        selected_row(&app),
        *rows.last().expect("rows"),
        "↑ wraps to the last"
    );
    app.on_key(key(KeyCode::Down));
    assert_eq!(selected_row(&app), rows[0], "↓ wraps to the first");
    app.on_key(key(KeyCode::End));
    assert_eq!(selected_row(&app), *rows.last().expect("rows"));
    app.on_key(key(KeyCode::Home));
    assert_eq!(selected_row(&app), rows[0]);
}

#[test]
fn esc_and_ctrl_c_close_the_page() {
    for close in [key(KeyCode::Esc), ctrl('c')] {
        let mut app = session();
        app.open_context_usage();
        assert_eq!(app.on_key(close), Action::CloseContextUsage);
        assert!(app.menus.context_usage.is_none());
        assert_eq!(
            app.nav.view,
            View::Conversation,
            "Ctrl+C never quits from here"
        );
    }
}

#[test]
fn ctrl_d_opens_the_raw_context_over_the_open_page() {
    // 两个只读覆盖层展示的正是页面度量的东西，所以它们放行 —— 权限询问的
    // 规则 —— 页面在后面等着。
    let mut app = session();
    app.open_context_usage();
    assert_eq!(app.on_key(ctrl('d')), Action::ToggleContextDebug);
    assert_eq!(app.nav.view, View::ContextDebug);
    assert!(
        app.menus.context_usage.is_some(),
        "the page stays open behind it"
    );
    app.on_key(key(KeyCode::Esc));
    assert_eq!(app.nav.view, View::Conversation);
    assert!(
        app.menus.context_usage.is_some(),
        "and is there on the way back"
    );
    assert_eq!(app.on_key(ctrl('o')), Action::ToggleToolView);
    assert_eq!(app.nav.view, View::ToolOutput);
}

#[test]
fn the_transcript_over_the_page_never_arms_a_rewind() {
    // 从页面按 Ctrl+O 是看一眼记录，不是进入 Esc-Esc 回退的路径：它的空闲
    // Esc 会开始预览，预览的 Enter 会在页面下方回退对话（开了检查点时还有
    // 文件），而页面仍开在被召回草稿的上方。Esc 必须回到页面。
    let mut app = session();
    app.open_context_usage();
    app.on_key(ctrl('o'));
    assert_eq!(app.nav.view, View::ToolOutput);
    assert!(
        !app.overlay_esc_backtracks(),
        "the hint must not offer a rewind"
    );
    app.on_key(key(KeyCode::Esc));
    assert_eq!(app.composer.backtrack.selected, None, "no preview began");
    assert_eq!(
        app.nav.view,
        View::Conversation,
        "Esc closed the transcript"
    );
    assert!(app.menus.context_usage.is_some(), "back on the page");
    assert_eq!(app.conversation.history.len(), 1, "nothing was rewound");
}

#[test]
fn every_other_key_is_swallowed() {
    let mut app = session();
    app.open_context_usage();
    let before = selected_row(&app);
    for code in [
        KeyCode::Char('x'),
        KeyCode::Char('/'),
        KeyCode::Enter,
        KeyCode::Tab,
        KeyCode::Backspace,
    ] {
        assert_eq!(app.on_key(key(code)), Action::None, "{code:?}");
    }
    assert!(app.editor.input.is_empty(), "nothing reached the composer");
    assert!(app.menus.context_usage.is_some());
    assert_eq!(selected_row(&app), before);
}

#[test]
fn the_page_blanks_the_ctrl_b_hint_it_would_swallow() {
    let mut app = session();
    app.set_command_elapsed(Some(std::time::Duration::from_secs(9)));
    assert!(app.background_hint_elapsed().is_some());
    app.open_context_usage();
    assert_eq!(app.background_hint_elapsed(), None);
}

// ===== 实时 =====

#[test]
fn refresh_recounts_when_the_conversation_moves_and_only_then() {
    let mut app = session();
    app.open_context_usage();
    // 用哨兵代替计数：窗口没变，它就原样留着。
    let sentinel = Breakdown::default();
    app.menus.context_usage.as_mut().expect("open").breakdown = sentinel.clone();
    app.refresh_context_usage();
    assert_eq!(
        page(&app).breakdown,
        sentinel,
        "nothing changed, nothing was recounted"
    );
    // 新消息落地：下一次刷新把它算进去 —— 按派生时的样子，合并进前一条
    // 用户条目（拼接本身要花一个 token）。
    app.record_user_message("and another thing");
    app.refresh_context_usage();
    assert_eq!(
        tokens(&app, Category::Messages),
        count_tokens("hello there\n\nand another thing")
    );
}

#[test]
fn a_new_tool_set_recounts_and_the_same_one_does_not() {
    let mut app = session();
    app.open_context_usage();
    let sentinel = Breakdown::default();
    app.menus.context_usage.as_mut().expect("open").breakdown = sentinel.clone();
    // 边界层每一轮都会把工具集取一遍：内容相同就不算变化，无论它装在哪个句柄里。
    app.set_tool_definitions(Arc::from(vec![tool("bash", 4_000), tool("read", 2_000)]));
    app.refresh_context_usage();
    assert_eq!(page(&app).breakdown, sentinel);
    // 多了一个可用的内置工具。
    app.set_tool_definitions(Arc::from(vec![
        tool("bash", 4_000),
        tool("read", 2_000),
        tool("web_search", 600),
    ]));
    app.refresh_context_usage();
    assert_eq!(
        tokens(&app, Category::SystemTools),
        count_tokens(&"x".repeat(4_000))
            + count_tokens(&"x".repeat(2_000))
            + count_tokens(&"x".repeat(600))
    );
}

#[test]
fn a_highlight_whose_row_is_gone_moves_to_the_largest() {
    let mut app = session();
    app.set_context_window(Some(200_000));
    app.open_context_usage();
    app.menus.context_usage.as_mut().expect("open").selected = ContextUsageRow::AutoCompact;
    app.settings.auto_compact = false;
    app.refresh_context_usage();
    assert_eq!(selected_row(&app), slice(Category::SystemTools));
}

#[test]
fn the_highlight_follows_the_largest_slice_until_the_user_moves_it() {
    // 纯逻辑在打开页面时计数，而边界层随后才交来工具集：高亮若停在“片刻前
    // 最大的那项”，就会打开在系统提示上 —— 而那时工具还不知道
    // （smoke Phase 144）。
    let mut app = App::new();
    app.set_system_prompt(Some("# System prompt\n\nBe terse.".to_string()));
    app.record_user_message("hello there");
    app.open_context_usage();
    assert_eq!(selected_row(&app), slice(Category::SystemPrompt));
    app.set_tool_definitions(Arc::from(vec![tool("bash", 4_000)]));
    app.refresh_context_usage();
    assert_eq!(selected_row(&app), slice(Category::SystemTools));
    // 用户一旦自己选了行，重新计数就不再挪动高亮。
    app.on_key(key(KeyCode::Up));
    let picked = selected_row(&app);
    assert_eq!(picked, slice(Category::SystemPrompt));
    app.set_tool_definitions(Arc::from(vec![tool("bash", 8_000)]));
    app.refresh_context_usage();
    assert_eq!(selected_row(&app), picked);
}

#[test]
fn a_clear_recounts_to_an_empty_conversation() {
    let mut app = session();
    app.open_context_usage();
    app.clear_conversation();
    app.refresh_context_usage();
    assert_eq!(tokens(&app, Category::Messages), 0);
    assert!(
        tokens(&app, Category::SystemTools) > 0,
        "the fixed costs ride the first request regardless"
    );
}

// ===== 子代理会话视图内 =====

#[test]
fn inside_an_agent_view_the_page_is_the_agents_window() {
    let mut app = session();
    app.set_context_window(Some(200_000));
    app.begin_stream();
    app.start_agent_group(false, &agent_specs(false));
    app.set_agent_system_prompt(Some("You are a subagent.".to_string()));
    app.set_agent_tool_definitions(Arc::from(vec![tool("read", 500)]));
    app.set_agent_context_window(Some(100_000));
    app.open_agent_view("a1");
    app.open_context_usage();
    // 它自己的提示、自己的工具、自己的记录（它的启动提示）。
    assert_eq!(
        tokens(&app, Category::SystemPrompt),
        count_tokens("You are a subagent.")
    );
    assert_eq!(
        tokens(&app, Category::SystemTools),
        count_tokens(&"x".repeat(500))
    );
    assert_eq!(
        tokens(&app, Category::Messages),
        count_tokens("What is the weather in Warsaw?")
    );
    // 它自己的窗口 —— 没有余量，因为子代理从不压缩。
    assert_eq!(app.context_usage_window(), Some(100_000));
    assert_eq!(app.context_usage_threshold(), None);
    assert!(
        !app.context_usage_rows()
            .contains(&ContextUsageRow::AutoCompact)
    );
    // 离开视图，下一次刷新又数回主会话的窗口。
    app.close_agent_view();
    app.refresh_context_usage();
    assert_eq!(
        tokens(&app, Category::SystemTools),
        count_tokens(&"x".repeat(4_000)) + count_tokens(&"x".repeat(2_000))
    );
}

// ===== 用量账本 =====

#[test]
fn usage_frames_feed_the_last_request_and_the_ledger() {
    let mut app = App::new();
    assert_eq!(app.last_usage(), None);
    assert_eq!(app.usage_since_launch(), UsageLedger::default());
    app.begin_stream();
    let first = TokenUsage {
        input: 9_000,
        output: 300,
        cached: 8_000,
        cache_write: 500,
        reasoning: 0,
    };
    let second = TokenUsage {
        input: 10_000,
        output: 200,
        cached: 9_000,
        ..TokenUsage::default()
    };
    app.apply_usage(&first);
    app.apply_usage(&second);
    assert_eq!(app.last_usage(), Some(second));
    assert_eq!(
        app.usage_since_launch(),
        UsageLedger {
            requests: 2,
            input: 19_000,
            output: 500,
            cached: 17_000,
            cache_write: 500,
        }
    );
    // `/clear` 是新对话，不是退款：账本留下，而“最后一次请求”—— 关于那段
    // 已经消失的对话的事实 —— 随它一起走。
    app.clear_conversation();
    assert_eq!(app.last_usage(), None);
    assert_eq!(app.usage_since_launch().requests, 2);
}

#[test]
fn a_replaced_conversation_takes_its_last_request_with_it() {
    // “最后一次请求”描述的是最后一次发给提供方的东西。`/resume` 载入、
    // 回退和压缩都会替换屏幕上的对话，于是它会描述一段已经不在的对话 ——
    // 压缩之后还是摘要器自己的请求。会话的花费则保留。
    let frame = TokenUsage {
        input: 4_000,
        output: 40,
        cached: 3_000,
        ..TokenUsage::default()
    };
    let with_frame = || {
        let mut app = session();
        app.begin_stream();
        app.apply_usage(&frame);
        app.finish_stream();
        app.record_user_message("and one more");
        assert_eq!(app.last_usage(), Some(frame));
        app
    };
    let mut resumed = with_frame();
    resumed.load_session(vec![]);
    assert_eq!(resumed.last_usage(), None, "a /resume load");
    let mut rewound = with_frame();
    rewound.composer.backtrack.selected = Some(0);
    rewound.confirm_backtrack();
    assert_eq!(rewound.last_usage(), None, "a rewind");
    let mut compacted = with_frame();
    compacted.begin_compact(false);
    compacted.apply_usage(&frame);
    compacted.push_chunk("gist");
    compacted.finish_compact(0);
    assert_eq!(compacted.last_usage(), None, "a compaction");
    assert_eq!(
        compacted.usage_since_launch().requests,
        2,
        "the summarizer's request is still spend"
    );
}

#[test]
fn a_subagents_frames_feed_its_own_ledger_and_the_sessions() {
    let mut app = App::new();
    app.begin_stream();
    app.start_agent_group(false, &agent_specs(false));
    let frame = TokenUsage {
        input: 4_000,
        output: 100,
        cached: 1_000,
        ..TokenUsage::default()
    };
    app.apply_agent_event("a1", &StreamEvent::Usage(frame));
    let run = app.agent("a1").expect("a1 is on the roster");
    assert_eq!(run.last_usage, Some(frame));
    assert_eq!(run.usage.requests, 1);
    assert_eq!(run.usage.input, 4_000);
    assert_eq!(
        app.usage_since_launch().input,
        4_000,
        "since launch counts every request the session made"
    );
    assert_eq!(
        app.last_usage(),
        None,
        "the lead's own last request is its own"
    );
}

// ===== 按提供方的 token 计数（docs/architecture/token-estimate.md）=====

/// 让 `app` 知道它的提供方按估算值的 1.5 倍计算对话增长：在 `added` 前后
/// 各来一帧用量。
fn teach_three_halves(app: &mut App, added: &str) {
    app.begin_stream();
    let (first, _) = app.estimate_context();
    app.apply_usage(&usage_of(first + 1_000, 0));
    app.record_user_message(added);
    let (second, _) = app.estimate_context();
    app.apply_usage(&usage_of(first + 1_000 + (second - first) * 3 / 2, 0));
}

#[test]
fn the_page_counts_in_what_the_providers_reports_taught() {
    // 它的总数随后与页脚的仪表一致，后者正是按提供方自己的计数保存的。
    let mut app = session();
    teach_three_halves(&mut app, &"word ".repeat(600));
    let calibration = app.context_calibration();
    assert!(calibration.ratio_permille() > 1_400, "{calibration:?}");
    app.open_context_usage();
    let raw = |size| count_tokens(&"x".repeat(size)) as u64;
    assert_eq!(
        tokens(&app, Category::SystemTools) as u64,
        calibration.correct(raw(4_000)) + calibration.correct(raw(2_000))
    );
}

#[test]
fn a_lesson_from_the_provider_recounts_the_open_page() {
    // 窗口里没有任何东西移动 —— 变的只是计它的方式。
    let mut app = session();
    app.begin_stream();
    let (first, _) = app.estimate_context();
    app.apply_usage(&usage_of(first + 1_000, 0));
    app.record_user_message(&"word ".repeat(600));
    app.open_context_usage();
    let before = tokens(&app, Category::SystemTools);
    let (second, _) = app.estimate_context();
    app.apply_usage(&usage_of(first + 1_000 + (second - first) * 3 / 2, 0));
    app.refresh_context_usage();
    assert!(tokens(&app, Category::SystemTools) > before);
}
