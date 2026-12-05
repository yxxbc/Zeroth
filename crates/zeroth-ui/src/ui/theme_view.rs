//! 内联 `/theme` 选择器，详见 `docs/ui/theme.md`。
//!
//! 这是本 TUI 风格下的主题选择页：`Select theme` 标题压在一行说明之上，
//! 下面是 `❯` 搜索行与目录里的每个主题各占一行。选中行的 `→` 高亮、其余行
//! 缩进对齐，十行窗口配合 `(n/total)` 计数；每行都带自己的五色色块，方便
//! 一眼横向比较各主题的强调、链接、成功、警告与错误色。
//!
//! 高亮主题用**真实单元格**预览：用户气泡、`Edit` 差异格与带代码块的助手
//! 回复，全部由 [`message_lines`] 和 [`tool_lines`] 生成，外面套上该主题的
//! 作用域（[`with_theme`](super::palette::with_theme)），标题指明主题名。
//! 终端够宽时预览在列表**右侧**，否则堆在下方；列表列宽按整个目录算死，
//! 因此上下移动或搜索都不会让预览左右跳。页面本身静止（没有计时器），
//! 所以像 `/mascot` 一样按行记录自己的流签名。
//!
//! 终端太矮时改用**紧凑**页：预览最先让位，只留标题、搜索行、三行列表
//! （上下各留一个 `↑`/`↓` 溢出槽）和提示；再矮就逐行舍弃，直到只剩搜索行，
//! 保证页面始终放得下、光标始终有落脚处。若把整页贴底，则只剩预览在屏上，
//! 主题名与搜索行反而滚进历史区，选择器在最需要时反而不可用。

use super::model_view::{
    PreviewLayout, capitalized, caption_lines, compact_page, compact_page_with_header,
    first_page_that_fits, list_counter_line, list_window, marked_row_head, model_placeholder_row,
    picker_header, picker_page, placeholder_window, search_line,
};
use super::palette::{palette_of, with_theme};
use super::theme::*;
use super::wrap::{clamp_spans, cols, spans_cols};
use super::*;

use zeroth_app::app::{Theme, ThemeRow};

/// `theme` 的五个色块：强调、链接、成功、警告、错误。每格都是
/// [`THEME_SWATCH`]，颜色取自**该主题**的调色板而非当前活动主题。
fn swatch_spans(theme: Theme) -> Vec<Span<'static>> {
    let palette = palette_of(theme);
    let roles = [
        palette.accent,
        palette.link,
        palette.success,
        palette.warning,
        palette.error,
    ];
    roles
        .into_iter()
        .map(|role| Span::styled(THEME_SWATCH, Style::new().fg(role)))
        .collect()
}

/// 色块起始列：**整个目录**里最长的主题名加 [`THEME_MENU_GAP`]，而不是
/// 当前可见行的最长名，这样搜索或滚动时色块与预览都不会挪位。
fn name_col() -> usize {
    let widest = Theme::ALL.iter().map(|theme| cols(theme.name())).max();
    widest.unwrap_or(0) + THEME_MENU_GAP
}

/// 画一行主题：`{缩进}{→ }{名称}{填充}{色块}{ ✓}`（[`marked_row_head`]）。
/// 选中行的标记与名称用强调色（名称加粗），其余行用等宽空白占住标记位，
/// 名称因此齐平；色块用该行自己的调色板；当前会话主题另带一个绿色 ✓。
fn theme_row(row: &ThemeRow, selected: bool) -> Line<'static> {
    let name = row.theme.name();
    let mut spans = marked_row_head(name, selected);
    let pad = name_col().saturating_sub(cols(name));
    spans.push(Span::raw(" ".repeat(pad)));
    spans.extend(swatch_spans(row.theme));
    if row.active {
        spans.push(Span::styled(
            MODEL_ACTIVE_MARK.to_string(),
            Style::new().fg(model_active_color()),
        ));
    }
    Line::from(spans)
}

/// 列表列的宽度：目录里最宽的一行（选中态带 ✓）。这是目录的常量，
/// 所以旁边预览的起始列与选中、搜索无关。
fn list_cols() -> usize {
    let widths = Theme::ALL.into_iter().map(|theme| {
        let row = theme_row(
            &ThemeRow {
                theme,
                active: true,
            },
            true,
        );
        spans_cols(&row.spans)
    });
    widths.max().unwrap_or(0)
}

/// 页面的预览排布（[`PreviewLayout`]）：终端放得下列表列时并排，
/// 否则堆叠；并排所需的间隔与样张宽度见两个常量。
fn layout() -> PreviewLayout {
    PreviewLayout {
        list_cols: list_cols(),
        gap: THEME_PREVIEW_GAP,
        min_cols: THEME_PREVIEW_MIN_COLS,
    }
}

/// 列表列：候选窗口（[`centered_window`] 取 [`THEME_MENU_MAX_ROWS`]，选中行
/// 居中）压在 `(n/total)` 计数上（[`list_counter_line`]），因此任何选中位置
/// 下这一列高度恒定。行按 `width` 截断，计数按 `column_width` 截断。
fn list_lines(
    rows: &[ThemeRow],
    selected: usize,
    width: u16,
    column_width: u16,
) -> Vec<Line<'static>> {
    let (_, mut lines, _) = window_lines(rows, selected, usize::from(THEME_MENU_MAX_ROWS), width);
    let counter = list_counter_line(selected, rows.len()).spans;
    lines.push(clamp_spans(counter, usize::from(column_width)));
    lines
}

/// 从 `rows` 取一窗，保证选中行可见：最多 `max` 行，[`centered_window`] 把
/// 选中行放在中间。返回上方隐藏数、窗口行（选中项带标记、按 `width` 截断）
/// 与下方隐藏数。
fn window_lines(
    rows: &[ThemeRow],
    selected: usize,
    max: usize,
    width: u16,
) -> (usize, Vec<Line<'static>>, usize) {
    let (above, range, below) = list_window(rows.len(), selected, max);
    let limit = usize::from(width);
    let lines = rows[range.clone()]
        .iter()
        .zip(range)
        .map(|(row, index)| clamp_spans(theme_row(row, index == selected).spans, limit))
        .collect();
    (above, lines, below)
}

/// 预览里那个示例 `Edit` 调用：已是完成态，输出用执行器自己的
/// `Updated {path} (+1 -1)` 报告（[`zeroth_tools::update_report`]），
/// 与真实 `edit` 记录的一致，所以这个格子能像真的一样解析与着色。
fn sample_edit() -> ToolCall {
    ToolCall {
        name: THEME_PREVIEW_TOOL.to_string(),
        args: THEME_PREVIEW_PATH.to_string(),
        status: ToolStatus::Ok,
        output: zeroth_tools::update_report(
            THEME_PREVIEW_PATH,
            THEME_PREVIEW_OLD,
            THEME_PREVIEW_NEW,
        ),
        timestamp: String::new(),
        shell: false,
        truncated: false,
        context_output: None,
        arguments: None,
        approval_note: None,
        batch: None,
        call_id: None,
        position: None,
        run: zeroth_model::events::ToolRun::default(),
    }
}

/// 主题描述去掉开头标题与破折号后的副标题：`Zeroth — …` 只剩破折号后面的
/// 内容，并首字母大写；若描述不以标题开头则原样返回。
fn subtitle(theme: Theme) -> String {
    let description = theme.description();
    let body = description
        .strip_prefix(theme.title())
        .and_then(|rest| rest.strip_prefix(" — "))
        .unwrap_or(description);
    capitalized(body)
}

/// 某个主题在 `width` 下的预览：标题（加粗）与副标题（暗色）组成的说明，
/// 一个空行，再是示例会话的三个单元格。整段在 `theme` 作用域内渲染，
/// 作用域在页面其他部分构建前结束，所以只有样张换色。
fn preview_lines(theme: Theme, width: u16) -> Vec<Line<'static>> {
    let width = width.max(1);
    let cells = with_theme(theme, || {
        let mut rendered = message_lines(Role::User, THEME_PREVIEW_USER, width);
        rendered.extend(tool_lines(&sample_edit(), width, &PathDisplay::VERBATIM));
        rendered.extend(message_lines(Role::Assistant, THEME_PREVIEW_REPLY, width));
        rendered
    });
    let mut lines = Vec::from(caption_lines(
        theme.title(),
        &subtitle(theme),
        usize::from(width),
    ));
    lines.push(Line::default());
    lines.extend(cells);
    lines
}

/// 页面主体（搜索行与提示之间的内容）：一个空行、列表列与带标题的
/// 真实单元格预览；终端够宽时并排，否则隔一个空行堆叠，最后再隔空行接提示。
fn whole_body(rows: &[ThemeRow], selected: usize, width: u16) -> Vec<Line<'static>> {
    let theme = rows[selected].theme;
    layout().body(
        width,
        &|column_width| list_lines(rows, selected, width, column_width),
        &|preview_width| preview_lines(theme, preview_width),
    )
}

/// 完整页面：上边框、标题与说明、`❯` 搜索行、主体、按键提示、下边框，
/// 边框与内容之间不留空行（`docs/ui/view-flow.md` *The frame hugs its
/// content*）。`height` 放得下时主体是整页（[`whole_body`]），否则退化成
/// 紧凑页：先带标题（[`compact_page_with_header`]），再不带标题
/// （[`compact_page`]），更矮时槽位、边框与行逐个让位，但永远保留搜索行。
/// 返回空表示选择器未打开。
///
/// `height` 是页面可用的行数：可以是终端高度，也可以是已为它预留的区域；
/// 两者一致，因为预留区至少是所选页面的高度、至多是终端高度。
///
/// 搜索**无匹配**时既无列表也无预览，页面坍缩成两个空行夹一个占位符，
/// 并同样逐级舍弃，输入内容保留。
pub(super) fn theme_view_lines(app: &App, width: u16, height: u16) -> Vec<Line<'static>> {
    let Some(picker) = app.menus.theme_picker.as_ref() else {
        return Vec::new();
    };
    let rows = app.theme_rows();
    let header = picker_header(THEME_TITLE, THEME_SUBTITLE, width);
    let search = search_line(&picker.query);
    let hint = model_placeholder_row(THEME_HINT, model_meta_color(), width);
    let tail = std::slice::from_ref(&hint);
    let page = |mut body: Vec<Line<'static>>| {
        body.push(hint.clone());
        picker_page(&header, &search, body, width)
    };
    if rows.is_empty() {
        let block = [model_placeholder_row(
            THEME_NO_MATCH,
            model_meta_color(),
            width,
        )];
        return first_page_that_fits(
            height,
            &[
                &|| page(vec![Line::default(), block[0].clone(), Line::default()]),
                &|| {
                    compact_page(
                        height,
                        &search,
                        &|max| placeholder_window(&block, max),
                        tail,
                        width,
                    )
                },
            ],
        );
    }
    let selected = picker.selected.min(rows.len() - 1);
    let window = |max| window_lines(&rows, selected, max, width);
    first_page_that_fits(
        height,
        &[
            &|| page(whole_body(&rows, selected, width)),
            &|| compact_page_with_header(&header, &search, &window, tail, width),
            &|| compact_page(height, &search, &window, tail, width),
        ],
    )
}

/// 选择器在 `height` 行的终端上占用的行数（即构建出的页面行数，
/// [`theme_view_lines`]）。[`theme_picker_height`] 据此预留，
/// [`render_live`] 据此调用 [`render_theme_picker`]。
pub(super) fn theme_menu_rows(app: &App, width: u16, height: u16) -> u16 {
    u16::try_from(theme_view_lines(app, width, height).len()).unwrap_or(u16::MAX)
}

/// `/theme` 打开时内联区域的应有高度；未打开返回 `None`（调用方回落到
/// [`live_height`]）。与其他选择器一样，它**替换**输入区、且只替换输入区：
/// 上方的流式条保留，所以中途打开 `/theme` 不会遮住正在跑的回合。
/// 整页高于终端时自动用紧凑页（[`theme_view_lines`]），并夹到终端高度。
#[must_use]
pub fn theme_picker_height(app: &App, width: u16, term_height: u16) -> Option<u16> {
    app.menus.theme_picker.as_ref()?;
    Some(super::layout::view_height(
        app,
        width,
        theme_menu_rows(app, width, term_height),
        term_height,
    ))
}

/// 把内联 `/theme` 选择器画进活区域，替代输入区。页面构建时已按区域高度
/// 选型，所以必然放得下、不会外溢（`docs/ui/view-flow.md`）。纯函数，
/// [`render_live`] 负责实际绘制。详见 `docs/ui/theme.md`。
pub fn render_theme_picker(area: Rect, buf: &mut Buffer, app: &App) {
    super::view_flow::render_framed_tail(area, buf, theme_view_lines(app, area.width, area.height));
}
