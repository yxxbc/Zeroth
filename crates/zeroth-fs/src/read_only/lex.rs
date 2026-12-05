//! `bash` 命令行在只读判定眼里的样子：拆成若干简单命令，每条的词都已解开引号，
//! 并且记下“光看词看不穿”的每一种结构（`docs/ui/tool-groups.md`）。
//!
//! 刻意做小——目标不是 bash 的完整语法。本词法器不认识的结构一律不猜：挂一个
//! [`Hazards`] 标记，[`super::is_read_only`] 见到标记就拒绝，于是这里的缺口只会
//! 让命令多走一次分类器，不会让某条命令未经询问就跑起来。

/// 一条简单命令——管道的一段或列表的一项——的词，引号已解开
/// （`'ls'` 与 `ls` 是同一个词）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Segment {
    pub(super) words: Vec<String>,
}

impl Segment {
    /// 命令词（有的话）。
    pub(super) fn program(&self) -> Option<&str> {
        self.words.first().map(String::as_str)
    }

    /// 命令词之后的参数。
    pub(super) fn args(&self) -> &[String] {
        self.words.get(1..).unwrap_or_default()
    }
}

/// 光看词看不穿的构造。命中任意一个，[`super::is_read_only`] 都拒绝；展示用的
/// 分类（[`super::read_kind`]）只拒绝其中可能藏住**写**或第二个程序的那些，
/// 见 [`Hazards::hides_a_write`]。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // 一个构造一个标记，按名字读
pub(super) struct Hazards {
    /// 单引号之外的 `$`：变量、`$'…'`、算术——读到的词不是真正执行的词。
    pub(super) expansion: bool,
    /// 反引号、`$(`、进程替换 `<(` / `>(`：这条命令里又跑起一个程序。
    pub(super) substitution: bool,
    /// 除 `/dev/null` 与标准流之间的复制之外的任何重定向——写了文件，或者
    /// 从词里没说的地方读。
    pub(super) redirect: bool,
    /// 未加引号的 `*`、`?`、`[`、`]`：glob 展开出的文件名成了没人读过的词
    /// （比如一个叫 `-delete` 的文件）。
    pub(super) glob: bool,
    /// 花括号展开——未加引号的 `{…}` 里含 `,` 或 `..`：一个词变成若干个没人
    /// 读过的词。
    pub(super) brace: bool,
    /// 单个 `&` 或 `|&`：有东西被留在后台跑。
    pub(super) background: bool,
    /// 未加引号的 `(` / `)` 或 `;;`：子 shell 或 case 分支。
    pub(super) subshell: bool,
    /// 未加引号的 `#`：注释，或者读者会切分得不一样的词。
    pub(super) comment: bool,
    /// 引号之外的 `\(` / `\)` 之外的反斜杠。
    pub(super) escape: bool,
    /// 任意位置的换行或回车。
    pub(super) newline: bool,
    /// 其他控制字符，或 bash 不当作分隔的 Unicode 空格。
    pub(super) control: bool,
    /// 前面没有命令的分隔符（`ls && && ls`）、结尾悬空的 `|` / `&&` / `||`，
    /// 或没有目标的重定向。
    pub(super) syntax: bool,
}

impl Hazards {
    /// 是否遇到过任何构造。
    pub(super) fn any(self) -> bool {
        self != Self::default()
    }

    /// 能把**写**或第二个程序藏起来、让只读展示看错的结构。glob 或变量只改变
    /// 读的是哪些文件，不改变“这条命令在读”这件事。
    pub(super) fn hides_a_write(self) -> bool {
        self.substitution || self.redirect || self.background || self.subshell || self.syntax
    }
}

/// 拆好的命令行。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Parsed {
    pub(super) segments: Vec<Segment>,
    pub(super) hazards: Hazards,
}

/// 把 `command` 拆成简单命令；引号没闭合时返回 `None`（这种命令不该得出任何
/// 结论）。
pub(super) fn parse(command: &str) -> Option<Parsed> {
    let lexed = Lexer::new(command).run()?;
    Some(assemble(lexed.tokens, lexed.hazards))
}

/// 词法产物。
enum Token {
    /// 一个词，引号已解开。
    Word { text: String },
    /// `&&`、`||`、`;`、`|` 或换行：一条简单命令到此为止。`joins` 表示右侧
    /// 还需要一条命令（`&&`、`||`、`|`）；`newline` 表示换行，它跟在 join
    /// 之后时只是续行。
    Separator { joins: bool, newline: bool },
    /// `&` 或 `|&`。
    Background,
    /// `(`、`)` 或 `;;`。
    Group,
    /// 重定向算子，连同写在它前面的文件描述符。
    Redirect {
        fd: Option<String>,
        op: &'static str,
    },
}

struct Lexed {
    tokens: Vec<Token>,
    hazards: Hazards,
}

/// bash 不当作分隔、但读者会看成空格的 Unicode 空格。
const UNICODE_SPACES: &[char] = &[
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{200B}', '\u{2028}', '\u{2029}',
    '\u{202F}', '\u{205F}', '\u{3000}', '\u{FEFF}',
];

/// 正在拼的词。
#[derive(Default)]
struct Word {
    text: String,
    /// 这个词存在过——哪怕 `''` 之后是空词。
    open: bool,
    /// 其中有一部分被引号或反斜杠保护过。
    quoted: bool,
    /// 含有未加引号的 `{` 或 `}`。
    brace: bool,
}

impl Word {
    fn push(&mut self, ch: char) {
        self.text.push(ch);
        self.open = true;
    }

    /// 到目前为止是不是未加引号的连续数字——紧跟其后的 `>` 要重定向的文件
    /// 描述符。
    fn is_fd(&self) -> bool {
        self.open
            && !self.quoted
            && !self.text.is_empty()
            && self.text.bytes().all(|b| b.is_ascii_digit())
    }

    /// 收下这个文件描述符：整个词被取走。
    fn take_fd(&mut self) -> String {
        std::mem::take(self).text
    }

    /// 把当前词收进 `tokens`。花括号只有构成*展开*时才是风险——两个括号之间
    /// 有逗号或 `..`，一个词会变成若干个没人读过的词；光秃秃的 `{}`
    /// （`xargs -I {}`）只是一个词。
    fn close(&mut self, tokens: &mut Vec<Token>, hazards: &mut Hazards) {
        let done = std::mem::take(self);
        if !done.open {
            return;
        }
        if done.brace && (done.text.contains(',') || done.text.contains("..")) {
            hazards.brace = true;
        }
        tokens.push(Token::Word { text: done.text });
    }
}

/// 词法器：一次字符扫描，产出词、算子和风险标记。
struct Lexer<'a> {
    chars: std::iter::Peekable<std::str::Chars<'a>>,
    tokens: Vec<Token>,
    hazards: Hazards,
    word: Word,
}

impl<'a> Lexer<'a> {
    fn new(command: &'a str) -> Self {
        Self {
            chars: command.chars().peekable(),
            tokens: Vec::new(),
            hazards: Hazards::default(),
            word: Word::default(),
        }
    }

    /// 扫完整行。引号未闭合时返回 `None`。
    fn run(mut self) -> Option<Lexed> {
        while let Some(ch) = self.chars.next() {
            match ch {
                ' ' | '\t' => self.word.close(&mut self.tokens, &mut self.hazards),
                '\n' | '\r' => self.line_break(),
                '\'' => self.single_quoted()?,
                '"' => self.double_quoted()?,
                '\\' => self.escape(),
                '$' => self.dollar(),
                '`' => self.backtick(),
                '#' => self.hash(),
                '*' | '?' | '[' | ']' => {
                    self.hazards.glob = true;
                    self.word.push(ch);
                }
                '{' | '}' => {
                    self.word.brace = true;
                    self.word.push(ch);
                }
                '(' | ')' => self.group(),
                ';' => self.semicolon(),
                '&' => self.ampersand(),
                '|' => self.pipe(),
                '<' | '>' => self.redirect(ch),
                other => self.plain(other),
            }
        }
        self.word.close(&mut self.tokens, &mut self.hazards);
        Some(Lexed {
            tokens: self.tokens,
            hazards: self.hazards,
        })
    }

    fn separator(&mut self, joins: bool, newline: bool) {
        self.tokens.push(Token::Separator { joins, newline });
    }

    fn line_break(&mut self) {
        self.hazards.newline = true;
        self.word.close(&mut self.tokens, &mut self.hazards);
        self.separator(false, true);
    }

    /// 单引号：里面一切都是字面量，直到下一个单引号。
    fn single_quoted(&mut self) -> Option<()> {
        self.word.open = true;
        self.word.quoted = true;
        loop {
            match self.chars.next()? {
                '\'' => return Some(()),
                ch => {
                    if ch == '\n' || ch == '\r' {
                        self.hazards.newline = true;
                    }
                    self.word.push(ch);
                }
            }
        }
    }

    /// 双引号：反斜杠只转义少数几个字符，`$` 与反引号仍然算展开。
    fn double_quoted(&mut self) -> Option<()> {
        self.word.open = true;
        self.word.quoted = true;
        loop {
            match self.chars.next()? {
                '"' => return Some(()),
                '\\' => match self.chars.peek() {
                    Some('$' | '`' | '"' | '\\') => self.word.push(self.chars.next()?),
                    Some('\n') => {
                        self.hazards.newline = true;
                        self.chars.next();
                    }
                    _ => self.word.push('\\'),
                },
                '$' => {
                    self.hazards.expansion = true;
                    if self.chars.peek() == Some(&'(') {
                        self.hazards.substitution = true;
                    }
                    self.word.push('$');
                }
                '`' => {
                    self.hazards.substitution = true;
                    self.word.push('`');
                }
                ch => {
                    if ch == '\n' || ch == '\r' {
                        self.hazards.newline = true;
                    }
                    self.word.push(ch);
                }
            }
        }
    }

    /// 引号外的反斜杠。`\(` / `\)` 是 `find` 的分组括号——就是一个字面括号。
    fn escape(&mut self) {
        match self.chars.next() {
            Some(ch @ ('(' | ')')) => {
                self.word.quoted = true;
                self.word.push(ch);
            }
            Some('\n') => self.hazards.newline = true,
            Some(ch) => {
                self.hazards.escape = true;
                self.word.quoted = true;
                self.word.push(ch);
            }
            None => self.hazards.escape = true,
        }
    }

    fn dollar(&mut self) {
        self.hazards.expansion = true;
        if self.chars.peek() == Some(&'(') {
            self.hazards.substitution = true;
        }
        self.word.push('$');
    }

    fn backtick(&mut self) {
        self.hazards.substitution = true;
        self.word.push('`');
    }

    /// `#` 在词中间是字面量，在词首是注释，一直吃到行尾。
    fn hash(&mut self) {
        self.hazards.comment = true;
        if self.word.open {
            self.word.push('#');
            return;
        }
        while self.chars.peek().is_some_and(|&ch| ch != '\n') {
            self.chars.next();
        }
    }

    fn group(&mut self) {
        self.word.close(&mut self.tokens, &mut self.hazards);
        self.tokens.push(Token::Group);
    }

    fn semicolon(&mut self) {
        self.word.close(&mut self.tokens, &mut self.hazards);
        if self.chars.peek() == Some(&';') {
            self.chars.next();
            self.tokens.push(Token::Group);
        } else {
            self.separator(false, false);
        }
    }

    fn ampersand(&mut self) {
        self.word.close(&mut self.tokens, &mut self.hazards);
        match self.chars.peek() {
            Some('&') => {
                self.chars.next();
                self.separator(true, false);
            }
            Some('>') => {
                self.chars.next();
                let op = if self.chars.peek() == Some(&'>') {
                    self.chars.next();
                    "&>>"
                } else {
                    "&>"
                };
                self.tokens.push(Token::Redirect { fd: None, op });
            }
            _ => self.tokens.push(Token::Background),
        }
    }

    fn pipe(&mut self) {
        self.word.close(&mut self.tokens, &mut self.hazards);
        match self.chars.peek() {
            Some('|') => {
                self.chars.next();
                self.separator(true, false);
            }
            Some('&') => {
                self.chars.next();
                self.tokens.push(Token::Background);
            }
            _ => self.separator(true, false),
        }
    }

    /// `<` / `>` 与它们的组合。前面若是未加引号的数字词，它是被重定向的文件
    /// 描述符，不是参数。
    fn redirect(&mut self, lead: char) {
        let fd = if self.word.is_fd() {
            Some(self.word.take_fd())
        } else {
            self.word.close(&mut self.tokens, &mut self.hazards);
            None
        };
        let op = if lead == '>' {
            match self.chars.peek() {
                Some('>') => {
                    self.chars.next();
                    ">>"
                }
                Some('|') => {
                    self.chars.next();
                    ">|"
                }
                Some('&') => {
                    self.chars.next();
                    ">&"
                }
                Some('(') => {
                    self.hazards.substitution = true;
                    ">"
                }
                _ => ">",
            }
        } else {
            match self.chars.peek() {
                Some('<') => {
                    self.chars.next();
                    if self.chars.peek() == Some(&'<') {
                        self.chars.next();
                        "<<<"
                    } else {
                        "<<"
                    }
                }
                Some('&') => {
                    self.chars.next();
                    "<&"
                }
                Some('>') => {
                    self.chars.next();
                    "<>"
                }
                Some('(') => {
                    self.hazards.substitution = true;
                    "<"
                }
                _ => "<",
            }
        };
        self.tokens.push(Token::Redirect { fd, op });
    }

    fn plain(&mut self, ch: char) {
        if (ch.is_control() && ch != '\t') || UNICODE_SPACES.contains(&ch) {
            self.hazards.control = true;
        }
        self.word.push(ch);
    }
}

/// 什么都不写、也不从读者在意的地方读的重定向：指向或来自 `/dev/null`，或者
/// 一条标准流复制到另一条（`2>&1`、`>&2`）。
fn harmless_redirect(fd: Option<&str>, op: &str, target: &str) -> bool {
    let standard = |fd: Option<&str>| matches!(fd, None | Some("0" | "1" | "2"));
    match op {
        ">&" | "<&" => standard(fd) && matches!(target, "0" | "1" | "2" | "-"),
        ">" | ">>" | ">|" => standard(fd) && target == "/dev/null",
        "&>" | "&>>" => fd.is_none() && target == "/dev/null",
        "<" => matches!(fd, None | Some("0")) && target == "/dev/null",
        // here-document、here-string 与 `<>`：一律不算无害。
        _ => false,
    }
}

/// 把词收成简单命令：处理掉每个重定向，并记下结构上的风险。
fn assemble(tokens: Vec<Token>, mut hazards: Hazards) -> Parsed {
    let mut segments = Vec::new();
    let mut current = Segment::default();
    // 正在等右侧命令的 `|`、`&&` 或 `||`。
    let mut dangling = false;
    let mut tokens = tokens.into_iter();
    while let Some(token) = tokens.next() {
        match token {
            Token::Word { text } => {
                current.words.push(text);
                dangling = false;
            }
            Token::Separator { joins, newline } => {
                if current.words.is_empty() {
                    // 空行——或者紧跟在 `&&`/`|` 后的换行，那只是续行——什么都不算。
                    if newline {
                        continue;
                    }
                    // `ls && && ls`、开头的 `|`、`ls && ;`：左边或右边没有命令的 join。
                    if joins || dangling {
                        hazards.syntax = true;
                    }
                } else {
                    segments.push(std::mem::take(&mut current));
                }
                dangling = joins;
            }
            Token::Background => {
                hazards.background = true;
                if !current.words.is_empty() {
                    segments.push(std::mem::take(&mut current));
                }
            }
            Token::Group => hazards.subshell = true,
            Token::Redirect { fd, op } => match tokens.next() {
                Some(Token::Word { text }) => {
                    if !harmless_redirect(fd.as_deref(), op, &text) {
                        hazards.redirect = true;
                    }
                }
                _ => {
                    hazards.redirect = true;
                    hazards.syntax = true;
                }
            },
        }
    }
    if current.words.is_empty() {
        if dangling {
            hazards.syntax = true;
        }
    } else {
        segments.push(current);
    }
    Parsed { segments, hazards }
}
