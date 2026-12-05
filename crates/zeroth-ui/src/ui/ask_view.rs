//! 内联的 `AskUserQuestion` 模态框：问题标签条、编号选项、并排预览面板，
//! 以及提交复核页。详见 `docs/tools/ask.md`。
//!
//! 它是权限提示（[`super::permission_view`]）的兄弟：同一个构建器
//! （[`build_page`]）产出全部行**和**硬件光标的落点，[`ask_height`] 据此
//! 预留行数并夹到终端高度，因此预留高度、实际绘制与光标从不互相错位。
//! 页面自底向上锚定，溢出部分留在上方滚动区，用户始终看着输入框。

use zeroth_app::app::{AskAnswerState, AskInput, AskPrompt, AskRow, ask_row_number, ask_rows};
use zeroth_model::ask::{AskOption, AskQuestion};

use super::model_view::list_window;
use super::theme::*;
use super::wrap::{cols, ellipsize, truncate_cols, wrap_output};
use super::*;

/// 与输入框边框同色的整宽框线——模态框的外框。
fn frame_rule(width: u16) -> Line<'static> {
    Line::from(Span::styled(
        PERMISSION_RULE.repeat(width as usize),
        Style::new().fg(border_color()),
    ))
}

/// 收尾框线：普通一条，或空闲计时运行时带倒计时（见
/// `docs/ui/timing.md`）。
fn closing_rule(width: u16, remaining: Option<std::time::Duration>) -> Line<'static> {
    let Some(left) = remaining else {
        return frame_rule(width);
    };
    let secs = u64::try_from(left.as_millis().div_ceil(1000)).unwrap_or(u64::MAX);
    let count = super::login_view::countdown(std::time::Duration::from_secs(secs));
    let label = format!(" {}{count} ", ask_timeout_prefix());
    let Some(lead) = (width as usize)
        .checked_sub(cols(&label) + 1)
        .filter(|lead| *lead >= ASK_TIMEOUT_MIN_LEAD)
    else {
        return frame_rule(width);
    };
    let ground = if secs < ASK_TIMEOUT_WARN.as_secs() {
        ask_timeout_warn_bg()
    } else {
        ask_timeout_bg()
    };
    let border = Style::new().fg(border_color());
    Line::from(vec![
        Span::styled(PERMISSION_RULE.repeat(lead), border),
        Span::styled(label, Style::new().fg(ask_timeout_fg()).bg(ground)),
        Span::styled(PERMISSION_RULE, border),
    ])
}

/// 左缩进一格、按宽度折行的普通文本行。
fn inset_lines(text: &str, color: Color, width: u16) -> Vec<Line<'static>> {
    let room = (width as usize).saturating_sub(cols(ASK_INDENT)).max(1);
    wrap_output(text, room as u16)
        .into_iter()
        .map(|row| {
            Line::from(vec![
                Span::raw(ASK_INDENT),
                Span::styled(row, Style::new().fg(color)),
            ])
        })
        .collect()
}

/// 主体下方的提示行：`{键}{说明}` 对用 ` · ` 连接，键用强调色，
/// 说明用暗色。
fn hint_line(pairs: &[(&str, &str)]) -> Line<'static> {
    let mut spans = vec![Span::raw(ASK_INDENT)];
    for (i, (key, label)) in pairs.iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled(
                PERMISSION_HINT_SEPARATOR,
                Style::new().fg(permission_hint_text_color()),
            ));
        }
        spans.push(Span::styled(
            (*key).to_string(),
            Style::new().fg(permission_hint_key_color()),
        ));
        spans.push(Span::styled(
            (*label).to_string(),
            Style::new().fg(permission_hint_text_color()),
        ));
    }
    Line::from(spans)
}

/// 标签条：`←  ☒ 咖啡风格  ☒ 演示主题  ✔ 提交  →`，按需带 `(answered/total)`
/// 计数、工具名（`AskUserQuestion`）与首个未答项的 `*`。
fn tab_strip(prompt: &AskPrompt, width: u16) -> Line<'static> {
    let dim = Style::new().fg(ask_chip_color());
    let current = Style::new()
        .fg(ask_chip_current_fg())
        .bg(ask_chip_current_bg());
    let mut spans = vec![Span::raw(ASK_INDENT)];
    if prompt.has_submit_tab() {
        spans.push(Span::styled(ASK_ARROW_LEFT, dim));
        spans.push(Span::raw(ASK_CHIP_GAP));
    }
    for (i, question) in prompt.request.questions.iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw(ASK_CHIP_GAP));
        }
        let mark = if prompt.answers[i].answered() {
            ASK_CHIP_ANSWERED
        } else {
            ASK_CHIP_UNANSWERED
        };
        // 页头写问题标签；标签为空时退回 `Question N`。
        let header = Some(question.header.trim())
            .filter(|h| !h.is_empty())
            .map_or_else(|| ask_question_heading(i + 1), str::to_string);
        let text = format!(" {mark} {header} ");
        spans.push(Span::styled(
            text,
            if prompt.tab == i { current } else { dim },
        ));
    }
    if prompt.has_submit_tab() {
        spans.push(Span::raw(ASK_CHIP_GAP));
        let text = format!(" {ASK_CHIP_SUBMIT} Submit ");
        spans.push(Span::styled(
            text,
            if prompt.on_submit_tab() { current } else { dim },
        ));
        spans.push(Span::raw(ASK_CHIP_GAP));
        spans.push(Span::styled(ASK_ARROW_RIGHT, dim));
    }
    // 按宽度裁剪，窄终端上绝不折行。
    let mut line = Line::from(spans);
    let mut used = 0usize;
    line.spans.retain_mut(|span| {
        let w = cols(&span.content);
        if used + w <= width as usize {
            used += w;
            true
        } else {
            let room = (width as usize).saturating_sub(used);
            used = width as usize;
            if room == 0 {
                return false;
            }
            span.content = truncate_cols(&span.content, room).into();
            true
        }
    });
    line
}

/// 行首列数：内缩 + `❯ ` 标记位 + `N. ` 编号位。
fn row_lead(selected: bool, number: Option<usize>) -> Vec<Span<'static>> {
    let marker = if selected {
        PERMISSION_MARKER.to_string()
    } else {
        " ".repeat(cols(PERMISSION_MARKER))
    };
    let number = match number {
        Some(n) => format!("{n}. "),
        None => "   ".to_string(),
    };
    let style = if selected {
        Style::new().fg(permission_selected_color())
    } else {
        Style::default()
    };
    vec![
        Span::raw(ASK_INDENT),
        Span::styled(format!("{marker}{number}"), style),
    ]
}

/// 行内容起始列——说明行与编辑区都从这里开始。
fn text_column() -> usize {
    cols(ASK_INDENT) + cols(PERMISSION_MARKER) + cols("1. ")
}

/// 一个选项的标签 span：多选框、标签，以及带 `›` 的预览提示。
fn label_spans(
    question: &AskQuestion,
    option: &AskOption,
    picked: bool,
    selected: bool,
) -> Vec<Span<'static>> {
    let style = if selected {
        Style::new().fg(permission_selected_color())
    } else {
        Style::default()
    };
    let mut spans = Vec::new();
    if question.multi_select {
        let (mark, mark_style) = if picked {
            (ASK_CHECKED, Style::new().fg(ask_picked_color()))
        } else {
            (ASK_UNCHECKED, style)
        };
        spans.push(Span::styled(mark.to_string(), mark_style));
    }
    spans.push(Span::styled(option.label.clone(), style));
    if !question.multi_select && picked {
        spans.push(Span::styled(
            ASK_PICKED_MARK.to_string(),
            Style::new().fg(ask_picked_color()),
        ));
    }
    spans
}

/// 模态框的构建结果：区域内每一行；编辑中时还包含硬件光标的落点
/// `(行, 列)`。
#[derive(Default)]
struct AskPage {
    lines: Vec<Line<'static>>,
    cursor: Option<(usize, usize)>,
    marker: Option<usize>,
}

/// 问题页如何摆放选项说明。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DescLayout {
    /// 完整折行——整页布局。
    Wrapped,
    /// 每个说明裁成一行并以 `…` 收尾，页高因此恒定。
    OneRow,
    /// 不显示说明。
    Hidden,
}

/// 页面保留什么——终端放不下整页时逐级舍弃的一档。
#[derive(Clone, Copy, Debug)]
struct Rung {
    /// 是否显示问题标签条。
    chips: bool,
    /// 普通布局的说明方式。
    descriptions: DescLayout,
    /// 普通布局的窗口：↑/↓ 溢出槽之间最多这么多行，`None` 表示不设窗口、全部显示。
    window: Option<u16>,
    /// 并排布局的暗色 `Notes: press n to add notes` 行——装不下时先舍弃；
    /// 已输入的备注与输入字段仍按此提示显示。
    notes_hint: bool,
    /// 并排布局的面板是否裁到选项列高。
    panel_capped: bool,
}

impl Rung {
    /// 整页。
    const WHOLE: Self = Self {
        chips: true,
        descriptions: DescLayout::Wrapped,
        window: None,
        notes_hint: true,
        panel_capped: false,
    };
}

/// 普通问题页的档位：说明先裁成一行，再藏起来；随后按选中位置开窗——
/// 紧凑页的窗口——最后连标签条也收起。与 codex 一致：越不重要的越先让位，
/// 标签条与至少一行保留得最久。
const LIST_RUNGS: [Rung; 5] = [
    Rung::WHOLE,
    Rung {
        descriptions: DescLayout::OneRow,
        ..Rung::WHOLE
    },
    Rung {
        descriptions: DescLayout::Hidden,
        ..Rung::WHOLE
    },
    Rung {
        descriptions: DescLayout::Hidden,
        window: Some(COMPACT_LIST_ROWS),
        ..Rung::WHOLE
    },
    Rung {
        chips: false,
        descriptions: DescLayout::Hidden,
        window: Some(COMPACT_LIST_ROWS),
        ..Rung::WHOLE
    },
];

/// 并排问题页的档位：先去掉暗色提示行（按键提示里仍有 `n`），再把面板
/// 裁到选项列高，最后收起标签条。选项至多几行，从不设窗口。
const PREVIEW_RUNGS: [Rung; 4] = [
    Rung::WHOLE,
    Rung {
        notes_hint: false,
        ..Rung::WHOLE
    },
    Rung {
        notes_hint: false,
        panel_capped: true,
        ..Rung::WHOLE
    },
    Rung {
        chips: false,
        notes_hint: false,
        panel_capped: true,
        ..Rung::WHOLE
    },
];

/// 在 `width` 下构建模态框——取该页档位中第一条放得下的；编辑器打开时
/// 总是用编辑布局；提交页单独处理。
fn build_page(app: &App, width: u16, height: u16) -> AskPage {
    let Some(prompt) = app.ask() else {
        return AskPage::default();
    };
    let fits: &[Rung] = if prompt.on_submit_tab() {
        &[Rung::WHOLE]
    } else if prompt
        .current_question()
        .is_some_and(AskQuestion::has_previews)
    {
        &PREVIEW_RUNGS
    } else {
        &LIST_RUNGS
    };
    let mut build = AskPage::default();
    for fit in fits {
        build = page_for(app, prompt, width, *fit);
        if build.lines.len() <= usize::from(height) {
            break;
        }
    }
    build
}

/// 在 `width` 下构建一页，保留 `fit` 指定的内容：框线 → 标签条 → 说明 →
/// 窗口 → 提示 → 收尾框线，从上到下堆叠。
fn page_for(app: &App, prompt: &AskPrompt, width: u16, fit: Rung) -> AskPage {
    let mut lines = vec![frame_rule(width)];
    if fit.chips {
        lines.push(tab_strip(prompt, width));
        lines.push(Line::default());
    }
    let mut cursor = None;
    let mut marker = None;
    if prompt.on_submit_tab() {
        render_review(prompt, width, &mut lines, &mut marker);
        lines.push(Line::default());
    } else if let Some(question) = prompt.current_question() {
        lines.extend(inset_lines(&question.question, Color::Reset, width));
        if question.has_previews() {
            lines.push(Line::default());
            render_preview(
                app,
                prompt,
                question,
                width,
                fit,
                &mut lines,
                &mut cursor,
                &mut marker,
            );
            lines.push(Line::default());
        } else {
            // 列表自带间距：空行或溢出槽；构建器只负责上下框线。
            render_list(
                app,
                prompt,
                question,
                width,
                fit,
                &mut lines,
                &mut cursor,
                &mut marker,
            );
        }
    } else {
        lines.push(Line::default());
    }
    lines.push(hint_line(&hint_pairs(prompt)));
    lines.push(closing_rule(width, prompt.remaining));
    AskPage {
        lines,
        cursor,
        marker,
    }
}

/// 模态框当前状态的按键提示对。编辑字段会写出提交/换行键，其余状态按
/// 页面给出对应的键。
fn hint_pairs(prompt: &AskPrompt) -> Vec<(&'static str, &'static str)> {
    match prompt.input_mode {
        AskInput::Other => vec![ask_hint_accept(), ask_hint_newline(), ask_hint_back()],
        AskInput::Notes => vec![ask_hint_save_back(), ask_hint_newline()],
        AskInput::Select => {
            let mut out = vec![ask_hint_select()];
            if prompt.has_submit_tab() {
                out.push(ask_hint_navigate_tab());
            } else {
                out.push(ask_hint_navigate_arrows());
            }
            if prompt
                .current_question()
                .is_some_and(AskQuestion::has_previews)
            {
                out.push(ask_hint_add_notes());
            }
            out.push(ask_hint_cancel());
            out
        }
    }
}

/// 普通问题页的一行：它的若干文本行、光标落点（若在本行）与是否标记。
struct RowLines {
    lines: Vec<Line<'static>>,
    cursor: Option<(usize, usize)>,
    selected: bool,
}

/// 紧凑页在模态框内缩处预留的溢出槽：`↑ N more` / `↓ N more`，
/// 两侧各一个。
fn overflow_line(arrow: &str, hidden: usize, direction: &str) -> Line<'static> {
    if hidden == 0 {
        return Line::default();
    }
    Line::from(vec![
        Span::raw(ASK_INDENT),
        Span::styled(
            model_more(arrow, hidden, direction),
            Style::new().fg(ask_desc_color()),
        ),
    ])
}

/// 普通（无预览）布局的问题页：所有行占满宽度，窗口化选项并留出溢出槽，
/// 提示行与收尾框线在尾部。
#[allow(clippy::too_many_arguments)] // one page, the builder's whole state
fn render_list(
    app: &App,
    prompt: &AskPrompt,
    question: &AskQuestion,
    width: u16,
    fit: Rung,
    lines: &mut Vec<Line<'static>>,
    cursor: &mut Option<(usize, usize)>,
    marker: &mut Option<usize>,
) {
    let blocks = row_blocks_for(app, prompt, question, width, fit.descriptions);
    let selected = prompt.row.min(blocks.len().saturating_sub(1));
    let (above, range, below) = match fit.window {
        Some(max) => list_window(blocks.len(), selected, usize::from(max)),
        None => (0, 0..blocks.len(), 0),
    };
    lines.push(overflow_line(
        HOOKS_UP_MARKER,
        above,
        model_direction_above(),
    ));
    for block in &blocks[range] {
        if block.selected {
            *marker = Some(lines.len());
        }
        if let Some((row, col)) = block.cursor {
            *cursor = Some((lines.len() + row, col));
        }
        lines.extend(block.lines.iter().cloned());
    }
    lines.push(overflow_line(
        HOOKS_DOWN_MARKER,
        below,
        model_direction_below(),
    ));
}

/// 普通问题页的所有行，每个 [`RowLines`] 一段；选项按窗口裁切与标记。
fn row_blocks_for(
    app: &App,
    prompt: &AskPrompt,
    question: &AskQuestion,
    width: u16,
    descriptions: DescLayout,
) -> Vec<RowLines> {
    let state = &prompt.answers[prompt.tab];
    let desc_indent = " ".repeat(
        text_column()
            + if question.multi_select {
                cols(ASK_CHECKED)
            } else {
                0
            },
    );
    let room = (width as usize).saturating_sub(text_column()).max(1);
    let mut blocks = Vec::new();
    for (at, row) in ask_rows(question).iter().enumerate() {
        let selected = prompt.row == at;
        let number = ask_row_number(question, *row);
        let mut block = RowLines {
            lines: Vec::new(),
            cursor: None,
            selected,
        };
        match *row {
            AskRow::Option(i) => {
                let picked = state.selected.contains(&i);
                let mut spans = row_lead(selected, number);
                spans.extend(label_spans(
                    question,
                    &question.options[i],
                    picked,
                    selected,
                ));
                block.lines.push(Line::from(spans));
                let description = question.options[i].description.trim();
                if !description.is_empty() {
                    let desc_room = (width as usize).saturating_sub(cols(&desc_indent)).max(1);
                    let rows = match descriptions {
                        DescLayout::Wrapped => wrap_output(description, desc_room as u16),
                        DescLayout::OneRow => vec![ellipsize(
                            &description.split_whitespace().collect::<Vec<_>>().join(" "),
                            desc_room,
                        )],
                        DescLayout::Hidden => Vec::new(),
                    };
                    for text in rows {
                        block.lines.push(Line::from(vec![
                            Span::raw(desc_indent.clone()),
                            Span::styled(text, Style::new().fg(ask_desc_color())),
                        ]));
                    }
                }
            }
            AskRow::Other => {
                block.lines = other_lines(
                    app,
                    prompt,
                    question,
                    state,
                    selected,
                    room,
                    0,
                    &mut block.cursor,
                );
            }
            AskRow::Confirm => {
                let mut spans = row_lead(selected, None);
                spans.push(Span::styled(
                    ask_confirm_label().to_string(),
                    if selected {
                        Style::new().fg(permission_selected_color())
                    } else {
                        Style::default()
                    },
                ));
                block.lines.push(Line::from(spans));
            }
            AskRow::Chat => {
                let mut spans = row_lead(selected, number);
                spans.push(Span::styled(
                    ask_chat_label().to_string(),
                    if selected {
                        Style::new().fg(permission_selected_color())
                    } else {
                        Style::default()
                    },
                ));
                block.lines.push(Line::from(spans));
            }
        }
        blocks.push(block);
    }
    blocks
}

/// 把多行文本压成单行显示（已接受的 Other 答案可能很长）：换行显示为
/// `↵ `，输入里的行尾空格去掉，制表符展开，控制字符转义。
fn single_line(text: &str) -> String {
    text.trim().replace('\n', " ")
}

/// 自由文本 “Other” 行的各种状态：编辑中是带光标的**输入字段**（Shift+Enter
/// 换行，粘贴占位符），其余时候是单行；光标以（视觉行, 列）暂存，待下方
/// 对齐列起点后再转成绝对位置。
#[allow(clippy::too_many_arguments)] // one row, many facts about it
fn other_lines(
    app: &App,
    prompt: &AskPrompt,
    question: &AskQuestion,
    state: &zeroth_app::app::AskAnswerState,
    selected: bool,
    room: usize,
    at_line: usize,
    cursor: &mut Option<(usize, usize)>,
) -> Vec<Line<'static>> {
    let number = ask_row_number(question, AskRow::Other);
    let style = if selected {
        Style::new().fg(permission_selected_color())
    } else {
        Style::default()
    };
    if prompt.input_mode == AskInput::Other {
        let field = super::layout::text_field_width(u16::try_from(room).unwrap_or(u16::MAX));
        let (crow, ccol) = app.editor.input.cursor_row_col(field);
        *cursor = Some((at_line + crow, text_column() + ccol));
        let continuation = " ".repeat(text_column());
        return app
            .editor
            .input
            .display_rows(field)
            .into_iter()
            .enumerate()
            .map(|(i, text)| {
                let mut spans = if i == 0 {
                    row_lead(selected, number)
                } else {
                    vec![Span::raw(continuation.clone())]
                };
                spans.push(Span::styled(text, style));
                Line::from(spans)
            })
            .collect();
    }
    let mut spans = row_lead(selected, number);
    if question.multi_select {
        let (mark, mark_style) = if state.other_chosen {
            (ASK_CHECKED, Style::new().fg(ask_picked_color()))
        } else {
            (ASK_UNCHECKED, style)
        };
        spans.push(Span::styled(mark.to_string(), mark_style));
    }
    let text = single_line(&state.other);
    if text.is_empty() {
        spans.push(Span::styled(ask_other_label().to_string(), style));
    } else {
        spans.push(Span::styled(truncate_cols(&text, room).to_string(), style));
        if !question.multi_select && state.other_chosen {
            spans.push(Span::styled(
                ASK_PICKED_MARK.to_string(),
                Style::new().fg(ask_picked_color()),
            ));
        }
    }
    vec![Line::from(spans)]
}

/// **并排**布局的问题页（任一选项带预览）：左列是行，右列是聚焦选项的预览
/// 面板与 `Notes` 块；Chat 行在下方占满整宽；窄于
/// [`PREVIEW_MIN_PANEL`] 时退回普通布局。
#[allow(clippy::too_many_arguments)] // one page, the builder's whole state
fn render_preview(
    app: &App,
    prompt: &AskPrompt,
    question: &AskQuestion,
    width: u16,
    fit: Rung,
    lines: &mut Vec<Line<'static>>,
    cursor: &mut Option<(usize, usize)>,
    marker: &mut Option<usize>,
) {
    let state = &prompt.answers[prompt.tab];
    let rows = ask_rows(question);
    // 左列：除 Chat 外的所有行（Chat 在下方占满整宽）。
    let left_rows: Vec<AskRow> = rows
        .iter()
        .copied()
        .filter(|row| *row != AskRow::Chat)
        .collect();
    // 宽度取最宽左行，并限制在既能留下可用面板、又不超过一半的比例内。
    let left_max = ((f32::from(width) * ASK_LEFT_MAX_SHARE) as usize).max(text_column() + 8);
    let left_width = left_rows
        .iter()
        .map(|row| {
            text_column()
                + match *row {
                    AskRow::Option(i) => cols(&question.options[i].label),
                    AskRow::Other => cols(ask_other_label()).max(cols(state.other.trim())),
                    AskRow::Confirm => cols(ask_confirm_label()),
                    AskRow::Chat => 0,
                }
                + cols(ASK_PICKED_MARK)
        })
        .max()
        .unwrap_or(text_column())
        .min(left_max);
    let panel_x = left_width + 2;
    let panel_width = (width as usize).saturating_sub(panel_x + 1);
    // 面板显示聚焦选项的预览；焦点不在选项上时退回选中项，再没有就取首个
    // 带预览的选项，仍没有则用 squeezed 行。
    let focused = match rows.get(prompt.row) {
        Some(AskRow::Option(i)) => Some(*i),
        _ => None,
    };
    let shown = focused
        .filter(|i| {
            question
                .options
                .get(*i)
                .is_some_and(|o| o.preview.is_some())
        })
        .or_else(|| state.selected.iter().next().copied())
        .filter(|i| {
            question
                .options
                .get(*i)
                .is_some_and(|o| o.preview.is_some())
        })
        .or_else(|| question.options.iter().position(|o| o.preview.is_some()));
    // 左列每个逻辑行可占多条**视觉**行：Other 字段会折行；光标作为待定座位
    // 记下来，等下方对齐列起点后转成绝对位置。
    let entry_room = left_width.saturating_sub(text_column()).max(1);
    let mut left: Vec<Vec<Span<'static>>> = Vec::new();
    let mut pending_cursor: Option<(usize, usize)> = None;
    let mut pending_marker: Option<usize> = None;
    for (at, row) in left_rows.iter().enumerate() {
        let selected = prompt.row == at;
        if selected {
            // 高亮左行的首条视觉行——待下方对齐列起点后转成绝对位置。
            pending_marker = Some(left.len());
        }
        match *row {
            AskRow::Option(idx) => {
                let picked = state.selected.contains(&idx);
                let mut spans = row_lead(selected, ask_row_number(question, *row));
                spans.extend(label_spans(
                    question,
                    &question.options[idx],
                    picked,
                    selected,
                ));
                left.push(spans);
            }
            AskRow::Other => {
                let at_row = left.len();
                let mut sub = None;
                for line in other_lines(
                    app, prompt, question, state, selected, entry_room, at_row, &mut sub,
                ) {
                    left.push(line.spans);
                }
                if let Some((vrow, col)) = sub {
                    pending_cursor = Some((vrow, col));
                }
            }
            AskRow::Confirm => {
                let mut spans = row_lead(selected, None);
                spans.push(Span::styled(
                    ask_confirm_label().to_string(),
                    if selected {
                        Style::new().fg(permission_selected_color())
                    } else {
                        Style::default()
                    },
                ));
                left.push(spans);
            }
            AskRow::Chat => {}
        }
    }
    // 面板行：显示它可能展示的全部预览行，或裁到——不高于选项列（至少一条
    // 内容行）。
    let max_rows = if fit.panel_capped {
        left.len().max(3) - 2
    } else {
        ASK_PREVIEW_MAX_ROWS
    };
    let panel = shown
        .and_then(|i| question.options[i].preview.as_deref())
        .map(|preview| preview_box(preview, panel_width, max_rows))
        .unwrap_or_default();
    let zip_start = lines.len();
    if let Some((vrow, col)) = pending_cursor {
        *cursor = Some((zip_start + vrow, col));
    }
    if let Some(vrow) = pending_marker {
        *marker = Some(zip_start + vrow);
    }
    let total = left.len().max(panel.len());
    for i in 0..total {
        let mut spans: Vec<Span<'static>> = left.get(i).cloned().unwrap_or_default();
        let mut used: usize = spans.iter().map(|s| cols(&s.content)).sum();
        // 左行超宽时裁切，面板因此保持在网格上。
        if used > left_width {
            clip_run(&mut spans, left_width);
            used = left_width;
        }
        if let Some(panel_row) = panel.get(i) {
            spans.push(Span::raw(" ".repeat(panel_x.saturating_sub(used))));
            spans.extend(panel_row.iter().cloned());
        }
        lines.push(Line::from(spans));
    }
    // 面板下方的 Notes 块，与面板同列（参考提示写着“press n”）。
    let notes_typed = prompt.input_mode == AskInput::Notes || !state.notes.trim().is_empty();
    if notes_typed || fit.notes_hint {
        lines.push(Line::default());
        notes_lines(app, prompt, state, width, panel_x, lines, cursor);
    }
    // Chat 行，下方占满整宽。
    lines.push(Line::default());
    if let Some(at) = rows.iter().position(|row| *row == AskRow::Chat) {
        let selected = prompt.row == at;
        if selected {
            *marker = Some(lines.len());
        }
        let mut spans = row_lead(selected, ask_row_number(question, AskRow::Chat));
        spans.push(Span::styled(
            ask_chat_label().to_string(),
            if selected {
                Style::new().fg(permission_selected_color())
            } else {
                Style::default()
            },
        ));
        lines.push(Line::from(spans));
    }
}

/// 并排页在面板列 `panel_x` 的 Notes 行：提示、输入字段与已记的备注（以
/// `Notes:` 为前缀）。
fn notes_lines(
    app: &App,
    prompt: &AskPrompt,
    state: &AskAnswerState,
    width: u16,
    panel_x: usize,
    lines: &mut Vec<Line<'static>>,
    cursor: &mut Option<(usize, usize)>,
) {
    let notes_pad = " ".repeat(panel_x);
    let notes_room = (width as usize)
        .saturating_sub(panel_x + cols(ask_notes_label()))
        .max(1);
    let label = || {
        Span::styled(
            ask_notes_label().to_string(),
            Style::new().fg(ask_desc_color()),
        )
    };
    if prompt.input_mode == AskInput::Notes {
        let field = super::layout::text_field_width(u16::try_from(notes_room).unwrap_or(u16::MAX));
        let (crow, ccol) = app.editor.input.cursor_row_col(field);
        *cursor = Some((lines.len() + crow, panel_x + cols(ask_notes_label()) + ccol));
        let continuation = " ".repeat(panel_x + cols(ask_notes_label()));
        for (i, text) in app.editor.input.display_rows(field).into_iter().enumerate() {
            let mut spans = if i == 0 {
                vec![Span::raw(notes_pad.clone()), label()]
            } else {
                vec![Span::raw(continuation.clone())]
            };
            spans.push(Span::raw(text));
            lines.push(Line::from(spans));
        }
    } else if state.notes.trim().is_empty() {
        lines.push(Line::from(vec![
            Span::raw(notes_pad),
            label(),
            Span::styled(
                ask_notes_placeholder().to_string(),
                Style::new().fg(ask_desc_color()),
            ),
        ]));
    } else {
        lines.push(Line::from(vec![
            Span::raw(notes_pad),
            label(),
            Span::raw(truncate_cols(&single_line(&state.notes), notes_room).to_string()),
        ]));
    }
}

/// 把一串 span 裁到 `max` 显示列。
fn clip_run(spans: &mut Vec<Span<'static>>, max: usize) {
    let mut used = 0usize;
    spans.retain_mut(|span| {
        let w = cols(&span.content);
        if used + w <= max {
            used += w;
            true
        } else {
            let room = max.saturating_sub(used);
            used = max;
            if room == 0 {
                return false;
            }
            span.content = truncate_cols(&span.content, room).into();
            true
        }
    });
}

/// 预览面板带边框的行（宽度含边框）：内容按 `inner` 折行，高度裁到
/// `height`，短了补空行，使每行右缘对齐。
fn preview_box(preview: &str, width: usize, max_rows: usize) -> Vec<Vec<Span<'static>>> {
    let dim = Style::new().fg(ask_preview_color());
    if width < 6 {
        return Vec::new();
    }
    let inner = width - 4; // `│ ` + ` │`
    let mut rows: Vec<Vec<Span>> = Vec::new();
    rows.push(vec![Span::styled(
        format!("┌{}┐", "─".repeat(width - 2)),
        dim,
    )]);
    for line in preview.split('\n').take(max_rows.min(ASK_PREVIEW_MAX_ROWS)) {
        let text = truncate_cols(&super::assistant::expand_code_tabs(line), inner).to_string();
        let pad = inner.saturating_sub(cols(&text));
        rows.push(vec![
            Span::styled("│ ".to_string(), dim),
            Span::styled(
                format!("{text}{}", " ".repeat(pad)),
                Style::new().fg(tool_output_color()),
            ),
            Span::styled(" │".to_string(), dim),
        ]);
    }
    rows.push(vec![Span::styled(
        format!("└{}┘", "─".repeat(width - 2)),
        dim,
    )]);
    rows
}

/// 提交页：有未答问题时先放 `⚠` 警告；复核列表只列**已回答**问题
/// （`● 问题` 下接绿色 `→ 答案`，未答项略去，☐ 标签与警告已说明）；
/// 最后是收束问题与 `Submit answers` / `Cancel` 选项。
fn render_review(
    prompt: &AskPrompt,
    width: u16,
    lines: &mut Vec<Line<'static>>,
    marker: &mut Option<usize>,
) {
    lines.extend(inset_lines(ask_review_title(), Color::Reset, width));
    lines.push(Line::default());
    // 提交不完整时警告放在页首；两个模式还可能被输入字段、过小的终端挡下。
    if !prompt.answers.iter().all(AskAnswerState::answered) {
        lines.extend(inset_lines(ask_warning(), ask_warning_color(), width));
        lines.push(Line::default());
    }
    let bullet_indent = cols(ASK_INDENT) + cols(ASK_REVIEW_BULLET);
    let q_room = (width as usize).saturating_sub(bullet_indent).max(1);
    let mut listed = false;
    for (question, state) in prompt.request.questions.iter().zip(&prompt.answers) {
        // 只复核已回答的问题；未答项的 ☐ 标签与页首警告已经足够。
        if !state.answered() {
            continue;
        }
        listed = true;
        for (i, row) in wrap_output(&question.question, q_room as u16)
            .into_iter()
            .enumerate()
        {
            let lead = if i == 0 {
                Span::styled(
                    ASK_REVIEW_BULLET.to_string(),
                    Style::new().fg(system_color()),
                )
            } else {
                Span::raw(" ".repeat(cols(ASK_REVIEW_BULLET)))
            };
            lines.push(Line::from(vec![
                Span::raw(ASK_INDENT),
                lead,
                Span::raw(row),
            ]));
        }
        let answer_indent = " ".repeat(bullet_indent);
        let a_room = (width as usize)
            .saturating_sub(bullet_indent + cols(ASK_ANSWER_ARROW))
            .max(1);
        let mut labels: Vec<String> = state
            .selected
            .iter()
            .filter_map(|&i| question.options.get(i).map(|o| o.label.clone()))
            .collect();
        if state.other_chosen {
            labels.push(single_line(&state.other));
        }
        let answer = labels.join(", ");
        // 超长答案（展开的粘贴）预览要截断——页面必须放得下。
        let mut rows = wrap_output(&answer, a_room as u16);
        let capped = rows.len() > ASK_REVIEW_ANSWER_MAX_ROWS;
        if capped {
            rows.truncate(ASK_REVIEW_ANSWER_MAX_ROWS);
        }
        for (i, row) in rows.into_iter().enumerate() {
            let lead = if i == 0 {
                Span::styled(
                    ASK_ANSWER_ARROW.to_string(),
                    Style::new().fg(ask_desc_color()),
                )
            } else {
                Span::raw(" ".repeat(cols(ASK_ANSWER_ARROW)))
            };
            lines.push(Line::from(vec![
                Span::raw(answer_indent.clone()),
                lead,
                // 绿色，让记录的答案成为复核页上的视觉重点。
                Span::styled(row, Style::new().fg(ask_answer_color())),
            ]));
        }
        if capped {
            lines.push(Line::from(vec![
                Span::raw(" ".repeat(bullet_indent + cols(ASK_ANSWER_ARROW))),
                Span::styled("…".to_string(), Style::new().fg(ask_desc_color())),
            ]));
        }
    }
    if listed {
        lines.push(Line::default());
    }
    lines.extend(inset_lines(ask_review_question(), Color::Reset, width));
    lines.push(Line::default());
    for (i, label) in [ask_submit_label(), ask_cancel_label()].iter().enumerate() {
        let selected = prompt.row == i;
        if selected {
            *marker = Some(lines.len());
        }
        let mut spans = row_lead(selected, Some(i + 1));
        spans.push(Span::styled(
            (*label).to_string(),
            if selected {
                Style::new().fg(permission_selected_color())
            } else {
                Style::default()
            },
        ));
        lines.push(Line::from(spans));
    }
}

/// 打开中的问答模态框在 `width` 下的全部行，从上框线到下框线——调用方
/// 负责夹到高度。
#[must_use]
pub fn ask_lines(app: &App, width: u16, height: u16) -> Vec<Line<'static>> {
    build_page(app, width, height).lines
}

/// 问答模态框打开时的内联活区高度；未打开返回 `None`（调用方回落到
/// [`live_height`]）。与权限提示一样，只替换输入区，不遮挡上方流式内容。
#[must_use]
pub fn ask_height(app: &App, width: u16, term_height: u16) -> Option<u16> {
    app.ask()?;
    let rows = u16::try_from(ask_lines(app, width, term_height).len()).unwrap_or(u16::MAX);
    Some(rows.min(term_height.max(1)))
}

/// 模态框区域内硬件光标的 `(x, y)`：活输入字段或 Notes 字段里的座位，
/// 乘上全局内边距并换算成绝对位置。
#[must_use]
pub(super) fn ask_cursor(app: &App, width: u16, term_height: u16) -> Option<(u16, u16)> {
    let build = build_page(app, width, term_height);
    let marker_col = cols(ASK_INDENT) + cols(PERMISSION_MARKER);
    let (row, col) = build.cursor.or(build.marker.map(|row| (row, marker_col)))?;
    // 绘制自底向上锚定页面（`docs/ui/view-flow.md`），因此座位按页面尾行
    // 定位。
    let dropped = super::view_flow::view_body_skip(build.lines.len(), term_height.max(1));
    let row = row.checked_sub(dropped)?;
    Some((
        col.min(usize::from(width.saturating_sub(1))) as u16,
        row.min(usize::from(term_height.saturating_sub(1))) as u16,
    ))
}

/// 把打开中的问答模态框画满整个活区——自底向上锚定，跳过的顶部流入
/// 滚动区（`docs/ui/view-flow.md`）。纯函数；[`render_live`] 用它替换
/// 输入区，区域高度由同一构建器（[`ask_height`]）决定。
pub fn render_ask(area: Rect, buf: &mut Buffer, app: &App) {
    super::view_flow::render_framed_tail(area, buf, ask_lines(app, area.width, area.height));
}
