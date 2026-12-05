//! GFM 表格渲染：列宽分配、边框，以及窄终端下的记录式回退。
//! 见 `docs/ui/markdown.md` 与 `docs/ui/table-streaming.md`。

use super::inline::tokenize_words;
use super::inline::{inline_spans, wrap_inline};
use super::theme::*;
use super::wrap::{cols, segments_cols};
use super::*;

/// 一行的渲染单元：每列一组带样式的片段。
type StyledCells = Vec<Vec<(String, Style)>>;

/// 把原始表格行 `line` 规整成恰好 `ncols` 个带样式的单元格，统一用 `base`
/// （表头加粗、数据行常规）：缺的补空、多的丢弃，每格按正文同样的内联规则
/// 解析，因此 `` `code` `` / `**bold**` 都有样式。
fn normalize_row(line: &str, ncols: usize, base: Style) -> Vec<Vec<(String, Style)>> {
    let raw = markdown::table_cells(line);
    let mut row = Vec::with_capacity(ncols);
    for index in 0..ncols {
        let text = raw.get(index).map_or("", String::as_str);
        row.push(table_cell_segments(text, base));
    }
    row
}

/// 逐列求自然（未折行）宽度：`rows`（每行已是 `ncols` 格）里最宽的那个**渲染后**
/// 单元格，下限为 1。
fn natural_col_widths(rows: &[StyledCells], ncols: usize) -> Vec<usize> {
    let mut widths = vec![1usize; ncols];
    for row in rows {
        for (column, cell) in row.iter().enumerate() {
            widths[column] = widths[column].max(segments_cols(cell));
        }
    }
    widths
}

/// 逐列求**单词**宽度：`rows` 里最宽的那个不可断单词，切词方式与 [`wrap_inline`]
/// 断词完全一致。分到这么多显示列的列只会在空格处折行；低于它，某个单词只得在
/// 词中硬断。[`allocate_column_widths`] 会先把每列安置在这个宽度上，于是 33 列的
/// IPv6（或裸的 `OPENROUTER_API_KEY`）能保持完整，而**可以**折行的列让出空间。
fn natural_word_widths(rows: &[StyledCells], ncols: usize) -> Vec<usize> {
    let mut widths = vec![1usize; ncols];
    for row in rows {
        for (column, cell) in row.iter().enumerate() {
            for word in tokenize_words(cell) {
                widths[column] = widths[column].max(segments_cols(&word));
            }
        }
    }
    widths
}

/// 为必须塞进 `avail` 显示列的表格分配各列宽度：`natural` 是每列最宽单元格，
/// `word` 是每列最宽的不可断单词（[`natural_word_widths`]）。
///
/// 按顺序有三种情形——Claude Code 的适配（docs/ui/table-streaming.md）：
///
/// 1. **自然网格放得下**：原样返回，表格因此只和内容一样宽，不会撑满终端。
/// 2. **溢出，但每列的"按词可折"底线之和放得下**：每列先安置在
///    `min(natural, word)`——即它只在空**格**处折行所需的宽度——再按各列
///    **未满足的需求**（`natural - floor`）成比例瓜分余量，用最大余数法保证
///    恰好填满预算。这才让表格读起来像 Claude Code 的：某一列被一个超长离群值
///    （`cargo clippy --all-targets -- -D warnings`）撑宽时，不会白占别行本就不
///    需要的空间，真正长的那一列反而拿到宽度；同时只要别的列还能在空格处让位，
///    不可断的记号（33 列的 IPv6）就能保持完整。
/// 3. **连底线都溢出**：必须有记号硬断，于是把**最宽的那一列**每次削一列
///    （并列时最左优先），最低到 [`TABLE_MIN_COL`]：短单元格（`facebook.com`、
///    `Packets` 表头）因此能尽可能久地保住自然宽度。此处若按比例缩，所有列会
///    同时挨饿，短词在格中拦腰断掉（早先的一个 bug）。
///
/// 分配出的宽度贯穿全程都是**折行**宽度，所以单元格会按词折进这些列（行变高），
/// 而不是用 `…` 截断。
pub(super) fn allocate_column_widths(
    natural: &[usize],
    word: &[usize],
    avail: usize,
) -> Vec<usize> {
    let ncols = natural.len();
    if ncols == 0 {
        return Vec::new();
    }
    // `│`×(n+1) 加上每列两侧各一个空格。
    let content_avail = avail.saturating_sub(3 * ncols + 1);
    let total: usize = natural.iter().sum();
    if total == 0 || total <= content_avail {
        return natural.to_vec();
    }
    let floor = word_safe_floors(natural, word);
    let seated: usize = floor.iter().sum();
    if seated > content_avail {
        return level_widest_columns(natural, content_avail);
    }
    seat_surplus(natural, floor, content_avail - seated)
}

/// 每列仅在空格处折行所需的宽度：不超过自然宽度，也不低于带边框单元格可读
/// 的底线。
fn word_safe_floors(natural: &[usize], word: &[usize]) -> Vec<usize> {
    natural
        .iter()
        .zip(word)
        .map(|(&widest, &token)| widest.min(token.max(TABLE_MIN_COL)))
        .collect()
}

/// 把剩余的 `surplus` 列按各列**未满足的需求**成比例分下去（情形 2）。
///
/// `demand` 之和必定大于 `surplus`（自然宽度按定义已溢出），所以没有哪一列会
/// 拿到超过它索要的份额。整数除法丢掉的列用最大余数法补回，网格于是恰好填满。
fn seat_surplus(natural: &[usize], floors: Vec<usize>, surplus: usize) -> Vec<usize> {
    let demand: Vec<usize> = natural
        .iter()
        .zip(&floors)
        .map(|(&widest, &floor)| widest - floor)
        .collect();
    let demand_total: usize = demand.iter().sum();
    if demand_total == 0 {
        return floors;
    }
    let mut widths = floors;
    let mut spent = 0usize;
    // (余数, 列下标)：按余数从大到小、并列时下标从小到大发还。
    let mut remainders: Vec<(usize, usize)> = Vec::with_capacity(demand.len());
    for (column, &want) in demand.iter().enumerate() {
        let exact = surplus * want;
        let share = exact / demand_total;
        widths[column] += share;
        spent += share;
        remainders.push((exact % demand_total, column));
    }
    remainders.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut left = surplus - spent;
    for &(_, column) in &remainders {
        if left == 0 {
            break;
        }
        if widths[column] < natural[column] {
            widths[column] += 1;
            left -= 1;
        }
    }
    widths
}

/// [`allocate_column_widths`] 的情形 3：一次削一列，专挑**最宽**的那一列
/// （并列时最左优先，等宽的列因此一起变矮），直到网格放得进 `content_avail`，
/// 且绝不低于 [`TABLE_MIN_COL`]。
fn level_widest_columns(natural: &[usize], content_avail: usize) -> Vec<usize> {
    // 先整体夹到内容预算内（单列超过预算毫无用处），即便遇到病态的百万列宽
    // 单元格——预览每帧都会重绘——循环也被限制在 O(content_avail · n)。
    let budget = content_avail.max(1);
    let mut widths: Vec<usize> = natural
        .iter()
        .map(|&widest| widest.min(budget).max(1))
        .collect();
    let mut sum: usize = widths.iter().sum();
    while sum > content_avail {
        let Some(column) = widest_above_floor(&widths) else {
            break; // 所有列都已到底线——极窄宽度下无可避免
        };
        widths[column] -= 1;
        sum -= 1;
    }
    widths
}

/// 仍在底线之上的最宽列的**第一个**下标。
fn widest_above_floor(widths: &[usize]) -> Option<usize> {
    let mut best: Option<usize> = None;
    for (column, &width) in widths.iter().enumerate() {
        if width <= TABLE_MIN_COL {
            continue;
        }
        if best.is_none_or(|b| width > widths[b]) {
            best = Some(column);
        }
    }
    best
}

/// 一行表格边框：`left` + 每列 `─`×(w+2) 以 `mid` 相连，最后 `right`——
/// 例如 `┌──┬──┐` / `├──┼──┤` / `└──┴──┘`，整体用暗色。
fn table_border_row(col_w: &[usize], left: char, mid: char, right: char) -> Vec<Span<'static>> {
    let rules: Vec<String> = col_w.iter().map(|&w| "─".repeat(w + 2)).collect();
    let rule = format!("{left}{}{right}", rules.join(&mid.to_string()));
    vec![Span::styled(rule, Style::new().fg(table_border_color()))]
}

/// 把一个表格行（各列带样式的 `cells`）画成盒线内容行：每个单元格按列宽经
/// [`wrap_inline`] **按词折行**（超宽的记号按字素硬断，如 codex/img2）。
/// 行数取最高的那个折行单元格——于是单元格折行时数据行会占多行——每行都用
/// `│` 夹住、两侧留一个空格，各列的片段再按列补齐/对齐。
///
/// 比整行矮的单元格会**垂直居中**（Claude Code 的样子）：旁边折成三行时，
/// 单行单元格坐在中间那一行，两者才读作同一条记录。开头留白向下取整，所以
/// 两行高的行里单行单元格仍留在上方（`(height - lines) / 2`，与
/// [`pad_cell_line`] 水平居中的取整方式一致）。
pub(super) fn table_row_lines(
    cells: &[Vec<(String, Style)>],
    col_w: &[usize],
    aligns: &[markdown::Alignment],
) -> Vec<Vec<Span<'static>>> {
    let border = Style::new().fg(table_border_color());
    let wrapped: Vec<Vec<Vec<Span<'static>>>> = cells
        .iter()
        .enumerate()
        .map(|(column, cell)| wrap_inline(cell, col_w[column] as u16))
        .collect();
    let height = wrapped.iter().map(Vec::len).max().unwrap_or(1).max(1);
    (0..height)
        .map(|row| framed_row(row, height, &wrapped, col_w, aligns, border))
        .collect()
}

/// [`table_row_lines`] 的第 `row` 行：开框 `│`，然后逐列空格、补齐的片段、
/// 空格、`│`。
fn framed_row(
    row: usize,
    height: usize,
    wrapped: &[Vec<Vec<Span<'static>>>],
    col_w: &[usize],
    aligns: &[markdown::Alignment],
    border: Style,
) -> Vec<Span<'static>> {
    let mut spans = vec![Span::styled("│".to_string(), border)];
    for (column, cell_rows) in wrapped.iter().enumerate() {
        // 该单元格自己的行从这里开始，矮的单元格才不会贴着顶端。
        let top = height.saturating_sub(cell_rows.len()) / 2;
        let line = row
            .checked_sub(top)
            .and_then(|offset| cell_rows.get(offset))
            .cloned()
            .unwrap_or_default();
        spans.push(Span::raw(" "));
        spans.extend(pad_cell_line(line, col_w[column], aligns[column]));
        spans.push(Span::raw(" "));
        spans.push(Span::styled("│".to_string(), border));
    }
    spans
}

/// 把折行后的一小截单元格 `spans` 补到 `w` 列，按 `align` 分左右——不截断，
/// 因为 [`wrap_inline`] 已把它塞进了 `w`。补的空格用默认样式（看不见的空格）。
fn pad_cell_line(
    spans: Vec<Span<'static>>,
    w: usize,
    align: markdown::Alignment,
) -> Vec<Span<'static>> {
    let body_w: usize = spans.iter().map(|span| cols(&span.content)).sum();
    let pad = w.saturating_sub(body_w);
    let (left, right) = split_padding(pad, align);
    let mut out = Vec::with_capacity(spans.len() + 2);
    if left > 0 {
        out.push(Span::raw(" ".repeat(left)));
    }
    out.extend(spans);
    if right > 0 {
        out.push(Span::raw(" ".repeat(right)));
    }
    out
}

/// 把 `pad` 列空白拆到左、右两侧；居中时多出的一列归右。
fn split_padding(pad: usize, align: markdown::Alignment) -> (usize, usize) {
    match align {
        markdown::Alignment::Right => (pad, 0),
        markdown::Alignment::Center => (pad / 2, pad - pad / 2),
        markdown::Alignment::Left | markdown::Alignment::None => (0, pad),
    }
}

/// 表格各列的宽度：由 `header` 和**全部**数据行共同决定，适配 `content_width`；
/// 单元格随后折进这些宽度。只在块关闭时计算（行在此之前一直缓冲），因此后面
/// 出现的宽行绝不会被早先行估出的宽度打碎——这正是旧的"首数据行锁定"的失败
/// 之处（docs/ui/table-streaming.md）。
pub(super) fn table_column_widths(
    header: &str,
    rows: &[String],
    ncols: usize,
    content_width: u16,
) -> Vec<usize> {
    let all = header_and_rows(header, rows, ncols);
    allocate_column_widths(
        &natural_col_widths(&all, ncols),
        &natural_word_widths(&all, ncols),
        content_width as usize,
    )
}

/// 表头（加粗）加上全部数据行（常规）的规整单元。
fn header_and_rows(header: &str, rows: &[String], ncols: usize) -> Vec<StyledCells> {
    let mut all = Vec::with_capacity(rows.len() + 1);
    all.push(normalize_row(header, ncols, table_header_style()));
    all.extend(
        rows.iter()
            .map(|row| normalize_row(row, ncols, Style::default())),
    );
    all
}

/// 表格的开头几行：顶框、折行（加粗）的表头行，以及表头与正文之间的分隔线。
fn table_open_rows(
    header: &str,
    col_w: &[usize],
    aligns: &[markdown::Alignment],
) -> Vec<Vec<Span<'static>>> {
    let header_cells = normalize_row(header, aligns.len(), table_header_style());
    let header_aligns: Vec<markdown::Alignment> =
        aligns.iter().copied().map(header_align).collect();
    let mut out = vec![table_border_row(col_w, '┌', '┬', '┐')];
    out.extend(table_row_lines(&header_cells, col_w, &header_aligns));
    out.push(table_border_row(col_w, '├', '┼', '┤'));
    out
}

/// **表头**单元格在分隔行的 `align` 之下如何对齐：分隔行没声明时居中
/// （Claude Code 的样子——居中标签压在左对齐的数据上，读起来是列标题而不是
/// 第一行），否则用作者真正要求的对齐。只有默认值被改；写明的 `:--`/`:-:`/`--:`
/// 依旧有效，markdown 渲染器不得丢弃明示的意图。
fn header_align(align: markdown::Alignment) -> markdown::Alignment {
    match align {
        markdown::Alignment::None => markdown::Alignment::Center,
        declared => declared,
    }
}

/// 网格表头单元格与记录标签共用的加粗表头样式。
fn table_header_style() -> Style {
    Style::new().add_modifier(Modifier::BOLD)
}

/// 把 `line` 切成恰好 `ncols` 段原始单元格文本（补/截），供记录式回退保存标签。
fn normalize_raw_cells(line: &str, ncols: usize) -> Vec<String> {
    let mut cells = markdown::table_cells(line);
    cells.resize(ncols, String::new());
    cells
}

/// 块关闭时判断：网格是否已挤到难以扫读、应当改画成纵向的键/值**记录**
/// （codex 的键值转置）。判断依据是表头和**全部**缓冲行——与列宽所用的是
/// 同一份完整信息（docs/ui/table-streaming.md）。当某一列既**窄**
/// （`< TABLE_SCANNABLE_COL`）又在分配宽度下折出 `>= TABLE_RECORDS_MIN_LINES`
/// 行时为真——也就是说，网格之所以变高是因为列被饿死，而不是某个宽单元格
/// 本身就长。单列表格永远是假（那只是个列表）。
pub(super) fn table_should_use_records(header: &str, rows: &[String], col_w: &[usize]) -> bool {
    let ncols = col_w.len();
    if ncols < 2 {
        return false;
    }
    let all = header_and_rows(header, rows, ncols);
    col_w.iter().enumerate().any(|(column, &width)| {
        if width >= TABLE_SCANNABLE_COL {
            return false;
        }
        all.iter().any(|cells| {
            let lines = wrap_inline(&cells[column], width as u16);
            lines.len() >= TABLE_RECORDS_MIN_LINES
        })
    })
}

/// 分隔两条记录的 `─` 横线，和表格边框一样是暗色。长度封顶在
/// [`TABLE_RECORD_SEPARATOR_WIDTH`]（`width` 更窄时随之缩短），而不是铺满整个
/// 内容宽度——Claude Code 那种更干净的短分隔。
pub(super) fn table_record_separator(width: usize) -> Vec<Span<'static>> {
    let rule = "─".repeat(width.clamp(1, TABLE_RECORD_SEPARATOR_WIDTH));
    vec![Span::styled(rule, Style::new().fg(table_border_color()))]
}

/// 把一条数据行画成纵向的**键/值记录**块（Claude Code 的键值转置）：
/// 每列一个 `label: value` 字段——加粗标签、一个 `: ` 分隔，随后是内联解析并按
/// 剩余宽度折行的取值，续行对齐到取值下方。标签列不对齐、行尾不留填充，读起来
/// 干净紧凑。当连 `label: ` 加一个最小取值都放不下（`content_width` 太小）时，
/// 字段**叠放**：带冒号的标签独占一行，取值缩进后折行于其下。不画盒线，
/// 不截断任何东西。
pub(super) fn table_record_block(
    labels: &[String],
    row: &str,
    content_width: u16,
) -> Vec<Vec<Span<'static>>> {
    let ncols = labels.len();
    let row_cells = normalize_row(row, ncols, Style::default());
    let content_width = content_width as usize;
    let mut out: Vec<Vec<Span<'static>>> = Vec::new();
    for (label, value) in labels.iter().zip(&row_cells) {
        let label_segs = table_cell_segments(label, table_header_style());
        field_rows(&label_segs, value, content_width, &mut out);
    }
    out
}

/// 一个字段的行：能并排就 `label: value`，否则标签与取值上下叠放。
fn field_rows(
    label_segs: &[(String, Style)],
    value: &[(String, Style)],
    content_width: usize,
    out: &mut Vec<Vec<Span<'static>>>,
) {
    // `label: ` 前缀的宽度——加粗标签、冒号、一个空格。
    let prefix_w = segments_cols(label_segs) + cols(": ");
    if prefix_w + TABLE_RECORD_MIN_VALUE <= content_width {
        let value_width = content_width.saturating_sub(prefix_w).max(1);
        for (index, vrow) in wrap_inline(value, value_width as u16)
            .into_iter()
            .enumerate()
        {
            let mut spans: Vec<Span<'static>> = Vec::new();
            if index == 0 {
                spans.extend(
                    label_segs
                        .iter()
                        .map(|(text, style)| Span::styled(text.clone(), *style)),
                );
                spans.push(Span::raw(": "));
            } else {
                spans.push(Span::raw(" ".repeat(prefix_w)));
            }
            spans.extend(vrow);
            out.push(spans);
        }
        return;
    }
    // 叠放：带冒号的标签独占一行，取值缩进于其下。
    let mut head: Vec<Span<'static>> = label_segs
        .iter()
        .map(|(text, style)| Span::styled(text.clone(), *style))
        .collect();
    head.push(Span::raw(":"));
    out.push(head);
    let value_width = content_width
        .saturating_sub(TABLE_RECORD_STACK_INDENT)
        .max(1);
    for vrow in wrap_inline(value, value_width as u16) {
        let mut spans = vec![Span::raw(" ".repeat(TABLE_RECORD_STACK_INDENT))];
        spans.extend(vrow);
        out.push(spans);
    }
}

/// 把被硬换行的表格行重新接起来（docs/ui/table-streaming.md）。模型复述终端
/// 折行的源码时，可能在行**中**带一个换行，于是这一行以带首竖线的一行加一段
/// 碎片出现（`| google | … | 86.8 / 89.8 /` ␤ `96.4 ms |`）。严格的 GFM 会把
/// 碎片读成独立一行——幻影的单格行——但在首竖线表格里，真正的行**以** `|`
/// 开头；带竖线却不以它开头的行，其实是上一行的尾巴。当 `prev` 是首竖线行、
/// `line` 不是，且拼接后仍不超过分隔行的 `ncols` 时，返回以空格相连的行
/// （超出列数的碎片是真正的一行——哪怕样式混杂，例如完整 `| a | b |` 之后
/// 无竖线的 `c | d`；GFM 视其为一行，我们也一样）。
pub(super) fn join_wrapped_table_row(prev: &str, line: &str, ncols: usize) -> Option<String> {
    let prev_is_row = prev.trim_start().starts_with('|');
    let line_is_row = line.trim_start().starts_with('|');
    if !prev_is_row || line_is_row {
        return None;
    }
    let joined = format!("{} {}", prev.trim_end(), line.trim_start());
    let fits = markdown::table_cells(&joined).len() <= ncols;
    fits.then_some(joined)
}

/// 渲染一张完整的 GFM 表格块——`header`、分隔行的 `aligns`、以及缓冲的数据
/// `rows`——输出内容行（`docs/ui/markdown.md`）。列宽由表头**和每个数据行**
/// （适配 `content_width`）分配，网格因此总能容下真实内容；随后同一份完整信息
/// 决定画网格还是键/值记录。这是**唯一**的表格渲染器：批量路径、流式关闭/
/// `flush`、成形中的表格预览都只经它输出表格，三者因此不可能互相矛盾
/// （docs/ui/table-streaming.md）。
pub(super) fn table_block_rows(
    header: &str,
    aligns: &[markdown::Alignment],
    rows: &[String],
    content_width: u16,
) -> Vec<Vec<Span<'static>>> {
    let ncols = aligns.len();
    let col_w = table_column_widths(header, rows, ncols, content_width);
    if let Some(first) = rows.first()
        && table_should_use_records(header, rows, &col_w)
    {
        return record_rows(header, ncols, first, &rows[1..], content_width);
    }
    grid_rows(header, aligns, rows, &col_w, ncols)
}

/// 记录式表格：表头做标签，首行起逐条记录，记录之间以短横线相隔。
fn record_rows(
    header: &str,
    ncols: usize,
    first: &str,
    rest: &[String],
    content_width: u16,
) -> Vec<Vec<Span<'static>>> {
    let labels = normalize_raw_cells(header, ncols);
    let mut out = table_record_block(&labels, first, content_width);
    for row in rest {
        out.push(table_record_separator(content_width as usize));
        out.extend(table_record_block(&labels, row, content_width));
    }
    out
}

/// 网格式表格：开框与表头，然后是逐条数据行，每条都带自己的框。
fn grid_rows(
    header: &str,
    aligns: &[markdown::Alignment],
    rows: &[String],
    col_w: &[usize],
    ncols: usize,
) -> Vec<Vec<Span<'static>>> {
    let mut out = table_open_rows(header, col_w, aligns);
    for (index, row) in rows.iter().enumerate() {
        // Claude Code 的完整网格：每条数据行都带框——相邻行之间也有一条
        // `├──┼──┤`，不只是表头下面。
        if index > 0 {
            out.push(table_border_row(col_w, '├', '┼', '┤'));
        }
        out.extend(table_row_lines(
            &normalize_row(row, ncols, Style::default()),
            col_w,
            aligns,
        ));
    }
    out.push(table_border_row(col_w, '└', '┴', '┘'));
    out
}

/// [`table_block_rows`] 之于原始表格 `lines`（`lines[0]` 表头、`lines[1]`
/// 分隔行、`lines[2..]` 数据行）——仅测试用的小便利；生产路径由
/// [`AssistantRenderer`] 缓冲表格的行，块关闭时经 [`table_block_rows`] 渲染。
#[cfg(test)]
pub(super) fn table_content_rows(lines: &[String], width: u16) -> Vec<Vec<Span<'static>>> {
    let Some(aligns) = lines
        .get(1)
        .and_then(|line| markdown::table_delimiter(line))
    else {
        return Vec::new(); // 并非确认过的表格（实践中到不了这里）
    };
    if aligns.is_empty() {
        return Vec::new();
    }
    let header = lines.first().map_or("", String::as_str);
    table_block_rows(header, &aligns, lines.get(2..).unwrap_or_default(), width)
}

/// 表格单元格的 markdown 内联解析结果，样式统一改用 `base`（表头格加粗）——
/// 即原始单元格文本的渲染对应物，列宽测量与绘制都用它。
pub(super) fn table_cell_segments(cell: &str, base: Style) -> Vec<(String, Style)> {
    inline_spans(&markdown::parse_inline(cell), base)
}
