//! Collapsed read/search groups (`docs/ui/tool-groups.md`): which calls join
//! one, how far a group reaches through the history, what it counts, and how
//! the open group is held and later let go.

use super::*;
use crate::settings::SettingKey;

/// The session's scratchpad in these tests.
const PAD: &str = "/tmp/zeroth-0/s1/scratchpad";

/// A call taken through `start_tool` and `end_tool("out", ok)` — the record
/// shape a finished call keeps.
fn call(name: &str, args: &str, ok: bool) -> ToolCall {
    let mut app = App::new();
    app.start_tool(name, args, None);
    app.end_tool("out", ok).expect("a running call")
}

/// A call that finished well.
fn ok_call(name: &str, args: &str) -> ToolCall {
    call(name, args, true)
}

/// A call finished with `output` in place of the usual `out`.
fn printed_call(name: &str, args: &str, ok: bool, output: &str) -> ToolCall {
    let mut app = App::new();
    app.start_tool(name, args, None);
    app.end_tool(output, ok).expect("a running call")
}

/// The history cell holding a finished read/listing call.
fn cell(name: &str, args: &str) -> HistoryItem {
    HistoryItem::Tool(ok_call(name, args))
}

/// Run a `Read` from start to finish, as the loop does.
fn read_through(app: &mut App, path: &str, output: &str) {
    app.start_tool("Read", path, None);
    app.end_tool(output, true).expect("a running read");
}

/// Run a `Bash` listing from start to finish.
fn listing_through(app: &mut App, command: &str, output: &str) {
    app.start_tool("Bash", command, None);
    app.end_tool(output, true).expect("a running call");
}

/// A read that ended without a usable result, holding `output`.
fn failed_read(output: &str) -> ToolCall {
    let mut app = App::new();
    app.start_tool("Read", "a.rs", None);
    app.end_tool(output, false).expect("a running read")
}

/// A refused `ls -la`, kept as the user's own record.
fn rejected_listing() -> ToolCall {
    let mut app = App::new();
    app.start_tool("Bash", "ls -la", None);
    app.reject_tool("User rejected ls -la", "The user doesn't want to proceed")
        .expect("a refused call")
}

/// An assistant reply cell carrying `text`.
fn reply(text: &str) -> HistoryItem {
    let mut message = Message {
        role: Role::Assistant,
        timestamp: String::new(),
        images: Vec::new(),
        text: String::new(),
    };
    message.text.push_str(text);
    HistoryItem::Message(message)
}

/// A settled reasoning cell.
fn pondering() -> HistoryItem {
    HistoryItem::Reasoning(Reasoning {
        text: "let me look further".to_string(),
        secs: 2,
        tokens: 10,
        timestamp: String::new(),
    })
}

/// Does this call join a group under the plain path display?
fn joins(call: &ToolCall) -> bool {
    is_group_member(call, &PathDisplay::VERBATIM)
}

/// Which kind of group the call belongs to, if any.
fn kind_of(call: &ToolCall) -> Option<GroupKind> {
    group_kind(call, &PathDisplay::VERBATIM)
}

/// How far a group starting at `items[0]` runs.
fn run_len(items: &[HistoryItem]) -> Option<usize> {
    group_run(items, &PathDisplay::VERBATIM)
}

/// A path display that treats [`PAD`] as scratch space.
fn pad_paths() -> PathDisplay {
    PathDisplay::VERBATIM.with_scratchpad(Some(PAD.into()))
}

/// `<PAD>/name`.
fn pad_file(name: &str) -> String {
    format!("{PAD}/{name}")
}

/// One streamed piece of a `write` under slot 0.
fn write_piece(name: &str, arguments: &str) -> zeroth_kernel::stream::ToolCallFragment {
    zeroth_kernel::stream::ToolCallFragment {
        index: 0,
        name: name.to_string(),
        arguments: arguments.to_string(),
    }
}

/// An app with the scratchpad known and a stream under way.
fn pad_stream() -> App {
    let mut app = App::new();
    app.set_path_display(pad_paths());
    app.begin_stream();
    app
}

#[test]
fn reads_and_read_only_commands_share_a_group() {
    for (name, args, want) in [
        ("Read", "src/main.rs", GroupKind::Read),
        ("Bash", "ls -la", GroupKind::List),
        ("Bash", "grep -rn todo src", GroupKind::Search),
        ("Bash", "cat about.py", GroupKind::Read),
    ] {
        assert_eq!(kind_of(&ok_call(name, args)), Some(want), "{name} {args}");
    }
}

#[test]
fn other_calls_stay_in_cells_of_their_own() {
    let bash = [
        ("Bash", "rm -rf build"),
        ("Bash", "python3 about.py"),
        ("Write", "a.py"),
        ("Edit", "a.py"),
        ("Agent", "explore the repo"),
        ("BashWait", "b7x2k9m1q"),
    ];
    for (name, args) in bash {
        let call = ok_call(name, args);
        assert_eq!(kind_of(&call), None, "{name}({args})");
    }
    let mcp = ok_call("Deepwiki - ask_question (MCP)", "{}");
    assert_eq!(kind_of(&mcp), None, "an MCP tool is no read");
}

#[test]
fn an_image_read_keeps_its_cell_for_the_picture() {
    // An image `read` is drawn as a picture under its cell (docs/ui/images.md);
    // folded into a group's one line it would draw nothing at all.
    for path in ["shot.png", "/tmp/Photo.JPG", "logo.webp", "anim.gif"] {
        let call = ok_call("Read", path);
        assert_eq!(kind_of(&call), None, "{path}");
    }
    // A text file is still a read, whatever its name resembles.
    let notes = ok_call("Read", "png-notes.md");
    assert_eq!(kind_of(&notes), Some(GroupKind::Read));
}

/// The `command` field of a bash call's serialized arguments.
fn command_of(arguments: &str) -> String {
    serde_json::from_str::<serde_json::Value>(arguments).unwrap()["command"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn a_launch_into_the_background_never_joins() {
    // Its cell is the `Running in the background (↓ to manage)` row — a
    // process left running, not a read that finished.
    for arguments in [
        r#"{"command":"tail -f server.log","wait":0}"#,
        r#"{"command":"ls -R /","run_in_background":true}"#,
    ] {
        let command = command_of(arguments);
        let mut app = App::new();
        app.start_tool("Bash", &command, Some(arguments));
        let running = app.current_tool().unwrap().clone();
        assert_eq!(kind_of(&running), None, "{arguments}");
    }
    let ampersand = ok_call("Bash", "ls &");
    assert_eq!(kind_of(&ampersand), None);
}

#[test]
fn the_users_own_shell_command_is_never_grouped() {
    let mut app = App::new();
    app.begin_shell("ls -la");
    let call = app.current_tool().unwrap().clone();
    assert_eq!(kind_of(&call), None);
}

#[test]
fn a_search_that_found_nothing_may_group_but_a_failed_read_may_not() {
    let mut empty = call("Bash", "grep -rn nope src", false);
    empty.output = "Exit code: 1\n".to_string();
    empty.run.exit_code = Some(1);
    assert!(joins(&empty));
    let missing = call("Read", "missing.rs", false);
    assert!(!joins(&missing));
}

#[test]
fn refused_interrupted_and_backgrounded_reads_keep_their_cells() {
    assert!(
        !joins(&rejected_listing()),
        "a refusal is the user's record"
    );

    for (output, why) in [
        (INTERRUPT_TOOL_OUTPUT, "interrupted"),
        (ERROR_TOOL_OUTPUT, "errored"),
        (zeroth_kernel::agent::TOOL_LIMIT_OUTPUT, "never ran"),
    ] {
        assert!(!joins(&failed_read(output)), "{why}");
    }

    let backgrounded = {
        let mut app = App::new();
        app.start_tool("Bash", "grep -rn x /", None);
        app.background_tool("launched").unwrap()
    };
    assert!(!joins(&backgrounded));
}

/// A settled `TaskUpdate` cell, as the task tools leave one behind.
fn task_cell() -> HistoryItem {
    HistoryItem::TaskCall(crate::app::TaskCallRecord {
        ok: true,
        timestamp: String::new(),
        output: String::new(),
        arguments: String::new(),
        args: "1".to_owned(),
        name: "TaskUpdate".to_owned(),
        position: None,
        call_id: None,
        batch: None,
        tasks: zeroth_state::tasks::TaskStore::default(),
    })
}

#[test]
fn a_run_passes_through_tasks_hooks_and_thoughts() {
    let items = vec![
        cell("Read", "a.rs"),
        task_cell(),
        pondering(),
        cell("Bash", "ls -la"),
        pondering(),
        reply("Here is what I found."),
        cell("Read", "b.rs"),
    ];
    assert_eq!(
        run_len(&items),
        Some(5),
        "up to the reply, thought included"
    );
    assert_eq!(run_len(&items[5..]), None, "a reply is no group");
    assert_eq!(run_len(&items[6..]), Some(1), "a lone read is a group");
}

#[test]
fn a_hook_note_joins_a_run_only_while_it_has_no_cell() {
    // A cell-less note has nothing inline to interrupt the group's line; a
    // note carrying the hooks' cell (docs/tools/hooks.md *The hook-run cell*) is a
    // cell of its own, which the group's line must land above.
    let note = |report| {
        let mut entry = crate::app::HookNote {
            report: None,
            timestamp: String::new(),
            text: "context".to_owned(),
            label: "SessionStart hook".to_owned(),
        };
        entry.report = report;
        HistoryItem::HookNote(entry)
    };
    let cellless = vec![cell("Read", "a.rs"), note(None), cell("Read", "b.rs")];
    assert_eq!(run_len(&cellless), Some(3));

    let hooks_cell = zeroth_model::hooks::HookReport {
        event: "SessionStart".to_string(),
        hooks: Vec::new(),
        warnings: vec!["hooks.json: a warning".to_string()],
    };
    let with_cell = vec![
        cell("Read", "a.rs"),
        note(Some(hooks_cell)),
        cell("Read", "b.rs"),
    ];
    assert_eq!(run_len(&with_cell), Some(1), "the cell ends the group");
}

#[test]
fn a_call_of_another_kind_ends_the_run() {
    let items = vec![
        cell("Read", "a.rs"),
        cell("Edit", "a.rs"),
        cell("Read", "a.rs"),
    ];
    assert_eq!(run_len(&items), Some(1));
    assert_eq!(run_len(&items[1..]), None);
}

#[test]
fn counts_treat_a_file_once_and_summons_every_search_and_listing() {
    let calls = [
        ok_call("Read", "a.py"),
        ok_call("Read", "a.py"),
        ok_call("Bash", "cat b.py"),
        ok_call("Bash", "grep -rn x src"),
        ok_call("Bash", "rg y"),
        ok_call("Bash", "ls -la"),
    ];
    let counts = group_counts(calls.iter(), &PathDisplay::VERBATIM);
    let expected = GroupCounts {
        searches: 2,
        reads: 2,
        lists: 1,
        ..GroupCounts::default()
    };
    assert_eq!(counts, expected);
}

// ===== the open group on App =====

#[test]
fn resolved_reads_accumulate_in_the_open_group() {
    let mut app = App::new();
    read_through(&mut app, "a.rs", "1 a");
    let first = app.place_resolved_tool();
    assert_eq!(first, ToolPlacement::Held);
    let held = app.tool_group_range();
    assert_eq!(held, Some(0..1));
    listing_through(&mut app, "ls -la", "Exit code: 0\na.rs");
    let second = app.place_resolved_tool();
    assert_eq!(second, ToolPlacement::Held);
    assert_eq!(app.tool_group_range(), Some(0..2), "one group, two calls");
}

#[test]
fn a_non_read_closes_the_group_above_its_cell() {
    let mut app = App::new();
    read_through(&mut app, "a.rs", "1 a");
    app.place_resolved_tool();
    app.start_tool("Write", "a.rs", None);
    app.end_tool("Wrote 1 line to a.rs", true);
    let write = app.place_resolved_tool();
    assert_eq!(write, ToolPlacement::Commit { closed: Some(0..1) });
    assert_eq!(app.tool_group_range(), None, "closed");
}

#[test]
fn rejecting_a_read_closes_the_group_as_well() {
    let mut app = App::new();
    read_through(&mut app, "a.rs", "1 a");
    app.place_resolved_tool();
    app.start_tool("Bash", "ls -la", None);
    app.reject_tool("User rejected ls -la", "no");
    let refused = app.place_resolved_tool();
    assert_eq!(refused, ToolPlacement::Commit { closed: Some(0..1) });
}

// ===== scratchpad edits: a write or edit in the session's scratchpad =====

#[test]
fn a_scratchpad_write_or_edit_joins_as_an_edit() {
    let paths = pad_paths();
    for (name, output) in [
        ("Write", "Wrote 55 lines to x"),
        ("Edit", "Updated x (+2 -1)"),
    ] {
        let written = printed_call(name, &pad_file("guess.py"), true, output);
        assert_eq!(
            group_kind(&written, &paths),
            Some(GroupKind::ScratchpadEdit),
            "{name}"
        );
        assert!(is_group_member(&written, &paths), "{name}");
    }
    // Anywhere else a write keeps its cell: the user's own files are no
    // scratch work.
    for path in ["/home/u/proj/main.py", "main.py", PAD] {
        let elsewhere = printed_call("Write", path, true, "Wrote 1 line to x");
        assert_eq!(group_kind(&elsewhere, &paths), None, "{path}");
    }
}

#[test]
fn a_scratchpad_edit_that_failed_keeps_its_cell() {
    let failed = printed_call("Edit", &pad_file("guess.py"), false, "old_string not found");
    assert!(
        !is_group_member(&failed, &pad_paths()),
        "an edit that did not happen was not made"
    );
}

#[test]
fn cell_text_reports_a_scratchpad_edits_lines() {
    let rows = [
        // Old rollouts still carry the pre-rename `Created … (N lines)` head.
        ("Created guess.py (4 lines)\n1 a", 4, 0),
        ("Updated guess.py (+2 -1)\n3 -a\n3 +b", 2, 1),
        ("Wrote 1 line to guess.py\n1 a", 1, 0),
        ("Wrote 55 lines to guess.py\n 1 a", 55, 0),
        ("something else", 0, 0),
        ("No changes to guess.py", 0, 0),
    ];
    for (output, added, removed) in rows {
        let write = printed_call("Write", &pad_file("guess.py"), true, output);
        assert_eq!(edit_lines(&write), EditLines { added, removed }, "{output}");
    }
}

#[test]
fn group_counts_include_scratchpad_edits_and_their_lines() {
    let paths = pad_paths();
    let calls = [
        printed_call("Read", "a.rs", true, "1 a"),
        printed_call("Write", &pad_file("guess.py"), true, "Wrote 55 lines to x"),
        printed_call("Edit", &pad_file("guess.py"), true, "Updated x (+2 -1)"),
    ];
    let counts = group_counts(calls.iter(), &paths);
    assert_eq!((counts.reads, counts.edits), (1, 2));
    let lines = EditLines {
        added: 57,
        removed: 1,
    };
    assert_eq!(counts.lines, lines);
    assert!(!counts.is_empty());
}

#[test]
fn a_scratchpad_edit_lengthens_a_run_of_reads() {
    let paths = pad_paths();
    let written = printed_call("Write", &pad_file("x.py"), true, "Wrote 2 lines to x");
    let items = vec![
        cell("Read", "a.rs"),
        HistoryItem::Tool(written),
        reply("done"),
    ];
    assert_eq!(group_run(&items, &paths), Some(2));

    // A scratchpad moved off the layout (ZEROTH_SCRATCHPAD_DIR) is known
    // only to the session whose it is.
    let moved = printed_call("Write", "/home/u/scratch/x.py", true, "Wrote 2 lines to x");
    let items = vec![cell("Read", "a.rs"), HistoryItem::Tool(moved)];
    assert_eq!(run_len(&items), Some(1));
    let knows = PathDisplay::VERBATIM.with_scratchpad(Some("/home/u/scratch".into()));
    assert_eq!(group_run(&items, &knows), Some(2));
}

#[test]
fn a_resolved_scratchpad_edit_lands_in_the_open_group() {
    let mut app = pad_stream();
    let target = pad_file("guess.py");
    app.start_tool("Write", &target, None);
    app.end_tool("Wrote 55 lines to guess.py", true);
    let placement = app.place_resolved_tool();
    assert_eq!(placement, ToolPlacement::Held);
}

#[test]
fn an_unrun_write_counts_the_content_it_carries() {
    // Until the call runs, a write's lines are the content it carries:
    // whatever a live round announced, or the draft that streamed it.
    let mut app = App::new();
    let target = pad_file("x.py");
    app.start_tool(
        "Write",
        &target,
        Some(r#"{"path":"/tmp/zeroth-0/s1/scratchpad/x.py","content":"a\nb\nc\n"}"#),
    );
    let queued = app.tool_queue().front().expect("running").clone();
    let three = EditLines {
        added: 3,
        removed: 0,
    };
    assert_eq!(pending_edit_lines(&queued, None), three);

    let mut bare = queued.clone();
    bare.arguments = None;
    let two = EditLines {
        added: 2,
        removed: 0,
    };
    assert_eq!(pending_edit_lines(&bare, Some("a\nb")), two);
    // An edit's lines are its diff, which only running it reports.
    bare.name = "Edit".to_string();
    assert_eq!(pending_edit_lines(&bare, None), EditLines::default());
}

#[test]
fn a_streaming_write_ends_the_group_once_its_path_leaves_the_scratchpad() {
    let mut app = pad_stream();
    app.push_tool_call_fragment(&write_piece("write", r#"{"pa"#));
    assert!(!app.draft_ends_group(), "nothing says yet where it writes");
    app.push_tool_call_fragment(&write_piece("", r#"th":"/home/u/proj/main.py","con"#));
    assert!(
        app.draft_ends_group(),
        "a write into the project is no read"
    );
    assert_eq!(app.group_drafts().count(), 0);

    let mut app = pad_stream();
    let arguments = format!(r#"{{"path":"{}","content":"a"#, pad_file("g.py"));
    app.push_tool_call_fragment(&write_piece("write", &arguments));
    assert!(
        !app.draft_ends_group(),
        "a scratchpad write joins the group"
    );
    assert_eq!(app.group_drafts().count(), 1);
    let target = app.group_hint(true).map(|item| item.target());
    assert_eq!(target, Some(pad_file("g.py").as_str()));
}

#[test]
fn verbose_output_gives_a_scratchpad_write_its_own_cell() {
    let mut app = pad_stream();
    app.settings_mut().verbose = true;
    let arguments = format!(r#"{{"path":"{}","content":"a"#, pad_file("g.py"));
    app.push_tool_call_fragment(&write_piece("write", &arguments));
    assert_eq!(app.group_drafts().count(), 0);
    assert!(app.group_hint(true).is_none());
}

#[test]
fn closing_the_group_returns_all_it_holds() {
    let mut app = App::new();
    app.start_tool("Read", "a.rs", None);
    app.end_tool("1 a", true);
    app.place_resolved_tool();
    // A thought the turn settled while the group was open is held with it.
    app.conversation.history.push(pondering());
    assert_eq!(app.close_tool_group(), Some(0..2));
    assert_eq!(app.close_tool_group(), None, "only once");
}

/// An app with verbose output already switched on.
fn verbose() -> App {
    let mut app = App::new();
    app.settings_mut().verbose = true;
    app
}

#[test]
fn verbose_output_holds_nothing() {
    let mut app = verbose();
    read_through(&mut app, "a.rs", "1 a");
    let placement = app.place_resolved_tool();
    assert_eq!(placement, ToolPlacement::Commit { closed: None });
    assert_eq!(app.tool_group_range(), None);
}

/// Open `/settings`, walk down to **Verbose output**, and press Enter.
fn cycle_verbose(app: &mut App) {
    app.open_settings();
    let row = SettingKey::ALL
        .iter()
        .position(|key| *key == SettingKey::Verbose)
        .unwrap();
    for _ in 0..row {
        app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    }
    let changed = app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(changed, Action::SettingChanged(SettingKey::Verbose));
}

#[test]
fn switching_verbose_on_releases_the_open_group() {
    // The held calls were never committed; the rebuild the row triggers
    // paints them as cells of their own.
    let mut app = App::new();
    read_through(&mut app, "a.rs", "1 a");
    app.place_resolved_tool();
    cycle_verbose(&mut app);
    assert!(app.settings().verbose);
    assert_eq!(app.tool_group_range(), None);
}

/// An app mid-turn with **Verbose output** on, whose reads committed as cells
/// of their own: a reply, a read, a thought, a listing.
fn verbose_turn_with_reads() -> App {
    let mut app = verbose();
    app.begin_stream();
    app.conversation.history.push(reply("Let me look around."));
    read_through(&mut app, "a.rs", "1 a");
    let committed = app.place_resolved_tool();
    assert_eq!(committed, ToolPlacement::Commit { closed: None });
    app.conversation.history.push(pondering());
    listing_through(&mut app, "ls -la", "x");
    app.place_resolved_tool();
    app
}

#[test]
fn switching_verbose_off_mid_turn_holds_the_reads_on_screen() {
    // The rebuild the row triggers paints them as the open group, and the
    // next read joins it — so a later rebuild draws the one line scrollback
    // will show, never a line for the reads before the switch and another
    // for the ones after it.
    let mut app = verbose_turn_with_reads();
    cycle_verbose(&mut app);
    assert!(!app.settings().verbose);
    assert_eq!(app.tool_group_range(), Some(1..4));
    // The row names the newest of them: the others were cells on screen.
    let named = app.group_hint(true).map(|item| item.target());
    assert_eq!(named, Some("ls -la"));
    read_through(&mut app, "b.rs", "1 b");
    let joined = app.place_resolved_tool();
    assert_eq!(joined, ToolPlacement::Held);
    assert_eq!(app.tool_group_range(), Some(1..5));
}

#[test]
fn switching_verbose_off_holds_nothing_the_turn_left_behind() {
    // Each setup leaves the turn at a point past the reads: between turns the
    // rebuild draws the settled line itself, reply prose has already ended
    // their group, and so has a call of another kind — running or finished.
    type Setup = fn(&mut App);
    let past_the_run: [(&str, Setup); 4] = [
        ("no turn is running", |app| {
            app.end_turn(1);
        }),
        ("the reply has begun", |app| {
            app.push_chunk("It reads a.rs.");
        }),
        ("a write is running", |app| {
            app.start_tool("Write", "c.rs", None);
        }),
        ("the write ended the run", |app| {
            app.start_tool("Write", "c.rs", None);
            app.end_tool("Wrote 1 lines to c.rs", true);
            app.place_resolved_tool();
        }),
    ];
    for (why, setup) in past_the_run {
        let mut app = verbose_turn_with_reads();
        setup(&mut app);
        cycle_verbose(&mut app);
        assert_eq!(app.tool_group_range(), None, "{why}");
    }
}

#[test]
fn switching_verbose_off_during_a_scratchpad_write_holds_the_reads() {
    // A write into the scratchpad continues the run rather than ending it
    // (docs/ui/tool-groups.md *Scratchpad edits*): the reads it follows join it
    // in the open group. One anywhere else has ended the run.
    let mut app = verbose_turn_with_reads();
    app.set_path_display(pad_paths());
    let arguments = format!(r#"{{"path":"{}","content":"a"#, pad_file("g.py"));
    app.push_tool_call_fragment(&write_piece("write", &arguments));
    cycle_verbose(&mut app);
    assert_eq!(app.tool_group_range(), Some(1..4));

    let mut app = verbose_turn_with_reads();
    app.set_path_display(pad_paths());
    app.push_tool_call_fragment(&write_piece(
        "write",
        r#"{"path":"/home/u/c.rs","content":"a"#,
    ));
    cycle_verbose(&mut app);
    assert_eq!(
        app.tool_group_range(),
        None,
        "a write elsewhere ended the run"
    );
}

#[test]
fn clearing_the_conversation_drops_the_group() {
    let mut app = App::new();
    read_through(&mut app, "a.rs", "1 a");
    app.place_resolved_tool();
    app.clear_conversation();
    assert_eq!(app.tool_group_range(), None);
    assert_eq!(app.close_tool_group(), None);
}

// ===== the hint row: every call's value, in the order the calls ran =====

/// A batch announcement over `(name, args)` pairs.
fn batch(calls: &[(&str, &str)]) -> Vec<zeroth_kernel::stream::ToolCallSummary> {
    let mut announced = Vec::with_capacity(calls.len());
    for (name, args) in calls {
        announced.push(zeroth_kernel::stream::ToolCallSummary {
            name: name.to_string(),
            args: args.to_string(),
            call_id: None,
        });
    }
    announced
}

/// Run the queue's front call to its end and place it, the way the boundary
/// resolves each call of an announced batch.
fn run_front(app: &mut App) {
    let front = app.tool_queue().front().expect("a queued call");
    let name = front.name.to_string();
    let args = front.args.to_string();
    app.start_tool(&name, &args, None);
    app.end_tool("out", true).expect("a running call");
    let _ = app.place_resolved_tool();
}

/// What the hint row names right now.
fn shown(app: &App) -> Option<String> {
    app.group_hint(true).map(|item| item.target().to_string())
}

/// Ten seconds in; hint arithmetic starts from here in these tests.
const T0: Duration = Duration::from_secs(10);

#[test]
fn a_batch_shows_each_calls_value_in_turn() {
    // docs/ui/tool-groups.md *The hint row*: a batch of reads resolves in
    // milliseconds, and a row that followed the newest call showed only the
    // last one's value. Each value holds the row for GROUP_HINT_HOLD, in the
    // order the calls ran, the first one first — and none is skipped, however
    // late a tick comes.
    let mut app = App::new();
    let reads = [
        ("Read", "README.md"),
        ("Bash", "ls -la"),
        ("Bash", "grep -rn todo src"),
        ("Bash", "cat Cargo.toml"),
    ];
    app.start_tool_batch(&batch(&reads));
    for _ in 0..reads.len() {
        run_front(&mut app);
    }

    app.advance_group_hint(T0);
    assert_eq!(
        shown(&app).as_deref(),
        Some("README.md"),
        "the first call first"
    );
    app.advance_group_hint(T0 + GROUP_HINT_HOLD - Duration::from_millis(1));
    assert_eq!(
        shown(&app).as_deref(),
        Some("README.md"),
        "held for the whole hold"
    );
    app.advance_group_hint(T0 + GROUP_HINT_HOLD);
    assert_eq!(shown(&app).as_deref(), Some("ls -la"), "then the next");
    app.advance_group_hint(T0 + GROUP_HINT_HOLD * 10);
    assert_eq!(
        shown(&app).as_deref(),
        Some("grep -rn todo src"),
        "one step per hold, never a skip"
    );
    // The late tick starts the next hold, so its value gets the whole of it.
    app.advance_group_hint(T0 + GROUP_HINT_HOLD * 11 - Duration::from_millis(1));
    assert_eq!(shown(&app).as_deref(), Some("grep -rn todo src"));
    app.advance_group_hint(T0 + GROUP_HINT_HOLD * 11);
    assert_eq!(shown(&app).as_deref(), Some("cat Cargo.toml"));
    app.advance_group_hint(T0 + GROUP_HINT_HOLD * 40);
    assert_eq!(
        shown(&app).as_deref(),
        Some("cat Cargo.toml"),
        "the last value stays on the row"
    );
}

#[test]
fn a_call_after_the_hold_appears_immediately() {
    // A round at a time — the model takes seconds to write its next call —
    // so the newest call's value is on the row the moment it runs.
    let mut app = App::new();
    app.start_tool("Bash", "ls -la", None);
    app.advance_group_hint(T0);
    assert_eq!(shown(&app).as_deref(), Some("ls -la"), "the running read");
    app.end_tool("out", true).expect("running");
    app.place_resolved_tool();

    app.start_tool("Read", "a.rs", None);
    app.advance_group_hint(T0 + Duration::from_secs(3));
    assert_eq!(shown(&app).as_deref(), Some("a.rs"));
}

#[test]
fn a_call_waiting_its_turn_is_not_shown_ahead() {
    let mut app = App::new();
    app.start_tool_batch(&batch(&[("Read", "a.rs"), ("Read", "b.rs")]));
    app.advance_group_hint(T0);
    assert_eq!(
        shown(&app).as_deref(),
        Some("a.rs"),
        "the batch's first call, about to run"
    );
    app.start_tool("Read", "a.rs", None);
    app.advance_group_hint(T0 + GROUP_HINT_HOLD * 3);
    assert_eq!(shown(&app).as_deref(), Some("a.rs"), "b.rs has not started");
}

#[test]
fn hints_restart_at_the_first_call_of_a_new_group() {
    let mut app = App::new();
    app.start_tool_batch(&batch(&[("Read", "a.rs"), ("Read", "b.rs")]));
    run_front(&mut app);
    run_front(&mut app);
    app.advance_group_hint(T0);
    app.advance_group_hint(T0 + GROUP_HINT_HOLD);
    assert_eq!(shown(&app).as_deref(), Some("b.rs"));

    // Reply text arrived and closed the group, then the next round read again.
    assert!(app.close_tool_group().is_some());
    app.start_tool_batch(&batch(&[("Read", "c.rs"), ("Read", "d.rs")]));
    run_front(&mut app);
    run_front(&mut app);
    app.advance_group_hint(T0 + GROUP_HINT_HOLD * 2);
    assert_eq!(
        shown(&app).as_deref(),
        Some("c.rs"),
        "the new group's first call, not where the last one stopped"
    );
}

#[test]
fn permission_prompts_frame_only_the_held_calls() {
    // A permission prompt about the next read shows the group at rest above
    // that call's own cell, so the row never names the call being asked
    // about.
    let reads = [("Read", "a.rs"), ("Bash", "ls -la")];
    let mut app = App::new();
    app.start_tool_batch(&batch(&reads));
    run_front(&mut app);
    app.advance_group_hint(T0);
    app.advance_group_hint(T0 + GROUP_HINT_HOLD * 5);
    let prompt = app.group_hint(false).map(|item| item.target());
    assert_eq!(prompt, Some("a.rs"));
}

#[test]
fn verbose_output_has_no_hint() {
    let mut app = verbose();
    app.start_tool("Read", "a.rs", None);
    app.advance_group_hint(Duration::from_secs(1));
    let hint = app.group_hint(true);
    assert!(hint.is_none());
}
