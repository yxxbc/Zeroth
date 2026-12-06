//! The inline tool-permission prompt (`docs/state/permissions.md`): opening it
//! stashes the composer, its key table, the amend strip, and the queue.

use super::*;
use zeroth_kernel::permission::{
    PermissionDecision, PermissionKind, PermissionMode, PermissionRequest,
};

fn permission_request(
    id: &str,
    kind: PermissionKind,
    target: &str,
    body: &str,
) -> PermissionRequest {
    PermissionRequest {
        call_id: None,
        id: id.to_string(),
        target: target.to_string(),
        kind,
        body: body.to_string(),
        detail: None,
        agent: None,
        agent_id: None,
    }
}

fn file_ask(id: &str) -> PermissionRequest {
    permission_request(id, PermissionKind::Write, "hello.py", "")
}

fn command_ask(id: &str) -> PermissionRequest {
    permission_request(id, PermissionKind::Bash, "python3 script.py", "")
}

/// Taps `text` into the app through the real composer path, char by char.
fn tap_text(app: &mut App, text: &str) {
    for c in text.chars() {
        app.on_key(key(KeyCode::Char(c)));
    }
}

fn highlighted(app: &App) -> usize {
    app.permission().expect("a prompt must be showing").selected
}

fn permission_action(request: PermissionRequest, decision: PermissionDecision) -> Action {
    Action::ResolvePermission { request, decision }
}

// ---- borrowing and returning the composer ---------------------------------

/// A request borrows the composer only for as long as it is on screen.
#[test]
fn a_request_borrows_the_composer_and_returns_the_draft() {
    // The whole point of stashing: a prompt that lands while a sentence is
    // half-typed must not swallow that sentence.
    let mut app = App::new();
    tap_text(&mut app, "half a thought");
    app.open_permission(file_ask("p1"));
    assert!(app.permission().is_some());
    assert_eq!(
        app.editor.input.text(),
        "",
        "the prompt needs the composer empty"
    );
    app.on_key(key(KeyCode::Char('1')));
    assert!(app.permission().is_none());
    assert_eq!(
        app.editor.input.text(),
        "half a thought",
        "the draft was handed back"
    );
    assert_eq!(app.editor.input.cursor(), "half a thought".len());
}

/// A draft typed in shell mode returns to shell mode.
#[test]
fn a_shell_draft_returns_in_shell_mode() {
    let mut app = App::new();
    tap_text(&mut app, "!ls -la");
    assert!(app.shell_mode, "the leading `!` switched modes");
    app.open_permission(command_ask("p1"));
    assert!(!app.shell_mode, "a prompt is not a shell composer");
    app.on_key(key(KeyCode::Char('3')));
    assert!(app.shell_mode, "shell mode returned with the draft");
    assert_eq!(app.editor.input.text(), "ls -la");
}

/// While the prompt is up it receives every keystroke.
#[test]
fn the_prompt_receives_every_key_while_open() {
    let mut app = App::new();
    app.open_permission(file_ask("p1"));
    // An unbound printable key neither types nor closes the prompt.
    app.on_key(key(KeyCode::Char('z')));
    assert!(app.permission().is_some());
    assert_eq!(app.editor.input.text(), "");
    // Nor can the command palette be summoned underneath it.
    app.on_key(key(KeyCode::Char('/')));
    assert!(app.command_menu.is_none());
}

/// Opening the prompt tears down every band it paints over.
#[test]
fn opening_a_prompt_dismisses_the_covered_bands() {
    let mut app = App::new();
    app.shortcuts_open = true;
    tap_text(&mut app, "/he");
    assert!(app.command_menu.is_some());
    app.open_permission(file_ask("p1"));
    assert!(app.command_menu.is_none());
    assert!(!app.shortcuts_open);
    assert!(app.overlays.file_search.is_none());
}

// ---- choosing an option ----------------------------------------------------

/// Arrow keys walk the option list, wrapping at both ends.
#[test]
fn arrows_walk_the_options_and_wrap() {
    let mut app = App::new();
    app.open_permission(file_ask("p1"));
    assert_eq!(highlighted(&app), 0, "Yes starts highlighted");
    for (code, want, why) in [
        (KeyCode::Up, 2, "Up from the top lands on No"),
        (KeyCode::Down, 0, "Down from the bottom returns to Yes"),
        (KeyCode::Down, 1, "Down steps to the middle"),
        (KeyCode::Down, 2, "Down reaches No"),
    ] {
        app.on_key(key(code));
        assert_eq!(highlighted(&app), want, "{why}");
    }
}

/// Enter resolves whichever option the highlight sits on.
#[test]
fn enter_resolves_the_highlighted_option() {
    let mut app = App::new();
    app.open_permission(file_ask("p1"));
    app.on_key(key(KeyCode::Down));
    let action = app.on_key(key(KeyCode::Enter));
    assert_eq!(
        action,
        permission_action(file_ask("p1"), PermissionDecision::ApproveAlways)
    );
    assert!(
        app.permission().is_none(),
        "resolving takes the prompt down"
    );
}

/// Digit keys answer without moving the highlight first.
#[test]
fn digits_answer_directly() {
    let choices = [
        ('1', PermissionDecision::Approve),
        ('2', PermissionDecision::ApproveAlways),
        ('3', PermissionDecision::Deny(None)),
    ];
    for (ch, decision) in choices {
        let mut app = App::new();
        app.open_permission(file_ask("p1"));
        assert_eq!(
            app.on_key(key(KeyCode::Char(ch))),
            permission_action(file_ask("p1"), decision),
            "digit {ch}"
        );
    }
}

/// The old bare `a` shortcut is gone for good.
#[test]
fn a_bare_a_answers_nothing() {
    // `a` vanished together with its `(a)` hint: answers now need a digit or
    // ↑/↓ plus Enter, because a bare letter is one slip away from a permanent
    // approval.
    let mut app = App::new();
    app.open_permission(command_ask("p1"));
    assert_eq!(app.on_key(key(KeyCode::Char('a'))), Action::None);
    assert!(app.permission().is_some(), "the prompt keeps waiting");
}

/// On a file prompt Shift+Tab is the remember option.
#[test]
fn shift_tab_answers_a_file_prompt_with_remember() {
    // Option 2 on a write prompt *is* the switch to edit mode, and Shift+Tab
    // is the mode-switch key — so on a file prompt it picks that option (its
    // label even says `… during this session (shift+tab)`).
    let mut app = App::new();
    app.set_permission_mode(Some(PermissionMode::Manual));
    app.open_permission(file_ask("p1"));
    assert_eq!(
        app.on_key(backtab()),
        permission_action(file_ask("p1"), PermissionDecision::ApproveAlways)
    );
    assert!(app.permission().is_none(), "the prompt has been answered");
}

/// On a bash prompt Shift+Tab flips the mode and keeps the prompt up.
#[test]
fn shift_tab_on_a_command_prompt_flips_the_mode_and_keeps_asking() {
    // This mode never overrides a command, so the prompt stays: Shift+Tab
    // only turns the stance (the event loop syncs it to the gate and sweeps
    // queued file requests now covered). Both encodings are bound — the old
    // BackTab and kitty's Tab+SHIFT.
    let mut app = App::new();
    app.set_permission_mode(Some(PermissionMode::Manual));
    app.open_permission(command_ask("p1"));
    assert_eq!(
        app.on_key(backtab()),
        Action::SetPermissionMode(PermissionMode::Edit)
    );
    assert_eq!(app.permission_mode(), Some(PermissionMode::Edit));
    assert!(app.permission().is_some(), "the command is still pending");
    assert_eq!(
        app.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::SHIFT)),
        Action::SetPermissionMode(PermissionMode::Auto)
    );
    assert!(
        app.permission().is_some(),
        "still pending — Tab+SHIFT never amends"
    );
}

/// From the composer Shift+Tab cycles through the permission modes.
#[test]
fn shift_tab_cycles_modes_from_the_composer() {
    // manual → edit → auto → master → manual, one press per step; each step
    // persists and shows a toast, and the footer's right edge tracks the
    // field. (The old Ctrl+A binding is now line-start in the text area.)
    let mut app = App::new();
    app.set_permission_mode(Some(PermissionMode::Manual));
    for expected in [
        PermissionMode::Edit,
        PermissionMode::Auto,
        PermissionMode::Master,
        PermissionMode::Manual,
    ] {
        assert_eq!(app.on_key(backtab()), Action::SetPermissionMode(expected));
        assert_eq!(app.permission_mode(), Some(expected));
    }
}

/// With permissions disabled Shift+Tab explains instead of switching.
#[test]
fn shift_tab_without_permissions_explains() {
    // ZEROTH_PERMISSIONS=0 means no gate, nobody to ask, no mode to cycle. A
    // silent no-op would read as a broken key, so a toast says why — the same
    // approach as cycle_thinking on non-reasoning models.
    let mut app = App::new();
    assert_eq!(app.permission_mode(), None);
    assert_eq!(
        app.on_key(backtab()),
        Action::Toast("Tool permissions are disabled".to_string())
    );
}

/// Esc interrupts the whole turn, not merely this call.
#[test]
fn esc_interrupts_the_turn_not_only_the_call() {
    // Esc means a plain interrupt (docs/input/interrupt.md); the abandoned
    // request is released at the gate by the event loop, so the tool thread
    // never stays parked.
    let mut app = App::new();
    tap_text(&mut app, "draft");
    app.open_permission(file_ask("p1"));
    assert_eq!(app.on_key(key(KeyCode::Esc)), Action::Interrupt);
    assert!(app.permission().is_none());
    assert_eq!(
        app.editor.input.text(),
        "draft",
        "the draft is still returned"
    );
    assert_eq!(app.take_abandoned_permissions(), vec!["p1".to_string()]);
    assert!(
        app.take_abandoned_permissions().is_empty(),
        "the queue was drained"
    );
}

/// Ctrl+C cancels; it never quits from inside a decision.
#[test]
fn ctrl_c_cancels_rather_than_quitting() {
    let mut app = App::new();
    app.open_permission(file_ask("p1"));
    let action = app.on_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert_eq!(action, Action::Interrupt, "never Quit");
    assert!(app.permission().is_none());
}

/// Dropping the queue frees every thread parked on it.
#[test]
fn dropping_the_queue_frees_every_waiter() {
    let mut app = App::new();
    app.open_permission(file_ask("p1"));
    app.open_permission(command_ask("p2"));
    app.clear_conversation();
    let mut ids = app.take_abandoned_permissions();
    ids.sort();
    assert_eq!(ids, vec!["p1".to_string(), "p2".to_string()]);
}

/// Clearing the conversation drops the prompt together with its queue.
#[test]
fn clearing_the_conversation_drops_prompt_and_queue() {
    let mut app = App::new();
    app.open_permission(file_ask("p1"));
    app.open_permission(command_ask("p2"));
    app.clear_conversation();
    assert!(app.permission().is_none());
    assert!(app.pending_permissions().is_empty());
}

// ---- the amend strip -------------------------------------------------------

/// Tab opens an empty amend strip; typing feedback then rejecting sends it.
#[test]
fn tab_opens_an_empty_amend_strip_and_enter_rejects_with_it() {
    let mut app = App::new();
    tap_text(&mut app, "the draft");
    app.open_permission(file_ask("p1"));
    app.on_key(key(KeyCode::Tab));
    assert!(app.permission().unwrap().amend, "the composer is back");
    assert_eq!(app.editor.input.text(), "", "…and starts out empty");
    tap_text(&mut app, "use pathlib instead");
    assert_eq!(app.editor.input.text(), "use pathlib instead");
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        permission_action(
            file_ask("p1"),
            PermissionDecision::Deny(Some("use pathlib instead".to_string()))
        )
    );
    assert_eq!(
        app.editor.input.text(),
        "the draft",
        "the original draft still returned"
    );
}

/// The amend strip keeps the terminal's line-editing shortcuts.
#[test]
fn the_amend_strip_takes_the_editing_shortcuts() {
    // The amend editor carries the readline key set too (shared with the ask
    // modal's entry — docs/input/textarea.md): Ctrl+A/E jump to either end,
    // Alt+B steps a word, Ctrl+W/U delete atomically around placeholders.
    let mut app = App::new();
    app.open_permission(file_ask("p1"));
    app.on_key(key(KeyCode::Tab));
    tap_text(&mut app, "use foo bar");
    for (chord, cursor, why) in [
        (ctrl('a'), 0, "ctrl+a goes to the line start"),
        (ctrl('e'), 11, "ctrl+e goes to the line end"),
        (
            alt(KeyCode::Char('b')),
            8,
            "alt+b steps to the start of \"bar\"",
        ),
    ] {
        app.on_key(chord);
        assert_eq!(app.editor.input.cursor(), cursor, "{why}");
    }
    app.on_key(ctrl('e'));
    app.on_key(ctrl('w'));
    assert_eq!(app.editor.input.text(), "use foo ", "ctrl+w killed \"bar\"");
    app.on_key(ctrl('u'));
    assert_eq!(
        app.editor.input.text(),
        "",
        "ctrl+u killed back to the line start"
    );
}

/// Esc inside the amend strip returns to the option list.
#[test]
fn esc_in_the_amend_strip_returns_to_the_options() {
    let mut app = App::new();
    app.open_permission(file_ask("p1"));
    app.on_key(key(KeyCode::Tab));
    tap_text(&mut app, "wait");
    assert_eq!(
        app.on_key(key(KeyCode::Esc)),
        Action::None,
        "Esc backs out rather than aborting"
    );
    assert!(!app.permission().expect("still showing").amend);
    assert_eq!(
        app.editor.input.text(),
        "",
        "the discarded feedback is gone"
    );
}

/// An empty amend strip rejects without feedback.
#[test]
fn an_empty_amend_strip_rejects_without_feedback() {
    let mut app = App::new();
    app.open_permission(file_ask("p1"));
    app.on_key(key(KeyCode::Tab));
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        permission_action(file_ask("p1"), PermissionDecision::Deny(None))
    );
}

// ---- queueing and sweeping -------------------------------------------------

/// A second request waits for the first to be answered.
#[test]
fn a_second_request_waits_for_the_first() {
    // Two agents can ask at once; the second thread just keeps blocking.
    let mut app = App::new();
    tap_text(&mut app, "draft");
    app.open_permission(file_ask("p1"));
    app.open_permission(command_ask("p2"));
    assert_eq!(app.permission().unwrap().request.id, "p1");
    app.on_key(key(KeyCode::Char('1')));
    assert_eq!(
        app.permission()
            .expect("the queued request opened")
            .request
            .id,
        "p2"
    );
    assert_eq!(
        app.editor.input.text(),
        "",
        "the composer still belongs to the prompt"
    );
    app.on_key(key(KeyCode::Char('1')));
    assert!(app.permission().is_none());
    assert_eq!(
        app.editor.input.text(),
        "draft",
        "the draft outlived both prompts"
    );
}

/// Ctrl+E requests an explanation, but only on command calls.
#[test]
fn ctrl_e_requests_an_explanation_only_for_commands() {
    let mut app = App::new();
    app.open_permission(command_ask("p1"));
    assert_eq!(
        app.on_key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL)),
        permission_action(command_ask("p1"), PermissionDecision::Explain)
    );
    // File prompts advertise no such hint, so the key does nothing there.
    let mut app = App::new();
    app.open_permission(file_ask("p2"));
    assert_eq!(
        app.on_key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL)),
        Action::None
    );
    assert!(app.permission().is_some());
}

/// No Ctrl+B hint is advertised while a prompt is up.
#[test]
fn the_ctrl_b_hint_stays_hidden_under_a_prompt() {
    // The prompt owns every key, so Ctrl+B does nothing there — the delayed
    // `(ctrl+b to run in background)` hint rides `command_elapsed`, so it
    // has to read as "nothing running" while a call waits for the user.
    let mut app = App::new();
    app.set_command_elapsed(Some(Duration::from_secs(30)));
    assert!(app.background_hint_elapsed().is_some());
    app.open_permission(command_ask("p1"));
    assert_eq!(app.background_hint_elapsed(), None);
    app.on_key(key(KeyCode::Char('1')));
    assert!(
        app.background_hint_elapsed().is_some(),
        "answering restores the clock"
    );
}

/// A standing approval sweeps every queued request it now covers.
#[test]
fn a_standing_approval_sweeps_what_it_covers() {
    // Parallel agents all ask before any one is answered, so "don't ask
    // again" must reach the queued ones too — otherwise three agents running
    // the same command ask three more times after you already said no.
    let mut app = App::new();
    tap_text(&mut app, "draft");
    app.open_permission(command_ask("p1"));
    app.open_permission(command_ask("p2"));
    app.open_permission(permission_request(
        "p3",
        PermissionKind::Bash,
        "rm -rf /",
        "",
    ));
    // Answer p1 with "always" (option 2); the loop then sweeps whatever the
    // new rule covers — here p2 (same command), never p3.
    app.on_key(key(KeyCode::Char('2')));
    let swept = app.drain_covered_permissions(&|r| r.target == "python3 script.py");
    assert_eq!(swept, vec!["p2".to_string()]);
    assert_eq!(
        app.permission().expect("p3 still asks").request.id,
        "p3",
        "an uncovered request is left alone"
    );
    app.on_key(key(KeyCode::Char('3')));
    assert_eq!(
        app.editor.input.text(),
        "draft",
        "the draft survived the sweep"
    );
}

/// The sweep walks over covered requests and lands on the first that still asks.
#[test]
fn the_sweep_lands_on_the_first_uncovered_request() {
    let mut app = App::new();
    app.open_permission(command_ask("p1"));
    app.open_permission(command_ask("p2"));
    app.open_permission(permission_request(
        "p3",
        PermissionKind::Bash,
        "rm -rf /",
        "",
    ));
    // Everything matching is released, the open prompt included.
    let mut swept = app.drain_covered_permissions(&|r| r.target == "python3 script.py");
    swept.sort();
    assert_eq!(swept, vec!["p1".to_string(), "p2".to_string()]);
    assert_eq!(app.permission().expect("p3 opened").request.id, "p3");
}

/// A sweep covering everything closes the prompt.
#[test]
fn a_sweep_covering_all_closes_the_prompt() {
    let mut app = App::new();
    app.open_permission(command_ask("p1"));
    app.open_permission(command_ask("p2"));
    let swept = app.drain_covered_permissions(&|_| true);
    assert_eq!(swept.len(), 2);
    assert!(app.permission().is_none());
    assert!(app.pending_permissions().is_empty());
}

// ===== what the model is told, then and later (docs/state/permissions.md) =====

/// Walks the whole amended-rejection round trip the way the event loop does:
/// the user's Tab answer goes through real key presses, resolves on a real
/// gate, hits the backend `approve` seam, and folds the resulting event back
/// into the `App` — returning the model-facing tool result plus the recorded
/// call.
///
/// The defect lived in this seam: below the gate everything was right, above
/// it only the cell text survived.
fn amended_rejection(feedback: &str) -> (String, ToolCall) {
    use zeroth_kernel::approval::approve_call;
    use zeroth_kernel::permission::PermissionGate;
    use zeroth_kernel::stream::{CancelToken, StreamEvent};
    use zeroth_tools::ToolCallRequest;

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    // Manual mode, so a write asks; the default auto mode would just run it.
    let gate = PermissionGate::new();
    gate.set_mode(zeroth_kernel::permission::PermissionMode::Manual);
    let cancel = CancelToken::new();
    let scratch = tempfile::tempdir().expect("tempdir");
    let path = scratch.path().join("hello.py");
    let call = ToolCallRequest {
        id: "c1".to_string(),
        name: "write".to_string(),
        arguments: serde_json::json!({ "path": path.to_str().unwrap(), "content": "x\n" })
            .to_string(),
    };
    // The backend thread parks on the gate, exactly as `run_agent` does.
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

    // The answer, through real keys: Tab, text, Enter.
    let mut app = App::new();
    app.begin_stream();
    app.open_permission(request);
    app.on_key(key(KeyCode::Tab));
    tap_text(&mut app, feedback);
    let Action::ResolvePermission { request, decision } = app.on_key(key(KeyCode::Enter)) else {
        panic!("Enter in the amend strip resolves the prompt");
    };
    gate.resolve(&request.id, decision);

    let zeroth_kernel::permission::Approval::Reject {
        display, result, ..
    } = waiter.join().unwrap()
    else {
        panic!("an amended answer is a rejection");
    };
    // …the loop folds the backend event into the app.
    app.start_tool("Write", "hello.py", None);
    let tool = app
        .reject_tool(&display, &result)
        .expect("the refused call resolves");
    (result, tool)
}

/// An amended rejection records precisely what the model was told.
#[test]
fn an_amended_rejection_records_what_the_model_hears() {
    let (result, tool) = amended_rejection("use pathlib instead");
    // What the backend feeds the model this round…
    assert!(
        result.contains("use pathlib instead"),
        "the live tool result carries the feedback: {result}"
    );
    // …is what the stored call replays verbatim.
    assert_eq!(tool.context_text(), result);
    assert_eq!(tool.status, ToolStatus::Failed);
}

/// The derived context replays the amended instructions on later turns.
#[test]
fn derived_context_replays_the_amended_instructions() {
    // The defect: the amended feedback reached the model for one round and
    // then vanished — the next turn rebuilds context from history, which only
    // kept `User rejected write to hello.py`. Ctrl+D showed the same gap.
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

// ===== read-only overlays stay reachable (docs/state/permissions.md) =====

/// Ctrl+O still opens the transcript above a pending prompt.
#[test]
fn ctrl_o_opens_the_transcript_above_a_prompt() {
    // The prompt asks about work already in the transcript, so both read-only
    // views must work above it: reading what you are about to approve is the
    // entire point of Ctrl+O here.
    let mut app = App::new();
    tap_text(&mut app, "half a thought");
    app.open_permission(file_ask("p1"));
    assert_eq!(app.on_key(ctrl('o')), Action::ToggleToolView);
    assert_eq!(app.nav.view, View::ToolOutput);
    assert!(app.permission().is_some(), "the prompt is still pending");
    // …and the overlay's own key keeps working while it is up.
    assert_eq!(app.on_key(ctrl('o')), Action::ToggleToolView);
    assert_eq!(app.nav.view, View::Conversation);
    assert!(
        app.permission().is_some(),
        "…and it is still pending on the way back"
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
        "…and returned afterwards"
    );
}

/// Ctrl+D still opens the context view above a pending prompt.
#[test]
fn ctrl_d_opens_the_context_view_above_a_prompt() {
    let mut app = App::new();
    app.open_permission(command_ask("p1"));
    assert_eq!(app.on_key(ctrl('d')), Action::ToggleContextDebug);
    assert_eq!(app.nav.view, View::ContextDebug);
    assert!(app.permission().is_some());
    assert_eq!(app.on_key(ctrl('d')), Action::ToggleContextDebug);
    assert_eq!(app.nav.view, View::Conversation);
    assert!(app.permission().is_some());
}

/// The same overlays are reachable from the amend strip.
#[test]
fn overlays_are_reachable_from_the_amend_strip() {
    // Tab's amend strip is a live editor, but Ctrl+O/Ctrl+D are not editing
    // keys: they open the same views and leave the typed feedback intact.
    let mut app = App::new();
    app.open_permission(file_ask("p1"));
    app.on_key(key(KeyCode::Tab));
    tap_text(&mut app, "use pathlib");
    assert_eq!(app.on_key(ctrl('o')), Action::ToggleToolView);
    assert_eq!(app.nav.view, View::ToolOutput);
    assert_eq!(app.on_key(ctrl('o')), Action::ToggleToolView);
    assert!(
        app.permission().is_some_and(|p| p.amend),
        "the strip is still open"
    );
    assert_eq!(
        app.editor.input.text(),
        "use pathlib",
        "the feedback survived"
    );
    assert_eq!(app.on_key(ctrl('d')), Action::ToggleContextDebug);
    assert_eq!(app.on_key(ctrl('d')), Action::ToggleContextDebug);
    assert_eq!(app.editor.input.text(), "use pathlib");
}

/// Every other Ctrl chord is still swallowed by the prompt.
#[test]
fn the_prompt_swallows_other_ctrl_chords() {
    // Only the two read-only overlays escape the modal — a stray Ctrl+key
    // must not reach the composer or resolve anything.
    let mut app = App::new();
    app.open_permission(file_ask("p1"));
    for c in ['z', 'r', 't', 'v'] {
        assert_eq!(app.on_key(ctrl(c)), Action::None, "ctrl+{c}");
        assert_eq!(app.nav.view, View::Conversation);
        assert!(app.permission().is_some());
    }
}

/// Esc inside an overlay must not backtrack while a prompt is up.
#[test]
fn a_prompt_blocks_overlay_esc_backtracking() {
    // A background agent can raise a prompt with no turn running; without
    // this guard, an idle Esc in an overlay would start a backtrack preview,
    // and Enter would rewind into the composer the prompt already stashed,
    // while the tool thread is still parked on the gate.
    let mut app = App::new();
    app.record_user_message("hi");
    app.begin_stream();
    app.finish_stream();
    app.end_turn(1);
    assert!(app.overlay_esc_backtracks(), "idle with a target");
    app.open_permission(command_ask("p1"));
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

/// The prompt takes the footer selection along with the composer.
#[test]
fn a_prompt_takes_the_footer_selection_too() {
    // Opening clears the bands hanging off the composer; the footer's ↓
    // selection hangs the same way, and the prompt covers the footer — so a
    // lit highlight would be invisible and unclearable (modal key routing
    // sits above it), and when the prompt closed it would still be armed:
    // the next Enter would open the manager instead of doing what the user
    // meant.
    let mut app = app_with_shells(&["sleep 30"]);
    app.on_key(key(KeyCode::Down));
    assert!(
        app.background_focused(),
        "precondition: the indicator is lit"
    );
    app.open_permission(command_ask("p1"));
    assert!(
        !app.background_focused(),
        "the prompt painted over the footer it was lit on"
    );
    app.on_key(key(KeyCode::Char('3')));
    assert!(app.permission().is_none());
    assert!(!app.background_focused(), "…and it does not return armed");
}

/// The classifier page stays reachable while the prompt is up.
#[test]
fn the_classifier_page_is_reachable_above_a_prompt() {
    // Ctrl+D escapes the modal, and once the view is up its own handler owns
    // the keys — modal routing only runs in the conversation view — so Tab
    // reaches the classifier page instead of the prompt's amend strip. That
    // matters here especially: a prompt in auto mode means the classifier
    // failed or never saw the call, and what it knows is exactly the question
    // being asked. The view is read-only; the parked tool thread keeps
    // waiting.
    let mut app = App::new();
    app.open_permission(command_ask("p1"));
    assert_eq!(app.on_key(ctrl('d')), Action::ToggleContextDebug);
    assert_eq!(app.nav.view, View::ContextDebug);
    assert_eq!(app.on_key(key(KeyCode::Tab)), Action::None);
    assert_eq!(app.pager.debug_page, DebugPage::Classifier);
    assert!(
        app.permission().is_some_and(|p| !p.amend),
        "the prompt is untouched — Tab did not open its amend strip"
    );
    assert_eq!(app.on_key(ctrl('d')), Action::ToggleContextDebug);
    assert_eq!(app.nav.view, View::Conversation);
    assert!(app.permission().is_some());
}

// --- mouse (docs/state/permissions.md) -------------------------------------

/// Clicking highlights an option; clicking the same one again answers it.
#[test]
fn a_click_highlights_and_the_second_click_answers() {
    // Deliberately two steps: click-to-answer would turn one stray click on
    // a destructive prompt into consent.
    let mut app = App::new();
    app.open_permission(command_ask("perm_click"));
    assert_eq!(app.permission().map(|p| p.selected), Some(0));

    assert_eq!(app.click_permission_option(2), Action::None);
    assert_eq!(
        app.permission().map(|p| p.selected),
        Some(2),
        "the first click only moves the highlight"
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

/// A click below the last option changes nothing.
#[test]
fn a_click_past_the_last_option_is_ignored() {
    let mut app = App::new();
    app.open_permission(command_ask("perm_oob"));
    assert_eq!(app.click_permission_option(9), Action::None);
    assert_eq!(app.permission().map(|p| p.selected), Some(0));
    assert!(
        app.permission().is_some(),
        "the prompt is still waiting for an answer"
    );
}

/// With no prompt up, clicks are ignored.
#[test]
fn a_click_without_a_prompt_is_ignored() {
    // The handler runs on every full-screen click; with nothing open there
    // is no option to hit and nothing to answer.
    let mut app = App::new();
    assert_eq!(app.click_permission_option(0), Action::None);
    assert!(app.permission().is_none());
}
