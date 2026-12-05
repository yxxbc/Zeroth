//! `read`/`write`/`edit` 文件单元：`⎿` 槽里的 codex 式 `diff_render` 外观——
//! 暗色行号、绿/红标记、语法高亮的正文，以及带底色条纹的新增/删除行。
//! 见 `docs/tools/tools.md`。

use super::assistant::{code_content_head_rows, code_content_rows, code_content_tail_rows};
use super::inline::wrap_inline_hanging;
use super::inline_diff::{RefineRow, refine_rows};
use super::theme::*;
use super::tool::{more_hint_line, result_row, tool_header_lines, tool_output_lines};
use super::wrap::{cols, legible_on, truncate_cols};
use super::*;

/// `⎿` 槽一行的前缀：首行是折角，续行是与折角等宽的缩进。
fn gutter_prefix(index: usize) -> String {
    if index == 0 {
        TOOL_RESULT_PREFIX.to_string()
    } else {
        " ".repeat(cols(TOOL_RESULT_PREFIX))
    }
}

/// 带显式内容色（`None` 即暗色）的 `⎿` 行：首行以折角开场，续行缩进到折角
/// 的显示宽度，正文因此对齐在它下方（Claude-Code 的 exec-cell 输出样式）。
/// 暗色 [`result_row`] 与按 diff 着色的行共用的基底。
pub(super) fn gutter_row(index: usize, text: String, color: Option<Color>) -> Line<'static> {
    let dim = Style::new().fg(tool_dim_color());
    gutter_row_styled(index, text, color.map_or(dim, |c| Style::new().fg(c)))
}

/// [`gutter_row`] 的整样式版本——正文还带修饰符时用它，比如思考流的斜体
/// 思维链（`docs/ui/thinking-stream.md`）。折角/缩进始终暗色；这段几何只在这
/// 一处定义。
pub(super) fn gutter_row_styled(index: usize, text: String, style: Style) -> Line<'static> {
    gutter_row_spans(index, vec![Span::styled(text, style)])
}

/// [`gutter_row_styled`] 的多 span 版本：正文已经切成多种墨色的行，比如 Ctrl+D
/// 视图的 `→ name(arguments)` 调用行（`docs/architecture/context.md`）。
pub(super) fn gutter_row_spans(index: usize, content: Vec<Span<'static>>) -> Line<'static> {
    let mut spans = Vec::with_capacity(content.len() + 1);
    spans.push(Span::styled(
        gutter_prefix(index),
        Style::new().fg(tool_dim_color()),
    ));
    spans.extend(content);
    Line::from(spans)
}

/// 这个工具的输出是不是 diff——决定它的 `⎿` 行是否用 `+`/`-` 着色
/// （[`diff_result_row`]）。见 [`DIFF_TOOL_NAMES`]。
pub(super) fn is_diff_tool(tool: &ToolCall) -> bool {
    !tool.shell && DIFF_TOOL_NAMES.contains(&tool.name.as_str())
}

/// 源行按首个标记取 diff 色——`+` 绿、`-` 红，其余（上下文、摘要头）暗色
/// （`None`）。
pub(super) fn diff_line_color(line: &str) -> Option<Color> {
    match line.chars().next()? {
        '+' => Some(tool_diff_add_color()),
        '-' => Some(tool_diff_del_color()),
        _ => None,
    }
}

/// 带编号的 `Wrote …`/`Updated …` 正文解析出的一行——`llm::tools` 的槽格式
/// （`{n:>W} {text}` / `{n:>W} {sign}{text}`），由 `write`/`edit` 单元重新
/// 装扮（[`file_cell_lines`]）。
enum FileRow {
    /// 带编号的正文行：右对齐的原始编号 `gutter`、diff 标记 `sign`（`Wrote`
    /// 正文没有标记列，故为 `None`），以及正文 `text`。
    Numbered {
        gutter: String,
        sign: Option<char>,
        text: String,
    },
    /// 两个 diff 区块之间的 `⋮` 间隔行（原样展示）。
    Gap(String),
    /// 说明行（`… N more lines` 截断尾巴）——暗色渲染。
    Note(String),
}

/// 解析带编号文件单元的正文一行；`signed` 跟随头行（`Updated` 正文带
/// `+`/`-`/空格标记列，`Wrote`/`Created` 正文没有）。`None` 表示这一行不合
/// 格式——整个单元随后保留旧式按首字符着色（旧会话、错误正文）。
fn parse_file_row(line: &str, signed: bool) -> Option<FileRow> {
    let body = line.trim_start_matches(' ');
    if body.starts_with('…') {
        return Some(FileRow::Note(line.to_string()));
    }
    if body == "⋮" {
        return Some(FileRow::Gap(line.to_string()));
    }
    let indent = line.len() - body.len();
    let digits = body.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let gutter = line[..indent + digits].to_string();
    let tail = &line[indent + digits..];
    if tail.is_empty() {
        // 尾部空格被谁剥掉的空正文行。
        let sign = signed.then_some(' ');
        return Some(FileRow::Numbered {
            gutter,
            sign,
            text: String::new(),
        });
    }
    let tail = tail.strip_prefix(' ')?;
    if !signed {
        return Some(FileRow::Numbered {
            gutter,
            sign: None,
            text: tail.to_string(),
        });
    }
    let sign = tail.chars().next().unwrap_or(' ');
    if !matches!(sign, '+' | '-' | ' ') {
        return None;
    }
    Some(FileRow::Numbered {
        gutter,
        sign: Some(sign),
        text: tail.get(1..).unwrap_or("").to_string(),
    })
}

/// 把 `read`/`write`/`edit` 单元的输出解析成带编号的文件变更：`⎿` 折角用的
/// 摘要头行，以及解析出的正文行。`write`/`edit` 单元的头在输出里
/// （`Wrote …`/`Updated …`，以及旧 rollout 仍带着的 `Created …`），正文带
/// 标记列（diff）或没有（新内容）；`read` 单元**没有**头——它的全部输出都是
/// 无标记的编号内容，所以 `Read N lines` 摘要在这里合成。不是已完成的文件
/// 工具、或输出不合 `llm::tools` 槽格式（`(file is empty)` 这类占位符、旧
/// rollout、错误正文）时为 `None`——调用方保留旧式渲染。
fn parse_file_cell(tool: &ToolCall) -> Option<(String, Vec<FileRow>)> {
    if tool.shell || tool.status == ToolStatus::Running {
        return None;
    }
    let lines = tool_output_lines(tool);
    match tool.name.as_str() {
        "Read" => parse_read_cell(&lines),
        "Write" | "Edit" => parse_write_cell(&lines),
        _ => None,
    }
}

/// `read` 单元的解析：每一行都必须是带编号的正文行；`(file is empty)`、越过
/// 文件末尾这类占位符不合格式，回退旧式渲染。
fn parse_read_cell(lines: &[String]) -> Option<(String, Vec<FileRow>)> {
    if lines.is_empty() {
        return None;
    }
    let rows: Vec<FileRow> = lines
        .iter()
        .map(|line| parse_file_row(line, false))
        .collect::<Option<_>>()?;
    if rows
        .iter()
        .any(|row| !matches!(row, FileRow::Numbered { .. }))
    {
        return None;
    }
    let summary = file_read_lines(lines.len());
    Some((summary, rows))
}

/// `write`/`edit` 单元的解析：首行是头，决定正文有没有标记列。
fn parse_write_cell(lines: &[String]) -> Option<(String, Vec<FileRow>)> {
    let (head, body) = lines.split_first()?;
    let signed = if head.starts_with("Updated ") {
        true
    } else if head.starts_with("Wrote ") || head.starts_with("Created ") {
        // `Wrote {N} lines to {path}` 是现行的头
        // （`llm::tools::write_report`）；`Created {path} ({N} lines)` 是更名
        // 前的写法，旧 rollout 仍带着。
        false
    } else {
        return None;
    };
    let rows: Vec<FileRow> = body
        .iter()
        .map(|line| parse_file_row(line, signed))
        .collect::<Option<_>>()?;
    Some((head.clone(), rows))
}

/// 文件单元的高亮语言——参数里路径的扩展名（`index.html` → `html`）；没有
/// 扩展名时为 `None`（纯文本）。
fn file_cell_lang(args: &str) -> Option<&str> {
    let name = args.rsplit(['/', '\\']).next().unwrap_or(args);
    let (stem, extension) = name.rsplit_once('.')?;
    let usable = !stem.is_empty() && !extension.is_empty() && !extension.contains(' ');
    usable.then_some(extension)
}

/// 一个文件正文最多允许多少字节进入语法高亮器。
///
/// Ctrl+O 转录里一个单元会展开整份文件，而 syntect 的 markdown 文法并非按字节
/// 线性：实测 4.8 KB 的技能文档着色花了 91 ms，6.5 KB 的那份却只要 4 ms；
/// 不设上限时，65 KB 的单元量到 540 ms。`/resume` 会一次预热加载会话里的每个
/// 条目，这样一个单元就能冻住循环线程——不设上限时，八个 markdown 单元实测
/// 合计 986 ms。
///
/// 超过 [`CODE_HIGHLIGHT_MAX_BYTES`] 之后其余行按纯文本渲染：**每一行文字仍
/// 然显示**，只是语法色停止——与高亮器自己的逐行上限
/// （`highlight::MAX_LINE_BYTES`）是同一种取舍，形状也和
/// [`TOOL_JSON_PRETTY_MAX_BYTES`] 对 JSON 重排的上限相同。
struct HighlightBudget {
    remaining: usize,
}

impl HighlightBudget {
    fn new() -> Self {
        Self {
            remaining: CODE_HIGHLIGHT_MAX_BYTES,
        }
    }

    /// `row` 还能否高亮——可以就扣掉它的字节数。预算耗尽后之后每一行都答
    /// `false`，正文因此绝不会逐行半高亮，反而让文法重新付出它本该省下的
    /// 字节。
    fn spend(&mut self, row: &str) -> bool {
        if row.len() > self.remaining {
            self.remaining = 0;
            return false;
        }
        self.remaining -= row.len();
        true
    }
}

/// 预算耗尽的 [`HighlightBudget`] 渲染出的单个无样式片段——与不带语言的
/// `Highlighter` 输出一致。
fn plain_segments(text: &str) -> Vec<highlight::Seg> {
    vec![highlight::Seg {
        text: text.to_string(),
        style: highlight::plain_style(super::palette::code_theme()),
    }]
}

/// 解析摘要头里的 `(+A -D)`：返回 `(` 的位置与两个十进制计数。
fn summary_counts(head: &str) -> Option<(usize, &str, &str)> {
    let open = head.rfind("(+")?;
    let payload = head[open..].strip_prefix("(+")?.strip_suffix(')')?;
    let (added, removed) = payload.split_once(" -")?;
    let decimal = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    (decimal(added) && decimal(removed)).then_some((open, added, removed))
}

/// 文件单元的摘要头（`Wrote …`/`Updated …`/`Read N lines`），用白色输出色
/// （[`tool_output_color`]）让它和输出一样显眼；有 `(+A -D)` 计数时两个数字
/// 分别着绿/红（codex 的头部计数），没有计数就整段白色。
fn file_summary_spans(head: &str) -> Vec<Span<'static>> {
    let ink = Style::new().fg(tool_output_color());
    let Some((open, added, removed)) = summary_counts(head) else {
        return vec![Span::styled(head.to_string(), ink)];
    };
    vec![
        Span::styled(format!("{}(", &head[..open]), ink),
        Span::styled(format!("+{added}"), Style::new().fg(tool_diff_add_color())),
        Span::styled(" ".to_string(), ink),
        Span::styled(
            format!("-{removed}"),
            Style::new().fg(tool_diff_del_color()),
        ),
        Span::styled(")".to_string(), ink),
    ]
}

/// 文件单元摘要头的 `⎿` 折角行——[`file_summary_spans`] 的装扮，按宽度
/// **按词折行**（[`wrap_inline_hanging`]，工具头的折行器——路径是一个词，
/// 太长就硬断），续行缩进到折角下；长 `Wrote {N} lines to {path}` 的尾巴因此
/// 不再被单行裁掉。`(+A -D)` 的计数着色跨折行保留（span 作为带样式片段一路
/// 带着走）。
fn summary_head_lines(head: &str, width: u16) -> Vec<Line<'static>> {
    let head_room = (width as usize)
        .saturating_sub(cols(TOOL_RESULT_PREFIX))
        .max(1);
    let head_width = u16::try_from(head_room).unwrap_or(u16::MAX);
    let segments: Vec<(String, Style)> = file_summary_spans(head)
        .into_iter()
        .map(|span| (span.content.into_owned(), span.style))
        .collect();
    wrap_inline_hanging(&segments, head_width, head_width)
        .into_iter()
        .enumerate()
        .map(|(row, spans)| gutter_row_spans(row, spans))
        .collect()
}

/// 带编号文件单元正文的左缩进（显示列）——行号槽坐在 `⎿` 折角内容之后
/// **一列**（[`TOOL_RESULT_PREFIX`]），与 Claude-Code 的文件变更观感一致
/// （编号恰好落在折角内侧）。`⋮` 区块间隔与 `…` 说明也对齐在这里。见
/// `docs/tools/tools.md`。
fn file_body_indent() -> usize {
    cols(TOOL_RESULT_PREFIX) + 1
}

/// `s` 中 `<= at` 的最大字符边界。防御性处理：变更区间本就是这些片段来源
/// 那一行的 token 边界，所以实践中是空操作——但从非边界处切 `&str` 会
/// panic，重绘路径不能拿语法高亮器去赌。
fn floor_boundary(s: &str, at: usize) -> usize {
    (0..=at.min(s.len()))
        .rev()
        .find(|&i| s.is_char_boundary(i))
        .unwrap_or(0)
}

/// 给带编号行的一行语法片段上样式，并按 `changed` 字节区间切开——字符级
/// 精修（`docs/ui/inline-diff.md`）。
///
/// 行自己的 `bg` 底色垫在一切之下；变更区间被抬到更亮的 `mark_bg` 上并加粗，
/// 于是柔和的整行底色回答*这一行变了*，亮色回答*这里*——而且只覆盖真正不同
/// 的字符，绝不盖到编辑没碰过的文字。删除行上未变的文字变暗（codex 的观感），
/// 变更文字则刻意**不**变暗：把眼睛要找的那一段调暗，等于白标。
///
/// 变更区间保留语法色，只要它在标记上仍然可读；否则朝主题文字色抬升，直到
/// 在标记上达到 [`INLINE_DIFF_MARK_MIN_CONTRAST`]（[`legible_on`]），灰色
/// 与标记亮度相同的注释因此不再融进去。未变文字从不处理。
///
/// `changed` 为空时与旧的统一样式完全一致，未精修的一对行、以及每个
/// `read`/`write` 正文因此仍逐字节照旧渲染。
fn row_segments(
    segs: &[highlight::Seg],
    changed: &[Range<usize>],
    bg: Option<Color>,
    mark_bg: Option<Color>,
    dim_content: bool,
) -> Vec<(String, Style)> {
    let tinted = |style: Style| {
        let style = bg.map_or(style, |tint| style.bg(tint));
        if dim_content {
            style.add_modifier(Modifier::DIM)
        } else {
            style
        }
    };
    if changed.is_empty() {
        return segs
            .iter()
            .map(|seg| (seg.text.clone(), tinted(seg.style)))
            .collect();
    }
    let marked = |style: Style| {
        let bold = style.add_modifier(Modifier::BOLD);
        let Some(tint) = mark_bg else {
            return bold;
        };
        let legible = match bold.fg {
            Some(fg) => bold.fg(legible_on(
                fg,
                tint,
                tool_diff_mark_ink(),
                INLINE_DIFF_MARK_MIN_CONTRAST,
            )),
            None => bold,
        };
        legible.bg(tint)
    };
    let mut out: Vec<(String, Style)> = Vec::new();
    let mut base = 0usize;
    for seg in segs {
        let seg_end = base + seg.text.len();
        let mut cursor = base;
        while cursor < seg_end {
            // `cursor` 起的一段，要么落在某个变更区间内（到区间尾），要么在
            // 所有区间之外（到下一个区间首）。
            let inside = changed
                .iter()
                .find(|range| range.start <= cursor && cursor < range.end);
            let edge = match inside {
                Some(range) => range.end,
                None => changed
                    .iter()
                    .map(|range| range.start)
                    .filter(|&start| start > cursor)
                    .min()
                    .unwrap_or(seg_end),
            }
            .min(seg_end);
            let lo = floor_boundary(&seg.text, cursor - base);
            let hi = floor_boundary(&seg.text, edge - base);
            if lo < hi {
                let style = if inside.is_some() {
                    marked(seg.style)
                } else {
                    tinted(seg.style)
                };
                out.push((seg.text[lo..hi].to_string(), style));
            }
            cursor = edge;
        }
        base = seg_end;
    }
    out
}

/// [`numbered_row_lines`] 为一条带编号行构造哪些显示行。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineRows {
    /// 全部行：Ctrl+O 展开与权限提示的预览，整行都在。
    All,
    /// 至多前 `n` 行：内联预览为它起始的那一行剩下的空间。还需要更多行的
    /// 行在最后一行被截断，以 [`FILE_PEEK_CUT_MARKER`] 收尾
    /// （`docs/ui/long-lines.md` §8）。
    Head(usize),
    /// 只取后 `n` 行：流式尾巴的窗口，什么也不截——上面的行已经滚出窗口
    /// 顶部。
    Tail(usize),
}

/// 标记列对应的（整行底色、变更标记底色、正文是否变暗）。
fn row_tint(sign: Option<char>) -> (Option<Color>, Option<Color>, bool) {
    match sign {
        Some('+') => (
            Some(tool_diff_add_bg()),
            Some(tool_diff_add_mark_bg()),
            false,
        ),
        Some('-') => (
            Some(tool_diff_del_bg()),
            Some(tool_diff_del_mark_bg()),
            true,
        ),
        _ => (None, None, false),
    }
}

/// 标记字符的颜色：`+` 绿、`-` 红、其余暗色。
fn sign_style(sign: Option<char>) -> Style {
    match sign {
        Some('+') => Style::new().fg(tool_diff_add_color()),
        Some('-') => Style::new().fg(tool_diff_del_color()),
        _ => Style::new().fg(tool_dim_color()),
    }
}

/// 构造一条带编号源行的显示行：暗色右对齐行号、diff 色标记，正文语法高亮
/// ——新增行垫深绿底、删除行（文字变暗）垫深红底，并补齐到整宽。长内容折行
/// （[`code_content_rows`]）；续行缩进到正文列下并保留底色。`changed` 是这一
/// 行的字符级精修区间（[`row_segments`]，`docs/ui/inline-diff.md`）——未精修
/// 行为空，渲染与以前完全一样。
///
/// `window` 选择行（[`LineRows`]）：全部；只取前 `n` 行，不折行其余部分
/// （[`code_content_head_rows`]），行还有后续时以截断标记收尾
/// （[`close_cut_row`]）；或者只取后 `n` 行，文本允许时不折行前面的行
/// （[`code_content_tail_rows`]）。行号跟着这一行的第一条显示行。同时返回
/// 这一行是否被截断。
fn numbered_row_lines(
    gutter: &str,
    sign: Option<char>,
    segs: &[highlight::Seg],
    changed: &[Range<usize>],
    indent_cols: usize,
    width: u16,
    window: LineRows,
) -> (Vec<Line<'static>>, bool) {
    let dim = Style::new().fg(tool_dim_color());
    let indent = " ".repeat(indent_cols);
    let (bg, mark_bg, dim_content) = row_tint(sign);
    let sign_style = sign_style(sign);
    let with_bg = |style: Style| bg.map_or(style, |tint| style.bg(tint));

    let number = format!("{gutter} ");
    let gutter_cols = cols(&number) + usize::from(sign.is_some());
    let content_width = (width as usize)
        .saturating_sub(indent_cols + gutter_cols)
        .max(1);

    // 内容 span 到手时样式已经齐了——底色、变暗与词高亮都在折行前上好，
    // 被折成两行的变更词因此在两行上都带着标记。
    let segments = row_segments(segs, changed, bg, mark_bg, dim_content);
    let (mut rows, dropped, cut) = match window {
        LineRows::All => (code_content_rows(&segments, content_width as u16), 0, false),
        LineRows::Head(keep) => {
            let (rows, cut) = code_content_head_rows(&segments, content_width as u16, keep);
            (rows, 0, cut)
        }
        LineRows::Tail(keep) => {
            let (rows, dropped) = code_content_tail_rows(&segments, content_width as u16, keep);
            (rows, dropped, false)
        }
    };
    if cut {
        if let Some(last) = rows.last_mut() {
            close_cut_row(last, content_width, bg);
        }
    }
    let lines = rows
        .into_iter()
        .enumerate()
        .map(|(row_index, row)| {
            let mut spans = vec![Span::raw(indent.clone())];
            let numbered = row_index == 0 && dropped == 0;
            if numbered {
                spans.push(Span::styled(number.clone(), with_bg(dim)));
                if let Some(marker) = sign {
                    spans.push(Span::styled(marker.to_string(), with_bg(sign_style)));
                }
            } else {
                spans.push(Span::styled(" ".repeat(gutter_cols), with_bg(Style::new())));
            }
            let mut row_cols = 0usize;
            for span in row {
                row_cols += cols(&span.content);
                spans.push(span);
            }
            // 补齐用普通行底色，绝不用词标记色——亮块因此止于变更文字的末尾，
            // 而不是一直渗到终端边缘。
            let pad = content_width.saturating_sub(row_cols);
            if bg.is_some() && pad > 0 {
                spans.push(Span::styled(" ".repeat(pad), with_bg(Style::new())));
            }
            Line::from(spans)
        })
        .collect();
    (lines, cut)
}

/// 收尾内联预览截断的那一行：内容从末尾让出 [`FILE_PEEK_CUT_MARKER`] 需要的
/// 列（按字素、以折行时的同一把尺子测量），暗色标记接在行自己的底色上——
/// 截断因此绝不会被读成行尾，新增行的色带也能不间断地连到标记
/// （`docs/ui/long-lines.md` §8）。
fn close_cut_row(row: &mut Vec<Span<'static>>, width: usize, bg: Option<Color>) {
    let mut room = width.saturating_sub(cols(FILE_PEEK_CUT_MARKER));
    let mut kept: Vec<Span<'static>> = Vec::with_capacity(row.len() + 1);
    for span in row.drain(..) {
        let text = truncate_cols(&span.content, room);
        let exhausted = text.len() < span.content.len();
        room -= text.graphemes(true).map(cols).sum::<usize>();
        if !text.is_empty() {
            kept.push(Span::styled(text, span.style));
        }
        if exhausted {
            break;
        }
    }
    let mark = Style::new().fg(tool_dim_color());
    kept.push(Span::styled(
        FILE_PEEK_CUT_MARKER.to_string(),
        bg.map_or(mark, |tint| mark.bg(tint)),
    ));
    *row = kept;
}

/// 截断的文件预览下方那一行：`… +N lines (ctrl+o to expand)` 数的是预览从未
/// 开始的**文件行**；被截的那一行恰好是最后一行、没有整行被藏起来时，改画
/// 不带计数的 `… (ctrl+o to expand)`——那一行的剩余部分仍在 Ctrl+O 后面
/// （`docs/ui/long-lines.md` §8）。预览什么都展示完时为 `None`。已提交单元
/// 与流式 `write` 的头部共用它，必须逐行一致。
fn peek_hint_line(hidden: usize, cut: bool) -> Option<Line<'static>> {
    if hidden > 0 {
        return Some(more_hint_line(hidden));
    }
    if !cut {
        return None;
    }
    let dim = Style::new().fg(tool_dim_color());
    Some(Line::from(vec![
        Span::styled(TOOL_MORE_PREFIX.to_string(), dim),
        Span::styled(expand_hint().trim_start().to_string(), dim),
    ]))
}

/// 一行解析结果在字符级精修眼里的样子：带编号行是“标记 + 正文”，其余行
/// 打断连续段（`docs/ui/inline-diff.md`）。
fn refine_row(row: &FileRow) -> RefineRow<'_> {
    match row {
        FileRow::Numbered { sign, text, .. } => RefineRow::Line(sign.unwrap_or(' '), text),
        FileRow::Gap(_) | FileRow::Note(_) => RefineRow::Break,
    }
}

/// [`refine_row`] 应用到整份都解析成功的正文（[`parse_file_cell`]）。
fn refine_input_rows(rows: &[FileRow]) -> Vec<RefineRow<'_>> {
    rows.iter().map(refine_row).collect()
}

/// [`refine_row`] 应用到逐行解析的正文（[`numbered_body_lines`]）——解析失败的
/// 行原样渲染，并打断连续段。
fn refine_input(rows: &[Option<FileRow>]) -> Vec<RefineRow<'_>> {
    rows.iter()
        .map(|row| row.as_ref().map_or(RefineRow::Break, refine_row))
        .collect()
}

/// 渲染一段原始带编号正文——`{n:>W} {text}` / `{n:>W} {sign}{text}` 槽格式
/// （[`zeroth_tools::render_numbered_content`] /
/// [`zeroth_tools::render_numbered_diff`]）——在 `indent_cols` 处排成带样式
/// 的行，最多 `budget` 个**显示**行（只收完整的源行）。返回行以及被留下的
/// 源行数，调用方据此补自己的“更多”尾巴。
///
/// 已完成的 `write`/`edit` 单元（[`file_cell_lines`]，按预览封顶并提示
/// Ctrl+O）与工具权限提示的预览（`ui::permission_view`，展示整份变更、只为
/// 塞进终端而封顶——`docs/state/permissions.md`）共用的核心。`signed` 跟随
/// 正文形状：diff 带 `+`/`-`/空格标记列，全新内容没有。不合格式的行暗色原样
/// 渲染，古怪的一行因此绝不会吞掉后面的内容。
pub(super) fn numbered_body_lines(
    body: &str,
    lang: Option<&str>,
    signed: bool,
    indent_cols: usize,
    width: u16,
    budget: usize,
) -> (Vec<Line<'static>>, usize) {
    let dim = Style::new().fg(tool_dim_color());
    let indent = " ".repeat(indent_cols);
    let note_width = (width as usize).saturating_sub(indent_cols).max(1);
    let source: Vec<&str> = body.lines().collect();
    // 先解析整段正文：精修要把一段 `-` 与紧随其后的 `+` 配对，逐行一遍看不
    // 到这种关系。
    let parsed: Vec<Option<FileRow>> = source
        .iter()
        .map(|raw| parse_file_row(raw, signed))
        .collect();
    let changed = refine_rows(&refine_input(&parsed));
    let theme = super::palette::code_theme();
    let mut highlight_budget = HighlightBudget::new();
    let mut highlighter = highlight::Highlighter::new(lang, theme);
    let mut out = Vec::new();
    let mut used = 0usize;
    for (i, raw) in source.iter().enumerate() {
        let display = match &parsed[i] {
            Some(FileRow::Numbered { gutter, sign, text }) => {
                let segs = if highlight_budget.spend(text) {
                    highlighter.line(text)
                } else {
                    plain_segments(text)
                };
                numbered_row_lines(
                    gutter,
                    *sign,
                    &segs,
                    &changed[i],
                    indent_cols,
                    width,
                    LineRows::All,
                )
                .0
            }
            Some(FileRow::Gap(raw) | FileRow::Note(raw)) => {
                // 区块在间隔处重新同步；词法器状态也一并重置。
                highlighter = highlight::Highlighter::new(lang, theme);
                vec![raw_note_row(&indent, raw, note_width, dim)]
            }
            None => vec![raw_note_row(&indent, raw, note_width, dim)],
        };
        if used + display.len() > budget && used > 0 {
            return (out, source.len() - i);
        }
        used += display.len();
        out.extend(display);
    }
    (out, 0)
}

/// 缩进后的暗色原样行：`⋮` 间隔、`…` 说明，以及不合格式的行。
fn raw_note_row(indent: &str, text: &str, room: usize, ink: Style) -> Line<'static> {
    Line::from(vec![
        Span::raw(indent.to_string()),
        Span::styled(truncate_cols(text, room), ink),
    ])
}

/// 为输出是带编号 `llm::tools` 格式的 `read`/`write`/`edit` 单元构造样式化的
/// `⎿` 块——现有槽里的 codex 文件观感：白色摘要头（`(+A -D)` 计数着色）落在
/// 折角行，太长时按词折到它下面（[`summary_head_lines`]），随后每个正文行走
/// [`numbered_row_lines`]，`⋮` 区块间隔与 `…` 说明暗色。`peek` 把正文封顶在
/// [`FILE_PEEK_LINES`] 个显示行：预算还有空间就开始新的源行，剩余行放得下
/// 就整行展示，需要更多的那一行在最后一行截断（`docs/ui/long-lines.md` §8），
/// 然后补上 [`peek_hint_line`] 数出从未开始的**文件行**。没有 `peek` 时——
/// Ctrl+O 展开——每一行都完整展示。
/// 输出不合格式时返回 `None`——调用方回退旧式渲染。见 `docs/tools/tools.md`。
pub(super) fn file_cell_lines(
    tool: &ToolCall,
    width: u16,
    peek: bool,
) -> Option<Vec<Line<'static>>> {
    let (head, rows) = parse_file_cell(tool)?;
    let lang = file_cell_lang(&tool.args);
    let dim = Style::new().fg(tool_dim_color());
    let body_indent = file_body_indent();
    let indent = " ".repeat(body_indent);
    let note_width = (width as usize).saturating_sub(indent.len()).max(1);
    let mut out = summary_head_lines(&head, width);

    let budget = if peek { FILE_PEEK_LINES } else { usize::MAX };
    let changed = refine_rows(&refine_input_rows(&rows));
    let theme = super::palette::code_theme();
    let mut used = 0usize;
    let mut hidden = 0usize;
    let mut cut = false;
    let mut highlight_budget = HighlightBudget::new();
    let mut highlighter = highlight::Highlighter::new(lang, theme);
    for (i, row) in rows.iter().enumerate() {
        // 预算耗尽就不再开始新行；已开始的行拿到剩余行数，且只拿剩余行数。
        if used >= budget {
            hidden = rows[i..]
                .iter()
                .filter(|row| matches!(row, FileRow::Numbered { .. }))
                .count();
            break;
        }
        let window = if peek {
            LineRows::Head(budget - used)
        } else {
            LineRows::All
        };
        let display = match row {
            FileRow::Gap(raw) => {
                // 区块在间隔处重新同步；词法器状态也一并重置。
                highlighter = highlight::Highlighter::new(lang, theme);
                vec![raw_note_row(&indent, raw, note_width, dim)]
            }
            FileRow::Note(raw) => vec![raw_note_row(&indent, raw, note_width, dim)],
            FileRow::Numbered { gutter, sign, text } => {
                let segs = if highlight_budget.spend(text) {
                    highlighter.line(text)
                } else {
                    plain_segments(text)
                };
                let (display, was_cut) = numbered_row_lines(
                    gutter,
                    *sign,
                    &segs,
                    &changed[i],
                    body_indent,
                    width,
                    window,
                );
                cut |= was_cut;
                display
            }
        };
        used += display.len();
        out.extend(display);
    }
    out.extend(peek_hint_line(hidden, cut));
    Some(out)
}

/// 预览中的调用，其单元展示内容的哪些行（`docs/ui/write-streaming.md`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DraftWindow {
    /// 内容仍在流式到达：最新的几行，因此正在到达的那一行始终在底部——
    /// 数的是**行**而非源行，长行刚到的文字也能留在屏上。
    Tail,
    /// 内容已经全部到达：已提交单元自己的预览，盖在 `… +N lines` 提示上。
    Head,
    /// Ctrl+O 转录：所有行。
    Whole,
}

impl DraftWindow {
    /// 按内容是否完毕、是否已入队、是否是 Ctrl+O 视图挑选窗口。
    fn choose(queued: bool, finished: bool, whole: bool) -> Self {
        if whole {
            Self::Whole
        } else if queued || finished {
            Self::Head
        } else {
            Self::Tail
        }
    }
}

/// 一个**预览中**调用的单元——模型还在写时 `write` 流式进入它的单元
/// （`docs/ui/write-streaming.md`）：普通的 `● Write({path})` 头、说明调用
/// 处境的一条折角行，以及按已提交 `Wrote …` 单元那套带编号、高亮的槽排版
/// 的内容。
///
/// `queued` 是调用在批次宣布后变成的单元——头和状态这时取自它，折角读它的
/// `Waiting…`/`Running…`——生成过程中则为 `None`，折角数着到达的行数，圆点
/// 用运行灰闪烁。`pulse` 是条带的帧时钟（`None` 时圆点静止，
/// `docs/ui/tool-pulse.md`）；`whole` 是 Ctrl+O 转录，展示每一行和完整的头。
///
/// 窗口就是已提交预览的 [`FILE_PEEK_LINES`] 个**显示行**。生成中的内容流式
/// 到达时取最新几行，正在到达的行在底部，顶行可能是窗口上方开始的一行的
/// 尾巴——窗口内什么都不截（`docs/ui/long-lines.md` §7）；内容到达或调用已
/// 入队后就是已提交预览——从顶部起、预算还有空间就开始新的行，剩余行放得下
/// 就整行展示，需要更多的那一行截在最后一行（§8）——再盖一条提示。头因此与
/// 已提交单元的正文逐行一致，调用落定只改变它的折角行与圆点的颜色。
pub(super) fn draft_cell_lines(
    draft: &zeroth_model::drafts::ToolDraft,
    queued: Option<&ToolCall>,
    pulse: Option<Duration>,
    width: u16,
    paths: &PathDisplay,
    whole: bool,
) -> Vec<Line<'static>> {
    let stand_in;
    let tool = match queued {
        Some(tool) => tool,
        None => {
            stand_in = generating_call(draft);
            &stand_in
        }
    };
    let window = DraftWindow::choose(queued.is_some(), draft.finished(), whole);
    let mut lines = tool_header_lines(tool, width, !whole, pulse, paths);
    let lang = draft.path().and_then(file_cell_lang);
    let code = super::palette::code_theme();
    // 下面的预览行走法从任一端至多取 FILE_PEEK_LINES 个源行——每行至少一条
    // 显示行——所以缓存只留这些；只有整篇视图会给每一行着色
    // （docs/architecture/memory.md）。
    let cache = if window == DraftWindow::Whole {
        draft.highlighted_whole(lang, code, CODE_TAB_WIDTH)
    } else {
        draft.highlighted_peek(lang, code, CODE_TAB_WIDTH, FILE_PEEK_LINES)
    };
    let total = cache.line_count();
    let corner = match (queued.map(|tool| tool.status), total) {
        (Some(ToolStatus::Waiting), _) => tool_waiting().to_string(),
        (Some(_), _) => tool_running().to_string(),
        (None, n) => tool_writing(n),
    };
    lines.push(result_row(0, corner));
    let digits = total.to_string().len();
    // 一条源行的显示行，经 `numbered_row_lines` 的窗口——完整行走缓存，仍在
    // 到达的那一行走它在高亮器克隆上的预览——以及窗口是否截断了它。
    let rows_of = |at: usize, part: LineRows| -> (Vec<Line<'static>>, bool) {
        let segs = cache.line(at);
        debug_assert!(segs.is_some(), "line {at} of {total} is not kept");
        let segs = segs.unwrap_or_default();
        let gutter = format!("{:>digits$}", at + 1);
        numbered_row_lines(&gutter, None, segs, &[], file_body_indent(), width, part)
    };
    match window {
        DraftWindow::Whole => {
            for at in 0..total {
                lines.extend(rows_of(at, LineRows::All).0);
            }
        }
        DraftWindow::Head => {
            // 与已提交预览同一种走法（`file_cell_lines`）：预算还有空间就开始
            // 新的源行，已开始的行拿到剩余行数，需要更多时截在最后一行。预算
            // 满后不再开始新行，因此绝不会读到预览缓存没保留的行。
            let mut used = 0usize;
            let mut shown = 0usize;
            let mut cut = false;
            for at in 0..total {
                if used >= FILE_PEEK_LINES {
                    break;
                }
                let (rows, was_cut) = rows_of(at, LineRows::Head(FILE_PEEK_LINES - used));
                used += rows.len();
                shown += 1;
                cut |= was_cut;
                lines.extend(rows);
            }
            lines.extend(peek_hint_line(total - shown, cut));
        }
        DraftWindow::Tail => {
            // 最新的 FILE_PEEK_LINES 个显示行，再放回文件顺序：从末尾取行，
            // 每行只拿预算的剩余部分——长行因此留住最新几行，窗口绝不超出
            // 预算，也不会读到预览缓存没保留的行。
            let mut used = 0usize;
            let mut window: Vec<Vec<Line<'static>>> = Vec::new();
            for at in (0..total).rev() {
                if used >= FILE_PEEK_LINES {
                    break;
                }
                let (rows, _) = rows_of(at, LineRows::Tail(FILE_PEEK_LINES - used));
                used += rows.len();
                window.push(rows);
            }
            lines.extend(window.into_iter().rev().flatten());
        }
    }
    lines
}

/// 生成中的调用在落定前用的替身单元：名字用显示名，参数是草稿路径，状态为
/// 运行中。
fn generating_call(draft: &zeroth_model::drafts::ToolDraft) -> ToolCall {
    ToolCall {
        name: zeroth_tools::display_name(draft.name()),
        args: draft.path().unwrap_or_default().to_string(),
        status: ToolStatus::Running,
        output: String::new(),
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
