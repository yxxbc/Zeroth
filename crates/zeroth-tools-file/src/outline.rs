//! 把一份源码压成骨架：每个定义一行，带行号（`read outline: true`）。
//!
//! 为什么有这个：一个 1400 行的文件，模型要花两三次 `read` 才拼出它的结构，
//! 而每次 `read` 都带着正文的 token。骨架一行一个定义，让它先看清全貌、再只读
//! 需要的那一段。这不是解析器——没有语法树，也没有跨文件解析；规则是**每行的
//! 形状**，这正是它能在任何语言上工作、且永远不会因为语法错误而失败的原因。
//!
//! 输出三类行：
//!
//! - **定义**：剥离可见性与修饰词之后，以 `fn`/`struct`/`enum`/`trait`/`impl`/
//!   `mod`（Rust）、`def`/`class`（Python）、`function`/`class`/`interface`
//!   （JS/TS）、`func`（Go）等开头的行；`const`/`static`/`type` 只在**顶格**
//!   （零缩进）时算——函数体里的局部 `const` 不算。
//! - **分节注释**：`// ---- x ----`、`// ===== x =====`、`// ### x` 这类分隔行，
//!   保留文件自己的分段。
//! - **测试记号**：`#[cfg(test)]` / `mod tests` 之后的行标 `test `。
//!
//! 输出是 `行号 记号 文本`，按行号升序，超长行裁到 [`OUTLINE_MAX_COLUMNS`]。

/// 一行骨架最多保留多少字符。
pub const OUTLINE_MAX_COLUMNS: usize = 160;

/// 剥掉可见性与前置修饰词，返回剩下的部分。循环剥离，所以顺序无关：
/// `pub async unsafe fn`、`unsafe extern "C" fn`、`pub(in crate::x) const fn`
/// 都能落到 `fn`/`const fn` 上。
fn strip_modifiers(line: &str) -> &str {
    let mut rest = line.trim_start();
    loop {
        let before = rest;
        for prefix in [
            "async ",
            "unsafe ",
            "default ",
            "pub ",
            "override ",
            "static ",
            "export ",
            "declare ",
            "abstract ",
        ] {
            if let Some(tail) = rest.strip_prefix(prefix) {
                rest = tail;
                break;
            }
        }
        // `pub(crate)`, `pub(super)`, `pub(in path::to)` — the parenthesised
        // form cannot be a prefix match, because the path varies.
        if let Some(tail) = rest.strip_prefix("pub(")
            && let Some(close) = tail.find(')')
        {
            rest = tail[close + 1..].trim_start();
        }
        // `extern "C"` / `extern "system"`.
        if let Some(tail) = rest.strip_prefix("extern ")
            && let Some(quoted) = tail.strip_prefix('"')
            && let Some(close) = quoted.find('"')
        {
            rest = quoted[close + 1..].trim_start();
        }
        // `export default function` / `export default class`.
        if let Some(tail) = rest.strip_prefix("default ") {
            rest = tail;
        }
        if rest == before {
            return rest;
        }
    }
}

/// 把一个定义行认出来。
///
/// 两条规则，分别对应两类语言习惯：
///
/// - **任意缩进**都算的强关键字（`fn`、`def`、`class`、`struct`、`impl`…）——
///   Rust 的方法在 `impl` 里是缩进的，Python 的方法在 `class` 里也是。
/// - **只在顶格**才算的弱关键字（`const`、`static`、`type`）——同一行在 JS/TS
///   函数体里是局部变量，在文件顶层才是定义。
fn is_definition(line: &str) -> bool {
    let trimmed = line.trim_start();
    if trimmed.starts_with("//") || trimmed.starts_with('*') || trimmed.starts_with("/*") {
        return false;
    }
    // 属性/装饰器本身不是定义；它下面那一行才是。
    if trimmed.starts_with("#[") || trimmed.starts_with("#!") || trimmed.starts_with('@') {
        return false;
    }
    let stripped = strip_modifiers(trimmed);
    // `const fn` / `static fn` are Rust qualifiers on a function; a top-level
    // `const NAME` is a definition in its own right (checked below).
    let stripped = stripped
        .strip_prefix("const ")
        .or_else(|| stripped.strip_prefix("static "))
        .unwrap_or(stripped);
    const ANY_INDENT: [&str; 16] = [
        "fn ",
        "def ",
        "class ",
        "function ",
        "function*",
        "interface ",
        "func ",
        "struct ",
        "enum ",
        "trait ",
        "union ",
        "protocol ",
        "namespace ",
        "record ",
        "extension ",
        "actor ",
    ];
    if ANY_INDENT
        .iter()
        .any(|keyword| stripped.starts_with(keyword))
    {
        return true;
    }
    // `impl` needs its own check: a bare prefix would match `implement_foo()`.
    if stripped.starts_with("impl ") || stripped.starts_with("impl<") || stripped == "impl" {
        return true;
    }
    // `mod x;` / `mod x {` — but not `model::…`.
    if let Some(tail) = stripped.strip_prefix("mod ") {
        let name = tail.trim_end();
        return !name.starts_with(|c: char| c.is_ascii_digit())
            && !tail.contains("::")
            && (name.ends_with(';') || name.ends_with('{') || !name.is_empty());
    }
    // Top level only: `const`, `static`, `type`, `let` (JS/TS) and TS's
    // `declare`d names. Indented ones are locals.
    if line.starts_with([' ', '\t']) {
        return false;
    }
    // Strip only visibility/export here: `const` is what we are looking for.
    let mut weak = trimmed;
    loop {
        let before = weak;
        for prefix in ["pub ", "export ", "declare ", "default ", "abstract "] {
            if let Some(tail) = weak.strip_prefix(prefix) {
                weak = tail;
                break;
            }
        }
        if let Some(tail) = weak.strip_prefix("pub(")
            && let Some(close) = tail.find(')')
        {
            weak = tail[close + 1..].trim_start();
        }
        if weak == before {
            break;
        }
    }
    ["const ", "static ", "type ", "let ", "var ", "val "]
        .iter()
        .any(|keyword| weak.starts_with(keyword))
}

/// A section comment such as `// ---- storage ----` or `// ===== tests =====`.
fn is_section_comment(line: &str) -> bool {
    let trimmed = line.trim();
    let Some(body) = trimmed.strip_prefix("//") else {
        return false;
    };
    let body = body.trim_start_matches('/').trim_start();
    let separators = ['-', '=', '#', '*', '~'];
    let Some(first) = body.chars().next() else {
        return false;
    };
    separators.contains(&first) && body.chars().filter(|c| *c == first).count() >= 3
}

/// `#[cfg(test)]` / `mod tests {` — what opens the test region.
fn opens_tests(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed == "#[cfg(test)]" {
        return true;
    }
    match trimmed.strip_prefix("mod tests") {
        // `mod tests {` is the inline module; `mod tests;` is a separate file and
        // the code after it is not a test. `mod tests_helper …` is neither.
        Some(tail) => {
            let tail = tail.trim_start();
            tail.starts_with('{')
        }
        None => false,
    }
}

fn is_test_marker(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed == "#[test]"
        || trimmed.starts_with("#[tokio::test")
        || trimmed.starts_with("#[test_case")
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
        if is_test_marker(line) {
            pending_test = true;
            continue;
        }
        if opens_tests(line) {
            in_tests = true;
        }
        let definition = is_definition(line);
        let section = !definition && is_section_comment(line);
        if !definition && !section {
            continue;
        }
        if emitted >= max_lines {
            out.push_str(&format!("… (outline stops after {max_lines} lines)\n"));
            break;
        }
        let marker = if definition && (pending_test || in_tests) {
            "test "
        } else if section {
            "──── "
        } else {
            "     "
        };
        if definition {
            pending_test = false;
        }
        let clipped = clip(line.trim());
        out.push_str(&format!("{number:>5} {marker}{clipped}\n"));
        emitted += 1;
    }
    if out.is_empty() {
        return "(no definitions found — read the file directly, or use grep to locate what you need)"
            .to_string();
    }
    out.pop();
    out
}

/// `text` 裁到 [`OUTLINE_MAX_COLUMNS`] 个字符。
fn clip(text: &str) -> String {
    if text.chars().count() <= OUTLINE_MAX_COLUMNS {
        return text.to_owned();
    }
    let mut taken: String = text.chars().take(OUTLINE_MAX_COLUMNS).collect();
    taken.push('…');
    taken
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = r#"
//! Module docs.

// ---- storage ----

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
        assert!(
            lines.iter().any(|l| l.contains("pub struct Thing")),
            "{out}"
        );
        // The fixture's `pub struct Thing` is on line 7 (module doc, blank line,
        // section comment, blank line, doc comment, then the struct).
        assert!(
            lines.iter().any(|l| l.starts_with("    7 ")),
            "the struct is on line 7: {out}"
        );
        assert!(lines.iter().any(|l| l.contains("pub fn new")), "{out}");
        assert!(lines.iter().any(|l| l.contains("fn hidden")), "{out}");
        assert!(lines.iter().any(|l| l.contains("impl Thing")), "{out}");
        // Bodies are not in the outline.
        assert!(!out.contains("Self { field"), "{out}");
    }

    #[test]
    fn definitions_inside_the_test_module_are_marked() {
        let works = outline(SOURCE, 100)
            .lines()
            .find(|l| l.contains("fn it_works"))
            .map(str::to_owned)
            .expect("the test fn");
        assert!(works.contains("test"), "marked as a test: {works}");
    }

    #[test]
    fn section_comments_survive_and_plain_comments_do_not() {
        let out = outline(SOURCE, 100);
        assert!(
            out.contains("storage"),
            "the section comment is kept: {out}"
        );
        assert!(!out.contains("Module docs"), "{out}");
        assert!(!out.contains("#[cfg(test)]"), "{out}");
    }

    #[test]
    fn javascript_exports_are_recognised_and_locals_are_not() {
        // The reported flaw: `const res = …` inside a body flooded the outline,
        // and `export function` was missed.
        let js = r#"
import x from "y";

export function start() {
  const res = compute();
  let other = 1;
  return res;
}

export default class Runner {
  run() {
    const local = 2;
  }
}

export const CONFIG = { a: 1 };
const topLevel = 3;
"#;
        let out = outline(js, 100);
        assert!(out.contains("export function start"), "{out}");
        assert!(out.contains("export default class Runner"), "{out}");
        assert!(
            out.contains("export const CONFIG"),
            "a top-level const is a definition: {out}"
        );
        assert!(out.contains("const topLevel"), "{out}");
        for local in ["const res", "let other", "const local"] {
            assert!(!out.contains(local), "a local leaked: {local} in {out}");
        }
    }

    #[test]
    fn modifiers_are_stripped_in_any_order() {
        for line in [
            "pub async unsafe fn a()",
            "unsafe extern \"C\" fn b()",
            "pub(in crate::x::y) const fn c()",
            "pub(crate) async fn d()",
            "    pub(super) fn e()",
            "export default function f()",
        ] {
            assert!(is_definition(line), "{line}");
        }
    }

    #[test]
    fn impl_prefixes_do_not_match_identifiers() {
        assert!(is_definition("impl Thing {"));
        assert!(is_definition("impl<T> Foo for Bar {"));
        assert!(!is_definition("implement_foo();"));
        assert!(!is_definition("implicit_cast(x);"));
    }

    #[test]
    fn a_separate_test_file_module_does_not_swallow_the_rest() {
        let source = "mod tests;\n\npub fn after() {}\n";
        let out = outline(source, 10);
        let after = out
            .lines()
            .find(|l| l.contains("pub fn after"))
            .expect("the fn");
        assert!(!after.contains("test"), "not inside a test region: {after}");
    }

    #[test]
    fn a_file_with_no_definitions_says_so() {
        assert!(outline("just\nsome\nprose\n", 10).starts_with("(no definitions"));
    }

    #[test]
    fn the_cap_is_honest() {
        let out = outline(&"fn a() {}\n".repeat(40), 5);
        assert_eq!(out.lines().count(), 6, "{out}");
        assert!(out.contains("stops after 5"), "{out}");
    }

    #[test]
    fn long_signatures_are_clipped() {
        let out = outline(&format!("pub fn {}() {{}}", "x".repeat(400)), 10);
        assert!(out.chars().count() < OUTLINE_MAX_COLUMNS + 40, "{out}");
        assert!(out.ends_with('…'), "{out}");
    }
}
