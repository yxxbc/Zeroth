//! 精确编辑引擎：`old_string`→`new_string` 的唯一匹配替换，以及宽松匹配回退。

/// 一次 [`apply_edit`] 的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditResult {
    /// 修改后的完整文件内容。
    pub new_content: String,
    /// 替换了多少处。
    pub replacements: usize,
}

/// 批量编辑中的单条替换操作。
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct EditOp {
    /// 要替换的原始精确文本。
    pub old_string: String,
    /// 替换后的新文本。
    pub new_string: String,
    /// 是否替换全部匹配项，默认 `false`。
    #[serde(default, deserialize_with = "crate::args::lenient::flag")]
    pub replace_all: bool,
}

/// 按顺序对 `content` 原子应用多条编辑：全部通过校验才返回新内容，任一失败即
/// 中止且不产生部分结果。
///
/// # 错误
/// 切片为空时返回 [`EditError::EmptyOldString`]，任一单条失败时透传对应的
/// [`EditError`]。
pub fn apply_edits(content: &str, ops: &[EditOp]) -> Result<EditResult, EditError> {
    if ops.is_empty() {
        return Err(EditError::EmptyOldString);
    }
    let mut current = content.to_string();
    let mut total = 0;
    for op in ops {
        let res = apply_edit(&current, &op.old_string, &op.new_string, op.replace_all)?;
        current = res.new_content;
        total += res.replacements;
    }
    Ok(EditResult {
        new_content: current,
        replacements: total,
    })
}

/// [`apply_edit`] 失败的原因——每种都通过 [`std::fmt::Display`] 给出面向模型的
/// 消息，让工具结果解释失败。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditError {
    /// `old_string` 为空（没有可查找的内容）。
    EmptyOldString,
    /// `old_string` == `new_string`——这次编辑没有变化。
    NoChange,
    /// 文件中找不到 `old_string`。
    NotFound,
    /// `old_string` 出现了 `count` 次，但没有设置 `replace_all`。
    NotUnique(usize),
}

impl std::fmt::Display for EditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyOldString => write!(f, "old_string must not be empty"),
            Self::NoChange => write!(
                f,
                "old_string and new_string are identical — no change to make"
            ),
            Self::NotFound => write!(
                f,
                "old_string was not found in the file — read the file and copy the exact text (including whitespace)"
            ),
            Self::NotUnique(count) => write!(
                f,
                "old_string appears {count} times — add surrounding context to make it unique, or set replace_all to true"
            ),
        }
    }
}

/// 对 `content` 应用精确子串编辑：把 `old` 替换为 `new`，除非 `replace_all`，
/// 否则要求唯一匹配。`edit` 工具的纯核心。
///
/// # 错误
/// `old` 为空、等于 `new`、不存在或不唯一时返回 [`EditError`]。
pub fn apply_edit(
    content: &str,
    old: &str,
    new: &str,
    replace_all: bool,
) -> Result<EditResult, EditError> {
    if old.is_empty() {
        return Err(EditError::EmptyOldString);
    }
    if old == new {
        return Err(EditError::NoChange);
    }
    let mut old = std::borrow::Cow::Borrowed(old);
    let mut new = std::borrow::Cow::Borrowed(new);
    let mut count = content.matches(old.as_ref()).count();
    // `read` 工具展示 CRLF 文件时会去掉 \r（str::lines），所以忠实复制的多行
    // old_string 会以 \n 连接，永远无法跨行匹配原始文件。精确匹配在 CRLF 文件上
    // 失败时，把两个字符串都规范化为 \r\n 再试一次——否则文档里“先读后编辑”
    // 的工作流会确定性地失败。
    if count == 0 && content.contains("\r\n") && old.contains('\n') && !old.contains('\r') {
        let old_crlf = old.replace('\n', "\r\n");
        let crlf_count = content.matches(&old_crlf).count();
        if crlf_count > 0 {
            old = std::borrow::Cow::Owned(old_crlf);
            if !new.contains('\r') {
                new = std::borrow::Cow::Owned(new.replace('\n', "\r\n"));
            }
            count = crlf_count;
        }
    }
    let (old, new) = (old.as_ref(), new.as_ref());
    match count {
        0 => apply_edit_relaxed(content, old, new, replace_all),
        n if n > 1 && !replace_all => Err(EditError::NotUnique(n)),
        _ => {
            let (new_content, replacements) = if replace_all {
                (content.replace(old, new), count)
            } else {
                (content.replacen(old, new, 1), 1)
            };
            Ok(EditResult {
                new_content,
                replacements,
            })
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditMatchLevel {
    Loose,
    Indent,
}

struct EditView {
    text: String,
    spans: Vec<(usize, usize)>,
}

impl EditView {
    fn of(text: &str, level: EditMatchLevel) -> Self {
        let mut view = Self {
            text: String::with_capacity(text.len()),
            spans: Vec::with_capacity(text.len()),
        };
        let mut blanks: Vec<(char, (usize, usize))> = Vec::new();
        let mut chars = text.char_indices().peekable();
        while let Some((at, c)) = chars.next() {
            let mut end = at + c.len_utf8();
            if c == '\r' && chars.peek().is_some_and(|(_, next)| *next == '\n') {
                if let Some((next, _)) = chars.next() {
                    end = next + 1;
                }
                blanks.clear();
                view.push('\n', (at, end));
                continue;
            }
            if c == '\n' {
                blanks.clear();
                view.push('\n', (at, end));
                continue;
            }
            let folded = fold_edit_char(c);
            if folded == ' ' || folded == '\t' {
                let fresh = view.text.is_empty() || view.text.ends_with('\n');
                if !(level == EditMatchLevel::Indent && fresh) {
                    blanks.push((folded, (at, end)));
                }
                continue;
            }
            for (blank, span) in blanks.drain(..) {
                view.push(blank, span);
            }
            view.push(folded, (at, end));
        }
        view
    }

    fn push(&mut self, c: char, span: (usize, usize)) {
        self.text.push(c);
        for _ in 0..c.len_utf8() {
            self.spans.push(span);
        }
    }

    fn starts(&self, needle: &str) -> Vec<usize> {
        let mut starts = Vec::new();
        let mut from = 0;
        while let Some(found) = self.text[from..].find(needle) {
            let at = from + found;
            starts.push(at);
            let step = self.text[at..].chars().next().map_or(1, char::len_utf8);
            from = at + step;
        }
        starts
    }

    fn original(&self, range: std::ops::Range<usize>) -> std::ops::Range<usize> {
        self.spans[range.start].0..self.spans[range.end - 1].1
    }
}

fn fold_edit_char(c: char) -> char {
    match c {
        '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' | '\u{2032}' => '\'',
        '\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{201F}' | '\u{2033}' => '"',
        '\u{2010}'..='\u{2015}' | '\u{2212}' => '-',
        '\u{00A0}' | '\u{2000}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}' => ' ',
        other => other,
    }
}

fn apply_edit_relaxed(
    content: &str,
    old: &str,
    new: &str,
    replace_all: bool,
) -> Result<EditResult, EditError> {
    let new_normalized = if content.contains("\r\n") && !new.contains('\r') {
        std::borrow::Cow::Owned(new.replace('\n', "\r\n"))
    } else {
        std::borrow::Cow::Borrowed(new)
    };
    let needle = EditView::of(old, EditMatchLevel::Loose).text;
    if !needle.trim().is_empty() {
        let view = EditView::of(content, EditMatchLevel::Loose);
        let starts = if replace_all {
            view.text
                .match_indices(needle.as_str())
                .map(|(at, _)| at)
                .collect()
        } else {
            view.starts(&needle)
        };
        match starts.len() {
            0 => {}
            1 => {
                let range = view.original(starts[0]..starts[0] + needle.len());
                return Ok(replace_ranges(content, &[range], new_normalized.as_ref()));
            }
            _ if replace_all => {
                let ranges: Vec<_> = starts
                    .iter()
                    .map(|at| view.original(*at..*at + needle.len()))
                    .collect();
                return Ok(replace_ranges(content, &ranges, new_normalized.as_ref()));
            }
            count => return Err(EditError::NotUnique(count)),
        }
    }

    if !replace_all
        && old
            .lines()
            .next()
            .is_some_and(|first| !first.trim().is_empty())
    {
        let needle = EditView::of(old, EditMatchLevel::Indent).text;
        if !needle.trim().is_empty() {
            let view = EditView::of(content, EditMatchLevel::Indent);
            let starts: Vec<usize> = view
                .starts(&needle)
                .into_iter()
                .filter(|at| *at == 0 || view.text.as_bytes()[at - 1] == b'\n')
                .collect();
            if let [at] = starts.as_slice() {
                let range = view.original(*at..*at + needle.len());
                let line = content[..range.start].rfind('\n').map_or(0, |pos| pos + 1);
                let indent = &content[line..range.start];
                let matched = &content[range.clone()];
                let reindented = reindent_edit(new_normalized.as_ref(), old, matched, indent);
                return Ok(replace_ranges(content, &[range], &reindented));
            }
        }
    }

    Err(EditError::NotFound)
}

fn replace_ranges(
    content: &str,
    ranges: &[std::ops::Range<usize>],
    replacement: &str,
) -> EditResult {
    let mut out = String::with_capacity(content.len());
    let mut cursor = 0;
    for range in ranges {
        out.push_str(&content[cursor..range.start]);
        out.push_str(replacement);
        cursor = range.end;
    }
    out.push_str(&content[cursor..]);
    EditResult {
        new_content: out,
        replacements: ranges.len(),
    }
}

fn lead_ws(line: &str) -> &str {
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

fn indent_unit<'a>(lines: impl Iterator<Item = &'a str>, base: &str) -> Option<&'a str> {
    lines
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| lead_ws(line).strip_prefix(base))
        .filter(|deeper| !deeper.is_empty())
        .min_by_key(|deeper| deeper.len())
}

fn reindent_edit(new: &str, old: &str, matched: &str, indent: &str) -> String {
    let theirs = lead_ws(old.lines().next().unwrap_or(""));
    let unit_theirs = indent_unit(old.lines().skip(1), theirs);
    let unit_file = indent_unit(matched.lines().skip(1), indent);
    let mut out = String::with_capacity(new.len());
    for (i, line) in new.split_inclusive('\n').enumerate() {
        if line.trim().is_empty() {
            out.push_str(line);
            continue;
        }
        let leading = lead_ws(line);
        let deeper = leading.strip_prefix(theirs).unwrap_or(leading);
        let levels = match (unit_theirs, unit_file) {
            (Some(theirs_u), Some(file_u))
                if deeper.len().is_multiple_of(theirs_u.len())
                    && deeper == theirs_u.repeat(deeper.len() / theirs_u.len()) =>
            {
                file_u.repeat(deeper.len() / theirs_u.len())
            }
            _ => deeper.to_string(),
        };
        if i > 0 {
            out.push_str(indent);
            out.push_str(&levels);
        }
        out.push_str(&line[leading.len()..]);
    }
    out
}
