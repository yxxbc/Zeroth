//! 只读的 `/context` 页，见 `docs/architecture/context-usage.md`。
//!
//! 沿用 `/donate` 页的框架——同一族系的横线、两列内缩、高亮行上的 `❯`、各页
//! 共用的标题装扮、暗色提示——内容则是屏上这段对话的上下文窗口：
//!
//! - 一行**副标题**，写明模型与窗口的占用率；占用率接近会话自动压缩的门槛时，
//!   先转琥珀、再转红；
//! - 一条**标尺**代表整个窗口，每个类别一段，长度即它占的份额，颜色各自不同，
//!   其后是剩余空间与自动压缩预留的斜纹头部（[`allot_cells`]——剩余空间替每段
//!   零头垫付可见的那一格，于是没有哪段替别人买单）；
//! - 一份**图例**——色块、标签、token 数与份额，各列对齐——高亮行的**明细**
//!   （它的组成部分，从大到小，各配一条以最大者为刻度的条）宽终端上列在右侧，
//!   窄终端上放在下方；
//! - **服务端**报回来的数：最后一次请求、它的缓存命中率（以计量条表示），以及
//!   启动以来的全部请求（子 agent 视图里则是该 agent 自己的）。
//!
//! [`context_usage_lines`] 逐行拼出整个带框页面，高度因此由内容决定、就是
//! `lines.len()`——终端太矮时，取它那几级短页中第一个放得下的。

use super::header::{page_title_line, page_title_spans};
use super::model_view::{compact_page, list_window, model_placeholder_row, model_rule};
use super::theme::*;
use super::wrap::{clamp_spans, cols, ellipsize, wrap_text};
use super::*;

use zeroth_app::app::{ContextUsagePage, ContextUsageRow};
use zeroth_model::context_usage::{Category, Part, Slice, UsageLedger, cache_share};
use zeroth_model::events::TokenUsage;
use zeroth_model::tools::PathDisplay;

/// 页面要显示的一切，每次构造时从屏上对话里取一次：主会话的，或所查看
/// 子 agent 的。
struct UsageGauge<'a> {
    page: &'a ContextUsagePage,
    rows: Vec<ContextUsageRow>,
    window: Option<u64>,
    threshold: Option<u64>,
    total: u64,
    model: Option<String>,
    last: Option<TokenUsage>,
    ledger: UsageLedger,
    ledger_label: &'static str,
    agent: bool,
    /// 会话的文件路径显示规则，文档类路径按它展示。
    paths: &'a PathDisplay,
}

impl<'a> UsageGauge<'a> {
    /// 页面的全部输入，按屏上会话取值；页面关闭时 `None`。
    fn of(app: &'a App) -> Option<Self> {
        let page = app.menus.context_usage.as_ref()?;
        let run = app.viewed_agent();
        let session_model = app
            .host
            .session
            .as_ref()
            .map(|session| session.model.clone())
            .filter(|model| !model.is_empty());
        let model = match run {
            Some(_) => app
                .viewed_agent_model()
                .map(str::to_string)
                .or(session_model),
            None => session_model,
        };
        let (last, ledger, ledger_label) = match run {
            Some(run) => (run.last_usage, run.usage, CONTEXT_USAGE_THIS_AGENT),
            None => (
                app.last_usage(),
                app.usage_since_launch(),
                CONTEXT_USAGE_SINCE_LAUNCH,
            ),
        };
        let total = u64::try_from(page.breakdown.total()).unwrap_or(u64::MAX);
        Some(Self {
            page,
            rows: app.context_usage_rows(),
            window: app.context_usage_window(),
            threshold: app.context_usage_threshold(),
            total,
            model,
            last,
            ledger,
            ledger_label,
            agent: run.is_some(),
            paths: app.path_display(),
        })
    }

    /// 距离会话自我压缩还剩多少——没有门槛时，则是距离窗口填满还剩多少。
    fn free(&self) -> u64 {
        match (self.window, self.threshold) {
            (Some(_), Some(threshold)) => threshold.saturating_sub(self.total),
            (Some(window), None) => window.saturating_sub(self.total),
            (None, _) => 0,
        }
    }

    /// 门槛之后、对话尚未吃掉的预留头部。
    fn reserved(&self) -> u64 {
        match (self.window, self.threshold) {
            (Some(window), Some(threshold)) => window.saturating_sub(self.total.max(threshold)),
            _ => 0,
        }
    }

    /// 图例某行的 token 数。
    fn tokens(&self, row: ContextUsageRow) -> u64 {
        match row {
            ContextUsageRow::Slice(category) => self
                .page
                .breakdown
                .slice(category)
                .map_or(0, |slice| u64::try_from(slice.tokens).unwrap_or(u64::MAX)),
            ContextUsageRow::Free => self.free(),
            ContextUsageRow::AutoCompact => self.reserved(),
        }
    }

    /// 份额的分母：知道窗口就用窗口，否则用合计。
    fn whole(&self) -> u64 {
        self.window.unwrap_or(self.total)
    }
}

/// token 数，按页脚仪表与收据的读法做人性化。
fn token_text(tokens: u64) -> String {
    format_token_count(usize::try_from(tokens).unwrap_or(usize::MAX))
}

/// `part` 占 `whole` 的百分比，保留一位小数——非零的零头写 `<0.1%`，
/// 于是 160 token 的系统提示永远不会被读成 `0.0%`。
fn share_text(part: u64, whole: u64) -> String {
    if whole == 0 {
        return "0.0%".to_string();
    }
    let percent = part as f64 * 100.0 / whole as f64;
    if part > 0 && percent < 0.05 {
        "<0.1%".to_string()
    } else {
        format!("{percent:.1}%")
    }
}

/// 缓存占比取整后的百分数，但绝不说谎说满或全无：会进位成 100% 的写 `>99%`,
/// 会舍成 0% 的写 `<1%`。
fn cache_percent(share: f64) -> String {
    let percent = share * 100.0;
    let rounds_to_none = share > 0.0 && percent < 0.5;
    let rounds_to_all = share < 1.0 && percent >= 99.5;
    if rounds_to_none {
        "<1%".to_string()
    } else if rounds_to_all {
        ">99%".to_string()
    } else {
        format!("{percent:.0}%")
    }
}

/// `text` 右侧补空格，补到 `width` 显示列。
fn pad_right(text: &str, width: usize) -> String {
    format!("{text}{}", " ".repeat(width.saturating_sub(cols(text))))
}

/// `text` 在 `width` 显示列内右对齐。
fn pad_left(text: &str, width: usize) -> String {
    format!("{}{text}", " ".repeat(width.saturating_sub(cols(text))))
}

/// 把 `spans` 裁到 `width` 列（裁掉时末尾带 `…`）——页面每一行都过的闸门，
/// 因此没有一行会宽过终端。
fn clip(spans: Vec<Span<'static>>, width: usize) -> Vec<Span<'static>> {
    clamp_spans(spans, width).spans
}

/// 一行的三种装扮：标签、色块与颜色，一次查齐。
struct RowInk {
    label: &'static str,
    swatch: &'static str,
    color: Color,
}

/// 图例某行的装扮。
fn row_ink(row: ContextUsageRow) -> RowInk {
    match row {
        ContextUsageRow::Slice(category) => RowInk {
            label: category.label(),
            swatch: CONTEXT_USAGE_SWATCH,
            color: context_usage_color(category),
        },
        ContextUsageRow::Free => RowInk {
            label: CONTEXT_USAGE_FREE_LABEL,
            swatch: CONTEXT_USAGE_FREE_SWATCH,
            color: context_usage_free_color(),
        },
        ContextUsageRow::AutoCompact => RowInk {
            label: CONTEXT_USAGE_RESERVED_LABEL,
            swatch: CONTEXT_USAGE_RESERVED_SWATCH,
            color: context_usage_reserved_color(),
        },
    }
}

/// 标题下那行副标题：`{model} · ≈{total} of {window} tokens ({share})`——
/// 窗口未满时份额用暗色，越过 [`CONTEXT_USAGE_WARN_SHARE`] 转琥珀，越过
/// 自动压缩门槛转红——或者窗口未知时 `{model} · ≈{total} tokens · window
/// unknown`。
fn subtitle(gauge: &UsageGauge<'_>, width: u16) -> Line<'static> {
    let dim = Style::new().fg(model_meta_color());
    let mut spans = vec![Span::raw(MODEL_INDENT)];
    if let Some(model) = &gauge.model {
        spans.push(Span::styled(
            model.clone(),
            Style::new().fg(model_id_color()),
        ));
        spans.push(Span::styled(" · ", dim));
    }
    spans.extend(fill_spans(gauge));
    clamp_spans(spans, width as usize)
}

/// 矮终端下把页头并成一行：先标题装扮，再窗口占用率——比标尺与模型名都更
/// 耐得住压缩。
fn compact_header(gauge: &UsageGauge<'_>, width: u16) -> Line<'static> {
    let dim = Style::new().fg(model_meta_color());
    let mut spans = vec![Span::raw(MODEL_INDENT)];
    spans.extend(page_title_spans(CONTEXT_USAGE_TITLE));
    spans.push(Span::styled(" · ", dim));
    spans.extend(fill_spans(gauge));
    clamp_spans(spans, width as usize)
}

/// `≈{total} of {window} tokens ({share})`，或 `≈{total} tokens · window
/// unknown`——副标题的数字部分，与 [`compact_header`] 共用。
fn fill_spans(gauge: &UsageGauge<'_>) -> Vec<Span<'static>> {
    let dim = Style::new().fg(model_meta_color());
    let estimate = Span::styled(
        format!("{CONTEXT_USAGE_ESTIMATE_MARK}{}", token_text(gauge.total)),
        Style::new().fg(ai_color()).add_modifier(Modifier::BOLD),
    );
    let mut spans = vec![estimate];
    match gauge.window {
        Some(window) => {
            spans.push(Span::styled(usage_of_window(&token_text(window)), dim));
            let share_color = Style::new().fg(fill_color(gauge, window));
            spans.push(Span::styled(share_text(gauge.total, window), share_color));
            spans.push(Span::styled(")", dim));
        }
        None => spans.push(Span::styled(
            format!(" tokens · {CONTEXT_USAGE_WINDOW_UNKNOWN}"),
            dim,
        )),
    }
    spans
}

/// 副标题份额的颜色，对 `window` token 的窗口——和页脚仪表用的是同一条填充
/// 规则（[`context_fill_color`]），底色是副标题的暗色。
fn fill_color(gauge: &UsageGauge<'_>, window: u64) -> Color {
    context_fill_color(gauge.total, window, gauge.threshold).unwrap_or_else(model_meta_color)
}

/// 把 `cells` 格按 `sizes` 分掉，每份按**自己**的份额——它占全体的比例四舍
/// 五入到格——因此一段的长度配得上它的大小，无论前面排了多少段，也随它增长。
/// 非零的份在格子够每份都露脸时至少得一格，零份得一格不剩。`slack` 那一份——
/// 剩余空间，也就是别的份分完剩下的——吃掉舍入的余缺，于是某个零头可见的那一
/// 格是剩余空间让出来的，绝不是邻座让的；超出剩余空间能给的范围（或没有
/// slack、或它为 0）时，最长的一段一格一格地交出或补上差额。各格之和恒等于
/// `cells`（所有份都为 0 时自然为 0）。
pub(super) fn allot_cells(sizes: &[u64], cells: usize, slack: Option<usize>) -> Vec<usize> {
    let sum: u128 = sizes.iter().map(|&size| u128::from(size)).sum();
    if sum == 0 || cells == 0 {
        return vec![0; sizes.len()];
    }
    let visible = sizes.iter().filter(|&&size| size > 0).count() <= cells;
    let mut out = proportional_shares(sizes, cells, sum, visible);
    if let Some(index) = slack.filter(|&i| sizes.get(i).is_some_and(|&size| size > 0)) {
        let rest: usize = out.iter().sum::<usize>() - out[index];
        out[index] = cells
            .saturating_sub(rest)
            .max(usize::from(visible && sizes[index] > 0));
    }
    balance_cells(&mut out, sizes, cells, visible);
    out
}

/// 第一轮：每份按 `size / sum × cells` 四舍五入，并守住非零份的最少一格。
fn proportional_shares(sizes: &[u64], cells: usize, sum: u128, visible: bool) -> Vec<usize> {
    let scale = cells as u128;
    sizes
        .iter()
        .map(|&size| {
            // round(size / sum × cells)，全程整数。
            let share = (u128::from(size) * scale * 2 + sum) / (sum * 2);
            let share = usize::try_from(share).unwrap_or(cells);
            share.max(usize::from(visible && size > 0))
        })
        .collect()
}

/// 最后一步：把与 `cells` 的差额一格一格地抹平，每次挑改动最小的那一份——
/// 最长的那段（并列时取较大的份，再并列取靠后者）；往外给时，只挑还在底线
/// 之上的。
fn balance_cells(out: &mut [usize], sizes: &[u64], cells: usize, visible: bool) {
    let floor = |i: usize| usize::from(visible && sizes[i] > 0);
    let mut total: usize = out.iter().sum();
    while total != cells {
        let over = total > cells;
        let pick = (0..sizes.len())
            .filter(|&i| !over || out[i] > floor(i))
            .max_by_key(|&i| (out[i], sizes[i]));
        let Some(longest) = pick else {
            break;
        };
        if over {
            out[longest] -= 1;
            total -= 1;
        } else {
            out[longest] += 1;
            total += 1;
        }
    }
}

/// 标尺的一段：长度、字形、颜色。
struct BarSegment {
    size: u64,
    glyph: &'static str,
    color: Color,
}

/// 代表整个窗口的标尺，宽为页面宽度去掉两侧内缩：每个类别一段，长度即它占
/// 窗口的份额，用它的颜色、按请求携带的顺序排列；其后是剩余空间（`░`）——
/// 类别与头部让出来的部分——以及斜纹的预留头部（`╱`）。窗口未知时按合计的
/// 比例画；一点都没统计时为空。
fn bar_line(gauge: &UsageGauge<'_>, width: u16) -> Line<'static> {
    let cells = (width as usize)
        .saturating_sub(2 * cols(MODEL_INDENT))
        .max(1);
    let mut segments: Vec<BarSegment> = gauge
        .page
        .breakdown
        .slices
        .iter()
        .map(|slice| BarSegment {
            size: u64::try_from(slice.tokens).unwrap_or(u64::MAX),
            glyph: CONTEXT_USAGE_BAR_USED,
            color: context_usage_color(slice.category),
        })
        .collect();
    // 剩余空间就是其余各段让出来的，所以舍入的余缺——以及每段零头可见的
    // 那一格——都落在它头上。
    let slack = gauge.window.map(|_| segments.len());
    if gauge.window.is_some() {
        segments.push(BarSegment {
            size: gauge.free(),
            glyph: CONTEXT_USAGE_BAR_FREE,
            color: context_usage_free_color(),
        });
        segments.push(BarSegment {
            size: gauge.reserved(),
            glyph: CONTEXT_USAGE_BAR_RESERVED,
            color: context_usage_reserved_color(),
        });
    }
    let sizes: Vec<u64> = segments.iter().map(|segment| segment.size).collect();
    let mut spans = vec![Span::raw(MODEL_INDENT)];
    if sizes.iter().all(|&size| size == 0) {
        let empty = CONTEXT_USAGE_BAR_FREE.repeat(cells);
        spans.push(Span::styled(
            empty,
            Style::new().fg(context_usage_free_color()),
        ));
    } else {
        let shares = allot_cells(&sizes, cells, slack);
        for (segment, count) in segments.iter().zip(shares) {
            if count > 0 {
                spans.push(Span::styled(
                    segment.glyph.repeat(count),
                    Style::new().fg(segment.color),
                ));
            }
        }
    }
    Line::from(clip(spans, width as usize))
}

/// 图例的一行：行、token 文本、份额文本。
struct LegendEntry {
    row: ContextUsageRow,
    tokens: String,
    share: String,
}

/// 图例的各行——`{❯ }{swatch} {label}  {tokens}  {share}`，标签补白、数字右对
/// 齐，于是每行的列都对齐——以及它占的列数。高亮行整行点亮为强调色、标签加粗
/// （调色板的整行规则）；其余行保持柔和墨色，份额更暗。终端窄到放不下份额列时
/// 整列舍去。
fn legend(gauge: &UsageGauge<'_>, width: u16) -> (Vec<Vec<Span<'static>>>, usize) {
    let entries: Vec<LegendEntry> = gauge
        .rows
        .iter()
        .map(|&row| {
            let tokens = gauge.tokens(row);
            LegendEntry {
                row,
                tokens: token_text(tokens),
                share: share_text(tokens, gauge.whole()),
            }
        })
        .collect();
    let label_w = entries
        .iter()
        .map(|entry| cols(row_ink(entry.row).label))
        .max()
        .unwrap_or(0);
    let tokens_w = entries
        .iter()
        .map(|entry| cols(&entry.tokens))
        .max()
        .unwrap_or(0);
    let share_w = entries
        .iter()
        .map(|entry| cols(&entry.share))
        .max()
        .unwrap_or(0);
    let gap = CONTEXT_USAGE_COLUMN_GAP;
    let lead = cols(MODEL_INDENT) + cols(HOOKS_MARKER) + cols(CONTEXT_USAGE_SWATCH) + 1;
    let with_share = lead + label_w + cols(gap) + tokens_w + cols(gap) + share_w;
    let show_share = with_share <= width as usize;
    let legend_w = if show_share {
        with_share
    } else {
        lead + label_w + cols(gap) + tokens_w
    };
    let rows = entries
        .iter()
        .map(|entry| legend_row(entry, gauge, label_w, tokens_w, share_w, show_share, width))
        .collect();
    (rows, legend_w)
}

/// 图例的一行，按是否高亮取强调或柔和的两套墨色。
fn legend_row(
    entry: &LegendEntry,
    gauge: &UsageGauge<'_>,
    label_w: usize,
    tokens_w: usize,
    share_w: usize,
    show_share: bool,
    width: u16,
) -> Vec<Span<'static>> {
    let ink = row_ink(entry.row);
    let highlighted = entry.row == gauge.page.selected;
    let accent = Style::new().fg(model_selected_color());
    let id = Style::new().fg(model_id_color());
    let (marker, marker_ink, label_ink, tokens_ink, share_ink) = if highlighted {
        (
            HOOKS_MARKER,
            accent,
            accent.add_modifier(Modifier::BOLD),
            accent,
            accent,
        )
    } else {
        (
            "  ",
            Style::default(),
            id,
            id,
            Style::new().fg(model_meta_color()),
        )
    };
    let mut spans = vec![
        Span::raw(MODEL_INDENT),
        Span::styled(marker.to_string(), marker_ink),
        Span::styled(ink.swatch.to_string(), Style::new().fg(ink.color)),
        Span::raw(" "),
        Span::styled(pad_right(ink.label, label_w), label_ink),
        Span::raw(CONTEXT_USAGE_COLUMN_GAP),
        Span::styled(pad_left(&entry.tokens, tokens_w), tokens_ink),
    ];
    if show_share {
        spans.push(Span::raw(CONTEXT_USAGE_COLUMN_GAP));
        spans.push(Span::styled(pad_left(&entry.share, share_w), share_ink));
    }
    clip(spans, width as usize)
}

/// 高亮行的明细，最多 `max_rows` 行、每行不超过 `room` 列：一行标题——类别
/// 用它的颜色，后跟它装了几样东西——下面是它的组成部分，从大到小；只剩两行
/// 位置时，则解释这两行的含义。
fn detail(gauge: &UsageGauge<'_>, room: usize, max_rows: usize) -> Vec<Vec<Span<'static>>> {
    if max_rows == 0 || room == 0 {
        return Vec::new();
    }
    match gauge.page.selected {
        ContextUsageRow::Slice(category) => slice_detail(gauge, category, room, max_rows),
        ContextUsageRow::Free => free_detail(gauge, room, max_rows),
        ContextUsageRow::AutoCompact => reserved_detail(gauge, room, max_rows),
    }
}

/// 类别行及其组成部分的明细。
fn slice_detail(
    gauge: &UsageGauge<'_>,
    category: Category,
    room: usize,
    max_rows: usize,
) -> Vec<Vec<Span<'static>>> {
    let dim = Style::new().fg(model_meta_color());
    let color = context_usage_color(category);
    let slice = gauge.page.breakdown.slice(category);
    let items = slice.map_or(0, |slice| slice.items);
    let (one, many) = category.unit();
    let noun = if items == 1 { one } else { many };
    let mut rows = vec![clip(
        vec![
            Span::styled(
                category.label().to_string(),
                Style::new().fg(color).add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!(" · {items} {noun}"), dim),
        ],
        room,
    )];
    match slice.filter(|slice| !slice.parts.is_empty()) {
        // 文档路径按文件工具标题里的显示规则展示（`docs/tools/tools.md`
        // *Path display*）；计数仍按区段自己的名字。
        Some(slice) if category == Category::ProjectDocs => {
            let shown = Slice {
                parts: slice
                    .parts
                    .iter()
                    .map(|part| Part {
                        label: gauge.paths.display(&part.label),
                        tokens: part.tokens,
                    })
                    .collect(),
                ..slice.clone()
            };
            rows.extend(part_rows(&shown, color, room, max_rows - 1));
        }
        Some(slice) => rows.extend(part_rows(slice, color, room, max_rows - 1)),
        None if category == Category::Messages => {
            rows.extend(wrapped_rows(CONTEXT_USAGE_NOTHING_YET, room, max_rows - 1));
        }
        None => {}
    }
    rows
}

/// 剩余空间行的明细：标题，然后是含义说明。
fn free_detail(gauge: &UsageGauge<'_>, room: usize, max_rows: usize) -> Vec<Vec<Span<'static>>> {
    let heading = Style::new()
        .fg(model_id_color())
        .add_modifier(Modifier::BOLD);
    let rows = vec![clip(
        vec![Span::styled(CONTEXT_USAGE_FREE_LABEL, heading)],
        room,
    )];
    let threshold = gauge.threshold.map(token_text);
    let text = context_usage_free_text(
        &token_text(gauge.free()),
        threshold.as_deref(),
        gauge
            .threshold
            .is_some_and(|threshold| gauge.total >= threshold),
        !gauge.agent,
    );
    [rows, wrapped_rows(&text, room, max_rows - 1)].concat()
}

/// 预留头部行的明细：标题，得知窗口与门槛后解释门槛前后的关系。
fn reserved_detail(
    gauge: &UsageGauge<'_>,
    room: usize,
    max_rows: usize,
) -> Vec<Vec<Span<'static>>> {
    let heading = Style::new()
        .fg(model_id_color())
        .add_modifier(Modifier::BOLD);
    let mut rows = vec![clip(
        vec![Span::styled(CONTEXT_USAGE_RESERVED_LABEL, heading)],
        room,
    )];
    if let (Some(window), Some(threshold)) = (gauge.window, gauge.threshold) {
        let text = context_usage_headroom_text(
            &token_text(window.saturating_sub(threshold)),
            &token_text(threshold),
        );
        rows.extend(wrapped_rows(&text, room, max_rows - 1));
    }
    rows
}

/// 区段各组成部分的行，最多 `max_rows` 行：`{label}  {tokens}  {bar}`，条用
/// 类别色，以最大的那部分为刻度。部分多于行数时，尾巴折成一行暗色
/// `… N more`，带着它们的合计。
fn part_rows(slice: &Slice, color: Color, room: usize, max_rows: usize) -> Vec<Vec<Span<'static>>> {
    if max_rows == 0 {
        return Vec::new();
    }
    let fold = slice.parts.len() > max_rows;
    let shown = if fold {
        max_rows - 1
    } else {
        slice.parts.len()
    };
    let folded: usize = slice.parts[shown..].iter().map(|part| part.tokens).sum();
    let more = usage_more(slice.parts.len() - shown);
    let fold_tokens = token_text(folded as u64);
    let tokens: Vec<String> = slice.parts[..shown]
        .iter()
        .map(|part| token_text(part.tokens as u64))
        .collect();
    let gap = cols(CONTEXT_USAGE_COLUMN_GAP);
    let tokens_w = tokens
        .iter()
        .map(|t| cols(t))
        .chain(fold.then(|| cols(&fold_tokens)))
        .max()
        .unwrap_or(0);
    let labels_w = slice.parts[..shown]
        .iter()
        .map(|part| cols(&part.label))
        .chain(fold.then(|| cols(&more)))
        .max()
        .unwrap_or(0);
    let label_w = labels_w.min(room.saturating_sub(gap + tokens_w)).max(1);
    let bar_room = room
        .saturating_sub(label_w + gap + tokens_w + gap)
        .min(CONTEXT_USAGE_PART_BAR_MAX);
    let largest = slice.parts.first().map_or(1, |part| part.tokens.max(1));
    let dim = Style::new().fg(model_meta_color());
    let mut rows: Vec<Vec<Span<'static>>> = slice.parts[..shown]
        .iter()
        .zip(&tokens)
        .map(|(part, tokens)| {
            part_row(
                part,
                tokens,
                color,
                &RowFit {
                    label_w,
                    tokens_w,
                    bar_room,
                    largest,
                    room,
                },
            )
        })
        .collect();
    if fold {
        rows.push(clip(
            vec![
                Span::styled(pad_right(&ellipsize(&more, label_w), label_w), dim),
                Span::raw(CONTEXT_USAGE_COLUMN_GAP),
                Span::styled(pad_left(&fold_tokens, tokens_w), dim),
            ],
            room,
        ));
    }
    rows
}

/// 一条组成部分那一行放得下的东西：各列的宽度、条的余量、最宽的一条，以及
/// 整行能占的列数。收在一起，`part_row` 就不必带八个参数。
struct RowFit {
    label_w: usize,
    tokens_w: usize,
    bar_room: usize,
    largest: usize,
    room: usize,
}

/// 一条组成部分：补白的标签、右对齐的 token 数，以及——放得下时——一条按
/// 相对长度画的条。
fn part_row(part: &Part, tokens: &str, color: Color, fit: &RowFit) -> Vec<Span<'static>> {
    let RowFit {
        label_w,
        tokens_w,
        bar_room,
        largest,
        room,
    } = *fit;
    let mut spans = vec![
        Span::styled(
            pad_right(&ellipsize(&part.label, label_w), label_w),
            Style::new().fg(model_id_color()),
        ),
        Span::raw(CONTEXT_USAGE_COLUMN_GAP),
        Span::styled(pad_left(tokens, tokens_w), Style::new().fg(ai_color())),
    ];
    if bar_room > 0 {
        #[allow(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss
        )]
        let length = ((part.tokens as f64 / largest as f64) * bar_room as f64)
            .round()
            .clamp(1.0, bar_room as f64) as usize;
        spans.push(Span::raw(CONTEXT_USAGE_COLUMN_GAP));
        spans.push(Span::styled(
            CONTEXT_USAGE_PART_BAR.repeat(length),
            Style::new().fg(color),
        ));
    }
    clip(spans, room)
}

/// `text` 折进 `room` 列，暗色，最多 `max_rows` 行。
fn wrapped_rows(text: &str, room: usize, max_rows: usize) -> Vec<Vec<Span<'static>>> {
    let width = u16::try_from(room).unwrap_or(u16::MAX).max(1);
    wrap_text(text, width)
        .into_iter()
        .take(max_rows)
        .map(|row| vec![Span::styled(row, Style::new().fg(model_meta_color()))])
        .collect()
}

/// 明细保留多少。
#[derive(Clone, Copy, PartialEq, Eq)]
enum DetailRoom {
    /// 完整：宽时列在图例右侧，高度取图例与 [`CONTEXT_USAGE_DETAIL_PARTS`]
    /// 部分的较大者；窄时放在下方，同样那么多部分。
    Whole,
    /// 窄时放在图例下方 [`CONTEXT_USAGE_DETAIL_COMPACT_PARTS`] 部分；宽时列在
    /// 右侧，但不比图例高。
    Compact,
    /// 只在宽时无代价地列在右侧；下方什么都不放。
    Beside,
}

impl DetailRoom {
    /// 放在图例下方时保留的部分数；不放（`Beside`）为 `None`。
    fn beneath(self) -> Option<usize> {
        match self {
            Self::Whole => Some(CONTEXT_USAGE_DETAIL_PARTS),
            Self::Compact => Some(CONTEXT_USAGE_DETAIL_COMPACT_PARTS),
            Self::Beside => None,
        }
    }

    /// 列在图例右侧时的高度，以图例行数为准。
    fn beside_height(self, legend_len: usize) -> usize {
        match self {
            Self::Whole => legend_len.max(CONTEXT_USAGE_DETAIL_PARTS + 1),
            Self::Compact | Self::Beside => legend_len,
        }
    }
}

/// 图例与明细作为页面块：宽到能并排放时合成一块（明细在图例右侧），否则图例
/// 一块、放得下时明细另起一块放在下方。
fn body(gauge: &UsageGauge<'_>, width: u16, room: DetailRoom) -> Vec<Vec<Line<'static>>> {
    let (legend, legend_w) = legend(gauge, width);
    if fits_beside(width, legend_w) {
        let detail_rows = room.beside_height(legend.len());
        return vec![with_detail_beside(
            gauge,
            legend,
            legend_w,
            width,
            detail_rows,
        )];
    }
    let legend_block: Vec<Line<'static>> = legend.into_iter().map(Line::from).collect();
    let Some(parts) = room.beneath() else {
        return vec![legend_block];
    };
    // 放在图例下方时，明细与色块列对齐。
    let indent = format!("{MODEL_INDENT}{}", " ".repeat(cols(HOOKS_MARKER)));
    let inner = (width as usize).saturating_sub(cols(&indent));
    let detail_block = detail(gauge, inner, parts + 1)
        .into_iter()
        .map(|row| {
            let mut spans = vec![Span::raw(indent.clone())];
            spans.extend(row);
            Line::from(spans)
        })
        .collect();
    vec![legend_block, detail_block]
}

/// 终端够不够宽，把明细放在 `legend_w` 列的图例右侧？
fn fits_beside(width: u16, legend_w: usize) -> bool {
    width >= CONTEXT_USAGE_SIDE_BY_SIDE_MIN_COLS
        && legend_w + cols(CONTEXT_USAGE_PANEL_GAP) + CONTEXT_USAGE_DETAIL_MIN_COLS
            <= width as usize
}

/// 图例各行，把高亮行的明细（最多 `detail_rows` 行）放在面板间隔之后的右侧。
fn with_detail_beside(
    gauge: &UsageGauge<'_>,
    legend: Vec<Vec<Span<'static>>>,
    legend_w: usize,
    width: u16,
    detail_rows: usize,
) -> Vec<Line<'static>> {
    let panel_gap = cols(CONTEXT_USAGE_PANEL_GAP);
    let detail = detail(
        gauge,
        (width as usize).saturating_sub(legend_w + panel_gap),
        detail_rows,
    );
    (0..legend.len().max(detail.len()))
        .map(|index| {
            let mut spans = legend.get(index).cloned().unwrap_or_default();
            if let Some(row) = detail.get(index) {
                let used: usize = spans.iter().map(|span| cols(&span.content)).sum();
                let fill = legend_w.saturating_sub(used) + panel_gap;
                spans.push(Span::raw(" ".repeat(fill)));
                spans.extend(row.iter().cloned());
            }
            Line::from(spans)
        })
        .collect()
}

/// 图例的窗口——最多 `max` 行，骑着高亮项（[`list_window`]）——返回上方藏了
/// 几行、窗口内的行、下方藏了几行；终端够宽时高亮行的明细就列在窗内各行右侧，
/// 高度不超过窗口。紧凑页把它铺在标题行与提示之间（[`compact_page`]）。
fn legend_window(
    gauge: &UsageGauge<'_>,
    width: u16,
    max: usize,
) -> (usize, Vec<Line<'static>>, usize) {
    let (legend, legend_w) = legend(gauge, width);
    let selected = gauge
        .rows
        .iter()
        .position(|row| *row == gauge.page.selected)
        .unwrap_or(0);
    let (above, range, below) = list_window(legend.len(), selected, max);
    let rows: Vec<Vec<Span<'static>>> = legend[range].to_vec();
    let lines = if fits_beside(width, legend_w) {
        let shown = rows.len();
        with_detail_beside(gauge, rows, legend_w, width, shown)
    } else {
        rows.into_iter().map(Line::from).collect()
    };
    (above, lines, below)
}

/// 用量区保留多少。
#[derive(Clone, Copy, PartialEq, Eq)]
enum UsageRoom {
    /// 最后一次请求、缓存计量条，以及累计账目。
    Whole,
    /// 最后一次请求与缓存计量条。
    Reduced,
    /// 只剩最后一次请求，缓存份额挤在同一行里。
    Minimal,
}

/// **服务端**报回来的数，列在各自的标签之下：最后一次请求的输入与输出、缓存
/// 命中（成功绿计量条，旁边是读入与写出的计数），以及累计账目——启动以来的
/// 每次请求，或所查看 agent 自己的。尚未收到任何一帧时，用一个暗色行说明。
fn provider_usage(gauge: &UsageGauge<'_>, width: u16, room: UsageRoom) -> Vec<Line<'static>> {
    let labels = [
        CONTEXT_USAGE_LAST_REQUEST,
        CONTEXT_USAGE_CACHE_HIT,
        gauge.ledger_label,
    ];
    let label_w = labels.iter().map(|label| cols(label)).max().unwrap_or(0);
    let value_room = (width as usize)
        .saturating_sub(cols(MODEL_INDENT) + label_w + cols(CONTEXT_USAGE_LABEL_GAP));
    let dim = Style::new().fg(model_meta_color());
    let mut rows: Vec<Vec<Span<'static>>> = Vec::new();
    match gauge.last {
        None => {
            let mut spans = labelled(CONTEXT_USAGE_LAST_REQUEST, label_w);
            spans.push(Span::styled(CONTEXT_USAGE_NO_USAGE, dim));
            rows.push(spans);
        }
        Some(last) => {
            let mut spans = labelled(CONTEXT_USAGE_LAST_REQUEST, label_w);
            spans.extend(in_out(last.input, last.output));
            let share = cache_share(&last);
            if room == UsageRoom::Minimal
                && let Some(share) = share
            {
                spans.push(Span::styled(" · ", dim));
                spans.push(Span::styled(
                    cache_percent(share),
                    Style::new().fg(ai_color()),
                ));
                spans.push(Span::styled(usage_cached_label(), dim));
            }
            rows.push(spans);
            if room != UsageRoom::Minimal
                && let Some(share) = share
            {
                let mut spans = labelled(CONTEXT_USAGE_CACHE_HIT, label_w);
                spans.extend(meter(share, &last, value_room));
                rows.push(spans);
            }
        }
    }
    if room == UsageRoom::Whole && gauge.ledger.requests > 0 {
        // 整句缓存子句要么完整呈现，要么整句舍去，绝不从中间切断。
        let fits = |spans: &[Span<'static>]| {
            spans.iter().map(|span| cols(&span.content)).sum::<usize>() <= width as usize
        };
        let build = |with_cache| {
            let mut spans = labelled(gauge.ledger_label, label_w);
            spans.extend(ledger_values(&gauge.ledger, with_cache));
            spans
        };
        let mut spans = build(true);
        if !fits(&spans) {
            spans = build(false);
        }
        rows.push(spans);
    }
    rows.into_iter()
        .map(|spans| clamp_spans(spans, width as usize))
        .collect()
}

/// 带标签的一行前缀：缩进、补白到 `label_w` 的标签，以及列间隔。
fn labelled(text: &str, label_w: usize) -> Vec<Span<'static>> {
    vec![
        Span::raw(MODEL_INDENT),
        Span::styled(pad_right(text, label_w), Style::new().fg(model_id_color())),
        Span::raw(CONTEXT_USAGE_LABEL_GAP),
    ]
}

/// `{input} in · {output} out`——数字亮、字词暗。
fn in_out(input: u64, output: u64) -> Vec<Span<'static>> {
    let bright = Style::new().fg(ai_color());
    let dim = Style::new().fg(model_meta_color());
    vec![
        Span::styled(token_text(input), bright),
        Span::styled(usage_in_separator(), dim),
        Span::styled(token_text(output), bright),
        Span::styled(usage_out_label(), dim),
    ]
}

/// 缓存计量条：`{fill}{empty}  {share}%  {read} read · {written} written`，
/// 长度按手里的 `room`——先舍掉尾部的计数，放得下时计量条不短于
/// [`CONTEXT_USAGE_METER_MIN`]。
fn meter(share: f64, last: &TokenUsage, room: usize) -> Vec<Span<'static>> {
    let percent = cache_percent(share);
    let mut halves = Vec::new();
    if last.cached > 0 {
        halves.push(usage_cache_read(&token_text(last.cached)));
    }
    if last.cache_write > 0 {
        halves.push(usage_cache_written(&token_text(last.cache_write)));
    }
    let trailer = if halves.is_empty() {
        usage_no_cache_reads().to_string()
    } else {
        halves.join(" · ")
    };
    let (length, show_trailer) = meter_fit(room, cols(&percent), cols(&trailer));
    let filled = ((share * length as f64).round() as usize).min(length);
    let mut spans = vec![
        Span::styled(
            CONTEXT_USAGE_METER_FILL.repeat(filled),
            Style::new().fg(context_usage_meter_color()),
        ),
        Span::styled(
            CONTEXT_USAGE_METER_EMPTY.repeat(length - filled),
            Style::new().fg(context_usage_free_color()),
        ),
        Span::raw("  "),
        Span::styled(percent, Style::new().fg(ai_color())),
    ];
    if show_trailer {
        spans.push(Span::raw("  "));
        spans.push(Span::styled(trailer, Style::new().fg(model_meta_color())));
    }
    spans
}

/// 计量条的尺寸取舍：`room` 够放尾部计数时先给它，剩下的才是条；放不下就
/// 舍去计数、把余量都留给条（至少一格），上限都是
/// [`CONTEXT_USAGE_METER_MAX`]。
fn meter_fit(room: usize, percent_w: usize, trailer_w: usize) -> (usize, bool) {
    let fixed = 2 + percent_w;
    let with_trailer = fixed + 2 + trailer_w;
    if room >= CONTEXT_USAGE_METER_MIN + with_trailer {
        ((room - with_trailer).min(CONTEXT_USAGE_METER_MAX), true)
    } else {
        (
            room.saturating_sub(fixed).clamp(1, CONTEXT_USAGE_METER_MAX),
            false,
        )
    }
}

/// 累计账目：`{n} requests · {input} in · {output} out · {share}% cached`——
/// 仅当 `with_cache` 要求时才带缓存子句。
fn ledger_values(ledger: &UsageLedger, with_cache: bool) -> Vec<Span<'static>> {
    let dim = Style::new().fg(model_meta_color());
    let bright = Style::new().fg(ai_color());
    let mut spans = vec![
        Span::styled(ledger.requests.to_string(), bright),
        Span::styled(usage_request_separator(ledger.requests), dim),
    ];
    spans.extend(in_out(ledger.input, ledger.output));
    if with_cache && let Some(share) = ledger.cache_share() {
        spans.push(Span::styled(" · ", dim));
        spans.push(Span::styled(cache_percent(share), bright));
        spans.push(Span::styled(usage_cached_label(), dim));
    }
    spans
}

/// 把各块拼成带框页面：顶横线、块与块之间恰一个空行（谁都不贴横线——
/// `docs/ui/view-flow.md` 的 *The frame hugs its content*）、底横线。
fn framed(blocks: Vec<Vec<Line<'static>>>, width: u16) -> Vec<Line<'static>> {
    let mut lines = vec![model_rule(width)];
    for block in blocks.into_iter().filter(|block| !block.is_empty()) {
        // 第一块紧贴顶横线，其后每块之间恰一个空行。
        if lines.len() > 1 {
            lines.push(Line::default());
        }
        lines.extend(block);
    }
    lines.push(model_rule(width));
    lines
}

/// 页面梯级里的一级：用哪个页头、保留多少明细、还要不要用量区。
#[derive(Clone, Copy)]
struct Stage {
    compact: bool,
    detail: DetailRoom,
    usage: Option<UsageRoom>,
}

impl Stage {
    /// 这一级的整页。
    fn lines(self, gauge: &UsageGauge<'_>, width: u16) -> Vec<Line<'static>> {
        let mut blocks: Vec<Vec<Line<'static>>> = Vec::new();
        if self.compact {
            blocks.push(vec![compact_header(gauge, width)]);
        } else {
            blocks.push(vec![
                page_title_line(CONTEXT_USAGE_TITLE, width),
                subtitle(gauge, width),
            ]);
            blocks.push(vec![bar_line(gauge, width)]);
        }
        blocks.extend(body(gauge, width, self.detail));
        if let Some(room) = self.usage {
            blocks.push(provider_usage(gauge, width, room));
        }
        blocks.push(vec![model_placeholder_row(
            CONTEXT_USAGE_HINT,
            model_meta_color(),
            width,
        )]);
        framed(blocks, width)
    }
}

/// 整页放不下时依次退让的梯级：明细的部分（先让图例下方的明细变现，再整个
/// 走）、累计账目、缓存计量条（份额改挤在最后一行请求里）、标尺与模型名
/// （标题与占用率并成一行）、最后是用量行。
const LADDER: [Stage; 7] = [
    Stage {
        compact: false,
        detail: DetailRoom::Whole,
        usage: Some(UsageRoom::Whole),
    },
    Stage {
        compact: false,
        detail: DetailRoom::Compact,
        usage: Some(UsageRoom::Whole),
    },
    Stage {
        compact: false,
        detail: DetailRoom::Beside,
        usage: Some(UsageRoom::Whole),
    },
    Stage {
        compact: false,
        detail: DetailRoom::Beside,
        usage: Some(UsageRoom::Reduced),
    },
    Stage {
        compact: false,
        detail: DetailRoom::Beside,
        usage: Some(UsageRoom::Minimal),
    },
    Stage {
        compact: true,
        detail: DetailRoom::Beside,
        usage: Some(UsageRoom::Minimal),
    },
    Stage {
        compact: true,
        detail: DetailRoom::Beside,
        usage: None,
    },
];

/// 整个带框页面——它的几级页面中第一个放得进 `height` 行的（`first_page_that_fits`，
/// 亦见 `docs/ui/view-flow.md` 的 *A page that sheds rows before it flows*）。
/// 梯级见 [`LADDER`]；再往下就把图例本身开窗：三行骑着高亮项、夹在预留的
/// `↑`/`↓` 位之间，铺在标题行与提示之间，也就是紧凑页的梯子（[`compact_page`]），
/// 一路退到只剩标题行——于是没有终端矮到容不下某一页，也不会有内容流出。
/// [`render_context_usage`] 画的就是它，`context_usage_menu_rows` 数的也是它，
/// 预留高度与实际绘制因此不可能对不上。页面关闭时为空。
#[must_use]
pub fn context_usage_lines(app: &App, width: u16, height: u16) -> Vec<Line<'static>> {
    let Some(gauge) = UsageGauge::of(app) else {
        return Vec::new();
    };
    let framed_page = LADDER
        .iter()
        .map(|stage| stage.lines(&gauge, width))
        .find(|page| page.len() <= usize::from(height));
    if let Some(page) = framed_page {
        return page;
    }
    let hint = vec![model_placeholder_row(
        CONTEXT_USAGE_HINT,
        model_meta_color(),
        width,
    )];
    compact_page(
        height,
        &compact_header(&gauge, width),
        &|max| legend_window(&gauge, width, max),
        &hint,
        width,
    )
}

/// 页面自身框架占的行数——拼出页面的行数（[`context_usage_lines`]）。
/// [`context_usage_height`] 在条带下预留的就是它，`render_live` 交给
/// [`render_context_usage`] 的也是它。
pub(super) fn context_usage_menu_rows(app: &App, width: u16, height: u16) -> u16 {
    u16::try_from(context_usage_lines(app, width, height).len()).unwrap_or(u16::MAX)
}

/// `/context` 页打开时内联实时区的高度，关闭时为 `None`（调用方于是退回
/// `live_height`）。与所有同级页面一样，它**替换**输入区——且只替换输入区：
/// 流式条带仍在它上方保留自己的行，因此回合中途打开 `/context` 永远遮不住
/// 正在跑的回合。收束在终端高度内。
#[must_use]
pub fn context_usage_height(app: &App, width: u16, term_height: u16) -> Option<u16> {
    app.menus.context_usage.as_ref()?;
    Some(super::layout::view_height(
        app,
        width,
        context_usage_menu_rows(app, width, term_height),
        term_height,
    ))
}

/// 把**内联**的 `/context` 页画进实时区、顶替输入区——页面按区域自身的高度
/// 构造，和每个带框页面一样底部对齐（`docs/ui/view-flow.md`）。纯函数——由
/// `render_live` 负责落笔。见 `docs/architecture/context-usage.md`。
pub fn render_context_usage(area: Rect, buf: &mut Buffer, app: &App) {
    let lines = context_usage_lines(app, area.width, area.height);
    super::view_flow::render_framed_tail(area, buf, lines);
}
