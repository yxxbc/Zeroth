//! The text an interactive-session call returns
//! (`docs/tools/interactive-shell.md`): a **frame line** stating the session's
//! state, then the output since the model last looked — or the current screen
//! of a full-screen program.
//!
//! ```text
//! Running (session b7x2k9m1q, waiting for input)
//! >>> import math; print(math.pi)
//! 3.141592653589793
//! >>>
//! ```
//!
//! When the terminal reads a hidden line — a password prompt — the frame
//! says that instead, and that only `bashsend` can type the answer: the user
//! cannot reach into the session, so a secret the model was never given is
//! one to ask the user for in chat.
//!
//! An exited session reports like a plain `bash` call
//! ([`zeroth_tools::format_exec_output`]: `Exit code: N` over the output), so
//! both render alike in the cell. The same frames are parsed back by
//! [`parse_frame`] for the cell's state row — one wording, one place.

use crate::pty::screen::{MAX_HIGHLIGHTS, Snapshot};
pub use zeroth_text::pty_frame::{
    Frame, OLD_PASSWORD_CLAUSE, PASSWORD_CLAUSE, RUNNING_PREFIX, STOPPED_PREFIX, WAITING_CLAUSE,
    Waiting, parse_frame,
};

/// The most a report carries. Beyond it the newest lines are kept — an
/// interactive step is about the tail and the prompt — and the count of
/// lines left out goes in front.
pub const SESSION_OUTPUT_MAX_BYTES: usize = 32 * 1024;

/// The session's state when the call ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Alive; `waiting` names what for when it sits at a prompt.
    Running { waiting: Waiting },
    /// Ended on its own; `None` when a signal did it.
    Exited(Option<i32>),
    /// Ended by this call's `kill`.
    Stopped,
}

/// The output half of a report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum View {
    /// Transcript lines, the count already dropped before the call, and the
    /// line the cursor rests on (`at`) — a look with nothing new repeats that
    /// line, so a prompt the model lost track of is named again.
    Lines {
        text: String,
        omitted: usize,
        at: String,
    },
    /// What a full-screen program is showing, under anything printed before
    /// it took the screen (`before`).
    Screen { before: String, snapshot: Snapshot },
    /// A command's output verbatim, as data — both ends kept past the cap
    /// (`pty::fold::HeadTail`), for a command that exited within its launch.
    Data { text: String },
}

/// Added when `input` was the empty string: the call then only waited, which
/// a model that meant to press Enter cannot otherwise tell.
pub const EMPTY_INPUT_NOTE: &str = "[Nothing was typed: `input` was empty, so this call \
     only waited. To press Enter, send <Enter>.]";

/// Added when a whole-line prompt received text without its Enter
/// (`pty::keys::leaves_line_open`).
pub const UNSUBMITTED_NOTE: &str = "[Typed but not submitted: this prompt reads whole lines. \
     Send <Enter> to submit it — and end each answer with <Enter> so it goes in one call.]";

/// Added when a `kill` carried input the program answered with another
/// question: it is still alive and waiting, not finished.
pub const NOT_KILLED_NOTE: &str = "[Not killed: it is waiting for more input. Answer it, or \
     send kill without input to end it anyway.]";

/// Added when the typed text held terminal codes no keyboard sends and they
/// were dropped (`pty::keys::strip_output_codes`), naming them.
#[must_use]
pub fn dropped_codes_note(codes: &[String]) -> String {
    format!(
        "[Not typed: {} — codes a terminal sends to a program, not keys. Name keys in \
         angle brackets: <Enter>, <Esc>, <C-o>.]",
        codes.join(" ")
    )
}

/// Added when the input was read as HTML-escaped (`&lt;Esc&gt;`); says what
/// it became and how to write it.
pub const HTML_ESCAPED_NOTE: &str = "[Read as HTML-escaped: &lt; as <, &gt; as >, &amp; as &. \
     Write them as themselves — escaped text in other calls was typed as written.]";

/// Added when the session had exited before the call's input could land.
pub const EXITED_BEFORE_INPUT_NOTE: &str = "[Nothing was typed: the session had already \
     exited — its final output is above.]";

/// Added when a kill found the session already gone.
pub const EXITED_BEFORE_KILL_NOTE: &str = "[Nothing to stop: the session had already \
     exited — its final output is above.]";

/// Added when the user stopped the session (↓ manager, `x`) before the call
/// arrived.
pub const USER_STOPPED_NOTE: &str = "[The user stopped this session.]";

/// Added when the user pressed Ctrl+B during the wait: the wait ended, the
/// command did not.
pub const WAIT_ENDED_NOTE: &str = "[The user ended this wait early; the command keeps \
     running. Carry on, and check on it later.]";

/// The note the first time a command outlives its `bash` call: where it now
/// lives (`docs/tools/bash-tools.md`).
#[must_use]
pub fn continued_note(session: &str) -> String {
    // Names the exact next call. The tools are deferred, so a bare "bashwait
    // waits for more" left the model without a callable name and it reached for
    // `sleep` instead; the agent loop promotes the companions when it sees this
    // call's `session` marker, so this line is both instruction and confirmation.
    format!(
        "[Still running as session {session}. Call bashwait with session_id=\"{session}\" to \
         collect its output when it finishes; bashsend types into it, bashkill stops it. \
         Do not sleep to wait for it.]"
    )
}

/// One live session as `bashlist` shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub id: String,
    pub command: String,
    pub running_for: std::time::Duration,
    pub waiting: Waiting,
}

/// One `bashlist` row shows this much of a command.
const LISTED_COMMAND_CHARS: usize = 80;

/// `bashlist`'s report: every session, oldest first, with its command, age
/// and whether it waits for something.
#[must_use]
pub fn list(sessions: &[Listed]) -> String {
    let header = match sessions.len() {
        0 => return "No sessions are running.".to_string(),
        1 => "1 session running:".to_string(),
        n => format!("{n} sessions running:"),
    };
    let rows: Vec<String> = sessions.iter().map(row).collect();
    format!("{header}\n{}", rows.join("\n"))
}

/// One row of [`list`].
fn row(session: &Listed) -> String {
    let squeezed = session
        .command
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let command = match squeezed.char_indices().nth(LISTED_COMMAND_CHARS) {
        Some((cut, _)) => format!("{}…", &squeezed[..cut]),
        None => squeezed,
    };
    let waiting = match session.waiting {
        Waiting::No => "",
        Waiting::Input => WAITING_CLAUSE,
        Waiting::Password => PASSWORD_CLAUSE,
    };
    format!(
        "- {}: {command} — running {}{waiting}",
        session.id,
        age(session.running_for)
    )
}

/// `42s`, `4m 12s`, `1h 3m`.
fn age(running_for: std::time::Duration) -> String {
    let total = running_for.as_secs();
    let (hours, minutes, seconds) = (total / 3600, total / 60 % 60, total % 60);
    if hours > 0 {
        format!("{hours}h {minutes}m")
    } else if minutes > 0 {
        format!("{minutes}m {seconds}s")
    } else {
        format!("{seconds}s")
    }
}

/// The model-facing result. See the module docs.
#[must_use]
pub fn report(session: &str, status: Status, view: &View) -> String {
    let body = body(view);
    match status {
        Status::Exited(code) => zeroth_tools::format_exec_output(code, &body),
        Status::Running { waiting } => {
            let clause = match waiting {
                Waiting::No => "",
                Waiting::Input => WAITING_CLAUSE,
                Waiting::Password => PASSWORD_CLAUSE,
            };
            format!("{RUNNING_PREFIX}{session}{clause})\n{}", spoken(body, view))
        }
        Status::Stopped => format!("{STOPPED_PREFIX}{session})\n{}", spoken(body, view)),
    }
}

/// A live or stopped session's body, never blank: with nothing new, say so —
/// and repeat the cursor's line, which may be a prompt the model is waiting
/// on.
fn spoken(body: String, view: &View) -> String {
    if !body.trim().is_empty() {
        return body;
    }
    match view {
        View::Lines { at, .. } if !at.trim().is_empty() => {
            format!("(no new output — still at: {})", at.trim())
        }
        _ => "(no new output)".to_string(),
    }
}

/// The text under the frame.
fn body(view: &View) -> String {
    match view {
        View::Data { text } => text.clone(),
        View::Lines { text, omitted, .. } => {
            let (kept, more) = keep_tail(text, SESSION_OUTPUT_MAX_BYTES);
            let total = omitted + more;
            if total == 0 {
                kept.to_string()
            } else {
                format!("[… {total} earlier lines not shown]\n{kept}")
            }
        }
        View::Screen { before, snapshot } => screen_body(before, snapshot),
    }
}

/// A screen report: its size and cursor in the heading, the rows, the
/// highlighted items under them, and any lines printed before it took over.
fn screen_body(before: &str, snapshot: &Snapshot) -> String {
    let (rows, columns) = snapshot.size;
    let (line, column) = snapshot.cursor;
    let cursor = if snapshot.cursor_hidden {
        "cursor hidden".to_string()
    } else if let Some(text) = &snapshot.cursor_text {
        format!("cursor at line {line}, column {column} \u{2014} \"{text}\"")
    } else {
        format!("cursor at line {line}, column {column}")
    };
    let mut screen = if snapshot.rows.is_empty() {
        format!("Screen ({rows}x{columns}, {cursor}): (blank)")
    } else {
        format!(
            "Screen ({rows}x{columns}, {cursor}):\n{}",
            snapshot.rows.join("\n")
        )
    };
    if !snapshot.highlights.is_empty() {
        screen.push('\n');
        screen.push_str(&highlight_note(&snapshot.highlights));
    }
    let (before, _) = keep_tail(before, SESSION_OUTPUT_MAX_BYTES / 2);
    if before.trim().is_empty() {
        screen
    } else {
        format!("{before}\n{screen}")
    }
}

/// `[Highlighted: line 2 "banana"]` — the selected menu item or focused
/// button, which the rows' text cannot show. An ellipsis past the limit.
fn highlight_note(highlights: &[(u16, String)]) -> String {
    let shown: Vec<String> = highlights
        .iter()
        .take(MAX_HIGHLIGHTS)
        .map(|(line, text)| format!("line {line} \"{text}\""))
        .collect();
    let mut named = shown.join("; ");
    if highlights.len() > MAX_HIGHLIGHTS {
        named.push_str("; …");
    }
    format!("[Highlighted: {named}]")
}

/// The last whole lines of `text` inside `max_bytes`, plus how many lines
/// were dropped before them. One last line over the cap keeps its own end
/// from a character boundary.
fn keep_tail(text: &str, max_bytes: usize) -> (&str, usize) {
    if text.len() <= max_bytes {
        return (text, 0);
    }
    let cut = text.len() - max_bytes;
    let start = text[cut..].find('\n').map_or_else(
        || {
            (cut..text.len())
                .find(|&at| text.is_char_boundary(at))
                .unwrap_or(text.len())
        },
        |newline| cut + newline + 1,
    );
    (&text[start..], text[..start].matches('\n').count())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> View {
        View::Lines {
            text: text.to_string(),
            omitted: 0,
            at: String::new(),
        }
    }

    fn live(waiting: Waiting) -> Status {
        Status::Running { waiting }
    }

    fn snapshot(rows: &[&str], cursor: (u16, u16)) -> Snapshot {
        Snapshot {
            rows: rows.iter().map(|row| row.to_string()).collect(),
            cursor,
            size: (40, 120),
            alternate: true,
            highlights: Vec::new(),
            cursor_text: None,
            cursor_hidden: false,
        }
    }

    fn screen(rows: &[&str], cursor: (u16, u16)) -> View {
        View::Screen {
            before: String::new(),
            snapshot: snapshot(rows, cursor),
        }
    }

    #[test]
    fn the_list_is_one_row_per_session_oldest_first() {
        use std::time::Duration;
        assert_eq!(list(&[]), "No sessions are running.");
        let rows = [
            Listed {
                id: "b7x2k9m1q".into(),
                command: "npm run dev".into(),
                running_for: Duration::from_secs(252),
                waiting: Waiting::No,
            },
            Listed {
                id: "b3vqd0sq1".into(),
                command: "python3\n  -q".into(),
                running_for: Duration::from_secs(63),
                waiting: Waiting::Input,
            },
            Listed {
                id: "b9".into(),
                command: "sudo apt update".into(),
                running_for: Duration::from_secs(3700),
                waiting: Waiting::Password,
            },
        ];
        assert_eq!(
            list(&rows),
            "3 sessions running:\n\
             - b7x2k9m1q: npm run dev — running 4m 12s\n\
             - b3vqd0sq1: python3 -q — running 1m 3s, waiting for input\n\
             - b9: sudo apt update — running 1h 1m, waiting for a password — only bashsend \
             can type it"
        );
        let long = Listed {
            command: "x".repeat(200),
            ..rows[0].clone()
        };
        let listed = list(std::slice::from_ref(&long));
        assert!(listed.starts_with("1 session running:\n"), "{listed}");
        assert!(listed.contains(&format!("{}…", "x".repeat(80))), "{listed}");
    }

    #[test]
    fn the_continued_note_points_at_the_three_tools() {
        let note = continued_note("b7x2k9m1q");
        for mention in ["bashsend", "bashwait", "bashkill", "b7x2k9m1q"] {
            assert!(note.contains(mention), "{mention}: {note}");
        }
    }

    #[test]
    fn a_prompt_is_announced_over_the_new_lines() {
        assert_eq!(
            report("b7x2k9m1q", live(Waiting::Input), &lines(">>>")),
            "Running (session b7x2k9m1q, waiting for input)\n>>>"
        );
    }

    #[test]
    fn a_busy_session_only_says_running() {
        assert_eq!(
            report("b7x2k9m1q", live(Waiting::No), &lines("Compiling…")),
            "Running (session b7x2k9m1q)\nCompiling…"
        );
    }

    #[test]
    fn a_look_with_nothing_new_says_so() {
        assert_eq!(
            report("s1", live(Waiting::No), &lines("")),
            "Running (session s1)\n(no new output)"
        );
    }

    #[test]
    fn a_look_with_nothing_new_repeats_the_prompt_line() {
        let ask = |text: &str, at: &str| View::Lines {
            text: text.to_string(),
            omitted: 0,
            at: at.to_string(),
        };
        assert_eq!(
            report("s1", live(Waiting::Input), &ask("", "Full name: ")),
            "Running (session s1, waiting for input)\n(no new output — still at: Full name:)"
        );
        assert_eq!(
            report("s1", live(Waiting::Input), &ask("Age: ", "Age: ")),
            "Running (session s1, waiting for input)\nAge: "
        );
    }

    #[test]
    fn an_exit_is_spelled_like_a_plain_call() {
        assert_eq!(
            report("s1", Status::Exited(Some(0)), &lines("bye")),
            "Exit code: 0\nbye"
        );
        assert_eq!(
            report("s1", Status::Exited(Some(3)), &lines("")),
            "Exit code: 3\n(no output)"
        );
        assert_eq!(
            report("s1", Status::Exited(None), &lines("")),
            "Exit code: killed by signal\n(no output)"
        );
    }

    #[test]
    fn a_stopped_session_is_not_an_exit() {
        assert_eq!(
            report("s1", Status::Stopped, &lines("^C")),
            "Stopped (session s1)\n^C"
        );
        assert_eq!(
            report("s1", Status::Stopped, &lines("")),
            "Stopped (session s1)\n(no new output)"
        );
    }

    #[test]
    fn the_count_of_dropped_lines_leads_the_text() {
        let view = View::Lines {
            text: "tail".into(),
            omitted: 1500,
            at: String::new(),
        };
        assert_eq!(
            report("s1", live(Waiting::No), &view),
            "Running (session s1)\n[… 1500 earlier lines not shown]\ntail"
        );
    }

    #[test]
    fn an_update_over_the_cap_keeps_its_end_and_accounts_for_the_rest() {
        let text: String = (0..20_000).map(|line| format!("line {line}\n")).collect();
        let out = report("s1", live(Waiting::Input), &lines(text.trim_end()));
        assert!(out.len() <= SESSION_OUTPUT_MAX_BYTES + 200, "{}", out.len());
        assert!(out.ends_with("line 19999"), "the newest line survives");
        let marker = out.lines().nth(1).expect("a marker line");
        assert!(
            marker.starts_with("[… ") && marker.ends_with(" earlier lines not shown]"),
            "{marker}"
        );
        let dropped: usize = marker
            .trim_start_matches("[… ")
            .split(' ')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        let kept = out.lines().count() - 2;
        assert_eq!(dropped + kept, 20_000);
    }

    #[test]
    fn a_full_screen_program_reports_its_screen() {
        assert_eq!(
            report(
                "s1",
                live(Waiting::Input),
                &screen(&["~", "", "-- INSERT --"], (1, 5))
            ),
            "Running (session s1, waiting for input)\n\
             Screen (40x120, cursor at line 1, column 5):\n~\n\n-- INSERT --"
        );
    }

    #[test]
    fn the_heading_quotes_the_cursor_line_or_admits_it_is_hidden() {
        let mut view = screen(&["File Name to Write: notes.txt"], (1, 30));
        if let View::Screen { snapshot, .. } = &mut view {
            snapshot.cursor_text = Some("File Name to Write: notes.txt\u{2038}".into());
        }
        assert!(report("s1", live(Waiting::Input), &view).contains(
            "Screen (40x120, cursor at line 1, column 30 \u{2014} \
                 \"File Name to Write: notes.txt\u{2038}\"):"
        ));
        let mut hidden = screen(&["x"], (1, 1));
        if let View::Screen { snapshot, .. } = &mut hidden {
            snapshot.cursor_hidden = true;
        }
        assert!(
            report("s1", live(Waiting::Input), &hidden).contains("Screen (40x120, cursor hidden):")
        );
    }

    fn menu(highlights: Vec<(u16, String)>) -> View {
        let mut base = screen(&["  apple", "  banana", "  cherry"], (2, 3));
        if let View::Screen { snapshot, .. } = &mut base {
            snapshot.highlights = highlights;
        }
        base
    }

    #[test]
    fn highlights_are_named_under_the_rows() {
        let out = report(
            "s1",
            live(Waiting::Input),
            &menu(vec![(2, "banana".into())]),
        );
        assert_eq!(
            out,
            "Running (session s1, waiting for input)\n\
             Screen (40x120, cursor at line 2, column 3):\n  apple\n  banana\n  cherry\n\
             [Highlighted: line 2 \"banana\"]"
        );
        let two = report(
            "s1",
            live(Waiting::Input),
            &menu(vec![(1, "PID USER".into()), (3, "68 root".into())]),
        );
        assert!(
            two.ends_with("[Highlighted: line 1 \"PID USER\"; line 3 \"68 root\"]"),
            "{two}"
        );
        let none = report("s1", live(Waiting::Input), &menu(Vec::new()));
        assert!(!none.contains("Highlighted"), "{none}");
    }

    #[test]
    fn more_highlights_than_allowed_end_in_an_ellipsis() {
        let many = (1..=u16::try_from(MAX_HIGHLIGHTS).unwrap() + 1)
            .map(|line| (line, format!("row {line}")))
            .collect();
        let out = report("s1", live(Waiting::Input), &menu(many));
        let note = out.lines().last().unwrap();
        assert_eq!(note.matches("line ").count(), MAX_HIGHLIGHTS, "{note}");
        assert!(note.ends_with("; …]"), "{note}");
    }

    #[test]
    fn an_empty_screen_is_still_a_screen() {
        assert_eq!(
            report("s1", live(Waiting::Input), &screen(&[], (1, 1))),
            "Running (session s1, waiting for input)\n\
             Screen (40x120, cursor at line 1, column 1): (blank)"
        );
    }

    #[test]
    fn output_from_before_the_screen_comes_first() {
        let mut view = screen(&["~"], (1, 1));
        if let View::Screen { before, .. } = &mut view {
            *before = "hint: Waiting for your editor to close the file...".into();
        }
        assert_eq!(
            report("s1", live(Waiting::Input), &view),
            "Running (session s1, waiting for input)\n\
             hint: Waiting for your editor to close the file...\n\
             Screen (40x120, cursor at line 1, column 1):\n~"
        );
    }

    #[test]
    fn a_password_prompt_names_who_can_answer_it() {
        let out = report(
            "s1",
            live(Waiting::Password),
            &lines("Sorry, try again.\n[sudo] password for u:"),
        );
        assert_eq!(
            out,
            "Running (session s1, waiting for a password — only bashsend can type it)\n\
             Sorry, try again.\n[sudo] password for u:"
        );
        assert_eq!(
            parse_frame(out.lines().next().unwrap()),
            Some(Frame::Running {
                session: "s1",
                waiting: Waiting::Password
            })
        );
    }

    #[test]
    fn a_historic_password_frame_still_reads_back() {
        assert_eq!(
            parse_frame("Running (session b1, waiting for a password — typed input is hidden)"),
            Some(Frame::Running {
                session: "b1",
                waiting: Waiting::Password
            })
        );
    }

    #[test]
    fn a_hidden_line_at_a_prompt_is_a_password_wait() {
        assert_eq!(Waiting::of(false, true), Waiting::No);
        assert_eq!(Waiting::of(true, false), Waiting::Input);
        assert_eq!(Waiting::of(true, true), Waiting::Password);
    }

    #[test]
    fn frames_round_trip_and_junk_does_not() {
        for (text, frame) in [
            (
                "Running (session b7x2k9m1q, waiting for input)",
                Frame::Running {
                    session: "b7x2k9m1q",
                    waiting: Waiting::Input,
                },
            ),
            (
                "Running (session s1)",
                Frame::Running {
                    session: "s1",
                    waiting: Waiting::No,
                },
            ),
            ("Stopped (session s1)", Frame::Stopped { session: "s1" }),
        ] {
            assert_eq!(parse_frame(text), Some(frame), "{text}");
        }
        for junk in ["Exit code: 0", "Running (a marathon)", "Running (session )"] {
            assert_eq!(parse_frame(junk), None, "{junk}");
        }
    }

    #[test]
    fn every_status_produces_a_frame_that_parses() {
        for status in [
            live(Waiting::Input),
            live(Waiting::Password),
            live(Waiting::No),
            Status::Stopped,
        ] {
            let out = report("b7x2k9m1q", status, &lines("x"));
            let first = out.lines().next().unwrap();
            assert!(parse_frame(first).is_some(), "{first}");
        }
    }
}
