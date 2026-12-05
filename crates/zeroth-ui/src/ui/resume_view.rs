//! `/resume` 的全屏会话选择器；状态说明见 `docs/state/resume.md`。

use super::theme::*;
use super::transcript::{overlay_header, rule_with_label};
use super::wrap::{cols, ellipsize, spans_cols, truncate_cols};
use super::*;

/// 画一行紧凑的会话条目：选中时行首是 `❯ `，未选中则留等宽空白；随后是
/// 补齐到 [`RESUME_AGE_WIDTH`] 列的时间，余下宽度留给截断后的标题。整行
/// 要么点亮成选中色，要么压暗——沿用“用颜色表示选择”的约定。
fn resume_row(
    session: &zeroth_model::session::SessionSummary,
    sort: ResumeSort,
    selected: bool,
    width: u16,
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
    let spare = (width as usize).saturating_sub(cols(marker) + RESUME_AGE_WIDTH);
    // 标题由首条消息推导（`session::title_of`），并非落盘字段；截断处用
    // `…` 明示，因为在这个单行列表里标题就是区分会话的唯一线索。
    let title = ellipsize(&zeroth_model::session::title_of(&session.preview), spare);
    let mut row = format!("{marker}{age}{title}");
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

/// Filter/Sort 工具栏的全部 span：压暗的 `Filter:` / `Sort:` 标签加上各自
/// 的选项对（`[Cwd] All`、`[Updated] Created`）；`compact` 时每个标签只
/// 带当前生效的值（`Filter:[Cwd]`）。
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

/// 点击落在哪个会话条目上：返回**匹配下标**（即
/// `ResumePicker::matches()` 的下标），落在行外则返回 `None`。
///
/// 选择器独占一个全屏页面，`row` 是相对页面顶部的 0 基行号。正文窗口由
/// [`centered_window`] 按当前选择算出，因此点击与绘制共用同一份几何——
/// 一行对应一个会话，不会出现第二套坐标。
#[must_use]
pub fn resume_row_at(app: &App, area: Rect, row: u16, col: u16) -> Option<usize> {
    let picker = app.overlays.resume_picker.as_ref()?;
    let inside_page = col < area.width && row < area.height;
    if !inside_page {
        return None;
    }
    // `render_resume_picker` 的纵向切分：标题、空隙、搜索行、空隙，之后
    // 才是正文。
    const BODY_TOP: u16 = 4;
    let body_height = area.height.saturating_sub(5 + 2);
    let offset = usize::from(row.checked_sub(BODY_TOP)?);
    if offset >= usize::from(body_height) {
        return None;
    }
    let matches = picker.matches();
    let selected = picker.selected.min(matches.len().saturating_sub(1));
    if matches.is_empty() {
        return None;
    }
    let start = centered_window(matches.len(), selected, usize::from(body_height).max(1));
    let index = start + offset;
    (index < matches.len()).then_some(index)
}

/// 绘制 `/resume` 全屏会话选择器（说明见 `docs/state/resume.md`）：斜线
/// 标题、边输入边搜索的行、紧凑的会话条目（窗口由 [`centered_window`]
/// 保持选中项**居中**，高亮上下都留在视野里），以及底部带
/// `{selected+1}/{total}` 的分隔线与压暗的按键提示。纯函数，由 `term.rs`
/// 画到备用屏上。
pub fn render_resume_picker(area: Rect, buf: &mut Buffer, app: &App) {
    let bands: [Rect; 8] = Layout::vertical([
        Constraint::Length(1), // 斜线标题
        Constraint::Length(1), // 空隙
        Constraint::Length(1), // 搜索行
        Constraint::Length(1), // 空隙
        Constraint::Min(0),    // 会话行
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
    // Filter/Sort 工具栏贴在搜索行右缘：先试完整选项对，放不下再试紧凑
    // 形式，最窄的屏幕上干脆不画。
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

    let matches = picker.map_or_else(Vec::new, |p| p.matches());
    let sort = picker.map_or(ResumeSort::Updated, |p| p.sort);
    let selected = picker
        .map_or(0, |p| p.selected)
        .min(matches.len().saturating_sub(1));
    let rows: Vec<Line> = if matches.is_empty() {
        // 两种空状态：从未保存过会话，或查询/Cwd 过滤后没有命中。
        let never_saved = picker.is_none_or(|p| p.sessions.is_empty());
        let placeholder = if never_saved {
            RESUME_NO_SESSIONS
        } else {
            RESUME_NO_MATCH
        };
        vec![Line::from(Span::styled(
            format!("{RESUME_INDENT}{placeholder}"),
            Style::new().fg(menu_dim_color()),
        ))]
    } else {
        let height = (body_area.height as usize).max(1);
        let start = centered_window(matches.len(), selected, height);
        let page = matches.iter().enumerate().skip(start).take(height);
        page.map(|(index, session)| resume_row(session, sort, index == selected, area.width))
            .collect()
    };
    Paragraph::new(rows).render(body_area, buf);

    // 列表为空时没有可计数的选择，分隔线只保留本身。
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
