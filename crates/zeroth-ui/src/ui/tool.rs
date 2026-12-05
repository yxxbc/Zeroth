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

/// The bullet colour for a tool's lifecycle: dim waiting, grey running, green
/// ok, red fail — and green for a call that resolved by moving to the
/// background (the launch succeeded; see `docs/tools/background.md`).
///
/// One colour per state, on every frame: a running bullet's animation is the
/// **blink** ([`bullet_span`]), never a second colour, so this is all the
/// colour a cell ever wears. See `docs/ui/tool-pulse.md`.
pub(super) fn tool_status_color(status: ToolStatus) -> Color {
    match status {
        ToolStatus::Waiting => tool_waiting_color(),
        ToolStatus::Running => tool_running_color(),
        ToolStatus::Ok | ToolStatus::Backgrounded => tool_ok_color(),
        ToolStatus::Failed => tool_fail_color(),
    }
}

/// Whether a blinking bullet is **shown** on the frame at `elapsed`: on for
/// the first half of every [`TOOL_PULSE_PERIOD`], off for the second —
/// Claude-Code's running dot, which flicks between there and not there
/// rather than easing between two greys. Inside each half it holds; there is
/// no in-between frame.
///
/// Pure, like [`shimmer_spans`](super::status) and the comet spinner: the phase
/// derives entirely from the boundary-supplied `elapsed`
/// ([`App::set_pulse`](zeroth_app::app::App::set_pulse)), and the loop's 32 ms
/// animation re-arm is what makes it move. Whole milliseconds, so the edge
/// lands on the same frame however the clock is read. See `docs/ui/tool-pulse.md`.
pub(super) fn tool_pulse_visible(elapsed: Duration) -> bool {
    let period = TOOL_PULSE_PERIOD.as_millis().max(1);
    (elapsed.as_millis() % period) * 2 < period
}

/// The `●` a cell header opens with, in `color` — or, on a frame the blink
/// hides it, **blanks of the same width** in the same style, so the header
/// text beside it keeps its column and the row's width never changes
/// (`docs/ui/tool-pulse.md`). `blink` is the live region's frame clock
/// (`App::pulse`) for a bullet that is animating — a **running** call's, and
/// only in the strip; `None` renders it at rest, which is what every
/// scrollback commit and the Ctrl+O transcript do, so a hidden frame can never
/// be frozen into a buffer nobody redraws.
pub(super) fn bullet_span(
    color: Color,
    blink: Option<Duration>,
    glyph: &'static str,
) -> Span<'static> {
    // Presence, not colour: on the hidden half the glyph is **blanked**, of
    // its own width and in the same style, so the header keeps its column and
    // the row's width never changes (`docs/ui/tool-pulse.md`). A running
    // bullet wears **one** grey — the swap of two greys was the retired
    // breath this blink replaced, and Phase 57 exists to catch a second shade.
    let content = match blink {
        Some(at) if !tool_pulse_visible(at) => glyph.chars().map(|_| ' ').collect::<String>(),
        _ => glyph.to_string(),
    };
    Span::styled(content, Style::new().fg(color).add_modifier(Modifier::BOLD))
}

/// The glyph a tool call opens with: the shared `●`, or `✗` when it failed —
/// the one state a colour-blind reader could not tell apart before
/// (`docs/ui/tool-streaming.md` *The failed glyph*).
pub(super) fn tool_bullet(status: ToolStatus) -> &'static str {
    if status == ToolStatus::Failed {
        TOOL_FAIL_BULLET
    } else {
        TOOL_BULLET
    }
}

/// The blink clock for a bullet of `status`: the frame `pulse` while the call
/// is **running**, `None` otherwise. Only `Running` ever animates — a queued
/// sibling and a resolved call mean the same thing on every frame, so making
/// them move would say nothing.
fn running_blink(status: ToolStatus, pulse: Option<Duration>) -> Option<Duration> {
    pulse.filter(|_| status == ToolStatus::Running)
}

/// The coloured bullet header row(s) for a backend tool call: `● {name}({args})`,
/// the bullet recoloured by lifecycle (grey running/green/red) and the args made bold +
/// the normal reply white ([`tool_args_color`]) so a `bash` command reads
/// clearly, the framing `(`/`)` left a dim [`tool_dim_color`] delimiter. Shared
/// by the inline collapsed view ([`tool_lines`]) and the full-screen transcript
/// ([`tool_full_lines`]).
///
/// When the header overflows `width` the args **wrap** across continuation
/// rows, each indented to align **under the opening `(`** (the width of
/// `● {name}`), so a long command reads clean and is never clipped at the
/// terminal edge — Claude Code's wrapped `Bash(…)` header, row for row: words
/// move down whole, and a token that fits on **no** row — a long URL — fills
/// the row it stands on before it is broken (`wrap_output_hanging`, the
/// hanging-indent form of [`wrap_output`]), so every row runs to the edge
/// instead of the first stopping short of the token. The args' own
/// whitespace survives the wrap (a run of spaces inside quotes stays, a
/// newline takes a row of its own, like the permission prompt that asked
/// about the same command), and an argument too wide for the name's row
/// spills to the next one whole. `collapsed` — the inline peek and the live
/// preview — **cuts** the command Claude Code's way ([`header_cut`]): its
/// first [`TOOL_HEADER_MAX_LINES`] lines and [`TOOL_HEADER_MAX_COLS`]
/// columns, then [`TOOL_HEADER_ELLIPSIS`] + `)`, so a huge command doesn't
/// flood the cell; the Ctrl+O transcript passes `false` and renders the
/// whole thing. A `bash` command's `"$(cat <<'EOF' … EOF)"` message is shown
/// as the quoted message itself on both surfaces ([`collapse_heredoc`]). A
/// `!` shell command is a tool with no args (name = the command), so it
/// stays a bare single `● {command}` line.
pub(super) fn tool_header_lines(
    tool: &ToolCall,
    width: u16,
    collapsed: bool,
    pulse: Option<Duration>,
    paths: &PathDisplay,
) -> Vec<Line<'static>> {
    let name_style = Style::new()
        .fg(tool_name_color())
        .add_modifier(Modifier::BOLD);
    let bullet = || {
        bullet_span(
            tool_status_color(tool.status),
            running_blink(tool.status, pulse),
            tool_bullet(tool.status),
        )
    };
    let display = tool.name.clone();
    let name = || Span::styled(display.clone(), name_style);
    let args = if is_command_tool(tool) {
        // The commit idiom's scaffolding says nothing about the command —
        // the header shows the message it carries (render-time only; the
        // record, the prompt and the replay keep the command verbatim).
        if collapsed {
            collapse_heredoc(&tool.args).unwrap_or_else(|| command_summary(&tool.args))
        } else {
            collapse_heredoc(&tool.args).unwrap_or_else(|| tool.args.clone())
        }
    } else {
        // A file tool's summary **is** its path, and the header shows it the
        // way the session reads paths — relative under the cwd, `~`-relative
        // under home, absolute elsewhere (`docs/tools/tools.md` *Path display*).
        // The record keeps the model's absolute argument; only rendering changes it.
        shown_args(&tool.name, &tool.args, paths)
    };
    if args.is_empty() {
        return vec![Line::from(vec![bullet(), name()])];
    }
    let args_style = Style::new()
        .fg(tool_args_color())
        .add_modifier(Modifier::BOLD);
    // A file tool's path is also a **link to the file** (`docs/ui/links.md`
    // *The file tool header*): the shown text carries the file's absolute
    // `file://` target in the link carrier, so clicking any fragment of it —
    // however the rows below wrap or cut it — opens the whole file. Only the
    // path: the `(`/`)` framing it and the corner rows beneath stay plain,
    // and a path the policy cannot place (a relative argument under the
    // verbatim policy) paints exactly as before.
    let file_link = if zeroth_tools::is_file_tool(&tool.name) {
        paths.file_url(&tool.args)
    } else {
        None
    };
    let path_style = file_link.as_deref().map_or(args_style, |url| {
        zeroth_text::links::linked(args_style, url)
    });
    // Continuation rows indent to align under the opening `(`, which sits right
    // after `● {name}` — parens and args alike bold white (a uniform, noticeable
    // header body) — so the wrapped rows land exactly beneath it.
    //
    // That reads best while the name is short. A long one — an MCP call's
    // `deepwiki - ask_question (MCP)` is 31 columns — would spend a third of a
    // terminal on indent and squeeze the arguments into a ragged column, so a
    // header wider than [`TOOL_HEADER_ALIGN_SHARE`] of the width falls back to
    // the bullet's own two columns and the args get the whole row
    // (`docs/tools/mcp.md`). The two rows then have **different** budgets — the first
    // is what is left beside `● {name}(`, the rest what is left beside the
    // indent — which is exactly [`wrap_output_hanging`].
    let aligned = cols(TOOL_BULLET) + cols(&display);
    let indent_cols = if aligned > (width as usize) / TOOL_HEADER_ALIGN_SHARE {
        cols(TOOL_BULLET)
    } else {
        aligned
    };
    // The `(` rides the name's row rather than the first argument word, so an
    // argument too wide for what is left beside the name spills to the
    // continuation row **whole** (`Name(` over `repoName: …`) instead of being
    // hard-broken across the two (`(repoName` / `: …`).
    let first_width = (width as usize)
        .saturating_sub(aligned + cols(TOOL_HEADER_OPEN))
        .max(1);
    let body_width = (width as usize).saturating_sub(indent_cols).max(1);
    // The collapsed cut is first a budget on the **text** — the same command
    // is cut at the same character in every width that holds it in two rows
    // — made before the wrap, so the `…` lands where the text ends and the
    // `)` rides after it. The cut text is trimmed, so the marker attaches to
    // the last kept word: `word …)` would read as a cut after a *missing*
    // word. The row ceiling below then catches the widths that don't.
    let (shown, cut) = if collapsed {
        header_cut(&args)
    } else {
        (std::borrow::Cow::Borrowed(args.as_str()), false)
    };
    let marker = if cut { TOOL_HEADER_ELLIPSIS } else { "" };
    // The arguments keep their own whitespace — a run of spaces inside quotes
    // is data, a newline a statement boundary that takes a row of its own —
    // wrapped at word boundaries like the output rows under them, with tabs
    // expanded for display the same way (the record stays byte-exact). The
    // closing `)` rides the last line.
    let body = format!("{}{marker}{TOOL_HEADER_CLOSE}", expand_code_tabs(&shown));
    // A wrapped row keeps the space its break fell on at its end; it paints
    // as nothing, so it is dropped here — the rows read the same and the
    // transcript's text stays clean.
    let rows: Vec<String> = wrap_output_hanging(&body, first_width as u16, body_width as u16)
        .into_iter()
        .map(|row| row.trim_end().to_string())
        .collect();
    let rows = if collapsed {
        cap_header_rows(rows, first_width, body_width)
    } else {
        rows
    };
    let last_row = rows.len().saturating_sub(1);
    rows.into_iter()
        .enumerate()
        .map(|(i, row)| {
            let mut spans = if i == 0 {
                vec![
                    bullet(),
                    name(),
                    Span::styled(TOOL_HEADER_OPEN.to_string(), args_style),
                ]
            } else {
                vec![Span::raw(" ".repeat(indent_cols))]
            };
            if row.is_empty() {
                return Line::from(spans);
            }
            if file_link.is_none() {
                spans.push(Span::styled(row, args_style));
                return Line::from(spans);
            }
            // A linked path: its fragments carry the target, while the
            // closing `)` — the last row's final character, appended above —
            // is framing and rides its own plain span.
            let close = i == last_row && row.ends_with(TOOL_HEADER_CLOSE);
            let body = if close {
                row[..row.len() - TOOL_HEADER_CLOSE.len()].to_string()
            } else {
                row
            };
            if !body.is_empty() {
                spans.push(Span::styled(body, path_style));
            }
            if close {
                spans.push(Span::styled(TOOL_HEADER_CLOSE.to_string(), args_style));
            }
            Line::from(spans)
        })
        .collect()
}

/// The collapsed header's cut of a call's `args` — Claude Code's
/// `Bash(…)` rule, ported whole: the first [`TOOL_HEADER_MAX_LINES`] lines,
/// then at most [`TOOL_HEADER_MAX_COLS`] display columns, trimmed at both
/// ends when anything was cut (so the `…` the caller appends never follows a
/// space or a blank line). Returns the text to show and whether it was cut;
/// text within both budgets comes back untouched.
///
/// A budget on the text is what keeps a wide terminal's header predictable:
/// the same command shows the same characters in a 100-column terminal and a
/// 200-column one, and a multi-line script shows its first two statements.
/// A narrower terminal would wrap those columns onto a third row, which
/// [`cap_header_rows`] takes back after the wrap.
pub(super) fn header_cut(args: &str) -> (std::borrow::Cow<'_, str>, bool) {
    let mut kept = args;
    let mut cut = false;
    if let Some((at, _)) = args.match_indices('\n').nth(TOOL_HEADER_MAX_LINES - 1) {
        kept = &args[..at];
        cut = true;
    }
    if cols(kept) > TOOL_HEADER_MAX_COLS {
        let head = truncate_cols(kept, TOOL_HEADER_MAX_COLS);
        return (std::borrow::Cow::Owned(head.trim().to_string()), true);
    }
    if cut {
        (std::borrow::Cow::Borrowed(kept.trim()), true)
    } else {
        (std::borrow::Cow::Borrowed(args), false)
    }
}

/// The collapsed header's row ceiling over `rows`, the wrapped `{args})`
/// body (its first row `first` columns wide, the rest `rest`): at most
/// [`TOOL_HEADER_MAX_ROWS`] rows of arguments, a spilled header's empty first
/// row not counted. A body that runs past them ends on the last kept row,
/// cut back to make room for `…)` and trimmed so the marker sits on its last
/// word; the rows above it are exactly the rows the whole body wrapped to.
/// Rows within the ceiling come back untouched.
///
/// [`header_cut`]'s 160 columns wrap onto a third row on a terminal narrower
/// than about ninety columns (the `● Bash(` lead, the continuation indent and
/// the word wrap's ragged ends all spend columns), and that row held what the
/// cut left of a token — `scripts/parallel_se…)` — in a cell whose output
/// stops at four rows. The whole command is one Ctrl+O away.
fn cap_header_rows(mut rows: Vec<String>, first: usize, rest: usize) -> Vec<String> {
    let keep = TOOL_HEADER_MAX_ROWS;
    if rows.len() <= keep {
        return rows;
    }
    rows.truncate(keep);
    let last = keep - 1;
    let width = if last == 0 { first } else { rest };
    let room = width.saturating_sub(cols(TOOL_HEADER_ELLIPSIS) + cols(TOOL_HEADER_CLOSE));
    let kept = truncate_cols(&rows[last], room);
    rows[last] = format!(
        "{}{TOOL_HEADER_ELLIPSIS}{TOOL_HEADER_CLOSE}",
        kept.trim_end()
    );
    rows
}

/// A `bash` command's `"$(cat <<'EOF'\n{body}\nEOF\n)"` message collapsed into
/// the quoted message itself — `git commit -m "$(cat <<'EOF'\nAdd X\nEOF\n)"`
/// shows as `git commit -m "Add X"` — Claude Code's header rule for the
/// idiom every commit with a body uses: the `cat` scaffolding is how a
/// multi-line string reaches the shell, not what the command does. `None`
/// when the command is not that shape, which leaves it shown verbatim. The
/// shape is Claude Code's own (its regex, ported): the opener must sit on the
/// command's first line, the body runs to the first `EOF` line that is
/// followed by the closing `)"`, and whatever trails the closer must stay on
/// its line — a command that goes on after it is not the idiom. Display
/// only: the record keeps the command byte-exact.
/// The collapsed command header's summary: the first line's **last** `&&`
/// segment — `cd … && PATH=… && cargo build` reads as `cargo build`, which is
/// what the card is about; the setup before it is noise on a one-row scan
/// target. A single command (or a pipeline without `&&`) is shown whole. The
/// full command stays in the record and in Ctrl+O.
fn command_summary(args: &str) -> String {
    let first = args.lines().next().unwrap_or(args).trim();
    first
        .rsplit_once("&&")
        .map_or(first, |(_, rest)| rest.trim())
        .to_string()
}

pub(super) fn collapse_heredoc(cmd: &str) -> Option<String> {
    const OPENER: &str = "$(cat <<'EOF'";
    if !cmd.contains("\"$(cat <<'EOF'") {
        return None;
    }
    let first_line_end = cmd.find('\n')?;
    let first_line = &cmd[..first_line_end];
    let at = first_line.find(OPENER)?;
    // The opener must close its line: the body starts on the next one.
    if at + OPENER.len() != first_line_end {
        return None;
    }
    let head = cmd[..at].strip_suffix('"').unwrap_or(&cmd[..at]);
    let after = &cmd[first_line_end + 1..];
    // The body ends at the first newline followed by an `EOF` line and the
    // `)"` closer (whitespace, newlines included, allowed between them).
    let mut search = 0usize;
    while let Some(rel) = after[search..].find('\n') {
        let nl = search + rel;
        let rest = after[nl + 1..].trim_start();
        if let Some(rest) = rest.strip_prefix("EOF\n")
            && let Some(tail) = rest.trim_start().strip_prefix(")\"")
            && !tail.contains('\n')
        {
            let body = &after[..nl];
            return Some(format!(
                "{} \"{}\"{}",
                head.trim(),
                body.trim(),
                tail.trim()
            ));
        }
        search = nl + 1;
    }
    None
}

/// A dim `⎿` result row — for the `Running…`/`Waiting…`/`(no output)`
/// placeholders and the `+N lines (Ns)` footer (meta, not output).
pub(super) fn result_row(index: usize, text: String) -> Line<'static> {
    gutter_row(index, text, None)
}

/// A `⎿` row for a finished tool's **output** — a dim corner over white content
/// ([`tool_output_color`]), so command/shell output reads like a normal reply.
/// The placeholders keep the dim [`result_row`].
fn output_row(index: usize, text: String) -> Line<'static> {
    gutter_row(index, text, Some(tool_output_color()))
}

/// Is this a model **command tool** (`bash`) — rendered like the `!` shell cell
/// (a multi-line `⎿` peek, its `Exit code: N` frame stripped for display) and
/// **tailed** live while running? Other generic backend tools keep the single
/// collapsed peek line. See [`COMMAND_TOOL_NAMES`] and `docs/ui/tool-streaming.md`.
pub(super) fn is_command_tool(tool: &ToolCall) -> bool {
    !tool.shell && COMMAND_TOOL_NAMES.contains(&tool.name.as_str())
}

/// The live hint that says what Ctrl+B does to this running call: a `bash`
/// launch or a `!` command moves to the background, a call waiting on a
/// session that already runs there — `bashwait`, `bashsend`, the legacy
/// tool — or on an agent — `agentoutput` (`docs/agents/agent-tools.md`) — stops
/// waiting, and `bashkill`, which never answers the key, hints nothing
/// (`docs/tools/background.md`).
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

/// A call's `args` summary as the screen shows it: a file tool's path
/// through the session's [`PathDisplay`] rule (`docs/tools/tools.md` *Path
/// display*), every other tool's — a `bash` command, an agent's prose, an
/// MCP call's JSON — verbatim. The one place that says "a file tool's
/// summary is a path", shared by the cell header, the agent tree's sticky
/// activity row and the Ctrl+O agent cell's nested headers. `name` is the
/// display name (`zeroth_tools::is_file_tool`); a `!` shell cell's
/// empty summary passes through empty.
pub(super) fn shown_args(name: &str, args: &str, paths: &PathDisplay) -> String {
    if zeroth_tools::is_file_tool(name) {
        paths.display(args)
    } else {
        args.to_string()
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

/// The live preview row for a running `!` shell command: `⎿ Running…
/// ({elapsed})`. A shell turn hides the spinner status line entirely (see
/// [`strip_has_status`]), so its running elapsed lives here instead — the
/// boundary-supplied `elapsed`, [`format_elapsed`]-humanized like the status
/// line's timer (`1m 5s`, never a bare `65s`). Only shown live in
/// [`render_live`]; the committed cell renders its output, not `Running…`.
/// See `docs/input/shell-command.md`.
pub(super) fn shell_running_line(elapsed: Duration) -> Line<'static> {
    result_row(
        0,
        format!("{} ({})", tool_running(), format_elapsed(elapsed.as_secs())),
    )
}

/// The output of `tool` split into display lines (a single trailing blank from a
/// final newline dropped, so a hidden-line count is accurate). Tabs are
/// expanded for display ([`expand_code_tabs`]) — a `'\t'` grapheme paints as
/// zero cells (ratatui filters control chars), gluing tab-separated fields
/// together — while the stored output stays byte-exact, like the code-block
/// render path.
pub(super) fn tool_output_lines(tool: &ToolCall) -> Vec<String> {
    split_display_lines(&tool.output)
}

/// Split display `text` into lines: tabs expanded ([`expand_code_tabs`] — a
/// `'\t'` paints as zero cells otherwise), with a single trailing blank from a
/// final newline dropped so a hidden-line count stays accurate.
pub(super) fn split_display_lines(text: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<String> = text
        .split('\n')
        .map(|line| expand_code_tabs(line).into_owned())
        .collect();
    if out.last().is_some_and(String::is_empty) {
        out.pop();
    }
    out
}

/// `output` as the cell **displays** it: the `Exit code: N` frame line is
/// dropped whatever its code — `0`, a failure, `killed by signal` — so the
/// cell reads like the real command output (the mock,
/// `docs/ui/tool-streaming.md`). The exit code is the model's: the raw frame
/// stays in `tool.output` for the context replay (`context::context_messages`,
/// what Ctrl+D shows), and the bullet is what says a call failed. Only fires
/// when the frame is present, so non-`bash` tools and old rollouts are
/// untouched.
pub(super) fn command_display_output(output: &str) -> &str {
    // A session still alive (`docs/tools/interactive-shell.md`): its frame line is
    // the model's; the cell shows the body, and says where the session stands
    // on its own dim row ([`session_state_row`]).
    if let Some((_, body)) = session_frame(output) {
        return body;
    }
    // The frame is `Exit code: {code}\n{body}` (the body may be absent).
    match output.strip_prefix("Exit code: ") {
        Some(rest) => rest.split_once('\n').map_or("", |(_, body)| body),
        None => output,
    }
}

/// The session frame opening a command cell's output — `Running (session
/// …)` or `Stopped (session …)` (`pty::report`) — and the body under it.
/// `None` for every other output: an exited session reports `Exit code: N`
/// like a plain `bash` call.
fn session_frame(output: &str) -> Option<(zeroth_text::pty_frame::Frame<'_>, &str)> {
    let (first, body) = output.split_once('\n').unwrap_or((output, ""));
    zeroth_text::pty_frame::parse_frame(first).map(|frame| (frame, body))
}

/// The dim `⎿ Waiting for input · session {id}` corner closing a resolved
/// command cell whose session is still alive — `Waiting for a password` at a
/// prompt that hides what it reads, or `Stopped · session {id}` for one the
/// call ended (`docs/tools/interactive-shell.md`). A fresh corner, like
/// the classifier's provenance row: it is about the call, not output.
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
/// the `Exit code: N` frame dropped ([`command_display_output`]).
pub(super) fn command_display_lines(tool: &ToolCall) -> Vec<String> {
    split_display_lines(command_display_output(&tool.output))
}

/// The lines a **settled** exec cell shows of its output — the `bash` tool
/// and the `!` shell command, one cell shape (`docs/input/shell-command.md`) — on
/// the inline peek and in the Ctrl+O expansion alike, so the peek's `+N
/// lines` hint counts exactly the rows the expansion adds. Display only, the
/// record byte-exact: the `Exit code: N` frame dropped
/// ([`command_display_output`]; a shell command's output is never framed),
/// each line that is a JSON document reshaped with two-space indentation
/// ([`prettify_json_lines`] — Claude Code's tool result does the same, which
/// is why its `curl` of an API reads `{` / `"batchcomplete": "",` where a
/// compact line read as a wall of braces), tabs expanded, and trailing blank
/// lines dropped (`docs/ui/long-lines.md`) — a formatter's closing newlines are
/// nothing to show and nothing to hide. A generic backend cell whose output
/// is not the numbered file format shares it (the same result surface in
/// Claude Code). The running tail ([`running_command_lines`]) deliberately
/// does not: what is still streaming is shown as it was printed.
pub(super) fn exec_display_lines(tool: &ToolCall) -> Vec<String> {
    let body = if tool.shell {
        tool.output.as_str()
    } else {
        command_display_output(&tool.output)
    };
    let mut lines = split_display_lines(&prettify_json_lines(body));
    while lines.last().is_some_and(|line| is_blank_row(line)) {
        lines.pop();
    }
    lines
}

/// `text` with every line that is a whole JSON document reshaped for display
/// — Claude Code's rule, ported: an output longer than
/// [`TOOL_JSON_PRETTY_MAX_BYTES`] is left alone whole (the bound on what a
/// render may parse), and a line is reshaped only when it **round-trips**
/// ([`pretty_json_line`]). Borrowed back unchanged when nothing qualifies,
/// which is every output that is not JSON.
fn prettify_json_lines(text: &str) -> std::borrow::Cow<'_, str> {
    if text.len() > TOOL_JSON_PRETTY_MAX_BYTES {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut changed = false;
    let lines: Vec<std::borrow::Cow<'_, str>> = text
        .split('\n')
        .map(|line| match pretty_json_line(line) {
            Some(pretty) => {
                changed = true;
                std::borrow::Cow::Owned(pretty)
            }
            None => std::borrow::Cow::Borrowed(line),
        })
        .collect();
    if changed {
        std::borrow::Cow::Owned(lines.join("\n"))
    } else {
        std::borrow::Cow::Borrowed(text)
    }
}

/// One output line as a two-space-indented JSON document, when it is one:
/// it parses as a JSON object or array **and** re-serializes to the same
/// text once whitespace is ignored — Claude Code's guard, so a document the
/// command never printed is never shown: duplicate keys (the last wins in the
/// parse), a number the serializer would spell differently, an escape it
/// would resolve, all stay verbatim. Prose, scalars and partial JSON are
/// `None`. The parse is bounded by the caller's size cap and transient — a
/// render's `Value`, dropped with the rows (`docs/architecture/memory.md`'s rule is about
/// trees built to read a few fields of a body that is kept).
fn pretty_json_line(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if !(trimmed.starts_with('{') || trimmed.starts_with('[')) {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    let compact = serde_json::to_string(&value).ok()?;
    let squash = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    if squash(trimmed) != squash(&compact) {
        return None;
    }
    serde_json::to_string_pretty(&value).ok()
}

/// The clock clause every shape of the running command cell carries —
/// `(22s · wait 1m 50s)`: the command's own `elapsed`
/// ([`format_elapsed`]-humanized, ticking) beside how long its call waits for
/// it (`wait_ms`, [`format_timeout`]-humanized as a whole limit) — a wait, not
/// a deadline: the command goes on as a session when it passes
/// (`docs/tools/bash-tools.md`, `docs/ui/tool-streaming.md` *The clock row is always
/// there*).
fn command_clock_clause(elapsed: Duration, wait_ms: u64) -> String {
    format!(
        "({}{TOOL_CLOCK_SEPARATOR}{}{})",
        format_elapsed(elapsed.as_secs()),
        tool_timeout_label(),
        format_timeout(wait_ms)
    )
}

/// The live preview for a **running** command-style backend tool (`bash`): the
/// coloured `● name(args)` header, a window of [`TOOL_PEEK_ROWS`] display
/// **rows** of its output under the `⎿` gutter — the *tail*, what just
/// streamed, ending at the lowest row **still moving** (`live`'s
/// [`LiveTail::anchor`]): the output's last row for every command whose
/// newest output is at its end, and the bar still redrawing for a program
/// that leaves finished rows below it, pacman's parallel downloads
/// (`docs/ui/tool-streaming.md` *The window follows what is still moving*) —
/// then the **clock row** — `+{hidden} lines ({elapsed} · wait
/// {limit})` when any display rows are fully hidden, above or below the
/// window, the bare `({elapsed} · wait {limit})` when none are, and for a
/// command that has printed nothing yet the clause rides the corner row itself:
/// `⎿ Running… ({elapsed} · wait {limit})`. The clause is on the cell in
/// **every** shape, so a silent `sleep 100` no longer sits on a bare
/// `Running…` for as long as it takes, and the limit is the model's own
/// `wait` read off the call's verbatim arguments
/// ([`bash_wait_ms`](zeroth_tools::bash_wait_ms) — the executor's
/// default-and-clamp rule, so the cell names exactly what the call waits).
/// This is Claude-Code's running-command look (the mock;
/// `docs/ui/tool-streaming.md`) with the wait beside the clock — the asymmetric twin of the finished
/// head peek in [`tool_lines`]. The `elapsed` is boundary-supplied (like the
/// shell running row and the status timer), so this is drawn from
/// [`preview_tool_lines`] where `App` is in hand.
///
/// Long lines **word-wrap, spaces preserved** ([`wrap_output`] — the same
/// wrapper the finished peek and the Ctrl+O view use, so alignment survives
/// and prose breaks at words) instead of clipping at the width; the window is
/// counted in wrapped rows so a single long line tail-follows its own newest
/// rows without growing the strip past its budget. Walking the source lines
/// newest-first wraps only what the window can show — never the whole
/// retained buffer — per animation frame.
///
/// Two clocks ride in: `elapsed` is how long the command has run (the clock
/// row's first number), `pulse` is the frame phase its bullet blinks at.
/// Live-only by construction — only the strip calls this — so the blink is
/// unconditional here (`docs/ui/tool-pulse.md`).
pub(super) fn running_command_lines(
    tool: &ToolCall,
    live: &LiveTail,
    elapsed: Duration,
    pulse: Duration,
    width: u16,
    paths: &PathDisplay,
) -> Vec<Line<'static>> {
    let mut lines = tool_header_lines(tool, width, /*collapsed=*/ true, Some(pulse), paths);
    // The wait the call runs under — a session call's own, not `bash`'s
    // (`docs/tools/bash-tools.md`). A companion's display name lowercases to its
    // wire name; the legacy tool's has an underscore to put back.
    let arguments = tool.arguments.as_deref();
    let wait_ms = match tool.name.as_str() {
        "Bash" => zeroth_tools::bash_wait_ms(arguments),
        // A wait on an agent, not a session (docs/agents/agent-tools.md).
        zeroth_tools::AGENT_OUTPUT_DISPLAY => zeroth_tools::agent_output_wait_ms(arguments),
        zeroth_tools::BASH_SESSION_TOOL_DISPLAY => {
            zeroth_tools::session_wait_ms(zeroth_tools::BASH_SESSION_TOOL_NAME, arguments)
        }
        other => zeroth_tools::session_wait_ms(&other.to_ascii_lowercase(), arguments),
    };
    let clock = command_clock_clause(elapsed, wait_ms);
    let display = command_display_lines(tool);
    if display.is_empty() {
        // Nothing printed yet: the clause rides the `⎿ Running…` row, so a
        // silent command still shows it is alive and how long it may be.
        lines.push(result_row(0, format!("{} {clock}", tool_running())));
        return lines;
    }
    let peek_width = (width as usize)
        .saturating_sub(cols(TOOL_RESULT_PREFIX))
        .max(1);
    let wrap_width = u16::try_from(peek_width).unwrap_or(u16::MAX);
    // The line the window ends at: the lowest row still moving, else the last
    // one. A program redrawing rows above finished ones (pacman's parallel
    // downloads, every bar within the terminal's reach and so live) used to
    // fill the window with the rows that had stopped while the motion sat
    // in the hidden count (docs/ui/tool-streaming.md).
    let anchor = live.anchor(display.len());
    // Display **rows**, counted without being built (`WrapMode::rows`, so
    // the whole retained buffer is cheap to measure every animation frame):
    // counting source lines called a 2 KB line that scrolled past "1 line"
    // (`docs/ui/long-lines.md`).
    let rows_of = |line: &String| WrapMode::Output.rows(line, wrap_width);
    let above: usize = display[..anchor].iter().map(rows_of).sum();
    let total: usize = above + display[anchor..].iter().map(rows_of).sum::<usize>();
    // The window's last row: the anchor line's last row — its newest rows
    // for a line taller than the window, the tail rule for a long newest
    // line — pushed down only as far as it takes for the window to keep
    // its TOOL_PEEK_ROWS when fewer rows sit above the anchor: a window
    // that hid rows it had room for would be folding for nothing.
    let anchor_end = above + rows_of(&display[anchor]) - 1;
    let end = anchor_end
        .max(TOOL_PEEK_ROWS - 1)
        .min(total.saturating_sub(1));
    let start = (end + 1).saturating_sub(TOOL_PEEK_ROWS);
    // Build only the rows the window holds: count past the lines above it,
    // wrap the ones it reaches, stop at its end.
    let mut window: Vec<String> = Vec::with_capacity(TOOL_PEEK_ROWS);
    let mut at = 0usize;
    for line in &display {
        if at > end {
            break;
        }
        let rows = rows_of(line);
        if at + rows > start {
            for (offset, row) in wrap_output(line, wrap_width).into_iter().enumerate() {
                if (start..=end).contains(&(at + offset)) {
                    window.push(row);
                }
            }
        }
        at += rows;
    }
    // Every row the window leaves out — above it, and below it when it
    // ends on a moving line with finished rows after it: what Ctrl+O adds.
    let hidden = total.saturating_sub(window.len());
    let shown = window.len();
    for (i, row) in window.into_iter().enumerate() {
        lines.push(output_row(i, row));
    }
    // The clock row closes the cell whatever is hidden: `+N lines` in front
    // of the clause when rows sit outside the window, the clause alone when
    // the output fits. A continuation row (index ≥ 1) so it indents under
    // the content column; it is meta, so it stays the dim `result_row`.
    let footer = if hidden > 0 {
        tool_more_lines_clock(hidden, &clock)
    } else {
        clock
    };
    lines.push(result_row(shown, footer));
    lines
}

/// The auto mode classifier's provenance row (`docs/state/permissions.md`): a
/// fresh dim `⎿ Allowed by auto mode classifier` corner appended under a
/// **resolved** cell that carries the note — the reference transcript's last
/// line. A waiting/running cell keeps its live look (the note is recorded
/// the moment the call starts, but only a finished command shows it).
fn approval_note_row(tool: &ToolCall) -> Option<Line<'static>> {
    if matches!(tool.status, ToolStatus::Waiting | ToolStatus::Running) {
        return None;
    }
    tool.approval_note
        .as_ref()
        .map(|note| result_row(0, note.clone()))
}

/// Build the styled lines for one tool call as shown **inline**.
///
/// A `!` shell command is **headerless** — its `Role::Shell` header (`! pwd`)
/// sits flush above (docs/input/shell-command.md) — and shows its **whole** output
/// as a `⎿` block (each line aligned under the corner, word-wrapped), never
/// folded: the user ran it to read the output, so nothing waits behind a
/// hint, and the dim `…` marker closes a cell the in-memory cap cut. A
/// backend tool keeps its coloured `● name(args)` header over a **folded**
/// peek — `TOOL_FOLD_ROWS` display rows, then `… +N lines (ctrl+o to
/// expand)` when more is hidden (Claude-Code's exec cell) — with the full
/// output only in the separate tool-output view.
///
/// A **running** bullet renders at rest (the flat grey) — this is the renderer
/// that feeds scrollback commits and the frozen transcript, where a colour
/// lasts forever, so it must never capture a frame of the pulse.
/// `live_tool_lines` is the animated one. See `docs/ui/tool-pulse.md`.
#[must_use]
pub fn tool_lines(tool: &ToolCall, width: u16, paths: &PathDisplay) -> Vec<Line<'static>> {
    tool_cell_lines(tool, width, None, paths)
}

/// [`tool_lines`] for the **live region**: identical, except a running bullet
/// blinks at the frame `pulse` ([`bullet_span`]). Only the live strip
/// calls this — its rows are redrawn every animation frame and never committed,
/// so a hidden frame can't be frozen into scrollback. See
/// `docs/ui/tool-pulse.md`.
#[must_use]
pub(super) fn live_tool_lines(
    tool: &ToolCall,
    width: u16,
    pulse: Duration,
    paths: &PathDisplay,
) -> Vec<Line<'static>> {
    tool_cell_lines(tool, width, Some(pulse), paths)
}

/// The shared body of [`tool_lines`] / [`live_tool_lines`] — `pulse` is `Some`
/// only on a live frame.
fn tool_cell_lines(
    tool: &ToolCall,
    width: u16,
    pulse: Option<Duration>,
    paths: &PathDisplay,
) -> Vec<Line<'static>> {
    let mut lines = tool_cell_body(tool, width, pulse, paths);
    lines.extend(command_receipt_lines(tool, width));
    lines.extend(session_state_row(tool));
    lines.extend(approval_note_row(tool));
    // A running or failed call wears the card ground in its collapsed form
    // too: the state is the one thing a reader scans for, and a tinted block
    // reads across the gutter without adding a row (`docs/ui/tool-streaming.md`).
    if let Some(bg) = live_tool_card_bg(tool) {
        apply_tool_card_bg(&mut lines, bg);
    }
    lines
}

/// The card ground a **live** (collapsed) call wears: the neutral tool ground
/// while it runs, the removed-row red tint when it failed, none when it is
/// settled successfully or still waiting. Expanded cells always take the
/// ground ([`apply_tool_card_bg`] in [`tool_full_lines`]).
fn live_tool_card_bg(tool: &ToolCall) -> Option<Color> {
    match tool.status {
        ToolStatus::Running => Some(tool_bg_color()),
        ToolStatus::Failed => Some(tool_diff_del_bg()),
        _ => None,
    }
}

/// Recorded execution facts, never inferred from a command or its output.
/// Live, background, local shell and interactive-session cells keep their own
/// state rows. The record and model-facing output are never changed.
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

/// Whether a command output row carries a high-signal error cue worth
/// surfacing in a folded failure peek.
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

/// A resolved `AskUserQuestion` cell (`docs/tools/ask.md`): the output's first line
/// **is** the headline (`User answered Zeroth's questions:` /
/// `User declined…` / `User wants to chat…` / `User did not answer within
/// 10m`), promoted to the `●` header — green or red by outcome — with the
/// `· Q → A` rows in the `⎿` gutter.
/// `None` while the call runs (the generic header stands) or for any other
/// tool, so the ordinary branches are untouched. `cap` bounds the gutter rows
/// (the inline peek); `None` renders them all (the Ctrl+O transcript).
fn ask_cell_lines(
    tool: &ToolCall,
    width: u16,
    pulse: Option<Duration>,
    cap: bool,
) -> Option<Vec<Line<'static>>> {
    if tool.name != zeroth_tools::ASK_TOOL_DISPLAY
        || matches!(tool.status, ToolStatus::Waiting | ToolStatus::Running)
    {
        return None;
    }
    let out_lines = tool_output_lines(tool);
    let (headline, rest) = out_lines.split_first()?;
    let head_room = (width as usize).saturating_sub(cols(TOOL_BULLET)).max(1);
    let mut lines = vec![Line::from(vec![
        bullet_span(
            tool_status_color(tool.status),
            running_blink(tool.status, pulse),
            tool_bullet(tool.status),
        ),
        Span::styled(
            truncate_cols(headline, head_room).to_string(),
            Style::new()
                .fg(tool_name_color())
                .add_modifier(Modifier::BOLD),
        ),
    ])];
    let peek_width = (width as usize)
        .saturating_sub(cols(TOOL_RESULT_PREFIX))
        .max(1);
    if rest.is_empty() {
        return Some(lines);
    }
    if cap {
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
/// history no longer *ends* at a cell and [`tool_commit_lines`] — built for
/// the one call that just resolved — would find nothing to commit.
///
/// Each record commits exactly as its own resolution would have, through
/// [`tool_commit_lines`] on the history up to it, and a blank row
/// separates the cells — the rows a rebuild paints from the same history
/// ([`conversation_lines`]). Nothing is left in the queue to hold for, so
/// nothing is held back. Empty when `count` is zero.
#[must_use]
pub fn resolved_tools_commit_lines(
    history: &[HistoryItem],
    count: usize,
    width: u16,
    paths: &PathDisplay,
) -> Vec<Line<'static>> {
    let mut ends: Vec<usize> = history
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, item)| matches!(item, HistoryItem::Tool(_)))
        .map(|(index, _)| index + 1)
        .take(count)
        .collect();
    ends.reverse();
    let mut lines = Vec::new();
    for end in ends {
        let Some(cell) = tool_commit_lines(&history[..end], &VecDeque::new(), width, paths) else {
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
    tool: &ToolCall,
    width: u16,
    pulse: Option<Duration>,
    paths: &PathDisplay,
) -> Vec<Line<'static>> {
    if let Some(lines) = super::search::search_lines(tool, width, paths, false, pulse) {
        return lines;
    }
    // A `web_fetch` cell names the visit in one line — the boundary paragraph
    // that opens its output stays in Ctrl+O (`docs/tools/web-search.md`
    // *Rendering*).
    if let Some(mut lines) = super::web_fetch::cell_lines(tool, width, pulse) {
        lines.extend(command_receipt_lines(tool, width));
        return lines;
    }
    // The resolved ask cell replaces the whole header with its outcome
    // headline (`docs/tools/ask.md`).
    if let Some(lines) = ask_cell_lines(tool, width, pulse, /*cap=*/ true) {
        return lines;
    }
    let peek_width = (width as usize)
        .saturating_sub(cols(TOOL_RESULT_PREFIX))
        .max(1);
    let out_lines = tool_output_lines(tool);

    // A call resolved by moving to the background shows the fixed
    // `⎿ Running in the background (↓ to manage)` row — its stored output is
    // the model-facing launch text, never displayed (docs/tools/background.md). A
    // `!` shell cell stays headerless like its other states.
    if tool.status == ToolStatus::Backgrounded {
        let row = result_row(0, tool_backgrounded().to_string());
        if tool.shell {
            return vec![row];
        }
        let mut lines = tool_header_lines(tool, width, /*collapsed=*/ true, pulse, paths);
        lines.push(row);
        return lines;
    }

    if tool.shell {
        // The `!` shell cell never folds (docs/input/shell-command.md): the user
        // ran the command to read its output, so every display line shows
        // inline — the rows the Ctrl+O view paints, blanks kept — and the
        // dim `…` marker closes a cell the in-memory cap cut, since the
        // `… +N lines` hint that used to say more followed is gone. The
        // running/empty single-row states stay.
        let display = exec_display_lines(tool);
        let mut lines = match tool.status {
            // A shell command is never batched, so it is never `Waiting`; the
            // arm is here only to keep the match total and correct if it ever is.
            ToolStatus::Waiting => return vec![result_row(0, tool_waiting().to_string())],
            ToolStatus::Running => return vec![result_row(0, tool_running().to_string())],
            _ if display.is_empty() => vec![result_row(0, tool_no_output().to_string())],
            _ => result_full_block(&display, peek_width),
        };
        if tool.truncated {
            lines.push(result_row(lines.len(), TOOL_TRUNCATED_MARKER.to_string()));
        }
        return lines;
    }

    // A `write`/`edit` cell in the numbered `llm::tools` format renders
    // codex-style — numbers, hunk gaps, tints, syntax colour
    // ([`file_cell_lines`]); output that doesn't parse (old sessions, error
    // bodies) falls through to the legacy first-char colouring below.
    if let Some(body) = file_cell_lines(tool, width, true) {
        let mut lines = tool_header_lines(tool, width, /*collapsed=*/ true, pulse, paths);
        lines.extend(body);
        return lines;
    }

    // An `edit`/`write` diff tool: coloured header + a multi-line `⎿` peek whose
    // `+`/`-` rows are diff-coloured (the codex trick shows inline, not just in
    // the Ctrl+O view). Other backend tools keep the single collapsed peek line.
    if is_diff_tool(tool) && tool.status != ToolStatus::Running && !out_lines.is_empty() {
        let mut lines = tool_header_lines(tool, width, /*collapsed=*/ true, pulse, paths);
        // Wrap verbatim (a diff body is code, never reflowed at spaces) and
        // colour every wrapped row by the SOURCE line's `+`/`-` marker, so a
        // continuation row keeps its tint — the Ctrl+O view colours the same
        // way (docs/tools/tools.md).
        lines.extend(result_peek_block(
            &out_lines,
            peek_width,
            WrapMode::Verbatim,
            BlankPolicy::Keep,
            |i, text, src| gutter_row(i, text, diff_line_color(src)),
        ));
        return lines;
    }

    // A backend **command tool** (`bash`): coloured header (wrapped when long)
    // over a multi-line `⎿` peek — the *head*, folded at TOOL_FOLD_ROWS display
    // rows behind `… +N lines (ctrl+o to expand)`, like the `!` shell cell
    // (the mock's finished state). The `Exit code: N` frame is stripped and a
    // JSON line reshaped for display (`exec_display_lines`,
    // docs/ui/tool-streaming.md); no output yet → the `⎿ Running…`/`Waiting…` row.
    // The running *tail* (last lines + elapsed) is a separate live-only render
    // (`running_command_lines`), used by the preview.
    if is_command_tool(tool) {
        let display = exec_display_lines(tool);
        let peek = match tool.status {
            ToolStatus::Waiting => vec![result_row(0, tool_waiting().to_string())],
            _ if display.is_empty() => vec![result_row(
                0,
                if tool.status == ToolStatus::Running {
                    tool_running().to_string()
                } else {
                    tool_no_output().to_string()
                },
            )],
            ToolStatus::Failed if session_frame(&tool.output).is_none() => {
                failed_command_peek(&display, peek_width)
            }
            _ => result_peek_block(
                &display,
                peek_width,
                WrapMode::Output,
                BlankPolicy::FirstBlock,
                |i, text, _| output_row(i, text),
            ),
        };
        let mut lines = tool_header_lines(tool, width, /*collapsed=*/ true, pulse, paths);
        lines.extend(peek);
        return lines;
    }

    // Any other backend tool (a `read`/`write`/`edit` cell whose output didn't
    // parse as the numbered/diff format — an image read's fact line, a
    // placeholder, an error body — or an unknown tool): coloured header
    // (wrapped when long) + the same folded peek the exec cells show — white
    // output content, dim placeholder — the rest behind the `… +N lines`
    // hint, so it word-wraps to the width and hides its remainder behind an
    // honest row count (`docs/ui/long-lines.md`).
    let mut lines = tool_header_lines(tool, width, /*collapsed=*/ true, pulse, paths);
    let display = exec_display_lines(tool);
    match tool.status {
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

/// How a peek block treats a **blank** source line — a row with nothing on it
/// but spaces (`docs/ui/long-lines.md`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum BlankPolicy {
    /// Every line as it comes. A diff body's spacing is content, and an ask
    /// cell's `· Q → A` rows have no blanks to skip.
    Keep,
    /// Command output: the peek is the output's **first block** — any leading
    /// blank lines are skipped, and the first blank line after them closes it.
    /// A four-row cell cannot afford to spend rows on nothing, and a peek that
    /// hopped the gap would read as one run of lines that isn't one.
    FirstBlock,
}

impl BlankPolicy {
    /// The slice of `out_lines` this policy shows. [`Self::Keep`] is the whole
    /// slice — and so is [`Self::FirstBlock`] over an output with no non-blank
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
/// `peek_width` ([`WrapMode::Output`] — word boundaries, spaces preserved,
/// the Ctrl+O view's wrapper), the first row under the `⎿` corner and every
/// later one aligned beneath it ([`output_row`]). The `!` shell cell's block
/// (`docs/input/shell-command.md`): the same rows [`tool_full_body`] paints for the
/// transcript, so the inline cell and Ctrl+O agree row for row.
pub(super) fn result_full_block(out_lines: &[String], peek_width: usize) -> Vec<Line<'static>> {
    let wrap_width = u16::try_from(peek_width).unwrap_or(u16::MAX);
    out_lines
        .iter()
        .flat_map(|line| wrap_output(line, wrap_width))
        .enumerate()
        .map(|(i, text)| output_row(i, text))
        .collect()
}

/// The head peek of `out_lines`, folded Claude Code's way: its first
/// [`TOOL_FOLD_ROWS`] display **rows** — each line wrapped to `peek_width`
/// with `mode` ([`WrapMode::Output`] for command/shell output: word
/// boundaries, spaces preserved, like the Ctrl+O view; [`WrapMode::Verbatim`]
/// for diff bodies — code, hard-break, never reflowed at spaces) — then the
/// `… +N lines (ctrl+o to expand)` hint, built with `row` (which also
/// receives the **source** line, so a diff cell can colour a wrapped
/// continuation by the source's `+`/`-` marker). An output of exactly
/// `TOOL_FOLD_ROWS + 1` rows is shown **whole**: a hint hiding one row would
/// cost the very row it hides, so the block is at most [`TOOL_PEEK_ROWS`]
/// rows either way, hint included (`docs/ui/long-lines.md`).
///
/// `blanks` picks the window the fold is then spent inside
/// ([`BlankPolicy`]): command output shows its **first block**, so a leading
/// `\n` never costs the cell its first row and a blank line closes the peek
/// rather than being painted as one; everything else keeps every line.
///
/// The hint counts **display rows** not shown — the rows pressing Ctrl+O
/// actually adds, counted with the same `mode` the expansion wraps with —
/// instead of source lines, which is how 1.8 KB of hidden JSON used to
/// report itself as `+1 lines`. That count stays exact under a window: the
/// blanks skipped above the block and the one that closed it are rows the
/// expansion adds, so they are counted like any other hidden row. Counting
/// allocates nothing ([`WrapMode::rows`]), so this stays cheap even on a
/// 64 KiB output.
fn result_peek_block(
    out_lines: &[String],
    peek_width: usize,
    mode: WrapMode,
    blanks: BlankPolicy,
    row: impl Fn(usize, String, &str) -> Line<'static>,
) -> Vec<Line<'static>> {
    let wrap_width = u16::try_from(peek_width).unwrap_or(u16::MAX);
    let rows_of = |lines: &[String]| {
        lines
            .iter()
            .map(|line| mode.rows(line, wrap_width))
            .sum::<usize>()
    };
    let mut lines: Vec<Line> = Vec::new();
    let push_rows = |lines: &mut Vec<Line>, line: &str, take: usize| {
        for text in mode.wrap(line, wrap_width).into_iter().take(take) {
            // The very first display row of the block gets the `⎿` corner
            // ([`gutter_row`]'s index 0); every later row — a wrapped
            // continuation or the next source line — indents under the content
            // column, exactly like the uncapped Ctrl+O block.
            let at = lines.len();
            lines.push(row(at, text, line));
        }
    };
    // Nothing to fold: at most one row past the fold, and a hint would cost
    // exactly that row — so every row shows, blank lines included.
    if rows_of(out_lines) <= TOOL_FOLD_ROWS + 1 {
        for line in out_lines {
            push_rows(&mut lines, line, usize::MAX);
        }
        return lines;
    }
    let window = blanks.window(out_lines);
    let block = &out_lines[window.clone()];
    // Everything outside the window is hidden whole: the blanks skipped above
    // the block, and the blank that closed it with all that follows.
    let mut hidden = rows_of(&out_lines[..window.start]) + rows_of(&out_lines[window.end..]);
    for (i, line) in block.iter().enumerate() {
        let room = TOOL_FOLD_ROWS.saturating_sub(lines.len());
        if room == 0 {
            // Past the fold: every remaining line is hidden whole.
            hidden += rows_of(&block[i..]);
            break;
        }
        let rows = mode.rows(line, wrap_width);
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
/// The expanded counterpart of [`tool_lines`]. The output renders as a `⎿`
/// gutter block — each row aligned under the corner ([`result_row`]), the same
/// gutter as the inline peek and a shell cell — uncapped. A `!` shell command
/// stays **headerless** (the `! pwd` dark header is the `Role::Shell` message
/// above it); a backend tool keeps its coloured `● name(args)` header over the
/// gutter. An over-cap shell output ([`ToolCall::truncated`]) appends a dim
/// [`TOOL_TRUNCATED_MARKER`] line to show the rest was dropped.
pub(super) fn tool_full_lines(
    tool: &ToolCall,
    width: u16,
    paths: &PathDisplay,
) -> Vec<Line<'static>> {
    let mut lines = tool_full_body(tool, width, paths);
    lines.extend(command_receipt_lines(tool, width));
    lines.extend(session_state_row(tool));
    // The classifier's provenance row closes the expanded cell too
    // (docs/state/permissions.md).
    lines.extend(approval_note_row(tool));
    // The expanded cell is always a card; a failure wears the removed-row
    // red tint so the block itself says the call failed.
    let bg = if tool.status == ToolStatus::Failed {
        tool_diff_del_bg()
    } else {
        tool_bg_color()
    };
    apply_tool_card_bg(&mut lines, bg);
    lines
}

/// 这张卡自己的底色：第一处非空 span 携带的、属于已知卡片 ground 的颜色。
/// 没有底色的 cells（普通命令输出）返回 `None`——它们本来就该是裸行，不该被
/// 硬套一层卡片色。diff 行只给改动行上色，这里把整张卡补齐成矩形
/// （`docs/ui/redesign.md` §1.3.3）。
pub(super) fn card_ground(lines: &[Line<'static>]) -> Option<Color> {
    let grounds = [tool_bg_color(), tool_diff_add_bg(), tool_diff_del_bg()];
    lines
        .iter()
        .flat_map(|line| line.spans.iter())
        .filter(|span| !span.content.trim().is_empty())
        .filter_map(|span| span.style.bg)
        .find(|bg| grounds.contains(bg))
}

/// Apply `bg` as a full-row box background on every line of a tool card,
/// while preserving any span-level explicit background (such as inline diff
/// highlights). Setting `line.style.bg` makes `Paragraph` fill the entire box
/// width instead of leaving gaps past the last character of short/empty rows.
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
fn tool_full_body(tool: &ToolCall, width: u16, paths: &PathDisplay) -> Vec<Line<'static>> {
    if let Some(lines) = super::search::search_lines(tool, width, paths, true, None) {
        return lines;
    }
    // At rest: the transcript is a pager over a cached, incrementally-built
    // row list (`docs/ui/tool-view-performance.md`) whose refresh short-circuits
    // on a signature that has no clock in it. Animating here would either not
    // move or cost a full-tail re-render every 32 ms, for a bullet nobody is
    // watching blink. See `docs/ui/tool-pulse.md`.
    let pulse: Option<Duration> = None;
    // A `web_fetch` keeps its folded cell's summary as the transcript's first
    // row, then the boundary and the whole page the cell hid.
    if super::web_fetch::applies(tool) {
        return super::web_fetch::full_lines(tool, width, pulse);
    }
    // The resolved ask cell keeps its headline header in the transcript too,
    // with the answer rows uncapped (`docs/tools/ask.md`).
    if let Some(lines) = ask_cell_lines(tool, width, pulse, /*cap=*/ false) {
        return lines;
    }
    // A backgrounded call shows its fixed row in the transcript too — the
    // live output belongs to the ↓ manager, and the final output arrives as
    // the completion notice (docs/tools/background.md).
    if tool.status == ToolStatus::Backgrounded {
        let row = result_row(0, tool_backgrounded().to_string());
        if tool.shell {
            return vec![row];
        }
        let mut lines = tool_header_lines(tool, width, /*collapsed=*/ false, pulse, paths);
        lines.push(row);
        return lines;
    }
    // A numbered `write`/`edit` cell renders wholesale (numbers, tints,
    // syntax colour — [`file_cell_lines`], uncapped here); everything else
    // goes through the plain row pipeline below.
    if let Some(body) = file_cell_lines(tool, width, false) {
        // The Ctrl+O transcript view never truncates the header (`None`).
        let mut lines = tool_header_lines(tool, width, /*collapsed=*/ false, pulse, paths);
        lines.extend(body);
        if tool.truncated {
            lines.push(gutter_row(1, TOOL_TRUNCATED_MARKER.to_string(), None));
        }
        return lines;
    }
    // The body hangs under the `⎿` gutter, so it wraps to the width left of it
    // (like [`result_row`]'s continuation indent) — for a backend tool too, so
    // its expanded output aligns under the corner just like its inline peek.
    let body_width = width.saturating_sub(cols(TOOL_RESULT_PREFIX) as u16).max(1);
    // Each body row carries its content colour (`None` → dim). For an
    // `edit`/`write` diff cell the colour comes from the **source** line, then
    // the line is wrapped — so a long `+`/`-` line's continuation rows keep the
    // added/removed colour instead of being mis-coloured by their own
    // (marker-less) first char. Every other tool's output is dim.
    let mut rows: Vec<(String, Option<Color>)> = match (tool.status, tool.output.is_empty()) {
        (ToolStatus::Waiting, _) => vec![(tool_waiting().to_string(), None)],
        (ToolStatus::Running, true) => vec![(tool_running().to_string(), None)],
        (_, true) => vec![(tool_no_output().to_string(), None)],
        _ if is_diff_tool(tool) => tool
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
        // output that is blank lines only reads `(no output)` on both.
        _ => {
            let display = exec_display_lines(tool);
            if display.is_empty() {
                vec![(tool_no_output().to_string(), None)]
            } else if looks_like_pretty_json(&display, tool.output.len()) {
                let mut lines = highlighted_json_rows(&display, body_width, tool.truncated);
                if tool.shell {
                    return lines;
                }
                let mut out =
                    tool_header_lines(tool, width, /*collapsed=*/ false, pulse, paths);
                out.append(&mut lines);
                return out;
            } else {
                display
                    .iter()
                    .flat_map(|line| wrap_output(line, body_width))
                    .map(|line| (line, Some(tool_output_color())))
                    .collect()
            }
        }
    };
    // The output was cut at the in-memory cap — mark the end so the user knows
    // more was dropped (it is not recoverable; nothing to expand to). Only the
    // `!` shell runner caps, so a backend tool never sets this.
    if tool.truncated {
        rows.push((TOOL_TRUNCATED_MARKER.to_string(), None));
    }
    let result = rows
        .into_iter()
        .enumerate()
        .map(|(i, (text, color))| gutter_row(i, text, color));
    // A `!` shell command is headerless (its `Role::Shell` header sits above);
    // a backend tool keeps its coloured `● name(args)` header (wrapped when long)
    // over the gutter.
    if tool.shell {
        result.collect()
    } else {
        // The Ctrl+O transcript view shows the whole command (`None`).
        let mut lines = tool_header_lines(tool, width, /*collapsed=*/ false, pulse, paths);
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

/// Render pretty-printed JSON lines with `syntect` highlighting wrapped to `body_width`.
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

/// Wrap styled segments across `width` columns while preserving leading indentation verbatim.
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
