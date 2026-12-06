//! Tool cells: the `● name(args)` header, the `⎿` output block, the numbered
//! file-change rendering, and a running command's live tail.
//! See `docs/tools/tools.md` and `docs/ui/tool-streaming.md`.

use super::assistant::expand_code_tabs;
use super::file_cell::{
    diff_line_color, file_cell_lines, gutter_row, gutter_row_spans, is_diff_tool,
};
use super::theme::*;
use super::wrap::{WrapMode, cols, truncate_cols, wrap_output, wrap_output_hanging, wrap_verbatim};
use super::*;

/// The `●` a tool call opens with: the shared bullet, swapped for `✗` on a
/// failed call — the only state the old colour-only scheme hid from a
/// colour-blind reader (`docs/ui/tool-streaming.md` *The failed glyph*).
pub(super) fn tool_bullet(status: ToolStatus) -> &'static str {
    if status == ToolStatus::Failed {
        TOOL_FAIL_BULLET
    } else {
        TOOL_BULLET
    }
}

/// One lifecycle colour per state: dim while waiting, grey while running,
/// green once ok or backgrounded, red on failure. A running bullet never
/// changes hue — it blinks instead (see [`bullet_span`]), so this palette is
/// the only colour a cell ever carries. `docs/ui/tool-pulse.md`.
pub(super) fn tool_status_color(status: ToolStatus) -> Color {
    if status == ToolStatus::Failed {
        return tool_fail_color();
    }
    if status == ToolStatus::Waiting {
        return tool_waiting_color();
    }
    if status == ToolStatus::Running {
        return tool_running_color();
    }
    tool_ok_color()
}

/// Whether the blink is in its visible half at `elapsed`: the first half of
/// each [`TOOL_PULSE_PERIOD`] shows the bullet, the second hides it. There is
/// no interpolation between the two — the dot is simply there, then not.
///
/// Like [`shimmer_spans`](super::status) and the comet spinner, this is pure:
/// everything hangs off the boundary-provided `elapsed`
/// ([`App::set_pulse`](zeroth_app::app::App::set_pulse)); motion comes from
/// the loop rearming every 32 ms. Whole milliseconds keep the edge on the same
/// frame regardless of when the clock is read. `docs/ui/tool-pulse.md`.
pub(super) fn tool_pulse_visible(elapsed: Duration) -> bool {
    let period = TOOL_PULSE_PERIOD.as_millis().max(1);
    (elapsed.as_millis() % period) * 2 < period
}

/// The blink clock for a bullet of `status`: the frame's `pulse` only while
/// the call is `Running`, `None` everywhere else. A queued or settled call
/// looks the same on every frame, so animating it would signal nothing.
fn running_blink(status: ToolStatus, pulse: Option<Duration>) -> Option<Duration> {
    pulse.filter(|_| status == ToolStatus::Running)
}

/// The leading `●` in `color`. When `blink` names a frame in the hidden half,
/// the glyph becomes spaces of equal width in the same style: the header text
/// keeps its column and the row's width never changes
/// (`docs/ui/tool-pulse.md`). `None` means at rest — every scrollback commit
/// and the Ctrl+O transcript use that, so a hidden frame can never freeze into
/// a buffer nobody redraws. A running bullet wears exactly one grey; the
/// retired two-grey breath is what this blink replaced, and Phase 57 exists to
/// catch a second shade.
pub(super) fn bullet_span(
    color: Color,
    blink: Option<Duration>,
    glyph: &'static str,
) -> Span<'static> {
    let hidden = matches!(blink, Some(at) if !tool_pulse_visible(at));
    let content = if hidden {
        glyph.chars().map(|_| ' ').collect::<String>()
    } else {
        glyph.to_string()
    };
    Span::styled(content, Style::new().fg(color).add_modifier(Modifier::BOLD))
}

/// The `● {name}({args})` header for a backend tool, with the bullet coloured
/// by lifecycle and the arguments bold in [`tool_args_color`] while the framing
/// parens stay a dim [`tool_dim_color`]. Both the inline cell
/// ([`tool_lines`]) and the transcript ([`tool_full_lines`]) use it.
///
/// An overlong header wraps its arguments onto continuation rows indented under
/// the opening `(` — the width of `● {name}` — so a long command is never
/// clipped at the right edge. Breaks fall on words, and one token too wide for
/// any row (a long URL) fills the row it lands on and is then split
/// (`wrap_output_hanging`). The arguments' own whitespace survives: spaces
/// inside quotes stay, a newline gets its own row. `collapsed` is the inline
/// peek and live preview — it cuts the command with [`header_cut`] at
/// [`TOOL_HEADER_MAX_LINES`] lines / [`TOOL_HEADER_MAX_COLS`] columns and
/// appends [`TOOL_HEADER_ELLIPSIS`] + `)`; the transcript passes `false` and
/// shows the whole thing. A `bash` commit idiom's `"$(cat <<'EOF' … EOF)"`
/// message renders as the quoted message on both surfaces
/// ([`collapse_heredoc`]). A `!` shell command carries no args (its name is
/// the command), so it stays a bare `● {command}` line.
pub(super) fn tool_header_lines(
    call: &ToolCall,
    max_width: u16,
    compact: bool,
    frame: Option<Duration>,
    path_display: &PathDisplay,
) -> Vec<Line<'static>> {
    let label_style = Style::new()
        .fg(tool_name_color())
        .add_modifier(Modifier::BOLD);
    let dot = || {
        bullet_span(
            tool_status_color(call.status),
            running_blink(call.status, frame),
            tool_bullet(call.status),
        )
    };
    let label = call.name.clone();
    let label_span = || Span::styled(label.clone(), label_style);
    let shown = if is_command_tool(call) {
        // The commit idiom's scaffolding is noise in the header; show the
        // quoted message instead. Display only — the record, prompt and replay
        // keep the command verbatim.
        if compact {
            collapse_heredoc(&call.args).unwrap_or_else(|| command_summary(&call.args))
        } else {
            collapse_heredoc(&call.args).unwrap_or_else(|| call.args.clone())
        }
    } else {
        // A file tool's summary is its path, shown through the session's path
        // rule (relative under cwd, `~` under home, absolute elsewhere;
        // `docs/tools/tools.md` *Path display*). The record keeps the absolute
        // argument; only rendering translates it.
        shown_args(&call.name, &call.args, path_display)
    };
    if shown.is_empty() {
        return vec![Line::from(vec![dot(), label_span()])];
    }
    let args_style = Style::new()
        .fg(tool_args_color())
        .add_modifier(Modifier::BOLD);
    // A file tool's path also links to the file (`docs/ui/links.md` *The file
    // tool header*): the shown text carries the absolute `file://` target, so
    // clicking any fragment — even across wraps or the collapsed cut — opens the
    // file. Only the path links; the framing parens and corner rows stay plain,
    // and a path the policy cannot place renders as before.
    let file_url = if zeroth_tools::is_file_tool(&call.name) {
        path_display.file_url(&call.args)
    } else {
        None
    };
    let path_style = file_url.as_deref().map_or(args_style, |url| {
        zeroth_text::links::linked(args_style, url)
    });
    // Continuation rows line up under the opening `(`, which follows
    // `● {name}`. That works while the name is short; a long one (an MCP
    // call's `deepwiki - ask_question (MCP)`) would push the body too far in,
    // so the indent is capped at [`TOOL_HEADER_ALIGN_SHARE`] of the width and
    // the rest goes to the body.
    let name_width = cols(TOOL_BULLET) + cols(&label);
    let indent_cols = if name_width > max_width as usize / TOOL_HEADER_ALIGN_SHARE {
        cols(TOOL_BULLET)
    } else {
        name_width
    };
    // The `(` rides the name's row, not the first argument word, so an argument
    // too wide for what remains beside the name spills whole to the
    // continuation row (`Name(` over `repoName: …`) instead of breaking across
    // both (`(repoName` / `: …`).
    let first_width = (max_width as usize)
        .saturating_sub(name_width + cols(TOOL_HEADER_OPEN))
        .max(1);
    let body_width = (max_width as usize).saturating_sub(indent_cols).max(1);
    // The collapsed cut is a budget on the text first — the same command loses
    // the same characters at every width that fits it in two rows — applied
    // before wrapping, so `…` lands where the text ends and `)` follows it.
    // Trimming keeps the marker attached to the last kept word rather than
    // reading as a cut after a missing one. The row ceiling below catches the
    // widths where the text budget alone overflows.
    let (kept, cut) = if compact {
        header_cut(&shown)
    } else {
        (std::borrow::Cow::Borrowed(shown.as_str()), false)
    };
    let marker = if cut { TOOL_HEADER_ELLIPSIS } else { "" };
    // Arguments keep their whitespace (quoted runs are data, newlines are
    // statement boundaries) and wrap at word boundaries with tabs expanded for
    // display; the record stays byte-exact. The closing `)` rides the last row.
    let body = format!("{}{marker}{TOOL_HEADER_CLOSE}", expand_code_tabs(&kept));
    let rows = header_rows(&body, first_width, body_width, compact);
    let last_row = rows.len().saturating_sub(1);
    rows.into_iter()
        .enumerate()
        .map(|(i, row)| {
            let mut spans = if i == 0 {
                vec![
                    dot(),
                    label_span(),
                    Span::styled(TOOL_HEADER_OPEN.to_string(), args_style),
                ]
            } else {
                vec![Span::raw(" ".repeat(indent_cols))]
            };
            if row.is_empty() {
                return Line::from(spans);
            }
            if file_url.is_none() {
                spans.push(Span::styled(row, args_style));
                return Line::from(spans);
            }
            // A linked path: its fragments carry the target while the closing
            // `)` — the last row's final character, appended above — is framing
            // and gets its own plain span.
            let closes = i == last_row && row.ends_with(TOOL_HEADER_CLOSE);
            let body = if closes {
                row[..row.len() - TOOL_HEADER_CLOSE.len()].to_string()
            } else {
                row
            };
            if !body.is_empty() {
                spans.push(Span::styled(body, path_style));
            }
            if closes {
                spans.push(Span::styled(TOOL_HEADER_CLOSE.to_string(), args_style));
            }
            Line::from(spans)
        })
        .collect()
}

/// Cut `args` to the collapsed header budget: at most
/// [`TOOL_HEADER_MAX_LINES`] lines, then at most [`TOOL_HEADER_MAX_COLS`]
/// display columns, trimming both ends of anything cut so an appended `…`
/// never follows a space or an empty line. Returns the text to show and
/// whether it was cut; text inside both budgets comes back untouched.
///
/// Budgeting the text keeps a wide terminal's header predictable: the same
/// command shows the same characters at 100 and 200 columns, and a multi-line
/// script shows its first two statements. A narrower terminal may wrap those
/// columns onto a third row; [`cap_header_rows`] takes it back after the wrap.
pub(super) fn header_cut(args: &str) -> (std::borrow::Cow<'_, str>, bool) {
    let stop = args
        .match_indices('\n')
        .nth(TOOL_HEADER_MAX_LINES - 1)
        .map(|(at, _)| at);
    let kept = stop.map_or(args, |at| &args[..at]);
    if cols(kept) > TOOL_HEADER_MAX_COLS {
        let trimmed = truncate_cols(kept, TOOL_HEADER_MAX_COLS).trim().to_string();
        return (std::borrow::Cow::Owned(trimmed), true);
    }
    match stop {
        Some(_) => (std::borrow::Cow::Borrowed(kept.trim()), true),
        None => (std::borrow::Cow::Borrowed(args), false),
    }
}

/// Lay the header body `text` out at `first` columns for its first row and
/// `rest` for continuations, trimming the paint-only trailing spaces each break
/// leaves. A compact header then passes through the row ceiling.
fn header_rows(text: &str, first: usize, rest: usize, compact: bool) -> Vec<String> {
    let wrapped: Vec<String> = wrap_output_hanging(text, first as u16, rest as u16)
        .into_iter()
        .map(|row| row.trim_end().to_string())
        .collect();
    if compact {
        cap_header_rows(wrapped, first, rest)
    } else {
        wrapped
    }
}

/// The collapsed header's row ceiling over `rows`, the wrapped `{args})` body
/// (first row `first` columns wide, later rows `rest`): at most
/// [`TOOL_HEADER_MAX_ROWS`] argument rows, and a spilled header's empty first
/// row does not count. A body running past the ceiling ends on the last kept
/// row cut back to the budget plus [`TOOL_HEADER_ELLIPSIS`]. That cut is how
/// the same command keeps a predictable header shape; when the row fits whole
/// after the cut, the original rows are returned unchanged.
fn cap_header_rows(mut rows: Vec<String>, first: usize, rest: usize) -> Vec<String> {
    let keep = TOOL_HEADER_MAX_ROWS;
    if rows.len() <= keep {
        return rows;
    }
    rows.truncate(keep);
    let last = keep - 1;
    let width = if last == 0 { first } else { rest };
    let room = width.saturating_sub(cols(TOOL_HEADER_ELLIPSIS) + cols(TOOL_HEADER_CLOSE));
    let head = truncate_cols(&rows[last], room);
    rows[last] = format!(
        "{}{TOOL_HEADER_ELLIPSIS}{TOOL_HEADER_CLOSE}",
        head.trim_end()
    );
    rows
}

/// The collapsed command header's summary: the last `&&` segment of the first
/// line. `cd … && PATH=… && cargo build` reads as `cargo build`, which is what
/// the card is about; the setup before it is noise on a one-row scan target. A
/// single command, or a pipeline without `&&`, shows whole. The full command
/// stays in the record and Ctrl+O.
fn command_summary(args: &str) -> String {
    let first = args.lines().next().unwrap_or(args).trim();
    first
        .rsplit_once("&&")
        .map_or(first, |(_, rest)| rest.trim())
        .to_string()
}

/// The message a commit-idiom command carries, when `cmd` has the
/// `"$(cat <<'EOF' … EOF)"` shape; `None` otherwise. Display only: the record
/// keeps the command byte-exact.
pub(super) fn collapse_heredoc(cmd: &str) -> Option<String> {
    let opener = "$(cat <<'EOF'";
    let quoted = format!("\"{opener}");
    if !cmd.contains(&quoted) {
        return None;
    }
    let (first, rest) = cmd.split_once('\n')?;
    let at = first.find(opener)?;
    if at + opener.len() != first.len() {
        return None;
    }
    let head = first[..at].strip_suffix('"').unwrap_or(&first[..at]);
    let mut cursor = 0usize;
    while let Some(end) = rest[cursor..].find('\n') {
        let line_end = cursor + end;
        let tail = rest[line_end + 1..].trim_start();
        if let Some(after_eof) = tail.strip_prefix("EOF\n")
            && let Some(closer) = after_eof.trim_start().strip_prefix(")\"")
            && !closer.contains('\n')
        {
            return Some(format!(
                "{} \"{}\"{}",
                head.trim(),
                rest[..line_end].trim(),
                closer.trim()
            ));
        }
        cursor = line_end + 1;
    }
    None
}

/// A dim `⎿` row for meta text — the `Running…`/`Waiting…`/(no output)
/// placeholders and the `+N lines (Ns)` footer.
pub(super) fn result_row(index: usize, text: String) -> Line<'static> {
    gutter_row(index, text, None)
}

/// A `⎿` row for a finished tool's real output: a dim corner over white content
/// ([`tool_output_color`]) so command and shell output reads like a reply.
/// Placeholders keep [`result_row`].
fn output_row(index: usize, text: String) -> Line<'static> {
    gutter_row(index, text, Some(tool_output_color()))
}

/// Whether this is a model command tool (`bash`), rendered like the `!` shell
/// cell: a multi-line `⎿` peek with the `Exit code: N` frame stripped, tailed
/// live while running. Other backend tools keep the one-line collapsed peek.
/// See [`COMMAND_TOOL_NAMES`] and `docs/ui/tool-streaming.md`.
pub(super) fn is_command_tool(tool: &ToolCall) -> bool {
    !tool.shell && COMMAND_TOOL_NAMES.contains(&tool.name.as_str())
}

/// What Ctrl+B does to the running call, as the live hint says it: a `bash`
/// launch or `!` command moves to the background; a call waiting on a session
/// (`bashwait`, `bashsend`, the legacy tool) or on an agent (`agentoutput`,
/// `docs/agents/agent-tools.md`) stops waiting; `bashkill` never answers the
/// key and hints nothing (`docs/tools/background.md`).
pub(super) fn ctrl_b_hint(tool: &ToolCall) -> Option<&'static str> {
    if tool.shell {
        return Some(tool_background_hint());
    }
    match tool.name.as_str() {
        "Bash" => Some(tool_background_hint()),
        zeroth_tools::BASH_WAIT_DISPLAY
        | zeroth_tools::BASH_SEND_DISPLAY
        | zeroth_tools::BASH_SESSION_TOOL_DISPLAY
        | zeroth_tools::AGENT_OUTPUT_DISPLAY => Some(tool_stop_waiting_hint()),
        _ => None,
    }
}

/// The dim `… +N lines (ctrl+o to expand)` hint under a capped peek.
pub(super) fn more_hint_line(hidden: usize) -> Line<'static> {
    let dim = Style::new().fg(tool_dim_color());
    Line::from(vec![
        Span::styled(TOOL_MORE_PREFIX.to_string(), dim),
        Span::styled(format!("+{hidden} lines{}", expand_hint()), dim),
    ])
}

/// A call's args summary as the screen shows it: a file tool's path through
/// the session's [`PathDisplay`] rule (`docs/tools/tools.md` *Path display*),
/// every other tool's args verbatim (a `bash` command, an agent's prose, an
/// MCP call's JSON). The single place that states "a file tool's summary is a
/// path", shared by the cell header, the agent tree's sticky activity row and
/// the Ctrl+O agent cell's nested headers. `name` is the display name
/// (`zeroth_tools::is_file_tool`); a `!` shell cell's empty summary passes
/// through empty.
pub(super) fn shown_args(name: &str, args: &str, paths: &PathDisplay) -> String {
    if zeroth_tools::is_file_tool(name) {
        paths.display(args)
    } else {
        args.to_string()
    }
}

/// The live preview row for a running `!` shell command: `⎿ Running…
/// ({elapsed})`. A shell turn hides the spinner status line entirely (see
/// [`strip_has_status`]), so its elapsed lives here instead — boundary
/// supplied and humanized like the status timer (`1m 5s`, never `65s`). Only
/// [`render_live`] shows it; the committed cell shows output, never
/// `Running…`. `docs/input/shell-command.md`.
pub(super) fn shell_running_line(elapsed: Duration) -> Line<'static> {
    result_row(
        0,
        format!("{} ({})", tool_running(), format_elapsed(elapsed.as_secs())),
    )
}

/// The display lines of `tool`'s output, with one trailing blank from a final
/// newline dropped so hidden-line counts stay accurate. Tabs are expanded
/// ([`expand_code_tabs`]): a `'\t'` grapheme paints as zero cells in ratatui
/// and would glue tab-separated fields together. The stored output stays
/// byte-exact, as on the code-block path.
pub(super) fn tool_output_lines(tool: &ToolCall) -> Vec<String> {
    split_display_lines(&tool.output)
}

/// Split display `text` into lines: tabs expanded (`'\t'` paints as zero cells
/// otherwise), and a single trailing blank from a final newline dropped so a
/// hidden-line count stays accurate.
pub(super) fn split_display_lines(text: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    text.split_terminator('\n')
        .map(|line| expand_code_tabs(line).into_owned())
        .collect()
}
/// `output` as the cell shows it: the `Exit code: N` frame line is dropped
/// whatever the code (`0`, a failure, `killed by signal`) so the cell reads
/// like the real output (`docs/ui/tool-streaming.md`). The exit code belongs
/// to the model: the raw frame stays in `tool.output` for the context replay
/// (`context::context_messages`, what Ctrl+D shows), and the bullet says a
/// call failed. Only fires when the frame exists, leaving non-`bash` tools and
/// old rollouts untouched.
pub(super) fn command_display_output(output: &str) -> &str {
    // A live session (`docs/tools/interactive-shell.md`): its frame line is the
    // model's; show the body and report the session's state on its own dim row
    // ([`session_state_row`]).
    if let Some((_, body)) = session_frame(output) {
        return body;
    }
    // Frames look like `Exit code: {code}\n{body}`, with the body optional.
    match output.strip_prefix("Exit code: ") {
        Some(rest) => rest.split_once('\n').map_or("", |(_, body)| body),
        None => output,
    }
}

/// The session frame that opens a command cell's output (`Running (session …)`
/// or `Stopped (session …)`, from `pty::report`) and the body beneath it.
/// `None` for anything else: an exited session reports `Exit code: N` like a
/// plain `bash` call.
fn session_frame(output: &str) -> Option<(zeroth_text::pty_frame::Frame<'_>, &str)> {
    let (first, body) = output.split_once('\n').unwrap_or((output, ""));
    zeroth_text::pty_frame::parse_frame(first).map(|frame| (frame, body))
}

/// The dim `⎿ Waiting for input · session {id}` corner under a resolved command
/// cell whose session is still alive — `Waiting for a password` at a hidden
/// prompt, or `Stopped · session {id}` after the call ended
/// (`docs/tools/interactive-shell.md`). Like the classifier's provenance row,
/// it is a fresh corner about the call, not its output.
fn session_state_row(tool: &ToolCall) -> Option<Line<'static>> {
    use zeroth_text::pty_frame::{Frame, Waiting};
    if !is_command_tool(tool) || matches!(tool.status, ToolStatus::Waiting | ToolStatus::Running) {
        return None;
    }
    let (state, session) = match session_frame(&tool.output)?.0 {
        Frame::Running {
            session,
            waiting: Waiting::Input,
        } => (session_waiting_row(), session),
        Frame::Running {
            session,
            waiting: Waiting::Password,
        } => (session_password_row(), session),
        Frame::Running {
            session,
            waiting: Waiting::No,
        } => (session_running_row(), session),
        Frame::Stopped { session } => (session_stopped_row(), session),
    };
    Some(result_row(
        0,
        format!("{state}{}{session}", session_row_id()),
    ))
}

/// A command-style tool's output as display lines — [`tool_output_lines`] with
/// the `Exit code: N` frame removed ([`command_display_output`]).
pub(super) fn command_display_lines(tool: &ToolCall) -> Vec<String> {
    split_display_lines(command_display_output(&tool.output))
}

/// The lines a settled exec cell shows of its output — the `bash` tool and the
/// `!` shell command share one shape (`docs/input/shell-command.md`) across the
/// inline peek and Ctrl+O, so the peek's `+N lines` hint counts exactly the rows
/// the expansion adds. Display only, record byte-exact: the `Exit code: N` frame
/// is dropped ([`command_display_output`]; shell output is never framed), each
/// whole-JSON line is reshaped with two-space indentation
/// ([`prettify_json_lines`] — tool result does the same, which is why a `curl`
/// of an API reads `{` / `"batchcomplete": "",` where a compact body was a wall
/// of braces), tabs are expanded, and trailing blank lines are dropped
/// (`docs/ui/long-lines.md`) since a formatter's closing newlines are neither
/// worth showing nor hiding. A generic backend cell whose output is not the
/// numbered file format shares this surface (builtin). The running tail
/// ([`running_command_lines`]) deliberately differs: streaming output is shown
/// as printed.
pub(super) fn exec_display_lines(tool: &ToolCall) -> Vec<String> {
    let body = match tool.shell {
        true => tool.output.as_str(),
        false => command_display_output(&tool.output),
    };
    let mut lines = split_display_lines(&prettify_json_lines(body));
    while lines.last().map_or(false, |line| is_blank_row(line)) {
        lines.pop();
    }
    lines
}

/// `text` with every line that is a whole JSON document reshaped for display.
/// An output longer than [`TOOL_JSON_PRETTY_MAX_BYTES`] is left alone whole
/// (a bound on what a render may parse), and a line is reshaped only if it
/// round-trips ([`pretty_json_line`]). Borrowed back unchanged when nothing
/// qualifies — which is every non-JSON output.
fn prettify_json_lines(text: &str) -> std::borrow::Cow<'_, str> {
    if text.len() > TOOL_JSON_PRETTY_MAX_BYTES {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut rewritten = false;
    let joined = text
        .split('\n')
        .map(|line| match pretty_json_line(line) {
            Some(pretty) => {
                rewritten = true;
                pretty
            }
            None => line.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n");
    if rewritten {
        std::borrow::Cow::Owned(joined)
    } else {
        std::borrow::Cow::Borrowed(text)
    }
}

/// One output line as a two-space-indented JSON document, when it is one: it
/// must parse as a JSON object or array **and** re-serialize to the same text
/// ignoring whitespace. That guard keeps a document the command never printed
/// off the screen: duplicate keys (the parse keeps the last), a number the
/// serializer spells differently, an escape it resolves — all stay verbatim.
/// Prose, scalars and partial JSON yield `None`. The parse is bounded by the
/// caller's size cap and transient — a render's `Value`, dropped with the rows
/// (`docs/architecture/memory.md`'s rule concerns trees kept to read fields of
/// a body that is retained).
fn pretty_json_line(line: &str) -> Option<String> {
    let source = line.trim();
    let opens_document = source.starts_with('{') || source.starts_with('[');
    if !opens_document {
        return None;
    }
    let parsed: serde_json::Value = serde_json::from_str(source).ok()?;
    let compact = serde_json::to_string(&parsed).ok()?;
    let flatten = |s: &str| -> String { s.chars().filter(|c| !c.is_whitespace()).collect() };
    if flatten(source) != flatten(&compact) {
        return None;
    }
    serde_json::to_string_pretty(&parsed).ok()
}

/// The clock clause every running-command shape carries — `(22s · wait 1m
/// 50s)`: the command's own `elapsed` ([`format_elapsed`]-humanized, ticking)
/// beside how long the call waits for it (`wait_ms`, [`format_timeout`]-
/// humanized as a whole limit). It is a wait, not a deadline: past it the
/// command continues as a session (`docs/tools/bash-tools.md`,
/// `docs/ui/tool-streaming.md` *The clock row is always there*).
fn command_clock_clause(elapsed: Duration, wait_ms: u64) -> String {
    format!(
        "({}{TOOL_CLOCK_SEPARATOR}{}{})",
        format_elapsed(elapsed.as_secs()),
        tool_timeout_label(),
        format_timeout(wait_ms)
    )
}

/// The live preview for a **running** command-style backend tool (`bash`): the
/// coloured header, then a window of [`TOOL_PEEK_ROWS`] display rows under the
/// `⎿` gutter — the tail, ending at the lowest row still moving; if none is
/// moving, at the last row. The window is kept full (when rows exist above the
/// anchor) and the clock row closes the cell. Empty output gets `⎿ Running…`
/// with the clause on that row, so a silent `sleep 100` still shows it is alive
/// and how long it may run.
///
/// Window rules (`docs/ui/tool-streaming.md` *The window follows what is still
/// moving*): the clock reads `+{hidden} lines ({elapsed} · wait {limit})` when
/// any display row is hidden above or below the window, the bare clause when
/// none are, and for a command that has printed nothing, the clause rides the
/// corner: `⎿ Running… ({elapsed} · wait {limit})`. Every shape carries it.
///
/// Long lines **word-wrap, spaces preserved** ([`wrap_output`], the same
/// wrapper as the finished peek and Ctrl+O) instead of clipping, and the window
/// counts wrapped rows, so one long line tail-follows its newest rows without
/// growing the strip past budget. [`LiveTail::anchor`] gives the line where the
/// window ends.
///
/// Two clocks ride in: `elapsed` is the command's run time (the clock row's
/// first number), `pulse` is the frame phase its bullet blinks at. Live-only by
/// construction, so the blink is unconditional here
/// (`docs/ui/tool-pulse.md`).
pub(super) fn running_command_lines(
    call: &ToolCall,
    tail: &LiveTail,
    ran_for: Duration,
    frame: Duration,
    max_width: u16,
    display: &PathDisplay,
) -> Vec<Line<'static>> {
    let mut lines = tool_header_lines(
        call,
        max_width,
        /*collapsed=*/ true,
        Some(frame),
        display,
    );
    // The wait the call runs under — a session call's own, not `bash`'s
    // (`docs/tools/bash-tools.md`). A companion's display name lowercases to its
    // wire name; the legacy call's has an underscore to put back.
    let arguments = call.arguments.as_deref();
    let wait_ms = match call.name.as_str() {
        "Bash" => zeroth_tools::bash_wait_ms(arguments),
        // A wait on an agent, not a session (docs/agents/agent-tools.md).
        zeroth_tools::AGENT_OUTPUT_DISPLAY => zeroth_tools::agent_output_wait_ms(arguments),
        zeroth_tools::BASH_SESSION_TOOL_DISPLAY => {
            zeroth_tools::session_wait_ms(zeroth_tools::BASH_SESSION_TOOL_NAME, arguments)
        }
        other => zeroth_tools::session_wait_ms(&other.to_ascii_lowercase(), arguments),
    };
    let clock = command_clock_clause(ran_for, wait_ms);
    let display = command_display_lines(call);
    if display.is_empty() {
        // Nothing printed yet: the clause rides the `⎿ Running…` row, so a
        // silent command still shows it is alive and how long it may be.
        lines.push(result_row(0, format!("{} {clock}", tool_running())));
        return lines;
    }
    let peek_width = (max_width as usize)
        .saturating_sub(cols(TOOL_RESULT_PREFIX))
        .max(1);
    let wrap_width = u16::try_from(peek_width).unwrap_or(u16::MAX);
    // The line the window ends at: the lowest row still moving, else the last
    // one. A program redrawing rows above finished ones (pacman's parallel
    // downloads, every bar within the terminal's reach and so tail) used to
    // fill the window with rows that had stopped while the motion sat in the
    // hidden count (docs/ui/tool-streaming.md).
    let anchor = tail.anchor(display.len());
    let (window, hidden) = live_window(&display, anchor, wrap_width);
    let shown = window.len();
    for (i, row) in window.into_iter().enumerate() {
        lines.push(output_row(i, row));
    }
    // The clock row closes the cell whatever is hidden: `+N lines` before the
    // clause when rows sit outside the window, the clause alone when the output
    // fits. A continuation row (index ≥ 1) indents under the content column; it
    // is meta, so it stays the dim `result_row`.
    let footer = if hidden > 0 {
        tool_more_lines_clock(hidden, &clock)
    } else {
        clock
    };
    lines.push(result_row(shown, footer));
    lines
}

/// The tail window and its hidden-row count. Rows are measured with
/// [`WrapMode::rows`] without building them, so a whole retained buffer costs
/// little per animation frame — counting source lines once called a 2 KB
/// scrolled-past line "1 line" (`docs/ui/long-lines.md`). Only the rows the
/// window holds are wrapped; counting skips the lines above and stops at its
/// end.
fn live_window(lines: &[String], focus: usize, limit: u16) -> (Vec<String>, usize) {
    let rows_of = |line: &String| WrapMode::Output.rows(line, limit);
    let above: usize = lines[..focus].iter().map(rows_of).sum();
    let total: usize = above + lines[focus..].iter().map(rows_of).sum::<usize>();
    // The picked's last row is the focus line's last row — its newest rows for
    // a line taller than the picked — pushed down only far enough to keep
    // TOOL_PEEK_ROWS when fewer rows sit above the focus. A picked that hid
    // rows it had room for would fold for nothing.
    let anchor_end = above + rows_of(&lines[focus]) - 1;
    let end = anchor_end
        .max(TOOL_PEEK_ROWS - 1)
        .min(total.saturating_sub(1));
    let start = (end + 1).saturating_sub(TOOL_PEEK_ROWS);
    let mut picked: Vec<String> = Vec::with_capacity(TOOL_PEEK_ROWS);
    let mut at = 0usize;
    for line in lines {
        if at > end {
            break;
        }
        let rows = rows_of(line);
        if at + rows > start {
            for (offset, row) in wrap_output(line, limit).into_iter().enumerate() {
                if (start..=end).contains(&(at + offset)) {
                    picked.push(row);
                }
            }
        }
        at += rows;
    }
    // Hidden rows are everything outside the picked: above it, and below it
    // when it ends on a moving line with finished rows after it. Ctrl+O adds
    // them all.
    let hidden = total.saturating_sub(picked.len());
    (picked, hidden)
}

/// The auto mode classifier's provenance row (`docs/state/permissions.md`): a
/// fresh dim `⎿ Allowed by auto mode classifier` corner under a **resolved**
/// cell that carries the note — the reference transcript's last line. A
/// waiting/running cell keeps its live look; the note is recorded when the call
/// starts, but only a finished command shows it.
fn approval_note_row(call: &ToolCall) -> Option<Line<'static>> {
    if matches!(call.status, ToolStatus::Waiting | ToolStatus::Running) {
        return None;
    }
    call.approval_note
        .as_ref()
        .map(|note| result_row(0, note.clone()))
}

/// Build the styled lines for one tool call as shown **inline**.
///
/// A `!` shell command is **headerless** — its `Role::Shell` header (`! pwd`)
/// sits flush above (`docs/input/shell-command.md`) — and shows its **whole**
/// output as a `⎿` block (each line aligned under the corner, word-wrapped),
/// never folded: the user ran it to read the output, so nothing waits behind a
/// hint, and the dim `…` marker closes a cell the in-memory cap cut. A backend
/// tool keeps its coloured header over a **folded** peek — `TOOL_FOLD_ROWS`
/// display rows, then `… +N lines (ctrl+o to expand)` when more is hidden —
/// with the full output only in the separate tool-output view.
///
/// A **running** bullet renders at rest (flat grey): this renderer feeds
/// scrollback commits and the frozen transcript, where a colour lasts forever,
/// so it must never capture a pulse frame. `live_tool_lines` is the animated
/// one. See `docs/ui/tool-pulse.md`.
#[must_use]
pub fn tool_lines(tool: &ToolCall, width: u16, paths: &PathDisplay) -> Vec<Line<'static>> {
    tool_cell_lines(tool, width, None, paths)
}

/// [`tool_lines`] for the **live region**: the same, except a running bullet
/// blinks at frame `pulse` ([`bullet_span`]). Only the live strip calls this —
/// its rows are redrawn every animation frame and never committed, so a hidden
/// frame cannot freeze into scrollback. See `docs/ui/tool-pulse.md`.
#[must_use]
pub(super) fn live_tool_lines(
    call: &ToolCall,
    max_width: u16,
    frame: Duration,
    display: &PathDisplay,
) -> Vec<Line<'static>> {
    tool_cell_lines(call, max_width, Some(frame), display)
}

/// The shared body of [`tool_lines`] / [`live_tool_lines`]; `pulse` is `Some`
/// only on a live frame.
fn tool_cell_lines(
    call: &ToolCall,
    max_width: u16,
    frame: Option<Duration>,
    display: &PathDisplay,
) -> Vec<Line<'static>> {
    let mut lines = tool_cell_body(call, max_width, frame, display);
    lines.extend(command_receipt_lines(call, max_width));
    lines.extend(session_state_row(call));
    lines.extend(approval_note_row(call));
    // A running or failed call wears the card ground in collapsed form too: the
    // state is what a reader scans for, and a tinted block reads across the
    // gutter without adding a row (`docs/ui/tool-streaming.md`).
    if let Some(bg) = live_tool_card_bg(call) {
        apply_tool_card_bg(&mut lines, bg);
    }
    lines
}

/// The card ground a **live** (collapsed) call wears: the neutral tool ground
/// while running, the removed-row red tint on failure, nothing when settled
/// successfully or still waiting. Expanded cells always take the ground
/// ([`apply_tool_card_bg`] in [`tool_full_lines`]).
fn live_tool_card_bg(tool: &ToolCall) -> Option<Color> {
    match tool.status {
        ToolStatus::Running => Some(tool_bg_color()),
        ToolStatus::Failed => Some(tool_diff_del_bg()),
        _ => None,
    }
}

/// Recorded execution facts, never inferred from a command or its output. Live,
/// background, local shell and interactive-session cells keep their own state
/// rows. The record and model-facing output are never changed.
fn command_receipt_lines(tool: &ToolCall, width: u16) -> Vec<Line<'static>> {
    if tool.shell
        || !is_command_tool(tool)
        || !matches!(tool.status, ToolStatus::Ok | ToolStatus::Failed)
        || session_frame(&tool.output).is_some()
        || (tool.run.error_kind == Some(zeroth_model::events::ToolErrorKind::Interrupted)
            && tool.run.exit_code.is_none()
            && tool.run.duration_ms.is_none())
    {
        return Vec::new();
    }
    let mut facts = Vec::new();
    if let Some(code) = tool.run.exit_code {
        facts.push(format!("{}{code}", tool_run_exit_label()));
    }
    if let Some(kind) = tool.run.error_kind
        && (tool.run.exit_code.is_none() || kind != zeroth_model::events::ToolErrorKind::ToolError)
    {
        facts.push(kind.wire().replace('_', " "));
    }
    if let Some(ms) = tool.run.duration_ms {
        facts.push(format_timeout(ms));
    }
    if facts.is_empty() {
        return Vec::new();
    }
    let room = width.saturating_sub(cols(TOOL_RESULT_PREFIX) as u16).max(1);
    wrap_output(&facts.join(TOOL_RUN_SEPARATOR), room)
        .into_iter()
        .enumerate()
        .map(|(i, text)| result_row(i, text))
        .collect()
}

/// Whether an output row carries a high-signal error cue worth surfacing in a
/// folded failure peek.
fn is_error_signal_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    let trimmed = lower.trim_start();
    trimmed.starts_with("error[")
        || trimmed.starts_with("error:")
        || trimmed.starts_with("fatal:")
        || trimmed.starts_with("panic")
        || trimmed.contains("panicked at")
        || trimmed.contains("assertion")
        || trimmed.contains("traceback")
        || trimmed.contains("exception:")
        || trimmed.contains("failed")
        || line.contains('✗')
        || line.contains('✖')
}

fn fail_or_output_row(index: usize, text: String) -> Line<'static> {
    if is_error_signal_line(&text) {
        gutter_row(index, text, Some(tool_fail_color()))
    } else {
        output_row(index, text)
    }
}

/// Keep the first output row and prioritize any middle error-signal row plus
/// the final output row on failure, within the ordinary four-row peek budget.
fn failed_command_peek(display: &[String], room: usize) -> Vec<Line<'static>> {
    let width = u16::try_from(room).unwrap_or(u16::MAX);
    let total: usize = display
        .iter()
        .map(|line| WrapMode::Output.rows(line, width))
        .sum();
    if total <= TOOL_FOLD_ROWS + 1 {
        return result_peek_block(
            display,
            room,
            WrapMode::Output,
            BlankPolicy::Keep,
            |i, text, _| fail_or_output_row(i, text),
        );
    }
    let mut first = None;
    let mut first_signal = None;
    let mut tail = std::collections::VecDeque::new();
    for line in display {
        for text in WrapMode::Output.wrap(line, width) {
            if first.is_none() {
                first = Some(text);
            } else {
                if first_signal.is_none() && is_error_signal_line(&text) {
                    first_signal = Some(text.clone());
                }
                tail.push_back(text);
                if tail.len() > TOOL_FOLD_ROWS.saturating_sub(1) {
                    tail.pop_front();
                }
            }
        }
    }
    let mut lines = vec![fail_or_output_row(0, first.unwrap_or_default())];
    lines.push(more_hint_line(total.saturating_sub(TOOL_FOLD_ROWS)));
    if let Some(signal) = first_signal
        && tail.len() >= 2
        && !tail.iter().any(|t| t == &signal)
    {
        let last = tail.pop_back().unwrap_or_default();
        lines.push(gutter_row(lines.len(), signal, Some(tool_fail_color())));
        lines.push(fail_or_output_row(lines.len(), last));
    } else {
        for text in tail {
            lines.push(fail_or_output_row(lines.len(), text));
        }
    }
    lines
}

/// A resolved `AskUserQuestion` cell (`docs/tools/ask.md`): the output's first
/// line **is** the headline (`User answered Zeroth's questions:` /
/// `User declined…` / `User wants to chat…` / `User did not answer within
/// 10m`) and is promoted to the `●` header — green or red by outcome — with the
/// `· Q → A` rows in the `⎿` gutter. `None` while the call runs (the generic
/// header stands) or for any other tool, leaving the ordinary branches
/// untouched. `cap` bounds the gutter rows (inline peek); `None` renders them
/// all (Ctrl+O transcript).
fn ask_cell_lines(
    call: &ToolCall,
    max_width: u16,
    frame: Option<Duration>,
    folded: bool,
) -> Option<Vec<Line<'static>>> {
    if call.name != zeroth_tools::ASK_TOOL_DISPLAY
        || matches!(call.status, ToolStatus::Waiting | ToolStatus::Running)
    {
        return None;
    }
    let out_lines = tool_output_lines(call);
    let (headline, rest) = out_lines.split_first()?;
    let head_room = (max_width as usize)
        .saturating_sub(cols(TOOL_BULLET))
        .max(1);
    let mut lines = vec![Line::from(vec![
        bullet_span(
            tool_status_color(call.status),
            running_blink(call.status, frame),
            tool_bullet(call.status),
        ),
        Span::styled(
            truncate_cols(headline, head_room).to_string(),
            Style::new()
                .fg(tool_name_color())
                .add_modifier(Modifier::BOLD),
        ),
    ])];
    let peek_width = (max_width as usize)
        .saturating_sub(cols(TOOL_RESULT_PREFIX))
        .max(1);
    if rest.is_empty() {
        return Some(lines);
    }
    if folded {
        lines.extend(result_peek_block(
            rest,
            peek_width,
            WrapMode::Output,
            BlankPolicy::Keep,
            |i, text, _| output_row(i, text),
        ));
    } else {
        let wrap_width = u16::try_from(peek_width).unwrap_or(u16::MAX);
        let mut i = 0usize;
        for line in rest {
            for row in wrap_output(line, wrap_width) {
                lines.push(output_row(i, row));
                i += 1;
            }
        }
    }
    Some(lines)
}

/// The scrollback lines a just-resolved tool commits, including any image.
#[must_use]
pub fn tool_commit_lines(
    history: &[HistoryItem],
    _queue: &VecDeque<ToolCall>,
    width: u16,
    paths: &PathDisplay,
) -> Option<Vec<Line<'static>>> {
    let item = history.last()?;
    let HistoryItem::Tool(tool) = item else {
        return None;
    };
    let mut lines = tool_lines(tool, width, paths);
    lines.extend(super::image::image_block_lines(item, width));
    Some(lines)
}

/// The scrollback lines for the calls a **settle resolved all at once** — the
/// last `count` tool records of `history`. An Esc or a backend error resolves
/// the running call and every `⎿ Waiting…` sibling behind it together
/// (`docs/input/interrupt.md`), then records its red notice behind them, so the
/// history no longer *ends* at a cell and [`tool_commit_lines`] — built for the
/// one call that just resolved — would find nothing to commit.
///
/// Each record commits exactly as its own resolution would, through
/// [`tool_commit_lines`] on the history up to it, and a blank row separates the
/// cells — the rows a rebuild paints from the same history
/// ([`conversation_lines`]). Nothing is left in the queue to hold for, so
/// nothing is held back. Empty when `count` is zero.
#[must_use]
pub fn resolved_tools_commit_lines(
    records: &[HistoryItem],
    n: usize,
    max_width: u16,
    display: &PathDisplay,
) -> Vec<Line<'static>> {
    let mut tails: Vec<usize> = records
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, item)| matches!(item, HistoryItem::Tool(_)))
        .map(|(index, _)| index + 1)
        .take(n)
        .collect();
    tails.reverse();
    let mut lines = Vec::new();
    for end in tails {
        let Some(cell) = tool_commit_lines(&records[..end], &VecDeque::new(), max_width, display)
        else {
            continue;
        };
        if cell.is_empty() {
            continue;
        }
        if !lines.is_empty() {
            lines.push(Line::default()); // the spacer between committed cells
        }
        lines.extend(cell);
    }
    lines
}

/// [`tool_cell_lines`] minus the trailing provenance note, so every branch's
/// early return stays as it was and the note lands exactly once.
fn tool_cell_body(
    call: &ToolCall,
    max_width: u16,
    frame: Option<Duration>,
    display: &PathDisplay,
) -> Vec<Line<'static>> {
    if let Some(lines) = super::search::search_lines(call, max_width, display, false, frame) {
        return lines;
    }
    // A `web_fetch` cell names the visit in one line — the boundary paragraph
    // that opens its output stays in Ctrl+O (`docs/tools/web-search.md`
    // *Rendering*).
    if let Some(mut lines) = super::web_fetch::cell_lines(call, max_width, frame) {
        lines.extend(command_receipt_lines(call, max_width));
        return lines;
    }
    // The resolved ask cell replaces the whole header with its outcome
    // headline (`docs/tools/ask.md`).
    if let Some(lines) = ask_cell_lines(call, max_width, frame, /*cap=*/ true) {
        return lines;
    }
    let peek_width = (max_width as usize)
        .saturating_sub(cols(TOOL_RESULT_PREFIX))
        .max(1);
    let out_lines = tool_output_lines(call);

    // A call resolved by moving to the background shows the fixed
    // `⎿ Running in the background (↓ to manage)` row; its stored output is the
    // model-facing launch text, never displayed (docs/tools/background.md). A
    // `!` shell cell stays headerless like its other states.
    if call.status == ToolStatus::Backgrounded {
        let row = result_row(0, tool_backgrounded().to_string());
        if call.shell {
            return vec![row];
        }
        let mut lines =
            tool_header_lines(call, max_width, /*collapsed=*/ true, frame, display);
        lines.push(row);
        return lines;
    }

    if call.shell {
        // The `!` shell cell never folds (docs/input/shell-command.md): the user
        // ran the command to read its output, so every display line shows
        // inline — the rows the Ctrl+O view paints, blanks kept — and the dim
        // `…` marker closes a cell the in-memory cap cut, since the `… +N lines`
        // hint that used to say more followed is gone. Running/empty
        // single-row states stay.
        let display = exec_display_lines(call);
        let mut lines = match call.status {
            // A shell command is never batched, so never `Waiting`; the arm
            // keeps the match total and correct if it ever is.
            ToolStatus::Waiting => return vec![result_row(0, tool_waiting().to_string())],
            ToolStatus::Running => return vec![result_row(0, tool_running().to_string())],
            _ if display.is_empty() => vec![result_row(0, tool_no_output().to_string())],
            _ => result_full_block(&display, peek_width),
        };
        if call.truncated {
            lines.push(result_row(lines.len(), TOOL_TRUNCATED_MARKER.to_string()));
        }
        return lines;
    }

    // A `write`/`edit` cell in the numbered `llm::tools` format renders
    // wholesale — numbers, hunk gaps, tints, syntax colour
    // ([`file_cell_lines`]); output that does not parse (old sessions, error
    // bodies) falls through to the legacy first-char colouring below.
    if let Some(body) = file_cell_lines(call, max_width, true) {
        let mut lines =
            tool_header_lines(call, max_width, /*collapsed=*/ true, frame, display);
        lines.extend(body);
        return lines;
    }

    // An `edit`/`write` diff call: coloured header plus a multi-line peek whose
    // `+`/`-` rows are diff-coloured (the trick shows inline, not just in
    // Ctrl+O). Other backend tools keep the single collapsed peek line.
    if is_diff_tool(call) && call.status != ToolStatus::Running && !out_lines.is_empty() {
        let mut lines =
            tool_header_lines(call, max_width, /*collapsed=*/ true, frame, display);
        // Wrap verbatim (a diff body is code, never reflowed at spaces) and
        // colour every wrapped row by the SOURCE line's `+`/`-` marker, so a
        // continuation row keeps its tint — Ctrl+O colours the same way
        // (docs/tools/tools.md).
        lines.extend(result_peek_block(
            &out_lines,
            peek_width,
            WrapMode::Verbatim,
            BlankPolicy::Keep,
            |i, text, src| gutter_row(i, text, diff_line_color(src)),
        ));
        return lines;
    }

    // A backend **command call** (`bash`): coloured header (wrapped when long)
    // over a multi-line peek — the head, folded at TOOL_FOLD_ROWS display rows
    // behind `… +N lines (ctrl+o to expand)`, like the `!` shell cell (the
    // mock's finished state). The `Exit code: N` frame is stripped and a JSON
    // line reshaped for display (`exec_display_lines`,
    // docs/ui/tool-streaming.md); no output yet gives the `⎿ Running…`/`Waiting…`
    // row. The running tail (last lines plus elapsed) is a separate live-only
    // render (`running_command_lines`), used by the preview.
    if is_command_tool(call) {
        let shown_output = exec_display_lines(call);
        let peek = match call.status {
            ToolStatus::Waiting => vec![result_row(0, tool_waiting().to_string())],
            _ if shown_output.is_empty() => vec![result_row(
                0,
                if call.status == ToolStatus::Running {
                    tool_running().to_string()
                } else {
                    tool_no_output().to_string()
                },
            )],
            ToolStatus::Failed if session_frame(&call.output).is_none() => {
                failed_command_peek(&shown_output, peek_width)
            }
            _ => result_peek_block(
                &shown_output,
                peek_width,
                WrapMode::Output,
                BlankPolicy::FirstBlock,
                |i, text, _| output_row(i, text),
            ),
        };
        let mut lines =
            tool_header_lines(call, max_width, /*collapsed=*/ true, frame, display);
        lines.extend(peek);
        return lines;
    }

    // Any other backend call (a `read`/`write`/`edit` cell whose output did not
    // parse as the numbered/diff format — an image read's fact line, a
    // placeholder, an error body — or an unknown call): coloured header plus the
    // same folded peek the exec cells show, white output content and dim
    // placeholder, the rest behind the `… +N lines` hint, so it word-wraps to
    // the max_width and hides its remainder behind an honest row count
    // (`docs/ui/long-lines.md`).
    let mut lines = tool_header_lines(call, max_width, /*collapsed=*/ true, frame, display);
    let display = exec_display_lines(call);
    match call.status {
        ToolStatus::Waiting => lines.push(result_row(0, tool_waiting().to_string())),
        ToolStatus::Running => lines.push(result_row(0, tool_running().to_string())),
        _ if display.is_empty() => lines.push(result_row(0, tool_no_output().to_string())),
        _ => lines.extend(result_peek_block(
            &display,
            peek_width,
            WrapMode::Output,
            BlankPolicy::Keep,
            |i, text, _| output_row(i, text),
        )),
    }
    lines
}

/// How a peek block treats a **blank** source line — a row with nothing but
/// spaces (`docs/ui/long-lines.md`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum BlankPolicy {
    /// Every line as it comes. A diff body's spacing is content, and an ask
    /// cell's `· Q → A` rows have no blanks to skip.
    Keep,
    /// Command output: the peek is the output's **first block** — leading blank
    /// lines are skipped, and the first blank after them closes it. A four-row
    /// cell cannot spend rows on nothing, and a peek that hopped the gap would
    /// read as one run of lines that is not one.
    FirstBlock,
}

impl BlankPolicy {
    /// The slice of `out_lines` this policy shows. [`Self::Keep`] is the whole
    /// slice, and so is [`Self::FirstBlock`] over an output with no non-blank
    /// line anywhere: there is no first block to prefer, and an empty window
    /// would leave the hint with no `⎿` corner to hang from.
    fn window(self, out_lines: &[String]) -> std::ops::Range<usize> {
        let all = 0..out_lines.len();
        if self != Self::FirstBlock {
            return all;
        }
        let Some(start) = out_lines.iter().position(|line| !is_blank_row(line)) else {
            return all;
        };
        let end = out_lines[start..]
            .iter()
            .position(|line| is_blank_row(line))
            .map_or(out_lines.len(), |n| start + n);
        start..end
    }
}

/// Whether a display line paints as an empty row. Tabs are already expanded by
/// [`split_display_lines`], so trimming spaces is the whole test.
fn is_blank_row(line: &str) -> bool {
    line.trim().is_empty()
}

/// Every display row of `out_lines`, **unfolded**: each line wrapped to
/// `peek_width` ([`WrapMode::Output`] — word boundaries, spaces preserved, the
/// Ctrl+O wrapper), the first row under the `⎿` corner and every later one
/// aligned beneath it ([`output_row`]). This is the `!` shell cell's block
/// (`docs/input/shell-command.md`): the same rows [`tool_full_body`] paints for
/// the transcript, so the inline cell and Ctrl+O agree row for row.
pub(super) fn result_full_block(lines: &[String], limit: usize) -> Vec<Line<'static>> {
    let wrap_width = u16::try_from(limit).unwrap_or(u16::MAX);
    lines
        .iter()
        .flat_map(|line| wrap_output(line, wrap_width))
        .enumerate()
        .map(|(i, text)| output_row(i, text))
        .collect()
}

/// The head peek of `out_lines`, folded: its first [`TOOL_FOLD_ROWS`] display
/// **rows** — each line wrapped to `peek_width` with `mode` ([`WrapMode::Output`]
/// for command/shell output: word boundaries, spaces preserved, like the Ctrl+O
/// view; [`WrapMode::Verbatim`] for diff bodies — code, hard-break, never
/// reflowed at spaces) — then the `… +N lines (ctrl+o to expand)` hint, built
/// with `row` (which also receives the **source** line, so a diff cell can
/// colour a wrapped continuation by the source's `+`/`-` marker). An output of
/// exactly `TOOL_FOLD_ROWS + 1` rows is shown **whole**: a hint hiding one row
/// would cost the very row it hides, so the block is at most [`TOOL_PEEK_ROWS`]
/// rows either way, hint included (`docs/ui/long-lines.md`).
///
/// `blanks` picks the window the fold is spent inside ([`BlankPolicy`]):
/// command output shows its **first block**, so a leading `\n` never costs the
/// cell its first row and a blank line closes the peek rather than being
/// painted as one; everything else keeps every line.
///
/// The hint counts **display rows** not shown — the rows Ctrl+O actually adds,
/// counted with the same `mode` the expansion wraps with — instead of source
/// lines, which is how 1.8 KB of hidden JSON once reported itself as `+1
/// lines`. The count stays exact under a window: blanks skipped above the block
/// and the one that closed it are rows the expansion adds, so they count like
/// any other hidden row. Counting allocates nothing ([`WrapMode::rows`]), so
/// this stays cheap even on a 64 KiB output.
fn result_peek_block(
    source_lines: &[String],
    limit: usize,
    wrapper: WrapMode,
    policy: BlankPolicy,
    render: impl Fn(usize, String, &str) -> Line<'static>,
) -> Vec<Line<'static>> {
    let wrap_width = u16::try_from(limit).unwrap_or(u16::MAX);
    let rows_of = |lines: &[String]| {
        lines
            .iter()
            .map(|line| wrapper.rows(line, wrap_width))
            .sum::<usize>()
    };
    let mut lines: Vec<Line> = Vec::new();
    let push_rows = |lines: &mut Vec<Line>, line: &str, take: usize| {
        for text in wrapper.wrap(line, wrap_width).into_iter().take(take) {
            // The block's very first display render gets the `⎿` corner
            // ([`gutter_row`]'s index 0); every later render — a wrapped
            // continuation or the next source line — indents under the content
            // column, exactly like the uncapped Ctrl+O block.
            let at = lines.len();
            lines.push(render(at, text, line));
        }
    };
    // Nothing to fold: at most one render past the fold, and a hint would cost
    // exactly that render — so every render shows, blank lines included.
    if rows_of(source_lines) <= TOOL_FOLD_ROWS + 1 {
        for line in source_lines {
            push_rows(&mut lines, line, usize::MAX);
        }
        return lines;
    }
    let window = policy.window(source_lines);
    let block = &source_lines[window.clone()];
    // Everything outside the window is hidden whole: the policy skipped above
    // the block, and the blank that closed it with all that follows.
    let mut hidden = rows_of(&source_lines[..window.start]) + rows_of(&source_lines[window.end..]);
    for (i, line) in block.iter().enumerate() {
        let room = TOOL_FOLD_ROWS.saturating_sub(lines.len());
        if room == 0 {
            // Past the fold: every remaining line is hidden whole.
            hidden += rows_of(&block[i..]);
            break;
        }
        let rows = wrapper.rows(line, wrap_width);
        hidden += rows.saturating_sub(room);
        push_rows(&mut lines, line, room);
    }
    if hidden > 0 {
        lines.push(more_hint_line(hidden));
    }
    lines
}

/// One tool call's full lines for the transcript view: its **complete** output
/// (wrapped **verbatim** — [`wrap_verbatim`], so `ls -l`/`tree` alignment and
/// indentation survive), or `running…` / `(no output)` when there is none yet.
/// The expanded counterpart of [`tool_lines`]. Output renders as a `⎿` gutter
/// block — each row aligned under the corner ([`result_row`]), the same gutter
/// as the inline peek and a shell cell — uncapped. A `!` shell command stays
/// **headerless** (the `! pwd` dark header is the `Role::Shell` message above);
/// a backend tool keeps its coloured header over the gutter. An over-cap shell
/// output ([`ToolCall::truncated`]) appends a dim [`TOOL_TRUNCATED_MARKER`] line
/// to show the rest was dropped.
pub(super) fn tool_full_lines(
    call: &ToolCall,
    max_width: u16,
    display: &PathDisplay,
) -> Vec<Line<'static>> {
    let mut lines = tool_full_body(call, max_width, display);
    lines.extend(command_receipt_lines(call, max_width));
    lines.extend(session_state_row(call));
    // The classifier's provenance row closes the expanded cell too
    // (docs/state/permissions.md).
    lines.extend(approval_note_row(call));
    // The expanded cell is always a card; a failure wears the removed-row red
    // tint so the block itself says the call failed.
    let bg = if call.status == ToolStatus::Failed {
        tool_diff_del_bg()
    } else {
        tool_bg_color()
    };
    apply_tool_card_bg(&mut lines, bg);
    lines
}

/// The card ground this cell carries: the colour owned by one of the known card
/// grounds on the first non-empty span. Cells without a ground (ordinary
/// command output) return `None` — they should stay bare rows rather than
/// having a card colour forced on them. Diff rows tint only the changed rows;
/// this fills the whole card back into a rectangle (`docs/ui/redesign.md`
/// §1.3.3).
pub(super) fn card_ground(lines: &[Line<'static>]) -> Option<Color> {
    let grounds = [tool_bg_color(), tool_diff_add_bg(), tool_diff_del_bg()];
    lines
        .iter()
        .flat_map(|line| line.spans.iter())
        .filter(|span| !span.content.trim().is_empty())
        .filter_map(|span| span.style.bg)
        .find(|bg| grounds.contains(bg))
}

/// Apply `bg` as a full-row box background on every line of a tool card, while
/// preserving any span-level explicit background (such as inline diff
/// highlights). Setting `line.style.bg` makes `Paragraph` fill the entire box
/// width instead of leaving gaps past the last character of short or empty rows.
pub(super) fn apply_tool_card_bg(lines: &mut [Line<'static>], bg: Color) {
    if bg == Color::Reset {
        return;
    }
    for line in lines.iter_mut() {
        if line.style.bg.is_none() {
            line.style = line.style.bg(bg);
        }
        for span in &mut line.spans {
            if span.style.bg.is_none() {
                span.style = span.style.bg(bg);
            }
        }
    }
}

/// [`tool_full_lines`] minus the trailing provenance note (the
/// [`tool_cell_body`] split).
fn tool_full_body(call: &ToolCall, max_width: u16, display: &PathDisplay) -> Vec<Line<'static>> {
    if let Some(lines) = super::search::search_lines(call, max_width, display, true, None) {
        return lines;
    }
    // At rest: the transcript is a pager over a cached, incrementally-built row
    // list (`docs/ui/tool-view-performance.md`) whose refresh short-circuits on
    // a signature with no clock in it. Animating here would either not move or
    // cost a full-tail re-render every 32 ms for a bullet nobody is watching
    // blink. See `docs/ui/tool-pulse.md`.
    let pulse: Option<Duration> = None;
    // A `web_fetch` keeps its folded cell's summary as the transcript's first
    // row, then the boundary and the whole page the cell hid.
    if super::web_fetch::applies(call) {
        return super::web_fetch::full_lines(call, max_width, pulse);
    }
    // The resolved ask cell keeps its headline header in the transcript too,
    // with the answer rows uncapped (`docs/tools/ask.md`).
    if let Some(lines) = ask_cell_lines(call, max_width, pulse, /*cap=*/ false) {
        return lines;
    }
    // A backgrounded call shows its fixed row in the transcript too — the live
    // output belongs to the ↓ manager, and the final output arrives as the
    // completion notice (docs/tools/background.md).
    if call.status == ToolStatus::Backgrounded {
        let row = result_row(0, tool_backgrounded().to_string());
        if call.shell {
            return vec![row];
        }
        let mut lines =
            tool_header_lines(call, max_width, /*collapsed=*/ false, pulse, display);
        lines.push(row);
        return lines;
    }
    // A numbered `write`/`edit` cell renders wholesale (numbers, tints, syntax
    // colour — [`file_cell_lines`], uncapped here); everything else goes through
    // the plain row pipeline below.
    if let Some(body) = file_cell_lines(call, max_width, false) {
        // The Ctrl+O transcript view never truncates the header (`None`).
        let mut lines =
            tool_header_lines(call, max_width, /*collapsed=*/ false, pulse, display);
        lines.extend(body);
        if call.truncated {
            lines.push(gutter_row(1, TOOL_TRUNCATED_MARKER.to_string(), None));
        }
        return lines;
    }
    // The body hangs under the `⎿` gutter, so it wraps to the max_width left of it
    // (like [`result_row`]'s continuation indent) — a backend call too, so its
    // expanded output aligns under the corner just like its inline peek.
    let body_width = max_width
        .saturating_sub(cols(TOOL_RESULT_PREFIX) as u16)
        .max(1);
    // Each body row carries its content colour (`None` → dim). For an
    // `edit`/`write` diff cell the colour comes from the **source** line before
    // wrapping, so a long `+`/`-` line's continuation rows keep the
    // added/removed colour instead of being mis-coloured by their own
    // marker-less first char. Every other call's output is dim.
    let mut rows: Vec<(String, Option<Color>)> = match (call.status, call.output.is_empty()) {
        (ToolStatus::Waiting, _) => vec![(tool_waiting().to_string(), None)],
        (ToolStatus::Running, true) => vec![(tool_running().to_string(), None)],
        (_, true) => vec![(tool_no_output().to_string(), None)],
        _ if is_diff_tool(call) => call
            .output
            .split('\n')
            .flat_map(|src| {
                let color = diff_line_color(src);
                wrap_verbatim(&expand_code_tabs(src), body_width)
                    .into_iter()
                    .map(move |piece| (piece, color))
            })
            .collect(),
        // The same display lines the inline peek folds (`exec_display_lines`:
        // the `Exit code: N` frame stripped, JSON reshaped, tabs expanded,
        // trailing blanks dropped — the stored output stays byte-exact), every
        // row of them, so the peek's `+N lines` is exactly what shows here. An
        // output of blank lines only reads `(no output)` on both.
        _ => {
            let shown_output = exec_display_lines(call);
            if shown_output.is_empty() {
                vec![(tool_no_output().to_string(), None)]
            } else if looks_like_pretty_json(&shown_output, call.output.len()) {
                let mut lines = highlighted_json_rows(&shown_output, body_width, call.truncated);
                if call.shell {
                    return lines;
                }
                let mut out =
                    tool_header_lines(call, max_width, /*collapsed=*/ false, pulse, display);
                out.append(&mut lines);
                return out;
            } else {
                shown_output
                    .iter()
                    .flat_map(|line| wrap_output(line, body_width))
                    .map(|line| (line, Some(tool_output_color())))
                    .collect()
            }
        }
    };
    // The output was cut at the in-memory cap — mark the end so the user knows
    // more was dropped (it is not recoverable; nothing to expand to). Only the
    // `!` shell runner caps, so a backend call never sets this.
    if call.truncated {
        rows.push((TOOL_TRUNCATED_MARKER.to_string(), None));
    }
    let result = rows
        .into_iter()
        .enumerate()
        .map(|(i, (text, color))| gutter_row(i, text, color));
    // A `!` shell command is headerless (its `Role::Shell` header sits above);
    // a backend call keeps its coloured header (wrapped when long) over the
    // gutter.
    if call.shell {
        result.collect()
    } else {
        // The Ctrl+O transcript view shows the whole command (`None`).
        let mut lines =
            tool_header_lines(call, max_width, /*collapsed=*/ false, pulse, display);
        lines.extend(result);
        lines
    }
}

/// Whether `display` holds pretty-printed JSON within the highlighting budget.
fn looks_like_pretty_json(display: &[String], raw_len: usize) -> bool {
    if raw_len > TOOL_JSON_PRETTY_MAX_BYTES || display.len() < 2 {
        return false;
    }
    let first = display.first().map(|s| s.trim()).unwrap_or("");
    let last = display.last().map(|s| s.trim()).unwrap_or("");
    (first == "{" && last == "}") || (first == "[" && last == "]")
}

/// Render pretty-printed JSON lines with `syntect` highlighting wrapped to
/// `body_width`.
fn highlighted_json_rows(
    display: &[String],
    body_width: u16,
    truncated: bool,
) -> Vec<Line<'static>> {
    let mut hl =
        zeroth_text::highlight::Highlighter::new(Some("json"), super::palette::code_theme());
    let mut rows = Vec::new();
    for line in display {
        let segs: Vec<(String, Style)> = hl
            .line(line)
            .into_iter()
            .map(|seg| (seg.text, seg.style))
            .collect();
        for wrapped in wrap_styled_verbatim(&segs, body_width) {
            rows.push(gutter_row_spans(rows.len(), wrapped));
        }
    }
    if truncated {
        rows.push(gutter_row(
            rows.len(),
            TOOL_TRUNCATED_MARKER.to_string(),
            None,
        ));
    }
    rows
}

/// Wrap styled segments across `width` columns while preserving leading
/// indentation verbatim.
fn wrap_styled_verbatim(segments: &[(String, Style)], width: u16) -> Vec<Vec<Span<'static>>> {
    let max_cols = usize::from(width.max(1));
    let mut lines: Vec<Vec<Span<'static>>> = vec![Vec::new()];
    let mut col = 0usize;

    for (text, style) in segments {
        for ch in text.chars() {
            let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
            if col > 0 && col + cw > max_cols {
                lines.push(Vec::new());
                col = 0;
            }
            let current = lines.last_mut().expect("at least one line");
            if let Some(last) = current.last_mut()
                && last.style == *style
            {
                last.content.to_mut().push(ch);
            } else {
                current.push(Span::styled(ch.to_string(), *style));
            }
            col += cw;
        }
    }
    lines
}
