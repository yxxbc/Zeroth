//! The inline tool-permission prompt — a modal that owns the whole live region
//! while a `write`, `edit` or `bash` call is waiting for an answer.
//! See `docs/state/permissions.md`.
//!
//! A single builder ([`permission_lines`]) emits every row; the renderer paints
//! those rows and [`permission_height`](super::layout::permission_height)
//! reserves exactly as many, so the two cannot disagree.

use zeroth_model::permission::{
    PermissionKind, PermissionRequest, command_scope, hints, options, question, title,
};

use super::agent::live_agent_group_lines;
use super::file_cell::numbered_body_lines;
use super::theme::*;
use super::wrap::{cols, truncate_cols, wrap_output};
use super::*;

/// A horizontal band of `glyph` spanning the full width, in `color`.
fn divider(width: u16, glyph: &str, color: Color) -> Line<'static> {
    Line::from(Span::styled(
        glyph.repeat(width as usize),
        Style::new().fg(color),
    ))
}

/// The solid rule framing the whole prompt.
fn frame_rule(width: u16) -> Line<'static> {
    divider(width, PERMISSION_RULE, border_color())
}

/// The dashed rule that brackets a file change's numbered contents.
fn body_rule(width: u16) -> Line<'static> {
    divider(width, PERMISSION_BODY_RULE, permission_body_rule_color())
}

/// A single inset row showing `text` in `color`, clipped to fit.
fn text_row(text: &str, color: Color, width: u16) -> Line<'static> {
    let room = width.saturating_sub(cols(PERMISSION_INDENT) as u16).max(1);
    Line::from(vec![
        Span::raw(PERMISSION_INDENT),
        Span::styled(truncate_cols(text, room as usize), Style::new().fg(color)),
    ])
}

/// The prompt heading: the coloured action name, followed by a dim
/// ` · from the {type} agent` note when a subagent filed the request.
fn title_row(request: &PermissionRequest, width: u16) -> Line<'static> {
    let label = title(request.kind);
    let mut spans = vec![
        Span::raw(PERMISSION_INDENT),
        Span::styled(
            label.to_string(),
            Style::new()
                .fg(permission_title_color())
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if let Some(agent) = &request.agent {
        let clause = permission_agent_clause(agent);
        let room = (width as usize)
            .saturating_sub(cols(PERMISSION_INDENT) + cols(label))
            .max(1);
        spans.push(Span::styled(
            truncate_cols(&clause, room),
            Style::new().fg(permission_agent_color()),
        ));
    }
    Line::from(spans)
}

/// Word-wrap an option label to `room` columns and clamp it to
/// `PERMISSION_OPTION_MAX_ROWS`. A label huge enough to blow past the cap (a
/// kilobytes-long exact command) ends in `…`: the region is clamped to the
/// terminal and painted top-down, so an unbounded wrap would shove the later
/// options and the hints off the bottom of the screen.
fn wrapped_label(label: &str, room: usize) -> Vec<String> {
    let mut rows = wrap_output(label, room as u16);
    if rows.is_empty() {
        rows.push(String::new());
    }
    if rows.len() > PERMISSION_OPTION_MAX_ROWS {
        rows.truncate(PERMISSION_OPTION_MAX_ROWS);
        let last = rows.last_mut().expect("the cap is nonzero");
        *last = format!("{}…", truncate_cols(last, room.saturating_sub(1)));
    }
    rows
}

/// The rows for one option: a highlighted option paints the marker, number and
/// text in the accent colour, others stay plain. The label wraps instead of
/// being cut with `…`, because the label can be the entire exact command being
/// approved; continuation rows line up past the marker and number, and only
/// the first row carries `❯`.
fn option_rows(index: usize, label: &str, selected: bool, width: u16) -> Vec<Line<'static>> {
    let number = format!("{}. ", index + 1);
    let marker_cols = cols(PERMISSION_MARKER);
    let room = (width as usize)
        .saturating_sub(cols(PERMISSION_INDENT) + marker_cols + cols(&number))
        .max(1);
    let style = if selected {
        Style::new().fg(permission_selected_color())
    } else {
        Style::default()
    };
    let marker = if selected {
        PERMISSION_MARKER.to_string()
    } else {
        " ".repeat(marker_cols)
    };
    let hanging = " ".repeat(marker_cols + cols(&number));
    wrapped_label(label, room)
        .into_iter()
        .enumerate()
        .map(|(row, text)| {
            let lead = if row == 0 {
                format!("{marker}{number}")
            } else {
                hanging.clone()
            };
            Line::from(vec![
                Span::raw(PERMISSION_INDENT),
                Span::styled(lead, style),
                Span::styled(text, style),
            ])
        })
        .collect()
}

/// Height of every option at `width`, in order — the map
/// [`cursor_position`](super::layout::cursor_position) shares, so the row the
/// cursor rests on always matches the `❯` the painter drew. Colour selection
/// never changes a height. `project` supplies the directory shown in an MCP
/// rule ([`options`]).
pub(super) fn option_heights(
    request: &PermissionRequest,
    project: Option<&str>,
    width: u16,
) -> Vec<usize> {
    let labels = options(request, project);
    labels
        .iter()
        .enumerate()
        .map(|(index, label)| option_rows(index, label, false, width).len())
        .collect()
}

/// The key-hint line below the options: each `{key}{label}` pair, separated by
/// ` · `, with the keys in the accent colour.
fn hint_row(pairs: &[(&str, &str)]) -> Line<'static> {
    let mut spans = vec![Span::raw(PERMISSION_INDENT)];
    for (position, (key, label)) in pairs.iter().enumerate() {
        if position != 0 {
            spans.push(Span::styled(
                PERMISSION_HINT_SEPARATOR,
                Style::new().fg(permission_hint_text_color()),
            ));
        }
        spans.push(Span::styled(
            (*key).to_owned(),
            Style::new().fg(permission_hint_key_color()),
        ));
        spans.push(Span::styled(
            (*label).to_owned(),
            Style::new().fg(permission_hint_text_color()),
        ));
    }
    Line::from(spans)
}

/// Columns available to the Tab-amend field: the region minus the inset and
/// the `❯ ` prompt. Shared with [`cursor_position`](super::layout::cursor_position).
pub(super) fn amend_field_width(width: u16) -> u16 {
    let chrome = (cols(PERMISSION_INDENT) + cols(PERMISSION_MARKER)) as u16;
    super::layout::text_field_width(width.saturating_sub(chrome))
}

/// The amend field Tab swaps in for the options: the composer's wrapped rows
/// behind a cyan `❯ ` prompt, with continuations aligned under it.
fn amend_rows(input: &TextArea, width: u16) -> Vec<Line<'static>> {
    let field = amend_field_width(width);
    input
        .display_rows(field)
        .into_iter()
        .enumerate()
        .map(|(row, text)| {
            let prompt = if row == 0 {
                PERMISSION_MARKER.to_string()
            } else {
                " ".repeat(cols(PERMISSION_MARKER))
            };
            Line::from(vec![
                Span::raw(PERMISSION_INDENT),
                Span::styled(prompt, Style::new().fg(permission_selected_color())),
                Span::raw(text),
            ])
        })
        .collect()
}

/// Turn `(text, colour)` pairs into inset, coloured rows.
fn styled_rows(source: Vec<(String, Color)>, indent: &'static str) -> Vec<Line<'static>> {
    source
        .into_iter()
        .map(|(text, color)| {
            Line::from(vec![
                Span::raw(indent),
                Span::styled(text, Style::new().fg(color)),
            ])
        })
        .collect()
}

/// Take as many leading body rows as `budget` allows (at least one), returning
/// them with the count that was dropped.
fn take_body(source: Vec<(String, Color)>, budget: usize) -> (Vec<Line<'static>>, usize) {
    let hidden = source.len().saturating_sub(budget.max(1));
    let shown = source.len() - hidden;
    let taken = source.into_iter().take(shown).collect();
    (styled_rows(taken, PERMISSION_COMMAND_INDENT), hidden)
}

/// The `bash` prompt's body: the wrapped command followed by the model's own
/// description, both extra-indented.
fn command_rows(
    request: &PermissionRequest,
    width: u16,
    budget: usize,
) -> (Vec<Line<'static>>, usize) {
    let room = width
        .saturating_sub(cols(PERMISSION_COMMAND_INDENT) as u16)
        .max(1);
    let mut source: Vec<(String, Color)> = wrap_output(&request.target, room)
        .into_iter()
        .map(|row| (row, permission_target_color()))
        .collect();
    source.extend(detail_rows(request, room));
    take_body(source, budget)
}

/// A session-input prompt's body (`docs/tools/interactive-shell.md`), shaped
/// like the `bash` body because it answers the same question — *what is about
/// to run?* The text that will be typed sits on one line as the cell shows it
/// (`print(2 + 2)⏎`), with a dim row beneath saying where it goes: `into
/// {command} · session {id}`.
fn session_rows(
    request: &PermissionRequest,
    width: u16,
    budget: usize,
) -> (Vec<Line<'static>>, usize) {
    let room = width
        .saturating_sub(cols(PERMISSION_COMMAND_INDENT) as u16)
        .max(1);
    let mut source: Vec<(String, Color)> = wrap_output(&request.body, room)
        .into_iter()
        .map(|row| (row, permission_target_color()))
        .collect();
    let program = request
        .detail
        .as_deref()
        .map(str::trim)
        .filter(|detail| !detail.is_empty());
    let destination = match program {
        Some(program) => permission_into_program(program, &request.target),
        None => permission_into_session(&request.target),
    };
    source.extend(
        wrap_output(&destination, room)
            .into_iter()
            .map(|row| (row, permission_detail_color())),
    );
    take_body(source, budget)
}

/// The dim description line under a `bash` command or an MCP call, wrapped to
/// `room` columns; empty when the request has none.
fn detail_rows(request: &PermissionRequest, room: u16) -> Vec<(String, Color)> {
    let Some(detail) = request.detail.as_deref().map(str::trim) else {
        return Vec::new();
    };
    if detail.is_empty() {
        return Vec::new();
    }
    wrap_output(detail, room)
        .into_iter()
        .map(|row| (row, permission_detail_color()))
        .collect()
}

/// The context cells above the prompt, as chunks in priority order: the round's
/// live agent group (when a subagent asked), then one chunk per queued call —
/// the asked-about call first, its batch siblings behind it. [`context_lines`]
/// joins them with blank rows and caps the tail.
///
/// **In an agent session view the screen is a different conversation**, so the
/// chunks come from that agent's own queue via [`queue_chunks`] — its `●
/// Bash(ls -la)` over `⎿ Waiting…`, every parallel sibling behind it, exactly
/// as the main view pictures the main turn's batch. The lead's `●
/// Agent({description})` cell and the main turn's queue belong to the screen
/// the user is *not* looking at; painting them here caused the bug where a
/// subagent's TUI showed the lead's Agent cell
/// (`docs/agents/agent-view-streaming.md`).
fn context_chunks(app: &App, width: u16) -> Vec<Vec<Line<'static>>> {
    let asked = app
        .permission()
        .and_then(|prompt| prompt.request.call_id.as_deref());
    let Some(run) = app.viewed_agent() else {
        return main_view_chunks(app, width, asked);
    };
    // Only the agent whose view is open owns cells on this screen. A request
    // from elsewhere — the main turn, a sibling agent — asks about a
    // conversation that is not painted here, and a stray context cell is what
    // context is meant to avoid; the prompt then opens with its own rule, the
    // idle shape.
    let raised_here = app
        .permission()
        .and_then(|prompt| prompt.request.agent_id.as_deref())
        == app.overlays.agent_view.as_deref();
    if !raised_here {
        return Vec::new();
    }
    queue_chunks(
        asked_first(run.tool_queue.iter(), asked).into_iter(),
        width,
        app.path_display(),
    )
}

/// Context chunks for the main screen: the live agent group, then the queue,
/// with any open read/search group merged into the first chunk.
fn main_view_chunks(app: &App, width: u16, asked: Option<&str>) -> Vec<Vec<Line<'static>>> {
    let mut chunks = Vec::new();
    let agents = live_agent_group_lines(app, width);
    if !agents.is_empty() {
        chunks.push(agents);
    }
    let mut queue = queue_chunks(
        asked_first(app.tool_queue().iter(), asked).into_iter(),
        width,
        app.path_display(),
    );
    // The open read/search group the asked-about call follows, at rest
    // (`docs/ui/tool-groups.md`), is merged into that call's chunk so the
    // budget that may collapse siblings can never drop the call being asked
    // about.
    let group = super::tool_group::live_group_lines(app, width, None, false);
    if !group.is_empty() {
        match queue.first_mut() {
            Some(first) => {
                let mut merged = group;
                merged.push(Line::default());
                merged.append(first);
                *first = merged;
            }
            None => queue.push(group),
        }
    }
    chunks.extend(queue);
    chunks
}

/// Reorder the queue so the **asked-about** call leads: the prompt's first
/// chunk must be the call the question is about, with the remaining calls in
/// queue order behind it. A request that names no call (scripted or resumed),
/// or whose call is no longer queued, keeps the order untouched. This is what
/// makes a parallel batch's prompt show the fifth call it asks about rather
/// than the first one it announced.
fn asked_first<'a>(
    queue: impl Iterator<Item = &'a ToolCall>,
    asked: Option<&str>,
) -> Vec<&'a ToolCall> {
    let calls: Vec<&ToolCall> = queue.collect();
    let Some(asked) = asked else {
        return calls;
    };
    let Some(front) = calls
        .iter()
        .position(|tool| tool.call_id.as_deref() == Some(asked))
    else {
        return calls;
    };
    std::iter::once(calls[front])
        .chain(
            calls
                .iter()
                .enumerate()
                .filter_map(|(position, tool)| (position != front).then_some(*tool)),
        )
        .collect()
}

/// One chunk per queued call — each call's ordinary collapsed cell, drawn at
/// rest because the prompt is a still frame (`docs/ui/tool-pulse.md`). The
/// main turn's queue and a viewed agent's share this walk, so a subagent's
/// parallel batch shows every `⎿ Waiting…` sibling just as the main view does.
fn queue_chunks<'a>(
    queue: impl Iterator<Item = &'a ToolCall>,
    width: u16,
    paths: &PathDisplay,
) -> Vec<Vec<Line<'static>>> {
    queue.map(|tool| tool_lines(tool, width, paths)).collect()
}

/// The dim summary row standing in for sibling cells the cap collapsed; each
/// of them is a `⎿ Waiting…` call, so the row takes their colour.
fn waiting_summary_row(hidden: usize) -> Line<'static> {
    Line::from(Span::styled(
        permission_more_waiting(hidden),
        Style::new().fg(tool_waiting_color()),
    ))
}

/// Rows consumed by the first `keep` chunks: their cells, the blank separators,
/// and — when anything remains — the blank plus summary row.
fn context_rows_for(chunks: &[Vec<Line<'static>>], keep: usize) -> usize {
    let cells: usize = chunks[..keep].iter().map(Vec::len).sum();
    let separators = keep.saturating_sub(1);
    let summary = if keep < chunks.len() { 2 } else { 0 };
    cells + separators + summary
}

/// The live cells that belong **above** the prompt: the call being asked about
/// (plus any batch siblings behind it), preceded by the round's live agent
/// group when there is one — at most `budget` rows.
///
/// A permission prompt must never look like a box out of nowhere: it asks about
/// something on screen, so the strip's context survives the modal even though
/// everything else in the live region gives way to it. Each queued call renders
/// its ordinary collapsed cell — the one under the prompt shows the same dim
/// `⎿ Waiting…` as its batch siblings (it really is waiting: the approve seam
/// runs before `ToolStart`), while a call that is genuinely running (the main
/// turn's, under a subagent's request) keeps its running row. No pulse: the
/// prompt is a still frame ([`tool_lines`] paints a running bullet at rest,
/// `docs/ui/tool-pulse.md`).
///
/// The context must not crowd out the prompt itself, though: a model's large
/// parallel batch queues a screenful of `⎿ Waiting…` siblings, which once ate
/// the whole terminal — the body's budget collapsed to zero (showing no prompt
/// content) and the options ran off the bottom. So cells are kept **whole, in
/// queue order, while they fit the budget**, and the excess folds into the dim
/// [`waiting_summary_row`]. The first chunk — the agent tree that asked, or
/// else the asked-about call — is never dropped: the prompt remains a question
/// about something on screen.
///
/// Empty when nothing on screen raised the prompt (a resumed session, the
/// dummy's scripted turn), so the prompt simply opens with its own rule.
fn context_lines(app: &App, width: u16, budget: usize) -> Vec<Line<'static>> {
    let chunks = context_chunks(app, width);
    if chunks.is_empty() {
        return Vec::new();
    }
    let mut keep = chunks.len();
    while keep > 1 && context_rows_for(&chunks, keep) > budget {
        keep -= 1;
    }
    let hidden = chunks.len() - keep;
    let mut out = Vec::new();
    for chunk in chunks.into_iter().take(keep) {
        if !out.is_empty() {
            out.push(Line::default()); // blank row between cells
        }
        out.extend(chunk);
    }
    if hidden > 0 {
        out.push(Line::default());
        out.push(waiting_summary_row(hidden));
    }
    out
}

/// The dim `… +N lines` tail appended when the body did not fit.
fn more_row(hidden: usize, width: u16) -> Line<'static> {
    text_row(&permission_hidden_lines(hidden), tool_dim_color(), width)
}

/// Every row of the open permission prompt, top rule to bottom rule, at
/// `width` on a `term_height`-row terminal.
///
/// The body — a `write`'s numbered contents, an `edit`'s numbered diff hunks,
/// a `bash` command with its description — is shown **whole**, because the
/// point of the prompt is that you read all of what you are approving. The
/// prompt is a framed view like the menus and pickers
/// (`docs/ui/view-flow.md`): a page taller than the terminal is painted
/// bottom-anchored — the question, options and hints close the page, and the
/// anchor keeps them visible — while the skipped top flows into the terminal's
/// real scrollback, where the terminal's own scrolling exposes the whole diff.
/// (The retired cap-and-pad layout hid the body's middle behind a `… +N lines`
/// tail; that tail now survives only past `PERMISSION_BODY_MAX_ROWS`, a safety
/// ceiling for a pathological body rebuilt on every tick.)
///
/// The context cells above the frame — the asked-about call, a live agent tree
/// — are kept only while the **whole page fits** the terminal: a live tree's
/// counters tick, and a flowed row freezes in scrollback, so ticking content
/// must never flow. When even the collapsed context cannot make the page fit,
/// it drops whole and only the static frame flows.
///
/// The builder is a **fixpoint at its own height**:
/// [`permission_height`](super::layout::permission_height) sizes the region
/// from the terminal, [`render_permission`] rebuilds from the sized region, and
/// both produce the same rows — the keep-context decision re-derives
/// identically at either height (pinned by
/// `the_reserved_height_equals_the_painted_rows`).
///
/// Returns an empty vec when no prompt is open, so callers can treat "no
/// prompt" and "no rows" alike.
#[must_use]
pub fn permission_lines(app: &App, width: u16, term_height: u16) -> Vec<Line<'static>> {
    build_prompt(app, width, term_height).0
}

/// [`permission_lines`] plus the row range of each **option**, in the same
/// coordinates — what the mouse needs to translate a click into an answer
/// (`docs/state/permissions.md`).
///
/// Empty in Tab's amend mode (no options are on screen) or when no prompt is
/// open.
#[must_use]
pub fn permission_option_rows(
    app: &App,
    width: u16,
    term_height: u16,
) -> Vec<(std::ops::Range<usize>, usize)> {
    build_prompt(app, width, term_height).1
}

/// Which option a click at `row` lands on.
///
/// `lines` is the full page from [`permission_lines`], `height` is the rows the
/// live region actually paints — `render_permission` paints the page's **tail**
/// into it, so the visible window is `lines[lines.len() - height..]` — and
/// `row` is the pointer's row within that window. `None` when off the options.
#[must_use]
pub fn permission_option_at(
    lines: usize,
    height: u16,
    spans: &[(std::ops::Range<usize>, usize)],
    row: u16,
) -> Option<usize> {
    let height = usize::from(height);
    if height == 0 {
        return None;
    }
    let painted_from = lines.saturating_sub(height);
    let painted_row = painted_from.checked_add(usize::from(row))?;
    spans
        .iter()
        .find(|(span, _)| span.contains(&painted_row))
        .map(|(_, index)| *index)
}

/// Build the rows below the body — the standing notice for commands, the
/// question, the options (or Tab's amend field) and the hint row — recording
/// where each option lands as it is appended.
fn below_block(
    app: &App,
    request: &PermissionRequest,
    prompt: &zeroth_app::app::PermissionPrompt,
    width: u16,
) -> (Vec<Line<'static>>, Vec<(std::ops::Range<usize>, usize)>) {
    let mut below = Vec::new();
    let mut spans = Vec::new();
    match request.kind {
        PermissionKind::Bash => {
            below.push(Line::default());
            below.push(text_row(
                permission_notice(),
                permission_notice_color(),
                width,
            ));
            below.push(Line::default());
        }
        PermissionKind::Session => below.push(Line::default()),
        _ => {}
    }
    below.push(text_row(&question(request), Color::Reset, width));
    if prompt.amend {
        below.extend(amend_rows(&app.editor.input, width));
        below.push(Line::default());
        below.push(hint_row(permission_amend_hints()));
        return (below, spans);
    }
    for (index, label) in options(request, app.project_dir()).iter().enumerate() {
        let start = below.len();
        below.extend(option_rows(index, label, index == prompt.selected, width));
        spans.push((start..below.len(), index));
    }
    below.push(Line::default());
    below.push(hint_row(&hints(request)));
    (below, spans)
}

/// The page's opening rows: the top rule, title and target row — or the blank
/// gap a command's body begins after.
fn frame_head(app: &App, request: &PermissionRequest, width: u16) -> Vec<Line<'static>> {
    let mut frame = vec![frame_rule(width), title_row(request, width)];
    if matches!(request.kind, PermissionKind::Write | PermissionKind::Edit) {
        // Name the file the way the resulting cell will: relative under the
        // cwd, `~`-relative under home, absolute elsewhere
        // (`docs/tools/tools.md` *Path display*). The request's own `target`
        // stays verbatim — that is what the rule engine and the model see.
        frame.push(text_row(
            &app.path_display().display(&request.target),
            permission_target_color(),
            width,
        ));
    } else {
        // A command — and an MCP call, whose body names the tool the same way
        // (`docs/tools/mcp.md`) — gaps here instead: its target *is* the body.
        frame.push(Line::default());
    }
    frame
}

/// Build the prompt's page together with the option row ranges.
fn build_prompt(
    app: &App,
    width: u16,
    term_height: u16,
) -> (Vec<Line<'static>>, Vec<(std::ops::Range<usize>, usize)>) {
    let Some(prompt) = app.permission() else {
        return (Vec::new(), Vec::new());
    };
    let request = &prompt.request;
    let file_change = matches!(request.kind, PermissionKind::Write | PermissionKind::Edit);

    // Build everything below the body FIRST, so the context budget sees its
    // height: the notice, question, options/amend field, hint row and frame.
    let (mut below, mut option_spans) = below_block(app, request, prompt, width);
    let below_len = below.len();

    let mut frame = frame_head(app, request, width);
    let (body, hidden) = if file_change {
        numbered_body_lines(
            &request.body,
            file_lang(&request.target),
            request.kind == PermissionKind::Edit,
            cols(PERMISSION_INDENT),
            width,
            PERMISSION_BODY_MAX_ROWS,
        )
    } else if request.kind == PermissionKind::Session {
        session_rows(request, width, PERMISSION_BODY_MAX_ROWS)
    } else {
        command_rows(request, width, PERMISSION_BODY_MAX_ROWS)
    };
    // A framed body (a file change's numbered rows) carries its two dashed
    // rules; a command's — and an MCP call's, which reads like one — does not.
    let framing = if file_change {
        frame.push(body_rule(width));
        2
    } else {
        0
    };
    frame.extend(body);
    if hidden > 0 {
        frame.push(more_row(hidden, width));
    }
    if file_change {
        frame.push(body_rule(width));
    }
    // Record where `below` lands before pushing the closing rule, so the option
    // rows shift by exactly the prefix above them. (Taking this after the push
    // was off by one, and a click on an option answered the one above it.)
    let options_base = frame.len();
    frame.append(&mut below);
    frame.push(frame_rule(width));

    // The live cells that raised the prompt stay visible above the modal so
    // the question reads as being about something on screen. Their budget is
    // whatever the terminal has left once the prompt's fixed rows and a floor
    // for the body are set aside; the head is the 4 rows the frame opens with
    // (the blank after the cells, the rule, the title, the target/gap row).
    // A large parallel batch thus folds its excess `⎿ Waiting…` siblings into
    // the summary row instead of squeezing the body out (see
    // [`context_lines`]).
    let fixed = 4 + below_len + framing + 1 /* closing rule */;
    let context_budget =
        usize::from(term_height).saturating_sub(fixed + body_reserve(request, file_change));
    let budgeted = context_lines(app, width, context_budget);
    let context = if budgeted.is_empty() {
        Vec::new()
    } else if budgeted.len() + 1 + frame.len() <= usize::from(term_height) {
        // The page fits with the (possibly collapsed) context above it.
        budgeted
    } else if context_is_stable(app) {
        // The page flows. A queued cell is static while the prompt blocks —
        // nothing has started, the approve seam runs before `ToolStart` — so
        // it rides the flow into scrollback safely, and dropping it is pure
        // loss: the prompt becomes a box out of nowhere. It rides **whole,
        // uncollapsed**: once the page flows there is no screenful left to
        // compete for, so hiding siblings behind a summary row would lose them
        // for nothing. Building it without a budget also keeps the page
        // independent of `term_height` here, which is what keeps the builder a
        // fixpoint at the region's own height (`docs/ui/view-flow.md`).
        context_lines(app, width, usize::MAX)
    } else {
        // …unless it **ticks**: a live agent group's bullet blinks at the
        // frame pulse and its counters advance as agents work. A flowed row
        // freezes in scrollback, so ticking content would go stale there or
        // re-sign the flow into a purge rebuild every tick. It gives way, and
        // only the static frame flows.
        Vec::new()
    };

    // The option spans were recorded relative to `below`, which now sits at the
    // end of `frame`: shift them past the frame's own prefix, then past any
    // context flowing above the page.
    let shift = options_base
        + if context.is_empty() {
            0
        } else {
            context.len() + 1
        };
    for (span, _) in &mut option_spans {
        *span = (span.start + shift)..(span.end + shift);
    }
    if context.is_empty() {
        return (frame, option_spans);
    }
    let mut out = context;
    out.push(Line::default());
    out.extend(frame);
    (out, option_spans)
}

/// Whether the context cells above the prompt are **static** while it is open
/// — the test for letting them ride a flowing page into the terminal's frozen
/// scrollback (`docs/ui/view-flow.md`).
///
/// A queued call is static: the approve seam runs before its `ToolStart`, so a
/// `⎿ Waiting…` cell cannot change while an answer is pending. Two things are
/// not, both because something is still *moving*: a **live agent group** (its
/// bullet blinks with the frame pulse, its `{n} tool uses · {tokens} tokens`
/// counters advance) and a **running call** — the main turn's, under a
/// subagent's request — whose streamed output grows the cell's peek. Either
/// one holds the whole context back.
fn context_is_stable(app: &App) -> bool {
    // An agent view's context is that agent's own queue and nothing else
    // ([`context_chunks`]), so its stability is that queue's alone — the lead's
    // tree is not on this screen to tick.
    if let Some(run) = app.viewed_agent() {
        return !run
            .tool_queue
            .iter()
            .any(|tool| tool.status == ToolStatus::Running);
    }
    if app.agent_group().is_some() {
        return false;
    }
    !app.tool_queue()
        .iter()
        .any(|tool| tool.status == ToolStatus::Running)
}

/// The body rows the context cap must leave free: the body's natural height
/// when short, else the [`PERMISSION_MIN_BODY_ROWS`] floor. A big batch's
/// siblings may take everything a short body doesn't need, but can never
/// squeeze a tall body below its guaranteed peek. Counts *source* rows like
/// [`body_fits`]: wrapping only makes the shown body cap earlier, never pushes
/// the options off.
fn body_reserve(request: &PermissionRequest, file_change: bool) -> usize {
    let natural = match request.kind {
        PermissionKind::Session => {
            // The input's row(s) and the dim row saying where it goes.
            request.body.lines().count() + 1
        }
        _ if file_change => request.body.lines().count(),
        _ => {
            // A command's target is its body; an MCP call's is its one call
            // row (plus the ` (MCP)` marker's, when it doesn't fit beside it).
            let detail = request
                .detail
                .as_ref()
                .map_or(0, |detail| detail.trim().lines().count());
            request.target.lines().count() + detail
        }
    };
    natural.min(PERMISSION_MIN_BODY_ROWS)
}

/// The highlight language for the preview: the target path's extension.
fn file_lang(path: &str) -> Option<&str> {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let (stem, ext) = name.rsplit_once('.')?;
    let usable = !stem.is_empty() && !ext.is_empty() && !ext.contains(' ');
    usable.then_some(ext)
}

/// Paint the open permission prompt over the whole live region, bottom-
/// anchored so a page taller than the region keeps its tail (the question,
/// options, hints, closing rule) on screen while the skipped top flows into
/// scrollback (`docs/ui/view-flow.md`). Pure — [`render_live`] calls this in
/// place of the composer. The region is sized from the same builder
/// ([`permission_height`](super::layout::permission_height), the fixpoint), and
/// the conversation above a fitting prompt is the *real* screen — the prompt
/// grew by scrolling like any other region, so what the user just read stays
/// put (`docs/state/permissions.md`).
pub fn render_permission(
    area: Rect,
    buf: &mut Buffer,
    app: &App,
) -> Vec<(std::ops::Range<u16>, usize)> {
    let lines = permission_lines(app, area.width, area.height);
    let spans = permission_option_rows(app, area.width, area.height);
    super::view_flow::render_framed_tail(area, buf, lines.clone());
    painted_option_rows(area, lines.len(), &spans)
}

/// Where the option rows land **on screen**, for the page as painted: the page
/// is bottom-aligned in `area` (its tail fits), so page row `r` maps to
/// `area.y + r - (lines - area.height)`. Rows that fell off the top are
/// omitted — a click cannot reach them.
fn painted_option_rows(
    area: Rect,
    lines: usize,
    spans: &[(std::ops::Range<usize>, usize)],
) -> Vec<(std::ops::Range<u16>, usize)> {
    let from = lines.saturating_sub(usize::from(area.height));
    let mut painted = Vec::new();
    for (span, index) in spans {
        let start = span.start.max(from);
        let end = span.end.min(from + usize::from(area.height));
        if start >= end {
            continue;
        }
        let top = area
            .y
            .saturating_add(u16::try_from(start - from).unwrap_or(u16::MAX));
        let bottom = area
            .y
            .saturating_add(u16::try_from(end - from).unwrap_or(u16::MAX));
        painted.push((top..bottom, *index));
    }
    painted
}

/// The `bash` "don't ask again" label — the stored rule exactly as the option
/// showed it (`{prefix} *`, or the exact command) — for the boundary's toast
/// after [`zeroth_model::permission::PermissionDecision::ApproveAlways`].
#[must_use]
pub fn permission_remember_label(request: &PermissionRequest) -> String {
    match request.kind {
        PermissionKind::Bash => command_scope(&request.target).display(),
        PermissionKind::Session => permission_session_scope().to_string(),
        PermissionKind::Write | PermissionKind::Edit => permission_edits_scope().to_string(),
    }
}
