//! `/secrets` 页面：列表、新增/编辑表单及其按键语法 —— 还有用户输入的文本
//! 如何带着占位符进入对话（每个已存值都被换掉，
//! `docs/state/secrets.md`）。

use super::*;
use zeroth_kernel::ask::{AskDecision, AskOption, AskQuestion, AskRequest};
use zeroth_kernel::permission::{PermissionDecision, PermissionKind, PermissionRequest};
use zeroth_model::secrets::{SecretDraft, SecretMeta, SecretRegistry, SecretStore, SecretValue};

/// `ROOT_PASSWORD` 的值 —— 用户本来想直接输入 secret 的地方。
const VALUE: &str = "hunter2-staging";

/// 对话里保留的替身。
const MASKED: &str = "<secret:ROOT_PASSWORD>";

fn meta(name: &str, context: &str) -> SecretMeta {
    SecretMeta {
        name: name.to_string(),
        context: context.to_string(),
    }
}

/// 存储里有 `secrets`、页面已打开的 App。
fn page_with(secrets: &[(&str, &str)]) -> App {
    let mut app = App::new();
    app.set_secret_metas(secrets.iter().map(|(n, c)| meta(n, c)).collect());
    app.open_secrets_page();
    app
}

fn open_page(app: &App) -> &SecretsPage {
    app.secrets_page.as_ref().expect("the page is open")
}

fn open_form(app: &App) -> &SecretForm {
    open_page(app).form.as_ref().expect("the form is open")
}

fn type_keys(app: &mut App, text: &str) {
    for c in text.chars() {
        app.on_key(key(KeyCode::Char(c)));
    }
}

// ===== 命令 =====

#[test]
fn slash_secrets_opens_the_page() {
    let mut app = App::new();
    type_chars(&mut app, "/secrets");
    assert!(app.command_menu.is_some());
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::OpenSecretsPage);
    assert!(app.secrets_page.is_some(), "the pure open happened");
    assert!(
        app.editor.input.is_empty(),
        "the /secrets token was consumed"
    );
    assert!(app.command_menu.is_none(), "the palette closed");
}

#[test]
fn the_palette_lists_secrets_before_quit() {
    let cmd = COMMANDS
        .iter()
        .find(|c| c.name == "secrets")
        .expect("/secrets is registered");
    assert_eq!(cmd.effect, CommandEffect::Secrets);
    assert!(cmd.description.len() <= 53, "{}", cmd.description);
    assert_eq!(COMMANDS.last().map(|c| c.name.as_ref()), Some("quit"));
}

#[test]
fn slash_secrets_works_mid_turn() {
    let mut app = App::new();
    app.begin_stream();
    app.push_chunk("streaming…");
    type_chars(&mut app, "/secrets");
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::OpenSecretsPage);
    assert!(app.secrets_page.is_some());
    assert!(app.is_streaming(), "the turn was not touched");
}

#[test]
fn opening_abandons_the_bands_that_share_the_composer() {
    let mut app = App::new();
    app.shortcuts_open = true;
    app.open_secrets_page();
    assert!(!app.shortcuts_open);
    assert!(app.command_menu.is_none());
    assert!(app.overlays.file_search.is_none());
    assert!(app.secrets_page.is_some());
}

// ===== 列表 =====

#[test]
fn the_list_is_every_secret_then_the_add_row_and_wraps() {
    let mut app = page_with(&[("A", ""), ("B", "")]);
    assert_eq!(open_page(&app).selected, 0);
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Down));
    assert_eq!(open_page(&app).selected, 2, "the add row closes the list");
    app.on_key(key(KeyCode::Down));
    assert_eq!(open_page(&app).selected, 0, "and wraps back to the top");
    app.on_key(key(KeyCode::Up));
    assert_eq!(open_page(&app).selected, 2);
    app.on_key(key(KeyCode::Home));
    assert_eq!(open_page(&app).selected, 0);
    app.on_key(key(KeyCode::End));
    assert_eq!(open_page(&app).selected, 2);
}

#[test]
fn an_empty_store_opens_on_the_add_row() {
    let mut app = page_with(&[]);
    assert_eq!(open_page(&app).selected, 0);
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::None);
    let form = open_form(&app);
    assert_eq!(form.original, None);
    assert_eq!(form.focus, SecretField::Name);
}

#[test]
fn n_opens_a_new_secret_from_any_row() {
    let mut app = page_with(&[("A", "")]);
    app.on_key(key(KeyCode::Char('n')));
    assert_eq!(open_form(&app).original, None);
    assert!(open_form(&app).name.is_empty());
}

#[test]
fn a_shrinking_store_keeps_the_selection_on_the_page() {
    let mut app = page_with(&[("A", ""), ("B", ""), ("C", "")]);
    app.on_key(key(KeyCode::End));
    app.set_secret_metas(vec![meta("A", "")]);
    assert_eq!(open_page(&app).selected, 1, "clamped to the add row");
}

// ===== 表单 =====

#[test]
fn a_typed_name_normalizes_as_it_goes() {
    let mut app = page_with(&[]);
    app.on_key(key(KeyCode::Enter));
    type_keys(&mut app, "root password!");
    assert_eq!(open_form(&app).name.text(), "ROOT_PASSWORD");
    app.on_key(key(KeyCode::Backspace));
    assert_eq!(open_form(&app).name.text(), "ROOT_PASSWOR");
}

#[test]
fn the_value_takes_every_character() {
    let mut app = page_with(&[]);
    app.on_key(key(KeyCode::Enter));
    app.on_key(key(KeyCode::Tab));
    assert_eq!(open_form(&app).focus, SecretField::Value);
    type_keys(&mut app, "p4ss word!");
    assert_eq!(open_form(&app).value.expose(), "p4ss word!");
    app.on_key(key(KeyCode::Backspace));
    assert_eq!(open_form(&app).value.expose(), "p4ss word");
    app.on_key(ctrl('u'));
    assert!(open_form(&app).value.is_empty(), "Ctrl+U clears the field");
}

#[test]
fn tab_and_the_arrows_move_between_the_fields() {
    let mut app = page_with(&[]);
    app.on_key(key(KeyCode::Enter));
    app.on_key(key(KeyCode::Tab));
    app.on_key(key(KeyCode::Down));
    assert_eq!(open_form(&app).focus, SecretField::Context);
    app.on_key(key(KeyCode::Tab));
    assert_eq!(open_form(&app).focus, SecretField::Name, "Tab wraps");
    app.on_key(backtab());
    assert_eq!(open_form(&app).focus, SecretField::Context);
    app.on_key(key(KeyCode::Up));
    assert_eq!(open_form(&app).focus, SecretField::Value);
}

#[test]
fn enter_moves_on_then_saves_from_the_last_field() {
    let mut app = page_with(&[]);
    app.on_key(key(KeyCode::Enter));
    type_keys(&mut app, "TOKEN");
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::None);
    assert_eq!(open_form(&app).focus, SecretField::Value);
    type_keys(&mut app, "sk-live-1234");
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::None);
    assert_eq!(open_form(&app).focus, SecretField::Context);
    type_keys(&mut app, "The staging API key");
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::SaveSecret(SecretDraft {
            original: None,
            name: "TOKEN".into(),
            value: Some(SecretValue::new("sk-live-1234")),
            context: "The staging API key".into(),
        })
    );
    assert!(
        open_page(&app).form.is_some(),
        "the form waits for the boundary to confirm the save"
    );
}

#[test]
fn a_refused_draft_says_why_and_moves_to_the_field_at_fault() {
    let mut app = page_with(&[("TAKEN", "")]);
    app.on_key(key(KeyCode::Char('n')));
    type_keys(&mut app, "NEW");
    app.on_key(key(KeyCode::Tab));
    type_keys(&mut app, "abc");
    app.on_key(key(KeyCode::Tab));
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::None);
    assert_eq!(
        open_form(&app).error.as_deref(),
        Some("Values need at least 4 characters.")
    );
    assert_eq!(open_form(&app).focus, SecretField::Value);
    // 继续输入即清掉抱怨。
    type_keys(&mut app, "d");
    assert_eq!(open_form(&app).error, None);
    // 重名把焦点送回名字字段。
    app.on_key(key(KeyCode::BackTab));
    for _ in 0..3 {
        app.on_key(key(KeyCode::Backspace));
    }
    type_keys(&mut app, "TAKEN");
    app.on_key(key(KeyCode::Tab));
    app.on_key(key(KeyCode::Tab));
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::None);
    assert_eq!(
        open_form(&app).error.as_deref(),
        Some("<secret:TAKEN> already exists.")
    );
    assert_eq!(open_form(&app).focus, SecretField::Name);
}

#[test]
fn editing_prefills_everything_but_the_value() {
    let mut app = page_with(&[("TOKEN", "The old context")]);
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::None);
    let form = open_form(&app);
    assert_eq!(form.original.as_deref(), Some("TOKEN"));
    assert_eq!(form.name.text(), "TOKEN");
    assert_eq!(form.context.text(), "The old context");
    assert!(form.value.is_empty(), "the value is never loaded back");
    // 原样保存时沿用已存的值。
    app.on_key(key(KeyCode::Tab));
    app.on_key(key(KeyCode::Tab));
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::SaveSecret(SecretDraft {
            original: Some("TOKEN".into()),
            name: "TOKEN".into(),
            value: None,
            context: "The old context".into(),
        })
    );
}

#[test]
fn a_confirmed_save_returns_to_the_list_on_the_saved_row() {
    let mut app = page_with(&[("A", "")]);
    app.on_key(key(KeyCode::Char('n')));
    app.set_secret_metas(vec![meta("A", ""), meta("B", "")]);
    app.secret_saved("B");
    assert!(open_page(&app).form.is_none());
    assert_eq!(open_page(&app).selected, 1);
}

#[test]
fn a_failed_save_keeps_the_draft_and_says_why() {
    let mut app = page_with(&[]);
    app.on_key(key(KeyCode::Enter));
    type_keys(&mut app, "TOKEN");
    app.secret_save_failed("secrets.json won't parse — fix or move it, then try again");
    assert_eq!(open_form(&app).name.text(), "TOKEN", "the draft survives");
    assert!(
        open_form(&app)
            .error
            .as_deref()
            .unwrap()
            .contains("won't parse")
    );
}

#[test]
fn esc_backs_out_of_the_form_then_closes_the_page() {
    let mut app = page_with(&[("A", "")]);
    app.on_key(key(KeyCode::Char('n')));
    assert_eq!(app.on_key(key(KeyCode::Esc)), Action::None);
    assert!(open_page(&app).form.is_none(), "back to the list");
    assert_eq!(app.on_key(key(KeyCode::Esc)), Action::CloseSecretsPage);
    assert!(app.secrets_page.is_none());
}

#[test]
fn ctrl_c_closes_the_page_from_anywhere_and_never_quits() {
    let mut app = page_with(&[]);
    app.on_key(key(KeyCode::Enter));
    assert_eq!(app.on_key(ctrl('c')), Action::CloseSecretsPage);
    assert!(app.secrets_page.is_none());
}

// ===== 删除与复制 =====

#[test]
fn d_asks_before_it_deletes() {
    let mut app = page_with(&[("TOKEN", "")]);
    assert_eq!(app.on_key(key(KeyCode::Char('d'))), Action::None);
    assert_eq!(open_page(&app).confirm_delete.as_deref(), Some("TOKEN"));
    assert_eq!(
        app.on_key(key(KeyCode::Char('d'))),
        Action::DeleteSecret("TOKEN".into())
    );
    assert_eq!(open_page(&app).confirm_delete, None);
    // 任何其它键都撤回问题。
    app.on_key(key(KeyCode::Delete));
    assert!(open_page(&app).confirm_delete.is_some(), "Delete asks too");
    app.on_key(key(KeyCode::Down));
    assert_eq!(open_page(&app).confirm_delete, None);
}

#[test]
fn nothing_to_delete_or_copy_on_the_add_row() {
    let mut app = page_with(&[]);
    assert_eq!(app.on_key(key(KeyCode::Char('d'))), Action::None);
    assert_eq!(open_page(&app).confirm_delete, None);
    assert_eq!(app.on_key(key(KeyCode::Char('c'))), Action::None);
}

#[test]
fn c_copies_the_highlighted_placeholder() {
    let mut app = page_with(&[("TOKEN", "")]);
    assert_eq!(
        app.on_key(key(KeyCode::Char('c'))),
        Action::CopySecretPlaceholder("TOKEN".into())
    );
    assert!(app.secrets_page.is_some(), "the page stays open");
}

// ===== 页面拥有什么 =====

#[test]
fn the_page_owns_every_key_and_the_composer_is_untouched() {
    let mut app = App::new();
    type_str(&mut app, "draft in progress");
    app.open_secrets_page();
    for code in [KeyCode::Char('x'), KeyCode::Char('/'), KeyCode::Backspace] {
        app.on_key(key(code));
    }
    app.on_key(ctrl('o'));
    assert_eq!(
        app.nav.view,
        View::Conversation,
        "Ctrl+O is the page's, not the overlay's"
    );
    app.on_key(key(KeyCode::Char('n')));
    type_keys(&mut app, "secret stuff");
    assert_eq!(app.editor.input.text(), "draft in progress");
}

#[test]
fn a_paste_lands_in_the_focused_field_and_never_the_composer() {
    let mut app = page_with(&[]);
    app.on_key(key(KeyCode::Enter));
    app.on_paste("my api-key");
    assert_eq!(open_form(&app).name.text(), "MY_API_KEY");
    app.on_key(key(KeyCode::Tab));
    app.on_paste("sk-live-1234\n");
    assert_eq!(open_form(&app).value.expose(), "sk-live-1234\n");
    app.on_key(key(KeyCode::Tab));
    app.on_paste("line one\nline two");
    assert_eq!(open_form(&app).context.text(), "line one line two");
    assert!(app.editor.input.is_empty(), "nothing reached the draft");
    assert!(app.command_menu.is_none());
}

#[test]
fn a_paste_on_the_list_goes_nowhere() {
    let mut app = page_with(&[("A", "")]);
    app.on_paste("sk-live-1234");
    assert!(app.editor.input.is_empty());
    assert!(open_page(&app).form.is_none());
}

#[test]
fn the_value_never_reaches_a_debug_print() {
    let mut app = page_with(&[]);
    app.on_key(key(KeyCode::Enter));
    app.on_key(key(KeyCode::Tab));
    type_keys(&mut app, "sk-live-1234");
    assert!(!format!("{:?}", app.secrets_page).contains("sk-live-1234"));
    app.on_key(key(KeyCode::Tab));
    let action = app.on_key(key(KeyCode::Enter));
    assert!(
        !format!("{action:?}").contains("sk-live-1234"),
        "{action:?}"
    );
}

#[test]
fn closing_the_page_forgets_the_draft() {
    let mut app = page_with(&[]);
    app.on_key(key(KeyCode::Enter));
    app.on_key(key(KeyCode::Tab));
    type_keys(&mut app, "sk-live-1234");
    app.on_key(key(KeyCode::Esc));
    app.on_key(key(KeyCode::Esc));
    app.open_secrets_page();
    assert!(open_page(&app).form.is_none());
}

// ===== 用户输入的文本（docs/state/secrets.md *What the user types*）=====

/// 边界层留下的样子：`secrets` 已存，遮罩的那一半已交给 `App`
/// （`tui::bootstrap` 的 `seed_app`）。
fn redacting_app(secrets: &[(&str, &str)]) -> App {
    let mut store = SecretStore::new();
    for (name, value) in secrets {
        store
            .apply(&SecretDraft {
                original: None,
                name: (*name).to_string(),
                value: Some(SecretValue::new(*value)),
                context: String::new(),
            })
            .expect("a valid secret");
    }
    let mut app = App::new();
    app.set_secret_redactor(SecretRegistry::new(store).redactor());
    app
}

/// 存着 `ROOT_PASSWORD` = [`VALUE`] 的 [`redacting_app`]。
fn root_app() -> App {
    redacting_app(&[("ROOT_PASSWORD", VALUE)])
}

#[test]
fn enter_sends_a_typed_value_as_its_placeholder() {
    let mut app = root_app();
    type_str(
        &mut app,
        &format!("log in as root, the password is {VALUE}"),
    );
    let sent = format!("log in as root, the password is {MASKED}");
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::Submit(sent.clone())
    );
    // 边界层的 toast 报出这次发送遮住了什么 —— 只报一次。
    assert_eq!(app.take_masked_secrets(), ["ROOT_PASSWORD"]);
    assert!(app.take_masked_secrets().is_empty());
    // history.jsonl 保留的、↑ 取回的，都是发出去的内容。
    assert_eq!(app.take_unpersisted_inputs(), std::slice::from_ref(&sent));
    app.on_key(key(KeyCode::Up));
    assert_eq!(app.editor.input.text(), sent);
}

#[test]
fn a_placeholder_the_user_typed_goes_out_as_typed() {
    // `secret` 本身是常见密码，也是每个占位符的一部分：用户从页面复制粘贴
    // 的那个占位符必须原样幸免。
    let mut app = redacting_app(&[("ROOT_PASSWORD", VALUE), ("DB_PASSWORD", "secret")]);
    let text = format!("use {MASKED} for root");
    type_str(&mut app, &text);
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::Submit(text));
    assert!(app.take_masked_secrets().is_empty(), "nothing was hidden");
}

#[test]
fn enter_mid_turn_steers_the_placeholder_into_the_running_turn() {
    let mut app = root_app();
    app.begin_stream();
    type_str(&mut app, &format!("sudo wants {VALUE}"));
    let sent = format!("sudo wants {MASKED}");
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::Steer(sent.clone()));
    assert_eq!(app.steered, [sent], "the row above the box shows it too");
    assert_eq!(app.take_masked_secrets(), ["ROOT_PASSWORD"]);
}

#[test]
fn tab_queues_the_placeholder_as_a_follow_up_turn() {
    let mut app = root_app();
    app.begin_stream();
    type_str(&mut app, &format!("then rotate {VALUE}"));
    assert_eq!(app.on_key(key(KeyCode::Tab)), Action::None);
    let queued = format!("then rotate {MASKED}");
    assert_eq!(app.composer.queued.back(), Some(&batch(&[queued.as_str()])));
    assert_eq!(app.take_masked_secrets(), ["ROOT_PASSWORD"]);
}

#[test]
fn a_shell_command_is_recorded_with_the_placeholder() {
    // 它的执行器会在 shell 看到之前把占位符展开回去（`tui::shell`），所以
    // 命令仍按输入的样子运行。
    let mut app = root_app();
    type_str(&mut app, &format!("!mysql -u root -p{VALUE}"));
    assert!(app.shell_mode);
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::RunShell(format!("mysql -u root -p{MASKED}"))
    );
    assert_eq!(
        app.take_unpersisted_inputs(),
        [format!("!mysql -u root -p{MASKED}")]
    );
    assert_eq!(app.take_masked_secrets(), ["ROOT_PASSWORD"]);
    // ……排在运行中的 `!` 命令后面时也一样。
    app.begin_shell("sleep 5");
    type_str(&mut app, &format!("!echo {VALUE}"));
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::None);
    assert_eq!(
        app.composer.queued.back(),
        Some(&QueuedTurn::Shell(format!("echo {MASKED}")))
    );
    assert_eq!(app.take_masked_secrets(), ["ROOT_PASSWORD"]);
}

#[test]
fn a_subagents_chat_and_follow_up_carry_the_placeholder() {
    let mut app = root_app();
    app.begin_stream();
    app.start_agent_group(false, &agent_specs(false));
    app.open_agent_view("a1");
    type_str(&mut app, &format!("the key is {VALUE}"));
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::AgentChat {
            id: "a1".to_string(),
            text: format!("the key is {MASKED}"),
        }
    );
    assert_eq!(app.take_masked_secrets(), ["ROOT_PASSWORD"]);
    type_str(&mut app, &format!("then test {VALUE}"));
    assert_eq!(app.on_key(key(KeyCode::Tab)), Action::None);
    assert_eq!(
        app.agent("a1").expect("the row").followups,
        [format!("then test {MASKED}")]
    );
    assert_eq!(app.take_masked_secrets(), ["ROOT_PASSWORD"]);
}

#[test]
fn a_large_paste_is_spliced_back_before_it_is_redacted() {
    let mut app = root_app();
    let filler = "x".repeat(zeroth_text::paste::LARGE_PASTE_CHAR_THRESHOLD);
    app.on_paste(&format!("{filler}\nroot: {VALUE}"));
    assert!(
        app.editor.input.text().starts_with("[Pasted Content"),
        "{}",
        app.editor.input.text()
    );
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::Submit(format!("{filler}\nroot: {MASKED}"))
    );
    assert_eq!(app.take_masked_secrets(), ["ROOT_PASSWORD"]);
}

#[test]
fn a_cleared_draft_is_recalled_with_the_placeholder() {
    let mut app = root_app();
    type_str(&mut app, &format!("oops {VALUE}"));
    assert_eq!(app.on_key(ctrl('c')), Action::None);
    assert!(
        app.editor.input.is_empty(),
        "the first Ctrl+C clears the draft"
    );
    assert!(
        app.take_masked_secrets().is_empty(),
        "a cleared draft was never sent, so no toast says it was hidden"
    );
    app.on_key(key(KeyCode::Up));
    assert_eq!(app.editor.input.text(), format!("oops {MASKED}"));
}

/// 一个单选问题；带 `previews` 时选项各自携带展开备注框的预览。
fn ask_request(previews: bool) -> AskRequest {
    let option = |label: &str| AskOption {
        label: label.to_string(),
        description: format!("{label} described"),
        preview: previews.then(|| format!("{label} preview")),
    };
    AskRequest {
        id: "ask_0".to_string(),
        questions: vec![AskQuestion {
            question: "Which login should I use?".to_string(),
            header: "Login".to_string(),
            options: vec![option("Key"), option("Agent"), option("None")],
            multi_select: false,
        }],
    }
}

/// 一个敲定回答的按键交给边界层的内容。
fn submitted(action: Action) -> Vec<zeroth_kernel::ask::AskAnswer> {
    let Action::ResolveAsk { decision, .. } = action else {
        panic!("expected the submission, got {action:?}");
    };
    let AskDecision::Submitted(answers) = decision else {
        panic!("expected answers");
    };
    answers
}

#[test]
fn an_answer_typed_into_a_question_carries_the_placeholder() {
    let mut app = root_app();
    app.open_ask(ask_request(false));
    app.on_key(key(KeyCode::Char('4'))); // `Type something.` 行
    assert!(app.ask().unwrap().editing());
    type_str(&mut app, &format!("use {VALUE}"));
    let answers = submitted(app.on_key(key(KeyCode::Enter)));
    assert_eq!(answers[0].labels, [format!("use {MASKED}")]);
    assert_eq!(app.take_masked_secrets(), ["ROOT_PASSWORD"]);
}

#[test]
fn a_note_typed_onto_a_question_carries_the_placeholder() {
    let mut app = root_app();
    app.open_ask(ask_request(true));
    app.on_key(key(KeyCode::Char('n')));
    type_str(&mut app, &format!("its passphrase is {VALUE}"));
    app.on_key(key(KeyCode::Esc));
    let note = format!("its passphrase is {MASKED}");
    assert_eq!(
        app.ask().unwrap().answers[0].notes,
        note,
        "kept, and shown again, redacted"
    );
    assert!(
        app.take_masked_secrets().is_empty(),
        "nothing is sent until the answer is"
    );
    let answers = submitted(app.on_key(key(KeyCode::Char('1'))));
    assert_eq!(answers[0].notes.as_deref(), Some(note.as_str()));
    assert_eq!(app.take_masked_secrets(), ["ROOT_PASSWORD"]);
}

#[test]
fn feedback_on_a_refused_call_carries_the_placeholder() {
    let mut app = root_app();
    let request = PermissionRequest {
        call_id: None,
        id: "p1".to_string(),
        kind: PermissionKind::Bash,
        target: "mysql -u root".to_string(),
        body: String::new(),
        detail: None,
        agent: None,
        agent_id: None,
    };
    app.open_permission(request.clone());
    app.on_key(key(KeyCode::Tab));
    type_str(&mut app, &format!("pass -p{VALUE}"));
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::ResolvePermission {
            request,
            decision: PermissionDecision::Deny(Some(format!("pass -p{MASKED}"))),
        }
    );
    assert_eq!(app.take_masked_secrets(), ["ROOT_PASSWORD"]);
}

#[test]
fn text_from_outside_the_composer_is_redacted_the_same_way() {
    // 命令行给出的 `[PROMPT]`（`tui::turn`）。
    let mut app = root_app();
    assert_eq!(
        app.redact_typed(format!("fix the login, it is {VALUE}")),
        format!("fix the login, it is {MASKED}")
    );
    assert_eq!(app.take_masked_secrets(), ["ROOT_PASSWORD"]);
}

#[test]
fn with_no_secrets_handed_over_what_the_user_types_is_untouched() {
    // 单元测试的默认状态，也是从未存过 secret 的会话。
    let mut app = App::new();
    type_str(&mut app, &format!("the password is {VALUE}"));
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::Submit(format!("the password is {VALUE}"))
    );
    assert!(app.take_masked_secrets().is_empty());
}

#[test]
fn an_answer_kept_with_esc_is_announced_only_once_submitted() {
    // Esc 保留用户敲的回答而不选中它 —— 什么都没发送，也就没什么可宣告 ——
    // 但字段里已经是占位符，即智能体将读到的样子。
    let mut app = root_app();
    app.open_ask(ask_request(false));
    app.on_key(key(KeyCode::Char('4')));
    type_str(&mut app, &format!("use {VALUE}"));
    app.on_key(key(KeyCode::Esc));
    assert_eq!(app.ask().unwrap().answers[0].other, format!("use {MASKED}"));
    assert!(app.take_masked_secrets().is_empty());
    // 重新打开并接受，唯一的问题随之落定：现在才算发出。
    app.on_key(key(KeyCode::Char('4')));
    assert_eq!(app.editor.input.text(), format!("use {MASKED}"));
    let answers = submitted(app.on_key(key(KeyCode::Enter)));
    assert_eq!(answers[0].labels, [format!("use {MASKED}")]);
    assert_eq!(app.take_masked_secrets(), ["ROOT_PASSWORD"]);
}

#[test]
fn an_answer_edited_away_from_its_placeholder_announces_nothing() {
    let mut app = root_app();
    app.open_ask(ask_request(false));
    app.on_key(key(KeyCode::Char('4')));
    type_str(&mut app, &format!("use {VALUE}"));
    app.on_key(key(KeyCode::Esc));
    app.on_key(key(KeyCode::Char('4')));
    app.on_key(ctrl('u'));
    type_str(&mut app, "use the agent");
    let answers = submitted(app.on_key(key(KeyCode::Enter)));
    assert_eq!(answers[0].labels, ["use the agent"]);
    assert!(
        app.take_masked_secrets().is_empty(),
        "nothing it sends was hidden"
    );
}

#[test]
fn a_declined_question_announces_nothing() {
    let mut app = root_app();
    app.open_ask(ask_request(false));
    app.on_key(key(KeyCode::Char('4')));
    type_str(&mut app, &format!("use {VALUE}"));
    app.on_key(key(KeyCode::Esc));
    let action = app.on_key(key(KeyCode::Esc));
    assert!(
        matches!(
            action,
            Action::ResolveAsk {
                decision: AskDecision::Declined,
                ..
            }
        ),
        "{action:?}"
    );
    assert!(app.take_masked_secrets().is_empty());
}

#[test]
fn a_question_that_times_out_announces_nothing() {
    // 用户不在：开着没填的条目不算回答，也没人会在那里读 toast。
    let mut app = root_app();
    app.open_ask(ask_request(false));
    app.on_key(key(KeyCode::Char('4')));
    type_str(&mut app, &format!("use {VALUE}"));
    let expired = app.expire_asks(std::time::Duration::from_secs(600));
    assert_eq!(expired.len(), 1);
    assert!(app.take_masked_secrets().is_empty());
}
