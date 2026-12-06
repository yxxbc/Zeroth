//! Message handling while a turn is running (`docs/input/queue.md`).
//!
//! Enter feeds the **live** turn — the text is steered in at the next round
//! boundary. Tab, and a `!` line, instead build **follow-up** batches that wait
//! for the current turn to finish.

use super::*;

/// A fresh app with an AI turn already streaming.
fn live_turn() -> App {
    let mut app = App::new();
    app.begin_stream();
    app
}

/// Put `text` in the composer and press Enter.
fn enter(app: &mut App, text: &str) {
    app.editor.input = TextArea::from_text(text);
    app.on_key(key(KeyCode::Enter));
}

/// Put `text` in the composer and press Tab.
fn tab(app: &mut App, text: &str) {
    app.editor.input = TextArea::from_text(text);
    app.on_key(key(KeyCode::Tab));
}

/// A one-message follow-up batch.
fn one(text: &str) -> QueuedTurn {
    batch(&[text])
}

/// A local `!` command entry.
fn shell(command: &str) -> QueuedTurn {
    QueuedTurn::Shell(command.to_string())
}

#[test]
fn record_queues_the_entry_for_persistence() {
    let mut history = InputHistory::default();
    history.record("git status");
    history.record("cargo test");
    assert_eq!(
        history.take_unpersisted(),
        ["git status", "cargo test"],
        "every real append is queued for the boundary to flush to disk"
    );
    assert!(
        history.take_unpersisted().is_empty(),
        "a second drain finds nothing left"
    );
}

#[test]
fn blank_and_duplicate_records_queue_nothing() {
    let mut history = InputHistory::default();
    history.record("");
    history.record("dup");
    history.record("dup"); // the neighbour repeats it, so it collapses
    assert_eq!(
        history.take_unpersisted(),
        ["dup"],
        "one real append queued; blank and repeated lines are skipped"
    );
}

#[test]
fn record_ephemeral_records_but_never_queues_for_disk() {
    let mut history = InputHistory::default();
    history.record_ephemeral("cleared draft");
    assert_eq!(
        history.up(),
        Some("cleared draft".to_string()),
        "an ephemeral entry is still reachable through ↑ this session"
    );
    assert!(
        history.take_unpersisted().is_empty(),
        "yet it never reaches the persistent file"
    );
}

#[test]
fn submitted_and_queued_inputs_are_persisted() {
    let mut app = App::new();
    submit(&mut app, "sent message");
    assert_eq!(
        app.take_unpersisted_inputs(),
        ["sent message"],
        "submitting while idle persists the text"
    );
}

#[test]
fn interrupt_turn_keeps_the_notice_when_a_message_is_queued() {
    // Queued follow-ups mean the user wants them delivered, so Esc must keep
    // the turn (notice and all) instead of undoing it — even with no output.
    let mut app = App::new();
    app.record_user_message("Hi");
    app.begin_stream();
    app.composer.queued.push_back(shell("ls"));
    let outcome = app.interrupt_turn(0).expect("a turn was active");
    assert!(
        matches!(
            outcome,
            InterruptedTurn::Kept {
                notice: Some(_),
                ..
            }
        ),
        "a queued follow-up rules the undo out"
    );
    assert!(
        app.editor.input.text().is_empty(),
        "nothing was put back into the composer"
    );
    assert!(
        roles(&app).contains(&Role::Error),
        "the interruption notice is in history"
    );
}

#[test]
fn a_full_batch_runs_in_order_leaving_three_history_tools_and_an_empty_queue() {
    // Run every call of the batch: each starts, then finishes, in order. The
    // result is three committed tool cells and a drained queue.
    let mut app = App::new();
    app.start_tool_batch(&ping_batch());
    for call in ping_batch() {
        app.start_tool(&call.name, &call.args, None);
        app.end_tool("done", true);
    }
    assert!(app.tool_queue().is_empty(), "every call has left the queue");
    let args: Vec<&str> = app
        .conversation
        .history
        .iter()
        .filter_map(|item| match item {
            HistoryItem::Tool(tool) => Some(tool.args.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        args,
        vec!["ping google.com", "ping facebook.com", "ping x.com"],
        "the cells are committed in the order requested"
    );
}

#[test]
fn enter_when_idle_submits_and_never_queues() {
    let mut app = App::new();
    app.editor.input = TextArea::from_text("hello");
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::Submit("hello".to_string())
    );
    assert!(
        app.composer.queued.is_empty(),
        "submitting while idle leaves the queue empty"
    );
}

#[test]
fn drain_next_batch_takes_the_front_batch_in_order_and_empties() {
    // The next turn consumes a batch as a unit. Three Enters against a turn
    // that ended without reading them form one multi-message batch on reclaim.
    let mut app = live_turn();
    for text in ["a", "b", "c"] {
        enter(&mut app, text);
    }
    app.reclaim_steered();
    assert_eq!(
        app.drain_next_batch(),
        Some(batch(&["a", "b", "c"])),
        "the newest submission batch comes out whole, oldest message first"
    );
    assert!(app.composer.queued.is_empty(), "nothing remains queued");
    assert!(app.drain_next_batch().is_none(), "a second drain is empty");
}

#[test]
fn tab_mid_turn_opens_a_new_follow_up_batch() {
    // Tab means the *other* mid-turn intent: unlike Enter's steering, each
    // Tab opens a batch of its own, run after everything already queued.
    let mut app = live_turn();
    tab(&mut app, "first");
    assert_eq!(
        app.editor.input.text(),
        "",
        "Tab consumes the draft just as Enter does"
    );
    tab(&mut app, "follow");
    assert_eq!(app.composer.queued.len(), 2, "two separate batches");
    assert_eq!(app.composer.queued[0], one("first"));
    assert_eq!(app.composer.queued[1], one("follow"));
    assert!(app.steered.is_empty(), "Tab never steers");
}

#[test]
fn tab_when_idle_does_not_queue() {
    // With no turn running there is nothing to queue behind; Tab does nothing.
    let mut app = App::new();
    app.editor.input = TextArea::from_text("hello");
    assert_eq!(app.on_key(key(KeyCode::Tab)), Action::None);
    assert!(app.composer.queued.is_empty(), "idle Tab queues nothing");
    assert_eq!(
        app.editor.input.text(),
        "hello",
        "the draft is left as it was"
    );
}

#[test]
fn alt_up_pulls_only_the_last_batch_into_the_composer_for_editing() {
    // Alt+Up (edit_queued_message's pop_back) retrieves the latest batch only:
    // with a reclaimed batch followed by a Tab batch, just the Tab one comes
    // back; the other stays queued.
    let mut app = live_turn();
    for text in ["hello", "world"] {
        enter(&mut app, text);
    }
    app.reclaim_steered(); // batch 1 = [hello, world]
    tab(&mut app, "deploy"); // batch 2 = [deploy]
    assert_eq!(app.on_key(alt(KeyCode::Up)), Action::None);
    assert_eq!(
        app.editor.input.text(),
        "deploy",
        "the latest batch returns alone"
    );
    assert_eq!(
        app.editor.input.cursor(),
        "deploy".len(),
        "the caret ends up ready for editing"
    );
    assert_eq!(app.composer.queued.len(), 1, "the older batch remains");
    assert_eq!(
        app.composer.queued[0],
        batch(&["hello", "world"]),
        "and it is exactly as it was"
    );
}

#[test]
fn alt_up_concats_the_last_batchs_messages() {
    // A batch may hold several messages when a turn ended before reading the
    // Enters steered at it; Alt+Up hands them back joined by newlines, oldest
    // first.
    let mut app = live_turn();
    for text in ["deploy", "rollback"] {
        enter(&mut app, text);
    }
    app.reclaim_steered(); // batch 1 = [deploy, rollback]
    assert_eq!(app.on_key(alt(KeyCode::Up)), Action::None);
    assert_eq!(
        app.editor.input.text(),
        "deploy\nrollback",
        "messages are newline-joined in submission order"
    );
    assert_eq!(
        app.editor.input.cursor(),
        "deploy\nrollback".len(),
        "the caret lands after the last character"
    );
    assert!(
        app.composer.queued.is_empty(),
        "removing the sole batch leaves nothing behind"
    );
}

#[test]
fn alt_up_on_an_empty_queue_is_harmless() {
    let mut app = live_turn();
    assert_eq!(app.on_key(alt(KeyCode::Up)), Action::None);
    assert_eq!(app.editor.input.text(), "");
    assert!(app.composer.queued.is_empty());
}

#[test]
fn clear_mid_turn_drops_the_queued_backlog() {
    // The backlog belonged to the conversation being wiped; flushing it later
    // would bring back what `/clear` just discarded.
    let mut app = live_turn();
    tab(&mut app, "queued follow-up");
    assert_eq!(app.composer.queued.len(), 1, "the follow-up is queued");
    type_str(&mut app, "/clear");
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::Clear);
    assert!(app.drain_next_batch().is_none(), "the backlog is gone");
}

#[test]
fn a_bang_command_mid_turn_queues_as_a_standalone_shell_entry() {
    // submit_queued_shell_prompt's parity rule: a `!command` typed during a
    // turn becomes its own Shell entry and runs locally when its turn comes.
    // It is not concatenated into a text batch and shipped to the model as
    // literal text. The whole line goes into ↑ recall and the mode exits.
    let mut app = live_turn();
    type_query(&mut app, "!echo hi");
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::None);
    assert!(!app.shell_mode, "submission leaves shell mode");
    assert_eq!(
        app.drain_next_batch(),
        Some(shell("echo hi")),
        "the entry is a local command, not a text message"
    );
    assert_eq!(
        app.composer.input_history.up(),
        Some("!echo hi".to_string()),
        "↑ recalls the line with its bang"
    );
}

#[test]
fn a_queued_shell_entry_is_never_merged_with_text() {
    // A Shell entry always stands alone. A later Tab-text opens a fresh
    // Messages batch because the tail is a Shell, not a Messages batch — this
    // is per-completion shell dispatch ("cannot be added to").
    let mut app = live_turn();
    tab(&mut app, "hello"); // Messages(["hello"])
    type_query(&mut app, "!ls");
    app.on_key(key(KeyCode::Enter)); // Shell("ls")
    tab(&mut app, "world"); // new Messages(["world"])
    assert_eq!(
        app.composer.queued,
        VecDeque::from(vec![one("hello"), shell("ls"), one("world")]),
        "the shell command sits alone between two text batches"
    );
}

#[test]
fn two_mid_turn_shell_commands_queue_as_separate_entries() {
    // Each `!` line runs on its own, so two of them mid-turn produce two
    // entries rather than one merged blob.
    let mut app = live_turn();
    type_query(&mut app, "!one");
    app.on_key(key(KeyCode::Enter));
    type_query(&mut app, "!two");
    app.on_key(key(KeyCode::Enter));
    assert_eq!(
        app.composer.queued,
        VecDeque::from(vec![shell("one"), shell("two")])
    );
}

#[test]
fn alt_up_pulls_a_queued_shell_entry_back_into_shell_mode() {
    // Retrieving a queued `!command` puts the composer back into shell mode
    // (the red `! ` prompt), with the bang absorbed into the mode, ready to
    // edit or re-run.
    let mut app = live_turn();
    type_query(&mut app, "!deploy --prod");
    app.on_key(key(KeyCode::Enter)); // Shell("deploy --prod")
    assert_eq!(app.composer.queued.len(), 1);
    assert_eq!(app.on_key(alt(KeyCode::Up)), Action::None);
    assert!(app.shell_mode, "Alt+Up turns shell mode back on");
    assert_eq!(
        app.editor.input.text(),
        "deploy --prod",
        "the command text returns without its bang"
    );
    assert!(
        app.composer.queued.is_empty(),
        "the entry has left the queue"
    );
}

// --- steering: Enter's hand-off to the turn already running ---

#[test]
fn enter_mid_turn_hands_the_message_to_the_running_turn() {
    // The point of the mid-turn queue: text entered while the model is working
    // joins *that* turn. The boundary puts it on the queue the agent loop
    // drains at its next round boundary, rather than postponing it.
    let mut app = live_turn();
    app.editor.input = TextArea::from_text("also check the tests");
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::Steer("also check the tests".to_string()),
        "the text is handed over for steering"
    );
    assert_eq!(
        app.steered,
        ["also check the tests"],
        "it is displayed above the box until taken"
    );
    assert!(app.composer.queued.is_empty(), "it is not a follow-up turn");
    assert_eq!(app.editor.input.text(), "", "the draft is consumed");
}

#[test]
fn consecutive_enters_steer_in_submission_order() {
    let mut app = live_turn();
    for text in ["first", "second"] {
        enter(&mut app, text);
    }
    assert_eq!(app.steered, ["first", "second"]);
}

#[test]
fn a_steered_message_is_recorded_for_recall() {
    let mut app = live_turn();
    enter(&mut app, "and deploy it");
    assert_eq!(
        app.take_unpersisted_inputs(),
        ["and deploy it"],
        "a steered line is recalled by ↑ like any submission"
    );
}

#[test]
fn the_turn_taking_a_message_turns_it_into_a_user_bubble() {
    // On `StreamEvent::Steered` the model really has the text, so the inset
    // row above the box becomes an ordinary user message in the transcript.
    let mut app = live_turn();
    enter(&mut app, "also check the tests");
    assert!(
        app.deliver_steered("also check the tests"),
        "the displayed row was the one taken"
    );
    assert!(
        app.steered.is_empty(),
        "the row stops waiting above the box"
    );
    assert!(
        matches!(
            app.conversation.history.last(),
            Some(HistoryItem::Message(m))
                if m.role == Role::User && m.text == "also check the tests"
        ),
        "the taken text lands in history where the model read it"
    );
}

#[test]
fn a_taken_message_finalises_the_reply_streamed_before_it() {
    // Invariant 4, flush before interleaving: assistant text produced before
    // the user's message is closed as its own history message, so the bubble
    // comes after it and a repaint preserves that order.
    let mut app = live_turn();
    app.push_chunk("Reading the file…");
    app.deliver_steered("wait, check the tests too");
    let sequence: Vec<Role> = app
        .conversation
        .history
        .iter()
        .filter_map(|item| match item {
            HistoryItem::Message(message) => Some(message.role),
            _ => None,
        })
        .collect();
    assert_eq!(
        sequence,
        vec![Role::Assistant, Role::User],
        "the streamed segment is committed before the interleaved message"
    );
}

#[test]
fn enter_during_a_shell_turn_still_queues_a_follow_up() {
    // Nothing reads conversation during a `!` command, so there is no round
    // boundary to steer into; the draft waits for the turn to end.
    let mut app = App::new();
    app.begin_shell("sleep 5");
    enter(&mut app, "next please");
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::None);
    assert!(app.steered.is_empty(), "a shell turn takes no steering");
    assert_eq!(app.composer.queued, [one("next please")]);
}

#[test]
fn a_draft_with_attachments_queues_instead_of_steering() {
    // Steering is text-only at a round boundary (`ChatMessage::user`), so a
    // draft with Ctrl+V images takes the follow-up path, where the typed image
    // channel can carry them (docs/input/image-paste.md).
    let mut app = live_turn();
    app.attach_image(std::path::PathBuf::from("/tmp/shot.png"));
    enter(&mut app, "what is in [Image #1]?");
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::None);
    assert!(
        app.steered.is_empty(),
        "an attachment cannot ride a round boundary"
    );
    assert_eq!(
        app.composer.queued.len(),
        1,
        "so the draft queues for a later turn"
    );
}

#[test]
fn an_undelivered_message_is_reclaimed_as_the_next_turn() {
    // The turn ended before its next round boundary (the model just answered):
    // everything it did not take becomes the next turn, as one batch.
    let mut app = live_turn();
    for text in ["first", "second"] {
        enter(&mut app, text);
    }
    app.reclaim_steered();
    assert!(app.steered.is_empty());
    assert_eq!(
        app.composer.queued,
        [batch(&["first", "second"])],
        "one turn carrying both messages in order"
    );
}

#[test]
fn reclaimed_messages_lead_the_follow_ups_already_queued() {
    // They were submitted into the current turn, so they run ahead of a Tab
    // follow-up that was always destined for later.
    let mut app = live_turn();
    tab(&mut app, "later");
    enter(&mut app, "now"); // steered
    app.reclaim_steered();
    assert_eq!(app.composer.queued, [one("now"), one("later")]);
}

#[test]
fn reclaiming_nothing_leaves_the_queue_alone() {
    let mut app = live_turn();
    tab(&mut app, "later");
    app.reclaim_steered();
    assert_eq!(
        app.composer.queued,
        [one("later")],
        "no phantom batch is created"
    );
}

#[test]
fn alt_up_over_a_steered_message_asks_the_boundary_for_it_back() {
    // Only the shared queue knows whether the running turn has consumed the
    // text, so retrieving it is the boundary's decision
    // (docs/input/queue.md).
    let mut app = live_turn();
    enter(&mut app, "oops typo");
    assert_eq!(app.on_key(alt(KeyCode::Up)), Action::ReclaimSteered);
}

#[test]
fn alt_up_edits_a_follow_up_turn_before_reaching_the_running_one() {
    // The follow-up queue is the deliberate backlog Alt+Up has always edited;
    // a message already handed to the running turn is reachable only after
    // that queue is empty.
    let mut app = live_turn();
    enter(&mut app, "now"); // steered
    tab(&mut app, "later");
    assert_eq!(app.on_key(alt(KeyCode::Up)), Action::None);
    assert_eq!(app.editor.input.text(), "later");
    assert_eq!(app.steered, ["now"], "the running turn keeps its message");
}

#[test]
fn recall_steered_puts_the_message_back_in_the_composer() {
    let mut app = live_turn();
    enter(&mut app, "oops typo");
    app.recall_steered("oops typo");
    assert_eq!(
        app.editor.input.text(),
        "oops typo",
        "the text is editable again"
    );
    assert!(app.steered.is_empty(), "and gone from the strip");
}

#[test]
fn alt_up_falls_back_to_the_queue_with_nothing_in_flight() {
    let mut app = live_turn();
    tab(&mut app, "later");
    assert_eq!(app.on_key(alt(KeyCode::Up)), Action::None);
    assert_eq!(app.editor.input.text(), "later");
    assert!(app.composer.queued.is_empty());
}

#[test]
fn clear_mid_turn_drops_the_steered_messages_too() {
    let mut app = live_turn();
    enter(&mut app, "still going");
    app.clear_conversation();
    assert!(app.steered.is_empty(), "/clear kills the whole turn");
}

#[test]
fn a_message_handed_to_the_turn_blocks_the_interrupt_undo() {
    // The undo puts the submission back in the composer, which is only right
    // when nothing is waiting behind it. A steered message waits exactly like
    // a queued follow-up, and the interrupt is what delivers it
    // (docs/input/interrupt.md).
    let mut app = App::new();
    app.record_user_message("go");
    app.begin_stream();
    enter(&mut app, "wait, also this");
    assert!(
        matches!(app.interrupt_turn(0), Some(InterruptedTurn::Kept { .. })),
        "the turn is kept so the reclaim can deliver the unread message"
    );
    assert_eq!(
        app.editor.input.text(),
        "",
        "the submission is not pulled back into the composer"
    );
}

#[test]
fn a_compact_turn_takes_no_queued_messages() {
    // A summarization turn is not a conversation
    // (docs/architecture/compact.md): its request is the fixed handoff prompt,
    // and folding a user message into it would corrupt the summary. The draft
    // simply becomes a follow-up turn.
    let mut app = App::new();
    app.record_user_message("go");
    app.begin_compact(false);
    assert!(!app.turn_steerable(), "there is nothing to steer into");
    enter(&mut app, "meanwhile, check the tests");
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::None);
    assert!(app.steered.is_empty());
    assert_eq!(app.composer.queued, [one("meanwhile, check the tests")]);
}

#[test]
fn a_delivered_message_also_blocks_the_interrupt_undo() {
    // The undo looks at the *tail* of history to decide whether the turn is an
    // untouched submission. A delivered message leaves a user message there
    // even after replies and tool cells were committed. Esc in the gap before
    // the next round's first token would then pull text the model already read
    // back into the composer, drop it from history, and record no notice —
    // leaving the turn's output on screen with nothing to explain it.
    let mut app = App::new();
    app.record_user_message("go");
    app.begin_stream();
    app.push_chunk("reading the file");
    app.start_tool("Read", "about.py", None);
    app.end_tool("Read 16 lines", true);
    enter(&mut app, "also check the tests");
    app.deliver_steered("also check the tests");
    // The next round's request is in flight: no text streaming, no tool live.
    assert!(
        matches!(app.interrupt_turn(0), Some(InterruptedTurn::Kept { .. })),
        "with output already produced, Esc interrupts rather than undoes"
    );
    assert_eq!(
        app.editor.input.text(),
        "",
        "the delivered text is not returned to the composer"
    );
    assert!(
        app.conversation.history.iter().any(|item| matches!(
            item,
            HistoryItem::Message(m) if m.text == "also check the tests"
        )),
        "…and it stays in the conversation the model read it in"
    );
}

#[test]
fn a_fresh_turn_can_be_undone_again_after_one_that_was_steered() {
    // The opt-out lasts one turn only; the next turn starts clean.
    let mut app = App::new();
    app.record_user_message("go");
    app.begin_stream();
    app.deliver_steered("mid-turn");
    app.end_turn(1);
    app.record_user_message("second");
    app.begin_stream();
    assert!(
        matches!(app.interrupt_turn(0), Some(InterruptedTurn::Undone)),
        "a turn that produced nothing can still be undone"
    );
}

#[test]
fn ctrl_enter_queues_the_draft_and_interrupts_the_running_tool() {
    // 立即发送 = 排成下一个回合 + 打断当前回合：消息若等一个完整工具调用才被读到就太慢，
    // 于是中断换即时（`docs/ui/redesign.md` §1.13）。先排队——排队会把消息从输入框取走；
    // 中断之后由边界负责派发。
    let mut app = App::new();
    app.record_user_message("go");
    app.begin_stream();
    app.editor.input = TextArea::from_text("别等那个构建了，先看这个报错");
    assert_eq!(app.on_key(ctrl_enter()), Action::Interrupt);
    assert_eq!(
        app.composer.queued,
        [one("别等那个构建了，先看这个报错")],
        "the draft becomes the next turn, not a steer"
    );
    assert!(
        app.steered.is_empty(),
        "a steer would still wait for the boundary"
    );
    assert_eq!(app.editor.input.text(), "", "the draft is consumed");
}

#[test]
fn ctrl_g_is_the_universal_send_now() {
    // Apple Terminal 不实现扩展按键上报：Ctrl+Enter 会被终端吞掉，pty 一个字节都收不到
    //（`docs/ui/redesign.md` §1.13）。Ctrl+G 是普通控制字符，任何终端都送得出，因此必须与
    // Ctrl+Enter 完全等价。
    let mut app = App::new();
    app.record_user_message("go");
    app.begin_stream();
    app.editor.input = TextArea::from_text("别等那个构建了，先看这个报错");
    assert_eq!(app.on_key(ctrl('g')), Action::Interrupt);
    assert_eq!(app.composer.queued, [one("别等那个构建了，先看这个报错")]);
    assert!(app.steered.is_empty());
    assert_eq!(app.editor.input.text(), "");
}

#[test]
fn ctrl_g_submits_like_enter_when_nothing_runs() {
    let mut app = App::new();
    app.editor.input = TextArea::from_text("hello");
    assert_eq!(app.on_key(ctrl('g')), Action::Submit("hello".into()));
    assert!(app.composer.queued.is_empty());
}

#[test]
fn ctrl_enter_is_a_plain_submit_when_nothing_runs() {
    let mut app = App::new();
    app.editor.input = TextArea::from_text("hello");
    assert_eq!(app.on_key(ctrl_enter()), Action::Submit("hello".into()));
    assert!(app.composer.queued.is_empty());
}

#[test]
fn ctrl_enter_cannot_steer_into_a_compact_turn() {
    // 压缩回合不读对话，排队是唯一正确的去向——「立即发送」不能绕过去。
    let mut app = App::new();
    app.record_user_message("go");
    app.begin_compact(false);
    app.editor.input = TextArea::from_text("meanwhile, check the tests");
    assert_eq!(app.on_key(ctrl_enter()), Action::None);
    assert!(app.steered.is_empty());
    assert_eq!(app.composer.queued, [one("meanwhile, check the tests")]);
}
