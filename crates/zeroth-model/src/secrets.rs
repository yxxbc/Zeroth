//! 机密——用户的凭据。agent 通过占位符使用它们：能写，但永远读不到
//! （`docs/state/secrets.md`）。
//!
//! 一条机密由**名字**、**值**和可选的一行**说明**组成。模型在
//! `<system-reminder>` 里看到名字与说明（[`secret_section`]），并在需要凭据
//! 的工具参数里写 `<secret:NAME>`；执行器在工具运行前把占位符换成真值
//! （[`SecretStore::expand`]、[`expand_arguments`]），又把工具回报里的一切
//! 换回占位符（[`SecretStore::redact`]、[`StreamRedactor`]）。于是值只存在于
//! 三处——仅属主可读的 `secrets.json`、内存中共享的 [`SecretRegistry`]，以及
//! 那一次需要它的工具调用参数——绝不进入消息、单元格、rollout 或请求。
//!
//! 本模块全是纯逻辑：文件 I/O 与执行器的接线属于边界层
//! （`src/tui/secrets.rs`、`src/llm/secret_exec.rs`）。

use std::borrow::Cow;
use std::fmt;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

/// 占位符的开头，直到名字：`<secret:NAME>`。
pub const PLACEHOLDER_OPEN: &str = "<secret:";

/// 占位符的收尾字符。
pub const PLACEHOLDER_CLOSE: char = '>';

/// 名字允许的最大字符数。
pub const MAX_SECRET_NAME_LEN: usize = 64;

/// 值允许的最短字符数。脱敏会把工具输出里**每一处**精确出现的值都替换掉，
/// 所以一两个字符的值会撕碎普通输出（每个 `a`、每个 `12`），却什么也藏不住。
/// 它同时也是 [`SecretStore::redact_cut_tail`] 会遮住的最短尾部片段长度。
pub const MIN_SECRET_VALUE_CHARS: usize = 4;

/// 至少这么长的值，还允许在两个字符之间夹**一个换行**来匹配——终端会在宽度
/// 处折行（工具会话是 120 列），被拆成两行的 JWT 仍然必须藏住。更短的值只
/// 做精确匹配：`12\n34` 是普通输出，不是折行的 PIN。
pub const WRAP_MATCH_MIN_CHARS: usize = 12;

/// 提醒里每个机密最多带多少字符的说明——是一行说明，不是一篇文档，因为它
/// 随每次请求发送。
pub const MAX_SECRET_CONTEXT_CHARS: usize = 200;

/// 机密持久化在配置目录下的文件名。
pub const SECRETS_FILE_NAME: &str = "secrets.json";

/// `<system-reminder>` 里机密段落的抬头——占位符是干什么的、怎么用，用最少
/// 的字说清。清单紧随其后（[`secret_section`]）。
pub const SECRET_LISTING_HEADER: &str = "Each <secret:NAME> below is one of the user's credentials. Use it verbatim in any tool argument and the tool gets the real value (quote it in shell). Output shows the placeholder only where the exact value appears, so never encode or hash one. Never ask for or reveal a value.";

/// 一条机密的值。永不打印：`Debug` 只说 `<redacted>`，没有 `Display`，唯一的
/// 读取方式是 [`expose`](Self::expose)，其调用方只有展开逻辑与文件写入。
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SecretValue(String);

impl SecretValue {
    /// 包住 `value`。
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// 值本身——只供展开与文件写入。
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// 值是否为空。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// 值的字符数——遮罩最多能显示这么多。
    #[must_use]
    pub fn char_count(&self) -> usize {
        self.0.chars().count()
    }

    /// 输入一个字符（`/secrets` 表单的值输入框）。
    pub fn push(&mut self, c: char) {
        self.0.push(c);
    }

    /// 粘贴一段文本。
    pub fn push_str(&mut self, text: &str) {
        self.0.push_str(text);
    }

    /// 删掉最后一个字符。
    pub fn pop(&mut self) -> Option<char> {
        self.0.pop()
    }

    /// 全部删掉。
    pub fn clear(&mut self) {
        self.0.clear();
    }
}

impl fmt::Debug for SecretValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretValue(<redacted>)")
    }
}

/// 一条已存的机密。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Secret {
    /// 占位符里的名字——`[A-Z_][A-Z0-9_]*`。
    pub name: String,
    /// 占位符代表的值。
    pub value: SecretValue,
    /// 告诉模型这份凭据用途的一行；可以为空。
    pub context: String,
}

/// 界面被允许知道的机密信息：除值以外的全部。`/secrets` 页列出这些。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretMeta {
    /// 机密的名字。
    pub name: String,
    /// 说明行；可以为空。
    pub context: String,
}

/// 一次新增或编辑，`/secrets` 表单提交的形状。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretDraft {
    /// 正在编辑的机密原名——新建时为 `None`。若 `name` 与之不同，就是改名。
    pub original: Option<String>,
    /// 要存成的名字。
    pub name: String,
    /// 值——`None` 表示保留被编辑机密的当前值，于是编辑不必把值读回表单。
    pub value: Option<SecretValue>,
    /// 说明行。
    pub context: String,
}

/// 一份草稿（或名字、值）被拒绝的原因。`Display` 就是表单显示的那句话。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretError {
    /// 没给名字。
    NameEmpty,
    /// 名字超过 [`MAX_SECRET_NAME_LEN`]。
    NameTooLong,
    /// 名字不符合 `[A-Z_][A-Z0-9_]*`。
    NameInvalid,
    /// 已有别的机密叫这个名字。
    NameTaken(String),
    /// 新机密没给值。
    ValueEmpty,
    /// 值短于 [`MIN_SECRET_VALUE_CHARS`]。
    ValueTooShort,
    /// 被编辑的机密已不存在。
    NotFound(String),
}

impl SecretError {
    /// 问题是否出在名字字段——表单据此移动焦点。
    #[must_use]
    pub fn is_about_name(&self) -> bool {
        matches!(
            self,
            Self::NameEmpty | Self::NameTooLong | Self::NameInvalid | Self::NameTaken(_)
        )
    }
}

impl fmt::Display for SecretError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NameEmpty => f.write_str("Enter a name."),
            Self::NameTooLong => write!(f, "Names are at most {MAX_SECRET_NAME_LEN} characters."),
            Self::NameInvalid => {
                f.write_str("Names use A-Z, 0-9 and _, and don't start with a digit.")
            }
            Self::NameTaken(name) => write!(f, "{} already exists.", placeholder(name)),
            Self::ValueEmpty => f.write_str("Enter a value."),
            Self::ValueTooShort => write!(
                f,
                "Values need at least {MIN_SECRET_VALUE_CHARS} characters."
            ),
            Self::NotFound(name) => write!(f, "{} no longer exists.", placeholder(name)),
        }
    }
}

/// `name` 对应的占位符：`<secret:NAME>`。
#[must_use]
pub fn placeholder(name: &str) -> String {
    format!("{PLACEHOLDER_OPEN}{name}{PLACEHOLDER_CLOSE}")
}

/// 名字里输入的一个字符，归一化后返回：字母转大写，空格、`-`、`.` 变成 `_`，
/// 数字与 `_` 保留，其余丢弃（`None`）。表单逐键应用它，所以敲
/// `root password` 会得到 `ROOT_PASSWORD`。
#[must_use]
pub fn normalize_name_char(c: char) -> Option<char> {
    match c {
        'a'..='z' => Some(c.to_ascii_uppercase()),
        'A'..='Z' | '0'..='9' | '_' => Some(c),
        ' ' | '-' | '.' => Some('_'),
        _ => None,
    }
}

/// 对整串应用 [`normalize_name_char`]——往名字里粘贴时用。
#[must_use]
pub fn normalize_name(raw: &str) -> String {
    raw.chars().filter_map(normalize_name_char).collect()
}

/// 名字的后续字符是否合法：大写字母、数字或 `_`。
fn is_name_body(c: char) -> bool {
    c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'
}

/// 校验名字：非空、至多 [`MAX_SECRET_NAME_LEN`] 个字符，且形如
/// `[A-Z_][A-Z0-9_]*`——环境变量的形状，凭据的名字通常本来就是这样。
///
/// # Errors
/// 名字违反的第一条规则。
pub fn validate_name(name: &str) -> Result<(), SecretError> {
    let mut chars = name.chars();
    let Some(head) = chars.next() else {
        return Err(SecretError::NameEmpty);
    };
    if name.chars().count() > MAX_SECRET_NAME_LEN {
        return Err(SecretError::NameTooLong);
    }
    let head_ok = head.is_ascii_uppercase() || head == '_';
    if head_ok && chars.all(is_name_body) {
        Ok(())
    } else {
        Err(SecretError::NameInvalid)
    }
}

/// 校验值（忽略首尾空白，存下来的值会 trim）：非空，且至少
/// [`MIN_SECRET_VALUE_CHARS`] 个字符。
///
/// # Errors
/// 值违反的第一条规则。
pub fn validate_value(value: &str) -> Result<(), SecretError> {
    let value = value.trim();
    if value.is_empty() {
        return Err(SecretError::ValueEmpty);
    }
    if value.chars().count() < MIN_SECRET_VALUE_CHARS {
        return Err(SecretError::ValueTooShort);
    }
    Ok(())
}

/// 拿草稿对照已存的名字（`names`）：名字本身、是否被**别的**机密占用，以及
/// 值——新建必须给，编辑可省（保留原值）。表单提交前查一遍，store 应用草稿
/// 时再查一遍。
///
/// # Errors
/// 草稿违反的第一条规则。
pub fn validate_draft(draft: &SecretDraft, names: &[String]) -> Result<(), SecretError> {
    validate_name(&draft.name)?;
    let editing = draft.original.as_deref();
    let taken = names
        .iter()
        .any(|name| *name == draft.name && Some(name.as_str()) != editing);
    if taken {
        return Err(SecretError::NameTaken(draft.name.clone()));
    }
    match (&draft.value, editing) {
        (Some(value), _) => validate_value(value.expose()),
        (None, None) => Err(SecretError::ValueEmpty),
        (None, Some(_)) => Ok(()),
    }
}

/// 工具参数是否会展开占位符。**动手**的工具——shell 家族与文件工具——会；
/// 参数要展示给人或交给另一个模型的工具（`agent`、`askuserquestion`、
/// `skill`、任务工具）永不展开，否则值会跑到屏幕上或另一个上下文里。
#[must_use]
pub fn expands_placeholders(tool: &str) -> bool {
    use crate::tool_names::{BASH_SEND_TOOL, BASH_SESSION_TOOL_NAME};
    const ACTING: &[&str] = &[
        "bash",
        "read",
        "write",
        "edit",
        BASH_SEND_TOOL,
        BASH_SESSION_TOOL_NAME,
    ];
    ACTING.contains(&tool)
}

/// 文本里找到的一处占位符：字节范围与名字原文。
struct Found<'t> {
    start: usize,
    end: usize,
    name: &'t str,
}

/// 从左到右扫描占位符的迭代器：开头、由 ASCII 字母数字与 `_` 组成的名字、
/// 收尾。差一点的写法每次只前进一个字符，因此不会吞掉它后面的真占位符。
struct Placeholders<'t> {
    text: &'t str,
    from: usize,
}

impl<'t> Iterator for Placeholders<'t> {
    type Item = Found<'t>;

    fn next(&mut self) -> Option<Found<'t>> {
        loop {
            let offset = self.text[self.from..].find('<')?;
            let at = self.from + offset;
            self.from = at + 1;
            if !self.text[at..].starts_with(PLACEHOLDER_OPEN) {
                continue;
            }
            let name_at = at + PLACEHOLDER_OPEN.len();
            let len = self.text[name_at..]
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                .count();
            let close = name_at + len;
            if len == 0 || !self.text[close..].starts_with(PLACEHOLDER_CLOSE) {
                continue;
            }
            self.from = close + PLACEHOLDER_CLOSE.len_utf8();
            return Some(Found {
                start: at,
                end: self.from,
                name: &self.text[name_at..close],
            });
        }
    }
}

/// 文本里的每一处合法占位符，从左到右。
fn placeholders(text: &str) -> Placeholders<'_> {
    Placeholders { text, from: 0 }
}

/// 值与文本在某个位置的对齐情况。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fit {
    /// 整个值都在，结束于这个字节。
    Whole(usize),
    /// 文本在值的中途结束——还可能继续。
    Partial,
    /// 对不上。
    No,
}

/// 值里两个字符之间能跳过的那种折行。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineBreak {
    /// 跳过它，从返回的位置继续。
    Skipped(usize),
    /// 文本在这里结束，无法判断。
    Truncated,
    /// 这里不是可跳过的折行。
    None,
}

/// 看 `at` 处是不是一个可跳过的折行（`\n` 或 `\r\n`）。
fn line_break(text: &[u8], at: usize) -> LineBreak {
    match text.get(at) {
        Some(&b'\n') => LineBreak::Skipped(at + 1),
        Some(&b'\r') => match text.get(at + 1) {
            Some(&b'\n') => LineBreak::Skipped(at + 2),
            None => LineBreak::Truncated,
            Some(_) => LineBreak::None,
        },
        _ => LineBreak::None,
    }
}

/// 从字节 `at` 起，把 `value` 与 `text` 对齐——当 `wraps` 时
/// （[`WRAP_MATCH_MIN_CHARS`]），两个字符之间允许一个折行。
fn fit(text: &[u8], at: usize, value: &[u8], wraps: bool) -> Fit {
    let mut text_at = at;
    let mut value_at = 0;
    let mut just_wrapped = false;
    while value_at < value.len() {
        let Some(&byte) = text.get(text_at) else {
            return Fit::Partial;
        };
        if byte == value[value_at] {
            text_at += 1;
            value_at += 1;
            just_wrapped = false;
            continue;
        }
        // 只在值的中途、且上一处不是折行时才允许折行。
        if !(wraps && value_at > 0 && !just_wrapped) {
            return Fit::No;
        }
        match line_break(text, text_at) {
            LineBreak::Skipped(next) => {
                text_at = next;
                just_wrapped = true;
            }
            LineBreak::Truncated => return Fit::Partial,
            LineBreak::None => return Fit::No,
        }
    }
    Fit::Whole(text_at)
}

/// 一次脱敏扫描：`decided` 之前已经定稿的文本，以及——当扫描被要求“守住”
/// 时——在 `decided` 处可能还在补全的那个值的名字。
struct Scanned<'t> {
    text: Cow<'t, str>,
    decided: usize,
    pending: Option<String>,
}

/// [`SecretStore::redact_message`] 对一条消息的处理结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedactedMessage<'t> {
    /// 消息本身，每个已存的值都换成了占位符——没有值可换时借用原文。
    pub text: Cow<'t, str>,
    /// 值被替换过的机密，各一次，按其值首次出现的位置排序——发送后的提示
    /// 会点名它们（[`masked_notice`]）。用户自己敲的占位符不算“替换了值”，
    /// 因此永不列出。
    pub masked: Vec<String>,
}

/// 机密，按加入顺序保存。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SecretStore {
    secrets: Vec<Secret>,
}

impl SecretStore {
    /// 一个空 store。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 每一条机密，按顺序。
    #[must_use]
    pub fn secrets(&self) -> &[Secret] {
        &self.secrets
    }

    /// 是否没有机密。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.secrets.is_empty()
    }

    /// 机密条数。
    #[must_use]
    pub fn len(&self) -> usize {
        self.secrets.len()
    }

    /// 每个名字，按顺序。
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        self.secrets
            .iter()
            .map(|secret| secret.name.clone())
            .collect()
    }

    /// 每条机密去掉值——界面能看的部分。
    #[must_use]
    pub fn metas(&self) -> Vec<SecretMeta> {
        self.secrets
            .iter()
            .map(|secret| SecretMeta {
                name: secret.name.clone(),
                context: secret.context.clone(),
            })
            .collect()
    }

    /// 是否存在名为 `name` 的机密。
    #[must_use]
    pub fn contains(&self, name: &str) -> bool {
        self.secrets.iter().any(|secret| secret.name == name)
    }

    /// 占位符所指的机密——名字按 ASCII 大小写不敏感匹配。
    fn lookup(&self, name: &str) -> Option<&Secret> {
        self.secrets
            .iter()
            .find(|secret| secret.name.eq_ignore_ascii_case(name))
    }

    /// 应用一次新增或编辑（先过 [`validate_draft`]）：新机密追加在末尾，
    /// 被编辑的保留原位——按草稿改名、改值、改说明。值会 trim（粘贴来的值
    /// 常带换行）。返回存下来的名字。
    ///
    /// # Errors
    /// 草稿的第一个问题，或被编辑的机密已不存在时的
    /// [`SecretError::NotFound`]。
    pub fn apply(&mut self, draft: &SecretDraft) -> Result<String, SecretError> {
        validate_draft(draft, &self.names())?;
        let value = draft
            .value
            .as_ref()
            .map(|value| SecretValue::new(value.expose().trim()));
        let context = draft.context.trim().to_string();
        match &draft.original {
            None => {
                let Some(value) = value else {
                    return Err(SecretError::ValueEmpty);
                };
                self.secrets.push(Secret {
                    name: draft.name.clone(),
                    value,
                    context,
                });
            }
            Some(original) => {
                let Some(secret) = self
                    .secrets
                    .iter_mut()
                    .find(|secret| secret.name == *original)
                else {
                    return Err(SecretError::NotFound(original.clone()));
                };
                secret.name.clone_from(&draft.name);
                if let Some(value) = value {
                    secret.value = value;
                }
                secret.context = context;
            }
        }
        Ok(draft.name.clone())
    }

    /// 删除名为 `name` 的机密；返回是否删掉了。
    pub fn remove(&mut self, name: &str) -> bool {
        let before = self.secrets.len();
        self.secrets.retain(|secret| secret.name != name);
        self.secrets.len() != before
    }

    /// 把每个指向已存机密的 `<secret:NAME>` 换成其值——名字大小写不敏感。
    /// 指向不存在机密的占位符原样保留（要执行东西的调用方会先拒绝它，见
    /// [`refusal_for`](Self::refusal_for)），插入的值也不会被再次扫描。
    #[must_use]
    pub fn expand<'a>(&self, text: &'a str) -> Cow<'a, str> {
        if self.secrets.is_empty() || !text.contains(PLACEHOLDER_OPEN) {
            return Cow::Borrowed(text);
        }
        let mut out: Option<String> = None;
        let mut copied = 0;
        for found in placeholders(text) {
            let Some(secret) = self.lookup(found.name) else {
                continue;
            };
            let buf = out.get_or_insert_with(|| String::with_capacity(text.len()));
            buf.push_str(&text[copied..found.start]);
            buf.push_str(secret.value.expose());
            copied = found.end;
        }
        match out {
            None => Cow::Borrowed(text),
            Some(mut buf) => {
                buf.push_str(&text[copied..]);
                Cow::Owned(buf)
            }
        }
    }

    /// `text` 里没有任何已存机密能应答的 `<secret:NAME>` 名字——各一次、按
    /// 原文、按出现顺序。什么都没存就没什么可查。
    #[must_use]
    pub fn unknown_placeholders(&self, text: &str) -> Vec<String> {
        let mut unknown: Vec<String> = Vec::new();
        if self.secrets.is_empty() || !text.contains(PLACEHOLDER_OPEN) {
            return unknown;
        }
        for found in placeholders(text) {
            let known = self.lookup(found.name).is_some();
            if !known && !unknown.iter().any(|name| name == found.name) {
                unknown.push(found.name.to_string());
            }
        }
        unknown
    }

    /// 一次调用点名了 `unknown` 里的占位符时，代替运行所给的说明：它写了
    /// 哪些名字、已存的有哪些——一步就能纠正笔误——以及缺失的机密从哪来，
    /// 好让模型把用户引到页面，而不是在聊天里索要值。
    #[must_use]
    pub fn unknown_refusal(&self, unknown: &[String]) -> String {
        let written = join_placeholders(unknown.iter().map(String::as_str));
        let stored = join_placeholders(self.secrets.iter().map(|secret| secret.name.as_str()));
        let verdict = if unknown.len() == 1 {
            "is not a stored secret"
        } else {
            "are not stored secrets"
        };
        format!(
            "Not run: {written} {verdict}. Stored: {stored}. The user adds secrets with /secrets."
        )
    }

    /// 一次调用的 `texts` 里若有未存的机密名——跨全部文本、每个名字一次——
    /// 它欠下的拒绝说明（[`unknown_refusal`](Self::unknown_refusal)）；全都
    /// 有主时为 `None`。
    #[must_use]
    pub fn refusal_for<'t>(&self, texts: impl IntoIterator<Item = &'t str>) -> Option<String> {
        let mut unknown: Vec<String> = Vec::new();
        for text in texts {
            for name in self.unknown_placeholders(text) {
                if !unknown.contains(&name) {
                    unknown.push(name);
                }
            }
        }
        if unknown.is_empty() {
            None
        } else {
            Some(self.unknown_refusal(&unknown))
        }
    }

    /// [`expand`](Self::expand)，但会拒绝指向不存在机密的占位符
    /// （[`refusal_for`](Self::refusal_for)）——给用户亲手输入的命令用，它没有
    /// 别的检查。
    ///
    /// # Errors
    /// `text` 点名了未存的机密时的拒绝说明。
    pub fn expand_checked<'a>(&self, text: &'a str) -> Result<Cow<'a, str>, String> {
        match self.refusal_for([text]) {
            Some(refusal) => Err(refusal),
            None => Ok(self.expand(text)),
        }
    }

    /// 把每一处精确出现的已存值换成它的占位符。同一位置能匹配多个值时长的
    /// 胜出，于是包含另一个值的值会被整体藏住；长值还允许跨一个折行匹配
    /// （[`WRAP_MATCH_MIN_CHARS`]）；不含任何值时借用原文。
    #[must_use]
    pub fn redact<'a>(&self, text: &'a str) -> Cow<'a, str> {
        self.scan(text, false).text
    }

    /// [`redact`](Self::redact) 用于**用户**输入的内容——消息、`!` 命令、回答
    /// ——在会话保存它之前（`docs/state/secrets.md` *What the user types*）。
    /// 唯一的区别：用户为已存机密写下的占位符按原样保留，大小写也不动，哪怕
    /// 某个值是它的一部分（`secret` 是常见密码，而 `<secret:DB_PASSWORD>`
    /// 包含它）。指向未存机密的占位符只是普通文本，所以被当作名字输入的值
    /// 仍会被藏住。这里产出的每个占位符都指向已存机密，因此脱敏过的消息再
    /// 脱敏仍是自己；不含任何值时借用原文。
    #[must_use]
    pub fn redact_message<'a>(&self, text: &'a str) -> RedactedMessage<'a> {
        let mut masked = Vec::new();
        if self.secrets.is_empty() {
            return RedactedMessage {
                text: Cow::Borrowed(text),
                masked,
            };
        }
        let mut out = String::with_capacity(text.len());
        let mut copied = 0;
        for found in placeholders(text).filter(|found| self.lookup(found.name).is_some()) {
            self.push_redacted(&mut out, &text[copied..found.start], &mut masked);
            out.push_str(&text[found.start..found.end]);
            copied = found.end;
        }
        self.push_redacted(&mut out, &text[copied..], &mut masked);
        let text = if masked.is_empty() {
            Cow::Borrowed(text)
        } else {
            Cow::Owned(out)
        };
        RedactedMessage { text, masked }
    }

    /// 把 `text` 脱敏后追加到 `out`，并在 `masked` 里记下值被替换的机密。
    /// 这一段夹在消息原本就有的已存占位符之间，所以脱敏结果里每个指向已存
    /// 机密的占位符都是脱敏自己产出的；指向未存机密的那个是用户敲的，跳过。
    fn push_redacted(&self, out: &mut String, text: &str, masked: &mut Vec<String>) {
        let redacted = self.redact(text);
        if let Cow::Owned(redacted) = &redacted {
            for found in placeholders(redacted) {
                let known = self.lookup(found.name).is_some();
                if known && !masked.iter().any(|name| name == found.name) {
                    masked.push(found.name.to_string());
                }
            }
        }
        out.push_str(&redacted);
    }

    /// [`redact`](Self::redact) 用于**结尾被切掉**的文本——被截断的输出。
    /// 切在值中间会把前半段留下，整值匹配抓不到，于是至少
    /// [`MIN_SECRET_VALUE_CHARS`] 个字符、且可能是一个值开头的尾部片段，也
    /// 遮成该值的占位符。
    #[must_use]
    pub fn redact_cut_tail<'a>(&self, text: &'a str) -> Cow<'a, str> {
        let scanned = self.scan(text, true);
        let Some(name) = scanned.pending else {
            return scanned.text;
        };
        let tail = &text[scanned.decided..];
        let mut out = scanned.text.into_owned();
        if tail.chars().count() >= MIN_SECRET_VALUE_CHARS {
            out.push_str(&placeholder(&name));
        } else {
            out.push_str(tail);
        }
        Cow::Owned(out)
    }

    /// 每次脱敏背后的那一趟贪心左到右扫描。每个位置上，能对齐的最长值胜出；
    /// 若 `hold` 为真，遇到“更长的值还可能在此补全”的位置就停下（流式与
    /// 截尾场景），于是它之前的全部内容都按整段文本的判定定稿。
    fn scan<'t>(&self, text: &'t str, hold: bool) -> Scanned<'t> {
        let order = self.by_descending_value_len();
        if order.is_empty() {
            return Scanned {
                text: Cow::Borrowed(text),
                decided: text.len(),
                pending: None,
            };
        }
        let bytes = text.as_bytes();
        let mut out: Option<String> = None;
        let mut copied = 0;
        let mut at = 0;
        while at < text.len() {
            match match_at(&order, bytes, at, hold) {
                AtPosition::Complete(secret, end) => {
                    let buf = out.get_or_insert_with(|| String::with_capacity(text.len()));
                    buf.push_str(&text[copied..at]);
                    buf.push_str(&placeholder(&secret.name));
                    at = end;
                    copied = end;
                }
                AtPosition::Held(secret) => {
                    return Scanned {
                        text: finish_scan(out, text, copied, at),
                        decided: at,
                        pending: Some(secret.name.clone()),
                    };
                }
                AtPosition::Free => {
                    at += text[at..].chars().next().map_or(1, char::len_utf8);
                }
            }
        }
        Scanned {
            text: finish_scan(out, text, copied, text.len()),
            decided: text.len(),
            pending: None,
        }
    }

    /// 非空值按长度从长到短——同一位置多个值可选时的优先级。
    fn by_descending_value_len(&self) -> Vec<&Secret> {
        let mut order: Vec<&Secret> = self
            .secrets
            .iter()
            .filter(|secret| !secret.value.is_empty())
            .collect();
        order.sort_by_key(|secret| std::cmp::Reverse(secret.value.expose().len()));
        order
    }

    /// 提醒里的清单：每条机密一行 `- <secret:NAME>: context`（没有说明则为
    /// `- <secret:NAME>`），说明里的空白折叠，并截到
    /// [`MAX_SECRET_CONTEXT_CHARS`]。
    #[must_use]
    pub fn listing(&self) -> String {
        self.secrets
            .iter()
            .map(listing_row)
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// `at` 处能匹配到什么。
enum AtPosition<'s> {
    /// 某个值完整出现，结束于第二个字段。
    Complete(&'s Secret, usize),
    /// 某个值还可能在此补全（只有 `hold` 时出现）。
    Held(&'s Secret),
    /// 没有任何值从这里开始。
    Free,
}

/// 按优先级在 `at` 处找第一个能完整匹配的值；若 `hold`，遇到第一个可能还在
/// 补全的值就停。
fn match_at<'s>(order: &[&'s Secret], bytes: &[u8], at: usize, hold: bool) -> AtPosition<'s> {
    for secret in order {
        let value = secret.value.expose();
        let wraps = value.chars().count() >= WRAP_MATCH_MIN_CHARS;
        match fit(bytes, at, value.as_bytes(), wraps) {
            Fit::Whole(end) => return AtPosition::Complete(secret, end),
            Fit::Partial if hold => return AtPosition::Held(secret),
            Fit::Partial | Fit::No => {}
        }
    }
    AtPosition::Free
}

/// 一条机密的清单行。
fn listing_row(secret: &Secret) -> String {
    let context = secret
        .context
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if context.is_empty() {
        return format!("- {}", placeholder(&secret.name));
    }
    format!(
        "- {}: {}",
        placeholder(&secret.name),
        cap_chars(&context, MAX_SECRET_CONTEXT_CHARS)
    )
}

/// 用 `, ` 把若干名字的占位符连起来。
fn join_placeholders<'a>(names: impl Iterator<Item = &'a str>) -> String {
    names.map(placeholder).collect::<Vec<_>>().join(", ")
}

/// 已脱敏文本截至 `end` 的部分：没有替换时借用原文。
fn finish_scan<'t>(out: Option<String>, text: &'t str, copied: usize, end: usize) -> Cow<'t, str> {
    match out {
        None => Cow::Borrowed(&text[..end]),
        Some(mut buf) => {
            buf.push_str(&text[copied..end]);
            Cow::Owned(buf)
        }
    }
}

/// `text` 截到 `max` 个字符；真的截了就把最后一个字符换成省略号。
fn cap_chars(text: &str, max: usize) -> Cow<'_, str> {
    if text.chars().count() <= max {
        return Cow::Borrowed(text);
    }
    let mut capped: String = text.chars().take(max.saturating_sub(1)).collect();
    capped.push('…');
    Cow::Owned(capped)
}

/// `<system-reminder>` 里的机密段落（`reminder`）：
/// [`SECRET_LISTING_HEADER`] 加清单。空进空出——没有机密的会话对此只字不提。
#[must_use]
pub fn secret_section(listing: &str) -> String {
    let listing = listing.trim();
    if listing.is_empty() {
        return String::new();
    }
    format!("{SECRET_LISTING_HEADER}\n\n{listing}")
}

/// 工具调用的 JSON `arguments`，每个字符串里的占位符都已展开
/// （[`SecretStore::expand`]）——没有变化时返回 `None`，调用按模型原文运行。
/// 键不动；不是 JSON 的参数留给执行器拒绝。
///
/// # Errors
/// [`check_arguments`] 的拒绝：某个占位符指向未存的机密，且什么都没展开。
pub fn expand_arguments(store: &SecretStore, arguments: &str) -> Result<Option<String>, String> {
    // `secret:` 能挺过 JSON 对 `<` 的转义（`\u003c`）；以解析结果为准。
    if store.is_empty() || !arguments.contains("secret:") {
        return Ok(None);
    }
    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(arguments) else {
        return Ok(None);
    };
    if let Some(refusal) = store.refusal_for(json_strings(&value)) {
        return Err(refusal);
    }
    if !expand_json(store, &mut value) {
        return Ok(None);
    }
    Ok(serde_json::to_string(&value).ok())
}

/// 拒绝参数里点名了未存机密的工具调用
/// （[`SecretStore::unknown_placeholders`]）：照写运行的话，拼错的占位符会
/// 以字面文本到达工具——在提示符前敲错密码、用它调 API、写进看起来已写好
/// 的配置文件。每个 JSON **字符串**都检查，键不动；不是 JSON 的参数留给
/// 执行器拒绝。
///
/// # Errors
/// 没人应答的名字对应的 [`SecretStore::unknown_refusal`]。
pub fn check_arguments(store: &SecretStore, arguments: &str) -> Result<(), String> {
    if store.is_empty() || !arguments.contains("secret:") {
        return Ok(());
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(arguments) else {
        return Ok(());
    };
    match store.refusal_for(json_strings(&value)) {
        Some(refusal) => Err(refusal),
        None => Ok(()),
    }
}

/// `value` 里所有的字符串——占位符可能所在的参数值，键除外。
fn json_strings(value: &serde_json::Value) -> Vec<&str> {
    let mut out = Vec::new();
    collect_json_strings(value, &mut out);
    out
}

/// [`json_strings`] 的递归体。
fn collect_json_strings<'v>(value: &'v serde_json::Value, out: &mut Vec<&'v str>) {
    match value {
        serde_json::Value::String(text) => out.push(text),
        serde_json::Value::Array(items) => {
            for item in items {
                collect_json_strings(item, out);
            }
        }
        serde_json::Value::Object(fields) => {
            for item in fields.values() {
                collect_json_strings(item, out);
            }
        }
        _ => {}
    }
}

/// 展开 `value` 里每个字符串；返回是否有变化。
fn expand_json(store: &SecretStore, value: &mut serde_json::Value) -> bool {
    match value {
        serde_json::Value::String(text) => match store.expand(text) {
            Cow::Borrowed(_) => false,
            Cow::Owned(expanded) => {
                *text = expanded;
                true
            }
        },
        serde_json::Value::Array(items) => items
            .iter_mut()
            .fold(false, |changed, item| expand_json(store, item) | changed),
        serde_json::Value::Object(fields) => fields
            .values_mut()
            .fold(false, |changed, item| expand_json(store, item) | changed),
        _ => false,
    }
}

/// 分片到达的文本上的脱敏——正在运行的命令输出。跨两片的值照样能抓住：可能
/// 还会长成一个值的尾部被**留住**，等下一片来判定，而它之前的一切都按
/// [`SecretStore::redact`] 对整段文本的做法脱敏。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StreamRedactor {
    held: String,
}

impl StreamRedactor {
    /// 吃下一片：已定稿的文本，已脱敏。仍可能是一个值开头的部分继续留着。
    pub fn push(&mut self, store: &SecretStore, chunk: &str) -> String {
        self.held.push_str(chunk);
        let scanned = store.scan(&self.held, true);
        let decided = scanned.decided;
        let out = scanned.text.into_owned();
        self.held.drain(..decided);
        out
    }

    /// 留住的文本——未定稿，尚未发出。
    #[must_use]
    pub fn held(&self) -> &str {
        &self.held
    }

    /// 流结束：把留住的文本脱敏后交出。
    pub fn finish(&mut self, store: &SecretStore) -> String {
        let held = std::mem::take(&mut self.held);
        store.redact(&held).into_owned()
    }
}

/// 磁盘上的 `secrets.json`：每条机密一个记录。
#[derive(Debug, Default, Serialize, Deserialize)]
struct SecretsFileFormat {
    #[serde(default)]
    secrets: Vec<SecretRecord>,
}

/// 文件里的一条机密。
#[derive(Debug, Serialize, Deserialize)]
struct SecretRecord {
    name: String,
    value: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    context: String,
}

impl SecretRecord {
    /// 从一条机密生成记录。
    fn from_secret(secret: &Secret) -> Self {
        Self {
            name: secret.name.clone(),
            value: secret.value.expose().to_string(),
            context: secret.context.clone(),
        }
    }

    /// 转回机密；名字或值不合法时 `None`。
    fn into_secret(self) -> Option<Secret> {
        validate_name(&self.name).ok()?;
        validate_value(&self.value).ok()?;
        Some(Secret {
            name: self.name,
            value: SecretValue::new(self.value.trim()),
            context: self.context.trim().to_string(),
        })
    }
}

/// 解析 `secrets.json`。空白文本是空 store；名字非法、值太短或名字重复的
/// 记录跳过。
///
/// # Errors
/// 文本不是该文件的 JSON 时，解析错误的说明。
pub fn parse_secrets_file(text: &str) -> Result<SecretStore, String> {
    if text.trim().is_empty() {
        return Ok(SecretStore::new());
    }
    let file: SecretsFileFormat = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let mut store = SecretStore::new();
    for record in file.secrets {
        if store.contains(&record.name) {
            continue;
        }
        let Some(secret) = record.into_secret() else {
            continue;
        };
        store.secrets.push(secret);
    }
    Ok(store)
}

/// 把 `store` 格式化成 `secrets.json`：缩进 JSON，结尾一个换行。
#[must_use]
pub fn format_secrets_file(store: &SecretStore) -> String {
    let file = SecretsFileFormat {
        secrets: store
            .secrets
            .iter()
            .map(SecretRecord::from_secret)
            .collect(),
    };
    let mut text = serde_json::to_string_pretty(&file).unwrap_or_default();
    text.push('\n');
    text
}

/// 机密，在加载与保存它们的边界、展开与脱敏的执行器、以及列出它们的页面
/// 之间共享——沿用 `skills::SkillRegistry` 的模式：一把锁，按句柄克隆。
/// `Debug` 只报条数，不点名。
#[derive(Clone, Default)]
pub struct SecretRegistry {
    state: Arc<Mutex<SecretStore>>,
}

impl fmt::Debug for SecretRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self.with(SecretStore::len);
        f.debug_struct("SecretRegistry")
            .field("secrets", &count)
            .finish()
    }
}

impl SecretRegistry {
    /// 持有 `store` 的 registry。
    #[must_use]
    pub fn new(store: SecretStore) -> Self {
        Self {
            state: Arc::new(Mutex::new(store)),
        }
    }

    /// 拿住锁——中毒也继续：数据仍在，读取方不该因此崩掉。
    fn lock(&self) -> std::sync::MutexGuard<'_, SecretStore> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// 在锁内读取 store。
    pub fn with<R>(&self, read: impl FnOnce(&SecretStore) -> R) -> R {
        let store = self.lock();
        read(&store)
    }

    /// 整体换掉 store——一次加载，或一次保存的结果。
    pub fn replace(&self, store: SecretStore) {
        *self.lock() = store;
    }

    /// store 的副本，含值——给边界的保存用。
    #[must_use]
    pub fn snapshot(&self) -> SecretStore {
        self.with(SecretStore::clone)
    }

    /// 是否没有机密。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.with(SecretStore::is_empty)
    }

    /// [`SecretStore::metas`]。
    #[must_use]
    pub fn metas(&self) -> Vec<SecretMeta> {
        self.with(SecretStore::metas)
    }

    /// [`SecretStore::listing`]。
    #[must_use]
    pub fn listing(&self) -> String {
        self.with(SecretStore::listing)
    }

    /// [`SecretStore::redact`]，转为 owned。
    #[must_use]
    pub fn redact(&self, text: &str) -> String {
        self.with(|store| store.redact(text).into_owned())
    }

    /// [`SecretStore::redact_cut_tail`]，转为 owned。
    #[must_use]
    pub fn redact_cut_tail(&self, text: &str) -> String {
        self.with(|store| store.redact_cut_tail(text).into_owned())
    }

    /// [`SecretStore::expand`]，转为 owned。
    #[must_use]
    pub fn expand(&self, text: &str) -> String {
        self.with(|store| store.expand(text).into_owned())
    }

    /// 在共享 store 上跑 [`expand_arguments`]。
    ///
    /// # Errors
    /// 参数点名了未存机密时的拒绝说明。
    pub fn expand_arguments(&self, arguments: &str) -> Result<Option<String>, String> {
        self.with(|store| expand_arguments(store, arguments))
    }

    /// 在共享 store 上跑 [`check_arguments`]。
    ///
    /// # Errors
    /// 参数点名了未存机密时的拒绝说明。
    pub fn check_arguments(&self, arguments: &str) -> Result<(), String> {
        self.with(|store| check_arguments(store, arguments))
    }

    /// [`SecretStore::expand_checked`]，转为 owned。
    ///
    /// # Errors
    /// `text` 点名了未存机密时的拒绝说明。
    pub fn expand_checked(&self, text: &str) -> Result<String, String> {
        self.with(|store| store.expand_checked(text).map(Cow::into_owned))
    }

    /// 本 registry 的脱敏半边（[`SecretRedactor`]），共享同一个 store——给
    /// 纯核心用：它可以把用户输入里的值拿**出去**，但永不持有值。
    #[must_use]
    pub fn redactor(&self) -> SecretRedactor {
        SecretRedactor {
            registry: self.clone(),
        }
    }
}

/// [`SecretRegistry`] 的脱敏半边：只把值从文本里**拿出去**，别的什么都不
/// 做——不展开、不列清单、没有可读的值。`app::App` 持有它来脱敏用户输入
/// （`docs/state/secrets.md` *What the user types*），因为纯核心从不持有已存
/// 的值。它与 registry 共享 store，所以交出去之后再保存的机密也会立刻被遮住；
/// 默认值不挂任何 registry，什么都不遮。`Debug` 只报条数，不点名。
#[derive(Clone, Default)]
pub struct SecretRedactor {
    registry: SecretRegistry,
}

impl fmt::Debug for SecretRedactor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecretRedactor")
            .field("registry", &self.registry)
            .finish()
    }
}

impl SecretRedactor {
    /// 在共享 store 上跑 [`SecretStore::redact_message`]。
    #[must_use]
    pub fn redact_message<'a>(&self, text: &'a str) -> RedactedMessage<'a> {
        self.registry.with(|store| store.redact_message(text))
    }
}

/// 一次发送遮住了 `names` 的值（[`RedactedMessage::masked`]）时的提示——
/// 没遮任何东西时为 `None`。气泡已不再显示用户敲的内容，这条提示说明原因。
#[must_use]
pub fn masked_notice(names: &[String]) -> Option<String> {
    if names.is_empty() {
        return None;
    }
    let listed = join_placeholders(names.iter().map(String::as_str));
    let values = if names.len() == 1 { "value" } else { "values" };
    Some(format!("Hid the {values} of {listed} from the agent"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一条机密。
    fn secret(name: &str, value: &str, context: &str) -> Secret {
        Secret {
            name: name.into(),
            value: SecretValue::new(value),
            context: context.into(),
        }
    }

    /// 由 `(名字, 值)` 组成的 store，说明为空。
    fn store_of(pairs: &[(&str, &str)]) -> SecretStore {
        SecretStore {
            secrets: pairs
                .iter()
                .map(|(name, value)| secret(name, value, ""))
                .collect(),
        }
    }

    fn draft(name: &str, value: Option<&str>) -> SecretDraft {
        SecretDraft {
            original: None,
            name: name.into(),
            value: value.map(SecretValue::new),
            context: String::new(),
        }
    }

    // --- 名字、值与草稿 ---

    #[test]
    fn a_placeholder_is_the_angle_bracket_form() {
        assert_eq!(placeholder("API_KEY"), "<secret:API_KEY>");
        assert_eq!(
            format!("{PLACEHOLDER_OPEN}KEY{PLACEHOLDER_CLOSE}"),
            "<secret:KEY>"
        );
    }

    #[test]
    fn typed_names_normalize_to_environment_variable_shape() {
        let typed = "github token";
        let normalized: String = typed.chars().filter_map(normalize_name_char).collect();
        assert_eq!(normalized, "GITHUB_TOKEN");
        assert_eq!(normalize_name("my.api-key 2"), "MY_API_KEY_2");
    }

    #[test]
    fn names_follow_the_variable_grammar() {
        for good in ["KEY", "_X", "A1", "A_B_C", &"A".repeat(MAX_SECRET_NAME_LEN)] {
            assert_eq!(validate_name(good), Ok(()), "{good}");
        }
        for (bad, want) in [
            ("", SecretError::NameEmpty),
            ("1KEY", SecretError::NameInvalid),
            ("key", SecretError::NameInvalid),
            ("A-B", SecretError::NameInvalid),
            (
                &"A".repeat(MAX_SECRET_NAME_LEN + 1)[..],
                SecretError::NameTooLong,
            ),
        ] {
            assert_eq!(validate_name(bad), Err(want), "{bad}");
        }
    }

    #[test]
    fn values_must_be_long_enough_to_redact_safely() {
        assert_eq!(validate_value("hunter22"), Ok(()));
        assert_eq!(validate_value("  hunter22  "), Ok(()), "存下来的值会 trim");
        assert_eq!(validate_value(""), Err(SecretError::ValueEmpty));
        assert_eq!(validate_value("   "), Err(SecretError::ValueEmpty));
        // 更短的值藏不住什么，却会撕碎普通输出。
        assert_eq!(validate_value("abc"), Err(SecretError::ValueTooShort));
    }

    #[test]
    fn every_error_reads_as_a_complete_sentence() {
        assert_eq!(SecretError::NameEmpty.to_string(), "Enter a name.");
        assert_eq!(
            SecretError::NameTooLong.to_string(),
            "Names are at most 64 characters."
        );
        assert_eq!(
            SecretError::NameInvalid.to_string(),
            "Names use A-Z, 0-9 and _, and don't start with a digit."
        );
        assert_eq!(
            SecretError::NameTaken("API_KEY".into()).to_string(),
            "<secret:API_KEY> already exists."
        );
        assert_eq!(SecretError::ValueEmpty.to_string(), "Enter a value.");
        assert_eq!(
            SecretError::ValueTooShort.to_string(),
            "Values need at least 4 characters."
        );
        assert_eq!(
            SecretError::NotFound("GONE".into()).to_string(),
            "<secret:GONE> no longer exists."
        );
        // 名字类问题让表单把焦点放回名字字段。
        assert!(SecretError::NameEmpty.is_about_name());
        assert!(SecretError::NameTooLong.is_about_name());
        assert!(SecretError::NameInvalid.is_about_name());
        assert!(SecretError::NameTaken("K".into()).is_about_name());
        assert!(!SecretError::ValueEmpty.is_about_name());
        assert!(!SecretError::ValueTooShort.is_about_name());
        assert!(!SecretError::NotFound("K".into()).is_about_name());
    }

    #[test]
    fn a_new_secret_needs_a_free_name_and_a_value() {
        let names = vec!["KEY".to_string()];
        assert_eq!(
            validate_draft(&draft("", Some("hunter22")), &names),
            Err(SecretError::NameEmpty)
        );
        assert_eq!(
            validate_draft(&draft("KEY", Some("hunter22")), &names),
            Err(SecretError::NameTaken("KEY".into()))
        );
        assert_eq!(
            validate_draft(&draft("OTHER", None), &names),
            Err(SecretError::ValueEmpty),
            "新建不给值不行"
        );
        assert_eq!(
            validate_draft(&draft("OTHER", Some("hunter22")), &names),
            Ok(())
        );
    }

    #[test]
    fn an_edit_may_keep_its_value_and_its_own_name() {
        let names = vec!["KEY".to_string()];
        let mut edit = draft("KEY", None);
        edit.original = Some("KEY".into());
        assert_eq!(
            validate_draft(&edit, &names),
            Ok(()),
            "编辑自己时名字不算被占"
        );
    }

    #[test]
    fn applying_drafts_adds_edits_renames_and_trims() {
        let mut store = SecretStore::new();
        let mut first = draft("FIRST", Some("  one-value\n"));
        first.context = " ctx ".into();
        assert_eq!(store.apply(&first), Ok("FIRST".into()));
        store
            .apply(&draft("SECOND", Some("two-value")))
            .expect("第二份");
        assert_eq!(store.names(), ["FIRST", "SECOND"]);
        assert_eq!(store.secrets()[0].value.expose(), "one-value", "值会 trim");
        assert_eq!(store.secrets()[0].context, "ctx");

        // 不带值的编辑保留原值，也保留原位。
        let mut rename = draft("RENAMED", None);
        rename.original = Some("FIRST".into());
        rename.context = "about it".into();
        store.apply(&rename).expect("改名");
        assert_eq!(store.names(), ["RENAMED", "SECOND"]);
        assert_eq!(store.secrets()[0].value.expose(), "one-value");
        assert_eq!(store.secrets()[0].context, "about it");

        // 带值则替换旧值。
        let mut fresh = draft("SECOND", Some("fresh-value"));
        fresh.original = Some("SECOND".into());
        store.apply(&fresh).expect("换值");
        assert_eq!(store.secrets()[1].value.expose(), "fresh-value");

        let mut gone = draft("GONE", None);
        gone.original = Some("GONE".into());
        assert_eq!(
            store.apply(&gone),
            Err(SecretError::NotFound("GONE".into()))
        );
    }

    #[test]
    fn removing_a_secret_forgets_it() {
        let mut store = store_of(&[("A", "aaaa"), ("B", "bbbb")]);
        assert!(store.remove("A"));
        assert_eq!(store.names(), ["B"]);
        assert!(!store.remove("A"));
        assert_eq!(store.len(), 1);
    }

    #[test]
    fn metas_carry_everything_but_the_value() {
        let store = SecretStore {
            secrets: vec![secret("A", "aaaa", "first"), secret("B", "bbbb", "")],
        };
        assert_eq!(
            store.metas(),
            vec![
                SecretMeta {
                    name: "A".into(),
                    context: "first".into()
                },
                SecretMeta {
                    name: "B".into(),
                    context: String::new()
                },
            ]
        );
    }

    // --- 展开 ---

    #[test]
    fn expansion_swaps_known_placeholders_for_their_values() {
        let store = store_of(&[("API_KEY", "hunter22"), ("TOKEN", "tok-9")]);
        assert_eq!(
            store.expand("Bearer <secret:API_KEY> and <secret:TOKEN>"),
            "Bearer hunter22 and tok-9"
        );
        // 名字按 ASCII 大小写不敏感匹配。
        assert_eq!(store.expand("<secret:api_key>"), "hunter22");
    }

    #[test]
    fn expansion_leaves_what_it_cannot_resolve_alone() {
        let store = store_of(&[("API_KEY", "hunter22")]);
        // 只换整枚占位符：未存的名字、只露出一半的、名字里带杂字符的，都
        // 原样保留。
        for text in [
            "<secret:MISSING>",
            "<secret:API_KE",
            "<secret:API-KEY>",
            "<secret:>",
            "no placeholder",
        ] {
            assert_eq!(store.expand(text), text, "{text}");
        }
    }

    #[test]
    fn an_inserted_value_is_never_expanded_again() {
        // 值里恰好写着另一个占位符——展开只扫原文，不会再扫插入的内容。
        let store = store_of(&[("A", "<secret:B>"), ("B", "bbbb")]);
        assert_eq!(store.expand("<secret:A>"), "<secret:B>");
    }

    // --- 脱敏 ---

    #[test]
    fn redaction_swaps_every_value_for_its_placeholder() {
        let store = store_of(&[("API_KEY", "hunter22")]);
        let text = "ran with hunter22, then hunter22 again";
        let redacted = store.redact(text);
        assert_eq!(
            redacted,
            "ran with <secret:API_KEY>, then <secret:API_KEY> again"
        );
        assert!(matches!(redacted, Cow::Owned(_)));
        // 没有值可换时借用原文。
        assert!(matches!(store.redact("nothing here"), Cow::Borrowed(_)));
    }

    #[test]
    fn redaction_prefers_the_longer_value_at_a_position() {
        // 一个值包含另一个：更长的那个先胜出，整体被藏住，短值留下的碎片
        // 不会泄露后半段。
        let long = "abcdefghij";
        let short = "abc";
        for pairs in [
            [("LONG", long), ("SHORT", short)],
            [("SHORT", short), ("LONG", long)],
        ] {
            let store = store_of(&pairs);
            assert_eq!(store.redact(long), "<secret:LONG>");
        }
    }

    #[test]
    fn a_placeholder_emitted_by_redaction_is_never_redacted_into() {
        // 一个值恰好是另一个机密占位符的一部分：刚产出的占位符不能再被它
        // 咬一口。
        let store = store_of(&[("LONGNAME", "value-one"), ("X", "LONGNAME")]);
        assert_eq!(store.redact("value-one"), "<secret:LONGNAME>");
    }

    #[test]
    fn a_long_value_is_caught_across_a_terminals_row_break() {
        // 终端会在 120 列处折行，被拆成两行的 JWT 仍必须藏住。
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.signature";
        let (head, tail) = jwt.split_at(40);
        let store = store_of(&[("JWT", jwt)]);
        assert_eq!(
            store.redact(&format!("token {head}\n{tail} done")),
            "token <secret:JWT> done"
        );
        // 折行处也可以是 `\r\n`。
        assert_eq!(store.redact(&format!("{head}\r\n{tail}")), "<secret:JWT>");
        // 折行只允许夹在两个字符之间——不是“吃掉一整行”。
        assert_eq!(
            store.redact(&format!("{head}\nnot the tail {tail}")),
            format!("{head}\nnot the tail {tail}").as_str()
        );
        // 被截断在折行处：值还没到齐，这一轮不能当成命中。
        assert_eq!(
            store.redact(&format!("{head}\n")),
            format!("{head}\n").as_str()
        );
    }

    #[test]
    fn a_short_value_only_matches_exactly() {
        let store = store_of(&[("PIN", "1234")]);
        assert_eq!(store.redact("pin 1234"), "pin <secret:PIN>");
        // 短值不跨折行：`12\n34` 是普通输出。
        assert_eq!(store.redact("12\n34"), "12\n34");
    }

    #[test]
    fn a_cut_tail_masks_the_piece_of_a_value_left_behind() {
        let store = store_of(&[("API_KEY", "hunter22")]);
        assert_eq!(
            store.redact_cut_tail("prefix hunter"),
            "prefix <secret:API_KEY>"
        );
        // 尾部短于最小值：不是任何值可信的开头，原样保留。
        assert_eq!(store.redact_cut_tail("prefix hu"), "prefix hu");
        // 完整值仍按普通规则替换。
        assert_eq!(
            store.redact_cut_tail("prefix hunter22"),
            "prefix <secret:API_KEY>"
        );
        assert!(matches!(
            store.redact_cut_tail("nothing"),
            Cow::Borrowed("nothing")
        ));
    }

    #[test]
    fn expansion_then_redaction_round_trips() {
        let store = store_of(&[("API_KEY", "hunter22")]);
        let text = "curl -H 'Authorization: <secret:API_KEY>'";
        let expanded = store.expand(text);
        assert_eq!(expanded, "curl -H 'Authorization: hunter22'");
        assert_eq!(store.redact(&expanded), text);
    }

    // --- 用户输入的消息 ---

    #[test]
    fn a_value_the_user_types_becomes_its_placeholder() {
        let store = store_of(&[("API_KEY", "hunter22"), ("TOKEN", "tok-9")]);
        let typed = "use hunter22 not tok-9";
        let redacted = store.redact_message(typed);
        assert_eq!(redacted.text, "use <secret:API_KEY> not <secret:TOKEN>");
        assert_eq!(redacted.masked, ["API_KEY", "TOKEN"]);
        // 同一份值出现多次只记一次。
        let repeated = store.redact_message("hunter22 and hunter22");
        assert_eq!(repeated.masked, ["API_KEY"]);
    }

    #[test]
    fn a_placeholder_the_user_wrote_is_kept_as_written() {
        // 用户为已存机密写的占位符原样保留，大小写也不动。
        let store = store_of(&[("DB_PASSWORD", "secret")]);
        let typed = "connect with <secret:db_password>";
        let redacted = store.redact_message(typed);
        assert_eq!(redacted.text, typed);
        assert!(redacted.masked.is_empty(), "没替换任何值");
        assert!(matches!(redacted.text, Cow::Borrowed(_)));
    }

    #[test]
    fn a_placeholder_naming_nothing_stored_is_ordinary_text() {
        let store = store_of(&[("API_KEY", "hunter22")]);
        let typed = "what is <secret:MISSING>?";
        let redacted = store.redact_message(typed);
        assert_eq!(redacted.text, typed);
        assert!(redacted.masked.is_empty());
        // 但一个*值*恰好写成未存占位符的样子，仍会被藏住。
        let odd = store_of(&[("A", "<secret:MISSING>")]);
        assert_eq!(
            odd.redact_message("x <secret:MISSING> y").text,
            "x <secret:A> y"
        );
    }

    #[test]
    fn a_redacted_message_redacts_to_itself() {
        let store = store_of(&[("API_KEY", "hunter22")]);
        let once = store.redact_message("key=hunter22");
        let twice = store.redact_message(&once.text);
        assert_eq!(twice.text, once.text);
        assert!(twice.masked.is_empty(), "占位符不能再被替换一次");
    }

    #[test]
    fn a_typed_command_redacts_then_expands_back_to_itself() {
        let store = store_of(&[("API_KEY", "hunter22")]);
        let typed = "curl -H 'x: hunter22' https://example.test";
        let redacted = store.redact_message(typed);
        assert_eq!(
            store.expand_checked(&redacted.text),
            Ok(Cow::Owned(typed.to_string())),
            "用户敲的值先藏、再展开，命令照原样运行"
        );
    }

    #[test]
    fn the_redactor_shares_the_registrys_store() {
        // 纯核心持有脱敏半边：之后保存进 registry 的值也会立刻被遮住。
        let registry = SecretRegistry::new(SecretStore::new());
        let redactor = registry.redactor();
        assert_eq!(
            redactor.redact_message("hunter22").text,
            "hunter22",
            "空 registry 什么都不遮"
        );
        registry.replace(store_of(&[("API_KEY", "hunter22")]));
        assert_eq!(redactor.redact_message("hunter22").text, "<secret:API_KEY>");
        assert!(
            SecretRedactor::default()
                .redact_message("hunter22")
                .masked
                .is_empty()
        );
    }

    #[test]
    fn the_masked_notice_names_what_a_send_hid() {
        assert_eq!(masked_notice(&[]), None);
        assert_eq!(
            masked_notice(&["API_KEY".to_string()]).as_deref(),
            Some("Hid the value of <secret:API_KEY> from the agent")
        );
        assert_eq!(
            masked_notice(&["A".to_string(), "B".to_string()]).as_deref(),
            Some("Hid the values of <secret:A>, <secret:B> from the agent")
        );
    }

    // --- 工具参数 ---

    #[test]
    fn arguments_expand_inside_every_json_string() {
        let store = store_of(&[("API_KEY", "hunter22")]);
        let arguments =
            r#"{"command":"curl -H 'x: <secret:API_KEY>'","env":{"K":"<secret:API_KEY>"},"n":1}"#;
        let expanded = expand_arguments(&store, arguments)
            .expect("不应拒绝")
            .expect("应当展开");
        let value: serde_json::Value = serde_json::from_str(&expanded).expect("仍是 JSON");
        assert_eq!(value["command"], "curl -H 'x: hunter22'");
        assert_eq!(value["env"]["K"], "hunter22");
        assert_eq!(value["n"], 1);
        // 键不动：占位符只在值里。
        let keyed = expand_arguments(&store, r#"{"<secret:API_KEY>":"v"}"#).expect("不应拒绝");
        assert_eq!(keyed, None);
    }

    #[test]
    fn arguments_with_nothing_to_expand_are_left_to_the_model() {
        let store = store_of(&[("API_KEY", "hunter22")]);
        for arguments in [
            r#"{"command":"ls"}"#,
            "not json",
            r#"{"command":"no secret"}"#,
        ] {
            assert_eq!(expand_arguments(&store, arguments), Ok(None), "{arguments}");
        }
    }

    #[test]
    fn a_placeholder_naming_nothing_stored_refuses_the_arguments() {
        let store = store_of(&[("API_KEY", "hunter22")]);
        let err = expand_arguments(&store, r#"{"command":"<secret:TYPO>"}"#)
            .expect_err("未存的名字必须拒绝");
        assert!(err.contains("<secret:TYPO>"), "{err}");
        // 全都能解析时当然不拒绝。
        assert!(expand_arguments(&store, r#"{"command":"<secret:API_KEY>"}"#).is_ok());
    }

    #[test]
    fn unknown_placeholders_are_named_once_each_as_written() {
        let store = store_of(&[("API_KEY", "hunter22")]);
        assert_eq!(
            store.unknown_placeholders(
                "<secret:MISS> <secret:MISS> <secret:API_KEY> <secret:Other>"
            ),
            ["MISS", "Other"]
        );
        // 什么都没存就没什么可查。
        assert!(
            SecretStore::new()
                .unknown_placeholders("<secret:X>")
                .is_empty()
        );
    }

    #[test]
    fn the_refusal_names_the_mistake_the_stored_secrets_and_where_they_come_from() {
        let store = store_of(&[("API_KEY", "hunter22"), ("TOKEN", "tok-9")]);
        assert_eq!(
            store.unknown_refusal(&["TYPO".to_string()]),
            "Not run: <secret:TYPO> is not a stored secret. Stored: \
             <secret:API_KEY>, <secret:TOKEN>. The user adds secrets with /secrets."
        );
        assert_eq!(
            store.unknown_refusal(&["A".to_string(), "B".to_string()]),
            "Not run: <secret:A>, <secret:B> are not stored secrets. Stored: \
             <secret:API_KEY>, <secret:TOKEN>. The user adds secrets with /secrets."
        );
    }

    #[test]
    fn one_refusal_covers_every_text_of_a_call() {
        let store = store_of(&[("API_KEY", "hunter22")]);
        let refusal = store
            .refusal_for([
                "<secret:ONE>",
                "no placeholder",
                "<secret:TWO> <secret:ONE>",
            ])
            .expect("应当拒绝");
        assert!(refusal.contains("<secret:ONE>"), "{refusal}");
        assert!(refusal.contains("<secret:TWO>"), "{refusal}");
        assert_eq!(refusal.matches("<secret:ONE>").count(), 1, "每个名字一次");
        assert_eq!(store.refusal_for(["nothing"]), None);
    }

    #[test]
    fn a_checked_expansion_refuses_what_a_plain_one_leaves_alone() {
        let store = store_of(&[("API_KEY", "hunter22")]);
        assert_eq!(
            store
                .expand_checked("<secret:API_KEY>")
                .map(Cow::into_owned),
            Ok("hunter22".to_string())
        );
        let err = store
            .expand_checked("<secret:MISSING>")
            .expect_err("必须拒绝");
        assert!(err.contains("<secret:MISSING>"), "{err}");
    }

    #[test]
    fn only_the_tools_that_act_expand_placeholders() {
        for tool in ["bash", "read", "write", "edit", "bashsend", "bash_session"] {
            assert!(expands_placeholders(tool), "{tool}");
        }
        // 参数要展示给人、或交给另一个上下文的工具：永不展开。
        for tool in ["agent", "askuserquestion", "skill", "taskcreate"] {
            assert!(!expands_placeholders(tool), "{tool}");
        }
    }

    // --- 提醒与清单 ---

    #[test]
    fn the_listing_names_each_placeholder_with_its_context() {
        let store = SecretStore {
            secrets: vec![
                secret("API_KEY", "hunter22", "  the CI bot  "),
                secret("TOKEN", "tok-9", ""),
            ],
        };
        assert_eq!(
            store.listing(),
            "- <secret:API_KEY>: the CI bot\n- <secret:TOKEN>"
        );
    }

    #[test]
    fn a_long_context_is_capped_in_the_listing() {
        let store = SecretStore {
            secrets: vec![secret(
                "A",
                "aaaa",
                &"x".repeat(MAX_SECRET_CONTEXT_CHARS + 50),
            )],
        };
        let line = store.listing();
        let context = line.split_once(": ").expect("有说明").1;
        assert_eq!(context.chars().count(), MAX_SECRET_CONTEXT_CHARS);
        assert!(context.ends_with('…'), "{context}");
    }

    #[test]
    fn the_section_puts_the_header_over_the_listing() {
        let listing = "- <secret:API_KEY>: the CI bot";
        assert_eq!(
            secret_section(listing),
            format!("{SECRET_LISTING_HEADER}\n\n{listing}")
        );
        // 空进空出——没有机密的会话对此只字不提。
        assert_eq!(secret_section(""), "");
        assert_eq!(secret_section("   "), "");
    }

    #[test]
    fn the_header_says_what_the_placeholders_are_for_and_stays_short() {
        assert!(SECRET_LISTING_HEADER.contains("<secret:NAME>"));
        assert!(SECRET_LISTING_HEADER.contains("Never ask for or reveal"));
        assert!(SECRET_LISTING_HEADER.split_whitespace().count() <= 55);
    }

    // --- 流式脱敏 ---

    #[test]
    fn a_value_split_across_pieces_is_still_redacted() {
        let store = store_of(&[("API_KEY", "hunter22")]);
        let mut redactor = StreamRedactor::default();
        let mut out = String::new();
        for piece in ["hunt", "er", "22 and more"] {
            out.push_str(&redactor.push(&store, piece));
        }
        out.push_str(&redactor.finish(&store));
        assert_eq!(out, "<secret:API_KEY> and more");
        assert!(redactor.held().is_empty());
    }

    #[test]
    fn a_value_ending_inside_the_held_tail_is_redacted_whole() {
        // `1234` 已经完整，但它的尾巴 `34` 可能开启 `34ZZ`：尾部被留住，而
        // `1234` 仍必须被抓住。
        let store = store_of(&[("V", "1234"), ("W", "34ZZ")]);
        let mut redactor = StreamRedactor::default();
        let mut out = redactor.push(&store, "x1234");
        out.push_str(&redactor.push(&store, " ok"));
        out.push_str(&redactor.finish(&store));
        assert_eq!(out, "x<secret:V> ok");
    }

    #[test]
    fn a_longer_value_still_arriving_wins_over_a_shorter_complete_one() {
        let store = store_of(&[("SHORT", "1234"), ("LONG", "1234567")]);
        let mut redactor = StreamRedactor::default();
        let mut out = redactor.push(&store, "id 1234");
        out.push_str(&redactor.push(&store, "567 end"));
        out.push_str(&redactor.finish(&store));
        assert_eq!(out, "id <secret:LONG> end");

        // ……更长的那个始终没到齐时，短的胜出。
        let mut redactor = StreamRedactor::default();
        let mut out = redactor.push(&store, "id 1234");
        out.push_str(&redactor.push(&store, "5 end"));
        out.push_str(&redactor.finish(&store));
        assert_eq!(out, "id <secret:SHORT>5 end");
    }

    #[test]
    fn streaming_matches_whole_text_redaction_at_every_split() {
        let store = store_of(&[("API_KEY", "hunter22"), ("TOKEN", "tok-9")]);
        let text = "a hunter22 b tok-9 c hunter";
        let whole = store.redact(text).into_owned();
        for split in 0..=text.len() {
            if !text.is_char_boundary(split) {
                continue;
            }
            let mut redactor = StreamRedactor::default();
            let mut out = redactor.push(&store, &text[..split]);
            out.push_str(&redactor.push(&store, &text[split..]));
            out.push_str(&redactor.finish(&store));
            assert_eq!(out, whole, "在 {split} 处切开");
        }
    }

    // --- 文件与共享 ---

    #[test]
    fn the_file_round_trips() {
        let store = SecretStore {
            secrets: vec![
                secret("API_KEY", "hunter22", "the CI bot"),
                secret("TOKEN", "tok-9", ""),
            ],
        };
        let text = format_secrets_file(&store);
        assert_eq!(parse_secrets_file(&text), Ok(store));
        assert!(text.ends_with('\n'));
        // 没有说明时不写空字段。
        assert!(!text.contains("\"context\": \"\""));
    }

    #[test]
    fn the_file_skips_records_it_cannot_honour() {
        let text = r#"{"secrets":[
            {"name":"GOOD","value":"hunter22"},
            {"name":"bad","value":"hunter22"},
            {"name":"SHORT","value":"abc"},
            {"name":"GOOD","value":"second"},
            {"name":"OK","value":"  tok-9  ","context":"  ctx  "}
        ]}"#;
        let store = parse_secrets_file(text).expect("文件应能解析");
        assert_eq!(store.names(), ["GOOD", "OK"]);
        assert_eq!(
            store.secrets()[0].value.expose(),
            "hunter22",
            "重复项被跳过"
        );
        assert_eq!(store.secrets()[1].value.expose(), "tok-9");
        assert_eq!(store.secrets()[1].context, "ctx");
        // 空白文本就是空 store；坏 JSON 是错误。
        assert_eq!(parse_secrets_file("  \n"), Ok(SecretStore::new()));
        assert!(parse_secrets_file("{not json").is_err());
    }

    #[test]
    fn nothing_debug_prints_a_value() {
        let store = store_of(&[("API_KEY", "hunter22")]);
        let registry = SecretRegistry::new(store.clone());
        for printed in [
            format!("{store:?}"),
            format!("{:?}", store.secrets()[0]),
            format!("{:?}", store.secrets()[0].value),
            format!("{registry:?}"),
            format!("{:?}", registry.redactor()),
        ] {
            assert!(!printed.contains("hunter22"), "{printed}");
        }
        // 值本身仍可显式取出——展开与文件写入需要它。
        assert_eq!(store.secrets()[0].value.expose(), "hunter22");
    }

    #[test]
    fn the_registry_is_one_store_shared_by_handle() {
        let registry = SecretRegistry::new(SecretStore::new());
        let clone = registry.clone();
        registry.replace(store_of(&[("KEY", "hunter22")]));
        assert_eq!(clone.snapshot().names(), ["KEY"]);
        assert_eq!(clone.metas().len(), 1);
        assert_eq!(clone.listing(), "- <secret:KEY>");
        assert!(!clone.is_empty());
        assert_eq!(clone.expand("<secret:KEY>"), "hunter22");
        assert_eq!(clone.redact("hunter22"), "<secret:KEY>");
        assert_eq!(
            clone.expand_checked("<secret:MISSING>").unwrap_err(),
            "Not run: <secret:MISSING> is not a stored secret. Stored: <secret:KEY>. \
             The user adds secrets with /secrets."
        );
        assert!(
            clone
                .check_arguments(r#"{"x":"<secret:MISSING>"}"#)
                .is_err()
        );
        assert!(clone.expand_arguments(r#"{"x":"<secret:KEY>"}"#).is_ok());
    }
}
