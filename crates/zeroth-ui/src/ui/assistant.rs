//! 助手消息渲染器：markdown 块、带语法高亮围栏代码、标题、列表与引用——逐行
//! 驱动，流式时保持前缀稳定。见 `docs/ui/markdown.md`。

use std::borrow::Cow;

use super::inline::{inline_spans_with_paths, linkify_code_segments, wrap_inline_hanging};
use super::table::{join_wrapped_table_row, table_block_rows};
use super::theme::*;
use super::wrap::cols;
use super::*;

/// `level` 级（1–6）ATX 标题的样式——忠实移植 的
/// `markdown_render.rs::start_heading`：`#` 标记**保留**（见
/// [`AssistantRenderer::heading_rows`]），整行只带文字*修饰符*、不设前景色，
/// 因此读起来和 一样：h1 粗体+下划线，h2 粗体，h3 粗体+斜体，h4–h6
/// 斜体。见 `docs/ui/markdown.md`。
fn heading_style(level: u8) -> Style {
    match level {
        1 => Style::new()
            .fg(heading_primary_color())
            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        2 => Style::new()
            .fg(heading_primary_color())
            .add_modifier(Modifier::BOLD),
        3 => Style::new().add_modifier(Modifier::BOLD | Modifier::ITALIC),
        _ => Style::new()
            .fg(heading_secondary_color())
            .add_modifier(Modifier::ITALIC),
    }
}

/// 把一行代码里的制表符展开成**用于显示**的空格（见 [`CODE_TAB_WIDTH`]）。
/// 制表符的显示宽度为零，原样渲染时用 tab 缩进的代码会贴到最左；这里换成固定
/// 长度的空格串（不是制表位对齐），缩进因此得以保留，与 的 `expand_tabs`
/// 一致。常见的无 tab 行直接借用原串。只在渲染路径上展开——存储的消息文本保留
/// 原 tab，`/copy` 因此逐字节一致。
pub(super) fn expand_code_tabs(line: &str) -> Cow<'_, str> {
    if line.contains('\t') {
        Cow::Owned(line.replace('\t', &" ".repeat(CODE_TAB_WIDTH)))
    } else {
        Cow::Borrowed(line)
    }
}

/// 把一行代码的**带样式**片段硬断成至多 `width` 列的显示行，断点两侧的样式
/// 保持不变——这是 [`wrap_verbatim`] 保留空白、同时保留语法着色的对应物。
/// 断点落在字素边界、按显示列度量（溢出的簇独占一行）；相邻且同一样式的字素
/// 合并成一个 span。空行产出一个空行（等盖 bullet/缩进时）。前缀稳定——追加
/// 只会延长最后一行。
pub(super) fn code_content_rows(
    segments: &[(String, Style)],
    width: u16,
) -> Vec<Vec<Span<'static>>> {
    code_rows_up_to(segments, width, usize::MAX).0
}

/// [`code_content_rows`] 在 `width` 下把 `segments` 断出的前 `keep` 行，以及
/// 这一行是否还有后续——只取长行的头部、不折它的尾巴，正是文件预览在行数上限
/// 处截断时保留的东西（`docs/ui/long-lines.md` §8）。贪心断行只看身后，所以
/// 整行折法的头部就是头部的折法：扫描在第一个会开启第 `keep` 行之后的字素处
/// 停下，1 MB 的行只花它前几行的代价。
pub(super) fn code_content_head_rows(
    segments: &[(String, Style)],
    width: u16,
    keep: usize,
) -> (Vec<Vec<Span<'static>>>, bool) {
    if keep == 0 {
        // 每行至少一条显示行，空行也算。
        return (Vec::new(), true);
    }
    code_rows_up_to(segments, width, keep)
}

/// 把当前累积的 run 收进 `row`。
fn drain_run(row: &mut Vec<Span<'static>>, run: &mut String, style: Style) {
    if !run.is_empty() {
        row.push(Span::styled(std::mem::take(run), style));
    }
}

/// [`code_content_rows`] 的扫描：在第一个会开启 `limit`（至少 1）行之后的字素
/// 之前停下——返回各行，以及是否在行尾之前停下。
fn code_rows_up_to(
    segments: &[(String, Style)],
    width: u16,
    limit: usize,
) -> (Vec<Vec<Span<'static>>>, bool) {
    let width = (width as usize).max(1);
    let mut gathered: Vec<Vec<Span<'static>>> = Vec::new();
    let mut row: Vec<Span<'static>> = Vec::new();
    let mut run = String::new();
    let mut run_style = Style::default();
    let mut columns = 0usize;
    for (text, style) in segments {
        for grapheme in text.graphemes(true) {
            let grapheme_width = cols(grapheme);
            if columns > 0 && columns + grapheme_width > width {
                drain_run(&mut row, &mut run, run_style);
                gathered.push(std::mem::take(&mut row));
                if gathered.len() >= limit {
                    return (gathered, true);
                }
                columns = 0;
            }
            if *style != run_style {
                drain_run(&mut row, &mut run, run_style);
                run_style = *style;
            }
            run.push_str(grapheme);
            columns += grapheme_width;
        }
    }
    drain_run(&mut row, &mut run, run_style);
    if !row.is_empty() || gathered.is_empty() {
        gathered.push(row);
    }
    (gathered, false)
}

/// [`code_content_rows`] 在 `width` 下把 `segments` 断出的最后 `keep` 行，以及
/// 它们之前有多少行——只取长行的尾巴、不折它的头，流式文件的窗口每帧要做
/// 好几次（`docs/ui/long-lines.md` §7）。
///
/// 全部是可打印 ASCII 时，每个字符都是一个字素一列宽，第 `k` 行从字节
/// `k * width` 开始，尾巴之前的行用算术就能跳过；尾巴从行首开始折，而贪心断行
/// 在行首重新起步，所以它的各行与整行折法完全一致。其他文本整行折好再丢掉
/// 头部。
pub(super) fn code_content_tail_rows(
    segments: &[(String, Style)],
    width: u16,
    keep: usize,
) -> (Vec<Vec<Span<'static>>>, usize) {
    let printable = segments
        .iter()
        .all(|(text, _)| text.bytes().all(|b| (b' '..=b'~').contains(&b)));
    if !printable {
        let mut gathered = code_content_rows(segments, width);
        let dropped = gathered.len().saturating_sub(keep);
        gathered.drain(..dropped);
        return (gathered, dropped);
    }
    let row_cols = (width as usize).max(1);
    let len: usize = segments.iter().map(|(text, _)| text.len()).sum();
    // 空行仍算一行（空行）。
    let total = len.div_ceil(row_cols).max(1);
    let dropped = total.saturating_sub(keep);
    if keep == 0 {
        return (Vec::new(), dropped);
    }
    if dropped == 0 {
        return (code_content_rows(segments, width), 0);
    }
    let mut skip = dropped * row_cols;
    let mut tail: Vec<(String, Style)> = Vec::new();
    for (text, style) in segments {
        if skip >= text.len() {
            skip -= text.len();
            continue;
        }
        tail.push((text[skip..].to_string(), *style));
        skip = 0;
    }
    (code_content_rows(&tail, width), dropped)
}

/// 构造一条助手回复的各行，识别 markdown（`docs/ui/markdown.md`）：在源码行上
/// 驱动一个 [`AssistantRenderer`]——散文按词折、内联 markdown 带样式，列表与
/// 引用按 的样子排版，块与块之间隔一空行，**代码块逐字渲染**（每个源码
/// 行逐字节保留、语法高亮、只在超宽时经 [`code_content_rows`] 硬断，两侧围栏
/// 与语言标签都隐藏）。bullet 落在第 0 行，其余行用 `INDENT`，与纯文本路径
/// 完全一致。
///
/// **行级前缀稳定**：一行的各行由它之前的文本和它自己决定。（高亮会在一行内
/// 向前看一个字符——调用的 `(`——所以尚未完成的代码*行*不能提交；[`StreamRender`]
/// 会扣住它，见那里。）这是 [`assistant_lines_with_paths`] 的测试专用写法，
/// 使用逐字路径策略：单元测试渲染的正是旧输出，生产代码也不会留着一条无路径
/// 的入口任其漂移。
#[cfg(test)]
pub(super) fn assistant_lines(
    text: &str,
    width: u16,
    bullet: &str,
    color: Color,
) -> Vec<Line<'static>> {
    assistant_lines_with_paths(text, width, bullet, color, None)
}

/// 带会话路径策略的 [`assistant_lines`]：像文件路径的 token 会带上 `file://`
/// 目标（`docs/ui/rich-links.md`）。
pub(super) fn assistant_lines_with_paths(
    text: &str,
    width: u16,
    bullet: &str,
    color: Color,
    paths: Option<&zeroth_model::tools::PathDisplay>,
) -> Vec<Line<'static>> {
    let mut renderer = AssistantRenderer::new(width, bullet, color);
    renderer.paths = paths.cloned();
    let mut gathered: Vec<Line<'static>> = Vec::new();
    for line in text.split('\n') {
        gathered.extend(renderer.feed_line(line));
    }
    // 冲掉尾部表格（回复在表格中途结束、没有收尾行）——它的行一直缓存着，
    // 等一个永远不来的闭合。流式 `StreamRender::finish` 也这样冲，两者不会
    // 分歧。
    gathered.extend(renderer.flush());
    // 去掉尾部空行（模型在工具调用前的 `…\n\n`）：调用方恰好补一个间隔行，
    // 尾部空行会叠起来。回复结束在未闭合代码围栏内时跳过——那里的空行是
    // 内容。流式 [`StreamRender`] 同样裁剪，两者不会分歧。
    if !renderer.in_code() {
        while gathered.last().is_some_and(row_is_blank) {
            gathered.pop();
        }
    }
    // 渲染出零行的回复仍给一条 bullet 行，bullet 因此总有归宿——空回复，或
    // （围栏现在不渲染任何东西之后）只有一段代码围栏的回复。流式
    // [`StreamRender`] 用同样的兜底，两者不会分歧。
    if gathered.is_empty() {
        gathered.push(empty_assistant_row(bullet, color));
    }
    gathered
}

/// 助手正文渲染成**零**行时（空回复，或只有一段被隐藏的代码围栏）退守的唯一
/// bullet 行，角色 bullet 因此总有归宿。批量 [`assistant_lines`] 与流式
/// [`StreamRender`] 共用，两者对这样的回复保持一致。
pub(super) fn empty_assistant_row(bullet: &str, color: Color) -> Line<'static> {
    Line::from(vec![Span::styled(
        bullet.to_string(),
        Style::new().fg(color).add_modifier(Modifier::BOLD),
    )])
}

/// 渲染出的一行是否视觉上为空——每个 span 都是空白（空源码行的纯缩进续行）。
/// 用来裁掉消息**尾部**空行，模型在工具调用前的 `…\n\n` 便不会在调用方唯一的
/// 间隔行上再叠空行（三换行 bug）。bullet 归宿行（`● `）不算空，永远不会被
/// 裁掉。批量 [`assistant_lines`]（重绘）与 [`StreamRender`]（实时）共用，
/// 两者保持一致。
pub(super) fn row_is_blank(line: &Line<'_>) -> bool {
    line.spans.iter().all(|s| s.content.trim().is_empty())
}

/// 当前作用域最后一个块是什么——的块间距读的就是它
/// （`docs/ui/markdown.md` *Block layout*）：段落可被紧接着的文本行延续，
/// 列表可与同类项相邻，其他块与下一个块之间隔一空行。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Last {
    /// 还没有块：作用域的第一块不需要分隔。
    #[default]
    Nothing,
    /// 段落——软换行的下一行延续它。
    Paragraph,
    /// 列表——同类的下一项是它的兄弟。
    List(ListState),
    /// 其他块：标题、分隔线、代码块、表格或引用。
    Block,
}

/// 作用域里一个打开的列表的运行状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ListState {
    /// 列表项的种类；另一种项开启新列表。
    sort: ListKind,
    /// 下一项显示的编号——有序列表从自己的起点重新编号，与 的解析器
    /// 一致（`1.`、`1.`、`1.` 读作 1、2、3）。
    next: u64,
    /// 最近一个已闭合项渲染出的行数（含嵌套内容）：的 AfterMultiline
    /// 规则让占多行的项与下一个兄弟之间隔一空行。
    prev_rows: usize,
}

/// 列表的类型——CommonMark 在项目符号字符或有序分隔符变化时开启新列表。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ListKind {
    /// `-`、`*` 或 `+`。
    Bullet(char),
    /// `N.` 或 `N)`。
    Ordered(char),
}

/// 后续行必须延续它才能留在里面的开放容器——CommonMark 的块结构，逐行看：
/// 引用靠 `>` 延续，列表项靠缩进到其正文列（或空行）延续。
#[derive(Clone, Debug)]
enum Container {
    /// 块引用，以及它内部最后一个块。
    Quote(Last),
    /// 一个列表项。
    Item(Item),
}

/// 一个打开的列表项。
#[derive(Clone, Debug)]
struct Item {
    /// 它的标记所在的源列（扣掉外层容器前缀后）：再缩进两列以上的块起点仍
    /// 属于这一项（见 [`AssistantRenderer::match_containers`]）。
    marker_col: usize,
    /// 后续行要在外层前缀之后再缩进多少空格才算留在项内——正文的起始源列。
    indent: usize,
    /// 渲染好的标记：深度补齐，然后是圆点、方框或编号。
    marker: Vec<(String, Style)>,
    /// 标记的显示宽度——之后每一行的悬挂缩进。
    hang: usize,
    /// 项的第一行是否还没来（它带着标记）。
    marker_pending: bool,
    /// 项打开以来渲染的行数，含嵌套内容。
    gathered: usize,
    /// 项内最后一个块。
    last: Last,
}

/// 批量 [`assistant_lines`] 与流式 [`StreamRender`] 共用的增量、前缀稳定内核：
/// 按顺序用 [`AssistantRenderer::feed_line`] 喂入回复的源码行，每次返回该行
/// 已完成的各行。围栏状态（[`markdown::BlockScanner`]）、高亮携带
/// （[`highlight::Highlighter`]）与**块布局**（打开的引用与列表项、各作用域
/// 最后一个块、待处理的空行）跨调用延续，所以已完成行的各行永不改变：每一行
/// 只依赖它之前的行和它自己。回滚缓冲提交与条带预览因此都是 O(新行) 而不是
/// O(整条回复)。见 `docs/ui/markdown.md`。
///
/// 整条消息的第一行带彩色角色 bullet；之后每一行都缩进在它下面。`Clone` 让
/// [`StreamRender`] 能*窥视*一条进行中（尚无换行结尾）的行，而不推进它将要
/// 继续的状态。
#[derive(Clone)]
pub(super) struct AssistantRenderer {
    /// bullet 之后留给散文（与代码）的列数。
    pub(super) content_width: u16,
    /// 盖在第一行上的角色 bullet。
    pub(super) bullet: String,
    /// bullet 的颜色。
    pub(super) color: Color,
    /// 进入下一行时的围栏状态。
    scanner: markdown::BlockScanner,
    /// 打开代码块的高亮器（围栏之外为 `None`）。
    highlighter: Option<highlight::Highlighter>,
    /// 是否已产出过行（第一行带 bullet）。
    emitted_any: bool,
    /// 打开的引用与列表项，外层在前。
    containers: Vec<Container>,
    /// 消息顶层的最后一个块。
    root: Last,
    /// 上一条内容行之后来过空行：下一个块要与前一块隔开（除非它是兄弟列表
    /// 项——会压紧松散列表——或懒延续，空行排除了后者）。
    pending_blank: bool,
    /// 上一次产出的行是否为空行，分隔行因此不会叠在它上面（比如代码块自己
    /// 的尾随空行）。
    last_row_blank: bool,
    /// 打开的围栏还欠一条隔开它的空行：它随代码块第一条代码行一起产出，所以
    /// 仍为空的围栏（回复停在开围栏上）不会多出尾行。
    fence_gap: bool,
    /// 打开围栏自身相对容器前缀的缩进：CommonMark 会从每条代码行开头吃掉
    /// 这么多空格，代码因此坐在围栏所在的位置。
    fence_indent: usize,
    /// 打开围栏的那一行**宽松**延续过的列表项（缩进短于其正文），以及各自
    /// 在那里消耗的空格数：代码行替该项扣掉这么多，而不是扣掉整份缩进，代码
    /// 因此保留写作时的缩进。
    fence_lenient: Vec<(usize, usize)>,
    /// 进行中的 GFM 表格累积（`docs/ui/markdown.md`）。表格不是前缀稳定的
    /// ——后面的行可能加宽某列——所以源码行缓存在这里，只在块闭合时（不延续
    /// 它的行，或借助 [`Self::flush`] 的消息末尾）整块渲染。
    pub(super) table: TableState,
    /// 边界传入的会话文件路径策略：散文与代码里像路径的 token 变成
    /// `file://` 链接（`docs/ui/rich-links.md`）。`None` 是逐字策略——单元
    /// 测试与公开的 `message_lines` 保持旧输出。
    pub(super) paths: Option<zeroth_model::tools::PathDisplay>,
    /// `mermaid` 或 `math`/`latex` 围栏代码块缓存的行。
    fence_buffer: Option<FenceBuffer>,
    /// 多行 `$$ ... $$` 显示数学块缓存的行。
    math_block: Option<Vec<String>>,
}

#[derive(Clone)]
enum FenceBuffer {
    Mermaid(Vec<String>),
    Math(Vec<String>),
}

/// [`AssistantRenderer`] 的 GFM 表格状态机（docs/ui/table-streaming.md）。
/// 候选表头暂存在 `PendingHeader`，直到下一行确认它（匹配的
/// [`markdown::table_delimiter`]）——管道表格需要的一行前瞻——之后
/// `Buffering` 累积数据行、**什么都不产出**，直到不延续它的行（或消息末尾）
/// 闭合块，经 [`table_block_rows`] 整块渲染，列宽按**每一**行拟合。打开的
/// 表格从不向回滚缓冲提交任何东西，后到的宽行因此永远不会让已提交行失效
/// （前缀稳定是平凡的）；流式条带改为预览成形的块
/// （[`StreamRender::preview`]）。行是已剥掉容器前缀的源码行，列表项里的表格
/// 因此渲染在该项正文下面。
#[derive(Clone)]
pub(super) enum TableState {
    /// 不在表格里。
    None,
    /// 一行*看起来*像表头，暂存等它的分隔行。
    PendingHeader(String),
    /// 表头 + 分隔行已确认；数据行累积在这里（原始源码行），直到块闭合。
    /// `aligns` 是分隔行的对齐方式——数量就是列数。
    Buffering {
        header: String,
        aligns: Vec<markdown::Alignment>,
        gathered: Vec<String>,
    },
}

/// 列表项的任务框字形。
fn task_glyph(done: bool) -> &'static str {
    if done { LIST_TASK_DONE } else { LIST_TASK_OPEN }
}

/// 列表项的渲染标记（`docs/ui/markdown.md`），的几何：`depth` 层深每层
/// 内缩 [`LIST_NEST_WIDTH`] 列；圆点是 [`LIST_BULLET`]（或任务框），有序项把
/// 编号右对齐在该层补齐里、着 [`list_marker_color`] 色（任务框跟在后面）。
fn list_marker(
    sort: ListKind,
    number: u64,
    level: usize,
    task: Option<bool>,
    base: Style,
) -> Vec<(String, Style)> {
    let pad = LIST_NEST_WIDTH * level.saturating_sub(1);
    match sort {
        ListKind::Bullet(_) => {
            let glyph = task.map_or(LIST_BULLET, task_glyph);
            vec![(format!("{}{glyph} ", " ".repeat(pad)), base)]
        }
        ListKind::Ordered(_) => {
            let width = pad + 1;
            let mut spans = vec![(format!("{number:>width$}. "), base.fg(list_marker_color()))];
            if let Some(done) = task {
                spans.push((format!("{} ", task_glyph(done)), base));
            }
            spans
        }
    }
}

/// `rest` 会不会延续段落——即它上面没有块开始——**懒**延续行必须通过这个
/// 检验，才能留在它已不再缩进对齐的容器里（CommonMark：`- item` 后面一行
/// 不缩进的 `text` 属于该项）。
fn is_paragraph_text(leftover: &str) -> bool {
    markdown::block_quote(leftover).is_none()
        && markdown::list_item(leftover).is_none()
        && markdown::thematic_break(leftover).is_none()
        && markdown::heading_level(leftover).is_none()
        && !markdown::is_fence_opener(leftover)
        && !markdown::is_table_header_candidate(leftover)
}

/// `rest`（缩进已扣掉）是否开启一个可以嵌在列表项下的块：列表项、围栏、引用、
/// 标题或表格——分隔线永远不算，那是模型用来结束小节的。
fn opens_nested_block(leftover: &str) -> bool {
    markdown::thematic_break(leftover).is_none()
        && (markdown::list_item(leftover).is_some()
            || markdown::block_quote(leftover).is_some()
            || markdown::is_fence_opener(leftover)
            || markdown::heading_level(leftover).is_some()
            || markdown::is_table_header_candidate(leftover))
}

/// [`AssistantRenderer::match_containers`] 的报告：一行延续了几个开放容器、
/// 扣除它们前缀后剩下什么，以及宽松延续的项与各自消耗的空格。
type Matched<'a> = (usize, &'a str, Vec<(usize, usize)>);

/// `s` 开头的空格数。
fn leading_spaces(s: &str) -> usize {
    s.len() - s.trim_start_matches(' ').len()
}

/// `s` 去掉至多 `columns` 列缩进，tab 前进到下一个 4 的倍数：跨过最后一列的
/// tab 把它后面的列留成空格，再往后的 tab 仍是 tab。
fn strip_indent(s: Cow<'_, str>, columns: usize) -> Cow<'_, str> {
    let mut column = 0;
    for (i, b) in s.bytes().enumerate() {
        if column >= columns {
            return drop_prefix(s, i);
        }
        match b {
            b' ' => column += 1,
            b'\t' => {
                column += 4 - column % 4;
                if column > columns {
                    let leftover = &s[i + 1..];
                    return Cow::Owned(format!("{}{leftover}", " ".repeat(column - columns)));
                }
            }
            _ => return drop_prefix(s, i),
        }
    }
    let len = s.len();
    drop_prefix(s, len)
}

/// `s` 去掉前 `n` 字节；原先是借用的就继续借用。
fn drop_prefix(s: Cow<'_, str>, n: usize) -> Cow<'_, str> {
    match s {
        Cow::Borrowed(b) => Cow::Borrowed(&b[n..]),
        Cow::Owned(mut o) => {
            o.drain(..n);
            Cow::Owned(o)
        }
    }
}

impl AssistantRenderer {
    pub(super) fn new(width: u16, bullet: &str, color: Color) -> Self {
        Self {
            content_width: width.saturating_sub(BULLET_WIDTH).max(1),
            bullet: bullet.to_string(),
            color,
            scanner: markdown::BlockScanner::new(),
            highlighter: None,
            emitted_any: false,
            containers: Vec::new(),
            root: Last::Nothing,
            pending_blank: false,
            last_row_blank: false,
            fence_gap: false,
            fence_indent: 0,
            fence_lenient: Vec::new(),
            table: TableState::None,
            paths: None,
            fence_buffer: None,
            math_block: None,
        }
    }

    /// 渲染下一条源码 `line` 的各行，推进块布局、围栏与高亮状态。整个消息的
    /// 第一行带 bullet；其余行缩进在它下面。
    pub(super) fn feed_line(&mut self, line: &str) -> Vec<Line<'static>> {
        let gathered = self.content_rows(line);
        self.stamp(gathered)
    }

    /// 标记已产出过首行，供超大单行尾部窗口预览跳过重复的项目符号。
    pub(super) fn mark_emitted(&mut self) {
        self.emitted_any = true;
    }

    /// `line` 的行*内容* span（尚未加 bullet/缩进前缀）。
    fn content_rows(&mut self, line: &str) -> Vec<Vec<Span<'static>>> {
        // CRLF 回复的行尾会带 '\r'（源只按 '\n' 切分）：CR 属于行尾而非内容，
        // 丢掉它，围栏、分隔线、表格才能与 LF 版本判断得完全一致（`---\r`
        // 曾会渲染成字面散文），代码行也不会把杂散 CR 带进回滚缓冲或 /copy。
        // 行*中*的 CR 保留：那是内容（散文按空白压缩它）。批量与流式共用
        // 这个入口，两者不会分歧。
        let line = line.strip_suffix('\r').unwrap_or(line);
        if let Some(gathered) = self.math_line(line) {
            return gathered;
        }
        // 围栏内一切都是代码，直到闭合。
        if self.highlighter.is_some() {
            return self.fenced_line(line);
        }
        // 缩进以及引用、列表标记之后的 tab 按 4 列制表位计数，下面所有容器
        // 因此都读空格。
        let line = markdown::expand_prefix_tabs(line);
        let line: &str = &line;
        let mut assembled = Vec::new();
        if self.in_table() {
            if self.continue_table(line) {
                return assembled;
            }
            // 不是表格行：块闭合——整块渲染（网格或记录，列宽来自每一行），
            // 然后处理这一闭合行。
            assembled = self.flush_table();
        }
        assembled.extend(self.block_line(line));
        assembled
    }

    /// 显示数学块的一行（`$$ … $$`）：闭合行产出渲染结果，其余行缓存。
    /// 不在数学块里时为 `None`。
    fn math_line(&mut self, line: &str) -> Option<Vec<Vec<Span<'static>>>> {
        let chunk = self.math_block.as_mut()?;
        if line.trim() != "$$" {
            chunk.push(line.to_string());
            return Some(Vec::new());
        }
        let chunk = self.math_block.take().unwrap_or_default();
        let mut assembled = self.separator_unless_tight();
        let rendered =
            super::math::render_math_block(&chunk, self.base_style(), self.width_beside(false));
        assembled.extend(self.emit(rendered));
        self.close_block(Last::Block);
        Some(assembled)
    }

    /// 打开围栏里的一行：先**宽松**剥掉容器前缀（引用有 `>` 就吃掉，列表项
    /// 吃到它的缩进列）——模型在列表项里少缩进的围栏代码因此仍是代码，围栏
    /// 绝不会被撕成散文——再剥掉围栏自身的缩进（CommonMark）；剩下的是代码，
    /// 或闭合围栏（不渲染任何东西）。扣减按 tab 制表位计算，代码自己的 tab
    /// 在扣减之后保持原样。
    fn fenced_line(&mut self, line: &str) -> Vec<Vec<Span<'static>>> {
        let mut leftover = Cow::Borrowed(line);
        for (i, nesting) in self.containers.iter().enumerate() {
            match nesting {
                Container::Quote(_) => {
                    if let Some(inner) = markdown::block_quote(&leftover) {
                        let skip = leftover.len() - inner.len();
                        leftover = drop_prefix(leftover, skip);
                    }
                }
                Container::Item(node) => {
                    let indent = self
                        .fence_lenient
                        .iter()
                        .find(|(at, _)| *at == i)
                        .map_or(node.indent, |&(_, spaces)| spaces);
                    leftover = strip_indent(leftover, indent);
                }
            }
        }
        let leftover = strip_indent(leftover, self.fence_indent);
        let leftover: &str = &leftover;
        if self.scanner.classify(leftover) == markdown::LineKind::CodeEnd {
            self.highlighter = None;
            let mut assembled = Vec::new();
            if let Some(buf) = self.fence_buffer.take() {
                if std::mem::take(&mut self.fence_gap) {
                    assembled.extend(self.emit_separator());
                }
                assembled.extend(self.render_fence_buffer(buf));
            }
            self.fence_gap = false;
            self.fence_lenient.clear();
            return assembled;
        }
        if let Some(buf) = &mut self.fence_buffer {
            match buf {
                FenceBuffer::Mermaid(lines) | FenceBuffer::Math(lines) => {
                    lines.push(leftover.to_string());
                }
            }
            return Vec::new();
        }
        let mut assembled = Vec::new();
        if std::mem::take(&mut self.fence_gap) {
            assembled.extend(self.emit_separator());
        }
        assembled.extend(self.code_line(leftover));
        assembled
    }

    /// `line` 延续了几个开放容器，以及扣除它们前缀后剩下什么。引用靠 `>` 延续
    /// （标记与一个空格被吃掉）；列表项靠空行或缩进到正文列的行延续（该缩进被
    /// 吃掉）——也靠**块起点**（列表项、围栏、引用、标题或表格）延续，条件是
    /// 它比项的标记多缩进两列以上、又短于正文列（全部吃掉）。模型会把子列表
    /// 缩进在 `1. ` 与 `10. ` 下两格，CommonMark——以及 builtin——会把它们拍平成
    /// 另一个列表、打断编号；超过父标记两列正是模型的意图，而只进一列就是
    /// 兄弟。那里的散文行仍需要正文列（否则是懒延续）；延续打开表格的行
    /// （`in_table`）不必是块起点。这样延续的项以 `(index, consumed spaces)`
    /// 返回——普通行上为空，也就没有开销。
    fn match_containers<'a>(&self, line: &'a str, in_table: bool) -> Matched<'a> {
        let mut leftover = line;
        let mut lenient = Vec::new();
        for (i, nesting) in self.containers.iter().enumerate() {
            match nesting {
                Container::Quote(_) => match markdown::block_quote(leftover) {
                    Some(inner) => leftover = inner,
                    None => return (i, leftover, lenient),
                },
                Container::Item(node) => {
                    if leftover.trim().is_empty() {
                        continue;
                    }
                    let spaces = leading_spaces(leftover);
                    let at_text = spaces >= node.indent;
                    let nested_kind = spaces >= node.marker_col + 2
                        && (in_table || opens_nested_block(&leftover[spaces..]));
                    if at_text {
                        leftover = &leftover[node.indent..];
                    } else if nested_kind {
                        leftover = &leftover[spaces..];
                        lenient.push((i, spaces));
                    } else {
                        return (i, leftover, lenient);
                    }
                }
            }
        }
        (self.containers.len(), leftover, lenient)
    }

    /// `line` 是否延续打开的表格——每个容器仍匹配，且余下部分是待确认表头
    /// 需要的分隔行或另一数据行——是就缓冲它。
    fn continue_table(&mut self, line: &str) -> bool {
        let (matched, leftover, _) = self.match_containers(line, true);
        if matched < self.containers.len() {
            return false;
        }
        let previous = std::mem::replace(&mut self.table, TableState::None);
        let continued = match previous {
            TableState::None => false,
            TableState::PendingHeader(header) => self.confirm_header(header, leftover),
            TableState::Buffering {
                header,
                aligns,
                gathered,
            } => self.buffer_row(header, aligns, gathered, leftover),
        };
        if continued {
            self.scanner.classify(leftover);
        }
        continued
    }

    /// 待确认表头遇到 `rest`：分隔行匹配就转入缓冲，否则恢复待确认并让这一行
    /// 去当普通散文。
    fn confirm_header(&mut self, header: String, leftover: &str) -> bool {
        let ncols = markdown::table_cells(&header).len();
        match markdown::table_delimiter(leftover).filter(|a| a.len() == ncols) {
            Some(aligns) => {
                self.table = TableState::Buffering {
                    header,
                    aligns,
                    gathered: Vec::new(),
                };
                true
            }
            None => {
                self.table = TableState::PendingHeader(header);
                false
            }
        }
    }

    /// 缓冲中的表格遇到 `rest`：是数据行就收下（前导管道表格里换行断开的
    /// 尾巴会被接回上一行，而不是造出一个假的单格行）。
    fn buffer_row(
        &mut self,
        header: String,
        aligns: Vec<markdown::Alignment>,
        mut gathered: Vec<String>,
        leftover: &str,
    ) -> bool {
        let row = markdown::is_table_row(leftover);
        if row {
            // 前导管道表格里，一行带管道却不以 `|` 开头的内容是上一行的
            // 硬折尾巴——接回去，不要凭空多出一行。
            match gathered
                .last()
                .and_then(|prev| join_wrapped_table_row(prev, leftover, aligns.len()))
            {
                Some(joined) => {
                    gathered.pop();
                    gathered.push(joined);
                }
                None => gathered.push(leftover.to_string()),
            }
        }
        self.table = TableState::Buffering {
            header,
            aligns,
            gathered,
        };
        row
    }

    /// 渲染一条非代码、非表格的行：先延续（或闭合）打开的容器，再打开这一行
    /// 起始的引用与列表项，最后渲染它的叶子——标题、分隔线、围栏、散文行或
    /// 表头。
    fn block_line(&mut self, line: &str) -> Vec<Vec<Span<'static>>> {
        let (matched, leftover, lenient) = self.match_containers(line, false);
        let blank = leftover.trim().is_empty();
        if matched < self.containers.len() {
            // 懒延续：前面没有空行的散文行，无论缩进如何都延续打开的段落，
            // 所有容器因此保持打开（`- item` 后跟不缩进的 `more`）。
            if !blank
                && !self.pending_blank
                && self.last() == Last::Paragraph
                && is_paragraph_text(leftover)
            {
                self.scanner.classify(leftover);
                return self.paragraph_line(leftover.trim_start(), true);
            }
            self.close_containers(matched);
        }
        if blank {
            self.scanner.classify(leftover);
            if self.scanner.in_indented() {
                // 缩进代码块里的空行是代码内容。
                return self.code_line("");
            }
            self.pending_blank = true;
            return Vec::new();
        }
        // 打开的缩进代码块贯穿每一条仍然缩进的行，包括看起来像列表项的行。
        if self.scanner.in_indented() && markdown::is_indented_code_line(leftover) {
            self.scanner.classify(leftover);
            return self.code_line(leftover);
        }
        let mut assembled = Vec::new();
        let mut leftover = leftover;
        let mut opened = false;
        loop {
            // 分隔线优先于圆点（`- - -`、`* * *`）。
            if markdown::thematic_break(leftover).is_some() {
                break;
            }
            if let Some(inner) = markdown::block_quote(leftover) {
                assembled.extend(self.open_quote());
                leftover = inner;
                opened = true;
                continue;
            }
            if let Some(node) = markdown::list_item(leftover) {
                let (gathered, content, task) = self.open_item(leftover, &node);
                assembled.extend(gathered);
                leftover = content;
                opened = true;
                if task {
                    // 任务框的正文就是该项的段落，不管它看起来像什么
                    // （`- [x] 10)` 不是嵌套列表）。
                    self.scanner.note_prose(leftover);
                    if leftover.trim().is_empty() {
                        assembled.extend(self.emit(vec![Vec::new()]));
                    } else {
                        assembled.extend(self.paragraph_line(leftover, false));
                    }
                    return assembled;
                }
                if leftover.trim().is_empty() {
                    break;
                }
                continue;
            }
            break;
        }
        assembled.extend(self.leaf_line(leftover, opened, lenient));
        assembled
    }

    /// 渲染一行的叶子——扣掉容器前缀与标记之后剩下的部分。`opened` 表示这一行
    /// 打开了容器，这是它的第一个块：永远不是段落延续，永远不是表格。
    /// `lenient` 是 [`Self::match_containers`] 记录的宽松延续项，这里打开的
    /// 围栏按它扣减。
    fn leaf_line(
        &mut self,
        leftover: &str,
        opened: bool,
        lenient: Vec<(usize, usize)>,
    ) -> Vec<Vec<Span<'static>>> {
        if leftover.trim().is_empty() {
            self.scanner.classify(leftover);
            if self.marker_pending() {
                // 标记后什么都没有的项：只留标记行。
                return self.emit(vec![Vec::new()]);
            }
            self.pending_blank = true;
            return Vec::new();
        }
        match self.scanner.classify(leftover) {
            markdown::LineKind::CodeStart(lang) => self.open_fence(lang, leftover, lenient),
            markdown::LineKind::Code => {
                // 缩进代码块的第一行。
                let mut assembled = self.separator();
                assembled.extend(self.code_line(leftover));
                self.close_block(Last::Block);
                assembled
            }
            markdown::LineKind::CodeEnd => Vec::new(),
            markdown::LineKind::Prose => self.prose_leaf(leftover, opened),
        }
    }

    /// 打开一段围栏：像任何块一样隔开——靠第一条代码行带来的空行
    /// （`fence_gap`）；围栏自己这一行不渲染。在项的标记行上，标记先独占
    /// 一行。
    fn open_fence(
        &mut self,
        lang: Option<String>,
        leftover: &str,
        lenient: Vec<(usize, usize)>,
    ) -> Vec<Vec<Span<'static>>> {
        self.fence_gap = self.last() != Last::Nothing && !self.last_row_blank;
        self.fence_indent = leading_spaces(leftover);
        self.fence_lenient = lenient;
        let mut assembled = Vec::new();
        if self.marker_pending() {
            assembled.extend(self.emit(vec![Vec::new()]));
        }
        self.fence_buffer = match lang.as_deref().map(str::to_ascii_lowercase).as_deref() {
            Some("mermaid") => Some(FenceBuffer::Mermaid(Vec::new())),
            Some("math" | "latex" | "tex") => Some(FenceBuffer::Math(Vec::new())),
            _ => None,
        };
        self.highlighter = Some(highlight::Highlighter::new(
            lang.as_deref(),
            super::palette::code_theme(),
        ));
        self.close_block(Last::Block);
        assembled
    }

    /// 散文叶子：ATX 标题（保留标记、按级装扮——与 一致——正文走内联
    /// markdown）、分隔线（`———`）、表头候选（缓存等分隔行），或散文行。
    fn prose_leaf(&mut self, leftover: &str, opened: bool) -> Vec<Vec<Span<'static>>> {
        if let Some((level, text)) = markdown::heading_level(leftover) {
            let mut assembled = self.separator_unless_tight();
            assembled.extend(self.heading_rows(level, text));
            self.close_block(Last::Block);
            return assembled;
        }
        if markdown::thematic_break(leftover).is_some() {
            // 把 `---`/`***`/`___` 渲染成独占一行、无样式的 `———`
            // （`Event::Rule`）——在散文行之后也一样，CommonMark 会把那里的
            // `-` 串读成 setext 下划线：在回复里它只是一条丢了空行的分隔线，
            // 显示 `---` 反而会留下唯一一个裸标记。
            let mut assembled = self.separator();
            let rule = vec![Span::styled(THEMATIC_BREAK.to_string(), self.base_style())];
            assembled.extend(self.emit(vec![rule]));
            self.close_block(Last::Block);
            return assembled;
        }
        // 表头候选需要前导管道（`is_table_header_candidate`）：无表头的 GFM
        // 形式会让后到的 `|` 重新塑造一行散文，而流式提交器已经把它的行冻进
        // 回滚缓冲。表格只存在于顶层与列表项里，绝不在引用或标记行上。
        if !opened && !self.in_quote() && leftover.trim() == "$$" {
            self.math_block = Some(Vec::new());
            return Vec::new();
        }
        if !opened && !self.in_quote() && markdown::is_table_header_candidate(leftover) {
            self.table = TableState::PendingHeader(leftover.to_string());
            return Vec::new();
        }
        self.paragraph_line(leftover, !opened)
    }

    /// 渲染一条散文行：内联解析、按容器前缀宽度 span 折行。`may_continue` 时，
    /// 紧跟在散文行后（中间无空行）的行延续它——的软换行，新行不隔
    /// 分隔行；否则开启新段落，与前一块隔开。强调是行内局部的，完整行的样式
    /// 因此是最终样式；末尾带未闭合标记的行由 `StreamRender` 扣住
    /// （`markdown::has_open_inline`）。
    fn paragraph_line(&mut self, text: &str, may_continue: bool) -> Vec<Vec<Span<'static>>> {
        let continues = may_continue && !self.pending_blank && self.last() == Last::Paragraph;
        let mut assembled = if continues {
            Vec::new()
        } else {
            self.separator()
        };
        let segments = inline_spans_with_paths(
            &markdown::parse_inline(text),
            self.base_style(),
            self.paths.as_ref(),
        );
        let gathered = self.wrap(&segments);
        assembled.extend(self.emit(gathered));
        self.close_block(Last::Paragraph);
        assembled
    }

    /// 标题的各行：`#` 串（规范化为标记后一个空格）与内联解析后的正文，都穿
    /// 级数的装扮，按词折行。
    fn heading_rows(&mut self, level: u8, text: &str) -> Vec<Vec<Span<'static>>> {
        let style = self.base_style().patch(heading_style(level));
        let hashes = "#".repeat(level as usize);
        let mut segments = if text.is_empty() {
            vec![(hashes, style)]
        } else {
            vec![(format!("{hashes} "), style)]
        };
        segments.extend(inline_spans_with_paths(
            &markdown::parse_inline(text),
            style,
            self.paths.as_ref(),
        ));
        let gathered = self
            .wrap(&segments)
            .into_iter()
            .map(|row| merge_heading_row(row, style))
            .collect();
        self.emit(gathered)
    }

    /// 渲染一条围栏/缩进**代码**行（在容器前缀之下）：展开 tab 让缩进存活，
    /// 用打开围栏的语言语法高亮（缩进块用纯文本），在前缀旁剩下的宽度上硬断。
    fn code_line(&mut self, line: &str) -> Vec<Vec<Span<'static>>> {
        let expanded = expand_code_tabs(line);
        let segs = match self.highlighter.as_mut() {
            Some(h) => h.line(&expanded),
            None => vec![highlight::Seg {
                text: expanded.into_owned(),
                style: highlight::plain_style(super::palette::code_theme()),
            }],
        };
        let styled: Vec<(String, Style)> =
            segs.into_iter().map(|seg| (seg.text, seg.style)).collect();
        let width = self.width_beside(false);
        let gathered = code_content_rows(&linkify_code_segments(styled), width);
        self.emit(gathered)
    }

    /// 在当前作用域打开块引用——与前一决隔开，除非它紧贴在紧凑项的正文下。
    fn open_quote(&mut self) -> Vec<Vec<Span<'static>>> {
        let assembled = self.separator_unless_tight();
        self.close_block(Last::Block);
        self.containers.push(Container::Quote(Last::Nothing));
        assembled
    }

    /// 在当前作用域打开列表项 `item`（由 `rest` 解析），返回它需要的分隔行、
    /// 标记（与任务框）之后的正文，以及是否带任务框。与同类项相邻时是兄弟：
    /// 取列表的下一个编号，只有前一项占多行时才隔空行（的
    /// AfterMultiline）。否则开启新列表——从自己的标记重新编号，与前一块隔开，
    /// 除非嵌在项内。
    fn open_item<'a>(
        &mut self,
        leftover: &'a str,
        node: &markdown::ListItem<'a>,
    ) -> (Vec<Vec<Span<'static>>>, &'a str, bool) {
        let (sort, start, marker_len) = match node.marker {
            markdown::ListMarker::Bullet(c) => (ListKind::Bullet(c), 1, 1),
            markdown::ListMarker::Ordered(n, delim) => {
                let digits = leftover[node.indent..]
                    .bytes()
                    .take_while(u8::is_ascii_digit)
                    .count();
                (ListKind::Ordered(delim), n, digits + 1)
            }
        };
        let nested = matches!(self.containers.last(), Some(Container::Item(_)));
        let (number, separate) = match self.last() {
            Last::List(list) if list.sort == sort => (list.next, list.prev_rows > 1),
            last => (start, last != Last::Nothing && !nested),
        };
        let assembled = if separate && !self.last_row_blank {
            self.emit_separator()
        } else {
            Vec::new()
        };
        self.set_last(Last::List(ListState {
            sort,
            next: number.saturating_add(1),
            prev_rows: 0,
        }));
        self.pending_blank = false;
        // 后续行要缩进到哪里才算留在项内：正文列，CommonMark 的规则——标记后
        // 什么都没跟时是标记后一列；跟了 5 个以上空格时也是（那内容是缩进
        // 代码）。
        let content_at = leftover.len() - node.content.len();
        let spaces = content_at - (node.indent + marker_len);
        let indent = if node.content.is_empty() || spaces > 4 {
            node.indent + marker_len + 1
        } else {
            content_at
        };
        let (task, content) = markdown::task_box(node.content);
        let level = 1 + self
            .containers
            .iter()
            .rev()
            .take_while(|c| !matches!(c, Container::Quote(_)))
            .count();
        let marker = list_marker(sort, number, level, task, self.base_style());
        let hang = marker.iter().map(|(text, _)| cols(text)).sum();
        self.containers.push(Container::Item(Item {
            marker_col: node.indent,
            indent,
            marker,
            hang,
            marker_pending: true,
            gathered: 0,
            last: Last::Nothing,
        }));
        (assembled, content, task.is_some())
    }

    /// 关闭第一个 `keep` 之后的所有容器，由内向外。闭合的项把自己的行数交给
    /// 列表，供下一个兄弟计算间距。
    fn close_containers(&mut self, keep: usize) {
        while self.containers.len() > keep {
            if let Some(Container::Item(node)) = self.containers.pop()
                && let Last::List(list) = self.last_mut()
            {
                list.prev_rows = node.gathered;
            }
        }
    }

    /// 记录当前作用域刚渲染了 `last` 类型的块，结清待处理的空行。
    fn close_block(&mut self, last: Last) {
        self.set_last(last);
        self.pending_blank = false;
    }

    /// 把新块与当前作用域前一块隔开的空行——作用域的第一块没有，已经存在
    /// 空行时也不叠加。
    fn separator(&mut self) -> Vec<Vec<Span<'static>>> {
        if self.last() == Last::Nothing || self.last_row_blank {
            return Vec::new();
        }
        self.emit_separator()
    }

    /// 供标题、引用或表格用的 [`Self::separator`]——只在段落*结束*后
    /// 才把它们隔开（`needs_newline`）：紧凑列表项自己的正文不会结束段落，
    /// 所以紧贴它（中间无空行）的这类块会贴着，而代码与分隔线（无条件
    /// 留白）照旧隔开。空行会让项变松散。
    fn separator_unless_tight(&mut self) -> Vec<Vec<Span<'static>>> {
        let in_item = matches!(self.containers.last(), Some(Container::Item(_)));
        if in_item && self.last() == Last::Paragraph && !self.pending_blank {
            return Vec::new();
        }
        self.separator()
    }

    /// 产出一条分隔行：空的，或者——在引用内——引用前缀，引用的 `>` 列因此
    /// 不断开。
    fn emit_separator(&mut self) -> Vec<Vec<Span<'static>>> {
        let row: Vec<Span<'static>> = if self.in_quote() {
            self.row_prefix(false)
                .into_iter()
                .map(|(text, style)| Span::styled(text, style))
                .collect()
        } else {
            Vec::new()
        };
        self.count_row();
        self.last_row_blank = true;
        vec![row]
    }

    /// 给每条内容行加上容器前缀（第一行带待处理的项标记），并把行数计进每个
    /// 打开的项。
    fn emit(&mut self, gathered: Vec<Vec<Span<'static>>>) -> Vec<Vec<Span<'static>>> {
        let mut assembled = Vec::with_capacity(gathered.len());
        for (i, row) in gathered.into_iter().enumerate() {
            let marker_row = i == 0 && self.marker_pending();
            let mut full: Vec<Span<'static>> = self
                .row_prefix(i == 0)
                .into_iter()
                .map(|(text, style)| Span::styled(text, style))
                .collect();
            if i == 0 {
                for nesting in &mut self.containers {
                    if let Container::Item(node) = nesting {
                        node.marker_pending = false;
                    }
                }
            }
            self.last_row_blank = !marker_row && row.iter().all(|s| s.content.trim().is_empty());
            full.extend(row);
            assembled.push(full);
            self.count_row();
        }
        assembled
    }

    /// 一行之前的容器前缀（`first` = 块的第一行，带待处理标记）。每个引用加
    /// `> `；两个引用之间的项里只有最内层说话——首行是标记、之后是悬挂缩进
    /// ——因为嵌套标记已经自带深度补齐。
    fn row_prefix(&self, first: bool) -> Vec<(String, Style)> {
        let quote = Style::new().fg(quote_color());
        let mut assembled = Vec::new();
        for (i, nesting) in self.containers.iter().enumerate() {
            match nesting {
                Container::Quote(_) => assembled.push(("> ".to_string(), quote)),
                Container::Item(node) => {
                    let innermost = self.containers[i + 1..]
                        .iter()
                        .take_while(|c| !matches!(c, Container::Quote(_)))
                        .all(|c| !matches!(c, Container::Item(_)));
                    if !innermost {
                        continue;
                    }
                    if first && node.marker_pending {
                        assembled.extend(node.marker.iter().cloned());
                    } else {
                        assembled.push((" ".repeat(node.hang), Style::default()));
                    }
                }
            }
        }
        assembled
    }

    /// 一行前缀之后留给内容的列数（`first` = 块的第一行）。
    fn width_beside(&self, first: bool) -> u16 {
        let used: usize = self.row_prefix(first).iter().map(|(t, _)| cols(t)).sum();
        (self.content_width as usize).saturating_sub(used).max(1) as u16
    }

    /// 把带样式片段折到前缀旁剩下的宽度——第一行在待处理标记旁，其余在悬挂
    /// 缩进旁。
    fn wrap(&self, segments: &[(String, Style)]) -> Vec<Vec<Span<'static>>> {
        wrap_inline_hanging(segments, self.width_beside(true), self.width_beside(false))
    }

    /// 把一条产出的行计进每个打开的项（的 AfterMultiline 读项的行数，
    /// 含嵌套内容）。
    fn count_row(&mut self) {
        for nesting in &mut self.containers {
            if let Container::Item(node) = nesting {
                node.gathered += 1;
            }
        }
    }

    /// 是否有打开的项还欠它的标记行。
    fn marker_pending(&self) -> bool {
        self.containers
            .iter()
            .any(|c| matches!(c, Container::Item(node) if node.marker_pending))
    }

    /// 当前行是否在块引用里。
    fn in_quote(&self) -> bool {
        self.containers
            .iter()
            .any(|c| matches!(c, Container::Quote(_)))
    }

    /// 块起始的正文样式——引用内用引用的绿色。
    fn base_style(&self) -> Style {
        if self.in_quote() {
            Style::new().fg(quote_color())
        } else {
            Style::default()
        }
    }

    /// 当前（最内层）作用域的最后一个块。
    fn last(&self) -> Last {
        match self.containers.last() {
            Some(Container::Quote(last)) => *last,
            Some(Container::Item(node)) => node.last,
            None => self.root,
        }
    }

    /// 当前作用域最后一个块的可变引用。
    fn last_mut(&mut self) -> &mut Last {
        match self.containers.last_mut() {
            Some(Container::Quote(last)) => last,
            Some(Container::Item(node)) => &mut node.last,
            None => &mut self.root,
        }
    }

    /// 设置当前作用域最后一个块。
    fn set_last(&mut self, last: Last) {
        *self.last_mut() = last;
    }

    /// 产出打开表格的各行并清空状态——在一行不再延续它时调用（以及消息末尾的
    /// [`Self::flush`]）。从未确认的 `PendingHeader` 按它本来的散文行渲染；
    /// `Buffering` 表格整块渲染（只有表头的表格就是顶边 + 底边），像任何块
    /// 一样隔开，并画在容器前缀之下。
    fn flush_table(&mut self) -> Vec<Vec<Span<'static>>> {
        match std::mem::replace(&mut self.table, TableState::None) {
            TableState::None => Vec::new(),
            TableState::PendingHeader(header) => self.paragraph_line(&header, true),
            TableState::Buffering {
                header,
                aligns,
                gathered,
            } => {
                let mut assembled = self.separator_unless_tight();
                let width = self.width_beside(false);
                assembled.extend(self.emit(table_block_rows(&header, &aligns, &gathered, width)));
                self.close_block(Last::Block);
                assembled
            }
        }
    }

    /// 消息末尾冲掉缓冲的表格并盖 bullet/缩进。批量 [`assistant_lines`] 与
    /// 流式 [`StreamRender::finish`] 都调用它，没有闭合行的尾部表格因此仍会
    /// 渲染。
    fn render_fence_buffer(&mut self, buf: FenceBuffer) -> Vec<Vec<Span<'static>>> {
        match buf {
            FenceBuffer::Mermaid(lines) => {
                let width = self.width_beside(false);
                let base = self.base_style();
                if let Some(diagram) = super::mermaid::render_mermaid(&lines, width, base) {
                    return self.emit(diagram);
                }
                let mut assembled = Vec::new();
                for line in lines {
                    assembled.extend(self.code_line(&line));
                }
                assembled
            }
            FenceBuffer::Math(lines) => {
                let rendered = super::math::render_math_block(
                    &lines,
                    self.base_style(),
                    self.width_beside(false),
                );
                self.emit(rendered)
            }
        }
    }

    pub(super) fn flush(&mut self) -> Vec<Line<'static>> {
        let mut gathered = self.flush_table();
        if let Some(chunk) = self.math_block.take() {
            gathered.extend(self.separator_unless_tight());
            let rendered =
                super::math::render_math_block(&chunk, self.base_style(), self.width_beside(false));
            gathered.extend(self.emit(rendered));
            self.close_block(Last::Block);
        }
        if let Some(buf) = self.fence_buffer.take() {
            if std::mem::take(&mut self.fence_gap) {
                gathered.extend(self.emit_separator());
            }
            gathered.extend(self.render_fence_buffer(buf));
        }
        self.stamp(gathered)
    }

    /// **下一条**要喂入的行是否在打开的围栏代码块内。这样的行的各行在完成前
    /// 不能提交：高亮器会在一行内向前看（调用的 `(`、`//` 注释、闭合的
    /// `*/`），可能给同一行*更早*的折行重新上色。流式提交器据此整行扣住
    /// 进行中的代码行。
    pub(super) fn in_code(&self) -> bool {
        self.highlighter.is_some()
    }

    /// 是否有 GFM 表格块打开（`PendingHeader`/`Buffering`）——这一段**不产出
    /// 任何行**：块只在闭合时整块渲染，所以 [`StreamRender::commit`] 在此期间
    /// 扣住末尾行（与 [`Self::in_code`] 一样），[`StreamRender::preview`] 改为
    /// 展示成形的块（docs/ui/table-streaming.md）。它同样挡住把*空*末尾行喂进
    /// 克隆——那会在恰好落在换行后的块边界上提前闭合块。
    pub(super) fn in_table(&self) -> bool {
        !matches!(self.table, TableState::None)
    }

    /// 给每条内容行盖上 bullet（消息第一行）或 `INDENT`（之后每一行）。
    fn stamp(&mut self, gathered: Vec<Vec<Span<'static>>>) -> Vec<Line<'static>> {
        gathered
            .into_iter()
            .map(|mut spans| {
                let prefix = if self.emitted_any {
                    Span::raw(INDENT.to_string())
                } else {
                    self.emitted_any = true;
                    Span::styled(
                        self.bullet.clone(),
                        Style::new().fg(self.color).add_modifier(Modifier::BOLD),
                    )
                };
                let mut all = vec![prefix];
                all.append(&mut spans);
                Line::from(all)
            })
            .collect()
    }
}

/// 把标题折行的一行恢复成标题装扮，再合并同样式相邻 span：组合记号必须与
/// 它前面的空格共用 span，否则 ratatui 会丢掉零宽字素。
fn merge_heading_row(row: Vec<Span<'static>>, style: Style) -> Vec<Span<'static>> {
    let mut merged: Vec<Span<'static>> = Vec::with_capacity(row.len());
    for mut span in row {
        span.style = style.patch(span.style);
        match merged.last_mut() {
            Some(previous) if previous.style == span.style => {
                previous.content.to_mut().push_str(&span.content);
            }
            _ => merged.push(span),
        }
    }
    merged
}
