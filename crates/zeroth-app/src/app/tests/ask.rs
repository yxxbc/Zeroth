//! 内联 `AskUserQuestion` 模态框（`docs/tools/ask.md`）：打开时收起输入框、
//! 标签页与行导航、单选/多选回答、自由文本 Other 行、备注字段、提交页，
//! 以及与权限询问之间的排队。

use super::*;
use zeroth_kernel::ask::{AskAnswer, AskDecision, AskOption, AskQuestion, AskRequest};
use zeroth_kernel::permission::{PermissionKind, PermissionRequest};

fn option(label: &str) -> AskOption {
    AskOption {
        label: label.to_string(),
        description: format!("{label} described"),
        preview: None,
    }
}

fn question(text: &str, header: &str, labels: &[&str], multi: bool) -> AskQuestion {
    AskQuestion {
        question: text.to_string(),
        header: header.to_string(),
        options: labels.iter().map(|l| option(l)).collect(),
        multi_select: multi,
    }
}

fn coffee_question() -> AskQuestion {
    question(
        "What's your favorite way to drink coffee?",
        "Coffee style",
        &["Black", "Latte", "Cold brew"],
        false,
    )
}

fn topics_question() -> AskQuestion {
    question(
        "Which of these tool features would you like to see demoed next? (pick any number)",
        "Demo topics",
        &["Preview panel", "Custom 'Other' input", "4-option question"],
        true,
    )
}

fn preview_question() -> AskQuestion {
    AskQuestion {
        question: "Which code style do you prefer for a simple greeting function?".to_string(),
        header: "Code style".to_string(),
        options: vec![
            AskOption {
                label: "Arrow function".to_string(),
                description: "Modern and terse".to_string(),
                preview: Some("const greet = (name) => {}".to_string()),
            },
            AskOption {
                label: "Function declaration".to_string(),
                description: "Classic".to_string(),
                preview: Some("function greet(name) {}".to_string()),
            },
        ],
        multi_select: false,
    }
}

fn request(id: &str, questions: Vec<AskQuestion>) -> AskRequest {
    AskRequest {
        id: id.to_string(),
        questions,
    }
}

/// 一个涉及写单个文件的权限询问。
fn permission(id: &str) -> PermissionRequest {
    PermissionRequest {
        call_id: None,
        id: id.to_string(),
        kind: PermissionKind::Write,
        target: "a.py".to_string(),
        body: String::new(),
        detail: None,
        agent: None,
        agent_id: None,
    }
}

/// 按照真实输入框的路径逐字敲入文本。
fn type_text(app: &mut App, text: &str) {
    for c in text.chars() {
        app.on_key(key(KeyCode::Char(c)));
    }
}

/// 从一次按键动作里取出它给出的决定。
fn decision(action: Action) -> AskDecision {
    match action {
        Action::ResolveAsk { decision, .. } => decision,
        other => panic!("expected a resolution, got {other:?}"),
    }
}

/// 从一次按键动作里取出提交的回答。
fn answered(action: Action) -> Vec<AskAnswer> {
    match decision(action) {
        AskDecision::Submitted(answers) => answers,
        other => panic!("expected answers, got {other:?}"),
    }
}

/// 确认行的下标 —— 多选页最后那一行 `❯ Submit`。
fn confirm_row(question: &AskQuestion) -> usize {
    ask_rows(question)
        .iter()
        .position(|row| *row == AskRow::Confirm)
        .expect("a multi-select gains its Submit row")
}

/// 从当前高亮走到多选页的确认行。
fn walk_to_confirm(app: &mut App, question: &AskQuestion) {
    let confirm = confirm_row(question);
    let row = app.ask().expect("the modal is up").row;
    for _ in 0..confirm.saturating_sub(row) {
        app.on_key(key(KeyCode::Down));
    }
}

#[test]
fn a_request_replaces_the_composer_and_gives_the_draft_back_afterwards() {
    let mut app = App::new();
    type_text(&mut app, "half a thought");
    app.open_ask(request("ask_0", vec![coffee_question()]));
    assert!(app.ask().is_some());
    assert_eq!(
        app.editor.input.text(),
        "",
        "the composer is cleared for the modal"
    );
    // Esc 拒绝整个调用 —— 草稿随结论一起回来。
    assert_eq!(
        app.on_key(key(KeyCode::Esc)),
        Action::ResolveAsk {
            id: "ask_0".to_string(),
            decision: AskDecision::Declined,
        }
    );
    assert!(app.ask().is_none());
    assert_eq!(
        app.editor.input.text(),
        "half a thought",
        "the draft came back"
    );
}

#[test]
fn a_single_question_resolves_on_the_picked_option() {
    // 只有一个问题时没有提交页：在选项上按 Enter 立刻提交。
    let mut app = App::new();
    app.open_ask(request("ask_0", vec![coffee_question()]));
    app.on_key(key(KeyCode::Down)); // ❯ 停在 “Latte”
    let action = app.on_key(key(KeyCode::Enter));
    let id = match &action {
        Action::ResolveAsk { id, .. } => id.as_str(),
        other => panic!("expected a resolution, got {other:?}"),
    };
    assert_eq!(id, "ask_0");
    let answers = answered(action);
    assert_eq!(answers.len(), 1);
    assert_eq!(
        answers[0].question,
        "What's your favorite way to drink coffee?"
    );
    assert_eq!(answers[0].labels, vec!["Latte".to_string()]);
}

#[test]
fn digits_jump_activate_the_numbered_rows() {
    // `1`..`3` 是选项，`4` 是 Other 行，`5` 是 Chat about this。
    let mut app = App::new();
    app.open_ask(request("ask_0", vec![coffee_question()]));
    let answers = answered(app.on_key(key(KeyCode::Char('1'))));
    assert_eq!(answers[0].labels, vec!["Black".to_string()]);
    // `5` —— Chat about this。
    let mut app = App::new();
    app.open_ask(request("ask_0", vec![coffee_question()]));
    assert_eq!(
        app.on_key(key(KeyCode::Char('5'))),
        Action::ResolveAsk {
            id: "ask_0".to_string(),
            decision: AskDecision::Chat,
        }
    );
}

#[test]
fn answering_a_question_advances_to_the_next_tab_then_the_submit_page() {
    let mut app = App::new();
    app.open_ask(request("ask_0", vec![coffee_question(), topics_question()]));
    let prompt = app.ask().unwrap();
    assert_eq!(prompt.tab, 0);
    assert!(prompt.has_submit_tab());
    assert_eq!(prompt.tab_count(), 3);
    // 选中 “Black” —— 模态框走到多选问题。
    assert_eq!(app.on_key(key(KeyCode::Char('1'))), Action::None);
    assert_eq!(app.ask().unwrap().tab, 1);
    // 切换两个选项；页面不动。
    app.on_key(key(KeyCode::Char('1')));
    app.on_key(key(KeyCode::Char('2')));
    assert_eq!(app.ask().unwrap().tab, 1);
    let state = &app.ask().unwrap().answers[1];
    assert!(state.selected.contains(&0) && state.selected.contains(&1));
    // 再切一次就清掉一个。
    app.on_key(key(KeyCode::Char('2')));
    assert!(!app.ask().unwrap().answers[1].selected.contains(&1));
    app.on_key(key(KeyCode::Char('2'))); // …再切回来
    // 多选通过它自己的 Submit 行确认（不编号）：↑/↓ 走过去再 Enter。
    // （上面的数字跳跃把 `❯` 停在切换过的那行，所以从这里开始走。）
    walk_to_confirm(&mut app, &topics_question());
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::None);
    let prompt = app.ask().unwrap();
    assert!(prompt.on_submit_tab(), "the confirm advanced to Submit");
    // 提交页：在 “Submit answers” 上按 Enter，两个问题一起给出答案。
    let answers = answered(app.on_key(key(KeyCode::Enter)));
    assert_eq!(answers.len(), 2);
    assert_eq!(answers[0].labels, vec!["Black".to_string()]);
    assert_eq!(
        answers[1].labels,
        vec![
            "Preview panel".to_string(),
            "Custom 'Other' input".to_string()
        ]
    );
}

#[test]
fn arrows_and_tab_navigate_the_chip_strip() {
    let mut app = App::new();
    app.open_ask(request("ask_0", vec![coffee_question(), topics_question()]));
    app.on_key(key(KeyCode::Right));
    assert_eq!(app.ask().unwrap().tab, 1);
    app.on_key(key(KeyCode::Right));
    assert!(app.ask().unwrap().on_submit_tab());
    app.on_key(key(KeyCode::Right)); // 末尾夹住
    assert!(app.ask().unwrap().on_submit_tab());
    app.on_key(key(KeyCode::Left));
    assert_eq!(app.ask().unwrap().tab, 1);
    // Tab 向前环绕；Shift+Tab（BackTab）后退。
    app.on_key(key(KeyCode::Tab));
    assert!(app.ask().unwrap().on_submit_tab());
    app.on_key(key(KeyCode::Tab));
    assert_eq!(app.ask().unwrap().tab, 0, "Tab wraps past the last page");
    app.on_key(key(KeyCode::BackTab));
    assert_eq!(
        app.ask().unwrap().tab,
        0,
        "BackTab clamps at the first page"
    );
}

#[test]
fn submitting_with_nothing_answered_walks_to_the_first_unanswered_question() {
    // “用户什么都没答就提交”的情形：提交页拒绝空提交，改为走到问题本身。
    let mut app = App::new();
    app.open_ask(request("ask_0", vec![coffee_question(), topics_question()]));
    app.on_key(key(KeyCode::Right));
    app.on_key(key(KeyCode::Right));
    assert!(app.ask().unwrap().on_submit_tab());
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::None,
        "nothing to submit yet"
    );
    assert_eq!(app.ask().unwrap().tab, 0, "walked to the first unanswered");
    // 部分提交也行：只答第一题，再从检查页提交 —— 答案只带这一条。
    app.on_key(key(KeyCode::Char('1')));
    app.on_key(key(KeyCode::Right)); // topics → Submit
    assert!(app.ask().unwrap().on_submit_tab());
    let answers = answered(app.on_key(key(KeyCode::Enter)));
    assert_eq!(answers.len(), 1, "only the answered question submits");
}

#[test]
fn the_submit_pages_cancel_row_declines() {
    let mut app = App::new();
    app.open_ask(request("ask_0", vec![coffee_question(), topics_question()]));
    app.on_key(key(KeyCode::Char('1'))); // 作答，前进
    app.on_key(key(KeyCode::Right)); // → 提交页
    assert_eq!(
        app.on_key(key(KeyCode::Char('2'))), // Cancel
        Action::ResolveAsk {
            id: "ask_0".to_string(),
            decision: AskDecision::Declined,
        }
    );
}

#[test]
fn the_other_row_takes_free_text_as_the_answer() {
    let mut app = App::new();
    app.open_ask(request("ask_0", vec![coffee_question()]));
    // 第 4 行 = “Type something.” —— 打开输入字段。
    assert_eq!(app.on_key(key(KeyCode::Char('4'))), Action::None);
    assert!(app.ask().unwrap().editing());
    type_text(&mut app, "My answer");
    let answers = answered(app.on_key(key(KeyCode::Enter)));
    assert_eq!(answers[0].labels, vec!["My answer".to_string()]);
}

#[test]
fn escaping_the_other_entry_keeps_the_typed_text_without_choosing_it() {
    let mut app = App::new();
    app.open_ask(request("ask_0", vec![coffee_question(), topics_question()]));
    app.on_key(key(KeyCode::Char('4')));
    type_text(&mut app, "half typed");
    app.on_key(key(KeyCode::Esc));
    let prompt = app.ask().unwrap();
    assert!(!prompt.editing(), "Esc backs out to the option list");
    assert_eq!(prompt.answers[0].other, "half typed", "the text is kept");
    assert!(!prompt.answers[0].other_chosen, "…but not chosen");
    assert!(app.ask().is_some(), "the modal is still up");
    // 再次打开字段会显示留下的草稿。
    app.on_key(key(KeyCode::Char('4')));
    assert_eq!(app.editor.input.text(), "half typed");
}

#[test]
fn a_multi_select_other_becomes_a_checked_entry() {
    let mut app = App::new();
    app.open_ask(request("ask_0", vec![topics_question()]));
    app.on_key(key(KeyCode::Char('1'))); // 切换 “Preview panel”
    app.on_key(key(KeyCode::Char('4'))); // Other 行
    type_text(&mut app, "My topic");
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::None, "stays open");
    assert!(app.ask().unwrap().answers[0].other_chosen);
    // 经由 Submit 行确认 → 唯一的问题给出答案。
    walk_to_confirm(&mut app, &topics_question());
    let answers = answered(app.on_key(key(KeyCode::Enter)));
    assert_eq!(
        answers[0].labels,
        vec!["Preview panel".to_string(), "My topic".to_string()]
    );
}

#[test]
fn notes_open_with_n_on_a_preview_question_and_ride_the_answer() {
    let mut app = App::new();
    app.open_ask(request("ask_0", vec![preview_question()]));
    assert_eq!(app.on_key(key(KeyCode::Char('n'))), Action::None);
    assert!(app.ask().unwrap().editing(), "n opens the notes field");
    type_text(&mut app, "prefer terse");
    app.on_key(key(KeyCode::Esc)); // 回到选择，文本保留
    assert_eq!(app.ask().unwrap().answers[0].notes, "prefer terse");
    let answers = answered(app.on_key(key(KeyCode::Char('1'))));
    assert_eq!(answers[0].notes.as_deref(), Some("prefer terse"));
    assert_eq!(
        answers[0].preview.as_deref(),
        Some("const greet = (name) => {}"),
        "the picked option's preview rides the annotation"
    );
}

#[test]
fn n_is_inert_on_a_question_without_previews() {
    let mut app = App::new();
    app.open_ask(request("ask_0", vec![coffee_question()]));
    app.on_key(key(KeyCode::Char('n')));
    assert!(
        !app.ask().unwrap().editing(),
        "no previews — no notes field"
    );
}

#[test]
fn an_ask_arriving_while_a_permission_prompt_is_open_queues_behind_it() {
    let mut app = App::new();
    app.open_permission(permission("perm_0"));
    app.open_ask(request("ask_0", vec![coffee_question()]));
    assert!(app.permission().is_some(), "the prompt keeps the screen");
    assert!(app.ask().is_none(), "the ask waits its turn");
    // 回答权限询问后，排队的 ask 打开。
    app.on_key(key(KeyCode::Char('1')));
    assert!(app.permission().is_none());
    assert!(app.ask().is_some(), "the queued ask opened");
}

#[test]
fn a_permission_arriving_while_the_ask_is_open_queues_behind_it() {
    let mut app = App::new();
    app.open_ask(request("ask_0", vec![coffee_question()]));
    app.open_permission(permission("perm_0"));
    assert!(app.ask().is_some(), "the modal keeps the screen");
    assert!(app.permission().is_none());
    // 解决了 ask，排队的权限询问就打开。
    app.on_key(key(KeyCode::Char('1')));
    assert!(app.ask().is_none());
    assert!(app.permission().is_some(), "the queued permission opened");
}

#[test]
fn clearing_abandons_the_open_and_queued_asks() {
    let mut app = App::new();
    app.open_ask(request("ask_0", vec![coffee_question()]));
    app.open_ask(request("ask_1", vec![coffee_question()])); // 排队
    app.clear_conversation();
    assert!(app.ask().is_none());
    let abandoned = app.take_abandoned_asks();
    assert!(
        abandoned.contains(&"ask_0".to_string()),
        "got {abandoned:?}"
    );
    assert!(
        abandoned.contains(&"ask_1".to_string()),
        "got {abandoned:?}"
    );
    assert!(app.take_abandoned_asks().is_empty(), "the drain empties");
}

#[test]
fn shift_enter_and_ctrl_j_break_lines_in_the_entry_and_the_answer_keeps_them() {
    let mut app = App::new();
    app.open_ask(request("ask_0", vec![coffee_question()]));
    app.on_key(key(KeyCode::Char('4')));
    type_text(&mut app, "first");
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT));
    type_text(&mut app, "second");
    app.on_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL));
    type_text(&mut app, "third");
    let answers = answered(app.on_key(key(KeyCode::Enter)));
    assert_eq!(
        answers[0].labels,
        vec!["first\nsecond\nthird".to_string()],
        "the newlines survive into the answer"
    );
}

#[test]
fn a_large_paste_collapses_to_a_placeholder_and_expands_on_accept() {
    let big = "y".repeat(1500);
    let mut app = App::new();
    app.open_ask(request("ask_0", vec![coffee_question()]));
    app.on_key(key(KeyCode::Char('4')));
    app.paste_into_ask(&big);
    assert_eq!(
        app.editor.input.text(),
        "[Pasted Content 1500 chars]",
        "the entry shows the compact placeholder"
    );
    let answers = answered(app.on_key(key(KeyCode::Enter)));
    assert_eq!(
        answers[0].labels,
        vec![big],
        "the real text was spliced back"
    );
    assert!(app.pasted.is_empty(), "the entry's pair was consumed");
}

#[test]
fn an_entry_paste_never_eats_the_stashed_drafts_pairs() {
    // 模态框落下时，输入框草稿自带一份大粘贴；输入字段的粘贴与接受必须只
    // 消耗**它自己的**那一对，这样草稿最终发送时仍能展开成真实文本。
    let draft_big = "d".repeat(1200);
    let entry_big = "e".repeat(1500);
    let mut app = App::new();
    app.on_paste(&draft_big);
    assert_eq!(app.editor.input.text(), "[Pasted Content 1200 chars]");
    app.open_ask(request("ask_0", vec![coffee_question()]));
    app.on_key(key(KeyCode::Char('4')));
    app.paste_into_ask(&entry_big);
    let action = app.on_key(key(KeyCode::Enter)); // 接受 → 唯一问题直接落定
    assert!(matches!(action, Action::ResolveAsk { .. }));
    assert_eq!(
        app.editor.input.text(),
        "[Pasted Content 1200 chars]",
        "the draft came back, placeholder intact"
    );
    assert_eq!(app.take_input(), draft_big, "…still backed by its own pair");
}

#[test]
fn a_paste_on_the_option_menu_is_swallowed() {
    let mut app = App::new();
    app.open_ask(request("ask_0", vec![coffee_question()]));
    app.paste_into_ask("stray paste");
    assert_eq!(
        app.editor.input.text(),
        "",
        "the hidden composer stays clean"
    );
    assert!(app.ask().is_some(), "and the modal is untouched");
}

#[test]
fn backspace_deletes_a_pasted_placeholder_atomically_in_the_entry() {
    let mut app = App::new();
    app.open_ask(request("ask_0", vec![coffee_question()]));
    app.on_key(key(KeyCode::Char('4')));
    app.paste_into_ask(&"z".repeat(1100));
    assert!(app.editor.input.text().starts_with("[Pasted Content"));
    app.on_key(key(KeyCode::Backspace));
    assert_eq!(
        app.editor.input.text(),
        "",
        "one keystroke removed the whole placeholder"
    );
    assert!(app.pasted.is_empty(), "…and dropped its pair");
}

#[test]
fn ctrl_c_on_the_modal_declines_like_esc() {
    let mut app = App::new();
    type_text(&mut app, "draft");
    app.open_ask(request("ask_0", vec![coffee_question()]));
    assert_eq!(
        app.on_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
        Action::ResolveAsk {
            id: "ask_0".to_string(),
            decision: AskDecision::Declined,
        }
    );
    assert_eq!(app.editor.input.text(), "draft", "the draft survives");
}

#[test]
fn arrows_wrap_the_rows_at_both_ends() {
    let mut app = App::new();
    app.open_ask(request("ask_0", vec![coffee_question()]));
    // 行：3 个选项、Other 行、Chat about this。
    let rows = ask_rows(&coffee_question()).len();
    app.on_key(key(KeyCode::Up));
    assert_eq!(
        app.ask().unwrap().row,
        rows - 1,
        "Up from the first row wraps to the last"
    );
    app.on_key(key(KeyCode::Down));
    assert_eq!(
        app.ask().unwrap().row,
        0,
        "Down from the last row wraps back to the first"
    );
}

// ===== 只读覆盖层仍然可达（docs/tools/ask.md）=====

#[test]
fn the_read_only_overlays_open_over_an_open_question() {
    // 权限询问的规则用在这个姊妹模态上：关于对话的问题，不能锁住展示对话的
    // 两个视图。
    let mut app = App::new();
    type_text(&mut app, "half a thought");
    app.open_ask(request("ask_0", vec![coffee_question()]));
    assert_eq!(app.on_key(ctrl('o')), Action::ToggleToolView);
    assert_eq!(app.nav.view, View::ToolOutput);
    assert!(app.ask().is_some(), "the question is still waiting");
    assert_eq!(app.on_key(ctrl('o')), Action::ToggleToolView);
    assert_eq!(app.nav.view, View::Conversation);
    assert_eq!(app.on_key(ctrl('d')), Action::ToggleContextDebug);
    assert_eq!(app.nav.view, View::ContextDebug);
    assert!(app.ask().is_some());
    assert_eq!(app.on_key(ctrl('d')), Action::ToggleContextDebug);
    assert_eq!(app.nav.view, View::Conversation);
    assert_eq!(
        app.editor.input.text(),
        "",
        "the stashed draft stayed stashed"
    );
    assert!(!app.overlay_esc_backtracks(), "…and it blocks a backtrack");
}

#[test]
fn the_overlays_reach_through_the_free_text_entry_too() {
    // `Type something.` 行是活的输入框字段，和权限询问的补充字段一样 ——
    // 两个全局键都不编辑文本，所以都能从上面打开，回来时输入的内容还在。
    let mut app = App::new();
    app.open_ask(request("ask_0", vec![coffee_question()]));
    app.on_key(key(KeyCode::Char('4'))); // 自动补上的 `Type something.` 行
    assert!(
        app.ask().is_some_and(AskPrompt::editing),
        "precondition: the entry is open"
    );
    type_text(&mut app, "iced");
    for (global, view) in [
        (ctrl('o'), View::ToolOutput),
        (ctrl('d'), View::ContextDebug),
    ] {
        app.on_key(global);
        assert_eq!(app.nav.view, view, "{global:?} opened its view");
        app.on_key(global);
        assert_eq!(app.nav.view, View::Conversation);
        assert!(
            app.ask().is_some_and(AskPrompt::editing),
            "still in the entry after {global:?}"
        );
        assert_eq!(app.editor.input.text(), "iced", "the typed answer survived");
    }
}

#[test]
fn the_question_still_swallows_every_other_ctrl_key() {
    // 能穿过去的，恰好只有这两个键。
    let mut app = App::new();
    app.open_ask(request("ask_0", vec![coffee_question()]));
    for c in ['z', 'r', 't', 'v'] {
        assert_eq!(app.on_key(ctrl(c)), Action::None, "ctrl+{c}");
        assert_eq!(app.nav.view, View::Conversation);
        assert!(app.ask().is_some());
    }
}

#[test]
fn a_question_takes_the_footer_selections_with_the_composer() {
    // `open_permission` 的规则用在这个姊妹模态上：问题盖住页脚，点亮的 ↓
    // 指示器否则会在关闭时带着武装回来。
    let mut app = app_with_shells(&["sleep 30"]);
    app.on_key(key(KeyCode::Down));
    assert!(
        app.background_focused(),
        "precondition: the indicator is lit"
    );
    app.open_ask(request("ask_0", vec![coffee_question()]));
    assert!(!app.background_focused());
    app.on_key(key(KeyCode::Esc));
    assert!(app.ask().is_none());
    assert!(!app.background_focused(), "…and does not come back armed");
}

// ===== 空闲超时（docs/tools/ask.md）=====

#[test]
fn an_idle_question_expires_unanswered_and_gives_the_draft_back() {
    let mut app = App::new();
    type_text(&mut app, "half a thought");
    app.open_ask(request("ask_0", vec![coffee_question()]));
    assert!(app.has_pending_asks());
    let after = std::time::Duration::from_secs(600);
    assert_eq!(
        app.expire_asks(after),
        vec![(
            "ask_0".to_string(),
            AskDecision::TimedOut {
                answers: Vec::new(),
                after,
            },
        )]
    );
    assert!(app.ask().is_none(), "the modal closed");
    assert!(!app.has_pending_asks());
    assert_eq!(
        app.editor.input.text(),
        "half a thought",
        "the draft came back"
    );
    assert!(app.expire_asks(after).is_empty(), "nothing left to expire");
}

#[test]
fn an_expiry_keeps_what_was_answered_before_the_user_left() {
    let mut app = App::new();
    app.open_ask(request("ask_0", vec![coffee_question(), topics_question()]));
    app.on_key(key(KeyCode::Char('2'))); // Latte，走到 topics 页
    let after = std::time::Duration::from_secs(3);
    let resolutions = app.expire_asks(after);
    assert_eq!(resolutions.len(), 1, "got {resolutions:?}");
    let (id, decision) = &resolutions[0];
    let AskDecision::TimedOut {
        answers,
        after: waited,
    } = decision
    else {
        panic!("expected a timeout, got {decision:?}");
    };
    assert_eq!(id, "ask_0");
    assert_eq!(*waited, after);
    assert_eq!(answers.len(), 1, "only the answered question rides");
    assert_eq!(answers[0].question, coffee_question().question);
    assert_eq!(answers[0].labels, vec!["Latte".to_string()]);
}

#[test]
fn an_expiry_mid_entry_drops_the_unaccepted_text_and_its_paste() {
    // 用户离开时 Other 字段开着，里面有一次大粘贴：那里什么都没被接受，所以
    // 都不算答案 —— 输入字段的粘贴对随之消失，而草稿保留自己的那一对。
    let draft_big = "d".repeat(1200);
    let mut app = App::new();
    app.on_paste(&draft_big);
    app.open_ask(request("ask_0", vec![coffee_question()]));
    app.on_key(key(KeyCode::Char('4'))); // Other 输入字段
    app.paste_into_ask(&"e".repeat(1500));
    let resolutions = app.expire_asks(std::time::Duration::from_secs(600));
    assert!(
        matches!(
            resolutions.as_slice(),
            [(_, AskDecision::TimedOut { answers, .. })] if answers.is_empty()
        ),
        "got {resolutions:?}"
    );
    assert_eq!(app.editor.input.text(), "[Pasted Content 1200 chars]");
    assert_eq!(app.pasted.len(), 1, "only the draft's pair is left");
    assert_eq!(app.take_input(), draft_big);
}

#[test]
fn an_expiry_releases_a_question_queued_behind_a_permission_prompt() {
    // 后台智能体的权限询问占着屏幕，用户不在：主回合排队的问题也会超时，
    // 于是那个智能体继续干活；权限询问仍留着等用户回答。
    let mut app = App::new();
    app.open_permission(permission("perm_0"));
    app.open_ask(request("ask_0", vec![coffee_question()]));
    assert!(app.has_pending_asks(), "a queued question is pending too");
    let resolutions = app.expire_asks(std::time::Duration::from_secs(600));
    assert_eq!(resolutions.len(), 1);
    assert_eq!(resolutions[0].0, "ask_0");
    assert!(app.permission().is_some(), "the prompt is untouched");
    assert!(!app.has_pending_asks());
    // 之后回答权限询问，后面不会打开任何过期的东西。
    app.on_key(key(KeyCode::Char('1')));
    assert!(app.permission().is_none());
    assert!(app.ask().is_none());
}

#[test]
fn an_expiry_opens_the_permission_queued_behind_the_question() {
    let mut app = App::new();
    app.open_ask(request("ask_0", vec![coffee_question()]));
    app.open_permission(permission("perm_0"));
    let resolutions = app.expire_asks(std::time::Duration::from_secs(600));
    assert_eq!(resolutions.len(), 1);
    assert!(app.ask().is_none());
    assert!(app.permission().is_some(), "the queued permission opened");
}

#[test]
fn the_countdown_rides_the_open_question_only() {
    let mut app = App::new();
    // 什么都没开：是 no-op，而不是给下一个问题留下陈旧值。
    app.set_ask_remaining(Some(std::time::Duration::from_secs(5)));
    app.open_ask(request("ask_0", vec![coffee_question()]));
    assert_eq!(
        app.ask().unwrap().remaining,
        None,
        "the boundary injects it per draw"
    );
    app.set_ask_remaining(Some(std::time::Duration::from_secs(581)));
    assert_eq!(
        app.ask().unwrap().remaining,
        Some(std::time::Duration::from_secs(581))
    );
    app.set_ask_remaining(None);
    assert_eq!(app.ask().unwrap().remaining, None);
}
