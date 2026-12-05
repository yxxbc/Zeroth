//! 后台 shell 与 ↓ 管理器条带（`docs/tools/background.md`）。

use super::*;

// --- `!` shell 命令（docs/input/shell-command.md —— codex 的 bang 模式，
// 并吞掉开头的 `!`：bang 成为提示符，而不是文本）---

/// 造一条完成通知，只给出会改变结论的字段。
fn notice(code: Option<i32>, killed: bool, tail: &str) -> BackgroundNotice {
    BackgroundNotice {
        description: "Ping x".into(),
        id: "bash_1".into(),
        code,
        killed,
        output_tail: tail.into(),
        origin: None,
        waiting: false,
        timestamp: String::new(),
    }
}

/// 把 `text` 逐字敲进输入框。
fn feed(app: &mut App, text: &str) {
    for c in text.chars() {
        app.on_key(key(KeyCode::Char(c)));
    }
}

/// 敲入 `text` 并发送。
fn send(app: &mut App, text: &str) {
    feed(app, text);
    app.on_key(key(KeyCode::Enter));
}

#[test]
fn shell_query_strips_a_leading_bang_keeping_the_rest_verbatim() {
    assert_eq!(shell_query("!ls -la"), Some("ls -la"));
    assert_eq!(shell_query("!"), Some(""), "a lone ! is empty shell mode");
    assert_eq!(shell_query("! echo hi"), Some(" echo hi"), "spaces kept");
    assert_eq!(shell_query("!/usr/bin/env"), Some("/usr/bin/env"));
}

#[test]
fn shell_query_is_none_without_a_leading_bang() {
    for text in ["", "ls", "ask !ls", "/clear"] {
        assert_eq!(shell_query(text), None, "{text:?}");
    }
}

#[test]
fn esc_on_an_empty_shell_composer_exits_the_mode_instead_of_quitting() {
    let mut app = App::new();
    feed(&mut app, "!");
    assert_eq!(app.on_key(key(KeyCode::Esc)), Action::None);
    assert!(!app.shell_mode, "Esc exits shell mode (codex)");
    // 再按一次 Esc，此时已出了模式，照常退出。
    assert_eq!(app.on_key(key(KeyCode::Esc)), Action::Quit);
}

#[test]
fn question_mark_types_into_shell_mode_not_the_band() {
    let mut app = App::new();
    feed(&mut app, "!");
    feed(&mut app, "?");
    assert!(!app.shortcuts_open, "`?` is a shell character here");
    assert_eq!(app.editor.input.text(), "?");
}

#[test]
fn the_shell_command_is_trimmed_before_running() {
    let mut app = App::new();
    feed(&mut app, "!  ls -la  ");
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::RunShell("ls -la".to_string())
    );
}

#[test]
fn searching_from_shell_mode_previews_plainly_and_esc_restores_the_mode() {
    let mut app = App::new();
    send(&mut app, "git status");
    feed(&mut app, "!pw");
    app.on_key(ctrl('r'));
    assert!(!app.shell_mode, "previews show raw text, outside the mode");
    feed(&mut app, "git");
    assert_eq!(app.editor.input.text(), "git status");
    app.on_key(key(KeyCode::Esc));
    assert!(app.shell_mode, "cancel restores the shell-mode draft");
    assert_eq!(app.editor.input.text(), "pw");
}

#[test]
fn accepting_a_bang_match_restores_shell_mode() {
    let mut app = App::new();
    feed(&mut app, "!echo hello");
    app.on_key(key(KeyCode::Enter));
    app.on_key(ctrl('r'));
    feed(&mut app, "echo");
    app.on_key(key(KeyCode::Enter)); // 接受 "!echo hello"
    assert!(app.shell_mode, "the accepted !entry re-enters the mode");
    assert_eq!(app.editor.input.text(), "echo hello");
}

// ===== shell 列表 =====

#[test]
fn bg_started_lists_the_shell_for_the_footer_and_the_manager() {
    let mut app = App::new();
    assert!(app.background().is_empty());
    app.bg_started("bash_1", "ping x.com", Some("Ping x".into()), true, None);
    assert_eq!(app.background().len(), 1);
    let shell = &app.background()[0];
    assert_eq!(shell.id, "bash_1");
    assert_eq!(shell.command, "ping x.com");
    assert_eq!(shell.description.as_deref(), Some("Ping x"));
    assert!(shell.from_model);
}

#[test]
fn bg_output_appends_and_caps_the_tail_on_line_boundaries() {
    let mut app = app_with_shells(&["cmd"]);
    app.bg_output("bash_1", "hello\n");
    app.bg_output("bash_1", "world\n");
    assert_eq!(app.background()[0].output, "hello\nworld\n");
    // 溢出一整段：保留的尾巴从行边界开始。
    let long = "x".repeat(1024);
    for _ in 0..32 {
        app.bg_output("bash_1", &format!("{long}\n"));
    }
    let tail = &app.background()[0].output;
    assert!(tail.len() <= 16 * 1024, "tail stays capped: {}", tail.len());
    assert!(
        !tail.starts_with('x') || tail.split('\n').next().unwrap().len() == 1024,
        "the tail opens on a whole line"
    );
    // 未知 id 的输出被丢弃，不 panic。
    app.bg_output("nope", "zzz");
}

#[test]
fn bg_screen_replaces_the_shells_output_with_the_screen_as_it_stands() {
    // TTY 会话每次都整屏送（docs/interactive-shell.md）：详情框展示的是
    // 终端会展示的内容，因此每帧屏幕替换上一帧，而不是追加。
    let mut app = app_with_shells(&["python3 -q"]);
    app.bg_screen("bash_1", "Python 3.11\n>>>");
    assert_eq!(app.background()[0].output, "Python 3.11\n>>>");
    app.bg_screen("bash_1", ">>> 1+1\n2\n>>>");
    assert_eq!(app.background()[0].output, ">>> 1+1\n2\n>>>");
    // 它的完成通知快照最后一屏，和任何尾巴一样。
    let completion = app.bg_exited("bash_1", Some(0), false).expect("completes");
    assert_eq!(completion.output_tail, ">>> 1+1\n2\n>>>");
    // 未知 id 的屏幕被丢弃，不 panic。
    app.bg_screen("nope", "zzz");
}

#[test]
fn bg_exited_removes_the_shell_and_returns_its_completion() {
    let mut app = App::new();
    app.bg_started("bash_1", "ping x.com", Some("Ping x".into()), true, None);
    app.bg_output("bash_1", "64 bytes\n");
    let completion = app.bg_exited("bash_1", Some(0), false).expect("completes");
    assert!(
        app.background().is_empty(),
        "the exited shell leaves the list"
    );
    assert_eq!(completion.id, "bash_1");
    assert_eq!(completion.code, Some(0));
    assert!(!completion.killed);
    assert!(completion.from_model);
    assert_eq!(completion.output_tail, "64 bytes");
    assert_eq!(completion.display_description(), "Ping x");
    // 未知 id（已被 /clear 清掉）不欠任何东西。
    assert!(app.bg_exited("bash_1", Some(0), false).is_none());
}

// ===== 完成通知 =====

#[test]
fn completion_notice_headline_covers_every_outcome() {
    let cases = [
        (
            Some(0),
            false,
            "Background command \"Ping x\" completed (exit code 0)",
        ),
        (
            Some(2),
            false,
            "Background command \"Ping x\" failed (exit code 2)",
        ),
        (
            Some(2),
            true,
            "Background command \"Ping x\" was stopped by the user",
        ),
        (
            None,
            false,
            "Background command \"Ping x\" was terminated by a signal",
        ),
    ];
    for (code, killed, headline) in cases {
        let notice = notice(code, killed, "");
        assert_eq!(notice.headline(), headline);
        assert_eq!(notice.ok(), code == Some(0) && !killed, "{headline}");
    }
}

#[test]
fn completion_notice_context_text_carries_the_tail() {
    let notice = notice(Some(0), false, "line1\nline2");
    assert_eq!(
        notice.context_text(),
        "[background] Background command \"Ping x\" completed (exit code 0).\n\
         Final output (tail):\nline1\nline2"
    );
    let silent = BackgroundNotice {
        output_tail: String::new(),
        ..notice
    };
    assert!(silent.context_text().ends_with("(no output)"));
}

#[test]
fn a_session_waiting_for_input_is_noticed_and_stays_listed() {
    // 停下来提问的后台会话（docs/tools/bash-tools.md）仍在运行：通知点名它的
    // 会话，好让模型作答，而 shell 在管理器里保留自己的行。
    let mut app = App::new();
    app.bg_started("b1", "npm create vite", Some("Scaffold".into()), true, None);
    app.bg_screen("b1", "Need to install create-vite. Ok to proceed? (y)");
    let waiting = app.bg_waiting("b1").expect("a running shell");
    assert!(waiting.waiting);
    assert!(waiting.from_model);
    assert_eq!(app.background().len(), 1, "it is still running");
    assert_eq!(
        waiting.context_text(),
        "[background] Background command \"Scaffold\" is waiting for input \
         (session b1).\nScreen (tail):\n\
         Need to install create-vite. Ok to proceed? (y)\n\
         Answer it with bashsend, or stop it with bashkill."
    );
    let notice = app.record_background_notice(&waiting);
    assert!(notice.waiting);
    assert!(!notice.ok());
    assert_eq!(
        notice.headline(),
        "Background command \"Scaffold\" is waiting for input"
    );
    assert_eq!(notice.context_text(), waiting.context_text());
    assert!(
        app.bg_waiting("gone").is_none(),
        "an unknown id owes nothing"
    );
}

#[test]
fn a_subagent_launched_shell_is_attributed_end_to_end() {
    // 来源一路流过 启动 → shell 列表 → 完成 → 通知：详情页知道这是谁的
    // shell，标题读作 `· from the {type} agent`，上下文说明也点出启动者
    // （docs/agents/agent-tool.md）。
    let mut app = App::new();
    let origin = zeroth_kernel::background::BgOrigin {
        agent_id: "a7k2m9x4q".into(),
        agent_type: "general-purpose".into(),
    };
    app.bg_started(
        "b1",
        "for i in $(seq 1 100); do echo $i; sleep 1; done",
        Some("Count 1-100".into()),
        true,
        Some(origin.clone()),
    );
    assert_eq!(app.background()[0].origin.as_ref(), Some(&origin));
    let completion = app.bg_exited("b1", Some(0), false).expect("completes");
    assert_eq!(
        completion.origin.as_ref(),
        Some(&origin),
        "the completion carries the launcher for the boundary's routing"
    );
    let notice = app.record_background_notice(&completion);
    assert_eq!(notice.origin.as_deref(), Some("general-purpose"));
    assert_eq!(
        notice.headline(),
        "Background command \"Count 1-100\" completed (exit code 0) \
         · from the general-purpose agent"
    );
    assert!(
        notice
            .context_text()
            .contains("(launched by the general-purpose agent)"),
        "{}",
        notice.context_text()
    );
    assert_eq!(
        completion.context_text(),
        notice.context_text(),
        "the board note and the recorded notice never diverge"
    );
}

#[test]
fn completion_context_text_matches_the_recorded_notices() {
    // Exited 分支在落地时就把完成的上下文说明贴到注册表看板，好让进行中的
    // 智能体把它注入下一轮（docs/tools/background.md）；随后的收尾为同一次
    // 完成记录 BackgroundNotice。两者必须读起来完全一样，否则模型会在回合
    // 中途看到一种文本、之后每轮派生上下文里又看到另一种。
    let mut app = App::new();
    app.bg_started(
        "bash_1",
        "python3 server.py",
        Some("Start the API".into()),
        true,
        None,
    );
    app.bg_output("bash_1", "listening on 8888\n");
    let completion = app.bg_exited("bash_1", None, false).unwrap();
    let notice = app.record_background_notice(&completion);
    assert_eq!(completion.context_text(), notice.context_text());
    assert!(
        completion
            .context_text()
            .contains("was terminated by a signal"),
        "a signal death reads as terminated: {}",
        completion.context_text()
    );
}

#[test]
fn record_background_notice_lands_in_history_stamped() {
    let mut app = App::new();
    app.set_clock(|| "01:02 PM".to_string());
    app.bg_started("bash_1", "ping x.com", None, true, None);
    let completion = app.bg_exited("bash_1", Some(0), false).unwrap();
    let notice = app.record_background_notice(&completion);
    assert_eq!(
        notice.description, "ping x.com",
        "falls back to the command"
    );
    assert_eq!(notice.timestamp, "01:02 PM");
    assert_eq!(
        app.conversation.history.last(),
        Some(&HistoryItem::Background(notice)),
        "the notice is a history item — it repaints and rides the context"
    );
}

// ===== 延迟与投递 =====

#[test]
fn completions_defer_and_drain_in_arrival_order() {
    let mut app = app_with_shells(&["a", "b"]);
    let first = app.bg_exited("bash_1", Some(0), false).unwrap();
    let second = app.bg_exited("bash_2", Some(1), false).unwrap();
    app.defer_bg_completion(first.clone(), Some(1));
    // 子代理的 shell：它的通知进了那个智能体自己的队列，所以没有看板通知
    // 把它带给主模型。
    app.defer_bg_completion(second.clone(), None);
    assert_eq!(
        app.take_pending_bg_completions(),
        vec![
            Held {
                seq: Some(1),
                notice: first
            },
            Held {
                seq: None,
                notice: second
            },
        ]
    );
    assert!(app.take_pending_bg_completions().is_empty(), "drained once");
}

#[test]
fn a_delivered_completion_is_taken_by_its_board_number() {
    // 智能体读走了其中一条被扣下的通知（`StreamEvent::NoticeDelivered`）：
    // 恰好那条在那里落定，也就是模型看得到它的地方；其余的继续等自己的
    // 号，或等回合结束（docs/tools/background.md）。
    let mut app = app_with_shells(&["a", "b"]);
    let first = app.bg_exited("bash_1", Some(0), false).unwrap();
    let second = app.bg_exited("bash_2", Some(1), false).unwrap();
    app.defer_bg_completion(first.clone(), Some(4));
    app.defer_bg_completion(second.clone(), Some(5));
    assert_eq!(app.take_delivered_bg_completion(5), Some(second));
    assert_eq!(app.take_delivered_bg_completion(5), None, "taken once");
    assert_eq!(app.take_delivered_bg_completion(9), None, "not one of ours");
    assert_eq!(
        app.take_pending_bg_completions(),
        vec![Held {
            seq: Some(4),
            notice: first
        }],
        "the undelivered one still waits"
    );
}

#[test]
fn a_delivered_agent_notice_is_taken_by_its_board_number() {
    let mut app = App::new();
    let notice = |id: &str| AgentNotice {
        id: id.to_string(),
        description: format!("task {id}"),
        status: AgentStatus::Done,
        secs: 3,
        result: "done".to_string(),
        timestamp: String::new(),
        user_messages: Vec::new(),
        resumed: false,
    };
    app.defer_agent_notice(notice("a1"), Some(2));
    app.defer_agent_notice(notice("a2"), Some(3));
    assert_eq!(app.take_delivered_agent_notice(2), Some(notice("a1")));
    assert_eq!(app.take_delivered_agent_notice(2), None, "taken once");
    assert!(app.has_pending_agent_notices(), "a2 still waits");
    assert_eq!(
        app.take_pending_agent_notices(),
        vec![Held {
            seq: Some(3),
            notice: notice("a2")
        }]
    );
}

// ===== ↓ 与页脚指示器 =====

#[test]
fn down_reaches_the_manager_only_while_a_shell_is_running() {
    let mut app = App::new();
    // 还没有 shell：↓ 保持旧含义（这里是光标 no-op）。
    app.on_key(key(KeyCode::Down));
    assert!(!app.background_focused());
    assert!(app.panels.background_view.is_none());
    app.bg_started("bash_1", "ping x.com", None, true, None);
    // ↓ 先点亮页脚指示器；Enter 打开条带。
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Enter));
    assert_eq!(
        app.panels.background_view,
        Some(BackgroundView::List { selected: 0 })
    );
    // 所有 shell 结束后，页脚不再带计数，↓ 也就没有可点亮的东西 ——
    // 同样没有进入管理器的隐藏路径。
    app.close_background_view();
    app.bg_exited("bash_1", Some(0), false);
    app.on_key(key(KeyCode::Down));
    assert!(!app.background_focused());
    assert!(
        app.panels.background_view.is_none(),
        "no indicator on screen, no keybinding"
    );
}

#[test]
fn down_highlights_the_footer_shell_indicator_before_opening_the_manager() {
    let mut app = app_with_shells(&["a"]);
    app.on_key(key(KeyCode::Down));
    assert!(
        app.background_focused(),
        "↓ lights up the footer's shell count first"
    );
    assert!(
        app.panels.background_view.is_none(),
        "…and opens no band until Enter"
    );
    // 再按一次 ↓ 保持高亮 —— 只有这一个指示器。
    app.on_key(key(KeyCode::Down));
    assert!(app.background_focused());
    assert!(app.panels.background_view.is_none());
    // Enter 打开管理器并放下高亮。
    app.on_key(key(KeyCode::Enter));
    assert_eq!(
        app.panels.background_view,
        Some(BackgroundView::List { selected: 0 })
    );
    assert!(!app.background_focused(), "the band replaces the highlight");
}

#[test]
fn the_overlay_globals_clear_the_shell_highlight_on_their_way_past() {
    // Ctrl+O 与 Ctrl+D 在输入框**之上**分发，所以高亮必须在它们经过时清掉 ——
    // 否则从覆盖层回来时会面对一个残留点亮的指示器（覆盖层下面根本画不到
    // 页脚），其 Enter 还会打开条带。这个测试钉住路由：把焦点处理挪到那两个
    // 全局键下面就会失败。
    for global in [ctrl('o'), ctrl('d')] {
        let mut app = app_with_shells(&["a"]);
        app.on_key(key(KeyCode::Down));
        assert!(app.background_focused(), "precondition: lit");
        app.on_key(global);
        assert!(
            !app.background_focused(),
            "{global:?} returned from the overlay onto a stale highlight"
        );
        assert_ne!(app.nav.view, View::Conversation, "…and it still opened");
    }
}

#[test]
fn any_other_key_clears_the_shell_highlight_and_still_acts() {
    let mut app = app_with_shells(&["a"]);
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Char('h')));
    assert!(!app.background_focused(), "typing dismisses the highlight");
    assert_eq!(app.editor.input.text(), "h", "…and the key still types");
}

#[test]
fn the_last_shell_exiting_clears_the_shell_highlight() {
    let mut app = app_with_shells(&["a", "b"]);
    app.on_key(key(KeyCode::Down));
    app.bg_exited("bash_1", Some(0), false);
    assert!(
        app.background_focused(),
        "one shell still runs — the indicator stays"
    );
    app.bg_exited("bash_2", Some(0), false);
    assert!(
        !app.background_focused(),
        "the indicator went with the last shell"
    );
}

#[test]
fn down_with_a_draft_or_in_shell_mode_never_opens_the_manager() {
    let mut app = App::new();
    app.bg_started("bash_1", "ping x.com", None, true, None);
    app.editor.input = TextArea::from_text("draft");
    app.on_key(key(KeyCode::Down));
    assert!(
        app.panels.background_view.is_none() && !app.background_focused(),
        "a draft keeps ↓ for the cursor"
    );
    app.editor.input.clear();
    app.on_key(key(KeyCode::Char('!')));
    app.on_key(key(KeyCode::Down));
    assert!(
        app.panels.background_view.is_none() && !app.background_focused(),
        "shell mode keeps ↓ too"
    );
}

#[test]
fn a_details_view_falls_back_to_the_list_when_its_shell_exits() {
    let mut app = app_with_shells(&["a", "b"]);
    app.open_background_view();
    app.on_key(key(KeyCode::Enter)); // bash_1 的详情
    app.bg_exited("bash_1", Some(0), false);
    assert_eq!(
        app.panels.background_view,
        Some(BackgroundView::List { selected: 0 }),
        "the watched shell exited — back to the (re-clamped) list"
    );
    // ……最后一个 shell 退出则关闭条带：没有空列表可以回退。
    app.bg_exited("bash_2", Some(0), false);
    assert!(app.panels.background_view.is_none());
}

// ===== Ctrl+B =====

#[test]
fn ctrl_b_moves_only_a_running_command_to_the_background() {
    let mut app = App::new();
    assert_eq!(app.on_key(ctrl('b')), Action::None, "idle: nothing to move");
    // 运行中的模型 bash 调用可以挪。
    app.begin_stream();
    app.start_tool("Bash", "ping x.com", None);
    assert!(app.can_move_to_background());
    assert_eq!(app.on_key(ctrl('b')), Action::MoveToBackground);
    app.end_tool("done", true);
    // 运行中的非命令工具不行。
    app.start_tool("Read", "src/main.rs", None);
    assert!(!app.can_move_to_background());
    assert_eq!(app.on_key(ctrl('b')), Action::None);
}

#[test]
fn ctrl_b_ends_a_session_calls_wait_too() {
    // 等自己会话的 `bash_session` 调用轮询同一个闩锁：等待结束，会话继续
    // 运行（docs/tools/interactive-shell.md）。
    let mut app = App::new();
    app.begin_stream();
    app.start_tool("BashSession", "b7x2k9m1q", None);
    assert!(app.can_move_to_background());
    assert_eq!(app.on_key(ctrl('b')), Action::MoveToBackground);
}

#[test]
fn ctrl_b_ends_an_agentoutput_wait_too() {
    // 等待中的 `agentoutput` 轮询同一个闩锁：等待结束，智能体继续
    // （docs/agents/agent-tools.md）。它的兄弟工具立刻返回，因此没有等待
    // 可供这个键结束。
    let mut app = App::new();
    app.begin_stream();
    app.start_tool("AgentOutput", "Fetch profile", None);
    assert!(app.can_move_to_background());
    assert_eq!(app.on_key(ctrl('b')), Action::MoveToBackground);
    for name in ["AgentSend", "AgentKill", "AgentList"] {
        let mut app = App::new();
        app.begin_stream();
        app.start_tool(name, "Fetch profile", None);
        assert!(!app.can_move_to_background(), "{name}");
    }
}

#[test]
fn ctrl_b_moves_a_running_shell_turn_too() {
    let mut app = App::new();
    app.begin_shell("ping x.com");
    assert!(app.can_move_to_background());
    assert_eq!(app.on_key(ctrl('b')), Action::MoveToBackground);
}

#[test]
fn the_open_manager_band_suppresses_the_ctrl_b_hint_clock() {
    // 条带打开时拥有每个按键，Ctrl+B 在那里无用 —— 由这个时钟把关的延迟
    // `(ctrl+b to run in background)` 提示就不能替它打广告（权限询问的规则；
    // docs/tools/background.md）。运行中的单元格本身仍在条带上方可见，
    // 只是没有提示。
    let mut app = App::new();
    app.begin_stream();
    app.start_tool("Bash", "sleep 100", None);
    app.set_command_elapsed(Some(Duration::from_secs(5)));
    assert!(app.background_hint_elapsed().is_some());
    app.bg_started("bash_1", "sleep 200", None, true, None);
    app.open_background_view();
    assert_eq!(
        app.background_hint_elapsed(),
        None,
        "the band swallows Ctrl+B"
    );
    app.close_background_view();
    assert!(
        app.background_hint_elapsed().is_some(),
        "the hint clock returns when the band closes"
    );
}

#[test]
fn an_open_inline_picker_suppresses_the_ctrl_b_hint_clock() {
    // `/model`、`/login`、`/settings`、`/hooks`、`/skills` 选择器打开时同样
    // 独占所有按键（`on_key` 的分发），所以它们现在留在自己上方可见的
    // 运行中单元格，不能宣传一个会被吞掉的 Ctrl+B —— 条带的规则
    // （docs/tools/background.md）。所有替换输入框的选择器都该在这张名单里；
    // 最新两个正是让其变长的。
    let hint_clock_off = |open: fn(&mut App)| {
        let mut app = App::new();
        app.begin_stream();
        app.start_tool("Bash", "sleep 100", None);
        app.set_command_elapsed(Some(Duration::from_secs(5)));
        assert!(app.background_hint_elapsed().is_some());
        open(&mut app);
        assert_eq!(
            app.background_hint_elapsed(),
            None,
            "the picker swallows Ctrl+B"
        );
    };
    hint_clock_off(|app| app.open_model_picker("a"));
    hint_clock_off(|app| app.open_key_onboarding(Vec::new(), Vec::new(), "~/.zeroth/.env"));
    hint_clock_off(App::open_settings);
    hint_clock_off(|app| {
        app.open_hooks_menu(zeroth_model::hooks::HooksOverview::default(), None, true);
    });
    hint_clock_off(|app| {
        app.open_skills_menu(Vec::new(), Default::default(), true, Vec::new());
    });
}

#[test]
fn clear_conversation_wipes_the_background_state() {
    let mut app = app_with_shells(&["a"]);
    let completion = app.bg_exited("bash_1", Some(0), false).unwrap();
    app.bg_started("bash_2", "b", None, false, None);
    app.defer_bg_completion(completion, Some(1));
    // 按真实路径跑 /clear：敲出来（面板打开）再 Enter。
    feed(&mut app, "/clear");
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::Clear);
    assert!(app.background().is_empty());
    assert!(app.panels.background_view.is_none());
    assert!(app.take_pending_bg_completions().is_empty());
    assert!(
        !app.background_focused(),
        "no indicator left to light after the slate is wiped"
    );
}

#[test]
fn set_background_runtime_targets_one_shell() {
    let mut app = app_with_shells(&["a", "b"]);
    app.set_background_runtime("bash_2", Duration::from_secs(7));
    assert_eq!(app.background()[0].runtime, Duration::ZERO);
    assert_eq!(app.background()[1].runtime, Duration::from_secs(7));
    app.set_background_runtime("nope", Duration::from_secs(9)); // 不 panic
}

// ===== 管理器条带 =====

#[test]
fn the_manager_band_owns_every_key_while_open() {
    let mut app = app_with_shells(&["a"]);
    app.open_background_view();
    // 输入到不了输入框。
    app.on_key(key(KeyCode::Char('h')));
    assert!(app.editor.input.is_empty());
    // Enter 不提交 —— 它跳到详情页。
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::None);
    assert!(matches!(
        app.panels.background_view,
        Some(BackgroundView::Details { .. })
    ));
}

#[test]
fn down_steps_onto_the_shell_indicator_then_into_the_roster() {
    let mut app = App::new();
    app.bg_started("b1", "sleep 99", None, true, None);
    app.begin_stream();
    app.start_agent_group(false, &agent_specs(false));
    assert_eq!(app.on_key(key(KeyCode::Down)), Action::None);
    assert!(app.background_focused(), "shells first");
    assert_eq!(app.on_key(key(KeyCode::Down)), Action::None);
    assert!(!app.background_focused());
    assert_eq!(app.agent_selection(), Some(0), "then the roster's main row");
    assert_eq!(app.on_key(key(KeyCode::Down)), Action::None);
    assert_eq!(app.agent_selection(), Some(1));
    // 在选中的智能体上按 x 停止它。
    assert_eq!(
        app.on_key(key(KeyCode::Char('x'))),
        Action::StopAgent("a1".to_string())
    );
    // Esc 取消选择。
    assert_eq!(app.on_key(key(KeyCode::Esc)), Action::None);
    assert_eq!(app.agent_selection(), None);
}

#[test]
fn down_opens_the_roster_directly_without_shells() {
    let mut app = App::new();
    app.begin_stream();
    app.start_agent_group(false, &agent_specs(false));
    assert_eq!(app.on_key(key(KeyCode::Down)), Action::None);
    assert_eq!(app.agent_selection(), Some(0));
    // 从主行按 ↑ 退出选择。
    assert_eq!(app.on_key(key(KeyCode::Up)), Action::None);
    assert_eq!(app.agent_selection(), None);
}

#[test]
fn a_live_foreground_group_enables_ctrl_b() {
    let mut app = App::new();
    app.begin_stream();
    assert!(!app.can_move_to_background(), "nothing runs yet");
    app.start_agent_group(false, &agent_specs(false));
    assert!(
        app.can_move_to_background(),
        "a foreground group polls the latch"
    );
    app.finish_agent_group(
        false,
        &[
            AgentCallDone {
                id: "a1".into(),
                output: "r1".into(),
                ok: true,
            },
            AgentCallDone {
                id: "a2".into(),
                output: "r2".into(),
                ok: true,
            },
        ],
    );
    assert!(
        !app.can_move_to_background(),
        "resolved — nothing to hand over"
    );
    // 后台组从不提供交接（它已经在后台了）。
    app.start_agent_group(true, &agent_specs(true));
    assert!(!app.can_move_to_background());
}

#[test]
fn the_last_shell_exiting_closes_the_manager_band() {
    let mut app = app_with_shells(&["a", "b"]);
    app.open_background_view();
    app.bg_exited("bash_1", Some(0), false);
    assert!(
        app.panels.background_view.is_some(),
        "one shell still runs — the band stays open on the (re-clamped) list"
    );
    app.bg_exited("bash_2", Some(0), false);
    assert!(
        app.panels.background_view.is_none(),
        "nothing left to manage — the band closes and the composer returns"
    );
}

#[test]
fn the_details_page_of_the_last_shell_closes_the_band() {
    let mut app = app_with_shells(&["a"]);
    app.open_background_view();
    app.on_key(key(KeyCode::Enter)); // bash_1 的详情
    app.bg_exited("bash_1", None, true);
    assert!(
        app.panels.background_view.is_none(),
        "the only shell it was watching is gone — no empty list to fall back to"
    );
}

#[test]
fn the_command_clock_stays_readable_where_the_hint_gate_is_blanked() {
    // 一个注入时钟的两个读者：`background_hint_elapsed` 是 Ctrl+B 提示的
    // *闸门*，在按键被吞的地方清空（上文）；`command_elapsed` 回答
    // `set_command_elapsed` 设了什么 —— *显示*，运行中单元格的
    // `+N lines (Ns)` 页脚 —— 条带和每个选择器都让它在自己上方继续计数
    // （docs/ui/tool-streaming.md）。
    let mut app = App::new();
    app.begin_stream();
    app.start_tool("Bash", "sleep 100", None);
    assert_eq!(app.command_elapsed(), None, "no clock injected yet");
    app.set_command_elapsed(Some(Duration::from_secs(5)));
    assert_eq!(app.command_elapsed(), Some(Duration::from_secs(5)));
    app.bg_started("bash_1", "sleep 200", None, true, None);
    app.open_background_view();
    assert_eq!(
        app.background_hint_elapsed(),
        None,
        "the band swallows Ctrl+B"
    );
    assert_eq!(
        app.command_elapsed(),
        Some(Duration::from_secs(5)),
        "the display clock keeps counting under the band"
    );
    app.close_background_view();
    app.open_settings();
    assert_eq!(
        app.background_hint_elapsed(),
        None,
        "the picker swallows Ctrl+B"
    );
    assert_eq!(
        app.command_elapsed(),
        Some(Duration::from_secs(5)),
        "the display clock keeps counting under a picker"
    );
    app.set_command_elapsed(None);
    assert_eq!(app.command_elapsed(), None, "cleared with the command");
}
