//! Whole-conversation rendering: the inline scrollback walk over `history` and
//! the tail a resize or an overlay return repaints from it.
//!
//! The repaint is content-anchored and reflows both directions (CLAUDE.md
//! invariant 3); the tail restores the startup banner over a short conversation
//! (`docs/ui/header.md`).

use super::theme::*;
use super::wrap::{cols, truncate_cols};
use super::*;

/// 这些行里有没有挂着展开提示。
fn carries_expand_hint(lines: &[Line<'static>]) -> bool {
    let bare = zeroth_state::i18n::ui::expand_hint().trim();
    lines
        .iter()
        .any(|line| line.spans.iter().any(|span| span.content.contains(bare)))
}

/// 同屏去重（`docs/ui/redesign.md` §1.12）：一个回合的若干折叠单元格里，只留
/// **最后一张**的 `(ctrl+o to expand)`。多张都挂一遍等于把同一句话印了四遍，
/// 而它说的是一件事：这一回合可以展开。
fn strip_expand_hint(line: &mut Line<'static>) {
    let hint = zeroth_state::i18n::ui::expand_hint();
    let bare = hint.trim();
    for span in &mut line.spans {
        if span.content.contains(bare) {
            let cleaned = span.content.replace(bare, "").trim_end().to_string();
            span.content = cleaned.into();
        }
    }
    line.spans.retain(|span| !span.content.is_empty());
}

/// 回合旁白（C2b，`docs/ui/redesign.md` §1.3.1）：一条助手消息，在下一个用户消息
/// 或回合结束之前还跟着工具调用——那就是回合中途的那句交代，不是最终答复。
fn is_interim_note(history: &[HistoryItem], index: usize) -> bool {
    if !matches!(&history[index], HistoryItem::Message(m) if m.role == Role::Assistant) {
        return false;
    }
    for item in &history[index + 1..] {
        match item {
            HistoryItem::Tool(_) | HistoryItem::AgentGroup(_) => return true,
            // 空白旁白之后直接接摘要/用户消息/压缩标记：那是收尾，不是旁白。
            HistoryItem::Summary(_)
            | HistoryItem::Compaction(_)
            | HistoryItem::Message(_)
            | HistoryItem::Background(_)
            | HistoryItem::AgentNotice(_) => return false,
            HistoryItem::TaskCall(_) | HistoryItem::Reasoning(_) | HistoryItem::HookNote(_) => {}
        }
    }
    false
}

/// 一个**已结束**回合的工具段：`history[start..end]` 全是工具类条目，紧跟
/// 最终答复（或直接被 `Summary` 收口）。返回 `(end, summary_idx)`——`end` 是
/// 本段之后要照常渲染的位置（通常就是最终答复），`summary_idx` 是收口位置，
/// 也是这一行 C11 的展开身份。不是工具段、或还在跑（先遇到用户消息/没有
/// Summary）时 `None`。
///
/// 「结束」的判据是 `Summary`：回合正常结束、被中断、被收回都会提交一件
/// （`App::end_turn` / `commit_turn_summary`），所以这里是唯一可信的边界。
///
/// 一个正常回合的形状是 `[旁白] 工具… 最终答复 Summary`：答复本身不是过程，
/// 不能被收进这一行——它恰恰是折叠之后**唯一该留在屏上**的东西。所以工具段
/// 止于最后一条助手消息；短回合（没有答复，例如中断）止于 `Summary` 本身。
fn finished_tool_turn(history: &[HistoryItem], start: usize) -> Option<(usize, usize)> {
    let mut index = start;
    let mut tools = 0usize;
    while index < history.len() {
        match &history[index] {
            HistoryItem::Tool(_) => tools += 1,
            HistoryItem::TaskCall(_)
            | HistoryItem::AgentGroup(_)
            | HistoryItem::Reasoning(_)
            | HistoryItem::HookNote(_) => {}
            // 最终答复：过程到此为止。旁白（后面还有工具）不是终点——它上面
            // 那一小段工具段还没结束，交给下一轮扫描。
            HistoryItem::Message(message) if message.role == Role::Assistant => {
                if tools == 0 || is_interim_note(history, index) {
                    return None;
                }
                // 答复与收口之间可以夹着通知（后台完成、代理完成），它们不是
                // 过程，但也不该挡住「这一回合已经结束」的判断。
                let summary = (index + 1..history.len()).find(|&at| {
                    !matches!(
                        history[at],
                        HistoryItem::TaskCall(_)
                            | HistoryItem::Reasoning(_)
                            | HistoryItem::HookNote(_)
                            | HistoryItem::Background(_)
                            | HistoryItem::AgentNotice(_)
                    )
                })?;
                return matches!(history[summary], HistoryItem::Summary(_))
                    .then_some((index, summary));
            }
            HistoryItem::Summary(_) => {
                // 一件 `Summary` 前面必须真有工具，否则那是一个纯对话回合，
                // 只该留 C7 的 `Worked for Ns`。
                return (tools > 0).then_some((index, index));
            }
            _ => return None,
        }
        index += 1;
    }
    None
}

/// C11 折叠摘要行（`docs/ui/redesign.md` §1.3.4）：`⎿ Ran 6 tools · 12.4s · ctrl+o`。
/// 失败过就换红字并把失败数提到最前。整行 dim、不换行、超宽 `…`。
fn collapsed_turn_lines(turn: &[HistoryItem], width: u16) -> Vec<Line<'static>> {
    use zeroth_state::i18n::ui as tr;
    let mut tools = 0usize;
    let mut failed = 0usize;
    let mut millis = 0u64;
    for item in turn {
        match item {
            HistoryItem::Tool(call) => {
                tools += 1;
                if call.status == ToolStatus::Failed {
                    failed += 1;
                }
                millis += call.run.duration_ms.unwrap_or(0);
            }
            // 子 agent 组与思考块也是「过程」，一起收进这一行。
            HistoryItem::AgentGroup(group) => tools += group.agents.len(),
            _ => {}
        }
    }
    let secs = millis / 1000;
    let text = if failed > 0 {
        tr::collapsed_turn_failed(failed, tools, secs)
    } else {
        tr::collapsed_turn(tools, secs)
    };
    let style = if failed > 0 {
        Style::new().fg(error_color())
    } else {
        Style::new().fg(tool_dim_color())
    };
    vec![Line::from(vec![
        Span::raw("  "),
        Span::styled(
            truncate_cols(&text, width.saturating_sub(2) as usize),
            style,
        ),
    ])]
}

/// Whether `item` is a `!` shell command's header message (`Role::Shell`).
/// Such an item gets **no** blank spacer after it: its tool's `⎿` output (or
/// the live `⎿ Running…` preview) sits flush below, forming one exec cell
/// (docs/input/shell-command.md). Shared by [`conversation_lines`] and
/// [`transcript_lines`] so the inline view and the Ctrl+O overlay agree.
pub(super) fn is_shell_header(item: &HistoryItem) -> bool {
    matches!(item, HistoryItem::Message(m) if m.role == Role::Shell)
}

/// 工具段里的树干行：一根暗色 `│`，右移 `indent` 列和它上下两张卡的 `├`/`╰`
/// 对齐，让空行也连成一条竖线。
fn trunk_line_indented(indent: usize) -> Line<'static> {
    Line::from(vec![
        Span::raw(" ".repeat(indent)),
        Span::styled("│", Style::new().fg(tool_dim_color())),
    ])
}

/// 工具卡左侧的 rail 宽度：`├─ ` / `│  ` / `   `。
const TOOL_RAIL_COLS: u16 = 3;

/// 工具卡的层级缩进：第 2 级（`LEVEL_INDENT` 的两倍）。思考和工具都比旁白低，
/// 挂在它下面的动作再低一级（`docs/ui/redesign.md` §1.3.1「层级」）。
pub(super) const TOOL_INDENT: usize = LEVEL_INDENT * 2;

/// 这一项在会话里的层级：0 = 旁白 / 最终答复 / 用户消息，1 = 思考，2 = 工具卡。
fn level(item: &HistoryItem) -> usize {
    match item {
        HistoryItem::Reasoning(_) => 1,
        HistoryItem::Tool(t) if !t.shell => 2,
        _ => 0,
    }
}

/// 把整张卡右移 `cols` 列。缩进插在 rail 之前，所以竖线跟着一起走。
fn indent_cell(lines: &mut [Line<'static>], cols: usize) {
    let pad = " ".repeat(cols);
    for line in lines.iter_mut() {
        line.spans.insert(0, Span::raw(pad.clone()));
    }
}

/// 把一张工具卡的渲染行改成回合树的分支卡：首行 `├─` / `╰─` + 状态字形，
/// 正文行用 `│  `（最后一张卡用空格收口）。行在调用前已按 `width - 3`
/// 构建，所以加回前缀后仍不超过 `width`。
fn rail_tool_cell(lines: &mut [Line<'static>], status: ToolStatus, last: bool, strip_corner: bool) {
    let Some(first) = lines.first_mut() else {
        return;
    };
    if let Some(bullet) = first
        .spans
        .iter_mut()
        .find(|span| matches!(span.content.trim_end(), "●" | "✗"))
    {
        let glyph = match status {
            ToolStatus::Waiting => "◌",
            ToolStatus::Running => "●",
            ToolStatus::Ok | ToolStatus::Backgrounded => "✓",
            ToolStatus::Failed => "✗",
        };
        bullet.content = format!("{glyph} ").into();
    }
    first.spans.insert(
        0,
        Span::styled(
            if last { "╰─ " } else { "├─ " },
            Style::new().fg(tool_dim_color()),
        ),
    );
    let body = if last { "   " } else { "│  " };
    for line in &mut lines[1..] {
        if strip_corner {
            strip_result_corner(line);
        }
        line.spans.insert(0, Span::raw(body));
    }
}

fn rail_group_cell(lines: &mut [Line<'static>], last: bool, strip_corner: bool) {
    let Some(first) = lines.first_mut() else {
        return;
    };
    first.spans.insert(
        0,
        Span::styled(
            if last { "╰─ " } else { "├─ " },
            Style::new().fg(tool_dim_color()),
        ),
    );
    first
        .spans
        .insert(1, Span::styled("✓ ", Style::new().fg(tool_ok_color())));
    let body = if last { "   " } else { "│  " };
    for line in &mut lines[1..] {
        if strip_corner {
            strip_result_corner(line);
        }
        line.spans.insert(0, Span::raw(body));
    }
}

/// 全屏卡片里，rail 已经是唯一竖线；把结果行的 `⎿` 角替换成空格，避免
/// `│` 与 `⎿` 两根 gutter 并排。Inline / Ctrl+O 不受影响。
fn strip_result_corner(line: &mut Line<'static>) {
    for span in &mut line.spans {
        if span.content.contains('⎿') {
            span.content = span.content.replacen('⎿', " ", 1).into();
            return;
        }
    }
}

/// The slice of `history` that has actually reached scrollback: everything
/// except what the commit path is still holding while the live strip speaks
/// for it — the **open collapsed group** from `group_start` on
/// ([`App::tool_group_range`](zeroth_app::app::App::tool_group_range),
/// `docs/ui/tool-groups.md`). Every rebuild renders this, so a repaint
/// landing mid-group cannot paint a line the
/// commit is about to write.
#[must_use]
pub fn committed_history<'a>(
    history: &'a [HistoryItem],
    _queue: &VecDeque<ToolCall>,
    group_start: Option<usize>,
) -> &'a [HistoryItem] {
    match group_start {
        Some(start) => &history[..start.min(history.len())],
        None => history,
    }
}

/// The full-screen "jump to latest message" chip: a right-aligned bar on the
/// conversation's bottom row while the reader is scrolled up, pi's
/// `scrollToEndIndicator`. Painted after the rows, so it floats over the last
/// line rather than costing a row (`docs/ui/full-screen.md`).
#[must_use]
pub fn jump_hint_line(unseen: u64) -> Line<'static> {
    let text = if unseen == 0 {
        format!(
            " ↓ {} · Ctrl+End ",
            zeroth_state::i18n::tr(zeroth_state::i18n::Key::JumpToLatest)
        )
    } else {
        format!(
            " ↓ {} · Ctrl+End ",
            zeroth_state::i18n::ui::jump_unseen(unseen)
        )
    };
    Line::from(Span::styled(
        text,
        Style::new()
            .fg(menu_selected_color())
            .bg(resume_selected_bg()),
    ))
    .alignment(ratatui::layout::Alignment::Right)
}

/// Paint a tool card's ground **across the whole row**, and draw a one-column
/// accent rail at its left edge. The builders set the ground on their spans
/// only, which reads as a text shadow rather than a card; padding those spans
/// would change every cell's text, so the fill happens here, on the buffer,
/// after the paragraph has been painted (`docs/ui/tool-streaming.md` *The card
/// ground*). Only rows whose non-blank spans all share one of the card
/// grounds are touched.
pub fn paint_card_backgrounds(lines: &[Line<'_>], area: Rect, buf: &mut Buffer) {
    let grounds = [tool_bg_color(), tool_diff_add_bg(), tool_diff_del_bg()];
    for (offset, line) in lines.iter().take(usize::from(area.height)).enumerate() {
        let y = area.y + u16::try_from(offset).unwrap_or(u16::MAX);
        let mut ground = None;
        for span in &line.spans {
            if span.content.trim().is_empty() {
                continue;
            }
            match span.style.bg {
                // 第一个落在卡片色板里的底色就是这张卡的 ground。
                Some(bg) if grounds.contains(&bg) => {
                    ground.get_or_insert(bg);
                }
                // 行内高亮（改动字符的 `mark_bg`）只是这块 ground 上的提亮，
                // 不是另一种卡片；只有**不属于**卡片色板的底色才让这一行退出。
                Some(_) => {}
                None => {}
            }
        }
        let Some(ground) = ground else {
            continue;
        };
        for x in area.x..area.right() {
            if let Some(cell) = buf.cell_mut((x, y)) {
                cell.bg = ground;
            }
        }
        // The rail is the one high-contrast mark: a card tint alone is too
        // close to the terminal's base to find at a glance. It sits on the
        // **right** edge, where the fill's padding is, so it never recolours
        // the bullet's own ground.
        if area.width > 0
            && let Some(cell) = buf.cell_mut((area.right() - 1, y))
        {
            cell.bg = tool_name_color();
        }
    }
}

/// Build the whole conversation as styled lines, mirroring how it was streamed
/// to scrollback: each message's wrapped lines (or each tool call's collapsed
/// peek), with a blank spacer after every item. Used to repaint after a resize
/// clears the screen, or when returning from the tool-output view.
///
/// Unless `verbose` (the `/settings` **Verbose output** row), a run of reads,
/// searches and listings is one settled line — the one the commit path wrote
/// when the group closed ([`tool_group_lines`], `docs/ui/tool-groups.md`).
#[must_use]
pub fn conversation_lines(
    history: &[HistoryItem],
    width: u16,
    paths: &PathDisplay,
    verbose: bool,
) -> Vec<Line<'static>> {
    conversation_lines_tracked(history, width, paths, verbose, |_, _, _| {})
}

/// [`conversation_lines`] with a per-item report: after an item's own rows are
/// appended (its image block included, its trailing spacer not), `built` gets
/// its history index and `[start, start + count)` in the returned lines. A
/// collapsed group is one report-less block — it holds tool cells,
/// not the messages a caller tracks. The full-screen mode uses this to know
/// where each user message's pinned header starts (`docs/ui/full-screen.md`).
#[must_use]
pub fn conversation_lines_tracked(
    history: &[HistoryItem],
    width: u16,
    paths: &PathDisplay,
    verbose: bool,
    built: impl FnMut(usize, usize, usize),
) -> Vec<Line<'static>> {
    conversation_lines_expanded(history, width, paths, verbose, |_| false, built)
}

/// [`conversation_lines_tracked`] that can render selected items **expanded**
/// — the Ctrl+O form ([`super::transcript::expanded_item_lines`]) instead of
/// their collapsed inline cell. What the screen-owning mode's click-to-expand
/// toggles (`docs/ui/full-screen.md`); an item the predicate does not select,
/// or one with no fuller form ([`is_expandable`]), renders as usual.
#[must_use]
pub fn conversation_lines_expanded(
    history: &[HistoryItem],
    width: u16,
    paths: &PathDisplay,
    verbose: bool,
    expanded: impl Fn(usize) -> bool,
    built: impl FnMut(usize, usize, usize),
) -> Vec<Line<'static>> {
    conversation_lines_carded(history, width, paths, verbose, expanded, |_, _| None, built)
}

/// [`conversation_lines_expanded`] with a **row** transform: after an item's
/// rows are rendered, each line is offered to `row_for`; `Some(rows)` replaces
/// it (a lone URL line becoming the icon + link row, `docs/ui/rich-links.md`).
/// The transform runs per item, so the item's reported range and every later
/// offset include the new rows naturally — no post-hoc line arithmetic.
#[must_use]
pub fn conversation_lines_carded(
    history: &[HistoryItem],
    width: u16,
    paths: &PathDisplay,
    verbose: bool,
    expanded: impl Fn(usize) -> bool,
    row_for: impl Fn(&HistoryItem, &Line<'static>) -> Option<Vec<Line<'static>>>,
    built: impl FnMut(usize, usize, usize),
) -> Vec<Line<'static>> {
    conversation_lines_with(
        history, width, paths, verbose, expanded, row_for, built, false, false,
    )
}

/// [`conversation_lines_carded`] for the **screen-owning** frame: the card
/// rail is the one gutter (the per-row `⎿` corner is blanked), and only a
/// user-requested `show_image` places a picture in the scrolling frame; image
/// `read`s keep their text stand-in.
#[must_use]
pub fn conversation_lines_carded_fullscreen(
    history: &[HistoryItem],
    width: u16,
    paths: &PathDisplay,
    verbose: bool,
    expanded: impl Fn(usize) -> bool,
    row_for: impl Fn(&HistoryItem, &Line<'static>) -> Option<Vec<Line<'static>>>,
    built: impl FnMut(usize, usize, usize),
) -> Vec<Line<'static>> {
    conversation_lines_with(
        history, width, paths, verbose, expanded, row_for, built, true, true,
    )
}

// 这是三条公开入口共用的内部分支器：九个参数就是三种形态的差集，拆成结构体只会
// 把同一组值再打包一次，调用点反而更长。仅本函数放行该 lint。
#[allow(clippy::too_many_arguments)]
fn conversation_lines_with(
    history: &[HistoryItem],
    width: u16,
    paths: &PathDisplay,
    verbose: bool,
    expanded: impl Fn(usize) -> bool,
    row_for: impl Fn(&HistoryItem, &Line<'static>) -> Option<Vec<Line<'static>>>,
    mut built: impl FnMut(usize, usize, usize),
    strip_corner: bool,
    show_image_only: bool,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let mut index = 0;
    // 展开态下，被 C11 取代的那件 `Summary` 不再画自己的 C7 行。
    let mut skip_summary: Option<usize> = None;
    // 当前回合的起点：新消息/新回合开一段，段内的工具卡共享一条 `ctrl+o` 提示。
    let mut turn_start = 0usize;
    while index < history.len() {
        // C11：已结束的回合把整棵工具树收成一行（`docs/ui/redesign.md` §1.3.4）。
        // 展开身份是**这一回合的第一个工具**：点击这一行就是点击它，收起即恢复。
        if !verbose && let Some((end, summary_index)) = finished_tool_turn(history, index) {
            let start = lines.len();
            lines.extend(collapsed_turn_lines(&history[index..end], width));
            built(index, start, lines.len() - start);
            // 收口那件 `Summary` 由这一行取代（展开态下只留「去看改动」的提示，
            // 它在下面的 skip 分支里画，位置就在答复之后）。
            skip_summary = Some(summary_index);
            if !expanded(index) {
                // 折叠之后紧跟的通常是**最终答复**——这一行是过程，答复是结果，
                // 中间只留一个空行把两者分开。跳过过程，从 `end` 继续照常渲染。
                if end != summary_index {
                    lines.push(Line::default());
                }
                index = end;
                continue;
            }
        }
        if !verbose && let Some(len) = zeroth_app::app::group_run(&history[index..], paths) {
            // 工具组是第 2 级：整组退四列，rail 跟着让出这段宽度（§1.3.1）。
            let indent = TOOL_INDENT;
            let rail_width = width.saturating_sub(TOOL_RAIL_COLS + indent as u16);
            let mut group = tool_group_lines(&history[index..index + len], rail_width, paths);
            if rail_width >= 8 {
                let last = !matches!(history.get(index + len), Some(HistoryItem::Tool(_)));
                rail_group_cell(&mut group, last, strip_corner);
                indent_cell(&mut group, indent);
            } else {
                // 窄到放不下这一级：不缩进，也不硬挤 rail。
                group = tool_group_lines(&history[index..index + len], width, paths);
            }
            // 折叠组行也算一张带提示的卡：它自己挂了提示就撤掉前面同段的（§1.12）。
            if carries_expand_hint(&group) {
                for line in &mut lines[turn_start..] {
                    strip_expand_hint(line);
                }
            }
            lines.extend(group);
            if matches!(history.get(index + len), Some(HistoryItem::Tool(_))) && rail_width >= 8 {
                lines.push(trunk_line_indented(TOOL_INDENT));
            } else {
                lines.push(Line::default());
            }
            index += len;
            continue;
        }
        let item = &history[index];
        let item_index = index;
        if skip_summary == Some(item_index) {
            // C11 取代了回执，但「去看改动」这一步还在。它出现的位置因此
            // 可能是答复之后，与下一项之间仍要留一根空行。
            let hinted = super::status::review_hint_lines(history, item_index, width, paths);
            let hinted_any = !hinted.is_empty();
            lines.extend(hinted);
            if hinted_any {
                lines.push(Line::default());
            }
            index += 1;
            continue;
        }
        let start = lines.len();
        index += 1;
        let expanded_item = expanded(item_index) && is_expandable(item);
        if expanded_item {
            // 展开态保持同一套层级：整块的缩进和它的折叠行一致。
            let mut block = super::transcript::expanded_item_lines(item, width, paths);
            indent_cell(&mut block, level(item) * LEVEL_INDENT);
            lines.extend(block);
        } else {
            match item {
                // A task tool call renders NOTHING inline — no cell, no spacer:
                // the live checklist is its display, and the record expands only
                // in the Ctrl+O transcript (docs/tools/task-tools.md).
                HistoryItem::TaskCall(_) => continue,
                // What the hooks said is their `● Ran 1 Stop hook` cell; a
                // note no hook said anything about — a continuation prompt, a
                // note recorded before reports — is cell-less inline, the Ctrl+O
                // transcript its record (docs/tools/hooks.md *The hook-run cell*).
                HistoryItem::HookNote(note) => match &note.report {
                    Some(report) => lines.extend(hook_report_lines(report, width)),
                    None => continue,
                },
                HistoryItem::Message(m) if is_interim_note(history, item_index) => lines.extend(
                    super::message::interim_note_lines(&m.text, width, Some(paths)),
                ),
                HistoryItem::Message(m) => {
                    lines.extend(message_lines_with_paths(
                        m.role,
                        &m.text,
                        width,
                        Some(paths),
                    ));
                    // 新的一段从这里开始：上一回合的折叠提示不再扩散到这一段。
                    turn_start = lines.len();
                }
                HistoryItem::Tool(t) if !t.shell => {
                    let last = !matches!(history.get(index), Some(HistoryItem::Tool(_)));
                    let indent = TOOL_INDENT;
                    let rail_width = width.saturating_sub(TOOL_RAIL_COLS + indent as u16);
                    let mut cell = if rail_width >= 8 {
                        tool_lines(t, rail_width, paths)
                    } else {
                        tool_lines(t, width, paths)
                    };
                    // 与无 rail 的分支同一条规则：有底色就补成矩形。
                    if let Some(bg) = super::tool::card_ground(&cell) {
                        super::tool::apply_tool_card_bg(&mut cell, bg);
                    }
                    if carries_expand_hint(&cell) {
                        for line in &mut lines[turn_start..] {
                            strip_expand_hint(line);
                        }
                    }
                    if rail_width >= 8 {
                        rail_tool_cell(&mut cell, t.status, last, strip_corner);
                        indent_cell(&mut cell, indent);
                    }
                    lines.extend(cell);
                }
                // `! command` 的地盘由上面的 Shell 消息标题和它的 `⎿` 输出组成，
                // 不套回合树的分支 rail（docs/input/shell-command.md）。
                HistoryItem::Tool(t) => {
                    let mut cell = tool_lines(t, width, paths);
                    // 一旦这张卡有底色（diff 的增删行），整张卡都补成同一个矩形：
                    // 标题、`⎿` 事实行、未改动的上下文行不能留成裸行，否则卡片
                    // 会缺角（`docs/ui/redesign.md` §1.3.3）。
                    if let Some(bg) = super::tool::card_ground(&cell) {
                        super::tool::apply_tool_card_bg(&mut cell, bg);
                    }
                    // 这一张**自己挂了提示**才撤掉前面同段的——否则最后一张恰好
                    // 没有提示（普通命令输出），整段就一条都不剩了（§1.12）。
                    if carries_expand_hint(&cell) {
                        for line in &mut lines[turn_start..] {
                            strip_expand_hint(line);
                        }
                    }
                    lines.extend(cell);
                }
                HistoryItem::Summary(_) => lines.extend(super::status::review_turn_summary_lines(
                    history, item_index, width, paths,
                )),
                HistoryItem::Background(n) => lines.extend(background_notice_lines(n, width)),
                HistoryItem::AgentGroup(g) => lines.extend(agent_group_lines(g, width)),
                HistoryItem::AgentNotice(n) => lines.extend(agent_notice_lines(n, width)),
                HistoryItem::Compaction(c) => lines.extend(compaction_lines(c, width)),
                // Collapsed: only the `Thought for …` line reaches scrollback —
                // the chain-of-thought expands in Ctrl+O (docs/ui/thinking-stream.md).
                HistoryItem::Reasoning(r) => {
                    // 思考是第 1 级：整块退一档，正文和提示跟着一起走。
                    let mut block = reasoning_lines(r, width);
                    indent_cell(&mut block, LEVEL_INDENT);
                    lines.extend(block);
                }
            }
            // A picture the item carries — an image `read`'s result — hangs
            // below the cell, one blank row apart and flush at the left margin
            // (`docs/ui/images.md`). Empty for everything else, for a pasted
            // attachment (the user picked that picture; the wire carries it,
            // the screen does not repeat it), and for every session where
            // images are off.
            // 全屏帧只给用户明确要求的 `show_image` 放图片；`read` 的图片
            // 仍用文本事实行（滚动帧的 ghost 风险，docs/ui/images.md）。
            if !show_image_only
                || matches!(
                    item,
                    HistoryItem::Tool(t)
                        if t.name.eq_ignore_ascii_case(zeroth_tools::SHOW_IMAGE_DISPLAY)
                )
            {
                lines.extend(super::image::image_block_lines(item, width));
            }
        }
        // A lone-link line becomes its link row, still inside this item so
        // `built` and every later offset count the row's columns.
        if lines.len() > start {
            let rendered = lines.split_off(start);
            for line in rendered {
                if let Some(replacement) = row_for(item, &line) {
                    lines.extend(replacement);
                } else {
                    lines.push(line);
                }
            }
        }
        built(item_index, start, lines.len() - start);
        // 层级之间的分隔（`docs/ui/redesign.md` §1.3.1「层级」）：
        // - 这一项**领着自己的子项**时不留空行，子项紧跟着它，缩进即从属；
        // - 同一个工具段里的两张卡之间留一根缩进的树干，`│` 和 `├` 对齐；
        // - 其余情况留一个空行，标出同级/降级的边界。
        let next_is_tool = matches!(history.get(index), Some(HistoryItem::Tool(_)));
        let opens_children = (is_interim_note(history, item_index)
            || matches!(item, HistoryItem::Reasoning(_)))
            && history
                .get(index)
                .is_some_and(|next| level(next) > level(item));
        let tool_to_tool = matches!(item, HistoryItem::Tool(t) if !t.shell) && next_is_tool;
        if !expanded_item && !is_shell_header(item) && !opens_children {
            if tool_to_tool {
                lines.push(trunk_line_indented(TOOL_INDENT));
            } else {
                lines.push(Line::default());
            }
        }
    }
    lines
}

/// Whether an item has a fuller form than its inline cell: a tool call's whole
/// output, a thought's chain, a compaction's summary body, an agent group's
/// members, a hook report, a task call's hidden record. Messages, notices and
/// summaries are already whole inline.
#[must_use]
pub fn is_expandable(item: &HistoryItem) -> bool {
    matches!(
        item,
        HistoryItem::Tool(_)
            | HistoryItem::TaskCall(_)
            | HistoryItem::Reasoning(_)
            | HistoryItem::Compaction(_)
            | HistoryItem::AgentGroup(_)
            | HistoryItem::HookNote(_)
    )
}

/// The last `max_rows` lines of the conversation — i.e. the tail that fits on
/// screen above the live region. After a width shrink ratatui clears the visible
/// screen (older lines survive in the terminal's own scrollback), so we only
/// need to repaint what was on screen; capping at `max_rows` also avoids
/// re-scrolling content the terminal already kept.
#[must_use]
pub fn repaint_lines(
    history: &[HistoryItem],
    width: u16,
    max_rows: usize,
    paths: &PathDisplay,
    verbose: bool,
) -> Vec<Line<'static>> {
    keep_last_rows(conversation_lines(history, width, paths, verbose), max_rows)
}

/// The repaint tail for a mid-stream conversation rebuild
/// (`main.rs::repaint_conversation`): the finished history plus the rows of
/// the in-flight partial reply that were **already committed** to scrollback
/// ([`StreamRender::committed_rows`]), re-rendered in place. Repainting from
/// history alone blanks the partial until its next chunk arrives (the Ctrl+O
/// disappear-then-flicker bug). The rows still to come are deliberately *not*
/// included — the caller queues them right after via [`StreamRender::commit`]
/// (the standard `insert_before` pipeline), so rows that streamed while the
/// overlay was up reach scrollback exactly once, however many there are.
#[must_use]
pub fn repaint_tail(
    history: &[HistoryItem],
    streaming: Option<&str>,
    render: &mut StreamRender,
    width: u16,
    max_rows: usize,
    paths: &PathDisplay,
    verbose: bool,
) -> Vec<Line<'static>> {
    let mut lines = conversation_lines(history, width, paths, verbose);
    if let Some(text) = streaming.filter(|text| !text.is_empty()) {
        lines.extend(render.committed_rows(text, width));
    }
    keep_last_rows(lines, max_rows)
}

/// The last `max_rows` of `lines` — the shared cap of [`repaint_lines`] and
/// [`repaint_tail`] (applied *after* the partial's rows join the tail, so the
/// budget always keeps the newest rows, like a screen would).
fn keep_last_rows(mut lines: Vec<Line<'static>>, max_rows: usize) -> Vec<Line<'static>> {
    if lines.len() > max_rows {
        lines = lines.split_off(lines.len() - max_rows);
    }
    lines
}

/// One user message's place in the rendered conversation: the rows it occupies,
/// the history item it came from, and its wording — what the pinned prompt row
/// needs (`docs/ui/conversation-tool-details-and-pin.md`).
///
/// Built by whoever lays the conversation out (the frame builders in
/// `src/tui/`), since only they know the row offsets a wrapped message
/// produced; the two decisions the pin makes on top of them are pure and live
/// here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserPrompt {
    /// The first row it occupies, inclusive.
    pub start: usize,
    /// One past its last row.
    pub end: usize,
    /// The message's raw text, shared via `Arc<str>` to avoid per-rebuild cloning.
    pub text: std::sync::Arc<str>,
}

/// The prompt the pinned row shows: the latest user message that has scrolled
/// **entirely** above `window_start`.
///
/// A message whose last row is still on screen is not pinned, even when its
/// first row has gone: the reader can already see the question, and a copy of
/// its opening line directly above its own continuation reads as two
/// paragraphs of the same sentence. This is the difference from the rule the
/// pin shipped with (`start < window_start`), which behaved that way for every
/// wrapped prompt. `None` while any part of a prompt is visible, and for an
/// empty conversation.
#[must_use]
pub fn pinned_prompt(prompts: &[UserPrompt], window_start: usize) -> Option<&UserPrompt> {
    // The turn the window's top sits in: the last prompt that has begun by
    // the time the window starts. Only that one may be pinned. Falling back to
    // an earlier turn would name the wrong question — with a tall window the
    // newest turn's reply fills the screen while its question is still inside
    // it, and the strip would show the turn before.
    let turn = prompts
        .iter()
        .rev()
        .find(|prompt| prompt.start <= window_start)?;
    (turn.end <= window_start).then_some(turn)
}

/// The pinned row: a prompt's whole wording folded onto one line — its breaks
/// and runs of blanks become single spaces — behind the user bullet, cut to
/// `width` display columns with the theme's pinned-prompt ellipsis when it does not
/// fit, and padded to the full width so its ground reads as one strip.
///
/// The whole message is what gets summarised, not its first drawn line: a long
/// question usually opens with the least informative part of itself ("look at
/// this:"), while the line that actually asks it comes after a blank row.
///
/// `hovered` lights the ink without changing the ground — the row is a control
/// that scrolls back to the prompt, so pointing at it has to say so. `None`
/// when the prompt has nothing but blanks: there is no summary to show, and a
/// bullet over an empty strip would only cost a row of conversation.
#[must_use]
pub fn pinned_prompt_line(text: &str, width: u16, hovered: bool) -> Option<Line<'static>> {
    let folded = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if folded.is_empty() {
        return None;
    }
    let width = usize::from(width);
    let room = width.saturating_sub(cols(USER_BULLET));
    if room == 0 {
        return None;
    }
    let body = if cols(&folded) <= room {
        folded
    } else {
        // One column of the room buys the ellipsis; the rest is cut on a
        // grapheme boundary so a wide glyph is never split.
        let kept = truncate_cols(&folded, room.saturating_sub(cols(PINNED_PROMPT_ELLIPSIS)));
        format!("{kept}{PINNED_PROMPT_ELLIPSIS}")
    };
    let pad = " ".repeat(width.saturating_sub(cols(USER_BULLET) + cols(&body)));
    let ink = if hovered {
        pinned_prompt_hover_color()
    } else {
        pinned_prompt_color()
    };
    let ground = Style::new().bg(user_bg_color());
    Some(Line::from(vec![
        Span::styled(USER_BULLET, ground.fg(ink).add_modifier(Modifier::BOLD)),
        Span::styled(body, ground.fg(ink)),
        Span::styled(pad, ground),
    ]))
}

/// A rebuilt repaint tail with the header banner (docs/ui/header.md) restored
/// above it: `banner`, a blank spacer, then `tail`. Every purge rebuild goes
/// through this — the purge dropped scrollback whole, so the banner
/// unconditionally tops the reconstructed conversation. (An ordinary overlay
/// return never rebuilds: the on-screen banner survives untouched and the
/// queued commits flush beneath it.)
#[must_use]
pub fn banner_tail(mut banner: Vec<Line<'static>>, tail: Vec<Line<'static>>) -> Vec<Line<'static>> {
    // No banner means no spacer either: a caller that has no brand block
    // (for example a deliberately chrome-less tail) must not gain a stray
    // blank row as the only trace of a block that is not on screen.
    if banner.is_empty() {
        return tail;
    }
    banner.push(Line::default());
    banner.extend(tail);
    banner
}
