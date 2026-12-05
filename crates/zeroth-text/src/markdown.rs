//! 助手回复的纯 markdown 结构（`docs/ui/markdown.md`）。
//!
//! 模型以流式输出 markdown；选择器/回滚渲染器（`ui`）需要把**围栏代码块**
//! 与散文区别对待 —— 代码必须逐字保留其缩进（不换行、不折叠空白），
//! 而散文按词换行。本模块是纯粹、经过单元测试的拆分：[`parse_blocks`]
//! 一次遍历文本，将其归为 [`Block`]（散文段 vs 代码块），而
//! [`heading_level`] 把单行散文归类为 ATX 标题。
//!
//! **构造上前缀稳定（prefix-stable）。** 一行的块归属是它*之前*各行的纯函数
//! （从左到右扫描围栏状态，不做前瞻）。追加文本永远不会重新归类更早的行 ——
//! 这正是 `ui::StreamRender::commit` 能在回复流式到达时持续把已完成的行刷入
//! 回滚的原因（CLAUDE.md 不变量 2）。一个**未终止**的围栏仍按代码渲染，
//! 与已闭合的围栏完全一致，因此当闭合围栏最终到达时什么也不会改变。

use std::borrow::Cow;

/// 助手回复中的一个结构块。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    /// 一段连续的非代码源文本行（可能包含 `'\n'`），由渲染器按散文换行。
    Prose(String),
    /// 一个围栏代码块：info-string 语言（第一个 token，如果有）以及围栏之间
    /// 逐字保留的源文本行（围栏本身被丢弃）。
    Code {
        /// 围栏语言（`` ```rust `` → `Some("rust")`，裸 `` ``` `` → `None`）。
        lang: Option<String>,
        /// 代码的源文本行，逐字节保留（缩进不变）。
        lines: Vec<String>,
    },
}

/// 把助手文本 `text` 拆分为散文、围栏代码和**缩进代码** [`Block`]。
///
/// 当一行在至多 3 个前导空格之后以 3 个及以上 `` ` `` 或 `~` 开头时，它会
/// 打开/关闭一个围栏。关闭围栏必须与开始字符相同、长度至少相同，且不带
/// info string。文本末尾未终止的围栏仍会产生一个末尾的 [`Block::Code`]
/// （见模块文档中关于前缀稳定性的说明）。
///
/// 一段每行缩进 ≥4 个空格（或前导制表符）的行是 CommonMark 的**缩进代码块**
/// （`lang: None`），但仅当它*不*打断段落时 —— 它前面必须是空行或文本开头
/// （`prev_blank`）。该段内部的空行仍属于它；第一个非空、非缩进的行结束它。
/// 这与 codex 的 `CodeBlockKind::Indented` 一致（后者去掉 4 空格标记后再加回
/// 4 空格前缀 —— 净效果即源缩进，我们逐字保留）。
#[must_use]
pub fn parse_blocks(text: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut prose: Vec<&str> = Vec::new();
    let mut code: Vec<String> = Vec::new();
    let mut lang: Option<String> = None;
    let mut open: Option<(char, usize)> = None; // 围栏状态：(围栏字符, 围栏长度)
    let mut in_indented = false; // 是否位于缩进（4 空格）代码块内
    let mut prev_blank = true; // 文本开头视为空行边界

    let flush_prose = |prose: &mut Vec<&str>, blocks: &mut Vec<Block>| {
        if !prose.is_empty() {
            blocks.push(Block::Prose(prose.join("\n")));
            prose.clear();
        }
    };

    for line in text.split('\n') {
        // 在围栏块内：在匹配的关闭围栏之前一切都是代码。
        if let Some((ch, len)) = open {
            if is_closing_fence(line, ch, len) {
                blocks.push(Block::Code {
                    lang: lang.take(),
                    lines: std::mem::take(&mut code),
                });
                open = None;
            } else {
                code.push(line.to_string());
            }
            prev_blank = false;
            continue;
        }
        let blank = line.trim().is_empty();
        // 在缩进块内：空行 + 仍缩进的行保持为代码；
        // 第一个非空、非缩进的行结束它（并在下面重新归类）。
        if in_indented {
            if blank || is_indented_code_line(line) {
                code.push(line.to_string());
                prev_blank = blank;
                continue;
            }
            blocks.push(Block::Code {
                lang: None,
                lines: std::mem::take(&mut code),
            });
            in_indented = false;
        }
        if let Some((ch, len, info)) = fence_marker(line) {
            flush_prose(&mut prose, &mut blocks);
            open = Some((ch, len));
            lang = fence_lang(info);
            prev_blank = false;
        } else if !blank && prev_blank && is_indented_code_line(line) && list_item(line).is_none() {
            // 缩进代码块只能在空行之后/文本开头开始（它不能打断段落）——
            // 并且绝不在列表标记行上开始：空行之后的 4 空格 `- x` 是松散列表的
            // *嵌套项*，否则顶层缩进规则会把它吞掉（见 [`list_item`]）。
            // 已打开的块内部的标记行仍会在上面延续该块。
            flush_prose(&mut prose, &mut blocks);
            in_indented = true;
            code.push(line.to_string());
            prev_blank = false;
        } else {
            prose.push(line);
            prev_blank = blank;
        }
    }
    // 文本结束：把仍打开的内容刷出。未终止的围栏 —— 或末尾的缩进块 ——
    // 仍按代码渲染（前缀稳定，见模块文档）。
    if open.is_some() {
        blocks.push(Block::Code {
            lang: lang.take(),
            lines: code,
        });
    } else if in_indented {
        blocks.push(Block::Code {
            lang: None,
            lines: code,
        });
    } else {
        flush_prose(&mut prose, &mut blocks);
    }
    blocks
}

/// [`BlockScanner`] 在回复流式到达时如何归类一行源文本。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineKind {
    /// 非代码行（散文或标题 —— 由渲染器决定是哪种）。
    Prose,
    /// 一个开始的围栏：该块的 info-string 语言（第一个 token，仅用于预置语法
    /// 高亮）。渲染器不输出行 —— 围栏行及其语言标签被隐藏。
    CodeStart(Option<String>),
    /// 一行逐字代码 —— 位于打开的围栏内，或**缩进**（4 空格）代码块内
    /// （渲染器按语言高亮围栏代码，缩进代码按纯文本高亮）。
    Code,
    /// 一个关闭围栏 —— 渲染为空（围栏被隐藏）。
    CodeEnd,
}

/// [`parse_blocks`] 的**增量**对应物：一台从左到右的围栏状态机，每次归类一行
/// 源文本。按顺序喂入相同的行，得到的散文/代码拆分与 [`parse_blocks`] 完全
/// 一致，但无需重新扫描整条回复 —— 这正是流式渲染器每 chunk 保持 O(新行) 的
/// 原因（`docs/ui/markdown.md`）。
///
/// 前缀稳定：一行的 [`LineKind`] 只取决于它之前的行，因此归类一旦做出就永不
/// 改变。
///
/// `Clone` 让流式渲染器在不推进它将恢复的围栏状态的情况下，窥视一行进行中
/// 文本的归类。
#[derive(Debug, Clone)]
pub struct BlockScanner {
    /// 打开的围栏的 `(标记字符, 连续长度)`，块外为 `None`。
    open: Option<(char, usize)>,
    /// 扫描器是否位于一个**缩进**（4 空格）代码块内。
    in_indented: bool,
    /// 前一行是否为空（或这是文本开头）—— 让缩进行能够*开始*一个代码块而
    /// 不打断段落的闸门。与 [`parse_blocks`] 一致。
    prev_blank: bool,
}

impl Default for BlockScanner {
    fn default() -> Self {
        // `prev_blank` 初始为 true：在第一行之前扫描器处于块边界，
        // 因此开头的一个缩进行会打开一个缩进代码块。
        Self {
            open: None,
            in_indented: false,
            prev_blank: true,
        }
    }
}

impl BlockScanner {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 越过一行调用方已知是段落文本的内容 —— 某个任务项的文本，任何围栏或缩进
    /// 都无法把它变成代码。
    pub fn note_prose(&mut self, line: &str) {
        self.in_indented = false;
        self.prev_blank = line.trim().is_empty();
    }

    /// 扫描器是否位于一个**缩进**（4 空格）代码块内 —— 处于该状态时，下一行
    /// 若是空行或仍缩进，也属于代码。
    #[must_use]
    pub fn in_indented(&self) -> bool {
        self.in_indented
    }

    /// 归类下一行源文本 `line`，推进围栏/缩进状态。一行的判定只取决于它之前
    /// 的行（从左到右扫描），因此一旦做出就永不改变 —— 回滚提交所依赖的性质。
    /// 逐行与 [`parse_blocks`] 一致。
    pub fn classify(&mut self, line: &str) -> LineKind {
        // 在围栏块内：在匹配的关闭围栏之前都是代码。
        if let Some((ch, len)) = self.open {
            self.prev_blank = false;
            return if is_closing_fence(line, ch, len) {
                self.open = None;
                LineKind::CodeEnd
            } else {
                LineKind::Code
            };
        }
        let blank = line.trim().is_empty();
        // 在缩进块内：空行 + 仍缩进的行保持为代码。
        if self.in_indented {
            if blank || is_indented_code_line(line) {
                self.prev_blank = blank;
                return LineKind::Code;
            }
            self.in_indented = false; // 已结束 —— 在下面重新归类此行
        }
        if let Some((ch, len, info)) = fence_marker(line) {
            self.open = Some((ch, len));
            self.prev_blank = false;
            LineKind::CodeStart(fence_lang(info))
        } else if !blank
            && self.prev_blank
            && is_indented_code_line(line)
            && list_item(line).is_none()
        {
            // 开始一个缩进代码块（其第一行就是代码内容，因此没有单独的
            // `CodeStart` —— 渲染器按纯文本高亮它）。绝不在列表标记行上 ——
            // 那是松散列表的嵌套项（见 [`list_item`]）；已打开的块内部的标记行
            // 仍会在上面延续该块。与 [`parse_blocks`] 一致。
            self.in_indented = true;
            self.prev_blank = false;
            LineKind::Code
        } else {
            self.prev_blank = blank;
            LineKind::Prose
        }
    }
}

/// `line` 是否关闭一个字符为 `ch`、长度为 `len` 的打开围栏 —— 同一族、
/// 至少一样长，且不带 info string。
fn is_closing_fence(line: &str, ch: char, len: usize) -> bool {
    matches!(
        fence_marker(line),
        Some((c, l, info)) if c == ch && l >= len && info.trim().is_empty()
    )
}

/// `line` 是否深到足以成为 CommonMark 的**缩进代码**行 —— 它以 4 个空格或
/// 前导制表符开头（一个制表符算 ≥4 列）。它是否*实际上*是代码还取决于上下文
/// （不能打断段落）；调用方（[`parse_blocks`] / [`BlockScanner`]）会应用那个
/// `prev_blank` 闸门。
#[must_use]
pub fn is_indented_code_line(line: &str) -> bool {
    line.starts_with("    ") || line.starts_with('\t')
}

/// 如果 `line` 是 CommonMark 的**主题分隔**（水平线）—— 在至多 3 个前导空格
/// 之后，是 `-`、`*`、`_` 中*同一种*标记的 ≥3 个连续出现，其间可选地以空格/
/// 制表符分隔，且没有其他内容 —— 返回该标记字符。标记对调用方很重要：`-`
/// 规则与 setext `H2` 下划线有歧义，因此渲染器只在空行之后才承认它，而
/// `*`/`_` 则无歧义。Codex 把其中任何一种渲染为 `———` 破折号规则
/// （`markdown_render.rs` 的 `Event::Rule`）。
#[must_use]
pub fn thematic_break(line: &str) -> Option<char> {
    thematic_marker_run(line).and_then(|(marker, count)| (count >= 3).then_some(marker))
}

/// 一个候选主题分隔的单族标记连续段：在至多 3 个前导空格之后（前导制表符
/// 算 ≥4 列 —— 是缩进代码，绝不是规则），一行只包含 `-`/`*`/`_` 之一加上空格/
/// 制表符 —— 以 `(marker, count)` 返回。任何其他字符、混合家族，或只有空白时
/// 返回 `None`。这是 [`thematic_break`]（≥3 个标记）和
/// [`is_partial_thematic_break`]（目前 1–2 个）共读的唯一一次扫描。
fn thematic_marker_run(line: &str) -> Option<(char, usize)> {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 || trimmed.starts_with('\t') {
        return None;
    }
    let marker = trimmed.chars().find(|c| !matches!(c, ' ' | '\t'))?;
    if !matches!(marker, '-' | '*' | '_') {
        return None;
    }
    let mut count = 0usize;
    for c in trimmed.chars() {
        if c == marker {
            count += 1;
        } else if c != ' ' && c != '\t' {
            return None;
        }
    }
    Some((marker, count))
}

/// `line` 是否是*不完整的*主题分隔连续段 —— 在至多 3 个前导空格之后，只有
/// 单一家族（`-`/`*`/`_`）的标记字符和空格/制表符，且目前只有 **1–2** 个标记，
/// 因此再追加一个标记就可能把它翻转成一条 `———` 规则。流式渲染器会整行扣留
/// 这样的末尾行 —— 与 [`is_partial_fence`] 完全一样 —— 这样窄宽度换行就不会
/// 提交一行散文、而完成的规则随后又改写它（差分测试覆盖宽度 3 起）。
/// 刻意保守：它也覆盖像 `- ` 这样的列表标记开头（一旦到达非标记字符就会立即
/// settle 为散文），对它们的短暂扣留无害 —— `ui::StreamRender::finish` 会把
/// 它们刷出。
#[must_use]
pub fn is_partial_thematic_break(line: &str) -> bool {
    // 1–2 个标记且别无他物 → 第三个标记会打开一条规则。
    thematic_marker_run(line).is_some_and(|(_, count)| (1..3).contains(&count))
}

/// `line` 是否是*不完整的* ATX 标题 —— 在至多 3 个前导空格之后，只有 1–6 个
/// `#` 的连续段，没有其他内容。这样的行已经是（N 级、空的）标题，但其**样式
/// 尚未确定**：再一个 `#` 会加深级别（不同的修饰符集合），而第 7 个会把它翻转
/// 为散文 —— 因此在比连续段更窄的宽度下，它换行后的行还不能进入回滚（这正是
/// [`is_partial_fence`] 的情形）。`#` 之后的一个空格或文本会确定级别；任何其他
/// 前导字符从来就不是标题。
#[must_use]
pub fn is_partial_heading(line: &str) -> bool {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 {
        return false; // 4+ 空格缩进是缩进代码，绝不是标题
    }
    let hashes = trimmed.chars().take_while(|&c| c == '#').count();
    (1..=6).contains(&hashes) && hashes == trimmed.len()
}

/// `line` 是否打开一个围栏代码块（一个围栏分隔符，其 info string 是反引号
/// 围栏所允许的）—— 懒段落延续必须失败的那个测试，因为围栏会打断段落。
#[must_use]
pub fn is_fence_opener(line: &str) -> bool {
    fence_marker(line).is_some()
}

/// 如果 `line` 是围栏分隔符 —— 在至多 3 个前导空格之后，3 个及以上 `` ` `` 或
/// `~` —— 返回 `(标记字符, 连续长度, info string)`。CommonMark：*反引号*围栏
/// 的 info string 不得包含反引号（这样的行是行内代码，不是围栏 —— 把它当作
/// 开始围栏会把回复剩余部分当作未终止块吞掉）；波浪号围栏的 info string 可以。
fn fence_marker(line: &str) -> Option<(char, usize, &str)> {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 {
        return None; // 4+ 空格缩进是缩进代码，不是围栏
    }
    for marker in ['`', '~'] {
        let len = trimmed.chars().take_while(|&c| c == marker).count();
        if len >= 3 {
            let info = &trimmed[len..];
            if marker == '`' && info.contains('`') {
                return None;
            }
            return Some((marker, len, info));
        }
    }
    None
}

/// `line` 是否是一个*不完整的*围栏开始 —— 在至多 3 个前导空格之后，只有
/// **一个或两个** `` ` `` 或 `~` 的连续段，没有其他内容 —— 因此再流式到达
/// 第三个标记就会把它从散文翻转为 [`LineKind::CodeStart`]，把它换行后的散文
/// 行折叠成一行暗淡的标签行。
///
/// 这是唯一一行块归类*尚未确定*的非代码行：流式渲染器必须整行扣留这样的末尾
/// 行（像代码内的行一样），否则在窄宽度下 —— 1–2 个标记字符会换行成 ≥2 行 ——
/// 它可能提交一行散文，而第三个标记随后又改写它，破坏不可变回滚的不变量。
#[must_use]
pub fn is_partial_fence(line: &str) -> bool {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 {
        return false; // 4+ 空格缩进是缩进代码，绝不是围栏
    }
    for marker in ['`', '~'] {
        let run = trimmed.chars().take_while(|&c| c == marker).count();
        // 1–2 个标记*且*其后别无他物：第三个标记会打开一个围栏。
        if (1..3).contains(&run) && run == trimmed.chars().count() {
            return true;
        }
    }
    false
}

/// 围栏 info string 的语言：逗号/空格/制表符之前的第一个 token
/// （`"rust,no_run"` → `"rust"`，`"rust title=x"` → `"rust"`），为空时为
/// `None`。
#[must_use]
pub fn fence_lang(info: &str) -> Option<String> {
    info.trim()
        .split([',', ' ', '\t'])
        .next()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// 把单行（散文）归类为 ATX 标题：`Some((level, text))`，其中 `text` 是去掉
/// 前导 `#` 及随后空格后的内容；当该行不是标题时（没有 `#`、`#` 后无空格、
/// `#` 多于 6 个，或前导缩进超过 3 个空格）为 `None`。
#[must_use]
pub fn heading_level(line: &str) -> Option<(u8, &str)> {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 {
        return None; // 4+ 空格缩进是缩进代码
    }
    let hashes = trimmed.chars().take_while(|&c| c == '#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let after = &trimmed[hashes..];
    // ATX 标题在 `#` 之后需要空格（裸 `###` 是空标题）。
    if after.is_empty() {
        return Some((hashes as u8, ""));
    }
    if !after.starts_with(' ') {
        return None;
    }
    // CommonMark 的可选结束序列：一段 `#` 若是全部内容或紧跟在一个空格之后，
    // 就不是内容（`## Title ##` → `Title`）。
    let content = after.trim_start_matches(' ').trim_end();
    let unclosed = content.trim_end_matches('#');
    let content = if unclosed.is_empty() {
        ""
    } else if unclosed.ends_with(' ') {
        unclosed.trim_end()
    } else {
        content
    };
    Some((hashes as u8, content))
}

// --- GFM 管道表格（`docs/ui/markdown.md`）。一个表格由表头行、
// **分隔行**（`|---|:-:|`）和零或多行数据行组成 —— 全部以管道符分隔。
// 检测需要一行前瞻（表头只有在下一行是分隔行时才是表头），而新行可以加宽
// 已经输出的列，因此表格**不是**前缀稳定的：渲染器会整块缓冲一个表格，只在
// 它关闭后才提交（`ui::AssistantRenderer`）。这些纯辅助函数做行/分隔行的
// 解析。 ---

/// 表格分隔行所声明的逐列文本对齐（GFM）：`:--` 左对齐，
/// `:-:` 居中，`--:` 右对齐，`---` 未指定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alignment {
    /// 无冒号 —— 渲染器左对齐。
    None,
    /// `:---` —— 显式左对齐。
    Left,
    /// `:--:` —— 居中。
    Center,
    /// `---:` —— 右对齐。
    Right,
}

/// 去掉至多 3 个前导空格后的行；当缩进 ≥4 列时为 `None`（前导制表符或 4 个
/// 空格是缩进代码，绝不是表格）—— 此处每个表格辅助函数共用的缩进闸门，与
/// [`fence_marker`] 一致。
fn table_indent(line: &str) -> Option<&str> {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 || trimmed.starts_with('\t') {
        return None;
    }
    Some(trimmed.trim_end())
}

/// `s` 是否包含一个**未被**反斜杠转义的 `|` —— 标记候选表格行的单元格
/// 分隔符。
fn has_unescaped_pipe(s: &str) -> bool {
    let mut esc = false;
    for ch in s.chars() {
        if esc {
            esc = false;
        } else if ch == '\\' {
            esc = true;
        } else if ch == '|' {
            return true;
        }
    }
    false
}

/// `line` 是否是*候选*表格行 —— 在至多 3 个前导空格之后，它包含一个未转义的
/// `|`。这只是候选：表头行只有在**下一**行是 [`table_delimiter`] 时才成为
/// 真正的表格（渲染器通过缓冲解决的这一行前瞻 —— 见
/// `docs/ui/markdown.md`）。
#[must_use]
pub fn is_table_row(line: &str) -> bool {
    table_indent(line).is_some_and(has_unescaped_pipe)
}

/// `line` 是否可能**打开**一个表格块 —— 候选表头行：一个表格行，并且（在
/// 至多 3 个空格缩进之后）带有**前导管道符**。GFM 使前导管道符可选，但承认
/// 无表头形式与流式写入不可变回滚不兼容：任何不断增长的散文行都可能在稍后
/// 一个 `|` 流式到达的瞬间变成表头（`` `span`a `` → `` `span`a | b ``），
/// 追溯性地把已经作为网格提交的行重新绘制。前导 `|` 改为在该行的**第一个**
/// 字符处决定候选资格，因此普通散文会逐步提交且永远不会被重新塑形 —— 而且
/// 它正是模型实际输出的形式。确认表格*内部*的数据行仍使用宽松的
/// [`is_table_row`]，包括硬换行尾部的重新拼接
/// （docs/ui/table-streaming.md）。
#[must_use]
pub fn is_table_header_candidate(line: &str) -> bool {
    table_indent(line).is_some_and(|t| t.starts_with('|'))
}

/// 把一个表格行拆成其**去空白、去转义**的单元格文本。可选的前导和尾随管道符
/// 被丢弃；内部空单元格（`a || b`）保留；`\|` 是单元格内的字面管道符，不是
/// 分隔符。缩进代码行（绝不是表格行）返回空。
#[must_use]
pub fn table_cells(line: &str) -> Vec<String> {
    match table_indent(line) {
        Some(body) => split_cells(body),
        None => Vec::new(),
    }
}

/// 把已去除缩进的表格行主体拆成去空白、去转义的单元格。
fn split_cells(body: &str) -> Vec<String> {
    let body = body.strip_prefix('|').unwrap_or(body);
    let mut cells: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut esc = false;
    for ch in body.chars() {
        if esc {
            // 只有管道符转义是表格自己的（GFM）：它让管道符留在其单元格内。
            // 其他所有转义都属于单元格接下来遇到的行内解析器，因此这一对原样
            // 通过 —— `\*x\*` 保持字面 `*x*`，绝不会变成斜体。
            if ch != '|' {
                cur.push('\\');
            }
            cur.push(ch);
            esc = false;
        } else if ch == '\\' {
            esc = true;
        } else if ch == '|' {
            cells.push(cur.trim().to_string());
            cur.clear();
        } else {
            cur.push(ch);
        }
    }
    if esc {
        cur.push('\\'); // 末尾孤立的反斜杠是字面字符
    }
    // 压入最后一个单元格，除非它是尾随管道符（可选结束分隔符）留下的空余项。
    // 不含管道符的单个单元格仍然算数。
    if !cur.trim().is_empty() || cells.is_empty() {
        cells.push(cur.trim().to_string());
    }
    cells
}

/// 如果 `line` 是表格**分隔行** —— 在至多 3 个前导空格之后，一个未转义的
/// 管道符加上每个都匹配 `:?-+:?` 的单元格（连字符及可选的对齐冒号）—— 返回
/// 逐列 [`Alignment`]，否则返回 `None`。要求有管道符使裸 `---` 保持为
/// [`thematic_break`]，而不是单列分隔行（渲染器只在候选表头之后才查询它，
/// 因此列数由表头提供，且必须匹配）。
#[must_use]
pub fn table_delimiter(line: &str) -> Option<Vec<Alignment>> {
    let body = table_indent(line)?;
    if !has_unescaped_pipe(body) {
        return None;
    }
    let cells = split_cells(body);
    if cells.is_empty() {
        return None;
    }
    let mut aligns = Vec::with_capacity(cells.len());
    for cell in &cells {
        let left = cell.starts_with(':');
        let right = cell.ends_with(':');
        let dashes = cell.strip_prefix(':').unwrap_or(cell);
        let dashes = dashes.strip_suffix(':').unwrap_or(dashes);
        if dashes.is_empty() || !dashes.bytes().all(|b| b == b'-') {
            return None;
        }
        aligns.push(match (left, right) {
            (true, true) => Alignment::Center,
            (true, false) => Alignment::Left,
            (false, true) => Alignment::Right,
            (false, false) => Alignment::None,
        });
    }
    Some(aligns)
}

// --- 行内 markdown（`docs/ui/markdown.md`）。散文行中的强调（`*`/`_`，
// `**`/`__`，以及两者同时）、`~~strike~~`、`` `code` ``、`[text](url)` /
// `![alt](url)`、`<url>` 自动链接、反斜杠转义和 HTML 实体都会解析成
// 一棵带样式的 span 树；`ui` 把每个节点映射为一个 `Style`。
// 强调遵循 CommonMark 的**分隔符连续段算法** —— 侧翼规则、三的规则、
// 一个闭合 `***` 在它所闭合的两个开始符之间拆分 —— 即 codex 的
// pulldown-cmark pass 所做的解析，并对 CJK 文本做一处放宽
// （[`DelimRun::new`]）。它是**行内局部**的：未闭合的标记保持字面，因此
// *完整*源文本行的样式是最终的（其冻结的行永不重新样式化）。带有未确定
// 构造的*末尾不完整*行会被扣留、不进入回滚（[`has_open_inline`]，接入
// `ui::StreamRender::commit`），直到它确定下来。 ---

/// 散文行中的一个行内节点。`Bold`/`Italic`/`Strike`/`Link` 可嵌套（它们的内容
/// 本身也会被解析），因此 `**bold _and italic_**` 是一个持有 `Italic` 的
/// `Bold`；`Code`、`Image` 的 alt 文本和 `Url` 文本是字面的。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inline {
    /// 字面文本（转义和实体已解析）。
    Text(String),
    /// `**bold**` / `__bold__`。
    Bold(Vec<Inline>),
    /// `*italic*` / `_italic_`。
    Italic(Vec<Inline>),
    /// `~~strikethrough~~`。
    Strike(Vec<Inline>),
    /// `` `inline code` `` —— 按字面渲染，使用代码颜色。
    Code(String),
    /// `[text](url)` —— 文本可嵌套，URL 显示在其后。
    Link {
        /// 链接的显示文本（为嵌套强调而解析）。
        text: Vec<Inline>,
        /// 链接目标，渲染为文本之后的 ` (url)`。
        url: String,
    },
    /// `![alt](url)` —— 渲染为其 alt 文本（URL 被丢弃）。
    Image {
        /// 图片的 alt 文本。
        alt: String,
    },
    /// 一个自动链接 —— `<https://…>` 或 `<me@example.com>` —— 显示为其裸文本，
    /// 尖括号被丢弃，并链接到 `target`（地址会加上 `mailto:`）。
    Url {
        /// 读者所见的：按原样书写的 URL 或地址。
        text: String,
        /// 点击时打开的目标。
        target: String,
    },
}

/// 把散文行 `line` 解析为行内节点（`docs/ui/markdown.md`）。从左到右、
/// 行内局部：未闭合或不具侧翼资格的标记保持字面，因此**完整**行的结果是
/// 最终的（行结束时即前缀稳定）。
#[must_use]
pub fn parse_inline(text: &str) -> Vec<Inline> {
    InlineScan::scan(text).into_inlines()
}

/// `text`（一行仍在增长的末尾行）是否持有一个**尚未确定**的行内构造，
/// 后续字符仍可能解析它 —— 从而重新样式化已经输出的文本：尚无闭合符的
/// 强调/删除线开始符、没有闭合连续段的代码 span、括号或圆括号仍打开的链接或
/// 图片、仍在形成中的自动链接或实体。流式提交器会整行扣留这样的行（像代码内
/// 的行一样），直到它确定下来，从而保持回滚不可变。不具侧翼资格的 `*`
/// （`2 * 3`）、词内的 `_`（`foo_bar`）、转义标记，或已确定的字面 `[a]`，
/// 都**不是**未确定的。
#[must_use]
pub fn has_open_inline(text: &str) -> bool {
    // 正在增长的行**最末尾**的标记是*未定的*，不是已定稿的：强调连续段的
    // 侧翼资格 —— 它究竟是否开始 —— 由尚未流式到达的字符决定（"~~" + "s"
    // 隐藏波浪号并给后面的内容加删除线；"~~" + " " 则让它们保持字面）；
    // 若接下来落下一个 `[`，`!` 会成为图片开始符；末尾的反引号可能是下一个
    // 字符会**延长**的闭合连续段（`` `x` `` + `` ` `` → `` `x`` `` —— 精确
    // 连续段匹配被破坏，看似已定稿的 span 回退为字面）；`\` 转义下一个字符，
    // `<` 可能打开一个自动链接，`&` 可能打开一个实体。无论哪种情况，已经换行
    // 的文本都会被重新样式化，因此提交器必须扣留该行。完整行会自行确定这些
    // （行尾意味着没有后继字符），这就是检查放在这里而不是 [`parse_inline`]
    // 的原因。
    if text
        .chars()
        .next_back()
        .is_some_and(|c| matches!(c, '*' | '_' | '~' | '!' | '`' | '\\' | '<' | '&'))
    {
        return true;
    }
    InlineScan::scan(text).open
}

/// 一个分隔符连续段（`*`、`_`，或一对 `~~`）以及 CommonMark 的侧翼规则允许
/// 它做什么。
#[derive(Debug, Clone, Copy)]
struct DelimRun {
    /// 标记字符。
    ch: char,
    /// 尚未被匹配消耗的标记数量。
    len: usize,
    /// 连续段的原始长度（三的规则会读取它）。
    orig: usize,
    /// 该连续段是否可以打开强调。
    can_open: bool,
    /// 该连续段是否可以关闭强调。
    can_close: bool,
}

impl DelimRun {
    /// 跨越 `text[start..end]` 的 `ch` 连续段，其能力由周围字符读出
    /// （CommonMark 的左/右侧翼规则；行的两端视作空白）。`_` 还拒绝在词内
    /// 打开或关闭，因此 `snake_case` 保持字面。
    ///
    /// 一处放宽：CJK 文本词与词之间不放空格，因此外侧邻居是 CJK 字符的连续段
    /// 在该侧不受标点条款约束 —— `**标题：**内容`（在全角标点之后、CJK 字母
    /// 之前关闭）和 `这是**“引用”**` 都仍然强调，而在严格 CommonMark 下这些
    /// 标记会显示出来。
    fn new(text: &str, start: usize, end: usize, ch: char) -> Self {
        let prev = text[..start].chars().next_back();
        let next = text[end..].chars().next();
        let prev_ws = prev.is_none_or(char::is_whitespace);
        let next_ws = next.is_none_or(char::is_whitespace);
        let prev_punct = prev.is_some_and(is_inline_punct);
        let next_punct = next.is_some_and(is_inline_punct);
        let prev_cjk = prev.is_some_and(is_cjk);
        let next_cjk = next.is_some_and(is_cjk);
        let left = !next_ws && (!next_punct || prev_ws || prev_punct || prev_cjk);
        let right = !prev_ws && (!prev_punct || next_ws || next_punct || next_cjk);
        let (can_open, can_close) = if ch == '_' {
            (
                left && (!right || prev_punct),
                right && (!left || next_punct),
            )
        } else {
            (left, right)
        };
        let len = end - start; // 标记是 ASCII：bytes == chars
        Self {
            ch,
            len,
            orig: len,
            can_open,
            can_close,
        }
    }
}

/// CommonMark 用于侧翼判定的标点类别：ASCII 标点，或任何其他既非字母数字也
/// 非空白的字符（Unicode 标点和符号 —— `“`、`：`、一个 emoji）。
fn is_inline_punct(c: char) -> bool {
    c.is_ascii_punctuation() || (!c.is_ascii() && !c.is_alphanumeric() && !c.is_whitespace())
}

/// `c` 是否是 CJK 字符 —— 表意文字、假名、谚文，以及 CJK 和全角标点块 ——
/// 供 [`DelimRun::new`] 的放宽使用。
fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x1100..=0x11FF
            | 0x2E80..=0x2FDF
            | 0x2FF0..=0x31FF
            | 0x3200..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xA960..=0xA97F
            | 0xAC00..=0xD7FF
            | 0xF900..=0xFAFF
            | 0xFE30..=0xFE4F
            | 0xFF00..=0xFFEF
            | 0x20000..=0x2FA1F
            | 0x30000..=0x3134F)
}

/// 正在被解析的行的一个片段：文本、已完成的节点、仍在等待匹配的分隔符连续段，
/// 或被它清空的槽位。
#[derive(Debug)]
enum Piece {
    Text(String),
    Node(Inline),
    Delim(DelimRun),
    Gone,
}

/// 一行的行内解析：其片段是建立在 arena 上的链表（因此包裹已匹配的 span 永不
/// 移动索引）、CommonMark 算法的分隔符栈，以及是否仍有任何未确定的东西。
struct InlineScan {
    pieces: Vec<Piece>,
    prev: Vec<Option<usize>>,
    next: Vec<Option<usize>>,
    head: Option<usize>,
    tail: Option<usize>,
    /// 按行顺序排列的分隔符片段的 arena id；移除后为 `None`。
    stack: Vec<Option<usize>>,
    /// 已见到未确定的构造（见 [`has_open_inline`]）。
    open: bool,
}

impl InlineScan {
    /// 对 `text` 进行 token 化并解析其强调。
    fn scan(text: &str) -> Self {
        let mut scan = Self {
            pieces: Vec::new(),
            prev: Vec::new(),
            next: Vec::new(),
            head: None,
            tail: None,
            stack: Vec::new(),
            open: false,
        };
        let brackets = Brackets::new(text);
        let mut plain = String::new();
        let mut i = 0;
        while i < text.len() {
            let rest = &text[i..];
            let c = rest.chars().next().expect("i is a char boundary < len");
            match c {
                '\\' => {
                    // 反斜杠转义 ASCII 标点：该字符是字面的，从不是分隔符。
                    // 其他任何情况都保留反斜杠。
                    match rest[1..].chars().next() {
                        Some(n) if n.is_ascii_punctuation() => {
                            plain.push(n);
                            i += 1 + n.len_utf8();
                        }
                        _ => {
                            plain.push('\\');
                            i += 1;
                        }
                    }
                }
                '`' => {
                    if let Some((node, next)) = code_at(text, i) {
                        scan.push_text(&mut plain);
                        scan.push(Piece::Node(node));
                        i = next;
                    } else {
                        // 没有同长度的闭合连续段：该连续段目前是字面的，但闭合的
                        // 仍可能到达。
                        let run = rest.bytes().take_while(|&b| b == b'`').count();
                        plain.push_str(&rest[..run]);
                        scan.open = true;
                        i += run;
                    }
                }
                '!' if rest.starts_with("![") => {
                    if let Some((node, next)) = image_at(text, i, &brackets) {
                        scan.push_text(&mut plain);
                        scan.push(Piece::Node(node));
                        i = next;
                    } else {
                        scan.open |= link_openable(text, i, &brackets);
                        plain.push('!');
                        i += 1;
                    }
                }
                '[' => {
                    if let Some((node, next)) = link_at(text, i, &brackets) {
                        scan.push_text(&mut plain);
                        scan.push(Piece::Node(node));
                        i = next;
                    } else {
                        scan.open |= link_openable(text, i, &brackets);
                        plain.push('[');
                        i += 1;
                    }
                }
                '<' => {
                    if let Some((node, next)) = autolink_at(text, i) {
                        scan.push_text(&mut plain);
                        scan.push(Piece::Node(node));
                        i = next;
                    } else {
                        scan.open |= autolink_forming(&rest[1..]);
                        plain.push('<');
                        i += 1;
                    }
                }
                '&' => {
                    if let Some((decoded, len)) = entity_at(rest) {
                        plain.push_str(&decoded);
                        i += len;
                    } else {
                        scan.open |= entity_forming(&rest[1..]);
                        plain.push('&');
                        i += 1;
                    }
                }
                '*' | '_' | '~' => {
                    let run = rest.bytes().take_while(|&b| b == c as u8).count();
                    // 删除线是一对 `~~`；其他任何波浪号连续段都是文本。
                    let delim = (c != '~' || run == 2)
                        .then(|| DelimRun::new(text, i, i + run, c))
                        .filter(|d| d.can_open || d.can_close);
                    match delim {
                        Some(d) => {
                            scan.push_text(&mut plain);
                            let id = scan.push(Piece::Delim(d));
                            scan.stack.push(Some(id));
                        }
                        None => plain.push_str(&rest[..run]),
                    }
                    i += run;
                }
                _ => {
                    plain.push(c);
                    i += c.len_utf8();
                }
            }
        }
        scan.push_text(&mut plain);
        scan.process_emphasis();
        // 仍能打开但未匹配的连续段，会等待一个可能稍后流式到达的闭合符。
        scan.open |= scan
            .stack
            .iter()
            .flatten()
            .any(|&id| matches!(scan.pieces[id], Piece::Delim(d) if d.can_open && d.len > 0));
        scan
    }

    /// 在链表末尾追加一个片段，返回其 arena id。
    fn push(&mut self, piece: Piece) -> usize {
        let id = self.pieces.len();
        self.pieces.push(piece);
        self.prev.push(self.tail);
        self.next.push(None);
        match self.tail {
            Some(t) => self.next[t] = Some(id),
            None => self.head = Some(id),
        }
        self.tail = Some(id);
        id
    }

    /// 把累积的纯文本作为一个片段刷出（为空时什么也不做）。
    fn push_text(&mut self, plain: &mut String) {
        if !plain.is_empty() {
            self.push(Piece::Text(std::mem::take(plain)));
        }
    }

    /// arena id `id` 背后的分隔符连续段。
    fn delim(&self, id: usize) -> DelimRun {
        match self.pieces[id] {
            Piece::Delim(d) => d,
            _ => unreachable!("the stack holds only delimiter pieces"),
        }
    }

    /// 在整个分隔符栈上执行 CommonMark 的 `process_emphasis`：每个闭合符从左
    /// 到右取最近的可兼容开始符；两者之间的片段变成一个
    /// `Bold`/`Italic`/`Strike` 节点。`openers_bottom` 按闭合符种类记住一次
    /// 搜索已经空手而归到多远，这使满是未匹配标记的行保持线性。
    fn process_emphasis(&mut self) {
        let mut openers_bottom: Vec<((char, bool, usize), usize)> = Vec::new();
        let mut pos = 0;
        while pos < self.stack.len() {
            let Some(cid) = self.stack[pos] else {
                pos += 1;
                continue;
            };
            let closer = self.delim(cid);
            if !closer.can_close || closer.len == 0 {
                pos += 1;
                continue;
            }
            let key = (closer.ch, closer.can_open, closer.orig % 3);
            let bottom = openers_bottom
                .iter()
                .find(|(k, _)| *k == key)
                .map_or(0, |&(_, b)| b);
            let found = (bottom..pos).rev().find(|&p| {
                self.stack[p].is_some_and(|oid| {
                    let opener = self.delim(oid);
                    opener.ch == closer.ch
                        && opener.can_open
                        && opener.len > 0
                        && !((opener.can_close || closer.can_open)
                            && (opener.orig + closer.orig).is_multiple_of(3)
                            && !(opener.orig.is_multiple_of(3) && closer.orig.is_multiple_of(3)))
                })
            });
            let Some(op) = found else {
                match openers_bottom.iter_mut().find(|(k, _)| *k == key) {
                    Some((_, b)) => *b = pos,
                    None => openers_bottom.push((key, pos)),
                }
                if !closer.can_open {
                    self.stack[pos] = None;
                }
                pos += 1;
                continue;
            };
            let oid = self.stack[op].expect("found on the stack");
            let opener = self.delim(oid);
            let used = if closer.ch == '~' || (opener.len >= 2 && closer.len >= 2) {
                2
            } else {
                1
            };
            let children = self.take_between(oid, cid);
            let node = match (closer.ch, used) {
                ('~', _) => Inline::Strike(children),
                (_, 2) => Inline::Bold(children),
                _ => Inline::Italic(children),
            };
            self.insert_between(oid, cid, Piece::Node(node));
            for slot in &mut self.stack[op + 1..pos] {
                *slot = None;
            }
            if let Piece::Delim(d) = &mut self.pieces[oid] {
                d.len -= used;
                if d.len == 0 {
                    self.stack[op] = None;
                }
            }
            if let Piece::Delim(d) = &mut self.pieces[cid] {
                d.len -= used;
                if d.len == 0 {
                    self.stack[pos] = None;
                    pos += 1;
                }
            }
        }
    }

    /// 摘下 arena id `from` 与 `to` 之间（严格介于两者之间）的每个片段，把它
    /// 们作为行内节点返回（它们之间未匹配的连续段此时是字面文本）。
    fn take_between(&mut self, from: usize, to: usize) -> Vec<Inline> {
        let mut out = Vec::new();
        let mut cur = self.next[from];
        while let Some(id) = cur {
            if id == to {
                break;
            }
            cur = self.next[id];
            let piece = std::mem::replace(&mut self.pieces[id], Piece::Gone);
            push_piece_inline(&mut out, piece);
        }
        self.next[from] = Some(to);
        self.prev[to] = Some(from);
        out
    }

    /// 在相邻 arena id `from` 与 `to` 之间链接一个新片段。
    fn insert_between(&mut self, from: usize, to: usize, piece: Piece) {
        let id = self.pieces.len();
        self.pieces.push(piece);
        self.prev.push(Some(from));
        self.next.push(Some(to));
        self.next[from] = Some(id);
        self.prev[to] = Some(id);
    }

    /// 按行顺序排列的已完成节点，相邻文本已合并。
    fn into_inlines(mut self) -> Vec<Inline> {
        let mut out = Vec::new();
        let mut cur = self.head;
        while let Some(id) = cur {
            cur = self.next[id];
            let piece = std::mem::replace(&mut self.pieces[id], Piece::Gone);
            push_piece_inline(&mut out, piece);
        }
        out
    }
}

/// 把 `piece` 作为行内节点追加到 `out`，将文本合并进前一个文本节点：
/// 分隔符连续段中未被消耗的标记此时已是字面文本。
fn push_piece_inline(out: &mut Vec<Inline>, piece: Piece) {
    let text = match piece {
        Piece::Text(t) => t,
        Piece::Delim(d) if d.len > 0 => d.ch.to_string().repeat(d.len),
        Piece::Delim(_) | Piece::Gone => return,
        Piece::Node(node) => {
            out.push(node);
            return;
        }
    };
    if let Some(Inline::Text(last)) = out.last_mut() {
        last.push_str(&text);
    } else {
        out.push(Inline::Text(text));
    }
}

/// 解析字节 `i` 处以 `` ` `` 分隔的代码 span：N 个反引号的连续段由下一个
/// **恰好** N 个的连续段闭合。按 CommonMark，去掉一个前导/尾随空格
/// （除非内容全是空格）。
fn code_at(text: &str, i: usize) -> Option<(Inline, usize)> {
    let run = text[i..].bytes().take_while(|&b| b == b'`').count();
    let open_end = i + run;
    let bytes = text.as_bytes();
    let mut j = open_end;
    while j < text.len() {
        if bytes[j] == b'`' {
            let rlen = text[j..].bytes().take_while(|&b| b == b'`').count();
            if rlen == run {
                return Some((Inline::Code(strip_code_span(&text[open_end..j])), j + rlen));
            }
            j += rlen;
        } else {
            j += 1;
        }
    }
    None
}

/// 去掉代码 span 内容的一个前导和尾随空格，除非它全是空格（CommonMark），
/// 因此 `` ` x ` `` → `x`。
fn strip_code_span(content: &str) -> String {
    if content.len() >= 2
        && content.starts_with(' ')
        && content.ends_with(' ')
        && !content.trim().is_empty()
    {
        content[1..content.len() - 1].to_string()
    } else {
        content.to_string()
    }
}

/// 一行中所有 `[`…`]` 和 `(`…`)` 对，一次遍历完成匹配 —— 按种类跟踪深度，
/// 反斜杠跳过其后的字节 —— 与从每个开始符向前扫描会找到的配对相同。以前，
/// 一行未闭合的括号会为每个 `[` 重新扫描其余部分（两次：一次尝试链接，一次
/// 询问它是否仍可能形成），使一行 25 KB 的 `![` 每次渲染耗时超过一秒。
struct Brackets {
    /// 已匹配的 `[`/`]` 对的 `(open, close)` 字节偏移，按 open 排序。
    square: Vec<(usize, usize)>,
    /// `(`/`)` 的同上。
    round: Vec<(usize, usize)>,
}

impl Brackets {
    fn new(text: &str) -> Self {
        let bytes = text.as_bytes();
        let (mut square, mut round) = (Vec::new(), Vec::new());
        let (mut open_square, mut open_round) = (Vec::new(), Vec::new());
        let mut j = 0;
        while j < bytes.len() {
            match bytes[j] {
                b'\\' => {
                    j += 2; // 跳过被转义的字节
                    continue;
                }
                b'[' => open_square.push(j),
                b']' => {
                    if let Some(open) = open_square.pop() {
                        square.push((open, j));
                    }
                }
                b'(' => open_round.push(j),
                b')' => {
                    if let Some(open) = open_round.pop() {
                        round.push((open, j));
                    }
                }
                _ => {}
            }
            j += 1;
        }
        square.sort_unstable();
        round.sort_unstable();
        Self { square, round }
    }

    /// 字节 `i` 处的 `[` 与其匹配的 `]` 之间的内容，以及刚过 `]` 的字节索引。
    fn square<'a>(&self, text: &'a str, i: usize) -> Option<(&'a str, usize)> {
        Self::content(&self.square, text, i)
    }

    /// 字节 `i` 处的 `(` 与其匹配的 `)` 之间的内容，以及刚过 `)` 的字节索引。
    fn round<'a>(&self, text: &'a str, i: usize) -> Option<(&'a str, usize)> {
        Self::content(&self.round, text, i)
    }

    fn content<'a>(pairs: &[(usize, usize)], text: &'a str, i: usize) -> Option<(&'a str, usize)> {
        let k = pairs.binary_search_by_key(&i, |&(open, _)| open).ok()?;
        let close = pairs[k].1;
        Some((&text[i + 1..close], close + 1))
    }
}

/// 解析字节 `i` 处的 `[text](url)` 链接（`text[i] == '['`）。
fn link_at(text: &str, i: usize, brackets: &Brackets) -> Option<(Inline, usize)> {
    let (label, after_label) = brackets.square(text, i)?;
    let (url, next) = brackets.round(text, after_label)?;
    Some((
        Inline::Link {
            text: parse_inline(label),
            url: link_destination(url),
        },
        next,
    ))
}

/// 解析字节 `i` 处的 `![alt](url)` 图片（`text[i..]` 以 `![` 开头）。
fn image_at(text: &str, i: usize, brackets: &Brackets) -> Option<(Inline, usize)> {
    let (alt, after_alt) = brackets.square(text, i + 1)?;
    let (_url, next) = brackets.round(text, after_alt)?;
    Some((
        Inline::Image {
            alt: unescape_punct(alt),
        },
        next,
    ))
}

/// 链接圆括号内的目标：一个 `<…>` 包裹的目标，否则直到第一个空格为止的一切
/// —— 其后的可选 `"title"` 被丢弃，如同 codex 的解析器丢弃它 —— 并解析
/// 转义。
fn link_destination(paren: &str) -> String {
    let paren = paren.trim();
    let dest = match paren.strip_prefix('<').and_then(|p| p.split_once('>')) {
        Some((inner, _)) => inner,
        None => paren.split_whitespace().next().unwrap_or(""),
    };
    unescape_punct(dest)
}

/// `s` 中去掉每个反斜杠转义的 ASCII 标点后的结果 —— 链接目标或 alt 文本
/// 不保留其源文本所需的任何转义。
fn unescape_punct(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\'
            && let Some(&n) = chars.peek()
            && n.is_ascii_punctuation()
        {
            out.push(n);
            chars.next();
        } else {
            out.push(c);
        }
    }
    out
}

/// 字节 `i` 处的 `[`/`![` 是否仍可能成长为链接 —— 其括号未闭合，或已闭合
/// 但 `(url)` 部分仍不完整（或仍可能开始）。`[a]` 后跟非 `(` 字符是已定稿的
/// 字面文本，不可打开。
fn link_openable(text: &str, i: usize, brackets: &Brackets) -> bool {
    let open = if text[i..].starts_with('!') { i + 1 } else { i };
    let Some((_, after_label)) = brackets.square(text, open) else {
        return true; // 括号仍未闭合
    };
    match text[after_label..].chars().next() {
        None => true, // 末尾的 `[label]` —— `(` 仍可能跟上
        Some('(') => brackets.round(text, after_label).is_none(), // `(url` 未闭合
        Some(_) => false, // `[label]x` —— 已定稿，不是链接
    }
}

/// 解析字节 `i` 处的自动链接（`text[i] == '<'`）：一个 URL —— 2–32 个字符的
/// scheme、一个 `:`，然后不含空格、`<` 或 `>` —— 或一个由 `>` 闭合的电子邮件
/// 地址。其他任何内容（`<div>`、`a < b`）都不是。
fn autolink_at(text: &str, i: usize) -> Option<(Inline, usize)> {
    let rest = &text[i + 1..];
    // 主体在自动链接不能包含的第一个字符处结束，该字符必须是闭合的 `>` ——
    // 一次以一个词为边界的扫描。
    let end = rest.find(|c: char| c == '>' || c == '<' || c.is_whitespace() || c.is_control())?;
    let body = &rest[..end];
    if !rest[end..].starts_with('>') || body.is_empty() {
        return None;
    }
    let node = if is_uri_autolink(body) {
        Inline::Url {
            text: body.to_string(),
            target: body.to_string(),
        }
    } else if is_email_autolink(body) {
        Inline::Url {
            text: body.to_string(),
            target: format!("mailto:{body}"),
        }
    } else {
        return None;
    };
    Some((node, i + 1 + end + 1))
}

/// `body` 是否是 CommonMark 的绝对 URI：2–32 个字符的 scheme（一个字母，然后
/// 字母、数字、`+`、`.` 或 `-`）、一个 `:`，然后是其余部分。
fn is_uri_autolink(body: &str) -> bool {
    let Some(colon) = body.find(':') else {
        return false;
    };
    let scheme = &body[..colon];
    (2..=32).contains(&scheme.len())
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
}

/// `c` 是否可以出现在电子邮件自动链接的本地部分中。
fn is_email_local_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || ".!#$%&'*+/=?^_`{|}~-".contains(c)
}

/// `body` 是否是 CommonMark 的电子邮件自动链接：一个本地部分、`@`，然后是
/// 由字母、数字和内部连字符组成的点分隔标签。
fn is_email_autolink(body: &str) -> bool {
    let Some((local, domain)) = body.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && local.chars().all(is_email_local_char)
        && !domain.is_empty()
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
}

/// `rest` —— `<` 之后到行尾的一切 —— 是否仍可能成长为自动链接：尚无 `>`、
/// 没有自动链接不能包含的内容，并且仍在通往 scheme 或地址的路上。
fn autolink_forming(rest: &str) -> bool {
    if rest
        .chars()
        .any(|c| c == '>' || c == '<' || c.is_whitespace() || c.is_control())
    {
        return false;
    }
    let scheme_prefix = match rest.find(':') {
        Some(colon) => {
            let scheme = &rest[..colon];
            (2..=32).contains(&scheme.len())
                && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
        }
        None => {
            rest.len() <= 32
                && rest.chars().next().is_none_or(|c| c.is_ascii_alphabetic())
                && rest
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
        }
    };
    let email_prefix = match rest.split_once('@') {
        Some((local, domain)) => {
            !local.is_empty()
                && local.chars().all(is_email_local_char)
                && domain
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.'))
        }
        None => rest.chars().all(is_email_local_char),
    };
    scheme_prefix || email_prefix
}

/// 散文中会解码的具名 HTML 实体 —— 模型实际会输出的那些。其他任何内容保持
/// 字面，如同 CommonMark 中未知的 `&name;`。
const ENTITIES: &[(&str, &str)] = &[
    ("amp", "&"),
    ("lt", "<"),
    ("gt", ">"),
    ("quot", "\""),
    ("apos", "'"),
    ("nbsp", "\u{a0}"),
    ("copy", "©"),
    ("reg", "®"),
    ("trade", "™"),
    ("hellip", "…"),
    ("mdash", "—"),
    ("ndash", "–"),
    ("lsquo", "‘"),
    ("rsquo", "’"),
    ("ldquo", "“"),
    ("rdquo", "”"),
    ("laquo", "«"),
    ("raquo", "»"),
    ("bull", "•"),
    ("middot", "·"),
    ("times", "×"),
    ("divide", "÷"),
    ("plusmn", "±"),
    ("minus", "−"),
    ("deg", "°"),
    ("micro", "µ"),
    ("para", "¶"),
    ("sect", "§"),
    ("cent", "¢"),
    ("pound", "£"),
    ("euro", "€"),
    ("yen", "¥"),
    ("larr", "←"),
    ("rarr", "→"),
    ("uarr", "↑"),
    ("darr", "↓"),
    ("harr", "↔"),
    ("lArr", "⇐"),
    ("rArr", "⇒"),
    ("hArr", "⇔"),
    ("le", "≤"),
    ("ge", "≥"),
    ("ne", "≠"),
    ("asymp", "≈"),
    ("infin", "∞"),
    ("check", "✓"),
    ("cross", "✗"),
    ("star", "☆"),
    ("hearts", "♥"),
    ("zwj", "\u{200d}"),
    ("zwnj", "\u{200c}"),
    ("ensp", "\u{2002}"),
    ("emsp", "\u{2003}"),
    ("thinsp", "\u{2009}"),
];

/// 解析 `rest` 开头处的实体（`rest` 以 `&` 开头）：一个来自 [`ENTITIES`] 的
/// 具名实体，或一个十进制（`&#169;`）/十六进制（`&#x2014;`）字符引用 ——
/// 无效或零码点变成 U+FFFD，如 CommonMark 所述。返回文本和实体的字节长度。
fn entity_at(rest: &str) -> Option<(String, usize)> {
    // 实体名或数字很短且是 ASCII：限制前瞻，使一行 `&` 保持线性。
    let body_len = rest[1..]
        .bytes()
        .take(33)
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'#')
        .count();
    if rest.as_bytes().get(1 + body_len) != Some(&b';') {
        return None;
    }
    let body = &rest[1..1 + body_len];
    let decoded = if let Some(num) = body.strip_prefix('#') {
        let (digits, radix) = match num.strip_prefix(['x', 'X']) {
            Some(hex) => (hex, 16),
            None => (num, 10),
        };
        let max = if radix == 16 { 6 } else { 7 };
        if digits.is_empty() || digits.len() > max || !digits.chars().all(|c| c.is_digit(radix)) {
            return None;
        }
        let code = u32::from_str_radix(digits, radix).ok()?;
        let c = char::from_u32(code)
            .filter(|&c| c != '\0')
            .unwrap_or('\u{fffd}');
        c.to_string()
    } else {
        ENTITIES
            .iter()
            .find(|(name, _)| *name == body)
            .map(|(_, value)| (*value).to_string())?
    };
    Some((decoded, body_len + 2))
}

/// `rest` —— `&` 之后到行尾的一切 —— 是否仍可能在 `;` 到达后成为实体。
fn entity_forming(rest: &str) -> bool {
    let body = rest
        .strip_prefix('#')
        .map_or(rest, |n| n.strip_prefix(['x', 'X']).unwrap_or(n));
    rest.len() <= 32 && body.chars().all(|c| c.is_ascii_alphanumeric())
}

// --- 列表项和块引用（`docs/ui/markdown.md`）。两者都是**行内局部**的
// （由该行自己的前缀归类），因此完整行的渲染是最终的 —— 流式时前缀稳定，
// 无需扣留。`ui` 为标记设置样式，并把换行后的续行悬挂在文本之下。 ---

/// 列表项的标记：`-`/`*`/`+` 项目符号，或有序的 `N.`/`N)` 编号。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListMarker {
    /// `-`、`*` 或 `+` —— 都渲染为同一个项目符号字形，但字符被保留：
    /// CommonMark 在它变化时开始一个新列表。
    Bullet(char),
    /// `N.` 或 `N)` —— 编号及其 `.`/`)` 分隔符。
    Ordered(u64, char),
}

/// 一个已解析的列表项：其前导缩进（嵌套）、标记，以及标记之后的文本
/// （已去掉前导空格）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListItem<'a> {
    /// 标记之前的前导空格 —— 嵌套缩进，渲染时保留。
    pub indent: usize,
    /// 项目符号或有序标记。
    pub marker: ListMarker,
    /// 项的内容（由渲染器做行内解析和悬挂换行）。
    pub content: &'a str,
}

/// 如果 `line` 是列表项 —— 任意数量的前导空格，然后是一个 `-`/`*`/`+`
/// 项目符号或 `N.`/`N)` 有序标记**后跟一个空格**（或什么都没有）—— 返回其
/// 各部分。标记后没有空格（`-x`、`1.x`）的是散文；裸 `---` 是主题分隔
/// （其标记并非以空格分隔）；**制表符**缩进是代码，绝不是列表。调用方先检查
/// [`thematic_break`]，因此 `- - -` / `* * *` 保持为规则。
///
/// 缩进刻意不设上限：CommonMark 的“4 个及以上空格是缩进代码”规则是*顶层*
/// 规则 —— 在列表内部，4 空格缩进的标记是**嵌套项**，而行内局部的解析器
/// 看不到外层列表。模型每层嵌套 2 或 4 个空格，因此上限设为 3 会把每第三层
/// 塌缩到第 0 列（散文换行吞掉了缩进 —— 子项目符号渲染得比它自己的父项还
/// *靠外*）。扫描器只豁免标记行来保持真正的缩进代码正常工作
/// （[`parse_blocks`]/[`BlockScanner`]）。
#[must_use]
pub fn list_item(line: &str) -> Option<ListItem<'_>> {
    let trimmed = line.trim_start_matches(' ');
    let indent = line.len() - trimmed.len();
    let first = trimmed.chars().next()?;
    if matches!(first, '-' | '*' | '+') {
        return list_content(&trimmed[1..]).map(|content| ListItem {
            indent,
            marker: ListMarker::Bullet(first),
            content,
        });
    }
    let digits: usize = trimmed.chars().take_while(char::is_ascii_digit).count();
    if (1..=9).contains(&digits) {
        let after = &trimmed[digits..];
        let delim = after.chars().next()?;
        if matches!(delim, '.' | ')') {
            let num = trimmed[..digits].parse().ok()?;
            return list_content(&after[1..]).map(|content| ListItem {
                indent,
                marker: ListMarker::Ordered(num, delim),
                content,
            });
        }
    }
    None
}

/// 列表标记之后的内容：当后续为空或以空格开头（一个真正的标记）时为
/// `Some(text)`，否则为 `None`（`-x` 是散文）。内容中的前导空格被去掉。
fn list_content(after_marker: &str) -> Option<&str> {
    if after_marker.is_empty() {
        return Some("");
    }
    after_marker
        .strip_prefix(' ')
        .map(|rest| rest.trim_start_matches(' '))
}

/// `line` 是否是*不完整的*列表标记 —— 前导空格，然后是一个后面尚无内容的
/// 标记：1–9 个 ASCII 数字的裸连续段、由 `.`/`)` 闭合的同样连续段，或单独
/// 的 `-`/`*`/`+`。接下来流式到达的内容决定该行是什么：一个空格使它成为
/// 列表项 —— 一个为标记设置样式、把该项与多行兄弟项区分开、并缩进其后各行的
/// 容器 —— 而其他任何内容都让它保持散文（`1.5`、`+x`），因此流式提交器会
/// 扣留它，与 [`is_partial_heading`] 完全一样。缩进不设上限以匹配
/// [`list_item`]：一个 `    5` 可以定稿为*嵌套的* `    5. …`。
#[must_use]
pub fn is_partial_list_marker(line: &str) -> bool {
    let trimmed = line.trim_start_matches(' ');
    if matches!(trimmed, "-" | "*" | "+") {
        return true;
    }
    let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    (1..=9).contains(&digits) && matches!(&trimmed[digits..], "" | "." | ")")
}

/// `line` 中**块前缀**（容器据此读取的缩进、引用标记和列表标记）内的制表符
/// 按 CommonMark 的四列制表位展开为空格，codex 的解析器也这样读取：
/// `- parent` 下的 `\t- child` 会像 `    - child` 一样嵌套，而不是保持为会
/// 显示其 `-` 的文本。前缀之后的制表符是内容，保留（代码会展开自己的）。
/// 前缀中没有制表符时借用原行。
#[must_use]
pub fn expand_prefix_tabs(line: &str) -> Cow<'_, str> {
    let end = block_prefix_len(line);
    if !line.as_bytes()[..end].contains(&b'\t') {
        return Cow::Borrowed(line);
    }
    let mut out = String::with_capacity(line.len() + 8);
    let mut col = 0;
    // 前缀是 ASCII（空格、制表符、`>`、标记），因此一个字节就是一列。
    for b in line[..end].bytes() {
        if b == b'\t' {
            let stop = 4 - col % 4;
            out.extend(std::iter::repeat_n(' ', stop));
            col += stop;
        } else {
            out.push(char::from(b));
            col += 1;
        }
    }
    out.push_str(&line[end..]);
    Cow::Owned(out)
}

/// `line` 块前缀的字节长度：空格和制表符的连续段、`>` 引用标记，以及后跟
/// 空格、制表符或行尾的列表标记（`-`、`*`、`+`、`N.`、`N)`）。
fn block_prefix_len(line: &str) -> usize {
    let bytes = line.as_bytes();
    let mut i = 0;
    loop {
        while bytes.get(i).is_some_and(|b| matches!(b, b' ' | b'\t')) {
            i += 1;
        }
        let marker_end = match bytes.get(i) {
            Some(b'>') => {
                i += 1;
                continue;
            }
            Some(b'-' | b'*' | b'+') => i + 1,
            Some(_) => {
                let digits = bytes[i..].iter().take_while(|b| b.is_ascii_digit()).count();
                if !(1..=9).contains(&digits) || !matches!(bytes.get(i + digits), Some(b'.' | b')'))
                {
                    return i;
                }
                i + digits + 1
            }
            None => return i,
        };
        if !matches!(bytes.get(marker_end), None | Some(b' ' | b'\t')) {
            return i;
        }
        i = marker_end;
    }
}

/// 仍在增长的末尾 `line` 是否有一个**块前缀**是下一个字符仍可能改变的 ——
/// 不完整的列表标记、围栏、标题连续段或主题连续段 —— 位于顶层*或位于该行
/// 已持有的引用标记和列表标记之后*（`> -`、`- 1`、`> > ##`）。渲染器会给
/// 一行的容器前缀以结构（一个引用、它在其下缩进的一项、把块隔开的空行），
/// 因此在前缀确定之前，该行的任何行都不得进入回滚。刻意保守：完整的主题
/// 连续段（`---`）在末尾时仍算未确定，因为 `--- x` 会是散文，而过度扣留
/// 只会延迟一次提交。
#[must_use]
pub fn has_unsettled_block_prefix(line: &str) -> bool {
    let line = expand_prefix_tabs(line);
    let mut rest: &str = &line;
    loop {
        let t = rest.trim_start_matches(' ');
        if is_partial_list_marker(t)
            || is_partial_fence(t)
            || is_partial_heading(t)
            || thematic_marker_run(t).is_some()
        {
            return true;
        }
        if let Some(inner) = t.strip_prefix('>') {
            rest = inner;
            continue;
        }
        match list_item(t) {
            // 任务框之后，该行是段落文本，无论它说什么。
            Some(item) if !item.content.is_empty() && task_box(item.content).0.is_none() => {
                rest = item.content;
            }
            _ => return false,
        }
    }
}

/// 从列表项的内容中拆出一个 GFM 任务框：`[ ]`、`[x]` 或 `[X]` 后跟空白
/// —— 返回是否已勾选以及其后的文本。裸 `[x]` 后面什么都没有则不是任务框
/// （codex 保持其为字面）。任务框之后的内容是该项的段落文本，绝不是另一个
/// 块标记。
#[must_use]
pub fn task_box(content: &str) -> (Option<bool>, &str) {
    let done = match content.get(..3) {
        Some("[ ]") => false,
        Some("[x]" | "[X]") => true,
        _ => return (None, content),
    };
    match content[3..].strip_prefix([' ', '\t']) {
        Some(rest) => (Some(done), rest.trim_start_matches([' ', '\t'])),
        None => (None, content),
    }
}

/// 如果 `line` 是块引用 —— 在至多 3 个前导空格之后，一个 `>` —— 返回其
/// 内部文本（去掉 `>` 之后的一个可选空格）。嵌套的 `> >` 产出内部的 `> …`，
/// 渲染器将其显示为引用文本。
#[must_use]
pub fn block_quote(line: &str) -> Option<&str> {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 {
        return None;
    }
    let rest = trimmed.strip_prefix('>')?;
    Some(rest.strip_prefix(' ').unwrap_or(rest))
}

#[cfg(test)]
mod tests;
