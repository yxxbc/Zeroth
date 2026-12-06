//! How subagents are drawn: the live `● Running {n} agents…` tree, group cells
//! once recorded, the footer roster, and the inline view of one agent session.
//! See `docs/agents/agent-tool.md`.

use super::theme::*;
use super::tool::{bullet_span, result_row, shown_args};
use super::wrap::{cols, truncate_cols};
use super::*;

/// `1 agent` or `{n} agents`.
fn plural_agent_count(count: usize) -> String {
    match count {
        1 => agent_count(1),
        n => agent_count(n),
    }
}

/// The trailing ` · {n} tool use[s] · {tokens} tokens` of a tree row, empty
/// while both counters are zero and on a background-launch cell.
fn counters_suffix(tool_uses: usize, tokens: u64) -> String {
    if tool_uses == 0 && tokens == 0 {
        return String::new();
    }
    let uses = agent_tool_uses(tool_uses);
    let count = format_token_count(usize::try_from(tokens).unwrap_or(usize::MAX));
    uses + &agent_tokens(&count)
}

/// Clip `text` to `max` display columns, ending a cut with
/// [`TOOL_HEADER_ELLIPSIS`] — rows clip, never wrap, so a live tree keeps its
/// height while counters tick each frame.
fn clip_activity(text: &str, max: usize) -> String {
    if cols(text) <= max {
        return text.to_owned();
    }
    let mut clipped = truncate_cols(text, max.saturating_sub(cols(TOOL_HEADER_ELLIPSIS)));
    clipped.push_str(TOOL_HEADER_ELLIPSIS);
    clipped
}

/// The label for the agent session view's top rule — ` {description} ` cut to
/// a share of the width — or `None` when the rule cannot spare a real label.
///
/// Right-aligned rims in ratatui slide a wide row off their **left** rather
/// than their right, so an over-long description once swallowed the frame and
/// lost its own head. The budget is therefore spent here: at most
/// `width / AGENT_VIEW_LABEL_DIVISOR` columns, covering the padding and
/// [`AGENT_VIEW_RULE_TAIL`], with the rest reduced to
/// [`TOOL_HEADER_ELLIPSIS`]. A rule too narrow to hold the mark plus one
/// character keeps its plain frame instead of naming nothing
/// (`docs/agents/agent-tool.md`).
pub(super) fn agent_view_rule_label(description: &str, width: u16) -> Option<String> {
    let chrome = 2 * cols(" ") + cols(AGENT_VIEW_RULE_TAIL);
    let budget = (usize::from(width) / AGENT_VIEW_LABEL_DIVISOR).saturating_sub(chrome);
    if budget == 0 || budget <= cols(TOOL_HEADER_ELLIPSIS) && cols(description) > budget {
        return None;
    }
    if cols(description) <= budget {
        return Some(format!(" {description} "));
    }
    Some(format!(" {} ", clip_activity(description, budget)))
}

/// One `⎿  {activity}` row: the dim gutter (`prefix`) and the clipped activity
/// in `color`. Every agent state draws through this one row builder, so a tree
/// row and a lone cell cannot drift.
fn activity_line(prefix: &str, activity: &str, color: Color, width: u16) -> Line<'static> {
    let room = (width as usize).saturating_sub(cols(prefix)).max(1);
    Line::from(vec![
        Span::styled(prefix.to_string(), Style::new().fg(tool_dim_color())),
        Span::styled(clip_activity(activity, room), Style::new().fg(color)),
    ])
}

/// Red once an agent failed or was stopped; dim while it is merely working —
/// a status word is not news then.
fn status_tone(status: zeroth_model::types::AgentStatus) -> Color {
    use zeroth_model::types::AgentStatus;
    match status {
        AgentStatus::Failed | AgentStatus::Interrupted => tool_fail_color(),
        _ => tool_dim_color(),
    }
}

/// Fit a description beside its counters inside `budget`: when both do not
/// fit, the description gives way first and gains an ellipsis.
fn fitted_description(description: String, counters: &str, budget: usize) -> String {
    let reserved = cols(counters);
    if cols(&description) + reserved <= budget {
        return description;
    }
    let mut cut = truncate_cols(&description, budget.saturating_sub(reserved + 1));
    cut.push('…');
    cut
}

/// One agent's two tree rows: connector + description + counters, then the
/// rail + `⎿ {status}` when a status is supplied. Both clip at the width, so
/// the tree never wraps.
fn agent_tree_rows(
    is_last: bool,
    description: &str,
    counters: &str,
    status: Option<(&str, Color)>,
    width: u16,
) -> Vec<Line<'static>> {
    let budget = (width as usize)
        .saturating_sub(cols(AGENT_TREE_INDENT) + cols(AGENT_TREE_MID))
        .max(1);
    let dim = Style::new().fg(tool_dim_color());
    let piece = if is_last { AGENT_TREE_LAST } else { AGENT_TREE_MID };
    let label = fitted_description(description.to_owned(), counters, budget);
    let mut rows = vec![Line::from(vec![
        Span::styled(AGENT_TREE_INDENT.to_string(), dim),
        Span::styled(piece.to_string(), dim),
        Span::styled(label, Style::new().fg(tool_output_color())),
        Span::styled(counters.to_string(), dim),
    ])];
    if let Some((status, color)) = status {
        let rail = if is_last {
            AGENT_TREE_BLANK
        } else {
            AGENT_TREE_PIPE
        };
        rows.push(activity_line(
            &format!("{AGENT_TREE_INDENT}{rail}{AGENT_TREE_CORNER}"),
            status,
            color,
            width,
        ));
    }
    rows
}

/// The `● {text}{hint}` heading shared by the group cell and the lone cell:
/// a coloured bullet with the running tool's blink, a name, and a dim hint.
fn group_heading(
    color: Color,
    blink: Option<Duration>,
    text: String,
    hint: &str,
) -> Line<'static> {
    Line::from(vec![
        bullet_span(color, blink, TOOL_BULLET),
        Span::styled(text, Style::new().fg(tool_name_color())),
        Span::styled(hint.to_string(), Style::new().fg(tool_dim_color())),
    ])
}

/// A lone agent's tool-cell heading, `● Agent({description})`, with an optional
/// blink like [`group_heading`].
fn solo_heading(color: Color, blink: Option<Duration>, description: &str) -> Line<'static> {
    let mut spans = vec![
        bullet_span(color, blink, TOOL_BULLET),
        Span::styled(
            agent_label().to_string(),
            Style::new()
                .fg(tool_name_color())
                .add_modifier(Modifier::BOLD),
        ),
    ];
    spans.push(Span::styled(
        format!("({description})"),
        Style::new().fg(tool_args_color()),
    ));
    Line::from(spans)
}

/// The settle phrase for a clean finish: `Done ({n} tool uses · {tokens}
/// tokens · {elapsed})`, the runtime humanized past a minute.
fn done_phrase(tool_uses: usize, tokens: u64, secs: u64) -> String {
    let formatted = format_token_count(usize::try_from(tokens).unwrap_or(usize::MAX));
    agent_done(tool_uses, &formatted, &format_elapsed(secs))
}

/// True when the delayed "background it" hint is due for a live cell.
fn background_hint_due(app: &App, background: bool) -> bool {
    !background
        && app
            .background_hint_elapsed()
            .is_some_and(|elapsed| elapsed >= TOOL_BACKGROUND_HINT_DELAY)
}

/// The live cell of one agent: `● Agent({description})` over the sticky
/// `⎿ {activity}` row (`Initializing…` first, then the newest call). The
/// activity row stays dim and clipped like a tree row, whatever the agent is
/// doing (`docs/agents/agent-tool.md`).
fn lone_live_cell(
    app: &App,
    run: &zeroth_context::agents::AgentRun,
    background: bool,
    width: u16,
) -> Vec<Line<'static>> {
    let mut rows = vec![solo_heading(
        tool_running_color(),
        Some(app.pulse()),
        &run.description,
    )];
    let shown = run.activity_shown(|name, args| shown_args(name, args, app.path_display()));
    rows.push(activity_line(
        TOOL_RESULT_PREFIX,
        &shown,
        status_tone(run.status),
        width,
    ));
    if background_hint_due(app, background) {
        rows.push(result_row(1, tool_background_hint().to_string()));
    }
    rows
}

/// The lone agent's committed form: its heading over `⎿ Done (…)` — or the
/// background/interrupted/failed settle — plus the dim expand hint when it did
/// not run in the background.
fn lone_committed_cell(
    entry: &zeroth_model::types::AgentGroupEntry,
    background: bool,
    color: Color,
) -> Vec<Line<'static>> {
    let dim = Style::new().fg(tool_dim_color());
    let mut rows = vec![solo_heading(color, None, &entry.description)];
    let (settle, tone) = if background {
        (agent_backgrounded().to_string(), tool_dim_color())
    } else {
        match entry.status {
            status if status.is_final() && status.ok() => (
                done_phrase(entry.tool_uses, entry.tokens, entry.secs),
                tool_dim_color(),
            ),
            status if status.is_final() => (status.label().to_string(), tool_fail_color()),
            status => (status.label().to_string(), tool_dim_color()),
        }
    };
    rows.push(Line::from(vec![
        Span::styled(TOOL_RESULT_PREFIX.to_string(), dim),
        Span::styled(settle, Style::new().fg(tone)),
    ]));
    if !background {
        rows.push(Line::from(vec![
            Span::raw(INDENT.to_string()),
            Span::styled(expand_hint().trim_start().to_string(), dim),
        ]));
    }
    rows
}

/// A committed agent group's inline cell (`docs/agents/agent-tool.md`): a lone
/// agent keeps the tool-cell look, while several show a tree under
/// `● {n} agents finished …` or `● {n} background agents launched …`. The
/// bullet is green only when every agent finished cleanly.
#[must_use]
pub fn agent_group_lines(
    group: &zeroth_model::types::AgentGroup,
    width: u16,
) -> Vec<Line<'static>> {
    let color = if group.ok() {
        tool_ok_color()
    } else {
        tool_fail_color()
    };
    if let [only] = group.agents.as_slice() {
        return lone_committed_cell(only, group.background, color);
    }
    let mut rows = if group.background {
        vec![group_heading(
            color,
            None,
            agent_launched(group.agents.len()),
            agent_manage_hint(),
        )]
    } else {
        vec![group_heading(
            color,
            None,
            agent_finished(&plural_agent_count(group.agents.len())),
            expand_hint(),
        )]
    };
    let count = group.agents.len();
    for (offset, entry) in group.agents.iter().enumerate() {
        let last = offset + 1 == count;
        if group.background {
            rows.extend(agent_tree_rows(
                last,
                &entry.description,
                "",
                None,
                width,
            ));
            continue;
        }
        rows.extend(agent_tree_rows(
            last,
            &entry.description,
            &counters_suffix(entry.tool_uses, entry.tokens),
            Some((entry.status.label(), status_tone(entry.status))),
            width,
        ));
    }
    rows
}

/// The live group's strip cell: blinking-grey `● Running {n} agents…
/// (ctrl+o to expand)` over live tree rows, or a lone agent's tool-cell look.
/// Ids already swept from the roster simply render nothing.
#[must_use]
pub fn live_agent_group_lines(app: &App, width: u16) -> Vec<Line<'static>> {
    let Some(live) = app.agent_group() else {
        return Vec::new();
    };
    let runs: Vec<&zeroth_context::agents::AgentRun> =
        live.ids.iter().filter_map(|id| app.agent(id)).collect();
    match runs.as_slice() {
        [] => return Vec::new(),
        [only] => return lone_live_cell(app, only, live.background, width),
        _ => {}
    }
    let mut rows = vec![group_heading(
        tool_running_color(),
        Some(app.pulse()),
        agent_running(&plural_agent_count(runs.len())),
        expand_hint(),
    )];
    let count = runs.len();
    for (offset, run) in runs.iter().enumerate() {
        let activity =
            run.activity_shown(|name, args| shown_args(name, args, app.path_display()));
        rows.extend(agent_tree_rows(
            offset + 1 == count,
            &run.description,
            &counters_suffix(run.tool_uses, run.tokens),
            Some((activity.as_str(), status_tone(run.status))),
            width,
        ));
    }
    if background_hint_due(app, live.background) {
        rows.push(result_row(1, tool_background_hint().to_string()));
    }
    rows
}

/// A background agent's completion notice: the coloured `●` (green clean, red
/// stopped/failed, cyan resumed) over the one-line headline. The carried final
/// response is context only and never drawn. See `docs/agents/agent-tool.md`.
#[must_use]
pub fn agent_notice_lines(
    notice: &zeroth_model::types::AgentNotice,
    width: u16,
) -> Vec<Line<'static>> {
    let color = if notice.resumed {
        agent_notice_resumed_color()
    } else if notice.ok() {
        bg_notice_ok_color()
    } else {
        bg_notice_fail_color()
    };
    let bullet = Style::new().fg(color).add_modifier(Modifier::BOLD);
    let room = width.saturating_sub(BULLET_WIDTH).max(1);
    let mut rows = Vec::new();
    for (i, line) in wrap_text(&notice.headline(), room).into_iter().enumerate() {
        let spans = if i == 0 {
            vec![
                Span::styled(AI_BULLET.to_string(), bullet),
                Span::raw(line),
            ]
        } else {
            vec![Span::raw(INDENT.to_string()), Span::raw(line)]
        };
        rows.push(Line::from(spans));
    }
    rows
}

/// One Ctrl+O agent cell's contents, bridged from a recorded
/// [`zeroth_model::types::AgentGroupEntry`] or a live
/// [`zeroth_context::agents::AgentRun`] so both use a single renderer.
pub(super) struct AgentCellView {
    /// The registry id; the header shows it because the lead addresses agents
    /// by it (`docs/agents/agent-tools.md`).
    pub(super) id: String,
    pub(super) description: String,
    pub(super) status: zeroth_model::types::AgentStatus,
    pub(super) background: bool,
    pub(super) prompt: String,
    pub(super) tool_headers: Vec<String>,
    /// The `Running…` row; live cells only.
    activity: Option<String>,
    pub(super) result: String,
    pub(super) tool_uses: usize,
    pub(super) tokens: u64,
    pub(super) secs: u64,
}

/// A history item's recorded tool header, if it is a tool item.
fn recorded_header(item: &HistoryItem) -> Option<String> {
    match item {
        HistoryItem::Tool(tool) => {
            Some(zeroth_app::app::tool_header_text(&tool.name, &tool.args))
        }
        _ => None,
    }
}

impl AgentCellView {
    pub(super) fn of_entry(entry: &zeroth_model::types::AgentGroupEntry, background: bool) -> Self {
        Self {
            id: entry.id.clone(),
            description: entry.description.clone(),
            status: entry.status,
            background,
            prompt: entry.prompt.clone(),
            tool_headers: entry.tool_headers.clone(),
            activity: None,
            result: entry.result.clone(),
            tool_uses: entry.tool_uses,
            tokens: entry.tokens,
            secs: entry.secs,
        }
    }

    pub(super) fn of_run(run: &zeroth_context::agents::AgentRun) -> Self {
        let mut tool_headers: Vec<String> = run
            .history
            .iter()
            .filter_map(recorded_header)
            .collect();
        // Add the **running** call: it is part of what the agent has done,
        // unlike its queued `⎿ Waiting…` siblings, which this header-only cell
        // would misrepresent as already run (`docs/tools/parallel-tools.md`).
        // A resolved call is already on the history walked above.
        if let Some(running) = run
            .tool_queue
            .front()
            .filter(|tool| tool.status == ToolStatus::Running)
        {
            tool_headers.push(zeroth_app::app::tool_header_text(
                &running.name,
                &running.args,
            ));
        }
        let activity = (!run.status.is_final()).then(|| {
            let waiting = run.status == zeroth_model::types::AgentStatus::Pending;
            if waiting {
                agent_initializing().to_string()
            } else {
                tool_running().to_string()
            }
        });
        Self {
            id: run.id.clone(),
            description: run.description.clone(),
            status: run.status,
            background: run.background,
            prompt: run.prompt.clone(),
            tool_headers,
            activity,
            result: run.result.clone().unwrap_or_default(),
            tool_uses: run.tool_uses,
            tokens: run.tokens,
            secs: run.runtime.as_secs(),
        }
    }
}

/// A `⎿  Label:` divider in the bold section colour.
fn section_row(label: &str, dim: Style, section: Style) -> Line<'static> {
    Line::from(vec![
        Span::styled(TOOL_RESULT_PREFIX.to_string(), dim),
        Span::styled(label.to_string(), section),
    ])
}

/// An indented, wrapped body block (prompt or response) beneath a section row.
fn push_body(out: &mut Vec<Line<'static>>, text: &str, room: u16, ink: Style) {
    for row in wrap_text(text, room) {
        out.push(Line::from(vec![
            Span::raw(AGENT_BODY_INDENT.to_string()),
            Span::styled(row, ink),
        ]));
    }
}

/// The nested tool-header rows, rewritten through the session's path rule and
/// wrapped under a hanging indent, followed by the live activity row.
fn push_nested(
    out: &mut Vec<Line<'static>>,
    cell: &AgentCellView,
    width: u16,
    dim: Style,
    ink: Style,
    paths: &PathDisplay,
) {
    let room = width
        .saturating_sub(cols(AGENT_NESTED_INDENT) as u16)
        .max(1);
    for header in &cell.tool_headers {
        let displayed = match zeroth_app::app::file_tool_header(header) {
            Some((name, path)) => {
                zeroth_app::app::tool_header_text(name, &shown_args(name, path, paths))
            }
            None => header.clone(),
        };
        for (i, row) in wrap_text(&displayed, room).into_iter().enumerate() {
            let pad = if i == 0 {
                AGENT_NESTED_INDENT.to_string()
            } else {
                format!("{AGENT_NESTED_INDENT}  ")
            };
            out.push(Line::from(vec![Span::raw(pad), Span::styled(row, ink)]));
        }
    }
    if let Some(activity) = &cell.activity {
        out.push(Line::from(vec![
            Span::raw(AGENT_NESTED_INDENT.to_string()),
            Span::styled(activity.clone(), dim),
        ]));
    }
}

/// The settle footer's `(text, colour)`, if the cell has one.
fn settle_footer(cell: &AgentCellView) -> Option<(String, Color)> {
    use zeroth_model::types::AgentStatus;
    match cell.status {
        AgentStatus::Done => Some((
            done_phrase(cell.tool_uses, cell.tokens, cell.secs),
            tool_dim_color(),
        )),
        AgentStatus::Interrupted => Some((agent_interrupted().to_string(), tool_fail_color())),
        AgentStatus::Failed => Some((agent_failed().to_string(), tool_fail_color())),
        _ if cell.background => Some((tool_backgrounded().to_string(), tool_dim_color())),
        _ => None,
    }
}

/// One agent's expanded Ctrl+O cell: heading, `⎿ Prompt:` body, nested tool
/// headers, an optional `⎿ Response:` body, and the settle footer.
/// See `docs/agents/agent-tool.md`.
pub(super) fn agent_cell_lines(
    cell: &AgentCellView,
    width: u16,
    paths: &PathDisplay,
) -> Vec<Line<'static>> {
    let bullet = match cell.status {
        zeroth_model::types::AgentStatus::Done => tool_ok_color(),
        zeroth_model::types::AgentStatus::Failed
        | zeroth_model::types::AgentStatus::Interrupted => tool_fail_color(),
        _ => tool_running_color(),
    };
    let dim = Style::new().fg(tool_dim_color());
    let ink = Style::new().fg(tool_output_color());
    let section = Style::new()
        .fg(agent_section_color())
        .add_modifier(Modifier::BOLD);
    let mut rows = vec![Line::from(vec![
        Span::styled(
            TOOL_BULLET.to_string(),
            Style::new().fg(bullet).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            agent_label().to_string(),
            Style::new()
                .fg(tool_name_color())
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("({})", cell.description),
            Style::new().fg(tool_args_color()),
        ),
        Span::styled(format!("{AGENT_ID_SEPARATOR}{}", cell.id), dim),
    ])];
    rows.push(section_row(agent_prompt_label(), dim, section));
    let body_room = width.saturating_sub(cols(AGENT_BODY_INDENT) as u16).max(1);
    push_body(&mut rows, &cell.prompt, body_room, ink);
    if !cell.tool_headers.is_empty() || cell.activity.is_some() {
        rows.push(Line::default());
        push_nested(&mut rows, cell, width, dim, ink, paths);
    }
    if !cell.result.is_empty() {
        rows.push(section_row(agent_response_label(), dim, section));
        push_body(&mut rows, &cell.result, body_room, ink);
    }
    if let Some((text, tone)) = settle_footer(cell) {
        rows.push(Line::from(vec![
            Span::styled(TOOL_RESULT_PREFIX.to_string(), dim),
            Span::styled(text, Style::new().fg(tone)),
        ]));
    }
    rows
}

/// A committed group's Ctrl+O expansion: one [`agent_cell_lines`] cell per
/// agent, blank-separated.
pub(super) fn agent_group_full_lines(
    group: &zeroth_model::types::AgentGroup,
    width: u16,
    paths: &PathDisplay,
) -> Vec<Line<'static>> {
    let mut rows = Vec::new();
    for (i, entry) in group.agents.iter().enumerate() {
        if i != 0 {
            rows.push(Line::default());
        }
        let cell = AgentCellView::of_entry(entry, group.background);
        rows.extend(agent_cell_lines(&cell, width, paths));
    }
    rows
}

/// The footer roster's height: 0 with no agents (outside full screen), else a
/// spacer + the main row + one row per agent. In full screen the single
/// session bar always shows when it has anything to say — an agent, the viewed
/// agent, a focused shell or a live shell.
#[must_use]
pub fn agent_list_rows(app: &App) -> u16 {
    let agents = app.visible_agents().len();
    if app.fullscreen() {
        let busy = agents > 0
            || app.viewed_agent().is_some()
            || app.session_bar_focused().is_some()
            || !app.background().is_empty();
        return if busy { SESSION_BAR_ROWS } else { 0 };
    }
    if agents == 0 {
        return 0;
    }
    u16::try_from(2 + agents).unwrap_or(u16::MAX)
}

/// The roster's `❯`/indent marker and its bullets.
fn roster_marker(selected: bool) -> &'static str {
    if selected {
        AGENT_LIST_MARKER
    } else {
        AGENT_LIST_INDENT
    }
}

fn roster_bullet(viewed: bool) -> &'static str {
    if viewed {
        AGENT_MAIN_BULLET
    } else {
        AGENT_ROW_BULLET
    }
}

/// A roster row's text style: selection first, then the session in view, then
/// dim. The viewed row is bold.
fn roster_text_style(selected: bool, viewed: bool, dim: Style) -> Style {
    let mut style = if selected {
        Style::new().fg(menu_selected_color())
    } else if viewed {
        Style::new().fg(tool_output_color())
    } else {
        dim
    };
    if viewed {
        style = style.add_modifier(Modifier::BOLD);
    }
    style
}

/// The footer roster: spacer, `● main`, then one line per visible agent. The
/// filled bullet and bold text mark the session in view; `❯` belongs only to
/// the ↑/↓ selection; settled agents keep their green/red bullet while they
/// linger. See `docs/agents/agent-tool.md`.
#[must_use]
pub fn agent_list_lines(app: &App, width: u16) -> Vec<Line<'static>> {
    let agents = app.visible_agents();
    if agents.is_empty() {
        return Vec::new();
    }
    let dim = Style::new().fg(tool_dim_color());
    let selection = app.agent_selection();
    let mut rows = vec![Line::default()];

    let main_selected = selection == Some(0);
    let main_viewed = app.overlays.agent_view.is_none();
    let main_style = roster_text_style(main_selected, main_viewed, dim);
    rows.push(Line::from(vec![
        Span::styled(
            roster_marker(main_selected).to_string(),
            Style::new().fg(menu_selected_color()),
        ),
        Span::styled(roster_bullet(main_viewed).to_string(), main_style),
        Span::styled(agent_main_label().to_string(), main_style),
    ]));

    for (i, run) in agents.iter().enumerate() {
        let selected = selection == Some(i + 1);
        let viewed = app.overlays.agent_view.as_deref() == Some(run.id.as_str());
        let marker = roster_marker(selected);
        let bullet = roster_bullet(viewed);
        let bullet_style = match run.status {
            status if status.is_final() && status.ok() => Style::new().fg(tool_ok_color()),
            status if status.is_final() => Style::new().fg(tool_fail_color()),
            _ if selected => Style::new().fg(menu_selected_color()),
            _ if viewed => Style::new()
                .fg(tool_output_color())
                .add_modifier(Modifier::BOLD),
            _ => dim,
        };
        let text_style = roster_text_style(selected, viewed, dim);
        // Keep ` {elapsed} · ↓ {n} tokens` intact; truncate the name instead.
        let mut suffix = format!(" {}", format_elapsed(run.runtime.as_secs()));
        if run.tokens > 0 {
            let count =
                format_token_count(usize::try_from(run.tokens).unwrap_or(usize::MAX));
            suffix.push_str(&format!(" · {STATUS_ARROW_DOWN}{}", status_tokens(&count)));
        }
        let lead = format!("{marker}{bullet}");
        let budget = (width as usize)
            .saturating_sub(cols(&lead) + cols(&suffix))
            .max(1);
        let mut name = format!("{}  {}", run.agent_type, run.description);
        if cols(&name) > budget {
            name = truncate_cols(&name, budget.saturating_sub(1));
            name.push('…');
        }
        rows.push(Line::from(vec![
            Span::styled(
                marker.to_string(),
                Style::new().fg(menu_selected_color()),
            ),
            Span::styled(bullet.to_string(), bullet_style),
            Span::styled(name, text_style),
            Span::styled(suffix, dim),
        ]));
    }
    rows
}

/// The active roster selection's footer hint: `↑/↓ to select · Enter to view`
/// on `● main`, `Enter to view · x to stop` on a running agent, `x to clear`
/// once it settled. It takes the footer slot while the selection is live.
#[must_use]
pub fn agent_hint_line(app: &App) -> Line<'static> {
    let entries = match app.agent_selection() {
        None | Some(0) => agent_hint_main(),
        Some(row) => {
            let settled = app
                .visible_agents()
                .get(row - 1)
                .is_some_and(|run| run.status.is_final());
            if settled {
                agent_hint_agent_done()
            } else {
                agent_hint_agent()
            }
        }
    };
    let key_style = Style::new().fg(shortcuts_key_color());
    let text = Style::new().fg(footer_color());
    let mut spans = vec![Span::raw(FOOTER_INDENT)];
    for (position, (key, label)) in entries.iter().enumerate() {
        if position != 0 {
            spans.push(Span::styled(FOOTER_SEPARATOR.to_string(), text));
        }
        spans.extend([
            Span::styled((*key).to_string(), key_style),
            Span::styled((*label).to_string(), text),
        ]);
    }
    Line::from(spans)
}

/// The synthesized strip status for an agent session view: the viewed agent's
/// own verb and counters, including its open thinking phase, rotated on its
/// own clock ([`AgentRun::status_verb`]). No tip — a subagent's line hangs
/// none (`docs/ui/tips.md`, `docs/agents/agent-view-streaming.md`).
#[must_use]
pub fn agent_view_status(
    run: &zeroth_context::agents::AgentRun,
) -> zeroth_model::status::TurnStatus {
    let verb = run.status_verb();
    zeroth_model::status::TurnStatus {
        verb: verb.working,
        done_verb: verb.done,
        rotates_from: None,
        tokens: usize::try_from(run.tokens).unwrap_or(usize::MAX),
        arrow: zeroth_model::status::TokenArrow::Down,
        elapsed: run.runtime,
        thinking: run.thinking,
        shell: false,
        retry: run.retry,
        offline: run.offline.clone(),
        tip: None,
    }
}

/// The agent session view's strip preview — the main strip's branches over the
/// viewed agent's state, in the same order: its live tool cells, else a
/// streaming draft, else an open thinking block, else the reply frontier.
///
/// `stream_preview` is the boundary's withheld rows for the agent's buffer
/// (whole blocks for a forming table/fence); the bare fallback re-renders the
/// last line, as the main branch does. Mixing that fallback with withheld
/// blocks was the "streaming disappears" bug — `committed ++ preview` must
/// equal the reply (`docs/agents/agent-view-streaming.md`).
pub(super) fn agent_view_preview_lines(
    run: &zeroth_context::agents::AgentRun,
    pulse: Duration,
    width: u16,
    stream_preview: Option<&[Line<'static>]>,
    paths: &PathDisplay,
) -> Vec<Line<'static>> {
    if !run.tool_queue.is_empty() {
        let mut rows = Vec::new();
        let mut drafts = run.drafts().queued();
        for (i, tool) in run.tool_queue.iter().enumerate() {
            if i != 0 {
                rows.push(Line::default());
            }
            let draft = zeroth_model::drafts::previewed_display(&tool.name)
                .then(|| drafts.next())
                .flatten();
            // The call's own elapsed, never the agent's runtime, and a live
            // strip so the running bullet blinks and the command tails its
            // output (`docs/ui/tool-streaming.md`).
            rows.extend(super::live::live_call_lines(
                tool,
                draft,
                run.live_tail(),
                run.command_elapsed.unwrap_or(Duration::ZERO),
                pulse,
                width,
                paths,
            ));
        }
        return rows;
    }
    if run.drafts().previews().next().is_some() {
        return super::live::draft_preview_lines(run.drafts(), pulse, width, paths);
    }
    if let Some(text) = run.reasoning() {
        return super::reasoning::live_reasoning_lines(text, pulse, width);
    }
    if let Some(rows) = stream_preview {
        return rows.to_vec();
    }
    let Some(text) = run.streaming.as_deref().filter(|text| !text.is_empty()) else {
        return Vec::new();
    };
    message_lines(Role::Assistant, text, width)
        .pop()
        .into_iter()
        .collect()
}

/// The strip preview's row count for a viewed agent: live work sizes from the
/// same walk the strip draws, while a streaming reply reports the boundary's
/// frontier height ([`App::stream_preview_rows`]) — only the boundary knows
/// how many rows it withheld (`docs/agents/agent-view-streaming.md`).
pub(super) fn agent_preview_rows(
    app: &App,
    run: &zeroth_context::agents::AgentRun,
    width: u16,
) -> u16 {
    let streaming_only = run.tool_queue.is_empty()
        && run.drafts().previews().next().is_none()
        && run.reasoning().is_none()
        && run.streaming.as_deref().is_some_and(|text| !text.is_empty());
    if streaming_only {
        return app.stream_preview_rows();
    }
    let rows = agent_view_preview_lines(run, app.pulse(), width, None, app.path_display());
    u16::try_from(rows.len()).unwrap_or(u16::MAX)
}
