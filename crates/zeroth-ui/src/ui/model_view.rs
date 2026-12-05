//! 内联 `/model` 选择器，以及每个选择器页面共用的构件
//!（`docs/ui/view-flow.md` 的 *A picker's page*）。另见 `docs/providers/llm.md`。

use super::layout::model_has_detail;
use super::theme::*;
use super::wrap::{clamp_spans, cols, ellipsize};
use super::*;
use zeroth_app::app::ModelListRow;

/// 选择器家族列表区里一条两空格缩进的单行（占位、提示、描述），按 `width`
/// 用 `…` 裁齐（[`ellipsize`]）——`/model`、`/login`、`/settings`、
/// `/skills`、`/mascot` 共用的单行原语，因此被裁的行总会说明自己被裁过。
/// 用户必须完整读到的文字（错误、路径、描述）改走
/// [`model_wrapped_rows`]。
pub(super) fn model_placeholder_row(text: &str, color: Color, width: u16) -> Line<'static> {
    inset_placeholder_row(MODEL_INDENT, text, color, width)
}

/// [`model_placeholder_row`] 的缩进版：列表详情行用 [`MODEL_DETAIL_INDENT`]。
fn inset_placeholder_row(indent: &str, text: &str, color: Color, width: u16) -> Line<'static> {
    let space = (width as usize).saturating_sub(cols(indent));
    Line::from(vec![
        Span::raw(indent.to_string()),
        Span::styled(ellipsize(text, space), Style::new().fg(color)),
    ])
}

/// 一个选择器的页头（`docs/ui/view-flow.md` 的 *A picker's page*）：
/// 标题套页面标题的装扮，下面是一行压暗的 `subtitle`，说明选择会改变
/// 什么。副标题**换行而不裁切**——页面高度就是行数，窄终端多出的续行
/// 只花自己的高度。
pub(super) fn picker_header(title: &str, subtitle: &str, width: u16) -> Vec<Line<'static>> {
    let mut rows = vec![super::header::page_title_line(title, width)];
    rows.extend(model_wrapped_rows(subtitle, model_meta_color(), width));
    rows
}

/// 带搜索行的选择器页面：顶部分隔线、`header` 及其下空隙（若存在）、
/// `search` 行、`body`（搜索行之后的一切，包括尾部）以及底部分隔线。
/// 两条分 隔线都不贴空行（`docs/ui/view-flow.md` 的
/// *The frame hugs its content*）。
pub(super) fn picker_page(
    header: &[Line<'static>],
    search: &Line<'static>,
    body: Vec<Line<'static>>,
    width: u16,
) -> Vec<Line<'static>> {
    let mut rows = vec![model_rule(width)];
    if !header.is_empty() {
        rows.extend_from_slice(header);
        rows.push(Line::default());
    }
    rows.push(search.clone());
    rows.extend(body);
    rows.push(model_rule(width));
    rows
}

/// 保留 `header` 的紧凑页——介于完整页面与无页头 [`compact_page`] 之间的
/// 一档：分隔线、页头及其空隙、`search` 行、两个溢出槽之间
/// [`COMPACT_LIST_ROWS`] 行列表窗口（[`model_compact_list`]）、`tail`、
/// 分隔线。描述、预览与计数已经让位；codex 的页头比它们活得久
///（`docs/ui/view-flow.md`）。无尾部的页面会去掉空白的 `↓` 槽，否则它会
/// 贴住底部分隔线。
pub(super) fn compact_page_with_header(
    header: &[Line<'static>],
    search: &Line<'static>,
    window: &dyn Fn(usize) -> (usize, Vec<Line<'static>>, usize),
    tail: &[Line<'static>],
    width: u16,
) -> Vec<Line<'static>> {
    let (above, rows, below) = window(usize::from(COMPACT_LIST_ROWS));
    let mut body = model_compact_list(above, rows, below, width);
    if tail.is_empty() && below == 0 {
        body.pop();
    }
    body.extend_from_slice(tail);
    picker_page(header, search, body, width)
}

/// 选择器的 `❯` 搜索行，携带已输入的内容。
pub(super) fn search_line(query: &str) -> Line<'static> {
    Line::from(vec![
        Span::raw(MODEL_INDENT),
        Span::styled(MODEL_PROMPT, Style::new().fg(model_selected_color())),
        Span::raw(query.to_string()),
    ])
}

/// 列表下方的 `(selected+1/total)` 计数，按 [`MODEL_DETAIL_INDENT`] 挂在
/// 行名之下。
pub(super) fn list_counter_line(selected: usize, total: usize) -> Line<'static> {
    Line::from(vec![
        Span::raw(MODEL_DETAIL_INDENT),
        Span::styled(
            format!("({}/{total})", selected + 1),
            Style::new().fg(model_meta_color()),
        ),
    ])
}

/// 列表的压暗溢出提示行——`↑ 3 more above`、`↓ 6 more below`——即 `/mcp`
/// 列表那种，和任何 [`model_placeholder_row`] 一样按 `width` 用 `…` 裁齐。
pub(super) fn model_overflow_row(
    arrow: &str,
    hidden: usize,
    direction: &str,
    width: u16,
) -> Line<'static> {
    model_placeholder_row(
        &model_more(arrow, hidden, direction),
        model_meta_color(),
        width,
    )
}

/// 紧凑页保留的溢出槽，codex 的箭头行：该方向有 `hidden` 行时画
/// [`model_overflow_row`]，否则画空行——于是无论选中哪一行页面都同高，
/// 而空白槽本来就是页面需要的空隙。`/theme` 与 `/skills` 的紧凑页分别把
/// 一个槽放在搜索行正下方、把另一个放在提示正上方。
pub(super) fn model_overflow_slot(
    arrow: &str,
    hidden: usize,
    direction: &str,
    width: u16,
) -> Line<'static> {
    if hidden == 0 {
        Line::default()
    } else {
        model_overflow_row(arrow, hidden, direction, width)
    }
}

/// 选择器如何排布高亮行下方的描述。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Description {
    /// 完整换行——整页自己的版式，因为描述常常正是这一行存在的理由。
    Wrapped,
    /// 裁成一行并以 `…` 收尾——描述在列表收缩前的过渡形态：换行后的
    /// 描述会随选择改变页面高度，而仅凭高度决定整页/紧凑页的页面，会在
    /// ↑/↓ 跨过长描述时来回翻档。
    OneRow,
}

/// 高亮行的描述 `text`，用选择器家族的压暗色，按 `layout` 排布——以
/// [`MODEL_DETAIL_INDENT`] 挂在行名之下，因为它代言 `→` 所在的那一行。
pub(super) fn model_description_rows(
    text: &str,
    layout: Description,
    width: u16,
) -> Vec<Line<'static>> {
    match layout {
        Description::Wrapped => {
            inset_wrapped_rows(MODEL_DETAIL_INDENT, text, model_meta_color(), width)
        }
        Description::OneRow => {
            let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
            vec![inset_placeholder_row(
                MODEL_DETAIL_INDENT,
                &flat,
                model_meta_color(),
                width,
            )]
        }
    }
}

/// `len` 行列表中让 `selected` 保持可见的窗口——最多 `max` 行，由
/// [`centered_window`] 把选择放在中间一行——返回它上方藏了几行、可见的
/// 索引区间、下方藏了几行。
pub(super) fn list_window(
    len: usize,
    selected: usize,
    max: usize,
) -> (usize, std::ops::Range<usize>, usize) {
    let offset = centered_window(len, selected, max);
    let end = (offset + max).min(len);
    (offset, offset..end, len - end)
}

/// 紧凑页的列表：保留的 `↑` 槽、窗口内的行、保留的 `↓` 槽
///（两者都是 [`model_overflow_slot`]）——终端装不下整页时，选择器放在
/// 搜索行与提示之间的东西（`docs/ui/view-flow.md`）。
pub(super) fn model_compact_list(
    above: usize,
    window: Vec<Line<'static>>,
    below: usize,
    width: u16,
) -> Vec<Line<'static>> {
    let mut rows = vec![model_overflow_slot(
        HOOKS_UP_MARKER,
        above,
        model_direction_above(),
        width,
    )];
    rows.extend(window);
    rows.push(model_overflow_slot(
        HOOKS_DOWN_MARKER,
        below,
        model_direction_below(),
        width,
    ));
    rows
}

/// 每个选择器列表行的行首（`/model`、`/login`、`/settings`、`/skills`、
/// `/theme`、`/mascot`、`/spinner` 一致）：家族缩进，然后选中行是强调色
/// [`MODEL_MARKER`] 加粗体强调色的名字；其余行是等宽空白加柔和墨色的
/// 名字。于是名字对齐在标记下，标记对齐在搜索行的 `❯` 下。名字可能超宽
/// 的调用方先自己 `…` 裁好。
pub(super) fn marked_row_head(name: &str, selected: bool) -> Vec<Span<'static>> {
    let (marker, marker_style, name_style) = if selected {
        (
            MODEL_MARKER.to_string(),
            Style::new().fg(model_selected_color()),
            Style::new()
                .fg(model_selected_color())
                .add_modifier(Modifier::BOLD),
        )
    } else {
        (
            " ".repeat(cols(MODEL_MARKER)),
            Style::default(),
            Style::new().fg(model_id_color()),
        )
    };
    vec![
        Span::raw(MODEL_INDENT),
        Span::styled(marker, marker_style),
        Span::styled(name.to_string(), name_style),
    ]
}

/// [`marked_row_head`] 在行名之前消耗的列数：缩进加标记。
pub(super) fn row_head_cols() -> usize {
    cols(MODEL_INDENT) + cols(MODEL_MARKER)
}

/// 把 `text` 的首字母改成大写：`crest` 读作 `Crest`。
pub(super) fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// 带预览的选择器预览区上方的说明：codex 的页头，粗体标题压在压暗副标题
/// 上，说明预览展示的是什么。用两行而不是一行 `Title — subtitle`，这样
/// 在标准终端的预览列里说明能完整阅读。每行仍按 `width` 用 `…` 裁齐而
/// 非换行，于是无论高亮什么，预览都保持同一形状。
pub(super) fn caption_lines(title: &str, subtitle: &str, width: usize) -> [Line<'static>; 2] {
    let bold = Style::new().add_modifier(Modifier::BOLD);
    let dim = Style::new().fg(model_meta_color());
    [
        Line::from(Span::styled(ellipsize(title, width), bold)),
        Line::from(Span::styled(ellipsize(subtitle, width), dim)),
    ]
}

/// 预览型选择器如何排布高亮项的预览。这是 codex 的主题选择器，由
/// `/theme`、`/mascot`、`/spinner` 共用。列表在左；终端宽度容得下列表
/// 列、间隙与预览最窄列时，预览放在它**旁边**；否则预览**堆叠**在列表
/// 下方（`docs/ui/theme.md`）。
#[derive(Clone, Copy, Debug)]
pub(super) struct PreviewLayout {
    /// 列表列宽：目录能画出的最宽行。它是目录的常量，所以旁边的预览无论
    /// 选中或搜索什么都从同一列开始。
    pub list_cols: usize,
    /// 列表列与旁边预览之间的空白列。
    pub gap: usize,
    /// 与列表并排时的最窄预览列：预览能完整阅读所需的空间。
    pub min_cols: usize,
}

impl PreviewLayout {
    /// `width` 下预览是否能放在列表旁边：列表列、间隙与预览最窄列都放
    /// 得下。
    pub fn fits_beside(self, width: u16) -> bool {
        usize::from(width) >= self.list_cols + self.gap + self.min_cols
    }

    /// 整页正文，位于搜索行与提示之间：一个空隙，列表列与预览，再一个
    /// 空隙，然后是提示。`list` 构建列表列并收到列宽，计数按它裁齐；
    /// `preview` 构建预览并收到自己的列宽。二者在
    /// [`fits_beside`](Self::fits_beside) 成立时并排，否则预览隔一个空隙
    /// 落到列表下方，并按 [`MODEL_INDENT`] 缩进。每个预览行先把自己的行
    /// 样式折进 span，于是底色（用户气泡那种）只铺自己的列，绝不会染到
    /// 旁边的列表。
    pub fn body(
        self,
        width: u16,
        list: &dyn Fn(u16) -> Vec<Line<'static>>,
        preview: &dyn Fn(u16) -> Vec<Line<'static>>,
    ) -> Vec<Line<'static>> {
        let mut rows = vec![Line::default()];
        if self.fits_beside(width) {
            // 并排时计数留在列表列里，于是窗口滚动时预览的行不会移动。
            let column_width = u16::try_from(self.list_cols).unwrap_or(width);
            let free = usize::from(width) - self.list_cols - self.gap;
            let preview = preview(u16::try_from(free).unwrap_or(width))
                .into_iter()
                .map(fold_line_style)
                .collect();
            rows.extend(lay_beside(
                list(column_width),
                self.list_cols,
                self.gap,
                preview,
            ));
        } else {
            rows.extend(list(width));
            rows.push(Line::default());
            let inner = width.saturating_sub(cols(MODEL_INDENT) as u16);
            rows.extend(preview(inner).into_iter().map(|line| {
                let mut spans = vec![Span::raw(MODEL_INDENT)];
                spans.extend(fold_line_style(line).spans);
                Line::from(spans)
            }));
        }
        rows.push(Line::default());
        rows
    }
}

/// 把 `line` 自身的样式折进它的 span（ratatui 绘制时就按这个方式打补丁），
/// 再把行本身复位为无样式，这样一行无论被并排摆放还是缩进插入，它的底色
/// 都不会染到别的内容。
fn fold_line_style(line: Line<'static>) -> Line<'static> {
    let style = line.style;
    Line::from(
        line.spans
            .into_iter()
            .map(|span| Span::styled(span.content, style.patch(span.style)))
            .collect::<Vec<_>>(),
    )
}

/// 把 `right` 逐行摆在 `left` 旁边：每个左行先补到 `left_cols` 列，再放
/// `gap` 个空白列，然后接右行。某侧先耗尽时该侧留白；右侧为空的行不带
/// 尾部补白。
fn lay_beside(
    left: Vec<Line<'static>>,
    left_cols: usize,
    gap: usize,
    right: Vec<Line<'static>>,
) -> Vec<Line<'static>> {
    let rows = left.len().max(right.len());
    let mut left = left.into_iter();
    let mut right = right.into_iter();
    (0..rows)
        .map(|_| {
            let mut spans = left.next().map(|line| line.spans).unwrap_or_default();
            let right = right.next().map(|line| line.spans).unwrap_or_default();
            if right.iter().any(|s| !s.content.is_empty()) {
                let used: usize = spans.iter().map(|s| cols(&s.content)).sum();
                spans.push(Span::raw(" ".repeat(left_cols.saturating_sub(used) + gap)));
                spans.extend(right);
            }
            Line::from(spans)
        })
        .collect()
}

/// 紧凑页每一档保留什么（见 `SHED_STEPS`）：边框的两条分隔线、溢出槽、
/// 列表行数、尾部。`❯` 搜索行在每一档都在。
#[derive(Clone, Copy)]
struct Step {
    head_rule: bool,
    arrows: bool,
    body_rows: u16,
    foot: bool,
    tail_rule: bool,
}

/// 最完整的一档紧凑页。
const BASE_STEP: Step = Step {
    head_rule: true,
    arrows: true,
    body_rows: COMPACT_LIST_ROWS,
    foot: true,
    tail_rule: true,
};

/// 带搜索行的选择器其紧凑页逐级让位的过程：每档比上一档少一行，但溢出
/// 对的位置除外——codex 的顺序（`selection_picker_layout.rs`：
/// *"optional gaps and previews yield first; headers, tabs, search, and at
/// least one result remain visible"*），并按本项目的边框做了调整：两条
/// 分隔线都不补空行（`docs/ui/view-flow.md` 的 *The frame hugs its
/// content*）：
///
/// 1. 紧凑页：分隔线、搜索行、`↑`、三行、`↓`、尾部、分隔线；
/// 2. 溢出槽——成对去掉：codex 只在三行结果旁保留箭头行；
/// 3. 顶部分隔线——这么矮的页面会占满终端，上方本来就没有内容需要区隔，
///    搜索行直接开场；
/// 4. 列表行，三行减到两行再减到一行——留下高亮行；
/// 5. 底部分隔线；
/// 6. 尾部；
/// 7. 高亮行，只剩搜索行。
const SHED_STEPS: [Step; 8] = [
    BASE_STEP,
    Step {
        arrows: false,
        ..BASE_STEP
    },
    Step {
        head_rule: false,
        arrows: false,
        ..BASE_STEP
    },
    Step {
        head_rule: false,
        arrows: false,
        body_rows: 2,
        ..BASE_STEP
    },
    Step {
        head_rule: false,
        arrows: false,
        body_rows: 1,
        ..BASE_STEP
    },
    Step {
        head_rule: false,
        arrows: false,
        body_rows: 1,
        tail_rule: false,
        ..BASE_STEP
    },
    Step {
        head_rule: false,
        arrows: false,
        body_rows: 1,
        foot: false,
        tail_rule: false,
    },
    Step {
        head_rule: false,
        arrows: false,
        body_rows: 0,
        foot: false,
        tail_rule: false,
    },
];

/// 紧凑页的一档，输出为行：`step` 保留多少 `search` 行周围的边框、列表的
/// `window`（以该档显示的行数调用）以及它下面的 `tail`（按键提示、
/// `/model` 的名字行，或者页面以列表收尾时的空——此时不画空白 `↓` 槽，
/// 免得贴住底部分隔线）。只有占位页没有尾部，而占位页不隐藏任何行，所以
/// 它的高度依然成立。
fn step_lines(
    step: Step,
    search: &Line<'static>,
    window: &dyn Fn(usize) -> (usize, Vec<Line<'static>>, usize),
    tail: &[Line<'static>],
    width: u16,
) -> Vec<Line<'static>> {
    let mut rows = Vec::new();
    if step.head_rule {
        rows.push(model_rule(width));
    }
    rows.push(search.clone());
    if step.body_rows > 0 {
        let (above, list_rows, below) = window(usize::from(step.body_rows));
        if step.arrows {
            let mut list = model_compact_list(above, list_rows, below, width);
            if tail.is_empty() && below == 0 {
                list.pop();
            }
            rows.extend(list);
        } else {
            rows.extend(list_rows);
        }
    }
    if step.foot {
        rows.extend(tail.iter().cloned());
    }
    if step.tail_rule {
        rows.push(model_rule(width));
    }
    rows
}

/// 终端高 `height` 行时带搜索行的紧凑页：`SHED_STEPS` 中第一个塞得进
/// 的——每一档都保留搜索行，因此它绝不流进 scrollback（那里的光标跟不上
/// 它）；除最后一档外都保留高亮行。`window(max)` 构建最多 `max` 行、跟随
/// 选择的列表窗口，形式同 [`list_window`]——上方藏几行、行本身、下方藏
/// 几行；占位页的窗口用 [`placeholder_window`]。与
/// [`first_page_that_fits`] 一样，选中页面与终端高度之间的区域会构建同一
/// 档。
pub(super) fn compact_page(
    height: u16,
    search: &Line<'static>,
    window: &dyn Fn(usize) -> (usize, Vec<Line<'static>>, usize),
    tail: &[Line<'static>],
    width: u16,
) -> Vec<Line<'static>> {
    let mut page = Vec::new();
    for step in SHED_STEPS {
        page = step_lines(step, search, window, tail, width);
        if page.len() <= usize::from(height) {
            break;
        }
    }
    page
}

/// 占位块——搜索无结果、列表仍在加载、目录为空——作为紧凑页的窗口
/// （[`compact_page`]）：页面还保留三行列表时给出整块，行数收缩后只给
/// 前 `max` 行。它周围没有隐藏内容，所以溢出槽保持空白。
pub(super) fn placeholder_window(
    block: &[Line<'static>],
    max: usize,
) -> (usize, Vec<Line<'static>>, usize) {
    let shown = if max >= usize::from(COMPACT_LIST_ROWS) {
        block.len()
    } else {
        max.min(block.len())
    };
    (0, block[..shown].to_vec(), 0)
}

/// `pages` 中第一个行数塞得进 `height` 的页面——按顺序尝试，最完整者
/// 在前，且只有前面的都放不下时才构建下一个；全都放不下时取最后一个，
/// 它像任何带框页面一样底部贴边。这是所有按高度调整的页面共用的规则
///（`docs/ui/view-flow.md`）：终端太矮时，可有可无的内容先于选项让位。
///
/// 页面必须按顺序收缩，这样页面的每个读者——预留高度、绘制、光标座位、
/// 文档流——无论传入终端高度还是已经为页面预留的区域（至少是选中页面的
/// 高度、至多是终端高度），都会构建出同一页。
pub(super) fn first_page_that_fits(
    height: u16,
    pages: &[&dyn Fn() -> Vec<Line<'static>>],
) -> Vec<Line<'static>> {
    let mut page = Vec::new();
    for build in pages {
        page = build();
        if page.len() <= usize::from(height) {
            break;
        }
    }
    page
}

/// `text` 按两空格缩进换行成 `color` 色的多行——[`model_placeholder_row`]
/// 的多行兄弟，用于信息文字（错误的诊断、可操作的提示、路径、描述）：
/// 选择器页面的高度由实际行数推出（`docs/ui/view-flow.md`），所以续行不花
/// 额外代价，而用户必须读的内容永不被裁掉。
pub(super) fn model_wrapped_rows(text: &str, color: Color, width: u16) -> Vec<Line<'static>> {
    inset_wrapped_rows(MODEL_INDENT, text, color, width)
}

/// [`model_wrapped_rows`] 的缩进版：列表详情的行用
/// [`MODEL_DETAIL_INDENT`]。
fn inset_wrapped_rows(indent: &str, text: &str, color: Color, width: u16) -> Vec<Line<'static>> {
    let space = (width as usize).saturating_sub(cols(indent)).max(1) as u16;
    text.split('\n')
        .flat_map(|part| super::wrap::wrap_text(part, space))
        .map(|row| {
            Line::from(vec![
                Span::raw(indent.to_string()),
                Span::styled(row, Style::new().fg(color)),
            ])
        })
        .collect()
}

/// [`model_wrapped_rows`]，但把 `text` 里每个裸 URL 都变成**可点击**的
/// （`docs/ui/links.md`）。
///
/// 链接盖在**未换行**的文本上，再由换行携带过去——这正是“载体”的意义：
/// 比一行还宽的 URL 会跨显示行硬断，而终端自带的检测只能看到某一行的
/// 文本，逐行处理会让第二段打开一个被截断的目标，那恰是 `links` 要修的
/// bug。
///
/// 调用方的颜色**保留**，只额外加下划线，而不套聊天链接的装扮：这些页面
/// 是有意给 URL 上色的（设备页把它压暗，好让代码框成为视线落点——
/// `docs/providers/copilot.md`），而下划线本身已经说明“可点击”。
pub(super) fn model_linked_rows(text: &str, color: Color, width: u16) -> Vec<Line<'static>> {
    let space = (width as usize).saturating_sub(cols(MODEL_INDENT)).max(1) as u16;
    let base = Style::new().fg(color);
    text.split('\n')
        .flat_map(|part| super::inline::wrap_inline(&linked_segments(part, base), space))
        .map(inset_row)
        .collect()
}

/// 在页面 `MODEL_INDENT` 缩进后的一条换行 span 行。
fn inset_row(spans: Vec<Span<'static>>) -> Line<'static> {
    let mut row = Vec::with_capacity(spans.len() + 1);
    row.push(Span::raw(MODEL_INDENT));
    row.extend(spans);
    Line::from(row)
}

/// 把一行切成带样式的片段：正文用 `base`，每个裸 URL 加下划线并把自己
/// 作为链接目标。
fn linked_segments(line: &str, base: Style) -> Vec<(String, Style)> {
    let mut out: Vec<(String, Style)> = Vec::new();
    let mut at = 0;
    for range in zeroth_text::links::find_urls(line) {
        if range.start > at {
            out.push((line[at..range.start].to_string(), base));
        }
        let url = &line[range.clone()];
        let dress = base.add_modifier(Modifier::UNDERLINED);
        out.push((url.to_string(), zeroth_text::links::linked(dress, url)));
        at = range.end;
    }
    if at < line.len() || out.is_empty() {
        out.push((line[at..].to_string(), base));
    }
    out
}

/// 一条模型行：`{indent}{marker}{id} [{provider}]{✓}`
///（[`marked_row_head`]）——选中行的标记与 id 点亮为青色（调色板强调色），
/// `[provider]` 标签压暗，当前生效的模型带绿色 ✓。id 用 `…` 裁齐，好让
/// 标签留在屏上、**并且**看得出被裁过——两条长 id 被静默截断会读成双胞胎。
///
/// 分组列表里 `show_provider_tag` 为 false：行上方的标题已经写明 provider，
/// 让出的列归 id。
fn model_row(
    entry: &ModelEntry,
    selected: bool,
    active: bool,
    width: u16,
    show_provider_tag: bool,
) -> Line<'static> {
    let tag = if show_provider_tag {
        format!(" [{}]", entry.provider)
    } else {
        String::new()
    };
    let active_mark = if active { MODEL_ACTIVE_MARK } else { "" };
    let reserved = row_head_cols() + cols(&tag) + cols(active_mark);
    let id_space = (width as usize).saturating_sub(reserved).max(1);
    let mut spans = marked_row_head(&ellipsize(&entry.id, id_space), selected);
    spans.push(Span::styled(tag, Style::new().fg(model_meta_color())));
    spans.push(Span::styled(
        active_mark.to_string(),
        Style::new().fg(model_active_color()),
    ));
    Line::from(spans)
}

/// 分组列表里的 provider 标题：provider 的 id，粗体压暗，挂在列表缩进
/// 下；和任何单行一样用 `…` 裁齐。
fn provider_row(provider: &str, width: u16) -> Line<'static> {
    let space = (width as usize).saturating_sub(cols(MODEL_INDENT)).max(1);
    Line::from(vec![
        Span::raw(MODEL_INDENT),
        Span::styled(
            ellipsize(provider, space),
            Style::new()
                .fg(model_meta_color())
                .add_modifier(Modifier::BOLD),
        ),
    ])
}

/// 选择器的列表行：加载中/出错/为空时只给一条占位，否则把行窗口化
///（[`centered_window`]）让选择保持**居中**，并封顶
/// [`MODEL_MENU_MAX_ROWS`] 行。分组列表把 provider 标题也算作行，且标题
/// 永远不可选中。
fn model_list_lines(picker: &ModelPicker, width: u16) -> Vec<Line<'static>> {
    match &picker.status {
        ModelLoad::Loading => vec![model_placeholder_row(
            zeroth_state::i18n::tr(zeroth_state::i18n::Key::LoadingModels),
            model_meta_color(),
            width,
        )],
        // 所有 provider 都失败：红色行（`{provider}: {reason}`）；没有逐
        // provider 错误时退回单条旧消息——**换行**显示，因为错误文本是用户
        // 唯一的诊断，窄宽度下的静默裁切曾把原因藏起来。
        ModelLoad::Error(msg) => {
            if picker.errors.is_empty() {
                model_wrapped_rows(&model_error(msg), error_color(), width)
            } else {
                picker
                    .errors
                    .iter()
                    .flat_map(|e| {
                        model_wrapped_rows(
                            &format!("{}: {}", e.provider, e.message),
                            error_color(),
                            width,
                        )
                    })
                    .collect()
            }
        }
        // 还没配密钥：给一条招手的青色提示，而不是红色错误。换行——可操作
        // 的“run /login”尾巴在任何宽度下都要活着。
        ModelLoad::NeedsLogin => {
            model_wrapped_rows(MODEL_LOGIN_HINT, model_selected_color(), width)
        }
        ModelLoad::Ready => {
            let matches = picker.matches();
            if matches.is_empty() {
                // 部分 provider 的列表还不能证明查询没有匹配——仍在抓取的
                // provider 可能正持有被搜的模型。等所有列表都落地再判断，
                // 别先闪 `No matching models` 再在几秒后补上匹配。
                let text = if picker.pending > 0 {
                    zeroth_state::i18n::tr(zeroth_state::i18n::Key::LoadingModels)
                } else if picker.models.is_empty() {
                    MODEL_NONE
                } else {
                    MODEL_NO_MATCH
                };
                return vec![model_placeholder_row(text, model_meta_color(), width)];
            }
            let cap = MODEL_MENU_MAX_ROWS as usize;
            let selected = picker.selected.min(matches.len() - 1);
            let rows = picker.rows();
            let selected_row = rows
                .iter()
                .position(|row| matches!(row, ModelListRow::Model(i) if *i == selected))
                .unwrap_or(0);
            let offset = centered_window(rows.len(), selected_row, cap);
            let visible = &rows[offset..(offset + cap).min(rows.len())];
            // 行只信任同一窗口内的上方标题；从分组中间开始的窗口保留
            // `[provider]` 标签，provider 因此永远不用猜。
            let headed: Vec<&str> = visible
                .iter()
                .filter_map(|row| match row {
                    ModelListRow::Provider(provider) => Some(*provider),
                    ModelListRow::Model(_) => None,
                })
                .collect();
            visible
                .iter()
                .map(|row| match row {
                    ModelListRow::Provider(provider) => provider_row(provider, width),
                    ModelListRow::Model(i) => model_row(
                        matches[*i],
                        *i == selected,
                        picker.is_active(matches[*i]),
                        width,
                        !headed.contains(&matches[*i].provider.as_str()),
                    ),
                })
                .collect()
        }
    }
}

/// 列表下方的 `(selected+1/total)` 计数行（[`list_counter_line`]，挂在 id
/// 之下）；没有可选项时（加载 / 错误 / 空）给空行。按宽度用压暗的 `…` 裁
/// 齐（[`clamp_spans`]）——红色的 `{provider} unavailable` 尾巴以前会画到
/// 缓冲边缘之外，用户根本看不到那个错误。
fn model_counter_line(picker: &ModelPicker, width: u16) -> Line<'static> {
    if picker.status != ModelLoad::Ready {
        return Line::default();
    }
    let matches = picker.matches();
    if matches.is_empty() {
        return Line::default();
    }
    let selected = picker.selected.min(matches.len() - 1);
    let mut spans = list_counter_line(selected, matches.len()).spans;
    // 计数旁边是多 provider 的加载状态：还有 provider 在抓取时压暗，某个
    // provider 抓完却失败时转红。
    if let Some((text, color)) = model_load_status_suffix(picker) {
        spans.push(Span::styled(
            format!("{MODEL_STATUS_SEP}{text}"),
            Style::new().fg(color),
        ));
    }
    clamp_spans(spans, width as usize)
}

/// 多 provider 加载期间紧挨 `(n/total)` 计数显示的状态尾巴：抓取未归时是
/// 压暗的 `loading more…`，有失败的 provider 时是红色的
/// `{provider} unavailable` / `N providers unavailable`。全部成功后为
/// `None`。见 `docs/providers/llm.md`。
fn model_load_status_suffix(picker: &ModelPicker) -> Option<(String, Color)> {
    if picker.pending > 0 {
        Some((
            zeroth_state::i18n::tr(zeroth_state::i18n::Key::LoadingMore).to_string(),
            model_meta_color(),
        ))
    } else if picker.errors.len() == 1 {
        Some((model_unavailable(&picker.errors[0].provider), error_color()))
    } else if !picker.errors.is_empty() {
        Some((
            model_providers_unavailable(picker.errors.len()),
            error_color(),
        ))
    } else {
        None
    }
}

/// 每个失败 provider 的失败原因，按 [`MODEL_DETAIL_INDENT`] 在列表详情下
/// 换行——计数的 `{provider} unavailable` 尾巴只说**哪个** provider，别
/// 无其他信息，而原因正是用户决定“重跑 `/login`、等过 5xx、还是查订阅”
/// 的唯一依据。全部 provider 都加载成功时为空，干净页面与以前一模一样。
///
/// 封顶 [`MODEL_ERROR_MAX_ROWS`] 行：否则一个用 HTML 页面回应被拦截请求的
/// provider 会把列表挤出边框。
fn model_error_lines(picker: &ModelPicker, width: u16) -> Vec<Line<'static>> {
    let mut rows: Vec<Line<'static>> = picker
        .errors
        .iter()
        .flat_map(|e| {
            inset_wrapped_rows(
                MODEL_DETAIL_INDENT,
                &format!("{}: {}", e.provider, e.message),
                error_color(),
                width,
            )
        })
        .collect();
    if rows.len() > MODEL_ERROR_MAX_ROWS as usize {
        rows.truncate(MODEL_ERROR_MAX_ROWS as usize);
        // 裁切必须看得出来，否则停在句子中间的原因会读成“原因到此为
        // 止”。留下的最后一行是**换行**行，本就合宽——裁到 `width - 1`
        // 才是给标记腾位置，而不是把它挤掉。
        if let Some(last) = rows.pop() {
            let text: String = last.spans.iter().map(|s| s.content.as_ref()).collect();
            let space = (width as usize).saturating_sub(1).max(1);
            let mut cut = super::wrap::truncate_cols(text.trim_end(), space);
            cut.push('…');
            rows.push(Line::from(Span::styled(
                cut,
                Style::new().fg(error_color()),
            )));
        }
    }
    rows
}

/// 计数下方那行 `Model Name: {friendly}`，写明高亮模型——按
/// [`MODEL_DETAIL_INDENT`] 挂在 id 之下；没有高亮时给空行。
fn model_name_line(picker: &ModelPicker, width: u16) -> Line<'static> {
    let Some(entry) = picker.highlighted() else {
        return Line::default();
    };
    let space = (width as usize)
        .saturating_sub(cols(MODEL_DETAIL_INDENT) + cols(MODEL_NAME_LABEL))
        .max(1);
    Line::from(vec![
        Span::raw(MODEL_DETAIL_INDENT),
        Span::styled(MODEL_NAME_LABEL, Style::new().fg(model_meta_color())),
        Span::styled(
            ellipsize(&entry.display_name, space),
            Style::new().fg(model_meta_color()),
        ),
    ])
}

/// 带框页面 `lines` 中承载 `❯` 提示的那一行——`/login` 的列表过滤或密钥
/// 输入、`/skills` 的搜索行——没有则为 `None`（`/login` 的登录页是等待
/// 而不是输入）。
///
/// **找出来，不靠数。** `/login` 的密钥输入以前固定在某个常量行，可
/// provider 的描述块一旦搬到它上方就不再成立——那块的高度取决于终端有
/// 多窄——`/skills` 的搜索行同样落在会换行的会话关闭提示之下。从绘制所用
/// 的那一页里把行读回来，是 `menu_marker_seat` 的规则，于是它不可能与
/// 屏幕上的内容漂移。
pub(super) fn view_prompt_row(lines: &[Line<'static>]) -> Option<u16> {
    view_row_of(lines, MODEL_PROMPT)
}

/// 带框页面 `lines` 中承载内容恰为 `prompt` 的 span 的那一行——
/// [`view_prompt_row`] 的通用版，用于提示不是 `❯` 的输入，如 `/mcp` 认证
/// 页的 `URL >`。没有则为 `None`。
pub(super) fn view_row_of(lines: &[Line<'static>], prompt: &str) -> Option<u16> {
    lines
        .iter()
        .position(|line| line.spans.iter().any(|s| s.content == prompt))
        .and_then(|row| u16::try_from(row).ok())
}

/// 一条占满宽度的 `─` 分隔线，用边框色（选择器的上下边框，与输入框的
/// 分隔线一致）。
pub(super) fn model_rule(width: u16) -> Line<'static> {
    Line::from(Span::styled(
        VIEW_RULE.repeat(width as usize),
        Style::new().fg(border_color()),
    ))
}

/// 带框页面展开为行——用户稿与每个选择器页面的形状
///（`docs/ui/view-flow.md` 的 *A picker's page*）：顶部分隔线、
/// `Select model` 标题及其压暗副标题、空隙、`❯` 搜索行、空隙、可滚动的
/// 模型列表（每行 `→ id [provider] ✓`，`→` 正在 `❯` 之下），以及——有
/// 真实模型高亮时——挂在 id 之下的 `(n/total)` 计数与 `Model Name:` 行，
/// 直抵底部分隔线（占位页两者皆无，由占位收尾）。两条分隔线都不贴空行
///（`docs/ui/view-flow.md` 的 *The frame hugs its content*）。
///
/// 三页中第一个放得进 `height` 行的（[`first_page_that_fits`]）：**完整**
/// 页；终端放不下时用保留页头的**紧凑**页
///（[`compact_page_with_header`]）——溢出槽之间三行模型，计数与失败
/// provider 的行先让位；再矮就用无页头的紧凑页及其逐档收缩
///（[`compact_page`]），槽、分隔线、行一行行去掉——搜索行与高亮模型因此
/// 留在屏上（`docs/ui/view-flow.md` 的 *A page that sheds rows before it
/// flows*）。选择器没有提示行，所以紧凑页把高亮模型的 `Model Name:` 行
/// 放在兄弟姐妹放提示的位置，形状因此一致。占位页（加载、错误、无匹配）
/// 列表之下什么都没有，由占位收尾，收缩方式相同，并保留已输入的内容。
/// 与 [`render_model_picker`] 绘制、`layout::model_picker_rows` 计数的是
/// 同一页，预留高度与实际绘制的行因此不可能对不上。
pub(super) fn model_view_lines(
    picker: &ModelPicker,
    width: u16,
    height: u16,
) -> Vec<Line<'static>> {
    let header = picker_header(MODEL_TITLE, MODEL_SUBTITLE, width);
    let search = search_line(&picker.query);
    if !model_has_detail(picker) {
        // 占位页（加载 / 错误 / 需登录 / 无匹配）既无计数也无可展示的名
        // 字，由占位收尾。
        let block = model_list_lines(picker, width);
        let whole = || {
            let mut body = vec![Line::default()];
            body.extend(block.iter().cloned());
            picker_page(&header, &search, body, width)
        };
        let compact = || {
            compact_page(
                height,
                &search,
                &|max| placeholder_window(&block, max),
                &[],
                width,
            )
        };
        return first_page_that_fits(height, &[&whole, &compact]);
    }
    let whole = || {
        let mut body = vec![Line::default()];
        body.extend(model_list_lines(picker, width));
        body.push(model_counter_line(picker, width));
        body.push(Line::default());
        body.push(model_name_line(picker, width));
        body.extend(model_error_lines(picker, width));
        picker_page(&header, &search, body, width)
    };
    let matches = picker.matches();
    let selected = picker.selected.min(matches.len() - 1);
    let rows = picker.rows();
    let selected_row = rows
        .iter()
        .position(|row| matches!(row, ModelListRow::Model(i) if *i == selected))
        .unwrap_or(0);
    let window = |max| {
        let (above, range, below) = list_window(rows.len(), selected_row, max);
        let visible = &rows[range];
        let headed: Vec<&str> = visible
            .iter()
            .filter_map(|row| match row {
                ModelListRow::Provider(provider) => Some(*provider),
                ModelListRow::Model(_) => None,
            })
            .collect();
        let rows = visible
            .iter()
            .map(|row| match row {
                ModelListRow::Provider(provider) => provider_row(provider, width),
                ModelListRow::Model(i) => model_row(
                    matches[*i],
                    *i == selected,
                    picker.is_active(matches[*i]),
                    width,
                    !headed.contains(&matches[*i].provider.as_str()),
                ),
            })
            .collect();
        (above, rows, below)
    };
    let name = [model_name_line(picker, width)];
    let with_header = || compact_page_with_header(&header, &search, &window, &name, width);
    let compact = || compact_page(height, &search, &window, &name, width);
    first_page_that_fits(height, &[&whole, &with_header, &compact])
}

/// 把**内联** `/model` 选择器画进实时区域，代替输入框。页面按区域高度
/// 构建——完整列表、紧凑页，或该页逐档收缩到只剩搜索行——因此总能放下，
/// 什么也不会流走（`docs/ui/view-flow.md`）。纯函数——由 `render_live`
/// 绘制。见 `docs/providers/llm.md`。
pub fn render_model_picker(area: Rect, buf: &mut Buffer, picker: &ModelPicker) {
    super::view_flow::render_framed_tail(
        area,
        buf,
        model_view_lines(picker, area.width, area.height),
    );
}
