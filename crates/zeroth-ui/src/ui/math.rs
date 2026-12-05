//! Unicode math rendering for inline `$...$` and display `$$...$$` LaTeX.

use ratatui::style::Style;
use ratatui::text::Span;

use super::theme::inline_code_color;

/// Render plain text containing inline `$...$` or `\(...\)` math spans into
/// styled segments, leaving currency values like `$100` untouched.
pub(super) fn split_inline_math(text: &str, base: Style) -> Vec<(String, Style)> {
    let mut out = Vec::new();
    let mut i = 0;
    let mut plain_start = 0;
    let bytes = text.as_bytes();
    while i < bytes.len() {
        if bytes[i] == b'$' && !is_escaped(bytes, i) {
            let is_double = i + 1 < bytes.len() && bytes[i + 1] == b'$';
            let open_len = if is_double { 2 } else { 1 };
            let content_start = i + open_len;
            if let Some(close_rel) = find_closing_dollar(&text[content_start..], is_double) {
                let expr = &text[content_start..content_start + close_rel];
                if !expr.is_empty() {
                    if i > plain_start {
                        out.push((text[plain_start..i].to_string(), base));
                    }
                    let rendered = render_latex(expr);
                    out.push((rendered, base.fg(inline_code_color())));
                    i = content_start + close_rel + open_len;
                    plain_start = i;
                    continue;
                }
            }
        }
        let ch_len = text[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }
    if plain_start < text.len() {
        out.push((text[plain_start..].to_string(), base));
    }
    out
}

/// Render a display math expression (without outer `$$`) into centered/indented
/// styled rows. A block that contains a multi-row environment (`pmatrix`,
/// `bmatrix`, `vmatrix`, `matrix`, `cases`, `aligned`) renders as an aligned
/// Unicode table; every other line renders on its own row.
pub(super) fn render_math_block(
    lines: &[String],
    base: Style,
    width: u16,
) -> Vec<Vec<Span<'static>>> {
    let style = base.fg(inline_code_color());
    if let Some(rows) = render_environment(lines, style) {
        return rows;
    }
    let mut out = Vec::new();
    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            out.push(Vec::new());
            continue;
        }
        // A long formula wraps at its operators/spaces, and only hard-breaks a
        // single over-wide term; prose wrapping would collapse its spacing.
        for row in super::wrap::wrap_output(&format!("  {}", render_latex(trimmed)), width) {
            out.push(vec![Span::styled(row, style)]);
        }
    }
    out
}

/// The bracket set a `\begin{..}..\end{..}` environment draws around its cells.
enum MatrixBrackets {
    /// `pmatrix`: `⎛ ⎜ ⎝` / `⎞ ⎟ ⎠`.
    Paren,
    /// `bmatrix`: `⎡ ⎢ ⎣` / `⎤ ⎥ ⎦`.
    Square,
    /// `vmatrix`: vertical bars on both sides.
    Bar,
    /// `matrix` / `aligned` / `align`: no brackets at all.
    None,
    /// `cases`: a left brace only (`⎧ ⎨ ⎩`), the right side open.
    Cases,
}

/// Render the first `\begin{env}` environment in a display block as an aligned
/// table. Returns `None` when the block has no environment or it is malformed,
/// so the caller falls back to one-row-per-line rendering.
fn render_environment(lines: &[String], style: Style) -> Option<Vec<Vec<Span<'static>>>> {
    let joined = lines
        .iter()
        .map(|line| line.trim())
        .collect::<Vec<_>>()
        .join(" ");
    let begin = joined.find("\\begin{")?;
    let name_start = begin + "\\begin{".len();
    let name_end = name_start + joined[name_start..].find('}')?;
    let name = &joined[name_start..name_end];
    let brackets = match name {
        "pmatrix" => MatrixBrackets::Paren,
        "bmatrix" => MatrixBrackets::Square,
        "vmatrix" => MatrixBrackets::Bar,
        "matrix" | "aligned" | "align" | "alignedat" | "gathered" => MatrixBrackets::None,
        "cases" | "rcases" => MatrixBrackets::Cases,
        _ => return None,
    };

    let body_start = name_end + 1;
    let end_marker = format!("\\end{{{name}}}");
    let body_end = body_start + joined[body_start..].find(&end_marker)?;
    let prefix = render_latex(joined[..begin].trim());
    let mut body = joined[body_start..body_end].trim();
    let suffix = render_latex(joined[body_end + end_marker.len()..].trim());
    // A trailing `,`/`.`/`;` belongs to the formula; the rest after it is a new
    // expression that gets its own row.
    let (tail_punct, tail) = split_leading_punct(&suffix);
    // `array`-style column specs (`\begin{array}{cc}`) are positional noise here.
    if let Some(rest) = body.strip_prefix('{')
        && let Some(close) = rest.find('}')
    {
        body = rest[close + 1..].trim();
    }

    let rows: Vec<Vec<String>> = body
        .split("\\\\")
        .filter(|row| !row.trim().is_empty())
        .map(|row| {
            row.split('&')
                .map(|cell| render_latex(cell.trim()))
                .collect::<Vec<_>>()
        })
        .collect();
    if rows.is_empty() {
        return None;
    }

    let cols = rows.iter().map(Vec::len).max().unwrap_or(1);
    let mut widths = vec![0usize; cols];
    for row in &rows {
        for (col, cell) in row.iter().enumerate() {
            widths[col] = widths[col].max(display_width(cell));
        }
    }

    let count = rows.len();
    let mut out = Vec::with_capacity(count);
    for (index, row) in rows.iter().enumerate() {
        let mut cells = Vec::with_capacity(cols);
        for (col, width) in widths.iter().enumerate() {
            let cell = row.get(col).map_or("", String::as_str);
            let pad = width.saturating_sub(display_width(cell));
            cells.push(format!("{cell}{}", " ".repeat(pad)));
        }
        let content = cells.join("  ");
        let (open, close) = bracket_pair(&brackets, index, count);
        let mut line = String::from("  ");
        if index == anchor_row(count) && !prefix.is_empty() {
            line.push_str(&prefix);
            line.push(' ');
        }
        line.push_str(open);
        if !open.is_empty() {
            line.push(' ');
        }
        line.push_str(&content);
        if !close.is_empty() {
            line.push(' ');
        }
        line.push_str(close);
        if index == anchor_row(count) {
            line.push_str(tail_punct);
        }
        // Cells are column-aligned: a table wider than the terminal is left
        // whole rather than wrapped into broken brackets.
        out.push(vec![Span::styled(line, style)]);
    }
    // A second expression after the matrix gets its own row instead of
    // hanging off the closing bracket.
    if !tail.is_empty() {
        out.push(vec![Span::styled(format!("  {tail}"), style)]);
    }
    Some(out)
}

/// The opening/closing bracket for row `index` of `count`, so the left glyph of
/// a multi-row environment steps down (`⎛ … ⎜ … ⎝`) like it was drawn.
fn bracket_pair(
    brackets: &MatrixBrackets,
    index: usize,
    count: usize,
) -> (&'static str, &'static str) {
    let (top, mid, bottom) = match brackets {
        MatrixBrackets::Paren => ("⎛", "⎜", "⎝"),
        MatrixBrackets::Square => ("⎡", "⎢", "⎣"),
        MatrixBrackets::Bar => ("│", "│", "│"),
        MatrixBrackets::None => ("", "", ""),
        MatrixBrackets::Cases => ("⎧", "⎨", "⎩"),
    };
    let open = if index == 0 {
        top
    } else if index + 1 == count {
        bottom
    } else {
        mid
    };
    let close = if matches!(brackets, MatrixBrackets::Cases) {
        ""
    } else if index == 0 {
        match brackets {
            MatrixBrackets::Paren => "⎞",
            MatrixBrackets::Square => "⎤",
            MatrixBrackets::Bar => "│",
            _ => "",
        }
    } else if index + 1 == count {
        match brackets {
            MatrixBrackets::Paren => "⎠",
            MatrixBrackets::Square => "⎦",
            MatrixBrackets::Bar => "│",
            _ => "",
        }
    } else {
        match brackets {
            MatrixBrackets::Paren => "⎟",
            MatrixBrackets::Square => "⎥",
            MatrixBrackets::Bar => "│",
            _ => "",
        }
    };
    (open, close)
}

/// The row a prefix/suffix attaches to: the middle row for 3+ rows, the first
/// for a one- or two-row environment (where the "middle" is the bottom).
fn anchor_row(count: usize) -> usize {
    count.saturating_sub(1) / 2
}

/// Split `, rest` into its leading punctuation and the trimmed remainder.
fn split_leading_punct(text: &str) -> (&str, &str) {
    let text = text.trim();
    let punct_len = text
        .chars()
        .take_while(|c| matches!(c, ',' | '.' | ';' | ':'))
        .map(char::len_utf8)
        .sum();
    let (punct, rest) = text.split_at(punct_len);
    (punct, rest.trim())
}

/// Terminal cell width, so CJK cells and subscripts pad to the same column.
fn display_width(text: &str) -> usize {
    unicode_width::UnicodeWidthStr::width(text)
}

fn is_escaped(bytes: &[u8], idx: usize) -> bool {
    let mut backslashes = 0;
    let mut pos = idx;
    while pos > 0 {
        pos -= 1;
        if bytes[pos] == b'\\' {
            backslashes += 1;
        } else {
            break;
        }
    }
    backslashes % 2 == 1
}

fn find_closing_dollar(rest: &str, double: bool) -> Option<usize> {
    if !double && rest.starts_with(char::is_whitespace) {
        return None;
    }
    let bytes = rest.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$' && !is_escaped(bytes, i) {
            if double {
                if i + 1 < bytes.len() && bytes[i + 1] == b'$' {
                    return Some(i);
                }
            } else {
                let prev_ws = rest[..i]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_whitespace);
                let next_digit = rest[i + 1..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_digit());
                if !prev_ws && !next_digit {
                    return Some(i);
                }
                return None;
            }
        }
        i += rest[i..].chars().next().map_or(1, char::len_utf8);
    }
    None
}

/// Convert common LaTeX math syntax to readable Unicode math typography.
pub(super) fn render_latex(input: &str) -> String {
    let mut out = String::new();
    let mut chars = input.trim().chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                let mut cmd = String::new();
                while let Some(&next) = chars.peek() {
                    if next.is_ascii_alphabetic() {
                        cmd.push(next);
                        chars.next();
                    } else {
                        break;
                    }
                }
                if cmd.is_empty() {
                    if let Some(esc) = chars.next() {
                        match esc {
                            '{' | '}' | '%' | '$' | '_' | '#' | '&' => out.push(esc),
                            ',' | ';' | ':' | ' ' => out.push(' '),
                            '!' => {}
                            // `\\` is a row break inside an environment; inline it
                            // reads as a separator.
                            '\\' => out.push_str(" ; "),
                            other => {
                                out.push('\\');
                                out.push(other);
                            }
                        }
                    }
                    continue;
                }
                match cmd.as_str() {
                    "frac" | "dfrac" | "tfrac" => {
                        skip_spaces(&mut chars);
                        let num = read_group_or_token(&mut chars);
                        skip_spaces(&mut chars);
                        let den = read_group_or_token(&mut chars);
                        let num_u = render_latex(&num);
                        let den_u = render_latex(&den);
                        let wrap_num = needs_parens(&num_u);
                        let wrap_den = needs_parens(&den_u);
                        if wrap_num {
                            out.push('(');
                            out.push_str(&num_u);
                            out.push(')');
                        } else {
                            out.push_str(&num_u);
                        }
                        out.push('/');
                        if wrap_den {
                            out.push('(');
                            out.push_str(&den_u);
                            out.push(')');
                        } else {
                            out.push_str(&den_u);
                        }
                    }
                    "sqrt" => {
                        skip_spaces(&mut chars);
                        let mut index = String::new();
                        if chars.peek() == Some(&'[') {
                            chars.next();
                            let mut buf = String::new();
                            for ch in chars.by_ref() {
                                if ch == ']' {
                                    break;
                                }
                                buf.push(ch);
                            }
                            index = render_latex(buf.trim());
                        }
                        let inner = read_group_or_token(&mut chars);
                        let inner_u = render_latex(&inner);
                        if !index.is_empty() {
                            out.push_str(&index);
                        }
                        out.push('√');
                        if inner_u.chars().count() > 1 {
                            out.push('(');
                            out.push_str(&inner_u);
                            out.push(')');
                        } else {
                            out.push_str(&inner_u);
                        }
                    }
                    "text" | "mathrm" | "mathbf" | "mathit" | "mathcal" | "mathbb"
                    | "operatorname" => {
                        skip_spaces(&mut chars);
                        let inner = read_group_or_token(&mut chars);
                        out.push_str(&inner);
                    }
                    "left" | "right" | "big" | "Big" | "bigg" | "Bigg" => {}
                    // A block environment's own delimiters are drawn by
                    // `render_environment`; inline the name is just noise.
                    "begin" | "end" => {
                        skip_spaces(&mut chars);
                        let _ = read_group_or_token(&mut chars);
                    }
                    _ => {
                        if let Some(sym) = latex_symbol(&cmd) {
                            out.push_str(sym);
                        } else if latex_operator_word(&cmd) {
                            out.push_str(&cmd);
                        } else {
                            // Unknown command: show its name, never a stray `\`.
                            out.push_str(&cmd);
                        }
                    }
                }
            }
            '^' => {
                skip_spaces(&mut chars);
                let inner = read_group_or_token(&mut chars);
                let rendered = render_latex(&inner);
                if let Some(sup) = to_superscript(&rendered) {
                    out.push_str(&sup);
                } else if rendered.chars().count() == 1 {
                    out.push('^');
                    out.push_str(&rendered);
                } else {
                    out.push_str("^(");
                    out.push_str(&rendered);
                    out.push(')');
                }
            }
            '_' => {
                skip_spaces(&mut chars);
                let inner = read_group_or_token(&mut chars);
                let rendered = render_latex(&inner);
                if let Some(sub) = to_subscript(&rendered) {
                    out.push_str(&sub);
                } else if rendered.chars().count() == 1 {
                    out.push('_');
                    out.push_str(&rendered);
                } else {
                    out.push_str("_(");
                    out.push_str(&rendered);
                    out.push(')');
                }
            }
            '{' | '}' => {}
            '-' if chars.peek() == Some(&'>') => {
                chars.next();
                out.push('→');
            }
            _ => out.push(ch),
        }
    }
    out
}

fn skip_spaces(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    while chars.peek().is_some_and(|c| c.is_ascii_whitespace()) {
        chars.next();
    }
}

/// Whether a `\frac` side needs parentheses: only a top-level space or a
/// top-level `+`/`-` does (`N(N+1)` is already one term), so `\frac{N(N+1)}{2}`
/// does not collect a second pair of brackets.
fn needs_parens(text: &str) -> bool {
    let mut depth = 0i32;
    for ch in text.chars() {
        match ch {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            '+' | '-' if depth == 0 => return true,
            c if c.is_whitespace() && depth == 0 => return true,
            _ => {}
        }
    }
    false
}

fn read_group_or_token(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
    if chars.peek() == Some(&'{') {
        chars.next();
        let mut depth = 1usize;
        let mut buf = String::new();
        for ch in chars.by_ref() {
            match ch {
                '{' => {
                    depth += 1;
                    buf.push(ch);
                }
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                    buf.push(ch);
                }
                _ => buf.push(ch),
            }
        }
        buf
    } else if let Some(ch) = chars.next() {
        ch.to_string()
    } else {
        String::new()
    }
}

fn to_superscript(text: &str) -> Option<String> {
    text.chars()
        .map(|c| match c {
            '0' => Some('⁰'),
            '1' => Some('¹'),
            '2' => Some('²'),
            '3' => Some('³'),
            '4' => Some('⁴'),
            '5' => Some('⁵'),
            '6' => Some('⁶'),
            '7' => Some('⁷'),
            '8' => Some('⁸'),
            '9' => Some('⁹'),
            '+' => Some('⁺'),
            '-' => Some('⁻'),
            '=' => Some('⁼'),
            '(' => Some('⁽'),
            ')' => Some('⁾'),
            'a' => Some('ᵃ'),
            'b' => Some('ᵇ'),
            'c' => Some('ᶜ'),
            'd' => Some('ᵈ'),
            'e' => Some('ᵉ'),
            'f' => Some('ᶠ'),
            'g' => Some('ᵍ'),
            'h' => Some('ʰ'),
            'i' => Some('ⁱ'),
            'j' => Some('ʲ'),
            'k' => Some('ᵏ'),
            'l' => Some('ˡ'),
            'm' => Some('ᵐ'),
            'n' => Some('ⁿ'),
            'o' => Some('ᵒ'),
            'p' => Some('ᵖ'),
            'r' => Some('ʳ'),
            's' => Some('ˢ'),
            't' => Some('ᵗ'),
            'u' => Some('ᵘ'),
            'v' => Some('ᵛ'),
            'w' => Some('ʷ'),
            'x' => Some('ˣ'),
            'y' => Some('ʸ'),
            'z' => Some('ᶻ'),
            'A' => Some('ᴬ'),
            'B' => Some('ᴮ'),
            'D' => Some('ᴰ'),
            'E' => Some('ᴱ'),
            'G' => Some('ᴳ'),
            'H' => Some('ᴴ'),
            'I' => Some('ᴵ'),
            'J' => Some('ᴶ'),
            'K' => Some('ᴷ'),
            'L' => Some('ᴸ'),
            'M' => Some('ᴹ'),
            'N' => Some('ᴺ'),
            'O' => Some('ᴼ'),
            'P' => Some('ᴾ'),
            'R' => Some('ᴿ'),
            'T' => Some('ᵀ'),
            'U' => Some('ᵁ'),
            'V' => Some('ⱽ'),
            'W' => Some('ᵂ'),
            _ => None,
        })
        .collect()
}

fn to_subscript(text: &str) -> Option<String> {
    text.chars()
        .map(|c| match c {
            '0' => Some('₀'),
            '1' => Some('₁'),
            '2' => Some('₂'),
            '3' => Some('₃'),
            '4' => Some('₄'),
            '5' => Some('₅'),
            '6' => Some('₆'),
            '7' => Some('₇'),
            '8' => Some('₈'),
            '9' => Some('₉'),
            '+' => Some('₊'),
            '-' => Some('₋'),
            '=' => Some('₌'),
            '(' => Some('₍'),
            ')' => Some('₎'),
            'a' => Some('ₐ'),
            'e' => Some('ₑ'),
            'h' => Some('ₕ'),
            'i' => Some('ᵢ'),
            'j' => Some('ⱼ'),
            'k' => Some('ₖ'),
            'l' => Some('ₗ'),
            'm' => Some('ₘ'),
            'n' => Some('ₙ'),
            'o' => Some('ₒ'),
            'p' => Some('ₚ'),
            'r' => Some('ᵣ'),
            's' => Some('ₛ'),
            't' => Some('ₜ'),
            'u' => Some('ᵤ'),
            'v' => Some('ᵥ'),
            'x' => Some('ₓ'),
            _ => None,
        })
        .collect()
}

fn latex_symbol(cmd: &str) -> Option<&'static str> {
    Some(match cmd {
        "alpha" => "α",
        "beta" => "β",
        "gamma" => "γ",
        "delta" => "δ",
        "epsilon" | "varepsilon" => "ε",
        "zeta" => "ζ",
        "eta" => "η",
        "theta" | "vartheta" => "θ",
        "iota" => "ι",
        "kappa" => "κ",
        "lambda" => "λ",
        "mu" => "μ",
        "nu" => "ν",
        "xi" => "ξ",
        "pi" => "π",
        "rho" => "ρ",
        "sigma" => "σ",
        "tau" => "τ",
        "upsilon" => "υ",
        "phi" | "varphi" => "φ",
        "chi" => "χ",
        "psi" => "ψ",
        "omega" => "ω",
        "Gamma" => "Γ",
        "Delta" => "Δ",
        "Theta" => "Θ",
        "Lambda" => "Λ",
        "Xi" => "Ξ",
        "Pi" => "Π",
        "Sigma" => "Σ",
        "Phi" => "Φ",
        "Psi" => "Ψ",
        "Omega" => "Ω",
        "times" => "×",
        "div" => "÷",
        "cdot" => "·",
        "pm" => "±",
        "mp" => "∓",
        "leq" | "le" => "≤",
        "geq" | "ge" => "≥",
        "neq" | "ne" => "≠",
        "approx" => "≈",
        "equiv" => "≡",
        "sim" => "∼",
        "propto" => "∝",
        "infty" => "∞",
        "sum" => "∑",
        "prod" => "∏",
        "int" => "∫",
        "partial" => "∂",
        "nabla" => "∇",
        "in" => "∈",
        "notin" => "∉",
        "subset" => "⊂",
        "subseteq" => "⊆",
        "supset" => "⊃",
        "supseteq" => "⊇",
        "cup" => "∪",
        "cap" => "∩",
        "emptyset" | "varnothing" => "∅",
        "forall" => "∀",
        "exists" => "∃",
        "neg" => "¬",
        "land" => "∧",
        "lor" => "∨",
        "to" | "rightarrow" => "→",
        "leftarrow" => "←",
        "leftrightarrow" => "↔",
        "Rightarrow" | "implies" => "⇒",
        "Leftarrow" => "⇐",
        "Leftrightarrow" | "iff" => "⇔",
        "mapsto" => "↦",
        "ldots" | "cdots" | "dots" => "…",
        "degree" => "°",
        "angle" => "∠",
        "perp" => "⊥",
        "parallel" => "∥",
        "star" => "★",
        "top" => "T",
        "bot" => "⊥",
        "measuredangle" => "∠",
        "vdots" => "⋮",
        "ddots" => "⋱",
        "ldotp" => ".",
        "mid" | "vert" => "|",
        "Vert" | "lVert" | "rVert" => "∥",
        "langle" => "⟨",
        "rangle" => "⟩",
        "lceil" => "⌈",
        "rceil" => "⌉",
        "lfloor" => "⌊",
        "rfloor" => "⌋",
        "hat" | "widehat" => "^",
        "bar" | "overline" => "‾",
        "vec" | "overrightarrow" => "→",
        "tilde" | "widetilde" => "~",
        "dot" => "˙",
        "ddot" => "¨",
        "prime" => "′",
        "circ" => "∘",
        "bullet" => "•",
        "oplus" => "⊕",
        "otimes" => "⊗",
        "wedge" => "∧",
        "vee" => "∨",
        "setminus" => "∖",
        "cong" => "≅",
        "simeq" => "≃",
        "ll" => "≪",
        "gg" => "≫",
        "sqcup" => "⊔",
        "sqcap" => "⊓",
        "colon" => ":",
        "quad" => "  ",
        "qquad" => "    ",
        _ => return None,
    })
}

/// Function names and operators that typeset as their own word (upright), so
/// `\sin x` never spends a column on a backslash.
fn latex_operator_word(cmd: &str) -> bool {
    matches!(
        cmd,
        "sin"
            | "cos"
            | "tan"
            | "cot"
            | "sec"
            | "csc"
            | "arcsin"
            | "arccos"
            | "arctan"
            | "sinh"
            | "cosh"
            | "tanh"
            | "log"
            | "ln"
            | "lg"
            | "exp"
            | "lim"
            | "max"
            | "min"
            | "sup"
            | "inf"
            | "det"
            | "dim"
            | "ker"
            | "deg"
            | "gcd"
            | "lcm"
            | "arg"
            | "hom"
            | "mod"
            | "bmod"
            | "Pr"
    )
}
