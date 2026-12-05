//! `bash_session` 工具的 `input` 记法（`docs/tools/interactive-shell.md`）：
//! 普通文本里夹着**尖括号包起来的按键名**——`<Enter>`、`<C-c>`、`<Up>`、
//! `<F5>`——解析成 [`InputPart`]，再编码成终端为它们发送的字节。
//!
//! 为什么要这套记法而不是转义码：模型在 JSON 字符串里写 `\u0003` 并不可靠，
//! 但对 Vim/tmux 的键名很熟；而且同一个字符串能把打字与按键交替起来——
//! `ihello<Esc>:wq<Enter>`。
//!
//! 解析分两遍，因为模型表达“Enter”的方式不止一种：
//!
//! 1. **记法**：`<Enter>`、`<C-c>`、`<M-x>`、`<S-Up>`、`<F5>`——大小写不敏感，
//!    常见别名都认（`<CR>`、`<RETURN>`、`<Esc>`、`<BS>`、`<PgUp>`……）。名字
//!    对不上的尖括号按原文保留，所以 `a<b`、`<div>`、`if a<b and c>d:` 仍是
//!    普通文本。
//! 2. **转义**：模型有时会多转义一层，`\n` 以两个字符到达。仅当整段输入里
//!    没有一处记法、且它以转义的控制字符结尾时，才把它当作被转义的文本，
//!    还原一次（`\n`、`\r`、`\t`、`\e`、`\xNN`、`\uNNNN`）；否则 `print("a\nb")`
//!    会被悄悄改写。
//!
//! 另外还有三种补偿，都是线上真实故障换来的：HTML 转义过的输入
//! （`&lt;Esc&gt;`）、只由 `^O` 这类程序自述键名组成的输入，以及模型在
//! `<Enter>` 后按 JSON 版式留下的换行（`line<Enter>\n` 不该多按一次回车）。

use std::time::Duration;

/// 一个命名键——`<Enter>`、`<C-c>`、`<Up>`——或带修饰键的版本。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    Enter,
    Tab,
    /// Shift+Tab：`<S-Tab>`、`<BTab>`。
    BackTab,
    Esc,
    Space,
    Backspace,
    Delete,
    Insert,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    /// `F1`–`F12`。
    F(u8),
    /// `Ctrl+` 一个字节——字母、`@[\]^_?` 或空格。
    Ctrl(u8),
    /// Alt 前缀的字符——xterm 在字符前加 ESC。
    Alt(char),
    /// 带修饰键的特殊键（`C-Left`、`S-Up`、`M-F7`），修饰位按 xterm 编号。
    Modified(Special, u8),
}

/// 带修饰键的特殊键，名字与 [`Key::Modified`] 的修饰位分开保存。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Special {
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    F(u8),
}

impl Special {
    /// xterm 的序列：`ESC [ {code} ; {mods+1} {last}`，`code` 即这里的第一项。
    fn sequence(self) -> (u8, char) {
        match self {
            Self::Up => (1, 'A'),
            Self::Down => (1, 'B'),
            Self::Right => (1, 'C'),
            Self::Left => (1, 'D'),
            Self::Home => (1, 'H'),
            Self::End => (1, 'F'),
            Self::PageUp => (5, '~'),
            Self::PageDown => (6, '~'),
            Self::Insert => (2, '~'),
            Self::Delete => (3, '~'),
            Self::F(n @ 1..=4) => (1, char::from(b'O' + n)),
            Self::F(n) => (function_code(n), '~'),
        }
    }

    /// 规范记法里的名字（`PageDown`、`F5`）。
    fn name(self) -> String {
        match self {
            Self::Up => "Up".into(),
            Self::Down => "Down".into(),
            Self::Left => "Left".into(),
            Self::Right => "Right".into(),
            Self::Home => "Home".into(),
            Self::End => "End".into(),
            Self::PageUp => "PageUp".into(),
            Self::PageDown => "PageDown".into(),
            Self::Insert => "Insert".into(),
            Self::Delete => "Del".into(),
            Self::F(n) => format!("F{n}"),
        }
    }
}

/// `F5`–`F12` 在 xterm 里的数字（`F1`–`F4` 走 `SS3`，不走这条）。
const fn function_code(n: u8) -> u8 {
    match n {
        5 => 15,
        // F6–F10 连号。
        6..=10 => n + 11,
        // F11、F12——以及调用方自行构造的编号，按同一公式延续，避免 panic。
        _ => n + 12,
    }
}

/// 一次输入里的一段：文本，或一个按键。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputPart {
    /// 按原文输入的文本。
    Text(String),
    /// 一个命名键。
    Key(Key),
}

/// 一次写入，以及写完之后要等多久才写下一段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputChunk {
    pub bytes: Vec<u8>,
    pub then: Pace,
}

/// 一次写入之后，写入方该做什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pace {
    /// 读走程序的输出，然后继续——普通输入。
    Read,
    /// 单独一个 Esc：再等 [`ESC_PAUSE`]，免得被读成下一个键的 Alt 前缀。
    Esc,
    /// 没有下一段了。
    Last,
}

/// 一次写入之后等程序读它的时间。
pub const KEY_READ_WAIT: Duration = Duration::from_secs(1);

/// 两次写入之间的间隔。
pub const KEY_PAUSE: Duration = Duration::from_millis(20);

/// 单个 Esc 之后的额外等待：Vim 会把 `ESC :` 在超时内读成 Alt+:。
pub const ESC_PAUSE: Duration = Duration::from_millis(150);

/// 按键逐个写入时，文本最多多长（字符数）——再长就是输入内容，不是按键。
pub const TYPED_TEXT_MAX: usize = 64;

/// 尖括号里允许的最大名字长度——`<PageDown>` 这类最长也就这么长。
const MAX_KEY_NAME: usize = 24;

/// 这组写入最多会花多久：写入方在相邻两次之间可能做的每一次等待
/// （[`Pace`]）。写入方会说明自己何时结束，实际几乎总是远早于此。
#[must_use]
pub fn typing_bound(chunks: &[InputChunk]) -> Duration {
    chunks
        .iter()
        .map(|chunk| match chunk.then {
            Pace::Last => Duration::ZERO,
            Pace::Read => KEY_READ_WAIT + KEY_PAUSE,
            Pace::Esc => KEY_READ_WAIT + KEY_PAUSE + ESC_PAUSE,
        })
        .sum()
}

/// 解析 `input`：记法、HTML 转义、多转义一层、程序自述的 `^X`，按模块文档
/// 的优先级依次尝试。
#[must_use]
pub fn parse_input(input: &str) -> Vec<InputPart> {
    let unescaped = html_escaped(input).then(|| unescape_html(input));
    let source = unescaped.as_deref().unwrap_or(input);
    let parts = split_keys(source);
    let notation = parts.iter().any(|part| matches!(part, InputPart::Key(_)));
    let caret = (!notation).then(|| caret_keys(source)).flatten();
    if let Some(keys) = caret {
        return keys;
    }
    match (!notation).then(|| undo_double_escape(source)).flatten() {
        Some(text) => split_keys(&text),
        None => without_layout_newlines(parts),
    }
}

/// 模型会不会把裸键名当成输入——`F3`、`Esc`、`PageDown`、`Ctrl+C`——在
/// **全屏**程序上把整段输入读成一个按键？只接受不可能是一个词的名字：
/// 功能键（大写 `F` 开头）、`Esc`/`PageUp`/`PageDown`，以及以修饰前缀开头的
/// 键。`end`、`return`、`tab` 这类全屏编辑器可能真的要输入的字，一律返回
/// `None`。
#[must_use]
pub fn bare_key(input: &str) -> Option<Key> {
    const MODIFIERS: [&str; 8] = [
        "ctrl+", "ctrl-", "alt+", "alt-", "shift+", "shift-", "meta+", "meta-",
    ];
    let name = input.trim();
    let lower = name.to_ascii_lowercase();
    let unmistakable = matches!(
        lower.as_str(),
        "esc" | "escape" | "pageup" | "pagedown" | "pgup" | "pgdn"
    ) || (name.starts_with('F') && function_number(&lower).is_some())
        || MODIFIERS.iter().any(|prefix| lower.starts_with(prefix));
    if !unmistakable {
        return None;
    }
    match lookup(name)? {
        Named::Key(key) => Some(key),
        Named::Literal(_) => None,
    }
}

/// 整段输入只由程序自述的控制键组成——`^O^X`——时，把它读成按键。程序把
/// 快捷键打印成 `^X`，模型会照着写；每两个字符必须是一个 `^` 加一个非小写
/// 字母。
fn caret_keys(input: &str) -> Option<Vec<InputPart>> {
    let names = input.trim().as_bytes();
    if names.is_empty() || !names.len().is_multiple_of(2) {
        return None;
    }
    names
        .chunks(2)
        .map(|pair| {
            let [b'^', c] = pair else { return None };
            if c.is_ascii_lowercase() {
                return None;
            }
            let lower = char::from(*c).to_ascii_lowercase().to_string();
            control_byte(&lower).map(|byte| InputPart::Key(Key::Ctrl(byte)))
        })
        .collect()
}

/// 把多转义一层的文本还原一次——仅当输入里没有真的控制字符、且最后一个
/// 转义落在控制字符上。`print("a\nb")` 因此原样保留，`ls\n` 变成 `ls` 加
/// 一个 Enter。
fn undo_double_escape(input: &str) -> Option<String> {
    if input.chars().any(char::is_control) {
        return None;
    }
    let mut out = String::with_capacity(input.len());
    let mut ends_on_control = false;
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            ends_on_control = false;
            continue;
        }
        let Some((decoded, digits)) = decode_escape(&mut chars) else {
            out.push('\\');
            ends_on_control = false;
            continue;
        };
        // 吃掉转义的字母，以及 `\x`/`\u` 后面的数字。
        chars.next();
        for _ in 0..digits {
            chars.next();
        }
        out.push(decoded);
        ends_on_control = decoded.is_control();
    }
    ends_on_control.then_some(out)
}

/// 反斜杠之后的那一个转义：解码出的字符与它消耗的十六进制位数。
fn decode_escape(chars: &mut std::iter::Peekable<std::str::Chars>) -> Option<(char, usize)> {
    let (decoded, digits) = match chars.peek()? {
        'n' => ('\n', 0),
        'r' => ('\r', 0),
        't' => ('\t', 0),
        'e' => ('\u{1b}', 0),
        '\\' => ('\\', 0),
        '"' => ('"', 0),
        '\'' => ('\'', 0),
        'x' => (hex_escape(&mut chars.clone().skip(1), 2)?, 2),
        'u' => (hex_escape(&mut chars.clone().skip(1), 4)?, 4),
        _ => return None,
    };
    Some((decoded, digits))
}

/// 读 `digits` 位十六进制并转成字符；位数不够或不是十六进制则为 `None`。
fn hex_escape(chars: &mut impl Iterator<Item = char>, digits: usize) -> Option<char> {
    let hex: String = chars.take(digits).collect();
    if hex.len() != digits || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    char::from_u32(u32::from_str_radix(&hex, 16).ok()?)
}

/// 去掉模型在 `<Enter>` 后按 JSON 版式留下的换行：`line<Enter>\n` 里那个
/// `\n` 是排版，不是又一次回车。仅当整段输入里每一处换行都紧跟在 Enter
/// 之后时才这么做；否则 `line<Enter>\n\n`（两个换行是故意的）保持原样。
fn without_layout_newlines(parts: Vec<InputPart>) -> Vec<InputPart> {
    let follows_enter: Vec<bool> = (0..parts.len())
        .map(|i| i > 0 && parts[i - 1] == InputPart::Key(Key::Enter))
        .collect();
    let mut stripped_any = false;
    for (i, part) in parts.iter().enumerate() {
        let InputPart::Text(text) = part else {
            continue;
        };
        let rest = if follows_enter[i] {
            match layout_break(text) {
                Some(rest) => {
                    stripped_any = true;
                    rest
                }
                None => text.as_str(),
            }
        } else {
            text.as_str()
        };
        if rest.contains(['\n', '\r']) {
            return parts;
        }
    }
    if !stripped_any {
        return parts;
    }
    let mut out = Vec::with_capacity(parts.len());
    for (i, part) in parts.into_iter().enumerate() {
        match part {
            InputPart::Text(text) if follows_enter[i] => {
                let rest = layout_break(&text).unwrap_or(&text);
                if !rest.is_empty() {
                    out.push(InputPart::Text(rest.to_string()));
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// 文本开头的一个换行（`\r\n`、`\n`、`\r`），返回其后的部分。
fn layout_break(text: &str) -> Option<&str> {
    ["\r\n", "\n", "\r"]
        .iter()
        .find_map(|brk| text.strip_prefix(brk))
}

/// 模型是否把输入**HTML 转义**了——`&lt;Esc&gt;` 代指 `<Esc>`，有部署把
/// 工具参数里每个 `<`、`>` 都这么转。只有转义后的**键名**能说明这一点：
/// `&lt;div&gt;` 与 `a &lt; b` 是作者真想输入 HTML。
#[must_use]
pub fn html_escaped(input: &str) -> bool {
    let mut rest = input;
    while let Some(open) = rest.find("&lt;") {
        let after = &rest[open + "&lt;".len()..];
        let name_end = after.find("&gt;").filter(|&close| close <= MAX_KEY_NAME);
        let names_a_key =
            name_end.is_some_and(|close| matches!(lookup(&after[..close]), Some(Named::Key(_))));
        if names_a_key {
            return true;
        }
        rest = after;
    }
    false
}

/// 去掉一层 HTML 转义；`&amp;` 最后处理，于是 `&amp;lt;` 留作 `&lt;`。
fn unescape_html(input: &str) -> String {
    input
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// 记法这一遍：把文本按命名键切开。
fn split_keys(input: &str) -> Vec<InputPart> {
    let mut parts = Vec::new();
    let mut text = String::new();
    let mut rest = input;
    while let Some(open) = rest.find('<') {
        text.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        match named_at(after) {
            Some((close, Named::Literal(c))) => {
                text.push(c);
                rest = &after[close + 1..];
            }
            Some((close, Named::Key(key))) => {
                if !text.is_empty() {
                    parts.push(InputPart::Text(std::mem::take(&mut text)));
                }
                parts.push(InputPart::Key(key));
                rest = &after[close + 1..];
            }
            None => {
                text.push('<');
                rest = after;
            }
        }
    }
    text.push_str(rest);
    if !text.is_empty() {
        parts.push(InputPart::Text(text));
    }
    parts
}

/// 尖括号内 `after` 的收尾位置与它代表的东西；不是一个键名则为 `None`。
fn named_at(after: &str) -> Option<(usize, Named)> {
    let close = after.find('>').filter(|&close| close <= MAX_KEY_NAME)?;
    Some((close, lookup(&after[..close])?))
}

/// 括号里的名字代表什么：一个按键，或（`<lt>`）按原文输入的一个字符。
enum Named {
    Key(Key),
    Literal(char),
}

/// 名字对应的键，大小写不敏感；什么都不指的名字返回 `None`（于是按原文
/// 输入）。
fn lookup(name: &str) -> Option<Named> {
    let lower = name.to_ascii_lowercase();
    if lower == "lt" {
        return Some(Named::Literal('<'));
    }
    if let Some((_, key)) = NAMED_KEYS.iter().find(|(spelling, _)| *spelling == lower) {
        return Some(Named::Key(*key));
    }
    modified(name, &lower).map(Named::Key)
}

/// 不需要修饰键就能写的键名与别名。
const NAMED_KEYS: &[(&str, Key)] = &[
    ("enter", Key::Enter),
    ("return", Key::Enter),
    ("cr", Key::Enter),
    ("ret", Key::Enter),
    ("tab", Key::Tab),
    ("s-tab", Key::BackTab),
    ("btab", Key::BackTab),
    ("backtab", Key::BackTab),
    ("esc", Key::Esc),
    ("escape", Key::Esc),
    ("space", Key::Space),
    ("spc", Key::Space),
    ("bs", Key::Backspace),
    ("backspace", Key::Backspace),
    ("bspace", Key::Backspace),
    ("del", Key::Delete),
    ("delete", Key::Delete),
    ("ins", Key::Insert),
    ("insert", Key::Insert),
    ("up", Key::Up),
    ("down", Key::Down),
    ("left", Key::Left),
    ("right", Key::Right),
    ("home", Key::Home),
    ("end", Key::End),
    ("pageup", Key::PageUp),
    ("pgup", Key::PageUp),
    ("ppage", Key::PageUp),
    ("pagedown", Key::PageDown),
    ("pgdn", Key::PageDown),
    ("npage", Key::PageDown),
];

/// 修饰位，按 xterm 在按键序列里的编号（序列里写 `1 +` 这个值）。
const SHIFT: u8 = 1;
const ALT: u8 = 2;
const CTRL: u8 = 4;

/// 键名前缀的写法与它代表的修饰位；顺序即剥离顺序。
const MODIFIER_PREFIXES: [(&str, u8); 13] = [
    ("shift+", SHIFT),
    ("shift-", SHIFT),
    ("s-", SHIFT),
    ("ctrl+", CTRL),
    ("ctrl-", CTRL),
    ("c-", CTRL),
    ("^", CTRL),
    ("meta+", ALT),
    ("meta-", ALT),
    ("alt+", ALT),
    ("alt-", ALT),
    ("a-", ALT),
    ("m-", ALT),
];

/// 名字里带数字或修饰键的键：`F1`–`F12`，以及任意修饰前缀组合下的键或
/// 字符——`C-x`/`Ctrl-x`/`Ctrl+x`/`^x`、`M-x`/`Alt-x`/`A-x`/`Meta-x`、
/// `S-Up`/`Shift+Up`，顺序随意（`<C-S-Left>`）。`name` 是原始拼写（Alt 键
/// 保留字符大小写），`lower` 是其余匹配都用的小写形式。
fn modified(name: &str, lower: &str) -> Option<Key> {
    if let Some(n) = function_number(lower) {
        return Some(Key::F(n));
    }
    let mut mods = 0u8;
    let mut at = 0;
    loop {
        let rest = &lower[at..];
        let Some((prefix, bit)) = MODIFIER_PREFIXES
            .iter()
            .find(|(prefix, _)| rest.len() > prefix.len() && rest.starts_with(prefix))
        else {
            break;
        };
        mods |= bit;
        at += prefix.len();
    }
    if mods == 0 {
        return None;
    }
    let base = &lower[at..];
    if let Some(special) = special_key(base) {
        return Some(Key::Modified(special, mods));
    }
    // 只发一个字节的键：Alt 在它前面加 ESC，Shift 不改变终端发送的字节；
    // 但 Ctrl+Backspace 是 `^H`、Ctrl+Space 是 `^@`，Shift+Tab 另有序列。
    if let Some(c) = single_byte_key(base, mods) {
        return Some(match c {
            _ if mods & ALT != 0 => Key::Alt(c),
            '\t' if mods & SHIFT != 0 => Key::BackTab,
            '\r' => Key::Enter,
            '\t' => Key::Tab,
            '\u{7f}' => Key::Backspace,
            '\u{1b}' => Key::Esc,
            ' ' => Key::Space,
            other => Key::Ctrl(other as u8),
        });
    }
    // 普通字符：Shift 变大写，Ctrl 变控制字节，Alt 在前面加 ESC——单独
    // Shift 只是那个字符本身。
    let mut chars = name[at..].chars();
    let c = chars.next()?;
    if chars.next().is_some() || mods == SHIFT {
        return None;
    }
    let c = if mods & SHIFT == 0 {
        c
    } else {
        c.to_ascii_uppercase()
    };
    let c = if mods & CTRL == 0 {
        c
    } else {
        char::from(control_byte(&c.to_ascii_lowercase().to_string())?)
    };
    Some(if mods & ALT != 0 {
        Key::Alt(c)
    } else {
        Key::Ctrl(c as u8)
    })
}

/// `F1`–`F12` 的编号，来自小写名字。
fn function_number(lower: &str) -> Option<u8> {
    let n: u8 = lower.strip_prefix('f')?.parse().ok()?;
    (1..=12).contains(&n).then_some(n)
}

/// 小写 `name` 指的特殊键，供修饰键包裹。
fn special_key(name: &str) -> Option<Special> {
    Some(match name {
        "up" => Special::Up,
        "down" => Special::Down,
        "left" => Special::Left,
        "right" => Special::Right,
        "home" => Special::Home,
        "end" => Special::End,
        "pageup" | "pgup" | "ppage" => Special::PageUp,
        "pagedown" | "pgdn" | "npage" => Special::PageDown,
        "ins" | "insert" => Special::Insert,
        "del" | "delete" => Special::Delete,
        _ => return function_number(name).map(Special::F),
    })
}

/// 只发一个字节的基础键，按修饰位选出的字节。
fn single_byte_key(base: &str, mods: u8) -> Option<char> {
    match base {
        "enter" | "return" | "cr" | "ret" => Some('\r'),
        "tab" => Some('\t'),
        "bs" | "backspace" | "bspace" => Some(if mods & CTRL == 0 { '\u{7f}' } else { '\u{8}' }),
        "esc" | "escape" => Some('\u{1b}'),
        "space" | "spc" => Some(if mods & CTRL == 0 { ' ' } else { '\0' }),
        _ => None,
    }
}

/// `Ctrl+{rest}` 产生的控制字节——字母（不分大小写）、`@[\]^_?` 之一，或
/// `space`。
fn control_byte(rest: &str) -> Option<u8> {
    if rest == "space" {
        return Some(0x00);
    }
    let mut chars = rest.chars();
    let c = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    match c {
        'a'..='z' => Some(c as u8 - b'a' + 1),
        '@' => Some(0x00),
        '[' => Some(0x1b),
        '\\' => Some(0x1c),
        ']' => Some(0x1d),
        '^' => Some(0x1e),
        '_' => Some(0x1f),
        '?' => Some(0x7f),
        _ => None,
    }
}

/// 程序设置的、会改变按键字节形态的终端模式（[`encode`]）——从模拟屏幕上
/// 读出来。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Modes {
    /// 光标键模式（DECCKM）：方向键与 Home/End 用 `ESC O x`。
    pub app_cursor: bool,
    /// 括号粘贴（模式 2004）：程序借此区分粘贴文本与按键。
    pub bracketed_paste: bool,
    /// 备用屏幕：全屏程序，可能一次读一个键。
    pub full_screen: bool,
    /// 非规范模式：程序（菜单、`top`、行编辑器）逐键读，或者中继替它逐键读。
    pub key_by_key: bool,
    /// 就会话所能判断的，谁在读。
    pub reader: Reader,
}

/// 读终端的程序——前台程序——在多大程度上决定文本如何到达
/// （[`encode`]）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Reader {
    /// 没人点名：没有进程表可查，或是中继（sudo、ssh、`docker exec -it`），
    /// 远端可能跑任何东西。
    #[default]
    Unknown,
    /// shell：逐行运行输入，启动程序的哪一行之后的输入归那个程序读。
    Shell,
    /// 其他程序——编辑器、REPL、菜单。
    Program,
}

impl Reader {
    /// 前台程序名（`/proc/PID/comm`）对应的读者。
    #[must_use]
    pub fn of(program: &str) -> Self {
        const SHELLS: [&str; 20] = [
            "sh", "bash", "dash", "zsh", "fish", "ksh", "ksh93", "mksh", "pdksh", "oksh", "yash",
            "ash", "busybox", "tcsh", "csh", "nu", "elvish", "xonsh", "pwsh", "osh",
        ];
        const RELAYS: [&str; 22] = [
            "sudo",
            "su",
            "doas",
            "run0",
            "pkexec",
            "ssh",
            "mosh-client",
            "telnet",
            "docker",
            "podman",
            "nerdctl",
            "kubectl",
            "oc",
            "lxc",
            "incus",
            "machinectl",
            "systemd-run",
            "script",
            "tmux",
            "screen",
            "socat",
            "expect",
        ];
        if program.is_empty() || RELAYS.contains(&program) {
            Self::Unknown
        } else if SHELLS.contains(&program) {
            Self::Shell
        } else {
            Self::Program
        }
    }
}

/// 把 `parts` 编码成终端发送的字节，按要分几次写（见模块文档）。终端上的
/// Enter 是 `\r`，所以输入文本里的换行也发成 `\r`（`\r\n` 只算一个）——规范
/// 模式会把它变回 `\n`，原始模式的程序（菜单、编辑器）要的也是它。
///
/// `modes` 是程序的：光标键模式下方向键与 Home/End 是 `ESC O x`，否则
/// `ESC [ x`；括号粘贴模式下，带缩进行的文本作为一次粘贴发送
/// （`paste_split`）——绝不发给 shell；读者不明时只在备用屏幕上发。逐键读的
/// 程序、或备用屏幕上，不超过 [`TYPED_TEXT_MAX`] 的文本逐字符发送。
#[must_use]
pub fn encode(parts: &[InputPart], modes: Modes) -> Vec<InputChunk> {
    let pastes = pastes_allowed(modes);
    // 被 `<Enter>` 分开的行也是行：同一个字节，对收粘贴的程序也是同一次
    // 粘贴。
    let merged = pastes.then(|| enters_as_newlines(parts));
    let parts = merged.as_deref().unwrap_or(parts);
    let mut writes = Writes::default();
    for part in parts {
        match part {
            InputPart::Text(text) => text_writes(text, modes, pastes, &mut writes),
            InputPart::Key(key) => {
                let (bytes, pace) = key_write(*key, modes.app_cursor);
                writes.add(bytes, pace);
            }
        }
    }
    writes.finish()
}

/// 一次编码过程中累积的写入。
#[derive(Default)]
struct Writes {
    chunks: Vec<InputChunk>,
}

impl Writes {
    /// 记一次非空写入。
    fn add(&mut self, bytes: Vec<u8>, then: Pace) {
        if !bytes.is_empty() {
            self.chunks.push(InputChunk { bytes, then });
        }
    }

    /// 最后一次写入之后没有东西可等。
    fn finish(mut self) -> Vec<InputChunk> {
        if let Some(last) = self.chunks.last_mut() {
            last.then = Pace::Last;
        }
        self.chunks
    }
}

/// 这个模式组合下，文本能否作为粘贴发送：只能发给会插入它的程序——绝不
/// 发给会逐行运行的 shell；读者不明时，只有编辑器的全屏可以。
fn pastes_allowed(modes: Modes) -> bool {
    if !modes.bracketed_paste {
        return false;
    }
    match modes.reader {
        Reader::Shell => false,
        Reader::Program => true,
        Reader::Unknown => modes.full_screen,
    }
}

/// 一段文本的写入：粘贴、逐字符、或整段一次。
fn text_writes(text: &str, modes: Modes, pastes: bool, writes: &mut Writes) {
    let mut bytes = Vec::new();
    if let Some((first, pasted, enter)) = paste_split(text).filter(|_| pastes) {
        push_text(&mut bytes, first);
        bytes.extend_from_slice(PASTE_START);
        // 粘贴不能提前结束自己。
        push_text(&mut bytes, &pasted.replace("\u{1b}[201~", ""));
        bytes.extend_from_slice(PASTE_END);
        if enter {
            bytes.push(b'\r');
        }
        writes.add(bytes, Pace::Read);
        return;
    }
    push_text(&mut bytes, text);
    let paced = (modes.full_screen || modes.key_by_key) && text.chars().count() <= TYPED_TEXT_MAX;
    if !paced {
        writes.add(bytes, Pace::Read);
        return;
    }
    for c in String::from_utf8_lossy(&bytes).chars() {
        let mut buf = [0u8; 4];
        writes.add(c.encode_utf8(&mut buf).as_bytes().to_vec(), Pace::Read);
    }
}

/// 一个按键的字节与随后的节奏。
fn key_write(key: Key, app_cursor: bool) -> (Vec<u8>, Pace) {
    let then = if key == Key::Esc {
        Pace::Esc
    } else {
        Pace::Read
    };
    (key_bytes(key, app_cursor), then)
}

/// `parts` 里每个 `<Enter>` 都折进周围的文本，变成换行——[`encode`] 把它
/// 发成同一个 `\r`——于是 `def f():<Enter>    return 1<Enter>` 被看成它本来的
/// 那几行。
fn enters_as_newlines(parts: &[InputPart]) -> Vec<InputPart> {
    let mut out = Vec::with_capacity(parts.len());
    let mut text = String::new();
    for part in parts {
        match part {
            InputPart::Text(run) => text.push_str(run),
            InputPart::Key(Key::Enter) => text.push('\n'),
            InputPart::Key(key) => {
                if !text.is_empty() {
                    out.push(InputPart::Text(std::mem::take(&mut text)));
                }
                out.push(InputPart::Key(*key));
            }
        }
    }
    if !text.is_empty() {
        out.push(InputPart::Text(text));
    }
    out
}

/// 终端在括号粘贴模式下包住粘贴文本的开头（2004）。
const PASTE_START: &[u8] = b"\x1b[200~";
/// 见 [`PASTE_START`]。
const PASTE_END: &[u8] = b"\x1b[201~";

/// 带缩进行的文本如何到达收粘贴的程序：第一行照打，其余行作为一次粘贴，
/// 以及文本是否以换行结束（是则在粘贴后补一个 Enter）。不需要粘贴的文本
/// 返回 `None`：只有一行，或第一行之后没有带缩进的行。
///
/// 为什么要粘贴：编辑器或 REPL 的自动缩进会给换行后的每一行再加上自己的
/// 缩进，于是逐行输入的代码变成阶梯状；粘贴则按原样插入，人正是这么把代码
/// 放进去的。第一行照打，是为了让文本前面的命令（Vim 的 `i`）仍是命令；
/// 没有带缩进行的文本（Vim 的 `:%s/a/b/\n:wq\n`、提示的回答、shell 命令）
/// 是要执行的按键，照打。
fn paste_split(text: &str) -> Option<(&str, &str, bool)> {
    let first_break = text.find(['\n', '\r'])?;
    let (first, after) = text.split_at(first_break);
    let indented = after
        .split(['\n', '\r'])
        .any(|line| line.starts_with([' ', '\t']));
    if !indented {
        return None;
    }
    if let Some(body) = after.strip_suffix("\r\n") {
        return Some((first, body, true));
    }
    if let Some(body) = after.strip_suffix(['\n', '\r']) {
        return Some((first, body, true));
    }
    Some((first, after, false))
}

/// 输入文本的终端字节：每种行尾（`\n`、`\r\n`、单独的 `\r`）都变成 Enter
/// 的 `\r`。
fn push_text(bytes: &mut Vec<u8>, text: &str) {
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                bytes.push(b'\r');
            }
            '\n' => bytes.push(b'\r'),
            c => {
                let mut buf = [0u8; 4];
                bytes.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
        }
    }
}

/// 一个按键发送的字节（xterm 的编码）。
fn key_bytes(key: Key, app_cursor: bool) -> Vec<u8> {
    let cursor = |last: u8| -> Vec<u8> {
        if app_cursor {
            vec![0x1b, b'O', last]
        } else {
            vec![0x1b, b'[', last]
        }
    };
    match key {
        Key::Enter => b"\r".to_vec(),
        Key::Tab => b"\t".to_vec(),
        Key::BackTab => b"\x1b[Z".to_vec(),
        Key::Esc => b"\x1b".to_vec(),
        Key::Space => b" ".to_vec(),
        Key::Backspace => b"\x7f".to_vec(),
        Key::Delete => b"\x1b[3~".to_vec(),
        Key::Insert => b"\x1b[2~".to_vec(),
        Key::Up => cursor(b'A'),
        Key::Down => cursor(b'B'),
        Key::Right => cursor(b'C'),
        Key::Left => cursor(b'D'),
        Key::Home => cursor(b'H'),
        Key::End => cursor(b'F'),
        Key::PageUp => b"\x1b[5~".to_vec(),
        Key::PageDown => b"\x1b[6~".to_vec(),
        Key::F(n @ 1..=4) => vec![0x1b, b'O', b'O' + n],
        Key::F(n) => format!("\x1b[{}~", function_code(n)).into_bytes(),
        Key::Ctrl(byte) => vec![byte],
        Key::Alt(c) => {
            let mut bytes = vec![0x1b];
            let mut buf = [0u8; 4];
            bytes.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            bytes
        }
        // 带修饰键的键始终用 CSI 形式：光标键模式只改裸方向键。
        Key::Modified(special, mods) => {
            let (code, last) = special.sequence();
            format!("\x1b[{code};{}{last}", mods + 1).into_bytes()
        }
    }
}

/// 输入是否恰好是一个 `<C-c>`——中断。没有终端的 shell 也认它（作为发给
/// 进程组的 `SIGINT`），且无需任何审批（`docs/tools/interactive-shell.md`）。
#[must_use]
pub fn is_interrupt(parts: &[InputPart]) -> bool {
    match parts {
        [InputPart::Key(Key::Ctrl(byte))] => *byte == 0x03,
        [InputPart::Text(text)] => text == "\u{3}",
        _ => false,
    }
}

/// 输入是否停在**普通文本**上——后面没有 Enter？在整行读取的终端里，这样的
/// 文本还留在正在编辑的行里，没有到达程序：会话报告会说出来，因为忘了
/// Enter 的模型看到屏幕上的回答，会以为已经提交。
#[must_use]
pub fn leaves_line_open(parts: &[InputPart]) -> bool {
    matches!(parts.last(), Some(InputPart::Text(text)) if !text.ends_with(['\n', '\r']))
}

/// 这些字节能到达**整行读取**的程序吗？规范模式下，终端把正在编辑的行留到
/// Enter（`\r`、`\n`）提交，只对信号键（`^C`、`^Z`、`^\`）与文件结束
/// （`^D`）立即动作；文本、Backspace、方向键都留在行里。所以没按 Enter 的
/// 密码还没有到 `sudo` 手里。
#[must_use]
pub fn reaches_line_reader(bytes: &[u8]) -> bool {
    bytes
        .iter()
        .any(|byte| matches!(byte, b'\r' | b'\n' | 0x03 | 0x04 | 0x1a | 0x1c))
}

/// 这些字节是否**提交**了正在编辑的行——一个 Enter（`\r`、`\n`）——而不是
/// 把文本留在行上或中断读取？它决定在提示符下输入的密码算不算交出去了
/// （`pty::session`）。
#[must_use]
pub fn submits_line(bytes: &[u8]) -> bool {
    bytes.iter().any(|byte| matches!(byte, b'\r' | b'\n'))
}

/// 输入结束时留在正在编辑的行上的文本——最后一个 Enter 之后的那一行，去掉
/// 尾随空格——或者，输入停在按键/Enter 上（[`leaves_line_open`]）或全是空白
/// 时为 `None`。行编辑器（REPL 的 readline）会在提示符后回显它并一直留着，
/// 直到 Enter：会话报告在光标处找它。
#[must_use]
pub fn typed_tail(parts: &[InputPart]) -> Option<&str> {
    if !leaves_line_open(parts) {
        return None;
    }
    let InputPart::Text(text) = parts.last()? else {
        return None;
    };
    let line = text.rsplit(['\n', '\r']).next().unwrap_or(text).trim_end();
    (!line.trim_start().is_empty()).then_some(line)
}

/// 从输入文本里删掉终端**写给**程序、而键盘不会发送的代码——颜色
/// （`ESC [ … m`）、模式切换（`ESC [ ? 25 h`）、擦除（`ESC [ 2 J`、
/// `ESC [ K`）——按原样（`\e[?25h`）交回，供报告说明它们被丢弃了。
///
/// 模型会从读过的终端资料里抄这些代码，而程序会把它们当按键：ESC 算一个
/// 键，其余被当成文本打进文件或命令行。终端确实会发送的代码保留：方向键、
/// 功能键、鼠标报告——它们的 `<` 标记了这是输入。
pub fn strip_output_codes(parts: &mut Vec<InputPart>) -> Vec<String> {
    let mut removed = Vec::new();
    for part in parts.iter_mut() {
        match part {
            InputPart::Text(text) if text.contains('\u{1b}') => {
                *text = strip_from_text(text, &mut removed);
            }
            _ => {}
        }
    }
    parts.retain(|part| !matches!(part, InputPart::Text(text) if text.is_empty()));
    removed
}

/// [`strip_output_codes`] 处理一段文本。
fn strip_from_text(text: &str, removed: &mut Vec<String>) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("\u{1b}[") {
        kept.push_str(&rest[..at]);
        let (len, last) = escape_run(&rest[at..]);
        let output_only =
            matches!(last, Some('h' | 'l' | 'm' | 'J' | 'K')) && !rest[at + 2..].starts_with('<');
        if output_only {
            removed.push(format!("\\e{}", &rest[at + 1..at + len]));
        } else {
            kept.push_str(&rest[at..at + len]);
        }
        rest = &rest[at + len..];
    }
    kept.push_str(rest);
    kept
}

/// 从 `rest`（以 `ESC [` 开头）读出一次转义序列的长度与它的终结字节。
fn escape_run(rest: &str) -> (usize, Option<char>) {
    let body = &rest[2..];
    // 参数字节（含私有标记）、中间字节、终结字节。
    let params = body
        .find(|c: char| !('\u{30}'..='\u{3f}').contains(&c))
        .unwrap_or(body.len());
    let inter = body[params..]
        .find(|c: char| !('\u{20}'..='\u{2f}').contains(&c))
        .map_or(body.len(), |n| params + n);
    let last = body[inter..].chars().next();
    (2 + inter + last.map_or(0, char::len_utf8), last)
}

/// `input` 在一行里的读法，给单元格标题或审批提示用：Enter 显示 `⏎`，
/// Tab 显示 `⇥`，其他控制字符显示 `^X`，每个命名键显示规范记法（`<Down>`、
/// `<C-c>`、`<M-x>`）。
#[must_use]
pub fn display_input(input: &str) -> String {
    let mut out = String::new();
    for part in parse_input(input) {
        match part {
            InputPart::Text(text) => push_display_text(&mut out, &text),
            InputPart::Key(key) => out.push_str(&key_name(key)),
        }
    }
    out
}

/// 文本在一行里的读法。
fn push_display_text(out: &mut String, text: &str) {
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' | '\n' => {
                if c == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push('⏎');
            }
            '\t' => out.push('⇥'),
            '\u{7f}' => out.push_str("^?"),
            c if (c as u32) < 0x20 => {
                out.push('^');
                out.push((c as u8 + b'@') as char);
            }
            c => out.push(c),
        }
    }
}

/// [`display_input`] 里一个按键的规范记法——Enter 与 Tab 用和文本相同的
/// 符号，于是 `x\n` 与 `x<Enter>` 读起来一样。
fn key_name(key: Key) -> String {
    let named = |name: &str| format!("<{name}>");
    match key {
        Key::Enter => "⏎".to_string(),
        Key::Tab => "⇥".to_string(),
        Key::BackTab => named("S-Tab"),
        Key::Esc => named("Esc"),
        Key::Space => named("Space"),
        Key::Backspace => named("BS"),
        Key::Delete => named("Del"),
        Key::Insert => named("Insert"),
        Key::Up => named("Up"),
        Key::Down => named("Down"),
        Key::Left => named("Left"),
        Key::Right => named("Right"),
        Key::Home => named("Home"),
        Key::End => named("End"),
        Key::PageUp => named("PageUp"),
        Key::PageDown => named("PageDown"),
        Key::F(n) => named(&format!("F{n}")),
        Key::Ctrl(byte) => named(&format!("C-{}", control_name(byte))),
        Key::Alt(c) => match c {
            '\r' => named("M-Enter"),
            '\t' => named("M-Tab"),
            '\u{7f}' => named("M-BS"),
            '\u{1b}' => named("M-Esc"),
            ' ' => named("M-Space"),
            c if u32::from(c) < 0x20 => named(&format!("C-M-{}", control_name(c as u8))),
            c => named(&format!("M-{c}")),
        },
        Key::Modified(special, mods) => {
            let mut held = String::new();
            for (bit, prefix) in [(CTRL, "C-"), (ALT, "M-"), (SHIFT, "S-")] {
                if mods & bit != 0 {
                    held.push_str(prefix);
                }
            }
            named(&format!("{held}{}", special.name()))
        }
    }
}

/// 一个控制字节是 Ctrl 加上什么——`0x03` 是 `c`，`0x00` 是 `@`。
fn control_name(byte: u8) -> String {
    match byte {
        0x01..=0x1a => ((byte - 1 + b'a') as char).to_string(),
        0x00 => "@".to_string(),
        0x7f => "?".to_string(),
        other => ((other + b'@') as char).to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn literal(s: &str) -> InputPart {
        InputPart::Text(s.to_string())
    }

    fn pressed(k: Key) -> InputPart {
        InputPart::Key(k)
    }

    /// 什么都没设，读者不明。
    const PLAIN: Modes = Modes {
        app_cursor: false,
        bracketed_paste: false,
        full_screen: false,
        key_by_key: false,
        reader: Reader::Unknown,
    };

    const APP_CURSOR: Modes = Modes {
        app_cursor: true,
        ..PLAIN
    };

    const FULL: Modes = Modes {
        full_screen: true,
        ..PLAIN
    };

    /// 收粘贴的 REPL：具名程序，且不是 shell。
    const REPL: Modes = Modes {
        bracketed_paste: true,
        reader: Reader::Program,
        ..PLAIN
    };

    /// 写入计划：每次写什么、之后等什么。
    fn plan(chunks: &[InputChunk]) -> Vec<(Vec<u8>, Pace)> {
        chunks.iter().map(|c| (c.bytes.clone(), c.then)).collect()
    }

    fn step(bytes: &[u8], then: Pace) -> (Vec<u8>, Pace) {
        (bytes.to_vec(), then)
    }

    fn encoded(chunks: &[InputChunk]) -> Vec<u8> {
        chunks.iter().flat_map(|c| c.bytes.clone()).collect()
    }

    // --- HTML 转义 ---

    #[test]
    fn html_escaped_input_is_read_as_the_keys_it_names() {
        // 线上见过：有部署把工具参数里每个 `<`、`>` 都转义，`&lt;Esc&gt;`
        // 被当成十一个字母打进 vim——插入模式没退出，文件没保存。
        assert!(html_escaped("&lt;Esc&gt;:wq&lt;Enter&gt;"));
        assert_eq!(
            parse_input("&lt;Esc&gt;:wq&lt;Enter&gt;"),
            vec![pressed(Key::Esc), literal(":wq"), pressed(Key::Enter)]
        );
        assert_eq!(
            parse_input("if n &lt;= 1 &amp;&amp; m &gt; 0: pass&lt;Enter&gt;"),
            vec![literal("if n <= 1 && m > 0: pass"), pressed(Key::Enter)]
        );
    }

    #[test]
    fn escaped_text_that_names_no_key_is_typed_as_written() {
        // 在编辑器里输入 HTML：`&lt;` 就是作者要的字符。
        for input in ["&lt;div&gt;", "a &lt; b", "&amp;lt;Esc&amp;gt;"] {
            assert!(!html_escaped(input), "{input}");
            assert_eq!(parse_input(input), vec![literal(input)], "{input}");
        }
    }

    // --- 粘贴 ---

    #[test]
    fn indented_lines_reach_a_paste_taking_program_as_one_paste() {
        // 线上见过：两个模型把 Python 函数打进 vim，自动缩进层层叠加，文件
        // 成了阶梯。人是怎么做的：第一行照打（开头的 `i` 仍是命令），其后
        // 的行一次粘贴，结尾的换行仍是一个 Enter。
        let chunks = encode(&parse_input("def f():\n    return 1\n"), REPL);
        assert_eq!(
            encoded(&chunks),
            b"def f():\x1b[200~\r    return 1\x1b[201~\r".to_vec()
        );
        let chunks = encode(&parse_input("idef f():\n\treturn 1"), REPL);
        assert_eq!(
            encoded(&chunks),
            b"idef f():\x1b[200~\r\treturn 1\x1b[201~".to_vec(),
            "结尾没有换行，就不补 Enter"
        );
    }

    #[test]
    fn lines_parted_by_enter_keys_paste_like_newlines() {
        let as_keys = "def f():<Enter>    return 1<Enter>";
        let as_newlines = "def f():\n    return 1\n";
        assert_eq!(
            encoded(&encode(&parse_input(as_keys), REPL)),
            encoded(&encode(&parse_input(as_newlines), REPL))
        );
        assert_eq!(
            encoded(&encode(&parse_input(as_keys), Modes::default())),
            b"def f():\r    return 1\r".to_vec(),
            "照打时，Enter 两种写法都是 Enter"
        );
    }

    #[test]
    fn a_blank_line_in_the_middle_goes_in_the_paste() {
        let chunks = encode(
            &parse_input("def f(n):\n    x = n\n\n    return x\n\n"),
            REPL,
        );
        assert_eq!(
            encoded(&chunks),
            b"def f(n):\x1b[200~\r    x = n\r\r    return x\r\x1b[201~\r".to_vec()
        );
    }

    #[test]
    fn text_without_indented_lines_is_typed_even_where_pastes_are_taken() {
        // vim 普通模式下的 `:%s/a/b/g` 与 `:wq`、提示的回答、shell 命令：
        // 是要执行的按键，不是要插入的文本。
        for input in [":%s/a/b/g\n:wq\n", "y\nn\n", "ls\npwd\n", "    x = 1\n"] {
            assert_eq!(
                encoded(&encode(&parse_input(input), REPL)),
                encoded(&encode(&parse_input(input), Modes::default())),
                "{input:?}"
            );
        }
    }

    #[test]
    fn a_shell_gets_indented_lines_typed_never_pasted() {
        // 驱动交互 bash 时见过：`python3` 和它的循环一起作为粘贴送给 bash，
        // bash 读掉了每一行，python3 没东西可读。shell 逐行运行输入，启动
        // 程序的那一行之后的输入归那个程序读。
        let shell = Modes {
            reader: Reader::Shell,
            ..REPL
        };
        let input = "python3\nfor i in range(3):\n    print(i * 7)\n\n";
        assert_eq!(
            encoded(&encode(&parse_input(input), shell)),
            b"python3\rfor i in range(3):\r    print(i * 7)\r\r".to_vec()
        );
    }

    #[test]
    fn an_unnamed_reader_gets_pastes_only_on_the_full_screen() {
        // 中继之后（sudo、ssh），或没有进程表说明谁在读：全屏编辑器收粘贴，
        // 主屏幕上的那一行可能是 shell——照打。
        let input = "def f():\n    return 1\n";
        let main = Modes {
            bracketed_paste: true,
            ..PLAIN
        };
        assert_eq!(
            encoded(&encode(&parse_input(input), main)),
            b"def f():\r    return 1\r".to_vec()
        );
        let full = Modes {
            full_screen: true,
            ..main
        };
        assert_eq!(
            encoded(&encode(&parse_input(input), full)),
            b"def f():\x1b[200~\r    return 1\x1b[201~\r".to_vec()
        );
    }

    // --- 读者 ---

    #[test]
    fn a_reader_is_named_by_its_program() {
        for shell in [
            "bash", "sh", "dash", "zsh", "fish", "ksh", "mksh", "tcsh", "nu",
        ] {
            assert_eq!(Reader::of(shell), Reader::Shell, "{shell}");
        }
        // 中继把按键转交给看不见的程序。
        for relay in [
            "sudo", "su", "ssh", "docker", "podman", "kubectl", "script", "tmux",
        ] {
            assert_eq!(Reader::of(relay), Reader::Unknown, "{relay}");
        }
        for program in [
            "python3",
            "python3.13",
            "ipython",
            "node",
            "vim",
            "nano",
            "btop",
        ] {
            assert_eq!(Reader::of(program), Reader::Program, "{program}");
        }
        assert_eq!(Reader::of(""), Reader::Unknown);
    }

    #[test]
    fn short_text_is_typed_a_character_at_a_time_to_a_key_by_key_reader() {
        // 驱动 top 时见过：一次写入的 `Mq` 被读成一次，top 不认识，既没排序
        // 也没退出。原始模式的程序一次读一个键，主屏幕与全屏都一样。
        let key_by_key = Modes {
            key_by_key: true,
            ..PLAIN
        };
        assert_eq!(
            plan(&encode(&parse_input("Mq"), key_by_key)),
            vec![step(b"M", Pace::Read), step(b"q", Pace::Last)]
        );
        assert_eq!(
            plan(&encode(&parse_input("ls<Enter>"), PLAIN)),
            vec![step(b"ls", Pace::Read), step(b"\r", Pace::Last)],
            "整行读的输入整段写"
        );
    }

    #[test]
    fn a_program_that_takes_no_pastes_gets_indented_lines_typed() {
        let input = "def f():\n    return 1\n";
        assert_eq!(
            encoded(&encode(&parse_input(input), Modes::default())),
            b"def f():\r    return 1\r".to_vec()
        );
    }

    // --- 丢弃输出码 ---

    #[test]
    fn codes_a_terminal_writes_to_a_program_are_not_typed() {
        // 线上见过：模型在 nano 里保存时带上 `\u000f<Enter>\u001b[?25h`——
        // Ctrl+O、Enter，以及“显示光标”——nano 把 ESC 当按键，又把 `25h`
        // 打进文件。没有键盘会发送这段代码。
        let mut parts = parse_input("\u{f}<Enter>\u{1b}[?25h");
        let removed = strip_output_codes(&mut parts);
        assert_eq!(parts, vec![literal("\u{f}"), pressed(Key::Enter)]);
        assert_eq!(removed, vec!["\\e[?25h".to_string()]);
        // 文本中间的颜色与擦除也去掉。
        let mut parts = vec![literal("ls\u{1b}[0m -l\u{1b}[2J\u{1b}[K\r")];
        let removed = strip_output_codes(&mut parts);
        assert_eq!(parts, vec![literal("ls -l\r")]);
        assert_eq!(removed, vec!["\\e[0m", "\\e[2J", "\\e[K"]);
    }

    #[test]
    fn keys_spelled_as_their_codes_are_kept() {
        // 方向键、功能键、鼠标报告：终端确实会发送的代码。
        for input in [
            "\u{1b}[A",
            "\u{1b}OB",
            "\u{1b}[15~",
            "\u{1b}[1;5C",
            "\u{1b}[<0;10;5m",
            "\u{1b}[H",
            "plain text",
        ] {
            let mut parts = vec![literal(input)];
            assert!(strip_output_codes(&mut parts).is_empty(), "{input:?}");
            assert_eq!(parts, vec![literal(input)], "{input:?}");
        }
    }

    #[test]
    fn input_that_was_only_output_codes_is_left_empty() {
        let mut parts = vec![literal("\u{1b}[?1049h")];
        assert_eq!(strip_output_codes(&mut parts), vec!["\\e[?1049h"]);
        assert!(parts.is_empty());
    }

    // --- 解析 ---

    #[test]
    fn plain_text_is_one_text_part() {
        assert_eq!(parse_input("print(1)"), vec![literal("print(1)")]);
        assert_eq!(parse_input(""), Vec::<InputPart>::new());
    }

    #[test]
    fn named_keys_split_the_text_around_them() {
        assert_eq!(
            parse_input("y<Enter><Down><Enter>"),
            vec![
                literal("y"),
                pressed(Key::Enter),
                pressed(Key::Down),
                pressed(Key::Enter)
            ]
        );
    }

    #[test]
    fn key_names_are_case_insensitive_and_take_their_common_aliases() {
        let cases = [
            ("<enter>", Key::Enter),
            ("<RETURN>", Key::Enter),
            ("<CR>", Key::Enter),
            ("<Esc>", Key::Esc),
            ("<escape>", Key::Esc),
            ("<Tab>", Key::Tab),
            ("<S-Tab>", Key::BackTab),
            ("<BTab>", Key::BackTab),
            ("<Space>", Key::Space),
            ("<BS>", Key::Backspace),
            ("<Backspace>", Key::Backspace),
            ("<Del>", Key::Delete),
            ("<Delete>", Key::Delete),
            ("<Insert>", Key::Insert),
            ("<Up>", Key::Up),
            ("<down>", Key::Down),
            ("<Left>", Key::Left),
            ("<RIGHT>", Key::Right),
            ("<Home>", Key::Home),
            ("<End>", Key::End),
            ("<PageUp>", Key::PageUp),
            ("<PgUp>", Key::PageUp),
            ("<PageDown>", Key::PageDown),
            ("<PgDn>", Key::PageDown),
            ("<F1>", Key::F(1)),
            ("<f12>", Key::F(12)),
        ];
        for (name, expected) in cases {
            assert_eq!(parse_input(name), vec![pressed(expected)], "{name}");
        }
    }

    #[test]
    fn control_keys_take_every_common_spelling() {
        for name in ["<C-c>", "<c-C>", "<Ctrl-c>", "<Ctrl+C>", "<CTRL-c>", "<^C>"] {
            assert_eq!(parse_input(name), vec![pressed(Key::Ctrl(0x03))], "{name}");
        }
        for (name, byte) in [
            ("<C-d>", 0x04),
            ("<C-z>", 0x1a),
            ("<C-@>", 0x00),
            ("<C-Space>", 0x00),
            ("<C-[>", 0x1b),
            ("<C-\\>", 0x1c),
            ("<C-]>", 0x1d),
            ("<C-?>", 0x7f),
        ] {
            assert_eq!(parse_input(name), vec![pressed(Key::Ctrl(byte))], "{name}");
        }
    }

    #[test]
    fn alt_keys_are_esc_prefixed_characters() {
        for name in ["<M-x>", "<Alt-x>", "<alt+x>", "<A-x>", "<Meta-x>"] {
            assert_eq!(parse_input(name), vec![pressed(Key::Alt('x'))], "{name}");
        }
        // 这里大小写属于字符本身——Alt+X 不是 Alt+x。
        assert_eq!(parse_input("<M-X>"), vec![pressed(Key::Alt('X'))]);
    }

    #[test]
    fn angle_brackets_that_name_no_key_are_typed_as_written() {
        for input in [
            "a<b",
            "<div>hi</div>",
            "x < y > z",
            "if a<b and c>d:",
            "<>",
            "<C-cc>",
            "<F13>",
        ] {
            assert_eq!(parse_input(input), vec![literal(input)], "{input}");
        }
        assert_eq!(
            parse_input("<<Enter>"),
            vec![literal("<"), pressed(Key::Enter)]
        );
    }

    #[test]
    fn lt_is_a_literal_open_bracket() {
        assert_eq!(
            parse_input("<lt>Enter>"),
            vec![literal("<Enter>")],
            "把键名当字面文本输入的唯一写法"
        );
    }

    #[test]
    fn input_escaped_twice_is_read_as_the_keys_it_spells() {
        // JSON 里的 `"Ada Lovelace\\n"`：模型转义了自己的转义，程序会收到
        // 反斜杠、字母 n，没有 Enter——输入以转义的控制字符收尾才说明这一
        // 点。
        for (raw, want) in [
            (r"Ada Lovelace\n", "Ada Lovelace\n"),
            (r"y\r", "y\r"),
            (r"1\n2\n", "1\n2\n"),
            (r"ls /usr/bi\t", "ls /usr/bi\t"),
            (r"\x03", "\u{3}"),
            (r"\u0003", "\u{3}"),
            (r"\e", "\u{1b}"),
        ] {
            assert_eq!(parse_input(raw), vec![literal(want)], "{raw}");
        }
        // 只还原一层：模型在文本*内部*转义的内容保持原样。
        assert_eq!(
            parse_input(r#"print(\"a\\nb\")\n"#),
            vec![literal("print(\"a\\nb\")\n")]
        );
        assert_eq!(parse_input(r"a\qb\n"), vec![literal("a\\qb\n")], "未知转义");
    }

    #[test]
    fn a_programs_own_caret_names_alone_are_the_keys_they_name() {
        // nano 的帮助栏写着 `^O Write Out`、`^X Exit`：模型把 `"^O"` 当输入
        // 发来，nano 插入了两个字符。只由这类名字组成的输入就是按键。
        assert_eq!(parse_input("^O"), vec![pressed(Key::Ctrl(0x0f))]);
        assert_eq!(parse_input("^X"), vec![pressed(Key::Ctrl(0x18))]);
        assert_eq!(
            parse_input("^X^C"),
            vec![pressed(Key::Ctrl(0x18)), pressed(Key::Ctrl(0x03))],
            "emacs 的两键退出"
        );
        assert_eq!(
            parse_input(" ^\\ "),
            vec![pressed(Key::Ctrl(0x1c))],
            "nano 的 ^\\ Replace"
        );
        assert!(is_interrupt(&parse_input("^C")), "单独的 ^C 是中断");
    }

    #[test]
    fn a_caret_among_other_text_is_typed_as_written() {
        // 正则、表达式、小写名字——是文本，不是按键。
        for input in ["^foo$", "2^O", "^o", "^O^"] {
            assert_eq!(parse_input(input), vec![literal(input)], "{input}");
        }
        assert_eq!(
            parse_input("^O<Enter>"),
            vec![literal("^O"), pressed(Key::Enter)],
            "用了记法：caret 是文本"
        );
    }

    #[test]
    fn newlines_laid_out_after_each_enter_are_not_enters_of_their_own() {
        // 模型按 JSON 版式在每行写成 `line<Enter>\n`——那个换行是排版，不是
        // 第二次回车——文件于是成了双倍行距。
        assert_eq!(
            parse_input("#!/bin/bash<Enter>\necho hi<Enter>\n"),
            vec![
                literal("#!/bin/bash"),
                pressed(Key::Enter),
                literal("echo hi"),
                pressed(Key::Enter),
            ]
        );
        assert_eq!(
            parse_input("y<Enter>\r\n"),
            vec![literal("y"), pressed(Key::Enter)]
        );
    }

    #[test]
    fn newlines_of_their_own_beside_enter_are_kept() {
        // 用空行收尾的 Python 块：文本后面的换行是行，其后的 `<Enter>` 才是
        // 那个空行。
        assert_eq!(
            parse_input("def f():\n    return 1\n<Enter>"),
            vec![literal("def f():\n    return 1\n"), pressed(Key::Enter)]
        );
        assert_eq!(
            parse_input("a<Enter>\nb\nc"),
            vec![literal("a"), pressed(Key::Enter), literal("\nb\nc")]
        );
        assert_eq!(
            parse_input("x<Enter>\n\n"),
            vec![literal("x"), pressed(Key::Enter), literal("\n\n")],
            "故意留的空行"
        );
    }

    #[test]
    fn a_key_name_no_one_types_as_a_word_is_a_bare_key() {
        // 模型用裸 `F3`、`Esc`、`F10` 驱动 htop，结果打出了 F、3……并搜索了
        // 十九次一个找不到的进程（会话只在全屏上认这些）。
        for (name, want) in [
            ("F3", Key::F(3)),
            ("F10", Key::F(10)),
            (" Esc ", Key::Esc),
            ("escape", Key::Esc),
            ("PageDown", Key::PageDown),
            ("Ctrl+C", Key::Ctrl(0x03)),
            ("ctrl-x", Key::Ctrl(0x18)),
        ] {
            assert_eq!(bare_key(name), Some(want), "{name}");
        }
        // 全屏编辑器可能真要输入的字：`end`、`return`、vim 的 `f3`。
        for word in [
            "end", "End", "return", "Enter", "tab", "up", "Down", "home", "insert", "delete",
            "space", "f3", "c-x", "a-b", "s-x",
        ] {
            assert_eq!(bare_key(word), None, "{word:?} 是一个词");
        }
        for text in ["q", "M", "sleep 4242", "F99", "lt", "<Esc>", "Esc Esc", ""] {
            assert_eq!(bare_key(text), None, "{text:?} 是文本");
        }
    }

    #[test]
    fn a_backslash_that_is_not_a_doubled_escape_is_typed_as_written() {
        // 结尾没有转义的控制字符：这个反斜杠是模型本来就要的。
        assert_eq!(
            parse_input(r#"print("a\nb")"#),
            vec![literal(r#"print("a\nb")"#)]
        );
        assert_eq!(parse_input(r"C:\\"), vec![literal(r"C:\\")]);
        assert_eq!(parse_input(r"trailing\"), vec![literal(r"trailing\")]);
        // 真的换行或命名键说明模型用了记法。
        assert_eq!(parse_input("a\\nb\n"), vec![literal("a\\nb\n")]);
        assert_eq!(
            parse_input(r"x\n<Enter>"),
            vec![literal(r"x\n"), pressed(Key::Enter)]
        );
    }

    // --- 编码 ---

    #[test]
    fn a_newline_in_text_is_sent_as_the_enter_key_byte() {
        let chunks = encode(&parse_input("print(1)\n"), Modes::default());
        assert_eq!(encoded(&chunks), b"print(1)\r");
        // CRLF 是一个 Enter，不是两个。
        let chunks = encode(&parse_input("a\r\nb\n"), Modes::default());
        assert_eq!(encoded(&chunks), b"a\rb\r");
    }

    #[test]
    fn keys_encode_to_the_bytes_a_terminal_sends() {
        let cases: &[(Key, &[u8])] = &[
            (Key::Enter, b"\r"),
            (Key::Tab, b"\t"),
            (Key::BackTab, b"\x1b[Z"),
            (Key::Space, b" "),
            (Key::Backspace, b"\x7f"),
            (Key::Delete, b"\x1b[3~"),
            (Key::Insert, b"\x1b[2~"),
            (Key::Up, b"\x1b[A"),
            (Key::Down, b"\x1b[B"),
            (Key::Right, b"\x1b[C"),
            (Key::Left, b"\x1b[D"),
            (Key::Home, b"\x1b[H"),
            (Key::End, b"\x1b[F"),
            (Key::PageUp, b"\x1b[5~"),
            (Key::PageDown, b"\x1b[6~"),
            (Key::F(1), b"\x1bOP"),
            (Key::F(4), b"\x1bOS"),
            (Key::F(5), b"\x1b[15~"),
            (Key::F(12), b"\x1b[24~"),
            // 枚举是公开的：编号越界也按同一公式编码，不 panic。
            (Key::F(13), b"\x1b[25~"),
            (Key::Ctrl(0x03), b"\x03"),
            (Key::Alt('x'), b"\x1bx"),
        ];
        for (k, expected) in cases {
            assert_eq!(
                encoded(&encode(&[pressed(*k)], Modes::default())),
                *expected,
                "{k:?}"
            );
        }
    }

    #[test]
    fn application_cursor_mode_changes_the_arrows_and_home_end() {
        for (k, expected) in [
            (Key::Up, b"\x1bOA".as_slice()),
            (Key::Down, b"\x1bOB"),
            (Key::Right, b"\x1bOC"),
            (Key::Left, b"\x1bOD"),
            (Key::Home, b"\x1bOH"),
            (Key::End, b"\x1bOF"),
        ] {
            assert_eq!(
                encoded(&encode(&[pressed(k)], APP_CURSOR)),
                expected,
                "{k:?}"
            );
        }
        // 其余键两种模式相同。
        assert_eq!(encoded(&encode(&[pressed(Key::Enter)], APP_CURSOR)), b"\r");
    }

    #[test]
    fn every_key_is_written_on_its_own_a_moment_after_the_last() {
        // 驱动 btop 时见过：一次读到的内容被当成一次按键，一起写入的
        // `<Down><Down>` 成了不认识的键；人的两次按下从不同时到达。
        let chunks = encode(&parse_input("ab<Down><Down><Enter>"), Modes::default());
        assert_eq!(
            plan(&chunks),
            vec![
                step(b"ab", Pace::Read),
                step(b"\x1b[B", Pace::Read),
                step(b"\x1b[B", Pace::Read),
                step(b"\r", Pace::Last),
            ]
        );
    }

    #[test]
    fn short_text_is_typed_a_character_at_a_time_into_a_full_screen_program() {
        // btop 的过滤框把一次写入的 `bash` 当成一个不认识的键丢掉了；一个
        // 字母一个字母地打，就能过滤。
        let chunks = encode(&parse_input("fbash"), FULL);
        assert_eq!(
            plan(&chunks),
            vec![
                step(b"f", Pace::Read),
                step(b"b", Pace::Read),
                step(b"a", Pace::Read),
                step(b"s", Pace::Read),
                step(b"h", Pace::Last),
            ]
        );
        // 字符永不拆开，CRLF 仍是一个 Enter。
        let chunks = encode(&parse_input("\u{e9}\r\n"), FULL);
        assert_eq!(
            plan(&chunks),
            vec![
                step("\u{e9}".as_bytes(), Pace::Read),
                step(b"\r", Pace::Last)
            ]
        );
    }

    #[test]
    fn long_text_and_text_at_a_line_prompt_go_in_one_write() {
        // 打进编辑器的代码是输入，不是按键，逐字符写要好几秒；shell 与
        // REPL 反正按行读。
        let long = "x".repeat(TYPED_TEXT_MAX + 1);
        assert_eq!(encode(&parse_input(&long), FULL).len(), 1);
        assert_eq!(
            plan(&encode(&parse_input("print(6*7)<Enter>"), Modes::default())),
            vec![step(b"print(6*7)", Pace::Read), step(b"\r", Pace::Last)]
        );
        // 粘贴无论去哪都是一次写入。
        let pastes = Modes {
            full_screen: true,
            ..REPL
        };
        assert_eq!(
            encode(&parse_input("def f():\n    return 1\n"), pastes).len(),
            1
        );
    }

    #[test]
    fn typing_is_bounded_by_every_wait_the_writer_may_make() {
        // 每次按节奏的写入都可能等程序读它、再加间隔，Esc 还要加上自己的
        // 停顿：这是按键最多能花的时间，写入方会说自己何时结束。
        let chunks = encode(&parse_input("ab<Esc>:q<Enter>"), Modes::default());
        assert_eq!(
            typing_bound(&chunks),
            (KEY_READ_WAIT + KEY_PAUSE) * 3 + ESC_PAUSE
        );
        assert_eq!(typing_bound(&[]), Duration::ZERO);
    }

    #[test]
    fn a_lone_esc_followed_by_more_input_pauses_after_itself() {
        // vim 会在超时内把 `ESC :` 读成 Alt+:——停顿让它变成一个按键加一个
        // 命令行冒号。
        let chunks = encode(&parse_input("hello<Esc>:wq<Enter>"), Modes::default());
        assert_eq!(
            plan(&chunks),
            vec![
                step(b"hello", Pace::Read),
                step(b"\x1b", Pace::Esc),
                step(b":wq", Pace::Read),
                step(b"\r", Pace::Last),
            ]
        );
        // 结尾的 Esc 没有可混淆的对象。
        let chunks = encode(&parse_input("x<Esc>"), Modes::default());
        assert_eq!(
            plan(&chunks),
            vec![step(b"x", Pace::Read), step(b"\x1b", Pace::Last)]
        );
    }

    #[test]
    fn empty_input_encodes_to_nothing() {
        assert!(encode(&[], Modes::default()).is_empty());
    }

    // --- 判定 ---

    #[test]
    fn only_a_lone_ctrl_c_is_an_interrupt() {
        assert!(is_interrupt(&parse_input("<C-c>")));
        assert!(is_interrupt(&parse_input("\u{3}")), "原始字节也算");
        assert!(!is_interrupt(&parse_input("<C-c><Enter>")));
        assert!(!is_interrupt(&parse_input("<C-d>")));
        assert!(!is_interrupt(&parse_input("")));
        assert!(!is_interrupt(&parse_input("q")));
    }

    #[test]
    fn input_that_ends_on_typed_text_leaves_its_line_unsubmitted() {
        for open in ["Ada Lovelace", "<Up>ls -la"] {
            assert!(leaves_line_open(&parse_input(open)), "{open}");
        }
        for submitted in ["Ada Lovelace\n", "y\r", "y<Enter>", r"y\n"] {
            assert!(!leaves_line_open(&parse_input(submitted)), "{submitted:?}");
        }
        // 按键是自己的动作——菜单的方向键、中断。
        for action in ["<Down>", "abc<C-d>", ""] {
            assert!(!leaves_line_open(&parse_input(action)), "{action:?}");
        }
    }

    #[test]
    fn only_an_enter_or_a_signal_key_reaches_a_program_reading_a_line() {
        let reaches = |input: &str| {
            encode(&parse_input(input), Modes::default())
                .iter()
                .any(|chunk| reaches_line_reader(&chunk.bytes))
        };
        for arrives in ["hunter2\n", "hunter2<Enter>", "<C-j>"] {
            assert!(reaches(arrives), "{arrives}");
        }
        for signal in ["<C-c>", "<C-d>", "<C-z>", r"<C-\>"] {
            assert!(reaches(signal), "{signal} 立即动作");
        }
        // 正在编辑的行把其余一切留到 Enter。
        for held in ["hunter2", "pässwörd", "abc<BS><Left><Up><M-x>", ""] {
            assert!(!reaches(held), "{held:?}");
        }
    }

    #[test]
    fn an_enter_submits_the_line_being_edited() {
        let submits = |input: &str| {
            encode(&parse_input(input), Modes::default())
                .iter()
                .any(|chunk| submits_line(&chunk.bytes))
        };
        for submitted in ["hunter2\n", "hunter2<Enter>", "<C-j>"] {
            assert!(submits(submitted), "{submitted}");
        }
        for not in ["hunter2", "<C-c>", ""] {
            assert!(!submits(not), "{not:?}");
        }
    }

    #[test]
    fn the_typed_tail_is_the_last_line_typed_after_the_last_enter() {
        assert_eq!(typed_tail(&parse_input("abc")), Some("abc"));
        assert_eq!(
            typed_tail(&parse_input("def f():\n    x\n\nprint(1)")),
            Some("print(1)"),
            "只有正在编辑的那一行"
        );
        assert_eq!(typed_tail(&parse_input("abc   ")), Some("abc"));
        assert_eq!(typed_tail(&parse_input("x<Enter>")), None);
        assert_eq!(typed_tail(&parse_input("<Up>")), None);
        assert_eq!(typed_tail(&parse_input("   ")), None, "没有可看的");
    }

    #[test]
    fn keys_held_with_modifiers_send_what_xterm_sends() {
        // 线上见过：`<M-F7>`——Alt+F7——不被记法认识，mc 的命令行于是收到
        // 了六个字符 `<M-F7>`。
        let cases: &[(&str, &[u8])] = &[
            ("<C-Left>", b"\x1b[1;5D"),
            ("<S-Up>", b"\x1b[1;2A"),
            ("<M-F7>", b"\x1b[18;3~"),
            ("<Alt+F4>", b"\x1b[1;3S"),
            ("<C-S-End>", b"\x1b[1;6F"),
            ("<Ctrl+Shift+Right>", b"\x1b[1;6C"),
            ("<S-Delete>", b"\x1b[3;2~"),
            ("<C-PageDown>", b"\x1b[6;5~"),
            ("<M-C-Home>", b"\x1b[1;7H"),
            ("<S-F12>", b"\x1b[24;2~"),
            ("<M-Enter>", b"\x1b\r"),
            ("<M-BS>", b"\x1b\x7f"),
            ("<C-M-x>", b"\x1b\x18"),
            ("<M-S-a>", b"\x1bA"),
            // 终端为这些发送的字节：修饰键没有对应的字节。
            ("<S-Enter>", b"\r"),
            ("<C-Tab>", b"\t"),
            ("<C-BS>", b"\x08"),
        ];
        for (input, expected) in cases {
            let parts = parse_input(input);
            assert!(
                matches!(parts.as_slice(), [InputPart::Key(_)]),
                "{input}: {parts:?}"
            );
            assert_eq!(
                encoded(&encode(&parts, Modes::default())),
                *expected,
                "{input}"
            );
        }
        // 光标键模式只改裸方向键。
        assert_eq!(
            encoded(&encode(&parse_input("<C-Left>"), APP_CURSOR)),
            b"\x1b[1;5D"
        );
        // 修饰键托不住的东西，或根本没有修饰键：文本。
        for input in ["<S-foo>", "<C-Left-x>", "<X-Up>", "<S-a>"] {
            assert_eq!(parse_input(input), vec![literal(input)], "{input}");
        }
    }

    #[test]
    fn display_puts_the_input_on_one_readable_line() {
        for (input, shown) in [
            ("print(1)\n", "print(1)⏎"),
            ("a\tb", "a⇥b"),
            ("y<Enter><down>", "y⏎<Down>"),
            ("<ctrl+c>", "<C-c>"),
            ("<Alt-x>", "<M-x>"),
            ("\u{3}", "^C"),
            ("<Esc>:wq<CR>", "<Esc>:wq⏎"),
            ("<S-Tab><F5><PgDn>", "<S-Tab><F5><PageDown>"),
            ("a<b", "a<b"),
            ("<lt>x>", "<x>"),
            (
                "<ctrl+shift+left><Alt+F7><M-Enter>",
                "<C-S-Left><M-F7><M-Enter>",
            ),
        ] {
            assert_eq!(display_input(input), shown, "{input:?}");
        }
    }
}
