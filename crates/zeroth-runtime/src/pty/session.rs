//! 交互式会话各线程共享的状态（`docs/tools/interactive-shell.md`）：输出的两套
//! 视图、最后一次输出的时刻、是否已经退出，以及**由谁上报退出**的握手。
//!
//! 一个会话有三方参与者。**监视器**（`crate::background` 里的线程）把每一块输出
//! 喂进来，并记录退出。**等待中的调用**——带 `tty` 的 `bash`，或 `bash_session`——
//! 阻塞到会话稳定（[`crate::pty::settle`]）之后取一次 **look**：自上次以来发生了
//! 什么，写给人看的报告。**事件循环**则通过注册表的事件得知会话。
//!
//! 退出是微妙的一环。模型**看见**了退出——某次调用的报告写了 `Exit code: N`——
//! 之后再来一条 `[background] … completed` 通知，轻则噪音，重则凭空多出一轮。
//! 因此最后完成的一方负责**定稿**：没有调用在等时退出的监视器立即定稿，算作未观察
//! （[`Finish::Now`]）；有调用在等时，它把定稿留给那个调用（[`Finish::Waiter`]），
//! 调用在收尾时（[`SessionIo::end_wait`]）完成——报告覆盖了退出才算观察过。
//!
//! 这里没有进程：测试用线程冒充监视器，和用假回合测 agent 循环是一个路子。

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::pty::fold::{Fold, HeadTail};
use crate::pty::pace::Pace;
use crate::pty::probe::Probe;
use crate::pty::report::{self, Status, View};
use crate::pty::screen::Screen;
use crate::pty::settle::{self, Observation, Settle, WaitKind};
use crate::pty::spawn::LineMode;
use crate::pty::transcript::Transcript;

/// 等待中的调用多久醒一次（没有新东西时），好重新问一遍取消与交接谓词——
/// 短到 Esc 和 Ctrl+B 立刻生效。
const WAIT_POLL: Duration = Duration::from_millis(20);

/// 一段**突发**输出最长持续多久（[`Transcript::new_burst`]）：一段连续输出之后
/// 的短暂停顿仍算同一段，免得把一次重绘当成两次。
const BURST_SPAN: Duration = Duration::from_millis(100);

/// 两次流式更新之间至少隔多久（[`SessionIo::wait`]）。
const STREAM_INTERVAL: Duration = Duration::from_millis(50);

/// 输入或输出停下多久之后，才值得问内核程序阻塞在哪里
/// （[`SessionIo::wants_probe`]）。
pub const PROBE_QUIET: Duration = Duration::from_millis(200);

/// 喂给 transcript 的换行最多几个就先取走已完成的行（[`SessionIo::absorb`]）——
/// 远小于它自己的保留上限，而取行正是上限生效的地方。
const STREAM_SLICE_LINES: usize = crate::pty::transcript::MAX_RETAINED_LINES / 2;

/// 一次等待调用最多向运行中的单元格流多少已稳定的文本；超过之后只有实时行继续
/// 变动。调用结束时单元格会被报告替换，报告自带自己的尾部。
const STREAM_MAX_BYTES: usize = 64 * 1024;

/// 把 `bytes` 按每 `lines` 个换行切段（换行、垂直制表、换页都算——它们都会让
/// 终端光标下移一行），最后一段带上剩余部分。跨段被切断的转义序列由 transcript
/// 的解析器自己接上。
fn line_slices(bytes: &[u8], lines: usize) -> impl Iterator<Item = &[u8]> {
    let mut rest = bytes;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let cut = rest
            .iter()
            .enumerate()
            .filter(|(_, byte)| matches!(byte, b'\n' | 0x0b | 0x0c))
            .nth(lines.max(1) - 1)
            .map_or(rest.len(), |(at, _)| at + 1);
        let (piece, tail) = rest.split_at(cut);
        rest = tail;
        Some(piece)
    })
}

/// 见模块文档。
pub struct SessionIo {
    state: Mutex<IoState>,
    changed: Condvar,
}

impl std::fmt::Debug for SessionIo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionIo").finish_non_exhaustive()
    }
}

/// 监视器对内核的最后一次探测结果，连同它属于哪一代：输出或输入一移动，旧结果
/// 就必须作废。
struct ProbeWatch {
    verdict: Probe,
    epoch: u64,
}

/// 正在键入的按键批次：最晚何时打完，以及还有几个调用没交出“打完了”的信号。
struct Typing {
    until: Option<Instant>,
    calls: usize,
}

struct IoState {
    /// 会话创建的时刻——launch 等待的起点。
    created: Instant,
    transcript: Transcript,
    /// 屏幕——TTY 会话独有；管道没有屏幕可展示。
    screen: Option<Screen>,
    /// 迄今吸收了多少块输出——[`Mark`] 比较的就是它。
    seq: u64,
    last_output: Option<Instant>,
    /// 监视器已回收进程并抽干输出。
    finished: bool,
    code: Option<i32>,
    /// 阻塞在 [`SessionIo::wait`] 里、尚未走到 `end_wait` 的调用数。
    waiters: usize,
    /// 退出之后已经写过一份覆盖它的报告。
    exit_reported: bool,
    /// 退出已定稿（监视器或等待者完成）。
    finalized: bool,
    /// 事件循环已经被告知这个会话。
    announced: bool,
    /// 程序逐键读取终端（raw 模式）——菜单、编辑器、readline 提示符——因此
    /// 无论光标在哪都算在等键（[`IoState::keys_wanted`]）。
    reading_keys: bool,
    /// 正在输入的那一行从哪里开始，在 Enter 提交之前（
    /// [`IoState::track_submitted_line`]）。
    open_line: Option<(usize, usize)>,
    /// 某个 Node REPL 行开始处那个非空的主提示符。它再次出现，或出现续行/编辑器
    /// 提示符，就算这一行有了回答。
    repl_prompt: Option<String>,
    /// 终端按整行读取（规范模式）——监视器读出模式之前是 `None`。行模式下单键
    /// 到不了程序，因此它画出的屏幕是展示，而不是在等键
    /// （[`IoState::paints_keys_screen`]）。
    canonical: Option<bool>,
    /// 当前这段输出突发何时开始（[`BURST_SPAN`]）——第一段之前是 `None`，输入
    /// 之后也是（它引发的回答另起一段）。
    burst_began: Option<Instant>,
    /// 监视器的探测最后一次看到程序阻塞在哪（[`crate::pty::probe`]）——输出或
    /// 输入一动，立刻回到 [`Probe::Unknown`]。
    probe: ProbeWatch,
    /// 最后一次写入输入的时刻——探测的安静也从它算起。
    last_input: Option<Instant>,
    /// 按键批次（[`SessionIo::typing_for`]）。
    typing: Typing,
    /// 上次 look 展示的是屏幕而不是行——程序在主屏上原地编辑时会一直保持
    /// （[`IoState::screen_should_show`]）。
    screen_view: bool,
    /// 程序切到了备用屏，但还没在上面画任何东西（[`Screen::undrawn`]）。
    awaiting_frame: bool,
    /// 最近一次切到的备用屏第一次被画上是何时：从不停笔的屏幕，从第一帧起就
    /// 像在等键一样被观察（[`IoState::answer_started`]）。
    drawn_at: Option<Instant>,
    /// 终端按整行读取且回显关闭——密码提示符（`pty::spawn::LineMode::
    /// hides_input`，由监视器读出）。
    hidden_input: bool,
    /// 上次写输入时的 [`IoState::seq`]：它之后的输出才是程序的回答
    /// （[`IoState::password_prompt`]）。
    input_seq: u64,
    /// 模型上次 look 时的 [`IoState::seq`]：它之后的输出对模型才是新闻
    /// （[`IoState::printed_after`]）。
    looked_seq: u64,
    /// 上次提交的是密码提示符处的一行：在程序打印可见文本之前
    /// （[`Transcript::answered`]）它都在校验密码，这段沉默不该结束调用。
    awaiting_answer: bool,
    /// 把输出再折叠一遍作为**数据**——保留制表符和行尾空格，超限时两端都留
    /// （`docs/tools/bash-tools.md`）——供在 launch 内就退出的命令的报告使用。
    /// 只有 TTY 会话需要：管道的 transcript 本身就是数据。
    data: Option<DataView>,
    /// 会话全部输出被 tee 到的文件；报告不得不截断时会指出它
    /// （[`HeadTail::render`]）。
    log: Option<std::path::PathBuf>,
    /// 模型已经 look 过这个会话——数据视图只用于 launch 那一次“全部输出”的
    /// 报告，从不用于“有什么新东西”。
    looked: bool,
    /// 程序曾经切到过备用屏：它在那里画的东西是屏幕，永远不是数据行。
    alternate_used: bool,
    /// 命令退出时还留着自己启动的进程（`server & …`），随它一起停了——报告要
    /// 提醒模型如何避免（`llm::zeroth_tools::REAPED_NOTE`）。
    stranded: bool,
    /// 模型上次被告知“这个会话停在没人等的提示符上”时的 [`IoState::seq`]
    /// （[`SessionIo::take_unseen_prompt`]）；它晚于 [`IoState::looked_seq`] 时
    /// 模型还没再看过，就不再提醒。
    prompt_told_seq: u64,
}

/// 输出作为数据：普通命令的管道一直有的那种折叠，以及为模型保留的部分。
#[derive(Default)]
struct DataView {
    fold: Fold,
    kept: HeadTail,
}

/// 会话输出历史里的一个点——在调用写输入之前（或启动时）取，之后回答它的
/// 输出都从这里算起，连调用开始等待之前到达的回显也算。
#[derive(Debug, Clone, Copy)]
pub struct Mark {
    at: Instant,
    seq: u64,
}

/// 一次等待如何结束。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitEnd {
    /// 会话稳定了。
    Settled(Settle),
    /// 调用自己的取消触发了（Esc）。
    Cancelled,
    /// 交接谓词触发了（运行中命令上的 Ctrl+B）。
    Handoff,
}

/// 监视器刚记录的退出由谁定稿。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finish {
    /// 没有人在等：监视器立即定稿，算作未观察。
    Now,
    /// 有调用在等；它离开时定稿。
    Waiter,
}

impl SessionIo {
    /// 会话的共享状态——TTY 会话带一块屏幕。
    #[must_use]
    pub fn new(tty: bool) -> Self {
        Self::with_waiters(tty, 0)
    }

    /// 同 [`new`](Self::new)，但启动它的调用已经登记为等待者——这样在调用来得及
    /// 等待之前就退出的命令，也把退出留给那个调用去报告。
    #[must_use]
    pub fn waited(tty: bool) -> Self {
        Self::with_waiters(tty, 1)
    }

    fn with_waiters(tty: bool, waiters: usize) -> Self {
        Self {
            state: Mutex::new(IoState {
                created: Instant::now(),
                transcript: if tty {
                    Transcript::new()
                } else {
                    Transcript::for_pipe()
                },
                screen: tty.then(Screen::default),
                seq: 0,
                last_output: None,
                finished: false,
                code: None,
                waiters,
                exit_reported: false,
                finalized: false,
                announced: false,
                reading_keys: false,
                open_line: None,
                repl_prompt: None,
                canonical: None,
                burst_began: None,
                probe: ProbeWatch {
                    verdict: Probe::Unknown,
                    epoch: 0,
                },
                last_input: None,
                typing: Typing {
                    until: None,
                    calls: 0,
                },
                screen_view: false,
                awaiting_frame: false,
                drawn_at: None,
                hidden_input: false,
                input_seq: 0,
                looked_seq: 0,
                awaiting_answer: false,
                data: tty.then(DataView::default),
                log: None,
                looked: false,
                alternate_used: false,
                stranded: false,
                prompt_told_seq: 0,
            }),
            changed: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, IoState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 会话有终端吗（因而有屏幕、有输入）？
    #[must_use]
    pub fn is_tty(&self) -> bool {
        self.lock().screen.is_some()
    }

    /// 此刻在会话输出历史里的位置（见 [`Mark`]）。
    #[must_use]
    pub fn mark(&self) -> Mark {
        Mark {
            at: Instant::now(),
            seq: self.lock().seq,
        }
    }

    /// 把一个调用登记为等待者——在它**动手之前**——并返回它从哪一点开始等待。
    /// 每次 `begin_wait` 都必须跟一次 [`end_wait`](Self::end_wait)。
    pub fn begin_wait(&self) -> Mark {
        let mut state = self.lock();
        state.waiters += 1;
        Mark {
            at: Instant::now(),
            seq: state.seq,
        }
    }

    /// 会话最开始的位置——launch 从这里等起，所以启动调用开始等待之前到达的
    /// 输出仍然能回答它。
    #[must_use]
    pub fn origin_mark(&self) -> Mark {
        Mark {
            at: self.lock().created,
            seq: 0,
        }
    }

    /// 监视器：把一块输出折进两套视图。返回终端欠程序的查询应答，以及这块输出
    /// 完成的行（写给临时输出文件）。
    pub fn absorb(&self, bytes: &[u8]) -> (Vec<u8>, String) {
        let mut state = self.lock();
        let had_alternate = state.screen.as_ref().is_some_and(Screen::alternate);
        let replies = state
            .screen
            .as_mut()
            .map(|screen| screen.feed(bytes))
            .unwrap_or_default();
        let now = Instant::now();
        state.watch_frame(had_alternate, now);
        state.begin_burst_if_due(now);
        let committed = state.feed_views(bytes);
        state.note_output();
        drop(state);
        self.changed.notify_all();
        (replies, committed)
    }

    /// 监视器：进程退出了（`code`，`None` 表示信号），输出已抽干。返回 transcript
    /// 未完成的尾巴（写给临时输出文件），以及由谁定稿退出。
    pub fn finish(&self, code: Option<i32>) -> (String, Finish) {
        let mut state = self.lock();
        state.finished = true;
        state.code = code;
        if let Some(data) = state.data.as_mut() {
            let rest = std::mem::take(&mut data.fold).finish();
            data.kept.push(&rest);
        }
        let rest = state.take_tail();
        let finish = if state.waiters == 0 {
            state.finalized = true;
            Finish::Now
        } else {
            Finish::Waiter
        };
        drop(state);
        self.changed.notify_all();
        (rest, finish)
    }

    /// 进程退出后的退出码——信号是 `Some(None)`，还在跑是 `None`。
    #[must_use]
    pub fn exit(&self) -> Option<Option<i32>> {
        let state = self.lock();
        state.finished.then_some(state.code)
    }

    /// 会话全部输出被 tee 到的文件——报告不得不截断时会指出它，模型好去读剩下的。
    pub fn set_log(&self, path: std::path::PathBuf) {
        self.lock().log = Some(path);
    }

    /// 监视器：命令退出时还留着自己启动的进程，那个进程随它停了（见
    /// [`stranded`](Self::stranded)）。
    pub fn set_stranded(&self) {
        self.lock().stranded = true;
    }

    /// 命令退出时是否留下了自己启动的进程——它起的 `server &`——并随它一起停了？
    #[must_use]
    pub fn stranded(&self) -> bool {
        self.lock().stranded
    }

    /// 监视器：这个会话——已宣告、在运行、没人在等——是否在模型上次 look 之后
    /// 停下来要输入，且已经安静了 `min_quiet`？只回答一次：后台的 dev server 问
    /// `Use another port? (Y/n)` 时，否则会一直没人看见，直到有人来看；而一个
    /// 被提醒过的会话在模型再看它之前不再提醒，反复发问的程序也就不会一轮接一轮
    /// 地没人读（`docs/tools/bash-tools.md`）。只有长得像提示符的行才算
    /// （[`IoState::unseen_question`]）；探测能看见时，正在干活的程序会被排除。
    pub fn take_unseen_prompt(&self, min_quiet: std::time::Duration) -> bool {
        let mut state = self.lock();
        let quiet = state.quiet_since().elapsed();
        if !state.unseen_question()
            || quiet < min_quiet
            || !(state.password_prompt() || state.keys_wanted())
        {
            return false;
        }
        state.prompt_told_seq = state.seq;
        true
    }

    /// 自上次“未见的提示符”被提醒以来，模型看过这个会话吗？
    /// （[`take_unseen_prompt`](Self::take_unseen_prompt)）事件循环在发出那条
    /// `… is waiting for input` 之前会问：如果同伴调用的 look 先一步把提示符展示
    /// 给了模型，这条通知只会晚于回答才到（`docs/tools/bash-tools.md`）。
    #[must_use]
    pub fn prompt_seen(&self) -> bool {
        let state = self.lock();
        state.prompt_told_seq <= state.looked_seq
    }

    /// 把会话标记为已向事件循环宣告；这次调用是第一个这么做的就返回 `true`
    /// （由它发事件），否则 `false`。
    pub fn announce(&self) -> bool {
        !std::mem::replace(&mut self.lock().announced, true)
    }

    /// 事件循环知道这个会话了吗？
    #[must_use]
    pub fn announced(&self) -> bool {
        self.lock().announced
    }

    /// 屏幕的文本形式，给 ↓ 管理器用——管道会话是 `None`。
    #[must_use]
    pub fn screen_text(&self) -> Option<String> {
        self.lock()
            .screen
            .as_ref()
            .map(|screen| screen.snapshot().rows.join("\n"))
    }

    /// 会话**此刻**是否停在提示符上——屏幕在等键，且安静时间达到了 `since` 起
    /// 一次 `kind` 调用所需的长度（[`settle::prompt_quiet`]），或者全屏程序自调用
    /// 的按键以来已经画了 [`settle::SCREEN_BUSY`]——也就是等待会稳定下来的那个
    /// 判断。等待超时之后的报告也这么说：一次没看到新东西的轮询以超时结束，但
    /// 程序并不会因此就不在提示符上。管道永远不算，退出之后也不算。
    #[must_use]
    pub fn waiting(&self, kind: WaitKind, since: Mark) -> bool {
        let state = self.lock();
        // 超时的输入调用可能留下还在飞的按键。安静时间也要从它们的送达算起，
        // 和 wait 一致，这样它的报告与 bashlist 不会把这些键要回答的提示符
        // 当成一个新问题。
        let quiet = state.quiet_since().elapsed();
        // 探测看到的读和终端的隐藏行都是确凿的：不需要比任何提示符更长的安静。
        let exact = state.probe.verdict == Probe::Reading || state.password_prompt();
        let needed = if exact {
            settle::PROMPT_QUIET
        } else {
            settle::prompt_quiet(kind, state.printed_after(kind, since))
        };
        // 从不停笔的全屏程序一直都在等键（`settle::SCREEN_BUSY`）。
        let drawing = state.paints_keys_screen()
            && state.printed_after(kind, since)
            && state.answer_started(since).elapsed() >= settle::SCREEN_BUSY;
        !state.finished
            && ((quiet >= needed && (exact || state.keys_wanted()))
                || (drawing && state.keys_wanted()))
    }

    /// 监视器该去问内核程序阻塞在哪了吗（[`crate::pty::probe`]）？终端上有调用
    /// 在等，且距最后一次输出或输入已安静 [`PROBE_QUIET`]——管道永远不问，退出
    /// 之后也不问。
    #[must_use]
    pub fn wants_probe(&self) -> bool {
        let state = self.lock();
        state.screen.is_some()
            && !state.finished
            && state.quiet_since().elapsed() >= PROBE_QUIET
            && (state.waiters > 0 || state.unseen_question())
    }

    /// 记录探测看到的结果（[`crate::pty::probe::probe`]），有变化就唤醒等待中的
    /// 调用。
    pub fn set_probe(&self, probe: Probe) {
        let changed = std::mem::replace(&mut self.lock().probe.verdict, probe) != probe;
        if changed {
            self.changed.notify_all();
        }
    }

    /// 当前探测的代号——监视器问完内核、写回结果之前用它确认中间没有新动静。
    #[must_use]
    pub fn probe_epoch(&self) -> u64 {
        self.lock().probe.epoch
    }

    /// 把探测结果写回，但只在它问的那一代还是当前这一代时：中间若有输出或输入，
    /// 旧结论必须丢掉，否则可能凭空造出一个读，或者复活一个刚消费掉输入的读。
    pub fn set_probe_for(&self, epoch: u64, probe: Probe) {
        let changed = {
            let mut state = self.lock();
            state.probe.epoch == epoch
                && std::mem::replace(&mut state.probe.verdict, probe) != probe
        };
        if changed {
            self.changed.notify_all();
        }
    }

    /// 程序即将被输入：它接下来画的东西才算回答了按键——菜单移动高亮、行编辑器
    /// 回显——所以此前它自己的重绘不再计入动画（[`Transcript::new_input`]）。
    /// `typed` 是写进去的内容：它能否到达按整行读取的程序
    /// （[`crate::pty::keys::reaches_line_reader`]）决定密码提示符是否仍然成立。
    pub fn note_input(&self, typed: &[u8]) {
        self.note(typed, false);
    }

    /// 敲进 Node 自己 REPL 的键：提交的行求值期间，它的终端一直保持 raw，回显
    /// 不算新提示符。
    pub fn note_repl_input(&self, typed: &[u8]) {
        self.note(typed, true);
    }

    fn note(&self, typed: &[u8], node_repl: bool) {
        let mut state = self.lock();
        state.track_submitted_line(typed, node_repl);
        // 交出了一个密码：程序校验之后才会出声（sudo 要几秒），调用等的是它的
        // 回答。
        state.awaiting_answer = crate::pty::keys::submits_line(typed) && state.password_prompt();
        state.transcript.new_input();
        state.burst_began = None;
        // 探测看到的那个读马上要消费这些键。
        state.probe.verdict = Probe::Unknown;
        state.probe.epoch += 1;
        state.last_input = Some(Instant::now());
        // 能到达行读取器的键回答了它的提示符；仍在编辑行上的文本没有，密码
        // 提示符因此继续成立。
        if crate::pty::keys::reaches_line_reader(typed) {
            state.input_seq = state.seq;
        }
    }

    /// 刚发出的键最多要 `bound` 才打完——写手在它们之间可能停顿的上限
    /// （[`crate::pty::keys::typing_bound`]）——在写手说“打完了”之前都算正在
    /// 输入（[`typed`](Self::typed)）：最后一个键就是程序安静时间的起点，探测
    /// 也一样。
    pub fn typing_for(&self, bound: Duration) {
        let mut state = self.lock();
        let until = Instant::now() + bound;
        state.typing.until = Some(state.typing.until.map_or(until, |at| at.max(until)));
        state.last_input = state.typing.until;
        state.typing.calls += 1;
        state.probe.epoch += 1;
        state.probe.verdict = Probe::Unknown;
    }

    /// 一个调用的键都出去了（由会话的写手调用）：等所有调用的都出去，输入就算
    /// 在此刻结束。
    pub fn typed(&self) {
        let mut state = self.lock();
        state.typing.calls = state.typing.calls.saturating_sub(1);
        state.probe.epoch += 1;
        state.probe.verdict = Probe::Unknown;
        if state.typing.calls == 0 {
            let now = Instant::now();
            state.typing.until = Some(now);
            state.last_input = Some(now);
        }
        drop(state);
        self.changed.notify_all();
    }

    /// 还有键正在打吗？
    #[cfg(test)]
    fn typing(&self) -> bool {
        self.lock()
            .typing
            .until
            .is_some_and(|until| Instant::now() < until)
    }

    /// 单独记录终端是否关着回显按整行读——密码提示符
    /// （`pty::spawn::LineMode::hides_input`）：这是测试用的缝，只覆盖
    /// [`set_line_mode`](Self::set_line_mode) 记录的一部分。
    #[cfg(test)]
    fn set_hidden_input(&self, hidden: bool) {
        let changed = std::mem::replace(&mut self.lock().hidden_input, hidden) != hidden;
        if changed {
            self.changed.notify_all();
        }
    }

    /// 单独记录程序是否逐键读取——同样是测试用的缝。
    #[cfg(test)]
    fn set_reading_keys(&self, reading_keys: bool) {
        let changed = {
            let mut state = self.lock();
            std::mem::replace(&mut state.reading_keys, reading_keys) != reading_keys
        };
        if changed {
            self.changed.notify_all();
        }
    }

    /// 会话是否停在**密码提示符**上——终端关着回显读一行，提示符是上次输入
    /// 之后摆出来的，且探测没看到有进程树在干活
    /// （[`IoState::password_prompt`]）？报告的那一行会点出它
    /// （`pty::report::Waiting::Password`）。
    #[must_use]
    pub fn password_prompt(&self) -> bool {
        self.lock().password_prompt()
    }

    /// 记录程序如何读它的终端——监视器在输出到达时、以及每次空闲轮询时从终端上
    /// 读出模式（`pty::spawn::line_mode`）：逐键读、关回显读整行
    /// （[`LineMode::hides_input`]）、或干脆按整行读（规范模式，单键根本到不了）。
    /// 三项一起写，等待中的调用就不会拿半个模式去判断屏幕。
    pub fn set_line_mode(&self, mode: LineMode) {
        let changed = {
            let mut state = self.lock();
            let before = (state.reading_keys, state.hidden_input, state.canonical);
            state.reading_keys = mode.reads_keys();
            state.hidden_input = mode.hides_input();
            state.canonical = Some(mode.canonical);
            before != (state.reading_keys, state.hidden_input, state.canonical)
        };
        if changed {
            self.changed.notify_all();
        }
    }

    /// 光标所在行是否以 `typed` 结尾、光标紧跟其后——调用敲进去、行编辑器回显
    /// 出来、还在等 Enter 的文本（[`Screen::holds_at_cursor`]）？备用屏上永远
    /// 不是：全屏程序把敲进来的东西插进去，而不是握着一行。
    #[must_use]
    pub fn holds_typed(&self, typed: &str) -> bool {
        self.lock()
            .screen
            .as_ref()
            .is_some_and(|screen| !screen.alternate() && screen.holds_at_cursor(typed))
    }

    /// 程序设置的、会改变按键形态的模式——光标键模式、括号粘贴
    /// （[`crate::pty::keys::encode`]）。管道没有。
    #[must_use]
    pub fn modes(&self) -> crate::pty::keys::Modes {
        self.lock()
            .screen
            .as_ref()
            .map(Screen::modes)
            .unwrap_or_default()
    }

    /// 阻塞到会话稳定（见 [`crate::pty::settle`]）——或调用的 `cancelled` /
    /// `handoff` 谓词触发——期间把 look 将报告的内容流给 `stream(settled, live)`
    /// （[`Transcript::take_stream`]）：`settled` 是要追加的文本，`live` 是替换
    /// 上次流出的实时行。调用必须已经是等待者
    /// （[`begin_wait`](Self::begin_wait)，或 launch 的
    /// [`waited`](Self::waited) 会话）。
    pub fn wait(
        &self,
        kind: WaitKind,
        since: Mark,
        timeout: Duration,
        cancelled: &dyn Fn() -> bool,
        handoff: &dyn Fn() -> bool,
        stream: &mut dyn FnMut(&str, &str),
    ) -> WaitEnd {
        let mut streamer = Streamer::default();
        loop {
            let (update, seen) = self.observe(&mut streamer, kind, since);
            if let Some(update) = update {
                streamer.send(update, stream);
            }
            if let Some(settled) = settle::settle(kind, timeout, &seen) {
                // 最后再看一次，越过节流，让单元格停在报告开始的地方。
                let update = self.lock().transcript.take_stream();
                streamer.send(update, stream);
                return WaitEnd::Settled(settled);
            }
            if cancelled() {
                return WaitEnd::Cancelled;
            }
            if handoff() {
                return WaitEnd::Handoff;
            }
            self.park(&mut streamer, seen.exited);
        }
    }

    /// 等待循环的一次观测：该流的更新，以及 [`settle::settle`] 要看的快照。
    fn observe(
        &self,
        streamer: &mut Streamer,
        kind: WaitKind,
        since: Mark,
    ) -> (Option<crate::pty::transcript::Stream>, Observation) {
        let mut state = self.lock();
        let now = Instant::now();
        let update = streamer
            .pace
            .due(now, state.last_output)
            .then(|| state.transcript.take_stream());
        let output = state.printed_after(kind, since);
        let last = if output {
            state.last_output.unwrap_or(since.at)
        } else {
            since.at
        };
        // 调用自己的键是隔一会儿一个打进去的，屏幕必须回答的是最后一个。
        let typing_until = state.typing.until.filter(|&until| until > since.at);
        let last = typing_until.map_or(last, |until| last.max(until));
        let seen = Observation {
            elapsed: now.saturating_duration_since(since.at),
            quiet: now.saturating_duration_since(last),
            output,
            awaiting_keys: state.keys_wanted(),
            reading: state.probe.verdict == Probe::Reading,
            secret: state.password_prompt(),
            answer_pending: state.password_in_flight(),
            typing: typing_until.is_some_and(|until| now < until),
            full_screen: state.paints_keys_screen(),
            undrawn: state.screen.as_ref().is_some_and(Screen::undrawn),
            since_keys: now.saturating_duration_since(state.answer_started(since)),
            exited: state.finished,
            busy: state.probe.verdict == Probe::Idle || state.progress_shown(),
            key_by_key: state.reading_keys,
        };
        (update, seen)
    }

    /// 没有可做的事时睡一会儿：上面观测之后才落地的退出不再睡；也不超过一个被
    /// 压住、等输出停顿的更新所剩的时间，好让它就在停顿里被采样。
    fn park(&self, streamer: &mut Streamer, exited: bool) {
        let state = self.lock();
        if exited || !state.finished {
            let poll = streamer
                .pace
                .hold_left(Instant::now(), state.last_output)
                .map_or(WAIT_POLL, |left| {
                    left.clamp(Duration::from_millis(1), WAIT_POLL)
                });
            let _ = self
                .changed
                .wait_timeout(state, poll)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// 模型的 look：自上次 look 以来一切的报告（见 [`crate::pty::report`]），
    /// 针对处于 `status` 的会话。覆盖了退出的报告（[`Status::Exited`]、
    /// [`Status::Stopped`]）就是让退出成为**已观察**的那份报告。
    pub fn look(&self, session: &str, status: Status) -> String {
        let mut state = self.lock();
        let screen_view = state.screen_should_show();
        state.screen_view = screen_view;
        let data = state.data_for(&status);
        let update = state.transcript.take_update();
        state.looked_seq = state.seq;
        state.looked = true;
        let view = match &state.screen {
            _ if data.is_some() => View::Data {
                text: data.unwrap_or_default(),
            },
            // 全屏程序：它的屏幕，上面压着接管之前主屏打印的东西（`git commit`
            // 在编辑器之前的提示）——主屏的行不在备用屏上，所以不会显示两遍。
            Some(screen) if screen.alternate() => View::Screen {
                before: update.text,
                snapshot: screen.snapshot(),
            },
            // 在主屏上画画的程序（`clear`、`watch` 式的重绘、dialog——见
            // `IoState::screen_should_show`）：屏幕已经握着最近的行。
            Some(screen) if screen_view => View::Screen {
                before: String::new(),
                snapshot: screen.snapshot(),
            },
            _ => View::Lines {
                text: update.text,
                omitted: update.omitted_lines,
                at: state
                    .screen
                    .as_ref()
                    .map(|screen| screen.cursor_line())
                    .unwrap_or_default(),
            },
        };
        if matches!(status, Status::Exited(_) | Status::Stopped) {
            state.exit_reported = true;
        }
        report::report(session, status, &view)
    }

    /// 等待的调用结束了（look 也取过了）。当这个调用必须定稿退出时返回
    /// `Some(observed)`——监视器把退出留给了调用们，而这是最后一个离开的——
    /// `observed` 表示有没有报告覆盖它。
    pub fn end_wait(&self) -> Option<bool> {
        let mut state = self.lock();
        state.waiters = state.waiters.saturating_sub(1);
        if state.finished && !state.finalized && state.waiters == 0 {
            state.finalized = true;
            return Some(state.exit_reported);
        }
        None
    }
}

/// 等待调用流向运行中单元格的流（[`SessionIo::wait`]）：按
/// [`STREAM_INTERVAL`] 节流，在帧边界采样（[`Pace`]），只在有变化时发送，
/// 稳定文本以 [`STREAM_MAX_BYTES`] 封顶。
struct Streamer {
    /// 下次采样的时刻。
    pace: Pace,
    /// 上次发送的实时行。
    shown: String,
    /// 迄今发送的稳定字节数。
    settled: usize,
}

impl Default for Streamer {
    fn default() -> Self {
        Self {
            pace: Pace::new(STREAM_INTERVAL),
            shown: String::new(),
            settled: 0,
        }
    }
}

impl Streamer {
    /// 把 `update` 交给 `stream`——除非它没改变屏幕上的任何东西。
    fn send(&mut self, update: crate::pty::transcript::Stream, stream: &mut dyn FnMut(&str, &str)) {
        let settled = if self.settled < STREAM_MAX_BYTES {
            self.settled += update.settled.len();
            update.settled
        } else {
            String::new()
        };
        if settled.is_empty() && update.live == self.shown {
            return;
        }
        stream(&settled, &update.live);
        self.shown = update.live;
    }
}

impl IoState {
    /// 安静从最后一次输出或输入送达之后算起。还有隔时发送的键没打完时，
    /// `last_input` 握着它们预计打完的时刻；写手在全部出去之后会把它换成实际
    /// 时间。
    fn quiet_since(&self) -> Instant {
        [self.last_output, self.last_input]
            .into_iter()
            .flatten()
            .max()
            .unwrap_or(self.created)
    }

    /// 程序在等键吗？先听探测的（[`crate::pty::probe`]）：读终端的线程无论光标
    /// 在哪都算在等，而全都在干活的进程树无论屏幕显示什么都算忙。没有探测结果
    /// 时看屏幕：画着一块自己要用键的屏幕（[`Self::paints_keys_screen`]——不是
    /// 留在行模式下读整行的展示）总是像在等；否则就是光标处的提示符
    /// （[`Screen::cursor_mid_line`]）或逐键读取的程序，不论光标在哪——除非光标
    /// 下那一行是**动画**（[`Transcript::cursor_line_animated`]）：进度条或
    /// 转圈动画会把光标恰好停在提示符的位置，然后停一会儿。管道永远不算。
    fn keys_wanted(&self) -> bool {
        match self.probe.verdict {
            Probe::Reading => self.screen.is_some(),
            Probe::Idle | Probe::Elsewhere => false,
            Probe::Polling | Probe::Unknown => self.screen_shows_wait(),
        }
    }

    /// **屏幕**说程序在等键吗——探测没有定论时 [`Self::keys_wanted`] 退回到的
    /// 判断？
    fn screen_shows_wait(&self) -> bool {
        // 已提交的密码可能让旧提示符留在屏幕上，同时终端控制序列还在到达。只有
        // 可见文本才算回答；探测真正看到的读在 `keys_wanted` 里仍然优先。
        if self.password_in_flight() {
            return false;
        }
        // 切过去了却还没画的屏幕没有什么可回答的。
        self.screen.as_ref().is_some_and(|screen| {
            !screen.undrawn()
                && (self.paints_keys_screen()
                    || (!self.transcript.cursor_line_animated()
                        && ((self.reading_keys && !self.transcript.line_held())
                            || self.cursor_at_prompt(screen))))
        })
    }

    /// 隐藏光标在进度展示和提示符库里都很常见。只有拿到“输出正在被更新”的证据
    /// 才否定它，这样旧行被擦掉之后的隐藏菜单和问题仍能被认出来。
    fn cursor_at_prompt(&self, screen: &Screen) -> bool {
        screen.cursor_mid_line() && !self.progress_shown()
    }

    /// 确凿的进度证据同样能防止：中继后面的命令还在干活时，一段沉默提前结束了
    /// 输入调用。
    fn progress_shown(&self) -> bool {
        self.screen.as_ref().is_some_and(Screen::cursor_hidden)
            && (self.transcript.redrew_above_output() || self.transcript.cursor_line_progress())
    }

    /// 握住一行在 Node REPL 提示符处提交的内容，直到它的下一个提示符——即使
    /// 求值期间打印了日志。多行提交、以及在无提示符处开始的行（`.editor`）保持
    /// 原来的输入行为。预输入和未被处理的 Ctrl+C 不会破坏已有的握持。
    fn track_submitted_line(&mut self, typed: &[u8], node_repl: bool) {
        let (row, col) = self.transcript.cursor();
        let open = self.open_line.filter(|&(open_row, _)| open_row == row);
        let began = open.unwrap_or((row, col));
        if node_repl && open.is_none() && col > 0 && !self.transcript.line_held() {
            let prompt = self.transcript.cursor_prefix();
            if !matches!(prompt.as_str(), "... " | "| ") {
                self.repl_prompt = Some(prompt);
            }
        }
        let enters = typed
            .iter()
            .filter(|&&b| matches!(b, b'\r' | b'\n'))
            .count();
        if enters == 0 {
            self.open_line = Some(began);
            return;
        }
        self.open_line = None;
        let one_line = enters == 1 && matches!(typed.last(), Some(b'\r' | b'\n'));
        if node_repl && one_line && began.1 > 0 && !self.transcript.in_alt_screen() {
            self.transcript.hold_line();
        }
    }

    /// 原生 Node 在顶层 await 求值期间让终端保持 raw。一行换行日志不算就绪：
    /// 要等一个新的主提示符/续行提示符，或者编辑器横幅——它之后的下一次输入
    /// 没有可见提示符。
    fn release_repl_line(&mut self) {
        if !self.transcript.line_held() || self.transcript.cursor_on_held_line() {
            return;
        }
        let prefix = self.transcript.cursor_prefix();
        let prompt = matches!(prefix.as_str(), "... " | "| ")
            || self.repl_prompt.as_ref().is_some_and(|p| p == &prefix);
        let editor = prefix.is_empty()
            && self.transcript.previous_line().as_deref()
                == Some("// Entering editor mode (Ctrl+D to finish, Ctrl+C to cancel)");
        if prompt || editor {
            self.transcript.release_line();
        }
    }

    /// 这个会话会不会在问一件没人看见的事——已宣告、在运行、没有调用在等、自
    /// 模型上次 look 以来有输出且此后也没提醒过——光凭屏幕的形状：光标处的
    /// 提示符、逐键读取的程序、或关回显读整行？监视器会探测这样的会话
    /// （[`SessionIo::wants_probe`]），好让
    /// [`SessionIo::take_unseen_prompt`] 分清问题和正在干活的程序；在行首结束的
    /// 一行日志输出永远不算。
    fn unseen_question(&self) -> bool {
        self.announced
            && self.waiters == 0
            && !self.finished
            && self.seq > self.looked_seq
            && self.prompt_told_seq <= self.looked_seq
            && ((self.screen.is_some() && self.hidden_input && self.seq > self.input_seq)
                || self.screen_shows_wait())
    }

    /// look 是否要展示**屏幕**——一个在主屏上画画的程序？自上次 look 以来的
    /// 绝对定位会打开它；只在原地编辑的输出——退格、相对移动或列移动、插入或
    /// 删除一个字符（`Transcript::edited_in_place`）——会保持它，因为 dialog
    /// 一旦画好，就只靠这些动作移动焦点；而普通行输出会关掉它，于是 `clear`
    /// 之后的普通命令又按行来读。
    fn screen_should_show(&self) -> bool {
        if self.transcript.screen_addressed() {
            true
        } else if self.seq > self.looked_seq && !self.transcript.edited_in_place() {
            false
        } else {
            self.screen_view
        }
    }

    /// 自 `since` 开始的调用，其屏幕回答从何时开始：它最后一个键打完的时刻，
    /// 或者更晚——自那以后切到的屏幕的第一帧（[`IoState::drawn_at`]）：一个
    /// 花了几秒才画出东西的程序，从第一帧看起，而不是报告一个画了一半的屏幕。
    fn answer_started(&self, since: Mark) -> Instant {
        let last_key = self
            .typing
            .until
            .filter(|&until| until > since.at)
            .unwrap_or(since.at);
        self.drawn_at
            .filter(|&drawn| drawn > last_key)
            .unwrap_or(last_key)
    }

    /// 程序是否在**画一块它要用键的屏幕**——备用屏上的全屏程序，或者在终端
    /// 逐键读取时用光标定位重绘主屏的程序（`top`）？这样的程序可能永远不安静
    /// （[`settle::SCREEN_BUSY`]）；为进度条而使用屏幕定位的命令（apt 的滚动
    /// 区域）读的是整行，不算——备用屏上却让终端保持行模式的**展示**也不算
    /// （`gh run watch`、`tput smcup` 循环），因为任何在那里用键的程序都会先
    /// 关掉行模式。中继把终端保持 raw，所以它承载的东西仍然算；还没读出的模式
    /// 也算。
    fn paints_keys_screen(&self) -> bool {
        self.screen.as_ref().is_some_and(|screen| {
            !screen.undrawn()
                && ((screen.alternate() && !self.in_line_mode())
                    || (self.transcript.screen_addressed() && self.reading_keys))
        })
    }

    /// 终端按整行读取吗——规范模式，按监视器最后读到的？模式未知时是 `false`。
    fn in_line_mode(&self) -> bool {
        self.canonical == Some(true)
    }

    /// 终端是否正关着回显读一行——密码提示符——而且是程序在上次输入之后才摆出来
    /// 的？刚在提示符处敲的键会到达仍在原模式的程序：在它回答之前，那是正在路上
    /// 的回答，不是第二个提示符。探测的话同样优先，和 [`Self::keys_wanted`] 一样：
    /// 全都在干活的进程树，或者在等一件不是终端的事的进程树，关回显是它自己的
    /// 原因（吞掉预输入），并没有在问什么。管道永远不算。
    fn password_prompt(&self) -> bool {
        self.screen.is_some()
            && self.hidden_input
            && self.seq > self.input_seq
            && (self.probe.verdict == Probe::Reading || !self.password_in_flight())
            && !matches!(self.probe.verdict, Probe::Idle | Probe::Elsewhere)
    }

    /// 已提交的密码还没收到可见的回答吗？换行、空格或终端控制都不足以确立另一个
    /// 提示符，即使程序校验密码期间回显仍然关着。
    fn password_in_flight(&self) -> bool {
        self.awaiting_answer && !self.transcript.answered()
    }

    /// 对从 `since` 开始的 `kind` 调用，程序打印过新东西吗？launch 或输入调用
    /// 看自调用开始以来的任何东西——对它所作所为的回答。纯等待看自模型上次
    /// look 以来的任何东西：模型正在决定要不要等的时候冒出来的问题，和等待期间
    /// 冒出来的一样新。
    fn printed_after(&self, kind: WaitKind, since: Mark) -> bool {
        let from = if kind == WaitKind::Wait {
            since.seq.min(self.looked_seq)
        } else {
            since.seq
        };
        self.seq > from
    }

    /// transcript 未完成的尾巴——最后一行，没有以换行结束。
    fn take_tail(&mut self) -> String {
        self.transcript.take_rest()
    }

    /// 监视器刚喂进一块输出后，更新备用屏的“第一帧”记账。
    fn watch_frame(&mut self, had_alternate: bool, now: Instant) {
        let Some(alternate) = self.screen.as_ref().map(Screen::alternate) else {
            return;
        };
        self.alternate_used |= alternate || had_alternate;
        if alternate && !had_alternate {
            self.awaiting_frame = true;
        }
        if self.awaiting_frame && (!alternate || !self.screen.as_ref().is_some_and(Screen::undrawn))
        {
            self.awaiting_frame = false;
            if alternate {
                self.drawn_at = Some(now);
            }
        }
    }

    /// 距上一段突发开始已超过 [`BURST_SPAN`]，就另起一段。
    fn begin_burst_if_due(&mut self, now: Instant) {
        if self
            .burst_began
            .is_none_or(|began| now.saturating_duration_since(began) >= BURST_SPAN)
        {
            self.transcript.new_burst();
            self.burst_began = Some(now);
        }
    }

    /// 把一块输出折进两套视图，返回这块输出完成的行。一段一段地喂：一次换行会
    /// 把 transcript 裁到保留上限，一块里的行若多过上限，流（会话的日志）还没
    /// 取走的行就会被丢掉。
    fn feed_views(&mut self, bytes: &[u8]) -> String {
        let mut committed = String::new();
        for slice in line_slices(bytes, STREAM_SLICE_LINES) {
            self.transcript.feed(slice);
            committed.push_str(&self.transcript.take_committed());
        }
        self.release_repl_line();
        if let Some(data) = self.data.as_mut() {
            data.fold.feed(bytes);
            let lines = data.fold.take_settled();
            data.kept.push(&lines);
        }
        committed
    }

    /// 一块输出落定：历史前进一格，探测结论作废，安静从头算起。
    fn note_output(&mut self) {
        self.seq += 1;
        self.probe.epoch += 1;
        self.last_output = Some(Instant::now());
        self.probe.verdict = Probe::Unknown;
    }

    /// 命令在 launch 内退出、且只写过普通行时，把输出作为数据报告——两端都
    /// 保留（`docs/tools/bash-tools.md`）。必须在 transcript 的 look 重置它
    /// 注意到的东西之前读。
    fn data_for(&self, status: &Status) -> Option<String> {
        (matches!(status, Status::Exited(_))
            && !self.looked
            && !self.alternate_used
            && !self.transcript.screen_addressed()
            && !self.transcript.edited_in_place())
        .then(|| {
            self.data
                .as_ref()
                .map(|data| data.kept.render(self.log.as_deref()))
        })
        .flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pty::report::Waiting;
    use std::sync::Arc;

    const LONG: Duration = Duration::from_secs(10);

    fn never() -> bool {
        false
    }

    /// 一次不流式、不取消、预算为 `budget` 的等待。
    fn await_for(io: &SessionIo, kind: WaitKind, since: Mark, budget: Duration) -> WaitEnd {
        io.wait(kind, since, budget, &never, &never, &mut |_, _| {})
    }

    /// 预算很宽的等待：只该由会话稳定或退出结束。
    fn settle_for(io: &SessionIo, kind: WaitKind, since: Mark) -> WaitEnd {
        await_for(io, kind, since, LONG)
    }

    fn running_input() -> Status {
        Status::Running {
            waiting: Waiting::Input,
        }
    }

    fn running_quiet() -> Status {
        Status::Running {
            waiting: Waiting::No,
        }
    }

    fn look_input(io: &SessionIo) -> String {
        io.look("s1", running_input())
    }

    fn look_quiet(io: &SessionIo) -> String {
        io.look("s1", running_quiet())
    }

    /// 模型看一眼，不关心报告内容。
    fn look_at(io: &SessionIo) {
        let _ = look_quiet(io);
    }

    /// 起一个替身监视器线程，`delay` 之后把 `chunks` 依次喂进去。
    fn feed_later(io: &Arc<SessionIo>, delay: Duration, chunks: &'static [&'static [u8]]) {
        let io = Arc::clone(io);
        std::thread::spawn(move || {
            std::thread::sleep(delay);
            for chunk in chunks {
                io.absorb(chunk);
            }
        });
    }

    /// 同样，但每块之间隔一段突发。
    fn feed_paced(io: &Arc<SessionIo>, chunks: &'static [&'static [u8]]) {
        let io = Arc::clone(io);
        std::thread::spawn(move || {
            for chunk in chunks {
                std::thread::sleep(BURST_SPAN + Duration::from_millis(50));
                io.absorb(chunk);
            }
        });
    }

    fn quiet_for_a_prompt() {
        std::thread::sleep(settle::PROMPT_QUIET + Duration::from_millis(100));
    }

    #[test]
    fn tty_sessions_get_a_screen_pipes_do_not() {
        assert!(SessionIo::new(true).is_tty());
        assert!(!SessionIo::new(false).is_tty());
        assert!(SessionIo::new(false).screen_text().is_none());
    }

    #[test]
    fn a_prompt_settles_and_the_report_says_so() {
        let io = Arc::new(SessionIo::new(true));
        let since = io.begin_wait();
        feed_later(&io, Duration::from_millis(30), &[b"Python 3\r\n", b">>> "]);
        assert_eq!(
            settle_for(&io, WaitKind::Launch, since),
            WaitEnd::Settled(Settle::Prompt)
        );
        assert_eq!(
            look_input(&io),
            "Running (session s1, waiting for input)\nPython 3\n>>>"
        );
        assert_eq!(io.end_wait(), None, "nothing to finalize while it runs");
    }

    #[test]
    fn an_alternate_screen_is_waited_for_its_first_frame() {
        // btop 1.4 切到备用屏后先探测 GPU，什么都不画：launch 展示的是第一帧，
        // 而不是“从没见过它画东西”两秒后的空白。
        let io = Arc::new(SessionIo::waited(true));
        io.absorb(b"\x1b[?1049h\x1b[?25l");
        let since = io.origin_mark();
        assert!(
            !io.waiting(WaitKind::Launch, since),
            "nothing to answer yet"
        );
        feed_later(&io, Duration::from_millis(2_500), &[b"\x1b[1;1fCPU  5%"]);
        let began = Instant::now();
        assert_eq!(
            settle_for(&io, WaitKind::Launch, since),
            WaitEnd::Settled(Settle::Prompt)
        );
        assert!(began.elapsed() >= Duration::from_millis(2_500));
        assert!(io.look("s", running_input()).contains("CPU  5%"));
    }

    #[test]
    fn a_late_first_frame_is_reported_in_full() {
        // 一帧分几块、隔一会儿才写完，且距切换已经数秒：调用开始两秒——一个
        // 从不停笔的屏幕最长的观察期——就让第一块结束了调用，look 只看到四分
        // 之一帧。第一帧要像第一键的回答一样等。
        let io = Arc::new(SessionIo::waited(true));
        io.absorb(b"\x1b[?1049h\x1b[?25l");
        let since = io.origin_mark();
        feed_later(&io, Duration::from_millis(2_200), &[b"\x1b[1;1Htop half"]);
        feed_later(
            &io,
            Duration::from_millis(2_260),
            &[b"\x1b[20;1Hbottom half"],
        );
        assert_eq!(
            settle_for(&io, WaitKind::Launch, since),
            WaitEnd::Settled(Settle::Prompt)
        );
        let look = io.look("s", running_input());
        assert!(look.contains("bottom half"), "{look}");
    }

    #[test]
    fn a_main_screen_edited_in_place_stays_a_screen() {
        // dialog 用绝对定位在主屏画菜单，之后只靠列移动和颜色移动焦点：下一次
        // look 说“没有新输出”，模型永远不知道 Tab 把焦点移到了 Cancel。
        let io = SessionIo::new(true);
        io.absorb(b"\x1b[H\x1b[2J\x1b[3;5H< \x1b[7mOK\x1b[m >  < Cancel >");
        assert!(io.look("s", running_input()).contains("Screen ("));
        io.absorb(b"\r\x1b[6C\x1b[mOK\x1b[6C\x1b[7mCancel\x1b[m");
        let look = io.look("s", running_input());
        assert!(look.contains("Screen ("), "{look}");
        assert!(look.contains("\"Cancel\""), "the focus, named: {look}");
        // 之后是普通行——程序走了，shell 在打印——又变回行。
        io.absorb(b"\r\n$ ls\r\nfile.txt\r\n$ ");
        let look = io.look("s", running_input());
        assert!(!look.contains("Screen ("), "{look}");
    }

    #[test]
    fn typed_keys_end_the_typing_early() {
        // 写手按程序的读取节奏发键，远早于最坏上限：它说“都出去了”的地方，就是
        // 调用开始数程序安静的地方。
        let io = Arc::new(SessionIo::new(true));
        io.absorb(b"\x1b[?1049h> apple\r\n  banana");
        let since = io.begin_wait();
        io.note_input(b"\x1b[B");
        io.typing_for(Duration::from_secs(30));
        io.absorb(b"\x1b[H  apple\r\n> banana");
        io.typed();
        let started = Instant::now();
        assert_eq!(
            settle_for(&io, WaitKind::Input, since),
            WaitEnd::Settled(Settle::Prompt)
        );
        let took = started.elapsed();
        assert!(took < Duration::from_secs(5), "{took:?}");
    }

    #[test]
    fn typing_lasts_until_every_call_is_out() {
        // 一个调用在打字中途结束，后面还有下一个调用的键：第一批打完不等于
        // 第二批。
        let io = SessionIo::new(true);
        io.typing_for(Duration::from_secs(30));
        io.typing_for(Duration::from_secs(30));
        io.typed();
        assert!(io.typing(), "the second call's keys are still going");
        io.typed();
        assert!(!io.typing());
    }

    #[test]
    fn a_wait_covers_the_typing_of_its_keys() {
        // 键是隔一会儿一个发出去的（`pty::keys`）：只回答了第一个就安静下来的
        // 菜单还没回答其余的，所以调用要等最后一个打完、屏幕此后一直安静。
        let io = Arc::new(SessionIo::new(true));
        io.absorb(b"\x1b[?1049h> apple\r\n  banana");
        let since = io.begin_wait();
        io.note_input(b"\x1b[B");
        io.typing_for(Duration::from_millis(900));
        io.absorb(b"\x1b[H  apple\r\n> banana");
        let started = Instant::now();
        assert_eq!(
            settle_for(&io, WaitKind::Input, since),
            WaitEnd::Settled(Settle::Prompt)
        );
        let took = started.elapsed();
        assert!(took >= Duration::from_millis(1_300), "{took:?}");
    }

    #[test]
    fn a_screen_that_never_rests_is_answered_within_seconds() {
        // `watch -n 0.1`、时钟、仪表：永远不安静，却仍是用键的程序——调用在
        // SCREEN_BUSY 之后拿回它的屏幕。
        let io = Arc::new(SessionIo::new(true));
        io.absorb(b"\x1b[?1049h\x1b[H00.0");
        let since = io.begin_wait();
        let drawer = {
            let io = Arc::clone(&io);
            std::thread::spawn(move || {
                for n in 1..=40 {
                    std::thread::sleep(Duration::from_millis(100));
                    io.absorb(format!("\x1b[H{:02}.{}", n / 10, n % 10).as_bytes());
                }
            })
        };
        let started = Instant::now();
        let end = settle_for(&io, WaitKind::Input, since);
        let took = started.elapsed();
        assert_eq!(end, WaitEnd::Settled(Settle::Prompt));
        assert!(took >= settle::SCREEN_BUSY, "{took:?}");
        assert!(
            took < settle::SCREEN_BUSY + Duration::from_millis(500),
            "{took:?}"
        );
        assert!(
            io.waiting(WaitKind::Input, since),
            "the report says it takes keys"
        );
        drawer.join().unwrap();
    }

    #[test]
    fn a_key_reading_main_screen_answers_like_a_full_one() {
        // `top` 用光标定位重绘主屏、逐键读取：和全屏程序是同一种。为进度条
        // （apt 的滚动区域）而使用屏幕定位的命令不读键，照旧被等到底。
        for reading_keys in [true, false] {
            let io = Arc::new(SessionIo::new(true));
            io.set_reading_keys(reading_keys);
            io.absorb(b"\x1b[H\x1b[2Jtop - 00.0");
            let since = io.begin_wait();
            let drawer = {
                let io = Arc::clone(&io);
                std::thread::spawn(move || {
                    for n in 1..=30 {
                        std::thread::sleep(Duration::from_millis(100));
                        io.absorb(format!("\x1b[Htop - {:02}.{}", n / 10, n % 10).as_bytes());
                    }
                })
            };
            let end = await_for(&io, WaitKind::Input, since, Duration::from_millis(2_600));
            let expected = if reading_keys {
                Settle::Prompt
            } else {
                Settle::Timeout
            };
            assert_eq!(
                end,
                WaitEnd::Settled(expected),
                "reading keys: {reading_keys}"
            );
            drawer.join().unwrap();
        }
    }

    /// 监视器从终端上读到的模式（`pty::spawn::line_mode`）：按整行读的程序、
    /// 逐键读的程序、把终端保持 raw 的中继、密码提示符。
    const LINE_MODE: LineMode = LineMode {
        canonical: true,
        echo: true,
        processed_output: true,
    };
    const KEY_BY_KEY: LineMode = LineMode {
        canonical: false,
        echo: false,
        processed_output: true,
    };
    const RELAY: LineMode = LineMode {
        canonical: false,
        echo: false,
        processed_output: false,
    };
    const HIDDEN_LINE: LineMode = LineMode {
        canonical: true,
        echo: false,
        processed_output: true,
    };

    /// `gh run watch` 画出的帧：备用屏从左上角清空，状态块，光标停在它下面
    /// 一行的行首——没有一个字节是在读键。
    const GH_FRAME: &[u8] = b"\x1b[?1049h\x1b[0;0H\x1b[JRefreshing run status every 30 seconds. \
        Press Ctrl+C to quit.\r\n\r\n* v0.7.0 Release \xc2\xb7 36209800650\r\n\r\nJOBS\r\n\
        * build (ID 108313779167)\r\n";

    #[test]
    fn a_line_mode_display_on_the_alternate_screen_asks_nothing() {
        // `gh run watch`：备用屏每几秒重绘一次，终端留在行模式，单键到不了
        // 程序。用键的全屏程序会先关掉行模式；留着不关的是展示，安静的屏幕
        // 不是提示符，无论哪个调用来看。
        let io = SessionIo::waited(true);
        io.set_line_mode(LINE_MODE);
        io.absorb(GH_FRAME);
        std::thread::sleep(settle::PROMPT_QUIET + Duration::from_millis(50));
        for kind in [WaitKind::Launch, WaitKind::Input, WaitKind::Wait] {
            assert!(!io.waiting(kind, io.origin_mark()), "{kind:?}");
        }
    }

    #[test]
    fn a_wait_rides_out_a_line_mode_display() {
        // 报告过的案例：后台启动 `gh run watch`，再去等它。它的第一帧——没人
        // 看过、两次重绘之间是安静的——几秒内就以“等待输入”结束了等待，模型
        // 于是杀掉了一个正照它要求干活的命令。
        let io = Arc::new(SessionIo::new(true));
        io.set_line_mode(LINE_MODE);
        io.absorb(GH_FRAME);
        std::thread::sleep(settle::WAIT_PROMPT_QUIET);
        let since = io.begin_wait();
        let end = await_for(&io, WaitKind::Wait, since, Duration::from_millis(1_500));
        assert_eq!(end, WaitEnd::Settled(Settle::Timeout));
        let waiting = report::Waiting::of(io.waiting(WaitKind::Wait, since), io.password_prompt());
        let look = io.look("s1", Status::Running { waiting });
        assert!(look.starts_with("Running (session s1)\nScreen ("), "{look}");
    }

    #[test]
    fn a_line_mode_display_waits_out_like_a_batch_command() {
        // 从不停笔的全屏程序一直在等键，launch 在 SCREEN_BUSY 之后拿回屏幕；
        // 行模式下的展示不等键，像任何边干边打印的命令一样跑到底。只凭行模式
        // 就能分开两者：逐键读、保持 raw 的中继、还没读出的模式都保留屏幕回答。
        for (mode, expected) in [
            (Some(LINE_MODE), Settle::Timeout),
            (Some(KEY_BY_KEY), Settle::Prompt),
            (Some(RELAY), Settle::Prompt),
            (None, Settle::Prompt),
        ] {
            let io = Arc::new(SessionIo::waited(true));
            if let Some(mode) = mode {
                io.set_line_mode(mode);
            }
            io.absorb(b"\x1b[?1049h\x1b[H00.0");
            let drawer = {
                let io = Arc::clone(&io);
                std::thread::spawn(move || {
                    for n in 1..=30 {
                        std::thread::sleep(Duration::from_millis(100));
                        io.absorb(format!("\x1b[H{:02}.{}", n / 10, n % 10).as_bytes());
                    }
                })
            };
            let end = await_for(
                &io,
                WaitKind::Launch,
                io.origin_mark(),
                Duration::from_millis(2_600),
            );
            assert_eq!(end, WaitEnd::Settled(expected), "{mode:?}");
            drawer.join().unwrap();
        }
    }

    #[test]
    fn the_alternate_screen_still_asks_when_a_key_can_reach_it() {
        // 行模式只排除了单键：逐键读取的程序、替身后面的程序保持 raw 的中继、
        // 还没读出的模式，无论光标在哪都仍在等键；而在行模式下，光标处的提示
        // 符、内核看到的读、关回显读一行，仍然是问题。
        let quiet = |mode: Option<LineMode>, text: &[u8], probe: Option<Probe>| {
            let io = SessionIo::new(true);
            if let Some(mode) = mode {
                io.set_line_mode(mode);
            }
            io.absorb(text);
            if let Some(probe) = probe {
                io.set_probe(probe);
            }
            std::thread::sleep(settle::PROMPT_QUIET + Duration::from_millis(50));
            io
        };
        for mode in [Some(KEY_BY_KEY), Some(RELAY), None] {
            let io = quiet(mode, GH_FRAME, None);
            assert!(io.waiting(WaitKind::Launch, io.origin_mark()), "{mode:?}");
        }
        let prompt = quiet(Some(LINE_MODE), b"\x1b[?1049h\x1b[HName: ", None);
        assert!(
            prompt.waiting(WaitKind::Launch, prompt.origin_mark()),
            "a prompt by the cursor"
        );
        let read = quiet(Some(LINE_MODE), GH_FRAME, Some(Probe::Reading));
        assert!(
            read.waiting(WaitKind::Launch, read.origin_mark()),
            "a read the kernel saw"
        );
        let secret = quiet(Some(HIDDEN_LINE), GH_FRAME, None);
        assert!(secret.password_prompt(), "a line read with echo off");
        assert!(secret.waiting(WaitKind::Launch, secret.origin_mark()));
    }

    #[test]
    fn a_background_line_mode_display_asks_nothing() {
        // 没人在等，且屏幕自模型上次 look 以来变过：监视器会告诉模型一个它没
        // 见过的问题——但行模式下的展示没有问题，连探测都不做。
        let io = SessionIo::new(true);
        io.announce();
        io.set_line_mode(LINE_MODE);
        io.absorb(GH_FRAME);
        std::thread::sleep(PROBE_QUIET + Duration::from_millis(20));
        assert!(!io.wants_probe(), "nothing shaped like a question");
        assert!(!io.take_unseen_prompt(Duration::ZERO));
        // 同一块屏幕压在逐键读取器上，仍然值得告诉模型。
        let menu = SessionIo::new(true);
        menu.announce();
        menu.set_line_mode(KEY_BY_KEY);
        menu.absorb(GH_FRAME);
        assert!(menu.take_unseen_prompt(Duration::ZERO));
    }

    #[test]
    fn a_program_waiting_elsewhere_asks_nothing_nor_is_busy() {
        // 事件循环在两次网络调用之间，`Fetching... ` 留着没换行：内核看到它在
        // 等 socket，不是终端（`pty::probe::Probe::Elsewhere`）。不是提示符——
        // 但也不是忙碌的进程树，所以安静行照旧把输入调用交回来。
        let io = Arc::new(SessionIo::new(true));
        let since = io.begin_wait();
        io.absorb(b"Fetching... ");
        io.set_probe(Probe::Elsewhere);
        assert_eq!(
            settle_for(&io, WaitKind::Input, since),
            WaitEnd::Settled(Settle::Quiet)
        );
        assert!(!io.waiting(WaitKind::Input, since));
    }

    #[test]
    fn a_program_waiting_elsewhere_poses_no_question() {
        // 回显关着、后台有一行像问题的输出、raw 模式终端上有一块屏幕：只要
        // 内核看到程序在等终端以外的东西，这些都不算在问。
        let hidden = SessionIo::new(true);
        hidden.absorb(b"Password: ");
        hidden.set_hidden_input(true);
        hidden.set_probe(Probe::Elsewhere);
        assert!(!hidden.password_prompt());
        let background = SessionIo::new(true);
        background.announce();
        background.absorb(b"Continue? ");
        background.set_probe(Probe::Elsewhere);
        assert!(!background.take_unseen_prompt(Duration::ZERO));
        let display = SessionIo::new(true);
        display.set_line_mode(KEY_BY_KEY);
        display.absorb(GH_FRAME);
        display.set_probe(Probe::Elsewhere);
        std::thread::sleep(settle::PROMPT_QUIET + Duration::from_millis(50));
        assert!(!display.waiting(WaitKind::Launch, display.origin_mark()));
    }

    #[test]
    fn an_echo_before_the_wait_still_answers_it() {
        // 标记在写输入之前取：落在写入与等待之间的输出，仍然让调用以提示符
        // 稳定。
        let io = Arc::new(SessionIo::new(true));
        let since = io.begin_wait();
        io.absorb(b">>> 1+1\r\n2\r\n>>> ");
        let started = Instant::now();
        assert_eq!(
            settle_for(&io, WaitKind::Input, since),
            WaitEnd::Settled(Settle::Prompt)
        );
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn a_launch_waits_from_the_sessions_start() {
        // 启动调用开始等待之前到达的输出也能回答它——提示符不会被当成沉默。
        let io = SessionIo::waited(true);
        io.absorb(b"Name? ");
        let started = Instant::now();
        assert_eq!(
            settle_for(&io, WaitKind::Launch, io.origin_mark()),
            WaitEnd::Settled(Settle::Prompt)
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "not the line-quiet fallback"
        );
    }

    #[test]
    fn the_stream_matches_what_the_look_reports() {
        // 运行中的单元格展示的，正是 look 交给模型的东西：光标够不着的行只追加
        // 一次，够得着的行随重绘替换（`docs/tools/interactive-shell.md`）。
        let io = Arc::new(SessionIo::new(true));
        let since = io.begin_wait();
        feed_paced(
            &io,
            &[
                b"Downloading\r\n",
                b"  10%",
                b"\r  50%",
                b"\r 100%\r\ndone\r\n$ ",
            ],
        );
        let mut view = String::new();
        let mut live_len = 0;
        let mut frames = Vec::new();
        let end = io.wait(
            WaitKind::Launch,
            since,
            LONG,
            &never,
            &never,
            &mut |settled, live| {
                live_len =
                    zeroth_model::tools::apply_tool_screen(&mut view, live_len, settled, live);
                frames.push(view.clone());
            },
        );
        assert_eq!(end, WaitEnd::Settled(Settle::Prompt));
        assert_eq!(view, "Downloading\n 100%\ndone\n$");
        assert!(
            frames.iter().any(|frame| frame == "Downloading\n  50%"),
            "it streamed as the bar moved: {frames:?}"
        );
        assert!(
            frames.iter().all(|frame| frame.matches('%').count() <= 1),
            "a redrawn frame never lingers beside the next: {frames:?}"
        );
        assert_eq!(
            look_input(&io),
            format!("Running (session s1, waiting for input)\n{view}")
        );
    }

    #[test]
    fn a_frame_written_in_pieces_never_arrives_half_drawn() {
        // npm 的转圈动画把每帧写成列移动、擦除、字符三次写入，监视器能分开读。
        // 在中间采样，单元格会显示刚被擦空的那行：空了、退回 `Running…`、框子
        // 移动，一帧又一帧。到点的更新要等输出停顿，而一帧的几块之间从不停顿
        // （`pty::pace`）。
        //
        // 几块之间隔一毫秒是空转而不是睡眠：睡眠到调度器回来才结束，在负载高的
        // 机器上——macOS 三核跑整套测试——可能越过节流器的稳定窗口，把一帧从
        // 并不存在的停顿处切开。
        use std::sync::atomic::{AtomicBool, Ordering};
        let io = Arc::new(SessionIo::new(true));
        let since = io.begin_wait();
        let done = Arc::new(AtomicBool::new(false));
        {
            let io = Arc::clone(&io);
            let done = Arc::clone(&done);
            std::thread::spawn(move || {
                io.absorb("installing\r\n⠋".as_bytes());
                for glyph in "⠙⠹⠸⠼⠴⠦⠧⠇⠏⠋⠙⠹⠸⠼".chars() {
                    std::thread::sleep(Duration::from_millis(60));
                    io.absorb(b"\x1b[1G\x1b[0K");
                    let apart = std::time::Instant::now() + Duration::from_millis(1);
                    while std::time::Instant::now() < apart {
                        std::hint::spin_loop();
                    }
                    io.absorb(glyph.to_string().as_bytes());
                }
                std::thread::sleep(Duration::from_millis(60));
                done.store(true, Ordering::SeqCst);
            });
        }
        let mut view = String::new();
        let mut live_len = 0;
        let mut frames = Vec::new();
        let end = io.wait(
            WaitKind::Launch,
            since,
            LONG,
            &|| done.load(Ordering::SeqCst),
            &never,
            &mut |settled, live| {
                live_len =
                    zeroth_model::tools::apply_tool_screen(&mut view, live_len, settled, live);
                frames.push(view.clone());
            },
        );
        assert_eq!(end, WaitEnd::Cancelled);
        assert!(
            frames.len() >= 5,
            "it streamed as the spinner turned: {frames:?}"
        );
        assert!(
            frames.iter().all(|frame| {
                frame
                    .strip_prefix("installing\n")
                    .is_some_and(|glyph| glyph.chars().count() == 1)
            }),
            "a frame reached the cell half drawn: {frames:?}"
        );
    }

    #[test]
    fn lines_past_the_cursor_settle_once_into_the_stream() {
        let io = Arc::new(SessionIo::new(true));
        let since = io.begin_wait();
        let lines: String = (1..=60).map(|n| format!("line {n}\r\n")).collect();
        io.absorb(lines.as_bytes());
        io.absorb(b"$ ");
        let mut view = String::new();
        let mut live_len = 0;
        let mut settled_all = String::new();
        let _ = io.wait(
            WaitKind::Launch,
            since,
            LONG,
            &never,
            &never,
            &mut |settled, live| {
                settled_all.push_str(settled);
                live_len =
                    zeroth_model::tools::apply_tool_screen(&mut view, live_len, settled, live);
            },
        );
        assert!(
            settled_all.starts_with("line 1\nline 2\n"),
            "{settled_all:?}"
        );
        assert!(
            !settled_all.contains("line 60"),
            "the tail is still in reach"
        );
        assert_eq!(
            look_input(&io),
            format!("Running (session s1, waiting for input)\n{view}")
        );
    }

    #[test]
    fn an_unwatched_exit_is_finalized_at_once() {
        let io = SessionIo::new(true);
        io.absorb(b"bye\r\n");
        let (rest, finish) = io.finish(Some(0));
        assert_eq!(finish, Finish::Now);
        assert_eq!(rest, "", "the finished line went to the stream already");
        assert_eq!(io.exit(), Some(Some(0)));
    }

    #[test]
    fn a_waited_exit_is_observed() {
        let io = Arc::new(SessionIo::new(true));
        let since = io.begin_wait();
        let monitor = {
            let io = Arc::clone(&io);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(30));
                io.absorb(b"done\r\n");
                io.finish(Some(0)).1
            })
        };
        assert_eq!(
            settle_for(&io, WaitKind::Input, since),
            WaitEnd::Settled(Settle::Exited)
        );
        assert_eq!(monitor.join().unwrap(), Finish::Waiter);
        // 之前从没看过：整段输出，作为数据。
        assert_eq!(
            io.look("s1", Status::Exited(Some(0))),
            "Exit code: 0\ndone\n"
        );
        assert_eq!(io.end_wait(), Some(true), "the report covered the exit");
        assert_eq!(io.end_wait(), None, "finalized once");
    }

    #[test]
    fn an_exit_missed_by_the_report_finalizes_unobserved() {
        // 调用停在“稳定之后、look 之前”时监视器完成：调用报告的是运行中，
        // 所以这次退出还欠模型一条通知。
        let io = SessionIo::new(true);
        let _ = io.begin_wait();
        assert_eq!(io.finish(Some(0)).1, Finish::Waiter);
        let _ = look_quiet(&io);
        assert_eq!(io.end_wait(), Some(false));
    }

    #[test]
    fn a_registered_waiter_keeps_the_exit_it_caused() {
        // `kill` 结束它，`input` 可能敲 `exit`——退出可能落在调用走到 wait
        // 之前。先登记，调用就仍然拥有它。
        let io = SessionIo::new(true);
        let since = io.begin_wait();
        assert_eq!(io.finish(None).1, Finish::Waiter, "left to the call");
        assert_eq!(
            settle_for(&io, WaitKind::Wait, since),
            WaitEnd::Settled(Settle::Exited)
        );
        let _ = io.look("s1", Status::Stopped);
        assert_eq!(io.end_wait(), Some(true), "observed");
        // launch 生来就是等待者。
        let launched = SessionIo::waited(true);
        assert_eq!(launched.finish(Some(0)).1, Finish::Waiter);
    }

    #[test]
    fn cancel_and_handoff_both_end_a_wait() {
        let io = SessionIo::new(true);
        let since = io.begin_wait();
        assert_eq!(
            io.wait(
                WaitKind::Wait,
                since,
                LONG,
                &|| true,
                &never,
                &mut |_, _| {}
            ),
            WaitEnd::Cancelled
        );
        let _ = io.end_wait();
        let since = io.begin_wait();
        assert_eq!(
            io.wait(
                WaitKind::Wait,
                since,
                LONG,
                &never,
                &|| true,
                &mut |_, _| {}
            ),
            WaitEnd::Handoff
        );
        let _ = io.end_wait();
    }

    #[test]
    fn a_wait_ends_at_its_budget() {
        let io = SessionIo::new(true);
        let since = io.begin_wait();
        assert_eq!(
            await_for(&io, WaitKind::Wait, since, Duration::from_millis(60)),
            WaitEnd::Settled(Settle::Timeout)
        );
    }

    #[test]
    fn a_full_screen_program_is_reported_as_a_screen() {
        let io = SessionIo::new(true);
        io.absorb(b"$ vim\r\n\x1b[?1049h\x1b[H\x1b[2J~\r\n~");
        assert_eq!(
            look_input(&io),
            "Running (session s1, waiting for input)\n$ vim\n\
             Screen (40x120, cursor at line 2, column 2 \u{2014} \"~\u{2038}\"):\n~\n~",
            "the line typed before the program took over, then its screen"
        );
        // 回到主屏，下一次 look 又是行。
        io.absorb(b"\x1b[?1049l$ ");
        assert_eq!(
            look_input(&io),
            "Running (session s1, waiting for input)\n$"
        );
    }

    #[test]
    fn a_pipe_has_no_screen_and_waits_for_no_keys() {
        let io = Arc::new(SessionIo::new(false));
        let since = io.begin_wait();
        feed_later(&io, Duration::from_millis(10), &[b"prompt? "]);
        assert_eq!(
            await_for(&io, WaitKind::Wait, since, Duration::from_millis(900)),
            WaitEnd::Settled(Settle::Timeout),
            "stdin is /dev/null"
        );
        assert_eq!(look_quiet(&io), "Running (session s1)\nprompt?");
    }

    #[test]
    fn pipe_lines_start_at_the_left_edge() {
        // 后台服务器的日志：按终端的换行来读，管道的裸 `\n` 会保留列，每行都从
        // 上一行结束的地方开始——一旦越过 MAX_LINE_CHARS，最新的行就整行被丢。
        let io = SessionIo::new(false);
        let log: String = (1..=400)
            .map(|n| format!("127.0.0.1 - - \"GET /{n} HTTP/1.1\" 200 -\n"))
            .collect();
        io.absorb(log.as_bytes());
        let look = look_quiet(&io);
        let mut lines = look.lines();
        assert_eq!(lines.next(), Some("Running (session s1)"));
        assert_eq!(
            lines.next(),
            Some("127.0.0.1 - - \"GET /1 HTTP/1.1\" 200 -")
        );
        assert_eq!(
            lines.last(),
            Some("127.0.0.1 - - \"GET /400 HTTP/1.1\" 200 -")
        );
        assert!(look.lines().all(|line| !line.starts_with(' ')), "{look}");
    }

    #[test]
    fn a_session_at_its_prompt_still_reports_waiting() {
        // 一次没看到新输出的轮询以超时结束，而不是在提示符上稳定——但程序仍坐在
        // 提示符上，报告必须继续这么说（只被告知“Running”的模型会接着轮询）。
        let io = SessionIo::new(true);
        io.absorb(b"Full name: ");
        assert!(
            !io.waiting(WaitKind::Input, io.origin_mark()),
            "not while the prompt is still arriving"
        );
        std::thread::sleep(settle::PROMPT_QUIET + Duration::from_millis(50));
        assert!(io.waiting(WaitKind::Input, io.origin_mark()));
        assert!(
            !io.waiting(WaitKind::Wait, io.origin_mark()),
            "a wait that saw the prompt arrive gives it longer"
        );
        // 遇到提示符的调用报告了它；模型再次轮询。
        look_at(&io);
        let since = io.begin_wait();
        assert_eq!(
            await_for(&io, WaitKind::Wait, since, Duration::from_millis(60)),
            WaitEnd::Settled(Settle::Timeout)
        );
        assert!(
            io.waiting(WaitKind::Wait, since),
            "a wait that saw nothing new: it sat at its prompt throughout"
        );
        let _ = look_input(&io);
        assert!(
            io.waiting(WaitKind::Wait, since),
            "a look does not change where it stands"
        );
        assert_eq!(
            io.look(
                "s1",
                Status::Running {
                    waiting: report::Waiting::of(
                        io.waiting(WaitKind::Wait, since),
                        io.password_prompt()
                    )
                }
            ),
            "Running (session s1, waiting for input)\n\
             (no new output — still at: Full name:)"
        );
    }

    #[test]
    fn a_report_ignores_a_prompt_its_keys_are_answering() {
        // bashsend 可能在还有隔时发送的键排队时就用完预算。它的报告、bashlist
        // 和零预算的 bashwait 都不能把旧提示符误当成又在要键。
        let io = SessionIo::new(true);
        io.absorb(b"Ready> ");
        io.lock().last_output = Some(Instant::now() - Duration::from_secs(5));
        let since = io.begin_wait();
        io.note_input(b"\x1b[C");
        io.typing_for(Duration::from_secs(30));
        for kind in [WaitKind::Input, WaitKind::Wait] {
            assert!(!io.waiting(kind, since), "{kind:?}: keys are still queued");
        }
    }

    #[test]
    fn a_report_counts_quiet_from_the_last_key() {
        let io = SessionIo::new(true);
        io.absorb(b"Ready> ");
        io.lock().last_output = Some(Instant::now() - Duration::from_secs(5));
        let since = io.begin_wait();
        io.note_input(b"\x1b[C");
        io.typing_for(Duration::from_secs(30));
        io.typed();
        assert!(
            !io.waiting(WaitKind::Input, since),
            "the program has not had time to answer the last key"
        );
        io.lock().last_input = Some(Instant::now() - settle::PROMPT_QUIET);
        assert!(io.waiting(WaitKind::Input, since));
    }

    #[test]
    fn a_report_of_an_unseen_prompt_waits_for_queued_keys() {
        let io = SessionIo::new(true);
        io.announce();
        io.note_input(b"\x1b[C");
        io.typing_for(Duration::from_secs(30));
        io.absorb(b"Ready> ");
        io.lock().last_output = Some(Instant::now() - Duration::from_secs(5));
        assert!(
            !io.take_unseen_prompt(Duration::from_secs(3)),
            "the input already queued can answer this prompt"
        );
        io.typed();
        assert!(
            !io.take_unseen_prompt(Duration::from_secs(3)),
            "the program still needs time to answer the delivered keys"
        );
        io.lock().last_input = Some(Instant::now() - Duration::from_secs(3));
        assert!(io.take_unseen_prompt(Duration::from_secs(3)));
    }

    /// 在提示符处敲过 `await sleep(8000)` 之后的 Node REPL：行回显了，Enter
    /// 只留下一个空行，之后一直没动静，直到 promise 落定——终端全程 raw，事件
    /// 循环的等待握着终端（`Probe::Polling`）。连同敲它的调用开始处的标记。
    fn node_awaiting() -> (Arc<SessionIo>, Mark) {
        let io = Arc::new(SessionIo::waited(true));
        io.set_line_mode(KEY_BY_KEY);
        io.absorb(b"Welcome to Node.js v22.22.2.\r\n> ");
        let since = io.mark();
        io.note_repl_input(b"await sleep(8000)\r");
        io.absorb(b"await sleep(8000)\r\r\n");
        (io, since)
    }

    #[test]
    fn an_unanswered_node_line_is_no_prompt() {
        // 实测：每次进入顶层 await 的调用都在半秒内返回“等待输入”，之后的
        // 每次 bashwait 也一样——模型根本等不了。内核、模式和光标都是 REPL
        // 在提示符处的样子；差别在于提示符处敲的那一行还没有回答。
        let (io, since) = node_awaiting();
        quiet_for_a_prompt();
        assert!(!io.waiting(WaitKind::Input, since), "still evaluating");
        assert_eq!(
            settle_for(&io, WaitKind::Input, since),
            WaitEnd::Settled(Settle::Quiet),
            "running, not asking"
        );
        io.absorb(b"\x1b[90mundefined\x1b[39m\r\n> ");
        quiet_for_a_prompt();
        assert!(io.waiting(WaitKind::Input, since), "back at its prompt");
    }

    #[test]
    fn a_node_await_runs_on_through_newline_logs() {
        let (io, _) = node_awaiting();
        for log in [b"starting\r\n".as_slice(), b"tick\r\n"] {
            io.absorb(log);
            for probe in [Probe::Unknown, Probe::Polling] {
                io.set_probe(probe);
                assert!(!io.lock().keys_wanted(), "a log is no REPL response");
            }
        }
        io.absorb(b"42\r\n> ");
        assert!(io.lock().keys_wanted(), "the next prompt answers the line");
        io.absorb(b"\r\n");
        assert!(io.lock().keys_wanted(), "the prompt released the hold");
    }

    #[test]
    fn a_node_hold_allows_editor_continuations_and_nested_questions() {
        for split in [false, true] {
            let io = SessionIo::waited(true);
            io.set_line_mode(KEY_BY_KEY);
            io.absorb(b"> ");
            if split {
                io.note_repl_input(b".edi");
                io.absorb(b".edi");
                io.note_repl_input(b"tor\r");
                io.absorb(b"tor\r\r\n");
            } else {
                io.note_repl_input(b".editor\r");
                io.absorb(b".editor\r\r\n");
            }
            io.absorb(b"// Entering editor mode (Ctrl+D to finish, Ctrl+C to cancel)\r\n");
            assert!(io.lock().keys_wanted(), "editor reads at column zero");
            io.note_repl_input(b"const x = 1\r");
            io.absorb(b"const x = 1\r\n");
            assert!(io.lock().keys_wanted(), "editor accepts the next line");
        }
        let (io, _) = node_awaiting();
        io.absorb(b"... ");
        assert!(io.lock().keys_wanted(), "incomplete JavaScript continues");
        io.absorb(b"\r\n");
        assert!(io.lock().keys_wanted(), "continuation releases the hold");

        let (io, _) = node_awaiting();
        io.absorb(b"Name? ");
        assert!(
            io.lock().keys_wanted(),
            "a nested question has a cursor prompt"
        );
        io.absorb(b"\r\n");
        io.set_probe(Probe::Reading);
        assert!(io.lock().keys_wanted(), "a proven terminal read wins");
    }

    #[test]
    fn a_node_hold_remembers_a_custom_prompt_across_splits() {
        let io = SessionIo::waited(true);
        io.set_line_mode(KEY_BY_KEY);
        io.absorb(b"custom> ");
        io.note_repl_input(b"await ");
        io.absorb(b"await ");
        io.note_repl_input(b"x\r");
        io.absorb(b"x\r\r\ncustom> unrelated log\r\n");
        assert!(
            !io.lock().keys_wanted(),
            "the prompt prefix inside a log is no answer"
        );
        io.absorb(b"42\r\ncustom> ");
        io.absorb(b"\r\n");
        assert!(
            io.lock().keys_wanted(),
            "the exact prompt released the hold"
        );
    }

    #[test]
    fn a_continuation_releases_the_hold_but_keeps_the_primary_prompt() {
        let io = SessionIo::waited(true);
        io.set_line_mode(KEY_BY_KEY);
        io.absorb(b"> ");
        io.note_repl_input(b"if (true) {\r");
        io.absorb(b"if (true) {\r\r\n| ");
        assert!(
            !io.lock().transcript.line_held(),
            "the continuation is ready"
        );
        io.note_repl_input(b"await x; }\r");
        io.absorb(b"await x; }\r\r\nstarting\r\n");
        assert!(!io.lock().keys_wanted(), "the continued evaluation runs");
        io.absorb(b"42\r\n> ");
        io.absorb(b"\r\n");
        assert!(
            io.lock().keys_wanted(),
            "the original prompt released the hold"
        );
    }

    #[test]
    fn a_pure_wait_outlasts_an_unanswered_node_line() {
        let (io, _) = node_awaiting();
        let _ = look_quiet(&io);
        let since = io.begin_wait();
        feed_later(
            &io,
            Duration::from_millis(1_500),
            &[b"\x1b[90mundefined\x1b[39m\r\n> "],
        );
        let started = Instant::now();
        assert_eq!(
            settle_for(&io, WaitKind::Wait, since),
            WaitEnd::Settled(Settle::Prompt)
        );
        assert!(
            started.elapsed() >= Duration::from_millis(1_500),
            "waited for the answer, not the half second a prompt gets"
        );
        io.end_wait();
    }

    #[test]
    fn only_one_node_line_waits_for_its_answer() {
        let raw = || {
            let io = SessionIo::waited(true);
            io.set_line_mode(KEY_BY_KEY);
            io
        };
        // `.editor` 模式：行从行首敲起，没有提示符——它的沉默是在等下一行。
        let io = raw();
        io.absorb(b"> .editor\r\n// Entering editor mode (Ctrl+D to finish, Ctrl+C to cancel)\r\n");
        io.note_repl_input(b"function f() {\r");
        io.absorb(b"function f() {\r\n");
        quiet_for_a_prompt();
        assert!(
            io.waiting(WaitKind::Launch, io.origin_mark()),
            "typed at no prompt"
        );
        // 分两次敲的一行，从第一次敲的地方开始。
        let io = raw();
        io.absorb(b"\r\n");
        io.note_repl_input(b"function f() {");
        io.absorb(b"function f() {");
        io.note_repl_input(b"\r");
        io.absorb(b"\r\n");
        quiet_for_a_prompt();
        assert!(
            io.waiting(WaitKind::Launch, io.origin_mark()),
            "began at no prompt"
        );
        let io = raw();
        io.absorb(b"> ");
        io.note_repl_input(b"await x");
        io.absorb(b"await x");
        io.note_repl_input(b"\r");
        io.absorb(b"\r\r\n");
        quiet_for_a_prompt();
        assert!(
            !io.waiting(WaitKind::Launch, io.origin_mark()),
            "began at the prompt"
        );
        // 一次敲好几行：哪一行还在跑，屏幕说不出来。
        let io = raw();
        io.absorb(b"> ");
        io.note_repl_input(b"const x = 1\rawait x\r");
        io.absorb(b"const x = 1\r\r\n");
        quiet_for_a_prompt();
        assert!(
            io.waiting(WaitKind::Launch, io.origin_mark()),
            "several lines"
        );
        // 别的程序：一个问题有了回答，然后完全没有提示符地读行
        // （`How many numbers? 3`，然后是数字）。
        let io = raw();
        io.absorb(b"How many numbers? ");
        io.note_input(b"3\r");
        io.absorb(b"3\r\r\n");
        quiet_for_a_prompt();
        assert!(
            io.waiting(WaitKind::Launch, io.origin_mark()),
            "not Node's REPL"
        );
    }

    #[test]
    fn the_answer_wait_outlasts_typeahead_and_a_swallowed_ctrl_c() {
        // await 运行期间敲的键被 REPL 缓存，不回显；它自己吞下的 Ctrl+C 让它
        // 继续求值。
        let (io, since) = node_awaiting();
        io.note_repl_input(b"1 + 1\r");
        io.note_repl_input(b"\x03");
        quiet_for_a_prompt();
        assert!(!io.waiting(WaitKind::Input, since));
        io.absorb(b"Uncaught Error: Script execution was interrupted by SIGINT\r\n> ");
        quiet_for_a_prompt();
        assert!(io.waiting(WaitKind::Input, since));
    }

    #[test]
    fn a_background_repl_mid_line_is_not_reported() {
        let io = SessionIo::new(true);
        io.set_line_mode(KEY_BY_KEY);
        io.absorb(b"> ");
        io.note_repl_input(b"await sleep(8000)\r");
        io.absorb(b"await sleep(8000)\r\r\n");
        io.announce();
        assert!(!io.take_unseen_prompt(Duration::ZERO), "still evaluating");
        io.absorb(b"undefined\r\n> ");
        assert!(io.take_unseen_prompt(Duration::ZERO), "back at its prompt");
    }

    #[test]
    fn a_key_by_key_reader_waits_wherever_its_cursor_sits() {
        // 主屏上的菜单把光标留在新一行的行首——按“光标处提示符”的规则不算——
        // 但它已经把终端设成 raw 逐键读取：它在等键。
        let io = Arc::new(SessionIo::new(true));
        io.absorb(b"? Pick a fruit\r\n> Apple\r\n  Banana\r\n");
        io.set_reading_keys(true);
        let started = Instant::now();
        assert_eq!(
            settle_for(&io, WaitKind::Launch, io.origin_mark()),
            WaitEnd::Settled(Settle::Prompt)
        );
        assert!(
            started.elapsed() < settle::LINE_QUIET,
            "settled as a prompt, not by the line-quiet fallback"
        );
        assert!(io.waiting(WaitKind::Input, io.origin_mark()));
        // 回到按行读：又由光标规则决定。
        io.set_reading_keys(false);
        assert!(!io.waiting(WaitKind::Input, io.origin_mark()));
    }

    #[test]
    fn an_in_place_redraw_is_no_prompt() {
        // `\r` 之后原地重绘的进度条把光标留在它后面，和提示符一样——但一段又
        // 一段原地变化的行是动画，停多久都一样。
        let io = Arc::new(SessionIo::new(true));
        let since = io.begin_wait();
        feed_paced(
            &io,
            &[b" 10% [#---] ", b"\r 20% [##--] ", b"\r 30% [###-] "],
        );
        assert_eq!(
            await_for(&io, WaitKind::Input, since, Duration::from_millis(1_500)),
            WaitEnd::Settled(Settle::Timeout)
        );
        assert!(!io.waiting(WaitKind::Input, since));
    }

    #[test]
    fn a_question_after_an_in_place_redraw_is_a_prompt() {
        let io = Arc::new(SessionIo::new(true));
        let since = io.begin_wait();
        feed_paced(
            &io,
            &[b" 10%", b"\r 20%", b"\r 30%", b"\r\nContinue? [Y/n] "],
        );
        let started = Instant::now();
        assert_eq!(
            settle_for(&io, WaitKind::Input, since),
            WaitEnd::Settled(Settle::Prompt)
        );
        assert!(started.elapsed() < settle::LINE_QUIET);
    }

    #[test]
    fn a_redraw_answering_the_keys_just_typed_is_still_a_prompt() {
        // 菜单每按一键移动一次高亮；它在模型敲键之前画的东西，不会让这一次重绘
        // 变成动画。
        let io = SessionIo::new(true);
        for frame in [
            &b"? Pick: Apple"[..],
            b"\r? Pick: Banana",
            b"\r? Pick: Cherry",
        ] {
            io.absorb(frame);
            std::thread::sleep(BURST_SPAN + Duration::from_millis(50));
        }
        std::thread::sleep(settle::PROMPT_QUIET);
        assert!(
            !io.waiting(WaitKind::Input, io.origin_mark()),
            "redrawn by nobody's keys"
        );
        let since = io.begin_wait();
        io.note_input(b"\x1b[B");
        io.absorb(b"\r? Pick: Durian");
        let started = Instant::now();
        assert_eq!(
            settle_for(&io, WaitKind::Input, since),
            WaitEnd::Settled(Settle::Prompt)
        );
        assert!(started.elapsed() < settle::LINE_QUIET);
    }

    #[test]
    fn typed_text_held_at_the_prompt_is_seen_at_the_cursor() {
        // 行编辑器把敲进提示符的内容回显出来，握着直到 Enter；光标就停在它后面。
        let io = SessionIo::new(true);
        io.absorb(b">>> print(1)");
        assert!(io.holds_typed("print(1)"));
        assert!(!io.holds_typed("print(2)"));
        // 全屏程序把敲进来的东西插进去——编辑器缓冲区的一行不是等 Enter 的行。
        let vim = SessionIo::new(true);
        vim.absorb(b"\x1b[?1049h\x1b[Hhello world");
        assert!(!vim.holds_typed("world"));
        assert!(
            !SessionIo::new(false).holds_typed("x"),
            "no screen, no prompt"
        );
    }

    #[test]
    fn a_row_that_merely_ends_like_the_key_holds_nothing() {
        // 往 top 里敲 `1`：它最后一行恰好以 `1` 结尾，但光标停在屏幕边缘，
        // 离它很远——键进了程序，没有落在等 Enter 的行上。
        let io = SessionIo::new(true);
        io.absorb(b"   21 root   rt   0 S  0.0  0:00.27 migration/1\x1b[1;120H");
        assert!(!io.holds_typed("1"));
        let io = SessionIo::new(true);
        io.absorb(b">>> x = 1");
        assert!(io.holds_typed("x = 1"), "right after it, it is held");
    }

    #[test]
    fn a_program_seen_reading_its_terminal_waits_with_no_prompt() {
        // `read x`、`cat`：屏幕上没有任何东西在问，但探测看到了读
        // （`pty::probe`）——launch 干脆地以“在等”稳定。
        let io = Arc::new(SessionIo::waited(true));
        io.set_probe(Probe::Reading);
        let started = Instant::now();
        assert_eq!(
            settle_for(&io, WaitKind::Launch, io.origin_mark()),
            WaitEnd::Settled(Settle::Prompt)
        );
        assert!(
            started.elapsed() < settle::LINE_QUIET,
            "not the quiet fallback"
        );
        assert!(io.waiting(WaitKind::Launch, io.origin_mark()));
    }

    #[test]
    fn a_program_seen_at_work_is_busy_whatever_its_screen_shows() {
        // 睡着的命令上方留着 `Working... `，形状像提示符，但每个进程都在干活：
        // 不是提示符（`pty::probe`）。
        let io = Arc::new(SessionIo::new(true));
        let since = io.begin_wait();
        io.absorb(b"Working... ");
        io.set_probe(Probe::Idle);
        assert_eq!(
            await_for(&io, WaitKind::Input, since, Duration::from_millis(1_200)),
            WaitEnd::Settled(Settle::Timeout)
        );
        assert!(!io.waiting(WaitKind::Input, since));
        // 新输出让结论作废：又由屏幕来决定。
        io.absorb(b"\r\nContinue? ");
        std::thread::sleep(settle::PROMPT_QUIET + Duration::from_millis(50));
        assert!(io.waiting(WaitKind::Input, since));
    }

    #[test]
    fn a_probe_started_before_new_output_cannot_hide_its_question() {
        let io = SessionIo::new(true);
        io.absorb(b"Working...\r\n");
        // 监视器从这里开始遍历 /proc。命令在那次遍历报告完它早先的活之前
        // 就发问了。
        let epoch = io.probe_epoch();
        io.absorb(b"Continue? [y/N] ");
        io.set_probe_for(epoch, Probe::Idle);
        assert!(io.lock().keys_wanted(), "discard the obsolete busy verdict");
        io.set_probe_for(io.probe_epoch(), Probe::Idle);
        assert!(!io.lock().keys_wanted(), "accept a current verdict");
    }

    #[test]
    fn every_input_boundary_invalidates_an_in_flight_probe() {
        let io = SessionIo::new(true);
        for change in [
            SessionIo::note_input as fn(&SessionIo, &[u8]),
            SessionIo::note_repl_input,
        ] {
            let epoch = io.probe_epoch();
            change(&io, b"answer\r");
            io.set_probe_for(epoch, Probe::Reading);
            assert_eq!(io.lock().probe.verdict, Probe::Unknown);
        }
        let epoch = io.probe_epoch();
        io.typing_for(Duration::from_secs(1));
        io.set_probe_for(epoch, Probe::Reading);
        assert_eq!(io.lock().probe.verdict, Probe::Unknown);
        let epoch = io.probe_epoch();
        io.typed();
        io.set_probe_for(epoch, Probe::Reading);
        assert_eq!(io.lock().probe.verdict, Probe::Unknown);
        io.set_probe_for(io.probe_epoch(), Probe::Reading);
        assert_eq!(io.lock().probe.verdict, Probe::Reading);
    }

    #[test]
    fn a_command_that_exits_in_its_launch_reports_its_output_as_data() {
        // 制表符和行尾空格是模型会原样抄走的数据（`docs/tools/bash-tools.md`）；
        // transcript 是给人读的，会把它们展开、裁掉。
        let io = Arc::new(SessionIo::waited(true));
        io.absorb(b"col1\tcol2   \r\n");
        let _ = io.finish(Some(0));
        assert_eq!(
            settle_for(&io, WaitKind::Launch, io.origin_mark()),
            WaitEnd::Settled(Settle::Exited)
        );
        assert_eq!(
            io.look("s1", Status::Exited(Some(0))),
            "Exit code: 0\ncol1\tcol2   \n"
        );
    }

    #[test]
    fn a_long_launch_output_keeps_both_ends_and_names_its_log() {
        let io = Arc::new(SessionIo::waited(true));
        io.set_log(std::path::PathBuf::from("/tmp/t/b1.output"));
        for n in 1..=20_000 {
            io.absorb(format!("{n}\r\n").as_bytes());
        }
        let _ = io.finish(Some(0));
        let report = io.look("s1", Status::Exited(Some(0)));
        assert!(report.starts_with("Exit code: 0\n1\n2\n3\n"), "{report}");
        assert!(
            report.contains("lines omitted — the full output is in /tmp/t/b1.output]\n"),
            "{report}"
        );
        assert!(report.ends_with("\n19999\n20000\n"), "{report}");
    }

    #[test]
    fn output_that_moves_back_over_its_lines_keeps_the_transcript() {
        // 用光标上移重绘的多行进度展示：逐行折叠会把每次重绘都重复一遍——
        // transcript 跟着它走（`docs/tools/interactive-shell.md`）。
        let io = Arc::new(SessionIo::waited(true));
        io.absorb(b"a\r\nb\r\n\x1b[2Aa!\r\n");
        let _ = io.finish(Some(0));
        assert_eq!(
            io.look("s1", Status::Exited(Some(0))),
            "Exit code: 0\na!\nb"
        );
    }

    #[test]
    fn an_exit_after_a_look_reports_only_what_is_new() {
        // 数据视图只用于 launch 那一次“全部输出”；模型已经看过的会话只报告之后
        // 来的东西。
        let io = Arc::new(SessionIo::waited(true));
        io.absorb(b"first\r\n");
        let _ = look_quiet(&io);
        io.absorb(b"second\r\n");
        let _ = io.finish(Some(0));
        assert_eq!(
            io.look("s1", Status::Exited(Some(0))),
            "Exit code: 0\nsecond"
        );
    }

    #[test]
    fn a_chunk_longer_than_the_transcript_keeps_every_line_in_the_stream() {
        // 流就是会话的日志，长输出的截断会指出它
        // （`docs/tools/bash-tools.md`）：一次读进比 transcript 保留上限还多行
        // 的突发，会丢掉中间的行。
        let io = SessionIo::new(true);
        let burst: String = (1..=5000).map(|n| format!("{n}\r\n")).collect();
        let (_, committed) = io.absorb(burst.as_bytes());
        let lines: Vec<&str> = committed.lines().collect();
        assert_eq!(lines.len(), 5000);
        assert_eq!(lines.first(), Some(&"1"));
        assert_eq!(lines.last(), Some(&"5000"));
    }

    #[test]
    fn a_chunk_is_cut_after_every_so_many_line_feeds() {
        let pieces: Vec<&[u8]> = line_slices(b"a\nb\x0bc\x0cd\ne", 2).collect();
        assert_eq!(pieces, [&b"a\nb\x0b"[..], b"c\x0cd\n", b"e"]);
        assert_eq!(line_slices(b"", 2).count(), 0);
        assert_eq!(line_slices(b"no feed", 2).collect::<Vec<_>>(), [b"no feed"]);
    }

    #[test]
    fn a_background_prompt_nobody_saw_is_told_once() {
        let io = SessionIo::new(true);
        io.absorb(b"Port 3000 is in use. Use another? (Y/n) ");
        assert!(
            !io.take_unseen_prompt(Duration::ZERO),
            "a session never announced is its call's to report"
        );
        io.announce();
        assert!(
            !io.take_unseen_prompt(Duration::from_secs(60)),
            "not quiet long enough yet"
        );
        assert!(io.take_unseen_prompt(Duration::ZERO));
        assert!(!io.take_unseen_prompt(Duration::ZERO), "once per prompt");
        // 提醒过、模型还没看：反复发问的程序在模型看过之前不再提醒。
        io.absorb(b"\r\nUse another? (Y/n) ");
        assert!(!io.take_unseen_prompt(Duration::ZERO));
        // 模型看过的提示符不是新闻；下一个才是。
        let _ = look_input(&io);
        assert!(!io.take_unseen_prompt(Duration::ZERO));
        io.absorb(b"\r\nready> ");
        assert!(io.take_unseen_prompt(Duration::ZERO));
    }

    #[test]
    fn a_told_prompt_is_seen_once_the_model_looks() {
        // 事件循环只在模型此后还没看过时才发那条提醒：同伴调用的 look 先到，
        // 已经把提示符展示给模型，通知就会晚于它要的回答
        // （`docs/tools/bash-tools.md`）。
        let io = SessionIo::new(true);
        io.announce();
        io.absorb(b"Use another port? (Y/n) ");
        assert!(io.take_unseen_prompt(Duration::ZERO));
        assert!(!io.prompt_seen(), "told, and not yet looked at");
        let _ = look_input(&io);
        assert!(io.prompt_seen(), "the look showed the model that prompt");
    }

    #[test]
    fn a_background_line_of_output_is_not_a_prompt() {
        // 服务器的日志在行首结束：没有要回答的，也没有值得探测的。
        let log = SessionIo::new(true);
        log.announce();
        log.absorb(b"listening on :3000\r\n");
        assert!(!log.take_unseen_prompt(Duration::ZERO));
        // 内核看到程序在干活时，形状像提示符的一行也不是：编译器跑着，
        // `Compiling... ` 留着没换行。
        let busy = SessionIo::new(true);
        busy.announce();
        busy.absorb(b"Compiling... ");
        busy.set_probe(Probe::Idle);
        assert!(!busy.take_unseen_prompt(Duration::ZERO));
        // 管道没有提示符可提醒。
        let pipe = SessionIo::new(false);
        pipe.announce();
        pipe.absorb(b"Continue? ");
        assert!(!pipe.take_unseen_prompt(Duration::ZERO));
    }

    #[test]
    fn a_quiet_background_prompt_is_probed_until_it_is_told() {
        // 有调用在等时探测才跑；没人在等时，只为一个可能正在问没人看见的问题
        // 的会话而跑，所以安静打印日志的服务器永远不会被遍历。
        let io = SessionIo::new(true);
        io.announce();
        io.absorb(b"Overwrite? [y/N] ");
        std::thread::sleep(PROBE_QUIET);
        assert!(io.wants_probe());
        assert!(io.take_unseen_prompt(Duration::ZERO));
        assert!(!io.wants_probe(), "told: nothing left to find out");
        let log = SessionIo::new(true);
        log.announce();
        log.absorb(b"GET / 200\r\n");
        std::thread::sleep(PROBE_QUIET);
        assert!(!log.wants_probe());
    }

    #[test]
    fn a_program_seen_at_work_outlasts_the_quiet_line() {
        // 用整行回答过、然后安静下来的命令，过去不管在干什么都会在 LINE_QUIET
        // 之后把调用交回来；内核看到在干活的程序就是在干活
        // （`docs/tools/bash-tools.md`），要继续跑。
        let io = Arc::new(SessionIo::new(true));
        let since = io.begin_wait();
        io.absorb(b"compiling\r\n");
        io.set_probe(Probe::Idle);
        let started = Instant::now();
        assert_eq!(
            await_for(
                &io,
                WaitKind::Input,
                since,
                settle::LINE_QUIET + Duration::from_millis(600)
            ),
            WaitEnd::Settled(Settle::Timeout)
        );
        assert!(started.elapsed() > settle::LINE_QUIET);
    }

    #[test]
    fn a_wait_on_a_key_reader_whose_prompt_was_seen_returns_at_once() {
        // 模型上次 look 已经展示过提示符处的 REPL：等待片刻即止，而不是等到
        // 预算（`docs/tools/bash-tools.md`）。
        let io = Arc::new(SessionIo::new(true));
        io.absorb(b">>> ");
        io.set_reading_keys(true);
        let _ = look_input(&io);
        let since = io.begin_wait();
        let started = Instant::now();
        assert_eq!(
            settle_for(&io, WaitKind::Wait, since),
            WaitEnd::Settled(Settle::Prompt)
        );
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn input_makes_the_verdict_stale_too() {
        let io = SessionIo::new(true);
        io.set_probe(Probe::Reading);
        io.note_input(b"x\r");
        std::thread::sleep(settle::PROMPT_QUIET + Duration::from_millis(50));
        assert!(
            !io.waiting(WaitKind::Input, io.origin_mark()),
            "the read the probe saw has taken the input"
        );
    }

    #[test]
    fn a_password_prompt_ends_a_wait_that_began_after_it() {
        // sudo 的重试：`Sorry, try again.` 和一个新提示符，打印在两次调用之间，
        // 终端正在读一行隐藏输入。在这一切之后才开始的一次纯等待没看到属于自己
        // 的输出——它仍然会结束，以密码提示符的身份
        // （`docs/tools/interactive-shell.md`）。
        let io = Arc::new(SessionIo::new(true));
        io.note_input(b"hunter2\r");
        io.absorb(b"\r\nSorry, try again.\r\n[sudo] password for u: ");
        io.set_hidden_input(true);
        let since = io.begin_wait();
        let started = Instant::now();
        assert_eq!(
            settle_for(&io, WaitKind::Wait, since),
            WaitEnd::Settled(Settle::Prompt)
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        assert!(io.waiting(WaitKind::Wait, since));
        assert!(io.password_prompt());
    }

    #[test]
    fn a_hidden_line_read_is_a_password_prompt_wherever_the_cursor_is() {
        // 在自己的行上发问：光标处没有提示符，但终端自己的模式说明了它在等
        // 什么。
        let io = Arc::new(SessionIo::waited(true));
        io.absorb(b"Enter the passphrase on the next line\r\n");
        io.set_hidden_input(true);
        let started = Instant::now();
        assert_eq!(
            settle_for(&io, WaitKind::Launch, io.origin_mark()),
            WaitEnd::Settled(Settle::Prompt)
        );
        assert!(
            started.elapsed() < settle::LINE_QUIET,
            "not the quiet fallback"
        );
        assert!(io.password_prompt());
        io.set_hidden_input(false);
        assert!(!io.password_prompt(), "echo back on: the read is over");
    }

    #[test]
    fn control_output_after_a_password_is_not_another_prompt() {
        // 登录程序校验密码时可能保持回显关闭，并在给出结论前输出换行或终端
        // 控制序列。这些字节和屏幕上还留着的旧提示符都不算又要输入。
        for mode in [HIDDEN_LINE, LINE_MODE] {
            for output in [b"\r\n".as_slice(), b"\x1b[0m", b" "] {
                let io = SessionIo::new(true);
                io.absorb(b"Password: ");
                io.set_line_mode(HIDDEN_LINE);
                look_at(&io);
                io.note_input(b"fixture\r");
                io.set_line_mode(mode);
                io.absorb(output);
                let quiet_since = Instant::now() - settle::PROMPT_QUIET;
                io.lock().last_output = Some(quiet_since);
                let since = Mark {
                    at: quiet_since,
                    seq: 1,
                };
                assert!(!io.password_prompt(), "{mode:?}, {output:?}");
                for kind in [WaitKind::Input, WaitKind::Wait] {
                    assert!(!io.waiting(kind, since), "{kind:?}, {mode:?}, {output:?}");
                    assert_eq!(
                        await_for(&io, kind, since, Duration::ZERO),
                        WaitEnd::Settled(Settle::Timeout),
                        "{kind:?}, {mode:?}, {output:?}"
                    );
                }
                io.announce();
                assert!(
                    !io.take_unseen_prompt(Duration::ZERO),
                    "no background prompt: {mode:?}, {output:?}"
                );
            }
        }
    }

    #[test]
    fn a_password_retry_can_reprint_the_same_prompt_or_be_seen_reading() {
        for probe in [Probe::Unknown, Probe::Reading] {
            let io = SessionIo::new(true);
            io.absorb(b"Password: ");
            io.set_line_mode(HIDDEN_LINE);
            io.note_input(b"fixture\r");
            io.absorb(if probe == Probe::Reading {
                b"\r\n"
            } else {
                // 重印一模一样的文本仍是可见的回答。
                b"\rPassword: "
            });
            io.set_probe(probe);
            let quiet_since = Instant::now() - settle::PROMPT_QUIET;
            {
                let mut state = io.lock();
                state.last_output = Some(quiet_since);
                state.last_input = Some(quiet_since);
            }
            assert!(io.password_prompt(), "{probe:?}");
            assert!(io.waiting(WaitKind::Input, io.origin_mark()), "{probe:?}");
        }
    }

    #[test]
    fn keys_the_program_has_not_answered_are_no_second_password_prompt() {
        // 刚敲进去：在程序回答之前，仍处在提示符模式的终端是正在路上的回答，
        // 不是新提示符。
        let io = Arc::new(SessionIo::new(true));
        io.absorb(b"Password: ");
        io.set_hidden_input(true);
        let since = io.begin_wait();
        io.note_input(b"hunter2\r");
        assert!(!io.password_prompt());
        assert_eq!(
            await_for(&io, WaitKind::Input, since, Duration::from_millis(1_000)),
            WaitEnd::Settled(Settle::Timeout)
        );
    }

    #[test]
    fn a_question_the_model_has_not_seen_ends_a_wait_begun_after_it() {
        // 发问于模型上次 look 之后、等待开始之前——它正在思考：对模型是新的，
        // 所以等待会像亲眼看着它到达一样结束。
        let io = Arc::new(SessionIo::new(true));
        io.absorb(b"working\r\n");
        look_at(&io);
        io.absorb(b"Proceed? [Y/n] ");
        std::thread::sleep(settle::WAIT_PROMPT_QUIET);
        let since = io.begin_wait();
        let started = Instant::now();
        assert_eq!(
            settle_for(&io, WaitKind::Wait, since),
            WaitEnd::Settled(Settle::Prompt)
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        assert!(io.waiting(WaitKind::Wait, since));
    }

    #[test]
    fn a_submitted_password_is_waited_on_until_the_program_answers() {
        // sudo 校验密码要几秒才出声——比 LINE_QUIET 长。调用等的是结论，不是
        // 沉默。
        let io = Arc::new(SessionIo::new(true));
        io.absorb(b"[sudo] password for u: ");
        io.set_hidden_input(true);
        let since = io.begin_wait();
        io.note_input(b"letmein\r");
        // 它读到了行，打开回显，并换了行。
        io.set_hidden_input(false);
        io.absorb(b"\r\n");
        let verdict = {
            let io = Arc::clone(&io);
            std::thread::spawn(move || {
                std::thread::sleep(settle::LINE_QUIET + Duration::from_millis(500));
                io.set_hidden_input(true);
                io.absorb(b"Sorry, try again.\r\n[sudo] password for u: ");
            })
        };
        assert_eq!(
            settle_for(&io, WaitKind::Input, since),
            WaitEnd::Settled(Settle::Prompt)
        );
        verdict.join().expect("verdict");
        assert!(io.password_prompt());
    }

    #[test]
    fn once_a_password_is_answered_silence_ends_the_call_again() {
        // 通过了：命令的头几个字就是回答，之后的一停就是平常的安静行。
        let io = Arc::new(SessionIo::new(true));
        io.absorb(b"[sudo] password for u: ");
        io.set_hidden_input(true);
        let since = io.begin_wait();
        io.note_input(b"hunter2\r");
        io.set_hidden_input(false);
        io.absorb(b"\r\nresolving dependencies...\r\n");
        let started = Instant::now();
        assert_eq!(
            settle_for(&io, WaitKind::Input, since),
            WaitEnd::Settled(Settle::Quiet)
        );
        assert!(started.elapsed() < settle::LINE_QUIET + Duration::from_millis(500));
    }

    #[test]
    fn a_hidden_cursor_after_a_password_does_not_report_a_progress_bar_as_input() {
        // sudo 的 root 进程让探测看不见。pacman 隐藏光标，但它最初的 0% 帧还
        // 没动起来：它的一停过去会在半秒后把 bashsend 以“等待输入”结束。
        let io = SessionIo::new(true);
        io.absorb(b"[sudo] password for u: ");
        io.set_line_mode(HIDDEN_LINE);
        look_at(&io);
        io.note_input(b"test-password\r");
        io.set_line_mode(RELAY);
        io.absorb(
            b"\r\n\x1b[?25l:: Synchronizing package databases...\r\n\
            omarchy   0.0 B  0.00 B/s --:-- [Co  o  o]   0%",
        );
        // 不睡也能推进安静区间；否定这个假提示符不需要探测结论或第二帧。
        let quiet_since = Instant::now() - settle::WAIT_PROMPT_QUIET;
        io.lock().last_output = Some(quiet_since);
        let since = Mark {
            at: quiet_since,
            seq: 1,
        };
        for (kind, expected) in [
            (WaitKind::Launch, Settle::Timeout),
            (WaitKind::Input, Settle::Timeout),
            (WaitKind::Wait, Settle::Timeout),
        ] {
            assert_eq!(
                await_for(&io, kind, since, Duration::ZERO),
                WaitEnd::Settled(expected),
                "{kind:?}"
            );
            assert!(!io.waiting(kind, since), "{kind:?}: the report agrees");
        }
        io.announce();
        assert!(
            !io.take_unseen_prompt(Duration::ZERO),
            "no background notice"
        );
        io.absorb(b"\r\n\x1b[?25hProceed? [Y/n] ");
        assert!(
            io.take_unseen_prompt(Duration::ZERO),
            "a later question still asks"
        );
    }

    #[test]
    fn hidden_cursor_questions_remain_prompts_behind_a_relay() {
        let mut missed = Vec::new();
        for text in [
            b"Continue? [y/N] ".as_slice(),
            b"Continue? \r\n\x1b[1F\x1b[11G",
            b"Choose:\r\n> alpha\r\n  beta\x1b[2A\x1b[8G",
            // 收起的菜单会留下已分配的行，但会擦掉它们装的内容。两种擦除都不是
            // 后续问题下面的输出。
            b"Choose:\r\n> alpha\r\n  beta\r\n\x1b[3F\x1b[JSelected alpha\r\nContinue? [y/N] ",
            b"Choose:\r\n> alpha\r\n  beta\r\n\x1b[K\x1b[1F\x1b[2K\x1b[1F\x1b[2K\x1b[1F\x1b[2KSelected alpha\r\nContinue? [y/N] ",
            b"Choose:\r\noption\r\x1b[6X\x1b[1FContinue? ",
            b"Choose:\r\noption\r\x1b[6P\x1b[1FContinue? ",
            b"Target: 50%",
            b"CPU quota (%) ",
            b"Select [25%, 50%, 100%]: 50%",
            // 新问题不必恢复光标，也不必擦掉旧进度条插入点右边的尾巴。
            b"download [----------] 100%\rContinue? [y/N] ",
            b"download [----------] 100%\r\nContinue? [y/N] ",
        ] {
            let io = SessionIo::new(true);
            io.set_line_mode(RELAY);
            io.absorb(b"\x1b[?25l");
            io.absorb(text);
            if !io.lock().keys_wanted() {
                missed.push(String::from_utf8_lossy(text).into_owned());
            }
        }
        assert!(missed.is_empty(), "hidden questions missed: {missed:?}");
    }

    #[test]
    fn hidden_progress_requires_evidence_beyond_cursor_visibility() {
        for text in [
            b"omarchy   0.0 B  0.00 B/s --:-- [Co  o  o]   0%".as_slice(),
            b"download [----------] 100%",
            // 最后一行状态被重写在新的换行之上，即使它下面没有非空文本。
            b"omarchy\r\n\x1b[1Fomarchy is up to date\x1b[K",
            b"core\r\nextra\r\n\x1b[2Fcore is up to date\x1b[K",
        ] {
            let io = SessionIo::new(true);
            io.set_line_mode(RELAY);
            io.absorb(b"\x1b[?25l");
            io.absorb(text);
            assert!(!io.lock().keys_wanted(), "{text:?}");
            look_at(&io);
            assert!(
                !io.lock().keys_wanted(),
                "still busy after a look: {text:?}"
            );
        }
    }

    #[test]
    fn a_paused_progress_display_waits_past_the_input_quiet_cutoff() {
        // root 拥有的命令对探测不可见。认出它的进度，也该阻止 bashsend 提前
        // 两秒返回；否则一个正确的标签还得再调用一次。
        let io = SessionIo::new(true);
        io.set_line_mode(RELAY);
        io.note_input(b"y\r");
        io.absorb(b"\x1b[?25ldownload [----------] 0%");
        let quiet_since = Instant::now() - settle::LAUNCH_QUIET;
        {
            let mut state = io.lock();
            state.last_output = Some(quiet_since);
            state.last_input = Some(quiet_since);
        }
        let since = Mark {
            at: quiet_since,
            seq: 0,
        };
        for kind in [WaitKind::Input, WaitKind::Launch] {
            assert_eq!(
                await_for(&io, kind, since, Duration::ZERO),
                WaitEnd::Settled(Settle::Timeout),
                "only the explicit budget ends this wait: {kind:?}"
            );
        }
        io.absorb(b"\r\nContinue? [y/N] ");
        assert!(io.lock().keys_wanted(), "a later question still wins");
        io.set_probe(Probe::Reading);
        assert!(io.lock().keys_wanted(), "an observed terminal read wins");
    }

    #[test]
    fn a_hidden_cursor_preserves_other_evidence_that_a_program_takes_input() {
        for (mode, probe, text) in [
            (LINE_MODE, Probe::Reading, b"Question: ".as_slice()),
            (HIDDEN_LINE, Probe::Unknown, b"Password: ".as_slice()),
            (KEY_BY_KEY, Probe::Unknown, b"Choose an item: ".as_slice()),
            (RELAY, Probe::Unknown, b"\x1b[?1049hmenu".as_slice()),
        ] {
            let io = SessionIo::new(true);
            io.set_line_mode(mode);
            io.absorb(b"\x1b[?25l");
            io.absorb(text);
            io.set_probe(probe);
            io.lock().last_output = Some(Instant::now() - settle::PROMPT_QUIET);
            assert!(
                io.waiting(WaitKind::Launch, io.origin_mark()),
                "{mode:?}, {probe:?}"
            );
        }
    }

    #[test]
    fn a_wait_on_unseen_output_hears_the_probe_first() {
        // 等待之前打印的、形状像提示符的一行，压在一个忙碌的命令上：在等待的
        // 第一次观测就稳定，会抢在探测前面——而探测在等待一开始就问，看到每个
        // 进程都在干活。
        let io = Arc::new(SessionIo::new(true));
        look_at(&io);
        io.absorb(b"Working... ");
        std::thread::sleep(settle::WAIT_PROMPT_QUIET);
        let since = io.begin_wait();
        let prober = {
            let io = Arc::clone(&io);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(50));
                io.set_probe(Probe::Idle);
            })
        };
        let end = await_for(&io, WaitKind::Wait, since, Duration::from_millis(1_500));
        prober.join().expect("prober");
        assert_eq!(end, WaitEnd::Settled(Settle::Timeout));
    }

    #[test]
    fn a_question_the_model_has_seen_leaves_a_wait_to_its_timeout() {
        // 它在上次报告里：模型仍然选择等待。
        let io = Arc::new(SessionIo::new(true));
        io.absorb(b"Proceed? [Y/n] ");
        look_at(&io);
        let since = io.begin_wait();
        assert_eq!(
            await_for(&io, WaitKind::Wait, since, Duration::from_millis(1_000)),
            WaitEnd::Settled(Settle::Timeout)
        );
    }

    #[test]
    fn text_typed_without_its_enter_leaves_the_password_prompt_standing() {
        // 终端握着一行直到 Enter：在那之前敲的东西都还没到程序，它仍在问——
        // 而且立刻就这么说。
        let io = Arc::new(SessionIo::new(true));
        io.absorb(b"[sudo] password for u: ");
        io.set_hidden_input(true);
        let since = io.begin_wait();
        io.note_input(b"hunter2");
        assert!(io.password_prompt());
        let started = Instant::now();
        assert_eq!(
            settle_for(&io, WaitKind::Input, since),
            WaitEnd::Settled(Settle::Prompt)
        );
        assert!(
            started.elapsed() < settle::LINE_QUIET,
            "not the quiet fallback"
        );
        io.note_input(b"\r");
        assert!(!io.password_prompt(), "the Enter: the answer is on its way");
    }

    #[test]
    fn a_hidden_line_nobody_reads_is_no_password_prompt() {
        // 关掉回显来吞预输入的脚本，会把终端留在密码提示符的模式里——但内核看到
        // 每个进程都在干活：忙，不是在问（`pty::probe`）。
        let io = Arc::new(SessionIo::new(true));
        let since = io.begin_wait();
        io.absorb(b"Installing... ");
        io.set_hidden_input(true);
        io.set_probe(Probe::Idle);
        assert!(!io.password_prompt());
        assert_eq!(
            await_for(&io, WaitKind::Wait, since, Duration::from_millis(1_000)),
            WaitEnd::Settled(Settle::Timeout)
        );
        // 又看不见了——输出让结论作废：由模式决定。
        io.absorb(b"\r\nPassword: ");
        assert!(io.password_prompt());
    }

    #[test]
    fn the_monitor_probes_a_quiet_terminal_a_call_waits_on() {
        let io = SessionIo::new(true);
        std::thread::sleep(PROBE_QUIET + Duration::from_millis(20));
        assert!(!io.wants_probe(), "nobody is waiting");
        let _since = io.begin_wait();
        assert!(io.wants_probe());
        io.absorb(b"x");
        assert!(!io.wants_probe(), "output just arrived");
        std::thread::sleep(PROBE_QUIET + Duration::from_millis(20));
        assert!(io.wants_probe());
        let pipe = SessionIo::waited(false);
        std::thread::sleep(PROBE_QUIET + Duration::from_millis(20));
        assert!(!pipe.wants_probe(), "a pipe has no terminal to read");
    }

    #[test]
    fn the_probe_waits_for_the_keys_to_be_typed() {
        // 处在调用两个键之间的程序正阻塞着读它们：这时去问，内核对“在等输入”
        // 的回答没错，但它拿最后一个键做什么还没发生。
        let io = SessionIo::new(true);
        let _since = io.begin_wait();
        io.note_input(b"\x1b[B");
        io.typing_for(Duration::from_millis(400));
        std::thread::sleep(PROBE_QUIET + Duration::from_millis(20));
        assert!(!io.wants_probe(), "keys are still being typed");
        std::thread::sleep(Duration::from_millis(400));
        assert!(io.wants_probe(), "quiet since the last key");
    }

    #[test]
    fn a_busy_or_finished_or_pipe_session_is_not_waiting() {
        let busy = SessionIo::new(true);
        busy.absorb(b"compiling\r\n");
        std::thread::sleep(settle::PROMPT_QUIET + Duration::from_millis(50));
        assert!(
            !busy.waiting(WaitKind::Input, busy.origin_mark()),
            "a fresh line is no prompt"
        );
        let pipe = SessionIo::new(false);
        pipe.absorb(b"prompt? ");
        std::thread::sleep(settle::PROMPT_QUIET + Duration::from_millis(50));
        assert!(
            !pipe.waiting(WaitKind::Input, pipe.origin_mark()),
            "nothing can type into a pipe"
        );
        let gone = SessionIo::new(true);
        gone.absorb(b"bye? ");
        let _ = gone.finish(Some(0));
        std::thread::sleep(settle::PROMPT_QUIET + Duration::from_millis(50));
        assert!(!gone.waiting(WaitKind::Input, gone.origin_mark()));
    }

    #[test]
    fn a_terminal_query_is_answered_through_absorb() {
        let io = SessionIo::new(true);
        let (replies, _) = io.absorb(b"ab\x1b[6n");
        assert_eq!(replies, b"\x1b[1;3R");
        let (replies, _) = SessionIo::new(false).absorb(b"ab\x1b[6n");
        assert!(replies.is_empty(), "a pipe has no terminal to answer for");
    }

    #[test]
    fn announcing_happens_once() {
        let io = SessionIo::new(true);
        assert!(!io.announced());
        assert!(io.announce());
        assert!(!io.announce(), "the second announce sends nothing");
        assert!(io.announced());
    }
}
