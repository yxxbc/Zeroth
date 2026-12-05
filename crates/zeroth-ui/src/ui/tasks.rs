//! 任务工具的实时清单（`docs/tools/task-tools.md`）——这些调用本身不提交
//! 任何单元格，这块条状区域就是它们的全部显示。它有两套装扮，选哪套只取决于
//! 当前是否有回合在运行：
//!
//! **回合内**，任务行挂在工具栏的 spinner 下，计划读起来就是模型此刻正在
//! 推进的事：
//!
//! ```text
//! (  ●•· ) Setting up project structure… (25s · esc to interrupt)
//!   ⎿  ◼ Set up project structure
//!      ◻ Write core logic › blocked by #1
//! ```
//!
//! **空闲时**，同样的行移到输入框上方，并带一行独立的计数（Claude Code 的
//! `isStandalone` 任务列表），这样还有活没干完的计划在用户思考下一步时依然
//! 可见——此时没有 spinner 可供悬挂：
//!
//! ```text
//!   1 tasks (0 done, 1 open)
//!   ◻ Review demo output with user
//! ```
//!
//! **已完成**的计划两种形态都不出现：它在回合边界整体退休
//! （`App::retire_finished_tasks`），所以这里无需记住“已经结束”。

use super::layout::strip_has_status;
use super::theme::*;
use super::wrap::{cols, truncate_cols};
use super::*;
use zeroth_state::tasks::{Task, TaskStatus, TaskStore};

/// `app` 在 `width` 下清单占用的条状行数——没有列表时为 0，否则正好是
/// `task_lines` 的行数（回合内的行，或空闲块的一行计数加若干行）。
/// 这是 `render_strip` 绘制所需的成对高度值，会像排队行那样穿过
/// `live_height`/`live_layout`/`cursor_position`，让边框与光标始终坐稳。
#[must_use]
pub fn task_rows(app: &App, width: u16) -> u16 {
    u16::try_from(task_lines(app, width).len()).unwrap_or(u16::MAX)
}

/// `app` 在 `width` 下的清单行：主回合运行时是工具栏的行，空闲时是独立
/// 计数行加任务行；列表为空时什么都不画——得益于回合边界的退休机制，
/// 这正好是已完成计划留下的状态。
///
/// **子代理会话视图**显示的是该代理自己的流，从不显示主列表，因此这里
/// 同样渲染为空。
pub(super) fn task_lines(app: &App, width: u16) -> Vec<Line<'static>> {
    if app.viewed_agent().is_some() || app.tasks().is_empty() {
        return Vec::new();
    }
    if strip_has_status(app) {
        return checklist_lines(app.tasks(), width);
    }
    idle_task_lines(app.tasks(), width)
}

/// 空闲时的**独立**块：Claude Code 的暗色计数行
/// `1 tasks (0 done, 1 open)`（数字加粗，有任务在跑时中间插入
/// `N in progress`），下面是与回合内清单相同的行，只是按输入框的内缩对齐，
/// 而不是挂在没有 spinner 的 `⎿` 栏上。
#[must_use]
pub fn idle_task_lines(store: &TaskStore, width: u16) -> Vec<Line<'static>> {
    if store.is_empty() {
        return Vec::new();
    }
    let mut lines = vec![task_count_line(store)];
    lines.extend(task_rows_lines(store, width, TASK_IDLE_INDENT));
    lines
}

/// 计数行：`{total} tasks ({done} done[, {n} in progress], {open} open)`，
/// 整体暗色、数字加粗（Claude Code 的独立页头）。永不按单复数变化
/// （固定 `1 tasks`），与参考实现一致。
fn task_count_line(store: &TaskStore) -> Line<'static> {
    let counts = store.counts();
    let dim = Style::new().fg(tool_dim_color());
    let bold = dim.add_modifier(Modifier::BOLD);
    let mut spans = vec![
        Span::styled(TASK_IDLE_INDENT.to_string(), dim),
        Span::styled(counts.total.to_string(), bold),
        Span::styled(tasks_total_label().to_string(), dim),
        Span::styled(counts.completed.to_string(), bold),
        Span::styled(tasks_done_label().to_string(), dim),
    ];
    let progress =
        (counts.in_progress > 0).then_some((counts.in_progress, tasks_in_progress_label()));
    for (count, label) in progress
        .into_iter()
        .chain([(counts.open, tasks_open_label())])
    {
        spans.push(Span::styled(count.to_string(), bold));
        spans.push(Span::styled(label.to_string(), dim));
    }
    Line::from(spans)
}

/// 一个任务在截断排序里的位置（列表超出 [`TASK_MAX_ROWS`] 时按 Claude
/// Code 的优先级）：正在做的优先，其次是可以开始的，再其次是被卡住的，
/// 最后是已完成的。
fn priority(store: &TaskStore, task: &Task) -> usize {
    match task.status {
        TaskStatus::InProgress => 0,
        TaskStatus::Pending if store.open_blockers(task).is_empty() => 1,
        TaskStatus::Pending => 2,
        TaskStatus::Completed => 3,
    }
}

/// `store` 的清单：每个任务一行 `⎿` 栏——`◻` 待办、`◼` 进行中（青色字形、
/// 加粗主题）、`✔` 已完成（绿色字形、暗色删除线主题）——并在任务有**未完成**
/// 阻塞项时附暗色 `› blocked by #1` 后缀。主题单行截断（`…`）。超过
/// `TASK_MAX_ROWS` 时保留高优先级任务，其余折进一行暗色
/// `… +N pending` 摘要。
#[must_use]
pub fn checklist_lines(store: &TaskStore, width: u16) -> Vec<Line<'static>> {
    task_rows_lines(store, width, TOOL_RESULT_PREFIX)
}

/// 任务行本体，前缀为 `prefix`——回合内是 `⎿` 栏，空闲时是普通缩进。
/// 两种装扮共享它，因此字形、样式、截断与 `TASK_MAX_ROWS` 折叠绝不会
/// 产生差异。
fn task_rows_lines(store: &TaskStore, width: u16, prefix: &'static str) -> Vec<Line<'static>> {
    let (visible, hidden) = split_by_cap(store);
    let mut lines: Vec<Line<'static>> = visible
        .iter()
        .enumerate()
        .map(|(i, task)| task_row(store, task, i, width, prefix))
        .collect();
    if !hidden.is_empty() {
        lines.push(hidden_summary_row(&hidden, lines.len(), prefix));
    }
    lines
}

/// 按上限把任务分成“保留”与“折叠”两组。未超限时原样返回；超限时按
/// 优先级**稳定**排序（同优先级保持 id 顺序），截下前 `TASK_MAX_ROWS` 个。
fn split_by_cap<'a>(store: &'a TaskStore) -> (Vec<&'a Task>, Vec<&'a Task>) {
    let tasks = store.tasks();
    if tasks.len() <= TASK_MAX_ROWS {
        return (tasks.iter().collect(), Vec::new());
    }
    let mut ordered: Vec<&Task> = tasks.iter().collect();
    ordered.sort_by_key(|task| priority(store, task));
    let hidden = ordered.split_off(TASK_MAX_ROWS);
    (ordered, hidden)
}

/// 把超出上限的任务折成一行暗色
/// `… +2 in progress, 3 pending, 1 completed`（只点名实际存在的状态）。
fn hidden_summary_row(hidden: &[&Task], index: usize, prefix: &'static str) -> Line<'static> {
    let labels = [
        (TaskStatus::InProgress, task_status_in_progress()),
        (TaskStatus::Pending, task_status_pending()),
        (TaskStatus::Completed, task_status_completed()),
    ];
    let parts: Vec<String> = labels
        .into_iter()
        .filter_map(|(status, label)| {
            let count = hidden.iter().filter(|t| t.status == status).count();
            (count > 0).then(|| format!("{count} {label}"))
        })
        .collect();
    let mut line = gutter_prefix(index, prefix);
    line.push(Span::styled(
        format!("… +{}", parts.join(", ")),
        Style::new().fg(tool_dim_color()),
    ));
    Line::from(line)
}

/// 行首前缀，暗色：首行是 `prefix` 本身，后续行是等宽的空白——回合内
/// 复现 `⎿` 拐角的几何（[`TOOL_RESULT_PREFIX`]），空闲时是普通内缩
/// （[`TASK_IDLE_INDENT`]，本身已是空白，所以重复也完全一样）。
fn gutter_prefix(index: usize, prefix: &'static str) -> Vec<Span<'static>> {
    let lead = match index {
        0 => prefix.to_string(),
        _ => " ".repeat(cols(prefix)),
    };
    vec![Span::styled(lead, Style::new().fg(tool_dim_color()))]
}

/// 单个任务的行：栏前缀、状态字形、主题，以及存在未完成阻塞项时的暗色
/// `› blocked by #1, #2` 后缀。
fn task_row(
    store: &TaskStore,
    task: &Task,
    index: usize,
    width: u16,
    prefix: &'static str,
) -> Line<'static> {
    let blockers = store.open_blockers(task);
    let suffix = blocker_suffix(&blockers);
    let (glyph, glyph_style, subject_style) = task_dress(task, blockers.is_empty());
    // 每个任务只占一行：主题截断（`…`），字形、主题与后缀总能放进宽度。
    let fixed = cols(prefix) + cols(glyph) + 1 + cols(&suffix);
    let avail = usize::from(width).saturating_sub(fixed).max(1);
    let subject = if cols(&task.subject) > avail {
        format!("{}…", truncate_cols(&task.subject, avail.saturating_sub(1)))
    } else {
        task.subject.clone()
    };
    let mut spans = gutter_prefix(index, prefix);
    spans.push(Span::styled(format!("{glyph} "), glyph_style));
    spans.push(Span::styled(subject, subject_style));
    if !suffix.is_empty() {
        spans.push(Span::styled(suffix, Style::new().fg(tool_dim_color())));
    }
    Line::from(spans)
}

/// 未完成阻塞项的暗色后缀；没有阻塞项时为空串。
fn blocker_suffix(blockers: &[u64]) -> String {
    if blockers.is_empty() {
        return String::new();
    }
    let ids: Vec<String> = blockers.iter().map(|id| format!("#{id}")).collect();
    format!(
        " {TASK_BLOCKED_MARKER}{}{}",
        task_blocked_by(),
        ids.join(", ")
    )
}

/// 任务的状态装扮：字形、字形样式与主题样式。被阻塞的待办整体转暗，
/// 进行中的主题加粗，已完成的主旨加删除线。
fn task_dress(task: &Task, unblocked: bool) -> (&'static str, Style, Style) {
    match task.status {
        TaskStatus::Pending if !unblocked => (
            TASK_PENDING_GLYPH,
            Style::new().fg(tool_dim_color()),
            Style::new().fg(tool_dim_color()),
        ),
        TaskStatus::Pending => (TASK_PENDING_GLYPH, Style::new(), Style::new()),
        TaskStatus::InProgress => (
            TASK_IN_PROGRESS_GLYPH,
            Style::new().fg(task_in_progress_color()),
            Style::new().add_modifier(Modifier::BOLD),
        ),
        TaskStatus::Completed => (
            TASK_COMPLETED_GLYPH,
            Style::new().fg(task_completed_color()),
            Style::new()
                .fg(tool_dim_color())
                .add_modifier(Modifier::CROSSED_OUT),
        ),
    }
}
