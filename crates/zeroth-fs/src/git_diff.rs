//! 只读 Git 审阅所需的数据词汇，以及纯函数式的 patch / status 解析。
//!
//! 这里不做任何 I/O：执行 `git` 的地方在 `zeroth-tools`，本文件只把它的输出
//! 翻译成渲染层能直接画的结构。

use std::path::PathBuf;

/// 文件落在哪一组比较里；部分暂存的文件会在两组各出现一次。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffSection {
    Unstaged,
    Staged,
    Untracked,
}

impl DiffSection {
    /// 审阅文件列表里显示的组名。
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Unstaged => "Unstaged",
            Self::Staged => "Staged",
            Self::Untracked => "Untracked",
        }
    }
}

/// 一行 patch 的视觉含义。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLineKind {
    Context,
    Addition,
    Deletion,
    Hunk,
    Header,
    Notice,
}

/// patch 里的一行；内容行去掉开头的标记字符。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub old_line: Option<usize>,
    pub new_line: Option<usize>,
    pub text: String,
}

/// 某次比较里的一个文件，含只有元数据或二进制的变更。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffFile {
    pub path: PathBuf,
    pub old_path: Option<PathBuf>,
    pub section: DiffSection,
    /// Git 的单字母状态：M、A、D、R、C、T、U 或 ?；`!` 表示一条提示。
    pub status: String,
    pub additions: usize,
    pub deletions: usize,
    pub lines: Vec<DiffLine>,
    pub truncated: bool,
}

/// 整个工作区变更的一次有界快照。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffSnapshot {
    pub root: PathBuf,
    pub branch: String,
    pub files: Vec<DiffFile>,
}

/// 当前 hunk 的计数器：两侧各自还剩多少行没消费。
#[derive(Debug, Clone, Copy)]
struct Hunk {
    old: usize,
    new: usize,
    old_left: usize,
    new_left: usize,
}

/// 解析一段 unified patch，保留全部元数据行。
#[must_use]
pub fn parse_patch(patch: &str) -> Vec<DiffLine> {
    let mut hunk: Option<Hunk> = None;
    patch
        .split_terminator('\n')
        .map(|text| {
            let mut line = DiffLine {
                kind: DiffLineKind::Header,
                old_line: None,
                new_line: None,
                text: text.to_owned(),
            };
            if text.starts_with("@@ ") {
                line.kind = DiffLineKind::Hunk;
                hunk = read_hunk(text);
                return line;
            }
            if is_notice(text) {
                line.kind = DiffLineKind::Notice;
                return line;
            }
            let Some(current) = hunk.as_mut() else {
                return line;
            };
            let marker = text.bytes().next();
            let counts_old = matches!(marker, Some(b' ' | b'-')) && current.old_left > 0;
            let counts_new = matches!(marker, Some(b' ' | b'+')) && current.new_left > 0;
            if !counts_old && !counts_new {
                // hunk 的行数已经用完：这一行属于下一个块或补丁尾部。
                hunk = None;
                return line;
            }
            line.kind = match marker {
                Some(b'+') => DiffLineKind::Addition,
                Some(b'-') => DiffLineKind::Deletion,
                _ => DiffLineKind::Context,
            };
            line.text = text[1..].to_owned();
            if counts_old {
                line.old_line = Some(current.old);
                current.old = current.old.saturating_add(1);
                current.old_left -= 1;
            }
            if counts_new {
                line.new_line = Some(current.new);
                current.new = current.new.saturating_add(1);
                current.new_left -= 1;
            }
            line
        })
        .collect()
}

/// 不属于 hunk 正文的提示行：没有换行符的尾行、二进制文件、未合并路径。
fn is_notice(text: &str) -> bool {
    text.starts_with("\\ No newline")
        || text.starts_with("Binary files ")
        || text == "GIT binary patch"
        || text.starts_with("* Unmerged path ")
}

/// 读 `@@ -a,b +c,d @@` 头；格式不对时整段内容都按普通行处理。
fn read_hunk(text: &str) -> Option<Hunk> {
    let mut words = text.split_whitespace();
    if words.next()? != "@@" {
        return None;
    }
    let (old, old_left) = side(words.next()?, '-')?;
    let (new, new_left) = side(words.next()?, '+')?;
    (words.next()? == "@@").then_some(Hunk {
        old,
        new,
        old_left,
        new_left,
    })
}

/// 一侧的 `起点[,行数]`；省略行数即 1。
fn side(text: &str, prefix: char) -> Option<(usize, usize)> {
    let body = text.strip_prefix(prefix)?;
    let (start, count) = body.split_once(',').unwrap_or((body, "1"));
    Some((start.parse().ok()?, count.parse().ok()?))
}

/// 解析完整的 NUL 分隔 porcelain-v1 记录；末尾没写完的那条丢弃，好让
/// 截断采集也能用。
#[must_use]
pub fn parse_status(status: &[u8]) -> Vec<DiffFile> {
    // 只处理以 NUL 收尾的完整记录。
    let complete = match status.iter().rposition(|byte| *byte == 0) {
        Some(end) => &status[..=end],
        None => return Vec::new(),
    };
    let records: Vec<&[u8]> = complete.split(|byte| *byte == 0).collect();
    let mut files = Vec::new();
    let mut at = 0;
    while at < records.len() {
        let record = records[at];
        at += 1;
        if record.len() < 4 || record[2] != b' ' {
            continue;
        }
        let (x, y) = (record[0], record[1]);
        // 重命名/复制多带一条原路径记录。
        let old_path = if matches!(x, b'R' | b'C') || matches!(y, b'R' | b'C') {
            let next = records.get(at).copied().unwrap_or_default();
            at += 1;
            if next.is_empty() {
                break;
            }
            Some(as_path(next))
        } else {
            None
        };
        let path = as_path(&record[3..]);
        let mut emit = |section, status: u8| {
            files.push(DiffFile {
                path: path.clone(),
                old_path: old_path.clone(),
                section,
                status: char::from(status).to_string(),
                additions: 0,
                deletions: 0,
                lines: Vec::new(),
                truncated: false,
            });
        };
        if x == b'?' && y == b'?' {
            emit(DiffSection::Untracked, b'?');
        } else if x == b'U' || y == b'U' || (x, y) == (b'A', b'A') || (x, y) == (b'D', b'D') {
            emit(DiffSection::Unstaged, b'U');
        } else {
            if is_change(x) {
                emit(DiffSection::Staged, x);
            }
            if is_change(y) {
                emit(DiffSection::Unstaged, y);
            }
        }
    }
    files
}

/// 会被列出的普通改动标记。
fn is_change(marker: u8) -> bool {
    matches!(marker, b'M' | b'A' | b'D' | b'R' | b'C' | b'T')
}

fn as_path(bytes: &[u8]) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        std::ffi::OsStr::from_bytes(bytes).into()
    }
    #[cfg(not(unix))]
    {
        String::from_utf8_lossy(bytes).into_owned().into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_side_is_numbered_and_metadata_kept() {
        let lines = parse_patch(
            "diff --git a/a b/a\nold mode 100644\nnew mode 100755\n--- a/a\n+++ b/a\n@@ -4,3 +4,3 @@ context\n keep\n-old\n+new\n last\n\\ No newline at end of file\n",
        );
        assert_eq!(lines.len(), 11);
        assert_eq!(lines[1].kind, DiffLineKind::Header);
        assert_eq!(lines[5].kind, DiffLineKind::Hunk);
        assert_eq!(
            lines[6],
            DiffLine {
                kind: DiffLineKind::Context,
                old_line: Some(4),
                new_line: Some(4),
                text: "keep".into()
            }
        );
        assert_eq!(
            lines[7],
            DiffLine {
                kind: DiffLineKind::Deletion,
                old_line: Some(5),
                new_line: None,
                text: "old".into()
            }
        );
        assert_eq!(
            lines[8],
            DiffLine {
                kind: DiffLineKind::Addition,
                old_line: None,
                new_line: Some(5),
                text: "new".into()
            }
        );
        assert_eq!((lines[9].old_line, lines[9].new_line), (Some(6), Some(6)));
        assert_eq!(lines[10].kind, DiffLineKind::Notice);
    }

    #[test]
    fn hunk_counters_reset_and_content_may_resemble_headers() {
        let lines =
            parse_patch("@@ -0,0 +1,2 @@\n+++content\n+\n@@ -8 +10 @@\n---content\n+replacement\n");
        assert_eq!(lines[1].kind, DiffLineKind::Addition);
        assert_eq!(lines[1].text, "++content");
        assert_eq!(lines[2].new_line, Some(2));
        assert_eq!(lines[4].kind, DiffLineKind::Deletion);
        assert_eq!(lines[4].old_line, Some(8));
        assert_eq!(lines[5].new_line, Some(10));
    }

    #[test]
    fn binary_and_broken_hunks_get_no_line_numbers() {
        let lines = parse_patch("Binary files a/a and b/a differ\n@@ -oops +1 @@\n+unparsed\n");
        assert_eq!(lines[0].kind, DiffLineKind::Notice);
        assert!(
            lines
                .iter()
                .all(|line| line.old_line.is_none() && line.new_line.is_none())
        );
    }

    #[test]
    fn status_splits_staged_unstaged_and_odd_paths() {
        let files = parse_status(
            b"MM space\nname\0?? :(glob)*.rs\0R  new\0old\0 U conflict\0UU both\0!! ignored\0",
        );
        assert_eq!(files.len(), 6);
        assert_eq!(files[0].path, PathBuf::from("space\nname"));
        assert_eq!(files[0].section, DiffSection::Staged);
        assert_eq!(files[1].section, DiffSection::Unstaged);
        assert_eq!(files[2].section, DiffSection::Untracked);
        assert_eq!(files[2].path, PathBuf::from(":(glob)*.rs"));
        assert_eq!(files[3].old_path, Some(PathBuf::from("old")));
        assert_eq!(files[3].status, "R");
        assert_eq!(files[4].status, "U");
        assert_eq!(files[5].status, "U");
    }

    #[test]
    fn status_skips_incomplete_paths_and_rename_pairs() {
        assert!(parse_status(b" M missing terminator").is_empty());
        assert!(parse_status(b"R  new\0old").is_empty());
        assert!(parse_status(b"?? \0").is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn status_keeps_non_utf8_filename_bytes() {
        use std::os::unix::ffi::OsStrExt;
        let files = parse_status(b" M \xff.rs\0");
        assert_eq!(files[0].path.as_os_str().as_bytes(), b"\xff.rs");
    }
}
