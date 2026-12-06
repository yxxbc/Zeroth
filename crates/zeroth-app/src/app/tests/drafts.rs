//! Live turns whose tool arguments are still arriving: the incremental
//! argument decoder, plus how drafts are accounted for within a round
//! (`docs/ui/write-streaming.md`).

use super::*;
use zeroth_kernel::stream::ToolCallFragment;

/// Feeds `text` one character at a time — the harshest split a stream can
/// produce — so every decoder state has to survive a fragment boundary.
fn bytewise(text: &str) -> ArgsScanner {
    let mut scanner = ArgsScanner::default();
    let mut buf = [0u8; 4];
    text.chars().for_each(|ch| {
        scanner.feed(ch.encode_utf8(&mut buf));
    });
    scanner
}

/// A scanner that swallowed `text` in a single contribution.
fn loaded(text: &str) -> ArgsScanner {
    let mut scanner = ArgsScanner::default();
    scanner.feed(text);
    scanner
}

/// The decoded value for `key`, paired with whether its string has closed.
fn decoded(scanner: &ArgsScanner, key: &str) -> Option<(String, bool)> {
    scanner.field(key).map(|f| (f.value.clone(), f.closed))
}

// ---- the decoder -----------------------------------------------------------

#[test]
fn a_complete_object_exposes_each_top_level_string() {
    let scanner = loaded(r#"{"path":"/tmp/a.py","content":"x = 1\nprint(x)\n"}"#);
    for (key, want) in [("path", "/tmp/a.py"), ("content", "x = 1\nprint(x)\n")] {
        assert_eq!(
            decoded(&scanner, key),
            Some((want.to_string(), true)),
            "field {key} decoded wrongly"
        );
    }
    assert_eq!(decoded(&scanner, "missing"), None);
}

#[test]
fn a_value_in_flight_stays_open_and_keeps_what_arrived() {
    let mut scanner = loaded(r#"{"path":"a.py","content":"line one\nline tw"#);
    assert_eq!(
        decoded(&scanner, "content"),
        Some(("line one\nline tw".to_string(), false)),
        "a truncated value must report itself open"
    );
    scanner.feed(r#"o\n"}"#);
    assert_eq!(
        decoded(&scanner, "content"),
        Some(("line one\nline two\n".to_string(), true)),
        "the closing quote flips it to closed"
    );
}

#[test]
fn every_escape_decodes_under_char_at_a_time_delivery() {
    let scanner =
        bytewise(r#"{"content":"q\" b\\ s\/ \b\f\n\r\t é=\u00e9 grin=\ud83d\ude00 snow=\u2603"}"#);
    assert_eq!(
        decoded(&scanner, "content"),
        Some((
            "q\" b\\ s/ \u{8}\u{c}\n\r\t é=é grin=😀 snow=☃".to_string(),
            true
        )),
        "escape decoding differs from JSON semantics"
    );
}

#[test]
fn an_unpaired_surrogate_becomes_the_replacement_character() {
    let scanner = bytewise(r#"{"content":"a\ud83db\ude00c\ud83d"}"#);
    assert_eq!(
        decoded(&scanner, "content"),
        Some(("a\u{fffd}b\u{fffd}c\u{fffd}".to_string(), true)),
        "lone surrogates must not poison the value"
    );
}

#[test]
fn spacing_key_order_and_skipped_values_leave_fields_alone() {
    let scanner = bytewise(
        "{ \"meta\" : { \"a\": [1, \"}\\\"\", {\"b\": null}] } ,\n \"n\" : -12.5e3, \
         \"ok\": true, \"none\": null, \"content\" : \"body\" , \"path\":\"p.rs\" }",
    );
    for (key, want) in [("content", "body"), ("path", "p.rs")] {
        assert_eq!(decoded(&scanner, key), Some((want.to_string(), true)));
    }
    // Keys owned by a nested object are not fields of the top level.
    for nested in ["a", "b"] {
        assert_eq!(decoded(&scanner, nested), None, "{nested} leaked upward");
    }
}

#[test]
fn escaped_key_names_are_decoded_as_well() {
    let scanner = bytewise(r#"{"con\u0074ent":"x"}"#);
    assert_eq!(decoded(&scanner, "content"), Some(("x".to_string(), true)));
}

#[test]
fn a_repeated_key_reports_its_first_occurrence() {
    let scanner = bytewise(r#"{"content":"first","content":"second"}"#);
    assert_eq!(
        decoded(&scanner, "content"),
        Some(("first".to_string(), true)),
        "the later duplicate must not win"
    );
}

#[test]
fn non_object_documents_yield_no_fields_at_all() {
    for text in [r#"["content","x"]"#, r#""content""#, "content", ""] {
        let scanner = bytewise(text);
        assert_eq!(decoded(&scanner, "content"), None, "{text:?}");
    }
}

/// Documents exercising everything the decoder has to handle — all the
/// escapes, surrogate pairs, literal non-ASCII, nested structures, scalars
/// under other keys (including a nested `content`), whitespace between
/// tokens, empty values — shared with the tests that hold it against
/// `serde_json` reading the same text.
const CORPUS: &[&str] = &[
    r#"{"path":"/tmp/a.py","content":"def f():\n    return \"x\\y\"\n"}"#,
    r#"{"path":"a.py","content":"def f():\n\treturn \"é😀\"\n"}"#,
    r#"{"content":"tab\there é 😀 \/ \b\f\r","path":"b"}"#,
    r#"{"skip":{"content":"no","list":[1,{"z":"}"}]},"content":"ünïcödé ✓","n":3}"#,
    "{ \"meta\" : { \"a\": [1, \"}\\\"\", {\"b\": null}] } ,\n \"n\" : -12.5e3, \
     \"ok\": true, \"none\": null, \"content\" : \"body\" , \"path\":\"p.rs\" }",
    r#"  { "path" : "spaced name.txt" , "content" : "" }  "#,
];

/// The keys the preview reads.
const PREVIEW_KEYS: [&str; 2] = ["path", "content"];

/// What `serde_json` reads for `key` in the whole `json` — the oracle.
fn oracle(json: &str, key: &str) -> Option<String> {
    let whole: serde_json::Value = serde_json::from_str(json).expect("sample must be valid JSON");
    whole
        .get(key)
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
}

#[test]
fn any_two_piece_split_matches_the_serde_reading() {
    for json in CORPUS {
        for at in (0..=json.len()).filter(|&at| json.is_char_boundary(at)) {
            let mut scanner = ArgsScanner::default();
            scanner.feed(&json[..at]);
            scanner.feed(&json[at..]);
            for key in PREVIEW_KEYS {
                assert_eq!(
                    decoded(&scanner, key),
                    oracle(json, key).map(|value| (value, true)),
                    "{json} cut at {at}: key {key}"
                );
            }
        }
    }
}

#[test]
fn decoded_values_only_grow_no_matter_where_the_split_lands() {
    // The render cache leans on this: every prefix of the stream decodes to a
    // prefix of the full value (`docs/ui/write-streaming.md`) — i.e. of what
    // serde reads in it. Feeding one char at a time is the worst split a
    // stream can produce.
    for json in CORPUS {
        let mut scanner = ArgsScanner::default();
        let mut seen = [String::new(), String::new()];
        let mut buf = [0u8; 4];
        for ch in json.chars() {
            scanner.feed(ch.encode_utf8(&mut buf));
            for (key, seen) in PREVIEW_KEYS.iter().zip(&mut seen) {
                let whole = oracle(json, key).unwrap_or_default();
                let now = decoded(&scanner, key).map(|(v, _)| v).unwrap_or_default();
                assert!(
                    now.starts_with(seen.as_str()),
                    "{json}: {key} went backwards, {seen:?} then {now:?}"
                );
                assert!(
                    whole.starts_with(&now),
                    "{json}: {key} {now:?} is not a prefix of {whole:?}"
                );
                *seen = now;
            }
        }
    }
}

// ---- drafts for the current round ------------------------------------------

/// One streamed fragment of the call at `index`.
fn fragment(index: usize, name: &str, arguments: &str) -> ToolCallFragment {
    ToolCallFragment {
        index,
        name: name.to_string(),
        arguments: arguments.to_string(),
    }
}

/// The previews' paths in order; open paths show as `?`.
fn preview_paths(drafts: &ToolDrafts) -> Vec<String> {
    drafts
        .previews()
        .map(|draft| draft.path().unwrap_or("?").to_string())
        .collect()
}

#[test]
fn a_write_fragment_opens_its_preview_and_later_fragments_feed_it() {
    let mut drafts = ToolDrafts::default();
    assert!(
        drafts.push(&fragment(0, "write", "")),
        "naming the call must open its preview"
    );
    assert!(
        !drafts.push(&fragment(
            0,
            "",
            r#"{"path":"/tmp/a.py","content":"one\ntw"#
        )),
        "a later fragment of a known call must not open anything"
    );
    let draft = drafts.previews().next().expect("one preview");
    assert_eq!(draft.name(), "write");
    assert_eq!(draft.path(), Some("/tmp/a.py"));
    assert_eq!(draft.content(), "one\ntw");
    assert!(!draft.finished(), "the content is mid-flight");

    drafts.push(&fragment(0, "", r#"o\n"}"#));
    let draft = drafts.previews().next().expect("one preview");
    assert_eq!(draft.content(), "one\ntwo\n");
    assert!(
        draft.finished(),
        "the closing quote of content completes it"
    );
}

#[test]
fn a_streaming_write_colours_only_the_lines_its_cell_can_show() {
    // A strip cell shows the first and newest lines, so the draft peek colours
    // only those: one line costs about 50 segments of its text
    // (`docs/architecture/memory.md`). Only whole-file views — Ctrl+O,
    // `/export` — colour every line.
    let content: String = (1..=500).map(|i| format!("v{i} = {i}\n")).collect();
    let encoded = serde_json::to_string(&content).expect("a string encodes");
    let mut drafts = ToolDrafts::default();
    drafts.push(&fragment(
        0,
        "write",
        &format!(
            r#"{{"path":"a.py","content":{}"#,
            &encoded[..encoded.len() - 1]
        ),
    ));
    let draft = drafts.previews().next().expect("a preview");
    let code = zeroth_text::highlight::CodeTheme::default();
    let peek = draft.highlighted_peek(Some("python"), code, 4, 10);
    assert_eq!(peek.line_count(), 500);
    assert_eq!(peek.retained(), 20, "ten oldest plus ten newest");
    drop(peek);
    let whole = draft.highlighted_whole(Some("python"), code, 4);
    assert_eq!(whole.retained(), 500);
}

#[test]
fn non_write_calls_are_tracked_without_ever_previewing() {
    let mut drafts = ToolDrafts::default();
    assert!(!drafts.push(&fragment(0, "bash", r#"{"command":"ls"}"#)));
    assert_eq!(drafts.previews().count(), 0);
    assert!(drafts.push(&fragment(1, "write", r#"{"path":"b.py""#)));
    assert_eq!(preview_paths(&drafts), ["b.py"]);
}

#[test]
fn a_name_arriving_late_still_opens_its_preview() {
    let mut drafts = ToolDrafts::default();
    assert!(!drafts.push(&fragment(0, "", r#"{"path":"#)));
    assert_eq!(drafts.previews().count(), 0);
    assert!(drafts.push(&fragment(0, "write", r#""a.py","content":"x"#)));
    assert_eq!(preview_paths(&drafts), ["a.py"]);
    assert_eq!(
        drafts.previews().next().map(ToolDraft::content),
        Some("x"),
        "arguments seen before the name must be retained"
    );
}

#[test]
fn opens_preview_mirrors_push_without_side_effects() {
    let mut drafts = ToolDrafts::default();
    let opening = fragment(0, "write", "{");
    let revision = drafts.revision();
    assert!(drafts.opens_preview(&opening));
    assert_eq!(
        drafts.revision(),
        revision,
        "a query must not bump the revision"
    );
    assert_eq!(drafts.previews().count(), 0, "a query opens nothing");
    assert!(drafts.push(&opening));

    let more = fragment(0, "write", r#""path":"#);
    assert!(
        !drafts.opens_preview(&more),
        "the call already has a preview"
    );
    assert!(!drafts.opens_preview(&fragment(1, "bash", "")));
    assert!(drafts.opens_preview(&fragment(1, "write", "")));
}

#[test]
fn the_path_stays_hidden_until_its_string_closes() {
    let mut drafts = ToolDrafts::default();
    drafts.push(&fragment(0, "write", r#"{"path":"/home/us"#));
    assert_eq!(drafts.previews().next().and_then(ToolDraft::path), None);
    drafts.push(&fragment(0, "", r#"er/a.py","#));
    assert_eq!(
        drafts.previews().next().and_then(ToolDraft::path),
        Some("/home/user/a.py")
    );
}

#[test]
fn concurrent_writes_preview_in_opening_order() {
    let mut drafts = ToolDrafts::default();
    drafts.push(&fragment(0, "write", r#"{"path":"a.py","content":"A"}"#));
    drafts.push(&fragment(1, "write", r#"{"path":"b.py","content":"B"#));
    assert_eq!(preview_paths(&drafts), ["a.py", "b.py"]);
    let states: Vec<bool> = drafts.previews().map(ToolDraft::finished).collect();
    assert_eq!(states, [true, false], "only the closed content is finished");
}

#[test]
fn sealing_completes_every_draft_and_the_next_fragment_starts_over() {
    let mut drafts = ToolDrafts::default();
    drafts.push(&fragment(
        0,
        "write",
        r#"{"path":"a.py","content":"never clo"#,
    ));
    drafts.seal();
    assert!(
        drafts.previews().all(ToolDraft::finished),
        "a sealed round has nothing left streaming"
    );
    // The next round reuses wire slot 0, so its first fragment must never be
    // joined onto a call from the previous round.
    assert!(drafts.push(&fragment(0, "write", r#"{"path":"b.py""#)));
    assert_eq!(preview_paths(&drafts), ["b.py"]);
    assert_eq!(drafts.previews().next().map(ToolDraft::content), Some(""));
}

#[test]
fn the_announced_batch_adopts_one_preview_per_queued_write() {
    let mut drafts = ToolDrafts::default();
    drafts.push(&fragment(0, "write", r#"{"path":"a.py","content":"A"}"#));
    drafts.push(&fragment(1, "bash", r#"{"command":"ls"}"#));
    drafts.push(&fragment(2, "write", r#"{"path":"b.py","content":"B"}"#));
    drafts.adopt(["Write", "Bash", "Write"]);
    assert_eq!(drafts.previews().count(), 0, "the queue owns them now");
    let queued: Vec<Option<&str>> = drafts.queued().map(ToolDraft::path).collect();
    assert_eq!(queued, [Some("a.py"), Some("b.py")]);
    assert!(drafts.queued().all(ToolDraft::finished));

    drafts.resolve("Bash");
    assert_eq!(drafts.queued().count(), 2, "a bash call carries no draft");
    drafts.resolve("Write");
    let queued: Vec<Option<&str>> = drafts.queued().map(ToolDraft::path).collect();
    assert_eq!(queued, [Some("b.py")], "the leading write took its own");
}

#[test]
fn a_mismatched_batch_adopts_nothing() {
    let mut drafts = ToolDrafts::default();
    drafts.push(&fragment(0, "write", r#"{"path":"a.py","content":"A"}"#));
    drafts.adopt(["Write", "Write"]);
    assert_eq!(
        drafts.queued().count(),
        0,
        "disagreeing counts pair no cells"
    );
    assert_eq!(drafts.previews().count(), 0);
    // ...and settling nothing that was adopted is likewise a no-op.
    drafts.resolve("Write");
    assert!(drafts.is_empty());
}

#[test]
fn clear_discards_both_the_round_and_the_queue() {
    let mut drafts = ToolDrafts::default();
    drafts.push(&fragment(0, "write", r#"{"path":"a.py","content":"A"}"#));
    drafts.adopt(["Write"]);
    drafts.push(&fragment(0, "write", r#"{"path":"b.py""#));
    assert!(!drafts.is_empty());
    drafts.clear();
    assert!(drafts.is_empty());
    assert_eq!(drafts.previews().count(), 0);
    assert_eq!(drafts.queued().count(), 0);
}

#[test]
fn every_mutation_advances_the_revision() {
    let mut drafts = ToolDrafts::default();
    let mut last = drafts.revision();
    let mut advanced = |drafts: &ToolDrafts, what: &str| {
        assert!(drafts.revision() > last, "{what} must advance the revision");
        last = drafts.revision();
    };
    drafts.push(&fragment(0, "write", "{"));
    advanced(&drafts, "a fragment");
    drafts.push(&fragment(0, "", r#""path":"a""#));
    advanced(&drafts, "a follow-up fragment");
    drafts.seal();
    advanced(&drafts, "a seal");
    drafts.adopt(["Write"]);
    advanced(&drafts, "an adoption");
    drafts.resolve("Write");
    advanced(&drafts, "a resolution");
    drafts.clear();
    advanced(&drafts, "a clear");
}

// ---- drafts in the app: the main conversation's rounds ---------------------

/// An app in the middle of a turn: the user message went out, the reply is open.
fn active_turn() -> App {
    let mut app = App::new();
    app.record_user_message("write the script");
    app.begin_stream();
    app
}

/// The fragments of one streamed `write` on slot 0 (`path`, `content`).
fn halved_write(path: &str, content: &str) -> Vec<ToolCallFragment> {
    let arguments = serde_json::json!({ "path": path, "content": content }).to_string();
    let (head, tail) = arguments.split_at(arguments.len() / 2);
    vec![fragment(0, "write", head), fragment(0, "", tail)]
}

/// A round of `(wire name, arguments)` calls, i.e. `RoundCalls` by name.
fn round_calls(calls: &[(&str, &str)]) -> Vec<zeroth_kernel::stream::RoundCall> {
    calls
        .iter()
        .enumerate()
        .map(|(i, (name, arguments))| zeroth_kernel::stream::RoundCall {
            id: format!("call_{i}"),
            name: (*name).to_string(),
            arguments: (*arguments).to_string(),
        })
        .collect()
}

/// One cell's entry in a batch announcement.
fn tool_summary(name: &str, args: &str) -> ToolCallSummary {
    ToolCallSummary {
        call_id: None,
        name: name.to_string(),
        args: args.to_string(),
    }
}

#[test]
fn a_streamed_fragment_adds_tokens_exactly_like_its_old_string() {
    let mut app = active_turn();
    let frag = fragment(0, "write", r#"{"path":"a.py","content":"x"#);
    let before = app.status().expect("a live turn").tokens;
    app.push_tool_call_fragment(&frag);
    let status = app.status().expect("a live turn");
    assert_eq!(
        status.tokens - before,
        count_tokens(r#"write{"path":"a.py","content":"x"#)
    );
    assert_eq!(status.arrow, TokenArrow::Down);
}

#[test]
fn a_write_in_a_turn_opens_a_preview_and_advertises_it() {
    let mut app = active_turn();
    let mut opened = Vec::new();
    for frag in halved_write("/tmp/a.py", "print(1)\n") {
        opened.push(app.push_tool_call_fragment(&frag));
    }
    assert_eq!(opened, [true, false], "only the naming fragment opens it");
    let draft = app.tool_drafts().previews().next().expect("a preview");
    assert_eq!(draft.path(), Some("/tmp/a.py"));
    assert_eq!(draft.content(), "print(1)\n");
}

#[test]
fn an_idle_app_folds_nothing() {
    let mut app = App::new();
    assert!(!app.push_tool_call_fragment(&fragment(0, "write", "{")));
    assert!(app.tool_drafts().is_empty());
    assert!(app.status().is_none());
}

#[test]
fn the_round_announcement_seals_and_the_batch_adopts() {
    let mut app = active_turn();
    for frag in halved_write("a.py", "A\n") {
        app.push_tool_call_fragment(&frag);
    }
    app.push_tool_call_fragment(&fragment(1, "bash", r#"{"command":"ls"}"#));

    app.open_round(round_calls(&[("write", "{}"), ("bash", "{}")]));
    assert!(
        app.tool_drafts().previews().all(ToolDraft::finished),
        "the announcement completes whatever streamed"
    );

    app.start_tool_batch(&[tool_summary("Write", "a.py"), tool_summary("Bash", "ls")]);
    assert_eq!(app.tool_drafts().previews().count(), 0);
    assert_eq!(
        app.tool_drafts()
            .queued()
            .map(ToolDraft::path)
            .collect::<Vec<_>>(),
        [Some("a.py")]
    );
}

#[test]
fn a_sole_tool_start_adopts_its_preview() {
    let mut app = active_turn();
    for frag in halved_write("a.py", "A\n") {
        app.push_tool_call_fragment(&frag);
    }
    app.start_tool("Write", "a.py", Some(r#"{"path":"a.py","content":"A\n"}"#));
    assert_eq!(app.tool_drafts().queued().count(), 1);
}

#[test]
fn a_queued_write_surrenders_its_draft_as_it_settles() {
    let mut app = active_turn();
    for frag in halved_write("a.py", "A\n") {
        app.push_tool_call_fragment(&frag);
    }
    app.start_tool_batch(&[tool_summary("Write", "a.py")]);
    app.start_tool("Write", "a.py", None);
    assert_eq!(app.tool_drafts().queued().count(), 1);
    app.answer_tool(
        "Wrote 1 line to a.py\n1 A",
        "File created successfully at: a.py",
    );
    assert!(
        app.tool_drafts().is_empty(),
        "the settled call took its draft along"
    );
}

#[test]
fn an_agent_group_or_a_task_call_closes_the_round() {
    let sealed = |app: &App| {
        app.tool_drafts()
            .previews()
            .map(ToolDraft::finished)
            .collect::<Vec<_>>()
            == [true]
    };

    let mut app = active_turn();
    app.push_tool_call_fragment(&fragment(0, "write", r#"{"path":"a.py","content":"op"#));
    assert!(!sealed(&app), "the content is still arriving");
    app.start_agent_group(true, &[]);
    assert!(sealed(&app), "an agent group seals the round");

    let mut app = active_turn();
    app.push_tool_call_fragment(&fragment(0, "write", r#"{"path":"a.py","content":"op"#));
    app.record_task_call(
        "TaskList",
        "",
        "{}",
        "No tasks",
        true,
        zeroth_state::tasks::TaskStore::new(),
    );
    assert!(sealed(&app), "a task call seals the round");
}

#[test]
fn every_turn_edge_discards_the_drafts() {
    fn streaming() -> App {
        let mut app = active_turn();
        app.push_tool_call_fragment(&fragment(0, "write", r#"{"path":"a.py","content":"op"#));
        assert!(!app.tool_drafts().is_empty());
        app
    }

    type TurnEdge = fn(&mut App);
    let edges: [(&str, TurnEdge); 6] = [
        ("a new turn", |app| {
            app.begin_stream();
        }),
        ("a finished turn", |app| {
            app.finish_stream();
        }),
        ("a failed turn", |app| {
            app.fail_stream("boom");
        }),
        ("an interrupted turn", |app| {
            app.interrupt_turn(0);
        }),
        ("a blocked prompt", |app| {
            app.block_prompt("no");
        }),
        ("/clear", |app| {
            app.clear_conversation();
        }),
    ];
    for (edge, apply) in edges {
        let mut app = streaming();
        apply(&mut app);
        assert!(app.tool_drafts().is_empty(), "{edge} left drafts behind");
    }
}

#[test]
fn an_esc_after_a_previewed_write_interrupts_instead_of_undoing() {
    // Undo belongs to turns that showed nothing (`docs/input/interrupt.md`); a
    // file streaming into its cell is already a visible thing.
    let mut app = active_turn();
    for frag in halved_write("a.py", "A\n") {
        app.push_tool_call_fragment(&frag);
    }
    assert!(matches!(
        app.interrupt_turn(0),
        Some(InterruptedTurn::Kept { .. })
    ));
    assert_eq!(roles(&app).first(), Some(&Role::User), "the message stays");

    // A call that previews nothing (a bash command still being generated)
    // keeps undo: nothing was shown.
    let mut app = active_turn();
    app.push_tool_call_fragment(&fragment(0, "bash", r#"{"command":"ls"}"#));
    assert_eq!(app.interrupt_turn(0), Some(InterruptedTurn::Undone));
}

#[test]
fn a_new_batch_announcement_displaces_the_earlier_queue() {
    // The batch *is* the queue (`App::start_tool_batch` swaps it wholesale),
    // so its adoption replaces everything too: a draft left over from an
    // earlier round must never pair with this round's `Write`.
    let mut drafts = ToolDrafts::default();
    drafts.push(&fragment(0, "write", r#"{"path":"old.py","content":"A"}"#));
    drafts.adopt(["Write"]);
    drafts.push(&fragment(0, "write", r#"{"path":"new.py","content":"B"}"#));
    drafts.adopt(["Write"]);
    let queued: Vec<Option<&str>> = drafts.queued().map(ToolDraft::path).collect();
    assert_eq!(queued, [Some("new.py")]);
}

#[test]
fn a_lone_call_behind_a_live_write_borrows_no_draft() {
    // Pairing is positional, so a call pushed on top of a live `Write` — which
    // a real backend never does, since it announces a batch — previews nothing
    // rather than handing the other call's file to either cell.
    let mut app = active_turn();
    for frag in halved_write("a.py", "A\n") {
        app.push_tool_call_fragment(&frag);
    }
    app.start_tool("Write", "a.py", None);
    for frag in halved_write("b.py", "B\n") {
        app.push_tool_call_fragment(&frag);
    }
    app.start_tool("Write", "b.py", None);
    let paths: Vec<Option<&str>> = app.tool_drafts().queued().map(ToolDraft::path).collect();
    assert!(
        paths.first().is_none_or(|first| *first == Some("a.py")),
        "the leading Write keeps its own file or none: {paths:?}"
    );
    assert!(app.tool_drafts().previews().next().is_none());
}
