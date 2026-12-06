//! The inline `AskUserQuestion` overlay (`docs/tools/ask.md`): how opening it
//! borrows the composer, chip and row movement, single- and multi-select
//! submissions, the `Other` free-text row, notes, the Submit page, the queue
//! it forms with permission prompts, and expiry while idle.

use super::*;
use zeroth_kernel::ask::{AskAnswer, AskDecision, AskOption, AskQuestion, AskRequest};
use zeroth_kernel::permission::{PermissionKind, PermissionRequest};

const COFFEE_TEXT: &str = "What's your favorite way to drink coffee?";
const TOPICS_TEXT: &str =
    "Which of these tool features would you like to see demoed next? (pick any number)";

// ---- fixture builders ------------------------------------------------------

fn plain_choice(label: &str) -> AskOption {
    AskOption {
        description: format!("{label} described"),
        label: label.to_string(),
        preview: None,
    }
}

fn styled_choice(label: &str, description: &str, preview: &str) -> AskOption {
    AskOption {
        preview: Some(preview.to_string()),
        description: description.to_string(),
        label: label.to_string(),
    }
}

fn build_question(header: &str, text: &str, multi_select: bool, labels: &[&str]) -> AskQuestion {
    AskQuestion {
        header: header.to_string(),
        question: text.to_string(),
        multi_select,
        options: labels.iter().copied().map(plain_choice).collect(),
    }
}

fn coffee_question() -> AskQuestion {
    build_question(
        "Coffee style",
        COFFEE_TEXT,
        false,
        &["Black", "Latte", "Cold brew"],
    )
}

fn topics_question() -> AskQuestion {
    build_question(
        "Demo topics",
        TOPICS_TEXT,
        true,
        &["Preview panel", "Custom 'Other' input", "4-option question"],
    )
}

fn code_style_question() -> AskQuestion {
    AskQuestion {
        header: "Code style".to_string(),
        question: "Which code style do you prefer for a simple greeting function?".to_string(),
        multi_select: false,
        options: vec![
            styled_choice(
                "Arrow function",
                "Modern and terse",
                "const greet = (name) => {}",
            ),
            styled_choice("Function declaration", "Classic", "function greet(name) {}"),
        ],
    }
}

fn call(id: &str, questions: Vec<AskQuestion>) -> AskRequest {
    AskRequest {
        questions,
        id: id.to_string(),
    }
}

fn write_permission(id: &str) -> PermissionRequest {
    PermissionRequest {
        id: id.to_string(),
        kind: PermissionKind::Write,
        target: "a.py".to_string(),
        agent: None,
        agent_id: None,
        body: String::new(),
        call_id: None,
        detail: None,
    }
}

// ---- driving helpers -------------------------------------------------------

fn enter_chars(app: &mut App, text: &str) {
    text.chars().for_each(|c| {
        app.on_key(key(KeyCode::Char(c)));
    });
}

fn press(app: &mut App, code: KeyCode) -> Action {
    app.on_key(key(code))
}

fn press_char(app: &mut App, c: char) -> Action {
    press(app, KeyCode::Char(c))
}

fn resolved(action: Action) -> (String, AskDecision) {
    match action {
        Action::ResolveAsk { id, decision } => (id, decision),
        surprise => panic!("wanted a resolution, found {surprise:?}"),
    }
}

fn submitted(action: Action) -> Vec<AskAnswer> {
    match resolved(action).1 {
        AskDecision::Submitted(answers) => answers,
        surprise => panic!("wanted submitted answers, found {surprise:?}"),
    }
}

fn assert_labels(answer: &AskAnswer, expected: &[&str]) {
    assert_eq!(answer.labels, expected, "labels on the answer changed");
}

fn submit_index(question: &AskQuestion) -> usize {
    ask_rows(question)
        .iter()
        .position(|r| *r == AskRow::Confirm)
        .expect("multi-select pages always carry a Submit row")
}

fn walk_to_submit(app: &mut App, question: &AskQuestion) {
    let target = submit_index(question);
    let current = app.ask().expect("the overlay must be visible").row;
    (current..target).for_each(|_| {
        press(app, KeyCode::Down);
    });
}

// ---- opening and closing ---------------------------------------------------

#[test]
fn opening_borrows_the_draft_and_closing_hands_it_back() {
    let mut app = App::new();
    enter_chars(&mut app, "half a thought");
    app.open_ask(call("ask_0", vec![coffee_question()]));
    assert!(app.ask().is_some(), "the overlay must appear");
    assert_eq!(app.editor.input.text(), "", "opening empties the composer");

    let (id, verdict) = resolved(press(&mut app, KeyCode::Esc));
    assert_eq!(id, "ask_0");
    assert_eq!(verdict, AskDecision::Declined);
    assert!(app.ask().is_none(), "the overlay must be gone");
    assert_eq!(
        app.editor.input.text(),
        "half a thought",
        "the borrowed draft is returned"
    );
}

#[test]
fn ctrl_c_declines_just_like_esc() {
    let mut app = App::new();
    enter_chars(&mut app, "draft");
    app.open_ask(call("ask_0", vec![coffee_question()]));

    let (_, verdict) =
        resolved(app.on_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)));
    assert_eq!(verdict, AskDecision::Declined);
    assert_eq!(app.editor.input.text(), "draft", "draft still intact");
}

// ---- picking answers -------------------------------------------------------

#[test]
fn a_lone_question_submits_on_the_highlighted_option() {
    let mut app = App::new();
    app.open_ask(call("ask_0", vec![coffee_question()]));
    press(&mut app, KeyCode::Down); // the cursor sits on "Latte"

    let (id, verdict) = resolved(press(&mut app, KeyCode::Enter));
    assert_eq!(id, "ask_0");
    let AskDecision::Submitted(answers) = verdict else {
        panic!("wanted answers, found {verdict:?}");
    };
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].question, COFFEE_TEXT);
    assert_labels(&answers[0], &["Latte"]);
}

#[test]
fn number_keys_activate_their_rows() {
    let mut app = App::new();
    app.open_ask(call("ask_0", vec![coffee_question()]));
    assert_labels(&submitted(press_char(&mut app, '1'))[0], &["Black"]);

    let mut app = App::new();
    app.open_ask(call("ask_0", vec![coffee_question()]));
    let (_, verdict) = resolved(press_char(&mut app, '5'));
    assert_eq!(verdict, AskDecision::Chat);
}

#[test]
fn a_single_answer_advances_through_tabs_and_the_submit_page() {
    let mut app = App::new();
    app.open_ask(call("ask_0", vec![coffee_question(), topics_question()]));
    {
        let prompt = app.ask().unwrap();
        assert_eq!(prompt.tab, 0);
        assert!(prompt.has_submit_tab());
        assert_eq!(prompt.tab_count(), 3);
    }

    assert_eq!(press_char(&mut app, '1'), Action::None);
    assert_eq!(app.ask().unwrap().tab, 1);

    // Toggling rows on the multi-select page leaves the page in place.
    press_char(&mut app, '1');
    press_char(&mut app, '2');
    assert_eq!(app.ask().unwrap().tab, 1);
    {
        let picked = &app.ask().unwrap().answers[1];
        assert!(picked.selected.contains(&0) && picked.selected.contains(&1));
    }
    press_char(&mut app, '2');
    assert!(!app.ask().unwrap().answers[1].selected.contains(&1));
    press_char(&mut app, '2'); // toggle it on again

    // The Submit row is not numbered; walk the cursor onto it and confirm.
    walk_to_submit(&mut app, &topics_question());
    assert_eq!(press(&mut app, KeyCode::Enter), Action::None);
    assert!(
        app.ask().unwrap().on_submit_tab(),
        "confirming moved to the Submit page"
    );

    let answers = submitted(press(&mut app, KeyCode::Enter));
    assert_eq!(answers.len(), 2);
    assert_labels(&answers[0], &["Black"]);
    assert_labels(&answers[1], &["Preview panel", "Custom 'Other' input"]);
}

#[test]
fn tab_and_arrows_walk_the_chip_strip() {
    let mut app = App::new();
    app.open_ask(call("ask_0", vec![coffee_question(), topics_question()]));

    press(&mut app, KeyCode::Right);
    assert_eq!(app.ask().unwrap().tab, 1);
    press(&mut app, KeyCode::Right);
    assert!(app.ask().unwrap().on_submit_tab());
    press(&mut app, KeyCode::Right); // clamped at the end
    assert!(app.ask().unwrap().on_submit_tab());
    press(&mut app, KeyCode::Left);
    assert_eq!(app.ask().unwrap().tab, 1);

    for (code, expected_tab, why) in [
        (KeyCode::Tab, None, "Tab wraps around the last page"),
        (KeyCode::Tab, Some(0), "Tab returns to the first page"),
        (KeyCode::BackTab, Some(0), "BackTab stays on the first page"),
    ] {
        press(&mut app, code);
        match expected_tab {
            None => assert!(app.ask().unwrap().on_submit_tab(), "{why}"),
            Some(tab) => assert_eq!(app.ask().unwrap().tab, tab, "{why}"),
        }
    }
}

#[test]
fn an_empty_submit_lands_on_the_first_unanswered_question() {
    let mut app = App::new();
    app.open_ask(call("ask_0", vec![coffee_question(), topics_question()]));
    press(&mut app, KeyCode::Right);
    press(&mut app, KeyCode::Right);
    assert!(app.ask().unwrap().on_submit_tab());

    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Action::None,
        "there is nothing to submit"
    );
    assert_eq!(
        app.ask().unwrap().tab,
        0,
        "the overlay moved to the unanswered question"
    );

    press_char(&mut app, '1');
    press(&mut app, KeyCode::Right);
    assert!(app.ask().unwrap().on_submit_tab());
    let answers = submitted(press(&mut app, KeyCode::Enter));
    assert_eq!(answers.len(), 1, "only the answered question is sent");
}

#[test]
fn the_submit_pages_cancel_row_declines() {
    let mut app = App::new();
    app.open_ask(call("ask_0", vec![coffee_question(), topics_question()]));
    press_char(&mut app, '1');
    press(&mut app, KeyCode::Right);

    let (_, verdict) = resolved(press_char(&mut app, '2'));
    assert_eq!(verdict, AskDecision::Declined);
}

#[test]
fn the_row_highlight_wraps_both_ways() {
    let mut app = App::new();
    app.open_ask(call("ask_0", vec![coffee_question()]));
    let last = ask_rows(&coffee_question()).len() - 1;

    press(&mut app, KeyCode::Up);
    assert_eq!(app.ask().unwrap().row, last, "Up wrapped to the last row");
    press(&mut app, KeyCode::Down);
    assert_eq!(app.ask().unwrap().row, 0, "Down wrapped to the first row");
}

// ---- free text and notes ---------------------------------------------------

#[test]
fn free_text_on_the_other_row_becomes_the_answer() {
    let mut app = App::new();
    app.open_ask(call("ask_0", vec![coffee_question()]));

    assert_eq!(press_char(&mut app, '4'), Action::None);
    assert!(app.ask().unwrap().editing());
    enter_chars(&mut app, "My answer");
    assert_labels(
        &submitted(press(&mut app, KeyCode::Enter))[0],
        &["My answer"],
    );
}

#[test]
fn leaving_the_other_entry_keeps_the_text_unselected() {
    let mut app = App::new();
    app.open_ask(call("ask_0", vec![coffee_question(), topics_question()]));
    press_char(&mut app, '4');
    enter_chars(&mut app, "half typed");

    press(&mut app, KeyCode::Esc);
    {
        let prompt = app.ask().unwrap();
        assert!(!prompt.editing(), "Esc returns to the row list");
        assert_eq!(prompt.answers[0].other, "half typed", "text is retained");
        assert!(!prompt.answers[0].other_chosen, "text is not selected");
    }
    assert!(app.ask().is_some(), "the overlay remains open");

    press_char(&mut app, '4');
    assert_eq!(
        app.editor.input.text(),
        "half typed",
        "reopening shows the kept text"
    );
}

#[test]
fn other_text_joins_a_multi_select_as_a_checked_row() {
    let mut app = App::new();
    app.open_ask(call("ask_0", vec![topics_question()]));
    press_char(&mut app, '1');
    press_char(&mut app, '4');
    enter_chars(&mut app, "My topic");

    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Action::None,
        "multi-select stays open after Other"
    );
    assert!(app.ask().unwrap().answers[0].other_chosen);

    walk_to_submit(&mut app, &topics_question());
    let answers = submitted(press(&mut app, KeyCode::Enter));
    assert_labels(&answers[0], &["Preview panel", "My topic"]);
}

#[test]
fn n_opens_notes_with_previews_and_attaches_them() {
    let mut app = App::new();
    app.open_ask(call("ask_0", vec![code_style_question()]));

    assert_eq!(press_char(&mut app, 'n'), Action::None);
    assert!(app.ask().unwrap().editing(), "n opens the notes editor");
    enter_chars(&mut app, "prefer terse");
    press(&mut app, KeyCode::Esc);
    assert_eq!(app.ask().unwrap().answers[0].notes, "prefer terse");

    let answers = submitted(press_char(&mut app, '1'));
    assert_eq!(answers[0].notes.as_deref(), Some("prefer terse"));
    assert_eq!(
        answers[0].preview.as_deref(),
        Some("const greet = (name) => {}"),
        "the selected option's preview travels with the annotation"
    );
}

#[test]
fn n_does_nothing_without_previews() {
    let mut app = App::new();
    app.open_ask(call("ask_0", vec![coffee_question()]));
    press_char(&mut app, 'n');
    assert!(
        !app.ask().unwrap().editing(),
        "without previews there is no notes editor"
    );
}

// ---- pasting ---------------------------------------------------------------

#[test]
fn shift_enter_and_ctrl_j_insert_newlines_that_survive() {
    let mut app = App::new();
    app.open_ask(call("ask_0", vec![coffee_question()]));
    press_char(&mut app, '4');
    enter_chars(&mut app, "first");
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT));
    enter_chars(&mut app, "second");
    app.on_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL));
    enter_chars(&mut app, "third");

    let answers = submitted(press(&mut app, KeyCode::Enter));
    assert_labels(&answers[0], &["first\nsecond\nthird"]);
}

#[test]
fn a_big_paste_shows_a_placeholder_then_expands() {
    let big = "y".repeat(1500);
    let mut app = App::new();
    app.open_ask(call("ask_0", vec![coffee_question()]));
    press_char(&mut app, '4');
    app.paste_into_ask(&big);
    assert_eq!(
        app.editor.input.text(),
        "[Pasted Content 1500 chars]",
        "the entry displays the short placeholder"
    );

    let answers = submitted(press(&mut app, KeyCode::Enter));
    assert_labels(&answers[0], &[big.as_str()]);
    assert!(app.pasted.is_empty(), "the entry's paste pair was consumed");
}

#[test]
fn entry_pastes_leave_the_borrowed_drafts_pairs_alone() {
    // A draft pasted before the overlay opens must keep its placeholder pair
    // for the eventual send, even while the entry accepts a paste of its own.
    let draft_big = "d".repeat(1200);
    let entry_big = "e".repeat(1500);
    let mut app = App::new();
    app.on_paste(&draft_big);
    assert_eq!(app.editor.input.text(), "[Pasted Content 1200 chars]");

    app.open_ask(call("ask_0", vec![coffee_question()]));
    press_char(&mut app, '4');
    app.paste_into_ask(&entry_big);
    assert!(matches!(
        press(&mut app, KeyCode::Enter),
        Action::ResolveAsk { .. }
    ));
    assert_eq!(
        app.editor.input.text(),
        "[Pasted Content 1200 chars]",
        "the draft is back with its placeholder intact"
    );
    assert_eq!(
        app.take_input(),
        draft_big,
        "the draft still expands through its own pair"
    );
}

#[test]
fn pasting_over_the_row_list_is_ignored() {
    let mut app = App::new();
    app.open_ask(call("ask_0", vec![coffee_question()]));
    app.paste_into_ask("stray paste");
    assert_eq!(
        app.editor.input.text(),
        "",
        "the hidden composer is untouched"
    );
    assert!(app.ask().is_some(), "the overlay is untouched too");
}

#[test]
fn backspace_removes_a_paste_placeholder_whole() {
    let mut app = App::new();
    app.open_ask(call("ask_0", vec![coffee_question()]));
    press_char(&mut app, '4');
    app.paste_into_ask(&"z".repeat(1100));
    assert!(app.editor.input.text().starts_with("[Pasted Content"));

    press(&mut app, KeyCode::Backspace);
    assert_eq!(
        app.editor.input.text(),
        "",
        "a single backspace cleared the placeholder"
    );
    assert!(app.pasted.is_empty(), "the pair was dropped as well");
}

// ---- queueing with permission prompts --------------------------------------

#[test]
fn an_ask_queues_behind_an_open_permission_prompt() {
    let mut app = App::new();
    app.open_permission(write_permission("perm_0"));
    app.open_ask(call("ask_0", vec![coffee_question()]));
    assert!(
        app.permission().is_some(),
        "the permission prompt keeps the screen"
    );
    assert!(app.ask().is_none(), "the ask is queued");

    press_char(&mut app, '1');
    assert!(app.permission().is_none());
    assert!(app.ask().is_some(), "the queued ask now opens");
}

#[test]
fn a_permission_queues_behind_an_open_ask() {
    let mut app = App::new();
    app.open_ask(call("ask_0", vec![coffee_question()]));
    app.open_permission(write_permission("perm_0"));
    assert!(app.ask().is_some(), "the ask keeps the screen");
    assert!(app.permission().is_none(), "the permission is queued");

    press_char(&mut app, '1');
    assert!(app.ask().is_none());
    assert!(
        app.permission().is_some(),
        "the queued permission now opens"
    );
}

#[test]
fn clearing_the_conversation_abandons_every_ask() {
    let mut app = App::new();
    app.open_ask(call("ask_0", vec![coffee_question()]));
    app.open_ask(call("ask_1", vec![coffee_question()]));
    app.clear_conversation();
    assert!(app.ask().is_none());

    let abandoned = app.take_abandoned_asks();
    for id in ["ask_0", "ask_1"] {
        assert!(
            abandoned.contains(&id.to_string()),
            "{id} missing from {abandoned:?}"
        );
    }
    assert!(
        app.take_abandoned_asks().is_empty(),
        "draining twice yields nothing"
    );
}

// ---- read-only overlays ----------------------------------------------------

#[test]
fn read_only_overlays_open_above_an_active_question() {
    // Same rule as the permission prompt: a question about the conversation
    // must not lock the views that display it.
    let mut app = App::new();
    enter_chars(&mut app, "half a thought");
    app.open_ask(call("ask_0", vec![coffee_question()]));

    for (chord, view, toggle) in [
        (ctrl('o'), View::ToolOutput, Action::ToggleToolView),
        (ctrl('d'), View::ContextDebug, Action::ToggleContextDebug),
    ] {
        assert_eq!(app.on_key(chord), toggle);
        assert_eq!(app.nav.view, view);
        assert!(app.ask().is_some(), "the question is still pending");
        assert_eq!(app.on_key(chord), toggle);
        assert_eq!(app.nav.view, View::Conversation);
    }

    assert_eq!(
        app.editor.input.text(),
        "",
        "the borrowed draft stayed borrowed"
    );
    assert!(!app.overlay_esc_backtracks(), "a backtrack is blocked");
}

#[test]
fn overlays_work_from_inside_the_free_text_entry() {
    // `Type something.` is a live editor field, like the permission prompt's
    // detail box: neither global chord edits text, so both open above it and
    // the typed text is still there on the way back.
    let mut app = App::new();
    app.open_ask(call("ask_0", vec![coffee_question()]));
    press_char(&mut app, '4');
    assert!(
        app.ask().is_some_and(AskPrompt::editing),
        "the Other entry must be open"
    );
    enter_chars(&mut app, "iced");

    for (chord, view) in [
        (ctrl('o'), View::ToolOutput),
        (ctrl('d'), View::ContextDebug),
    ] {
        app.on_key(chord);
        assert_eq!(app.nav.view, view, "{chord:?} opened its view");
        app.on_key(chord);
        assert_eq!(app.nav.view, View::Conversation);
        assert!(
            app.ask().is_some_and(AskPrompt::editing),
            "the entry survived {chord:?}"
        );
        assert_eq!(
            app.editor.input.text(),
            "iced",
            "the typed answer survived {chord:?}"
        );
    }
}

#[test]
fn every_other_ctrl_chord_stays_blocked_by_the_question() {
    let mut app = App::new();
    app.open_ask(call("ask_0", vec![coffee_question()]));
    for c in ['z', 'r', 't', 'v'] {
        assert_eq!(app.on_key(ctrl(c)), Action::None, "ctrl+{c} leaked");
        assert_eq!(app.nav.view, View::Conversation);
        assert!(app.ask().is_some());
    }
}

#[test]
fn the_footer_selection_is_hidden_with_the_question_and_stays_hidden() {
    // `open_permission` behaves the same way: a question covering the footer
    // must not let the lit ↓ indicator come back armed on close.
    let mut app = app_with_shells(&["sleep 30"]);
    press(&mut app, KeyCode::Down);
    assert!(
        app.background_focused(),
        "the footer indicator must be lit first"
    );

    app.open_ask(call("ask_0", vec![coffee_question()]));
    assert!(!app.background_focused());
    press(&mut app, KeyCode::Esc);
    assert!(app.ask().is_none());
    assert!(
        !app.background_focused(),
        "the selection does not come back armed"
    );
}

// ---- idle expiry -----------------------------------------------------------

#[test]
fn an_idle_question_expires_and_returns_its_draft() {
    let mut app = App::new();
    enter_chars(&mut app, "half a thought");
    app.open_ask(call("ask_0", vec![coffee_question()]));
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
    assert!(app.ask().is_none(), "the overlay closed");
    assert!(!app.has_pending_asks());
    assert_eq!(
        app.editor.input.text(),
        "half a thought",
        "the draft was handed back"
    );
    assert!(
        app.expire_asks(after).is_empty(),
        "a second expiry finds nothing"
    );
}

#[test]
fn an_expiry_carries_answers_given_before_the_user_left() {
    let mut app = App::new();
    app.open_ask(call("ask_0", vec![coffee_question(), topics_question()]));
    press_char(&mut app, '2'); // Latte, onto the topics page

    let after = std::time::Duration::from_secs(3);
    let resolutions = app.expire_asks(after);
    assert_eq!(resolutions.len(), 1, "found {resolutions:?}");
    let (id, decision) = &resolutions[0];
    let AskDecision::TimedOut {
        answers,
        after: waited,
    } = decision
    else {
        panic!("wanted a timeout, found {decision:?}");
    };
    assert_eq!(id, "ask_0");
    assert_eq!(*waited, after);
    assert_eq!(answers.len(), 1, "only the answered question is carried");
    assert_eq!(answers[0].question, coffee_question().question);
    assert_eq!(answers[0].labels, vec!["Latte".to_string()]);
}

#[test]
fn an_expiry_mid_entry_discards_unaccepted_text_and_its_paste() {
    // The Other entry is open with a large paste when the user leaves; nothing
    // there was accepted, so nothing is an answer: the entry's paste pair goes
    // away while the draft keeps its own.
    let draft_big = "d".repeat(1200);
    let mut app = App::new();
    app.on_paste(&draft_big);
    app.open_ask(call("ask_0", vec![coffee_question()]));
    press_char(&mut app, '4');
    app.paste_into_ask(&"e".repeat(1500));

    let resolutions = app.expire_asks(std::time::Duration::from_secs(600));
    assert!(
        matches!(
            resolutions.as_slice(),
            [(_, AskDecision::TimedOut { answers, .. })] if answers.is_empty()
        ),
        "found {resolutions:?}"
    );
    assert_eq!(app.editor.input.text(), "[Pasted Content 1200 chars]");
    assert_eq!(app.pasted.len(), 1, "only the draft's pair remains");
    assert_eq!(app.take_input(), draft_big);
}

#[test]
fn expiry_frees_a_question_queued_behind_a_permission_prompt() {
    // A background agent's permission prompt owns the screen and the user is
    // away: the queued question expires too, letting that agent continue, while
    // the prompt still waits for the user.
    let mut app = App::new();
    app.open_permission(write_permission("perm_0"));
    app.open_ask(call("ask_0", vec![coffee_question()]));
    assert!(app.has_pending_asks(), "a queued question is pending");

    let resolutions = app.expire_asks(std::time::Duration::from_secs(600));
    assert_eq!(resolutions.len(), 1);
    assert_eq!(resolutions[0].0, "ask_0");
    assert!(app.permission().is_some(), "the prompt is untouched");
    assert!(!app.has_pending_asks());

    press_char(&mut app, '1');
    assert!(app.permission().is_none());
    assert!(app.ask().is_none(), "nothing stale opens afterwards");
}

#[test]
fn expiry_reveals_the_permission_waiting_behind_the_question() {
    let mut app = App::new();
    app.open_ask(call("ask_0", vec![coffee_question()]));
    app.open_permission(write_permission("perm_0"));

    let resolutions = app.expire_asks(std::time::Duration::from_secs(600));
    assert_eq!(resolutions.len(), 1);
    assert!(app.ask().is_none());
    assert!(
        app.permission().is_some(),
        "the queued permission now shows"
    );
}

#[test]
fn the_countdown_only_attaches_to_the_open_question() {
    let mut app = App::new();
    // With nothing open this must be a no-op, not a stale value for the next
    // question.
    app.set_ask_remaining(Some(std::time::Duration::from_secs(5)));
    app.open_ask(call("ask_0", vec![coffee_question()]));
    assert_eq!(
        app.ask().unwrap().remaining,
        None,
        "the boundary injects it on each draw"
    );

    app.set_ask_remaining(Some(std::time::Duration::from_secs(581)));
    assert_eq!(
        app.ask().unwrap().remaining,
        Some(std::time::Duration::from_secs(581))
    );
    app.set_ask_remaining(None);
    assert_eq!(app.ask().unwrap().remaining, None);
}
