//! 断网提示行（`docs/providers/offline.md`）：后端等待一个连不上的连接时，
//! 状态行下方会挂一行，用的正是工具输出的那条缩进槽——先是一圈涟漪动画，
//! 然后说明哪台主机失联、请求会自行重发，以及已经失败了几次。
//!
//! ```text
//! ⣤⣀⣀⣀⣀⣀⣀⣀ Waiting for internet… (2m 3s · ↑ 42 tokens · offline for 1m 10s · esc to interrupt)
//!   ⎿  ((·))  No connection to api.venice.ai — trying again · 14 attempts
//! ```
//!
//! **仅存在于实时区**，和它顶掉的提示行一样：这一行归流式条带所有，别处不构造，
//! 因此随等待结束而消失，从不进入回滚缓冲、Ctrl+O 转录或 rollout。显示哪段等待
//! 由 `App` 上的纯状态决定（[`App::offline`]——会话视图里看被查看的 agent，
//! 否则看主回合）；本模块只负责排版。

use super::layout::strip_has_status;
use super::theme::*;
use super::wrap::{blend_color, cols};
use super::*;
use zeroth_model::status::OfflineInfo;

/// `app` 在 `width` 下占用的条带行数：连接正常即为 0，否则恰为
/// `status_offline_lines` 的行数。这是该行在
/// [`hang_rows`](super::layout::hang_rows) 中的份额，与待办清单、提示行一起
/// 被 `live_height`/`live_layout`/`cursor_position` 依次穿过。
#[must_use]
pub fn offline_rows(app: &App, width: u16) -> u16 {
    let painted = status_offline_lines(app, width);
    u16::try_from(painted.len()).unwrap_or(u16::MAX)
}

/// `app` 在 `width` 下要画到状态行下方的内容：等待期间为断网行，否则为空。
/// 由 [`App::offline`] 拍板，预留行数与实际绘制因此出自同一个答案。涟漪的
/// 相位取状态行自己的时钟（回合已用时长，或被查看 agent 的运行时），两者
/// 因而同步跳动。
pub(super) fn status_offline_lines(app: &App, width: u16) -> Vec<Line<'static>> {
    if !strip_has_status(app) {
        return Vec::new();
    }
    match app.offline() {
        None => Vec::new(),
        Some(outage) => offline_lines(outage, strip_clock(app), width),
    }
}

/// 条带上状态行所跑的时钟：会话视图里是被查看 agent 的运行时，
/// 否则是主回合的已用时长。
fn strip_clock(app: &App) -> Duration {
    if let Some(run) = app.viewed_agent() {
        return run.runtime;
    }
    match app.status() {
        Some(status) => status.elapsed,
        None => Duration::ZERO,
    }
}

/// 断网行里两种墨色：`dim` 画槽线、尾巴与正文，`lit` 只点亮主机名。
struct RowInks {
    dim: Style,
    lit: Style,
}

/// 把 `outage` 排成挂在状态行下的若干行，时间点为 `elapsed`：`⎿` 槽线、
/// 当下这一帧涟漪（[`ripple_spans`]）、一小段间隔，然后是
/// `No connection to {host} — trying again · {n} attempts`——主机名用警告琥珀色，
/// 其余暗色。句子在自己那一列内折行，主机名过长或终端过窄时多占几行，
/// 而不会截掉末尾。
#[must_use]
pub fn offline_lines(outage: &OfflineInfo, elapsed: Duration, width: u16) -> Vec<Line<'static>> {
    let inks = RowInks {
        dim: Style::new().fg(tool_dim_color()),
        lit: Style::new().fg(status_offline_color()),
    };
    let ripple = ripple_spans(elapsed);
    let indent = lead_columns();
    let sentence = format!(
        "{}{}{}{}",
        offline_row_lead(),
        outage.host,
        offline_row_tail(),
        attempts_text(outage.attempts)
    );
    let rows = wrap_text(&sentence, text_column(width, indent));
    rows.into_iter()
        .enumerate()
        .map(|(index, row)| row_line(index, &row, &outage.host, indent, &ripple, &inks))
        .collect()
}

/// 正文列之前的引导宽度：槽线、第一帧涟漪，再加一段间隔。
fn lead_columns() -> usize {
    cols(TOOL_RESULT_PREFIX) + cols(OFFLINE_FRAMES[0]) + cols(OFFLINE_RIPPLE_GAP)
}

/// 引导之后留给正文的折行宽度，至少一列，免得 `wrap_text` 收到 0。
fn text_column(width: u16, indent: usize) -> u16 {
    let free = usize::from(width).saturating_sub(indent).max(1);
    u16::try_from(free).unwrap_or(u16::MAX)
}

/// 拼出第 `index` 行：首行带槽线与涟漪，续行只补等宽的空白缩进；
/// 随后是正文，主机名在出现的那一行被点亮。
fn row_line(
    index: usize,
    row: &str,
    host: &str,
    indent: usize,
    ripple: &[Span<'static>],
    inks: &RowInks,
) -> Line<'static> {
    let mut spans: Vec<Span<'static>> = Vec::with_capacity(ripple.len() + 2);
    if index == 0 {
        spans.push(Span::styled(TOOL_RESULT_PREFIX.to_string(), inks.dim));
        spans.extend(ripple.iter().cloned());
        spans.push(Span::raw(OFFLINE_RIPPLE_GAP.to_string()));
    } else {
        spans.push(Span::raw(" ".repeat(indent)));
    }
    spans.extend(lit_once(row, host, inks.dim, inks.lit));
    Line::from(spans)
}

/// `{n} attempt` / `{n} attempts`。
fn attempts_text(attempts: u32) -> String {
    offline_attempts(attempts)
}

/// `row` 用 `base` 上色，其中第一次出现的 `needle` 换成 `lit`——主机名落在
/// 哪一行就在哪一行点亮（被折成两截的主机名保持底色，断开的半截名字没什么
/// 可指的）。
fn lit_once(row: &str, needle: &str, base: Style, lit: Style) -> Vec<Span<'static>> {
    let Some(range) = highlight_range(row, needle) else {
        return vec![Span::styled(row.to_string(), base)];
    };
    let mut spans = Vec::with_capacity(3);
    if range.start > 0 {
        spans.push(Span::styled(row[..range.start].to_string(), base));
    }
    spans.push(Span::styled(row[range.clone()].to_string(), lit));
    if range.end < row.len() {
        spans.push(Span::styled(row[range.end..].to_string(), base));
    }
    spans
}

/// `needle` 在 `row` 中首次出现的字节区间；空针或不命中都返回 `None`。
fn highlight_range(row: &str, needle: &str) -> Option<std::ops::Range<usize>> {
    if needle.is_empty() {
        return None;
    }
    let start = row.find(needle)?;
    Some(start..start + needle.len())
}

/// `elapsed` 时刻的涟漪帧，每个单元格一个 span：圆点在警告琥珀色上，外圈
/// 按与圆点的距离、每格向暗色淡去 [`OFFLINE_RING_FADE`]，空白保持原样。
/// 相位由状态行的时钟驱动（[`spinner_spans`](super::status::spinner_spans)
/// 的规则），因此测试中可复现，也会随循环的重绘一起前进。
pub(super) fn ripple_spans(elapsed: Duration) -> Vec<Span<'static>> {
    let frame = OFFLINE_FRAMES[frame_index(elapsed)];
    let cells: Vec<char> = frame.chars().collect();
    let centre = cells.iter().position(|&c| c == '·').unwrap_or(0);
    cells
        .iter()
        .enumerate()
        .map(|(cell, &ch)| ripple_cell(ch, cell.abs_diff(centre)))
        .collect()
}

/// 当前该播第几帧：按 [`OFFLINE_FRAME_INTERVAL`] 计时，取模循环。
fn frame_index(elapsed: Duration) -> usize {
    let interval = OFFLINE_FRAME_INTERVAL.as_millis().max(1);
    let ticks = elapsed.as_millis() / interval;
    usize::try_from(ticks).unwrap_or(0) % OFFLINE_FRAMES.len()
}

/// 涟漪中的一格：空白不着色，字符按 `distance` 淡出。
fn ripple_cell(ch: char, distance: usize) -> Span<'static> {
    if ch == ' ' {
        return Span::raw(ch.to_string());
    }
    #[allow(clippy::cast_precision_loss)] // 只有几格
    let alpha = (1.0 - distance as f32 * OFFLINE_RING_FADE).max(0.0);
    Span::styled(
        ch.to_string(),
        Style::new().fg(blend_color(status_offline_color(), tool_dim_color(), alpha)),
    )
}
