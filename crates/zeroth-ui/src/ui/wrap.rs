//! 各渲染器共用的宽度计算与折行原语。
//!
//! 所有宽度都走 [`cols`]（`unicode-width` 的显示列），绝不使用
//! `chars().count()`，CJK 与 emoji 才能正确折行、补齐。
//! [`wrap_text`] 是贪心且**前缀稳定**的：往文本末尾追加内容只会改变最后一行，
//! 流式提交回滚缓冲因此是安全的（见 `docs/design.md`）。

use super::theme::*;
use super::*;
use std::ops::Range;

/// `s` 的终端显示列宽。
///
/// 本模块所有宽度计算都经过这里而不是 `chars().count()`：CJK 与许多 emoji
/// 占两列，组合记号占零列，直接数字符会把非 ASCII 文本折错、补错。
pub(super) fn cols(s: &str) -> usize {
    s.width()
}

/// 两个相邻字符之间是否**允许**断行——中文、日文、韩文在任意两字之间都可以断，
/// 这就是为什么「如果第 1 点里…」不该像空格分词那样整段挪到下一行（报告：首行只剩
/// 「如果第 1」，其余全挤在第二行）。
///
/// 只对东亚文字生效：拉丁文/数字仍只在空格处断，词不会被劈开。避头尾按常见的
/// 中文排版规则：收尾标点不落在行首（`。，、；：？！）」』】》` 等），开头标点不
/// 留在行尾（`（「『【《` 等）。
pub(super) fn is_cjk(ch: char) -> bool {
    matches!(ch as u32,
        0x2E80..=0x303F      // CJK 部首、标点、假名标点
        | 0x3040..=0x30FF    // 平假名、片假名
        | 0x3400..=0x4DBF    // 扩展 A
        | 0x4E00..=0x9FFF    // 基本汉字
        | 0xAC00..=0xD7AF    // 谚文
        | 0xF900..=0xFAFF    // 兼容汉字
        | 0xFF00..=0xFF60    // 全角形式
        | 0xFFE0..=0xFFE6)
}

/// 不能出现在行首的收尾标点。
fn no_break_before(ch: char) -> bool {
    matches!(
        ch,
        '。' | '，'
            | '、'
            | '；'
            | '：'
            | '！'
            | '？'
            | '）'
            | '〕'
            | '】'
            | '》'
            | '」'
            | '』'
            | '”'
            | '’'
            | '·'
            | '…'
            | '％'
    )
}

/// 不能留在行尾的开头标点。
fn no_break_after(ch: char) -> bool {
    matches!(
        ch,
        '（' | '〔' | '【' | '《' | '「' | '『' | '“' | '‘' | '(' | '[' | '{'
    )
}

/// [`is_cjk`] 的断行规则：任一侧是东亚文字、且不违反避头尾时即可断。
pub(super) fn cjk_break(prev: char, next: char) -> bool {
    (is_cjk(prev) || is_cjk(next)) && !no_break_before(next) && !no_break_after(prev)
}

/// 把一个不含空白的词切成可断开的**原子**：拉丁词整块保留，东亚文字逐字拆开
/// （收尾标点附在前一个原子后面，这样它不会掉到行首）。
pub(super) fn break_atoms(word: &str) -> Vec<&str> {
    let mut atoms = Vec::new();
    let mut start = 0usize;
    let mut prev: Option<char> = None;
    for (idx, ch) in word.char_indices() {
        if let Some(before) = prev
            && idx > start
            && cjk_break(before, ch)
        {
            atoms.push(&word[start..idx]);
            start = idx;
        }
        prev = Some(ch);
    }
    if start < word.len() {
        atoms.push(&word[start..]);
    }
    atoms
}

/// 累积中的一行：内容与它的显示列宽一起维护。
struct LineBuf {
    text: String,
    width: usize,
}

impl LineBuf {
    fn new() -> Self {
        Self {
            text: String::new(),
            width: 0,
        }
    }

    /// 行上没有可见宽度（可能还有零宽记号）。
    fn blank_width(&self) -> bool {
        self.width == 0
    }

    /// 行上确实没有字符。
    fn untouched(&self) -> bool {
        self.text.is_empty()
    }

    /// 追加一个片段并累计它的列宽。
    fn append(&mut self, piece: &str, piece_width: usize) {
        self.text.push_str(piece);
        self.width += piece_width;
    }

    /// 取走当前内容，行恢复为空。
    fn take(&mut self) -> String {
        self.width = 0;
        std::mem::take(&mut self.text)
    }
}

/// 把 `text` 按词贪心折到 `width` 列。
///
/// - 原有的 `'\n'` 保留（空行也保留）。
/// - 比 `width` 还长的词会在行内硬断开。
/// - `width == 0` 关闭折行（只按 `'\n'` 切分）。
///
/// 关键性质是**前缀稳定**：追加文本只会改变最后产出的一行，流式提交已完成的
/// 行到回滚缓冲才成立（见 `main.rs`）。
#[must_use]
pub fn wrap_text(text: &str, width: u16) -> Vec<String> {
    if width == 0 {
        return text.split('\n').map(str::to_string).collect();
    }
    let width = width as usize;
    let mut out = Vec::new();
    for segment in text.split('\n') {
        if segment.split_whitespace().next().is_none() {
            out.push(String::new()); // 空行
            continue;
        }
        out.extend(wrap_segment(segment, width));
    }
    out
}

/// 贪心折行一个不含换行、且至少有一个词的片段。
///
/// 所有长度比较都用显示列（见 [`cols`]）：宽 CJK 字形算两列，零宽记号算零列。
fn wrap_segment(segment: &str, width: usize) -> Vec<String> {
    let mut rows = Vec::new();
    let mut row = LineBuf::new();

    for word in segment.split_whitespace() {
        // 一个词按东亚文字规则再拆成原子：`如果第` 不是一个不可分的块，它的每
        // 个字都是断点（[`break_atoms`]）。原子之间不加空格，词之间加一个——
        // `joined` 记的正是这个区别。
        for (index, atom) in break_atoms(word).into_iter().enumerate() {
            let atom_width = cols(atom);
            let joined = index > 0;
            if atom_width > width {
                // 任何一行都放不下的原子硬断开，断点取**字素**边界（与
                // `textarea::place_word` 一致），ZWJ emoji 簇绝不会从连接符
                // 中间被劈开；宽度仍按列测——窄行里单个超宽簇只能独占一行
                // （字素无法再分）。
                if !row.blank_width() {
                    rows.push(row.take());
                }
                push_hard_break(&mut rows, &mut row, atom, width);
                continue;
            }
            let space = usize::from(!joined && !row.blank_width());
            if row.width + space + atom_width > width && !row.blank_width() {
                rows.push(row.take());
                row.append(atom, atom_width);
            } else {
                if space == 1 {
                    row.append(" ", 1);
                }
                row.append(atom, atom_width);
            }
        }
    }
    if !row.untouched() {
        rows.push(row.take());
    }
    rows
}

/// 把一个超宽词按字素塞进 `row`，行满就换行；溢出行的单个簇独自成行。
fn push_hard_break(rows: &mut Vec<String>, row: &mut LineBuf, word: &str, width: usize) {
    for grapheme in word.graphemes(true) {
        let grapheme_width = cols(grapheme);
        if !row.blank_width() && row.width + grapheme_width > width {
            rows.push(row.take());
        }
        row.append(grapheme, grapheme_width);
    }
}

/// 把 `text` 折到 `width` 列，**逐字保留空白**——预格式化输出（工具抓到的
/// stdout：`ls -l` 的列、`tree` 的引导线、缩进代码）专用的 [`wrap_text`]
/// 对照物，压缩连续空格会毁掉对齐。每个 `'\n'` 分隔的行保持原字节；比
/// `width` 宽的行在字素边界硬断，宽度按显示列计（与 [`wrap_segment`] 的
/// 硬断一致；溢出的簇独自成行，无法再分）。`width == 0` 关闭折行，同
/// [`wrap_text`]。用于**diff 正文**（代码——内联预览与 Ctrl+O 都按源码行
/// 着色）；命令/shell 输出走 [`wrap_output`] 按词折，**消息**保留
/// [`wrap_text`]。
pub(super) fn wrap_verbatim(text: &str, width: u16) -> Vec<String> {
    WrapMode::Verbatim.wrap(text, width)
}

/// 把 `text` 折到 `width` 列：**在词边界、保留空白**——[`wrap_text`]（词
/// 边界但*压缩*空格）与 [`wrap_verbatim`]（保留空白但*从词中间*硬断）之间的
/// 中间态。工具抓到的输出两者都要：散文式报错（`sudo: …`）应当在空格处干净
/// 断开，可一行的原样空格又必须存活，已经放得下的 `ls -l` 列 / 缩进才不被
/// 扰动——只有超宽行才重排。放得下时边界空格留在当前行尾；恰好填满的行后面
/// 跟的空白串在断点处被吃掉，续行总以词开头，也永远不会出现只装边界空白的
/// 行。比 `width` 还宽的单词按字素边界硬断，按显示列测量（同
/// [`wrap_segment`] 的硬断）。`width == 0` 关闭折行。命令/shell 预览
/// （[`result_peek_block`]）、运行中的尾巴（[`running_command_lines`]）与
/// Ctrl+O 输出（[`tool_full_lines`]）都走它，三处折法完全一致。
pub(super) fn wrap_output(text: &str, width: u16) -> Vec<String> {
    WrapMode::Output.wrap(text, width)
}

/// 带**悬挂缩进**的 [`wrap_output`]：`text` 第一行的第一行折到 `first` 列——
/// 调用方在该行打印的引导（工具头的 `● {name}(`）旁边剩下的空间——其余所有
/// 行（包括后续源行）折到 `rest`，即它们打印时缩进旁边剩下的空间。两个宽度
/// 相等时就完全等于 [`wrap_output`]。
///
/// 首词宽于 `first` 却放得进 `rest` 时，第一行**留空**、续行完整开张，而不是
/// 被硬断成两行（`(repoName` / `: "…"`——四十列下报告过的 MCP 头）：调用方的
/// 引导独占一行，参数在它下面铺开。见
/// [`tool_header_lines`](super::tool::tool_header_lines)。
pub(super) fn wrap_output_hanging(text: &str, first: u16, rest: u16) -> Vec<String> {
    let mut source = text.split('\n');
    let mut out = Vec::new();
    if let Some(head) = source.next() {
        out.extend(hanging_first_line(head, first, rest));
    }
    for line in source {
        out.extend(WrapMode::Output.wrap(line, rest));
    }
    out
}

/// [`wrap_output_hanging`] 第一行（不含 `'\n'`）的各行：首行用 `first`，
/// 之后都用 `rest`——一次两宽的扫描（[`WrapMode::scan_hanging`]），填首行的
/// 决定因此知道继续行有多宽。
fn hanging_first_line(line: &str, first: u16, rest: u16) -> Vec<String> {
    if first == 0 || rest == 0 {
        return vec![line.to_string()];
    }
    if first == rest {
        return WrapMode::Output.wrap(line, rest);
    }
    // 溢出：开头的词放得进续行，却放不进首行。
    let head = line.split(char::is_whitespace).next().unwrap_or_default();
    let head_width = cols(head);
    if head_width > usize::from(first) && head_width <= usize::from(rest) {
        let mut rows = vec![String::new()];
        rows.extend(WrapMode::Output.wrap(line, rest));
        return rows;
    }
    let mut rows = Vec::new();
    WrapMode::Output.scan_hanging(line, usize::from(first), usize::from(rest), &mut |r| {
        rows.push(line[r].to_string());
    });
    rows
}

/// 被收起的单元测量、构造各行时使用的折行器——把 [`wrap_output`] /
/// [`wrap_verbatim`] 与必须和它们一致的**行数**配在一个类型里，`+N lines`
/// 提示就绝不会数出*另一个*折行器会产出的行数（`docs/ui/long-lines.md`）。
/// 两种模式都只跑一遍产出区间的扫描，计数时一行都不构造——运行尾巴的页脚
/// 因此能在每个动画帧测量整个保留缓冲。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum WrapMode {
    /// 词边界、保留空白——命令与 shell 输出（[`wrap_output`]）。
    Output,
    /// 硬断、保留空白——diff 正文与代码（[`wrap_verbatim`]）。
    Verbatim,
}

/// 扫描到一个断点时该做什么。
enum RowAction {
    /// 行停在 `idx`，当前字素归下一行。
    Hard,
    /// 行停在最后一个空格之后（空格留在本行尾）。
    AfterSpace(usize),
    /// 行恰好填满且下一个是空白：本行结束，空白串在断点被吃掉。
    EatSpaces,
}

impl WrapMode {
    /// 产出一行不含 `'\n'` 的 `line` 在 `width`（> 0）列下折出的每个显示行的
    /// 字节区间——[`Self::wrap`] 与 [`Self::rows`] 共用的一次扫描。与其他所有
    /// 宽度判断一样，按字素簇、以显示列测量。
    fn scan(self, line: &str, width: usize, emit: &mut dyn FnMut(Range<usize>)) {
        self.scan_hanging(line, width, width, emit);
    }

    /// 带**悬挂缩进**的 [`Self::scan`]：首行 `first` 列，之后每行 `rest` 列
    /// （均 > 0，`first <= rest`）——工具头各行拥有的两个预算
    /// （[`wrap_output_hanging`]）。
    fn scan_hanging(
        self,
        line: &str,
        first: usize,
        rest: usize,
        emit: &mut dyn FnMut(Range<usize>),
    ) {
        let mut start = 0usize; // 当前行起始的字节下标
        let mut row_width = 0usize; // line[start..idx] 的显示宽度
        let mut last_space: Option<usize> = None; // 上一个空格之后的字节下标
        let mut idx = 0usize; // 已消费字素之后的字节下标
        let mut emitted = false; // 是否已产出过行
        let mut budget = first; // 当前行的预算
        let mut graphemes = line.grapheme_indices(true).peekable();

        while let Some((_, grapheme)) = graphemes.next() {
            let grapheme_width = cols(grapheme);
            let blank = is_blank(grapheme);

            if row_width > 0 && row_width + grapheme_width > budget {
                let action = match (self, last_space) {
                    // 行恰好填满、下一个又是空白：本行到此为止，空白串在断点
                    // 被**吃掉**，续行从词首开始。把空白串带过去曾在下一行
                    // 开头留下边界空格——`total` / ` 12`——或者更糟，在另一个
                    // 满宽词前变成单独一行：`hello` / ` ` / `world` 之间凭空
                    // 多出一行，还被 `+N lines` 提示数了进去
                    // （`docs/ui/long-lines.md`）。
                    (Self::Output, _) if blank => RowAction::EatSpaces,
                    // 在最后一个空格处断开：空格留在当前行尾，后面的残词带到
                    // 下一行——除非那个词在**任何**行上都放不下，移下去只会
                    // 多花一行，这时它就地填满本行（`fills_from_here`）。
                    (Self::Output, Some(space))
                        if !fills_from_here(
                            line,
                            space,
                            budget.saturating_sub(cols(&line[start..space])),
                            rest,
                        ) =>
                    {
                        RowAction::AfterSpace(space)
                    }
                    // 没有空格可断——或者逐字保留的正文根本不按空格重排：
                    // 就在这里硬断。
                    _ => RowAction::Hard,
                };
                match action {
                    RowAction::EatSpaces => {
                        emit(start..idx);
                        emitted = true;
                        while graphemes.peek().is_some_and(|(_, next)| is_blank(next)) {
                            graphemes.next();
                        }
                        start = graphemes.peek().map_or(line.len(), |(i, _)| *i);
                        idx = start;
                        row_width = 0;
                        last_space = None;
                        budget = rest;
                        continue;
                    }
                    RowAction::AfterSpace(space) => {
                        emit(start..space);
                        start = space;
                        row_width = cols(&line[start..idx]);
                    }
                    RowAction::Hard => {
                        emit(start..idx);
                        start = idx;
                        row_width = 0;
                    }
                }
                emitted = true;
                last_space = None;
                budget = rest;
            }

            idx += grapheme.len();
            row_width += grapheme_width;
            if self == Self::Output && blank {
                last_space = Some(idx);
            }
        }
        // 最后一行——除非被吃掉的结尾空白恰好在满行之后什么也没留下
        // （空行仍得到它唯一的一行空行）。
        if !emitted || start < line.len() {
            emit(start..line.len());
        }
    }

    /// 按本模式把 `text` 折到 `width` 显示列——所有渲染器调用的自由函数
    /// [`wrap_output`] / [`wrap_verbatim`] 的实体。`width == 0` 关闭折行
    /// （只按 `'\n'` 切分）。
    pub(super) fn wrap(self, text: &str, width: u16) -> Vec<String> {
        if width == 0 {
            return text.split('\n').map(str::to_string).collect();
        }
        let mut out = Vec::new();
        for line in text.split('\n') {
            self.scan(line, width as usize, &mut |r| out.push(line[r].to_string()));
        }
        out
    }

    /// `text` 在 `width` 下占多少个显示行——恰好等于
    /// `self.wrap(text, width).len()`，但一行都不构造
    /// （`wrap_mode_rows_counts_exactly_what_it_would_build` 把两者钉在一起）。
    /// `+N lines` 提示数的就是这个：读者会看到的行，而不是源行
    /// （`docs/ui/long-lines.md`）。
    pub(super) fn rows(self, text: &str, width: u16) -> usize {
        if width == 0 {
            return text.split('\n').count();
        }
        let mut count = 0usize;
        for line in text.split('\n') {
            self.scan(line, width as usize, &mut |_| count += 1);
        }
        count
    }
}

/// 这个字素是否整个由空白组成。
fn is_blank(grapheme: &str) -> bool {
    grapheme.chars().all(char::is_whitespace)
}

/// 从字节 `space` 处开头的词，是否就地填满当前行而不是整体下移——Ink 的
/// 折行法（wrap-ansi 的 `hard` 模式），的 `Bash(…)` 头正是靠它
/// 填满行（`docs/tools/tools.md` *Long headers*）。放得进 `rest` 宽行的词
/// 从不这样做：它整体下移，就是普通折词。在任何行上都放不下的词反正要被硬
/// 断，问题只剩第一段落在哪里：从当前行剩下的 `remaining` 列开始，除非另起
/// 一行会严格少用行——打平时仍然下移，因此填了也没好处的词还是独占一行。
fn fills_from_here(line: &str, space: usize, remaining: usize, rest: usize) -> bool {
    let word_end = line[space..]
        .find(char::is_whitespace)
        .map_or(line.len(), |i| space + i);
    let word_width = cols(&line[space..word_end]);
    if word_width <= rest {
        return false;
    }
    // 这个词在本行之外还要多占的行数：就地开始（第一段占 remaining）对比
    // 另起一行（先花一行到那里，再铺各段）。沿用 wrap-ansi 自己的算式，双方
    // 才能一致。
    let breaks_here = 1 + word_width.saturating_sub(remaining + 1) / rest;
    let breaks_next = (word_width - 1) / rest;
    breaks_next >= breaks_here
}

/// 单元样式化 `segments` 的总显示宽度（*渲染后*的宽度，所以一列按 `foo.db`
/// 而不是 `` `foo.db` `` 定宽）。
pub(super) fn segments_cols(segments: &[(String, Style)]) -> usize {
    segments.iter().map(|(text, _)| cols(text)).sum()
}

/// 两个 RGB 颜色在 `t` 处（`[0, 1]`）的线性插值。
pub(super) fn lerp_color(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    match (a, b) {
        (Color::Rgb(r0, g0, b0), Color::Rgb(r1, g1, b1)) => {
            let mix =
                |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
            Color::Rgb(mix(r0, r1), mix(g0, g1), mix(b0, b1))
        }
        // 命名色或索引色的端点没有分量可混（值由终端所有——ANSI 主题，
        // `docs/ui/theme.md`）：渐变在中点从一端直接跳到另一端。
        _ if t < 0.5 => a,
        _ => b,
    }
}

/// 把一串 span 夹到 `width` 显示列，溢出时补一个暗色 `…`——头部元数据行，
/// 截法与 [`footer_line`] 完全一样。保留每个留下的 span 的样式。
pub(super) fn clamp_spans(spans: Vec<Span<'static>>, width: usize) -> Line<'static> {
    let total: usize = spans.iter().map(|span| cols(&span.content)).sum();
    if total <= width {
        return Line::from(spans);
    }
    let budget = width.saturating_sub(cols(STATUS_ELLIPSIS));
    let mut kept: Vec<Span<'static>> = Vec::new();
    let mut used = 0usize;
    for span in spans {
        let span_width = cols(&span.content);
        if used + span_width <= budget {
            used += span_width;
            kept.push(span);
            continue;
        }
        let cut = truncate_cols(&span.content, budget - used);
        if !cut.is_empty() {
            kept.push(Span::styled(cut, span.style));
        }
        break;
    }
    kept.push(Span::styled(
        STATUS_ELLIPSIS.to_string(),
        Style::new().fg(header_meta_color()),
    ));
    Line::from(kept)
}

/// 把 `text` 截到最多 `max` 显示列，截掉了东西就补结尾 `…`——**诚实的**
/// [`truncate_cols`]：不得不丢字的行会在最后一列明说，而不是悄悄结束，被裁
/// 的路径、命令、名字或描述因此绝不会被误认成完整内容。内联视图里所有单行
/// 截断都路由过这个共享原语（页面高度由内容驱动时就优先折行——
/// `docs/ui/view-flow.md`；这里是“必须保持一行”的行们的底线）。
pub(super) fn ellipsize(text: &str, max: usize) -> String {
    if cols(text) <= max {
        return text.to_string();
    }
    if max == 0 {
        return String::new();
    }
    format!("{}…", truncate_cols(text, max - 1))
}

/// 把 `s` 截到最多 `max` 显示列（按列计算，宽字形算两列），返回留下的前缀。
/// 按**字素簇**用 [`cols`] 测量——与所有适配检查、补齐、ratatui 绘制用的是
/// 同一个字符串级宽度——VS16 emoji（`❤️`，字符串宽 2、字符和 1）因此不会
/// 撑破预算，ZWJ 序列（`👨‍👩‍👧`）要么整体保留要么整体丢弃，绝不会在悬空的
/// 连接符后断开。
pub(super) fn truncate_cols(s: &str, max: usize) -> String {
    let mut out = String::new();
    let mut width = 0;
    for grapheme in s.graphemes(true) {
        let grapheme_width = cols(grapheme);
        if width + grapheme_width > max {
            break;
        }
        out.push_str(grapheme);
        width += grapheme_width;
    }
    out
}

/// 把 `fg` 按 `1 - alpha` 混向 `bg`：`alpha` 为 1 是纯
/// `fg`，0 是纯 `bg`。对 [`Color`] 整体处理，完全不用 RGB 的调色板也能解析
/// ——见各匹配分支。
pub(super) fn blend_color(fg: Color, bg: Color, alpha: f32) -> Color {
    match (fg, bg) {
        (Color::Rgb(fr, fg_, fb), Color::Rgb(br, bg_, bb)) => {
            let mix = |f: u8, b: u8| (f32::from(f) * alpha + f32::from(b) * (1.0 - alpha)) as u8;
            Color::Rgb(mix(fr, br), mix(fg_, bg_), mix(fb, bb))
        }
        // 没有分量可混（终端调色板颜色，`docs/ui/theme.md`）：取更靠近的那
        // 一端。
        _ if alpha >= 0.5 => fg,
        _ => bg,
    }
}

/// RGB 颜色的 WCAG 2.x 相对亮度：先把 sRGB 通道线性化，再按眼睛对它们的敏感
/// 程度加权。取值 0（黑）到 1（白）。终端调色板颜色返回 `None`，它的值只有
/// 终端知道。
fn relative_luminance(color: Color) -> Option<f32> {
    let Color::Rgb(r, g, b) = color else {
        return None;
    };
    let linear = |channel: u8| {
        let value = f32::from(channel) / 255.0;
        if value <= 0.040_45 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    Some(0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b))
}

/// 两个颜色的 WCAG 2.x 对比度，与顺序无关。从 1:1（同一亮度的两种颜色，
/// 文字融进底）到 21:1（白底黑字）。任一是终端调色板颜色时返回 `None`。
pub(super) fn contrast_ratio(a: Color, b: Color) -> Option<f32> {
    let first = relative_luminance(a)?;
    let second = relative_luminance(b)?;
    Some((first.max(second) + 0.05) / (first.min(second) + 0.05))
}

/// [`legible_on`] 每段行走的步数。这个步数下，它停下的颜色恰好擦过下限，
/// 而不是差一个色号。
const LEGIBLE_STEPS: u16 = 64;

/// `fg` 若在 `bg` 上达到 `min` 对比度就原样返回；否则返回从 `fg` 走向 `ink`
/// 的途中第一个达标的颜色。
///
/// 读得清的墨色原样返回。读不清的就朝主题自己的文字色 `ink` 走，停在第一个
/// 读得清的步上，从而在底色允许的范围内尽量保留色相。若 `ink` 本身在这块
/// 底色上也不达标，行走越过它继续朝白，`ink` 比 `bg` 暗时（浅色主题）则朝
/// 黑。三者中任一是终端调色板颜色时无从测量，`fg` 原样返回
/// （`docs/ui/inline-diff.md`）。
pub(super) fn legible_on(fg: Color, bg: Color, ink: Color, min: f32) -> Color {
    let (Some(_), Some(ground), Some(ink_luminance)) = (
        relative_luminance(fg),
        relative_luminance(bg),
        relative_luminance(ink),
    ) else {
        return fg;
    };
    let reads = |color: Color| contrast_ratio(color, bg).is_some_and(|ratio| ratio >= min);
    if reads(fg) {
        return fg;
    }
    let extreme = if ink_luminance >= ground {
        Color::Rgb(0xFF, 0xFF, 0xFF)
    } else {
        Color::Rgb(0, 0, 0)
    };
    for (from, to) in [(fg, ink), (ink, extreme)] {
        for step in 1..=LEGIBLE_STEPS {
            let candidate = lerp_color(from, to, f32::from(step) / f32::from(LEGIBLE_STEPS));
            if reads(candidate) {
                return candidate;
            }
        }
    }
    extreme
}

/// **呼吸**在 `elapsed` 处的位置：一个升余弦缓动，每 `period` 走一次
/// 0 → 1 → 0，颜色随之胀缩而不是忽明忽暗——`pulse` 转轮样式的起伏
/// （`docs/ui/spinner.md`；运行中的工具圆点则是闪烁，
/// `tool::tool_pulse_visible`、`docs/ui/tool-pulse.md`）。纯函数：相位完全
/// 来自边界提供的时钟。
pub(super) fn breath(elapsed: std::time::Duration, period: std::time::Duration) -> f32 {
    let period = period.as_secs_f32();
    // `phase` 在一次呼吸内从 0 走到 1；余弦把它变成 0 → 1 → 0。
    let phase = (elapsed.as_secs_f32() % period) / period;
    0.5 * (1.0 - (std::f32::consts::TAU * phase).cos())
}

/// **乒乓**在 `elapsed` 处的位置：一个 `period` 内 0 → 1 → 0 匀速往返，
/// 两端硬折返——`gravity` 的小球与 `wave` 的相位正是这样走过状态行的盲文
/// 轨道（`docs/ui/spinner.md`）。按整毫秒计算，回程因此逐位重走来程：`T − d`
/// 的帧等于 `T + d` 的帧，wave 的反射才能无缝。
pub(super) fn ping_pong(elapsed: std::time::Duration, period: std::time::Duration) -> f32 {
    let period_ms = period.as_millis().max(1);
    let ms = elapsed.as_millis() % period_ms;
    let toward = ms.min(period_ms - ms);
    (toward * 2) as f32 / period_ms as f32
}

/// **跳跃**在 `elapsed` 处的位置：每 `period` 一条抛物线，起跳与落地为 0，
/// 顶点为 1——无阻尼的重力，`gravity` 小球的弹跳
/// （`docs/ui/spinner.md`）。与 [`ping_pong`] 一样按整毫秒运算，下落因此
/// 精确地倒映上升。
pub(super) fn hop(elapsed: std::time::Duration, period: std::time::Duration) -> f32 {
    let period_ms = period.as_millis().max(1);
    let ms = elapsed.as_millis() % period_ms;
    (4 * ms * (period_ms - ms)) as f32 / (period_ms * period_ms) as f32
}

/// 一串 span 占用的显示列数。
pub(super) fn spans_cols(spans: &[Span<'_>]) -> usize {
    spans.iter().fold(0, |sum, span| sum + cols(&span.content))
}
