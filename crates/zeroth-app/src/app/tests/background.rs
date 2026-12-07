//! 后台 shell 以及 ↓ 键调出的管理器条带；参考 `docs/tools/background.md`。

use super::*;

// ---------- 公共夹具 ----------

/// 一个还没有任何 shell、回合或条带的应用。
fn blank() -> App {
    App::new()
}

/// 生成一条完成通知，只填写会左右断言结果的字段。
fn completion_notice(code: Option<i32>, killed: bool, tail: &str) -> BackgroundNotice {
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

/// 模拟逐键输入。
fn type_into(app: &mut App, text: &str) {
    for ch in text.chars() {
        app.on_key(key(KeyCode::Char(ch)));
    }
}

/// 输入一行并按 Enter 送出。
fn enter_line(app: &mut App, text: &str) {
    type_into(app, text);
    app.on_key(key(KeyCode::Enter));
}

// ---------- `!` shell 模式（docs/input/shell-command.md） ----------

#[test]
fn a_leading_bang_yields_the_command_verbatim() {
    assert_eq!(shell_query("!ls -la"), Some("ls -la"));
    assert_eq!(
        shell_query("!"),
        Some(""),
        "a bare bang is empty shell mode"
    );
    assert_eq!(
        shell_query("! echo hi"),
        Some(" echo hi"),
        "padding survives"
    );
    assert_eq!(shell_query("!/usr/bin/env"), Some("/usr/bin/env"));
}

#[test]
fn a_query_without_the_leading_bang_is_ordinary_text() {
    for text in ["", "ls", "ask !ls", "/clear"] {
        assert_eq!(shell_query(text), None, "{text:?}");
    }
}

#[test]
fn esc_leaves_an_empty_shell_draft_before_it_quits() {
    let mut app = blank();
    type_into(&mut app, "!");
    assert_eq!(app.on_key(key(KeyCode::Esc)), Action::None);
    assert!(!app.shell_mode, "the first Esc only leaves the mode");
    // 此时已在模式外，第二次 Esc 才是退出程序。
    assert_eq!(app.on_key(key(KeyCode::Esc)), Action::Quit);
}

#[test]
fn a_question_mark_in_shell_mode_is_text_not_help() {
    let mut app = blank();
    type_into(&mut app, "!");
    type_into(&mut app, "?");
    assert!(!app.shortcuts_open, "`?` belongs to the command here");
    assert_eq!(app.editor.input.text(), "?");
}

#[test]
fn the_command_is_trimmed_before_it_runs() {
    let mut app = blank();
    type_into(&mut app, "!  ls -la  ");
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::RunShell("ls -la".to_string())
    );
}

#[test]
fn history_search_from_shell_mode_previews_plain_text_and_restores_it() {
    let mut app = blank();
    enter_line(&mut app, "git status");
    type_into(&mut app, "!pw");
    app.on_key(ctrl('r'));
    assert!(!app.shell_mode, "a preview shows raw text outside the mode");
    type_into(&mut app, "git");
    assert_eq!(app.editor.input.text(), "git status");
    app.on_key(key(KeyCode::Esc));
    assert!(app.shell_mode, "cancelling brings the shell draft back");
    assert_eq!(app.editor.input.text(), "pw");
}

#[test]
fn accepting_a_bang_entry_returns_to_shell_mode() {
    let mut app = blank();
    type_into(&mut app, "!echo hello");
    app.on_key(key(KeyCode::Enter));
    app.on_key(ctrl('r'));
    type_into(&mut app, "echo");
    app.on_key(key(KeyCode::Enter)); // 选中 "!echo hello"
    assert!(app.shell_mode, "a `!` entry re-enters the mode on accept");
    assert_eq!(app.editor.input.text(), "echo hello");
}

// ---------- shell 注册表 ----------

#[test]
fn a_started_shell_appears_in_the_footer_registry() {
    let mut app = blank();
    assert!(app.background().is_empty());
    app.bg_started("bash_1", "ping x.com", Some("Ping x".into()), true, None);
    assert_eq!(app.background().len(), 1);
    let entry = &app.background()[0];
    assert_eq!(entry.id, "bash_1");
    assert_eq!(entry.command, "ping x.com");
    assert_eq!(entry.description.as_deref(), Some("Ping x"));
    assert!(entry.from_model);
}

#[test]
fn output_accumulates_and_the_tail_is_capped_at_line_edges() {
    let mut app = app_with_shells(&["cmd"]);
    app.bg_output("bash_1", "hello\n");
    app.bg_output("bash_1", "world\n");
    assert_eq!(app.background()[0].output, "hello\nworld\n");

    // 一次灌入远大于上限的内容，检查截断从整行处开始。
    let block = "x".repeat(1024);
    for _ in 0..32 {
        app.bg_output("bash_1", &format!("{block}\n"));
    }
    let tail = &app.background()[0].output;
    assert!(
        tail.len() <= 16 * 1024,
        "tail exceeds its cap: {}",
        tail.len()
    );
    assert!(
        !tail.starts_with('x') || tail.split('\n').next().unwrap().len() == 1024,
        "truncation must not split a line"
    );
    // 不认识的 id 静默丢弃。
    app.bg_output("nope", "zzz");
}

#[test]
fn a_screen_frame_replaces_the_previous_frame_wholesale() {
    // 每个 TTY 帧都是整屏（docs/tools/interactive-shell.md），详情框应当显示
    // 终端当下的画面，所以新帧覆盖旧帧而不是往后追加。
    let mut app = app_with_shells(&["python3 -q"]);
    app.bg_screen("bash_1", "Python 3.11\n>>>");
    assert_eq!(app.background()[0].output, "Python 3.11\n>>>");
    app.bg_screen("bash_1", ">>> 1+1\n2\n>>>");
    assert_eq!(app.background()[0].output, ">>> 1+1\n2\n>>>");

    // 退出通知拍下最后这一帧作为尾巴。
    let done = app
        .bg_exited("bash_1", Some(0), false)
        .expect("shell exits");
    assert_eq!(done.output_tail, ">>> 1+1\n2\n>>>");
    app.bg_screen("nope", "zzz"); // 无此 id，不 panic
}

#[test]
fn exit_removes_the_shell_and_hands_back_a_completion() {
    let mut app = blank();
    app.bg_started("bash_1", "ping x.com", Some("Ping x".into()), true, None);
    app.bg_output("bash_1", "64 bytes\n");
    let done = app
        .bg_exited("bash_1", Some(0), false)
        .expect("shell exits");
    assert!(
        app.background().is_empty(),
        "the registry no longer lists it"
    );
    assert_eq!(done.id, "bash_1");
    assert_eq!(done.code, Some(0));
    assert!(!done.killed);
    assert!(done.from_model);
    assert_eq!(done.output_tail, "64 bytes");
    assert_eq!(done.display_description(), "Ping x");
    // 第二次退出（或 /clear 之后）返回 None。
    assert!(app.bg_exited("bash_1", Some(0), false).is_none());
}

// ---------- 完成通知 ----------

#[test]
fn the_notice_headline_covers_every_termination_kind() {
    let table = [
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
    for (code, killed, headline) in table {
        let note = completion_notice(code, killed, "");
        assert_eq!(note.headline(), headline);
        assert_eq!(note.ok(), code == Some(0) && !killed, "{headline}");
    }
}

#[test]
fn the_model_text_of_a_notice_carries_its_output_tail() {
    let note = completion_notice(Some(0), false, "line1\nline2");
    assert_eq!(
        note.context_text(),
        "[background] Background command \"Ping x\" completed (exit code 0).\n\
         Final output (tail):\nline1\nline2"
    );
    let quiet = BackgroundNotice {
        output_tail: String::new(),
        ..note
    };
    assert!(quiet.context_text().ends_with("(no output)"));
}

#[test]
fn a_shell_blocked_on_input_is_announced_but_keeps_running() {
    // 交互式会话停在提问上（docs/tools/bash-tools.md）时仍然活着：通知要
    // 指明是哪个会话，模型才答得出；注册表里也仍然保留它的一行。
    let mut app = blank();
    app.bg_started("b1", "npm create vite", Some("Scaffold".into()), true, None);
    app.bg_screen("b1", "Need to install create-vite. Ok to proceed? (y)");
    let asked = app.bg_waiting("b1").expect("the shell is still running");
    assert!(asked.waiting);
    assert!(asked.from_model);
    assert_eq!(app.background().len(), 1, "waiting is still running");
    assert_eq!(
        asked.context_text(),
        "[background] Background command \"Scaffold\" is waiting for input \
         (session b1).\nScreen (tail):\n\
         Need to install create-vite. Ok to proceed? (y)\n\
         Answer it with bashsend, or stop it with bashkill."
    );
    let recorded = app.record_background_notice(&asked);
    assert!(recorded.waiting);
    assert!(!recorded.ok());
    assert_eq!(
        recorded.headline(),
        "Background command \"Scaffold\" is waiting for input"
    );
    assert_eq!(recorded.context_text(), asked.context_text());
    assert!(app.bg_waiting("gone").is_none(), "unknown ids owe nothing");
}

#[test]
fn a_subagent_shell_keeps_its_launcher_through_every_stage() {
    // 来源信息要一路穿过启动 → 注册表 → 完成 → 通知：详情页据此说明这是
    // 谁的 shell，标题追加 `· from the {type} agent`，上下文也点名启动者
    // （docs/agents/agent-tool.md）。
    let mut app = blank();
    let launcher = zeroth_kernel::background::BgOrigin {
        agent_id: "a7k2m9x4q".into(),
        agent_type: "general-purpose".into(),
    };
    app.bg_started(
        "b1",
        "for i in $(seq 1 100); do echo $i; sleep 1; done",
        Some("Count 1-100".into()),
        true,
        Some(launcher.clone()),
    );
    assert_eq!(app.background()[0].origin.as_ref(), Some(&launcher));
    let done = app.bg_exited("b1", Some(0), false).expect("shell exits");
    assert_eq!(
        done.origin.as_ref(),
        Some(&launcher),
        "the completion carries the launcher for boundary routing"
    );
    let note = app.record_background_notice(&done);
    assert_eq!(note.origin.as_deref(), Some("general-purpose"));
    assert_eq!(
        note.headline(),
        "Background command \"Count 1-100\" completed (exit code 0) \
         · from the general-purpose agent"
    );
    assert!(
        note.context_text()
            .contains("(launched by the general-purpose agent)"),
        "{}",
        note.context_text()
    );
    assert_eq!(
        done.context_text(),
        note.context_text(),
        "board text and recorded text must agree"
    );
}

#[test]
fn the_board_and_history_spell_a_completion_the_same_way() {
    // Exited 分支先把完成的说明贴到注册表看板，让正在运行的智能体在下一轮
    // 注入（docs/tools/background.md）；随后收尾时又为同一次完成生成
    // BackgroundNotice。两处文本必须一致，否则模型先看到一种写法，之后从
    // 派生上下文里又看到另一种。
    let mut app = blank();
    app.bg_started(
        "bash_1",
        "python3 server.py",
        Some("Start the API".into()),
        true,
        None,
    );
    app.bg_output("bash_1", "listening on 8888\n");
    let done = app.bg_exited("bash_1", None, false).unwrap();
    let note = app.record_background_notice(&done);
    assert_eq!(done.context_text(), note.context_text());
    assert!(
        done.context_text().contains("was terminated by a signal"),
        "signal death is worded as terminated: {}",
        done.context_text()
    );
}

#[test]
fn recording_a_notice_appends_a_stamped_history_item() {
    let mut app = blank();
    app.set_clock(|| "01:02 PM".to_string());
    app.bg_started("bash_1", "ping x.com", None, true, None);
    let done = app.bg_exited("bash_1", Some(0), false).unwrap();
    let note = app.record_background_notice(&done);
    assert_eq!(
        note.description, "ping x.com",
        "an unnamed shell falls back to its command"
    );
    assert_eq!(note.timestamp, "01:02 PM");
    assert_eq!(
        app.conversation.history.last(),
        Some(&HistoryItem::Background(note)),
        "the notice is history: it repaints and feeds the context"
    );
}

// ---------- 延迟投递 ----------

#[test]
fn held_completions_drain_in_arrival_order() {
    let mut app = app_with_shells(&["a", "b"]);
    let first = app.bg_exited("bash_1", Some(0), false).unwrap();
    let second = app.bg_exited("bash_2", Some(1), false).unwrap();
    app.defer_bg_completion(first.clone(), Some(1));
    // 子代理的 shell 没有看板编号：它的通知进入 agent 自己的队列。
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
    assert!(
        app.take_pending_bg_completions().is_empty(),
        "the queue only drains once"
    );
}

#[test]
fn a_delivered_completion_is_selected_by_board_number() {
    // 智能体读走了其中一条（`StreamEvent::NoticeDelivered`）：正好那条就地
    // 落定，也就是模型能看见它的地方；其余继续等自己的编号或回合结束
    // （docs/tools/background.md）。
    let mut app = app_with_shells(&["a", "b"]);
    let first = app.bg_exited("bash_1", Some(0), false).unwrap();
    let second = app.bg_exited("bash_2", Some(1), false).unwrap();
    app.defer_bg_completion(first.clone(), Some(4));
    app.defer_bg_completion(second.clone(), Some(5));
    assert_eq!(app.take_delivered_bg_completion(5), Some(second));
    assert_eq!(app.take_delivered_bg_completion(5), None, "only once");
    assert_eq!(app.take_delivered_bg_completion(9), None, "not our number");
    assert_eq!(
        app.take_pending_bg_completions(),
        vec![Held {
            seq: Some(4),
            notice: first
        }],
        "the other completion keeps waiting"
    );
}

#[test]
fn an_agent_notice_is_also_selected_by_board_number() {
    let mut app = blank();
    let agent_note = |id: &str| AgentNotice {
        id: id.to_string(),
        description: format!("task {id}"),
        status: AgentStatus::Done,
        secs: 3,
        result: "done".to_string(),
        timestamp: String::new(),
        user_messages: Vec::new(),
        resumed: false,
    };
    app.defer_agent_notice(agent_note("a1"), Some(2));
    app.defer_agent_notice(agent_note("a2"), Some(3));
    assert_eq!(app.take_delivered_agent_notice(2), Some(agent_note("a1")));
    assert_eq!(app.take_delivered_agent_notice(2), None, "only once");
    assert!(app.has_pending_agent_notices(), "a2 is still held");
    assert_eq!(
        app.take_pending_agent_notices(),
        vec![Held {
            seq: Some(3),
            notice: agent_note("a2")
        }]
    );
}

// ---------- ↓ 与页脚指示 ----------

#[test]
fn down_only_reaches_the_manager_while_shells_run() {
    let mut app = blank();
    // 没有 shell 时 ↓ 保持原有含义（这里只是移动光标）。
    app.on_key(key(KeyCode::Down));
    assert!(!app.background_focused());
    assert!(app.panels.background_view.is_none());

    app.bg_started("bash_1", "ping x.com", None, true, None);
    // 第一次 ↓ 点亮页脚，Enter 才打开条带。
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Enter));
    assert_eq!(
        app.panels.background_view,
        Some(BackgroundView::List { selected: 0 })
    );

    // 最后一个 shell 退出后页脚计数消失，↓ 也就没有可点亮之处。
    app.close_background_view();
    app.bg_exited("bash_1", Some(0), false);
    app.on_key(key(KeyCode::Down));
    assert!(!app.background_focused());
    assert!(
        app.panels.background_view.is_none(),
        "no footer indicator, no way into the manager"
    );
}

#[test]
fn down_lights_the_footer_indicator_before_opening_anything() {
    let mut app = app_with_shells(&["a"]);
    app.on_key(key(KeyCode::Down));
    assert!(app.background_focused(), "↓ lights the footer count first");
    assert!(
        app.panels.background_view.is_none(),
        "…and no band until Enter"
    );
    // 再按 ↓ 仍停在这个指示上。
    app.on_key(key(KeyCode::Down));
    assert!(app.background_focused());
    assert!(app.panels.background_view.is_none());
    // Enter 打开条带并熄灭高亮。
    app.on_key(key(KeyCode::Enter));
    assert_eq!(
        app.panels.background_view,
        Some(BackgroundView::List { selected: 0 })
    );
    assert!(
        !app.background_focused(),
        "the band takes over the highlight"
    );
}

#[test]
fn overlay_globals_clear_the_shell_highlight_in_passing() {
    // Ctrl+O 与 Ctrl+D 在输入框之前分发，所以经过时必须熄灭高亮；否则从
    // 覆盖层回来会看到一个残留的亮点（页脚在覆盖层下不可见），它的 Enter
    // 还会打开条带。这个断言也固定了分发顺序。
    for global in [ctrl('o'), ctrl('d')] {
        let mut app = app_with_shells(&["a"]);
        app.on_key(key(KeyCode::Down));
        assert!(app.background_focused(), "precondition: lit");
        app.on_key(global);
        assert!(
            !app.background_focused(),
            "{global:?} left a stale highlight behind"
        );
        assert_ne!(app.nav.view, View::Conversation, "…and the overlay opened");
    }
}

#[test]
fn any_other_key_dismisses_the_highlight_and_still_acts() {
    let mut app = app_with_shells(&["a"]);
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Char('h')));
    assert!(!app.background_focused(), "typing dismisses the highlight");
    assert_eq!(app.editor.input.text(), "h", "…and the character lands");
}

#[test]
fn the_last_exit_clears_the_highlight() {
    let mut app = app_with_shells(&["a", "b"]);
    app.on_key(key(KeyCode::Down));
    app.bg_exited("bash_1", Some(0), false);
    assert!(
        app.background_focused(),
        "one shell remains, so does the light"
    );
    app.bg_exited("bash_2", Some(0), false);
    assert!(
        !app.background_focused(),
        "the light left with the last shell"
    );
}

#[test]
fn a_draft_or_shell_mode_keeps_down_for_itself() {
    let mut app = blank();
    app.bg_started("bash_1", "ping x.com", None, true, None);
    app.editor.input = TextArea::from_text("draft");
    app.on_key(key(KeyCode::Down));
    assert!(
        app.panels.background_view.is_none() && !app.background_focused(),
        "a draft keeps ↓ for caret movement"
    );
    app.editor.input.clear();
    app.on_key(key(KeyCode::Char('!')));
    app.on_key(key(KeyCode::Down));
    assert!(
        app.panels.background_view.is_none() && !app.background_focused(),
        "shell mode also owns ↓"
    );
}

#[test]
fn a_details_page_falls_back_when_its_shell_exits() {
    let mut app = app_with_shells(&["a", "b"]);
    app.open_background_view();
    app.on_key(key(KeyCode::Enter)); // 进入 bash_1 详情
    app.bg_exited("bash_1", Some(0), false);
    assert_eq!(
        app.panels.background_view,
        Some(BackgroundView::List { selected: 0 }),
        "the watched shell is gone; the re-clamped list takes over"
    );
    // 最后一个 shell 也退出时没有列表可回：条带关闭。
    app.bg_exited("bash_2", Some(0), false);
    assert!(app.panels.background_view.is_none());
}

// ---------- Ctrl+B ----------

#[test]
fn ctrl_b_only_moves_a_running_command() {
    let mut app = blank();
    assert_eq!(app.on_key(ctrl('b')), Action::None, "idle: nothing to move");

    app.begin_stream();
    app.start_tool("Bash", "ping x.com", None);
    assert!(app.can_move_to_background());
    assert_eq!(app.on_key(ctrl('b')), Action::MoveToBackground);
    app.end_tool("done", true);

    // 非命令类的运行中工具不行。
    app.start_tool("Read", "src/main.rs", None);
    assert!(!app.can_move_to_background());
    assert_eq!(app.on_key(ctrl('b')), Action::None);
}

#[test]
fn ctrl_b_also_releases_a_session_wait() {
    // 等待自身会话的 `bash_session` 轮询同一个闩锁：等待结束，会话继续运行
    // （docs/tools/interactive-shell.md）。
    let mut app = blank();
    app.begin_stream();
    app.start_tool("BashSession", "b7x2k9m1q", None);
    assert!(app.can_move_to_background());
    assert_eq!(app.on_key(ctrl('b')), Action::MoveToBackground);
}

#[test]
fn ctrl_b_releases_agentoutput_but_not_its_siblings() {
    // 等待中的 `agentoutput` 也轮询这个闩锁（docs/agents/agent-tools.md）；
    // 它的兄弟工具立刻返回，因此没有等待可供结束。
    let mut app = blank();
    app.begin_stream();
    app.start_tool("AgentOutput", "Fetch profile", None);
    assert!(app.can_move_to_background());
    assert_eq!(app.on_key(ctrl('b')), Action::MoveToBackground);
    for name in ["AgentSend", "AgentKill", "AgentList"] {
        let mut app = blank();
        app.begin_stream();
        app.start_tool(name, "Fetch profile", None);
        assert!(!app.can_move_to_background(), "{name}");
    }
}

#[test]
fn ctrl_b_moves_a_running_shell_turn() {
    let mut app = blank();
    app.begin_shell("ping x.com");
    assert!(app.can_move_to_background());
    assert_eq!(app.on_key(ctrl('b')), Action::MoveToBackground);
}

#[test]
fn the_open_band_silences_the_ctrl_b_hint_clock() {
    // 条带打开时吃掉所有按键，Ctrl+B 在那里无效；由这个时钟控制的延迟提示
    // `(ctrl+b to run in background)` 就不该再宣传它（与权限询问同一规则；
    // docs/tools/background.md）。运行中的单元格仍显示在条带上方，只是没有
    // 提示。
    let mut app = blank();
    app.begin_stream();
    app.start_tool("Bash", "sleep 100", None);
    app.set_command_elapsed(Some(Duration::from_secs(5)));
    assert!(app.background_hint_elapsed().is_some());
    app.bg_started("bash_1", "sleep 200", None, true, None);
    app.open_background_view();
    assert_eq!(app.background_hint_elapsed(), None, "the band eats Ctrl+B");
    app.close_background_view();
    assert!(
        app.background_hint_elapsed().is_some(),
        "closing the band restores the hint clock"
    );
}

#[test]
fn every_inline_picker_also_silences_the_hint_clock() {
    // `/model`、`/login`、`/settings`、`/hooks`、`/skills` 打开时同样独占
    // `on_key` 的分发。它们上方仍有运行中的单元格，但不能宣传一个会被吞掉
    // 的 Ctrl+B（条带的规则，docs/tools/background.md）。替换输入框的每个
    // 选择器都应在此名单中。
    let clock_hidden = |open: fn(&mut App)| {
        let mut app = blank();
        app.begin_stream();
        app.start_tool("Bash", "sleep 100", None);
        app.set_command_elapsed(Some(Duration::from_secs(5)));
        assert!(app.background_hint_elapsed().is_some());
        open(&mut app);
        assert_eq!(
            app.background_hint_elapsed(),
            None,
            "an open picker swallows Ctrl+B"
        );
    };
    clock_hidden(|app| app.open_model_picker("a"));
    clock_hidden(|app| app.open_key_onboarding(Vec::new(), Vec::new(), "~/.zeroth/.env"));
    clock_hidden(App::open_settings);
    clock_hidden(|app| {
        app.open_hooks_menu(zeroth_model::hooks::HooksOverview::default(), None, true);
    });
    clock_hidden(|app| {
        app.open_skills_menu(Vec::new(), Default::default(), true, Vec::new());
    });
}

#[test]
fn clearing_the_conversation_also_wipes_background_state() {
    let mut app = app_with_shells(&["a"]);
    let done = app.bg_exited("bash_1", Some(0), false).unwrap();
    app.bg_started("bash_2", "b", None, false, None);
    app.defer_bg_completion(done, Some(1));
    // 走真实路径执行 /clear：输入命令（面板会打开）再按 Enter。
    type_into(&mut app, "/clear");
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::Clear);
    assert!(app.background().is_empty());
    assert!(app.panels.background_view.is_none());
    assert!(app.take_pending_bg_completions().is_empty());
    assert!(
        !app.background_focused(),
        "no indicator is left to light after the wipe"
    );
}

#[test]
fn setting_a_runtime_hits_exactly_one_shell() {
    let mut app = app_with_shells(&["a", "b"]);
    app.set_background_runtime("bash_2", Duration::from_secs(7));
    assert_eq!(app.background()[0].runtime, Duration::ZERO);
    assert_eq!(app.background()[1].runtime, Duration::from_secs(7));
    app.set_background_runtime("nope", Duration::from_secs(9)); // 不 panic
}

// ---------- 管理器条带 ----------

#[test]
fn the_band_consumes_every_key_while_open() {
    let mut app = app_with_shells(&["a"]);
    app.open_background_view();
    // 字符进不了输入框。
    app.on_key(key(KeyCode::Char('h')));
    assert!(app.editor.input.is_empty());
    // Enter 不提交，而是进入详情页。
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::None);
    assert!(matches!(
        app.panels.background_view,
        Some(BackgroundView::Details { .. })
    ));
}

#[test]
fn down_walks_from_the_shell_light_into_the_agent_roster() {
    let mut app = blank();
    app.bg_started("b1", "sleep 99", None, true, None);
    app.begin_stream();
    app.start_agent_group(false, &agent_specs(false));
    assert_eq!(app.on_key(key(KeyCode::Down)), Action::None);
    assert!(app.background_focused(), "shells come first");
    assert_eq!(app.on_key(key(KeyCode::Down)), Action::None);
    assert!(!app.background_focused());
    assert_eq!(app.agent_selection(), Some(0), "then the roster's main row");
    assert_eq!(app.on_key(key(KeyCode::Down)), Action::None);
    assert_eq!(app.agent_selection(), Some(1));
    // x 停掉选中的智能体。
    assert_eq!(
        app.on_key(key(KeyCode::Char('x'))),
        Action::StopAgent("a1".to_string())
    );
    // Esc 取消选择。
    assert_eq!(app.on_key(key(KeyCode::Esc)), Action::None);
    assert_eq!(app.agent_selection(), None);
}

#[test]
fn without_shells_down_enters_the_roster_directly() {
    let mut app = blank();
    app.begin_stream();
    app.start_agent_group(false, &agent_specs(false));
    assert_eq!(app.on_key(key(KeyCode::Down)), Action::None);
    assert_eq!(app.agent_selection(), Some(0));
    // 在主行按 ↑ 取消选择。
    assert_eq!(app.on_key(key(KeyCode::Up)), Action::None);
    assert_eq!(app.agent_selection(), None);
}

#[test]
fn a_foreground_group_opts_into_ctrl_b() {
    let mut app = blank();
    app.begin_stream();
    assert!(!app.can_move_to_background(), "nothing is running yet");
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
        "settled: nothing left to hand over"
    );
    // 后台组本来就在后台，不提供交接。
    app.start_agent_group(true, &agent_specs(true));
    assert!(!app.can_move_to_background());
}

#[test]
fn the_band_stays_open_until_the_last_shell_is_gone() {
    let mut app = app_with_shells(&["a", "b"]);
    app.open_background_view();
    app.bg_exited("bash_1", Some(0), false);
    assert!(
        app.panels.background_view.is_some(),
        "one shell remains; the band shows the re-clamped list"
    );
    app.bg_exited("bash_2", Some(0), false);
    assert!(
        app.panels.background_view.is_none(),
        "nothing left to manage; the composer returns"
    );
}

#[test]
fn the_last_shells_details_page_closes_the_band() {
    let mut app = app_with_shells(&["a"]);
    app.open_background_view();
    app.on_key(key(KeyCode::Enter)); // 进入 bash_1 详情
    app.bg_exited("bash_1", None, true);
    assert!(
        app.panels.background_view.is_none(),
        "the only shell it watched vanished; no empty list to fall back to"
    );
}

#[test]
fn the_display_clock_keeps_running_where_the_hint_gate_is_blank() {
    // 同一个注入时钟有两个读者：`background_hint_elapsed` 是 Ctrl+B 提示的
    // 闸门，按键会被吞的地方它清空；`command_elapsed` 则是 `set_command_elapsed`
    // 设定的显示值，用于运行中单元格的 `+N lines (Ns)` 页脚。条带和选择器
    // 都让它在上方继续走（docs/ui/tool-streaming.md）。
    let mut app = blank();
    app.begin_stream();
    app.start_tool("Bash", "sleep 100", None);
    assert_eq!(app.command_elapsed(), None, "no clock injected yet");
    app.set_command_elapsed(Some(Duration::from_secs(5)));
    assert_eq!(app.command_elapsed(), Some(Duration::from_secs(5)));

    app.bg_started("bash_1", "sleep 200", None, true, None);
    app.open_background_view();
    assert_eq!(app.background_hint_elapsed(), None, "the band eats Ctrl+B");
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
        "the picker eats Ctrl+B"
    );
    assert_eq!(
        app.command_elapsed(),
        Some(Duration::from_secs(5)),
        "the display clock keeps counting under a picker"
    );
    app.set_command_elapsed(None);
    assert_eq!(app.command_elapsed(), None, "cleared with the command");
}
