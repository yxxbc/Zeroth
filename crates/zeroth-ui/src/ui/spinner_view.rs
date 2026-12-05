//! 内联的 `/spinner` 选择器。详见 `docs/ui/spinner.md`。
//!
//! 它沿用 `/theme` 选择器的布局，只是内容换成了 spinner 样式目录：家族表头
//! ——`Select spinner` 标题下压一行暗色说明——加上边框和 `❯` 搜索行，再往
//! 下每种样式一行，遵循**选择器家族的形状**：选中项在 `❯` 下方带强调色
//! `→`，其余行缩进对齐；列表开一个五行窗口，底下是 `(n/total)` 计数。
//! 整页是**活的**：每行都带自己的 spinner，跟着共享的帧时钟转动；高亮样式
//! 则在标题下预览成一整条示例状态行。这两者都由状态行自己的渲染器构造
//! （[`styled_status_line`](super::status::styled_status_line) 和它开头的
//! `spinner_spans`），所以选择器显示的内容和真实回合不可能对不上。
//! 终端放得下列表、间隙和示例时，预览排在列表**旁边**；更窄时叠到列表
//! 下方（[`PreviewLayout`]）。页高从不随时钟或选中项变化——彗星八格宽、
//! 其余一格，但每种样式都恰好一行——列表列又按整个目录定宽，所以动画
//! 期间边框纹丝不动。

use super::model_view::{
    PreviewLayout, capitalized, caption_lines, compact_page, compact_page_with_header,
    first_page_that_fits, list_counter_line, list_window, marked_row_head, model_placeholder_row,
    picker_header, picker_page, placeholder_window, search_line,
};
use super::status::{spinner_spans, styled_status_line};
use super::theme::*;
use super::wrap::{clamp_spans, cols, spans_cols};
use super::*;

use zeroth_app::app::{Spinner, SpinnerRow, StatusVerb};

/// 预览所渲染的示例：一条刚刚提交的**首个**回合状态——第一个状态动词，
/// 尚无 token 计数——计时从选择器打开时算起。所以页面刚出现时读作 `0s`，
/// 用户浏览期间它持续累加，每隔
/// [`VERB_ROTATION`](zeroth_app::app::VERB_ROTATION) 换到下一个动词，与真实
/// 回合的状态行一致。彗星的扫动和动词的微光也取同一个相位值，和真实回合
/// 别无二致。
fn demo_status(elapsed: Duration) -> TurnStatus {
    let verb = StatusVerb::at(StatusVerb::rotated(0, elapsed));
    TurnStatus {
        verb: verb.working,
        done_verb: verb.done,
        rotates_from: Some(0),
        tokens: 0,
        arrow: TokenArrow::Down,
        elapsed,
        thinking: None,
        shell: false,
        retry: None,
        offline: None,
        tip: None,
    }
}

/// spinner 起始的那一列：越过缩进和标记之后，取**整个目录**里最宽的名字
/// 加 [`SPINNER_MENU_GAP`]——而不是只算当前列出的行——这样无论搜索还是
/// 滚动，spinner 以及（并排时的）预览都不会挪位。
fn name_column() -> usize {
    Spinner::ALL
        .iter()
        .map(|spinner| cols(spinner.name()))
        .max()
        .unwrap_or(0)
        + SPINNER_MENU_GAP
}

/// 选择器家族形状里的样式行：
/// `{indent}{→ }{name}{pad}{spinner} {✓}`（[`marked_row_head`]）——选中行
/// 的标记和名字用强调色，其余行把标记宽度留空；行内 spinner 按 `elapsed`
/// 转动，会话当前样式则带 `/model` 选择器那颗绿色 ✓。
fn style_row(row: &SpinnerRow, selected: bool, elapsed: Duration) -> Line<'static> {
    let name = row.spinner.name();
    let mut spans = marked_row_head(name, selected);
    spans.push(Span::raw(
        " ".repeat(name_column().saturating_sub(cols(name))),
    ));
    // spinner 自己的 span 以状态行放在动词前的那格分隔空格结尾，
    // 所以 ✓ 恰好落在图形后一列。
    spans.extend(spinner_spans(row.spinner, elapsed));
    if row.active {
        spans.push(Span::styled(
            MODEL_ACTIVE_MARK.trim_start().to_string(),
            Style::new().fg(model_active_color()),
        ));
    }
    Line::from(spans)
}

/// 让选中项始终可见的 `rows` 窗口：最多 `max` 行，[`list_window`] 把选中
/// 项压在中间。返回上方隐藏了几行、窗口内的行（选中项带标记，每行都带
/// 自己的活动 spinner，并按 `width` 以 `…` 截断），以及下方隐藏了几行。
/// 这里 `rows` 保证非空。
fn visible_window(
    rows: &[SpinnerRow],
    selected: usize,
    max: usize,
    elapsed: Duration,
    width: u16,
) -> (usize, Vec<Line<'static>>, usize) {
    let (above, range, below) = list_window(rows.len(), selected, max);
    let lines = rows[range.clone()]
        .iter()
        .zip(range)
        .map(|(row, i)| {
            clamp_spans(
                style_row(row, i == selected, elapsed).spans,
                usize::from(width),
            )
        })
        .collect();
    (above, lines, below)
}

/// 列表列的宽度：目录能画出的最宽一行（选中行还要带 ✓——彗星加两条轨道
/// 共八格宽）。这是目录的常量，所以旁边的预览无论选中、搜索还是转动，
/// 都从同一列开始。
fn column_width() -> usize {
    Spinner::ALL
        .into_iter()
        .map(|spinner| {
            let row = style_row(
                &SpinnerRow {
                    spinner,
                    active: true,
                },
                true,
                Duration::ZERO,
            );
            spans_cols(&row.spans)
        })
        .max()
        .unwrap_or(0)
}

/// 页面如何摆放预览（[`PreviewLayout`]）：终端放得下列表列、
/// [`SPINNER_PREVIEW_GAP`] 和示例状态行（[`SPINNER_PREVIEW_MIN_COLS`]）时
/// 放在列表旁，否则叠到列表下方。
fn preview_layout() -> PreviewLayout {
    PreviewLayout {
        list_cols: column_width(),
        gap: SPINNER_PREVIEW_GAP,
        min_cols: SPINNER_PREVIEW_MIN_COLS,
    }
}

/// 列表列：最多 [`SPINNER_MENU_MAX_ROWS`] 行的窗口，下面接 `(n/total)`
/// 计数（[`list_counter_line`]），因此无论选中哪一项，列高都不变。行按
/// `width` 以 `…` 截断，计数则截到 `column`。
fn list_column(
    rows: &[SpinnerRow],
    selected: usize,
    elapsed: Duration,
    width: u16,
    column: u16,
) -> Vec<Line<'static>> {
    let (_, mut lines, _) = visible_window(
        rows,
        selected,
        usize::from(SPINNER_MENU_MAX_ROWS),
        elapsed,
        width,
    );
    lines.push(clamp_spans(
        list_counter_line(selected, rows.len()).spans,
        usize::from(column),
    ));
    lines
}

/// `spinner` 在 `width` 下的预览：先是标题（[`caption_lines`]——样式名加粗，
/// 下面一行说明用边框暗色），空一行，再是 `elapsed` 时刻的示例状态行，
/// 经由状态行自己的渲染器按 `width` 绘制（窄终端上它会像真实状态行那样
/// 自己以暗色 `…` 收尾）。
fn preview_column(spinner: Spinner, elapsed: Duration, width: u16) -> Vec<Line<'static>> {
    let mut lines = Vec::from(caption_lines(
        &capitalized(spinner.name()),
        spinner.description(),
        usize::from(width),
    ));
    lines.push(Line::default());
    lines.push(styled_status_line(
        &demo_status(elapsed),
        None,
        spinner,
        width,
    ));
    lines
}

/// 把带框的整页展开成若干行：顶部横线、`Select spinner` 标题及其暗色副标题、
/// `❯` 搜索行、正文、按键提示，紧贴着提示的下方横线——两条横线都不容许
/// 夹空行（`docs/ui/view-flow.md` 的 *The frame hugs its content*）——并从
/// 三种候选页面里挑出第一个能塞进 `height` 行的
/// （[`first_page_that_fits`]）。**完整**页面的正文由列表列（每行带自己的
/// 活动 spinner）和带标题的**实时状态行预览**组成：终端够宽时并排，不够时
/// 叠在下方（[`PreviewLayout::body`]）。终端太矮时改用**紧凑**页：在表头下
/// 两个保留的溢出槽位之间取三行（[`compact_page_with_header`]），预览让位；
/// 再矮就去掉表头（[`compact_page`]）；继续变矮则槽位、横线和行逐一脱落，
/// 直到搜索行、当前高亮样式和提示仍留在屏幕上（`docs/ui/view-flow.md` 的
/// *A page that sheds rows before it flows*）。[`render_spinner_picker`]
/// 画的就是它，[`spinner_menu_rows`] 数的也是它，所以预留高度和实际行数
/// 不可能不一致。`height` 是终端高度，也可能是已经为该页预留的区域高度，
/// 两者构造出的页面相同。选择器关闭时返回空。
///
/// 搜索**什么都没匹配到**时，没有列表、没有标题也没有预览，整页收缩成
/// 单个间隙之间的占位行——遵循 `/mascot` 选择器的规则——再按同样方式
/// 脱落，同时保留用户输入的查询。
pub(super) fn spinner_view_lines(app: &App, width: u16, height: u16) -> Vec<Line<'static>> {
    let Some(picker) = app.menus.spinner_picker.as_ref() else {
        return Vec::new();
    };
    let styles = app.spinner_rows();
    let clock = app.spinner_preview_elapsed();
    let top = picker_header(SPINNER_TITLE, SPINNER_SUBTITLE, width);
    let query_line = search_line(&picker.query);
    let foot = model_placeholder_row(SPINNER_HINT, model_meta_color(), width);
    let footer = std::slice::from_ref(&foot);
    let assemble = |mut body: Vec<Line<'static>>| {
        body.push(foot.clone());
        picker_page(&top, &query_line, body, width)
    };
    if styles.is_empty() {
        let empty = [model_placeholder_row(
            SPINNER_NO_MATCH,
            model_meta_color(),
            width,
        )];
        return first_page_that_fits(
            height,
            &[
                &|| assemble(vec![Line::default(), empty[0].clone(), Line::default()]),
                &|| {
                    compact_page(
                        height,
                        &query_line,
                        &|max| placeholder_window(&empty, max),
                        footer,
                        width,
                    )
                },
            ],
        );
    }
    let cursor = picker.selected.min(styles.len() - 1);
    let spinner = styles[cursor].spinner;
    let whole = || {
        assemble(preview_layout().body(
            width,
            &|column| list_column(&styles, cursor, clock, width, column),
            &|preview_width| preview_column(spinner, clock, preview_width),
        ))
    };
    let window = |max| visible_window(&styles, cursor, max, clock, width);
    let with_header = || compact_page_with_header(&top, &query_line, &window, footer, width);
    let compact = || compact_page(height, &query_line, &window, footer, width);
    first_page_that_fits(height, &[&whole, &with_header, &compact])
}

/// 选择器自带边框占用的行数——即构造出的页面行数（[`spinner_view_lines`]）。
/// [`spinner_picker_height`] 在流区下方预留这么多行，[`render_live`] 也把
/// 同样的行数交给 [`render_spinner_picker`]。
pub(super) fn spinner_menu_rows(app: &App, width: u16, height: u16) -> u16 {
    u16::try_from(spinner_view_lines(app, width, height).len()).unwrap_or(u16::MAX)
}

/// `/spinner` 选择器打开时内联实时区的高度；没打开则返回 `None`（调用方
/// 会退回 [`live_height`]）。和所有同类选择器一样，它**替换**输入区——
/// 也仅仅替换输入区：上方流式条目的行数保持不变，所以回合进行中打开
/// `/spinner` 绝不会遮住正在跑的回合（毕竟选择器讲的正是那条状态行）。
/// 结果会夹到终端高度以内。
#[must_use]
pub fn spinner_picker_height(app: &App, width: u16, term_height: u16) -> Option<u16> {
    app.menus.spinner_picker.as_ref()?;
    Some(super::layout::view_height(
        app,
        width,
        spinner_menu_rows(app, width, term_height),
        term_height,
    ))
}

/// 把**内联**的 `/spinner` 选择器画进实时区，占据输入区的位置：顶部横线、
/// 标题及副标题、`❯` 搜索行、带活动 spinner 的样式行
/// （`→ gravity  ⣤⣀⣀⣀⣀⣀⣀⣀ ✓`）及其下方 `(n/total)` 计数、带标题的
/// 实时状态行预览——宽终端并排，窄终端叠放——按键提示，最后是底部横线；
/// 区域太矮时改为紧凑页，区域更矮时紧凑页继续逐行脱落，直到只剩搜索行。
/// 页面按区域高度构造，所以总能放下，不会溢出滚动
/// （`docs/ui/view-flow.md`）。纯函数——由 `render_live` 负责绘制。详见
/// `docs/ui/spinner.md`。
pub fn render_spinner_picker(area: Rect, buf: &mut Buffer, app: &App) {
    super::view_flow::render_framed_tail(
        area,
        buf,
        spinner_view_lines(app, area.width, area.height),
    );
}
