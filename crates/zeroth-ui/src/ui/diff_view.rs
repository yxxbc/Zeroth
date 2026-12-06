//! 只读的 Git 工作台：左侧文件导航，右侧带行号的统一补丁。
//! 渲染只访问选中文件的可见窗口；水平移动以终端列计，绝不切断
//! UTF-8 或字素簇。

use super::theme::*;
use super::wrap::{cols, ellipsize, spans_cols};
use super::*;
use ratatui::layout::Alignment;
use ratatui::widgets::BorderType;
use zeroth_app::app::{DiffFilter, DiffFocus, DiffReview};
use zeroth_fs::git_diff::{DiffFile, DiffLine, DiffLineKind, DiffSection};

/// 共享几何：键盘翻页与可见补丁行必须使用同一套尺寸。
pub fn diff_body_rows(area: Rect) -> usize {
    let (_, body, _) = regions(area);
    body.height.saturating_sub(2 + DIFF_PANE_HEADER_ROWS) as usize
}

/// 把外框切成页头、主体、页脚三块；边距取自 [`DIFF_MARGIN`]。
fn regions(area: Rect) -> (Rect, Rect, Rect) {
    let [head, middle, tail] = Layout::vertical([
        Constraint::Length(DIFF_HEADER_ROWS),
        Constraint::Min(0),
        Constraint::Length(DIFF_FOOTER_ROWS),
    ])
    .areas(area.inner(Margin::new(DIFF_MARGIN, DIFF_MARGIN)));
    (head, middle, tail)
}

/// 画全屏 `/diff` 视图：不读 Git，也不碰终端。
pub fn render_diff_view(app: &App, area: Rect, buf: &mut Buffer) {
    if let Some(review) = app.diff_review() {
        render_review(review, area, buf);
    }
}

/// 详见 `docs/slash-commands/diff.md` 的分区说明：先定页头与页脚，
/// 中间按状态选文案或左右分栏；窄于 [`DIFF_SPLIT_MIN_WIDTH`] 时只显示
/// 当前焦点所在的那一栏。
fn render_review(review: &DiffReview, area: Rect, buf: &mut Buffer) {
    buf.set_style(area, Style::new().fg(ai_color()));
    let (header, body, footer) = regions(area);
    render_header(review, header, buf);
    let files = review.visible_files();
    if let Some((title, detail, error)) = placeholder(review, &files) {
        render_message(body, buf, title, &detail, error);
    } else if body.width < DIFF_SPLIT_MIN_WIDTH {
        // 窄屏：只画当前焦点那一栏。
        match review.focus {
            DiffFocus::Patch => render_patch(review, body, buf),
            DiffFocus::Files => render_files(review, &files, body, buf),
        }
    } else {
        let [sidebar, gap, patch] = Layout::horizontal([
            Constraint::Length((body.width / 3).clamp(DIFF_SIDEBAR_MIN, DIFF_SIDEBAR_MAX)),
            Constraint::Length(DIFF_PANE_GAP),
            Constraint::Min(0),
        ])
        .areas(body);
        let _ = gap;
        render_files(review, &files, sidebar, buf);
        render_patch(review, patch, buf);
    }
    render_footer(review, files.len(), footer, diff_body_rows(area), buf);
}

/// 尚无补丁可看时页面的两行占位：读取中、出错、干净、无匹配。
/// `None` 表示有内容要画。
fn placeholder<'a>(review: &'a DiffReview, files: &[&DiffFile]) -> Option<(&'a str, String, bool)> {
    if review.loading && review.snapshot.is_none() {
        return Some((
            "Reading Git changes…",
            "Inspecting the working tree and index.".to_string(),
            false,
        ));
    }
    if let Some(error) = &review.error {
        return Some(("Unable to load Git changes", safe_text(error), true));
    }
    if review.snapshot.as_ref().is_some_and(|s| s.files.is_empty()) {
        return Some((
            "Working tree clean",
            "No staged, unstaged, or untracked changes.".to_string(),
            false,
        ));
    }
    if files.is_empty() {
        return Some((
            "No matching files",
            "Change the filter or clear your search to see more changes.".to_string(),
            false,
        ));
    }
    None
}

/// 在单行区域里画一串 span。
fn paint_line(spans: Vec<Span<'_>>, area: Rect, buf: &mut Buffer) {
    Paragraph::new(Line::from(spans)).render(area, buf);
}

/// 相对 `area` 顶部偏移 `offset` 的单行矩形；越界时高度为 0，
/// 让 ratatui 自然跳过。
fn line_rect(area: Rect, offset: u16) -> Rect {
    let visible = u16::from(offset < area.height);
    Rect {
        x: area.x,
        y: area.y.saturating_add(offset),
        width: area.width,
        height: visible,
    }
}

/// 左段靠左、右段靠右拼在同一行：空间够时用空格填满中间，否则
/// 只保留左段（右段被裁掉）。
fn joined_row(
    mut left: Vec<Span<'static>>,
    right: Vec<Span<'static>>,
    width: u16,
) -> Vec<Span<'static>> {
    let used = spans_cols(&left) + spans_cols(&right);
    if used >= width as usize {
        return left;
    }
    left.push(Span::raw(" ".repeat(width as usize - used)));
    left.extend(right);
    left
}

/// 计数文案的统一入口。
fn change_count(count: usize) -> String {
    let noun = if count == 1 { "change" } else { "changes" };
    format!("{count} {noun}")
}

/// 页头四行：徽标与总数、仓库与分支、过滤芯片、搜索框。
fn render_header(review: &DiffReview, area: Rect, buf: &mut Buffer) {
    let accent = Style::new().fg(menu_selected_color());
    let dim = Style::new().fg(tool_dim_color());
    let snapshot = review.snapshot.as_ref();
    let all_files = snapshot.map_or(&[][..], |s| s.files.as_slice());

    paint_line(
        joined_row(
            header_title(accent),
            header_totals(all_files, dim),
            area.width,
        ),
        line_rect(area, 0),
        buf,
    );
    paint_line(
        header_context(snapshot, area.width, dim, accent),
        line_rect(area, 1),
        buf,
    );
    paint_line(
        filter_chips(all_files, review, area.width, dim),
        line_rect(area, 2),
        buf,
    );
    paint_line(
        header_search(review, area.width, accent, dim),
        line_rect(area, 3),
        buf,
    );
}

/// 标题行左侧：反色徽标 + `Git changes`。
fn header_title(accent: Style) -> Vec<Span<'static>> {
    let badge_style = accent.bg(diff_pane_bg()).add_modifier(Modifier::BOLD);
    let name_style = Style::new().fg(ai_color()).add_modifier(Modifier::BOLD);
    vec![
        Span::styled(DIFF_BADGE, badge_style),
        Span::styled("  Git changes", name_style),
    ]
}

/// 标题行右侧：文件数、增删行数，以及预览被截断时的提示。
fn header_totals(files: &[DiffFile], dim: Style) -> Vec<Span<'static>> {
    let additions: usize = files.iter().map(|f| f.additions).sum();
    let deletions: usize = files.iter().map(|f| f.deletions).sum();
    let add_style = Style::new().fg(tool_diff_add_color());
    let del_style = Style::new().fg(tool_diff_del_color());
    let mut totals = Vec::with_capacity(6);
    totals.push(Span::styled(change_count(files.len()), dim));
    totals.push(Span::raw("  "));
    totals.push(Span::styled(format!("+{additions}"), add_style));
    totals.push(Span::raw("  "));
    totals.push(Span::styled(format!("−{deletions}"), del_style));
    if files.iter().any(|f| f.truncated) {
        totals.push(Span::styled(
            "  preview totals",
            Style::new().fg(status_retry_color()),
        ));
    }
    totals
}

/// 第二行：仓库根目录 · 分支（分支过长时截断并限制为宽度的三分之一）；
/// 尚未读到快照时退回 `working tree · index`。
fn header_context(
    snapshot: Option<&zeroth_fs::git_diff::DiffSnapshot>,
    width: u16,
    dim: Style,
    accent: Style,
) -> Vec<Span<'static>> {
    let Some(snapshot) = snapshot else {
        return vec![Span::styled("Working tree and index", dim)];
    };
    let branch = safe_text(&snapshot.branch);
    let branch = ellipsize(&branch, cols(&branch).min(width as usize / 3));
    let room = (width as usize).saturating_sub(cols(&branch) + cols(DIFF_SEPARATOR));
    vec![
        Span::styled(
            ellipsize(&safe_text(&snapshot.root.to_string_lossy()), room),
            dim,
        ),
        Span::styled(DIFF_SEPARATOR, dim),
        Span::styled(branch, accent),
    ]
}

/// 第四行的过滤芯片：`1 All n`、`2 Unstaged n`……窄屏只留当前过滤器，
/// 末尾加 `1–4` 提示用户还有别的可切。
fn filter_chips(
    files: &[DiffFile],
    review: &DiffReview,
    width: u16,
    dim: Style,
) -> Vec<Span<'static>> {
    // 位置枚举按界面上 1–4 的顺序，所以先排好再遍历。
    let compact = width < DIFF_COMPACT_FILTER_WIDTH;
    let mut chips = Vec::new();
    for (slot, filter) in [
        DiffFilter::All,
        DiffFilter::Unstaged,
        DiffFilter::Staged,
        DiffFilter::Untracked,
    ]
    .into_iter()
    .enumerate()
    {
        if compact && filter != review.filter {
            continue;
        }
        let count = files
            .iter()
            .filter(|f| in_section(filter, f.section))
            .count();
        let style = if filter == review.filter {
            Style::new()
                .fg(footer_focus_fg())
                .bg(menu_selected_color())
                .add_modifier(Modifier::BOLD)
        } else {
            dim
        };
        chips.push(Span::styled(
            format!(" {} {} {} ", slot + 1, filter.label(), count),
            style,
        ));
        chips.push(Span::raw(" "));
    }
    if compact {
        chips.push(Span::styled(" 1–4 filters", dim));
    }
    chips
}

/// 该分区是否属于这个过滤器。
fn in_section(filter: DiffFilter, section: DiffSection) -> bool {
    match filter {
        DiffFilter::All => true,
        DiffFilter::Untracked => section == DiffSection::Untracked,
        DiffFilter::Staged => section == DiffSection::Staged,
        DiffFilter::Unstaged => section == DiffSection::Unstaged,
    }
}

/// 第三行的搜索框：空查询时显示占位符；长查询只露出尾部；正在输入时
/// 末尾带光标；刷新中时右对齐显示提示。
fn header_search(review: &DiffReview, width: u16, accent: Style, dim: Style) -> Vec<Span<'static>> {
    let mut row = vec![Span::styled(
        " / ",
        if review.searching { accent } else { dim },
    )];
    if review.query.is_empty() && !review.searching {
        row.push(Span::styled("Filter files…   / to search", dim));
    } else {
        let query = safe_text(&review.query);
        let room = (width as usize).saturating_sub(5);
        let start = cols(&query).saturating_sub(room);
        row.push(Span::styled(column_slice(&query, start, room), accent));
        if review.searching {
            row.push(Span::styled(DIFF_CARET, accent));
        }
    }
    if review.loading {
        row = joined_row(row, vec![Span::styled("Refreshing… ", accent)], width);
    }
    row
}

/// 画一个带圆角边框与标题的面板，返回内部区域。
fn pane(area: Rect, buf: &mut Buffer, title: &str, focused: bool) -> Rect {
    let border = Style::new().fg(diff_border_color(focused));
    let title_color = if focused {
        menu_selected_color()
    } else {
        ai_color()
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(border)
        .title(Line::from(Span::styled(
            format!(" {title} "),
            Style::new().fg(title_color).add_modifier(Modifier::BOLD),
        )));
    let inner = block.inner(area);
    block.render(area, buf);
    inner
}

/// 文件导航：每项两行（状态+名称、`Unstaged · 目录`），选中项整行反色。
fn render_files(review: &DiffReview, files: &[&DiffFile], area: Rect, buf: &mut Buffer) {
    let inner = pane(area, buf, "Files", review.focus == DiffFocus::Files);
    let dim = Style::new().fg(tool_dim_color());
    paint_line(
        vec![Span::styled(format!(" {}", change_count(files.len())), dim)],
        line_rect(inner, 0),
        buf,
    );
    let body = pane_body(inner);
    let capacity = (body.height as usize / DIFF_FILE_ROWS).max(1);
    let selected = review.selected.min(files.len().saturating_sub(1));
    let start = centered_window(files.len(), selected, capacity);
    let visible = files
        .iter()
        .enumerate()
        .skip(start)
        .take(capacity)
        .enumerate();
    for (slot, (index, file)) in visible {
        let offset = (slot * DIFF_FILE_ROWS) as u16;
        if offset >= body.height {
            break;
        }
        let is_selected = index == selected;
        paint_file_entry(file, is_selected, body, offset, dim, buf);
    }
    render_scrollbar(area, start, files.len(), capacity, buf);
}

/// 导航里一条文件的上下两行。选中时先给整块铺背景，再用加粗名称与
/// 左侧标记强调；右侧在空间允许时保留 `+n −m`。
fn paint_file_entry(
    file: &DiffFile,
    is_selected: bool,
    body: Rect,
    offset: u16,
    dim: Style,
    buf: &mut Buffer,
) {
    if is_selected {
        let height = (body.height - offset).min(DIFF_FILE_ROWS as u16);
        buf.set_style(
            Rect::new(body.x, body.y + offset, body.width, height),
            Style::new().bg(resume_selected_bg()),
        );
    }
    let status = file.status.as_str();
    let color = match status {
        "A" | "?" => tool_diff_add_color(),
        "D" => tool_diff_del_color(),
        "U" => error_color(),
        "!" => status_retry_color(),
        _ => menu_selected_color(),
    };
    let marker = if is_selected { DIFF_SELECTED } else { " " };
    let name = file
        .path
        .file_name()
        .unwrap_or(file.path.as_os_str())
        .to_string_lossy();
    let counts = format!(" +{} −{} ", file.additions, file.deletions);
    let reserve = if body.width as usize > cols(&counts) + 14 {
        cols(&counts)
    } else {
        0
    };
    let room = (body.width as usize).saturating_sub(5 + reserve);
    let name_style = Style::new()
        .fg(if is_selected {
            ai_color()
        } else {
            tool_output_color()
        })
        .add_modifier(if is_selected {
            Modifier::BOLD
        } else {
            Modifier::empty()
        });
    let mut row = vec![
        Span::styled(marker, Style::new().fg(menu_selected_color())),
        Span::styled(format!(" {} ", safe_text(status)), Style::new().fg(color)),
        Span::styled(ellipsize(&safe_text(&name), room), name_style),
    ];
    if reserve > 0 {
        row = joined_row(
            row,
            vec![
                Span::styled(
                    format!(" +{}", file.additions),
                    Style::new().fg(tool_diff_add_color()),
                ),
                Span::styled(
                    format!(" −{} ", file.deletions),
                    Style::new().fg(tool_diff_del_color()),
                ),
            ],
            body.width,
        );
    }
    paint_line(row, line_rect(body, offset), buf);

    let detail = match file.path.parent().filter(|p| !p.as_os_str().is_empty()) {
        Some(parent) => format!(
            "{}{DIFF_SEPARATOR}{}",
            file.section.label(),
            safe_text(&parent.to_string_lossy())
        ),
        None => file.section.label().to_string(),
    };
    paint_line(
        vec![
            Span::styled(marker, Style::new().fg(menu_selected_color())),
            Span::styled(
                format!(
                    "    {}",
                    ellipsize(&detail, (body.width as usize).saturating_sub(5))
                ),
                dim,
            ),
        ],
        line_rect(body, offset + 1),
        buf,
    );
}

/// 补丁面板：标题行给出旧路径 → 新路径，正文从滚动位置起逐行绘制。
fn render_patch(review: &DiffReview, area: Rect, buf: &mut Buffer) {
    let inner = pane(area, buf, "Patch", review.focus == DiffFocus::Patch);
    let Some(file) = review.selected_file() else {
        return;
    };
    let dim = Style::new().fg(tool_dim_color());
    let title = match &file.old_path {
        Some(old) => format!(
            "{} → {}",
            safe_text(&old.to_string_lossy()),
            safe_text(&file.path.to_string_lossy())
        ),
        None => safe_text(&file.path.to_string_lossy()),
    };
    let path_span = Span::styled(
        format!(
            " {}",
            ellipsize(&title, (inner.width as usize).saturating_sub(2))
        ),
        Style::new().fg(ai_color()).add_modifier(Modifier::BOLD),
    );
    let section_span = Span::styled(format!(" {} ", file.section.label()), dim);
    let metadata = joined_row(vec![path_span], vec![section_span], inner.width);
    paint_line(metadata, line_rect(inner, 0), buf);
    let body = pane_body(inner);
    if file.lines.is_empty() {
        render_message(
            body,
            buf,
            "No textual changes",
            "This change has no text patch to display.",
            false,
        );
        return;
    }
    let start = review
        .scroll
        .min(file.lines.len().saturating_sub(body.height as usize));
    let digits = gutter_digits(&file.lines);
    let shown = file.lines.iter().skip(start).take(body.height as usize);
    for (row, line) in shown.enumerate() {
        let rect = line_rect(body, row as u16);
        render_patch_line(line, digits, review.horizontal, rect, buf);
    }
    render_scrollbar(area, start, file.lines.len(), body.height as usize, buf);
}

/// 面板正文区域：去掉标题占用的行。
fn pane_body(inner: Rect) -> Rect {
    Rect::new(
        inner.x,
        inner.y.saturating_add(DIFF_PANE_HEADER_ROWS),
        inner.width,
        inner.height.saturating_sub(DIFF_PANE_HEADER_ROWS),
    )
}

/// 行号槽宽度：取新旧行号里最大的位数，至少 [`DIFF_MIN_GUTTER`]。
fn gutter_digits(lines: &[DiffLine]) -> usize {
    lines
        .iter()
        .flat_map(|line| line.old_line.into_iter().chain(line.new_line))
        .max()
        .unwrap_or(1)
        .to_string()
        .len()
        .max(DIFF_MIN_GUTTER)
}

/// 各类补丁行的整行样式。
fn row_style(kind: DiffLineKind) -> Style {
    match kind {
        DiffLineKind::Context => Style::new().fg(tool_output_color()),
        DiffLineKind::Addition => Style::new()
            .fg(tool_diff_add_color())
            .bg(tool_diff_add_bg()),
        DiffLineKind::Deletion => Style::new()
            .fg(tool_diff_del_color())
            .bg(tool_diff_del_bg()),
        DiffLineKind::Header => Style::new().fg(tool_dim_color()),
        DiffLineKind::Hunk => Style::new().fg(menu_selected_color()).bg(diff_pane_bg()),
        DiffLineKind::Notice => Style::new().fg(status_retry_color()),
    }
}

/// 没有行号槽、只有正文的行（hunk 头、文件头、提示）。
fn is_bare(kind: DiffLineKind) -> bool {
    matches!(
        kind,
        DiffLineKind::Hunk | DiffLineKind::Header | DiffLineKind::Notice
    )
}

/// 单行补丁：整行先铺背景；Hunk/Header/Notice 只有正文，其余行带
/// `旧行号 新行号 │ +/-` 的固定宽行号槽。
fn render_patch_line(
    line: &DiffLine,
    digits: usize,
    horizontal: usize,
    area: Rect,
    buf: &mut Buffer,
) {
    let style = row_style(line.kind);
    buf.set_style(area, style);
    if is_bare(line.kind) {
        let room = (area.width as usize).saturating_sub(1);
        let text = column_slice(&safe_text(&line.text), horizontal, room);
        let spans = vec![Span::styled(format!(" {text}"), style)];
        paint_line(spans, area, buf);
        return;
    }
    let old = line.old_line.map_or_else(String::new, |n| n.to_string());
    let new = line.new_line.map_or_else(String::new, |n| n.to_string());
    let mark = match line.kind {
        DiffLineKind::Deletion => "−",
        DiffLineKind::Addition => "+",
        _ => " ",
    };
    let gutter = format!("{old:>digits$} {new:>digits$} {DIFF_GUTTER_SEPARATOR} {mark} ");
    let room = (area.width as usize).saturating_sub(cols(&gutter));
    let text = column_slice(&safe_text(&line.text), horizontal, room);
    // 上下文行的行号槽用暗色，其余沿用整行前景色。
    let gutter_color = match line.kind {
        DiffLineKind::Context => tool_dim_color(),
        _ => style.fg.unwrap_or_else(ai_color),
    };
    paint_line(
        vec![
            Span::styled(gutter, style.fg(gutter_color)),
            Span::styled(text, style),
        ],
        area,
        buf,
    );
}

/// 面板右缘的滚动条：按可见比例算滑块高度，按滚动位置算滑块顶部。
fn render_scrollbar(area: Rect, start: usize, total: usize, visible: usize, buf: &mut Buffer) {
    let height = area.height.saturating_sub(2) as usize;
    if area.width == 0 || height == 0 || total <= visible {
        return;
    }
    let thumb = (height * visible / total).max(1);
    let travel = (height - thumb) * start / total.saturating_sub(visible).max(1);
    for offset in 0..height {
        let active = offset >= travel && offset < travel + thumb;
        let (symbol, fg) = if active {
            (DIFF_SCROLL_THUMB, menu_selected_color())
        } else {
            (DIFF_SCROLL_TRACK, tool_dim_color())
        };
        buf.set_string(
            area.right() - 1,
            area.y + 1 + u16::try_from(offset).unwrap_or(u16::MAX),
            symbol,
            Style::new().fg(fg),
        );
    }
}

/// 居中的两行提示：标题（加粗）与说明（暗色），出错时标题用错误色。
fn render_message(area: Rect, buf: &mut Buffer, title: &str, detail: &str, error: bool) {
    let inner = area.inner(Margin::new(1, 0));
    let y = inner.height.saturating_sub(3) / 2;
    let title_color = if error {
        error_color()
    } else {
        menu_selected_color()
    };
    Paragraph::new(title)
        .alignment(Alignment::Center)
        .style(Style::new().fg(title_color).add_modifier(Modifier::BOLD))
        .render(line_rect(inner, y), buf);
    Paragraph::new(ellipsize(detail, inner.width as usize))
        .alignment(Alignment::Center)
        .style(Style::new().fg(tool_dim_color()))
        .render(line_rect(inner, y.saturating_add(2)), buf);
}

/// 页脚：上行是焦点、只读标记与位置；下行按键提示按可用宽度从详到简
/// 逐套挑选，始终保住至少一个 `Esc close`。
fn render_footer(review: &DiffReview, count: usize, area: Rect, rows: usize, buf: &mut Buffer) {
    let dim = Style::new().fg(tool_dim_color());
    let focus = match review.focus {
        DiffFocus::Files => "Files focus",
        DiffFocus::Patch => "Patch focus",
    };
    let mut left = vec![
        Span::styled(format!(" {focus}"), Style::new().fg(menu_selected_color())),
        Span::styled(DIFF_SEPARATOR, dim),
        Span::styled("read-only", dim),
    ];
    if count > 0 {
        left.push(Span::styled(
            format!(
                "{DIFF_SEPARATOR}{}/{}",
                review.selected.min(count - 1) + 1,
                count
            ),
            dim,
        ));
    }
    let mut right = Vec::new();
    if let Some(file) = review.selected_file() {
        if file.truncated {
            right.push(Span::styled(
                "Preview limited  ",
                Style::new().fg(status_retry_color()),
            ));
        }
        let start = review.scroll.min(file.lines.len().saturating_sub(rows));
        let end = (start + rows).min(file.lines.len());
        if !file.lines.is_empty() {
            right.push(Span::styled(
                format!("{}–{end}/{} ", start + 1, file.lines.len()),
                dim,
            ));
        }
    }
    paint_line(joined_row(left, right, area.width), line_rect(area, 0), buf);
    paint_line(hint_spans(review, area.width, dim), line_rect(area, 1), buf);
}

/// 按显示宽度挑选最完整的一套按键提示；连最简一套都放不下时只留
/// `Esc`，保证关闭提示永不被截断。
fn hint_spans(review: &DiffReview, width: u16, dim: Style) -> Vec<Span<'static>> {
    // 从最完整的一套往下试，第一套放得下就用它。
    const SEARCH_HINTS: &[&[(&str, &str)]] = &[
        &[
            ("Type", " filter files"),
            ("Enter", " apply"),
            ("Esc", " cancel"),
        ],
        &[("Enter", " apply"), ("Esc", " cancel")],
        &[("Esc", " cancel")],
    ];
    const BROWSE_HINTS: &[&[(&str, &str)]] = &[
        &[
            ("Tab", " pane"),
            ("↑↓/jk", " move"),
            ("←→", " pan"),
            ("[ ]", " file"),
            ("n/N", " hunk"),
            ("/", " search"),
            ("1–4", " filter"),
            ("r", " refresh"),
            ("q/Esc", " close"),
        ],
        &[
            ("Tab", " pane"),
            ("↑↓", " move"),
            ("n/N", " hunk"),
            ("/", " search"),
            ("r", " refresh"),
            ("Esc", " close"),
        ],
        &[
            ("Tab", " pane"),
            ("↑↓", " move"),
            ("/", " search"),
            ("r", " refresh"),
            ("Esc", " close"),
        ],
        &[("Tab", " pane"), ("/", " search"), ("Esc", " close")],
        &[("Tab", " pane"), ("Esc", " close")],
        &[("Esc", " close")],
    ];
    let candidates = if review.searching {
        SEARCH_HINTS
    } else {
        BROWSE_HINTS
    };
    let hints = candidates
        .iter()
        .copied()
        .find(|set| hint_width(set) <= width as usize)
        .unwrap_or(&[("Esc", "")]);
    let key_style = Style::new().fg(ai_color());
    let mut spans = vec![Span::raw(" ")];
    for (position, (key, label)) in hints.iter().enumerate() {
        if position != 0 {
            spans.push(Span::styled(DIFF_SEPARATOR, dim));
        }
        spans.push(Span::styled(*key, key_style));
        spans.push(Span::styled(*label, dim));
    }
    spans
}

/// 一套提示在屏幕上占的列数：前导空格、按键与标签、以及中间的竖线。
fn hint_width(hints: &[(&str, &str)]) -> usize {
    let body: usize = hints
        .iter()
        .map(|(key, label)| cols(key) + cols(label))
        .sum();
    1 + body + hints.len().saturating_sub(1) * cols(DIFF_SEPARATOR)
}

/// 控制字符按字面显示，绝不把仓库内容当终端命令执行；制表符保留为
/// [`CODE_TAB_WIDTH`] 个空格，换行与回车转义成可见文本。
fn safe_text(text: &str) -> String {
    let mut safe = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch == '\t' {
            safe.extend(std::iter::repeat_n(' ', CODE_TAB_WIDTH));
        } else if ch == '\n' {
            safe.push_str("\\n");
        } else if ch == '\r' {
            safe.push_str("\\r");
        } else if ch.is_control() {
            safe.extend(ch.escape_default());
        } else {
            safe.push(ch);
        }
    }
    safe
}

/// 从显示列 `start` 起截取 `width` 列：左侧被切掉的宽字素剩下的宽度
/// 补空格，保持列网格完整，也不吐出半个字形。
fn column_slice(text: &str, start: usize, width: usize) -> String {
    let limit = start.saturating_add(width);
    let mut out = String::new();
    let mut column = 0usize;
    for grapheme in text.graphemes(true) {
        if column >= limit {
            break;
        }
        let after = column + cols(grapheme);
        let whole = column >= start && after <= limit;
        if whole {
            out.push_str(grapheme);
        } else if after > start && column < limit {
            // 宽字素被窗口边缘切开时，缺失的部分补空格。
            let covered = after.min(limit) - column.max(start);
            out.extend(std::iter::repeat_n(' ', covered));
        }
        column = after;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeroth_fs::git_diff::DiffSnapshot;

    /// 构造一条补丁行。
    fn patch_line(
        kind: DiffLineKind,
        old: Option<usize>,
        new: Option<usize>,
        text: &str,
    ) -> DiffLine {
        DiffLine {
            kind,
            old_line: old,
            new_line: new,
            text: text.to_string(),
        }
    }

    /// 一份只有一个文件、一行删一行增的默认审阅快照。
    fn review_fixture() -> DiffReview {
        let patch = "@@ -1,2 +1,2 @@\n fn main() {\n-old_call();\n+new_call();\n";
        let suite = DiffFile {
            path: "src/worker.rs".into(),
            old_path: None,
            section: DiffSection::Unstaged,
            status: "M".to_string(),
            additions: 1,
            deletions: 1,
            lines: zeroth_fs::git_diff::parse_patch(patch),
            truncated: false,
        };
        let mut review = DiffReview::default();
        review.snapshot.replace(DiffSnapshot {
            root: "/workspace/engine".into(),
            branch: "feature/review".to_string(),
            files: vec![suite],
        });
        review
    }

    /// 把审阅页画进新缓冲区。
    fn paint(review: &DiffReview, area: Rect) -> Buffer {
        let mut buf = Buffer::empty(area);
        render_review(review, area, &mut buf);
        buf
    }

    /// 整屏文本，按显示列逐格读取（宽字符只读一次）。
    fn screen_text(buf: &Buffer) -> String {
        (buf.area.y..buf.area.bottom())
            .map(|row| row_text(buf, row))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// 单行文本，跳过每个符号占用的完整列宽。
    fn row_text(buf: &Buffer, row: u16) -> String {
        let mut text = String::new();
        let mut x = buf.area.x;
        while x < buf.area.right() {
            let symbol = buf[(x, row)].symbol();
            text.push_str(symbol);
            x += cols(symbol).max(1) as u16;
        }
        text
    }

    #[test]
    fn horizontal_pan_preserves_wide_and_combining_graphemes() {
        // 宽字素被窗口边缘切开时补空格，绝不输出半个字形。
        let cases = [
            ("a界b", 0usize, 2usize, "a "),
            ("a界e\u{301}xyz", 2, 4, " e\u{301}xy"),
            ("a👩‍💻b", 1, 2, "👩‍💻"),
            ("anything", usize::MAX, 10, ""),
        ];
        for (text, start, width, want) in cases {
            assert_eq!(
                column_slice(text, start, width),
                want,
                "pan {text:?} at {start} for {width} columns"
            );
        }
    }

    #[test]
    fn repository_control_characters_are_visible_instead_of_terminal_sequences() {
        let escaped = safe_text("\u{1b}[31m\tfile\nname\r");
        assert_eq!(escaped, "\\u{1b}[31m    file\\nname\\r");
        assert_eq!(
            safe_text("plain 世界"),
            "plain 世界",
            "ordinary text passes"
        );
    }

    #[test]
    fn patch_rows_keep_gutters_fixed_and_tint_the_whole_row() {
        let area = Rect::new(0, 0, 40, 1);
        let mut buf = Buffer::empty(area);
        let row = patch_line(DiffLineKind::Addition, None, Some(42), "prefix界end");
        render_patch_line(&row, 3, 6, area, &mut buf);
        let painted = row_text(&buf, 0);
        assert!(painted.contains("42 │ + 界end"), "{painted}");
        assert_eq!(buf[(0, 0)].bg, tool_diff_add_bg(), "left edge tinted");
        assert_eq!(buf[(39, 0)].bg, tool_diff_add_bg(), "right edge tinted");
    }

    #[test]
    fn complete_view_shows_repository_filters_file_context_and_patch() {
        let text = screen_text(&paint(&review_fixture(), Rect::new(0, 0, 120, 28)));
        let expected = [
            "Git changes",
            "4 Untracked 0",
            "feature/review",
            "3 Staged 0",
            "1 All 1",
            "2 Unstaged 1",
            "Files",
            "Patch",
            "src/worker.rs",
            "worker.rs",
            "Unstaged · src",
            "new_call();",
            "old_call();",
            "Files focus",
            "read-only",
            "refresh",
            "n/N",
        ];
        for needle in expected {
            assert!(text.contains(needle), "missing {needle:?}:\n{text}");
        }
    }

    #[test]
    fn compact_view_gives_the_focused_pane_the_full_width() {
        let area = Rect::new(0, 0, 56, 20);
        let mut review = review_fixture();
        let files = screen_text(&paint(&review, area));
        assert!(files.contains("Files"), "the file pane is shown");
        assert!(!files.contains("old_call"), "the patch pane is hidden");
        review.focus = DiffFocus::Patch;
        let patch = screen_text(&paint(&review, area));
        assert!(patch.contains("Patch focus"));
        assert!(patch.contains("old_call"), "the patch pane takes the width");
        assert!(!patch.contains("Files focus"), "the file pane yields");
    }

    #[test]
    fn resizing_preserves_a_complete_close_hint() {
        let review = review_fixture();
        for width in [120, 64, 80, 32, 14, 48, 56] {
            let buf = paint(&review, Rect::new(0, 0, width, 20));
            let hint = row_text(&buf, 18);
            assert!(hint.contains("Esc close"), "at width {width}: {hint}");
        }
    }

    #[test]
    fn empty_clean_loading_and_failed_states_are_distinct() {
        let area = Rect::new(0, 0, 90, 24);
        let mut review = review_fixture();
        // 搜索没有匹配。
        review.query = "does-not-exist".to_string();
        assert!(
            screen_text(&paint(&review, area)).contains("No matching files"),
            "a query that matches nothing"
        );
        // 工作区干净。
        review.snapshot.as_mut().unwrap().files.clear();
        assert!(
            screen_text(&paint(&review, area)).contains("Working tree clean"),
            "an empty snapshot"
        );
        // 第一次读取。
        review.snapshot = None;
        review.loading = true;
        assert!(
            screen_text(&paint(&review, area)).contains("Reading Git changes…"),
            "loading without a snapshot"
        );
        // Git 报错。
        review.loading = false;
        review.error = Some("Git is unavailable".to_string());
        let failed = screen_text(&paint(&review, area));
        assert!(failed.contains(diff_unable_title()), "{failed}");
        assert!(failed.contains("Git is unavailable"), "{failed}");
    }

    #[test]
    fn scrolling_renders_only_the_patch_viewport() {
        let area = Rect::new(0, 0, 120, 24);
        let mut review = review_fixture();
        review.snapshot.as_mut().unwrap().files[0].lines = (0..100)
            .map(|n| {
                patch_line(
                    DiffLineKind::Context,
                    Some(n + 1),
                    Some(n + 1),
                    &format!("source_row_{n:03}"),
                )
            })
            .collect();
        review.scroll = 50;
        let text = screen_text(&paint(&review, area));
        let last = 50 + diff_body_rows(area) - 1;
        assert!(!text.contains("source_row_049"), "nothing above the window");
        assert!(text.contains("source_row_050"), "the window opens at 50");
        assert!(
            text.contains(&format!("source_row_{last:03}")),
            "the window reaches its last row"
        );
        assert!(
            !text.contains(&format!("source_row_{:03}", last + 1)),
            "nothing below the window"
        );
    }

    #[test]
    fn large_old_line_numbers_keep_additions_and_deletions_aligned() {
        let mut review = review_fixture();
        review.snapshot.as_mut().unwrap().files[0].lines = vec![
            patch_line(DiffLineKind::Deletion, Some(10_000), None, "old_source"),
            patch_line(DiffLineKind::Addition, None, Some(1), "new_source"),
        ];
        let text = screen_text(&paint(&review, Rect::new(0, 0, 120, 24)));
        let old_row = text.lines().find(|row| row.contains("old_source")).unwrap();
        let new_row = text.lines().find(|row| row.contains("new_source")).unwrap();
        let old = old_row.find("old_source").unwrap();
        let new = new_row.find("new_source").unwrap();
        // 比较终端列而不是 UTF-8 字节位置：删除标记是三字节的减号，
        // 而新增标记是 ASCII。
        assert_eq!(cols(&old_row[..old]), cols(&new_row[..new]));
    }

    #[test]
    fn tiny_patch_and_empty_states_fit_without_panicking() {
        let mut review = review_fixture();
        for (width, height) in (0..20u16).flat_map(|w| (0..12u16).map(move |h| (w, h))) {
            let area = Rect::new(0, 0, width, height);
            let mut buf = Buffer::empty(area);
            render_message(area, &mut buf, "Working tree clean", "No changes", false);
            let (_, body, _) = regions(area);
            assert_eq!(
                diff_body_rows(area),
                body.height.saturating_sub(3) as usize,
                "body rows at {width}x{height}"
            );
            render_review(&review, area, &mut buf);
            review.focus = DiffFocus::Patch;
            render_review(&review, area, &mut buf);
        }
    }
}
