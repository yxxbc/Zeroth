//! Tool-call bookkeeping and the parallel-batch queue.
//! See `docs/tools/tools.md` and `docs/tools/parallel-tools.md`.

use super::*;

// ----- individual tool calls -----

/// A composer/app with no turn or tool in flight.
fn fresh() -> App {
    App::new()
}

/// The accounting record of a failed command, reused across cases.
fn failed_tool_run() -> zeroth_kernel::stream::ToolRun {
    zeroth_kernel::stream::ToolRun {
        exit_code: Some(101),
        duration_ms: Some(48_213),
        error_kind: Some(zeroth_kernel::stream::ToolErrorKind::ToolError),
    }
}

/// Offline batch header; no provider id attached.
fn summary_of(name: &str, args: &str) -> ToolCallSummary {
    ToolCallSummary {
        call_id: None,
        name: name.to_string(),
        args: args.to_string(),
    }
}

fn default_run() -> zeroth_kernel::stream::ToolRun {
    zeroth_kernel::stream::ToolRun::default()
}

#[test]
fn starting_a_tool_marks_it_running_before_history() {
    let mut app = fresh();
    app.start_tool("Bash", "cargo test", None);
    let active = app.current_tool().expect("one call is live");
    assert_eq!(active.name, "Bash");
    assert_eq!(active.args, "cargo test");
    assert_eq!(active.status, ToolStatus::Running);
    assert!(
        app.conversation.history.is_empty(),
        "only a finished call reaches history"
    );
}

#[test]
fn a_resolved_call_remembers_how_it_was_run() {
    // ToolEnd supplies the facts and the rollout record carries them over.
    let mut app = fresh();
    app.start_tool("Bash", "cargo test", None);
    app.set_tool_run(failed_tool_run());
    let done = app
        .end_tool("Exit code: 101", false)
        .expect("a call had started");
    assert_eq!(done.run, failed_tool_run());
    let Some(HistoryItem::Tool(stored)) = app.conversation.history.last() else {
        panic!(
            "finished call missing from history: {:?}",
            app.conversation.history
        );
    };
    assert_eq!(stored.run, failed_tool_run());
}

#[test]
fn one_run_event_only_touches_the_live_call() {
    // Neither an idle app nor a queued sibling that has not had its turn
    // receives the facts.
    let mut app = fresh();
    app.set_tool_run(failed_tool_run());
    assert!(
        app.current_tool().is_none(),
        "nothing to stamp, nothing created"
    );

    app.start_tool_batch(&ping_batch());
    app.set_tool_run(failed_tool_run());
    assert_eq!(
        app.current_tool().unwrap().run,
        default_run(),
        "a waiting call has not run"
    );

    app.start_tool("Bash", "ping google.com", None);
    app.set_tool_run(failed_tool_run());
    assert_eq!(app.tool_queue()[0].run, failed_tool_run());
    assert_eq!(app.tool_queue()[1].run, default_run());
}

#[test]
fn verbatim_arguments_are_kept_on_the_call() {
    // The header summary is lossy (`● Write(a.py)`), so the untouched
    // arguments travel alongside the row: derived context replays those.
    // They must also reach queued siblings, which otherwise only hold the
    // summary until their own ToolStart arrives (announced rounds pre-fill
    // them instead).
    let arguments = r#"{"content":"print(1)\n","path":"a.py"}"#;
    let mut app = fresh();
    app.start_tool("Write", "a.py", Some(arguments));
    assert_eq!(
        app.current_tool().unwrap().arguments.as_deref(),
        Some(arguments)
    );
    let stored = app.end_tool("Wrote 1 line to a.py", true).unwrap();
    assert_eq!(
        stored.arguments.as_deref(),
        Some(arguments),
        "history keeps the payload"
    );

    let mut app = fresh();
    app.start_tool_batch(&ping_batch());
    assert_eq!(
        app.current_tool().unwrap().arguments,
        None,
        "announced only, never started"
    );
    let sibling_args = r#"{"command":"ping google.com"}"#;
    app.start_tool("Bash", "ping google.com", Some(sibling_args));
    assert_eq!(
        app.current_tool().unwrap().arguments.as_deref(),
        Some(sibling_args),
        "the starting sibling brings its own payload"
    );
}

#[test]
fn a_batch_queues_every_call_as_waiting() {
    // A parallel batch registers all of its calls up front so the live band
    // can list them one by one as `⎿ Waiting…`. The first call is at the
    // front; nothing is in history yet.
    let mut app = fresh();
    app.start_tool_batch(&ping_batch());
    assert_eq!(app.tool_queue().len(), 3, "three live calls");
    assert!(
        app.tool_queue()
            .iter()
            .all(|t| t.status == ToolStatus::Waiting),
        "every batch member enters as Waiting"
    );
    assert_eq!(
        app.current_tool().expect("front call is current").args,
        "ping google.com"
    );
    assert!(
        app.conversation.history.is_empty(),
        "a queue is not history"
    );
}

#[test]
fn starting_the_front_waiting_call_flips_it_without_growing_the_queue() {
    // Running the first member moves the front from Waiting to Running; the
    // siblings stay queued.
    let mut app = fresh();
    app.start_tool_batch(&ping_batch());
    app.start_tool("Bash", "ping google.com", None);
    assert_eq!(app.tool_queue().len(), 3, "nothing extra was appended");
    assert_eq!(app.current_tool().unwrap().status, ToolStatus::Running);
    assert_eq!(app.tool_queue()[1].status, ToolStatus::Waiting);
    assert_eq!(app.tool_queue()[2].status, ToolStatus::Waiting);
}

#[test]
fn finishing_pops_the_front_and_promotes_the_next_batch_member() {
    let mut app = fresh();
    app.start_tool_batch(&ping_batch());
    app.start_tool("Bash", "ping google.com", None);
    let done = app.end_tool("pong", true).expect("the front finished");
    assert_eq!(done.args, "ping google.com");
    assert_eq!(done.status, ToolStatus::Ok);
    assert_eq!(app.tool_queue().len(), 2, "it left the live queue");
    let promoted = app.current_tool().unwrap();
    assert_eq!(
        promoted.args, "ping facebook.com",
        "next sibling at the front"
    );
    assert_eq!(promoted.status, ToolStatus::Waiting);
    assert!(
        matches!(app.conversation.history.last(), Some(HistoryItem::Tool(t)) if t.args == "ping google.com"),
        "the finished call was written to history"
    );
}

#[test]
fn a_start_outside_any_batch_appends_a_running_call() {
    // Solo paths (`!` shell, a lone dummy Read) behave as before: with no
    // batch waiting, start_tool pushes directly in Running.
    let mut app = fresh();
    app.start_tool("Read", "src/main.rs", None);
    assert_eq!(app.tool_queue().len(), 1);
    assert_eq!(app.current_tool().unwrap().status, ToolStatus::Running);
}

#[test]
fn a_successful_call_is_recorded_and_its_slot_cleared() {
    let mut app = fresh();
    app.start_tool("Read", "src/main.rs", None);
    let done = app.end_tool("line1\nline2", true).expect("a tool was live");
    assert_eq!(done.status, ToolStatus::Ok);
    assert!(app.current_tool().is_none(), "the slot is empty again");
    let Some(HistoryItem::Tool(recorded)) = app.conversation.history.last() else {
        panic!("the call was not recorded");
    };
    assert_eq!(recorded.name, "Read");
    assert_eq!(recorded.args, "src/main.rs");
    assert_eq!(recorded.status, ToolStatus::Ok);
    assert_eq!(recorded.output, "line1\nline2");
    assert!(recorded.timestamp.is_empty() && !recorded.shell && !recorded.truncated);
    assert_eq!(recorded.context_output, None);
    assert_eq!(recorded.arguments, None);
    assert_eq!(recorded.approval_note, None);
    assert_eq!(recorded.batch, None);
    assert_eq!(recorded.call_id, None);
    assert_eq!(recorded.position, None);
    assert_eq!(recorded.run, zeroth_kernel::stream::ToolRun::default());
}

#[test]
fn a_rejection_stores_both_the_cell_text_and_the_model_text() {
    // A permission denial settles red like any failure but carries two
    // strings: the terse cell row shown to the user, and the longer
    // instruction the model reads. Keeping both lets derived context replay
    // what was really sent, Tab revision feedback included.
    let mut app = fresh();
    app.start_tool("Write", "hello.py", None);
    let done = app
        .reject_tool(
            "User rejected write to hello.py\nInstructions: just print it",
            "The user doesn't want to proceed with this tool use. …",
        )
        .expect("a tool was live");
    assert_eq!(done.status, ToolStatus::Failed);
    assert_eq!(
        done.output,
        "User rejected write to hello.py\nInstructions: just print it"
    );
    assert_eq!(
        done.context_text(),
        "The user doesn't want to proceed with this tool use. …"
    );
    assert!(app.current_tool().is_none(), "the slot is cleared");
    assert_eq!(
        app.conversation.history.last(),
        Some(&HistoryItem::Tool(done))
    );
}

#[test]
fn an_ordinary_calls_output_is_the_model_facing_text() {
    // The split exists for rejections only: elsewhere the cell text *is*
    // what the model reads, so `context_text` falls back to `output`.
    let mut app = fresh();
    app.start_tool("Read", "a.txt", None);
    let done = app.end_tool("L1", true).expect("a tool was live");
    assert_eq!(done.context_output, None);
    assert_eq!(done.context_text(), "L1");
}

#[test]
fn a_rejection_is_charged_for_the_text_the_model_reads() {
    // Token accounting prices the next request; for a rejection that is the
    // long instruction, not the single cell line.
    let long = "The user doesn't want to proceed with this tool use. The tool use was rejected. \
                STOP what you are doing and wait for the user to tell you how to proceed.";
    let mut app = fresh();
    app.start_tool("Write", "hello.py", None);
    app.begin_stream();
    app.reject_tool("User rejected write to hello.py", long);
    assert_eq!(
        app.status().expect("a turn is active").tokens,
        crate::app::count_tokens(long)
    );
}

#[test]
fn a_failed_call_is_marked_red() {
    let mut app = fresh();
    app.start_tool("Bash", "false", None);
    let done = app.end_tool("boom", false).expect("a tool was live");
    assert_eq!(done.status, ToolStatus::Failed);
}

#[test]
fn ending_while_idle_returns_none_and_writes_nothing() {
    let mut app = fresh();
    assert!(app.end_tool("ignored", true).is_none());
    assert!(app.conversation.history.is_empty());
}

#[test]
fn truncation_survives_from_mark_to_record() {
    let mut app = fresh();
    app.begin_shell("tree ~/");
    app.set_tool_truncated();
    let done = app
        .end_tool("/home/me\n├── a", true)
        .expect("a tool was live");
    assert!(done.truncated, "the over-cap flag outlives end_tool");
}

#[test]
fn marking_truncation_with_nothing_live_does_nothing() {
    let mut app = fresh();
    app.set_tool_truncated(); // no panic
    assert!(app.current_tool().is_none());
}

#[test]
fn a_note_travels_on_the_live_call_into_history() {
    // The auto-mode classifier writes its note right after the running
    // call's ToolStart; end_tool preserves it so the recorded row (and its
    // /resume view) can append a provenance line.
    let mut app = fresh();
    app.start_tool("Bash", "ls -la", None);
    app.set_tool_note("Allowed by auto mode classifier");
    let done = app.end_tool("Exit code: 0\ntotal 40", true).expect("ran");
    assert_eq!(
        done.approval_note.as_deref(),
        Some("Allowed by auto mode classifier")
    );
    let Some(HistoryItem::Tool(stored)) = app.conversation.history.last() else {
        panic!("the finished call was recorded");
    };
    assert_eq!(
        stored.approval_note.as_deref(),
        Some("Allowed by auto mode classifier")
    );
}

#[test]
fn several_notes_on_one_call_all_stay_on_its_row() {
    // A call can collect several notes — approval first, then a
    // PreToolUse hook, then a PostToolUse hook. The dim row text keeps all
    // of them, in order, rather than only the latest.
    let mut app = fresh();
    app.start_tool("Bash", "ls -la", None);
    app.set_tool_note("Allowed by auto mode classifier");
    app.set_tool_note("Context added by hook");
    app.set_tool_note("Flagged by hook: lint failed");
    let done = app.end_tool("Exit code: 0\ntotal 40", true).expect("ran");
    assert_eq!(
        done.approval_note.as_deref(),
        Some(
            "Allowed by auto mode classifier · Context added by hook · Flagged by hook: lint failed"
        )
    );
}

#[test]
fn a_waiting_sibling_and_an_idle_queue_take_no_note() {
    // Notes always follow their own call's ToolStart; a batch front that is
    // still Waiting (or an empty queue) must not absorb one.
    let mut app = fresh();
    app.set_tool_note("stray"); // no panic
    app.start_tool_batch(&ping_batch());
    app.set_tool_note("stray");
    assert!(
        !app.tool_queue().iter().any(|t| t.approval_note.is_some()),
        "nothing attaches a note to a Waiting head"
    );
}

#[test]
fn streaming_output_appends_to_the_live_tool() {
    // Each ToolOutput fragment tails the active call's output so the cell
    // follows the end of the stream.
    let mut app = fresh();
    app.start_tool("Bash", "ping -c 2 host", None);
    for fragment in ["line 1\n", "line 2\n"] {
        app.push_tool_output(fragment);
    }
    assert_eq!(app.current_tool().unwrap().output, "line 1\nline 2\n");
}

#[test]
fn streaming_output_with_nothing_live_does_nothing() {
    let mut app = fresh();
    app.push_tool_output("stray"); // no panic
    assert!(app.current_tool().is_none());
}

#[test]
fn a_waiting_batch_sibling_does_not_accumulate_stream_output() {
    // Only the running front follows output. A Waiting sibling is not a
    // target even though it briefly sits at the front before start_tool
    // flips it, because the queue advances only its own running head.
    let mut app = fresh();
    app.start_tool_batch(&ping_batch());
    app.push_tool_output("early"); // front is Waiting
    assert!(
        app.current_tool().unwrap().output.is_empty(),
        "a Waiting sibling collects nothing"
    );
}

#[test]
fn a_screen_update_appends_settled_text_and_swaps_the_live_tail() {
    // Terminal sessions stream a screen: settled text is final and gets
    // appended, while the live rows replace whatever the previous update
    // emitted — a progress bar is one row changing in place.
    let mut app = fresh();
    app.start_tool("Bash", "sudo pacman -Syy", None);
    let frames = [
        ("", " extra  10%", " extra  10%"),
        ("", " extra  50%", " extra  50%"),
        (
            ":: Synchronizing package databases...\n",
            " extra 100%\n multilib 100%",
            ":: Synchronizing package databases...\n extra 100%\n multilib 100%",
        ),
    ];
    for (settled, live, want) in frames {
        app.push_tool_screen(settled, live);
        assert_eq!(app.current_tool().unwrap().output, want);
    }
}

#[test]
fn a_fresh_call_has_no_live_tail() {
    let mut app = fresh();
    app.start_tool("Bash", "one", None);
    let first_screen = "the first call's screen";
    app.push_tool_screen("", first_screen);
    app.end_tool(&format!("Exit code: 0\n{first_screen}"), true);
    app.start_tool("Bash", "two", None);
    app.push_tool_screen("", "second");
    assert_eq!(
        app.current_tool().unwrap().output,
        "second",
        "a new call's tail starts from zero"
    );
}

#[test]
fn a_screen_update_reaches_only_a_running_call() {
    let mut app = fresh();
    app.push_tool_screen("pre\n", "post"); // no call at all: no panic
    app.start_tool_batch(&ping_batch());
    app.push_tool_screen("pre\n", "post");
    assert!(
        app.current_tool().unwrap().output.is_empty(),
        "screens only reach a call that is Running"
    );
}

#[test]
fn each_change_to_the_live_call_bumps_the_revision() {
    // A same-length repaint (45% → 46%) leaves the length the transcript
    // cache watches untouched; the revision is what signals the change.
    let mut app = fresh();
    app.start_tool("Bash", "x", None);
    let initial = app.tool_revision();
    app.push_tool_screen("", "45%");
    let after_first = app.tool_revision();
    assert!(after_first > initial);
    app.push_tool_screen("", "46%"); // same length, still new content
    let after_second = app.tool_revision();
    assert!(after_second > after_first);
    app.set_tool_title("y");
    assert!(app.tool_revision() > after_second);
}

#[test]
fn a_refined_title_replaces_the_live_calls_header() {
    let mut app = fresh();
    app.start_tool("BashSession", "b7x2k9m1q ← y⏎", None);
    app.set_tool_title("sudo pacman -Syy ← y⏎");
    assert_eq!(app.current_tool().unwrap().args, "sudo pacman -Syy ← y⏎");
    app.end_tool("Exit code: 0\ndone", true);
    app.set_tool_title("stray"); // nothing live: no panic, no change
    assert!(app.current_tool().is_none());
}

#[test]
fn apply_tool_screen_replaces_only_the_live_rows() {
    let mut transcript = String::from("settled\n");
    let first_live = crate::app::apply_tool_screen(&mut transcript, 0, "", "é live");
    assert_eq!(transcript, "settled\né live");
    let second_live = crate::app::apply_tool_screen(&mut transcript, first_live, "more\n", "next");
    assert_eq!(transcript, "settled\nmore\nnext");
    assert_eq!(second_live, "next".len());
}

#[test]
fn streamed_output_is_not_charged_to_the_token_tally() {
    // Tokens are charged exactly once in end_tool against the authoritative
    // ToolEnd output; charging fragments too would double count.
    let mut app = fresh();
    app.begin_stream();
    app.start_tool("Bash", "echo hi", None);
    app.push_tool_output("hi\n");
    assert_eq!(
        app.status().unwrap().tokens,
        0,
        "streaming alone costs nothing"
    );
    app.end_tool("Exit code: 0\nhi", true);
    assert!(
        app.status().unwrap().tokens > 0,
        "end_tool charges the final output once"
    );
}

#[test]
fn sending_the_front_call_background_settles_it_as_backgrounded() {
    let mut app = fresh();
    app.begin_stream();
    app.start_tool("Bash", "ping x.com", None);
    let sent = app
        .background_tool(
            "Command running in the background. Output is streaming to /tmp/a0/s1/bash_1.output.",
        )
        .expect("the running call settles");
    assert_eq!(sent.status, ToolStatus::Backgrounded);
    assert_eq!(
        sent.output,
        "Command running in the background. Output is streaming to /tmp/a0/s1/bash_1.output."
    );
    assert!(app.current_tool().is_none(), "the live queue emptied");
    assert_eq!(
        app.conversation.history.last(),
        Some(&HistoryItem::Tool(sent)),
        "a backgrounded cell is history, ready to repaint and replay"
    );
}

// ----- path rendering in file-tool headers (docs/tools/tools.md) -----

/// The documentation's example session: cwd `~/Codes/tests`, home
/// `/home/devuser`.
fn example_paths() -> PathDisplay {
    PathDisplay::new(
        "/home/devuser/Codes/tests",
        Some(std::path::PathBuf::from("/home/devuser")),
    )
}

#[test]
fn paths_below_the_cwd_read_relative() {
    let paths = example_paths();
    let cases = [
        ("/home/devuser/Codes/tests/hello.py", "hello.py"),
        ("/home/devuser/Codes/tests/hello/hello.py", "hello/hello.py"),
        ("/home/devuser/Codes/tests", "."),
        ("/home/devuser/Codes/tests/dir/", "dir"),
        ("/home/devuser/Codes/tests/./a/../hello.py", "hello.py"),
    ];
    for (input, expected) in cases {
        assert_eq!(paths.display(input), expected, "{input}");
    }
}

#[test]
fn paths_between_home_and_cwd_read_tilde_relative() {
    let paths = example_paths();
    // Proximity does not matter; the rule asks *where*, not *how far*:
    // `~/Codes/other/x.py` says more than `../other/x.py`.
    let cases = [
        ("/home/devuser/hello.py", "~/hello.py"),
        ("/home/devuser/Codes/other/x.py", "~/Codes/other/x.py"),
        ("/home/devuser", "~"),
    ];
    for (input, expected) in cases {
        assert_eq!(paths.display(input), expected, "{input}");
    }
}

#[test]
fn paths_beyond_home_read_absolute() {
    let paths = example_paths();
    let cases = [
        ("/tmp/x.py", "/tmp/x.py"),
        ("/etc/hosts", "/etc/hosts"),
        ("/tmp/./a/../x.py", "/tmp/x.py"),
        // Another user's home is not `~`, nor is a directory whose name
        // merely starts with the home name (containment is per component).
        ("/home/other/x.py", "/home/other/x.py"),
        ("/home/devuserx/f", "/home/devuserx/f"),
    ];
    for (input, expected) in cases {
        assert_eq!(paths.display(input), expected, "{input}");
    }
}

#[test]
fn a_relative_path_is_resolved_against_the_cwd_first() {
    let paths = example_paths();
    assert_eq!(paths.display("hello.py"), "hello.py");
    assert_eq!(paths.display("./src/../hello.py"), "hello.py");
    // A climb out of the cwd lands wherever it lands and is then rendered
    // by the same rules as an absolute path.
    assert_eq!(paths.display("../sib/f.txt"), "~/Codes/sib/f.txt");
    assert_eq!(paths.display("."), ".");
}

#[test]
fn no_home_means_no_tilde_rule() {
    let paths = PathDisplay::new("/home/devuser/Codes/tests", None);
    assert_eq!(
        paths.display("/home/devuser/hello.py"),
        "/home/devuser/hello.py"
    );
    assert_eq!(
        paths.display("/home/devuser/Codes/tests/hello.py"),
        "hello.py"
    );
}

#[test]
fn the_verbatim_policy_returns_paths_untouched() {
    // The unit-test default, also used when the cwd cannot be read: the
    // header repeats the argument as given.
    for path in [
        "/home/devuser/Codes/tests/hello.py",
        "/home/devuser/hello.py",
        "/tmp/./x.py",
        "../rel/path.txt",
    ] {
        assert_eq!(PathDisplay::VERBATIM.display(path), path);
        assert_eq!(PathDisplay::default().display(path), path);
    }
    // With a relative cwd there is nothing to resolve against either.
    assert_eq!(
        PathDisplay::new("relative", None).display("/tmp/x.py"),
        "/tmp/x.py"
    );
}

#[test]
fn the_policy_recognises_its_scratchpad_and_any_session_layout() {
    // This session's own scratchpad, wherever ZEROTH_SCRATCHPAD_DIR puts it.
    let paths = example_paths().with_scratchpad(Some("/home/devuser/scratch".into()));
    assert!(paths.in_scratchpad("/home/devuser/scratch/guess.py"));
    assert!(!paths.in_scratchpad("/home/devuser/scratch"));
    assert!(!paths.in_scratchpad("/home/devuser/hello.py"));
    assert!(
        !paths.in_scratchpad("guess.py"),
        "a relative path belongs to the project"
    );
    // And any session's scratchpad by layout, so a resumed conversation
    // still knows files written there by an earlier process.
    assert!(PathDisplay::VERBATIM.in_scratchpad("/tmp/zeroth-0/a-1/scratchpad/x.py"));
    assert!(!PathDisplay::VERBATIM.in_scratchpad("/tmp/x.py"));
    // A relative scratchpad directory is never a scratchpad.
    assert!(
        !PathDisplay::VERBATIM
            .with_scratchpad(Some("scratch".into()))
            .in_scratchpad("scratch/x.py")
    );
}

#[test]
fn the_app_stays_verbatim_until_the_boundary_installs_a_policy() {
    let mut app = fresh();
    assert_eq!(*app.path_display(), PathDisplay::VERBATIM);
    app.set_path_display(example_paths());
    assert_eq!(
        app.path_display().display("/home/devuser/hello.py"),
        "~/hello.py"
    );
}

#[test]
fn a_header_links_to_the_files_absolute_url() {
    // A `● Write(hello.py)` header's `file://` target names the whole file,
    // however short the displayed form is (docs/ui/links.md).
    let paths = example_paths();
    assert_eq!(
        paths
            .file_url("/home/devuser/Codes/tests/hello.py")
            .as_deref(),
        Some("file:///home/devuser/Codes/tests/hello.py")
    );
    assert_eq!(
        paths.file_url("hello.py").as_deref(),
        Some("file:///home/devuser/Codes/tests/hello.py"),
        "a relative argument joins the cwd"
    );
    assert_eq!(
        paths.file_url("/home/devuser/hello.py").as_deref(),
        Some("file:///home/devuser/hello.py"),
        "the `~` form still links the absolute file"
    );
    assert_eq!(paths.file_url(""), None);
    assert_eq!(
        paths.file_url("~/notes.txt").as_deref(),
        Some("file:///home/devuser/notes.txt"),
        "`~/` expands against home, not against the cwd"
    );
    assert_eq!(paths.file_url("~").as_deref(), Some("file:///home/devuser"));
    assert_eq!(
        PathDisplay::new("/repo", None).file_url("~/notes.txt"),
        None,
        "without home a `~/` path cannot resolve"
    );
}

#[test]
fn the_verbatim_policy_links_only_paths_it_can_locate() {
    // Without a cwd an absolute path stands on its own; a relative one has
    // no base.
    assert_eq!(
        PathDisplay::VERBATIM.file_url("/tmp/x.py").as_deref(),
        Some("file:///tmp/x.py")
    );
    assert_eq!(PathDisplay::VERBATIM.file_url("rel/x.py"), None);
    assert_eq!(
        PathDisplay::new("relative", None).file_url("rel/x.py"),
        None
    );
}

// ----- announced rounds (docs/providers/prompt-caching.md) -----

fn round_call(id: &str, name: &str) -> zeroth_kernel::stream::RoundCall {
    round_call_with(id, name, "{}")
}

/// A round entry carrying the exact arguments the model wrote.
fn round_call_with(id: &str, name: &str, arguments: &str) -> zeroth_kernel::stream::RoundCall {
    zeroth_kernel::stream::RoundCall {
        id: id.to_string(),
        name: name.to_string(),
        arguments: arguments.to_string(),
    }
}

/// Opens a model round from `(id, name)` pairs.
fn announce_round(app: &mut App, entries: &[(&str, &str)]) {
    let calls = entries
        .iter()
        .map(|(id, name)| round_call(id, name))
        .collect();
    app.open_round(calls);
}

/// Records the standard TaskUpdate outcome used by the round tests.
fn settle_task(app: &mut App) {
    app.record_task_call(
        "TaskUpdate",
        "#1 → completed",
        r#"{"status":"completed","taskId":"1"}"#,
        "Updated task #1 status",
        true,
        zeroth_state::tasks::TaskStore::new(),
    );
}

/// Collects `(call_id, batch)` for tool and task records, in history order.
fn identity_rows(app: &App) -> Vec<(Option<String>, Option<u64>)> {
    app.conversation
        .history
        .iter()
        .filter_map(|item| match item {
            HistoryItem::Tool(tool) => Some((tool.call_id.clone(), tool.batch)),
            HistoryItem::TaskCall(record) => Some((record.call_id.clone(), record.batch)),
            _ => None,
        })
        .collect()
}

#[test]
fn an_announced_round_stamps_every_record_with_provider_id_and_one_batch() {
    // One model round: a bash call, a task call, a read — in that order.
    // The batch announcement lists the two visible calls; the task call
    // settles through its own event. Each record still ends up with the
    // provider's id for its call and the round's single batch id.
    let mut app = fresh();
    app.begin_stream();
    announce_round(
        &mut app,
        &[
            ("call_x", "bash"),
            ("call_t", "taskupdate"),
            ("call_y", "read"),
        ],
    );
    let batch = app.open_round_batch().expect("a round is open");
    app.start_tool_batch(&[summary_of("Bash", "ls"), summary_of("Read", "a.rs")]);
    app.start_tool("Bash", "ls", Some(r#"{"command":"ls"}"#));
    app.end_tool("a", true);
    settle_task(&mut app);
    app.start_tool("Read", "a.rs", Some(r#"{"path":"a.rs"}"#));
    app.end_tool("source", true);
    let expected: Vec<_> = ["call_x", "call_t", "call_y"]
        .into_iter()
        .map(|id| (Some(id.to_string()), Some(batch)))
        .collect();
    assert_eq!(
        identity_rows(&app),
        expected,
        "{:?}",
        app.conversation.history
    );
}

/// Collects `(call_id, position)` across tools, task records and agents.
fn position_rows(app: &App) -> Vec<(Option<String>, Option<usize>)> {
    app.conversation
        .history
        .iter()
        .flat_map(|item| match item {
            HistoryItem::Tool(tool) => vec![(tool.call_id.clone(), tool.position)],
            HistoryItem::TaskCall(record) => vec![(record.call_id.clone(), record.position)],
            HistoryItem::AgentGroup(group) => group
                .agents
                .iter()
                .map(|entry| (entry.call_id.clone(), entry.position))
                .collect(),
            _ => Vec::new(),
        })
        .collect()
}

#[test]
fn an_announced_round_stamps_each_record_with_its_model_order_index() {
    // The model's round is [bash, agent, taskupdate, read]. The agent group
    // settles first and the task call through its own event, so records land
    // in a different order — yet each carries the index the model gave its
    // call, letting replay rebuild the wire order.
    let mut app = fresh();
    app.begin_stream();
    announce_round(
        &mut app,
        &[
            ("call_b", "bash"),
            ("call_a", "agent"),
            ("call_t", "taskupdate"),
            ("call_r", "read"),
        ],
    );
    let mut specs = agent_specs(false);
    specs.truncate(1);
    specs[0].call_id = Some("call_a".to_string());
    app.start_agent_group(false, &specs);
    assert_eq!(
        app.agents()[0].position,
        Some(1),
        "the launch's index in the round"
    );
    app.finish_agent_group(
        false,
        &[AgentCallDone {
            id: "a1".into(),
            output: "done".into(),
            ok: true,
        }],
    );
    app.start_tool_batch(&[summary_of("Bash", "ls"), summary_of("Read", "a.rs")]);
    app.start_tool("Bash", "ls", Some(r#"{"command":"ls"}"#));
    app.end_tool("a", true);
    settle_task(&mut app);
    app.start_tool("Read", "a.rs", Some(r#"{"path":"a.rs"}"#));
    app.end_tool("source", true);
    let wanted: Vec<_> = [("call_a", 1), ("call_b", 0), ("call_t", 2), ("call_r", 3)]
        .into_iter()
        .map(|(id, slot)| (Some(id.to_string()), Some(slot)))
        .collect();
    assert_eq!(
        position_rows(&app),
        wanted,
        "{:?}",
        app.conversation.history
    );
}

#[test]
fn an_announced_round_hands_each_waiting_call_the_models_arguments() {
    // The batch announcement carries summaries only; the preceding round
    // holds the model's raw arguments, so a call that never reaches its own
    // ToolStart still records exactly what was asked for.
    let ping = r#"{"command":"ping google.com -c 10","timeout":60000}"#;
    let ls = r#"{"command":"ls -la","description":"List files"}"#;
    let mut app = fresh();
    app.begin_stream();
    app.open_round(vec![
        round_call_with("call_ping", "bash", ping),
        round_call_with("call_ls", "bash", ls),
    ]);
    app.start_tool_batch(&[
        summary_of("Bash", "ping google.com -c 10"),
        summary_of("Bash", "ls -la"),
    ]);
    let arguments: Vec<Option<&str>> = app
        .tool_queue()
        .iter()
        .map(|call| call.arguments.as_deref())
        .collect();
    assert_eq!(arguments, [Some(ping), Some(ls)]);
    // A hook's `updatedInput` rewrites what actually runs: the call's own
    // ToolStart still has the last word.
    let rewritten = r#"{"command":"ping google.com -c 3"}"#;
    app.start_tool("Bash", "ping google.com -c 3", Some(rewritten));
    assert_eq!(
        app.current_tool()
            .and_then(|call| call.arguments.as_deref()),
        Some(rewritten)
    );
}

#[test]
fn an_interrupted_round_still_replays_every_call() {
    // A parallel model round: two bash calls. The first is running when Esc
    // lands, the second still `⎿ Waiting…`. The next request must include
    // both — one assistant message with the provider's ids and the model's
    // arguments — each answered `Interrupted by user`, then the notice. A
    // missing call would make the model forget it ever made it.
    let ping = r#"{"command":"ping google.com -c 10","timeout":60000}"#;
    let ls = r#"{"command":"ls -la","description":"List files"}"#;
    let mut app = fresh();
    app.record_user_message("ping google, then list the files");
    app.begin_stream();
    app.open_round(vec![
        round_call_with("call_ping", "bash", ping),
        round_call_with("call_ls", "bash", ls),
    ]);
    app.start_tool_batch(&[
        summary_of("Bash", "ping google.com -c 10"),
        summary_of("Bash", "ls -la"),
    ]);
    app.start_tool("Bash", "ping google.com -c 10", Some(ping));
    app.interrupt_turn(0).expect("a turn was active");

    use zeroth_context::{ContextMessage, ContextRole, ContextToolCall};
    assert_eq!(
        zeroth_context::context_messages(&app.conversation.history),
        vec![
            ContextMessage::new(ContextRole::User, "ping google, then list the files"),
            ContextMessage::assistant_tool_calls(
                "",
                vec![
                    ContextToolCall::new("call_ping", "bash", ping),
                    ContextToolCall::new("call_ls", "bash", ls),
                ],
            ),
            ContextMessage::tool_result("call_ping", INTERRUPT_TOOL_OUTPUT),
            ContextMessage::tool_result("call_ls", INTERRUPT_TOOL_OUTPUT),
            ContextMessage::new(ContextRole::User, format!("[error] {INTERRUPT_NOTICE}")),
        ]
    );
}

#[test]
fn a_batch_from_no_round_has_no_ids() {
    // The offline dummy announces batches but never rounds: its records stay
    // unstamped and replay under synthetic ids, as before.
    let mut app = fresh();
    app.begin_stream();
    app.start_tool_batch(&[summary_of("Bash", "ls")]);
    app.start_tool("Bash", "ls", None);
    app.end_tool("a", true);
    let HistoryItem::Tool(tool) = &app.conversation.history[0] else {
        panic!("a tool record: {:?}", app.conversation.history);
    };
    assert_eq!(tool.call_id, None);
    assert_eq!(tool.batch, Some(1));
    assert_eq!(tool.position, None);
}

#[test]
fn each_round_gets_its_own_batch_and_a_new_turn_forgets_the_old_one() {
    let mut app = fresh();
    app.begin_stream();
    app.open_round(vec![round_call("call_1", "bash")]);
    app.start_tool_batch(&[summary_of("Bash", "ls")]);
    app.start_tool("Bash", "ls", None);
    app.end_tool("a", true);
    app.open_round(vec![round_call("call_2", "bash")]);
    app.start_tool_batch(&[summary_of("Bash", "pwd")]);
    app.start_tool("Bash", "pwd", None);
    app.end_tool("/x", true);
    let batches: Vec<Option<u64>> = app
        .conversation
        .history
        .iter()
        .filter_map(|item| match item {
            HistoryItem::Tool(tool) => Some(tool.batch),
            _ => None,
        })
        .collect();
    assert_eq!(batches.len(), 2);
    assert_ne!(
        batches[0], batches[1],
        "two rounds, two batches: {batches:?}"
    );
    app.begin_stream();
    assert_eq!(app.open_round_batch(), None, "a new turn opens on no round");
}

// ----- live tails: which rows still move (docs/ui/tool-streaming.md) -----

#[test]
fn the_live_tail_stamps_the_redrawn_row_and_keeps_the_others() {
    // Pacman's progress bars: the finished lower bar keeps its last-change
    // stamp while the upper one is being redrawn.
    let mut tail = LiveTail::default();
    let mut out = String::new();
    tail.apply(
        &mut out,
        "",
        " core 10%\n extra 100%",
        Duration::from_secs(1),
    );
    tail.apply(
        &mut out,
        "",
        " core 50%\n extra 100%",
        Duration::from_secs(4),
    );
    assert_eq!(out, " core 50%\n extra 100%");
    assert_eq!(
        tail.changed(),
        &[Duration::from_secs(4), Duration::from_secs(1)]
    );
}

#[test]
fn the_live_tail_anchors_on_the_lowest_moving_row() {
    let mut tail = LiveTail::default();
    let mut out = String::new();
    tail.apply(
        &mut out,
        ":: Synchronizing\n",
        " core 10%\n extra 10%\n multilib 100%",
        Duration::from_secs(1),
    );
    // Everything within the newest change is still moving, so the window
    // ends at the last row — today's tail.
    assert_eq!(tail.anchor(4), 3);
    tail.apply(
        &mut out,
        "",
        " core 60%\n extra 60%\n multilib 100%",
        Duration::from_secs(4),
    );
    // Multilib stopped three seconds before the newest change; the window
    // ends at extra, the lowest row still moving.
    assert_eq!(tail.anchor(4), 2);
    // No activity at all: run to the end.
    assert_eq!(LiveTail::default().anchor(4), 3);
    assert_eq!(LiveTail::default().anchor(0), 0);
}

#[test]
fn the_live_tail_follows_activity_not_the_wall_clock() {
    // A stalled download: ten seconds with no row changing. The reference is
    // the newest change, so the window stays put instead of dropping to the
    // end and bouncing back when data resumes.
    let mut tail = LiveTail::default();
    let mut out = String::new();
    tail.apply(
        &mut out,
        "",
        " core 10%\n extra 100%",
        Duration::from_secs(1),
    );
    tail.apply(
        &mut out,
        "",
        " core 50%\n extra 100%",
        Duration::from_secs(4),
    );
    assert_eq!(tail.anchor(2), 0);
    // Ten quiet seconds change nothing: same rows, same stamps.
    tail.apply(
        &mut out,
        "",
        " core 50%\n extra 100%",
        Duration::from_secs(14),
    );
    assert_eq!(tail.anchor(2), 0);
}

#[test]
fn settled_lines_shift_the_rows_the_live_tail_compares() {
    // Rows that scroll out of reach settle; the rows after them are the same
    // rows one slot higher, stamps unchanged.
    let mut tail = LiveTail::default();
    let mut out = String::new();
    tail.apply(&mut out, "", "a\nb\nc", Duration::from_secs(1));
    tail.apply(&mut out, "a\n", "b\nc\nd", Duration::from_secs(5));
    assert_eq!(out, "a\nb\nc\nd");
    assert_eq!(
        tail.changed(),
        &[
            Duration::from_secs(1),
            Duration::from_secs(1),
            Duration::from_secs(5)
        ]
    );
}

#[test]
fn a_screen_update_carries_the_commands_clock() {
    let mut app = fresh();
    app.start_tool("Bash", "sudo pacman -Syy", None);
    app.set_command_elapsed(Some(Duration::from_secs(1)));
    app.push_tool_screen("", " core 10%\n extra 100%");
    app.set_command_elapsed(Some(Duration::from_secs(4)));
    app.push_tool_screen("", " core 20%\n extra 100%");
    assert_eq!(
        app.live_tail().anchor(2),
        0,
        "the window tracks the row still moving"
    );
    // The next call starts from zero — and so does the clock, so the old
    // command's reading never bleeds onto the new call's first rows.
    app.end_tool("Exit code: 0", true);
    app.start_tool("Bash", "ls", None);
    assert_eq!(app.command_elapsed(), None, "a new command has run no time");
    assert_eq!(*app.live_tail(), LiveTail::default());
}

#[test]
fn appended_output_settles_the_live_rows() {
    // The backend mixes both forms: text appended after live rows settles
    // them, so the next screen update replaces none of them.
    let mut app = fresh();
    app.start_tool("Bash", "x", None);
    app.push_tool_screen("", "45%");
    app.push_tool_output("\ndone\n");
    app.push_tool_screen("", "next");
    assert_eq!(app.current_tool().unwrap().output, "45%\ndone\nnext");
}

// ----- concurrent calls routed by id (docs/tools/parallel-tools.md) -----

fn three_id_batch() -> Vec<ToolCallSummary> {
    ["c1", "c2", "c3"]
        .iter()
        .map(|id| ToolCallSummary {
            call_id: Some((*id).to_string()),
            name: "Bash".to_string(),
            args: format!("run {id}"),
        })
        .collect()
}

#[test]
fn an_id_batch_runs_several_cells_at_once() {
    // Each worker announces its own call on start, so multiple cells show
    // Running side by side, each under its own id's name.
    let mut app = fresh();
    app.start_tool_batch(&three_id_batch());
    app.start_tool_for(Some("c2"), "Bash", "run c2", None);
    app.start_tool_for(Some("c1"), "Bash", "run c1", None);
    assert_eq!(app.tool_queue().len(), 3, "no cells were appended");
    assert_eq!(app.tool_queue()[0].status, ToolStatus::Running);
    assert_eq!(app.tool_queue()[1].status, ToolStatus::Running);
    assert_eq!(app.tool_queue()[2].status, ToolStatus::Waiting);
}

#[test]
fn live_output_lands_on_the_cell_named_by_its_id() {
    let mut app = fresh();
    app.start_tool_batch(&three_id_batch());
    app.start_tool_for(Some("c1"), "Bash", "run c1", None);
    app.start_tool_for(Some("c2"), "Bash", "run c2", None);
    app.push_tool_output_for(Some("c1"), "one\n");
    app.push_tool_output_for(Some("c2"), "two\n");
    app.push_tool_output_for(Some("c1"), "more\n");
    assert_eq!(app.tool_queue()[0].output, "one\nmore\n");
    assert_eq!(app.tool_queue()[1].output, "two\n");
    // Screen rows are per call too: c1's live block never overwrites c2's.
    app.push_tool_screen_for(Some("c1"), "", "10%");
    app.push_tool_screen_for(Some("c2"), "", "20%");
    app.push_tool_screen_for(Some("c1"), "", "30%");
    assert_eq!(app.tool_queue()[0].output, "one\nmore\n30%");
    assert_eq!(app.tool_queue()[1].output, "two\n20%");
}

#[test]
fn an_id_start_without_a_batch_appends_a_routable_cell() {
    // Nothing announced it, but the id still lands on the new call so later
    // fragments can find it.
    let mut app = fresh();
    app.start_tool_for(Some("solo"), "Bash", "ls", None);
    assert_eq!(app.tool_queue().len(), 1);
    assert_eq!(app.current_tool().unwrap().call_id.as_deref(), Some("solo"));
    app.push_tool_output_for(Some("solo"), "ok\n");
    assert_eq!(app.current_tool().unwrap().output, "ok\n");
}

#[test]
fn a_repeated_start_for_one_id_adds_no_cell() {
    let mut app = fresh();
    app.start_tool_batch(&three_id_batch());
    app.start_tool_for(Some("c1"), "Bash", "run c1", None);
    app.start_tool_for(Some("c1"), "Bash", "run c1", None);
    assert_eq!(app.tool_queue().len(), 3);
}

#[test]
fn an_id_resolution_leaves_running_siblings_alone() {
    let mut app = fresh();
    app.start_tool_batch(&three_id_batch());
    app.start_tool_for(Some("c1"), "Bash", "run c1", None);
    app.start_tool_for(Some("c2"), "Bash", "run c2", None);
    app.set_tool_run_for(Some("c2"), failed_tool_run());
    let resolved = app
        .end_tool_for(Some("c2"), "Exit code: 1", false)
        .expect("c2 was live");
    assert_eq!(resolved.run, failed_tool_run());
    assert_eq!(resolved.call_id.as_deref(), Some("c2"));
    // The record landed and c2's cell is gone; c1 still runs and c3 still
    // waits for its slot.
    assert!(
        matches!(app.conversation.history.last(), Some(HistoryItem::Tool(t)) if t.call_id.as_deref() == Some("c2"))
    );
    assert_eq!(app.tool_queue().len(), 2);
    assert_eq!(app.tool_queue()[0].status, ToolStatus::Running);
    assert_eq!(app.tool_queue()[0].call_id.as_deref(), Some("c1"));
    assert_eq!(app.tool_queue()[1].status, ToolStatus::Waiting);
}

#[test]
fn settling_an_id_that_is_no_longer_live_does_nothing() {
    // Esc already settled the queue; late events must not create ghost
    // cells or duplicate records.
    let mut app = fresh();
    app.start_tool_batch(&three_id_batch());
    app.fail_live_queue(
        INTERRUPT_TOOL_OUTPUT,
        zeroth_kernel::stream::ToolErrorKind::Interrupted,
    );
    let before = app.conversation.history.len();
    assert!(app.end_tool_for(Some("c1"), "late", true).is_none());
    assert!(app.reject_tool_for(Some("c2"), "late", "late").is_none());
    assert_eq!(app.conversation.history.len(), before);
    assert!(app.tool_queue().is_empty());
}

#[test]
fn ctrl_b_aims_at_the_first_running_command_by_id() {
    // The hint is drawn under every running command; the key names the first
    // one, and a sibling's runner never swallows that latch.
    let mut app = fresh();
    app.start_tool_batch(&three_id_batch());
    app.start_tool_for(Some("c2"), "Bash", "run c2", None);
    app.start_tool_for(Some("c1"), "Bash", "run c1", None);
    assert_eq!(
        app.background_target(),
        Some("c1"),
        "the queue's first running command, not the last worker to start"
    );
    app.end_tool_for(Some("c1"), "done", true);
    assert_eq!(app.background_target(), Some("c2"));
    app.end_tool_for(Some("c2"), "done", true);
    assert_eq!(app.background_target(), None, "nothing left to background");
}
