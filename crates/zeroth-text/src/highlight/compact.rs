//! The compact highlighter: a hand-written, prefix-stable lexer per language
//! family. It replaces `syntect`/`two_face` in the shipped build
//! (`docs/ops/litemiyu-benchmark.md`): the grammar bundle was ~1 MB of
//! embedded data, a C regex engine, and a 4.9 MB `SyntaxSet` decoded on the
//! first code block. This does the same job for a terminal reply — keywords,
//! types, functions, strings, comments, numbers, tags and attributes — with no
//! regex engine and no cross-line compilation.
//!
//! Prefix stability is the contract (`CLAUDE.md` invariant 2): a line's
//! segments depend only on the lines fed before it plus its own text. The
//! carried state is just "inside a block comment delimited by X", "inside a
//! multiline string delimited by Y", and "inside an HTML style/script body".

use ratatui::style::{Color, Style};

use super::CodeTheme;

/// The largest line the lexer touches. A minified bundle pasted into a fence
/// renders plain exactly as it did under syntect (`docs/ui/markdown.md`).
pub(super) const MAX_LINE_BYTES: usize = 4096;

/// What a run of text is, independent of the theme that colours it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Role {
    Plain,
    Keyword,
    Type,
    Function,
    Str,
    Comment,
    Number,
    Tag,
    Attr,
    Constant,
}

/// One theme's resolved colours. Eleven themes × ten roles is a few hundred
/// bytes, versus the embedded theme bundle.
#[derive(Debug, Clone, Copy)]
pub(super) struct Palette {
    pub(super) plain: Style,
    keyword: Style,
    type_: Style,
    function: Style,
    string: Style,
    comment: Style,
    number: Style,
    tag: Style,
    attr: Style,
    constant: Style,
}

impl Palette {
    #[must_use]
    pub(super) fn of(code: CodeTheme) -> Self {
        if matches!(code, CodeTheme::Ansi) {
            return Self::ansi();
        }
        let table = match code {
            CodeTheme::CatppuccinMocha => [
                "#cdd6f4", "#cba6f7", "#94e2d5", "#89b4fa", "#a6e3a1", "#6c7086", "#fab387",
                "#f38ba8", "#74c7ec", "#f9e2af",
            ],
            CodeTheme::CatppuccinMacchiato => [
                "#cad3f5", "#c6a0f6", "#8bd5ca", "#8aadf4", "#a6da95", "#6e738d", "#f5a97f",
                "#ed8796", "#7dc4e4", "#eed49f",
            ],
            CodeTheme::CatppuccinFrappe => [
                "#c6d0f5", "#ca9ee6", "#81c8be", "#8caaee", "#a6d189", "#737994", "#ef9f76",
                "#e78284", "#85c1dc", "#e5c890",
            ],
            CodeTheme::CatppuccinLatte => [
                "#4c4f69", "#8839ef", "#179299", "#1e66f5", "#40a02b", "#9ca0b0", "#fe640b",
                "#d20f39", "#209fb5", "#df8e1d",
            ],
            CodeTheme::OneDark => [
                "#abb2bf", "#c678dd", "#56b6c2", "#61afef", "#98c379", "#5c6370", "#d19a66",
                "#e06c75", "#56b6c2", "#e5c07b",
            ],
            CodeTheme::Dracula => [
                "#f8f8f2", "#ff79c6", "#8be9fd", "#8be9fd", "#f1fa8c", "#6272a4", "#bd93f9",
                "#ff5555", "#ffb86c", "#f1fa8c",
            ],
            CodeTheme::Nord => [
                "#d8dee9", "#81a1c1", "#8fbcbb", "#88c0d0", "#a3be8c", "#616e88", "#b48ead",
                "#bf616a", "#8fbcbb", "#ebcb8b",
            ],
            CodeTheme::GruvboxDark => [
                "#ebdbb2", "#fb4934", "#8ec07c", "#fabd2f", "#b8bb26", "#928374", "#d3869b",
                "#83a598", "#8ec07c", "#fe8019",
            ],
            CodeTheme::SolarizedDark => [
                "#839496", "#859900", "#2aa198", "#268bd2", "#2aa198", "#586e75", "#d33682",
                "#b58900", "#6c71c4", "#b58900",
            ],
            CodeTheme::Monokai => [
                "#f8f8f2", "#f92672", "#66d9ef", "#a6e22e", "#e6db74", "#75715e", "#ae81ff",
                "#f92672", "#66d9ef", "#e6db74",
            ],
            CodeTheme::Ansi => return Self::ansi(),
        };
        Self::rgb(table)
    }

    fn rgb(table: [&str; 10]) -> Self {
        let c = |hex: &str| {
            let byte = |range: std::ops::Range<usize>| {
                u8::from_str_radix(hex.get(range).unwrap_or("80"), 16).unwrap_or(0x80)
            };
            Color::Rgb(byte(1..3), byte(3..5), byte(5..7))
        };
        Self {
            plain: Style::new().fg(c(table[0])),
            keyword: Style::new().fg(c(table[1])),
            type_: Style::new().fg(c(table[2])),
            function: Style::new().fg(c(table[3])),
            string: Style::new().fg(c(table[4])),
            comment: Style::new().fg(c(table[5])),
            number: Style::new().fg(c(table[6])),
            tag: Style::new().fg(c(table[7])),
            attr: Style::new().fg(c(table[8])),
            constant: Style::new().fg(c(table[9])),
        }
    }

    fn ansi() -> Self {
        Self {
            plain: Style::new(),
            keyword: Style::new().fg(Color::Magenta),
            type_: Style::new().fg(Color::Cyan),
            function: Style::new().fg(Color::Blue),
            string: Style::new().fg(Color::Green),
            comment: Style::new().fg(Color::DarkGray),
            number: Style::new().fg(Color::Yellow),
            tag: Style::new().fg(Color::Red),
            attr: Style::new().fg(Color::Cyan),
            constant: Style::new().fg(Color::Yellow),
        }
    }

    #[must_use]
    pub(super) fn style(&self, role: Role) -> Style {
        match role {
            Role::Plain => self.plain,
            Role::Keyword => self.keyword,
            Role::Type => self.type_,
            Role::Function => self.function,
            Role::Str => self.string,
            Role::Comment => self.comment,
            Role::Number => self.number,
            Role::Tag => self.tag,
            Role::Attr => self.attr,
            Role::Constant => self.constant,
        }
    }
}

/// One quote pair a language uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Quote {
    open: &'static str,
    close: &'static str,
    multiline: bool,
}

const DQ: Quote = Quote {
    open: "\"",
    close: "\"",
    multiline: false,
};
const SQ: Quote = Quote {
    open: "'",
    close: "'",
    multiline: false,
};
const BT: Quote = Quote {
    open: "`",
    close: "`",
    multiline: true,
};
const PY_TDQ: Quote = Quote {
    open: "\"\"\"",
    close: "\"\"\"",
    multiline: true,
};
const PY_TSQ: Quote = Quote {
    open: "'''",
    close: "'''",
    multiline: true,
};

/// The language families the lexer knows. A family changes only which tokens
/// are recognised, never the prefix-stability contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    CLike,
    Python,
    Shell,
    Json,
    Toml,
    Yaml,
    Html,
    Css,
    Sql,
    Markdown,
}

#[derive(Debug)]
struct Language {
    kind: Kind,
    keywords: &'static [&'static str],
    types: &'static [&'static str],
    constants: &'static [&'static str],
    line_comment: &'static [&'static str],
    block_comment: Option<(&'static str, &'static str)>,
    quotes: &'static [Quote],
}

const RUST_KW: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern",
    "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub",
    "ref", "return", "self", "Self", "static", "struct", "super", "trait", "true", "type",
    "unsafe", "use", "where", "while",
];
const RUST_TY: &[&str] = &[
    "bool", "char", "str", "String", "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16",
    "i32", "i64", "i128", "isize", "f32", "f64", "Vec", "Option", "Result", "Box", "Arc", "Rc",
];
const PY_KW: &[&str] = &[
    "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif",
    "else", "except", "False", "finally", "for", "from", "global", "if", "import", "in", "is",
    "lambda", "None", "nonlocal", "not", "or", "pass", "raise", "return", "True", "try", "while",
    "with", "yield",
];
const PY_TY: &[&str] = &[
    "int", "float", "str", "bool", "list", "dict", "set", "tuple", "bytes", "object",
];
const JS_KW: &[&str] = &[
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "export",
    "extends",
    "finally",
    "for",
    "function",
    "if",
    "import",
    "in",
    "instanceof",
    "let",
    "new",
    "return",
    "super",
    "switch",
    "this",
    "throw",
    "try",
    "typeof",
    "var",
    "void",
    "while",
    "with",
    "yield",
];
const JS_TY: &[&str] = &[
    "string", "number", "boolean", "any", "unknown", "never", "void", "object", "Array", "Promise",
];
const GO_KW: &[&str] = &[
    "break",
    "case",
    "chan",
    "const",
    "continue",
    "default",
    "defer",
    "else",
    "fallthrough",
    "for",
    "func",
    "go",
    "goto",
    "if",
    "import",
    "interface",
    "map",
    "package",
    "range",
    "return",
    "select",
    "struct",
    "switch",
    "type",
    "var",
];
const GO_TY: &[&str] = &[
    "bool",
    "byte",
    "complex64",
    "complex128",
    "error",
    "float32",
    "float64",
    "int",
    "int8",
    "int16",
    "int32",
    "int64",
    "rune",
    "string",
    "uint",
    "uint8",
    "uint16",
    "uint32",
    "uint64",
    "uintptr",
];
const C_KW: &[&str] = &[
    "auto",
    "break",
    "case",
    "char",
    "const",
    "continue",
    "default",
    "do",
    "double",
    "else",
    "enum",
    "extern",
    "float",
    "for",
    "goto",
    "if",
    "inline",
    "int",
    "long",
    "register",
    "return",
    "short",
    "signed",
    "sizeof",
    "static",
    "struct",
    "switch",
    "typedef",
    "union",
    "unsigned",
    "void",
    "volatile",
    "while",
    "class",
    "namespace",
    "public",
    "private",
    "protected",
    "virtual",
    "template",
    "typename",
    "new",
    "delete",
    "this",
    "true",
    "false",
    "nullptr",
    "using",
];
const SH_KW: &[&str] = &[
    "if", "then", "else", "elif", "fi", "for", "while", "do", "done", "case", "esac", "function",
    "in", "export", "local", "readonly", "return", "set", "unset", "shift", "echo", "cd", "pwd",
    "test", "source", "alias",
];
const SQL_KW: &[&str] = &[
    "select", "from", "where", "insert", "update", "delete", "create", "table", "drop", "alter",
    "join", "on", "group", "by", "order", "limit", "values", "into", "set", "and", "or", "not",
    "null", "as", "distinct", "having", "union", "index", "primary", "key", "foreign",
];
const BOOLS: &[&str] = &[
    "true",
    "false",
    "null",
    "True",
    "False",
    "None",
    "nil",
    "undefined",
];
const CSS_PROPS: &[&str] = &[
    "color",
    "background",
    "background-color",
    "display",
    "position",
    "top",
    "left",
    "right",
    "bottom",
    "margin",
    "padding",
    "border",
    "font",
    "font-size",
    "font-family",
    "width",
    "height",
    "flex",
    "grid",
    "gap",
    "opacity",
    "transform",
    "transition",
    "animation",
    "content",
    "cursor",
];

macro_rules! lang {
    ($name:ident, $kind:expr, $kw:expr, $ty:expr, $con:expr, $line:expr, $block:expr, $quotes:expr) => {
        static $name: Language = Language {
            kind: $kind,
            keywords: $kw,
            types: $ty,
            constants: $con,
            line_comment: $line,
            block_comment: $block,
            quotes: $quotes,
        };
    };
}

lang!(
    RUST,
    Kind::CLike,
    RUST_KW,
    RUST_TY,
    &[],
    &["//"],
    Some(("/*", "*/")),
    &[DQ]
);
lang!(
    PYTHON,
    Kind::Python,
    PY_KW,
    PY_TY,
    &[],
    &["#"],
    None,
    &[PY_TDQ, PY_TSQ, DQ, SQ]
);
lang!(
    JS,
    Kind::CLike,
    JS_KW,
    JS_TY,
    BOOLS,
    &["//"],
    Some(("/*", "*/")),
    &[DQ, SQ, BT]
);
lang!(
    GO,
    Kind::CLike,
    GO_KW,
    GO_TY,
    BOOLS,
    &["//"],
    Some(("/*", "*/")),
    &[DQ, BT]
);
lang!(
    C,
    Kind::CLike,
    C_KW,
    &[],
    &["true", "false", "nullptr"],
    &["//"],
    Some(("/*", "*/")),
    &[DQ, SQ]
);
lang!(
    SHELL,
    Kind::Shell,
    SH_KW,
    &[],
    &[],
    &["#"],
    None,
    &[DQ, SQ, BT]
);
lang!(JSON, Kind::Json, &[], &[], BOOLS, &[], None, &[DQ]);
lang!(
    TOML,
    Kind::Toml,
    &[],
    &[],
    BOOLS,
    &["#"],
    None,
    &[DQ, SQ, PY_TDQ]
);
lang!(YAML, Kind::Yaml, &[], &[], BOOLS, &["#"], None, &[DQ, SQ]);
lang!(
    HTML,
    Kind::Html,
    &[],
    &[],
    &[],
    &[],
    Some(("<!--", "-->")),
    &[DQ, SQ]
);
lang!(
    CSS,
    Kind::Css,
    CSS_PROPS,
    &[],
    &[],
    &[],
    Some(("/*", "*/")),
    &[DQ, SQ]
);
lang!(
    SQL,
    Kind::Sql,
    SQL_KW,
    &[],
    &["null", "true", "false"],
    &["--"],
    Some(("/*", "*/")),
    &[SQ]
);
lang!(MD, Kind::Markdown, &[], &[], &[], &[], None, &[BT]);

fn language(name: &str) -> Option<&'static Language> {
    let name = name
        .trim()
        .split(|c: char| c.is_whitespace() || c == '{' || c == '}')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    Some(match name.as_str() {
        "rust" | "rs" => &RUST,
        "python" | "py" | "python3" => &PYTHON,
        "javascript" | "js" | "jsx" | "typescript" | "ts" | "tsx" => &JS,
        "go" | "golang" => &GO,
        "c" | "h" | "cpp" | "c++" | "cc" | "hpp" | "java" | "kotlin" | "kt" | "swift"
        | "csharp" | "cs" | "scala" | "dart" | "zig" => &C,
        "sh" | "bash" | "zsh" | "fish" | "shell" | "console" => &SHELL,
        "json" | "jsonc" => &JSON,
        "toml" | "ini" => &TOML,
        "yaml" | "yml" => &YAML,
        "html" | "xml" | "svg" | "vue" | "svelte" => &HTML,
        "css" | "scss" | "sass" | "less" => &CSS,
        "sql" => &SQL,
        "markdown" | "md" => &MD,
        "text" | "plain" | "" => return None,
        _ => return None,
    })
}

#[derive(Debug, Clone, Copy, Default)]
struct State {
    block: Option<&'static str>,
    string: Option<Quote>,
    /// Inside an HTML `<style>` (CSS) or `<script>` (JS) body.
    embedded: Option<Kind>,
}

/// The incremental lexer for one fenced block.
#[derive(Debug, Clone, Copy)]
pub(super) struct Compact {
    lang: Option<&'static Language>,
    state: State,
}

impl Compact {
    #[must_use]
    pub(super) fn new(lang: Option<&str>) -> Self {
        Self {
            lang: lang.and_then(language),
            state: State::default(),
        }
    }

    #[must_use]
    pub(super) fn is_plain(&self) -> bool {
        self.lang.is_none()
    }

    #[must_use]
    pub(super) fn line(&mut self, text: &str, p: &Palette) -> Vec<(String, Style)> {
        let Some(lang) = self.lang else {
            return vec![(text.to_string(), p.plain)];
        };
        if text.len() > MAX_LINE_BYTES {
            return vec![(text.to_string(), p.plain)];
        }
        let mut out: Vec<(String, Style)> = Vec::new();
        let mut i = 0;
        while i < text.len() {
            if let Some(close) = self.state.block {
                let rest = &text[i..];
                let end = rest.find(close).map(|e| i + e + close.len());
                match end {
                    Some(end) => {
                        emit(&mut out, &text[i..end], p.style(Role::Comment));
                        self.state.block = None;
                        i = end;
                    }
                    None => {
                        emit(&mut out, rest, p.style(Role::Comment));
                        return done(out, p);
                    }
                }
                continue;
            }
            if let Some(q) = self.state.string {
                let rest = &text[i..];
                match find_close(rest, q, 0) {
                    Some(end) => {
                        emit(&mut out, &text[i..i + end], p.style(Role::Str));
                        self.state.string = None;
                        i += end;
                    }
                    None => {
                        emit(&mut out, rest, p.style(Role::Str));
                        return done(out, p);
                    }
                }
                continue;
            }
            let rest = &text[i..];
            // HTML bodies: style/script content is lexed by its own family.
            if let Some(kind) = self.state.embedded {
                if rest.trim_start().starts_with("</style>")
                    || rest.trim_start().starts_with("</script>")
                {
                    self.state.embedded = None;
                } else if kind == Kind::Css {
                    i = css(text, i, &mut out, p);
                    continue;
                } else {
                    i = generic(text, i, &JS, &mut out, p, &mut self.state);
                    continue;
                }
            }
            if lang.kind == Kind::Html {
                if let Some(next) = html(text, i, &mut out, p, &mut self.state) {
                    i = next;
                    continue;
                }
                i = generic(text, i, lang, &mut out, p, &mut self.state);
                continue;
            }
            if lang.kind == Kind::Css {
                i = css(text, i, &mut out, p);
                continue;
            }
            i = generic(text, i, lang, &mut out, p, &mut self.state);
        }
        done(out, p)
    }
}

fn done(out: Vec<(String, Style)>, p: &Palette) -> Vec<(String, Style)> {
    if out.is_empty() {
        vec![(String::new(), p.plain)]
    } else {
        out
    }
}

fn emit(out: &mut Vec<(String, Style)>, text: &str, style: Style) {
    if text.is_empty() {
        return;
    }
    if let Some((last, last_style)) = out.last_mut()
        && *last_style == style
    {
        last.push_str(text);
    } else {
        out.push((text.to_string(), style));
    }
}

fn find_close(rest: &str, q: Quote, start: usize) -> Option<usize> {
    let mut i = start;
    while i < rest.len() {
        if rest[i..].starts_with('\\') {
            i += 1;
            if let Some(c) = rest[i..].chars().next() {
                i += c.len_utf8();
            }
            continue;
        }
        if rest[i..].starts_with(q.close) {
            return Some(i + q.close.len());
        }
        let Some(c) = rest[i..].chars().next() else {
            break;
        };
        i += c.len_utf8();
    }
    None
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || c == '$'
}

fn is_ident_continue(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '$' || c == '-'
}

fn scan_ident(text: &str, start: usize) -> usize {
    let mut end = start;
    for (off, c) in text[start..].char_indices() {
        if off == 0 {
            if !is_ident_start(c) {
                return start;
            }
        } else if !is_ident_continue(c) {
            return start + off;
        }
        end = start + off + c.len_utf8();
    }
    end
}

fn scan_number(text: &str, start: usize) -> usize {
    let mut end = start;
    let mut last = '\0';
    for (off, c) in text[start..].char_indices() {
        if off == 0 {
            if !c.is_ascii_digit() && c != '.' {
                return start;
            }
        } else {
            let ok = c.is_ascii_alphanumeric()
                || c == '.'
                || c == '_'
                || ((c == '+' || c == '-') && matches!(last, 'e' | 'E'));
            if !ok {
                return start + off;
            }
        }
        last = c;
        end = start + off + c.len_utf8();
    }
    end
}

fn next_non_space(text: &str, from: usize) -> Option<char> {
    text[from..].chars().find(|c| !c.is_whitespace())
}

fn classify(lang: &Language, word: &str, next: Option<char>) -> Role {
    if lang.keywords.contains(&word) {
        return Role::Keyword;
    }
    if lang.types.contains(&word) {
        return Role::Type;
    }
    if lang.constants.contains(&word) {
        return Role::Constant;
    }
    if next == Some('(') {
        return Role::Function;
    }
    if word.len() > 1
        && word
            .chars()
            .all(|c| c.is_ascii_uppercase() || c == '_' || c.is_ascii_digit())
    {
        return Role::Constant;
    }
    Role::Plain
}

/// The generic scanner: comments, strings, numbers, identifiers, punctuation.
/// It advances at least one character, so the outer loop terminates.
fn generic(
    text: &str,
    i: usize,
    lang: &Language,
    out: &mut Vec<(String, Style)>,
    p: &Palette,
    state: &mut State,
) -> usize {
    let rest = &text[i..];
    if let Some((open, close)) = lang.block_comment
        && rest.starts_with(open)
    {
        if let Some(end) = rest[open.len()..].find(close) {
            let upto = i + open.len() + end + close.len();
            emit(out, &text[i..upto], p.style(Role::Comment));
            return upto;
        }
        emit(out, rest, p.style(Role::Comment));
        state.block = Some(close);
        return text.len();
    }
    if lang.line_comment.iter().any(|c| rest.starts_with(*c)) {
        emit(out, rest, p.style(Role::Comment));
        return text.len();
    }
    if let Some(q) = lang
        .quotes
        .iter()
        .filter(|q| rest.starts_with(q.open))
        .max_by_key(|q| q.open.len())
    {
        match find_close(rest, *q, q.open.len()) {
            Some(end) => {
                emit(out, &text[i..i + end], p.style(Role::Str));
                return i + end;
            }
            None => {
                emit(out, rest, p.style(Role::Str));
                if q.multiline {
                    state.string = Some(*q);
                }
                return text.len();
            }
        }
    }
    let Some((c, len)) = rest.chars().next().map(|c| (c, c.len_utf8())) else {
        return text.len();
    };
    if c.is_ascii_digit()
        || (c == '.'
            && rest[len..]
                .chars()
                .next()
                .is_some_and(|n| n.is_ascii_digit()))
    {
        let end = scan_number(text, i);
        if end > i {
            emit(out, &text[i..end], p.style(Role::Number));
            return end;
        }
    }
    if is_ident_start(c) {
        let end = scan_ident(text, i);
        if end > i {
            let role = classify(lang, &text[i..end], next_non_space(text, end));
            emit(out, &text[i..end], p.style(role));
            return end;
        }
    }
    emit(out, &text[i..i + len], p.plain);
    i + len
}

/// HTML: tags, attributes, comments, and the `<style>`/`<script>` switch.
fn html(
    text: &str,
    i: usize,
    out: &mut Vec<(String, Style)>,
    p: &Palette,
    state: &mut State,
) -> Option<usize> {
    let rest = &text[i..];
    if rest.starts_with("<!--") {
        match rest.find("-->") {
            Some(end) => {
                emit(out, &text[i..i + end + 3], p.style(Role::Comment));
                return Some(i + end + 3);
            }
            None => {
                emit(out, rest, p.style(Role::Comment));
                state.block = Some("-->");
                return Some(text.len());
            }
        }
    }
    if !rest.starts_with('<') {
        return None;
    }
    if rest.starts_with("</") {
        let end = rest.find('>').map_or(text.len(), |e| i + e + 1);
        emit(out, &text[i..end], p.style(Role::Tag));
        return Some(end);
    }
    if rest.starts_with("<!") {
        let end = rest.find('>').map_or(text.len(), |e| i + e + 1);
        emit(out, &text[i..end], p.style(Role::Tag));
        return Some(end);
    }
    let name_start = i + 1;
    let name_end = scan_ident(text, name_start);
    if name_end == name_start {
        return None;
    }
    emit(out, &text[i..name_start], p.plain);
    emit(out, &text[name_start..name_end], p.style(Role::Tag));
    let tag = &text[name_start..name_end].to_ascii_lowercase();
    let mut j = name_end;
    while j < text.len() {
        let rest = &text[j..];
        if rest.starts_with('>') {
            emit(out, &text[j..j + 1], p.plain);
            j += 1;
            if tag == "style" {
                state.embedded = Some(Kind::Css);
            } else if tag == "script" {
                state.embedded = Some(Kind::CLike);
            }
            break;
        }
        if rest.starts_with("/>") {
            emit(out, &text[j..j + 2], p.plain);
            j += 2;
            break;
        }
        if rest.starts_with('"') || rest.starts_with('\'') {
            let q = if rest.starts_with('"') { DQ } else { SQ };
            let end = find_close(rest, q, q.open.len()).unwrap_or(rest.len());
            emit(out, &text[j..j + end], p.style(Role::Str));
            j += end;
            continue;
        }
        if let Some(c) = rest.chars().next()
            && is_ident_start(c)
        {
            let end = scan_ident(text, j);
            emit(out, &text[j..end], p.style(Role::Attr));
            j = end;
            continue;
        }
        let len = rest.chars().next().map_or(1, char::len_utf8);
        emit(out, &text[j..j + len], p.plain);
        j += len;
    }
    Some(j)
}

/// CSS: comments, strings, `#id`/`.class` selectors, `property:` names, numbers.
fn css(text: &str, i: usize, out: &mut Vec<(String, Style)>, p: &Palette) -> usize {
    let rest = &text[i..];
    if rest.starts_with("/*") {
        if let Some(end) = rest.find("*/") {
            emit(out, &text[i..i + end + 2], p.style(Role::Comment));
            return i + end + 2;
        }
        emit(out, rest, p.style(Role::Comment));
        return text.len();
    }
    if rest.starts_with('"') || rest.starts_with('\'') {
        let q = if rest.starts_with('"') { DQ } else { SQ };
        let end = find_close(rest, q, q.open.len()).unwrap_or(rest.len());
        emit(out, &text[i..i + end], p.style(Role::Str));
        return i + end;
    }
    let Some((c, len)) = rest.chars().next().map(|c| (c, c.len_utf8())) else {
        return text.len();
    };
    if c == '#' || c == '.' {
        let end = scan_ident(text, i + 1);
        if end > i + 1 {
            emit(out, &text[i..end], p.style(Role::Tag));
            return end;
        }
    }
    if c == '@' {
        let end = scan_ident(text, i + 1);
        if end > i + 1 {
            emit(out, &text[i..end], p.style(Role::Keyword));
            return end;
        }
    }
    if c.is_ascii_digit() {
        let end = scan_number(text, i);
        emit(out, &text[i..end], p.style(Role::Number));
        return end;
    }
    if is_ident_start(c) {
        let end = scan_ident(text, i);
        let role = if next_non_space(text, end) == Some(':') || CSS_PROPS.contains(&&text[i..end]) {
            Role::Attr
        } else {
            Role::Plain
        };
        emit(out, &text[i..end], p.style(role));
        return end;
    }
    emit(out, &text[i..i + len], p.plain);
    i + len
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiline_string_continuation_with_leading_multibyte_char_does_not_panic() {
        let p = Palette::of(CodeTheme::Ansi);
        let mut hl = Compact::new(Some("python"));
        let _ = hl.line("s = \"\"\"\n", &p);
        let spans = hl.line("「中文读者读一遍就\n", &p);
        let joined: String = spans.iter().map(|(s, _)| s.as_str()).collect();
        assert_eq!(joined, "「中文读者读一遍就\n");
        let closing = hl.line("\"\"\" + x", &p);
        assert_eq!(closing[0].0, "\"\"\"");
        assert_eq!(closing[0].1, p.style(Role::Str));
    }
}
