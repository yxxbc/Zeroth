//! The read/search group has a live costume and a settled one, and both must
//! agree with what Ctrl+O rebuilds (`docs/ui/tool-groups.md`): the blink-
//! bulleted `● Reading 1 file…` cell with its `⎿` hint in the strip, and the
//! dim `Read 1 file (ctrl+o to expand)` line once it reaches scrollback.

use super::*;
use crate::ui::live::preview_lines;
use crate::ui::theme::{
    TOOL_PULSE_PERIOD, reasoning_label_color, tool_dim_color, tool_running_color,
};
use crate::ui::tool_group::{live_group_lines, tool_group_lines};
use crate::ui::wrap::cols;
use zeroth_model::events::{ToolCallFragment, ToolCallSummary};
use zeroth_model::types::Reasoning;

/// A finished tool cell.
fn finished(name: &str, args: &str) -> HistoryItem {
    HistoryItem::Tool(tool(name, args, ToolStatus::Ok, "out"))
}

/// A settled thought cell of `secs`.
fn spent_thinking(secs: u64) -> HistoryItem {
    HistoryItem::Reasoning(Reasoning {
        text: "hmm".to_string(),
        secs,
        tokens: 0,
        timestamp: String::new(),
    })
}

/// Rendered rows of a line slice.
fn plain_rows(lines: &[Line]) -> Vec<String> {
    lines.iter().map(plain).collect()
}

/// An app whose stream is running.
fn in_turn() -> App {
    let mut app = App::new();
    app.begin_stream();
    app
}

/// A one-row app whose open group has already settled a read of `path`.
fn group_holding(path: &str) -> App {
    let mut app = in_turn();
    app.start_tool("Read", path, None);
    app.end_tool("1 x", true);
    assert_eq!(
        app.place_resolved_tool(),
        zeroth_app::app::ToolPlacement::Held
    );
    app
}

/// Build the batch announcement for `(name, args)` pairs.
fn announce(pairs: &[(&str, &str)]) -> Vec<ToolCallSummary> {
    pairs
        .iter()
        .map(|(name, args)| ToolCallSummary {
            call_id: None,
            name: (*name).to_string(),
            args: (*args).to_string(),
        })
        .collect()
}

#[test]
fn a_settled_group_is_one_dim_bullet_less_line_in_the_references_clause_order() {
    let group = [
        finished("Read", "mathutil.py"),
        finished("Bash", "grep -rn add ."),
        finished("Bash", "ls -la"),
    ];
    let lines = tool_group_lines(&group, 100, &PathDisplay::VERBATIM);
    assert_eq!(
        plain_rows(&lines),
        [
            "Ran 1 search, read 1 file, listed 1 directory (ctrl+o to expand)",
            "  Search \"add\" · ."
        ]
    );
    let first = &lines[0];
    let all_dim = first
        .spans
        .iter()
        .all(|span| span.style.fg == Some(reasoning_label_color()));
    assert!(
        all_dim,
        "the whole line wears the settled thought's dim: {first:?}"
    );
}

#[test]
fn the_clauses_count_in_the_plural_and_the_counts_stand_out() {
    let group = [
        finished("Read", "a.py"),
        finished("Read", "b.py"),
        finished("Bash", "cat c.py"),
        finished("Bash", "ls"),
        finished("Bash", "ls src"),
    ];
    let lines = tool_group_lines(&group, 100, &PathDisplay::VERBATIM);
    assert_eq!(
        plain_rows(&lines),
        [
            "Read 3 files, listed 2 directories (ctrl+o to expand)",
            "  ⎿  a.py, b.py (+3)",
        ]
    );
    let count = lines[0]
        .spans
        .iter()
        .find(|span| span.content == "3")
        .expect("the count is its own span");
    assert!(count.style.add_modifier.contains(Modifier::BOLD));
}

#[test]
fn the_thoughts_a_group_held_leave_only_its_line() {
    // Thoughts that settled while the group was open leave nothing inline:
    // scrollback shows only the group's line, while Ctrl+O still has every
    // thought (docs/ui/tool-groups.md *Thoughts*).
    let group = [
        finished("Read", "a.py"),
        spent_thinking(2),
        finished("Bash", "ls -la"),
        spent_thinking(1),
    ];
    let lines = tool_group_lines(&group, 100, &PathDisplay::VERBATIM);
    assert_eq!(
        plain_rows(&lines),
        [
            "Read 1 file, listed 1 directory (ctrl+o to expand)",
            "  ⎿  a.py, $ ls -la",
        ]
    );
}

#[test]
fn only_a_thought_outside_the_group_keeps_its_line() {
    // A thought before the first read is not part of the group; those between
    // and after the calls are, and stay out of the conversation. Verbose
    // output gives every call and thought a cell again.
    let history = vec![
        msg(Role::User, "look around"),
        spent_thinking(3),
        finished("Bash", "ls -la"),
        spent_thinking(2),
        finished("Read", "a.py"),
        spent_thinking(1),
        msg(Role::Assistant, "Done."),
    ];
    let thought_rows = |verbose: bool| -> Vec<String> {
        plain_rows(&conversation_lines(
            &history,
            80,
            &PathDisplay::VERBATIM,
            verbose,
        ))
        .into_iter()
        .filter(|row| row.trim_start().starts_with("Thought for"))
        .map(|row| row.trim_start().to_string())
        .collect()
    };
    // 提示只挂在同一回合最后一张折叠卡上（`docs/ui/redesign.md` §1.12）；
    // 思考行仍在，只是不再重复那句提示。
    assert_eq!(thought_rows(false), ["Thought for 3s"]);
    let rows = plain_rows(&conversation_lines(
        &history,
        80,
        &PathDisplay::VERBATIM,
        false,
    ));
    let hints = rows.iter().filter(|row| row.contains("(ctrl+o")).count();
    assert_eq!(hints, 1, "{rows:#?}");
    assert_eq!(thought_rows(true).len(), 3, "{:#?}", thought_rows(true));
}

#[test]
fn a_narrow_terminal_drops_the_hint_before_it_cuts_the_clauses() {
    let group = [finished("Read", "a.py"), finished("Bash", "ls -la")];
    let wide = &tool_group_lines(&group, 34, &PathDisplay::VERBATIM)[0];
    assert_eq!(plain(wide), "Read 1 file, listed 1 directory");
    let squeezed = &tool_group_lines(&group, 20, &PathDisplay::VERBATIM)[0];
    let text = plain(squeezed);
    assert!(cols(&text) <= 20, "{text:?}");
    assert!(text.ends_with('…'), "{text:?}");
}

#[test]
fn the_conversation_collapses_a_run_of_reads_unless_verbose() {
    let history = vec![
        msg(Role::User, "what does mathutil do?"),
        finished("Read", "mathutil.py"),
        finished("Bash", "ls -la"),
        msg(Role::Assistant, "It adds numbers."),
    ];
    let collapsed = plain_rows(&conversation_lines(
        &history,
        80,
        &PathDisplay::VERBATIM,
        false,
    ));
    assert!(
        collapsed
            .iter()
            .any(|row| row.contains("Read 1 file, listed 1 directory (ctrl+o to expand)")),
        "{collapsed:#?}"
    );
    assert!(
        !collapsed.iter().any(|row| row.starts_with("● Read(")),
        "{collapsed:#?}"
    );
    let verbose = plain_rows(&conversation_lines(
        &history,
        80,
        &PathDisplay::VERBATIM,
        true,
    ));
    assert!(
        verbose.iter().any(|row| row.contains("Read(mathutil.py)")),
        "{verbose:#?}"
    );
    assert!(
        verbose.iter().any(|row| row.contains("Bash(ls -la)")),
        "{verbose:#?}"
    );
    assert!(
        !verbose.iter().any(|row| row.contains("listed 1 directory")),
        "{verbose:#?}"
    );
}

#[test]
fn a_call_that_is_not_a_read_keeps_its_cell_between_two_groups() {
    let history = vec![
        finished("Read", "a.py"),
        HistoryItem::Tool(tool("Edit", "a.py", ToolStatus::Ok, "Updated a.py")),
        finished("Read", "a.py"),
    ];
    let rows = plain_rows(&conversation_lines(
        &history,
        80,
        &PathDisplay::VERBATIM,
        false,
    ));
    // 同一回合里各张折叠卡共用一句提示，只挂在最后一张上
    // （`docs/ui/redesign.md` §1.12）。
    let hints = rows
        .iter()
        .filter(|row| row.contains("(ctrl+o to expand)"))
        .count();
    assert_eq!(hints, 1, "{rows:#?}");
    let groups = rows
        .iter()
        .filter(|row| row.contains("Read 1 file"))
        .count();
    assert_eq!(groups, 2, "both read groups are still drawn: {rows:#?}");
    assert!(
        rows.iter().any(|row| row.contains("Edit(a.py)")),
        "{rows:#?}"
    );
}

#[test]
fn a_rebuild_leaves_out_the_group_still_open() {
    let history = vec![msg(Role::User, "look"), finished("Read", "a.py")];
    assert_eq!(
        committed_history(&history, &VecDeque::new(), Some(1)).len(),
        1,
        "the held read belongs to the strip, not to scrollback"
    );
    assert_eq!(committed_history(&history, &VecDeque::new(), None).len(), 2);
}

#[test]
fn the_live_cell_counts_the_held_and_the_running_reads_under_a_blinking_bullet() {
    let mut app = group_holding("mathutil.py");
    // The read's value has had its hold by the time the listing starts, so
    // the next tick shows the listing (docs/ui/tool-groups.md).
    app.advance_group_hint(Duration::ZERO);
    app.start_tool("Bash", "ls -la", None);
    app.advance_group_hint(zeroth_app::app::GROUP_HINT_HOLD);
    let shown = live_group_lines(&app, 80, Some(Duration::ZERO), true);
    assert_eq!(
        plain_rows(&shown),
        [
            "● Reading 1 file, listing 1 directory… (ctrl+o to expand)",
            "  ⎿  $ ls -la",
        ]
    );
    assert_eq!(
        shown[0].spans[0].style.fg,
        Some(tool_running_color()),
        "the live bullet is the running colour"
    );
    let blink_off = live_group_lines(&app, 80, Some(TOOL_PULSE_PERIOD / 2), true);
    assert_eq!(
        blink_off[0].spans[0].content, "  ",
        "the off phase blanks the bullet with spaces of the same width"
    );
    assert!(
        plain(&blink_off[0]).starts_with("  Reading 1 file"),
        "the wording keeps its column: {:?}",
        plain(&blink_off[0])
    );
    assert_eq!(
        blink_off[0].spans[0].style.fg,
        Some(tool_running_color()),
        "the blank keeps the same grey rather than a second shade"
    );
}

#[test]
fn a_parallel_batch_shows_its_first_calls_value_first_then_the_next() {
    // docs/ui/tool-groups.md *The hint row*: a read and a listing in one
    // round, both resolved before any frame. Each value now holds the row for
    // GROUP_HINT_HOLD instead of the row jumping straight to the last one.
    let mut app = in_turn();
    let batch = announce(&[("Read", "README.md"), ("Bash", "ls -la")]);
    app.start_tool_batch(&batch);
    for (name, args) in [("Read", "README.md"), ("Bash", "ls -la")] {
        app.start_tool(name, args, None);
        app.end_tool("out", true).expect("running");
        app.place_resolved_tool();
    }
    let t0 = Duration::from_secs(5);
    app.advance_group_hint(t0);
    assert_eq!(
        plain_rows(&live_group_lines(&app, 80, None, true)),
        [
            "● Reading 1 file, listing 1 directory… (ctrl+o to expand)",
            "  ⎿  README.md",
        ]
    );
    app.advance_group_hint(t0 + zeroth_app::app::GROUP_HINT_HOLD);
    assert_eq!(
        plain_rows(&live_group_lines(&app, 80, None, true)),
        [
            "● Reading 1 file, listing 1 directory… (ctrl+o to expand)",
            "  ⎿  $ ls -la",
        ]
    );
}

#[test]
fn a_command_running_two_seconds_shows_its_clock_on_the_hint_row() {
    // The reference's collapsed group does the same, so a long search never
    // looks frozen: its own clock first, then how much it has printed.
    let mut app = in_turn();
    app.start_tool("Bash", "grep -rn todo .", None);
    app.set_command_elapsed(Some(Duration::from_millis(1900)));
    let hint = |app: &App| plain_rows(&live_group_lines(app, 80, None, true))[1].clone();
    assert_eq!(hint(&app), "  ⎿  $ grep -rn todo .");
    app.set_command_elapsed(Some(Duration::from_secs(12)));
    assert_eq!(hint(&app), "  ⎿  $ grep -rn todo . (12s)");
    app.push_tool_output("a.rs:1: todo\n");
    assert_eq!(hint(&app), "  ⎿  $ grep -rn todo . (12s · 1 line)");
    app.push_tool_output("b.rs:2: todo\n");
    app.set_command_elapsed(Some(Duration::from_secs(65)));
    assert_eq!(hint(&app), "  ⎿  $ grep -rn todo . (1m 5s · 2 lines)");
    // Too narrow for both: the command stays whole and the clock moves,
    // intact, to the row beneath.
    assert_eq!(
        plain_rows(&live_group_lines(&app, 34, None, true))[1..],
        ["  ⎿  $ grep -rn todo .", "       (1m 5s · 2 lines)"]
    );
}

#[test]
fn the_clock_rides_only_the_running_commands_own_value() {
    // A row still displaying an earlier call's value never shows the clock of
    // the command running behind it.
    let mut app = group_holding("mathutil.py");
    app.start_tool("Bash", "grep -rn todo .", None);
    app.set_command_elapsed(Some(Duration::from_secs(12)));
    let t0 = Duration::from_secs(5);
    app.advance_group_hint(t0);
    let hint = |app: &App| plain_rows(&live_group_lines(app, 80, None, true))[1].clone();
    assert_eq!(hint(&app), "  ⎿  mathutil.py");
    app.advance_group_hint(t0 + zeroth_app::app::GROUP_HINT_HOLD);
    assert_eq!(hint(&app), "  ⎿  $ grep -rn todo . (12s)");
}

#[test]
fn between_calls_the_open_group_keeps_its_last_read_as_the_hint() {
    let app = group_holding("mathutil.py");
    let lines = live_group_lines(&app, 80, Some(Duration::ZERO), true);
    assert_eq!(
        plain_rows(&lines),
        ["● Reading 1 file… (ctrl+o to expand)", "  ⎿  mathutil.py",]
    );
}

#[test]
fn a_command_hint_shows_every_line_of_the_command() {
    // Nothing is hidden: every line of the command gets its own row, keeps
    // its typed spacing, and hangs under the text after the `$ `.
    let mut app = in_turn();
    app.start_tool(
        "Bash",
        "grep -rn  \"def add\"   src\ngrep -rn \"def sub\" src",
        None,
    );
    let lines = live_group_lines(&app, 80, None, true);
    assert_eq!(
        plain_rows(&lines),
        [
            "● Running 1 search… (ctrl+o to expand)",
            "  ⎿  $ grep -rn  \"def add\"   src",
            "       grep -rn \"def sub\" src",
        ]
    );
}

#[test]
fn a_long_command_wraps_under_the_hint_instead_of_being_cut() {
    let mut app = in_turn();
    app.start_tool(
        "Bash",
        "grep -rn \"fn render\" src/ui src/app src/tui",
        None,
    );
    assert_eq!(
        plain_rows(&live_group_lines(&app, 34, None, true))[1..],
        [
            "  ⎿  $ grep -rn \"fn render\" src/ui",
            "       src/app src/tui",
        ]
    );
}

#[test]
fn verbose_output_has_no_live_group() {
    let mut app = group_holding("a.py");
    app.settings_mut().verbose = true;
    assert!(live_group_lines(&app, 80, None, true).is_empty());
}

#[test]
fn the_strip_shows_the_open_group_between_rounds() {
    // The read resolved and the model is composing its next call: the cell
    // remains, bullet still blinking, until something replaces it.
    let app = group_holding("mathutil.py");
    let rows = preview_rows(&app, 80);
    let preview = preview_lines(&app, 80, None, rows);
    assert_eq!(usize::from(rows), preview.len());
    assert_eq!(
        plain_rows(&preview),
        ["● Reading 1 file… (ctrl+o to expand)", "  ⎿  mathutil.py",]
    );
}

#[test]
fn the_strip_shows_the_group_over_the_rest_of_its_batch() {
    let mut app = group_holding("a.py");
    let batch = announce(&[("Bash", "ls -la"), ("Write", "b.py")]);
    app.advance_group_hint(Duration::ZERO);
    app.start_tool_batch(&batch);
    app.start_tool("Bash", "ls -la", None);
    app.advance_group_hint(zeroth_app::app::GROUP_HINT_HOLD);
    let rows = preview_rows(&app, 80);
    let preview = plain_rows(&preview_lines(&app, 80, None, rows));
    assert_eq!(usize::from(rows), preview.len());
    assert_eq!(
        preview[..4],
        [
            "● Reading 1 file, listing 1 directory… (ctrl+o to expand)".to_string(),
            "  ⎿  $ ls -la".to_string(),
            String::new(),
            "● Write(b.py)".to_string(),
        ],
        "{preview:#?}"
    );
    assert!(
        preview.iter().any(|row| row.contains("Waiting…")),
        "{preview:#?}"
    );
}

#[test]
fn a_thinking_phase_inside_the_group_leaves_the_strip_to_its_cell() {
    // While the group is open there is no `● Thinking…` block: the status
    // line carries the thinking state and Ctrl+O has the thought
    // (docs/ui/tool-groups.md *Thoughts*).
    let mut app = group_holding("a.py");
    app.begin_reasoning();
    app.push_thinking("Now the tests.");
    let rows = preview_rows(&app, 80);
    let preview = plain_rows(&preview_lines(&app, 80, None, rows));
    assert_eq!(usize::from(rows), preview.len());
    assert_eq!(
        preview,
        ["● Reading 1 file… (ctrl+o to expand)", "  ⎿  a.py"]
    );
}

#[test]
fn a_thought_with_no_group_open_keeps_its_own_block() {
    let mut app = in_turn();
    app.begin_reasoning();
    app.push_thinking("Before anything is read.");
    let rows = preview_rows(&app, 80);
    let preview = plain_rows(&preview_lines(&app, 80, None, rows));
    assert_eq!(usize::from(rows), preview.len());
    // The live header now carries the phase's token count
    // (`docs/ui/thinking-stream.md`); the tile's own `Thinking…` label does
    // not.
    assert_eq!(
        preview.len(),
        1,
        "only the header shows; the body is Ctrl+O's"
    );
    assert!(
        preview[0].starts_with("● Thinking… · ") && preview[0].ends_with(" toks"),
        "the thought header names its tokens: {:?}",
        preview[0]
    );
}

#[test]
fn the_permission_prompt_keeps_the_open_group_above_the_call_it_asks_about() {
    let mut app = group_holding("a.py");
    app.start_tool_batch(&announce(&[("Bash", "ls -la")]));
    app.open_permission(zeroth_model::permission::PermissionRequest {
        call_id: None,
        id: "p1".to_string(),
        kind: zeroth_model::permission::PermissionKind::Bash,
        target: "ls -la".to_string(),
        body: String::new(),
        detail: None,
        agent: None,
        agent_id: None,
    });
    let page = plain_rows(&permission_lines(&app, 80, 40));
    assert_eq!(page[0], "● Reading 1 file… (ctrl+o to expand)", "{page:#?}");
    assert!(
        page.iter().any(|row| row.starts_with("● Bash(ls -la)")),
        "{page:#?}"
    );
}

// ===== scratchpad edits (docs/ui/tool-groups.md *Scratchpad edits*) =====

/// The session scratchpad directory the verbatim path policy knows about.
const PAD: &str = "/tmp/zeroth-0/s1/scratchpad";

/// A file inside the scratchpad.
fn pad(name: &str) -> String {
    format!("{PAD}/{name}")
}

/// A finished edit-style tool cell.
fn edited(name: &str, path: &str, output: &str) -> HistoryItem {
    HistoryItem::Tool(tool(name, path, ToolStatus::Ok, output))
}

/// One streamed fragment of a `write`, under slot 0.
fn write_fragment(name: &str, arguments: &str) -> ToolCallFragment {
    ToolCallFragment {
        index: 0,
        name: name.to_string(),
        arguments: arguments.to_string(),
    }
}

#[test]
fn scratchpad_edits_settle_as_made_with_the_lines_they_changed() {
    let group = [
        edited(
            "Write",
            &pad("guess.py"),
            "Wrote 55 lines to guess.py\n 1 x",
        ),
        edited(
            "Edit",
            &pad("guess.py"),
            "Updated guess.py (+2 -1)\n3 -a\n3 +b",
        ),
    ];
    let lines = tool_group_lines(&group, 100, &PathDisplay::VERBATIM);
    assert_eq!(
        plain_rows(&lines),
        [
            "Made 2 scratchpad edits +57 -1 (ctrl+o to expand)",
            "  ⎿  /tmp/zeroth-0/s1/scratchpad/guess.py",
        ]
    );
    let spans = &lines[0].spans;
    let find = |text: &str| {
        spans
            .iter()
            .find(|span| span.content == text)
            .unwrap_or_else(|| panic!("no {text:?} span in {spans:?}"))
    };
    assert!(find("2").style.add_modifier.contains(Modifier::BOLD));
    // The changed-line counts are dim like the rest of the settled line —
    // never diff-coloured, never bold the way the number is.
    for count in ["+57", "-1"] {
        let span = find(count);
        assert_eq!(
            span.style.fg,
            Some(reasoning_label_color()),
            "colour of {count}"
        );
        assert!(
            !span.style.add_modifier.contains(Modifier::BOLD),
            "{count} must not be bold"
        );
    }
}

#[test]
fn a_scratchpad_edit_leads_the_reads_on_their_line() {
    // The reference's order: first what the group changed, then what it read.
    let group = [
        finished("Read", "a.py"),
        edited("Write", &pad("guess.py"), "Wrote 55 lines to guess.py"),
    ];
    assert_eq!(
        plain_rows(&tool_group_lines(&group, 100, &PathDisplay::VERBATIM)),
        [
            "Made 1 scratchpad edit +55, read 1 file (ctrl+o to expand)",
            "  ⎿  a.py, /tmp/zeroth-0/s1/scratchpad/guess.py",
        ]
    );
    // An edit that changed no lines names none.
    let untouched = [edited("Write", &pad("guess.py"), "No changes to guess.py")];
    assert_eq!(
        plain_rows(&tool_group_lines(&untouched, 100, &PathDisplay::VERBATIM)),
        [
            "Made 1 scratchpad edit (ctrl+o to expand)",
            "  ⎿  /tmp/zeroth-0/s1/scratchpad/guess.py",
        ]
    );
}

#[test]
fn an_open_scratchpad_edit_is_making_over_its_whole_path() {
    let mut app = in_turn();
    app.start_tool("Write", &pad("guess_the_number.py"), None);
    app.end_tool("Wrote 55 lines to guess_the_number.py", true);
    app.place_resolved_tool();
    let lines = live_group_lines(&app, 100, None, true);
    assert_eq!(
        plain_rows(&lines),
        [
            "● Making 1 scratchpad edit +55… (ctrl+o to expand)",
            "  ⎿  /tmp/zeroth-0/s1/scratchpad/guess_the_number.py",
        ]
    );
    // Its counts are dim, matching the `(ctrl+o to expand)` hint.
    let added = lines[0]
        .spans
        .iter()
        .find(|span| span.content == "+55")
        .expect("a +55 span");
    assert_eq!(added.style.fg, Some(tool_dim_color()));
    // Too wide for the row, the path wraps beneath the corner rather than
    // losing its file name to a cut…
    assert_eq!(
        plain_rows(&live_group_lines(&app, 40, None, true))[1..],
        [
            "  ⎿  /tmp/zeroth-0/s1/scratchpad/guess_t",
            "     he_number.py",
        ]
    );
    // …across as many rows as it needs.
    assert_eq!(
        plain_rows(&live_group_lines(&app, 20, None, true))[1..],
        [
            "  ⎿  /tmp/zeroth-0/s",
            "     1/scratchpad/gu",
            "     ess_the_number.",
            "     py",
        ]
    );
}

#[test]
fn a_write_streaming_into_the_scratchpad_is_the_group_counting_its_lines() {
    // No cell of its own: the group's line counts the lines as they stream.
    let mut app = in_turn();
    app.push_tool_call_fragment(&write_fragment(
        "write",
        &format!(r#"{{"path":"{}","content":"a\nb\nc"#, pad("g.py")),
    ));
    let rows = preview_rows(&app, 80);
    let lines = preview_lines(&app, 80, None, rows);
    assert_eq!(usize::from(rows), lines.len(), "the count is the paint");
    assert_eq!(
        plain_rows(&lines),
        [
            "● Making 1 scratchpad edit +3… (ctrl+o to expand)",
            "  ⎿  /tmp/zeroth-0/s1/scratchpad/g.py",
        ]
    );
}

#[test]
fn a_scratchpad_write_joins_the_reads_while_it_streams() {
    let mut app = group_holding("mathutil.py");
    app.push_tool_call_fragment(&write_fragment(
        "write",
        &format!(r#"{{"path":"{}","content":"a\nb"#, pad("g.py")),
    ));
    let rows = preview_rows(&app, 80);
    let lines = preview_lines(&app, 80, None, rows);
    assert_eq!(usize::from(rows), lines.len());
    let rendered = plain_rows(&lines);
    assert_eq!(
        rendered[0],
        "● Making 1 scratchpad edit +2, reading 1 file… (ctrl+o to expand)"
    );
    assert!(
        !rendered.iter().any(|row| row.contains("Write(")),
        "{rendered:#?}"
    );
}

#[test]
fn a_write_whose_path_is_not_out_yet_keeps_the_group_over_its_cell() {
    let mut app = group_holding("mathutil.py");
    app.push_tool_call_fragment(&write_fragment("write", r#"{"pa"#));
    let rows = preview_rows(&app, 80);
    let lines = preview_lines(&app, 80, None, rows);
    assert_eq!(usize::from(rows), lines.len());
    assert_eq!(
        plain_rows(&lines),
        [
            "● Reading 1 file… (ctrl+o to expand)",
            "  ⎿  mathutil.py",
            "",
            "● Write",
            "  ⎿  Writing…",
        ]
    );
}

#[test]
fn a_queued_scratchpad_write_stays_the_group_with_the_lines_it_streamed() {
    let mut app = in_turn();
    app.push_tool_call_fragment(&write_fragment(
        "write",
        &format!(r#"{{"path":"{}","content":"a\nb\n"}}"#, pad("g.py")),
    ));
    app.start_tool_batch(&announce(&[("Write", &pad("g.py"))]));
    let lines = crate::ui::live::preview_tool_lines(&app, 80);
    assert_eq!(
        plain_rows(&lines),
        [
            "● Making 1 scratchpad edit +2… (ctrl+o to expand)",
            "  ⎿  /tmp/zeroth-0/s1/scratchpad/g.py",
        ]
    );
}

#[test]
fn a_group_with_failed_calls_highlights_the_error_count() {
    let group = [
        finished("Read", "a.py"),
        HistoryItem::Tool(tool("Read", "missing.py", ToolStatus::Failed, "not found")),
    ];
    let lines = tool_group_lines(&group, 100, &PathDisplay::VERBATIM);
    let header = plain(&lines[0]);
    assert!(
        header.contains(" · 1 err"),
        "the line should tally the failure: {header:?}"
    );
    let err_span = lines[0]
        .spans
        .iter()
        .find(|span| span.content == "1 err")
        .expect("1 err span");
    assert_eq!(err_span.style.fg, Some(crate::ui::theme::tool_fail_color()));
}
