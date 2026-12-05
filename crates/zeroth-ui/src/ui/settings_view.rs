//! 内联的 `/settings` 菜单，见 `docs/state/settings.md`。
//!
//! 沿用 `/model` 选择器的带框版式（`model_view`），只是把 `[provider]` 标签换成
//! 一列取值，并多出一行 chrome——描述下方的按键提示。它直接从 [`App`] 渲染，
//! 而不是从一个选择器结构体渲染，因为这些行本身就是会话的实时状态
//! （[`App::setting_rows`]）。

use super::model_view::{
    Description, compact_page, compact_page_with_header, first_page_that_fits, list_counter_line,
    list_window, marked_row_head, model_description_rows, model_placeholder_row, picker_header,
    picker_page, placeholder_window, row_head_cols, search_line,
};
use super::theme::*;
use super::wrap::{cols, ellipsize};
use super::*;

use zeroth_app::app::SettingRow;

/// 一行设置：`{indent}{marker}{label}{pad}{value}`（[`marked_row_head`]）——
/// 选中行的标记与标签点亮成青色（选择器家族的强调色），取值在真正生效时是浅灰、
/// 未生效时是暗灰。`label_width` 是列表里最宽的标签宽度，取值列因此能整齐对齐。
pub(super) fn settings_row(
    row: &SettingRow,
    selected: bool,
    label_width: usize,
    width: u16,
) -> Line<'static> {
    // 比列宽更长的标签用 `…` 截断（`label_column` 已给列宽设了上限，以免窄终端
    // 上取值没地方放），更短的补齐到列宽，于是每个取值都从同一列开始。
    let label = ellipsize(row.label, label_width.max(1));
    let pad = label_width.saturating_sub(cols(&label)) + SETTINGS_VALUE_GAP;
    let room = value_room(width, &label, pad);
    let mut spans = marked_row_head(&label, selected);
    spans.push(Span::raw(" ".repeat(pad)));
    // 用 `…` 截断，绝不悄悄丢弃：把 "false (unavailable)" 裁成 "false"，
    // 会把一个不可用的开关伪装成生效中的 false。
    spans.push(Span::styled(ellipsize(&row.value, room), value_ink(row)));
    Line::from(spans)
}

/// 取值可用的字符数：行首（缩进、标记、标签、间隔）之外剩下的部分，至少一列。
fn value_room(width: u16, label: &str, pad: usize) -> usize {
    let head = row_head_cols() + cols(label) + pad;
    usize::from(width).saturating_sub(head).max(1)
}

/// 取值的墨色：可用且不是"关闭"态时用生效色，否则用暗色——扫一眼取值列，
/// 就知道哪些开关真在做事。
fn value_ink(row: &SettingRow) -> Style {
    let is_live = row.available && !SETTINGS_OFF_VALUES.contains(&row.value.as_str());
    Style::new().fg(if is_live {
        settings_value_color()
    } else {
        settings_value_off_color()
    })
}

/// `rows` 中最宽标签的宽度，供 [`settings_row`] 对齐取值列；同时受
/// [`label_cap`] 约束——超出的标签宁可用 `…` 截断，也不把整行挤出终端。
fn label_column(rows: &[SettingRow], width: u16) -> usize {
    rows.iter()
        .map(|r| cols(r.label))
        .max()
        .unwrap_or(0)
        .min(label_cap(width))
}

/// 标签列能占的宽度：终端宽度扣掉行首、间隔，并给取值留出至少一列。
fn label_cap(width: u16) -> usize {
    usize::from(width)
        .saturating_sub(row_head_cols() + SETTINGS_VALUE_GAP + 1)
        .max(1)
}

/// `rows` 中让选中项留在视野里的那一窗——最多 `max` 行，由 [`list_window`]
/// 让选中项停在中间——返回上方隐藏了几行、窗口内各行（选中项带标记）、
/// 下方隐藏了几行。取值列按**全部**列出的行定宽，而非只看窗内，因此 ↑/↓
/// 滚动时它纹丝不动。这里 `rows` 不会为空。
fn settings_window(
    rows: &[SettingRow],
    selected: usize,
    max: usize,
    width: u16,
) -> (usize, Vec<Line<'static>>, usize) {
    let (above, range, below) = list_window(rows.len(), selected, max);
    let label_width = label_column(rows, width);
    let lines = rows[range.clone()]
        .iter()
        .zip(range)
        .map(|(row, i)| settings_row(row, i == selected, label_width, width))
        .collect();
    (above, lines, below)
}

/// 整页正文——即搜索行与提示之间的内容：一个空行、若干设置行
/// （[`settings_window`] 按 [`SETTINGS_MENU_MAX_ROWS`] 开窗）、`(n/total)`
/// 计数，以及空行夹着的选中行描述，由 `description` 决定排法；终端够高时整段
/// 折行，因为描述正是这一行存在的理由（输入即搜索也会匹配描述）。计数与描述
/// 都缩在标签下方。
fn settings_whole_body(
    rows: &[SettingRow],
    selected: usize,
    description: Description,
    width: u16,
) -> Vec<Line<'static>> {
    let (_, window, _) =
        settings_window(rows, selected, usize::from(SETTINGS_MENU_MAX_ROWS), width);
    let mut lines = vec![Line::default()];
    lines.extend(window);
    lines.push(list_counter_line(selected, rows.len()));
    lines.push(Line::default());
    lines.extend(model_description_rows(
        rows[selected].description,
        description,
        width,
    ));
    lines.push(Line::default());
    lines
}

/// 一页的固定框架：标题区、搜索行、按键提示，外加绘制区域的宽度。
struct PageChrome {
    header: Vec<Line<'static>>,
    search: Line<'static>,
    hint: Line<'static>,
    width: u16,
}

impl PageChrome {
    fn build(width: u16, query: &str) -> Self {
        Self {
            header: picker_header(SETTINGS_TITLE, SETTINGS_SUBTITLE, width),
            search: search_line(query),
            hint: model_placeholder_row(SETTINGS_HINT, model_meta_color(), width),
            width,
        }
    }

    /// 给正文接上提示，套进带框页面。
    fn frame(&self, mut body: Vec<Line<'static>>) -> Vec<Line<'static>> {
        body.push(self.hint.clone());
        picker_page(&self.header, &self.search, body, self.width)
    }
}

/// 从空搜索结果出发的页面：搜索行与提示之间只有一个占位行，两侧各一个空行。
fn no_match_page(chrome: &PageChrome, height: u16) -> Vec<Line<'static>> {
    let block = [model_placeholder_row(
        SETTINGS_NO_MATCH,
        model_meta_color(),
        chrome.width,
    )];
    let whole = || chrome.frame(vec![Line::default(), block[0].clone(), Line::default()]);
    let compact = || {
        compact_page(
            height,
            &chrome.search,
            &|max| placeholder_window(&block, max),
            std::slice::from_ref(&chrome.hint),
            chrome.width,
        )
    };
    first_page_that_fits(height, &[&whole, &compact])
}

/// 有匹配项时的四级页面，依次尝试：整页描述、整页描述砍成一行、保留标题的
/// 紧凑页、无标题紧凑页。
fn matched_page(
    rows: &[SettingRow],
    selected: usize,
    chrome: &PageChrome,
    height: u16,
) -> Vec<Line<'static>> {
    let whole = |description| settings_whole_body(rows, selected, description, chrome.width);
    let window = |max| settings_window(rows, selected, max, chrome.width);
    let tail = std::slice::from_ref(&chrome.hint);
    let wrapped = || chrome.frame(whole(Description::Wrapped));
    let one_row = || chrome.frame(whole(Description::OneRow));
    let with_header =
        || compact_page_with_header(&chrome.header, &chrome.search, &window, tail, chrome.width);
    let bare = || compact_page(height, &chrome.search, &window, tail, chrome.width);
    first_page_that_fits(height, &[&wrapped, &one_row, &with_header, &bare])
}

/// 把页面排成行：顶部横线、`Settings` 标题及其暗色副标题、`❯` 搜索行、
/// 正文、按键提示、底部横线；块与块之间恰隔一个空行，两条横线两侧都不贴空行
/// （`docs/ui/view-flow.md` 的 *The frame hugs its content*）——也就是四种页面
/// 中第一个能塞进 `height` 行的（[`first_page_that_fits`]）：
///
/// 1. **完整**页：窗口化的设置行、`(n/total)` 计数、选中行描述整段折行；
/// 2. 完整页，但描述**砍成一行**——它在任何选中项下都同高，因此 ↑/↓ 经过长
///    描述时，边缘高度的终端不会在整页与紧凑页之间来回跳；
/// 3. 保留标题的**紧凑**页（[`compact_page_with_header`]）：描述与计数让位，
///    搜索行与提示之间仍留三行列表；
/// 4. 去掉标题的紧凑页（[`compact_page`]），终端更矮时依次退掉它的横档：
///    溢出位、横线、行一格一格地让，唯独不放弃搜索行（`docs/ui/view-flow.md`）。
///
/// [`render_settings`] 画的就是它，[`settings_rows`] 数的也是它，预留高度与
/// 实际绘制因此不可能对不上。`height` 是终端高度，或已经预留给本页的区域高度，
/// 两者得到同一个页面。搜索无匹配时既没有计数也没有可描述的对象，页面就塌成
/// 两个空行夹着的占位行——`/model` 选择器的占位规则——并以同样方式退让，
/// 输入的内容原样保留。菜单关闭时为空。
pub(super) fn settings_view_lines(app: &App, width: u16, height: u16) -> Vec<Line<'static>> {
    let Some(picker) = app.menus.settings_picker.as_ref() else {
        return Vec::new();
    };
    let rows = app.setting_rows();
    let chrome = PageChrome::build(width, &picker.query);
    if rows.is_empty() {
        return no_match_page(&chrome, height);
    }
    let selected = picker.selected.min(rows.len() - 1);
    matched_page(&rows, selected, &chrome, height)
}

/// 菜单自身框架占的行数——即构造出的页面行数（[`settings_view_lines`]），
/// 高度与画面因此天然一致。它既是 [`settings_height`] 在条带下预留的高度，
/// 也是 [`render_live`] 交给 [`render_settings`] 的区域。
pub(super) fn settings_rows(app: &App, width: u16, height: u16) -> u16 {
    let painted = settings_view_lines(app, width, height);
    u16::try_from(painted.len()).unwrap_or(u16::MAX)
}

/// `/settings` 菜单打开时内联实时区的高度，关闭时为 `None`（调用方于是退回
/// [`live_height`]）。与 `/model` 选择器一样，本菜单**替换**输入区——且只替换
/// 输入区：流式条带仍在它上方保留自己的行（`ui::layout` 的 `strip_above_rows`），
/// 因此回合中途打开 `/settings` 永远遮不住正在跑的回合。高度收束在终端高度内。
/// `tui::view` 的 `live_region_height`、[`render_live`]、[`cursor_position`]
/// 共用它，三者口径一致。
#[must_use]
pub fn settings_height(app: &App, width: u16, term_height: u16) -> Option<u16> {
    app.menus.settings_picker.as_ref()?;
    let rows = settings_rows(app, width, term_height);
    Some(super::layout::view_height(app, width, rows, term_height))
}

/// 把**内联**的 `/settings` 菜单画进实时区、顶替输入区：顶部横线、`❯` 搜索行、
/// 设置行（`→ {label} {value}`）、`(n/total)` 计数、选中设置的描述、按键提示、
/// 底部横线；区域不够高时改画紧凑页，再矮则紧凑页逐行退让，直到只剩搜索行。
/// 页面按区域高度构造，因此必定放得下，不会溢出（`docs/ui/view-flow.md`）。
/// 纯函数——由 `render_live` 负责落笔。见 `docs/state/settings.md`。
pub fn render_settings(area: Rect, buf: &mut Buffer, app: &App) {
    let lines = settings_view_lines(app, area.width, area.height);
    super::view_flow::render_framed_tail(area, buf, lines);
}
