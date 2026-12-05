//! hook 运行单元格：轮次两端钩子说过的话。内联时折叠成
//! `● Ran 1 Stop hook`，在 Ctrl+O 里展开（见 `docs/tools/hooks.md`
//! 的 *The hook-run cell*）。
//!
//! 它沿用工具单元格的装束：按结果着色的圆点、圆点下以 `⎿` 开头的行
//! ——每行自带转角，续行挂在正文之下（[`gutter_row`]）——以及输出折叠
//! （`docs/ui/long-lines.md`）。内容一律来自 runner 构造的 [`HookReport`]，
//! 本模块不擅自增删一个字。

use std::borrow::Cow;

use zeroth_model::hooks::{HookReport, HookSaid};

use super::assistant::expand_code_tabs;
use super::file_cell::gutter_row;
use super::theme::*;
use super::wrap::{cols, wrap_output};
use super::*;

/// 单元格正文换行前的一行：文字本身，以及它穿的颜色。
struct Row<'a> {
    text: Cow<'a, str>,
    color: Color,
}

impl<'a> Row<'a> {
    /// 由一条钩子发言生成的行。feedback、stop、message 都算钩子的输出，
    /// 用输出色；context 来自模型而非用户，压暗；钩子出错则标红。
    fn from_said(said: &'a HookSaid) -> Self {
        Self::under(said, Cow::Borrowed(said.row()))
    }

    /// 换一种措辞表达 `said` 的行——即它挂在自己钩子行下面时的那句话
    /// （[`zeroth_model::hooks::RanHook::row_under`]）——颜色照旧。
    fn under(said: &HookSaid, text: Cow<'a, str>) -> Self {
        let color = match said {
            HookSaid::Stopped(_) | HookSaid::Feedback(_) | HookSaid::Message(_) => {
                tool_output_color()
            }
            HookSaid::Context { .. } => tool_dim_color(),
            HookSaid::Error(_) => tool_fail_color(),
        };
        Self { text, color }
    }

    /// 配置问题的行：和出错的钩子一样标红。
    fn from_warning(text: &'a str) -> Self {
        Self {
            text: Cow::Borrowed(text),
            color: tool_fail_color(),
        }
    }

    /// 把这一行按 `width` 折成显示行：首行占用自己的 `⎿` 转角，其余
    /// 挂在正文下方。制表符先展开成空格，与工具输出一致——否则制表符
    /// 画出来什么都不占。
    fn wrap(&self, width: u16) -> Vec<Line<'static>> {
        wrap_output(&expand_code_tabs(&self.text), width)
            .into_iter()
            .enumerate()
            .map(|(i, text)| gutter_row(i, text, Some(self.color)))
            .collect()
    }
}

/// 一行正文在 `⎿` 槽位旁可用的换行宽度。
fn text_width(width: u16) -> u16 {
    width
        .saturating_sub(u16::try_from(cols(TOOL_RESULT_PREFIX)).unwrap_or(u16::MAX))
        .max(1)
}

/// 单元格的表头：圆点（所有钩子都干净跑完——包括 block——为绿色，有钩子
/// 出错则为红色）后面跟 `Ran {n} {event} hook(s)`，数量加粗；折叠状态下
/// 再缀上暗色的 `(ctrl+o to expand)` 提示，因为折叠必然藏起了钩子本身。
/// 宽度够时并排画成一行；终端太窄就折到圆点下方——滚屏里提交的行若超出
/// 终端宽度，边缘会被切掉。提示同样是暗色，能跟上最后一行就接在后面，
/// 否则另起若干行。
fn cell_header(report: &HookReport, width: u16, collapsed: bool) -> Vec<Line<'static>> {
    let ink = if report.failed() {
        tool_fail_color()
    } else {
        tool_ok_color()
    };
    let dot = super::tool::bullet_span(ink, None, TOOL_BULLET);
    let muted = Style::new().fg(tool_dim_color());
    let total = report.hooks.len();
    let tail = hook_cell_rest(&report.event, total);
    let expand = if collapsed { expand_hint() } else { "" };
    let available = width.saturating_sub(BULLET_WIDTH).max(1);
    let caption = format!("{}{total}{tail}", hook_cell_ran());
    if cols(&caption) + cols(expand) <= usize::from(available) {
        let mut spans = vec![
            dot,
            Span::raw(hook_cell_ran().to_string()),
            Span::styled(total.to_string(), Style::new().add_modifier(Modifier::BOLD)),
            Span::raw(tail),
        ];
        if collapsed {
            spans.push(Span::styled(expand.to_string(), muted));
        }
        return vec![Line::from(spans)];
    }
    let mut wrapped: Vec<Vec<Span<'static>>> = wrap_output(&caption, available)
        .into_iter()
        .map(|row| vec![Span::raw(row.trim_end().to_string())])
        .collect();
    if collapsed {
        let used = wrapped.last().map_or(0, |spans| {
            spans.iter().map(|span| cols(&span.content)).sum::<usize>()
        });
        match wrapped.last_mut() {
            Some(spans) if used + cols(expand) <= usize::from(available) => {
                spans.push(Span::styled(expand.to_string(), muted));
            }
            _ => wrapped.extend(
                wrap_output(expand.trim_start(), available)
                    .into_iter()
                    .map(|row| vec![Span::styled(row.trim_end().to_string(), muted)]),
            ),
        }
    }
    wrapped
        .into_iter()
        .enumerate()
        .map(|(i, spans)| {
            let lead = if i == 0 {
                dot.clone()
            } else {
                Span::raw(INDENT.to_string())
            };
            Line::from(std::iter::once(lead).chain(spans).collect::<Vec<_>>())
        })
        .collect()
}

/// 折叠单元格底部的暗色 `… +N lines` 行——工具单元格的折叠行，但不带
/// `(ctrl+o to expand)`：表头已经写过了。
fn folded_tail(hidden: usize) -> Line<'static> {
    let muted = Style::new().fg(tool_dim_color());
    Line::from(vec![
        Span::styled(TOOL_MORE_PREFIX.to_string(), muted),
        Span::styled(format!("+{hidden} lines"), muted),
    ])
}

/// **折叠**后的单元格，内联提交进滚屏：先是表头，再按影响从大到小列出
/// 生效的内容——stop、让 agent 继续跑的 feedback、context、message，最后
/// 是出错的部分和配置问题（[`HookReport::collapsed`]）。每行都像工具输出
/// 那样折叠：显示行超过 `TOOL_FOLD_ROWS + 1` 时，留下前 `TOOL_FOLD_ROWS`
/// 行，其余用 `… +N lines` 一行计数。折叠以行为单位而非整个正文，否则
/// 一个长行会把后面的行折出视野——红色圆点下面可能就是被藏起来的错误。
#[must_use]
pub fn hook_report_lines(report: &HookReport, width: u16) -> Vec<Line<'static>> {
    let mut out = cell_header(report, width, true);
    let body = report.collapsed().into_iter().map(Row::from_said).chain(
        report
            .warnings
            .iter()
            .map(|warning| Row::from_warning(warning)),
    );
    for row in body {
        let display = row.wrap(text_width(width));
        if display.len() <= TOOL_FOLD_ROWS + 1 {
            out.extend(display);
        } else {
            let shed = display.len() - TOOL_FOLD_ROWS;
            out.extend(display.into_iter().take(TOOL_FOLD_ROWS));
            out.push(folded_tail(shed));
        }
    }
    out
}

/// **展开**后的单元格，出现在 Ctrl+O 转录里：按顺序列出每个跑过的钩子
/// ——命令与耗时、它所在的 `hooks.json` 配置——再列出该钩子说了什么：
/// context 行后面跟它补充的文本，error 行则省略上一行已经给出的名字
/// （[`zeroth_model::hooks::RanHook::row_under`]）；最后是配置问题。
/// 这里从不折叠。
pub(super) fn hook_report_full_lines(report: &HookReport, width: u16) -> Vec<Line<'static>> {
    let limit = text_width(width);
    let muted = Some(tool_dim_color());
    let mut out = cell_header(report, width, false);
    for hook in &report.hooks {
        let ran = format!("{} ({})", hook.command, hook_duration(hook.millis));
        let mut head = wrap_output(&expand_code_tabs(&ran), limit);
        if let Some(config) = &hook.config {
            head.extend(wrap_output(
                &format!("{}{config}", hook_cell_config()),
                limit,
            ));
        }
        out.extend(
            head.into_iter()
                .enumerate()
                .map(|(i, text)| gutter_row(i, text, muted)),
        );
        for said in &hook.said {
            out.extend(Row::under(said, hook.row_under(said)).wrap(limit));
            if let HookSaid::Context { text, .. } = said {
                out.extend(
                    wrap_output(&expand_code_tabs(text), limit)
                        .into_iter()
                        .map(|text| gutter_row(1, text, muted)),
                );
            }
        }
    }
    for warning in &report.warnings {
        out.extend(Row::from_warning(warning).wrap(limit));
    }
    out
}

/// 钩子的运行时长，挑最易读的单位：不足一秒写 `412ms`；不足一分钟写
/// 十分之一秒（`1.2s`，截断而非四舍五入，所以 `59.9s` 不会读成
/// `60.0s`）；再长就用状态栏的 `1m 5s`。
pub(super) fn hook_duration(millis: u64) -> String {
    if millis < 1_000 {
        format!("{millis}ms")
    } else if millis < 60_000 {
        format!("{}.{}s", millis / 1_000, millis % 1_000 / 100)
    } else {
        format_elapsed(millis / 1_000)
    }
}
