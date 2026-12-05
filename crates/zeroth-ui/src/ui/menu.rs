//! 输入框下方的条带：斜杠命令面板、`@` 文件选择器与 `?` 快捷键浮层。
//! 另见 `docs/input/file-search.md` 与 `docs/ui/shortcuts.md`。

use super::theme::*;
use super::wrap::{cols, truncate_cols, wrap_text};
use super::*;

/// 命令面板在 `width` 下为 `app` 占多少行：关闭时为 0，否则取
/// [`command_menu_lines`] 的**实际行数**——匹配上的窗口（至多
/// `MENU_MAX_COMMANDS` 条）、换行描述续出的行都算，再加它们下方的
/// `(n/total)` 计数，总数不超过 `MENU_MAX_ROWS`（查询无匹配时只有一行
/// 占位）。高度即行数是设置/模型选择器的规则（`docs/ui/view-flow.md`）：
/// 预留的行与绘制的行天然一致，长描述因此能**换行**而不必按宽度裁掉。
/// [`live_height`] 加上它；[`render_live`] 精确绘制这么多行。
#[must_use]
pub fn menu_rows(app: &App, width: u16) -> u16 {
    u16::try_from(command_menu_lines(app, width).len()).unwrap_or(u16::MAX)
}

/// 让 `max` 行的窗口保住 `selected` 的滚动偏移（首个可见匹配的下标）：
/// 选择还在第一窗口内时为 0，之后跟着选择往尾部走，并钳住使最后一个窗口
/// 恰好贴住末尾。
#[must_use]
pub fn menu_window(len: usize, selected: usize, max: usize) -> usize {
    let fits_first = max == 0 || len <= max || selected < max;
    if fits_first {
        0
    } else {
        (selected + 1 - max).min(len - max)
    }
}

/// 让 `selected` 在 `max` 行窗口中**居中**的滚动偏移（首个可见匹配的
/// 下标）：两侧都有空间时选择停在中行（`max/2`），用户因此总能看到高亮
/// **上方与下方**都装得下的部分列表——这正是 `/model`、`/login` 选择器
/// 想要的“全景”，输入框下方的 `@` 与 `$` 选择器亦然，斜杠命令面板也是
/// （由 `centered_window_rows` 按行数预算，因为换行条目高度各异）。靠近
/// 两端时窗口无法居中（一侧行数不够），于是贴边：前 `max/2` 个选择贴顶，
/// 最后几个贴底（与尾部齐平）。钳在 `[0, len - max]`。
///
/// 与 [`menu_window`] 不同——后者只在选择要离开窗口时才滚动，把高亮钉在
/// 它离开的那条边上——这里每次移动都会重新居中，长模型列表里的高亮因此
/// 不会卡在底行。
#[must_use]
pub fn centered_window(len: usize, selected: usize, max: usize) -> usize {
    if max == 0 || len <= max {
        return 0;
    }
    // 把选择放到中行，再钳住使窗口不越过任何一端（这里 `len > max`，
    // 所以 `len - max` 安全）。
    selected.saturating_sub(max / 2).min(len - max)
}

/// 变高条目上的居中窗口：条目 `i` 画 `heights[i]` 行，要在至多 `max_rows`
/// 绘制行、至多 `max_entries` 条的预算里让 `selected` **居中**——这是命令
/// 面板换行条目版的 [`centered_window`]，返回可见的 `(start, end)` 条目
/// 区间。只取整条，并按**行数**配平：每一步在行数较少的一侧加入相邻条目
/// （相等时先加在上方，也就是 `centered_window` 中行留给奇数行的位置）；
/// 一侧条目耗尽、或下一条放不下时，剩余预算全给另一侧，窗口因此贴顶或贴
/// 尾；窗口碰到任一上限就停止增长。高度一致时，这恰好等于
/// [`centered_window`] 在 `max_rows / height` 条整条上的结果（或
/// `max_entries`，取较小者）；单条比整个预算还高时也只显示它自己（调用
/// 方会把它的行裁到预算）。
pub(super) fn centered_window_rows(
    heights: &[usize],
    selected: usize,
    max_rows: usize,
    max_entries: usize,
) -> (usize, usize) {
    if heights.is_empty() || max_rows == 0 || max_entries == 0 {
        return (0, 0);
    }
    let selected = selected.min(heights.len() - 1);
    let (mut start, mut end) = (selected, selected + 1);
    let (mut above, mut below) = (0, 0);
    loop {
        let total = heights[selected] + above + below;
        let entries_left = end - start < max_entries;
        let fits = |i: usize| entries_left && total + heights[i] <= max_rows;
        let up = start > 0 && fits(start - 1);
        let down = end < heights.len() && fits(end);
        if !(up || down) {
            return (start, end);
        }
        // 行数少的一侧先长（相等时长上方）；长不动的一侧把机会让给另一侧。
        let grow_up = up && (above <= below || !down);
        if grow_up {
            start -= 1;
            above += heights[start];
        } else {
            below += heights[end];
            end += 1;
        }
    }
}

/// 条带的单条占位——`No matching commands`、`Searching…`——压暗，并按
/// [`MENU_INDENT`] 缩进，好让它出现在名字本该占的列，而不是标记的凹槽里。
fn placeholder_line(text: &str) -> Line<'static> {
    Line::from(vec![
        Span::raw(MENU_INDENT),
        Span::styled(text.to_string(), Style::new().fg(menu_dim_color())),
    ])
}

/// 一条面板条目的行：[`MENU_MARKER`] 标在选中项上（其余以 [`MENU_INDENT`]
/// 等宽空格开场，名字因此从同一列开始），`{sigil}{name}` 补齐到
/// [`MENU_DESC_COL`]，再把描述**换行**到该列之后的余宽——比终端还宽的描述
/// 续在同样缩进的行上，而不是被静默裁掉（窄宽度下面板说的话一句不丢）。
/// 选中条目整条点亮成青色，续行也算（名字加粗），其余压暗——颜色顾不上
/// 的地方，由标记说明 Enter 会跑哪一行。不加背景条。完全放不下描述列的
/// 宽度退化为标记加名字。
fn menu_row_lines(item: &PaletteItem, selected: bool, width: u16) -> Vec<Line<'static>> {
    let name = format!("{}{}", item.sigil(), item.name());
    // 名字与描述共用每条的同一颜色，保持一致。
    let color = if selected {
        menu_selected_color()
    } else {
        menu_dim_color()
    };
    let name_style = if selected {
        Style::new().fg(color).add_modifier(Modifier::BOLD)
    } else {
        Style::new().fg(color)
    };
    let desc_style = Style::new().fg(color);
    let marker = if selected { MENU_MARKER } else { MENU_INDENT };
    let marker_span = Span::styled(marker, desc_style);
    // 名字补到描述列，描述才能对齐。
    let pad = " ".repeat(
        MENU_DESC_COL
            .saturating_sub(cols(marker) + cols(&name))
            .max(1),
    );
    let desc_width = (width as usize).saturating_sub(MENU_DESC_COL);
    if desc_width == 0 {
        // 放不下描述列：只留标记与名字（文件选择器的标记加名字退化），并用
        // `…` 裁到剩余宽度——codex 的弹层也这样省略名字（`/statuslin…`）。
        let space = (width as usize).saturating_sub(cols(marker)).max(1);
        return vec![Line::from(vec![
            marker_span,
            Span::styled(super::wrap::ellipsize(&name, space), name_style),
        ])];
    }
    let description = item.display_description();
    let mut wrapped = wrap_text(&description, desc_width as u16).into_iter();
    let head = wrapped.next().unwrap_or_default();
    let mut rows = vec![Line::from(vec![
        marker_span,
        Span::styled(name, name_style),
        Span::raw(pad),
        Span::styled(head, desc_style),
    ])];
    rows.extend(wrapped.map(|text| {
        Line::from(vec![
            Span::raw(" ".repeat(MENU_DESC_COL)),
            Span::styled(text, desc_style),
        ])
    }));
    rows
}

/// 页面的标签栏：纯标签之间用 [`MENU_TAB_GAP`] 隔开，生效的那个带强调色、
/// 加粗并加下划线，其余压暗。只有一行；终端窄到放不下整条时退回只画生效
/// 标签，而不是换行或裁掉某个分类名。只有一个标签时返回 `None`——页面
/// 保持旧版扁平面板的样子。
fn tab_bar_line(tabs: &[CommandTab], active: CommandTab, width: u16) -> Option<Line<'static>> {
    if tabs.len() < 2 {
        return None;
    }
    let labels: Vec<(&str, usize)> = tabs
        .iter()
        .map(|tab| (tab.label(), cols(tab.label())))
        .collect();
    let total: usize =
        labels.iter().map(|(_, w)| *w).sum::<usize>() + cols(MENU_TAB_GAP) * (labels.len() - 1);
    let shown: Vec<&str> = if total <= usize::from(width) {
        labels.iter().map(|(label, _)| *label).collect()
    } else {
        vec![active.label()]
    };
    let mut spans = Vec::new();
    for (i, label) in shown.into_iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw(MENU_TAB_GAP));
        }
        let style = if label == active.label() {
            Style::new()
                .fg(menu_selected_color())
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        } else {
            Style::new().fg(menu_dim_color())
        };
        spans.push(Span::styled(label.to_string(), style));
    }
    Some(Line::from(spans))
}

/// 面板压暗的 `(n/total)` 计数：高亮落在第几个匹配、共几个——选择器家族
/// 的计数（`docs/ui/view-flow.md` 的 *A picker's page*），按 [`MENU_INDENT`]
/// 挂在命令名下方，正如它们的计数挂在各自行名下方。终端窄到放不下整条时
/// 返回 `None`，因为边缘被裁的计数会误读（二十一个里头的第一个写成
/// `(1/2`）。
fn menu_counter_line(selected: usize, total: usize, width: u16) -> Option<Line<'static>> {
    counter_line(format!("({}/{total})", selected + 1), width)
}

/// 条带的压暗计数行：`counter` 按 [`MENU_INDENT`] 挂在名字下方；宽度放不
/// 下整条时返回 `None`。
fn counter_line(counter: String, width: u16) -> Option<Line<'static>> {
    let fits = cols(MENU_INDENT) + cols(&counter) <= usize::from(width);
    fits.then(|| {
        Line::from(vec![
            Span::raw(MENU_INDENT),
            Span::styled(counter, Style::new().fg(menu_dim_color())),
        ])
    })
}

/// 打开的命令面板的带样式行：会话的命令（[`App::commands`]——含生效模型的
/// 速度档行）按查询过滤，描述按宽度**换行**，再由
/// `centered_window_rows` 窗口化，让选择在至多 `MENU_MAX_COMMANDS` 条里
/// **居中**——与 `/model`、`/resume` 列表同一条规则，于是滚动时高亮上方
/// 与下方的命令都留在视野里——最后是 `(n/total)` 计数，说明高亮落在第几个
/// 匹配、共多少条。描述都塞得进一行的宽度下就是五行命令；描述换行时窗口
/// 少显示几条**整条**命令（滚动看其余），而不是裁文字或让条带越过
/// `MENU_MAX_ROWS`；无匹配时只有一行压暗占位。面板关闭时为空。
#[must_use]
pub fn command_menu_lines(app: &App, width: u16) -> Vec<Line<'static>> {
    let Some(menu) = &app.command_menu else {
        return Vec::new();
    };
    if command_query(app.editor.input.text()).is_none() {
        return Vec::new();
    }
    let tabs = app.command_tabs();
    let items = app.palette_items();
    let tab_row = usize::from(tabs.len() > 1);
    let mut rows: Vec<Line<'static>> = tab_bar_line(&tabs, menu.active, width)
        .into_iter()
        .collect();
    if items.is_empty() {
        let text = if menu.active == CommandTab::Skills {
            menu_no_match_skills()
        } else {
            menu_no_match()
        };
        rows.push(placeholder_line(text));
        return rows;
    }
    // 行的上限：条带上限减去标签行与计数行。
    let max_rows = usize::from(MENU_MAX_ROWS) - 1 - tab_row;
    let selected = menu.selected().min(items.len() - 1);
    let blocks: Vec<Vec<Line<'static>>> = items
        .iter()
        .enumerate()
        .map(|(i, item)| menu_row_lines(item, i == selected, width))
        .collect();
    let heights: Vec<usize> = blocks.iter().map(Vec::len).collect();
    let (start, end) = centered_window_rows(&heights, selected, max_rows, MENU_MAX_COMMANDS);
    // `take(max_rows)` 只在单条比整个预算还高时生效（极端窄的终端）：显示
    // 它的开头几行。
    rows.extend(
        blocks
            .into_iter()
            .skip(start)
            .take(end.saturating_sub(start))
            .flatten()
            .take(max_rows),
    );
    rows.extend(menu_counter_line(selected, items.len(), width));
    rows
}

/// `@` 文件选择器在 `width` 下为 `app` 占多少行：取 [`file_menu_lines`] 的
/// **实际行数**——关闭时为 0，搜索中/无匹配时一行占位，否则是封顶在
/// `FILE_MENU_MAX_ROWS` 的匹配（更长的列表滚动）及其下方的 `(n/total)`
/// 计数——终端窄到放不下整条计数时就省掉它。高度即行数是 [`menu_rows`] 的
/// 规则：[`live_height`] 经 [`band_rows`] 加上它，[`render_live`] 精确绘制
/// 这么多行，两者天然一致。见 `docs/input/file-search.md`。
#[must_use]
pub fn file_menu_rows(app: &App, width: u16) -> u16 {
    u16::try_from(file_menu_lines(app, width).len()).unwrap_or(u16::MAX)
}

/// 把 `text` 追加进 `spans`，并把查询命中的字符加粗：本地字节 `off` 处的
/// 字符，若 `base_off + off` 出现在 `indices`（**整个**匹配路径里的字节
/// 偏移）中就被强调。把路径拆成名字/父目录列会重排片段，所以每列传入自己
/// 的 `base_off`，高亮便跟着字符落到哪里算哪里（截断保留存活前缀的偏移，
/// 因此依然对齐）。
fn file_menu_highlight(
    spans: &mut Vec<Span<'static>>,
    text: &str,
    base_off: usize,
    indices: &[usize],
    normal: Style,
    matched: Style,
) {
    let mut run = String::new();
    let mut run_matched = false;
    for (off, ch) in text.char_indices() {
        let hit = indices.binary_search(&(base_off + off)).is_ok();
        if !run.is_empty() && hit != run_matched {
            let style = if run_matched { matched } else { normal };
            spans.push(Span::styled(std::mem::take(&mut run), style));
        }
        run_matched = hit;
        run.push(ch);
    }
    if !run.is_empty() {
        let style = if run_matched { matched } else { normal };
        spans.push(Span::styled(run, style));
    }
}

/// 一条文件选择器行——codex 风格的列：
///
/// ```text
/// → public      ./                                          Dir
///   cv.pdf      public/assets/                              File
/// ```
///
/// 选中行带 `→ ` 标记（其余按它的宽度缩进），然后是条目的*名字*、父目录
/// （根级条目为 `./`，更深的父目录按列截断），以及钉在右缘的
/// `File`/`Dir` 类型标签（`width − FILE_MENU_TYPE_WIDTH`）。`name_col` 是
/// 共享的名字列宽——最宽的可见名字加 [`FILE_MENU_GAP`]，由
/// [`file_menu_lines`] 算出，父目录列因此在各行对齐。选中行像面板一样
/// 点亮成青色，其余压暗；查询命中的字符——`indices`，它们在路径里的字节
/// 偏移，由 [`file_menu_lines`] 为将要绘制的行算出——在跨列拆分后依然
/// 加粗。窄到放不下各列时退化为标记加名字。
fn file_menu_row(
    m: &FileMatch,
    indices: &[usize],
    selected: bool,
    name_col: usize,
    width: u16,
) -> Line<'static> {
    let color = if selected {
        menu_selected_color()
    } else {
        menu_dim_color()
    };
    let base = Style::new().fg(color);
    let matched = base.add_modifier(Modifier::BOLD);
    let marker = if selected { MENU_MARKER } else { MENU_INDENT };
    let mut spans = vec![Span::styled(marker, base)];
    let avail = (width as usize).saturating_sub(cols(marker));
    if avail < name_col + FILE_MENU_TYPE_WIDTH {
        // 放不下父目录/类型列：只画（截断后的）名字。
        let name = truncate_cols(m.name(), avail);
        file_menu_highlight(&mut spans, &name, m.name_start(), indices, base, matched);
        return Line::from(spans);
    }
    let name = truncate_cols(m.name(), name_col);
    file_menu_highlight(&mut spans, &name, m.name_start(), indices, base, matched);
    spans.push(Span::styled(" ".repeat(name_col - cols(&name)), base));
    let dir_w = avail - name_col - FILE_MENU_TYPE_WIDTH;
    let parent = m.parent();
    if parent.is_empty() {
        // 根级：合成的 `./` 不会落上任何匹配字节。
        let root = truncate_cols(FILE_MENU_ROOT_DIR, dir_w);
        let pad = " ".repeat(dir_w - cols(&root));
        spans.push(Span::styled(format!("{root}{pad}"), base));
    } else {
        let shown = truncate_cols(parent, dir_w);
        file_menu_highlight(&mut spans, &shown, 0, indices, base, matched);
        spans.push(Span::styled(" ".repeat(dir_w - cols(&shown)), base));
    }
    let kind = if m.is_dir() {
        file_menu_dir_label()
    } else {
        file_menu_file_label()
    };
    spans.push(Span::styled(kind, base));
    Line::from(spans)
}

/// 打开的 `@` 文件选择器的带样式行：条带没有匹配时显示 *Searching…* /
/// *No matching files* 占位，否则显示经 [`centered_window`] 窗口化的文件行
/// ——与 `/` 面板同一个窗口，高亮停在中行，上下文件都留在视野——封顶在
/// `FILE_MENU_MAX_ROWS`，下面是面板压暗的 `(n/total)` 计数：高亮是第几个
/// 匹配、搜索共找到多少（全部匹配，`docs/input/file-search.md`）——遍历
/// 停在它的上限时，总数以 `FILE_MENU_PARTIAL_MARK` 收尾，表示列表只覆盖
/// 工作区的一部分。选择器关闭时为空。
#[must_use]
pub fn file_menu_lines(app: &App, width: u16) -> Vec<Line<'static>> {
    let Some(fs) = &app.overlays.file_search else {
        return Vec::new();
    };
    if fs.matches.is_empty() {
        let text = if fs.waiting {
            file_menu_searching()
        } else {
            file_menu_no_match()
        };
        return vec![placeholder_line(text)];
    }
    let max = FILE_MENU_MAX_ROWS as usize;
    let offset = centered_window(fs.matches.len(), fs.selected, max);
    let visible = &fs.matches[offset..(offset + max).min(fs.matches.len())];
    // 共享名字列宽：最宽的**可见**名字加间隙，父目录列因此在每个显示行上
    // 从同一位置开始。
    let name_col = visible.iter().map(|m| cols(m.name())).max().unwrap_or(0) + FILE_MENU_GAP;
    let mut rows: Vec<Line<'static>> = visible
        .iter()
        .enumerate()
        .map(|(i, m)| {
            // 只为这一行算出要加粗的字符：匹配本身不保留位置，因为列表持有
            // 遍历找到的全部匹配，而实际只绘制这几条。查询已不再匹配的行
            // ——上一次搜索留下的，正等下一次——什么也不加粗。
            let indices = zeroth_text::file_search::fuzzy_match(&fs.query, &m.path)
                .map(|(_, indices)| indices)
                .unwrap_or_default();
            file_menu_row(m, &indices, offset + i == fs.selected, name_col, width)
        })
        .collect();
    let selected = fs.selected.min(fs.matches.len() - 1);
    let partial = if fs.truncated {
        FILE_MENU_PARTIAL_MARK
    } else {
        ""
    };
    let counter = format!("({}/{}{partial})", selected + 1, fs.matches.len());
    rows.extend(counter_line(counter, width));
    rows
}

/// `$` 技能选择器在 `width` 下为 `app` 占多少行：取 [`skill_menu_lines`] 的
/// **实际行数**——关闭时为 0（光标**离开**提及也算关闭，因为匹配来自实时
/// token，见 [`App::skill_band_active`]），查询不命中任何技能时一行占位，
/// 否则是封顶在 `SKILL_MENU_MAX_ROWS` 的匹配（更长的列表滚动）及其下方的
/// `(n/total)` 计数——终端窄到放不下整条计数时就省掉它。高度即行数是
/// [`menu_rows`] 的规则：[`live_height`] 经 [`band_rows`] 加上它，
/// [`render_live`] 精确绘制这么多行，两者天然一致。见
/// `docs/input/skill-mentions.md`。
#[must_use]
pub fn skill_menu_rows(app: &App, width: u16) -> u16 {
    u16::try_from(skill_menu_lines(app, width).len()).unwrap_or(u16::MAX)
}

/// 一条技能选择器行：标记（或等宽缩进）、查询命中字符加粗的技能名，以及
/// 在共享名字列之后的描述，按宽度用 `…` 裁齐：
///
/// ```text
///   dataviz  Generate or edit charts for websites, games, and apps
/// → linting  Run the linter in house style
/// ```
///
/// `name_col` 是最宽可见名字加 [`FILE_MENU_GAP`]，由 [`skill_menu_lines`]
/// 算出，描述列因此在各行对齐。选中行整条点亮成青色（面板的约定），其余
/// 压暗。
fn skill_menu_row(
    m: &zeroth_model::skills::SkillMatch,
    selected: bool,
    name_col: usize,
    width: u16,
) -> Line<'static> {
    let color = if selected {
        menu_selected_color()
    } else {
        menu_dim_color()
    };
    let base = Style::new().fg(color);
    let matched = base.add_modifier(Modifier::BOLD);
    let marker = if selected { MENU_MARKER } else { MENU_INDENT };
    let mut spans = vec![Span::styled(marker, base)];
    let avail = (width as usize).saturating_sub(cols(marker));
    let name = truncate_cols(&m.name, avail);
    file_menu_highlight(&mut spans, &name, 0, &m.indices, base, matched);
    let desc_room = avail.saturating_sub(name_col);
    if desc_room == 0 {
        // 放不下描述列：只画（截断后的）名字。
        return Line::from(spans);
    }
    spans.push(Span::styled(" ".repeat(name_col - cols(&name)), base));
    let desc = if cols(&m.description) > desc_room {
        // 稿子里的 `…` 裁法：缩短的描述要明说被缩短了。
        format!("{}…", truncate_cols(&m.description, desc_room - 1))
    } else {
        m.description.clone()
    };
    spans.push(Span::styled(desc, base));
    Line::from(spans)
}

/// 打开的 `$` 技能选择器的带样式行：查询不命中时显示 *No matching
/// skills* 占位，否则显示经 [`centered_window`] 窗口化的技能行——与 `/`
/// 面板同一个窗口，高亮停在中行，上下技能都留在视野——封顶在
/// `SKILL_MENU_MAX_ROWS`，下面是面板压暗的 `(n/total)` 计数：高亮是第几
/// 个匹配、查询共匹配多少。条带关闭（或光标离开提及）时为空。见
/// `docs/input/skill-mentions.md`。
#[must_use]
pub fn skill_menu_lines(app: &App, width: u16) -> Vec<Line<'static>> {
    if !app.skill_band_active() {
        return Vec::new();
    }
    let matches = app.skill_matches();
    if matches.is_empty() {
        return vec![placeholder_line(skill_menu_no_match())];
    }
    let selected = app
        .overlays
        .skill_picker
        .as_ref()
        .map_or(0, |picker| picker.selected);
    let max = SKILL_MENU_MAX_ROWS as usize;
    let offset = centered_window(matches.len(), selected, max);
    let visible = &matches[offset..(offset + max).min(matches.len())];
    // 共享名字列：最宽的可见名字加间隙，描述列因此在每个显示行上从同一
    // 位置开始。
    let name_col = visible.iter().map(|m| cols(&m.name)).max().unwrap_or(0) + FILE_MENU_GAP;
    let mut rows: Vec<Line<'static>> = visible
        .iter()
        .enumerate()
        .map(|(i, m)| skill_menu_row(m, offset + i == selected, name_col, width))
        .collect();
    rows.extend(menu_counter_line(
        selected.min(matches.len() - 1),
        matches.len(),
        width,
    ));
    rows
}

/// `?` 快捷键条带在 `width` 下为 `app` 请求多少行：关闭时为 0，否则取整条
/// 条带的**实际行数**（[`shortcuts_lines`]，不给高度、不裁）——宽度容得下
/// 多少列就排多少列，因此行数尽可能少（`docs/ui/shortcuts.md`）。
/// [`live_height`] 把它算进去（经条带参数）；[`render_live`] 在终端容得下
/// 的地方精确绘制这么多行——与 [`menu_rows`] 一样天然一致——终端太矮时
/// 只画拿到的行，最后一行交代没放下的内容。
#[must_use]
pub fn shortcuts_rows(app: &App, width: u16) -> u16 {
    if !app.shortcuts_open {
        return 0;
    }
    let rows = shortcuts_for_app(app, width, u16::MAX);
    u16::try_from(rows.len()).unwrap_or(u16::MAX)
}

/// 输入框下方条带的总行数：斜杠命令面板、`?` 快捷键总览、`@` 文件选择器
/// *或* `$` 技能选择器（互斥——面板需要 `/token`，快捷键需要空输入框，
/// 每个选择器又各需自己的符号开启 token，因此至多一项非零）。`width`
/// 决定面板换行描述（[`menu_rows`]）与快捷键列（[`shortcuts_rows`]）的
/// 尺寸。[`render_live`]、[`cursor_position`] 与边界的
/// `live_region_height` 共用这**一个**求和，三者因此不可能漂移。
#[must_use]
pub fn band_rows(app: &App, width: u16) -> u16 {
    let page_w = super::layout::composer_width(width);
    menu_rows(app, page_w)
        + shortcuts_rows(app, width)
        + file_menu_rows(app, page_w)
        + skill_menu_rows(app, page_w)
}

/// `shortcuts()` 条目在某个上下文状态下显示的文本。只有 `esc` 条目会变，
/// 且分三种（codex 的退出条目）：回合进行中是
/// [`shortcuts_interrupt()`]；空闲且有上一条用户消息可编辑时是
/// [`shortcuts_backtrack()`] 的 `esc esc` 提示；无处可回退时才用条目自己的
/// `` ` to quit` ``（docs/input/backtrack.md）。
fn shortcut_shown(
    (key, label): (&'static str, &'static str),
    turn_active: bool,
    can_backtrack: bool,
) -> (&'static str, &'static str) {
    if key != "esc" {
        (key, label)
    } else if turn_active {
        shortcuts_interrupt()
    } else if can_backtrack {
        shortcuts_backtrack()
    } else {
        (key, label)
    }
}

/// 去掉开头 ` for` / ` to` 的标签——` for commands` → ` commands`、
/// ` to search history` → ` search history`——窄终端在完整措辞会占掉条带
/// 第二列时改用这种简短说法（`docs/ui/shortcuts.md`）。每个标签都以其中
/// 之一开头（`every_label_leads_with_a_connective_the_terse_wording_drops`）；
/// 不以它开头的标签保留原词。
fn terse_label(label: &'static str) -> &'static str {
    [" for", " to"]
        .into_iter()
        .find_map(|connective| {
            label
                .strip_prefix(connective)
                .filter(|rest| rest.starts_with(' '))
        })
        .unwrap_or(label)
}

/// `shortcuts()` 条目在某个上下文状态下、完整或简短措辞下显示的文本。
fn shortcut_text(
    entry: (&'static str, &'static str),
    turn_active: bool,
    can_backtrack: bool,
    terse: bool,
) -> (&'static str, &'static str) {
    let (key, label) = shortcut_shown(entry, turn_active, can_backtrack);
    if terse {
        (key, terse_label(label))
    } else {
        (key, label)
    }
}

/// `shortcuts()` 条目在某种措辞下、所有上下文状态中显示过的最宽文本——
/// 一列按它定宽，于是条带打开时切换上下文也不会让后面的列滑动。
fn shortcut_widest(entry: (&'static str, &'static str), terse: bool) -> usize {
    [(false, false), (true, false), (false, true)]
        .into_iter()
        .map(|(turn_active, can_backtrack)| {
            let (key, label) = shortcut_text(entry, turn_active, can_backtrack, terse);
            cols(key) + cols(label)
        })
        .max()
        .unwrap_or(0)
}

/// `?` 条带在某个终端宽度下如何排布条目（`docs/ui/shortcuts.md`）：
/// `shortcuts()` 条目按顺序沿每列**向下**排（列优先，像 `ls`），条目数除
/// 不尽时前几列各多一条；一列的宽度取其中任一条目在任何上下文里显示过的
/// 最宽文本；两列之间隔 `gutter` 个空白列；措辞为 `terse` 时标签去掉
/// `for`/`to`。
struct ShortcutsGrid {
    /// 每列持有的 `shortcuts()` 下标，自上而下。
    columns: Vec<Range<usize>>,
    /// 每列的宽度，按显示列计。
    widths: Vec<usize>,
    /// 一列宽度与下一列之间的空白列数。
    gutter: usize,
    /// 标签是否去掉开头的 ` for` / ` to`（[`terse_label`]）。
    terse: bool,
    entries: &'static [(&'static str, &'static str)],
}

impl ShortcutsGrid {
    /// 把 `shortcuts()` 按某种措辞均分成 `count` 列，暂不留 gutter。
    fn split(count: usize, terse: bool, entries: &'static [(&'static str, &'static str)]) -> Self {
        let total = entries.len();
        let count = count.clamp(1, total.max(1));
        let (base, extra) = (total / count, total % count);
        let mut start = 0;
        let columns: Vec<Range<usize>> = (0..count)
            .map(|c| {
                let len = base + usize::from(c < extra);
                let column = start..start + len;
                start += len;
                column
            })
            .collect();
        let widths = columns
            .iter()
            .map(|column| {
                entries[column.clone()]
                    .iter()
                    .map(|&entry| shortcut_widest(entry, terse))
                    .max()
                    .unwrap_or(0)
            })
            .collect();
        Self {
            columns,
            widths,
            gutter: 0,
            terse,
            entries,
        }
    }

    /// `count` 列在某种措辞下若能**整条**放进 `width`——计入缩进，且各列
    /// 至少间隔 [`SHORTCUTS_MIN_GUTTER`]——就给出布局，把用不上的宽度均分
    /// 给 gutter，至多到 [`SHORTCUTS_MAX_GUTTER`]。
    fn fitted(
        count: usize,
        terse: bool,
        width: u16,
        entries: &'static [(&'static str, &'static str)],
    ) -> Option<Self> {
        let grid = Self::split(count, terse, entries);
        let content: usize = grid.widths.iter().sum();
        let gaps = grid.columns.len() - 1;
        let need = cols(MENU_INDENT) + content + gaps * SHORTCUTS_MIN_GUTTER;
        let spare = usize::from(width).checked_sub(need)?;
        let gutter = spare.checked_div(gaps).map_or(0, |extra| {
            (SHORTCUTS_MIN_GUTTER + extra).min(SHORTCUTS_MAX_GUTTER)
        });
        Some(Self { gutter, ..grid })
    }

    /// 终端宽 `width` 列时的布局：**行数最少**、整条放得下的列数——至少
    /// [`SHORTCUTS_MIN_ROWS`] 行，且给定行数时取最少列数——用完整措辞。完整
    /// 措辞连两列都排不下时，简短措辞（[`terse_label`]）按同样行数再试，
    /// 因为去掉每个 `for`/`to` 正是让窄窗格条带减半的关键；什么都不下时
    /// 的一列又回到完整措辞——简短措辞在那里省不了任何行——除非只有简短
    /// 措辞能整条放下。连它都放不下的终端仍得到那一列，剩下的只有绘制的
    /// 裁切。
    fn for_width(width: u16, entries: &'static [(&'static str, &'static str)]) -> Self {
        let total = entries.len();
        let mut counts: Vec<usize> = (SHORTCUTS_MIN_ROWS.clamp(1, total.max(1))..=total)
            .map(|rows| total.div_ceil(rows))
            .collect();
        counts.dedup(); // 行更多、列数相同：只量一次
        let (several, one): (Vec<usize>, Vec<usize>) =
            counts.into_iter().partition(|&count| count > 1);
        [
            (&several, false),
            (&several, true),
            (&one, false),
            (&one, true),
        ]
        .into_iter()
        .find_map(|(counts, terse)| {
            counts
                .iter()
                .find_map(|&count| Self::fitted(count, terse, width, entries))
        })
        .unwrap_or_else(|| Self::split(1, true, entries))
    }

    /// 布局占多少行：第一列（最长列）的长度。
    fn rows(&self) -> usize {
        self.columns.first().map_or(0, ExactSizeIterator::len)
    }

    /// 第 `row` 行及以下本有多少条目——条带裁到 `row` 行时漏掉多少。
    fn entries_from(&self, row: usize) -> usize {
        self.columns
            .iter()
            .map(|column| column.len().saturating_sub(row))
            .sum()
    }

    /// 条带的第 `row` 行：缩进，然后各列在该行持有的条目，键为青色、标签
    /// 压暗，每个补齐到本列宽度加 gutter 才接下一列。按**实际显示的**文本
    /// 补齐——上下文切换也可能改变键（`esc` → `esc esc`）——下一列因此总
    /// 从同一位置开始。
    fn line(&self, row: usize, turn_active: bool, can_backtrack: bool) -> Line<'static> {
        let mut spans = vec![Span::raw(MENU_INDENT)];
        let mut pad = None;
        for (column, &width) in self.columns.iter().zip(&self.widths) {
            if row >= column.len() {
                break; // 越往右的列只会越短
            }
            let entry = self.entries[column.start + row];
            let (key, label) = shortcut_text(entry, turn_active, can_backtrack, self.terse);
            if let Some(pad) = pad {
                spans.push(Span::raw(" ".repeat(pad)));
            }
            spans.push(Span::styled(key, Style::new().fg(shortcuts_key_color())));
            spans.push(Span::styled(label, Style::new().fg(shortcuts_text_color())));
            pad = Some(width.saturating_sub(cols(key) + cols(label)) + self.gutter);
        }
        Line::from(spans)
    }
}

/// 打开的 `?` 条带在 `width` 下的带样式行，裁到 `height` 行：
/// `shortcuts()` 条目按 [`MENU_INDENT`] 缩进——条带占用页脚的槽位，所以从
/// 页脚的位置开始，也正是每条带名字所在的列——按
/// [`ShortcutsGrid::for_width`] 排成宽到放得下的尽可能多的列，键青色、
/// 标签压暗。窄终端拿到的标签去掉了 `for`/`to`，只要能借此保住两列；再窄
/// 就每行一条——绝不把条目从词中间裁断，那正是绘制裁剪曾经对固定第二列
/// 做过的事（`docs/ui/shortcuts.md`）。`esc` 条目随上下文变化
///（[`shortcut_shown`]）。
///
/// 行数多于 `height` 的条带——终端太矮，区域给的行比 [`shortcuts_rows`]
/// 要的少——只显示放得下的行，但**最后一行留出**，压暗的 `… +N more` 数出
/// 被省掉的条目，而不是默默丢掉列表底部（出路也在其中）。
#[must_use]
pub fn shortcuts_lines(
    turn_active: bool,
    can_backtrack: bool,
    width: u16,
    height: u16,
) -> Vec<Line<'static>> {
    build_shortcuts(turn_active, can_backtrack, width, height, shortcuts())
}

pub(super) fn shortcuts_for_app(app: &App, width: u16, height: u16) -> Vec<Line<'static>> {
    let entries = if app.fullscreen() {
        workspace_shortcuts()
    } else {
        shortcuts()
    };
    build_shortcuts(
        app.turn_active(),
        app.has_backtrack_target(),
        width,
        height,
        entries,
    )
}

fn build_shortcuts(
    turn_active: bool,
    can_backtrack: bool,
    width: u16,
    height: u16,
    entries: &'static [(&'static str, &'static str)],
) -> Vec<Line<'static>> {
    let grid = ShortcutsGrid::for_width(width, entries);
    let rows = grid.rows();
    let height = usize::from(height);
    // 放不下时给 `… +N more` 留出最后一行。
    let shown = if rows <= height {
        rows
    } else {
        height.saturating_sub(1)
    };
    let mut lines: Vec<Line<'static>> = (0..shown)
        .map(|row| grid.line(row, turn_active, can_backtrack))
        .collect();
    let overflow = shown < rows && height > 0;
    if overflow {
        let more = more_hidden(grid.entries_from(shown));
        lines.push(Line::from(vec![
            Span::raw(MENU_INDENT),
            Span::styled(
                format!("{SHORTCUTS_MORE_MARKER}{more}"),
                Style::new().fg(shortcuts_text_color()),
            ),
        ]));
    }
    lines
}
