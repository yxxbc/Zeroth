//! 行内工具权限提示框（`docs/state/permissions.md`）：打开时暂存
//! 输入区、按键表、修订栏与队列。

use super::*;
use zeroth_kernel::permission::{
    PermissionDecision, PermissionKind, PermissionMode, PermissionRequest,
};

fn request(id: &str, kind: PermissionKind, target: &str) -> PermissionRequest {
    PermissionRequest {
        call_id: None,
        id: id.to_string(),
        kind,
        target: target.to_string(),
        body: String::new(),
        detail: None,
        agent: None,
        agent_id: None,
    }
}

fn write_request(id: &str) -> PermissionRequest {
    request(id, PermissionKind::Write, "hello.py")
}

fn bash_request(id: &str) -> PermissionRequest {
    request(id, PermissionKind::Bash, "python3 script.py")
}

/// 逐键把 `text` 敲进应用（走真实输入区路径）。
fn type_text(app: &mut App, text: &str) {
    for c in text.chars() {
        app.on_key(key(KeyCode::Char(c)));
    }
}

/// 权限请求取代输入区，决定之后原草稿归还。
#[test]
fn a_request_replaces_the_composer_and_gives_the_draft_back_afterwards() {
    // 暂存的意义正在于此：一句话说到一半时落下的提示框，不能
    // 吃掉用户正在打的内容。
    let mut app = App::new();
    type_text(&mut app, "half a thought");
    app.open_permission(write_request("p1"));
    assert!(app.permission().is_some());
    assert_eq!(
        app.editor.input.text(),
        "",
        "the composer is cleared for the prompt"
    );
    app.on_key(key(KeyCode::Char('1')));
    assert!(app.permission().is_none());
    assert_eq!(
        app.editor.input.text(),
        "half a thought",
        "the draft came back"
    );
    assert_eq!(app.editor.input.cursor(), "half a thought".len());
}

/// shell 模式的草稿归还时仍回到 shell 模式。
#[test]
fn a_shell_mode_draft_comes_back_in_shell_mode() {
    let mut app = App::new();
    type_text(&mut app, "!ls -la");
    assert!(app.shell_mode, "the `!` was absorbed");
    app.open_permission(bash_request("p1"));
    assert!(!app.shell_mode, "the prompt is not a shell composer");
    app.on_key(key(KeyCode::Char('3')));
    assert!(app.shell_mode, "the mode came back with the draft");
    assert_eq!(app.editor.input.text(), "ls -la");
}

/// 提示框打开期间独占所有按键。
#[test]
fn the_prompt_owns_every_key_while_it_is_open() {
    let mut app = App::new();
    app.open_permission(write_request("p1"));
    // 不是快捷键的可打印键既不打字，也不关闭提示框。
    app.on_key(key(KeyCode::Char('z')));
    assert!(app.permission().is_some());
    assert_eq!(app.editor.input.text(), "");
    // ……命令面板也不能在它底下被打开。
    app.on_key(key(KeyCode::Char('/')));
    assert!(app.command_menu.is_none());
}

/// 方向键移动选项，并在两端回绕。
#[test]
fn the_arrows_move_the_selection_and_wrap_at_the_ends() {
    let mut app = App::new();
    app.open_permission(write_request("p1"));
    assert_eq!(app.permission().unwrap().selected, 0, "Yes is preselected");
    app.on_key(key(KeyCode::Up));
    assert_eq!(
        app.permission().unwrap().selected,
        2,
        "Up from the top wraps to No"
    );
    app.on_key(key(KeyCode::Down));
    assert_eq!(
        app.permission().unwrap().selected,
        0,
        "Down from the bottom wraps back to Yes"
    );
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Down));
    assert_eq!(app.permission().unwrap().selected, 2);
}

/// 回车解决当前高亮的选项。
#[test]
fn enter_resolves_the_highlighted_option() {
    let mut app = App::new();
    app.open_permission(write_request("p1"));
    app.on_key(key(KeyCode::Down));
    let action = app.on_key(key(KeyCode::Enter));
    assert_eq!(
        action,
        Action::ResolvePermission {
            request: write_request("p1"),
            decision: PermissionDecision::ApproveAlways,
        }
    );
    assert!(app.permission().is_none(), "resolving closes the prompt");
}

/// 数字键直接选定某个选项。
#[test]
fn the_number_keys_pick_an_option_directly() {
    for (ch, expected) in [
        ('1', PermissionDecision::Approve),
        ('2', PermissionDecision::ApproveAlways),
        ('3', PermissionDecision::Deny(None)),
    ] {
        let mut app = App::new();
        app.open_permission(write_request("p1"));
        let action = app.on_key(key(KeyCode::Char(ch)));
        assert_eq!(
            action,
            Action::ResolvePermission {
                request: write_request("p1"),
                decision: expected,
            },
            "key {ch}"
        );
    }
}

/// 单独的 a 不再等于“批准”。
#[test]
fn a_bare_a_no_longer_answers_the_prompt() {
    // 旧的 `a` 快捷键随 `(a)` 提示一起消失：选项靠
    // 数字或 ↑/↓ + 回车选择（Claude Code 的形状）——裸字母离一次手滑
    // 就能变成常设批准。
    let mut app = App::new();
    app.open_permission(bash_request("p1"));
    assert_eq!(app.on_key(key(KeyCode::Char('a'))), Action::None);
    assert!(app.permission().is_some(), "the prompt is still open");
}

/// 文件提示上的 Shift+Tab 是“记住”选项。
#[test]
fn shift_tab_on_a_file_prompt_is_the_remember_option() {
    // 写/编辑提示上的选项 2 *就是*切换到编辑模式，而
    // Shift+Tab 是模式切换键——在文件提示里它选中那个
    // 选项（标签上写着：`… during this session (shift+tab)`）。
    let mut app = App::new();
    app.set_permission_mode(Some(PermissionMode::Manual));
    app.open_permission(write_request("p1"));
    let action = app.on_key(backtab());
    assert_eq!(
        action,
        Action::ResolvePermission {
            request: write_request("p1"),
            decision: PermissionDecision::ApproveAlways,
        }
    );
    assert!(app.permission().is_none(), "the prompt is answered");
}

/// bash 提示上的 Shift+Tab 切换模式并继续询问。
#[test]
fn shift_tab_on_a_bash_prompt_toggles_the_mode_and_keeps_asking() {
    // 该模式从不覆盖命令，所以提示框保持打开——Shift+Tab
    // 只翻转姿态（循环把它同步到闸门，并扫掉新模式
    // 覆盖的排队文件请求）。两种写法都绑定：
    // 旧式 BackTab 与 kitty 协议的 Tab+SHIFT。
    let mut app = App::new();
    app.set_permission_mode(Some(PermissionMode::Manual));
    app.open_permission(bash_request("p1"));
    let action = app.on_key(backtab());
    assert_eq!(action, Action::SetPermissionMode(PermissionMode::Edit));
    assert_eq!(app.permission_mode(), Some(PermissionMode::Edit));
    assert!(app.permission().is_some(), "the command still asks");
    let action = app.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::SHIFT));
    assert_eq!(action, Action::SetPermissionMode(PermissionMode::Auto));
    assert!(
        app.permission().is_some(),
        "still asking — Tab+SHIFT never amends"
    );
}

/// 从输入区按 Shift+Tab 循环权限模式。
#[test]
fn shift_tab_cycles_the_permission_mode_from_the_composer() {
    // manual → edit → auto → master → manual，每按一次走一步——循环
    // 逐个持久化并显示提示；底栏右缘的模式跟随
    // 该字段。（旧绑定 Ctrl+A 现在是文本区的行首键。）
    let mut app = App::new();
    app.set_permission_mode(Some(PermissionMode::Manual));
    for expected in [
        PermissionMode::Edit,
        PermissionMode::Auto,
        PermissionMode::Master,
        PermissionMode::Manual,
    ] {
        let action = app.on_key(backtab());
        assert_eq!(action, Action::SetPermissionMode(expected));
        assert_eq!(app.permission_mode(), Some(expected));
    }
}

/// 权限被禁用时 Shift+Tab 只作解释，不切换。
#[test]
fn shift_tab_with_permissions_disabled_explains_instead() {
    // ZEROTH_PERMISSIONS=0 → 没有闸门，没人会问，也无模式可
    // 切换。静默无操作会像坏键；提示会说明原因
    // （非推理模型上 cycle_thinking 的同款做法）。
    let mut app = App::new();
    assert_eq!(app.permission_mode(), None);
    assert_eq!(
        app.on_key(backtab()),
        Action::Toast("Tool permissions are disabled".to_string())
    );
}

/// Esc 取消整个回合，而不只是这次调用。
#[test]
fn esc_cancels_the_whole_turn_not_just_the_call() {
    // Esc 是普通中断（docs/input/interrupt.md）；被放弃的请求
    // 由边界在闸门上释放，工具线程不会一直停着。
    let mut app = App::new();
    type_text(&mut app, "draft");
    app.open_permission(write_request("p1"));
    assert_eq!(app.on_key(key(KeyCode::Esc)), Action::Interrupt);
    assert!(app.permission().is_none());
    assert_eq!(
        app.editor.input.text(),
        "draft",
        "the draft still comes back"
    );
    assert_eq!(app.take_abandoned_permissions(), vec!["p1".to_string()]);
    assert!(app.take_abandoned_permissions().is_empty(), "drained");
}

/// 丢弃队列会释放每个等待中的线程。
#[test]
fn a_discarded_queue_releases_every_waiting_thread() {
    let mut app = App::new();
    app.open_permission(write_request("p1"));
    app.open_permission(bash_request("p2"));
    app.clear_conversation();
    let mut ids = app.take_abandoned_permissions();
    ids.sort();
    assert_eq!(ids, vec!["p1".to_string(), "p2".to_string()]);
}

/// Ctrl+E 请求解释，但只对命令类调用。
#[test]
fn ctrl_e_asks_for_an_explanation_but_only_for_a_command() {
    let mut app = App::new();
    app.open_permission(bash_request("p1"));
    let action = app.on_key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL));
    assert_eq!(
        action,
        Action::ResolvePermission {
            request: bash_request("p1"),
            decision: PermissionDecision::Explain,
        }
    );
    // 文件提示没有这条提示，所以该键在那里无效。
    let mut app = App::new();
    app.open_permission(write_request("p2"));
    let action = app.on_key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL));
    assert_eq!(action, Action::None);
    assert!(app.permission().is_some());
}

/// Tab 打开空的修订栏，输入反馈后按拒绝。
#[test]
fn tab_opens_an_empty_amend_field_that_rejects_with_the_typed_feedback() {
    let mut app = App::new();
    type_text(&mut app, "the draft");
    app.open_permission(write_request("p1"));
    app.on_key(key(KeyCode::Tab));
    assert!(app.permission().unwrap().amend, "the composer is back");
    assert_eq!(app.editor.input.text(), "", "…and starts empty");
    type_text(&mut app, "use pathlib instead");
    assert_eq!(app.editor.input.text(), "use pathlib instead");
    let action = app.on_key(key(KeyCode::Enter));
    assert_eq!(
        action,
        Action::ResolvePermission {
            request: write_request("p1"),
            decision: PermissionDecision::Deny(Some("use pathlib instead".to_string())),
        }
    );
    assert_eq!(
        app.editor.input.text(),
        "the draft",
        "the draft still came back"
    );
}

/// 修订栏沿用终端编辑快捷键。
#[test]
fn the_amend_field_takes_the_terminal_editing_shortcuts() {
    // edit_amend 也带 readline 键组（与 ask 模态框的输入框
    // 共享——docs/input/textarea.md）：Ctrl+A/E 跳行首尾，Alt+B 步进一个
    // 词，Ctrl+W/U 按占位符原子地删除。
    let mut app = App::new();
    app.open_permission(write_request("p1"));
    app.on_key(key(KeyCode::Tab));
    type_text(&mut app, "use foo bar");
    app.on_key(ctrl('a'));
    assert_eq!(app.editor.input.cursor(), 0, "ctrl+a = line start");
    app.on_key(ctrl('e'));
    assert_eq!(app.editor.input.cursor(), 11, "ctrl+e = line end");
    app.on_key(alt(KeyCode::Char('b')));
    assert_eq!(app.editor.input.cursor(), 8, "alt+b = start of \"bar\"");
    app.on_key(ctrl('e'));
    app.on_key(ctrl('w'));
    assert_eq!(app.editor.input.text(), "use foo ", "ctrl+w killed \"bar\"");
    app.on_key(ctrl('u'));
    assert_eq!(
        app.editor.input.text(),
        "",
        "ctrl+u killed to the line start"
    );
}

/// 修订栏里按 Esc 回到选项。
#[test]
fn esc_in_the_amend_field_goes_back_to_the_options() {
    let mut app = App::new();
    app.open_permission(write_request("p1"));
    app.on_key(key(KeyCode::Tab));
    type_text(&mut app, "wait");
    let action = app.on_key(key(KeyCode::Esc));
    assert_eq!(action, Action::None, "Esc backs out, it does not abort");
    let prompt = app.permission().expect("still open");
    assert!(!prompt.amend);
    assert_eq!(
        app.editor.input.text(),
        "",
        "the abandoned feedback is dropped"
    );
}

/// 空的修订栏按拒绝，且不带反馈。
#[test]
fn an_empty_amend_field_rejects_with_no_feedback() {
    let mut app = App::new();
    app.open_permission(write_request("p1"));
    app.on_key(key(KeyCode::Tab));
    let action = app.on_key(key(KeyCode::Enter));
    assert_eq!(
        action,
        Action::ResolvePermission {
            request: write_request("p1"),
            decision: PermissionDecision::Deny(None),
        }
    );
}

/// 第二个请求排队，等第一个解决后打开。
#[test]
fn a_second_request_queues_and_opens_when_the_first_resolves() {
    // 两个 agent 可能同时提问；第二个线程就地继续阻塞。
    let mut app = App::new();
    type_text(&mut app, "draft");
    app.open_permission(write_request("p1"));
    app.open_permission(bash_request("p2"));
    assert_eq!(app.permission().unwrap().request.id, "p1");
    app.on_key(key(KeyCode::Char('1')));
    assert_eq!(
        app.permission().expect("the queued one opened").request.id,
        "p2"
    );
    assert_eq!(app.editor.input.text(), "", "still the prompt's composer");
    app.on_key(key(KeyCode::Char('1')));
    assert!(app.permission().is_none());
    assert_eq!(app.editor.input.text(), "draft", "the draft survives both");
}

/// 清空对话会丢弃提示框及其队列。
#[test]
fn clearing_the_conversation_drops_the_prompt_and_its_queue() {
    let mut app = App::new();
    app.open_permission(write_request("p1"));
    app.open_permission(bash_request("p2"));
    app.clear_conversation();
    assert!(app.permission().is_none());
    assert!(app.pending_permissions().is_empty());
}

/// 决策中途 Ctrl+C 执行取消，而不是退出。
#[test]
fn ctrl_c_cancels_rather_than_quitting_mid_decision() {
    let mut app = App::new();
    app.open_permission(write_request("p1"));
    let action = app.on_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert_eq!(action, Action::Interrupt, "never Quit");
    assert!(app.permission().is_none());
}

/// 打开提示框会收起它覆盖的各条带。
#[test]
fn opening_a_prompt_dismisses_the_bands_it_covers() {
    let mut app = App::new();
    app.shortcuts_open = true;
    type_text(&mut app, "/he");
    assert!(app.command_menu.is_some());
    app.open_permission(write_request("p1"));
    assert!(app.command_menu.is_none());
    assert!(!app.shortcuts_open);
    assert!(app.overlays.file_search.is_none());
}

/// 提示框开着时不广告 Ctrl+B 提示。
#[test]
fn the_ctrl_b_hint_is_not_advertised_while_a_prompt_is_open() {
    // 提示框独占所有键，所以 Ctrl+B 在那里无效——延迟的
    // `(ctrl+b to run in background)` 提示挂在 `command_elapsed` 上，因此
    // 有调用在等用户时，它必须读作“没有东西在跑”。
    let mut app = App::new();
    app.set_command_elapsed(Some(Duration::from_secs(30)));
    assert!(app.background_hint_elapsed().is_some());
    app.open_permission(bash_request("p1"));
    assert_eq!(app.background_hint_elapsed(), None);
    app.on_key(key(KeyCode::Char('1')));
    assert!(
        app.background_hint_elapsed().is_some(),
        "the clock comes back with the answer"
    );
}

/// 常设批准会扫掉它现在覆盖的请求。
#[test]
fn a_standing_approval_sweeps_the_requests_it_now_covers() {
    // 并行 agent 会在任何一个被回答前都提问，所以“不再询问”
    // 必须触达已排队的那些——否则三个 agent 跑同一
    // 命令，会在你说不之后还问三次。
    let mut app = App::new();
    type_text(&mut app, "draft");
    app.open_permission(bash_request("p1"));
    app.open_permission(bash_request("p2"));
    app.open_permission(request("p3", PermissionKind::Bash, "rm -rf /"));
    // 循环用“always”（选项 2）回答 p1，然后扫掉新规则
    // 覆盖的内容——这里是 p2（同一命令），绝不是 p3。
    app.on_key(key(KeyCode::Char('2')));
    let swept = app.drain_covered_permissions(&|r| r.target == "python3 script.py");
    assert_eq!(swept, vec!["p2".to_string()]);
    assert_eq!(
        app.permission().expect("p3 still asks").request.id,
        "p3",
        "an uncovered request is untouched"
    );
    app.on_key(key(KeyCode::Char('3')));
    assert_eq!(
        app.editor.input.text(),
        "draft",
        "the draft survives the sweep"
    );
}

/// 扫描越过已覆盖的请求，停在第一个仍需询问的。
#[test]
fn the_sweep_walks_past_covered_requests_to_the_first_that_still_asks() {
    let mut app = App::new();
    app.open_permission(bash_request("p1"));
    app.open_permission(bash_request("p2"));
    app.open_permission(request("p3", PermissionKind::Bash, "rm -rf /"));
    // 所有匹配项都被释放，包括打开着的提示框。
    let mut swept = app.drain_covered_permissions(&|r| r.target == "python3 script.py");
    swept.sort();
    assert_eq!(swept, vec!["p1".to_string(), "p2".to_string()]);
    assert_eq!(app.permission().expect("p3 opened").request.id, "p3");
}

/// 覆盖一切的扫描会关闭提示框。
#[test]
fn a_sweep_that_covers_everything_closes_the_prompt() {
    let mut app = App::new();
    app.open_permission(bash_request("p1"));
    app.open_permission(bash_request("p2"));
    let swept = app.drain_covered_permissions(&|_| true);
    assert_eq!(swept.len(), 2);
    assert!(app.permission().is_none());
    assert!(app.pending_permissions().is_empty());
}

// ===== 模型被告知什么，以及之后还会被告知什么（docs/state/permissions.md） =====

/// 按循环的方式走完整个拒绝往返——用户的
/// Tab 修订答案走真实按键路径，在真实闸门上解决，
/// 查询后端的 `approve` 接缝，再把产生的事件折叠进
/// `App`——最后交回模型的工具结果与记录下来的调用。
///
/// 缺陷就住在这个接缝里：闸门之下本来都
/// 对，而闸门之上只保留了单元格文本。
fn amended_rejection(feedback: &str) -> (String, ToolCall) {
    use zeroth_kernel::approval::approve_call;
    use zeroth_kernel::permission::PermissionGate;
    use zeroth_kernel::stream::{CancelToken, StreamEvent};
    use zeroth_tools::ToolCallRequest;

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    // 手动模式，所以写操作会询问——默认的自动模式会直接跑。
    let gate = PermissionGate::new();
    gate.set_mode(zeroth_kernel::permission::PermissionMode::Manual);
    let cancel = CancelToken::new();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("hello.py");
    let call = ToolCallRequest {
        id: "c1".to_string(),
        name: "write".to_string(),
        arguments: serde_json::json!({ "path": path.to_str().unwrap(), "content": "x\n" })
            .to_string(),
    };
    // 后端线程阻塞在闸门上，和 `run_agent` 完全一样。
    let waiter = {
        let (gate, tx, cancel) = (gate.clone(), tx.clone(), cancel.clone());
        std::thread::spawn(move || {
            approve_call(
                Some(&gate),
                None,
                None,
                &zeroth_kernel::hooks::NoHooks,
                false,
                &tx,
                &cancel,
                None,
                &call,
                None,
            )
        })
    };
    let request = loop {
        if let Ok(StreamEvent::Permission(request)) = rx.try_recv() {
            break request;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    };

    // 用户作答：Tab、输入、回车——真实按键路径。
    let mut app = App::new();
    app.begin_stream();
    app.open_permission(request);
    app.on_key(key(KeyCode::Tab));
    type_text(&mut app, feedback);
    let Action::ResolvePermission { request, decision } = app.on_key(key(KeyCode::Enter)) else {
        panic!("Enter in the amend field resolves the prompt");
    };
    gate.resolve(&request.id, decision);

    let zeroth_kernel::permission::Approval::Reject {
        display, result, ..
    } = waiter.join().unwrap()
    else {
        panic!("an amended answer is a rejection");
    };
    // ……循环把后端事件折叠进应用。
    app.start_tool("Write", "hello.py", None);
    let tool = app
        .reject_tool(&display, &result)
        .expect("the refused call resolves");
    (result, tool)
}

/// 修订后的拒绝精确记录模型被告知的内容。
#[test]
fn an_amended_rejection_records_exactly_what_the_model_was_told() {
    let (result, tool) = amended_rejection("use pathlib instead");
    // 这一轮后端交给模型的内容……
    assert!(
        result.contains("use pathlib instead"),
        "the live tool result carries the feedback: {result}"
    );
    // ……就是记录下来的调用原样重放的内容。
    assert_eq!(tool.context_text(), result);
    assert_eq!(tool.status, ToolStatus::Failed);
}

/// 派生的上下文在后续回合重放修订后的说明。
#[test]
fn the_derived_context_replays_the_amended_instructions_on_later_turns() {
    // 缺陷：修订反馈只送到模型一轮，随后
    // 就消失了——下一回合从历史重建上下文，而历史只
    // 保留了 `User rejected write to hello.py`。Ctrl+D 也显示同样的缺口。
    let (result, tool) = amended_rejection("use pathlib instead");
    let history = vec![HistoryItem::Tool(tool)];
    let ctx = zeroth_context::context_messages(&history);
    let replayed = ctx
        .iter()
        .find(|m| m.role == zeroth_context::ContextRole::Tool)
        .expect("the call is answered in the derived context");
    assert_eq!(
        replayed.text, result,
        "a later turn sees exactly what the live round sent"
    );
    assert!(
        replayed.text.contains("use pathlib instead"),
        "the user's instructions survive the turn: {}",
        replayed.text
    );
}

// ===== 只读浮层保持可达（docs/state/permissions.md） =====

/// 提示框开着时 Ctrl+O 仍打开转录。
#[test]
fn ctrl_o_opens_the_transcript_over_an_open_prompt() {
    // 提示框问的是转录上已有的工作，所以两个
    // 只读查看视图必须能在它上面使用：此处 Ctrl+O
    // 的全部意义，就是读一读你要批准的东西。
    let mut app = App::new();
    type_text(&mut app, "half a thought");
    app.open_permission(write_request("p1"));
    assert_eq!(app.on_key(ctrl('o')), Action::ToggleToolView);
    assert_eq!(app.nav.view, View::ToolOutput);
    assert!(app.permission().is_some(), "the prompt is still waiting");
    // ……浮层自己的键在它升起期间照常工作。
    assert_eq!(app.on_key(ctrl('o')), Action::ToggleToolView);
    assert_eq!(app.nav.view, View::Conversation);
    assert!(
        app.permission().is_some(),
        "…and it still is on the way back"
    );
    assert_eq!(
        app.editor.input.text(),
        "",
        "the stashed draft stayed stashed"
    );
    app.on_key(key(KeyCode::Char('1')));
    assert_eq!(
        app.editor.input.text(),
        "half a thought",
        "…and came back after"
    );
}

/// 提示框开着时 Ctrl+D 仍打开上下文视图。
#[test]
fn ctrl_d_opens_the_context_view_over_an_open_prompt() {
    let mut app = App::new();
    app.open_permission(bash_request("p1"));
    assert_eq!(app.on_key(ctrl('d')), Action::ToggleContextDebug);
    assert_eq!(app.nav.view, View::ContextDebug);
    assert!(app.permission().is_some());
    assert_eq!(app.on_key(ctrl('d')), Action::ToggleContextDebug);
    assert_eq!(app.nav.view, View::Conversation);
    assert!(app.permission().is_some());
}

/// 在修订栏里同样能到达这些浮层。
#[test]
fn the_overlays_are_reachable_from_the_amend_field_too() {
    // Tab 的修订栏是活的输入区，但 Ctrl+O/Ctrl+D 不是编辑
    // 键：它们打开同样的视图，已输入的反馈不受影响。
    let mut app = App::new();
    app.open_permission(write_request("p1"));
    app.on_key(key(KeyCode::Tab));
    type_text(&mut app, "use pathlib");
    assert_eq!(app.on_key(ctrl('o')), Action::ToggleToolView);
    assert_eq!(app.nav.view, View::ToolOutput);
    assert_eq!(app.on_key(ctrl('o')), Action::ToggleToolView);
    assert!(app.permission().is_some_and(|p| p.amend), "still amending");
    assert_eq!(
        app.editor.input.text(),
        "use pathlib",
        "the feedback survived"
    );
    assert_eq!(app.on_key(ctrl('d')), Action::ToggleContextDebug);
    assert_eq!(app.on_key(ctrl('d')), Action::ToggleContextDebug);
    assert_eq!(app.editor.input.text(), "use pathlib");
}

/// 提示框仍然吞掉其它所有 Ctrl 键。
#[test]
fn the_prompt_still_swallows_every_other_ctrl_key() {
    // 只有两个只读浮层能逃出模态框——乱按的 Ctrl+键
    // 不能落到输入区，也不能解决任何东西。
    let mut app = App::new();
    app.open_permission(write_request("p1"));
    for c in ['z', 'r', 't', 'v'] {
        assert_eq!(app.on_key(ctrl(c)), Action::None, "ctrl+{c}");
        assert_eq!(app.nav.view, View::Conversation);
        assert!(app.permission().is_some());
    }
}

/// 提示框开着时，浮层里的 Esc 不会触发回溯。
#[test]
fn an_open_prompt_keeps_the_overlays_esc_from_backtracking() {
    // 后台 agent 可以在没有回合运行时升起提示框：没有
    // 这道防线，浮层里空闲的 Esc 会开启回溯预览，
    // 回车会倒回对话——正好填满提示框已经暂存的
    // 输入区，而工具线程还阻塞在闸门上。
    let mut app = App::new();
    app.record_user_message("hi");
    app.begin_stream();
    app.finish_stream();
    app.end_turn(1);
    assert!(app.overlay_esc_backtracks(), "idle with a target");
    app.open_permission(bash_request("p1"));
    assert!(
        !app.overlay_esc_backtracks(),
        "a waiting prompt is not a backtrack target"
    );
    app.on_key(ctrl('o'));
    assert_eq!(
        app.on_key(key(KeyCode::Esc)),
        Action::ToggleToolView,
        "Esc closes the overlay instead"
    );
    assert_eq!(app.nav.view, View::Conversation);
    assert!(app.permission().is_some(), "…and the prompt is still open");
}

/// 提示框连同底栏选择一起接管输入区。
#[test]
fn a_prompt_takes_the_footer_selections_with_the_composer() {
    // 打开时会清掉挂在输入区上的条带；底栏的 ↓
    // 选择也以同样方式挂着，而提示框整体盖住
    // 底栏——所以亮着的高亮是用户看不见、
    // 也清不掉（模态框的按键路由在它之上）的高亮，提示框
    // 关闭时它还带着预备状态，下一次回车会打开管理条，
    // 而不是用户本来的意图。
    let mut app = app_with_shells(&["sleep 30"]);
    app.on_key(key(KeyCode::Down));
    assert!(
        app.background_focused(),
        "precondition: the indicator is lit"
    );
    app.open_permission(bash_request("p1"));
    assert!(
        !app.background_focused(),
        "the prompt painted over the footer it was lit on"
    );
    app.on_key(key(KeyCode::Char('3')));
    assert!(app.permission().is_none());
    assert!(
        !app.background_focused(),
        "…and it does not come back armed"
    );
}

/// 提示框开着时仍能到达分类器页面。
#[test]
fn the_classifier_page_is_reachable_over_an_open_prompt() {
    // Ctrl+D 能逃出模态框，视图升起后它自己的处理器接管
    // 按键——模态框路由只在对话视图里运行——因此
    // Tab 到达分类器页面，而不是提示框的修订栏。
    // 这里尤其重要：自动模式下出现提示，意味着分类器
    // 失败或没看见这个调用，而它知道什么正是要问的
    // 问题。视图只读，被阻塞的工具线程继续等待。
    let mut app = App::new();
    app.open_permission(bash_request("p1"));
    assert_eq!(app.on_key(ctrl('d')), Action::ToggleContextDebug);
    assert_eq!(app.nav.view, View::ContextDebug);
    assert_eq!(app.on_key(key(KeyCode::Tab)), Action::None);
    assert_eq!(app.pager.debug_page, DebugPage::Classifier);
    assert!(
        app.permission().is_some_and(|p| !p.amend),
        "the prompt is untouched — Tab did not open its amend field"
    );
    assert_eq!(app.on_key(ctrl('d')), Action::ToggleContextDebug);
    assert_eq!(app.nav.view, View::Conversation);
    assert!(app.permission().is_some());
}

// --- 鼠标（docs/state/permissions.md） -----------------------------------

/// 点击高亮选项，第二次点击回答它。
#[test]
fn a_click_highlights_an_option_and_a_second_click_answers_it() {
    // 故意分两步：单击即回答会让破坏性提示上的
    // 一次误点变成同意。
    let mut app = App::new();
    app.open_permission(bash_request("perm_click"));
    assert_eq!(app.permission().map(|p| p.selected), Some(0));

    assert_eq!(app.click_permission_option(2), Action::None);
    assert_eq!(
        app.permission().map(|p| p.selected),
        Some(2),
        "the first click moves the highlight, it does not answer"
    );

    let action = app.click_permission_option(2);
    assert!(
        matches!(
            action,
            Action::ResolvePermission {
                decision: PermissionDecision::Deny(None),
                ..
            }
        ),
        "the second click on the same option answers it: {action:?}"
    );
    assert!(app.permission().is_none(), "the prompt is gone");
}

/// 点击最后一个选项之外什么也不做。
#[test]
fn a_click_past_the_last_option_does_nothing() {
    let mut app = App::new();
    app.open_permission(bash_request("perm_oob"));
    assert_eq!(app.click_permission_option(9), Action::None);
    assert_eq!(app.permission().map(|p| p.selected), Some(0));
    assert!(app.permission().is_some(), "still waiting for an answer");
}

/// 没有提示框时点击被忽略。
#[test]
fn a_click_with_no_prompt_open_is_ignored() {
    // 处理器在每次全屏点击时运行；没有打开的东西时，
    // 没有选项可命中，也没有可回答的对象。
    let mut app = App::new();
    assert_eq!(app.click_permission_option(0), Action::None);
    assert!(app.permission().is_none());
}
