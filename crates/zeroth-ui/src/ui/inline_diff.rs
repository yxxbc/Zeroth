//! 把 diff 单元格里成对的 `-`/`+` 行细化到字符级——标出改动行中真正变成了
//! 哪些字符（`docs/ui/inline-diff.md`）。
//!
//! 纯函数：本模块不知道终端、样式或 [`ToolCall`] 的存在。它把解析后的 diff
//! 正文行 `(sign, text)` 映射成每行**实际变化**的字节区间，再由 `ui::file_cell`
//! 染成更亮的色调。把它放在这里——而不是挨着 `llm::tools` 的行级
//! [`diff_lines`](zeroth_tools::diff_lines)——正是模型可见输出得以逐字节不变的
//! 原因：细化是从渲染后的正文反推的，所以它在本功能出现之前录下的 rollout 上
//! 同样会亮起来。

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthChar;

use super::theme::{INLINE_DIFF_MAX_CELLS, INLINE_DIFF_MIN_COMMON_PCT};

/// 正文的一行，按细化算法的视角来看。
#[derive(Debug, Clone, Copy)]
pub(super) enum RefineRow<'a> {
    /// 带编号的行：它的 `+`/`-`/空格符号与内容。
    Line(char, &'a str),
    /// 任何打断变更段的东西——`⋮` 块间隙、`…` 截断说明，或解析失败的行。
    /// 配对绝不跨过它：间隙两侧在文件中相隔数行，拿它们比较等于凭空发明一段
    /// diff 从未声明的对应关系。
    Break,
}

/// 一对细化过的 `-`/`+` 行里发生变化的字节区间，各自按本行的字节下标计。
/// 当某一侧只是丢失或只是新增了文本时，该侧为空（纯插入不会在删除行上标出
/// 任何东西）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct InlineDiff {
    pub(super) removed: Vec<Range<usize>>,
    pub(super) added: Vec<Range<usize>>,
}

/// 把一行切成 diff 单元：**每个字素簇一个**。
///
/// 字符粒度正是要害。按词标色会把编辑根本没碰的文字也染上——`Rivera` →
/// `Rivero` 只差一个字母，整词上色等于宣称姓变了，而实际只变了最后一个字母。
/// 用字素而非 `char`，是为了让组合记号或 emoji-ZWJ 序列仍算一个单元，也让每个
/// 区间都落在渲染器可以安全切片的边界上。
fn grapheme_ranges(line: &str) -> Vec<Range<usize>> {
    line.grapheme_indices(true)
        .map(|(at, cluster)| at..at + cluster.len())
        .collect()
}

/// 取出某个单元的文本——借来的切片，绝不复制：下面的比对每帧都要扫过一行
/// 中的每个单元，而这一行可能有几万字符长。
fn slice_of<'a>(line: &'a str, unit: &Range<usize>) -> &'a str {
    &line[unit.start..unit.end]
}

/// `text` 中非空白字符的显示列宽之和——相似度守卫就以它为单位，
/// 这样共同的缩进不会被误读成相似。
///
/// 刻意不分配内存：守卫要对一行（可能几万字符）的每个单元求和，而这个单元格
/// 在动画的每一帧都会重绘。
fn visible_width(text: &str) -> usize {
    text.chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.width().unwrap_or(0))
        .sum()
}

/// 把**相邻**的变化单元合并成连续段，于是改动的 `z(1)` 会整块上色，
/// 而不是碎成四个色点。
///
/// 只合并相邻的：两处变化之间哪怕只有一个未变字符，也绝不吞掉。跨过去会把编辑
/// 没碰的字符染色，而这恰恰是本功能唯一不能做的事——`8080` → `9090` 里那些
/// `0` 保持原色，一行两端各自改动的两个值之间那段 `and beta = ` 也一样。
fn coalesce(units: Vec<Range<usize>>) -> Vec<Range<usize>> {
    let mut sorted = units;
    sorted.sort_by_key(|unit| unit.start);
    let mut runs: Vec<Range<usize>> = Vec::with_capacity(sorted.len());
    for unit in sorted {
        match runs.last_mut() {
            Some(run) if run.end >= unit.start => run.end = run.end.max(unit.end),
            _ => runs.push(unit),
        }
    }
    runs
}

/// 两侧共同前缀与共同后缀的长度（以单元计）。
struct Edges {
    prefix: usize,
    suffix: usize,
}

impl Edges {
    /// 量出 `old` 与 `new` 的共同两端。
    fn measure(old: &str, new: &str, a: &[Range<usize>], b: &[Range<usize>]) -> Self {
        let prefix = a
            .iter()
            .zip(b)
            .take_while(|(x, y)| slice_of(old, x) == slice_of(new, y))
            .count();
        let suffix = a[prefix..]
            .iter()
            .rev()
            .zip(b[prefix..].iter().rev())
            .take_while(|(x, y)| slice_of(old, x) == slice_of(new, y))
            .count();
        Self { prefix, suffix }
    }

    /// 去掉共同两端后剩下的单元。
    fn middle<'u>(&self, units: &'u [Range<usize>]) -> &'u [Range<usize>] {
        &units[self.prefix..units.len() - self.suffix]
    }

    /// 共同两端的全部单元。
    fn cap_units<'u>(&self, units: &'u [Range<usize>]) -> impl Iterator<Item = &'u Range<usize>> {
        units[..self.prefix]
            .iter()
            .chain(&units[units.len() - self.suffix..])
    }
}

/// 相似度门槛：共同墨量不足则视为"替换"而非"编辑"。
fn below_guard(common: usize, longest: usize) -> bool {
    common * 100 < longest * INLINE_DIFF_MIN_COMMON_PCT
}

/// 把一对删除/新增行细化为发生变化的字节区间；两行差异过大、答案毫无意义时
/// 返回 `None`——为什么"整体替换"故意保持平淡，见 `docs/ui/inline-diff.md`。
pub(super) fn refine_pair(old: &str, new: &str) -> Option<InlineDiff> {
    if old == new {
        return None;
    }
    let (a, b) = (grapheme_ranges(old), grapheme_ranges(new));

    // 先削掉共同的前缀与后缀——整套算法之所以能每帧跑一遍全靠这一步：典型
    // 编辑的变化中段只有一两个单元，不管整行多长（`llm::tools::diff_lines`
    // 出于同样的理由也做这个修剪）。
    let edges = Edges::measure(old, new, &a, &b);
    let (am, bm) = (edges.middle(&a), edges.middle(&b));

    // 修剪掉的两端贡献的共同墨量，下面的每个分支都要算上。
    let mut common: usize = edges
        .cap_units(&a)
        .map(|unit| visible_width(slice_of(old, unit)))
        .sum();

    // 守卫的廉价一半，跑在 O(n×m) 的表**之前**。LCS 只可能匹配两边都出现的
    // 单元，因此较小中段的墨量给出了它还能为 `common` 贡献多少的上界；连这个
    // 上界都过不了门槛，这对行就是整体替换，建表纯属浪费。它只是优化——这里
    // 拒掉的每一对，下面的守卫同样会拒——但正是它让一个改写严重的文件（压缩过
    // 的 bundle、CSS）上的 `edit`，不至于每次提交、重绘、构建转录时都按行
    // 付一张二次方的表。
    let longest = visible_width(old).max(visible_width(new));
    let shared_cap = middle_ink(old, am).min(middle_ink(new, bm));
    if below_guard(common + shared_cap, longest) {
        return None;
    }

    let delta = UnitChanges::solve(old, new, am, bm);
    common += delta.common;
    // 守卫：只细化"一行的编辑"，不细化"一行的替换"。以非空白列计，对照较长
    // 的一侧。
    if common == 0 || below_guard(common, longest) {
        return None;
    }
    Some(InlineDiff {
        removed: coalesce(delta.removed),
        added: coalesce(delta.added),
    })
}

/// 中段单元的全部墨量。
fn middle_ink(line: &str, units: &[Range<usize>]) -> usize {
    units
        .iter()
        .map(|unit| visible_width(slice_of(line, unit)))
        .sum()
}

/// 中段的解法：两侧各自要标出的单元，以及 LCS 额外确认的共同墨量。
struct UnitChanges {
    removed: Vec<Range<usize>>,
    added: Vec<Range<usize>>,
    common: usize,
}

impl UnitChanges {
    /// 对中段求最长公共子序列并回走一遍，留下的就是两侧真正变化的部分。
    /// 中段规模超出 [`INLINE_DIFF_MAX_CELLS`] 时不再搜索，整段标出。
    fn solve(old: &str, new: &str, am: &[Range<usize>], bm: &[Range<usize>]) -> Self {
        if am.len().saturating_mul(bm.len()) > INLINE_DIFF_MAX_CELLS {
            return Self {
                removed: am.to_vec(),
                added: bm.to_vec(),
                common: 0,
            };
        }
        let lengths = lcs_lengths(old, new, am, bm);
        walk_lcs(old, new, am, bm, &lengths)
    }
}

/// 中段的 LCS 长度表，行优先展平：`lengths[i * stride + j]` 是 `am[i..]` 与
/// `bm[j..]` 的最长公共长度，`stride = bm.len() + 1`。
fn lcs_lengths(old: &str, new: &str, am: &[Range<usize>], bm: &[Range<usize>]) -> Vec<usize> {
    let (n, m) = (am.len(), bm.len());
    let stride = m + 1;
    let mut lengths = vec![0usize; (n + 1) * stride];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lengths[i * stride + j] = if slice_of(old, &am[i]) == slice_of(new, &bm[j]) {
                lengths[(i + 1) * stride + j + 1] + 1
            } else {
                lengths[(i + 1) * stride + j].max(lengths[i * stride + j + 1])
            };
        }
    }
    lengths
}

/// 顺着长度表回走，收集两侧的变更单元；相等处计入共同墨量。
fn walk_lcs(
    old: &str,
    new: &str,
    am: &[Range<usize>],
    bm: &[Range<usize>],
    lengths: &[usize],
) -> UnitChanges {
    let (n, m) = (am.len(), bm.len());
    let stride = m + 1;
    let mut changes = UnitChanges {
        removed: Vec::new(),
        added: Vec::new(),
        common: 0,
    };
    let (mut i, mut j) = (0usize, 0usize);
    while i < n && j < m {
        if slice_of(old, &am[i]) == slice_of(new, &bm[j]) {
            changes.common += visible_width(slice_of(old, &am[i]));
            i += 1;
            j += 1;
        } else if lengths[(i + 1) * stride + j] >= lengths[i * stride + j + 1] {
            changes.removed.push(am[i].clone());
            i += 1;
        } else {
            changes.added.push(bm[j].clone());
            j += 1;
        }
    }
    changes.removed.extend_from_slice(&am[i..]);
    changes.added.extend_from_slice(&bm[j..]);
    changes
}

/// 一段连续的变更：先一串 `-` 行，紧接着一串 `+` 行；`added.start` 恒等于
/// `removed.end`。
struct ChangeRun {
    removed: Range<usize>,
    added: Range<usize>,
}

impl ChangeRun {
    /// 从 `start` 起读出这样一段；两串都空时 `end == start`。
    fn at(rows: &[RefineRow], start: usize) -> Self {
        let removed_end = run_end(rows, start, '-');
        let added_end = run_end(rows, removed_end, '+');
        Self {
            removed: start..removed_end,
            added: removed_end..added_end,
        }
    }

    /// 扫描该从这里继续的位置。
    fn end(&self) -> usize {
        self.added.end
    }

    /// 位置地在两串的重叠部分里配对，逐一细化。
    fn refine_into(&self, rows: &[RefineRow], out: &mut [Vec<Range<usize>>]) {
        let overlap = self.removed.len().min(self.added.len());
        for offset in 0..overlap {
            let at = (self.removed.start + offset, self.added.start + offset);
            let (RefineRow::Line(_, old), RefineRow::Line(_, new)) = (rows[at.0], rows[at.1])
            else {
                continue;
            };
            if let Some(diff) = refine_pair(old, new) {
                out[at.0] = diff.removed;
                out[at.1] = diff.added;
            }
        }
    }
}

/// 从 `from` 起连续 `sign` 行的终点。
fn run_end(rows: &[RefineRow], from: usize, sign: char) -> usize {
    let mut at = from;
    while matches!(rows.get(at), Some(RefineRow::Line(s, _)) if *s == sign) {
        at += 1;
    }
    at
}

/// 解析后的 diff 正文中每一行发生变化的字节区间——每个输入行占一项，
/// 没有细化的行留空。
///
/// 每一段最长的连续 `-` 行，都会与紧随其后的一串 `+` 行按下标配对，最多
/// `min(n, m)` 对。git 的 `diff-highlight` 遇到两串长度不等就整块放弃；这里
/// 只细化重叠部分，由 [`refine_pair`] 的守卫做判断，因为 `-1 +2` 的改动通常
/// 仍是一次编辑加一次插入——何况配错也无害，退回该行原本的平淡色调而已。
pub(super) fn refine_rows(rows: &[RefineRow]) -> Vec<Vec<Range<usize>>> {
    let mut out = vec![Vec::new(); rows.len()];
    let mut cursor = 0usize;
    while cursor < rows.len() {
        let run = ChangeRun::at(rows, cursor);
        if run.end() == cursor {
            // 上下文行、间隙、无配对的 `+` 串——既有串都没前进，跨过一格，
            // 保证扫描总能推进。
            cursor += 1;
            continue;
        }
        run.refine_into(rows, &mut out);
        cursor = run.end();
    }
    out
}
