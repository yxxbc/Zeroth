//! 把终端的输出当作**一块屏幕**来看（`docs/tools/interactive-shell.md`）。
//!
//! [`Screen`] 就是按伪终端尺寸创建、没有回滚缓冲的 `vt100` 模拟器（每会话约
//! 150 KB）。全屏程序经由它呈现（程序在备用屏上时模型拿到它的各行，↓ 管理器
//! 总是拿到），输入所依赖的终端状态也存在这里：方向键按哪种光标键模式编码，
//! 光标停在哪儿——一次调用据此分辨“提示符在等回答”和“程序正处在两行输出之间”。
//!
//! 它还**替终端回答查询**。真正的终端会回应光标位置报告（`ESC [ 6 n`）、设备
//! 属性（`ESC [ c`）、颜色查询等；`vim`、`prompt_toolkit` 这类 REPL 会发问，有
//! 的会等很久，等一个管道永远不发的答复。[`Screen::feed`] 把答复按顺序交回，
//! 由会话写给程序——每条在查询到达的那一刻算好，所以光标报告说的是*当时*的
//! 光标。
//!
//! `vt100` 没有实现、而全屏程序又离不开的部分，在它**之前**处理
//! （`Rewriter`）：没有 UTF-8 locale 时画框用的 DEC 线绘制字符集
//! （[`crate::pty::charset`]）；REP（`CSI n b`）——ncurses 用它对任意一串相同
//! 字符做重复，少了它，缩进和列间空白会消失、整行向左滑；插入模式（`CSI 4 h`）；
//! 关闭自动换行（`CSI ? 7 l`）——行到右边界就停，不折到下一行；程序设置的制表
//! 位以及按它们移动的制表（CBT、CHT）；光标移动的别名（HVP、HPA、HPR、VPR、
//! IND、NEL、SCOSC）；以及 screen/tmux 的窗口标题（`ESC k`），那不是文本。
//! 与 tmux 的差分校验（`scripts/pty_oracle.sh`、`docs/tools/interactive-shell.md`）
//! 就是这张清单的来源。

use std::collections::BTreeSet;

use unicode_width::UnicodeWidthChar as _;

use crate::pty::charset::Charsets;

/// 一块屏幕的默认列数。
pub const COLUMNS: u16 = 120;

/// 一块屏幕的默认行数。
pub const ROWS: u16 = 40;

/// 光标线在光标之后多带几列，[`Screen::holds_at_cursor`] 用。
const HELD_SLACK: usize = 2;

/// 光标线里标出光标位置的记号。
pub const CURSOR_MARK: char = '\u{2038}';

/// 光标线向左最多引多少字。
pub const CURSOR_BEFORE: usize = 40;

/// 光标线向右最多引多少字。
pub const CURSOR_AFTER: usize = 20;

/// 一行里至少要有多少段不同的高亮，才当“图例”看而不是“选中项”。
const LEGEND_RUNS: usize = 3;

/// 一次快照最多列几段高亮。
pub const MAX_HIGHLIGHTS: usize = 8;

/// 两段高亮之间隔几个空格仍算同一段。
const HIGHLIGHT_GAP: u16 = 3;

/// 一段高亮最多用多少个字符命名。
const HIGHLIGHT_MAX_CHARS: usize = 80;

/// 一次抓取：光标、各行文字、备用屏标记、高亮和光标线。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    /// 各行文字，去掉了右侧空白和末尾的空行。
    pub rows: Vec<String>,
    /// 光标位置，从 1 开始：`(行, 列)`。
    pub cursor: (u16, u16),
    /// 屏幕尺寸：`(行, 列)`。
    pub size: (u16, u16),
    /// 当前是否在备用屏上。
    pub alternate: bool,
    /// 高亮：`(行, 文字)`，行号从 1 开始。
    pub highlights: Vec<(u16, String)>,
    /// 光标所在行的文字，光标处用 [`CURSOR_MARK`] 标出。
    pub cursor_text: Option<String>,
    /// 光标是否被隐藏。
    pub cursor_hidden: bool,
}

/// 终端输出经过 `vt100` 之后的样子。
pub struct Screen {
    emulator: vt100::Parser<Replies>,
    rewriter: Rewriter,
}

impl std::fmt::Debug for Screen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Screen").finish_non_exhaustive()
    }
}

impl Default for Screen {
    fn default() -> Self {
        Self::new(ROWS, COLUMNS)
    }
}

impl Screen {
    /// 一块 `rows` × `columns` 的空屏幕。
    #[must_use]
    pub fn new(rows: u16, columns: u16) -> Self {
        Self {
            emulator: vt100::Parser::new_with_callbacks(rows, columns, 0, Replies::default()),
            rewriter: Rewriter::new(usize::from(rows) * usize::from(columns)),
        }
    }

    /// 把一段输出折进来；返回终端对该段里查询的答复，按到达顺序排列。
    ///
    /// 一段可能以任何位置切开：字符、转义序列或查询的中间。
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.rewriter.rewrite(bytes, &mut self.emulator);
        std::mem::take(&mut self.emulator.callbacks_mut().pending)
    }

    /// 屏幕的当前内容。
    #[must_use]
    pub fn snapshot(&self) -> Snapshot {
        let screen = self.emulator.screen();
        let (rows, columns) = screen.size();
        let (row, column) = screen.cursor_position();
        Snapshot {
            rows: drawn_rows(screen),
            // 写到最后一列之后，光标在屏幕外“等着换行”；人会说它就在那一列。
            cursor: (row + 1, column.min(columns.saturating_sub(1)) + 1),
            size: (rows, columns),
            alternate: screen.alternate_screen(),
            highlights: highlights(screen),
            cursor_text: self.cursor_text(),
            cursor_hidden: screen.hide_cursor(),
        }
    }

    /// 光标所在的行，光标处换成 [`CURSOR_MARK`]。
    ///
    /// 向左引 [`CURSOR_BEFORE`] 字、向右引 [`CURSOR_AFTER`] 字；截断的一端
    /// 补 `…`。光标隐藏时没有可引的东西。
    fn cursor_text(&self) -> Option<String> {
        let screen = self.emulator.screen();
        if screen.hide_cursor() {
            return None;
        }
        let (row, col) = screen.cursor_position();
        let (left, right) = row_around_cursor(screen, row, col);
        // 光标之后没字，之前也只有空白：这一行什么也没说。
        if right.is_empty() && left.iter().all(|c| c.is_whitespace()) {
            return None;
        }
        let (head, head_cut) = keep_tail(&left, CURSOR_BEFORE);
        let (tail, tail_cut) = keep_head(&right, CURSOR_AFTER);
        let head: String = head.iter().collect();
        let tail: String = tail.iter().collect();
        let mut text = String::with_capacity(head.len() + tail.len() + 4);
        if head_cut {
            text.push('…');
        }
        text.push_str(head.trim_start());
        text.push(CURSOR_MARK);
        text.push_str(tail.trim_end());
        if tail_cut {
            text.push('…');
        }
        Some(text)
    }

    /// 光标所在那一行的文字，去掉了右空白和行内的光标记号。
    #[must_use]
    pub fn cursor_line(&self) -> String {
        let screen = self.emulator.screen();
        let (row, _) = screen.cursor_position();
        let columns = screen.size().1;
        screen
            .rows(0, columns)
            .nth(usize::from(row))
            .unwrap_or_default()
            .trim_end()
            .to_string()
    }

    /// 光标是否正停在一串 `typed` 的末尾（或末尾之后的一两列），即这串字
    /// 已经留在输入行上、程序还没动它。
    #[must_use]
    pub fn holds_at_cursor(&self, typed: &str) -> bool {
        use unicode_width::UnicodeWidthStr as _;

        if typed.is_empty() {
            return false;
        }
        let line = self.cursor_line();
        if !line.ends_with(typed) {
            return false;
        }
        let (_, col) = self.emulator.screen().cursor_position();
        let end = line.width();
        usize::from(col) >= end && usize::from(col) <= end + HELD_SLACK
    }

    /// 当前是否在备用屏上。
    #[must_use]
    pub fn alternate(&self) -> bool {
        self.emulator.screen().alternate_screen()
    }

    /// 方向键按应用光标键模式编码（DECCKM）还是按普通模式。
    #[must_use]
    pub fn application_cursor(&self) -> bool {
        self.emulator.screen().application_cursor()
    }

    /// 终端现在的模式，供 `keys` 编码按键。
    #[must_use]
    pub fn modes(&self) -> crate::pty::keys::Modes {
        let screen = self.emulator.screen();
        crate::pty::keys::Modes {
            app_cursor: screen.application_cursor(),
            bracketed_paste: screen.bracketed_paste(),
            full_screen: screen.alternate_screen(),
            ..crate::pty::keys::Modes::default()
        }
    }

    /// 备用屏上是否还什么都没画：程序切进来、清屏、又只填了空白。
    #[must_use]
    pub fn undrawn(&self) -> bool {
        let screen = self.emulator.screen();
        screen.alternate_screen() && drawn_rows(screen).is_empty()
    }

    /// 光标是否停在行中，即前面已经写了东西。
    #[must_use]
    pub fn cursor_mid_line(&self) -> bool {
        self.emulator.screen().cursor_position().1 > 0
    }

    /// 光标是否被程序藏了起来。
    #[must_use]
    pub fn cursor_hidden(&self) -> bool {
        self.emulator.screen().hide_cursor()
    }
}

/// 屏幕的各行，去掉右侧空白和末尾的空行。
fn drawn_rows(screen: &vt100::Screen) -> Vec<String> {
    let (_, columns) = screen.size();
    let mut rows: Vec<String> = screen
        .rows(0, columns)
        .map(|row| row.trim_end().to_string())
        .collect();
    while rows.last().is_some_and(String::is_empty) {
        rows.pop();
    }
    rows
}

/// 光标左右两侧的字符，右侧已去掉末尾空白。
fn row_around_cursor(screen: &vt100::Screen, row: u16, col: u16) -> (Vec<char>, Vec<char>) {
    let (_, columns) = screen.size();
    let mut left = Vec::new();
    let mut right = Vec::new();
    for at in 0..columns {
        let Some(cell) = screen.cell(row, at) else {
            continue;
        };
        // 宽字符占两列，只在第一列取一次。
        if cell.is_wide_continuation() {
            continue;
        }
        let side = if at < col { &mut left } else { &mut right };
        match cell.contents() {
            "" => side.push(' '),
            text => side.extend(text.chars()),
        }
    }
    while right.last() == Some(&' ') {
        right.pop();
    }
    (left, right)
}

/// 靠近光标（右侧）的 `limit` 个字符；是否截断。
fn keep_tail(chars: &[char], limit: usize) -> (&[char], bool) {
    let cut = chars.len() > limit;
    (&chars[chars.len().saturating_sub(limit)..], cut)
}

/// 远离光标（左侧）的 `limit` 个字符；是否截断。
fn keep_head(chars: &[char], limit: usize) -> (&[char], bool) {
    let cut = chars.len() > limit;
    (&chars[..chars.len().min(limit)], cut)
}

/// 一个格子的“底色”：终端自己的背景、反显出来的前景，或一个具体的颜色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tone {
    /// 终端自己的背景。
    Terminal,
    /// 终端自己的前景，被当成背景显示（反显）。
    Inverse,
    /// 一个具体的颜色。
    Paint(vt100::Color),
}

impl Tone {
    /// 第 `row` 行第 `col` 列格子的底色；屏幕外算终端背景。
    fn at(screen: &vt100::Screen, row: u16, col: u16) -> Self {
        let Some(cell) = screen.cell(row, col) else {
            return Self::Terminal;
        };
        let (colour, fallback) = if cell.inverse() {
            (cell.fgcolor(), Self::Inverse)
        } else {
            (cell.bgcolor(), Self::Terminal)
        };
        match colour {
            vt100::Color::Default => fallback,
            colour => Self::Paint(colour),
        }
    }
}

/// 屏幕上的高亮：`(行, 文字)`，行号从 1 开始。
///
/// 一段高亮是同一行里底色相同、且与上下两行都不同的一串格子。这样的段在
/// 一行里太密（nano 的快捷键行、htop 的功能键栏）就不算高亮，而是图例。
fn highlights(screen: &vt100::Screen) -> Vec<(u16, String)> {
    let (rows, _) = screen.size();
    if rows < 2 {
        return Vec::new();
    }
    let mut found = Vec::new();
    for row in 0..rows {
        let names: Vec<String> = standing_out(screen, row)
            .into_iter()
            .map(|(start, end)| band_text(screen, row, start, end))
            .filter(|text| text.chars().any(char::is_alphanumeric))
            .collect();
        if names.len() > LEGEND_RUNS {
            continue;
        }
        for name in names {
            found.push((row + 1, name));
            if found.len() > MAX_HIGHLIGHTS {
                return found;
            }
        }
    }
    found
}

/// 第 `row` 行里与上下两行都不同、且底色不是终端背景的色带。
fn standing_out(screen: &vt100::Screen, row: u16) -> Vec<(u16, u16)> {
    let (rows, columns) = screen.size();
    let above = row.checked_sub(1);
    let below = (row + 1 < rows).then_some(row + 1);
    let mut bands: Vec<(u16, u16)> = Vec::new();
    let mut col = 0;
    while col < columns {
        let tone = Tone::at(screen, row, col);
        let start = col;
        while col < columns && Tone::at(screen, row, col) == tone {
            col += 1;
        }
        if tone == Tone::Terminal {
            continue;
        }
        if !differs(screen, above, (start, col), tone)
            || !differs(screen, below, (start, col), tone)
        {
            continue;
        }
        match bands.last_mut() {
            // 紧挨着：同一段。
            Some((_, end)) if *end == start => *end = col,
            // 只隔几个空格：也是同一段。
            Some((_, end))
                if start - *end <= HIGHLIGHT_GAP && gap_is_blank(screen, row, *end, start) =>
            {
                *end = col;
            }
            _ => bands.push((start, col)),
        }
    }
    bands
}

/// 色带 `band` 与 `other` 行是否整体不同：多数格子底色不一样。
fn differs(screen: &vt100::Screen, other: Option<u16>, band: (u16, u16), tone: Tone) -> bool {
    let Some(other) = other else {
        // 屏幕外：没有可比的。
        return true;
    };
    let (start, end) = band;
    let unlike = (start..end)
        .filter(|&col| Tone::at(screen, other, col) != tone)
        .count();
    unlike * 2 > usize::from(end - start)
}

/// `row` 行 `start..end` 是否全是空白格子。
fn gap_is_blank(screen: &vt100::Screen, row: u16, start: u16, end: u16) -> bool {
    (start..end).all(|col| {
        screen
            .cell(row, col)
            .is_none_or(|cell| cell.contents().trim().is_empty())
    })
}

/// 色带的文字：宽字符只取一次，空格保留，两侧去空白，过长截断。
fn band_text(screen: &vt100::Screen, row: u16, start: u16, end: u16) -> String {
    let mut text = String::new();
    for col in start..end {
        match screen.cell(row, col) {
            Some(cell) if cell.is_wide_continuation() => {}
            Some(cell) if cell.has_contents() => text.push_str(cell.contents()),
            _ => text.push(' '),
        }
    }
    let text = text.trim();
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(HIGHLIGHT_MAX_CHARS).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

/// 在 `vt100` 之前把终端输出改写成它看得懂的字节。
struct Rewriter {
    parser: vte::Parser,
    state: Reading,
    /// 自上一个完成的字符或序列以来读到的字节。
    pending: Vec<u8>,
    /// 一次 REP 最多重复多少字符：一屏。
    max_repeat: usize,
}

impl Rewriter {
    fn new(max_repeat: usize) -> Self {
        Self {
            parser: vte::Parser::new(),
            state: Reading {
                ground: true,
                ..Reading::default()
            },
            pending: Vec::new(),
            max_repeat,
        }
    }

    /// 读入 `bytes`，把改写结果交给 `emulator`。
    fn rewrite(&mut self, bytes: &[u8], emulator: &mut vt100::Parser<Replies>) {
        let mut sink = Emitter {
            bytes: Vec::with_capacity(bytes.len()),
            emulator,
        };
        let mut at = 0;
        while at < bytes.len() {
            at = if self.state.title {
                self.drop_title(bytes, at)
            } else if let Some(next) = self.copy_run(bytes, at, &mut sink) {
                next
            } else {
                self.read_one(bytes, at, &mut sink)
            };
        }
        sink.send();
    }

    /// 窗口标题的正文一直到 BEL 或 ESC 为止；ESC 留给下一个序列。
    fn drop_title(&mut self, bytes: &[u8], at: usize) -> usize {
        let Some(end) = bytes[at..].iter().position(|&b| b == 0x07 || b == 0x1b) else {
            return bytes.len();
        };
        self.state.title = false;
        at + end + usize::from(bytes[at + end] == 0x07)
    }

    /// 地面状态下一段可打印 ASCII 原样抄过去——REP、插入模式、自动换行和
    /// 字符集都不在场时，改写没有必要。
    fn copy_run(&mut self, bytes: &[u8], at: usize, sink: &mut Emitter<'_>) -> Option<usize> {
        let modes = &self.state.modes;
        if !self.state.ground
            || modes.insert
            || modes.autowrap_off
            || self.state.charsets.translates()
        {
            return None;
        }
        let run = bytes[at..]
            .iter()
            .take_while(|&&b| (0x20..0x7f).contains(&b))
            .count();
        if run == 0 {
            return None;
        }
        sink.bytes.extend_from_slice(&bytes[at..at + run]);
        self.state.last = Some(char::from(bytes[at + run - 1]));
        Some(at + run)
    }

    /// 读一个字节，交给状态机；一个字符或序列到此完成时把它送下去。
    fn read_one(&mut self, bytes: &[u8], at: usize, sink: &mut Emitter<'_>) -> usize {
        let byte = bytes[at];
        self.pending.push(byte);
        self.parser
            .advance(&mut self.state, std::slice::from_ref(&byte));
        if byte == 0x1b {
            self.state.ground = false;
        }
        let completion = self.completed();
        self.deliver(completion, sink);
        self.state.actions.clear();
        at + 1
    }

    /// 这一字节让什么完成了。
    fn completed(&mut self) -> Completion {
        match self.state.actions.as_slice() {
            [] => {
                // 序列还没完；ESC 之后的地面状态到此为止。
                self.state.ground = false;
                Completion::Waiting
            }
            // 一个字符：只有读到的字节恰好就是它的 UTF-8 时才原样写回。
            &[Action::Printed(c)] if encodes(c, &self.pending) => {
                Completion::Done(Outcome::Printed(c))
            }
            &[Action::Repeated(n)] => Completion::Done(Outcome::Repeated(n)),
            &[Action::Renamed] => Completion::Done(Outcome::Renamed),
            // 制表与制表位只在序列之外算数。
            &[Action::Step(stops)] if self.state.ground => Completion::Done(Outcome::Step(stops)),
            &[Action::Mark(set)] if self.state.ground => Completion::Done(Outcome::Mark(set)),
            // 序列完了，但没有什么要改写：原样放行。
            _ => Completion::Raw,
        }
    }

    /// 把一个完成的字符或序列写进 `sink`，或把它的原始字节放行。
    fn deliver(&mut self, completion: Completion, sink: &mut Emitter<'_>) {
        let done = match completion {
            Completion::Waiting => return,
            Completion::Raw => None,
            Completion::Done(outcome) => Some(outcome),
        };
        match done {
            Some(Outcome::Renamed) => {
                // 别名整个取代原序列。
                self.pending.clear();
                sink.bytes.append(&mut self.state.rename);
            }
            Some(Outcome::Step(stops)) => {
                self.pending.clear();
                let (column, columns) = sink.position();
                let target = tab_target(column, columns, stops, &self.state.modes.tabs);
                sink.column(target);
            }
            Some(Outcome::Mark(set)) => {
                sink.bytes.append(&mut self.pending);
                let (column, columns) = sink.position();
                let column = column.min(columns.saturating_sub(1));
                let stops = self
                    .state
                    .modes
                    .tabs
                    .get_or_insert_with(|| (8..columns).step_by(8).collect());
                if set {
                    stops.insert(column);
                } else {
                    stops.remove(&column);
                }
            }
            Some(Outcome::Printed(c)) => {
                let shown = self.state.charsets.map(c);
                self.state.last = Some(shown);
                self.emit_char(sink, shown);
                self.pending.clear();
            }
            Some(Outcome::Repeated(count)) => {
                // 序列本身先放行（若 emulator 认得），再补上重复的字符。
                sink.bytes.append(&mut self.pending);
                if let Some(c) = self.state.last {
                    for _ in 0..count.min(self.max_repeat) {
                        self.emit_char(sink, c);
                    }
                }
            }
            None => {
                // 放行原序列；若其中打出了字符，记住最后一个，供 REP 使用。
                if let Some(c) = self
                    .state
                    .actions
                    .iter()
                    .rev()
                    .find_map(|action| match action {
                        Action::Printed(c) => Some(*c),
                        _ => None,
                    })
                {
                    self.state.last = Some(c);
                }
                sink.bytes.append(&mut self.pending);
            }
        }
    }

    /// 写一个字符：插入模式先腾地方（ICH，emulator 实现了）；自动换行关着时
    /// 绝不越出右边界——窄字符没地方就占最后一列，宽字符直接丢掉（tmux 的
    /// 规则），光标留在最后一列而不是等着换行，这样接下来的擦除、报告都在
    /// 那里找到它。
    fn emit_char(&self, sink: &mut Emitter<'_>, c: char) {
        let width = c.width().unwrap_or(0);
        let modes = &self.state.modes;
        let mut pending_wrap = None;
        if modes.autowrap_off && width > 0 {
            let (column, columns) = sink.position();
            if column + width > columns {
                if width > 1 || columns == 0 {
                    return;
                }
                sink.column(columns - 1);
                pending_wrap = Some((columns - 1, columns));
            } else {
                pending_wrap = Some((column, columns));
            }
        }
        if modes.insert && width > 0 {
            sink.bytes.extend(format!("\x1b[{width}@").bytes());
        }
        sink.bytes.extend(c.to_string().bytes());
        if let Some((column, columns)) = pending_wrap
            && column + width >= columns
        {
            sink.column(columns - 1);
        }
    }
}

/// 改写后交给 emulator 的字节。
struct Emitter<'e> {
    bytes: Vec<u8>,
    emulator: &'e mut vt100::Parser<Replies>,
}

impl Emitter<'_> {
    /// 把写好的字节交给 emulator。
    fn send(&mut self) {
        if !self.bytes.is_empty() {
            self.emulator.process(&self.bytes);
            self.bytes.clear();
        }
    }

    /// emulator 收下已写字节后光标的位置：`(列, 总列数)`，从 0 开始——写在
    /// 最后一列之后会停在列数上，表示“等着换行”。
    fn position(&mut self) -> (usize, usize) {
        self.send();
        let screen = self.emulator.screen();
        let (_, column) = screen.cursor_position();
        (usize::from(column), usize::from(screen.size().1))
    }

    /// 把光标放到当前行的 `column` 列（从 0 开始）：CHA。
    fn column(&mut self, column: usize) {
        self.bytes.extend(format!("\x1b[{}G", column + 1).bytes());
    }
}

/// 制表要去的列：向前或向后走过 `stops` 个制表位。
fn tab_target(
    column: usize,
    columns: usize,
    stops: isize,
    tab_stops: &Option<BTreeSet<usize>>,
) -> usize {
    let last = columns.saturating_sub(1);
    let is_stop = |col: usize| match tab_stops {
        Some(set) => set.contains(&col),
        // 程序还没设过制表位：emulator 自己的默认值，每 8 列一个。
        None => col.is_multiple_of(8),
    };
    let mut target = column.min(last);
    for _ in 0..stops.unsigned_abs().min(columns) {
        target = if stops > 0 {
            ((target + 1)..=last)
                .find(|&col| is_stop(col))
                .unwrap_or(last)
        } else {
            (0..target).rev().find(|&col| is_stop(col)).unwrap_or(0)
        };
    }
    target
}

/// `c` 能否原样写回：读到的字节恰好就是它的 UTF-8，前面没有残缺或未完成的
/// 片段。
fn encodes(c: char, bytes: &[u8]) -> bool {
    let mut buf = [0; 4];
    c.encode_utf8(&mut buf).as_bytes() == bytes
}

/// 状态机替终端做出的一个改动。
#[derive(Debug, Clone, Copy)]
enum Action {
    /// 打印了一个字符。
    Printed(char),
    /// REP：把上一个字符再写 `n` 次。
    Repeated(usize),
    /// 用别名取代当前序列。
    Renamed,
    /// 制表：向前（正）或向后（负）走几个制表位。
    Step(isize),
    /// 设置（`true`）或清除（`false`）光标处的制表位。
    Mark(bool),
    /// 别的序列：原样放行。
    Other,
}

/// 一个字符或序列完成到什么程度。
enum Completion {
    /// 还没完成：再等字节。
    Waiting,
    /// 完成了，但没有要改写的地方：原样放行。
    Raw,
    /// 完成了，并且改写成别的东西。
    Done(Outcome),
}

/// 一个字符或序列完成后要做的事。
#[derive(Debug, Clone, Copy)]
enum Outcome {
    Printed(char),
    Repeated(usize),
    Renamed,
    Step(isize),
    Mark(bool),
}

/// `CSI g` 要清掉哪些制表位。
enum Tbc {
    /// 光标处的那一个。
    AtCursor,
    /// 全部。
    All,
    /// 参数不认识：什么也不做。
    None,
}

fn tbc_target(params: &vte::Params) -> Tbc {
    match params.iter().next().and_then(|p| p.first().copied()) {
        None | Some(0) => Tbc::AtCursor,
        Some(3) => Tbc::All,
        Some(_) => Tbc::None,
    }
}

/// `CSI n b` / `CSI n I` / `CSI n Z` 的重复次数，缺省为 1。
fn count(params: &vte::Params) -> u16 {
    params
        .iter()
        .next()
        .and_then(|p| p.first().copied())
        .unwrap_or(1)
        .max(1)
}

/// 光标移动的别名换成 emulator 认得的名字。
fn cursor_alias(action: char) -> char {
    match action {
        'f' => 'H', // HVP 是 CUP
        '`' => 'G', // HPA 是 CHA
        'a' => 'C', // HPR 是 CUF
        _ => 'B',   // VPR 是 CUD
    }
}

/// 程序可以改、RIS 会清掉的那组终端模式。
#[derive(Default)]
struct Modes {
    /// 插入模式（IRM）。
    insert: bool,
    /// 自动换行被关掉（DECAWM）。
    autowrap_off: bool,
    /// 程序设过的制表位；`None` 表示用默认的每 8 列一个。
    tabs: Option<BTreeSet<usize>>,
}

/// 改写器的解析状态：`vte` 的 `Perform` 在这里落地。
#[derive(Default)]
struct Reading {
    charsets: Charsets,
    modes: Modes,
    /// 上一个打出来的字符，REP 重复它。
    last: Option<char>,
    /// 当前字节完成的动作。
    actions: Vec<Action>,
    /// 别名要写回的字节。
    rename: Vec<u8>,
    /// 是否在序列之外（地面状态）。
    ground: bool,
    /// 是否正在丢弃 screen/tmux 的窗口标题。
    title: bool,
}

impl Reading {
    /// 放行别名：记住它的字节，并标一个 `Renamed`。
    fn rename_to(&mut self, known: &[u8]) {
        self.rename.clear();
        self.rename.extend_from_slice(known);
        self.actions.push(Action::Renamed);
    }

    /// 普通（无中间字节）的 CSI。返回 `true` 表示已经处理完，不再往下走。
    fn plain_csi(&mut self, params: &vte::Params, action: char) -> bool {
        match action {
            // REP。
            'b' => {
                self.actions
                    .push(Action::Repeated(usize::from(count(params))));
                true
            }
            // CHT 和 CBT。
            'I' | 'Z' => {
                let n = isize::from(i16::try_from(count(params)).unwrap_or(i16::MAX));
                self.actions
                    .push(Action::Step(if action == 'I' { n } else { -n }));
                true
            }
            // TBC。
            'g' => match tbc_target(params) {
                Tbc::AtCursor => {
                    self.actions.push(Action::Mark(false));
                    true
                }
                Tbc::All => {
                    self.modes.tabs = Some(BTreeSet::new());
                    false
                }
                Tbc::None => false,
            },
            // 光标移动的别名。
            'f' | '`' | 'a' | 'e' => {
                let known = csi(params, cursor_alias(action));
                self.rename_to(&known);
                true
            }
            // SCOSC 和 SCORC 就是 DECSC 和 DECRC（解析器只给一个缺省的 0）。
            's' | 'u' if params.iter().all(|p| p == [0]) => {
                self.rename_to(if action == 's' { b"\x1b7" } else { b"\x1b8" });
                true
            }
            // IRM：写字符时把行往右推。
            'h' | 'l' if params.iter().any(|p| p.first() == Some(&4)) => {
                self.modes.insert = action == 'h';
                false
            }
            _ => false,
        }
    }

    /// 私有的 `?` 模式。返回 `true` 表示已经处理完。
    fn private_mode(&mut self, params: &vte::Params, set: bool) -> bool {
        if params.iter().any(|p| p == [7]) {
            self.modes.autowrap_off = !set;
        }
        let only = |mode: u16| params.len() == 1 && params.iter().next() == Some(&[mode][..]);
        // 备用屏，以及单独切换的“保存光标”。
        if only(1047) {
            self.rename_to(if set { b"\x1b[?47h" } else { b"\x1b[?47l" });
            return true;
        }
        if only(1048) {
            self.rename_to(if set { b"\x1b7" } else { b"\x1b8" });
            return true;
        }
        false
    }

    /// 整屏复位（RIS）也把这些清掉。
    fn reset(&mut self) {
        self.charsets = Charsets::default();
        self.modes = Modes::default();
    }
}

impl vte::Perform for Reading {
    fn print(&mut self, c: char) {
        self.ground = true;
        self.actions.push(Action::Printed(c));
    }

    fn execute(&mut self, byte: u8) {
        self.charsets.execute(byte);
        let action = if byte == b'\t' && self.modes.tabs.is_some() {
            Action::Step(1)
        } else {
            Action::Other
        };
        self.actions.push(action);
    }

    fn csi_dispatch(
        &mut self,
        params: &vte::Params,
        intermediates: &[u8],
        _ignore: bool,
        action: char,
    ) {
        self.ground = true;
        if intermediates.is_empty() && self.plain_csi(params, action) {
            return;
        }
        if intermediates == *b"?"
            && matches!(action, 'h' | 'l')
            && self.private_mode(params, action == 'h')
        {
            return;
        }
        self.actions.push(Action::Other);
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], _ignore: bool, byte: u8) {
        self.ground = true;
        if let [slot] = intermediates {
            self.charsets.designate(*slot, byte);
            self.actions.push(Action::Other);
            return;
        }
        if !intermediates.is_empty() {
            self.actions.push(Action::Other);
            return;
        }
        match byte {
            // RIS。
            b'c' => self.reset(),
            // HTS：光标处设一个制表位。
            b'H' => {
                self.actions.push(Action::Mark(true));
                return;
            }
            // screen/tmux 的窗口标题：后面是标题，不是文本。
            b'k' => {
                self.title = true;
                self.rename_to(&[]);
                return;
            }
            // IND 和 NEL：换行、另起一行。
            b'D' => {
                self.rename_to(b"\n");
                return;
            }
            b'E' => {
                self.rename_to(b"\r\n");
                return;
            }
            _ => {}
        }
        self.actions.push(Action::Other);
    }

    fn osc_dispatch(&mut self, _params: &[&[u8]], _bell_terminated: bool) {
        self.ground = true;
        self.actions.push(Action::Other);
    }

    fn hook(&mut self, _params: &vte::Params, _intermediates: &[u8], _ignore: bool, _c: char) {
        self.ground = false;
        self.actions.push(Action::Other);
    }

    fn put(&mut self, _byte: u8) {
        self.ground = false;
        self.actions.push(Action::Other);
    }

    fn unhook(&mut self) {
        self.ground = true;
        self.actions.push(Action::Other);
    }
}

/// 带参数的 CSI 序列。
fn csi(params: &vte::Params, action: char) -> Vec<u8> {
    let mut seq = b"\x1b[".to_vec();
    let mut first = true;
    for param in params.iter() {
        if !first {
            seq.push(b';');
        }
        first = false;
        let mut digits = param.iter();
        if let Some(&value) = digits.next() {
            seq.extend(value.to_string().bytes());
        }
        for &value in digits {
            seq.push(b':');
            seq.extend(value.to_string().bytes());
        }
    }
    seq.push(action as u8);
    seq
}

/// [`Screen::feed`] 收集的查询答复，由 `vt100` 在遇到它自己不处理的序列时填。
#[derive(Default)]
struct Replies {
    pending: Vec<u8>,
}

impl Replies {
    fn reply(&mut self, text: &str) {
        self.pending.extend_from_slice(text.as_bytes());
    }
}

impl vt100::Callbacks for Replies {
    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        i1: Option<u8>,
        i2: Option<u8>,
        params: &[&[u16]],
        c: char,
    ) {
        let first = params.first().and_then(|p| p.first()).copied().unwrap_or(0);
        let (row, col) = screen.cursor_position();
        let (row, col) = (row + 1, col + 1);
        let (rows, columns) = screen.size();
        let answer = match (i1, i2, c) {
            // 设备状态：“正常”，以及光标位置报告。
            (None, None, 'n') => match first {
                5 => Some("\x1b[0n".to_string()),
                6 => Some(format!("\x1b[{row};{col}R")),
                _ => None,
            },
            (Some(b'?'), None, 'n') if first == 6 => Some(format!("\x1b[?{row};{col}R")),
            // 主设备属性：带高级视频的 VT100——所有程序都接受这个答案。
            // 次设备属性：通用终端，版本 0，免得程序凭版本号启用什么。
            (None, None, 'c') if first == 0 => Some("\x1b[?1;2c".to_string()),
            (Some(b'>'), None, 'c') if first == 0 => Some("\x1b[>0;0;0c".to_string()),
            // 文本区有多少字符。
            (None, None, 't') if first == 18 => Some(format!("\x1b[8;{rows};{columns}t")),
            // 模式查询：“不认识”，程序就保持默认，而不是干等它问的功能。
            (Some(b'?'), Some(b'$'), 'p') => Some(format!("\x1b[?{first};0$y")),
            (Some(b'$'), None, 'p') => Some(format!("\x1b[{first};0$y")),
            _ => None,
        };
        if let Some(answer) = answer {
            self.reply(&answer);
        }
    }

    fn unhandled_osc(&mut self, _: &mut vt100::Screen, params: &[&[u8]]) {
        // 颜色查询：深色背景上的浅色文字，agent 最可能待的那种终端。
        let answer = match params {
            [b"10", b"?"] => Some("\x1b]10;rgb:ffff/ffff/ffff\x1b\\"),
            [b"11", b"?"] => Some("\x1b]11;rgb:0000/0000/0000\x1b\\"),
            _ => None,
        };
        if let Some(answer) = answer {
            self.reply(answer);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一块 5×20 的屏幕，够放几个短行。
    fn small() -> Screen {
        Screen::new(5, 20)
    }

    /// 一块 5×60 的屏幕，够放一整行提示。
    fn wide() -> Screen {
        Screen::new(5, 60)
    }

    /// 新建一块屏幕，喂入 `bytes`。
    fn drawn(rows: u16, columns: u16, bytes: &[u8]) -> Screen {
        let mut screen = Screen::new(rows, columns);
        screen.feed(bytes);
        screen
    }

    /// 把 `stream` 按 1、2、3、7 和整段的长度分块喂给同一尺寸的新屏幕，
    /// 每种切法都交给 `check` 检查：分块边界不该改变结果。
    fn each_chunking(rows: u16, columns: u16, stream: &[u8], check: impl Fn(&Screen, usize)) {
        for size in [1, 2, 3, 7, stream.len()] {
            let mut screen = Screen::new(rows, columns);
            for chunk in stream.chunks(size) {
                screen.feed(chunk);
            }
            check(&screen, size);
        }
    }

    #[test]
    fn cursor_line_is_the_row_under_the_cursor() {
        let mut term = small();
        term.feed(b"one\r\nFull name: ");
        assert_eq!(term.cursor_line(), "Full name:");
        term.feed(b"Ada\r\n");
        assert_eq!(term.cursor_line(), "", "a fresh line");
    }

    #[test]
    fn written_rows_are_trimmed_and_the_blank_tail_dropped() {
        let shot = drawn(5, 20, b"hello\r\nworld   \r\n").snapshot();
        assert_eq!(
            shot.rows,
            vec!["hello", "world"],
            "right-trimmed, blank tail dropped"
        );
        assert_eq!(shot.cursor, (3, 1));
        assert_eq!(shot.size, (5, 20));
        assert!(!shot.alternate);
    }

    #[test]
    fn blank_rows_inside_the_text_stay() {
        let shot = drawn(5, 20, b"top\x1b[4;1Hbottom").snapshot();
        assert_eq!(shot.rows, vec!["top", "", "", "bottom"]);
    }

    #[test]
    fn alternate_screen_keeps_its_own_canvas() {
        let mut term = small();
        term.feed(b"shell$ ");
        term.feed(b"\x1b[?1049h\x1b[H\x1b[2J~\r\n~\x1b[5;1H-- INSERT --");
        assert!(term.alternate());
        let shot = term.snapshot();
        assert!(shot.alternate);
        assert_eq!(shot.rows, vec!["~", "~", "", "", "-- INSERT --"]);
        term.feed(b"\x1b[?1049l");
        assert!(!term.alternate());
        assert_eq!(
            term.snapshot().rows,
            vec!["shell$"],
            "the main screen comes back"
        );
    }

    #[test]
    fn cursor_reports_name_the_place_the_query_stood() {
        let mut term = small();
        let replies = term.feed(b"ab\x1b[6ncd");
        assert_eq!(replies, b"\x1b[1;3R", "row 1, column 3 at the query");
        let replies = term.feed(b"\r\n\x1b[?6n");
        assert_eq!(replies, b"\x1b[?2;1R", "the DEC form keeps its marker");
    }

    #[test]
    fn status_and_attribute_queries_get_answers() {
        let mut term = small();
        assert_eq!(term.feed(b"\x1b[5n"), b"\x1b[0n");
        assert_eq!(term.feed(b"\x1b[c"), b"\x1b[?1;2c");
        assert_eq!(term.feed(b"\x1b[0c"), b"\x1b[?1;2c");
        assert_eq!(term.feed(b"\x1b[>c"), b"\x1b[>0;0;0c");
    }

    #[test]
    fn size_colour_and_mode_queries_get_answers() {
        let mut term = small();
        assert_eq!(term.feed(b"\x1b[18t"), b"\x1b[8;5;20t");
        assert_eq!(
            term.feed(b"\x1b]10;?\x07"),
            b"\x1b]10;rgb:ffff/ffff/ffff\x1b\\"
        );
        assert_eq!(
            term.feed(b"\x1b]11;?\x1b\\"),
            b"\x1b]11;rgb:0000/0000/0000\x1b\\"
        );
        assert_eq!(
            term.feed(b"\x1b[?2026$p"),
            b"\x1b[?2026;0$y",
            "a mode request is answered 'not recognized'"
        );
    }

    #[test]
    fn answers_keep_the_order_the_queries_arrived_in() {
        let mut term = small();
        let replies = term.feed(b"\x1b[5nx\x1b[6n");
        assert_eq!(replies, b"\x1b[0n\x1b[1;2R");
        assert!(term.feed(b"plain").is_empty(), "no query, no reply");
    }

    #[test]
    fn decckm_switches_the_cursor_keys() {
        let mut term = small();
        assert!(!term.application_cursor());
        term.feed(b"\x1b[?1h");
        assert!(term.application_cursor());
        term.feed(b"\x1b[?1l");
        assert!(!term.application_cursor());
    }

    #[test]
    fn dec_line_drawing_reads_as_a_box() {
        // dialog、whiptail、mc 在没有 UTF-8 locale 时画的东西：DEC 特殊图形
        // 集里的字母，而不是 `lqqk`。
        let shot = drawn(5, 20, b"\x1b(0lqqk\r\nx  x\r\nmqqj\x1b(B ok").snapshot();
        assert_eq!(shot.rows, vec!["┌──┐", "│  │", "└──┘ ok"]);
    }

    #[test]
    fn line_drawing_parked_in_g1_shows_when_shifted_in() {
        let shot = drawn(5, 20, b"\x1b)0a\x0eqq\x0fb").snapshot();
        assert_eq!(shot.rows, vec!["a──b"]);
    }

    #[test]
    fn rep_writes_the_last_character_again() {
        // REP（`CSI n b`）：ncurses 用它重复任意一串相同字符——缩进、列间
        // 空白、一条横线。丢掉它，这一行剩下的部分就左移过来。
        let shot = drawn(5, 20, b"a\x1b[4b|").snapshot();
        assert_eq!(shot.rows, vec!["aaaaa|"]);
        let shot = drawn(5, 20, b"\x1b(0q\x1b[5b\x1b(B!").snapshot();
        assert_eq!(shot.rows, vec!["──────!"], "a repeated rule");
    }

    #[test]
    fn rep_keeps_the_gap_it_stands_for() {
        // 从 nano 重绘快捷键栏录下来的：一个空格再加五个，然后是下一个标签。
        let shot = drawn(3, 40, b"M-U Undo \x1b[6bM-A Set Mark").snapshot();
        assert_eq!(shot.rows, vec!["M-U Undo       M-A Set Mark"]);
    }

    #[test]
    fn rep_never_runs_past_one_screenful() {
        let rows = drawn(5, 20, b"x\x1b[65535b").snapshot().rows;
        assert_eq!(rows.len(), 5, "{rows:?}");
        assert!(rows.iter().all(|row| row.chars().all(|c| c == 'x')));
    }

    #[test]
    fn irm_shifts_the_rest_of_the_row_along() {
        // IRM（`CSI 4 h`）：写入把这一行余下的内容往右推，而不是覆盖。
        let shot = drawn(5, 20, b"world\r\x1b[4hhello \x1b[4lX").snapshot();
        assert_eq!(shot.rows, vec!["hello Xorld"]);
    }

    #[test]
    fn a_reverse_video_selection_is_named() {
        // curses 菜单只用反显表示选中项，别的什么也不加——三行文字无论选
        // 哪一行都一模一样。
        let shot = drawn(5, 20, b"  apple\r\n\x1b[7m  banana\x1b[m\r\n  cherry").snapshot();
        assert_eq!(shot.highlights, vec![(2, "banana".to_string())]);
    }

    #[test]
    fn only_runs_unlike_their_neighbours_are_highlights() {
        // whiptail：一个上色的框，选中项另有自己的颜色。框在这里就是背景，
        // 不算高亮。
        let shot = drawn(
            5,
            20,
            b"\x1b[44m        \r\n  \x1b[41mitem\x1b[44m  \r\n        \x1b[m",
        )
        .snapshot();
        assert_eq!(shot.highlights, vec![(2, "item".to_string())]);

        let plain = drawn(5, 20, b"\x1b[44m        \r\n        \r\n        \x1b[m").snapshot();
        assert!(plain.highlights.is_empty(), "a plain box");
    }

    #[test]
    fn a_legend_row_has_no_highlight() {
        // nano 的快捷键行、htop 的功能键栏。
        let shot = drawn(
            3,
            40,
            b"\r\n\x1b[7m^G\x1b[m Help \x1b[7m^O\x1b[m Out \x1b[7m^W\x1b[m Find \x1b[7m^K\x1b[m Cut",
        )
        .snapshot();
        assert!(shot.highlights.is_empty());
    }

    #[test]
    fn touching_and_near_touching_runs_join() {
        // htop 的双色表头；dialog 被自己的空隙切开的选中项。
        let shot = drawn(
            3,
            40,
            b"\r\n\x1b[42mPID USER \x1b[46mCPU%\x1b[42m MEM%\x1b[m",
        )
        .snapshot();
        assert_eq!(shot.highlights, vec![(2, "PID USER CPU% MEM%".to_string())]);

        let shot = drawn(
            3,
            40,
            b"\r\n\x1b[44m[*]\x1b[m \x1b[44mb\x1b[m  \x1b[44mBeta\x1b[m",
        )
        .snapshot();
        assert_eq!(shot.highlights, vec![(2, "[*] b  Beta".to_string())]);
    }

    #[test]
    fn a_band_is_judged_whole() {
        // htop：一个绿色标签压在绿色表头的开头。两者相接处格子相同，但表头
        // 整体仍然突出——按整体命名，而不是从标签结束的地方开始。
        let shot = drawn(
            4,
            40,
            b"\r\n  \x1b[42m[Main]\x1b[m\r\n\x1b[42m  PID USER     COMMAND  \x1b[m",
        )
        .snapshot();
        assert_eq!(
            shot.highlights,
            vec![(3, "PID USER     COMMAND".to_string())]
        );
    }

    #[test]
    fn a_border_between_two_colours_names_nothing() {
        // dialog：焦点按钮下面那条下边框，夹在按钮颜色和投影颜色之间，与
        // 两者都不同——但它没有模型能挑中的文字。
        let mut term = Screen::new(3, 20);
        term.feed(b"\x1b[47m \x1b[44m< OK >\x1b[47m \r\n");
        term.feed(b"\x1b[47m\x1b(0mqqqqqqj\x1b(B\r\n");
        term.feed(b"\x1b[40m        \x1b[m");
        assert_eq!(term.snapshot().highlights, vec![(1, "< OK >".to_string())]);
    }

    #[test]
    fn a_waiting_wrap_cursor_sits_on_the_last_column() {
        // 写到最后一列之后，光标在它外面“等着换行”；人会说它就在那一列，
        // 而不是屏幕之外的一列。
        let shot = drawn(3, 5, b"abcde").snapshot();
        assert_eq!(shot.cursor, (1, 5));
    }

    #[test]
    fn hvp_places_the_cursor_like_cup() {
        // btop 的每块文字都用 HVP（`CSI row;col f`）定位，从不用 CUP
        // （`CSI row;col H`）：同一条命令的另一个名字，`vt100` 却忽略它——
        // btop 的面板于是跨行挤在一起。
        let mut term = small();
        term.feed(b"\x1b[2;4fbtop\x1b[1;1fcpu");
        assert_eq!(term.snapshot().rows, vec!["cpu", "   btop"]);
        assert_eq!(term.snapshot().cursor, (1, 4));

        let mut term = small();
        term.feed(b"x\x1b[3fy");
        assert_eq!(
            term.snapshot().rows,
            vec!["x", "", "y"],
            "the column defaults"
        );
    }

    #[test]
    fn other_names_for_a_cursor_move_move_it() {
        // HPA、HPR、VPR、SCOSC/SCORC、IND、NEL：`vt100` 分别认作 CHA、CUF、
        // CUD、DECSC/DECRC、换行、另起一行。
        let cases: [(&[u8], &[&str]); 6] = [
            (b"abc\x1b[6`X", &["abc  X"]),
            (b"a\x1b[3aX", &["a   X"]),
            (b"ab\x1b[2eX", &["ab", "", "  X"]),
            (b"ab\x1b[s\r\ncd\x1b[uX", &["abX", "cd"]),
            (b"ab\x1bDX", &["ab", "  X"]),
            (b"ab\x1bEX", &["ab", "X"]),
        ];
        for (bytes, rows) in cases {
            assert_eq!(
                drawn(5, 20, bytes).snapshot().rows,
                rows.to_vec(),
                "{bytes:?}"
            );
        }
    }

    #[test]
    fn modes_1047_and_1048_reach_the_alternate_screen() {
        // 模式 1047（备用屏）和 1048（保存的光标）：有的程序逐个切换，
        // 而不是用 1049 一次完成。
        let mut term = small();
        term.feed(b"shell$ \x1b[?1048h\x1b[?1047h\x1b[Hfull screen");
        assert!(term.snapshot().alternate);
        term.feed(b"\x1b[?1047l\x1b[?1048lX");
        let shot = term.snapshot();
        assert!(!shot.alternate);
        assert_eq!(shot.rows, vec!["shell$ X"], "the cursor restored");
    }

    #[test]
    fn autowrap_off_stops_at_the_right_margin() {
        // 关掉 DECAWM：越过右边界的字符覆盖最后一列，而不是折到下一行，
        // 光标也留在那一列——于是随后的擦除把 `m` 一并抹掉。ranger 就是
        // 这样写屏幕右下角那一格的。
        let stream = b"\x1b[?7labcdefghijklm\x1b[K\r\nnext\x1b[?7h\r\n0123456789wrap";
        each_chunking(4, 10, stream, |term, size| {
            assert_eq!(
                term.snapshot().rows,
                vec!["abcdefghi", "next", "0123456789", "wrap"],
                "chunks of {size}"
            );
        });
    }

    #[test]
    fn autowrap_off_keeps_repeats_and_wide_chars_on_the_row() {
        // 重复走到边界就停；没地方放的宽字符被丢掉，它后面的窄字符占据最后
        // 一列——压在宽字符的右半边上。
        each_chunking(3, 10, b"\x1b[?7lab\x1b[20bZ\r\n", |term, size| {
            assert_eq!(term.snapshot().rows, vec!["abbbbbbbbZ"], "chunks of {size}");
        });
        each_chunking(3, 10, "\x1b[?7labcdefgh中文X".as_bytes(), |term, size| {
            assert_eq!(term.snapshot().rows, vec!["abcdefgh X"], "chunks of {size}");
        });
    }

    #[test]
    fn tabs_follow_the_stops_the_program_set() {
        // HTS 在光标处设一个制表位，TBC 清掉光标处的那个（`CSI g`）或全部
        // （`CSI 3 g`）；走过最后一个制表位之后，制表停在最后一列。
        let stream = b"\x1b[3g\x1b[1;5H\x1bH\x1b[1;20H\x1bH\r\tA\tB\tC";
        each_chunking(3, 40, stream, |term, size| {
            assert_eq!(
                term.snapshot().rows,
                vec![format!("{:4}A{:14}B{:19}C", "", "", "")],
                "chunks of {size}"
            );
        });
        each_chunking(3, 40, b"\x1b[1;9H\x1b[g\r\tX\tY", |term, size| {
            assert_eq!(
                term.snapshot().rows,
                vec![format!("{:16}X{:7}Y", "", "")],
                "chunks of {size}"
            );
        });
    }

    #[test]
    fn cbt_and_cht_move_by_tab_stops() {
        // CBT（`CSI n Z`）和 CHT（`CSI n I`）：从 `B` 之后往回两站落在 `A`，
        // 再往前三站落在第 33 列。
        each_chunking(3, 40, b"\tA\tB\x1b[2ZC\x1b[3ID\x1b[9ZE", |term, size| {
            assert_eq!(
                term.snapshot().rows,
                vec![format!("E{:7}C{:7}B{:15}D", "", "", "")],
                "chunks of {size}"
            );
        });
    }

    #[test]
    fn ris_restores_autowrap_and_default_stops() {
        each_chunking(
            3,
            20,
            b"\x1b[3g\x1b[?7l\x1bc\tX\r\n0123456789012345678901",
            |term, size| {
                assert_eq!(
                    term.snapshot().rows,
                    vec![
                        format!("{:8}X", ""),
                        "01234567890123456789".to_string(),
                        "01".to_string()
                    ],
                    "chunks of {size}"
                );
            },
        );
    }

    #[test]
    fn a_screen_window_title_is_not_text() {
        // `ESC k … ESC \`（或 BEL）给 screen/tmux 的窗口起名。以为自己跑在
        // 它们下面的程序会发它——ranger 不管怎样都发——读成文字的话，标题
        // 就落在光标处。
        each_chunking(
            5,
            20,
            b"before\x1bkranger\x1b\\after\x1bkx\x07!",
            |term, size| {
                assert_eq!(
                    term.snapshot().rows,
                    vec!["beforeafter!"],
                    "chunks of {size}"
                );
            },
        );
    }

    #[test]
    fn the_cursor_line_carries_a_caret() {
        // nano 的保存提示，文件名已经填好：记号说输入接在它后面——看不见
        // 这一点的模型会再打一遍文件名，存成 `sysinfo.shsysinfo.sh`。
        let mut term = wide();
        term.feed(b"\x1b[7mFile Name to Write: sysinfo.sh\x1b[27m");
        assert_eq!(
            term.snapshot().cursor_text.as_deref(),
            Some("File Name to Write: sysinfo.sh\u{2038}")
        );
        // vim 的普通模式：停在一个字符上，记号在它前面。
        term.feed(b"\r\nalpha beta\x1b[2;7H");
        assert_eq!(
            term.snapshot().cursor_text.as_deref(),
            Some("alpha \u{2038}beta")
        );
    }

    #[test]
    fn a_long_cursor_line_is_windowed_around_the_cursor() {
        let mut term = Screen::new(5, 120);
        let line: String = ('a'..='z').cycle().take(110).collect();
        term.feed(line.as_bytes());
        term.feed(b"\x1b[1;61H");
        let text = term.snapshot().cursor_text.expect("a cursor line");
        let (before, after) = text.split_once('\u{2038}').expect("the caret");
        assert_eq!(before, format!("\u{2026}{}", &line[20..60]), "forty before");
        assert_eq!(after, format!("{}\u{2026}", &line[60..80]), "twenty after");
    }

    #[test]
    fn the_window_drops_padding_at_its_cuts() {
        // dialog 的按钮，在一行填了空白的宽行里：切口落在空白格上，它们
        // 挨着省略号什么也不说。
        let mut term = Screen::new(5, 120);
        let row = format!(
            "{}\u{2502}   <  OK  >      <Cancel>{}\u{2502}",
            " ".repeat(40),
            " ".repeat(15)
        );
        term.feed(row.as_bytes());
        term.feed(b"\x1b[1;48H");
        assert_eq!(
            term.snapshot().cursor_text.as_deref(),
            Some("\u{2026}\u{2502}   <  \u{2038}OK  >      <Cancel>\u{2026}")
        );
    }

    #[test]
    fn a_blank_line_or_a_hidden_cursor_has_no_cursor_text() {
        let mut term = wide();
        term.feed(b"text\r\n   ");
        assert_eq!(term.snapshot().cursor_text, None, "nothing on the line");
        term.feed(b"\x1b[1;3H\x1b[?25l");
        let shot = term.snapshot();
        assert_eq!(shot.cursor_text, None, "no cursor to show");
        assert!(shot.cursor_hidden, "htop, mc and whiptail hide theirs");
    }

    #[test]
    fn a_blank_alternate_screen_is_undrawn() {
        let mut term = small();
        assert!(!term.undrawn(), "the main screen, blank or not");
        term.feed(b"\x1b[?1049h\x1b[?25l");
        assert!(term.undrawn(), "switched to, nothing drawn yet");
        term.feed(b"\x1b[44m\x1b[2J\x1b[5;1H   ");
        assert!(term.undrawn(), "a coloured blank is nothing to read");
        term.feed(b"\x1b[1;1HCPU");
        assert!(!term.undrawn(), "drawn");
    }

    #[test]
    fn text_after_an_st_terminated_string_is_text() {
        // 链接（OSC 8）、标题或 DCS 以 ST（`ESC \`）结束：那个 `\` 结束的是
        // 字符串，后面就是文字。若把它读成转义序列的开头，`│Disk` 里的
        // `│D` 会变成 IND——一个换行。
        each_chunking(
            5,
            40,
            "\x1b]8;;http://x\x1b\\link\x1b]8;;\x1b\\\u{2502}Disk \x1b]0;t\x1b\\\u{e9}t\u{e9} \x1bP1$r0m\x1b\\\u{2502}D"
                .as_bytes(),
            |term, size| {
                assert_eq!(
                    term.snapshot().rows,
                    vec!["link\u{2502}Disk \u{e9}t\u{e9} \u{2502}D"],
                    "chunks of {size}"
                );
            },
        );
    }

    #[test]
    fn a_control_inside_a_sequence_does_not_end_it() {
        // `CSI 4 h` 中间的一个 BEL：序列在它之后继续，结束序列的 `h` 不是
        // 打出来的字母——插入模式照样生效。
        let shot = drawn(5, 20, b"world\r\x1b[4\x07hX").snapshot();
        assert_eq!(shot.rows, vec!["Xworld"]);

        let mut term = small();
        term.feed(b"\x1b(\x07");
        term.feed(b"0qq");
        assert_eq!(
            term.snapshot().rows,
            vec!["──"],
            "a designation split by a control"
        );
    }

    #[test]
    fn the_rewriter_is_transparent_to_what_it_does_not_handle() {
        // 差分：无论怎么分块，一个不用 REP、线绘制或插入模式的流，画出来的
        // 内容与只用 `vt100` 时完全一致——包括序列里的控制字符、字符串、
        // 被切开的字符。
        let streams: [&[u8]; 7] = [
            b"plain text\r\nand more\r\n",
            b"\x1b[1\n2mX\x1b[m after a control inside a sequence",
            b"\x1bP1$r0m\x1b\\dcs\x1b]0;title\x07osc \x1b]8;;u\x1b\\link\x1b]8;;\x1b\\",
            "\u{2502} wide \u{4e2d}\u{6587} and \u{00e9}\tat\tdefault\ttab stops".as_bytes(),
            b"\x1b[2;5Hmoved\x1b[1;1H\x1b[K\x1b[3@ins\x1b[2Pdel\r\n\x1b[?25l\x1b[?1049hA",
            b"\x1b[5;31;1mdense\x1b[0;4mu\x1b[24m\x1b[38;2;1;2;3mrgb\x1b[38:5:9mcolon",
            "\x1b]8;;u\x1b\\\u{2502}link\x1b]8;;\x1b\\\u{2502}D\x1bP1$r0m\x1b\\\u{e9}E".as_bytes(),
        ];
        for stream in streams {
            let mut expected = vt100::Parser::new(5, 40, 0);
            expected.process(stream);
            let expected: Vec<String> = expected
                .screen()
                .rows(0, 40)
                .map(|row| row.trim_end().to_string())
                .collect();
            for size in [1, 2, 3, 7, stream.len()] {
                let mut term = Screen::new(5, 40);
                for chunk in stream.chunks(size) {
                    term.feed(chunk);
                }
                let got: Vec<String> = term
                    .emulator
                    .screen()
                    .rows(0, 40)
                    .map(|row| row.trim_end().to_string())
                    .collect();
                assert_eq!(got, expected, "{stream:?} in chunks of {size}");
            }
        }
    }

    #[test]
    fn everything_else_reaches_the_emulator_byte_for_byte() {
        // 颜色、移动、标题、一个残缺的字符——改写器只动它实现了的部分。
        let mut term = small();
        term.feed("\x1b[1;31mred\x1b[m \x1b]0;title\x07\x1b[2;3Hé\u{2502}".as_bytes());
        term.feed(b"\xe2\x94");
        term.feed(b"\x80!");
        assert_eq!(term.snapshot().rows, vec!["red", "  é│─!"]);
    }

    #[test]
    fn a_prompt_leaves_the_cursor_past_the_first_column() {
        let mut term = small();
        assert!(
            !term.cursor_mid_line(),
            "a blank screen with the cursor home"
        );
        term.feed(b">>> ");
        assert!(term.cursor_mid_line(), "a prompt");
        term.feed(b"\r\n");
        assert!(!term.cursor_mid_line(), "the start of a fresh line");
        // 备用屏上也一样：全屏程序是否逐键读取，由终端的行模式说
        // （`pty::session`），不归屏幕管——`gh run watch` 画一个界面，
        // 却一个键也不读。
        term.feed(b"\x1b[?1049h\x1b[HRefreshing run status\r\n");
        assert!(
            !term.cursor_mid_line(),
            "a display, the cursor under its text"
        );
        term.feed(b"Name: ");
        assert!(term.cursor_mid_line(), "a prompt on the alternate screen");
    }

    #[test]
    fn a_hidden_cursor_still_says_where_it_is() {
        let mut term = small();
        term.feed(b"\x1b[?25l omarchy   0.0 B  0.00 B/term --:-- [Co  o  o]   0%");
        assert!(term.cursor_mid_line());
        assert!(term.cursor_hidden());
        // 进度检测归会话管，不靠光标几何。
        term.feed(b"\r\x1b[KProceed? [Y/n] \x1b[?25h");
        assert!(
            term.cursor_mid_line(),
            "a visible cursor at the next question"
        );
        assert!(!term.cursor_hidden());
    }
}
