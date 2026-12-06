//! The `/secrets` page — its list, its add/edit form, the key grammar — and
//! how text the user types reaches the conversation with every stored value
//! swapped for a placeholder (`docs/state/secrets.md`).

use super::*;
use zeroth_kernel::ask::{AskDecision, AskOption, AskQuestion, AskRequest};
use zeroth_kernel::permission::{PermissionDecision, PermissionKind, PermissionRequest};
use zeroth_model::secrets::{SecretDraft, SecretMeta, SecretRegistry, SecretStore, SecretValue};

/// The stored value for `ROOT_PASSWORD` — what the user would otherwise type.
const RAW: &str = "hunter2-staging";

/// The stand-in that travels through the conversation.
const PLACEHOLDER: &str = "<secret:ROOT_PASSWORD>";

fn meta(name: &str, context: &str) -> SecretMeta {
    SecretMeta {
        context: context.to_string(),
        name: name.to_string(),
    }
}

/// An app holding `secrets`, with the page already open.
fn with_page(secrets: &[(&str, &str)]) -> App {
    let metas: Vec<SecretMeta> = secrets.iter().map(|(n, c)| meta(n, c)).collect();
    let mut app = App::new();
    app.set_secret_metas(metas);
    app.open_secrets_page();
    app
}

/// A live turn with one chunk already on screen.
fn turning() -> App {
    let mut app = App::new();
    app.begin_stream();
    app.push_chunk("streaming…");
    app
}

/// The `SaveSecret` action for a draft, spelled out for assertions.
fn save_draft(original: Option<&str>, name: &str, value: Option<&str>, context: &str) -> Action {
    Action::SaveSecret(SecretDraft {
        original: original.map(str::to_string),
        name: name.to_string(),
        value: value.map(SecretValue::new),
        context: context.to_string(),
    })
}

fn page(app: &App) -> &SecretsPage {
    app.secrets_page.as_ref().expect("the page should be open")
}

fn form(app: &App) -> &SecretForm {
    page(app).form.as_ref().expect("the form should be open")
}

fn tapping(app: &mut App, text: &str) {
    text.chars().for_each(|c| {
        app.on_key(key(KeyCode::Char(c)));
    });
}

fn send(app: &mut App, code: KeyCode) -> Action {
    app.on_key(key(code))
}

// ===== the command ==========================================================

#[test]
fn slash_secrets_opens_the_page() {
    let mut app = App::new();
    tapping(&mut app, "/secrets");
    assert!(app.command_menu.is_some());
    assert_eq!(send(&mut app, KeyCode::Enter), Action::OpenSecretsPage);
    assert!(app.secrets_page.is_some(), "the pure open happened");
    assert!(
        app.editor.input.is_empty(),
        "the /secrets token was consumed"
    );
    assert!(app.command_menu.is_none(), "the palette closed");
}

#[test]
fn the_palette_lists_secrets_before_quit() {
    let entry = COMMANDS
        .iter()
        .find(|c| c.name == "secrets")
        .expect("/secrets is registered");
    assert_eq!(entry.effect, CommandEffect::Secrets);
    assert!(
        entry.description.chars().count() <= 53,
        "{}",
        entry.description
    );
    assert_eq!(COMMANDS.last().map(|c| c.name.as_ref()), Some("quit"));
}

#[test]
fn slash_secrets_works_mid_turn() {
    let mut app = turning();
    tapping(&mut app, "/secrets");
    assert_eq!(send(&mut app, KeyCode::Enter), Action::OpenSecretsPage);
    assert!(app.is_streaming(), "the turn was not touched");
    assert!(app.secrets_page.is_some());
}

#[test]
fn opening_abandons_the_bands_that_share_the_composer() {
    let mut app = App::new();
    app.shortcuts_open = true;
    app.open_secrets_page();
    assert!(app.command_menu.is_none());
    assert!(!app.shortcuts_open, "the shortcuts band is gone");
    assert!(app.overlays.file_search.is_none());
    assert!(app.secrets_page.is_some());
}

// ===== the list =============================================================

#[test]
fn the_list_is_every_secret_then_the_add_row_and_wraps() {
    let mut app = with_page(&[("A", ""), ("B", "")]);
    assert_eq!(page(&app).selected, 0);
    // Down through both rows, onto the add row, and around to the top.
    for (code, want, why) in [
        (KeyCode::Down, 1, "the first secret"),
        (KeyCode::Down, 2, "the add row closes the list"),
        (KeyCode::Down, 0, "and wraps back to the top"),
        (KeyCode::Up, 2, "Up wraps to the add row"),
        (KeyCode::Home, 0, "Home jumps to the top"),
        (KeyCode::End, 2, "End jumps to the add row"),
    ] {
        send(&mut app, code);
        assert_eq!(page(&app).selected, want, "{why}");
    }
}

#[test]
fn an_empty_store_opens_on_the_add_row() {
    let mut app = with_page(&[]);
    assert_eq!(page(&app).selected, 0);
    assert_eq!(send(&mut app, KeyCode::Enter), Action::None);
    let draft = form(&app);
    assert_eq!(draft.focus, SecretField::Name);
    assert_eq!(draft.original, None);
}

#[test]
fn n_opens_a_new_secret_from_any_row() {
    let mut app = with_page(&[("A", "")]);
    send(&mut app, KeyCode::Char('n'));
    assert_eq!(form(&app).original, None);
    assert!(form(&app).name.is_empty());
}

#[test]
fn a_shrinking_store_keeps_the_selection_on_the_page() {
    let mut app = with_page(&[("A", ""), ("B", ""), ("C", "")]);
    send(&mut app, KeyCode::End);
    app.set_secret_metas(vec![meta("A", "")]);
    assert_eq!(page(&app).selected, 1, "clamped to the add row");
}

// ===== the form =============================================================

#[test]
fn a_typed_name_normalizes_as_it_goes() {
    let mut app = with_page(&[]);
    send(&mut app, KeyCode::Enter);
    tapping(&mut app, "root password!");
    assert_eq!(form(&app).name.text(), "ROOT_PASSWORD");
    send(&mut app, KeyCode::Backspace);
    assert_eq!(form(&app).name.text(), "ROOT_PASSWOR");
}

#[test]
fn the_value_takes_every_character() {
    let mut app = with_page(&[]);
    send(&mut app, KeyCode::Enter);
    send(&mut app, KeyCode::Tab);
    assert_eq!(form(&app).focus, SecretField::Value);
    tapping(&mut app, "p4ss word!");
    assert_eq!(form(&app).value.expose(), "p4ss word!");
    send(&mut app, KeyCode::Backspace);
    assert_eq!(form(&app).value.expose(), "p4ss word");
    app.on_key(ctrl('u'));
    assert!(
        form(&app).value.expose().is_empty(),
        "Ctrl+U clears the field"
    );
}

#[test]
fn tab_and_the_arrows_move_between_the_fields() {
    let mut app = with_page(&[]);
    send(&mut app, KeyCode::Enter);
    for (key, want, why) in [
        (KeyCode::Tab, SecretField::Value, "Tab enters the value"),
        (
            KeyCode::Down,
            SecretField::Context,
            "Down continues to context",
        ),
        (KeyCode::Tab, SecretField::Name, "Tab wraps around"),
    ] {
        send(&mut app, key);
        assert_eq!(form(&app).focus, want, "{why}");
    }
    app.on_key(backtab());
    assert_eq!(form(&app).focus, SecretField::Context);
    send(&mut app, KeyCode::Up);
    assert_eq!(form(&app).focus, SecretField::Value);
}

#[test]
fn enter_moves_on_then_saves_from_the_last_field() {
    let mut app = with_page(&[]);
    send(&mut app, KeyCode::Enter);
    tapping(&mut app, "TOKEN");
    assert_eq!(send(&mut app, KeyCode::Enter), Action::None);
    assert_eq!(form(&app).focus, SecretField::Value);
    tapping(&mut app, "sk-live-1234");
    assert_eq!(send(&mut app, KeyCode::Enter), Action::None);
    assert_eq!(form(&app).focus, SecretField::Context);
    tapping(&mut app, "The staging API key");
    assert_eq!(
        send(&mut app, KeyCode::Enter),
        save_draft(None, "TOKEN", Some("sk-live-1234"), "The staging API key")
    );
    assert!(
        page(&app).form.is_some(),
        "the form waits for the boundary to confirm the save"
    );
}

#[test]
fn a_refused_draft_says_why_and_moves_to_the_field_at_fault() {
    let mut app = with_page(&[("TAKEN", "")]);
    send(&mut app, KeyCode::Char('n'));
    tapping(&mut app, "NEW");
    send(&mut app, KeyCode::Tab);
    tapping(&mut app, "abc");
    send(&mut app, KeyCode::Tab);
    assert_eq!(send(&mut app, KeyCode::Enter), Action::None);
    assert_eq!(
        form(&app).error.as_deref(),
        Some("Values need at least 4 characters.")
    );
    assert_eq!(form(&app).focus, SecretField::Value);
    // A further keystroke withdraws the complaint.
    tapping(&mut app, "d");
    assert_eq!(form(&app).error, None);
    // A duplicate name sends the focus back to the name field.
    app.on_key(key(KeyCode::BackTab));
    for _ in 0..3 {
        send(&mut app, KeyCode::Backspace);
    }
    tapping(&mut app, "TAKEN");
    send(&mut app, KeyCode::Tab);
    send(&mut app, KeyCode::Tab);
    assert_eq!(send(&mut app, KeyCode::Enter), Action::None);
    assert_eq!(form(&app).focus, SecretField::Name);
    assert_eq!(
        form(&app).error.as_deref(),
        Some("<secret:TAKEN> already exists.")
    );
}

#[test]
fn editing_prefills_everything_but_the_value() {
    let mut app = with_page(&[("TOKEN", "The old context")]);
    assert_eq!(send(&mut app, KeyCode::Enter), Action::None);
    let draft = form(&app);
    assert_eq!(draft.original.as_deref(), Some("TOKEN"));
    assert_eq!(draft.name.text(), "TOKEN");
    assert_eq!(draft.context.text(), "The old context");
    assert!(draft.value.is_empty(), "the value is never loaded back");
    // Saving unchanged reuses the stored value.
    send(&mut app, KeyCode::Tab);
    send(&mut app, KeyCode::Tab);
    assert_eq!(
        send(&mut app, KeyCode::Enter),
        save_draft(Some("TOKEN"), "TOKEN", None, "The old context")
    );
}

#[test]
fn a_confirmed_save_returns_to_the_list_on_the_saved_row() {
    let mut app = with_page(&[("A", "")]);
    send(&mut app, KeyCode::Char('n'));
    app.set_secret_metas(vec![meta("A", ""), meta("B", "")]);
    app.secret_saved("B");
    assert_eq!(page(&app).selected, 1, "the row of the saved secret");
    assert!(page(&app).form.is_none());
}

#[test]
fn a_failed_save_keeps_the_draft_and_says_why() {
    let mut app = with_page(&[]);
    send(&mut app, KeyCode::Enter);
    tapping(&mut app, "TOKEN");
    app.secret_save_failed("secrets.json won't parse — fix or move it, then try again");
    assert!(form(&app).error.as_deref().unwrap().contains("won't parse"));
    assert_eq!(form(&app).name.text(), "TOKEN", "the draft survives");
}

#[test]
fn esc_backs_out_of_the_form_then_closes_the_page() {
    let mut app = with_page(&[("A", "")]);
    send(&mut app, KeyCode::Char('n'));
    assert_eq!(send(&mut app, KeyCode::Esc), Action::None);
    assert!(page(&app).form.is_none(), "back to the list");
    assert_eq!(send(&mut app, KeyCode::Esc), Action::CloseSecretsPage);
    assert!(app.secrets_page.is_none());
}

#[test]
fn ctrl_c_closes_the_page_from_anywhere_and_never_quits() {
    let mut app = with_page(&[]);
    send(&mut app, KeyCode::Enter);
    assert_eq!(app.on_key(ctrl('c')), Action::CloseSecretsPage);
    assert!(app.secrets_page.is_none());
}

// ===== deletion and copying ================================================

#[test]
fn d_asks_before_it_deletes() {
    let mut app = with_page(&[("TOKEN", "")]);
    assert_eq!(send(&mut app, KeyCode::Char('d')), Action::None);
    assert_eq!(page(&app).confirm_delete.as_deref(), Some("TOKEN"));
    assert_eq!(
        send(&mut app, KeyCode::Char('d')),
        Action::DeleteSecret("TOKEN".into())
    );
    assert_eq!(page(&app).confirm_delete, None);
    // Any other key withdraws the question.
    send(&mut app, KeyCode::Delete);
    assert!(page(&app).confirm_delete.is_some(), "Delete asks too");
    send(&mut app, KeyCode::Down);
    assert_eq!(page(&app).confirm_delete, None);
}

#[test]
fn nothing_to_delete_or_copy_on_the_add_row() {
    let mut app = with_page(&[]);
    assert_eq!(send(&mut app, KeyCode::Char('d')), Action::None);
    assert_eq!(page(&app).confirm_delete, None);
    assert_eq!(send(&mut app, KeyCode::Char('c')), Action::None);
}

#[test]
fn c_copies_the_highlighted_placeholder() {
    let mut app = with_page(&[("TOKEN", "")]);
    assert_eq!(
        send(&mut app, KeyCode::Char('c')),
        Action::CopySecretPlaceholder("TOKEN".into())
    );
    assert!(app.secrets_page.is_some(), "the page stays open");
}

// ===== what the page owns ==================================================

#[test]
fn the_page_owns_every_key_and_the_composer_is_untouched() {
    let mut app = App::new();
    tapping(&mut app, "draft in progress");
    app.open_secrets_page();
    for code in [KeyCode::Char('x'), KeyCode::Char('/'), KeyCode::Backspace] {
        send(&mut app, code);
    }
    app.on_key(ctrl('o'));
    assert_eq!(
        app.nav.view,
        View::Conversation,
        "Ctrl+O is the page's, not the overlay's"
    );
    send(&mut app, KeyCode::Char('n'));
    tapping(&mut app, "secret stuff");
    assert_eq!(app.editor.input.text(), "draft in progress");
}

#[test]
fn a_paste_lands_in_the_focused_field_and_never_the_composer() {
    let mut app = with_page(&[]);
    send(&mut app, KeyCode::Enter);
    app.on_paste("my api-key");
    assert_eq!(form(&app).name.text(), "MY_API_KEY");
    send(&mut app, KeyCode::Tab);
    app.on_paste("sk-live-1234\n");
    assert_eq!(form(&app).value.expose(), "sk-live-1234\n");
    send(&mut app, KeyCode::Tab);
    app.on_paste("line one\nline two");
    assert_eq!(form(&app).context.text(), "line one line two");
    assert!(app.editor.input.is_empty(), "nothing reached the draft");
    assert!(app.command_menu.is_none());
}

#[test]
fn a_paste_on_the_list_goes_nowhere() {
    let mut app = with_page(&[("A", "")]);
    app.on_paste("sk-live-1234");
    assert!(app.editor.input.is_empty());
    assert!(page(&app).form.is_none());
}

#[test]
fn the_value_never_reaches_a_debug_print() {
    let mut app = with_page(&[]);
    send(&mut app, KeyCode::Enter);
    send(&mut app, KeyCode::Tab);
    tapping(&mut app, "sk-live-1234");
    assert!(!format!("{:?}", app.secrets_page).contains("sk-live-1234"));
    send(&mut app, KeyCode::Tab);
    let action = send(&mut app, KeyCode::Enter);
    assert!(
        !format!("{action:?}").contains("sk-live-1234"),
        "{action:?}"
    );
}

#[test]
fn closing_the_page_forgets_the_draft() {
    let mut app = with_page(&[]);
    send(&mut app, KeyCode::Enter);
    send(&mut app, KeyCode::Tab);
    tapping(&mut app, "sk-live-1234");
    send(&mut app, KeyCode::Esc);
    send(&mut app, KeyCode::Esc);
    app.open_secrets_page();
    assert!(page(&app).form.is_none());
}

// ===== text the user types (docs/state/secrets.md *What the user types*) ===

/// The state the boundary leaves behind: `secrets` stored, the masking half
/// handed to `App` (`tui::bootstrap`'s `seed_app`).
fn masked_app(secrets: &[(&str, &str)]) -> App {
    let mut store = SecretStore::new();
    secrets.iter().for_each(|(name, value)| {
        let draft = SecretDraft {
            value: Some(SecretValue::new(*value)),
            context: String::new(),
            name: (*name).to_string(),
            original: None,
        };
        store.apply(&draft).expect("a valid secret");
    });
    let mut app = App::new();
    app.set_secret_redactor(SecretRegistry::new(store).redactor());
    app
}

/// [`masked_app`] holding `ROOT_PASSWORD` = [`RAW`].
fn password_app() -> App {
    masked_app(&[("ROOT_PASSWORD", RAW)])
}

#[test]
fn enter_sends_a_typed_value_as_its_placeholder() {
    let mut app = password_app();
    type_str(&mut app, &format!("log in as root, the password is {RAW}"));
    let sent = format!("log in as root, the password is {PLACEHOLDER}");
    assert_eq!(send(&mut app, KeyCode::Enter), Action::Submit(sent.clone()));
    // The boundary's toast says what this send hid — exactly once.
    assert_eq!(app.take_masked_secrets(), ["ROOT_PASSWORD"]);
    assert!(app.take_masked_secrets().is_empty());
    // history.jsonl keeps, and ↑ recalls, what was actually sent.
    assert_eq!(app.take_unpersisted_inputs(), std::slice::from_ref(&sent));
    send(&mut app, KeyCode::Up);
    assert_eq!(app.editor.input.text(), sent);
}

#[test]
fn a_placeholder_the_user_typed_goes_out_as_typed() {
    // `secret` is itself a common password and part of every placeholder: the
    // one the user copies from the page must survive untouched.
    let mut app = masked_app(&[("ROOT_PASSWORD", RAW), ("DB_PASSWORD", "secret")]);
    let text = format!("use {PLACEHOLDER} for root");
    type_str(&mut app, &text);
    assert_eq!(send(&mut app, KeyCode::Enter), Action::Submit(text));
    assert!(app.take_masked_secrets().is_empty(), "nothing was hidden");
}

#[test]
fn enter_mid_turn_steers_the_placeholder_into_the_running_turn() {
    let mut app = password_app();
    app.begin_stream();
    type_str(&mut app, &format!("sudo wants {RAW}"));
    let sent = format!("sudo wants {PLACEHOLDER}");
    assert_eq!(send(&mut app, KeyCode::Enter), Action::Steer(sent.clone()));
    assert_eq!(app.steered, [sent], "the row above the box shows it too");
    assert_eq!(app.take_masked_secrets(), ["ROOT_PASSWORD"]);
}

#[test]
fn tab_queues_the_placeholder_as_a_follow_up_turn() {
    let mut app = password_app();
    app.begin_stream();
    type_str(&mut app, &format!("then rotate {RAW}"));
    assert_eq!(send(&mut app, KeyCode::Tab), Action::None);
    let queued = format!("then rotate {PLACEHOLDER}");
    assert_eq!(app.composer.queued.back(), Some(&batch(&[queued.as_str()])));
    assert_eq!(app.take_masked_secrets(), ["ROOT_PASSWORD"]);
}

#[test]
fn a_shell_command_is_recorded_with_the_placeholder() {
    // Its executor expands the placeholder again before the shell sees it
    // (`tui::shell`), so the command still runs as typed.
    let mut app = password_app();
    type_str(&mut app, &format!("!mysql -u root -p{RAW}"));
    assert!(app.shell_mode);
    assert_eq!(
        send(&mut app, KeyCode::Enter),
        Action::RunShell(format!("mysql -u root -p{PLACEHOLDER}"))
    );
    assert_eq!(
        app.take_unpersisted_inputs(),
        [format!("!mysql -u root -p{PLACEHOLDER}")]
    );
    assert_eq!(app.take_masked_secrets(), ["ROOT_PASSWORD"]);
    // …the same when it queues behind a running `!` command.
    app.begin_shell("sleep 5");
    type_str(&mut app, &format!("!echo {RAW}"));
    assert_eq!(send(&mut app, KeyCode::Enter), Action::None);
    assert_eq!(
        app.composer.queued.back(),
        Some(&QueuedTurn::Shell(format!("echo {PLACEHOLDER}")))
    );
    assert_eq!(app.take_masked_secrets(), ["ROOT_PASSWORD"]);
}

#[test]
fn a_subagents_chat_and_follow_up_carry_the_placeholder() {
    let mut app = password_app();
    app.begin_stream();
    app.start_agent_group(false, &agent_specs(false));
    app.open_agent_view("a1");
    type_str(&mut app, &format!("the key is {RAW}"));
    assert_eq!(
        send(&mut app, KeyCode::Enter),
        Action::AgentChat {
            id: "a1".to_string(),
            text: format!("the key is {PLACEHOLDER}"),
        }
    );
    assert_eq!(app.take_masked_secrets(), ["ROOT_PASSWORD"]);
    type_str(&mut app, &format!("then test {RAW}"));
    assert_eq!(send(&mut app, KeyCode::Tab), Action::None);
    assert_eq!(
        app.agent("a1").expect("the row").followups,
        [format!("then test {PLACEHOLDER}")]
    );
    assert_eq!(app.take_masked_secrets(), ["ROOT_PASSWORD"]);
}

#[test]
fn a_large_paste_is_spliced_back_before_it_is_redacted() {
    let mut app = password_app();
    let filler = "x".repeat(zeroth_text::paste::LARGE_PASTE_CHAR_THRESHOLD);
    app.on_paste(&format!("{filler}\nroot: {RAW}"));
    assert!(
        app.editor.input.text().starts_with("[Pasted Content"),
        "{}",
        app.editor.input.text()
    );
    assert_eq!(
        send(&mut app, KeyCode::Enter),
        Action::Submit(format!("{filler}\nroot: {PLACEHOLDER}"))
    );
    assert_eq!(app.take_masked_secrets(), ["ROOT_PASSWORD"]);
}

#[test]
fn a_cleared_draft_is_recalled_with_the_placeholder() {
    let mut app = password_app();
    type_str(&mut app, &format!("oops {RAW}"));
    assert_eq!(app.on_key(ctrl('c')), Action::None);
    assert!(
        app.editor.input.is_empty(),
        "the first Ctrl+C clears the draft"
    );
    assert!(
        app.take_masked_secrets().is_empty(),
        "a cleared draft was never sent, so no toast says it was hidden"
    );
    send(&mut app, KeyCode::Up);
    assert_eq!(app.editor.input.text(), format!("oops {PLACEHOLDER}"));
}

/// A single-select question; with `with_previews`, each option carries a
/// preview that opens a notes box.
fn login_prompt(with_previews: bool) -> AskRequest {
    let option = |label: &str| AskOption {
        label: label.to_string(),
        description: format!("{label} described"),
        preview: with_previews.then(|| format!("{label} preview")),
    };
    let question = AskQuestion {
        options: vec![option("Key"), option("Agent"), option("None")],
        multi_select: false,
        header: "Login".to_string(),
        question: "Which login should I use?".to_string(),
    };
    AskRequest {
        questions: vec![question],
        id: "ask_0".to_string(),
    }
}

/// The answers a confirmed submission hands to the boundary.
fn answers_of(action: Action) -> Vec<zeroth_kernel::ask::AskAnswer> {
    if let Action::ResolveAsk { decision, .. } = action {
        if let AskDecision::Submitted(list) = decision {
            return list;
        }
        panic!("wanted submitted answers, found {decision:?}");
    }
    panic!("wanted a question resolution, found {action:?}");
}

#[test]
fn an_answer_typed_into_a_question_carries_the_placeholder() {
    let mut app = password_app();
    app.open_ask(login_prompt(false));
    send(&mut app, KeyCode::Char('4')); // the `Type something.` row
    assert!(app.ask().unwrap().editing());
    type_str(&mut app, &format!("use {RAW}"));
    let answers = answers_of(send(&mut app, KeyCode::Enter));
    assert_eq!(answers[0].labels, [format!("use {PLACEHOLDER}")]);
    assert_eq!(app.take_masked_secrets(), ["ROOT_PASSWORD"]);
}

#[test]
fn a_note_typed_onto_a_question_carries_the_placeholder() {
    let mut app = password_app();
    app.open_ask(login_prompt(true));
    send(&mut app, KeyCode::Char('n'));
    type_str(&mut app, &format!("its passphrase is {RAW}"));
    send(&mut app, KeyCode::Esc);
    let note = format!("its passphrase is {PLACEHOLDER}");
    assert!(
        app.take_masked_secrets().is_empty(),
        "nothing is sent until the answer is"
    );
    assert_eq!(
        app.ask().unwrap().answers[0].notes,
        note,
        "kept, and shown again, redacted"
    );
    let answers = answers_of(send(&mut app, KeyCode::Char('1')));
    assert_eq!(answers[0].notes.as_deref(), Some(note.as_str()));
    assert_eq!(app.take_masked_secrets(), ["ROOT_PASSWORD"]);
}

#[test]
fn feedback_on_a_refused_call_carries_the_placeholder() {
    let mut app = password_app();
    let request = PermissionRequest {
        kind: PermissionKind::Bash,
        target: "mysql -u root".to_string(),
        body: String::new(),
        id: "p1".to_string(),
        call_id: None,
        detail: None,
        agent: None,
        agent_id: None,
    };
    app.open_permission(request.clone());
    send(&mut app, KeyCode::Tab);
    type_str(&mut app, &format!("pass -p{RAW}"));
    assert_eq!(
        send(&mut app, KeyCode::Enter),
        Action::ResolvePermission {
            request,
            decision: PermissionDecision::Deny(Some(format!("pass -p{PLACEHOLDER}"))),
        }
    );
    assert_eq!(app.take_masked_secrets(), ["ROOT_PASSWORD"]);
}

#[test]
fn text_from_outside_the_composer_is_redacted_the_same_way() {
    // A `[PROMPT]` handed over by the command line (`tui::turn`).
    let mut app = password_app();
    assert_eq!(
        app.redact_typed(format!("fix the login, it is {RAW}")),
        format!("fix the login, it is {PLACEHOLDER}")
    );
    assert_eq!(app.take_masked_secrets(), ["ROOT_PASSWORD"]);
}

#[test]
fn with_no_secrets_handed_over_what_the_user_types_is_untouched() {
    // The default state of a unit test, and of a session that never stored a
    // secret.
    let mut app = App::new();
    type_str(&mut app, &format!("the password is {RAW}"));
    assert_eq!(
        send(&mut app, KeyCode::Enter),
        Action::Submit(format!("the password is {RAW}"))
    );
    assert!(app.take_masked_secrets().is_empty());
}

#[test]
fn an_answer_kept_with_esc_is_announced_only_once_submitted() {
    // Esc keeps the user's answer without selecting it — nothing was sent, so
    // nothing to announce — but the field already holds the placeholder, i.e.
    // what the agent will read.
    let mut app = password_app();
    app.open_ask(login_prompt(false));
    send(&mut app, KeyCode::Char('4'));
    type_str(&mut app, &format!("use {RAW}"));
    send(&mut app, KeyCode::Esc);
    assert_eq!(
        app.ask().unwrap().answers[0].other,
        format!("use {PLACEHOLDER}")
    );
    assert!(app.take_masked_secrets().is_empty());
    // Reopening and accepting settles the lone question: only now is it sent.
    send(&mut app, KeyCode::Char('4'));
    assert_eq!(app.editor.input.text(), format!("use {PLACEHOLDER}"));
    let answers = answers_of(send(&mut app, KeyCode::Enter));
    assert_eq!(answers[0].labels, [format!("use {PLACEHOLDER}")]);
    assert_eq!(app.take_masked_secrets(), ["ROOT_PASSWORD"]);
}

#[test]
fn an_answer_edited_away_from_its_placeholder_announces_nothing() {
    let mut app = password_app();
    app.open_ask(login_prompt(false));
    send(&mut app, KeyCode::Char('4'));
    type_str(&mut app, &format!("use {RAW}"));
    send(&mut app, KeyCode::Esc);
    send(&mut app, KeyCode::Char('4'));
    app.on_key(ctrl('u'));
    type_str(&mut app, "use the agent");
    let answers = answers_of(send(&mut app, KeyCode::Enter));
    assert!(
        app.take_masked_secrets().is_empty(),
        "nothing it sends was hidden"
    );
    assert_eq!(answers[0].labels, ["use the agent"]);
}

#[test]
fn a_declined_question_announces_nothing() {
    let mut app = password_app();
    app.open_ask(login_prompt(false));
    send(&mut app, KeyCode::Char('4'));
    type_str(&mut app, &format!("use {RAW}"));
    send(&mut app, KeyCode::Esc);
    let action = send(&mut app, KeyCode::Esc);
    let Action::ResolveAsk { decision, .. } = action else {
        panic!("Esc on a question must resolve it, got {action:?}");
    };
    assert!(matches!(decision, AskDecision::Declined), "{decision:?}");
    assert!(app.take_masked_secrets().is_empty());
}

#[test]
fn a_question_that_times_out_announces_nothing() {
    // The user is away: an open, unaccepted entry is no answer, and nobody
    // would read the toast anyway.
    let mut app = password_app();
    app.open_ask(login_prompt(false));
    send(&mut app, KeyCode::Char('4'));
    type_str(&mut app, &format!("use {RAW}"));
    let expired = app.expire_asks(std::time::Duration::from_secs(600));
    assert_eq!(expired.len(), 1);
    assert!(app.take_masked_secrets().is_empty());
}
