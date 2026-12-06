//! `/compact`, auto-compaction, and the context gauge
//! (`docs/architecture/compact.md`).

use super::*;

// --- /compact (docs/architecture/compact.md) ---

/// A fresh app holding one user message.
fn talked_to(text: &str) -> App {
    let mut app = App::new();
    app.record_user_message(text);
    app
}

/// A fresh app with `text` in its history and a compaction already begun —
/// `auto` or manual. No summary has streamed yet.
fn compacting(text: &str, auto: bool) -> App {
    let mut app = talked_to(text);
    app.begin_compact(auto);
    app
}

/// Stream a chunk into the compaction of a `compacting` app.
fn stream_summary(app: &mut App, chunk: &str) {
    app.push_chunk(chunk);
}

/// Run one streaming turn and close it, reporting a request count of `tokens`
/// so the gauge has a provider anchor. Ends the turn as a completed one.
fn settled_turn(app: &mut App, tokens: u64) {
    app.begin_stream();
    app.apply_usage(&usage_of(tokens, 0));
    app.finish_stream();
    app.end_turn(1);
}

/// Stream a request that reports usage but is not finished yet.
fn reporting(app: &mut App, input: u64, output: u64) {
    app.begin_stream();
    app.apply_usage(&usage_of(input, output));
}

/// Type `/compact` and hit Enter.
fn run_slash_compact(app: &mut App) -> Action {
    type_str(app, "/compact");
    app.on_key(key(KeyCode::Enter))
}

#[test]
fn the_palette_lists_compact_with_a_concise_description() {
    // The old verbatim description was the palette's longest row (59 columns,
    // and the first to wrap at the default width); the shorter wording fits
    // the usual 80-column description room and says the same.
    let entry = COMMANDS.iter().find(|c| c.name == "compact");
    let cmd = entry.expect("/compact is registered");
    let description = cmd.description.as_ref();
    let want = "Summarize the conversation to free up context";
    assert_eq!(description, want);
    assert_eq!(cmd.effect, CommandEffect::Compact);
}

#[test]
fn slash_compact_dispatches_the_compact_action_when_idle() {
    let mut app = talked_to("hello");
    assert_eq!(run_slash_compact(&mut app), Action::Compact);
    assert!(app.editor.input.is_empty());
}

#[test]
fn compact_mid_turn_is_rejected_with_a_toast() {
    let mut app = talked_to("hello");
    app.begin_stream();
    let busy = Action::Toast(COMPACT_BUSY_NOTICE.to_string());
    assert_eq!(run_slash_compact(&mut app), busy);
    assert!(app.turn_active(), "the running turn is untouched");
}

#[test]
fn compact_with_nothing_to_compact_is_rejected_with_a_toast() {
    let mut app = App::new();
    assert_eq!(
        run_slash_compact(&mut app),
        Action::Toast(COMPACT_EMPTY_NOTICE.to_string()),
    );
}

#[test]
fn a_compact_turn_runs_under_a_fixed_verb_and_leaves_the_cycle_alone() {
    let mut app = App::new();
    app.begin_compact(false);
    assert!(app.is_compacting());
    assert!(app.turn_active());
    assert!(
        app.is_streaming(),
        "the strip shows while the summary streams"
    );
    assert_eq!(app.status().expect("a compact status").verb, COMPACT_VERB);
    app.finish_compact(0);
    // The per-turn verb cycle is untouched: the next real turn still starts
    // with the first entry (the verb-sequence contract).
    app.begin_stream();
    let next_verb = app.status().expect("a status").verb;
    assert_eq!(next_verb, STATUS_VERBS[0].working);
}

#[test]
fn compact_chunks_divert_to_the_buffer_and_never_render() {
    let mut app = App::new();
    app.begin_compact(false);
    stream_summary(&mut app, "the summary ");
    stream_summary(&mut app, "text");
    assert_eq!(
        app.streaming_text(),
        Some(""),
        "the visible reply buffer stays empty — the summary is never rendered"
    );
    assert!(
        app.status().expect("a status").tokens > 0,
        "the tally still ticks"
    );
    let done = app.finish_compact(0).expect("a marker");
    assert_eq!(done.summary, "the summary text");
}

#[test]
fn finish_compact_appends_the_marker_and_ends_the_turn_without_a_summary() {
    let mut app = talked_to("hello");
    let before = app.conversation.history.len();
    app.begin_compact(false);
    stream_summary(&mut app, "gist\n");
    let marker = app.finish_compact(0).expect("a marker");
    assert_eq!(marker.summary, "gist", "the streamed text, trimmed");
    assert_eq!(app.conversation.history.len(), before + 1);
    let last = app.conversation.history.last();
    assert!(matches!(last, Some(HistoryItem::Compaction(c)) if c.summary == "gist"));
    let finished = app.end_turn(3);
    assert!(
        finished.is_none(),
        "no Done-for-Ns summary for a compact turn — the marker cell is the record"
    );
    assert!(!app.turn_active(), "the status cleared");
    assert!(!app.is_streaming());
    assert!(!app.is_compacting());
}

#[test]
fn a_compact_turn_with_no_streamed_text_still_appends_an_empty_marker() {
    // The derivation substitutes "(no summary available)" for the empty one;
    // the marker still lands, so the state is visible.
    let mut app = compacting("hello", false);
    let marker = app.finish_compact(0).expect("a marker");
    assert_eq!(marker.summary, "");
}

#[test]
fn esc_mid_compact_keeps_the_old_history_and_records_the_interrupt_notice() {
    // The swap happens only at StreamDone: interrupting drops the half
    // summary and leaves the context untouched. The tail being a user message
    // must not set off the interrupt-undo either (that would pull some
    // unrelated old message up into the composer).
    let mut app = talked_to("hello");
    let before = app.conversation.history.clone();
    app.begin_compact(false);
    stream_summary(&mut app, "half a summ");
    let stopped = app.interrupt_turn(0).expect("an interrupt outcome");
    let InterruptedTurn::Kept {
        partial,
        tools,
        notice,
        ..
    } = &stopped
    else {
        panic!("a kept turn, not {stopped:?}");
    };
    assert!(partial.is_none(), "{stopped:?}");
    assert!(tools.is_empty(), "{stopped:?}");
    assert!(notice.is_some(), "{stopped:?}");
    assert!(!app.is_compacting(), "the half summary is dropped");
    assert_eq!(app.conversation.history[..before.len()], before[..]);
    assert!(
        !app.conversation
            .history
            .iter()
            .any(|i| matches!(i, HistoryItem::Compaction(_))),
        "no marker on interrupt"
    );
    assert!(
        app.editor.input.is_empty(),
        "no interrupt-undo composer refill"
    );
}

#[test]
fn an_interrupted_compaction_keeps_no_receipt() {
    // A compaction is remembered by its `● Context compacted` cell, which an
    // Esc never earns; and its fixed `Compacting` verb has no past tense for
    // a summary line to start with (docs/input/interrupt.md).
    let mut app = compacting("hello", false);
    stream_summary(&mut app, "half a summ");
    let stopped = app.interrupt_turn(6).expect("an interrupt outcome");
    assert!(
        matches!(&stopped, InterruptedTurn::Kept { summary: None, .. }),
        "{stopped:?}"
    );
}

#[test]
fn a_backend_error_mid_compact_drops_the_buffer_and_records_the_notice() {
    let mut app = compacting("hello", false);
    stream_summary(&mut app, "half");
    let failure = app.fail_stream("boom").expect("a failure record");
    let kept_partial = failure.partial;
    assert!(
        kept_partial.is_none(),
        "the half summary never becomes an assistant message"
    );
    assert!(!app.is_compacting());
    assert!(
        !app.conversation
            .history
            .iter()
            .any(|i| matches!(i, HistoryItem::Compaction(_)))
    );
    assert!(
        matches!(app.conversation.history.last(), Some(HistoryItem::Message(m)) if m.role == Role::Error)
    );
}

#[test]
fn clear_conversation_drops_the_compact_state() {
    let mut app = compacting("hi", false);
    stream_summary(&mut app, "half");
    app.clear_conversation();
    assert!(!app.is_compacting());
    assert!(!app.turn_active());
    assert!(app.conversation.history.is_empty());
}

// --- the gauge and clearing (docs/architecture/compact.md) ---

/// Give `app` the two session constants a real boot loads: a system prompt and
/// the standing project instructions.
fn with_standing_context(app: &mut App) {
    app.set_system_prompt(Some("a system prompt".to_string()));
    app.set_user_instructions(Some("standing project instructions".to_string()));
}

#[test]
fn clear_leaves_the_gauge_reading_exactly_what_a_fresh_session_reads() {
    // /clear promises a fresh slate, so its footer must be indistinguishable
    // from the session that just booted in the same cwd with the same model.
    // The gauge once re-seated on the standing system prompt + AGENTS.md
    // instructions (they do ride the next request) — yet a *booted* session
    // carries those same constants and reads 0, so one empty conversation
    // showed two numbers and the post-clear one looked like leftovers
    // (`139/1M` on an empty screen).
    let fresh = {
        let mut booted = App::new();
        with_standing_context(&mut booted);
        booted
    };
    let mut app = App::new();
    with_standing_context(&mut app);
    app.record_user_message("hello there");
    settled_turn(&mut app, 5_000);
    let discussed = app.context_used();
    assert!(discussed > 0, "a real conversation counts");
    app.clear_conversation();
    let cleared = app.context_used();
    assert_eq!(
        cleared,
        fresh.context_used(),
        "a cleared session reads exactly like a fresh one"
    );
    assert_eq!(cleared, 0, "and that reading is a true zero");
}

#[test]
fn the_gauge_reads_zero_exactly_when_there_is_nothing_to_compact() {
    // The gauge's "is there a conversation?" test is the very predicate
    // /compact uses for its `Nothing to compact` rejection, so footer and
    // command can never disagree: no derived context → a true zero (the
    // system prompt and the standing AGENTS.md instructions are session
    // constants, not conversation — a freshly booted session reads 0 with
    // both loaded); any derived context → they are counted along with it.
    let mut app = App::new();
    with_standing_context(&mut app);
    let agree = |app: &App| {
        let nothing_derived =
            zeroth_context::context_messages(&app.conversation.history).is_empty();
        let reads_zero = app.context_used() == 0;
        assert_eq!(
            nothing_derived,
            reads_zero,
            "gauge {} vs derived-empty {nothing_derived}",
            app.context_used()
        );
    };
    app.refresh_context_used();
    agree(&app);
    assert_eq!(app.context_used(), 0, "an empty conversation");
    // A notice is not chat, but the model IS told about it (it derives as a
    // user-role entry), so it counts — and /compact would have something to
    // summarize. The two move together; that is the invariant.
    app.record_system_message("a notice");
    app.refresh_context_used();
    let used = app.context_used();
    agree(&app);
    assert!(used > 0);
    // A real exchange, then a clear: back to a true zero, in step again.
    app.record_user_message("hello there");
    app.begin_stream();
    app.finish_stream();
    app.end_turn(1);
    app.refresh_context_used();
    let after_exchange = app.context_used();
    agree(&app);
    assert!(after_exchange > 0);
    app.clear_conversation();
    agree(&app);
    let after_clear = app.context_used();
    assert_eq!(after_clear, 0);
}

#[test]
fn an_instructions_only_context_has_nothing_to_compact() {
    // Instructions are derived context, not conversation: with no history
    // they must not convince /compact or auto-compact that something can be
    // summarized (both emptiness checks deliberately derive WITHOUT them —
    // this pins that).
    let mut app = App::new();
    app.set_user_instructions(Some("standing project instructions".to_string()));
    assert_eq!(
        run_slash_compact(&mut app),
        Action::Toast(COMPACT_EMPTY_NOTICE.to_string()),
        "an instructions-only context is still nothing to compact"
    );
    // And the auto trigger stays put even far past the threshold.
    app.set_context_window(Some(10));
    settled_turn(&mut app, 1_000);
    assert!(
        !app.should_auto_compact(),
        "auto-compact never fires on an instructions-only context"
    );
}

#[test]
fn set_context_window_ignores_a_zero() {
    let mut app = App::new();
    for window in [Some(0), Some(100)] {
        app.set_context_window(window);
    }
    // The zero was ignored on the way in; the last real value stands.
    assert_eq!(app.context_window(), Some(100));

    let mut app = App::new();
    app.set_context_window(Some(0));
    assert_eq!(app.context_window(), None);
}

#[test]
fn auto_compact_triggers_past_ninety_percent_of_the_window() {
    // Threshold: (window * 9) / 10.
    let mut app = talked_to("hello");
    app.set_context_window(Some(1_000));
    settled_turn(&mut app, 950);
    assert!(app.should_auto_compact());
}

#[test]
fn auto_compact_does_not_trigger_at_or_below_the_threshold() {
    let mut app = talked_to("hello");
    app.set_context_window(Some(1_000));
    settled_turn(&mut app, 900);
    assert!(
        !app.should_auto_compact(),
        "900 of 1000 is exactly the line"
    );
}

#[test]
fn auto_compact_needs_a_window_and_derivable_content() {
    let mut app = App::new();
    // Over any threshold yet no window known → never.
    settled_turn(&mut app, 1_000_000);
    assert!(!app.should_auto_compact(), "no window, no trigger");
    // A window but an empty conversation → nothing to summarize.
    app.set_context_window(Some(100));
    assert!(!app.should_auto_compact(), "empty context, no trigger");
}

#[test]
fn auto_compact_never_fires_mid_turn() {
    let mut app = talked_to("hello");
    app.set_context_window(Some(100));
    reporting(&mut app, 990, 0);
    assert!(!app.should_auto_compact(), "a turn is in flight");
}

#[test]
fn auto_compact_is_blocked_after_a_compaction_until_the_next_turn() {
    // One attempt per user turn: a compaction that leaves the gauge high must
    // not re-trigger on the spot — the next completed turn arms it again.
    let mut app = talked_to("hello there my friend");
    app.set_context_window(Some(10)); // tiny: the bridge alone exceeds it
    app.begin_compact(false);
    stream_summary(&mut app, "a summary");
    app.finish_compact(0);
    assert!(
        app.context_used() > 9,
        "precondition: still over the threshold after compacting"
    );
    assert!(
        !app.should_auto_compact(),
        "blocked right after a compaction"
    );
    app.begin_stream();
    app.finish_stream();
    app.end_turn(1);
    assert!(
        app.should_auto_compact(),
        "the next turn re-arms the trigger"
    );
}

#[test]
fn an_interrupted_compaction_blocks_the_auto_retrigger() {
    // Esc'ing a compaction must not spawn another one at the same turn end —
    // the user just said no.
    let mut app = talked_to("hello");
    app.set_context_window(Some(10));
    settled_turn(&mut app, 100);
    assert!(app.should_auto_compact(), "precondition: over threshold");
    app.begin_compact(true);
    stream_summary(&mut app, "half");
    app.interrupt_turn(0);
    assert!(!app.should_auto_compact(), "an Esc'd compaction stays down");
}

#[test]
fn a_failed_compaction_blocks_the_auto_retrigger() {
    let mut app = talked_to("hello");
    app.set_context_window(Some(10));
    app.begin_compact(true);
    stream_summary(&mut app, "half");
    app.fail_stream("boom");
    assert!(!app.should_auto_compact(), "a failed compaction stays down");
}

#[test]
fn finish_compact_records_before_after_and_the_auto_tag() {
    let mut app = talked_to("hello there friend");
    app.set_context_window(Some(1_000));
    settled_turn(&mut app, 500);
    app.begin_compact(true);
    stream_summary(&mut app, "the gist");
    let marker = app.finish_compact(0).expect("a marker");
    assert_eq!(marker.before, 500, "the gauge value when compacting began");
    assert!(
        marker.after > 0,
        "re-estimated from the compacted derivation"
    );
    assert!(marker.auto);
    assert_eq!(
        app.context_used(),
        marker.after,
        "the gauge drops to the fresh estimate"
    );
}

#[test]
fn a_manual_compaction_is_not_tagged_auto() {
    let mut app = compacting("hi", false);
    stream_summary(&mut app, "s");
    assert!(!app.finish_compact(0).expect("a marker").auto);
}

#[test]
fn finish_compact_records_the_turns_elapsed_seconds() {
    // The boundary hands over the summarization turn's wall-clock (the
    // take_turn_summary shape) so the cell can read `· 36s`; it is recorded on
    // the marker and persisted with it (docs/architecture/compact.md).
    let mut app = compacting("hello", false);
    stream_summary(&mut app, "gist");
    let marker = app.finish_compact(36).expect("a marker");
    assert_eq!(marker.secs, 36);
    let stored = app.conversation.history.last();
    assert!(matches!(stored, Some(HistoryItem::Compaction(recorded)) if recorded.secs == 36));
}

#[test]
fn clear_conversation_resets_the_context_gauge() {
    let mut app = talked_to("hello");
    settled_turn(&mut app, 5_000);
    assert!(app.context_used() > 0);
    app.clear_conversation();
    let gauge = app.context_used();
    assert_eq!(gauge, 0);
}

#[test]
fn message_tokens_is_the_gauges_rule_one_message_at_a_time() {
    // The Ctrl+D view labels every entry with its own estimate
    // (`docs/architecture/context.md`); summed, they must come to exactly what
    // the gauge reads, or the view and the footer would disagree about one
    // window. Build a history that has every kind of entry: a picture, prose,
    // and a tool call with output.
    let mut app = App::new();
    let image_path = std::path::PathBuf::from("/tmp/a.png");
    app.record_user_message_with_images("[Image #1] look", vec![image_path]);
    app.begin_stream();
    app.push_chunk("let me check");
    app.flush_streaming_segment();
    app.start_tool("Read", "f", None);
    app.end_tool("L1\nL2", true);
    app.finish_stream();
    let messages = zeroth_context::context_messages(&app.conversation.history);
    let summed: usize = messages
        .iter()
        .map(|message| message_tokens(message, &mut count_tokens))
        .sum();
    assert_eq!(summed, estimate_messages_tokens(&messages));
    // It counts with whichever counter it is handed: the text, each picture's
    // flat charge, and every call's name and arguments.
    let bytes = |message: &zeroth_context::ContextMessage| {
        message_tokens(message, &mut |text: &str| text.len())
    };
    let image = &messages[0];
    assert_eq!(
        bytes(image),
        image.text.len() + crate::app::IMAGE_INPUT_TOKENS
    );
    let tool_call = &messages[1].tool_calls[0];
    let invoker = &messages[1];
    assert_eq!(
        bytes(invoker),
        invoker.text.len() + tool_call.name.len() + tool_call.arguments.len()
    );
}

// --- the gauge's usage-anchored reading (docs/architecture/token-estimate.md) ---

/// What a tail of plain messages adds to the gauge: each text estimated on its
/// own as a user message, then summed.
fn estimate_of(texts: &[&str]) -> u64 {
    texts.iter().map(|text| count_tokens(text) as u64).sum()
}

#[test]
fn a_usage_frame_reads_the_providers_count_of_the_request() {
    // The frame's `input` is the request's whole context as the provider
    // counted it — its framing and its own rendering of the tool schemas
    // included. The `output` it reports is not context until it is recorded
    // (and its reasoning never is).
    let mut app = talked_to("hello");
    reporting(&mut app, 5_000, 200);
    let gauge = app.context_used();
    assert_eq!(gauge, 5_000);
}

#[test]
fn what_joins_after_a_frame_adds_its_estimate_to_the_providers_count() {
    let mut app = talked_to("hello");
    reporting(&mut app, 5_000, 200);
    let reply = "a reply of several words, which the next request re-sends";
    app.push_chunk(reply);
    app.finish_stream();
    app.end_turn(1);
    assert_eq!(app.context_used(), 5_000 + estimate_of(&[reply]));
    // A message sent next moves the gauge before its own request does.
    app.record_user_message("and a follow-up question");
    app.sync_context_used();
    let expected = 5_000 + estimate_of(&[reply, "and a follow-up question"]);
    assert_eq!(app.context_used(), expected);
}

#[test]
fn a_message_moves_the_gauge_before_any_frame_has_counted() {
    // Offline (the dummy reports no usage) the estimate is the whole reading,
    // and a long paste shows at once.
    let mut app = talked_to("first");
    app.sync_context_used();
    let before = app.context_used();
    assert!(before > 0);
    let paste = "a long paste of many words ".repeat(50);
    let gain = estimate_of(&[paste.as_str()]);
    app.record_user_message(&paste);
    app.sync_context_used();
    let after = app.context_used();
    assert_eq!(after, before + gain);
}

#[test]
fn a_compaction_keeps_what_the_provider_counted_beyond_the_estimate() {
    // 3k of the provider's count lies beyond the estimate (a template's
    // framing, its own rendering of the schemas): it rides the request after a
    // compaction just as before, so the marker's `after` and the gauge keep it
    // instead of dropping to the bare estimate as they once did.
    let mut app = App::new();
    let early = "an early request with a lot of detail ".repeat(40);
    app.record_user_message(&early);
    let (estimate, _) = app.estimate_context();
    reporting(&mut app, estimate + 3_000, 0);
    app.finish_stream();
    app.end_turn(1);
    app.begin_compact(false);
    stream_summary(&mut app, "the gist");
    let marker = app.finish_compact(0).expect("a marker");
    let (compacted, _) = app.estimate_context();
    assert_eq!(marker.before, estimate + 3_000);
    assert_eq!(marker.after, compacted + 3_000);
    assert_eq!(app.context_used(), compacted + 3_000);
}

#[test]
fn a_compaction_turns_frame_neither_reads_nor_teaches() {
    // The summarizer's request is shaped unlike the conversation's — no tools,
    // the compact prompt — so its count measures neither one.
    let mut app = talked_to("hello there");
    settled_turn(&mut app, 4_000);
    app.begin_compact(false);
    app.apply_usage(&usage_of(900, 100));
    let still = app.context_used();
    assert_eq!(still, 4_000);
    let ratio = app.context_calibration().ratio_permille();
    assert_eq!(ratio, 1000);
}

/// A tool set of `schemas`, each the client's serialized
/// `{"type":"function",…}` entry, named for the gauge tests below.
fn tool_set(schemas: &[&str]) -> std::sync::Arc<[zeroth_model::context::ToolDefinition]> {
    schemas
        .iter()
        .enumerate()
        .map(|(i, schema)| zeroth_model::context::ToolDefinition {
            name: format!("tool_{i}"),
            schema: (*schema).to_string(),
        })
        .collect()
}

const BASH_SCHEMA: &str = r#"{"type":"function","function":{"name":"bash","description":"Run a shell command in the working directory and return what it printed.","parameters":{"type":"object","properties":{"command":{"type":"string","description":"The command to run."}},"required":["command"]}}}"#;

const SEARCH_SCHEMA: &str = r#"{"type":"function","function":{"name":"web_search","description":"Search the project's documentation and return the best matching pages.","parameters":{"type":"object","properties":{"query":{"type":"string","description":"What to look for."}},"required":["query"]}}}"#;

/// An app with the given tool schemas configured and nothing else.
fn tool_app(schemas: &[&str]) -> App {
    let mut app = App::new();
    app.set_tool_definitions(tool_set(schemas));
    app
}

#[test]
fn before_any_report_the_gauge_counts_the_tool_schemas_too() {
    // Every request carries the tool schemas beside the conversation, the
    // first included: until a provider has counted one, their estimate is
    // part of the reading rather than missing from it.
    let mut app = tool_app(&[BASH_SCHEMA]);
    app.record_user_message("hello");
    app.sync_context_used();
    let expected = estimate_of(&["hello", BASH_SCHEMA]);
    assert_eq!(app.context_used(), expected);
}

#[test]
fn an_empty_conversation_reads_zero_whatever_the_tools() {
    // The gauge measures a conversation: with none, it reads what a fresh
    // session reads (docs/architecture/compact.md), tools or no tools.
    let mut app = tool_app(&[BASH_SCHEMA]);
    app.sync_context_used();
    assert_eq!(app.context_used(), 0);
}

#[test]
fn a_tool_set_that_grows_moves_the_gauge_by_the_new_schemas() {
    // Turning a tool on adds its schema to every request after it: the reading
    // moves by their estimate before the next request counts them, while the
    // provider's count of the tools it already had stands.
    let mut app = tool_app(&[BASH_SCHEMA]);
    app.record_user_message("hello");
    settled_turn(&mut app, 5_000);
    assert_eq!(app.context_used(), 5_000);
    app.set_tool_definitions(tool_set(&[BASH_SCHEMA, SEARCH_SCHEMA]));
    app.sync_context_used();
    let grew_by = estimate_of(&[SEARCH_SCHEMA]);
    assert_eq!(app.context_used(), 5_000 + grew_by);
}

#[test]
fn the_same_tool_set_handed_over_again_moves_nothing() {
    // The boundary hands the backend's set over at every loop bottom; an equal
    // set from a rebuilt backend, in a new handle, is no change.
    let mut app = tool_app(&[BASH_SCHEMA]);
    app.record_user_message("hello");
    settled_turn(&mut app, 5_000);
    app.set_tool_definitions(tool_set(&[BASH_SCHEMA]));
    app.sync_context_used();
    let gauge = app.context_used();
    assert_eq!(gauge, 5_000);
}

/// Feed the gauge two frames. The provider reports the first at `estimate +
/// 1000`; after `added` joins the conversation, the second report makes the
/// growth count three halves of the estimate. Returns the second report.
fn calibrate_to_three_halves(app: &mut App, added: &str) -> u64 {
    app.record_user_message("hello");
    let (first, _) = app.estimate_context();
    reporting(app, first + 1_000, 0);
    app.record_user_message(added);
    let (second, _) = app.estimate_context();
    let growth = second - first;
    let second_report = first + 1_000 + growth * 3 / 2;
    app.apply_usage(&usage_of(second_report, 0));
    second_report
}

#[test]
fn consecutive_frames_calibrate_what_later_estimates_add() {
    let mut app = App::new();
    let counted = calibrate_to_three_halves(&mut app, &"word ".repeat(600));
    let ratio = app.context_calibration().ratio_permille();
    assert!((1_499..=1_500).contains(&ratio), "{ratio}");
    let later = "other ".repeat(600);
    let projected = app
        .context_calibration()
        .correct(estimate_of(&[later.as_str()]));
    app.record_user_message(&later);
    app.sync_context_used();
    assert_eq!(app.context_used(), counted + projected);
}

#[test]
fn a_model_switch_starts_the_calibration_over() {
    // Another model counts in another tokenizer.
    let mut app = App::new();
    app.set_session_info("first-model", "~");
    let counted = calibrate_to_three_halves(&mut app, &"word ".repeat(600));
    app.set_session_info("first-model", "~/elsewhere");
    let kept = app.context_calibration().ratio_permille();
    assert!(kept > 1_000, "the same model keeps it");
    app.set_session_info("second-model", "~");
    let reset = app.context_calibration().ratio_permille();
    assert_eq!(reset, 1000);
    let later = "other ".repeat(600);
    let plain_gain = estimate_of(&[later.as_str()]);
    app.record_user_message(&later);
    app.sync_context_used();
    assert_eq!(app.context_used(), counted + plain_gain);
}
