//! `---` 包裹的 YAML 头解析，供两处共用：`SKILL.md`（`docs/tools/skills.md`）
//! 与 agent 定义（`docs/agents/subagents.md`）。两者都是“一小段标量 + markdown
//! 正文”，并且都必须能读别人家的文件——遇到我们不建模的键，不能因此拒收。
//!
//! 刻意只做一小块 YAML：普通标量、引号标量、块标量（`|`/`>`），外加 YAML 的
//! 缩进续行——长的 `description:` 实际就是这么写的。嵌套 map 与序列会退化成
//! 一个字符串挂在键上；无所谓，带这种值的键本来都会被忽略。

use std::collections::BTreeSet;
use std::path::PathBuf;

/// 读不出、解析不了或校验不过的文件——一个 `SKILL.md`
/// （`skills::SkillError`）或一个 agent 定义（`subagents::AgentFileError`）。
/// 收集而不抛出：一个坏文件不该让整个会话丢掉其余的东西。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileError {
    pub path: PathBuf,
    pub message: String,
}

/// 从 `current` 里挑出 `reported` 还没报过的那些——每轮重扫的提示过滤。
///
/// 一个突然解析不了的文件必须发声：否则“模型不理我的技能”和“我把
/// frontmatter 写错了”会像两件不相关的事。但扫描每轮都跑，坏文件会一直坏，
/// 只靠启动时的提示形状，回合结束后同一行红字会一直挂在屏幕上。
///
/// 以**路径**为键，调用方每次重扫都用新错误集重置自己的集合：文件修好就被
/// 忘掉，再写坏就再报一次。
#[must_use]
pub fn unreported(reported: &BTreeSet<PathBuf>, current: &[FileError]) -> Vec<FileError> {
    current
        .iter()
        .filter(|error| !reported.contains(&error.path))
        .cloned()
        .collect()
}

/// 从 `contents` 开头切出 `---` 包裹的头块，返回 (头, 正文)。没开或没闭合时
/// 返回 `None`——那算不算错由调用方决定。
#[must_use]
pub fn split(contents: &str) -> Option<(String, String)> {
    // 开头的 BOM 不能把围栏挡住。
    let mut lines = contents.trim_start_matches('\u{feff}').lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    let mut head: Vec<&str> = Vec::new();
    let mut body: Vec<&str> = Vec::new();
    let mut open = true;
    for line in lines {
        if open && line.trim() == "---" {
            open = false;
        } else if open {
            head.push(line);
        } else {
            body.push(line);
        }
    }
    if open || head.is_empty() {
        return None;
    }
    Some((head.join("\n"), body.join("\n")))
}

/// 头块里的顶层 `key: value` 标量，按出现顺序。注释行（`#`）与空行跳过，
/// 于是文件可以在原位给自己的可选键写说明——仓库预置的 agent 文件就是这么做
/// 的。
#[must_use]
pub fn scalars(frontmatter: &str) -> Vec<(String, String)> {
    let lines: Vec<&str> = frontmatter.lines().collect();
    let mut fields = Vec::new();
    let mut at = 0;
    while at < lines.len() {
        let line = lines[at];
        at += 1;
        if line.trim().is_empty()
            || line.starts_with([' ', '\t'])
            || line.trim_start().starts_with('#')
        {
            continue;
        }
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() {
            continue;
        }
        // 收下这个键的续行：后续所有缩进行，块内的空行也算。
        let from = at;
        while at < lines.len()
            && (lines[at].starts_with([' ', '\t']) || lines[at].trim().is_empty())
        {
            at += 1;
        }
        fields.push((key.to_string(), value_of(rest.trim(), &lines[from..at])));
    }
    fields
}

/// [`scalars`] 结果里 `key` 的值；空值当作缺席——`description:` 后面什么都没有
/// 就是“没有描述”，不是“空描述”。
#[must_use]
pub fn field<'a>(fields: &'a [(String, String)], key: &str) -> Option<&'a str> {
    fields
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.as_str())
        .filter(|value| !value.is_empty())
}

/// 一个键的值：本行标量加上续行，按块的写法折叠或保留换行。
fn value_of(inline: &str, continuation: &[&str]) -> String {
    let keep_lines = inline.starts_with('|');
    if keep_lines || inline.starts_with('>') {
        let parts: Vec<&str> = continuation
            .iter()
            .map(|line| line.trim())
            .filter(|line| !keep_lines || !line.is_empty())
            .collect();
        return if keep_lines {
            parts.join("\n")
        } else {
            fold(&parts)
        };
    }
    let head = unquote(inline);
    if continuation.is_empty() {
        return head;
    }
    let mut parts: Vec<&str> = Vec::with_capacity(continuation.len() + 1);
    if !head.is_empty() {
        parts.push(&head);
    }
    parts.extend(
        continuation
            .iter()
            .map(|line| line.trim())
            .filter(|line| !line.is_empty()),
    );
    unquote(&fold(&parts))
}

/// 用单个空格连接，并把连续空白压成一个——YAML 的折叠标量风格。
fn fold(parts: &[&str]) -> String {
    parts
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// 去掉一对成对的引号；单引号内的 `''` 还原成一个 `'`。`Deploy: to ECS`
/// 这种正文原样保留。
fn unquote(value: &str) -> String {
    let value = value.trim();
    let bytes = value.as_bytes();
    let Some((&first, &last)) = bytes.first().zip(bytes.last()) else {
        return value.to_string();
    };
    if bytes.len() < 2 || first != last || (first != b'\'' && first != b'"') {
        return value.to_string();
    }
    let inner = &value[1..value.len() - 1];
    if first == b'\'' {
        inner.replace("''", "'")
    } else {
        inner.to_string()
    }
}

/// 把 `value` 截到 `max` 个字符；被截时最后一个字符换成 `…`——列表预算用的
/// 裁剪，跟解析放在一起是因为同一批调用方两样都要。
#[must_use]
pub fn truncate_chars(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        return value.to_string();
    }
    if max == 0 {
        return String::new();
    }
    let mut out: String = value.chars().take(max - 1).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_and_body_are_split_apart() {
        let (head, body) = split("---\nname: x\n---\n# Title\n\ntext\n").expect("有头块");
        assert_eq!(head, "name: x");
        assert_eq!(body, "# Title\n\ntext");
    }

    #[test]
    fn a_missing_or_unclosed_block_is_none() {
        assert!(split("name: x\nbody").is_none());
        assert!(split("---\nname: x\nbody").is_none());
        assert!(split("---\n---\nbody").is_none(), "空头块同样算没有");
    }

    #[test]
    fn a_leading_bom_does_not_hide_the_fence() {
        assert!(split("\u{feff}---\nname: x\n---\nbody").is_some());
    }

    #[test]
    fn scalars_keep_order_and_skip_comments_and_blanks() {
        let fields = scalars("name: x\n\n# a comment: not a field\nmodel: inherit");
        assert_eq!(
            fields,
            vec![
                ("name".to_string(), "x".to_string()),
                ("model".to_string(), "inherit".to_string()),
            ]
        );
    }

    #[test]
    fn an_indented_continuation_folds_into_one_line() {
        let fields = scalars("description: first\n  second\n  third\nname: x");
        assert_eq!(field(&fields, "description"), Some("first second third"));
        assert_eq!(field(&fields, "name"), Some("x"));
    }

    #[test]
    fn both_block_styles_read_correctly() {
        let literal = scalars("body: |\n  one\n  two");
        assert_eq!(field(&literal, "body"), Some("one\ntwo"));
        let folded = scalars("body: >\n  one\n  two");
        assert_eq!(field(&folded, "body"), Some("one two"));
    }

    #[test]
    fn quotes_are_stripped_and_prose_keeps_its_colons() {
        let fields = scalars("a: 'it''s'\nb: \"quoted\"\nc: Deploy: to ECS");
        assert_eq!(field(&fields, "a"), Some("it's"));
        assert_eq!(field(&fields, "b"), Some("quoted"));
        assert_eq!(field(&fields, "c"), Some("Deploy: to ECS"));
    }

    #[test]
    fn an_empty_value_reads_as_absent() {
        let fields = scalars("description:\nname: x");
        assert_eq!(field(&fields, "description"), None);
        assert_eq!(field(&fields, "missing"), None);
    }

    #[test]
    fn unreported_drops_paths_already_raised() {
        let errors = vec![
            FileError {
                path: "a.md".into(),
                message: "bad".into(),
            },
            FileError {
                path: "b.md".into(),
                message: "worse".into(),
            },
        ];
        let reported = BTreeSet::from(["a.md".into()]);
        let fresh = unreported(&reported, &errors);
        assert_eq!(fresh.len(), 1);
        assert_eq!(fresh[0].path, PathBuf::from("b.md"));
    }

    #[test]
    fn truncation_marks_the_cut_and_leaves_short_values() {
        assert_eq!(truncate_chars("hello", 10), "hello");
        assert_eq!(truncate_chars("hello", 3), "he…");
        assert_eq!(truncate_chars("hello", 0), "");
    }
}
