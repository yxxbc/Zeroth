//! 模型**仍在生成**的调用，实时预览：边流式到达边解码参数的解码器，以及
//! 一轮里的草稿。参见 `docs/ui/write-streaming.md`。
//!
//! `write` 调用的 `content` 是模型一轮里生成的最大一块内容，过去却要等整轮
//! 结束才上屏。本模块全是纯逻辑——片段以
//! `stream::StreamEvent::ToolCallDelta` 到达，`App`（以及每个子代理的
//! `agents::AgentRun`）把它们折叠进来，`ui` 只负责画——因此一份草稿的完整
//! 生命周期无需任何后端就能单测。

use std::cell::{Ref, RefCell};
use std::collections::VecDeque;

use crate::events::ToolCallFragment;
use zeroth_text::highlight::{CodeTheme, LineCache};

/// 流式参数对象里的一个顶层字符串字段，按已到达的部分解码
/// （[`ArgsScanner::field`]）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArgField {
    /// 解码后的键。
    pub key: String,
    /// 目前为止解码后的值——转义已还原。它只会**变长**：无论片段从哪里
    /// 切开，流的每个前缀都解码成完整值的一个前缀；渲染缓存正是指望这一点
    /// 做增量更新。
    pub value: String,
    /// 值的收尾引号是否已经到达。
    pub closed: bool,
}

/// 跳过的嵌套值内部的扫描状态：括号深度，是否在字符串里，是否刚读到
/// 反斜杠。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct NestedScan {
    depth: u32,
    in_string: bool,
    escaped: bool,
}

impl NestedScan {
    /// 刚进入 `{` 或 `[`。
    fn opening() -> Self {
        Self {
            depth: 1,
            in_string: false,
            escaped: false,
        }
    }

    /// 读掉一个字符，返回新的扫描状态；最外层括号闭合时返回 `None`。
    fn advance(self, c: char) -> Option<Self> {
        if self.in_string {
            return Some(match (self.escaped, c) {
                (true, _) => Self {
                    escaped: false,
                    ..self
                },
                (false, '\\') => Self {
                    escaped: true,
                    ..self
                },
                (false, '"') => Self {
                    in_string: false,
                    ..self
                },
                _ => self,
            });
        }
        Some(match c {
            '"' => Self {
                in_string: true,
                ..self
            },
            '{' | '[' => Self {
                depth: self.depth + 1,
                ..self
            },
            // 最外层闭合：回到“值之后”。
            '}' | ']' if self.depth <= 1 => return None,
            '}' | ']' => Self {
                depth: self.depth - 1,
                ..self
            },
            _ => self,
        })
    }
}

/// [`ArgsScanner`] 在参数对象里的位置。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Scan {
    /// 对象的开括号之前。
    #[default]
    Start,
    /// 对象内部，下一个键或收尾括号之前。
    Key,
    /// 键的字符串内部。
    KeyText,
    /// 键之后、冒号之前。
    Colon,
    /// 冒号之后、值之前。
    Value,
    /// 顶层字符串值内部——也就是最后一个字段。
    Text,
    /// 嵌套对象或数组内部，整段跳过。
    Nested(NestedScan),
    /// 数字、`true`、`false`、`null` 内部，跳过。
    Scalar,
    /// 值之后、逗号或收尾括号之前。
    AfterValue,
    /// 对象已闭合——或者文本根本不是对象。之后的内容全部忽略：预览只是
    /// 装饰，调用本身仍会在轮次结束时由 `serde_json` 完整解析。
    Done,
}

/// 字符串正停在哪种转义里。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Escape {
    #[default]
    Idle,
    /// 刚读到一个反斜杠。
    AfterSlash,
    /// `\uXXXX` 内部：已读几个十六进制位、累积的值是多少。
    Unicode { digits: u8, value: u32 },
}

/// 逐字符解码一段 JSON 字符串正文：转义、跨片段切开的 `\uXXXX`、跨两个
/// 转义切开的代理对，都按每个字符的含义追加到调用方的文本里。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct StringDecoder {
    escape: Escape,
    /// 正在等待低半部的高代理。
    high: Option<u32>,
}

/// 孤立代理、未知转义或错误 `\u` 位解码成的字符。
const REPLACEMENT: char = '\u{fffd}';

impl StringDecoder {
    /// 把一个正文字符喂进来。若它是收尾引号则返回 `true`。
    fn push(&mut self, c: char, out: &mut String) -> bool {
        match self.escape {
            Escape::Idle => self.push_literal(c, out),
            Escape::AfterSlash => self.push_escaped(c, out),
            Escape::Unicode { digits, value } => self.push_hex(c, digits, value, out),
        }
    }

    /// 普通状态：引号收尾，反斜杠开启转义，其余字符原样追加。
    fn push_literal(&mut self, c: char, out: &mut String) -> bool {
        match c {
            '"' => {
                self.flush_high(out);
                true
            }
            '\\' => {
                self.escape = Escape::AfterSlash;
                false
            }
            _ => {
                self.flush_high(out);
                out.push(c);
                false
            }
        }
    }

    /// 反斜杠之后的一个字符。
    fn push_escaped(&mut self, c: char, out: &mut String) -> bool {
        self.escape = Escape::Idle;
        let decoded = match c {
            'n' => '\n',
            't' => '\t',
            'r' => '\r',
            'b' => '\u{8}',
            'f' => '\u{c}',
            'u' => {
                // 四位十六进制位随后到达。
                self.escape = Escape::Unicode {
                    digits: 0,
                    value: 0,
                };
                return false;
            }
            // `\"`、`\\`、`\/`——以及 JSON 没有的转义：保留那个字符本身，
            // 而不是让它消失。
            other => other,
        };
        self.flush_high(out);
        out.push(decoded);
        false
    }

    /// `\u` 之后的一位。
    fn push_hex(&mut self, c: char, digits: u8, value: u32, out: &mut String) -> bool {
        let Some(digit) = c.to_digit(16) else {
            // 不是十六进制位：转义写坏了。打个标记，再把这个字符本身读掉。
            self.escape = Escape::Idle;
            self.flush_high(out);
            out.push(REPLACEMENT);
            return self.push(c, out);
        };
        let value = value * 16 + digit;
        if digits < 3 {
            self.escape = Escape::Unicode {
                digits: digits + 1,
                value,
            };
            false
        } else {
            self.escape = Escape::Idle;
            self.unit(value, out);
            false
        }
    }

    /// 一个解码后的 UTF-16 码元：代理半部等待或补全另一半，其余就是字符。
    fn unit(&mut self, unit: u32, out: &mut String) {
        match unit {
            // 高代理：先记下，等低代理。
            0xD800..=0xDBFF => {
                self.flush_high(out);
                self.high = Some(unit);
            }
            // 低代理：与记下的高代理拼成码点。
            0xDC00..=0xDFFF => {
                let pair = self
                    .high
                    .take()
                    .map(|high| 0x10000 + ((high - 0xD800) << 10) + (unit - 0xDC00));
                out.push(pair.and_then(char::from_u32).unwrap_or(REPLACEMENT));
            }
            _ => {
                self.flush_high(out);
                out.push(char::from_u32(unit).unwrap_or(REPLACEMENT));
            }
        }
    }

    /// 等不到低半部的高代理是孤立代理。
    fn flush_high(&mut self, out: &mut String) {
        if self.high.take().is_some() {
            out.push(REPLACEMENT);
        }
    }
}

/// **边流式到达边读**工具调用的 JSON 参数：每个顶层字符串字段，按已到达的
/// 部分解码；片段可以在任意位置切开——键中间、转义中间、代理对两半之间。
///
/// 这里是逐字符状态机，而不是把累积文本重新解析：100 KB 的文件整条流只过
/// 一遍字符，若每来一片就解析一次已到达的参数，代价是平方级；何况
/// `serde_json` 本来也读不了未完成的对象。嵌套对象、数组与标量一律跳过，
/// 只保留字符串字段——预览要的就这么多（`docs/ui/write-streaming.md`）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArgsScanner {
    state: Scan,
    decoder: StringDecoder,
    /// 正在读的键，或接下来要读值的那个键。
    key: String,
    /// 目前遇到的每个顶层字符串字段，按各自开引号的顺序。
    fields: Vec<ArgField>,
}

impl ArgsScanner {
    /// 读入参数文本的下一片。
    pub fn feed(&mut self, text: &str) {
        for c in text.chars() {
            if self.state == Scan::Done {
                return;
            }
            self.step(c);
        }
    }

    /// 第一个名为 `key` 的顶层字符串字段，按已到达的部分——在值的开引号
    /// 出现前为 `None`。模型重复写同一个键时只认**第一次**出现的位置，已经
    /// 开始展示的值因此永远不会被换掉。
    #[must_use]
    pub fn field(&self, key: &str) -> Option<&ArgField> {
        self.fields.iter().find(|field| field.key == key)
    }

    /// 状态机前进一个字符。
    fn step(&mut self, c: char) {
        self.state = match self.state {
            Scan::Start => self.at_start(c),
            Scan::Key => self.at_key(c),
            Scan::KeyText => {
                if self.decoder.push(c, &mut self.key) {
                    Scan::Colon
                } else {
                    Scan::KeyText
                }
            }
            Scan::Colon => self.at_colon(c),
            Scan::Value => self.at_value(c),
            Scan::Text => self.at_text(c),
            Scan::Nested(nested) => match nested.advance(c) {
                Some(nested) => Scan::Nested(nested),
                None => Scan::AfterValue,
            },
            Scan::Scalar => self.at_scalar(c),
            Scan::AfterValue => self.at_after_value(c),
            Scan::Done => Scan::Done,
        };
    }

    fn at_start(&mut self, c: char) -> Scan {
        match c {
            '{' => Scan::Key,
            c if c.is_whitespace() => Scan::Start,
            _ => Scan::Done,
        }
    }

    fn at_key(&mut self, c: char) -> Scan {
        match c {
            '"' => {
                self.key.clear();
                self.decoder = StringDecoder::default();
                Scan::KeyText
            }
            ',' => Scan::Key,
            c if c.is_whitespace() => Scan::Key,
            _ => Scan::Done,
        }
    }

    fn at_colon(&mut self, c: char) -> Scan {
        match c {
            ':' => Scan::Value,
            c if c.is_whitespace() => Scan::Colon,
            _ => Scan::Done,
        }
    }

    fn at_value(&mut self, c: char) -> Scan {
        match c {
            '"' => {
                self.fields.push(ArgField {
                    key: std::mem::take(&mut self.key),
                    value: String::new(),
                    closed: false,
                });
                self.decoder = StringDecoder::default();
                Scan::Text
            }
            '{' | '[' => Scan::Nested(NestedScan::opening()),
            c if c.is_whitespace() => Scan::Value,
            _ => Scan::Scalar,
        }
    }

    fn at_text(&mut self, c: char) -> Scan {
        let Some(field) = self.fields.last_mut() else {
            return Scan::Text;
        };
        if self.decoder.push(c, &mut field.value) {
            field.closed = true;
            Scan::AfterValue
        } else {
            Scan::Text
        }
    }

    fn at_scalar(&mut self, c: char) -> Scan {
        match c {
            ',' => Scan::Key,
            '}' => Scan::Done,
            c if c.is_whitespace() => Scan::AfterValue,
            _ => Scan::Scalar,
        }
    }

    fn at_after_value(&mut self, c: char) -> Scan {
        match c {
            ',' => Scan::Key,
            c if c.is_whitespace() => Scan::AfterValue,
            _ => Scan::Done,
        }
    }
}

/// 生成过程需要预览的线上工具，以及它排队中的单元格显示的名字
/// （`docs/ui/write-streaming.md`）。目前只有一项：`write` 的 content 才是
/// 值得盯着看的长流；其他调用也会被跟踪，好让片段落进正确的槽位，但一点
/// 都不展示。
const PREVIEWED_TOOLS: &[(&str, &str)] = &[("write", "Write")];

/// 线上工具 `name` 的调用是否边流边预览。
fn previewed_wire(name: &str) -> bool {
    PREVIEWED_TOOLS.iter().any(|(wire, _)| *wire == name)
}

/// 名为 `display` 的排队单元格（`app::ToolCall::name`）是否是预览调用——
/// 也就是拥有被接收草稿的那种。
#[must_use]
pub fn previewed_display(display: &str) -> bool {
    PREVIEWED_TOOLS.iter().any(|(_, shown)| *shown == display)
}

/// 轮次中正在流式生成的一个调用：线上槽位、片段点出名字后的名字，以及
/// 已到达部分的解码参数。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolDraft {
    /// 片段所指的线上槽位（[`ToolCallFragment::index`]）。
    index: usize,
    /// 工具线上名——在某个片段点出名字之前为空。
    name: String,
    /// 边到边解码的参数。
    args: ArgsScanner,
    /// 这个调用不会再有片段了：它所属的轮次已宣告结束。
    sealed: bool,
    /// content 的语法配色，由渲染路径增量填充
    /// （[`highlighted`](Self::highlighted_peek)）。
    highlight: HighlightSlot,
}

/// 草稿的渲染缓存：content 增量高亮（[`LineCache`]），藏在 `RefCell` 后面，
/// **由渲染路径填充**——textarea 包裹缓存的同一套路——于是缓存与草稿同寿，
/// 而草稿本身仍是纯数据。它不属于草稿的身份：其余字段一致的两份草稿无论
/// 缓存里有什么都相等，克隆时已算好的颜色会一起带走。
///
/// 两份缓存，因为两类视图读的是不同部分。条带里的单元格只展示**探看窗**
/// ——最前与最新的几行——缓存也只留这些（[`LineCache::windowed`]）：一行的
/// 分段大约是文本的 50 倍，整份 2,000 行文件全部着色约 1.9 MB，且要背到
/// 调用结束，而 glibc 用过就不还（`docs/architecture/memory.md`）。Ctrl+O
/// 的对话记录与 `/export` 要**每一行**；它们的缓存从空开始，只在有人要时
/// 才填。
#[derive(Default, Clone)]
struct HighlightSlot {
    peek: RefCell<LineCache>,
    whole: RefCell<LineCache>,
}

impl PartialEq for HighlightSlot {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for HighlightSlot {}

impl std::fmt::Debug for HighlightSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HighlightSlot(..)")
    }
}

impl ToolDraft {
    /// 工具的线上名（`write`）——片段点出名字之前为空。
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// 这个调用是否边流边预览（`write`）。
    #[must_use]
    pub fn is_previewed(&self) -> bool {
        previewed_wire(&self.name)
    }

    /// `path` 参数，且要等它的字符串**收尾**——标题栏先写出 `/home/us`
    /// 一帧，看起来就像 bug。
    #[must_use]
    pub fn path(&self) -> Option<&str> {
        self.args
            .field("path")
            .filter(|field| field.closed)
            .map(|field| field.value.as_str())
    }

    /// `content` 参数已到达的部分——开引号之前为空。只会变长
    /// （[`ArgField::value`]）。
    #[must_use]
    pub fn content(&self) -> &str {
        self.args
            .field("content")
            .map_or("", |field| field.value.as_str())
    }

    /// content 是否不会再来：收尾引号到了，或者轮次已宣告结束（content 没
    /// 收尾的调用同样已经停了）。它决定单元格从跟随流式尾部转为停在开头。
    #[must_use]
    pub fn finished(&self) -> bool {
        self.sealed || self.args.field("content").is_some_and(|field| field.closed)
    }

    /// 目前已到达的 content，按 `code` 主题、`lang` 语法高亮，制表符展开成
    /// `tab_width` 个空格，只保留最前与最新各 `lines` 行的颜色——条带单元格
    /// 展示的探看窗，两头都看得到。返回前顺手更新，代价只是上次调用以来新
    /// 完成的行（[`LineCache::update`]）：content 只会变长。
    #[must_use]
    pub fn highlighted_peek(
        &self,
        lang: Option<&str>,
        code: CodeTheme,
        tab_width: usize,
        lines: usize,
    ) -> Ref<'_, LineCache> {
        let cache = &self.highlight.peek;
        {
            let mut peek = cache.borrow_mut();
            if peek.window() != Some(lines) {
                *peek = LineCache::windowed(lines);
            }
            peek.update(self.content(), lang, code, tab_width);
        }
        cache.borrow()
    }

    /// 已到达的 content，高亮方式同
    /// [`highlighted_peek`](Self::highlighted_peek)，但保留**每一行**——
    /// 给展示整份文件的视图（Ctrl+O、`/export`）。第一次有人要时填充，之后
    /// 增量续上。
    #[must_use]
    pub fn highlighted_whole(
        &self,
        lang: Option<&str>,
        code: CodeTheme,
        tab_width: usize,
    ) -> Ref<'_, LineCache> {
        let cache = &self.highlight.whole;
        cache
            .borrow_mut()
            .update(self.content(), lang, code, tab_width);
        cache.borrow()
    }
}

/// 正在生成的一轮里的调用，以及被宣告批次接管的预览
/// （`docs/ui/write-streaming.md`）。
///
/// 每个对话一份：`App` 持有主会话的，每个 `agents::AgentRun` 持有自己的。
/// 生命周期跟随轮次——片段 [`push`](Self::push) 进来，宣告
/// [`seal`](Self::seal) 结束本轮、批次 [`adopt`](Self::adopt) 接管预览，
/// 每个排队调用的落定 [`resolve`](Self::resolve) 自己那份，每个回合边界
/// [`clear`](Self::clear) 全部清掉。生成到一半的调用永远不会被记录：它的
/// JSON 不完整，模型也没问完，后续请求没有任何东西可重放。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolDrafts {
    /// 本轮调用，每个线上槽位一份，按各自开引号的顺序。
    generating: Vec<ToolDraft>,
    /// 本轮生成已结束：下一片会开启新的一轮，而不是续用本轮的槽位。
    sealed: bool,
    /// 宣告批次接管的预览草稿，每个排队中的预览调用一份，队首在前——第 k
    /// 个排队的 `Write` 拥有第 k 份。
    queued: VecDeque<ToolDraft>,
    /// 每次变化都自增——Ctrl+O 对话记录据此判断是否需要重画。
    revision: u64,
}

impl ToolDrafts {
    /// 把一个流式片段折进它槽位的草稿，槽位是新的就开一份。返回该片段是否
    /// **开启了一个预览调用**——边界正是在这一刻把流式文本刷出去，再让单元
    /// 格上屏（`tui/stream.rs` 的 *flush before you interleave*）。
    pub fn push(&mut self, fragment: &ToolCallFragment) -> bool {
        let opens = self.opens_preview(fragment);
        if self.sealed {
            self.generating.clear();
            self.sealed = false;
        }
        let draft = self.slot(fragment.index);
        if !fragment.name.is_empty() {
            draft.name.clone_from(&fragment.name);
        }
        draft.args.feed(&fragment.arguments);
        self.revision += 1;
        opens
    }

    /// 找到（必要时新建）某个线上槽位的草稿。
    fn slot(&mut self, index: usize) -> &mut ToolDraft {
        let at = match self
            .generating
            .iter()
            .position(|draft| draft.index == index)
        {
            Some(at) => at,
            None => {
                self.generating.push(ToolDraft {
                    index,
                    ..ToolDraft::default()
                });
                self.generating.len() - 1
            }
        };
        &mut self.generating[at]
    }

    /// [`push`](Self::push) 一个片段会不会开启预览调用——只问不折，供代理
    /// 会话视图使用，它的片段冲刷发生在折叠之前
    /// （`docs/ui/write-streaming.md`）。
    #[must_use]
    pub fn opens_preview(&self, fragment: &ToolCallFragment) -> bool {
        if !previewed_wire(&fragment.name) {
            return false;
        }
        if self.sealed {
            return true;
        }
        !self
            .generating
            .iter()
            .any(|draft| draft.index == fragment.index && draft.is_previewed())
    }

    /// 本轮调用已宣告（`RoundCalls`、代理分组、任务调用）：不会再有片段。
    /// 所有草稿就此完成，下一片开启新一轮。
    pub fn seal(&mut self) {
        self.sealed = true;
        for draft in &mut self.generating {
            draft.sealed = true;
        }
        self.revision += 1;
    }

    /// 宣告批次——单元格显示名 `names`，按队列顺序——接管本轮的预览：排队
    /// 的预览单元格按**顺序**与预览草稿配对，但仅当两边的数量一致。数量对
    /// 不上就一份都不配，而不是猜（`App::start_tool_batch` 对调用 id 也守
    /// 同一条规则）。无论配没配，本轮的生成都到此为止。
    ///
    /// 接管会**替换**上一批留下的内容，因为宣告*就是*队列——`App::start_tool_batch`
    /// 整个替换它——所以按顺序配对永远不会碰到另一条队列拥有的草稿。若队列
    /// 里已有调用，调用方再往里塞单个调用时绝不能接管（应改为清空）：错误的
    /// 预览比没有预览更糟。
    pub fn adopt<'a>(&mut self, names: impl IntoIterator<Item = &'a str>) {
        let wanted = names
            .into_iter()
            .filter(|name| previewed_display(name))
            .count();
        let previews: Vec<ToolDraft> = std::mem::take(&mut self.generating)
            .into_iter()
            .filter(ToolDraft::is_previewed)
            .collect();
        self.queued.clear();
        if previews.len() == wanted {
            self.queued.extend(previews.into_iter().map(|mut draft| {
                draft.sealed = true;
                draft
            }));
        }
        self.sealed = false;
        self.revision += 1;
    }

    /// 名为 `display` 的排队调用离开了队列——完成、被拒或中断。预览调用会
    /// 交出队首那份被接管的草稿，那本来就是它的：两者都按队列顺序，队首
    /// 在前。
    pub fn resolve(&mut self, display: &str) {
        if previewed_display(display) && self.queued.pop_front().is_some() {
            self.revision += 1;
        }
    }

    /// 丢弃一切——回合边界：开始、结束、中断、错误、`/clear`。
    pub fn clear(&mut self) {
        self.generating.clear();
        self.queued.clear();
        self.sealed = false;
        self.revision += 1;
    }

    /// 仍在生成、尚未宣告的预览调用，按各自开启的顺序。
    pub fn previews(&self) -> impl Iterator<Item = &ToolDraft> {
        self.generating.iter().filter(|draft| draft.is_previewed())
    }

    /// 队列持有的预览调用，队首在前：第 k 个排队预览单元格的草稿就是第 k
    /// 份。
    pub fn queued(&self) -> impl Iterator<Item = &ToolDraft> {
        self.queued.iter()
    }

    /// 是否无内容可展示——没有预览在流，队列也空。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.previewed_none() && self.queued.is_empty()
    }

    /// 没有预览在流。
    fn previewed_none(&self) -> bool {
        self.previews().next().is_none()
    }

    /// 每次变化都自增。
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fragment(index: usize, name: &str, arguments: &str) -> ToolCallFragment {
        ToolCallFragment {
            index,
            name: name.into(),
            arguments: arguments.into(),
        }
    }

    /// 按给定大小切片喂入，模拟任意位置的流式切分。
    fn scan_in_chunks(text: &str, chunk: usize) -> ArgsScanner {
        let mut scanner = ArgsScanner::default();
        for piece in text.as_bytes().chunks(chunk) {
            // 只在字符边界切：fixture 都是 ASCII，除非特意测多字节。
            scanner.feed(std::str::from_utf8(piece).expect("fixture 是 ASCII"));
        }
        scanner
    }

    fn field_value<'a>(scanner: &'a ArgsScanner, key: &str) -> Option<&'a str> {
        scanner.field(key).map(|field| field.value.as_str())
    }

    #[test]
    fn a_whole_object_decodes_every_top_level_string_field() {
        let scanner = scan_in_chunks(r#"{"path":"src/main.rs","content":"fn main() {}"}"#, 3);
        assert_eq!(field_value(&scanner, "path"), Some("src/main.rs"));
        assert_eq!(field_value(&scanner, "content"), Some("fn main() {}"));
        assert!(scanner.field("path").is_some_and(|field| field.closed));
    }

    #[test]
    fn every_split_position_decodes_to_the_same_fields() {
        // 前缀性质：无论片段切在哪里，结果都与整段一次喂入相同。
        let text = r#"{"path":"a.txt","content":"line\n\t\"quoted\" \u00e9"}"#;
        let whole = scan_in_chunks(text, text.len());
        for size in 1..=text.len() {
            let split = scan_in_chunks(text, size);
            assert_eq!(split, whole, "按 {size} 字节切分");
        }
        assert_eq!(field_value(&whole, "content"), Some("line\n\t\"quoted\" é"));
    }

    #[test]
    fn escapes_are_resolved_including_a_unicode_escape_split_across_pieces() {
        let mut scanner = ArgsScanner::default();
        for piece in [r#"{"content":"a\u"#, "00e9", r#""}"#] {
            scanner.feed(piece);
        }
        assert_eq!(field_value(&scanner, "content"), Some("aé"));
    }

    #[test]
    fn a_surrogate_pair_split_between_its_halves_decodes_to_one_character() {
        // U+1F600 是 \ud83d\ude00，两半可以落在不同片段里。
        let mut scanner = ArgsScanner::default();
        scanner.feed(r#"{"content":"\ud83d"#);
        scanner.feed(r#"\ude00"}"#);
        assert_eq!(field_value(&scanner, "content"), Some("😀"));
    }

    #[test]
    fn a_lone_surrogate_and_a_bad_escape_become_the_replacement_character() {
        let lone = scan_in_chunks(r#"{"content":"\ud83d"}"#, 2);
        assert_eq!(field_value(&lone, "content"), Some("\u{fffd}"));

        // 不是十六进制位：标记一次，再把这个字符本身读掉。
        let bad = scan_in_chunks(r#"{"content":"\u00zz"}"#, 2);
        assert_eq!(field_value(&bad, "content"), Some("\u{fffd}zz"));
    }

    #[test]
    fn an_unknown_escape_keeps_its_character_instead_of_vanishing() {
        let scanner = scan_in_chunks(r#"{"content":"a\qb"}"#, 1);
        assert_eq!(field_value(&scanner, "content"), Some("aqb"));
    }

    #[test]
    fn nested_objects_are_skipped_even_when_their_strings_hold_brackets() {
        let scanner = scan_in_chunks(
            r#"{"meta":{"note":"a } bracket"},"content":"kept","list":[1,{"x":"]"}]}"#,
            2,
        );
        assert_eq!(field_value(&scanner, "content"), Some("kept"));
        assert_eq!(field_value(&scanner, "meta"), None);
        assert_eq!(field_value(&scanner, "list"), None);
    }

    #[test]
    fn a_repeated_key_reads_only_its_first_appearance() {
        let scanner = scan_in_chunks(r#"{"path":"first","path":"second"}"#, 4);
        assert_eq!(field_value(&scanner, "path"), Some("first"));
    }

    #[test]
    fn text_that_is_not_an_object_ends_the_scan() {
        for text in ["[1,2,3]", "\"a string\"", "not json"] {
            let scanner = scan_in_chunks(text, 2);
            assert!(scanner.field("content").is_none(), "{text}");
        }
    }

    #[test]
    fn numbers_and_booleans_are_skipped_but_do_not_stop_the_scan() {
        let scanner = scan_in_chunks(r#"{"n":12,"ok":true,"content":"after"}"#, 3);
        assert_eq!(field_value(&scanner, "content"), Some("after"));
    }

    #[test]
    fn content_is_a_growing_prefix_of_the_final_value() {
        let text = r#"{"content":"abcdefghij"}"#;
        let mut draft = ToolDraft::default();
        let mut previous = String::new();
        for size in 1..=text.len() {
            let mut scanner = ArgsScanner::default();
            scanner.feed(&text[..size]);
            let now = scanner
                .field("content")
                .map_or_else(String::new, |field| field.value.clone());
            assert!(now.starts_with(&previous), "长度 {size} 时回退了");
            previous = now;
            draft.args = scanner;
        }
        assert_eq!(draft.content(), "abcdefghij");
    }

    #[test]
    fn path_is_withheld_until_its_quote_closes_but_content_streams() {
        let mut draft = ToolDraft::default();
        draft.args.feed(r#"{"path":"/home/us"#);
        assert_eq!(draft.path(), None, "没写完的路径不能上标题栏");
        draft.args.feed(r#"er/x","content":"hi"#);
        assert_eq!(draft.path(), Some("/home/user/x"));
        assert_eq!(draft.content(), "hi");
        assert!(!draft.finished());
        draft.args.feed(r#""}"#);
        assert_eq!(draft.content(), "hi");
        assert!(draft.finished());
    }

    #[test]
    fn only_write_is_previewed_and_it_owns_the_write_display_name() {
        assert!(previewed_wire("write"));
        assert!(!previewed_wire("read"));
        assert!(previewed_display("Write"));
        assert!(!previewed_display("write"));
    }

    #[test]
    fn pushing_a_write_opens_a_preview_once_per_slot() {
        let mut drafts = ToolDrafts::default();
        assert!(drafts.push(&fragment(0, "write", r#"{"content":"a"}"#)));
        assert!(
            !drafts.push(&fragment(0, "", r#""b"}"#)),
            "同一槽位不再开启"
        );
        assert!(!drafts.push(&fragment(1, "read", "{}")));
        assert_eq!(drafts.previews().count(), 1);
        assert_eq!(drafts.revision(), 3);
        assert!(!drafts.is_empty());
    }

    #[test]
    fn sealing_finishes_every_draft_and_the_next_piece_starts_a_new_round() {
        let mut drafts = ToolDrafts::default();
        drafts.push(&fragment(0, "write", r#"{"content":"a"}"#));
        drafts.seal();
        let first = drafts.previews().next().expect("草稿还在").clone();
        assert!(first.finished(), "seal 之后即使引号没闭合也算完成");
        assert!(drafts.opens_preview(&fragment(0, "write", "")));
        drafts.push(&fragment(0, "write", ""));
        assert_eq!(drafts.previews().count(), 1);
    }

    #[test]
    fn adoption_pairs_previews_with_queued_cells_only_when_the_counts_agree() {
        let mut drafts = ToolDrafts::default();
        drafts.push(&fragment(0, "write", r#"{"content":"a"}"#));
        drafts.push(&fragment(1, "write", r#"{"content":"b"}"#));
        drafts.seal();
        drafts.adopt(["Write", "Write"]);
        assert_eq!(drafts.queued().count(), 2);
        assert_eq!(drafts.previews().count(), 0, "生成侧已被接管");
        assert!(drafts.queued().all(ToolDraft::finished));

        // 数量不一致：一份都不配，生成侧仍被清空。
        let mut mismatch = ToolDrafts::default();
        mismatch.push(&fragment(0, "write", r#"{"content":"a"}"#));
        mismatch.seal();
        mismatch.adopt(["Write", "Write"]);
        assert_eq!(mismatch.queued().count(), 0);
        assert_eq!(mismatch.previews().count(), 0);
    }

    #[test]
    fn resolving_a_queued_preview_gives_up_the_front_draft() {
        let mut drafts = ToolDrafts::default();
        drafts.push(&fragment(0, "write", r#"{"content":"a"}"#));
        drafts.push(&fragment(1, "write", r#"{"content":"b"}"#));
        drafts.seal();
        drafts.adopt(["Write", "Write"]);
        let revision = drafts.revision();

        drafts.resolve("Read");
        assert_eq!(drafts.queued().count(), 2, "非预览调用不动队列");
        assert_eq!(drafts.revision(), revision);

        drafts.resolve("Write");
        let remaining: Vec<&str> = drafts.queued().map(ToolDraft::content).collect();
        assert_eq!(remaining, ["b"], "队首被交出");
        assert!(drafts.revision() > revision);
    }

    #[test]
    fn clearing_drops_generating_and_queued_drafts_alike() {
        let mut drafts = ToolDrafts::default();
        drafts.push(&fragment(0, "write", r#"{"content":"a"}"#));
        drafts.seal();
        drafts.adopt(["Write"]);
        drafts.clear();
        assert!(drafts.is_empty());
        assert_eq!(drafts.revision(), 4);
        assert!(
            drafts.opens_preview(&fragment(0, "write", "")),
            "清空后下一片会重新开启预览"
        );
    }
}
