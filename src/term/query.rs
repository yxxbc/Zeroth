//! 启动时的那次读取：[`InlineViewport::init`] 在第一帧之前向终端问的话，
//! 以及把回答归类的纯扫描器。
//!
//! 不变量 1 只允许一个 stdin 读者，而循环的 `EventStream` 还不存在时，光标
//! 查询的读就是那个读者——所以任何别的终端提问都得搭这一次同步读取的
//! 顺风车。kitty 图形查询与 `XTVERSION` 跟光标查询写在同一次 write 里，排
//! 在它**前面**；终端按顺序作答，光标报告永远是最后一个答案，所以它一完成
//! 读取就停。不知道某个问题的终端什么也不说，这也是一种回答——而且不费
//! 等待，光标报告照样给这次读收尾。
//!
//! 这次读会收下光标报告之前到达的一切，其中也包括等待期间敲下的键——TUI
//! 起来之前用户先打好的 type-ahead。它们不是答案：[`ReplyScanner`] 逐字节
//! 原样留存，[`typed_events`] 再把它们变成 `EventStream` 会读到的按键事件，
//! 循环在第一次 `select!` 之前先重放。光标报告之后的内容这里一个字节都
//! 不读。
//!
//! [`InlineViewport::init`]: super::InlineViewport::init

use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Position;

use crate::images::GraphicsReply;

/// 光标位置报告请求（DSR 6），回答形如 `ESC [ row ; col R`。所有终端都认
/// 它，正因如此它当这次读取的哨兵——也正因如此它永远写在最后。
pub const CURSOR_QUERY: &str = "\x1b[6n";

/// kitty 图形协议自带的能力探测：一张 1×1 的 RGB 图，直接发送且只**查询**
/// （`a=q`），不存也不画。懂这个协议的终端回
/// `ESC _ G i=31 ; OK ESC \`，出错时把 `OK` 换成错误文本；不懂的终端会直接
/// 忽略这串 APC。
pub const KITTY_GRAPHICS_QUERY: &str = "\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\";

/// [`KITTY_GRAPHICS_QUERY`] 里点名的图片 id，回答会原样带回。
const KITTY_QUERY_ID: &[u8] = b"31";

/// `XTVERSION`，回答形如 `ESC P > | {name} ESC \`——终端自己的名字。正是它
/// 把*应答的*终端跟外层环境继承下来的那个区分开。
pub const VERSION_QUERY: &str = "\x1b[>q";

/// 把窗口标题压进终端的标题栈（`XTWINOPS` 22）。
///
/// 它把 [`KITTY_GRAPHICS_QUERY`] 夹在 [`POP_TITLE`] 中间：tmux 会把不认识
/// 的 APC 串当成窗格标题记下来。环境里点了多路复用时这个查询根本不会发，
/// 但会话可以把它藏起来（`docker exec` 不带 `-e TERM`、从
/// `default-terminal` 为 `xterm-256color` 的 tmux 里 `ssh` 出来），这一对
/// 命令负责把标题放回去。
pub const PUSH_TITLE: &str = "\x1b[22;0t";

/// 恢复 [`PUSH_TITLE`] 存下的标题（`XTWINOPS` 23）。
pub const POP_TITLE: &str = "\x1b[23;0t";

const ESC: u8 = 0x1b;
const BEL: u8 = 0x07;

/// 扫描器保留的最长转义序列。一个回答也就几十字节；更长的序列不是给我们的，
/// 到它的末尾直接丢掉，不攒着。
const SEQUENCE_MAX_BYTES: usize = 256;

/// 启动读取要写出去的字节：`graphics` 为真时先问图形（判定见
/// [`crate::images::graphics_query_wanted`]），光标查询永远压轴。
#[must_use]
pub fn startup_query(graphics: bool) -> String {
    if !graphics {
        return CURSOR_QUERY.to_string();
    }
    format!("{PUSH_TITLE}{KITTY_GRAPHICS_QUERY}{POP_TITLE}{VERSION_QUERY}{CURSOR_QUERY}")
}

/// 启动读取学到了什么。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupReplies {
    /// 光标当时在哪，0 起算——正是这次读取代的 crossterm `position()` 以前
    /// 返回的值。
    pub cursor: Position,
    /// 图形问题的回答；没问过就是空的。
    pub graphics: GraphicsReply,
    /// 等待期间敲下的字节，按终端送来的顺序——[`typed_events`] 负责把它们
    /// 变成按键。
    pub typed: Vec<u8>,
}

/// 扫描器此刻处在字节流的哪一段。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum State {
    /// 两个序列之间。
    #[default]
    Plain,
    /// 刚读完一个 ESC。
    Esc,
    /// `ESC [` 之中，直到终结字节。
    Csi,
    /// `ESC O` 之后：再来一个字节就完整了。
    Ss3,
    /// 控制串内部——APC `ESC _`、DCS `ESC P`、OSC `ESC ]`、PM `ESC ^`、
    /// SOS `ESC X`——直到串终止符。
    Text,
    /// 控制串里的一个 ESC：`\` 补完终止符，别的字节则把串截断。
    TextEsc,
}

/// 把启动读取的字节分成终端的回答与期间敲下的按键，一次一个字节——边界层
/// 本来也是一个字节一个字节地读，好在光标报告的最后一个字节处停下，把它
/// 之后的一切留给 `EventStream`。
#[derive(Debug, Default)]
pub struct ReplyScanner {
    state: State,
    /// 正在成形的序列，从它的 ESC 起算（控制串的终止符不计入）。
    sequence: Vec<u8>,
    /// `sequence` 是否已超出 [`SEQUENCE_MAX_BYTES`]——到末尾时丢弃。
    overflowed: bool,
    typed: Vec<u8>,
    graphics: GraphicsReply,
    cursor: Option<Position>,
}

impl ReplyScanner {
    /// 还没读到任何东西的扫描器。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 收下一个字节；光标报告完成时返回 `true`，读取就到此为止。
    pub fn push(&mut self, byte: u8) -> bool {
        if self.cursor.is_some() {
            return true;
        }
        self.step(byte);
        self.cursor.is_some()
    }

    /// 光标报告到了之后取走答案。
    #[must_use]
    pub fn into_replies(self) -> Option<StartupReplies> {
        Some(StartupReplies {
            cursor: self.cursor?,
            graphics: self.graphics,
            typed: self.typed,
        })
    }

    /// 按当前状态消化一个字节。
    fn step(&mut self, byte: u8) {
        match self.state {
            State::Plain => {
                if byte == ESC {
                    self.open();
                } else {
                    self.typed.push(byte);
                }
            }
            State::Esc => self.step_after_esc(byte),
            State::Csi => {
                if byte == ESC {
                    // 被下一个序列截断：碎片丢掉。
                    self.open();
                } else {
                    self.keep(byte);
                    if (0x40..=0x7e).contains(&byte) {
                        self.close_csi();
                    }
                }
            }
            State::Ss3 => {
                if byte == ESC {
                    self.open();
                } else {
                    self.keep(byte);
                    self.typed.extend_from_slice(&self.sequence);
                    self.reset();
                }
            }
            State::Text => match byte {
                ESC => self.state = State::TextEsc,
                // 只有 OSC 允许用 BEL 收尾。
                BEL if self.sequence.get(1) == Some(&b']') => self.close_string(),
                _ => self.keep(byte),
            },
            State::TextEsc => {
                if byte == b'\\' {
                    self.close_string();
                } else {
                    // 串被新序列截断（type-ahead 的 Alt+_ 开了个 APC，紧接着
                    // 被终端自己的回答打断）：丢掉它，把这个字节当作新序列的
                    // 第二个字节读——除非它又是 ESC，那就由它开启序列。动手
                    // 截断的那个 ESC 永远不算按键：作为 Esc 重放进空会话，
                    // 会把会话退掉。
                    self.open();
                    if byte != ESC {
                        self.step(byte);
                    }
                }
            }
        }
    }

    /// ESC 之后那一个字节决定序列的种类。
    fn step_after_esc(&mut self, byte: u8) {
        match byte {
            b'[' => self.enter(State::Csi, byte),
            b'O' => self.enter(State::Ss3, byte),
            b'_' | b'P' | b']' | b'^' | b'X' => self.enter(State::Text, byte),
            ESC => {
                // 前一个 ESC 是单按的键；这一个开启后面的东西。
                self.typed.push(ESC);
                self.open();
            }
            _ => {
                // Alt 加一个键。
                self.typed.extend_from_slice(&[ESC, byte]);
                self.reset();
            }
        }
    }

    /// 在 ESC 处开启一个序列。
    fn open(&mut self) {
        self.sequence.clear();
        self.sequence.push(ESC);
        self.overflowed = false;
        self.state = State::Esc;
    }

    /// 记下序列种类的那个字节，并切进对应状态。
    fn enter(&mut self, state: State, byte: u8) {
        self.sequence.push(byte);
        self.state = state;
    }

    /// 序列体中再收一个字节；超出上限就只记溢出。
    fn keep(&mut self, byte: u8) {
        if self.sequence.len() < SEQUENCE_MAX_BYTES {
            self.sequence.push(byte);
            return;
        }
        self.overflowed = true;
    }

    /// 回到两个序列之间的状态。
    fn reset(&mut self) {
        self.sequence.clear();
        self.overflowed = false;
        self.state = State::Plain;
    }

    /// 一个 CSI 序列结束：要么是光标报告，要么是 type-ahead 敲下的键（方向
    /// 键、功能键），留给重放。
    fn close_csi(&mut self) {
        if !self.overflowed {
            match cursor_report(&self.sequence) {
                Some(cursor) => self.cursor = Some(cursor),
                None => self.typed.extend_from_slice(&self.sequence),
            }
        }
        self.reset();
    }

    /// 一个控制串结束：kitty 的回答（APC）、终端的名字（DCS `>|`），或者
    /// 谁也没要的东西——都不是按键。
    fn close_string(&mut self) {
        if !self.overflowed {
            let body = self.sequence.get(2..).unwrap_or_default();
            match self.sequence.get(1) {
                Some(b'_') => {
                    if let Some(ok) = kitty_answer(body) {
                        self.graphics.kitty = Some(ok);
                    }
                }
                Some(b'P') => {
                    if let Some(name) = body.strip_prefix(b">|") {
                        let name = String::from_utf8_lossy(name).trim().to_string();
                        self.graphics.version.get_or_insert(name);
                    }
                }
                _ => {}
            }
        }
        self.reset();
    }
}

/// 把 `ESC [ row ; col R` 解成 0 起算的位置（crossterm 的约定）。
fn cursor_report(sequence: &[u8]) -> Option<Position> {
    let params = sequence.strip_prefix(b"\x1b[")?.strip_suffix(b"R")?;
    let text = std::str::from_utf8(params).ok()?;
    let (row, col) = text.split_once(';')?;
    let number = |field: &str| -> Option<u16> {
        let all_digits = !field.is_empty() && field.bytes().all(|b| b.is_ascii_digit());
        if !all_digits {
            return None;
        }
        field.parse().ok()
    };
    // 线上是 1 起算的，减一得到屏幕坐标；0 也照收，用饱和减法兜住。
    let x = number(col)?.saturating_sub(1);
    let y = number(row)?.saturating_sub(1);
    Some(Position::new(x, y))
}

/// APC 体（`G{keys};{message}`）里的 kitty 回答：`OK` 是 `Some(true)`，出错
/// 是 `Some(false)`——不是冲着 [`KITTY_GRAPHICS_QUERY`] 那张图来的，就是
/// `None`。
fn kitty_answer(body: &[u8]) -> Option<bool> {
    let rest = body.strip_prefix(b"G")?;
    let split = rest.iter().position(|&b| b == b';')?;
    let (keys, message) = rest.split_at(split);
    let message = &message[1..];
    let answers_ours = keys
        .split(|&b| b == b',')
        .any(|pair| pair.strip_prefix(b"i=") == Some(KITTY_QUERY_ID));
    answers_ours.then_some(message == b"OK")
}

/// `bytes`——启动读取收下的 type-ahead——代表哪些按键，按 crossterm 旧式
/// 解析器的读法：文本键与控制键、Esc、Alt 加一个键。转义**序列**（方向键、
/// 功能键）整个丢掉，而不是当成零散字符重放：重放它意味着为“TUI 起来之前
/// 没人会敲的键”再写一份 crossterm 的 CSI 解析器。kitty 键盘协议要等读取
/// 之后才推上去，所以这里要读的只有旧式编码。
#[must_use]
pub fn typed_events(bytes: &[u8]) -> Vec<Event> {
    let mut events = Vec::new();
    let mut rest = bytes;
    while let Some(&lead) = rest.first() {
        let (event, used) = if lead == ESC {
            escape_event(rest)
        } else {
            let (key, used) = plain_key(rest);
            (key.map(Event::Key), used)
        };
        events.extend(event);
        rest = &rest[used..];
    }
    events
}

/// 从以 ESC 开头的 `rest` 读出第一个事件，以及它占了多少字节。序列一律
/// 丢弃，只留下 `None` 与长度。
fn escape_event(rest: &[u8]) -> (Option<Event>, usize) {
    let esc = || Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    match rest.get(1) {
        // 孤零零的 Esc。
        None => (Some(esc()), 1),
        Some(&ESC) => (Some(esc()), 2),
        Some(b'[') => {
            // 整个 CSI 序列跳过：找到终结字节（含）为止，找不到就到头。
            let body = &rest[2..];
            let end = body
                .iter()
                .position(|b| (0x40..=0x7e).contains(b))
                .map_or(body.len(), |end| end + 1);
            (None, 2 + end)
        }
        Some(b'O') => (None, rest.len().min(3)),
        Some(_) => {
            let (key, used) = plain_key(&rest[1..]);
            let alt = key.map(|mut key| {
                key.modifiers |= KeyModifiers::ALT;
                Event::Key(key)
            });
            (alt, 1 + used)
        }
    }
}

/// `bytes`（不以 ESC 开头）开头的那个键，以及它占用的字节数——crossterm
/// 旧式映射。
fn plain_key(bytes: &[u8]) -> (Option<KeyEvent>, usize) {
    let plain = |code| Some(KeyEvent::new(code, KeyModifiers::NONE));
    let ctrl = |c: u8| {
        Some(KeyEvent::new(
            KeyCode::Char(char::from(c)),
            KeyModifiers::CONTROL,
        ))
    };
    match bytes[0] {
        b'\r' => (plain(KeyCode::Enter), 1),
        // 原始模式开着，所以单独的换行符就是 Ctrl+J，跟 crossterm 读法一致。
        b'\n' => (ctrl(b'j'), 1),
        b'\t' => (plain(KeyCode::Tab), 1),
        0x7f => (plain(KeyCode::Backspace), 1),
        0 => (ctrl(b' '), 1),
        c @ 0x01..=0x1a => (ctrl(c - 0x01 + b'a'), 1),
        c @ 0x1c..=0x1f => (ctrl(c - 0x1c + b'4'), 1),
        lead => text_key(bytes, lead),
    }
}

/// 文本键：`lead` 是首字节，按 UTF-8 前导字节定长度，截出来再取第一个字符。
/// 长度对不上、或不是合法 UTF-8，就当作一个无法识别的字节跳过。
fn text_key(bytes: &[u8], lead: u8) -> (Option<KeyEvent>, usize) {
    let len = match lead {
        0x20..=0x7f => 1,
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return (None, 1),
    };
    let ch = bytes
        .get(..len)
        .and_then(|text| std::str::from_utf8(text).ok())
        .and_then(|text| text.chars().next());
    let Some(ch) = ch else {
        return (None, 1);
    };
    // crossterm 给大写字母标上 Shift。
    let modifiers = if ch.is_uppercase() {
        KeyModifiers::SHIFT
    } else {
        KeyModifiers::NONE
    };
    (Some(KeyEvent::new(KeyCode::Char(ch), modifiers)), len)
}

#[cfg(test)]
mod tests {
    use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    use ratatui::layout::Position;

    use super::*;

    /// 把 `bytes` 一个字节一个字节喂给扫描器，照边界层的读法，并在边界层
    /// 停下的地方停下——完成光标报告的那个字节——返回答案和没读到的余量。
    fn feed(bytes: &[u8]) -> (Option<StartupReplies>, &[u8]) {
        let mut scanner = ReplyScanner::new();
        for (at, &byte) in bytes.iter().enumerate() {
            if scanner.push(byte) {
                return (scanner.into_replies(), &bytes[at + 1..]);
            }
        }
        (scanner.into_replies(), &[])
    }

    /// 喂完且必须恰好读到光标报告为止。
    fn replies_of(bytes: &[u8]) -> StartupReplies {
        let (replies, rest) = feed(bytes);
        assert!(rest.is_empty(), "read past the cursor report: {rest:?}");
        replies.expect("a cursor report ends the read")
    }

    fn press(code: KeyCode, modifiers: KeyModifiers) -> Event {
        Event::Key(KeyEvent::new(code, modifiers))
    }

    fn plain_char(c: char) -> Event {
        press(KeyCode::Char(c), KeyModifiers::NONE)
    }

    fn ctrl(c: char) -> Event {
        press(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    // ===== 查询本身 =====

    #[test]
    fn the_cursor_query_closes_every_question_so_its_answer_ends_the_read() {
        assert_eq!(startup_query(false), CURSOR_QUERY);
        // kitty 查询被夹在压栈与出栈的标题之间：tmux 会把不认识的 APC 当成
        // 窗格标题，而一个把 tmux 从环境里藏起来的会话，否则会一直顶着
        // `Gi=31,s=1,…` 当标题。
        let everything =
            format!("{PUSH_TITLE}{KITTY_GRAPHICS_QUERY}{POP_TITLE}{VERSION_QUERY}{CURSOR_QUERY}");
        assert_eq!(startup_query(true), everything);
    }

    // ===== 回答 =====

    #[test]
    fn a_bare_cursor_report_is_the_whole_answer() {
        let replies = replies_of(b"\x1b[12;5R");
        assert_eq!(replies.cursor, Position::new(4, 11), "1-based on the wire");
        assert_eq!(replies.graphics, GraphicsReply::default());
        assert!(replies.typed.is_empty());
    }

    #[test]
    fn a_kitty_terminal_answers_ok_and_names_itself_before_the_cursor() {
        // herdr 0.9.3 对 `startup_query(true)` 的逐字节回答，录自真实窗格：
        // 它的模拟器是 libghostty，答案顺序与提问顺序一致。
        let replies = replies_of(b"\x1b_Gi=31;OK\x1b\\\x1bP>|libghostty\x1b\\\x1b[2;1R");
        assert_eq!(replies.graphics.kitty, Some(true));
        assert_eq!(replies.graphics.version.as_deref(), Some("libghostty"));
        assert_eq!(replies.cursor, Position::new(0, 1));
        assert!(replies.typed.is_empty());
    }

    #[test]
    fn a_kitty_error_answer_is_a_no() {
        let replies = replies_of(b"\x1b_Gi=31;ENOTSUPPORTED:unsupported format\x1b\\\x1b[1;1R");
        assert_eq!(replies.graphics.kitty, Some(false));
    }

    #[test]
    fn an_answer_about_another_image_is_not_ours() {
        let replies = replies_of(b"\x1b_Gi=7;OK\x1b\\\x1b[1;1R");
        assert_eq!(replies.graphics.kitty, None);
    }

    #[test]
    fn keys_typed_around_the_answers_are_kept_and_never_read_as_one() {
        // type-ahead：终端作答之前打了 `hi` 和一支方向键，两个答案之间又敲
        // 了个 `x`。方向键同样是 CSI 序列，绝不能当成光标报告。
        let replies = replies_of(b"hi\x1b[A\x1b_Gi=31;OK\x1b\\x\x1b[2;3R");
        assert_eq!(replies.typed, b"hi\x1b[Ax");
        assert_eq!(replies.graphics.kitty, Some(true));
        assert_eq!(replies.cursor, Position::new(2, 1));
    }

    #[test]
    fn the_read_stops_at_the_cursor_report_and_leaves_what_follows_unread() {
        // 回答之后用户敲的东西属于循环的 EventStream，由 crossterm 的完整
        // 解析器去读。
        let (replies, rest) = feed(b"\x1b[5;5Rabc");
        assert_eq!(rest, b"abc");
        assert!(replies.expect("answered").typed.is_empty());
    }

    #[test]
    fn nothing_is_an_answer_until_the_cursor_report_completes() {
        let mut scanner = ReplyScanner::new();
        for &byte in b"\x1b_Gi=31;OK\x1b\\\x1b[7;7" {
            assert!(!scanner.push(byte), "{:?}", char::from(byte));
        }
        assert!(scanner.push(b'R'));
    }

    #[test]
    fn a_typed_escape_that_opens_a_string_cannot_swallow_the_answer() {
        // type-ahead 的 Alt+_ 就是 `ESC _`——一个 APC 串的开头。终端自己的
        // 回答以 ESC 起始，正好把它结束掉，后面的答案照样读得到。
        let replies = replies_of(b"\x1b_z\x1b_Gi=31;OK\x1b\\\x1b[1;2R");
        assert_eq!(replies.graphics.kitty, Some(true));
        assert_eq!(replies.cursor, Position::new(1, 0));
    }

    #[test]
    fn the_escape_that_cuts_a_string_short_is_never_replayed_as_a_key() {
        // 控制串里 ESC 是半个终止符，所以那个最终把串截断的 ESC 不是用户按的
        // 键——而重放进空会话的 Esc 会把会话退掉。
        let replies = replies_of(b"\x1b_x\x1b\x1b[1;1R");
        assert!(replies.typed.is_empty(), "{:?}", replies.typed);
        assert_eq!(replies.cursor, Position::new(0, 0));
    }

    #[test]
    fn a_sequence_cut_short_by_the_next_one_is_dropped() {
        // 没有终结字节的 CSI 碎片被光标报告本身打断，报告照读。
        let replies = replies_of(b"\x1b[1;\x1b[3;4R");
        assert_eq!(replies.cursor, Position::new(3, 2));
        assert!(replies.typed.is_empty());
    }

    #[test]
    fn a_string_too_long_to_be_an_answer_is_dropped_not_hoarded() {
        let mut bytes = b"\x1bP>|".to_vec();
        bytes.extend(std::iter::repeat_n(b'x', 4 * SEQUENCE_MAX_BYTES));
        bytes.extend_from_slice(b"\x1b\\\x1b[1;1R");
        let replies = replies_of(&bytes);
        assert_eq!(replies.graphics.version, None);
        assert!(replies.typed.is_empty());
    }

    #[test]
    fn an_unasked_for_string_is_skipped_not_typed() {
        // 一个没人问的 OSC 回答（这里用 OSC 允许的 BEL 收尾）是终端在说话，
        // 不是用户在打字。
        let replies = replies_of(b"\x1b]11;rgb:0000/0000/0000\x07\x1b[1;1R");
        assert!(replies.typed.is_empty());
    }

    #[test]
    fn escape_keys_typed_ahead_are_kept_whole() {
        // 单独的 Esc、Alt+x，还有 SS3 方向键。
        let replies = replies_of(b"\x1b\x1bx\x1bOA\x1b[1;1R");
        assert_eq!(replies.typed, b"\x1b\x1bx\x1bOA");
    }

    // ===== 重放这些按键 =====

    #[test]
    fn typed_text_replays_as_the_keys_the_event_stream_would_have_read() {
        let accented = vec![plain_char('h'), plain_char('é')];
        assert_eq!(typed_events("hé".as_bytes()), accented);
        // crossterm 会给大写字母标 Shift。
        let shifted = vec![press(KeyCode::Char('A'), KeyModifiers::SHIFT)];
        assert_eq!(typed_events(b"A"), shifted);
    }

    #[test]
    fn typed_controls_map_the_way_crossterms_legacy_parser_maps_them() {
        let expected = vec![
            press(KeyCode::Enter, KeyModifiers::NONE),
            // 原始模式开着，所以单独的换行符是 Ctrl+J——输入框拿它换行。
            ctrl('j'),
            press(KeyCode::Tab, KeyModifiers::NONE),
            press(KeyCode::Backspace, KeyModifiers::NONE),
            ctrl('c'),
            ctrl('h'),
            ctrl(' '),
            ctrl('4'),
        ];
        assert_eq!(typed_events(b"\r\n\t\x7f\x03\x08\x00\x1c"), expected);
    }

    #[test]
    fn typed_escapes_replay_as_esc_and_alt_while_sequences_are_dropped() {
        let esc = press(KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(typed_events(b"\x1b"), vec![esc]);
        let alt_x = press(KeyCode::Char('x'), KeyModifiers::ALT);
        assert_eq!(typed_events(b"\x1bx"), vec![alt_x]);
        assert_eq!(
            typed_events(b"\x1b\x1b"),
            vec![press(KeyCode::Esc, KeyModifiers::NONE)]
        );
        // 一支方向键、一支带修饰的方向键、一支 SS3 方向键：整个丢掉，绝不
        // 重放成零散字符。
        assert_eq!(
            typed_events(b"a\x1b[A\x1b[1;5C\x1bOAb"),
            vec![plain_char('a'), plain_char('b')]
        );
    }

    #[test]
    fn a_byte_that_is_not_text_is_skipped() {
        assert_eq!(typed_events(&[0xff, b'a']), vec![plain_char('a')]);
    }
}
