//! 把终端的输出当作**一行行文字**（`docs/tools/interactive-shell.md`）。
//!
//! 伪终端的字节流是写给屏幕看的：进度条用 `\r` 重画一行，REPL 用列移动和
//! 擦除重刷提示符，颜色码把每隔一个词包起来。[`Transcript`] 把这股流折成
//! 人读回去会看到的那几行——回车和退格覆盖，行内/整屏擦除和光标移动生效，
//! 只负责样式或标题的转义序列一律丢掉——用的是屏幕模拟器同一个 `vte` 语法，
//! 两个视图对“序列在哪儿结束”不会有分歧。
//!
//! 它不是屏幕：行是逻辑行（从不按终端宽度折行），程序在**备用屏**上写下的
//! 内容留给屏幕视图，绝对光标定位只是被*注意到*（[`Transcript::screen_addressed`]），
//! 好让会话在那一段改显屏幕。
//!
//! 有两个读者：
//!
//! - **模型**——[`Transcript::take_update`]：自上次查看以来新出现或文字有变的
//!   每一行，按顺序——模型回答过的提示符会带着回显一起回来，原地重画的进度条
//!   按现在的样子回来一次，而它周围没变的行不重复；
//! - **流**——[`Transcript::take_committed`]：光标离开之后的每一行，各带一个
//!   `\n`，供运行中格子的尾部与中间输出文件使用；[`Transcript::take_rest`]
//!   在退出时把最后一行冲出来。
//!
//! 它还能分出**重画**的行和**新写**的行。会话把输出切成一个个突发段
//! （[`Transcript::new_burst`]——时间上挨得很近的输出）；某个突发段改掉了
//! 更早一段留在某行上的文字——在 `\r` 之后覆盖它、擦掉它、接长它——就是
//! 重画了这一行。自程序上次被输入（[`Transcript::new_input`]）以来被两个
//! 突发段重画过的行算**动画**——进度条、转轮、计数器——绝不是提示符，不管
//! 它旁边的光标长什么样（[`Transcript::cursor_line_animated`]）。
//!
//! 有界：最多保留 [`MAX_RETAINED_LINES`] 行（更早的未读行计入下一次更新
//! 的 `omitted_lines`），一行的长度到 [`MAX_LINE_CHARS`] 列就不再增长。

use std::collections::VecDeque;

use unicode_width::UnicodeWidthChar as _;

use crate::pty::charset::Charsets;

/// 一份 transcript 最多保留多少行。两个读者都越过的行会更早放掉（留下
/// 一小段回看窗口，供光标上移的重画落进去）；超过上限时最旧的被丢弃并计数。
pub const MAX_RETAINED_LINES: usize = 2000;

/// 单行最宽多少列——一个程序不换行地写下一兆字节，也只留一条有界的行，
/// 而不是一个有界的进程。
pub const MAX_LINE_CHARS: usize = 8192;

/// 模型查看一次拿到的东西：自上次以来新出现或变了的行，以及这中间因保留
/// 上限被丢掉、模型还没读到的行数。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Update {
    /// 文字——各行去掉右空白，两端的空行也去掉。自上次查看以来什么都没变
    /// 时为空。
    pub text: String,
    /// 这次查看之前，保留上限放掉的未读行数。
    pub omitted_lines: usize,
}

/// 等待中的调用流给运行中格子的东西（[`Transcript::take_stream`]）：`settled`
/// 是可以永久追加的文字，`live` 是替换上一次所流那些行的新内容。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stream {
    /// 模型上次查看之后画出来、又在这次取用之前滚出光标可达范围的行，
    /// 各带一个 `\n`。
    pub settled: String,
    /// 那次查看之后画出、仍在可达范围内的行，按现在的样子——不带末尾换行。
    pub live: String,
}

/// 见模块文档。
pub struct Transcript {
    parser: vte::Parser,
    ledger: Ledger,
}

impl Default for Transcript {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for Transcript {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Transcript").finish_non_exhaustive()
    }
}

impl Transcript {
    #[must_use]
    pub fn new() -> Self {
        Self {
            parser: vte::Parser::new(),
            ledger: Ledger {
                reach: usize::from(crate::pty::screen::ROWS),
                ..Ledger::default()
            },
        }
    }

    /// 给**管道**输出用的 transcript——没有终端的会话（`run_in_background`
    /// 不带 `tty`）。路上没有终端把程序的 `\n` 变成 `\r\n`（TTY 的 `onlcr`），
    /// 所以这里的换行也回到最左边：VT 的新行模式。若按终端的换行来读，每一行
    /// 都从上一行结束的地方开始，一旦越过 [`MAX_LINE_CHARS`]，最新的行会被
    /// 整行丢掉。
    #[must_use]
    pub fn for_pipe() -> Self {
        let mut transcript = Self::new();
        transcript.ledger.newline = true;
        transcript
    }

    /// 折入一段终端输出。段可以在任何地方切开——UTF-8 字符或转义序列的中间
    /// ——解析器把半截状态带到下一次调用。
    pub fn feed(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.ledger, bytes);
    }

    /// 模型的查看：自上次以来新出现或变了的每一行（见模块文档），并标记
    /// 为已交付。
    pub fn take_update(&mut self) -> Update {
        let ledger = &mut self.ledger;
        // 一次查看把“有绝对定位”的通知也消费掉，不管文字有没有变——会话
        // 已经为那一段显示了屏幕。
        ledger.addressed = false;
        ledger.edited = false;
        if !ledger.dirty && ledger.omitted == 0 {
            return Update::default();
        }
        let changed = ledger.collect_changed();
        ledger.look = ledger.row;
        ledger.stream_from = ledger.reach_top();
        ledger.stream_started = false;
        ledger.dirty = false;
        let omitted_lines = std::mem::take(&mut ledger.omitted);
        ledger.forget();
        Update {
            text: trim_edges(&changed.join("\n")),
            omitted_lines,
        }
    }

    /// 光标上次调用以来离开的那些行，各带一个 `\n`——只增不改的流。
    pub fn take_committed(&mut self) -> String {
        let ledger = &mut self.ledger;
        let start = ledger.commit.max(ledger.first);
        if start >= ledger.row {
            return String::new();
        }
        let mut out = ledger.render(start, ledger.row);
        out.push('\n');
        ledger.commit = ledger.row;
        ledger.forget();
        out
    }

    /// 流还没取走的一切，包括光标自己那一行——程序退出后的最后一次冲刷。
    pub fn take_rest(&mut self) -> String {
        let ledger = &mut self.ledger;
        let start = ledger.commit.max(ledger.first);
        let end = ledger.end();
        ledger.commit = end;
        if start >= end {
            return String::new();
        }
        let text = trim_trailing_blank_lines(&ledger.render(start, end));
        if text.is_empty() {
            return text;
        }
        text + "\n"
    }

    /// 屏幕高 `reach` 行的 transcript——光标能回退多远去重画一行，也就决定
    /// 了尾部有多少内容在 [`take_stream`](Self::take_stream) 里保持 **live**。
    /// [`new`](Self::new) 用会话自己的屏幕高度。
    #[must_use]
    pub fn with_reach(reach: usize) -> Self {
        let mut transcript = Self::new();
        transcript.ledger.reach = reach.max(1);
        transcript
    }

    /// 下一次查看成形之前，等待中的调用展示的流（见模块文档）：模型上次
    /// 查看之后程序画出的行，按屏幕可达范围切开——`settled` 是自上次取用
    /// 以来滚出范围、已经定稿、不会再流的部分，`live` 是仍在范围内、按现在
    /// 样子的部分。一行即使画回了查看时交给模型的文字也照样流：查看对
    /// 它无话可说会省略它，但程序还在画它——npm 的转轮转回模型见过的
    /// 那一帧——而丢掉它会让格子每个周期空一次。取用它不改变查看会说
    /// 什么。
    pub fn take_stream(&mut self) -> Stream {
        let ledger = &mut self.ledger;
        let end = ledger.first + ledger.rows.len();
        let top = ledger.reach_top();
        let mut settled = String::new();
        let from = ledger.stream_from.max(ledger.look).max(ledger.first);
        for index in from..top {
            let Some(text) = ledger.rows[index - ledger.first].painted() else {
                continue;
            };
            if !ledger.stream_started && text.is_empty() {
                continue;
            }
            ledger.stream_started = true;
            settled.push_str(&text);
            settled.push('\n');
        }
        ledger.stream_from = ledger.stream_from.max(top);
        let mut live: Vec<String> = (top.max(ledger.first)..end)
            .filter_map(|index| ledger.rows[index - ledger.first].painted())
            .collect();
        if !ledger.stream_started {
            let leading = live.iter().take_while(|text| text.is_empty()).count();
            live.drain(..leading);
        }
        while live.last().is_some_and(String::is_empty) {
            live.pop();
        }
        Stream {
            settled,
            live: live.join("\n"),
        }
    }

    /// 开始新的突发段：此后改掉更早一段留在某行上的文字，就是重画它
    /// （见模块文档）。
    pub fn new_burst(&mut self) {
        self.ledger.close_burst();
        self.ledger.burst += 1;
    }

    /// 程序被输入了：此后它画的东西是在回答按键，之前数下的重画不再说明
    /// 它在动。
    pub fn new_input(&mut self) {
        self.new_burst();
        self.ledger.epoch += 1;
        self.ledger.drawn = false;
    }

    /// 自上次被输入（[`Transcript::new_input`]）以来，程序是否打印过
    /// **可见**文字——哪个屏幕都算？一个光秃秃的换行、空格和什么也不画的
    /// 转义都不算回答：sudo 读到密码的瞬间就换行，几秒之后才说对不对
    /// （`pty::session`）。
    #[must_use]
    pub fn answered(&self) -> bool {
        self.ledger.drawn
    }

    /// 光标下这一行是否**在动**——自程序上次被输入以来，至少
    /// [`ANIMATION_REDRAWS`] 个突发段原地重画过它？进度条或转轮是这样，
    /// 提示符不是。备用屏上永远不是，行不跟过去。
    #[must_use]
    pub fn cursor_line_animated(&self) -> bool {
        let ledger = &self.ledger;
        if ledger.alt {
            return false;
        }
        let Some(line) = ledger
            .row
            .checked_sub(ledger.first)
            .and_then(|at| ledger.rows.get(at))
        else {
            return false;
        };
        let counted = if line.epoch == ledger.epoch {
            line.redraws
        } else {
            0
        };
        let now = hash_of(&line.text());
        let open = ledger
            .burst_before
            .iter()
            .any(|&(index, before)| index == ledger.row && before != now);
        counted + u32::from(open) >= ANIMATION_REDRAWS
    }

    /// 程序在已经到达过的输出**上方**写了东西。状态显示会这样更新早先的
    /// 行；仅仅把光标停在菜单选项上方不算。显式擦掉的行不再延伸输出，但
    /// 新写的末尾换行仍然算。
    #[must_use]
    pub fn redrew_above_output(&self) -> bool {
        let ledger = &self.ledger;
        !ledger.alt
            && !ledger.addressed
            && ledger.last_written == Some(ledger.row)
            && ledger
                .rows
                .iter()
                .skip(ledger.row.saturating_sub(ledger.first) + 1)
                .any(|line| line.live_output)
    }

    /// 第一帧就暂停的进度画面还没动起来。数字百分比加上进度条或传输速率
    /// 就是证据，又不会把恰好带百分号的提问误判。只看光标之前的文字：提问
    /// 可能盖掉进度条的开头，把它旧的尾巴留在屏幕上。
    #[must_use]
    pub fn cursor_line_progress(&self) -> bool {
        let ledger = &self.ledger;
        if ledger.alt || ledger.addressed {
            return false;
        }
        let Some(line) = ledger
            .row
            .checked_sub(ledger.first)
            .and_then(|at| ledger.rows.get(at))
        else {
            return false;
        };
        let text: String = line
            .cells
            .iter()
            .take(ledger.col)
            .filter(|&&c| c != WIDE_PAD)
            .collect();
        let Some((prefix, percent)) = text
            .trim_end()
            .strip_suffix('%')
            .and_then(|text| text.rsplit_once(char::is_whitespace))
        else {
            return false;
        };
        if !percent.chars().all(|c| c.is_ascii_digit() || c == '.')
            || !percent
                .parse::<f64>()
                .is_ok_and(|n| (0.0..=100.0).contains(&n))
        {
            return false;
        }
        let bar = prefix
            .trim_end()
            .strip_suffix(']')
            .and_then(|text| text.rsplit_once('['))
            .is_some_and(|(_, bar)| {
                bar.chars().count() >= 2
                    && bar
                        .chars()
                        .all(|c| c.is_whitespace() || "#=-_><oOCc.|/\\░▒▓█━─".contains(c))
            });
        let rate = prefix.split_whitespace().any(|part| {
            ["B/s", "KiB/s", "MiB/s", "GiB/s", "kB/s", "MB/s", "GB/s"]
                .iter()
                .any(|unit| part.ends_with(unit))
        });
        bar || rate
    }

    /// 光标：一个绝对行号和列号。
    #[must_use]
    pub fn cursor(&self) -> (usize, usize) {
        (self.ledger.row, self.ledger.col)
    }

    /// 扣住光标所在的行，直到调用方认出回答。回显、换行和之后的日志都不
    /// 算回答了提交的 REPL 求值。可见的屏幕接管会结束扣留。
    pub fn hold_line(&mut self) {
        self.ledger.held = Some(Hold {
            row: self.ledger.row,
            addressed: false,
        });
    }

    /// [`Transcript::hold_line`] 扣住的行是否还在等它的回答？
    #[must_use]
    pub fn line_held(&self) -> bool {
        self.ledger.held.is_some()
    }

    /// 光标是否还停在扣住的那一行上，输入的回显就落在那里。
    #[must_use]
    pub fn cursor_on_held_line(&self) -> bool {
        self.ledger
            .held
            .is_some_and(|held| held.row == self.ledger.row)
    }

    /// 光标之前的文字，保留提示符里的空格。
    #[must_use]
    pub fn cursor_prefix(&self) -> String {
        let ledger = &self.ledger;
        ledger
            .row
            .checked_sub(ledger.first)
            .and_then(|at| ledger.rows.get(at))
            .map(|line| {
                line.cells
                    .iter()
                    .take(ledger.col)
                    .filter(|&&c| c != WIDE_PAD)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// 光标正上方那一条仍保留的行，去掉右空白。
    #[must_use]
    pub fn previous_line(&self) -> Option<String> {
        self.ledger
            .row
            .checked_sub(self.ledger.first + 1)
            .and_then(|at| self.ledger.rows.get(at))
            .map(Line::text)
    }

    /// 调用方认出了它扣住那行的回答。
    pub fn release_line(&mut self) {
        self.ledger.held = None;
    }

    /// 程序现在是否在备用屏上（全屏程序的画布）？
    #[must_use]
    pub fn in_alt_screen(&self) -> bool {
        self.ledger.alt
    }

    /// 自上次查看以来，程序是否绝对定位过屏幕——把光标移到某一行、清屏、
    /// 设置滚动区域？这时行记录就不够用了，会话改显屏幕。
    #[must_use]
    pub fn screen_addressed(&self) -> bool {
        self.ledger.addressed
    }

    /// 自上次查看以来，程序是否**改过它已经写下的东西**——把光标退回
    /// 上面、上下移动（退格、相对移动或列移动、保存的光标），或在其中
    /// 插入、删除字符？接着写、回车、换行、制表，以及进度条重画时的擦除，
    /// 都算普通输出。这决定一个在主屏上画过东西的程序是否还要显示它的
    /// 屏幕（`pty::session`）：全屏程序原地重画，普通命令一行行写。
    #[must_use]
    pub fn edited_in_place(&self) -> bool {
        self.ledger.edited
    }
}

/// `text` 去掉末尾换行（或擦掉的尾巴）留下的空行。
fn trim_trailing_blank_lines(text: &str) -> String {
    text.trim_end_matches(['\n', ' ']).to_string()
}

/// `text` 去掉两端的空行——一次查看拿到的是变了的行，开头一个空行什么
/// 也没说。
fn trim_edges(text: &str) -> String {
    trim_trailing_blank_lines(text.trim_start_matches('\n'))
}

/// 一行的文字，压缩成一次查看比较它时用的值。
fn hash_of(text: &str) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut hasher = std::hash::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// 宽字符的右半边：它占的那一列，自己不装字符。NUL 永远打不出来（它走
/// `execute`，不走 `print`），所以不会和真实内容撞上。
const WIDE_PAD: char = '\0';

/// 两个读者光标之上还保留多少行，好让一次光标上移的重画（多行进度显示、
/// REPL 重刷被折的输入）仍有它想落到的行。
const REACH_BACK_LINES: usize = 64;

/// 每隔这么多列一个制表位——终端的默认值。
const TAB_WIDTH: usize = 8;

/// 自程序上次被输入以来，一行要被多少个突发段重画才算动画：一个是提示符
/// 被重画一次（菜单回答一个键、REPL 在终端查询后重刷），两个才是模式。
pub const ANIMATION_REDRAWS: u32 = 2;

/// 一行：它的各列，以及模型和动画计数对它的了解。
#[derive(Default)]
struct Line {
    /// 每列一个 `char`（宽字符的右半边是 [`WIDE_PAD`]）。
    cells: Vec<char>,
    /// 被打印的文字或换行到达过、之后没被擦掉。仅仅分配不算输出：折叠
    /// 起来的菜单会留下空行。
    live_output: bool,
    /// 自模型上次查看以来被创建或编辑过——它的文字可能和交给模型的不同。
    touched: bool,
    /// 模型上次拿到的这行文字，取过哈希——一次查看交付它之前是 `None`。
    delivered: Option<u64>,
    /// 最后一个编辑它的突发段，好把它在那段之前的文字保留一次。
    edited_in: Option<u64>,
    /// 重画过它的突发段数，记在输入纪元 `epoch` 里。
    redraws: u32,
    epoch: u64,
}

impl Line {
    /// 输出刚到达的一行——下一次查看的新闻。
    fn fresh() -> Self {
        Self {
            touched: true,
            ..Self::default()
        }
    }

    /// 它的文字：去掉宽字符的右半边，去掉右空白。
    fn text(&self) -> String {
        let text: String = self.cells.iter().filter(|&&c| c != WIDE_PAD).collect();
        text.trim_end().to_string()
    }

    /// 自模型上次查看以来程序画过它的话，它的文字——运行中格子流出去的
    /// 内容（[`Transcript::take_stream`]）：按现在的样子，哪怕读起来和那次
    /// 查看时一样。转轮转回模型拿到的那一帧，仍然是正在画的行，下一次
    /// 查看省略它（它只带变了的）不该把屏幕上它清空。
    fn painted(&self) -> Option<String> {
        self.touched.then(|| self.text())
    }
}

/// 一行被扣住等回答（[`Transcript::hold_line`]）。
#[derive(Clone, Copy)]
struct Hold {
    /// 它的行号（绝对）。
    row: usize,
    /// 扣住之后出现过绝对定位：接下来画的东西就算回答，不管行把它放在
    /// 哪里。
    addressed: bool,
}

/// 解析器驱动的行模型：行按绝对行号寻址（`first` 是 `rows[0]` 的绝对
/// 行号），两个读者的光标，以及区分重画与书写的突发段。
#[derive(Default)]
struct Ledger {
    rows: VecDeque<Line>,
    /// `rows[0]` 的绝对行号——它前面放掉了多少行。
    first: usize,
    /// 光标：绝对行号和列号。
    row: usize,
    col: usize,
    /// 自上次纵向移动以来被可见文字写过的行。回到旧插入点却不写，不算
    /// 重画。
    last_written: Option<usize>,
    /// 保存的光标（`ESC 7`、`CSI s`、进入备用屏）。
    saved: Option<(usize, usize)>,
    /// 模型的光标：它之前的行里没有模型还没拿到的东西——上次查看时光标
    /// 所在的行，或此后碰过的第一行（若更早）。
    look: usize,
    /// 流的光标：还没被取走的第一行。
    commit: usize,
    /// 自模型上次查看以来有内容变过吗？
    dirty: bool,
    /// 模型还没读、就被保留上限放掉的行。
    omitted: usize,
    /// 在备用屏上——内容只归屏幕视图。
    alt: bool,
    /// 自上次查看以来见过绝对定位。
    addressed: bool,
    /// 自上次查看以来见过原地编辑
    /// （[`Transcript::edited_in_place`]）。
    edited: bool,
    /// 当前突发段（[`Transcript::new_burst`]）。
    burst: u64,
    /// 当前突发段编辑过的、之前有文字的行，连同那段文字的哈希——关闭
    /// 突发段时拿来比较。
    burst_before: Vec<(usize, u64)>,
    /// 输入纪元（[`Transcript::new_input`]）。
    epoch: u64,
    /// 自程序上次被输入以来打印过可见文字
    /// （[`Transcript::answered`]）。
    drawn: bool,
    /// 一行在等它的回答（[`Transcript::hold_line`]）。
    held: Option<Hold>,
    /// 屏幕高度：光标最多回退这么远，所以最后 `reach` 行以上的行再也不会
    /// 变。
    reach: usize,
    /// 流的光标（[`Transcript::take_stream`]）：它还没定稿的第一行。
    stream_from: usize,
    /// 自上次查看以来流已定稿过一行——从那以后空行算正文的一部分，而不是
    /// 开头的空隙。
    stream_started: bool,
    /// 字符集——用 DEC 线绘制画的框读出来就是框
    /// （[`crate::pty::charset`]）。
    charsets: Charsets,
    /// 插入模式（IRM）：字符把这一行余下的内容往右推。
    insert: bool,
    /// 最后打印的字符——REP（`CSI n b`）重复它。
    last: Option<char>,
    /// 换行也回到最左边（新行模式）——经过管道的输出
    /// （[`Transcript::for_pipe`]）。
    newline: bool,
}

impl Ledger {
    /// 最后一条保留行之后的绝对行号（光标那一行总是存在）。
    fn end(&self) -> usize {
        (self.first + self.rows.len()).max(self.row + 1)
    }

    /// 仍在光标可达范围内的第一行——屏幕顶部，从最后一行往回数。
    fn reach_top(&self) -> usize {
        (self.first + self.rows.len())
            .saturating_sub(self.reach)
            .max(self.first)
    }

    /// 收集模型还没拿到的改动：从查看光标开始，逐个取走 `touched` 标记，
    /// 文字与上次交付的不同才收进来。
    fn collect_changed(&mut self) -> Vec<String> {
        let mut changed = Vec::new();
        let start = self.look.max(self.first) - self.first;
        for line in self.rows.iter_mut().skip(start) {
            if !std::mem::take(&mut line.touched) {
                continue;
            }
            let text = line.text();
            let hash = hash_of(&text);
            if line.delivered != Some(hash) {
                line.delivered = Some(hash);
                changed.push(text);
            }
        }
        changed
    }

    /// 确保绝对行号 `index` 存在，缺的（连同它之前的）按新行创建。
    fn materialize(&mut self, index: usize) {
        while self.first + self.rows.len() <= index {
            self.look = self.look.min(self.first + self.rows.len());
            self.rows.push_back(Line::fresh());
            self.dirty = true;
        }
    }

    /// 光标那一行，供编辑（[`touch_row`](Self::touch_row)）。
    fn current(&mut self) -> &mut Vec<char> {
        self.touch_row(self.row)
    }

    /// 绝对行号 `index` 那一行，供编辑：缺了就建，这一突发段第一次编辑
    /// 它时留下它之前的文字，并标给下一次查看。
    fn touch_row(&mut self, index: usize) -> &mut Vec<char> {
        self.materialize(index);
        self.look = self.look.min(index);
        self.dirty = true;
        let line = &mut self.rows[index - self.first];
        line.touched = true;
        if line.edited_in != Some(self.burst) {
            line.edited_in = Some(self.burst);
            let before = line.text();
            if !before.is_empty() {
                self.burst_before.push((index, hash_of(&before)));
            }
        }
        &mut line.cells
    }

    /// 关闭当前突发段：它把某行改成与更早一段留下的文字不同，就算多一次
    /// 重画。
    fn close_burst(&mut self) {
        for (index, before) in std::mem::take(&mut self.burst_before) {
            let Some(line) = index
                .checked_sub(self.first)
                .and_then(|at| self.rows.get_mut(at))
            else {
                continue;
            };
            if hash_of(&line.text()) != before {
                if line.epoch != self.epoch {
                    line.epoch = self.epoch;
                    line.redraws = 0;
                }
                line.redraws += 1;
            }
        }
    }

    /// 绝对行号 `start..end` 的文字，用换行连起来。
    fn render(&self, start: usize, end: usize) -> String {
        let mut out = String::new();
        for absolute in start..end {
            if absolute > start {
                out.push('\n');
            }
            if let Some(line) = absolute
                .checked_sub(self.first)
                .and_then(|index| self.rows.get(index))
            {
                out.push_str(&line.text());
            }
        }
        out
    }

    /// 放掉谁也读不到的东西，以及超过保留上限的最旧行（模型没读的也
    /// 计数）。
    fn forget(&mut self) {
        let floor = self
            .look
            .min(self.commit)
            .min(self.row)
            .saturating_sub(REACH_BACK_LINES);
        while self.first < floor && !self.rows.is_empty() {
            self.drop_oldest();
        }
        while self.rows.len() > MAX_RETAINED_LINES {
            self.drop_oldest();
        }
    }

    fn drop_oldest(&mut self) {
        if self.rows.pop_front().is_some_and(|line| line.touched) {
            self.omitted += 1;
        }
        self.first += 1;
        self.look = self.look.max(self.first);
        self.commit = self.commit.max(self.first);
        self.stream_from = self.stream_from.max(self.first);
        self.row = self.row.max(self.first);
        if let Some((row, _)) = &mut self.saved {
            *row = (*row).max(self.first);
        }
    }

    /// 像终端那样把 `c` 放到光标处：覆盖，缺口补空格，压在宽字符哪一半上
    /// 就把另一半也清掉。
    fn place(&mut self, c: char) {
        let width = c.width().unwrap_or(0);
        if width == 0 || self.col + width > MAX_LINE_CHARS {
            return;
        }
        let col = self.col;
        let line = self.current();
        if line.len() < col + width {
            line.resize(col + width, ' ');
        }
        break_wide(line, col);
        break_wide(line, col + width - 1);
        line[col] = c;
        if width == 2 {
            line[col + 1] = WIDE_PAD;
        }
        self.col += width;
        if !c.is_whitespace() {
            self.last_written = Some(self.row);
            self.rows[self.row - self.first].live_output = true;
        }
        self.dirty = true;
    }

    /// 在光标处写 `c`——插入模式下先腾出地方。
    fn output(&mut self, c: char) {
        if self.insert {
            self.open_space(c.width().unwrap_or(0));
        }
        self.place(c);
    }

    /// 换行：下移一行，到末尾时创建它——既然可能多了一行，就把保留上限
    /// 应用一次。
    fn feed_line(&mut self) {
        self.last_written = None;
        self.row += 1;
        self.materialize(self.row);
        self.rows[self.row - self.first].live_output = true;
        self.forget();
    }

    /// 把光标上移（负数）或下移 `n` 行，不越过第一条保留行，也不越过
    /// 最后一行。
    fn step_rows(&mut self, delta: isize) {
        let last = self.end() - 1;
        let target = self.row.saturating_add_signed(delta);
        let row = target.clamp(self.first, last);
        if row != self.row {
            self.last_written = None;
        }
        self.row = row;
    }

    /// 行内擦除：0 光标→行尾，1 行首→光标，2 整行。
    fn erase_line(&mut self, mode: u16) {
        let col = self.col;
        let line = self.current();
        match mode {
            0 => {
                break_wide(line, col);
                line.truncate(col);
            }
            1 => {
                let upto = (col + 1).min(line.len());
                break_wide(line, col);
                line[..upto].fill(' ');
            }
            _ => line.clear(),
        }
        self.forget_erased();
        self.dirty = true;
    }

    /// 擦除可能让一条保留行不再有输出。这和分配分开算：新写的换行仍然
    /// 是活的边界。
    fn forget_erased(&mut self) {
        let line = &mut self.rows[self.row - self.first];
        if line
            .cells
            .iter()
            .all(|c| c.is_whitespace() || *c == WIDE_PAD)
        {
            line.live_output = false;
        }
    }

    /// 整屏擦除。这里只有“光标到末尾”算行编辑（REPL 在重画的提示符下面
    /// 清屏、菜单准备重画选项）——下面的行像屏幕上一样变空，之后重画上去
    /// 的内容才和原来的比较；“行首到光标”把光标之前的行清空；其余清的是
    /// *屏幕*，归屏幕视图管。
    fn erase_display(&mut self, mode: u16) {
        match mode {
            0 => {
                self.erase_line(0);
                for index in self.row + 1..self.first + self.rows.len() {
                    self.touch_row(index).clear();
                    self.rows[index - self.first].live_output = false;
                }
            }
            1 => self.erase_line(1),
            _ => self.addressed = true,
        }
        self.dirty = true;
    }

    /// 删除光标处的 `n` 个字符，把这一行余下的往左拉。
    fn close_gap(&mut self, n: usize) {
        let col = self.col;
        let line = self.current();
        if col < line.len() {
            break_wide(line, col);
            let end = (col + n).min(line.len());
            break_wide(line, end);
            line.drain(col..end);
            self.dirty = true;
            self.forget_erased();
        }
    }

    /// 在光标处插入 `n` 个空格，把余下的往右推。
    fn open_space(&mut self, n: usize) {
        let col = self.col;
        let line = self.current();
        if col < line.len() {
            break_wide(line, col);
            let n = n.min(MAX_LINE_CHARS.saturating_sub(line.len()));
            line.splice(col..col, std::iter::repeat_n(' ', n));
            self.dirty = true;
        }
    }

    /// 从光标起原地清空 `n` 个字符。
    fn blank_chars(&mut self, n: usize) {
        let col = self.col;
        let line = self.current();
        if col < line.len() {
            let end = (col + n).min(line.len());
            break_wide(line, col);
            break_wide(line, end.saturating_sub(1));
            line[col..end].fill(' ');
            self.dirty = true;
            self.forget_erased();
        }
    }

    fn stash_cursor(&mut self) {
        self.saved = Some((self.row, self.col));
    }

    fn unstash_cursor(&mut self) {
        if let Some((row, col)) = self.saved {
            if row.max(self.first) != self.row {
                self.last_written = None;
            }
            self.row = row.max(self.first);
            self.col = col;
        }
    }

    /// 绝对定位：归屏幕视图跟随；对扣住的行来说，之后画的东西就算回答，
    /// 不管行把它放在哪里（[`Transcript::hold_line`]）。
    fn note_addressing(&mut self) {
        self.addressed = true;
        if let Some(held) = &mut self.held {
            held.addressed = true;
        }
    }

    /// 屏幕接管结束之后出现的可见文字才算结束扣留。普通输出可能只是同一
    /// 次求值还在跑时的诊断。
    fn note_drawing(&mut self) {
        if let Some(held) = self.held
            && (self.alt || held.addressed)
        {
            self.held = None;
        }
    }

    /// DECSET/DECRST：这里只有备用屏相关模式要紧——1049 进的时候保存
    /// 光标、出的时候恢复，和它描述的终端一样。
    fn screen_mode(&mut self, params: &vte::Params, set: bool) {
        for mode in params.iter().filter_map(|p| p.first().copied()) {
            if matches!(mode, 1049 | 1047 | 47) {
                if set && !self.alt {
                    if mode == 1049 {
                        self.stash_cursor();
                    }
                    self.alt = true;
                } else if !set && self.alt {
                    self.alt = false;
                    if mode == 1049 {
                        self.unstash_cursor();
                    }
                }
            }
        }
    }
}

/// `row` 的第 `col` 列若是宽字符的一半，两半一起清空——终端被写到其中
/// 一半时就是这样。
fn break_wide(row: &mut [char], col: usize) {
    let Some(&cell) = row.get(col) else {
        return;
    };
    if cell == WIDE_PAD {
        row[col] = ' ';
        if col > 0 {
            row[col - 1] = ' ';
        }
    } else if row.get(col + 1) == Some(&WIDE_PAD) {
        row[col] = ' ';
        row[col + 1] = ' ';
    }
}

/// 序列的第一个参数；缺省或为零时用 `default`——ECMA-48 对计数和位置的
/// 规则。
fn param_or(params: &vte::Params, default: u16) -> u16 {
    match params.iter().next().and_then(|p| p.first().copied()) {
        None | Some(0) => default,
        Some(n) => n,
    }
}

/// 会把光标挪回已写内容上的动作——算原地编辑。
const EDITING: [char; 14] = [
    'G', '`', 'C', 'a', 'D', 'A', 'B', 'e', 'E', 'F', 'P', '@', 'X', 's',
];

impl vte::Perform for Ledger {
    fn print(&mut self, c: char) {
        let c = self.charsets.map(c);
        self.last = Some(c);
        self.drawn |= !c.is_whitespace();
        if !c.is_whitespace() {
            self.note_drawing();
        }
        if !self.alt {
            self.output(c);
        }
    }

    fn execute(&mut self, byte: u8) {
        if self.charsets.execute(byte) || self.alt {
            return;
        }
        match byte {
            b'\n' | 0x0b | 0x0c => {
                if self.newline {
                    self.col = 0;
                }
                self.feed_line();
            }
            b'\r' => self.col = 0,
            0x08 => {
                self.col = self.col.saturating_sub(1);
                self.edited = true;
            }
            b'\t' => self.col = ((self.col / TAB_WIDTH + 1) * TAB_WIDTH).min(MAX_LINE_CHARS),
            _ => {}
        }
    }

    fn csi_dispatch(
        &mut self,
        params: &vte::Params,
        intermediates: &[u8],
        _ignore: bool,
        action: char,
    ) {
        if intermediates.first() == Some(&b'?') {
            match action {
                'h' => self.screen_mode(params, true),
                'l' => self.screen_mode(params, false),
                _ => {}
            }
            return;
        }
        if self.alt || !intermediates.is_empty() {
            return;
        }
        let n = usize::from(param_or(params, 1));
        if EDITING.contains(&action) {
            self.edited = true;
        }
        match action {
            // REP：上一个字符再写 `n` 次。
            'b' => self.repeat(n),
            // 插入模式（IRM，模式 4）开或关。
            'h' | 'l' if params.iter().any(|p| p.first() == Some(&4)) => {
                self.insert = action == 'h';
            }
            'K' => self.erase_line(param_or(params, 0)),
            'J' => self.erase_display(param_or(params, 0)),
            'G' | '`' => self.col = n - 1,
            'C' | 'a' => self.col = (self.col + n).min(MAX_LINE_CHARS),
            'D' => self.col = self.col.saturating_sub(n),
            'A' => self.step_rows(-(n as isize)),
            'B' | 'e' => self.step_rows(n as isize),
            'E' => {
                self.step_rows(n as isize);
                self.col = 0;
            }
            'F' => {
                self.step_rows(-(n as isize));
                self.col = 0;
            }
            'H' | 'f' => self.jump(params),
            'd' | 'r' | 'S' | 'T' | 'L' | 'M' => self.note_addressing(),
            'P' => self.close_gap(n),
            '@' => self.open_space(n),
            'X' => self.blank_chars(n),
            's' => self.stash_cursor(),
            'u' => self.unstash_cursor(),
            _ => {}
        }
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], _ignore: bool, byte: u8) {
        if let [slot] = intermediates
            && self.charsets.designate(*slot, byte)
        {
            return;
        }
        if byte == b'c' && intermediates.is_empty() {
            self.charsets = Charsets::default();
            self.insert = false;
        }
        if self.alt || !intermediates.is_empty() {
            return;
        }
        if matches!(byte, b'7' | b'8' | b'M') {
            self.edited = true;
        }
        match byte {
            b'7' => self.stash_cursor(),
            b'8' => self.unstash_cursor(),
            b'M' => self.step_rows(-1),
            b'D' => self.feed_line(),
            b'E' => {
                self.col = 0;
                self.feed_line();
            }
            b'c' => {
                self.note_addressing();
                self.col = 0;
                self.feed_line();
            }
            _ => {}
        }
    }
}

impl Ledger {
    /// REP：最后打印的字符再写 `n` 次（有界）。
    fn repeat(&mut self, n: usize) {
        let Some(c) = self.last else {
            return;
        };
        self.drawn |= !c.is_whitespace();
        for _ in 0..n.min(MAX_LINE_CHARS) {
            self.output(c);
        }
        if !c.is_whitespace() {
            self.note_drawing();
        }
    }

    /// CUP/HVP：绝对定位。列仍然落在手头这一行上，行号交给屏幕视图去
    /// 兑现。
    fn jump(&mut self, params: &vte::Params) {
        let col = params
            .iter()
            .nth(1)
            .and_then(|p| p.first().copied())
            .filter(|&c| c > 0)
            .unwrap_or(1);
        self.col = usize::from(col) - 1;
        self.note_addressing();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一份 transcript，喂入 `bytes`。
    fn read(bytes: &[u8]) -> Transcript {
        let mut transcript = Transcript::new();
        transcript.feed(bytes);
        transcript
    }

    /// 喂入 `bytes` 之后模型看到的新文字。
    fn look(bytes: &[u8]) -> String {
        read(bytes).take_update().text
    }

    /// 取一次流，拆成 `(settled, live)`。
    fn split_stream(transcript: &mut Transcript) -> (String, String) {
        let Stream { settled, live } = transcript.take_stream();
        (settled, live)
    }

    #[test]
    fn answers_need_visible_text_after_the_keys() {
        let mut log = read(b"Password: ");
        log.new_input();
        assert!(!log.answered());
        // sudo 光秃秃的换行，以及什么也不画的转义。
        log.feed(b"\r\n\x1b[0m\x1b[?25h\t ");
        assert!(!log.answered());
        log.feed(b"Sorry, try again.\r\n");
        assert!(log.answered());
        log.new_input();
        assert!(!log.answered(), "new keys wait for an answer of their own");
        // 全屏程序画的东西也算回答。
        log.feed(b"\x1b[?1049hq");
        assert!(log.answered());
    }

    #[test]
    fn plain_lines_read_back() {
        assert_eq!(look(b"hello\r\nworld\r\n"), "hello\nworld");
    }

    #[test]
    fn a_pipe_line_feed_returns_to_the_left_edge() {
        // 后台跑的 `python3 -m http.server`：没有终端把它的 `\n` 变成
        // `\r\n`，若按终端的换行来读，每一行都从上一行结束的地方开始。
        let mut log = Transcript::for_pipe();
        log.feed(b"\"GET / HTTP/1.1\" 200 -\nServing HTTP ...\n\nexiting.\n");
        assert_eq!(
            log.take_update().text,
            "\"GET / HTTP/1.1\" 200 -\nServing HTTP ...\n\nexiting."
        );
        log.feed(b"a\x0bb\x0cc\r\n");
        assert_eq!(
            log.take_update().text,
            "a\nb\nc",
            "VT and FF feed lines too"
        );
        // 终端的换行照旧保留列。
        assert_eq!(look(b"ab\ncd\r\n"), "ab\n  cd");
    }

    #[test]
    fn carriage_return_keeps_the_last_progress_frame() {
        assert_eq!(
            look(b"Downloading 10%\rDownloading 50%\rDownloading 100%\r\ndone\r\n"),
            "Downloading 100%\ndone"
        );
    }

    #[test]
    fn a_short_overwrite_leaves_the_tail_unless_erased() {
        assert_eq!(look(b"abcdef\rxy\r\n"), "xycdef", "a terminal's own rule");
        assert_eq!(look(b"abcdef\rxy\x1b[K\r\n"), "xy");
        assert_eq!(look(b"abcdef\x1b[3D\x1b[1K\r\n"), "    ef");
        assert_eq!(look(b"abcdef\x1b[2K\rz\r\n"), "z");
    }

    #[test]
    fn backspace_steps_back_over_what_it_overwrites() {
        assert_eq!(look(b"abc\x08\x08XY\r\n"), "aXY");
        // `man` 的叠打加粗：字母、退格、再来一遍。
        assert_eq!(look(b"N\x08NA\x08AM\x08ME\x08E\r\n"), "NAME");
    }

    #[test]
    fn styling_titles_and_links_disappear() {
        assert_eq!(look(b"\x1b[1;31mred\x1b[0m plain\r\n"), "red plain");
        assert_eq!(look(b"\x1b]0;my title\x07text\r\n"), "text");
        assert_eq!(
            look(b"\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\\r\n"),
            "link"
        );
        assert_eq!(look(b"\x1bP1$r0m\x1b\\after\r\n"), "after", "a DCS reply");
    }

    #[test]
    fn a_node_prompt_redraw_reads_as_prompt_and_input() {
        let bytes = b"Welcome\r\n\x1b[1G\x1b[0J> \x1b[3Glet x = 1\r\r\n\x1b[90mundefined\x1b[39m\r\n\x1b[1G\x1b[0J> \x1b[3G";
        assert_eq!(look(bytes), "Welcome\n> let x = 1\nundefined\n>");
    }

    #[test]
    fn column_moves_and_edits_stay_within_the_line() {
        assert_eq!(look(b"abc\x1b[1Gz\r\n"), "zbc", "CHA");
        assert_eq!(look(b"abc\x1b[2DZ\r\n"), "aZc", "CUB");
        assert_eq!(look(b"a\x1b[3Cb\r\n"), "a   b", "CUF pads");
        assert_eq!(look(b"abcdef\x1b[1G\x1b[2P\r\n"), "cdef", "DCH");
        assert_eq!(look(b"abc\x1b[1G\x1b[2@\r\n"), "  abc", "ICH");
        assert_eq!(look(b"abcdef\x1b[2G\x1b[3X\r\n"), "a   ef", "ECH");
    }

    #[test]
    fn line_drawing_reads_as_its_box_characters() {
        // 主屏上的 `pstree`、`dialog`：DEC 线绘制字符集，G0 指定或 G1 移入。
        assert_eq!(
            look(b"\x1b(0tqq\x1b(B init\r\n\x1b(0mqq\x1b(B sh\r\n"),
            "├── init\n└── sh"
        );
        assert_eq!(look(b"\x1b)0a\x0eqq\x0fb\r\n"), "a──b");
    }

    #[test]
    fn rep_repeats_the_last_character() {
        // REP，ncurses 写一串相同字符的办法。
        assert_eq!(look(b"ab\x1b[3bc\r\n"), "abbbbc");
        assert_eq!(look(b"\x1b(0q\x1b[4b\x1b(B\r\n"), "─────");
        assert_eq!(look(b"x\x1b[b\r\n"), "xx", "a count of one by default");
    }

    #[test]
    fn insert_mode_shifts_the_line_right() {
        assert_eq!(look(b"world\r\x1b[4hhello \x1b[4l\r\n"), "hello world");
        assert_eq!(
            look(b"world\r\x1b[4hX\x1b[4lY\r\n"),
            "XYorld",
            "insert mode off: Y overwrites"
        );
    }

    #[test]
    fn a_tab_advances_to_the_next_stop() {
        assert_eq!(look(b"a\tb\r\n"), "a       b");
        assert_eq!(look(b"12345678\tx\r\n"), "12345678        x");
    }

    #[test]
    fn cursor_up_lets_a_multiline_display_redraw() {
        let bytes = b"a: 0%\r\nb: 0%\r\n\x1b[2A\ra: 50%\x1b[K\r\nb: 50%\x1b[K\r\n";
        assert_eq!(look(bytes), "a: 50%\nb: 50%");
        // 保存/恢复光标做同一件事。
        let bytes = b"x\r\n\x1b7one\r\ntwo\x1b8ONE\r\n";
        assert_eq!(look(bytes), "x\nONE\ntwo");
    }

    #[test]
    fn wide_characters_take_two_columns() {
        assert_eq!(look("日本\r\n".as_bytes()), "日本");
        // 覆盖宽字符的一半会清掉另一半。
        assert_eq!(look("日本\rx\r\n".as_bytes()), "x 本");
        assert_eq!(look("日本\x1b[2Gx\r\n".as_bytes()), " x本");
    }

    #[test]
    fn a_character_split_between_chunks_survives() {
        let mut log = Transcript::new();
        log.feed(b"\xe6\x97");
        log.feed(b"\xa5\r\n");
        assert_eq!(log.take_update().text, "日");
    }

    #[test]
    fn an_escape_sequence_split_between_chunks_survives() {
        let mut log = Transcript::new();
        log.feed(b"red\x1b[3");
        log.feed(b"1m text\r\n");
        assert_eq!(log.take_update().text, "red text");
    }

    #[test]
    fn a_look_starts_where_the_previous_look_ended() {
        // 模型回答过的提示符会带着回显一起回来——这是终端记录，不是碎片。
        let mut log = read(b"Python 3.11\r\n>>> ");
        assert_eq!(log.take_update().text, "Python 3.11\n>>>");
        log.feed(b"print(1)\r\n1\r\n>>> ");
        assert_eq!(log.take_update().text, ">>> print(1)\n1\n>>>");
    }

    #[test]
    fn a_look_with_nothing_new_is_empty() {
        let mut log = read(b"$ ");
        assert_eq!(log.take_update().text, "$");
        assert_eq!(log.take_update(), Update::default(), "nothing changed");
    }

    #[test]
    fn a_finished_line_is_not_repeated() {
        let mut log = read(b"one\r\n");
        assert_eq!(log.take_update().text, "one");
        log.feed(b"two\r\n");
        assert_eq!(log.take_update().text, "two");
    }

    #[test]
    fn a_look_repeats_only_changed_lines() {
        // pacman 的下载条：完成的停在那里，光标停在还在动的那条上原地重画。
        let mut log = read(b" core     100%\r\n extra      10%\r\n multilib 100%\r\n");
        assert_eq!(
            log.take_update().text,
            " core     100%\n extra      10%\n multilib 100%"
        );
        log.feed(b"\x1b[2F extra      50%\r");
        assert_eq!(
            log.take_update().text,
            " extra      50%",
            "the bar above the previous look's cursor, and only it"
        );
        log.feed(b" extra     100%\r");
        assert_eq!(
            log.take_update().text,
            " extra     100%",
            "not the unchanged bar below the cursor"
        );
    }

    #[test]
    fn an_unchanged_repaint_is_not_repeated() {
        let mut log = read(b"$ ");
        assert_eq!(log.take_update().text, "$");
        log.feed(b"\r\x1b[K$ ");
        assert_eq!(log.take_update(), Update::default());
    }

    #[test]
    fn a_held_line_keeps_its_echo_and_waits() {
        // Node 的 REPL，在它的提示符处输入：它回显的那一行（连同灰色的
        // 提示）是这一行自己的；Enter 那个光秃秃的换行不算回答。调用方
        // 认的是“结果 + 提示符”。
        let mut log = read(b"> ");
        log.hold_line();
        assert!(log.line_held());
        log.feed(b"aw\x1b[90mait\x1b[39m\x1b[5G\x1b[0Kait x\r\r\n");
        assert!(log.line_held(), "the echo and the Enter's line break");
        log.feed(b"\x1b[J\x1b[0m\t ");
        assert!(log.line_held(), "escapes and blanks that draw nothing");
        log.feed(b"\x1b[90mundefined\x1b[39m\r\n> ");
        assert!(log.line_held());
        assert!(!log.cursor_on_held_line());
        assert_eq!(log.cursor_prefix(), "> ");
        assert_eq!(log.previous_line().as_deref(), Some("         undefined"));
        log.release_line();
        assert!(!log.line_held());
        // 备用屏上的文字也算回答——程序把屏幕接管了。
        let mut log = read(b"> ");
        log.hold_line();
        log.feed(b"vim x\r\n\x1b[?1049hx");
        assert!(!log.line_held());
        // 绝对定位之后画的文字也算，哪怕落在这一行自己的行上。
        let mut log = read(b"> ");
        log.hold_line();
        log.feed(b"ls\r\n\x1b[1A\x1b[1;1H");
        assert!(log.line_held(), "moved, drew nothing");
        log.feed(b"x");
        assert!(!log.line_held());
    }

    #[test]
    fn logs_do_not_settle_a_held_line() {
        let mut log = read(b"> ");
        log.hold_line();
        log.feed(b"await x\r\r\nstarting\r\ntick\r\n");
        assert!(log.line_held(), "ordinary logs do not settle an evaluation");
    }

    #[test]
    fn absolute_or_scrolling_controls_address_a_held_line() {
        for control in b"drSTLM" {
            let mut log = read(b"> ");
            log.hold_line();
            log.feed(&[0x1b, b'[', b'1', *control]);
            assert!(log.line_held(), "moving alone draws no answer");
            log.feed(b"screen");
            assert!(!log.line_held(), "screen takeover after {control}");
        }
    }

    #[test]
    fn a_redrawn_block_below_an_erase_repeats_only_changes() {
        // 方向键菜单回答一个键：退回选项上方，清掉下面，带着移动的高亮
        // 重画一遍。
        let mut log = read(b"? Pick one\r\n> Apple\r\n  Banana\r\n  Cherry\r\n");
        let _ = log.take_update();
        log.feed(b"\x1b[3F\x1b[J  Apple\r\n> Banana\r\n  Cherry\r\n");
        assert_eq!(log.take_update().text, "  Apple\n> Banana");
    }

    #[test]
    fn blank_lines_inside_stay_but_none_lead() {
        assert_eq!(look(b"a\r\n\r\nb\r\n"), "a\n\nb");
        let mut log = read(b"one\r\n");
        let _ = log.take_update();
        log.feed(b"\r\n\r\ntwo\r\n");
        assert_eq!(log.take_update().text, "two");
    }

    #[test]
    fn the_stream_settles_what_scrolled_away() {
        // 三行高的屏幕：光标最多回退两行，再往上就定稿了——流一次、追加——
        // 而范围内的内容还可能重画，整块替换。
        let mut log = Transcript::with_reach(3);
        log.feed(b"one\r\ntwo\r\n");
        assert_eq!(
            split_stream(&mut log),
            (String::new(), "one\ntwo".to_string())
        );
        log.feed(b"three\r\nfour\r\n");
        assert_eq!(
            split_stream(&mut log),
            ("one\ntwo\n".to_string(), "three\nfour".to_string())
        );
        // 范围内的重画只改 live。
        log.feed(b"\x1b[1F four!\r\n");
        assert_eq!(
            split_stream(&mut log),
            (String::new(), "three\n four!".to_string())
        );
        assert_eq!(
            split_stream(&mut log),
            (String::new(), "three\n four!".to_string())
        );
    }

    #[test]
    fn the_stream_carries_only_what_was_drawn_since_the_look() {
        // pacman 的下载条：查看把三条都交给了模型；之后流只显示 pacman
        // 重画的那条，没碰过的不出现。
        let mut log = read(b" core     100%\r\n extra      10%\r\n multilib 100%\r\n");
        let _ = log.take_update();
        assert_eq!(split_stream(&mut log), (String::new(), String::new()));
        log.feed(b"\x1b[2F extra      50%\r");
        assert_eq!(
            split_stream(&mut log),
            (String::new(), " extra      50%".to_string())
        );
        log.feed(b" extra     100%\r");
        assert_eq!(
            split_stream(&mut log),
            (String::new(), " extra     100%".to_string())
        );
        assert_eq!(log.take_update().text, " extra     100%");
    }

    #[test]
    fn a_line_drawn_back_to_the_look_frame_stays_live() {
        // npm 的转轮——`⠋⠙⠹…`，每 80 ms 一帧，每帧一个回车、一次擦除和
        // 那个字形——转回模型那次查看拿到的帧。程序还在画这一行：把它当
        // 旧闻丢掉会让运行中的格子每个周期空一次，闪回 `Running…`，盒子
        // 上下各挪一行。
        let mut log = read("installing\r\n⠙".as_bytes());
        let _ = log.take_update();
        log.feed("\x1b[1G\x1b[0K⠹".as_bytes());
        assert_eq!(split_stream(&mut log), (String::new(), "⠹".to_string()));
        log.feed("\x1b[1G\x1b[0K⠙".as_bytes());
        assert_eq!(
            split_stream(&mut log),
            (String::new(), "⠙".to_string()),
            "the frame the look saw is still the line being drawn"
        );
        assert_eq!(
            log.take_update().text,
            "",
            "the model is still not told twice: its look carries what changed"
        );
    }

    #[test]
    fn a_settled_line_is_never_streamed_twice() {
        let mut log = Transcript::with_reach(2);
        log.feed(b"\r\na\r\nb\r\nc\r\n");
        let (settled, live) = split_stream(&mut log);
        assert_eq!(settled, "a\nb\n", "no blank line leads the stream");
        assert_eq!(live, "c");
        log.feed(b"d\r\n");
        assert_eq!(split_stream(&mut log), ("c\n".to_string(), "d".to_string()));
        assert_eq!(log.take_update().text, "a\nb\nc\nd");
        log.feed(b"e\r\n");
        assert_eq!(
            split_stream(&mut log),
            (String::new(), "e".to_string()),
            "the look delivered `d`: settling it later streams nothing"
        );
    }

    #[test]
    fn two_bursts_redrawing_a_line_make_it_animated() {
        let mut log = read(b" 10% [#---] ");
        assert!(!log.cursor_line_animated(), "a fresh line");
        log.new_burst();
        log.feed(b"\r 20% [##--] ");
        assert!(!log.cursor_line_animated(), "one redraw is no pattern yet");
        log.new_burst();
        log.feed(b"\r 30% [###-] ");
        assert!(log.cursor_line_animated());
        log.new_burst();
        log.feed(b"\r\nContinue? [Y/n] ");
        assert!(!log.cursor_line_animated(), "a fresh line after it is not");
    }

    #[test]
    fn a_line_growing_across_bursts_is_animated() {
        let mut log = read(b"Downloading .");
        for _ in 0..2 {
            log.new_burst();
            log.feed(b".");
        }
        assert!(log.cursor_line_animated());
    }

    #[test]
    fn one_burst_or_unchanged_repaints_are_not_animation() {
        let mut log = Transcript::new();
        log.feed(b"Na");
        log.feed(b"me? ");
        log.feed(b"\rName? ");
        assert!(
            !log.cursor_line_animated(),
            "one burst, however many writes"
        );
        for _ in 0..3 {
            log.new_burst();
            log.feed(b"\r\x1b[KName? ");
        }
        assert!(!log.cursor_line_animated(), "repainted, never changed");
    }

    #[test]
    fn typing_restarts_the_redraw_count() {
        // 菜单每收到一个键就挪一次高亮：只有没人要的重画才算动画。
        let mut log = read(b"? Pick: Apple");
        for fruit in ["Banana", "Cherry"] {
            log.new_burst();
            log.feed(format!("\r? Pick: {fruit}").as_bytes());
        }
        assert!(log.cursor_line_animated());
        log.new_input();
        log.feed(b"\r? Pick: Durian");
        assert!(!log.cursor_line_animated(), "one redraw since the key");
    }

    #[test]
    fn the_alternate_screen_belongs_to_the_screen_view() {
        let mut log = read(b"before\r\n\x1b[?1049h\x1b[H\x1b[2Jvim stuff");
        assert!(log.in_alt_screen());
        log.feed(b"\x1b[?1049lafter\r\n");
        assert!(!log.in_alt_screen());
        assert_eq!(log.take_update().text, "before\nafter");
    }

    #[test]
    fn absolute_addressing_is_noticed_until_the_next_look() {
        let mut log = read(b"plain\r\n");
        assert!(!log.screen_addressed());
        log.feed(b"\x1b[5;10Hx");
        assert!(log.screen_addressed());
        let _ = log.take_update();
        assert!(!log.screen_addressed(), "a look resets it");
        log.feed(b"\x1b[H\x1b[2J");
        assert!(log.screen_addressed(), "clearing the display counts");
        let _ = log.take_update();
        log.feed(b"\x1b[3;20r");
        assert!(log.screen_addressed(), "a scroll region counts");
        let _ = log.take_update();
        log.feed(b"\x1b[?1049h\x1b[5;10Hx\x1b[?1049l");
        assert!(
            !log.screen_addressed(),
            "the alternate screen's own addressing is the screen view's business"
        );
    }

    #[test]
    fn in_place_edits_are_noticed_until_the_next_look() {
        let mut log = read(b"plain lines\r\n\tand a tab\r\n");
        assert!(
            !log.edited_in_place(),
            "writing, returns and line feeds are plain"
        );
        log.feed(b"abc\x08x");
        assert!(
            log.edited_in_place(),
            "a backspace moves back over the text"
        );
        let _ = log.take_update();
        assert!(!log.edited_in_place(), "a look resets it");
        for edit in [
            &b"\x1b[3D"[..],
            b"\x1b[2A",
            b"\x1b[5G",
            b"\x1b[2P",
            b"\x1b[4X",
            b"\x1b[@",
            b"\x1b7",
            b"\x1bM",
        ] {
            log.feed(edit);
            assert!(log.edited_in_place(), "{edit:?}");
            let _ = log.take_update();
        }
        log.feed(b"\rDownloading 50%\x1b[K\r\n");
        assert!(
            !log.edited_in_place(),
            "a return and an erase are a progress bar's own"
        );
    }

    #[test]
    fn the_stream_takes_each_line_once_the_cursor_leaves_it() {
        let mut log = read(b"one\r\ntwo");
        assert_eq!(log.take_committed(), "one\n");
        assert_eq!(log.take_committed(), "", "nothing new has been left");
        log.feed(b"\r\nthree\r\n>>> ");
        assert_eq!(log.take_committed(), "two\nthree\n");
        assert_eq!(log.take_rest(), ">>>\n");
        assert_eq!(log.take_rest(), "", "the rest is taken once");
    }

    #[test]
    fn the_two_readers_do_not_disturb_each_other() {
        let mut log = read(b"a\r\nb\r\n");
        assert_eq!(log.take_committed(), "a\nb\n");
        assert_eq!(
            log.take_update().text,
            "a\nb",
            "the model still sees it all"
        );
    }

    #[test]
    fn lines_past_the_cap_are_counted_not_kept() {
        let mut log = Transcript::new();
        for i in 0..(MAX_RETAINED_LINES + 500) {
            log.feed(format!("line {i}\r\n").as_bytes());
        }
        let update = log.take_update();
        assert!(update.omitted_lines >= 500, "{}", update.omitted_lines);
        assert!(
            update
                .text
                .ends_with(&format!("line {}", MAX_RETAINED_LINES + 499)),
            "the newest lines are kept"
        );
        assert!(
            update.text.lines().count() <= MAX_RETAINED_LINES,
            "{} lines kept",
            update.text.lines().count()
        );
    }

    #[test]
    fn an_endless_line_stops_growing() {
        let mut log = Transcript::new();
        let chunk = vec![b'x'; 4096];
        for _ in 0..8 {
            log.feed(&chunk);
        }
        assert_eq!(log.take_update().text.len(), MAX_LINE_CHARS);
    }
}
