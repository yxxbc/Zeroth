//! `/resume` 的全屏会话选择器：支持按项目分组、跨路径项目识别与右侧对话预览窗格。

use super::theme::*;
use super::transcript::{overlay_header, rule_with_label};
use super::wrap::{cols, ellipsize, spans_cols, truncate_cols, wrap_text};
use super::*;

/// 宽屏双栏布局的最小终端宽度阈值；低于该值自动降级为单栏列表。
const RESUME_SPLIT_MIN_WIDTH: u16 = 90;

/// 正文区域起始行号（标题、空行、搜索行、空行）。
const BODY_TOP: u16 = 4;

/// 底部区域保留行数（分隔线 + 按键提示 + 末尾留白）。
const FOOTER_ROWS: u16 = 3;

/// 计算左右分栏宽度：返回 `(left_width, Some((sep_x, right_width)))` 或单栏 `(area_width, None)`。
fn split_resume_columns(width: u16) -> (u16, Option<(u16, u16)>) {
    if width < RESUME_SPLIT_MIN_WIDTH {
        return (width, None);
    }
    let left_width = ((u32::from(width) * 52) / 100) as u16;
    let sep_x = left_width;
    let right_width = width.saturating_sub(left_width + 1);
    if right_width < 28 {
        return (width, None);
    }
    (left_width, Some((sep_x, right_width)))
}

/// 画一行紧凑的会话条目：选中时行首是 `❯ `，未选中则留等宽空白；随后是
/// 补齐到 [`RESUME_AGE_WIDTH`] 列的时间，余下宽度留给截断后的标题（必要时附带 `moved` 提示）。
fn resume_row(
    session: &zeroth_model::session::SessionSummary,
    current_cwd: &str,
    sort: ResumeSort,
    selected: bool,
    width: u16,
    held: Option<u32>,
) -> Line<'static> {
    let marker = if selected {
        RESUME_MARKER
    } else {
        RESUME_INDENT
    };
    let stamp = match sort {
        ResumeSort::Created => session.created_secs,
        ResumeSort::Updated => session.updated_secs,
    };
    let mut age = truncate_cols(
        &zeroth_model::session::relative_age(stamp),
        RESUME_AGE_WIDTH,
    );
    for _ in cols(&age)..RESUME_AGE_WIDTH {
        age.push(' ');
    }
    let moved = !session.cwd_exists || (!current_cwd.is_empty() && session.cwd != current_cwd);
    let mut tags = String::new();
    if moved {
        tags.push_str(" [moved]");
    }
    // 一个 rollout 只能有一个写者：别的进程开着时明说，别让用户选中后
    // 才发现加载被租约拒绝（`docs/state/resume.md`）。
    if held.is_some() {
        tags.push_str(" [in use]");
    }
    let tag_cols = cols(&tags);
    let spare = (width as usize).saturating_sub(cols(marker) + RESUME_AGE_WIDTH + tag_cols);
    let title = ellipsize(&zeroth_model::session::title_of(&session.preview), spare);
    let mut row = format!("{marker}{age}{title}");
    if !tags.is_empty() && cols(&row) + tag_cols <= width as usize {
        let gap = (width as usize).saturating_sub(cols(&row) + tag_cols);
        if gap > 0 {
            row.push_str(&" ".repeat(gap));
        }
        row.push_str(&tags);
    }
    let tint = if selected {
        // 按“列”补满整行，宽字符（CJK/emoji）下底色也不会断开。
        row.push_str(&" ".repeat((width as usize).saturating_sub(cols(&row))));
        Style::new()
            .fg(menu_selected_color())
            .bg(resume_selected_bg())
    } else {
        Style::new().fg(menu_dim_color())
    };
    Line::from(Span::styled(row, tint))
}

/// 画一条项目分组标题行（用于 `All` 模式按项目分类）。
fn group_header_row(
    project_name: &str,
    is_current: bool,
    count: usize,
    width: u16,
) -> Line<'static> {
    let badge = if is_current { " (current)" } else { "" };
    let suffix = format!("{badge} ({count})");
    let prefix = "▾ ";
    let max_name = (width as usize).saturating_sub(cols(prefix) + cols(&suffix) + 1);
    let name = ellipsize(project_name, max_name);
    let title_style = if is_current {
        Style::new().fg(header_accent_color()).bold()
    } else {
        Style::new().fg(menu_selected_color()).bold()
    };
    Line::from(vec![
        Span::styled(format!("{prefix}{name}"), title_style),
        Span::styled(suffix, Style::new().fg(menu_dim_color())),
    ])
}

/// 在 `grouped_rows` 中定位 `selected` 对应的行下标。
fn selected_grouped_position(rows: &[ResumeListRow<'_>], selected: usize) -> usize {
    rows.iter()
        .position(
            |r| matches!(r, ResumeListRow::Session { match_index, .. } if *match_index == selected),
        )
        .unwrap_or(0)
}

/// 过滤模式对应的工具栏标签。
fn resume_filter_label(filter: ResumeFilter) -> &'static str {
    match filter {
        ResumeFilter::All => resume_filter_all(),
        ResumeFilter::Cwd => resume_filter_cwd(),
    }
}

/// 排序键对应的工具栏标签。
fn resume_sort_label(sort: ResumeSort) -> &'static str {
    match sort {
        ResumeSort::Created => resume_sort_created(),
        ResumeSort::Updated => resume_sort_updated(),
    }
}

/// 一个工具栏标签值：选中项带方括号（`[Cwd]`），持有 Tab 焦点时染上强调
/// 色，否则用默认样式；未选中项两侧补空格并压暗。
fn resume_toolbar_value(label: &'static str, active: bool, focused: bool) -> Span<'static> {
    if !active {
        return Span::styled(format!(" {label} "), Style::new().fg(menu_dim_color()));
    }
    let text = format!("[{label}]");
    if !focused {
        return Span::from(text);
    }
    Span::styled(text, Style::new().fg(resume_focus_color()))
}

/// Filter/Sort 工具栏的全部 span。
fn resume_toolbar_spans(picker: &ResumePicker, compact: bool) -> Vec<Span<'static>> {
    let dim = Style::new().fg(menu_dim_color());
    let on_filter = picker.focus == ResumeControl::Filter;
    let on_sort = picker.focus == ResumeControl::Sort;
    let mut spans = Vec::with_capacity(if compact { 5 } else { 7 });
    if compact {
        spans.push(Span::styled(resume_filter_field(), dim));
        spans.push(resume_toolbar_value(
            resume_filter_label(picker.filter),
            true,
            on_filter,
        ));
        spans.push(Span::styled(RESUME_TOOLBAR_GAP, dim));
        spans.push(Span::styled(resume_sort_field(), dim));
        spans.push(resume_toolbar_value(
            resume_sort_label(picker.sort),
            true,
            on_sort,
        ));
        return spans;
    }
    spans.push(Span::styled(resume_filter_field_spaced(), dim));
    for (mode, active) in [
        (ResumeFilter::Cwd, picker.filter == ResumeFilter::Cwd),
        (ResumeFilter::All, picker.filter == ResumeFilter::All),
    ] {
        spans.push(resume_toolbar_value(
            resume_filter_label(mode),
            active,
            on_filter,
        ));
    }
    spans.push(Span::styled(RESUME_TOOLBAR_GAP, dim));
    spans.push(Span::styled(resume_sort_field_spaced(), dim));
    for (order, active) in [
        (ResumeSort::Updated, picker.sort == ResumeSort::Updated),
        (ResumeSort::Created, picker.sort == ResumeSort::Created),
    ] {
        spans.push(resume_toolbar_value(
            resume_sort_label(order),
            active,
            on_sort,
        ));
    }
    spans
}

/// 点击落在哪个会话条目上：返回**匹配下标**（即 `ResumePicker::matches()` 的下标），
/// 落在分组标题、预览区或列表外则返回 `None`。
#[must_use]
pub fn resume_row_at(app: &App, area: Rect, row: u16, col: u16) -> Option<usize> {
    let picker = app.overlays.resume_picker.as_ref()?;
    let (left_width, _) = split_resume_columns(area.width);
    if col >= left_width || row >= area.height {
        return None;
    }
    let body_height = area.height.saturating_sub(BODY_TOP + FOOTER_ROWS);
    let offset = usize::from(row.checked_sub(BODY_TOP)?);
    if offset >= usize::from(body_height) {
        return None;
    }
    let matches = picker.matches();
    if matches.is_empty() {
        return None;
    }
    let grouped = picker.grouped_rows();
    let selected = picker.selected.min(matches.len().saturating_sub(1));
    let selected_pos = selected_grouped_position(&grouped, selected);
    let start = centered_window(grouped.len(), selected_pos, usize::from(body_height).max(1));
    match grouped.get(start + offset)? {
        ResumeListRow::Session { match_index, .. } => Some(*match_index),
        ResumeListRow::GroupHeader { .. } => None,
    }
}

/// 构建右侧预览窗格的文本行。
fn render_preview_pane(
    session: Option<&zeroth_model::session::SessionSummary>,
    held_pid: Option<u32>,
    width: u16,
    height: u16,
) -> Vec<Line<'static>> {
    let inner_width = width.saturating_sub(2) as usize;
    if inner_width < 8 || height == 0 {
        return Vec::new();
    }
    let Some(session) = session else {
        return vec![Line::from(Span::styled(
            " No session selected",
            Style::new().fg(menu_dim_color()),
        ))];
    };

    let dim = Style::new().fg(menu_dim_color());
    let mut lines: Vec<Line<'static>> = Vec::new();

    // 标题（完整换行展示，最多 2 行）。
    let title_text = zeroth_model::session::title_of(&session.preview);
    for wrapped in wrap_text(&title_text, inner_width as u16)
        .into_iter()
        .take(2)
    {
        lines.push(Line::from(Span::styled(
            format!(" {wrapped}"),
            Style::new().fg(menu_selected_color()).bold(),
        )));
    }
    lines.push(Line::default());

    if let Some(pid) = held_pid {
        lines.push(Line::from(vec![
            Span::styled(
                " Open in another process",
                Style::new().fg(status_retry_color()),
            ),
            Span::styled(format!(" (pid {pid}) — resume will be refused"), dim),
        ]));
        lines.push(Line::default());
    }

    // 元信息区。
    let proj = if session.project_name.is_empty() {
        zeroth_model::session::project_name_from_cwd(&session.cwd)
    } else {
        session.project_name.clone()
    };
    lines.push(Line::from(vec![
        Span::styled(" Project: ", dim),
        Span::styled(
            ellipsize(&proj, inner_width.saturating_sub(9)),
            Style::new().fg(header_accent_color()),
        ),
    ]));

    let path_label = ellipsize(&session.cwd, inner_width.saturating_sub(14));
    let mut path_spans = vec![
        Span::styled(" Path:    ", dim),
        Span::styled(path_label, Style::new().fg(footer_cwd_color())),
    ];
    if !session.cwd_exists {
        path_spans.push(Span::styled(
            " (moved)",
            Style::new().fg(status_retry_color()),
        ));
    }
    lines.push(Line::from(path_spans));

    let model_name = if session.model.is_empty() {
        "-"
    } else {
        session.model.as_str()
    };
    let updated = zeroth_model::session::relative_age(session.updated_secs);
    let created = zeroth_model::session::relative_age(session.created_secs);
    lines.push(Line::from(vec![
        Span::styled(" Model:   ", dim),
        Span::styled(
            ellipsize(model_name, inner_width.saturating_sub(9)),
            Style::new().fg(menu_selected_color()),
        ),
    ]));
    lines.push(Line::from(vec![
        Span::styled(" Stats:   ", dim),
        Span::styled(
            format!(
                "{} msgs · updated {updated} · created {created}",
                session.message_count
            ),
            dim,
        ),
    ]));

    // 预览分隔线。
    let rule_len = inner_width.saturating_sub(10).max(4);
    lines.push(Line::from(Span::styled(
        format!(" ─ Preview {}", "─".repeat(rule_len)),
        Style::new().fg(diff_border_color(false)),
    )));

    // 对话摘录。
    if session.snippet.is_empty() {
        lines.push(Line::from(Span::styled(" (no message preview)", dim)));
    } else {
        for turn in &session.snippet {
            if lines.len() >= height as usize {
                break;
            }
            let (tag, tag_color) = if turn.is_user {
                ("You", context_user_color())
            } else {
                ("AI", context_assistant_color())
            };
            let prefix = format!(" {tag}: ");
            let body_width = inner_width.saturating_sub(cols(&prefix)).max(8);
            let wrapped = wrap_text(&turn.text, body_width as u16);
            for (i, seg) in wrapped.into_iter().take(3).enumerate() {
                if lines.len() >= height as usize {
                    break;
                }
                if i == 0 {
                    lines.push(Line::from(vec![
                        Span::styled(prefix.clone(), Style::new().fg(tag_color).bold()),
                        Span::styled(seg, Style::new().fg(menu_selected_color())),
                    ]));
                } else {
                    lines.push(Line::from(vec![
                        Span::styled(" ".repeat(cols(&prefix)), dim),
                        Span::styled(seg, Style::new().fg(menu_selected_color())),
                    ]));
                }
            }
        }
    }

    lines.truncate(height as usize);
    lines
}

/// 绘制 `/resume` 全屏会话选择器：斜线标题、搜索与工具栏、按项目分类的列表、
/// 宽屏右侧预览窗格，以及底部分隔线与快捷键提示。
pub fn render_resume_picker(area: Rect, buf: &mut Buffer, app: &App) {
    let bands: [Rect; 8] = Layout::vertical([
        Constraint::Length(1), // 斜线标题
        Constraint::Length(1), // 空隙
        Constraint::Length(1), // 搜索行
        Constraint::Length(1), // 空隙
        Constraint::Min(0),    // 主体（列表 + 可选右侧预览）
        Constraint::Length(1), // ─ 分隔线 + 计数
        Constraint::Length(1), // 按键提示
        Constraint::Length(1), // 末尾留白
    ])
    .areas(area);
    let (title_area, search_area, body_area) = (bands[0], bands[2], bands[4]);
    let (sep_area, hint_area) = (bands[5], bands[6]);

    Paragraph::new(overlay_header(RESUME_TITLE, area.width)).render(title_area, buf);

    let picker = app.overlays.resume_picker.as_ref();
    let query = picker.map_or("", |p| p.query.as_str());
    let dim = Style::new().fg(menu_dim_color());
    let mut search_spans = Vec::with_capacity(2);
    if query.is_empty() {
        search_spans.push(Span::styled(
            format!("{RESUME_INDENT}{RESUME_SEARCH_PLACEHOLDER}"),
            dim,
        ));
    } else {
        search_spans.push(Span::styled(
            format!("{RESUME_INDENT}{RESUME_SEARCH_PROMPT}"),
            dim,
        ));
        search_spans.push(Span::styled(
            query.to_string(),
            Style::new().fg(search_query_color()),
        ));
    }
    if let Some(state) = picker {
        let left = spans_cols(&search_spans);
        let limit = area.width as usize;
        let mut chosen = None;
        for compact in [false, true] {
            let candidate = resume_toolbar_spans(state, compact);
            let used = spans_cols(&candidate);
            if left + RESUME_TOOLBAR_MIN_GAP + used <= limit {
                chosen = Some((candidate, used));
                break;
            }
        }
        if let Some((candidate, used)) = chosen {
            search_spans.push(Span::from(" ".repeat(limit - left - used)));
            search_spans.extend(candidate);
        }
    }
    Paragraph::new(Line::from(search_spans)).render(search_area, buf);

    let (left_width, split_right) = split_resume_columns(body_area.width);
    let left_area = Rect {
        x: body_area.x,
        y: body_area.y,
        width: left_width,
        height: body_area.height,
    };

    let matches = picker.map_or_else(Vec::new, |p| p.matches());
    let sort = picker.map_or(ResumeSort::Updated, |p| p.sort);
    let current_cwd = picker.map_or("", |p| p.cwd.as_str());
    let selected = picker
        .map_or(0, |p| p.selected)
        .min(matches.len().saturating_sub(1));

    let rows: Vec<Line> = if matches.is_empty() {
        let never_saved = picker.is_none_or(|p| p.sessions.is_empty());
        let placeholder = if never_saved {
            RESUME_NO_SESSIONS
        } else {
            RESUME_NO_MATCH
        };
        vec![Line::from(Span::styled(
            format!("{RESUME_INDENT}{placeholder}"),
            dim,
        ))]
    } else {
        let grouped = picker.map_or_else(Vec::new, |p| p.grouped_rows());
        let height = (left_area.height as usize).max(1);
        let selected_pos = selected_grouped_position(&grouped, selected);
        let start = centered_window(grouped.len(), selected_pos, height);
        grouped
            .into_iter()
            .skip(start)
            .take(height)
            .map(|row| match row {
                ResumeListRow::GroupHeader {
                    project_name,
                    is_current,
                    count,
                } => group_header_row(&project_name, is_current, count, left_width),
                ResumeListRow::Session {
                    match_index,
                    session,
                } => resume_row(
                    session,
                    current_cwd,
                    sort,
                    match_index == selected,
                    left_width,
                    picker.and_then(|p| p.held.get(&session.path).copied()),
                ),
            })
            .collect()
    };
    Paragraph::new(rows).render(left_area, buf);

    if let Some((sep_x, right_width)) = split_right {
        let sep_col = body_area.x + sep_x;
        let border_style = Style::new().fg(diff_border_color(false));
        for dy in 0..body_area.height {
            if let Some(cell) = buf.cell_mut((sep_col, body_area.y + dy)) {
                cell.set_symbol("│");
                cell.set_style(border_style);
            }
        }
        let right_area = Rect {
            x: sep_col + 1,
            y: body_area.y,
            width: right_width,
            height: body_area.height,
        };
        let selected_session = matches.get(selected).copied();
        let held_pid =
            selected_session.and_then(|s| picker.and_then(|p| p.held.get(&s.path).copied()));
        let preview_lines =
            render_preview_pane(selected_session, held_pid, right_width, body_area.height);
        Paragraph::new(preview_lines).render(right_area, buf);
    }

    let label = if matches.is_empty() {
        String::new()
    } else {
        format!(" {}/{} ", selected + 1, matches.len())
    };
    Paragraph::new(rule_with_label(area.width, &label)).render(sep_area, buf);
    let hints = Line::from(Span::styled(
        RESUME_HINTS.to_string(),
        Style::new().fg(tool_dim_color()),
    ));
    Paragraph::new(hints).render(hint_area, buf);
}
