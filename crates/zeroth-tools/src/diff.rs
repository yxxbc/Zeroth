//! 行级 diff 与编号正文渲染。

/// 一次 `edit`/`write` 单元格输出在摘要前最多显示多少 diff/正文行——避免大
/// 写入把整个文件倒回模型（和 TUI）。Ctrl+O 视图仍会显示保留下来的部分。
pub const DIFF_MAX_LINES: usize = 400;

/// [`diff_lines`] 结果中的一行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffLine {
    /// 未改变（作为上下文显示）。
    Context(String),
    /// 新增（`+`，绿色）。
    Add(String),
    /// 删除（`-`，红色）。
    Remove(String),
}

/// 两段文本的行级 diff。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diff {
    pub lines: Vec<DiffLine>,
    pub added: usize,
    pub removed: usize,
}

/// [`diff_lines`] 最多分配的 LCS 表单元格数（2 MB 的 `u16`）。公共前缀/后缀会
/// 先裁掉，所以典型编辑——无论文件多大——只需要为变化的中段建表；中段的
/// 旧行×新行乘积超过此预算时，退化为普通的删除/新增块。没有这个上限，一次
/// 触及 3 万行文件（锁文件、生成的 bundle）的 `edit`/`write` 会分配 O(n×m)
/// 的吉字节级表，并可能 OOM 中止整个 TUI。
const DIFF_LCS_MAX_CELLS: usize = 1_000_000;

// 每个分数至多为 min(旧行数, 新行数)。单元格预算今天把该最小值限制在 1,000；
// 未来的预算不能超出分数类型的表示范围。
const _: () = assert!(DIFF_LCS_MAX_CELLS <= (u16::MAX as usize) * (u16::MAX as usize));

/// 通过最长公共子序列匹配计算 `old` → `new` 的行级 diff，让未改变的行成为
/// 共享上下文，只有真正的变化被标成 `+`/`-`。纯函数；驱动 `(+A −D)` 摘要与
/// diff 单元格。内存有界：公共前缀/后缀不进入 LCS 表，变化中段超过
/// `DIFF_LCS_MAX_CELLS` 时退化为全删/全增。
#[must_use]
pub fn diff_lines(old: &str, new: &str) -> Diff {
    let a: Vec<&str> = if old.is_empty() {
        Vec::new()
    } else {
        old.lines().collect()
    };
    let b: Vec<&str> = if new.is_empty() {
        Vec::new()
    } else {
        new.lines().collect()
    };
    // 裁掉公共前缀和后缀——这些上下文永远不需要进表。
    let prefix = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let suffix = a[prefix..]
        .iter()
        .rev()
        .zip(b[prefix..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let mut lines: Vec<DiffLine> = a[..prefix]
        .iter()
        .map(|l| DiffLine::Context(l.to_string()))
        .collect();
    let am = &a[prefix..a.len() - suffix];
    let bm = &b[prefix..b.len() - suffix];
    let (mut added, mut removed) = (0usize, 0usize);
    if am.is_empty() || bm.is_empty() || am.len().saturating_mul(bm.len()) > DIFF_LCS_MAX_CELLS {
        // 没有可匹配项，或超出预算：渲染成普通的替换块。
        for l in am {
            lines.push(DiffLine::Remove(l.to_string()));
            removed += 1;
        }
        for l in bm {
            lines.push(DiffLine::Add(l.to_string()));
            added += 1;
        }
    } else {
        // 只对变化中段计算 LCS 长度。在单元格预算下两字节分数足够；一块
        // 扁平分配避免为每个旧行建一个堆块。边界零是隐含的，所以即使
        // 1×1M 的中段也仍在这 100 万单元格内，而不用再分配第二个百万。
        let (n, m) = (am.len(), bm.len());
        let mut lcs = vec![0u16; n * m];
        let score = |table: &[u16], i: usize, j: usize| {
            if i < n && j < m { table[i * m + j] } else { 0 }
        };
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                lcs[i * m + j] = if am[i] == bm[j] {
                    score(&lcs, i + 1, j + 1) + 1
                } else {
                    score(&lcs, i + 1, j).max(score(&lcs, i, j + 1))
                };
            }
        }
        // 沿表回溯，重建 diff。
        let (mut i, mut j) = (0usize, 0usize);
        while i < n && j < m {
            if am[i] == bm[j] {
                lines.push(DiffLine::Context(am[i].to_string()));
                i += 1;
                j += 1;
            } else if score(&lcs, i + 1, j) >= score(&lcs, i, j + 1) {
                lines.push(DiffLine::Remove(am[i].to_string()));
                removed += 1;
                i += 1;
            } else {
                lines.push(DiffLine::Add(bm[j].to_string()));
                added += 1;
                j += 1;
            }
        }
        while i < n {
            lines.push(DiffLine::Remove(am[i].to_string()));
            removed += 1;
            i += 1;
        }
        while j < m {
            lines.push(DiffLine::Add(bm[j].to_string()));
            added += 1;
            j += 1;
        }
    }
    lines.extend(
        a[a.len() - suffix..]
            .iter()
            .map(|l| DiffLine::Context(l.to_string())),
    );
    Diff {
        lines,
        added,
        removed,
    }
}

/// 一次 diff 的 `(+A −D)` 计数摘要字符串。
#[must_use]
pub fn diff_summary(added: usize, removed: usize) -> String {
    format!("(+{added} -{removed})")
}

/// 编号 diff 正文在每个变化段两侧显示多少行未变上下文（git 与 codex 的默认
/// 值）；上下文范围相接时，变化段会合并进同一个 hunk。
pub const DIFF_CONTEXT_LINES: usize = 3;

/// 渲染带行号的栅栏行——`(行号, 其余内容)` 对，`None` 行号表示 `⋮` hunk 间隔行
/// ——每个行号按显示范围内最宽的数字右对齐，最多显示 [`DIFF_MAX_LINES`] 行，
/// 超出时追加 `… N more lines`。这是 [`render_numbered_content`]
/// （`{n:>W} {text}`）与 [`render_numbered_diff`]（`{n:>W} {sign}{text}`）共用
/// 的正文格式：模型读回的内容**也是** TUI 重新着色成 codex 风格单元格的内容
/// （`ui::tool_lines`）。
fn render_gutter_rows(rows: &[(Option<usize>, String)]) -> String {
    let shown = &rows[..rows.len().min(DIFF_MAX_LINES)];
    let width = shown
        .iter()
        .filter_map(|(no, _)| *no)
        .max()
        .unwrap_or(1)
        .to_string()
        .len();
    let mut out = String::new();
    for (no, rest) in shown {
        match no {
            Some(n) => out.push_str(&format!("{n:>width$} {rest}\n")),
            None => out.push_str(&format!("{:>width$} {rest}\n", "")),
        }
    }
    let hidden = rows[shown.len()..]
        .iter()
        .filter(|(no, _)| no.is_some())
        .count();
    if hidden > 0 {
        out.push_str(&format!("… {hidden} more lines\n"));
    }
    if out.ends_with('\n') {
        out.pop();
    }
    out
}

/// 把全新文件的内容渲染为带行号的文本（`{n:>W} {text}`，Claude Code 的
/// `Write` 预览）——`Wrote …` 标题下的正文。与 diff 正文一样有行数上限；
/// 空内容渲染为空字符串。
#[must_use]
pub fn render_numbered_content(content: &str) -> String {
    let rows: Vec<(Option<usize>, String)> = content
        .lines()
        .enumerate()
        .map(|(i, line)| (Some(i + 1), line.to_string()))
        .collect();
    render_gutter_rows(&rows)
}

/// 把 diff 渲染为带编号的 hunks（codex 的 `diff_render` 正文）：只显示变化段
/// 以及两侧各 [`DIFF_CONTEXT_LINES`] 行上下文，相接的变化段合并，相距较远的
/// hunk 之间用 `⋮` 间隔行分开。每行是 `{n:>W} {sign}{text}`——符号为
/// `+`/`-`/空格——上下文与新增行按**新**文件编号，删除行按**旧**文件编号。
/// 这既是回给模型的 `output`，**也是**单元格显示的内容（TUI 会重新着色这些
/// 行——见 `ui.rs`）。
#[must_use]
pub fn render_numbered_diff(diff: &Diff) -> String {
    // 先给每行 diff 编号，并记住哪些是变化行。
    let mut numbered: Vec<(usize, char, &str, bool)> = Vec::with_capacity(diff.lines.len());
    let (mut old_no, mut new_no) = (1usize, 1usize);
    for line in &diff.lines {
        match line {
            DiffLine::Context(t) => {
                numbered.push((new_no, ' ', t, false));
                old_no += 1;
                new_no += 1;
            }
            DiffLine::Add(t) => {
                numbered.push((new_no, '+', t, true));
                new_no += 1;
            }
            DiffLine::Remove(t) => {
                numbered.push((old_no, '-', t, true));
                old_no += 1;
            }
        }
    }
    // Hunks：每个变化行的上下文范围，相接时合并。
    let mut hunks: Vec<(usize, usize)> = Vec::new();
    for (i, &(_, _, _, changed)) in numbered.iter().enumerate() {
        if !changed {
            continue;
        }
        let start = i.saturating_sub(DIFF_CONTEXT_LINES);
        let end = (i + DIFF_CONTEXT_LINES).min(numbered.len() - 1);
        match hunks.last_mut() {
            Some((_, last_end)) if start <= *last_end + 1 => *last_end = (*last_end).max(end),
            _ => hunks.push((start, end)),
        }
    }
    let mut rows: Vec<(Option<usize>, String)> = Vec::new();
    for (h, &(start, end)) in hunks.iter().enumerate() {
        if h > 0 {
            rows.push((None, "⋮".to_string()));
        }
        for &(no, sign, text, _) in &numbered[start..=end] {
            rows.push((Some(no), format!("{sign}{text}")));
        }
    }
    render_gutter_rows(&rows)
}

/// `write` 工具为全新内容生成的报告——Claude Code 的 `Wrote {N} lines to
/// {path}` 标题加编号内容（[`render_numbered_content`]）。`path` 是调用方
/// 选择的显示形式（执行器传入相对 cwd 的 [`crate::file::display_path`]）；
/// 标题同时充当面向模型的结果，也就是单元格显示的内容。离线 dummy 也共用它，
/// 使脚本化的 `Write` 单元格与实时版本逐字节一致
/// （`docs/architecture/dummy-backend.md`）。
#[must_use]
pub fn write_report(path: &str, content: &str) -> String {
    let lines = content.lines().count();
    let head = format!(
        "Wrote {lines} line{} to {path}",
        if lines == 1 { "" } else { "s" }
    );
    let body = render_numbered_content(content);
    if body.is_empty() {
        head
    } else {
        format!("{head}\n{body}")
    }
}

/// `write`/`edit` 为已有内容的变更生成的报告——`Updated {path} (+A -D)` 标题加
/// 编号 diff 块（[`render_numbered_diff`]），diff 为空时为
/// `No changes to {path}`。`path` 是调用方选择的显示形式（执行器传入相对 cwd 的
/// [`crate::file::display_path`]）。它是 [`write_report`] 的对应物，同样与离线
/// dummy 共用，以保证字节级一致。
#[must_use]
pub fn update_report(path: &str, old: &str, new: &str) -> String {
    let diff = diff_lines(old, new);
    if diff.added == 0 && diff.removed == 0 {
        return format!("No changes to {path}");
    }
    let summary = diff_summary(diff.added, diff.removed);
    format!("Updated {path} {summary}\n{}", render_numbered_diff(&diff))
}

/// 每个 `write`/`edit` 确认都以这句收尾。它是对**重放**上下文的陈述，不是
/// 客套：调用自己的参数会原样进入对话（`context::context_messages`），所以
/// 模型刚写的内容——或它替换的精确子串——下一轮仍在眼前，再读一遍只会把它们
/// 上传两次。
pub const FILE_STATE_NOTE: &str =
    "(file state is current in your context — no need to read it back)";

/// `write` 工具**面向模型**的结果——[`write_report`] 的一行对应物，带编号的
/// 正文留在单元格上。覆盖已有文件时说 *overwritten*，而不是借用 `edit` 的
/// “updated”：文件原本就存在，这是只有执行器知道的事实，预期创建文件的模型
/// 应该听到它。
#[must_use]
pub fn write_ack(path: &str, created: bool) -> String {
    let verb = if created { "created" } else { "overwritten" };
    format!("File {verb} successfully at: {path} {FILE_STATE_NOTE}")
}

/// `edit` 工具**面向模型**的结果——[`write_ack`] 在 [`update_report`] diff 块
/// 上的对应物。`replace_all` 改动的处数超过模型点名的那一处时，会在第二行
/// 说明：否则折叠后的结果会藏起 diff 中唯一参数没有包含的事实。
#[must_use]
pub fn edit_ack(path: &str, replacements: usize) -> String {
    let head = format!("The file {path} has been updated successfully. {FILE_STATE_NOTE}");
    if replacements > 1 {
        format!("{head}\n\nReplaced {replacements} occurrences.")
    } else {
        head
    }
}
