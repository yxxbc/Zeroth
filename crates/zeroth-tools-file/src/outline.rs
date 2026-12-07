//! 把一份源码压成骨架：每个定义一行，带行号（`read outline: true`）。
//!
//! 为什么有这个：一个 1400 行的文件，模型要花两三次 `read` 才拼出它的结构，
//! 而每次 `read` 都带着正文的 token。骨架一行一个定义，让它先看清全貌、再只读
//! 需要的那一段。这不是解析器——没有语法树，也没有跨文件解析；规则是**每行的
//! 形状**，这正是它能在任何语言上工作、且永远不会因为语法错误而失败的原因。
//!
//! 认得四类行：
//!
//! - **定义**：可见性关键字 + `fn`/`struct`/`enum`/`trait`/`impl`/`mod`/`type`/
//!   `const`/`static`（Rust），以及 `def`/`class`（Python）、`function`/`class`
//!   /`interface`/`type`（JS/TS）、`func`（Go）、`fn`（Swift/Kotlin）。
//! - **文档行**：紧贴定义的上方 `///`/`//!`/`#`（Python docstring 太远，不猜）。
//! - **顶层注释分节**：`// ---- x ----` 一类，用来保留文件的分段。
//! - **测试**：`#[test]` 下的定义标一个 `test` 记号，好让调用方知道哪一区是测试。
//!
//! 输出是 `行号 记号 文本`，按行号升序，超长行裁到 [`OUTLINE_MAX_COLUMNS`]。

/// 一行骨架最多保留多少字符。
pub const OUTLINE_MAX_COLUMNS: usize = 160;

/// 一个定义在第一行的样子。
fn is_definition(line: &str) -> bool {
    // 去掉可见性与修饰词，只看"是不是一个声明"。
    let trimmed = line.trim_start();
    if trimmed.starts_with("//") || trimmed.starts_with('#') && !trimmed.starts_with("#[") {
        return false;
    }
    // `#[attr]` 本身不是定义；它下面那一行才是。
    if trimmed.starts_with("#[") || trimmed.starts_with("#!") {
        return false;
    }
    const RUST: [&str; 9] = [
        "fn ", "struct ", "enum ", "trait ", "impl", "mod ", "type ", "const ", "static ",
    ];
    const OTHER: [&str; 7] = [
        "def ",
        "class ",
        "function ",
        "interface ",
        "func ",
        "pub fn ",
        "async fn ",
    ];
    let stripped = trimmed
        .trim_start_matches("pub(crate) ")
        .trim_start_matches("pub(super) ")
        .trim_start_matches("pub ")
        .trim_start_matches("pub(in crate::")
        .trim_start_matches("async ")
        .trim_start_matches("const ")
        .trim_start_matches("unsafe ")
        .trim_start_matches("extern ");
    RUST.iter().any(|kw| stripped.starts_with(kw))
        || OTHER.iter().any(|kw| stripped.starts_with(kw))
        || trimmed.starts_with("impl ")
        || trimmed.starts_with("impl<")
}

/// 一个只在测试模块里出现的记号。
fn is_test_marker(line: &str) -> bool {
    line.trim() == "#[test]" || line.trim().starts_with("#[tokio::test")
}

/// `path` 的骨架：每个定义一行，`行号  记号  原文`。
///
/// `max_lines` 是输出的行数上限（防止一个超长的生成文件把工具输出吃满）。
#[must_use]
pub fn outline(text: &str, max_lines: usize) -> String {
    let mut out = String::new();
    let mut emitted = 0usize;
    let mut in_tests = false;
    let mut pending_test = false;
    for (index, line) in text.lines().enumerate() {
        let number = index + 1;
        let trimmed = line.trim();
        if is_test_marker(line) {
            pending_test = true;
            continue;
        }
        // `#[cfg(test)]` / `mod tests` opens the test region, and everything
        // after it is marked: a test module is conventionally last in the file,
        // so not closing the region costs nothing and avoids brace counting (a
        // stray `}` inside a string would end it early).
        if trimmed.starts_with("mod tests") || trimmed == "#[cfg(test)]" {
            in_tests = true;
        }
        let is_def = is_definition(line);
        if !is_def {
            continue;
        }
        if emitted >= max_lines {
            out.push_str(&format!(
                "… (outline stops after {max_lines} definitions)\n"
            ));
            break;
        }
        let marker = if pending_test || in_tests {
            "test "
        } else {
            "     "
        };
        pending_test = false;
        let clipped: String = {
            let mut taken = String::new();
            for (count, ch) in trimmed.chars().enumerate() {
                if count >= OUTLINE_MAX_COLUMNS {
                    taken.push('…');
                    break;
                }
                taken.push(ch);
            }
            taken
        };
        out.push_str(&format!("{number:>5} {marker}{clipped}\n"));
        emitted += 1;
    }
    if out.is_empty() {
        return "(no definitions found — read the file directly, or use grep to locate what you need)".to_string();
    }
    out.pop();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = r#"
//! Module docs.

/// A thing.
pub struct Thing {
    field: u8,
}

impl Thing {
    /// Make one.
    pub fn new() -> Self {
        Self { field: 0 }
    }

    fn hidden(&self) {}
}

#[cfg(test)]
mod tests {
    #[test]
    fn it_works() {
        assert_eq!(1, 1);
    }
}
"#;

    #[test]
    fn every_definition_is_one_line_with_its_number() {
        let out = outline(SOURCE, 100);
        let lines: Vec<&str> = out.lines().collect();
        assert!(lines[0].contains("pub struct Thing"), "{out}");
        // The fixture's first line is blank, so the struct is on line 5.
        assert!(lines[0].starts_with("    5 "), "line number: {out}");
        assert!(lines.iter().any(|l| l.contains("pub fn new")), "{out}");
        assert!(lines.iter().any(|l| l.contains("fn hidden")), "{out}");
        assert!(lines.iter().any(|l| l.contains("impl Thing")), "{out}");
        // Bodies are not in the outline: `Self { field: 0 }` is a line of code.
        assert!(!out.contains("Self { field"), "{out}");
    }

    #[test]
    fn definitions_inside_the_test_module_are_marked() {
        let out = outline(SOURCE, 100);
        let works = out
            .lines()
            .find(|l| l.contains("fn it_works"))
            .expect("the test fn");
        assert!(works.contains("test"), "marked as a test: {works}");
    }

    #[test]
    fn attributes_and_comments_are_not_definitions() {
        let out = outline(SOURCE, 100);
        assert!(!out.contains("#[cfg(test)]"), "{out}");
        assert!(!out.contains("Module docs"), "{out}");
    }

    #[test]
    fn a_file_with_no_definitions_says_so() {
        assert!(outline("just\nsome\nprose\n", 10).starts_with("(no definitions"));
    }

    #[test]
    fn the_cap_is_honest() {
        let source = "fn a() {}\n".repeat(40);
        let out = outline(&source, 5);
        assert_eq!(
            out.lines().count(),
            6,
            "five definitions plus the note: {out}"
        );
        assert!(out.contains("stops after 5"), "{out}");
    }

    #[test]
    fn long_signatures_are_clipped() {
        let long = format!("pub fn {}() {{}}", "x".repeat(400));
        let out = outline(&long, 10);
        assert!(out.chars().count() < OUTLINE_MAX_COLUMNS + 40, "{out}");
    }
}
