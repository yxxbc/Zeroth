//! 会话里的进程到底卡在哪儿？——*程序是不是在等输入*，内核自己给出的
//! 答案（`docs/tools/interactive-shell.md`），屏幕那边只能提供一个形状。
//!
//! 仅限 Linux。`/proc/PID/task/TID/syscall` 会写出一个睡着线程卡在哪个系统
//! 调用里——调用号和六个参数——对一次读来说，第一个参数就是文件描述符，
//! 而 `/proc/PID/fd/N` 能把它解析成路径。卡在 `read` 里的线程，读的若是会话
//! 的终端（`/dev/pts/N`），就是在等输入：这比屏幕上画的东西更强——`gh run
//! watch` 也会画一个看起来像提示符的界面，`vim` 的命令行也会。
//!
//! 一个线程可能不直接读终端，而是等它可读：`poll`、`select`、`epoll_wait`
//! 的对象从进程内存里读出来，事件循环关注的每一个文件都追下去——包括
//! epoll 里面套的 epoll——一路问到 `/proc/PID/fd`。只有“等输入”才算数：
//! 只等“可写”的文件、或只等一个 eventfd 的，都不算。`splice` 要小心：
//! Linux 先看输出管道有没有空位，再看终端，所以它卡在 `pipe_wait_writable`
//! 上时是在写，不是在读。
//!
//! 一次探测看整棵树：会话里每个进程、每个线程。只要有线程在读会话的终端，
//! 就是 [`Probe::Reading`]。全都看得到、没人在读、但有人在等终端——REPL、
//! `vim`、`ssh` 这种中继——或者卡在看不清的等待里，就是 [`Probe::Polling`]。
//! 全都看得到、没人在等终端、也没人在读，那就是 [`Probe::Idle`]：在干活。
//! 一个线程都没看到，或者有进程没权限看，就是 [`Probe::Unknown`]。
//!
//! 干活分两种。真在算的树是 [`Probe::Idle`]；只是“等别的东西”的树是
//! [`Probe::Elsewhere`]——事件循环在两次网络调用之间、父进程在读子进程的
//! 输出。这两种都不是在读输入，但也都可能一睡很久，所以它们的沉默要等
//! 一段长安静才结束一次启动，而 [`Probe::Idle`] 的沉默永远不会。
//!
//! 用户只能读自己进程的这些文件，所以 `sudo` 提权跑起来的程序会让探测失明
//! ——它的提示符仍旧交给屏幕和终端模式判断（[`Probe::Unknown`]）。
//!
//! 解析和判定都是纯函数：[`classify`] 通过 [`Descriptors`] 问一个进程的
//! 描述符，测试里就是一张表。遍历会话进程那一步（[`probe`]）是边界代码，
//! 由监视器在调用等待一个安静会话时运行（`crate::background`）。

use std::path::{Path, PathBuf};

/// 探测对会话进程得出的结论。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Probe {
    /// 有线程卡在读会话终端上：程序在等输入，光标在哪儿都一样。
    Reading,
    /// 每个线程都看到了，没人在读终端，也没人在等可能是终端的东西：程序
    /// 在忙。
    Idle,
    /// 每个线程都看到了，没人在读终端，但有人在等一个终端——REPL、`vim`、
    /// `ssh` 这样的中继——或者卡在看不清的等待里。
    Polling,
    /// 每个线程都看到了，没人在读终端，也没人在等可能是终端的东西，但有人
    /// 在等别的——socket、管道、定时器：两次网络调用或重画之间的事件循环，
    /// 正在读子进程输出的父进程。不是等输入；但网络等待可能和服务器空闲
    /// 一样久，所以也不像 [`Probe::Idle`] 那样算忙。
    Elsewhere,
    /// 什么都不确定——自会话上次变化以来还没探测过、有进程可能不许看，
    /// 或者根本没有 `/proc` 可问。
    #[default]
    Unknown,
}

/// 一个卡住的线程的系统调用，来自它的 `/proc/PID/syscall` 行
/// （`281 0x3 0x7f… 0x80 0x752f 0x0 0x8 …`）：调用号和六个参数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Syscall {
    pub number: u64,
    pub args: [u64; 6],
}

/// 解析一行 `/proc/PID/syscall`。线程正在跑（`running`）、不在调用里
/// （`-1 …`）或任何解析不了的东西都是 `None`。
#[must_use]
pub fn parse_syscall(line: &str) -> Option<Syscall> {
    let mut fields = line.split_whitespace();
    let number = fields.next()?.parse().ok()?;
    let mut args = [0; 6];
    for slot in &mut args {
        let hex = fields.next()?.strip_prefix("0x")?;
        *slot = u64::from_str_radix(hex, 16).ok()?;
    }
    Some(Syscall { number, args })
}

/// 系统调用表：探测要分辨的调用在不同架构上编号不同。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arch {
    X86_64,
    Aarch64,
    /// 别的架构：不认识任何调用号，只是让探测失明。
    Other,
}

impl Arch {
    /// 这份构建跑在哪个架构上。
    pub const HOST: Self = if cfg!(target_arch = "x86_64") {
        Self::X86_64
    } else if cfg!(target_arch = "aarch64") {
        Self::Aarch64
    } else {
        Self::Other
    };

    /// 当 `call` 是探测认识的等待时，它在等什么：`read`、`readv` 或
    /// `pread64`；`splice`；`poll` 或 `ppoll`；`select` 或 `pselect6`；
    /// `epoll_wait` 及其 `pwait` 兄弟。
    #[must_use]
    pub fn wait(self, call: Syscall) -> Option<Wait> {
        let [first, second, ..] = call.args;
        match (self, call.number) {
            (Self::X86_64, 0 | 17 | 19) | (Self::Aarch64, 63 | 65 | 67) => {
                Some(Wait::Read { fd: first })
            }
            (Self::X86_64, 275) | (Self::Aarch64, 76) => Some(Wait::Splice { fd: first }),
            (Self::X86_64, 7 | 271) | (Self::Aarch64, 73) => Some(Wait::Poll {
                at: first,
                count: second,
            }),
            (Self::X86_64, 23 | 270) | (Self::Aarch64, 72) => Some(Wait::Select {
                count: first,
                read_set: second,
            }),
            (Self::X86_64, 232 | 281 | 441) | (Self::Aarch64, 22 | 441) => {
                Some(Wait::Epoll { epfd: first })
            }
            _ => None,
        }
    }
}

/// 探测认识的一种等待，连同说明它在等什么的那个参数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    /// 读描述符 `fd`。
    Read { fd: u64 },
    /// 从描述符 `fd` 做 splice：它可能先等输出管道空出来。
    Splice { fd: u64 },
    /// `poll` 或 `ppoll`，对象是地址 `at` 处 `count` 个 `pollfd`——零个
    /// 就是睡一觉。
    Poll { at: u64, count: u64 },
    /// `select` 或 `pselect6`，对象是小于 `count` 的描述符里、地址
    /// `read_set` 处那组“想读”的标记（0 表示一个也没有）——一个也没有
    /// 就是睡一觉。
    Select { count: u64, read_set: u64 },
    /// 等描述符 `epfd` 上的 epoll 实例。
    Epoll { epfd: u64 },
}

/// 内核眼里的一个文件：inode 和它所在文件系统的设备——不管哪个描述符、
/// 哪个描述符号指向它，都一样。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileId {
    pub ino: u64,
    /// 文件系统的设备，`(major, minor)`。
    pub dev: (u32, u32),
}

impl FileId {
    /// 从文件的 `stat` 来：Linux 交给用户空间的 `st_dev` 编码，也就是
    /// glibc 的 `major()` 和 `minor()`。
    #[must_use]
    pub fn from_stat(ino: u64, dev: u64) -> Self {
        let major = ((dev >> 8) & 0xfff) | ((dev >> 32) & 0xffff_f000);
        let minor = (dev & 0xff) | ((dev >> 12) & 0xffff_ff00);
        Self {
            ino,
            dev: (major as u32, minor as u32),
        }
    }

    /// 从 epoll 实例 `fdinfo` 行来：`sdev` 用内核自己的编码，major 底下
    /// 二十位 minor。
    #[must_use]
    pub fn from_kernel(ino: u64, sdev: u64) -> Self {
        Self {
            ino,
            dev: ((sdev >> 20) as u32, (sdev & 0xf_ffff) as u32),
        }
    }
}

/// epoll 实例关注的一个文件——它 fdinfo 里的一行 `tfd:`
/// （`tfd: 4 events: 19 data: 986650  pos:0 ino:80e sdev:10`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EpollTarget {
    /// 加入时的描述符号——此后可能被关掉，或被别的文件复用。
    pub fd: u64,
    /// 它为哪些事件被关注。
    pub events: u32,
    /// 文件本身——Linux 4.13 起会写出来，是准确的。
    pub file: Option<FileId>,
}

/// 输入到达的事件：`EPOLLIN`、`EPOLLPRI`、`EPOLLRDNORM`、`EPOLLRDBAND`。
const READ_EVENTS: u32 = 0x001 | 0x002 | 0x040 | 0x080;

impl EpollTarget {
    /// 它是不是在为输入被关注——而不只是等可写？
    #[must_use]
    pub fn reads(&self) -> bool {
        self.events & READ_EVENTS != 0
    }
}

/// epoll 实例关注的文件，来自它的 fdinfo——有一行 `tfd:` 解析不了就是
/// `None`，因为它命名的东西只能靠猜。
#[must_use]
pub fn epoll_targets(fdinfo: &str) -> Option<Vec<EpollTarget>> {
    fdinfo
        .lines()
        .filter_map(|line| line.strip_prefix("tfd:"))
        .map(epoll_target)
        .collect()
}

/// `tfd:` 标签之后的那一行。
fn epoll_target(line: &str) -> Option<EpollTarget> {
    let mut fields = line.split_whitespace();
    let fd = fields.next()?.parse().ok()?;
    let mut events = None;
    let mut ino = None;
    let mut sdev = None;
    while let Some(field) = fields.next() {
        match field {
            "events:" => events = Some(u32::from_str_radix(fields.next()?, 16).ok()?),
            _ => {
                if let Some(hex) = field.strip_prefix("ino:") {
                    ino = Some(u64::from_str_radix(hex, 16).ok()?);
                } else if let Some(hex) = field.strip_prefix("sdev:") {
                    sdev = Some(u64::from_str_radix(hex, 16).ok()?);
                }
            }
        }
    }
    Some(EpollTarget {
        fd,
        events: events?,
        file: ino
            .zip(sdev)
            .map(|(ino, sdev)| FileId::from_kernel(ino, sdev)),
    })
}

/// epoll 实例的描述符指向哪里。
const EPOLL_LINK: &str = "anon_inode:[eventpoll]";

/// 探测最多往 epoll 里再套几层 epoll。
const EPOLL_MAX_DEPTH: usize = 4;

/// 探测问一个进程描述符时用的东西——[`probe`] 里是 `/proc`，测试里是
/// 一张表。
pub trait Descriptors {
    /// 描述符 `fd` 指向哪里（`/proc/PID/fd/N`）：一个路径，或内核对象的
    /// 名字——`anon_inode:[eventpoll]`、`socket:[123]`。
    fn link(&self, fd: u64) -> Option<String>;
    /// 描述符 `fd` 现在指向的文件。
    fn file(&self, fd: u64) -> Option<FileId>;
    /// 描述符 `fd` 的 fdinfo（`/proc/PID/fdinfo/N`）——对 epoll 实例来说
    /// 就是它的关注列表。
    fn fdinfo(&self, fd: u64) -> Option<String>;
    /// 进程内存 `address` 处的 `len` 个字节（`/proc/PID/mem`），`poll` 或
    /// `select` 把要等的描述符放在那里——读不够就是 `None`。
    fn memory(&self, address: u64, len: usize) -> Option<Vec<u8>>;
    /// 这个任务睡在哪儿（`/proc/PID/task/TID/wchan`），能读到时给出。
    /// 一次 splice 可能在等终端输入，也可能在等输出管道有空位。
    fn wait_channel(&self) -> Option<String> {
        None
    }
}

/// `poll` 数组里一项占多少字节：`int fd; short events; short revents`，
/// 探测认识的每个架构都一样。
const POLLFD_SIZE: usize = 8;

/// 一个 `poll` 等着读的描述符，从它的 `pollfd` 数组里读出来：为输入被关注
/// 的那些（`POLLIN`、`POLLPRI`、`POLLRDNORM`、`POLLRDBAND`——和 epoll 的
/// 读事件是同一组位），负数的描述符像内核那样跳过。
#[must_use]
pub fn poll_inputs(array: &[u8]) -> Vec<u64> {
    array
        .as_chunks::<POLLFD_SIZE>()
        .0
        .iter()
        .filter_map(|entry| {
            let (fd_bytes, rest) = entry.split_at(4);
            let fd = i32::from_ne_bytes(fd_bytes.try_into().ok()?);
            let events = u16::from_ne_bytes(rest.get(..2)?.try_into().ok()?);
            if u32::from(events) & READ_EVENTS == 0 {
                return None;
            }
            u64::try_from(fd).ok()
        })
        .collect()
}

/// `select` 集合里一个字占多少字节——一个 `unsigned long`，第 `fd % 64`
/// 位标记这个字负责的六十四个描述符里的 `fd`。
const FD_SET_WORD: usize = 8;

/// 一个 `select` 在小于 `count` 的描述符里等着读的那些，从它的读集合里
/// 读出来。
#[must_use]
pub fn select_inputs(set: &[u8], count: u64) -> Vec<u64> {
    let mut fds = Vec::new();
    // `as_chunks` already hands out `[u8; FD_SET_WORD]`, so the conversion is
    // total — no `try_into` that could fail.
    for (index, word) in (0u64..).zip(set.as_chunks::<FD_SET_WORD>().0.iter()) {
        let word = u64::from_ne_bytes(*word);
        fds.extend(
            (0..64)
                .filter(|bit| word & (1 << bit) != 0)
                .map(|bit| index * 64 + bit)
                .filter(|&fd| fd < count),
        );
    }
    fds
}

/// 一个 `poll` 或 `select` 里探测最多查几个描述符。
const WAIT_LIST_MAX: usize = 1024;

/// 探测眼里的会话终端：它的路径（描述符链接显示的样子），它自己和
/// `/dev/tty`——每个进程对自己控制终端的叫法——对应的文件；以及，为了
/// 也能按文件认出别的终端，它们从端共用的文件系统和主端打开成的文件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Terminal {
    pub path: PathBuf,
    pub files: Vec<FileId>,
    /// 每个终端从端所在的文件系统（`devpts`），从会话自己的终端读出来。
    pub slaves: Option<(u32, u32)>,
    /// 终端主端打开成的文件：`/dev/ptmx`，以及容器里 `/dev/ptmx` 指向的
    /// `/dev/pts/ptmx`。
    pub masters: Vec<FileId>,
}

impl Terminal {
    /// `path` 处的终端（它的 `/dev/pts/N`），连同它、`/dev/tty` 和主端
    /// 名字对应的文件，都从它们本身读出来。
    #[cfg(target_os = "linux")]
    #[must_use]
    pub fn of(path: &Path) -> Self {
        use std::os::unix::fs::MetadataExt;
        let file = |path: &Path| {
            std::fs::metadata(path)
                .ok()
                .map(|meta| FileId::from_stat(meta.ino(), meta.dev()))
        };
        let own = file(path);
        let mut masters: Vec<FileId> = ["/dev/ptmx", "/dev/pts/ptmx"]
            .iter()
            .filter_map(|master| file(Path::new(master)))
            .collect();
        masters.dedup();
        Self {
            path: path.to_path_buf(),
            files: own.into_iter().chain(file(Path::new("/dev/tty"))).collect(),
            slaves: own.map(|own| own.dev),
            masters,
        }
    }

    fn leads_here(&self, link: &str) -> bool {
        is_session_terminal(Path::new(link), &self.path)
    }
}

/// 一个线程的 `/proc/…/syscall` 行对终端说了什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Thread {
    /// 卡在读会话终端上。
    Reading,
    /// 在等一个终端——会话的，或者中继给自己的程序开的那个——用 `poll`、
    /// `select` 或 epoll 等，或在读中继开的终端：也许是提示符，不管别的
    /// 什么在忙。
    Terminal,
    /// 同时等一个终端和一个终端的主端：中继（`script`、`sudo` 自己的
    /// 终端）把按键转给自己终端里的程序，那程序若有提示符，是它的。
    Relay,
    /// 卡在探测看不清的等待里：可能在终端上。
    Maybe,
    /// 在等一些都不是终端的文件——管道、socket、程序自己的唤醒。
    Elsewhere,
    /// 别的：在跑、在睡、在读管道、在等子进程。
    Busy,
}

/// 按 `arch` 判定一行系统调用，问 `fds` 关于它所在进程的描述符。
#[must_use]
pub fn classify(arch: Arch, line: &str, fds: &impl Descriptors, terminal: &Terminal) -> Thread {
    match parse_syscall(line).and_then(|call| arch.wait(call)) {
        Some(Wait::Read { fd }) => read_thread(fds, terminal, fd),
        Some(Wait::Splice { fd }) => splice_thread(fds, terminal, fd),
        Some(Wait::Poll { count: 0, .. }) | Some(Wait::Select { count: 0, .. }) | None => {
            Thread::Busy
        }
        Some(Wait::Poll { at, count }) => poll_watch(fds, terminal, at, count).thread(),
        Some(Wait::Select { count, read_set }) => {
            select_watch(fds, terminal, count, read_set).thread()
        }
        Some(Wait::Epoll { epfd }) => epoll_watch(fds, terminal, epfd, EPOLL_MAX_DEPTH).thread(),
    }
}

/// 读 `fd` 是读什么：会话终端上就是在读，别的终端上是“可能在等”，其余
/// 都算忙。
fn read_thread(fds: &impl Descriptors, terminal: &Terminal, fd: u64) -> Thread {
    match fds.link(fd) {
        Some(link) if terminal.leads_here(&link) => Thread::Reading,
        Some(link) if is_terminal_slave(&link) => Thread::Terminal,
        _ => Thread::Busy,
    }
}

/// 一次 splice：Linux 先看输出管道有没有空位，再从终端读。只有它确实卡在
/// 终端读上，才能说明想要输入；看不清或没见过的等待通道不算。
fn splice_thread(fds: &impl Descriptors, terminal: &Terminal, fd: u64) -> Thread {
    let reading = read_thread(fds, terminal, fd);
    if !matches!(reading, Thread::Reading | Thread::Terminal) {
        return reading;
    }
    match fds.wait_channel().as_deref().map(str::trim) {
        Some("wait_woken" | "n_tty_read") => reading,
        Some("pipe_wait_writable") => Thread::Busy,
        _ => Thread::Maybe,
    }
}

/// 一次等待关注的文件对终端意味着什么，按一组文件里最强的那一个算。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Signal {
    /// 它等输入的里面没有终端。
    Other,
    /// 它等的东西有分不清的。
    Unclear,
    /// 它在等一个终端输入。
    Terminal,
}

/// 一次等待的文件归结成的东西：最强的那句话，以及其中是否有终端的主端。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Word {
    signal: Signal,
    master: bool,
}

impl Word {
    const OTHER: Self = Self {
        signal: Signal::Other,
        master: false,
    };
    const UNCLEAR: Self = Self {
        signal: Signal::Unclear,
        master: false,
    };
    const TERMINAL: Self = Self {
        signal: Signal::Terminal,
        master: false,
    };
    /// 终端的主端：那个终端里程序打印的东西从这里出来，中继转发的按键
    /// 从这里进去。
    const MASTER: Self = Self {
        signal: Signal::Other,
        master: true,
    };

    /// 两组文件合起来的那句话。
    fn and(self, other: Self) -> Self {
        Self {
            signal: self.signal.max(other.signal),
            master: self.master || other.master,
        }
    }

    /// 后面还有文件的话，会改变什么吗？
    fn settled(self) -> bool {
        self.signal == Signal::Terminal && self.master
    }

    /// 这些文件构成的线程：主端和终端一起等是中继的，单独等主端就是在等
    /// 它后面的程序，和管道一样。
    fn thread(self) -> Thread {
        match self.signal {
            Signal::Terminal if self.master => Thread::Relay,
            Signal::Terminal => Thread::Terminal,
            Signal::Unclear => Thread::Maybe,
            Signal::Other => Thread::Elsewhere,
        }
    }
}

/// 描述符 `epfd` 上的 epoll 实例在关注什么——套在里面的实例再往下追
/// `depth` 层。
fn epoll_watch(fds: &impl Descriptors, terminal: &Terminal, epfd: u64, depth: usize) -> Word {
    // 那里没有实例——号读错了，或者描述符此后被关了。
    if fds.link(epfd).as_deref() != Some(EPOLL_LINK) {
        return Word::UNCLEAR;
    }
    // 每个 eventpoll、eventfd、timerfd、signalfd 都是这一个匿名 inode：
    // 不是它的文件就不是 epoll 实例。
    let Some(anonymous) = fds.file(epfd) else {
        return Word::UNCLEAR;
    };
    // 列表再长也要逐个过：自带文件名的行不用再问描述符，只有匿名文件、
    // 或老内核没写文件名的行，才去问它的描述符。
    let Some(targets) = fds.fdinfo(epfd).and_then(|info| epoll_targets(&info)) else {
        return Word::UNCLEAR;
    };
    let mut word = Word::OTHER;
    for target in targets.iter().filter(|target| target.reads()) {
        word = word.and(match target.file {
            Some(file) if terminal.files.contains(&file) => Word::TERMINAL,
            Some(file) if terminal.masters.contains(&file) => Word::MASTER,
            Some(file) if Some(file.dev) == terminal.slaves => Word::TERMINAL,
            Some(file) if file != anonymous => Word::OTHER,
            _ => target_watch(fds, terminal, target, depth),
        });
        if word.settled() {
            break;
        }
    }
    word
}

/// 被关注的文件是什么，去问它的描述符：一个匿名文件——也许是它自己的
/// epoll 实例——或者老内核写不出文件名的行。
fn target_watch(
    fds: &impl Descriptors,
    terminal: &Terminal,
    target: &EpollTarget,
    depth: usize,
) -> Word {
    // 号被关掉或复用之后，它原来命名的东西就藏起来了。
    if target.file.is_some() && fds.file(target.fd) != target.file {
        return Word::UNCLEAR;
    }
    descriptor_watch(fds, terminal, target.fd, depth)
}

/// 描述符 `fd` 对一次等待意味着什么，看它指向哪里：一个终端——会话的或
/// 别的——终端的主端，再往下 `depth` 层的 epoll 实例，或者别的什么。
fn descriptor_watch(fds: &impl Descriptors, terminal: &Terminal, fd: u64, depth: usize) -> Word {
    match fds.link(fd) {
        None => Word::UNCLEAR,
        Some(link) if link == EPOLL_LINK => match depth.checked_sub(1) {
            Some(depth) => epoll_watch(fds, terminal, fd, depth),
            None => Word::UNCLEAR,
        },
        Some(link) if terminal.leads_here(&link) || is_terminal_slave(&link) => Word::TERMINAL,
        Some(link) if is_terminal_master(&link) => Word::MASTER,
        Some(_) => Word::OTHER,
    }
}

/// 一个 `poll` 或 `select` 等着读的那些描述符是什么。
fn list_watch(fds: &impl Descriptors, terminal: &Terminal, inputs: &[u64]) -> Word {
    let mut word = Word::OTHER;
    for &fd in inputs {
        word = word.and(descriptor_watch(fds, terminal, fd, EPOLL_MAX_DEPTH));
        if word.settled() {
            break;
        }
    }
    word
}

/// 地址 `at` 处 `count` 项的 `poll` 等着读什么：它的数组，按参数说的
/// 位置从进程内存里读出来。
fn poll_watch(fds: &impl Descriptors, terminal: &Terminal, at: u64, count: u64) -> Word {
    let Some(count) = usize::try_from(count)
        .ok()
        .filter(|&count| count <= WAIT_LIST_MAX)
    else {
        return Word::UNCLEAR;
    };
    match fds.memory(at, count * POLLFD_SIZE) {
        Some(array) => list_watch(fds, terminal, &poll_inputs(&array)),
        None => Word::UNCLEAR,
    }
}

/// 小于 `count` 的描述符上的一次 `select` 等着读什么：它的读集合，从进程
/// 内存里读出来——一个也没有，它就不等着读任何东西。
fn select_watch(fds: &impl Descriptors, terminal: &Terminal, count: u64, read_set: u64) -> Word {
    if read_set == 0 {
        return Word::OTHER;
    }
    let Some(bits) = usize::try_from(count)
        .ok()
        .filter(|&bits| bits <= WAIT_LIST_MAX)
    else {
        return Word::UNCLEAR;
    };
    match fds.memory(read_set, bits.div_ceil(64) * FD_SET_WORD) {
        Some(set) => list_watch(fds, terminal, &select_inputs(&set, count)),
        None => Word::UNCLEAR,
    }
}

/// `link` 是不是指向一个终端的从端，`/dev/pts/N`——中继后面的程序拥有的
/// 那种、和会话一样的终端？
fn is_terminal_slave(link: &str) -> bool {
    link.strip_prefix("/dev/pts/")
        .is_some_and(|name| !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_digit()))
}

/// `link` 是不是指向一个终端的主端——`/dev/ptmx`，或容器里 `/dev/ptmx`
/// 指向的 `/dev/pts/ptmx`？
fn is_terminal_master(link: &str) -> bool {
    link == "/dev/ptmx" || link == "/dev/pts/ptmx"
}

/// 对看过的每个线程下结论：任何地方有读者就是 [`Probe::Reading`]；否则
/// 只要有完全没看成的（`blind`）就是 [`Probe::Unknown`]——什么都没看到也
/// 一样；有线程可能在等终端就是 [`Probe::Polling`]，只等别的就是
/// [`Probe::Elsewhere`]，全都忙才是 [`Probe::Idle`]。
#[must_use]
pub fn combine(threads: &[Thread], blind: bool) -> Probe {
    if threads.contains(&Thread::Reading) {
        return Probe::Reading;
    }
    if blind || threads.is_empty() {
        return Probe::Unknown;
    }
    if threads
        .iter()
        .any(|thread| matches!(thread, Thread::Terminal | Thread::Relay | Thread::Maybe))
    {
        return Probe::Polling;
    }
    if threads.contains(&Thread::Elsewhere) {
        return Probe::Elsewhere;
    }
    Probe::Idle
}

/// 一个进程什么时候启动、用掉多少 CPU，来自它的 `/proc/PID/stat` 行，
/// 单位是时钟滴答。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessClock {
    /// 启动时刻——用来分辨同一个 pid 现在是新进程还是原来那个。
    pub start: u64,
    /// 用户态加系统态时间。
    pub cpu: u64,
}

/// 探测看到的一个会话进程。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessSample {
    pub pid: u32,
    /// 在它下面找到它的进程——树根是 `None`。
    pub parent: Option<u32>,
    /// 它的时钟——stat 行读不到时是 `None`。
    pub clock: Option<ProcessClock>,
    /// 它的每个线程卡在什么里。
    pub threads: Vec<Thread>,
}

/// 一次探测看的时候每个进程已经用掉的 CPU——下一次探测拿它衡量工作
/// （[`verdict`]）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Work {
    /// 用掉的 CPU，按 pid 和启动时刻记。
    cpu: std::collections::HashMap<(u32, u64), u64>,
}

impl Work {
    /// `samples` 说每个进程用掉了多少。
    #[must_use]
    pub fn of(samples: &[ProcessSample]) -> Self {
        let cpu = samples
            .iter()
            .filter_map(|sample| {
                let clock = sample.clock?;
                Some(((sample.pid, clock.start), clock.cpu))
            })
            .collect();
        Self { cpu }
    }

    /// 进程 `pid`（按 `clock` 现在认出的那个）自这次读数以来是否干过活？
    /// 读数见过的，要看它此后用没用 CPU；没见过的——此后才启动，或 pid
    /// 被新进程占了——立刻算：工作已经开始，不管它用掉了多少，因为 rustc
    /// 交给链接器的那个链接器，头十毫秒里连一个滴答都还没用。完全没有
    /// 读数时，既没有新进程，也没有谁增长。
    fn worked(&self, pid: u32, clock: ProcessClock) -> bool {
        match self.cpu.get(&(pid, clock.start)) {
            Some(&then) => clock.cpu > then,
            None => !self.cpu.is_empty(),
        }
    }
}

/// 对整棵树的结论：[`combine`] 作用于每个线程，只是“有后代在干活——自
/// `before` 以来用过 CPU——的进程”，它那些不可能藏着提示符的等待都算
/// 干活。父进程等一个正在编译的子进程的输出，是那份工作的一部分：cargo
/// 轮询 rustc 的管道，npm 的事件循环等 webpack 的——等的都不是终端
/// （[`Thread::Elsewhere`]）。中继的等待（[`Thread::Relay`]）也一样：它
/// 转发按键给的那个程序有自己的终端，若它有提示符，会在那里被看到。等
/// 终端的等待永远不算干活，不管子进程在做什么——bash 在提示符处、后台
/// 有任务在跑，REPL 压着它启动的子进程——看不清的等待和读终端也不算。
/// 只有干活那个进程**上面**的进程才计数：自己线程在干活的程序，或忙
/// 兄弟旁边的程序，等的东西不属于它们。
#[must_use]
pub fn verdict(samples: &[ProcessSample], before: &Work, blind: bool) -> Probe {
    let parents: std::collections::HashMap<u32, Option<u32>> = samples
        .iter()
        .map(|sample| (sample.pid, sample.parent))
        .collect();
    let mut watching = std::collections::HashSet::new();
    for sample in samples {
        if !sample
            .clock
            .is_some_and(|clock| before.worked(sample.pid, clock))
        {
            continue;
        }
        let mut above = sample.parent;
        // 标过的祖先，它的祖先自然也标过了。
        while let Some(pid) = above
            && watching.insert(pid)
        {
            above = parents.get(&pid).copied().flatten();
        }
    }
    let threads: Vec<Thread> = samples
        .iter()
        .flat_map(|sample| {
            let watching = watching.contains(&sample.pid);
            sample.threads.iter().map(move |&thread| match thread {
                Thread::Elsewhere | Thread::Relay if watching => Thread::Busy,
                other => other,
            })
        })
        .collect();
    combine(&threads, blind)
}

/// 一个进程的时钟，来自它的 `/proc/PID/stat` 行——第 14、15 域（用户态和
/// 系统态时间）和第 22 域（启动时刻），从括号里的名字之后数起，名字里
/// 什么字符都可能有。
#[must_use]
pub fn stat_clock(stat: &str) -> Option<ProcessClock> {
    Some(ProcessClock {
        start: stat_field(stat, 22)?,
        cpu: stat_field(stat, 14)?.checked_add(stat_field(stat, 15)?)?,
    })
}

/// `stat` 行括号之后第 `n` 个域（`n` 按整行数，名字是第 2 域）。
fn stat_field(stat: &str, n: usize) -> Option<u64> {
    let (_, rest) = stat.rsplit_once(')')?;
    rest.split_whitespace().nth(n.checked_sub(3)?)?.parse().ok()
}

/// 描述符链接 `target` 是否指向会话的终端——它自己的路径，或 `/dev/tty`，
/// 会话里每个进程的控制终端（`ssh` 和 `git` 就是从那里读密码的）。
#[must_use]
pub fn is_session_terminal(target: &Path, terminal: &Path) -> bool {
    target == terminal || target == Path::new("/dev/tty")
}

/// 一次探测最多看多少个线程；比这更大的树留作 [`Probe::Unknown`]，而不是
/// 永远走下去。
#[cfg(target_os = "linux")]
const PROBE_MAX_TASKS: usize = 1024;

/// 以 `pid` 为根的树里的进程都卡在什么里，以 `terminal` 处的终端
/// （它的 `/dev/pts/N` 路径）为准。`work` 是上次探测读到的各进程 CPU，
/// 这次拿它比较，然后替换掉（[`verdict`]）。
#[cfg(target_os = "linux")]
#[must_use]
pub fn probe(pid: u32, terminal: &Path, work: &mut Work) -> Probe {
    if Arch::HOST == Arch::Other {
        return Probe::Unknown;
    }
    let terminal = Terminal::of(terminal);
    let mut samples = Vec::new();
    let mut blind = false;
    let mut todo = vec![(pid, None)];
    let mut seen = 0usize;
    while let Some((pid, parent)) = todo.pop() {
        let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
            continue; // 列出来之后已经没了
        };
        let clock = std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|stat| stat_clock(&stat));
        let mut threads = Vec::new();
        for task in tasks.flatten() {
            seen += 1;
            if seen > PROBE_MAX_TASKS {
                return Probe::Unknown;
            }
            let dir = task.path();
            match std::fs::read_to_string(dir.join("syscall")) {
                // 照读不误，尽管看描述符的时候线程可能已经离开这个等待：
                // 下一次探测会看到它去了哪儿。怀疑一个已经挪走的等待，会
                // 让一个不停进出等待的忙碌事件循环一遍遍地重新变成可能的
                // 提示符。
                Ok(line) => {
                    let fds = TaskDescriptors { dir: &dir };
                    threads.push(classify(Arch::HOST, &line, &fds, &terminal));
                }
                // 别人的进程——`sudo` 和它跑的东西。
                Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => blind = true,
                Err(_) => continue, // 退出了，或是僵尸：什么也没等
            }
            // 没有 `children` 文件的内核藏起了树的其余部分；忙碌的父进程
            // 也说不出有个子进程在读。
            match std::fs::read_to_string(dir.join("children")) {
                Ok(children) => todo.extend(
                    children
                        .split_whitespace()
                        .filter_map(|child| child.parse::<u32>().ok())
                        .map(|child| (child, Some(pid))),
                ),
                Err(_) => blind = true,
            }
        }
        samples.push(ProcessSample {
            pid,
            parent,
            clock,
            threads,
        });
    }
    let verdict = verdict(&samples, work, blind);
    *work = Work::of(&samples);
    verdict
}

/// 一个线程的描述符，从它的 `/proc/PID/task/TID` 目录读。
#[cfg(target_os = "linux")]
struct TaskDescriptors<'a> {
    dir: &'a Path,
}

#[cfg(target_os = "linux")]
impl Descriptors for TaskDescriptors<'_> {
    fn wait_channel(&self) -> Option<String> {
        std::fs::read_to_string(self.dir.join("wchan")).ok()
    }

    fn link(&self, fd: u64) -> Option<String> {
        let target = std::fs::read_link(self.dir.join("fd").join(fd.to_string())).ok()?;
        Some(target.to_string_lossy().into_owned())
    }

    fn file(&self, fd: u64) -> Option<FileId> {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(self.dir.join("fd").join(fd.to_string())).ok()?;
        Some(FileId::from_stat(meta.ino(), meta.dev()))
    }

    fn fdinfo(&self, fd: u64) -> Option<String> {
        std::fs::read_to_string(self.dir.join("fdinfo").join(fd.to_string())).ok()
    }

    fn memory(&self, address: u64, len: usize) -> Option<Vec<u8>> {
        use std::os::unix::fs::FileExt;
        let memory = std::fs::File::open(self.dir.join("mem")).ok()?;
        let mut bytes = vec![0; len];
        memory.read_exact_at(&mut bytes, address).ok()?;
        Some(bytes)
    }
}

/// 别处没有 `/proc` 可问：结论交给别的线索。
#[cfg(not(target_os = "linux"))]
#[must_use]
pub fn probe(_pid: u32, _terminal: &Path, _work: &mut Work) -> Probe {
    Probe::Unknown
}

/// 一行 `/proc/PID/stat` 里写的进程组——括号之后第五个域，名字里什么字符
/// 都可能有。
#[must_use]
pub fn stat_group(stat: &str) -> Option<u32> {
    let (_, rest) = stat.rsplit_once(')')?;
    rest.split_whitespace().nth(2)?.parse().ok()
}

/// ts-node 和 tsx 的入口，Node 的 REPL 就藏在它们后面。
const COMPILER_ENTRIES: [&str; 4] = [
    "/node_modules/ts-node/dist/bin.js",
    "/node_modules/tsx/dist/cli.mjs",
    "/node_modules/tsx/dist/cli.cjs",
    "/node_modules/tsx/dist/cli.js",
];

/// `argv` 是不是 **Node 自己的 REPL**——`node` 没带任何脚本，或者
/// ts-node、tsx，编译器后面的 Node REPL？在量过的 REPL 里，它是那个在
/// 跑交给它的行（顶层 `await`）时把终端留在 raw 模式的，所以那时的沉默
/// 是干活，不是提问（`pty::session`）。读得保守：凡不显然是 REPL 的——
/// 脚本、求值、值可能是脚本的选项——都不是。
#[must_use]
pub fn node_repl_argv(argv: &[&str]) -> bool {
    node_repl_argv_with(argv, &|script| Some(PathBuf::from(script)))
}

/// 只有真正的脚本操作数才经过 `resolve`：选项值、预载名和求值的
/// JavaScript 在这里永远不是文件系统路径。
fn node_repl_argv_with(argv: &[&str], resolve: &dyn Fn(&str) -> Option<PathBuf>) -> bool {
    let Some((program, args)) = argv.split_first() else {
        return false;
    };
    let name = program.rsplit('/').next().unwrap_or(program);
    if !matches!(name, "node" | "nodejs") {
        return false;
    }
    node_repl_args(args.iter().copied(), false, resolve)
}

/// V8 的尺寸选项：值必须用 `=` 接上，而且必须是个数。
const SIZE_OPTIONS: [&str; 4] = [
    "--max-old-space-size",
    "--max-semi-space-size",
    "--initial-old-space-size",
    "--stack-size",
];

/// 值在下一个参数里的选项。
const VALUE_OPTIONS: [&str; 7] = [
    "-r",
    "--require",
    "--import",
    "--loader",
    "--experimental-loader",
    "-C",
    "--conditions",
];

/// 对“是不是 REPL”没有影响的开关。
const PLAIN_FLAGS: [&str; 12] = [
    "--inspect",
    "--inspect-brk",
    "--inspect-wait",
    "--no-warnings",
    "--trace-warnings",
    "--no-deprecation",
    "--trace-deprecation",
    "--enable-source-maps",
    "--experimental-repl-await",
    "--no-experimental-repl-await",
    "--experimental-strip-types",
    "--no-experimental-strip-types",
];

/// 只在非编译器 REPL 上成立的 GC 开关。
const GC_FLAGS: [&str; 6] = [
    "--expose-gc",
    "--no-expose-gc",
    "--trace-gc",
    "--no-trace-gc",
    "--jitless",
    "--no-jitless",
];

/// 只在编译器 REPL 上成立的开关。
const COMPILER_FLAGS: [&str; 4] = ["--transpile-only", "--transpileOnly", "--esm", "--swc"];

/// 值接在 `=` 后面、本身不改变 REPL 判断的选项。
const PREFIXED_VALUES: [&str; 8] = [
    "--require=",
    "--import=",
    "--loader=",
    "--experimental-loader=",
    "--conditions=",
    "--inspect=",
    "--inspect-brk=",
    "--inspect-wait=",
];

/// 只认效果已知的选项。特别是 `--run`、`--test` 这类应用模式不算 REPL。
fn node_repl_args<'a>(
    mut args: impl Iterator<Item = &'a str>,
    compiler: bool,
    resolve: &dyn Fn(&str) -> Option<PathBuf>,
) -> bool {
    let mut evaluates = false;
    let mut interactive = false;
    while let Some(raw) = args.next() {
        // Node/V8 也接受选项名里的下划线。操作数绝不规范化：预载路径或
        // 求值是不透明文本。
        let normalized;
        let arg = if !compiler && raw.starts_with("--") {
            normalized = normalize_option(raw);
            normalized.as_str()
        } else {
            raw
        };
        let (option, attached) = match arg.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (arg, None),
        };
        if !compiler && SIZE_OPTIONS.contains(&option) {
            let Some(value) = attached else {
                return false;
            };
            // V8 要求值接在 `=` 后面。缺了或格式不对的尺寸不能把一次非法
            // 调用变成 REPL。
            if !value.bytes().all(|byte| byte.is_ascii_digit()) || value.parse::<u64>().is_err() {
                return false;
            }
            continue;
        }
        match arg {
            "-i" | "--interactive" => interactive = true,
            "-e" | "--eval" | "-p" | "--print" => {
                evaluates = true;
                if args.next().is_none() {
                    return false;
                }
            }
            arg if VALUE_OPTIONS.contains(&arg) => {
                if args.next().is_none() {
                    return false;
                }
            }
            _ if arg.starts_with("--eval=") || arg.starts_with("--print=") => evaluates = true,
            _ if arg.starts_with("-e") || arg.starts_with("-p") => evaluates = true,
            "--" => {
                return match args.next() {
                    Some(script) => !compiler && !evaluates && compiler_repl(script, args, resolve),
                    None => !evaluates || interactive,
                };
            }
            arg if PLAIN_FLAGS.contains(&arg) => {}
            arg if !compiler && GC_FLAGS.contains(&arg) => {}
            arg if compiler && COMPILER_FLAGS.contains(&arg) => {}
            _ if PREFIXED_VALUES.iter().any(|prefix| arg.starts_with(prefix)) => {}
            _ if arg.starts_with('-') => return false,
            script => return !compiler && !evaluates && compiler_repl(script, args, resolve),
        }
    }
    !evaluates || interactive
}

/// 长选项名里的下划线换成连字符，值原样保留。
fn normalize_option(arg: &str) -> String {
    let end = arg.find('=').unwrap_or(arg.len());
    format!("{}{}", arg[..end].replace('_', "-"), &arg[end..])
}

/// `script` 被 node 带着 `rest` 跑时，是不是 ts-node 或 tsx 的 REPL——
/// 是它们的入口，自己没接到脚本？
fn compiler_repl<'a>(
    script: &str,
    rest: impl Iterator<Item = &'a str>,
    resolve: &dyn Fn(&str) -> Option<PathBuf>,
) -> bool {
    let entry = |script: &str| COMPILER_ENTRIES.iter().any(|end| script.ends_with(end));
    // REPL 加载之后可能改了 cwd，已知的入口仍然是证据。只有不认识的
    // 别名才需要文件系统解析。
    let recognised =
        entry(script) || resolve(script).is_some_and(|path| path.to_str().is_some_and(entry));
    recognised && node_repl_args(rest, true, resolve)
}

/// 解析一个运行中进程的脚本，包括 PATH 启动器的符号链接。相对操作数属于
/// 它的 cwd，绝不是助手的。绝对路径在 `/proc/PID/cwd` 读不到时也能解析。
#[cfg(target_os = "linux")]
fn resolve_process_script(pid: u32, script: &str) -> Option<PathBuf> {
    let script = Path::new(script);
    let path = if script.is_absolute() {
        script.to_path_buf()
    } else {
        PathBuf::from(format!("/proc/{pid}/cwd")).join(script)
    };
    std::fs::canonicalize(path).ok()
}

/// 进程组 `group` 里跑的是不是 **Node 的 REPL**（[`node_repl_argv`]）——
/// 组长或组里它下面的任何一个进程，shell 命令启动的 REPL（`cd app &&
/// node`）也算？从 `/proc/PID/cmdline` 读；进程读不到时是 `false`。
#[cfg(target_os = "linux")]
#[must_use]
pub fn group_runs_node_repl(group: u32) -> bool {
    let in_group = |pid: u32| {
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|stat| stat_group(&stat))
            == Some(group)
    };
    let mut pending = vec![group];
    let mut seen = 0;
    while let Some(pid) = pending.pop() {
        seen += 1;
        if seen > PROBE_MAX_TASKS {
            break;
        }
        if std::fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|cmdline| {
            let cmdline = String::from_utf8_lossy(&cmdline);
            let argv: Vec<&str> = cmdline.split_terminator('\0').collect();
            node_repl_argv_with(&argv, &|script| resolve_process_script(pid, script))
        }) {
            return true;
        }
        let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
            continue;
        };
        for children in tasks
            .flatten()
            .filter_map(|task| std::fs::read_to_string(task.path().join("children")).ok())
        {
            pending.extend(
                children
                    .split_whitespace()
                    .filter_map(|child| child.parse::<u32>().ok())
                    .filter(|&child| in_group(child)),
            );
        }
    }
    false
}

/// 进程组 `group` 最底下的那个程序的名字（`/proc/PID/comm`）——它在组内
/// 的血脉末梢：终端的前台程序。带作业控制的 shell 给每个作业一个自己的
/// 组，组长就是那个程序；只跑一条命令的 shell（`sh -c 'vim x.py'`）把它
/// 留在自己的组里，在 shell 下面。进程读不到时是 `None`。
#[cfg(target_os = "linux")]
#[must_use]
pub fn group_program(group: u32) -> Option<String> {
    let in_group = |pid: u32| {
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|stat| stat_group(&stat))
            == Some(group)
    };
    let mut pid = group;
    for _ in 0..PROBE_MAX_DEPTH {
        let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
            break;
        };
        let child = tasks
            .flatten()
            .filter_map(|task| std::fs::read_to_string(task.path().join("children")).ok())
            .flat_map(|children| {
                children
                    .split_whitespace()
                    .filter_map(|child| child.parse::<u32>().ok())
                    .collect::<Vec<_>>()
            })
            .filter(|&child| in_group(child))
            .last();
        match child {
            Some(child) => pid = child,
            None => break,
        }
    }
    let comm = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    Some(comm.trim_end().to_string())
}

/// [`group_program`] 最多往进程组下面追多深。
#[cfg(target_os = "linux")]
const PROBE_MAX_DEPTH: usize = 64;

#[cfg(test)]
mod tests {
    use super::*;

    /// 会话里看到的文件：它的终端、`/dev/tty`、每个 eventpoll 和 eventfd
    /// 共用的那个匿名 inode，以及一个 socket。
    const PTS: FileId = FileId {
        ino: 3,
        dev: (0, 27),
    };
    const DEV_TTY: FileId = FileId {
        ino: 9,
        dev: (0, 6),
    };
    const ANON: FileId = FileId {
        ino: 0x80e,
        dev: (0, 16),
    };
    const SOCKET: FileId = FileId {
        ino: 0x303c,
        dev: (0, 9),
    };
    /// 子进程的 stdout 和 stderr，父进程读它们时持有的样子。
    const PIPE: FileId = FileId {
        ino: 77,
        dev: (0, 13),
    };
    const PIPE_2: FileId = FileId {
        ino: 78,
        dev: (0, 13),
    };
    /// 同一台 `devpts` 上的另一个终端——`script` 跑命令用的那个，
    /// `/dev/pts/1`。
    const OTHER_PTS: FileId = FileId {
        ino: 4,
        dev: (0, 27),
    };
    /// 终端的主端，以 `/dev/ptmx` 打开。
    const PTMX: FileId = FileId {
        ino: 0x57,
        dev: (0, 6),
    };

    /// 一个进程的描述符表：每个指向哪里、是哪个文件、epoll 实例的关注
    /// 列表，以及 `poll`/`select` 放描述符的那段进程内存。
    #[derive(Default)]
    struct Fds {
        links: std::collections::HashMap<u64, String>,
        files: std::collections::HashMap<u64, FileId>,
        infos: std::collections::HashMap<u64, String>,
        memory: std::collections::HashMap<u64, Vec<u8>>,
        wait_channel: Option<String>,
    }

    impl Fds {
        fn fd(mut self, fd: u64, link: &str, file: FileId) -> Self {
            self.links.insert(fd, link.to_string());
            self.files.insert(fd, file);
            self
        }

        /// `address` 处的 `bytes` 个字节的进程内存。
        fn memory(mut self, address: u64, bytes: Vec<u8>) -> Self {
            self.memory.insert(address, bytes);
            self
        }

        /// `fd` 上一个 epoll 实例，关注列表是 `lines`。
        fn epoll(self, fd: u64, lines: &[&str]) -> Self {
            let mut table = self.fd(fd, EPOLL_LINK, ANON);
            let info = format!(
                "pos:\t0\nflags:\t02000002\nmnt_id:\t15\nino:\t2062\n{}\n",
                lines.join("\n")
            );
            table.infos.insert(fd, info);
            table
        }
    }

    impl Descriptors for Fds {
        fn wait_channel(&self) -> Option<String> {
            self.wait_channel.clone()
        }

        fn link(&self, fd: u64) -> Option<String> {
            self.links.get(&fd).cloned()
        }

        fn file(&self, fd: u64) -> Option<FileId> {
            self.files.get(&fd).copied()
        }

        fn fdinfo(&self, fd: u64) -> Option<String> {
            self.infos.get(&fd).cloned()
        }

        fn memory(&self, address: u64, len: usize) -> Option<Vec<u8>> {
            let bytes = self.memory.get(&address)?;
            Some(bytes.get(..len)?.to_vec())
        }
    }

    fn session_terminal() -> Terminal {
        Terminal {
            path: std::path::PathBuf::from("/dev/pts/0"),
            files: vec![PTS, DEV_TTY],
            slaves: Some(PTS.dev),
            masters: vec![PTMX],
        }
    }

    /// 一个 `poll` 的数组，按内核读的样子：每项 `int fd; short events;
    /// short revents`。
    fn pollfds(entries: &[(i32, u16)]) -> Vec<u8> {
        entries
            .iter()
            .flat_map(|&(fd, events)| {
                let mut entry = fd.to_ne_bytes().to_vec();
                entry.extend_from_slice(&events.to_ne_bytes());
                entry.extend_from_slice(&0u16.to_ne_bytes());
                entry
            })
            .collect()
    }

    /// 一个 `select` 集合，`words` 个字，标出 `fds` 里的描述符：字
    /// `fd / 64` 的第 `fd % 64` 位。
    fn fd_set(fds: &[u64], words: usize) -> Vec<u8> {
        let mut set = vec![0u64; words];
        for &fd in fds {
            set[usize::try_from(fd / 64).expect("small")] |= 1 << (fd % 64);
        }
        set.iter().flat_map(|word| word.to_ne_bytes()).collect()
    }

    /// `at` 处 `count` 项数组上的一次 `poll`（x86_64）。
    fn poll_call(at: u64, count: u64) -> String {
        format!("7 {at:#x} {count:#x} 0xffffffff 0x0 0x0 0x0 0x7ffd 0x7f")
    }

    /// 小于 `count` 的描述符上的一次 `pselect6`（x86_64），读集合在
    /// `read_set`。
    fn select_call(count: u64, read_set: u64) -> String {
        format!("270 {count:#x} {read_set:#x} 0x0 0x0 0x0 0x7ffd 0x7ffd 0x7f")
    }

    /// 一个终端在前三个描述符上的进程。
    fn with_terminal() -> Fds {
        Fds::default()
            .fd(0, "/dev/pts/0", PTS)
            .fd(1, "/dev/pts/0", PTS)
            .fd(2, "/dev/pts/0", PTS)
    }

    /// `epfd` 上的 `epoll_pwait`（x86_64）。
    fn epoll_call(epfd: u64) -> String {
        format!("281 {epfd:#x} 0x7f1cd77fd5dc 0x80 0x752f 0x0 0x8 0x7f1cd77fd4f8 0x46f4a3")
    }

    fn on_x86(line: &str, fds: &Fds) -> Thread {
        classify(Arch::X86_64, line, fds, &session_terminal())
    }

    /// 采样树里的一个进程：pid、挂在谁下面、启动时刻和用掉的 CPU，以及
    /// 各线程卡在什么里。
    fn sampled(pid: u32, parent: Option<u32>, cpu: u64, threads: &[Thread]) -> ProcessSample {
        ProcessSample {
            pid,
            parent,
            clock: Some(ProcessClock {
                start: u64::from(pid) * 10,
                cpu,
            }),
            threads: threads.to_vec(),
        }
    }

    /// cargo 的 stat 行，构建中途看到的：用户态 150 个滴答、系统态 30 个，
    /// 启动于开机后 8 765 432 个滴答。
    const CARGO_STAT: &str = "397 (cargo) S 396 397 1 34816 397 4194560 12345 0 0 0 150 \
        30 0 0 20 0 5 0 8765432 123456789 5000 18446744073709551615";

    #[cfg(target_os = "linux")]
    #[test]
    fn compiler_repl_path_resolves_in_the_process_cwd() {
        use std::io::Read;
        use std::os::unix::{fs::symlink, process::CommandExt};
        use std::process::{Command, Stdio};

        let dir = tempfile::tempdir().unwrap();
        let runs = |script: &str, rest: &[&str]| {
            let mut child = Command::new("/bin/sh")
                .arg0("node")
                .arg(script)
                .args(rest)
                .current_dir(dir.path())
                .process_group(0)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            // `spawn` 可能在 exec 的 /proc 过渡期就返回。终端工具也是在
            // 第一个提示符之后才认出 REPL 的。
            let mut ready = [0; 5];
            child
                .stdout
                .as_mut()
                .unwrap()
                .read_exact(&mut ready)
                .unwrap();
            assert_eq!(&ready, b"ready");
            let recognised = group_runs_node_repl(child.id());
            let _ = child.kill();
            child.wait().unwrap();
            recognised
        };
        for (package, entry) in [("ts-node", "bin.js"), ("tsx", "cli.mjs")] {
            let target = dir
                .path()
                .join(format!("node_modules/{package}/dist/{entry}"));
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            // 一个 shell 夹具：用真实的 /proc 文件提供可控的 argv 和 cwd，
            // 内建的 read 让它活着，又不带子进程。
            std::fs::write(&target, "printf ready; read answer\n").unwrap();
            let alias = dir.path().join(package);
            symlink(&target, &alias).unwrap();
            for script in [alias.to_str().unwrap(), package] {
                assert!(
                    runs(script, &[]),
                    "the process runs its compiler through {script}"
                );
                assert!(
                    !runs(script, &["app.ts"]),
                    "a compiler running a script is no REPL"
                );
                assert!(
                    !node_repl_argv(&["node", script]),
                    "the public argv matcher does no I/O"
                );
            }
            // 绝对操作数不依赖可读的进程 cwd。
            assert_eq!(
                resolve_process_script(u32::MAX, alias.to_str().unwrap()),
                Some(target.canonicalize().unwrap())
            );
            assert_eq!(resolve_process_script(u32::MAX, package), None);
            std::fs::remove_file(&alias).unwrap();
            std::fs::write(&alias, "printf ready; read answer\n").unwrap();
            assert!(
                !runs(package, &[]),
                "a matching launcher name alone proves nothing"
            );
        }
    }

    #[test]
    fn compiler_path_resolution_skips_evaluations_and_preloads() {
        let resolve = |_: &str| -> Option<PathBuf> { panic!("this argument is not a script") };
        assert!(node_repl_argv_with(
            &["node", "--require", "./ts-node"],
            &resolve
        ));
        assert!(!node_repl_argv_with(
            &["node", "--eval", "./ts-node"],
            &resolve
        ));
        assert!(!node_repl_argv_with(
            &["node", "--eval=./ts-node"],
            &resolve
        ));
        assert!(!node_repl_argv_with(&["node", "--run=./ts-node"], &resolve));
    }

    #[test]
    fn known_compiler_entries_need_no_resolver() {
        // REPL 加载相对入口之后可能改了 cwd；它原来那个已知的脚本路径
        // 仍然算证据，不需要碰文件系统。
        let unavailable = |_: &str| None;
        for script in [
            "./node_modules/ts-node/dist/bin.js",
            "./node_modules/tsx/dist/cli.mjs",
            "/app/node_modules/ts-node/dist/bin.js",
        ] {
            assert!(
                node_repl_argv_with(&["node", script], &unavailable),
                "{script}"
            );
            assert!(!node_repl_argv_with(
                &["node", script, "app.ts"],
                &unavailable
            ));
        }
    }

    #[test]
    fn nodes_own_repl_is_read_from_its_arguments() {
        // Node 的 REPL 在跑顶层 `await` 时把终端留在 raw 模式
        // （`pty::session`）：`node` 不带脚本，选项随它……
        for argv in [
            &["node"][..],
            &["/usr/bin/node"],
            &["nodejs"],
            &["node", "--inspect", "--no-warnings"],
            &["node", "-r", "dotenv/config"],
            &["node", "--require", "x", "--import=tsx"],
            &["node", "-i"],
            &["node", "-e", "globalThis.x = 1", "-i"],
            // ……以及 ts-node 和 tsx，编译器后面的 Node REPL。
            &["node", "/usr/lib/node_modules/ts-node/dist/bin.js"],
            &[
                "node",
                "/opt/node22/lib/node_modules/ts-node/dist/bin.js",
                "--transpile-only",
            ],
            &["node", "/root/.npm/_npx/9f1/node_modules/tsx/dist/cli.mjs"],
            &["node", "/app/node_modules/tsx/dist/cli.mjs"],
        ] {
            assert!(node_repl_argv(argv), "{argv:?}");
        }
        // 脚本——一个问自己问题的 readline 程序——不是，求值不是，别的
        // 程序也不是。
        for argv in [
            &["node", "count.js"][..],
            &["node", "--", "count.js"],
            &["node", "-e", "require('readline')"],
            &["node", "-p", "1 + 1"],
            &["node", "/opt/node22/bin/ts-node", "app.ts"],
            &[
                "node",
                "/app/node_modules/tsx/dist/cli.mjs",
                "watch",
                "src/x.ts",
            ],
            &["node", "/tmp/tsx"],
            &["node", "/tmp/ts-node"],
            &["node", "/tmp/tsx/dist/cli.mjs"],
            &["node", "/tmp/ts-node/dist/bin.js"],
            &["node", "--run=dev"],
            &["node", "-econsole.log(1)"],
            &["node", "--mystery-option=value"],
            &["node", "/app/node_modules/tsx/dist/cli.mjs", "--eval=1"],
            &["node", "--require"],
            &["python3"],
            &["bash", "-c", "node"],
            &[],
        ] {
            assert!(!node_repl_argv(argv), "{argv:?}");
        }
    }

    #[test]
    fn node_runtime_options_keep_the_repl_but_not_app_modes() {
        for argv in [
            &["node", "--max-old-space-size=4096"][..],
            &["node", "--max_old_space_size=4096"],
            &["node", "--max_semi_space_size=16"],
            &["node", "--initial-old-space-size=0", "--stack-size=984"],
            &["node", "--expose-gc", "--trace-gc", "--jitless"],
            &["node", "--no-expose-gc", "--no-trace-gc", "--no-jitless"],
            &[
                "node",
                "--max-old-space-size=4096",
                "--require",
                "my_module",
            ],
            &["node", "--max-old-space-size=4096", "-i", "-e", "0"],
        ] {
            assert!(node_repl_argv(argv), "{argv:?}");
        }
        for argv in [
            &["node", "--max-old-space-size=4096", "app.js"][..],
            &["node", "--max-old-space-size", "4096"],
            &["node", "--max_semi_space_size", "16"],
            &["node", "--stack-size", "984"],
            &["node", "--max-old-space-size", "4096", "--", "app.js"],
            &["node", "--max-old-space-size", "--run=dev"],
            &["node", "--max-old-space-size=4096", "--run=dev"],
            &["node", "--max-old-space-size=4096", "--test"],
            &["node", "--max-old-space-size=4096", "--watch"],
            &["node", "--max-old-space-size=4096", "--check"],
            &[
                "node",
                "--max-old-space-size=4096",
                "--experimental-sea-config=sea.json",
            ],
            &["node", "--max-old-space-size=4096", "--build-snapshot"],
            &[
                "node",
                "--max-old-space-size=4096",
                "--experimental-config-file=config.json",
            ],
            &[
                "node",
                "--max-old-space-size=4096",
                "-e",
                "process.stdin.resume()",
            ],
            &["node", "--max-old-space-size=4096", "--print=1"],
            &["node", "--max-old-space-size"],
            &["node", "--max-old-space-size="],
            &["node", "--max-old-space-size=not-a-number"],
            &["node", "--stack-size=-1"],
            &["node", "--max-old-space-size=18446744073709551616"],
            &["node", "--unrecognized-runtime-option=4096"],
            &[
                "node",
                "--max-old-space-size",
                "4096",
                "/app/node_modules/ts-node/dist/bin.js",
                "app.ts",
            ],
        ] {
            assert!(!node_repl_argv(argv), "{argv:?}");
        }
    }

    #[test]
    fn a_stat_line_gives_the_process_group() {
        assert_eq!(
            stat_group("4242 (python3) S 4200 4242 4200 34816 4242 4194560"),
            Some(4242)
        );
        // 名字里可能有空格和括号：各域从最后一个括号之后数起。
        assert_eq!(stat_group("7 (a) b (c)) R 1 99 1 0 -1"), Some(99));
        assert_eq!(stat_group("garbage"), None);
    }

    #[test]
    fn a_stat_line_gives_start_and_cpu() {
        assert_eq!(
            stat_clock(CARGO_STAT),
            Some(ProcessClock {
                start: 8_765_432,
                cpu: 180
            })
        );
        let odd = CARGO_STAT.replace("(cargo)", "(a (b) c)");
        assert_eq!(
            stat_clock(&odd),
            stat_clock(CARGO_STAT),
            "a name may hold spaces and parentheses"
        );
        assert_eq!(stat_clock("397 (cargo) S 396 397"), None, "cut short");
        assert_eq!(stat_clock("garbage"), None);
    }

    #[test]
    fn a_wait_on_a_working_child_is_work() {
        // `cargo build`，构建时看到的：bash 等 cargo，cargo 的两个线程
        // 轮询 rustc 的 stdout 和 stderr，rustc 在沉默中编译。单独看，等
        // 两个管道只说明 cargo 在等别处——就它自己而言像网络客户端——但
        // 上次探测以来用过 CPU 的子进程，正是它等的东西。
        let build = |rustc_cpu| {
            vec![
                sampled(1, None, 5, &[Thread::Busy]),
                sampled(
                    2,
                    Some(1),
                    300,
                    &[Thread::Elsewhere, Thread::Elsewhere, Thread::Busy],
                ),
                sampled(3, Some(2), rustc_cpu, &[Thread::Busy, Thread::Busy]),
            ]
        };
        let before = Work::of(&build(900));
        assert_eq!(verdict(&build(920), &before, false), Probe::Idle);
        assert_eq!(
            verdict(&build(900), &before, false),
            Probe::Elsewhere,
            "a child alive but idle proves nothing"
        );
        assert_eq!(
            verdict(&build(920), &Work::default(), false),
            Probe::Elsewhere,
            "nothing to measure against yet"
        );
    }

    #[test]
    fn an_event_loop_over_a_working_grandchild_is_work() {
        // `npm run build`：npm 的事件循环等 sh 的管道，sh 等 webpack，
        // webpack 在干活。
        let build = |webpack_cpu| {
            vec![
                sampled(1, None, 40, &[Thread::Elsewhere, Thread::Busy]),
                sampled(2, Some(1), 1, &[Thread::Busy]),
                sampled(3, Some(2), webpack_cpu, &[Thread::Busy]),
            ]
        };
        let before = Work::of(&build(650));
        assert_eq!(verdict(&build(700), &before, false), Probe::Idle);
        assert_eq!(verdict(&build(650), &before, false), Probe::Elsewhere);
    }

    #[test]
    fn only_ancestors_of_the_worker_count_their_waits() {
        // 忙兄弟旁边的事件循环，和自己线程在干活的程序：都不等自己哪个
        // 在干活的子进程。
        let siblings = |cpu| {
            vec![
                sampled(1, None, 5, &[Thread::Busy]),
                sampled(2, Some(1), 50, &[Thread::Elsewhere]),
                sampled(3, Some(1), cpu, &[Thread::Busy]),
            ]
        };
        let before = Work::of(&siblings(100));
        assert_eq!(verdict(&siblings(150), &before, false), Probe::Elsewhere);
        let alone = |cpu| vec![sampled(1, None, cpu, &[Thread::Elsewhere, Thread::Busy])];
        assert_eq!(
            verdict(&alone(150), &Work::of(&alone(100)), false),
            Probe::Elsewhere,
            "its own work is no child's"
        );
    }

    #[test]
    fn a_process_new_since_the_last_probe_is_work_begun() {
        // rustc 把对象文件交给链接器，构建末尾看到的：rustc 轮询链接器的
        // stdout 和 stderr，cc 等 ld，而刚启动的 ld 一个滴答都还没用。
        // 上次探测没看到的进程是此后才启动的——工作已经开始，不管它用到
        // 多少。只看用掉多少，那一次探测会找不到任何在干活的东西，沉默
        // 十秒的构建就被当成在链接处交还了。
        let before = Work::of(&[
            sampled(1, None, 5, &[Thread::Busy]),
            sampled(2, Some(1), 300, &[Thread::Elsewhere, Thread::Elsewhere]),
            sampled(3, Some(2), 900, &[Thread::Busy]),
        ]);
        let linking = |ld_cpu| {
            vec![
                sampled(1, None, 5, &[Thread::Busy]),
                sampled(2, Some(1), 300, &[Thread::Elsewhere, Thread::Elsewhere]),
                sampled(3, Some(2), 900, &[Thread::Elsewhere]),
                sampled(4, Some(3), 0, &[Thread::Busy]),
                sampled(5, Some(4), ld_cpu, &[Thread::Busy]),
            ]
        };
        assert_eq!(verdict(&linking(30), &before, false), Probe::Idle);
        assert_eq!(
            verdict(&linking(0), &before, false),
            Probe::Idle,
            "before its first tick"
        );
        assert_eq!(
            verdict(&linking(0), &Work::of(&linking(0)), false),
            Probe::Elsewhere,
            "one seen before that has used nothing since proves nothing"
        );
        assert_eq!(
            verdict(&linking(30), &Work::default(), false),
            Probe::Elsewhere,
            "with no reading at all, nothing is new"
        );
        // pid 被新进程占了，就是新进程：拿它用掉的多少来衡量，绝不和旧
        // 进程的 CPU 比。
        let mut reused = sampled(3, Some(2), 700, &[Thread::Busy]);
        reused.clock = Some(ProcessClock {
            start: 999,
            cpu: 700,
        });
        let now = [
            sampled(1, None, 5, &[Thread::Busy]),
            sampled(2, Some(1), 300, &[Thread::Elsewhere]),
            reused,
        ];
        assert_eq!(verdict(&now, &before, false), Probe::Idle);
    }

    #[test]
    fn a_reader_stays_a_reader_and_blind_stays_blind() {
        let tree = |first: Thread, cpu| {
            vec![
                sampled(1, None, 5, &[first]),
                sampled(2, Some(1), cpu, &[Thread::Busy]),
            ]
        };
        let before = Work::of(&tree(Thread::Reading, 50));
        assert_eq!(
            verdict(&tree(Thread::Reading, 60), &before, false),
            Probe::Reading,
            "a read on the terminal is a question, whatever its children do"
        );
        assert_eq!(
            verdict(&tree(Thread::Maybe, 60), &before, true),
            Probe::Unknown,
            "a process the probe could not see may be the one asking"
        );
    }

    #[test]
    fn a_terminal_wait_is_never_work() {
        // bash 在提示符处、后台有个任务在干活——以及 Node 的 REPL 压着
        // 它启动的子进程，旁边是每个 Node 进程都有的空闲调度线程：提示符
        // 是它们的，活是子进程的。
        let bash = |job_cpu| {
            vec![
                sampled(1, None, 5, &[Thread::Terminal]),
                sampled(2, Some(1), job_cpu, &[Thread::Busy]),
            ]
        };
        let before = Work::of(&bash(100));
        assert_eq!(verdict(&bash(140), &before, false), Probe::Polling);
        let node = |child_cpu| {
            vec![
                sampled(1, None, 60, &[Thread::Terminal, Thread::Elsewhere]),
                sampled(2, Some(1), child_cpu, &[Thread::Busy]),
            ]
        };
        let before = Work::of(&node(100));
        assert_eq!(verdict(&node(140), &before, false), Probe::Polling);
    }

    #[test]
    fn a_relay_over_work_is_at_work() {
        // `script` 跑一次构建，看到的：它等终端和自己那个终端的主端；下面
        // 一个 shell 等构建，构建在干活。
        let relayed = |cpu| {
            vec![
                sampled(1, None, 2, &[Thread::Relay]),
                sampled(2, Some(1), 1, &[Thread::Busy]),
                sampled(3, Some(2), cpu, &[Thread::Busy]),
            ]
        };
        let before = Work::of(&relayed(400));
        assert_eq!(verdict(&relayed(440), &before, false), Probe::Idle);
        assert_eq!(
            verdict(&relayed(400), &before, false),
            Probe::Polling,
            "a relay over nothing at work may be over a prompt"
        );
        // 中继后面的提示符仍是提示符：`script` 里的 bash 在提示符处，旁边
        // 有个后台任务在干活。
        let prompt = |cpu| {
            vec![
                sampled(1, None, 2, &[Thread::Relay]),
                sampled(2, Some(1), 3, &[Thread::Terminal]),
                sampled(3, Some(2), cpu, &[Thread::Busy]),
            ]
        };
        let before = Work::of(&prompt(400));
        assert_eq!(verdict(&prompt(440), &before, false), Probe::Polling);
    }

    #[test]
    fn an_unreadable_wait_is_left_alone() {
        // 数组读不到，这个等待可能在终端上：有子进程在干活也不改变什么。
        let tree = |cpu| {
            vec![
                sampled(1, None, 5, &[Thread::Maybe]),
                sampled(2, Some(1), cpu, &[Thread::Busy]),
            ]
        };
        let before = Work::of(&tree(100));
        assert_eq!(verdict(&tree(140), &before, false), Probe::Polling);
    }

    #[test]
    fn a_blocked_call_names_its_number_and_six_args() {
        // 两次重画之间的 `gh run watch`，看到的：Go 运行时停在描述符 3 上
        // 的实例的 `epoll_pwait` 里，等 29 999 毫秒之后的定时器。
        assert_eq!(
            parse_syscall("281 0x3 0x7f1cd77fd5dc 0x80 0x752f 0x0 0x8 0x7f1cd77fd4f8 0x46f4a3"),
            Some(Syscall {
                number: 281,
                args: [3, 0x7f1c_d77f_d5dc, 0x80, 0x752f, 0, 8]
            })
        );
        assert_eq!(
            parse_syscall("0 0x0 0x7ffd3a0c6d37 0x1 0x0 0x0 0x0 0x7ffd3a0c6c78 0x7f2d"),
            Some(Syscall {
                number: 0,
                args: [0, 0x7ffd_3a0c_6d37, 1, 0, 0, 0]
            })
        );
    }

    #[test]
    fn a_running_thread_names_nothing() {
        assert_eq!(parse_syscall("running"), None);
        assert_eq!(parse_syscall("-1 0x7ffc 0x7f"), None);
        assert_eq!(parse_syscall(""), None);
        assert_eq!(parse_syscall("0 0x0 0x1"), None, "a line cut short");
    }

    #[test]
    fn each_architecture_has_its_own_numbers() {
        let call = |number| Syscall {
            number,
            args: [3, 5, 0, 0, 0, 0],
        };
        let read = Some(Wait::Read { fd: 3 });
        let poll = Some(Wait::Poll { at: 3, count: 5 });
        let select = Some(Wait::Select {
            count: 3,
            read_set: 5,
        });
        let epoll = Some(Wait::Epoll { epfd: 3 });
        for (number, wait) in [
            (0, read),
            (17, read),
            (19, read),
            (7, poll),
            (271, poll),
            (23, select),
            (270, select),
            (232, epoll),
            (281, epoll),
            (441, epoll),
            (202, None), // 一个 futex：没停在描述符上
        ] {
            assert_eq!(Arch::X86_64.wait(call(number)), wait, "x86_64 {number}");
        }
        for (number, wait) in [
            (63, read),
            (65, read),
            (67, read),
            (73, poll),
            (72, select),
            (22, epoll),
            (441, epoll),
            (7, None), // poll 的 x86_64 编号：在这里是另一个调用
        ] {
            assert_eq!(Arch::Aarch64.wait(call(number)), wait, "aarch64 {number}");
        }
        assert_eq!(Arch::Other.wait(call(0)), None);
    }

    #[test]
    fn an_epoll_line_names_fd_events_and_file() {
        let info = "pos:\t0\nflags:\t02000002\nmnt_id:\t15\nino:\t2062\n\
                    tfd:        4 events:       19 data:           986650  pos:0 ino:80e sdev:10\n\
                    tfd:        0 events: 8000201d data:     7f0000000000  pos:0 ino:3 sdev:1b\n";
        assert_eq!(
            epoll_targets(info),
            Some(vec![
                EpollTarget {
                    fd: 4,
                    events: 0x19,
                    file: Some(ANON)
                },
                EpollTarget {
                    fd: 0,
                    events: 0x8000_201d,
                    file: Some(PTS)
                },
            ])
        );
        // Linux 4.13 之前，行里不写文件。
        assert_eq!(
            epoll_targets("tfd:        5 events:       19 data:               5\n"),
            Some(vec![EpollTarget {
                fd: 5,
                events: 0x19,
                file: None
            }])
        );
        assert_eq!(
            epoll_targets("pos:\t0\nflags:\t02\n"),
            Some(vec![]),
            "an empty list"
        );
        assert_eq!(
            epoll_targets("tfd: four events: 19 data: 0\n"),
            None,
            "a line that will not parse"
        );
        assert_eq!(epoll_targets("tfd:        4 data: 0\n"), None, "no events");
    }

    #[test]
    fn kernel_and_stat_device_numbers_agree() {
        // fdinfo 打印的是内核自己的编码，major 底下二十位 minor；stat 交给
        // 用户空间的是 glibc 的。
        assert_eq!(FileId::from_kernel(3, 0x1b), FileId::from_stat(3, 27));
        assert_eq!(FileId::from_kernel(3, 0x1b), PTS);
        assert_eq!(
            FileId::from_kernel(7, (253 << 20) | 1),
            FileId::from_stat(7, 0xfd01),
            "a device-mapper disk"
        );
        assert_eq!(
            FileId::from_kernel(7, 300),
            FileId::from_stat(7, 0x10_002c),
            "a minor past 255"
        );
        assert_eq!(
            FileId::from_kernel(7, 4096 << 20),
            FileId::from_stat(7, 0x1000_0000_0000),
            "a major past 4095"
        );
        assert_ne!(FileId::from_kernel(3, 0x1b), FileId::from_stat(3, 28));
    }

    #[test]
    fn only_interest_in_input_counts() {
        let target = |events| EpollTarget {
            fd: 0,
            events,
            file: None,
        };
        assert!(
            target(0x19).reads(),
            "EPOLLIN, and the hangups the kernel adds"
        );
        assert!(
            target(0x8000_201d).reads(),
            "Go's edge-triggered read and write"
        );
        assert!(target(0x2).reads(), "EPOLLPRI");
        assert!(
            !target(0x8000_001c).reads(),
            "watched for room to write alone"
        );
    }

    #[test]
    fn an_event_loop_on_its_own_wakeup_waits_elsewhere() {
        // 两次重画之间的 `gh run watch`，看到的：线程停在 futex 里，一个
        // 停在 `epoll_pwait` 里，等的是 Go 运行时 eventfd 的实例——没有
        // 一个是终端。
        let gh = with_terminal()
            .epoll(
                3,
                &["tfd:        4 events:       19 data:           986650  pos:0 ino:80e sdev:10"],
            )
            .fd(4, "anon_inode:[eventfd]", ANON);
        assert_eq!(on_x86(&epoll_call(3), &gh), Thread::Elsewhere);
        assert_eq!(
            on_x86("202 0x9667f8 0x80 0x0 0x0 0x0 0x0 0x7ffd 0x46f4a3", &gh),
            Thread::Busy,
            "a futex: parked"
        );
    }

    #[test]
    fn an_event_loop_between_network_calls_waits_elsewhere() {
        // asyncio 睡着，看到的：它的实例关注一个 socket，行里写的文件就
        // 说明那不是终端。
        let asyncio = with_terminal().epoll(
            3,
            &["tfd:        4 events:       19 data:     7fd800000004  pos:0 ino:303c sdev:9"],
        );
        assert_eq!(
            on_x86(
                "232 0x3 0x7fd8aa92c7e0 0x2 0xffffffff 0x0 0x0 0x7ffd 0x7f",
                &asyncio
            ),
            Thread::Elsewhere
        );
    }

    #[test]
    fn an_epoll_on_the_terminal_may_wait_on_it() {
        // `epoll.register(0)`，看到的——以及 tcell 的模式：Go 打开
        // `/dev/tty`，由 `/dev/tty` 那个文件命名。
        let stdin = with_terminal().epoll(
            3,
            &["tfd:        0 events:       19 data:     7f0000000000  pos:0 ino:3 sdev:1b"],
        );
        assert_eq!(on_x86(&epoll_call(3), &stdin), Thread::Terminal);
        let tty = with_terminal()
            .epoll(
                3,
                &[
                    "tfd:        4 events:       19 data:           986650  pos:0 ino:80e sdev:10",
                    "tfd:        7 events: 8000201d data:           986650  pos:0 ino:9 sdev:6",
                ],
            )
            .fd(4, "anon_inode:[eventfd]", ANON)
            .fd(7, "/dev/tty", DEV_TTY);
        assert_eq!(on_x86(&epoll_call(3), &tty), Thread::Terminal);
    }

    #[test]
    fn a_reused_number_still_names_the_old_terminal() {
        // 共享父进程实例的子进程把描述符 0 关了，在那里打开了 /dev/null：
        // 行里的号会误导，行里的文件不会。
        let child = Fds::default()
            .fd(
                0,
                "/dev/null",
                FileId {
                    ino: 5,
                    dev: (0, 6),
                },
            )
            .epoll(
                3,
                &["tfd:        0 events:       19 data:               0  pos:0 ino:3 sdev:1b"],
            );
        assert_eq!(on_x86(&epoll_call(3), &child), Thread::Terminal);
    }

    #[test]
    fn a_terminal_watched_for_writing_is_not_read() {
        let writer = with_terminal().epoll(
            3,
            &["tfd:        1 events: 8000001c data:               1  pos:0 ino:3 sdev:1b"],
        );
        assert_eq!(on_x86(&epoll_call(3), &writer), Thread::Elsewhere);
    }

    #[test]
    fn an_epoll_inside_an_epoll_is_looked_into() {
        let nested = |inner: &str| {
            with_terminal()
                .epoll(
                    3,
                    &["tfd:        5 events:       19 data:               5  pos:0 ino:80e sdev:10"],
                )
                .epoll(5, &[inner])
        };
        let terminal =
            nested("tfd:        0 events:       19 data:               0  pos:0 ino:3 sdev:1b");
        assert_eq!(on_x86(&epoll_call(3), &terminal), Thread::Terminal);
        let socket =
            nested("tfd:        6 events:       19 data:               6  pos:0 ino:303c sdev:9");
        assert_eq!(on_x86(&epoll_call(3), &socket), Thread::Elsewhere);
        // 套得比探测追的还深：留着不确定。
        let mut deep = with_terminal();
        let last = 10 + EPOLL_MAX_DEPTH as u64 + 1;
        for fd in 10..last {
            let line = format!(
                "tfd: {:8} events:       19 data:               0  pos:0 ino:80e sdev:10",
                fd + 1
            );
            deep = deep.epoll(fd, &[&line]);
        }
        deep = deep.epoll(
            last,
            &["tfd:        6 events:       19 data:               6  pos:0 ino:303c sdev:9"],
        );
        assert_eq!(on_x86(&epoll_call(10), &deep), Thread::Maybe);
    }

    #[test]
    fn every_file_of_a_long_list_is_weighed() {
        // 一个握着几千条连接的服务端：每行都写着文件，全部过一遍也不用
        // 额外问谁。太长而过不完的列表会留着不确定，压在上面的提示符形
        // 状的行就被读成在等输入。
        let sockets: Vec<String> = (10..6010u64)
            .map(|fd| {
                format!(
                    "tfd: {fd:8} events: 8000201d data: {fd:16x}  pos:0 ino:{:x} sdev:9",
                    0x10_0000 + fd
                )
            })
            .collect();
        let mut lines: Vec<&str> = sockets.iter().map(String::as_str).collect();
        let server = with_terminal().epoll(3, &lines);
        assert_eq!(on_x86(&epoll_call(3), &server), Thread::Elsewhere);
        lines.push("tfd:        0 events:       19 data:               0  pos:0 ino:3 sdev:1b");
        let terminal_last = with_terminal().epoll(3, &lines);
        assert_eq!(
            on_x86(&epoll_call(3), &terminal_last),
            Thread::Terminal,
            "the terminal, last of them all"
        );
    }

    #[test]
    fn what_cannot_be_seen_stays_open() {
        let eventfd =
            "tfd:        4 events:       19 data:           986650  pos:0 ino:80e sdev:10";
        let mut unreadable =
            with_terminal()
                .epoll(3, &[eventfd])
                .fd(4, "anon_inode:[eventfd]", ANON);
        unreadable.infos.clear();
        assert_eq!(
            on_x86(&epoll_call(3), &unreadable),
            Thread::Maybe,
            "no list to read"
        );
        let not_epoll = with_terminal().fd(3, "socket:[9]", SOCKET);
        assert_eq!(
            on_x86(&epoll_call(3), &not_epoll),
            Thread::Maybe,
            "no epoll instance there: a number misread, or closed since"
        );
        let reused = with_terminal()
            .epoll(3, &[eventfd])
            .fd(4, "socket:[9]", SOCKET);
        assert_eq!(
            on_x86(&epoll_call(3), &reused),
            Thread::Maybe,
            "an anonymous file whose number now names another: an epoll instance, perhaps"
        );
        let closed = with_terminal().epoll(3, &[eventfd]);
        assert_eq!(on_x86(&epoll_call(3), &closed), Thread::Maybe);
        let garbled = with_terminal().epoll(3, &["tfd: four events: 19"]);
        assert_eq!(on_x86(&epoll_call(3), &garbled), Thread::Maybe);
    }

    #[test]
    fn an_old_kernels_list_is_read_off_descriptors() {
        // Linux 4.13 之前，行里不写文件：去问它的描述符。
        let old = |fd: u64| {
            with_terminal()
                .epoll(
                    3,
                    &[&format!(
                        "tfd: {fd:8} events:       19 data:               0"
                    )],
                )
                .fd(4, "socket:[9]", SOCKET)
        };
        assert_eq!(
            on_x86(&epoll_call(3), &old(0)),
            Thread::Terminal,
            "the terminal"
        );
        assert_eq!(
            on_x86(&epoll_call(3), &old(4)),
            Thread::Elsewhere,
            "a socket"
        );
        assert_eq!(
            on_x86(&epoll_call(3), &old(8)),
            Thread::Maybe,
            "a descriptor gone"
        );
    }

    #[test]
    fn a_poll_over_nothing_is_a_sleep() {
        // perl 的 `select(undef, undef, undef, 30)`，看到的：没有任何描述符
        // 的 `pselect6` 什么也不等。
        let fds = with_terminal();
        assert_eq!(
            on_x86("270 0x0 0x0 0x0 0x0 0x7ffd 0x0 0x7ffd 0x7f", &fds),
            Thread::Busy
        );
        assert_eq!(
            on_x86("7 0x0 0x0 0x7530 0x0 0x0 0x0 0x7ffd 0x7f", &fds),
            Thread::Busy,
            "poll"
        );
        assert_eq!(
            on_x86("270 0x1 0x7ffd15110d40 0x0 0x0 0x0 0x0 0x7ffd 0x7f", &fds),
            Thread::Maybe,
            "select on stdin, seen live"
        );
        assert_eq!(
            on_x86("271 0x7ffd 0x2 0x0 0x0 0x8 0x0 0x7ffd 0x7f", &fds),
            Thread::Maybe,
            "ppoll over two, whose array could not be read"
        );
    }

    #[test]
    fn poll_inputs_are_the_ones_watched_for_input() {
        // Python 的 `subprocess.run(capture_output=True)`，看到的：子进程
        // stdout 和 stderr 上的 POLLIN——旁边还有 poll 不会读的项：只等
        // 可写的，以及内核会跳过的负描述符。
        let array = pollfds(&[(3, 0x1), (5, 0x1), (1, 0x4), (-1, 0x1), (7, 0x2), (8, 0x40)]);
        assert_eq!(poll_inputs(&array), vec![3, 5, 7, 8]);
        assert_eq!(poll_inputs(&[]), Vec::<u64>::new());
        assert_eq!(poll_inputs(&array[..12]), vec![3], "a torn entry is none");
    }

    #[test]
    fn select_inputs_are_the_marked_ones() {
        // make 等一个 jobserver 令牌，看到的：四个描述符上的 `pselect6`，
        // 读集合标着描述符 3。
        assert_eq!(select_inputs(&fd_set(&[3], 1), 4), vec![3]);
        let set = fd_set(&[0, 5, 64, 70], 2);
        assert_eq!(select_inputs(&set, 71), vec![0, 5, 64, 70]);
        assert_eq!(
            select_inputs(&set, 70),
            vec![0, 5, 64],
            "only those below the count"
        );
    }

    #[test]
    fn a_poll_on_the_terminal_may_be_a_prompt() {
        // Python 3.13 的 REPL 在提示符处，看到的，轮询描述符 3 上的终端；
        // cargo 轮询 rustc 的 stdout 和 stderr。
        let repl = with_terminal()
            .fd(3, "/dev/pts/0", PTS)
            .memory(0x7ffd_0000, pollfds(&[(3, 0x1)]));
        assert_eq!(on_x86(&poll_call(0x7ffd_0000, 1), &repl), Thread::Terminal);
        let cargo = with_terminal()
            .fd(11, "pipe:[77]", PIPE)
            .fd(13, "pipe:[78]", PIPE_2)
            .memory(0x7f00_0000, pollfds(&[(11, 0x1), (13, 0x1)]));
        assert_eq!(
            on_x86(&poll_call(0x7f00_0000, 2), &cargo),
            Thread::Elsewhere
        );
        let writer = with_terminal().memory(0x7f00_1000, pollfds(&[(1, 0x4)]));
        assert_eq!(
            on_x86(&poll_call(0x7f00_1000, 1), &writer),
            Thread::Elsewhere,
            "the terminal, watched for room to write alone"
        );
    }

    #[test]
    fn a_select_on_the_terminal_may_be_a_prompt() {
        // bash 的 readline 在提示符处，看到的：一个描述符上的 `pselect6`，
        // 读集合标着描述符 0——以及 make 在它的 jobserver 管道上。
        let bash = with_terminal().memory(0x7ffd_1000, fd_set(&[0], 1));
        assert_eq!(
            on_x86(&select_call(1, 0x7ffd_1000), &bash),
            Thread::Terminal
        );
        let make = with_terminal()
            .fd(3, "pipe:[77]", PIPE)
            .memory(0x7ffd_2000, fd_set(&[3], 1));
        assert_eq!(
            on_x86(&select_call(4, 0x7ffd_2000), &make),
            Thread::Elsewhere
        );
        assert_eq!(
            on_x86(&select_call(4, 0), &make),
            Thread::Elsewhere,
            "no read set: waiting to read nothing"
        );
    }

    #[test]
    fn a_terminal_and_a_master_is_a_relay() {
        // `script`，看到的：一个 poll 看着它的 signalfd、它跑命令那个终端
        // 的主端，以及会话的终端。
        let script = with_terminal()
            .fd(3, "/dev/ptmx", PTMX)
            .fd(5, "anon_inode:[signalfd]", ANON)
            .memory(0x7ffd_3000, pollfds(&[(5, 0x1), (3, 0x1), (0, 0x1)]));
        assert_eq!(on_x86(&poll_call(0x7ffd_3000, 3), &script), Thread::Relay);
        // sudo 自己的终端，看到的：一个 socket、主端，以及作为 /dev/tty 的
        // 会话终端。
        let sudo = Fds::default()
            .fd(7, "/dev/tty", DEV_TTY)
            .fd(8, "/dev/ptmx", PTMX)
            .fd(10, "socket:[9]", SOCKET)
            .memory(0x7ffd_4000, pollfds(&[(10, 0x1), (8, 0x1), (7, 0x1)]));
        assert_eq!(on_x86(&poll_call(0x7ffd_4000, 3), &sudo), Thread::Relay);
        // 单独一个主端，就是在等它后面的程序，和管道一样。
        let unbuffer = Fds::default()
            .fd(3, "/dev/ptmx", PTMX)
            .memory(0x7ffd_5000, pollfds(&[(3, 0x1)]));
        assert_eq!(
            on_x86(&poll_call(0x7ffd_5000, 1), &unbuffer),
            Thread::Elsewhere
        );
        // 事件循环的中继：它的实例关注终端和一个主端，由它们的文件命名。
        let relay = with_terminal().epoll(
            3,
            &[
                "tfd:        0 events:       19 data:               0  pos:0 ino:3 sdev:1b",
                "tfd:        6 events:       19 data:               6  pos:0 ino:57 sdev:6",
            ],
        );
        assert_eq!(on_x86(&epoll_call(3), &relay), Thread::Relay);
    }

    #[test]
    fn another_terminal_may_be_a_prompt_behind_a_relay() {
        // `script` 里 bash 在提示符处，看到的：readline 在 `script` 给它的
        // 终端上的 select。
        let inner = Fds::default()
            .fd(0, "/dev/pts/1", OTHER_PTS)
            .memory(0x7ffd_6000, fd_set(&[0], 1));
        assert_eq!(
            on_x86(&select_call(1, 0x7ffd_6000), &inner),
            Thread::Terminal
        );
        assert_eq!(
            on_x86("0 0x0 0x7ffd 0x1 0x0 0x0 0x0 0x7ffd 0x7f2d", &inner),
            Thread::Terminal,
            "a read on it"
        );
        // 中继后面的 Node REPL：一个 epoll 命名那个终端的文件。
        let node = Fds::default().epoll(
            3,
            &["tfd:        0 events:       19 data:               0  pos:0 ino:4 sdev:1b"],
        );
        assert_eq!(on_x86(&epoll_call(3), &node), Thread::Terminal);
    }

    #[test]
    fn an_unreadable_poll_stays_open() {
        let unread = with_terminal();
        assert_eq!(
            on_x86(&poll_call(0x7ffd_7000, 1), &unread),
            Thread::Maybe,
            "no memory to read"
        );
        let gone = with_terminal().memory(0x7ffd_7000, pollfds(&[(9, 0x1)]));
        assert_eq!(
            on_x86(&poll_call(0x7ffd_7000, 1), &gone),
            Thread::Maybe,
            "a descriptor gone since"
        );
        let torn = with_terminal().memory(0x7ffd_7000, pollfds(&[(0, 0x1)])[..4].to_vec());
        assert_eq!(
            on_x86(&poll_call(0x7ffd_7000, 1), &torn),
            Thread::Maybe,
            "less memory than the array"
        );
        let many = WAIT_LIST_MAX + 1;
        let long = with_terminal().memory(0x7ffd_8000, pollfds(&vec![(1, 0x4); many]));
        assert_eq!(
            on_x86(&poll_call(0x7ffd_8000, many as u64), &long),
            Thread::Maybe,
            "more descriptors than the probe looks up"
        );
    }

    #[test]
    fn splice_waits_for_input_only_on_its_read_side() {
        // 现代 cat 先把 stdin splice 进一个内部管道，再拷出去。同一个系统
        // 调用也可能卡在写满的输出管道上。
        let splice = |number, input| {
            let output = if input == 0 { 4 } else { 0 };
            format!("{number} {input:#x} 0x0 {output:#x} 0x0 0x80000 0x0 0x7ffd 0x7f2d")
        };
        for (arch, number) in [(Arch::X86_64, 275), (Arch::Aarch64, 76)] {
            for (channel, want) in [
                (Some("wait_woken"), Thread::Reading),
                (Some("n_tty_read"), Thread::Reading),
                (Some("pipe_wait_writable"), Thread::Busy),
                (Some("0"), Thread::Maybe),
                (None, Thread::Maybe),
            ] {
                let mut fds = with_terminal().fd(4, "pipe:[77]", PIPE);
                fds.wait_channel = channel.map(str::to_string);
                assert_eq!(
                    classify(arch, &splice(number, 0), &fds, &session_terminal()),
                    want,
                    "{arch:?}, {channel:?}"
                );
                assert_eq!(
                    classify(arch, &splice(number, 4), &fds, &session_terminal()),
                    Thread::Busy,
                    "a splice from a pipe is not terminal input"
                );
            }
        }
    }

    #[test]
    fn a_read_is_reading_only_on_the_terminal() {
        let fds = with_terminal().fd(
            5,
            "pipe:[77]",
            FileId {
                ino: 77,
                dev: (0, 13),
            },
        );
        let read = |fd: u64| format!("0 {fd:#x} 0x7ffd 0x1 0x0 0x0 0x0 0x7ffd 0x7f2d");
        assert_eq!(on_x86(&read(0), &fds), Thread::Reading);
        assert_eq!(on_x86(&read(5), &fds), Thread::Busy, "a pipe");
        assert_eq!(on_x86(&read(9), &fds), Thread::Busy, "a descriptor gone");
        assert_eq!(on_x86("running", &fds), Thread::Busy);
        assert_eq!(
            classify(
                Arch::Aarch64,
                "63 0x0 0x7ffd 0x1 0x0 0x0 0x0 0x7ffd 0x7f2d",
                &fds,
                &session_terminal()
            ),
            Thread::Reading,
            "aarch64's read"
        );
    }

    #[test]
    fn one_reader_anywhere_wins() {
        assert_eq!(
            combine(
                &[
                    Thread::Busy,
                    Thread::Maybe,
                    Thread::Elsewhere,
                    Thread::Reading
                ],
                true
            ),
            Probe::Reading
        );
    }

    #[test]
    fn a_tree_on_other_things_waits_elsewhere() {
        assert_eq!(
            combine(&[Thread::Busy, Thread::Elsewhere], false),
            Probe::Elsewhere
        );
        assert_eq!(
            combine(&[Thread::Elsewhere, Thread::Maybe], false),
            Probe::Polling,
            "one wait may still be on the terminal"
        );
        assert_eq!(combine(&[Thread::Elsewhere], true), Probe::Unknown);
    }

    #[test]
    fn only_a_whole_busy_tree_is_idle() {
        assert_eq!(combine(&[Thread::Busy, Thread::Busy], false), Probe::Idle);
        assert_eq!(
            combine(&[Thread::Busy, Thread::Maybe], false),
            Probe::Polling,
            "a wait the probe could not see into may be on the terminal"
        );
        assert_eq!(
            combine(&[Thread::Busy, Thread::Terminal], false),
            Probe::Polling,
            "a wait on a terminal"
        );
        assert_eq!(
            combine(&[Thread::Busy, Thread::Relay], false),
            Probe::Polling,
            "a relay: the program behind it may be at its prompt"
        );
        assert_eq!(
            combine(&[Thread::Busy], true),
            Probe::Unknown,
            "a process it could not see may be the one asking"
        );
        assert_eq!(combine(&[], false), Probe::Unknown, "it saw nothing");
    }

    #[test]
    fn the_controlling_terminal_is_the_session_terminal() {
        let pts = std::path::Path::new("/dev/pts/7");
        assert!(is_session_terminal(pts, pts));
        assert!(is_session_terminal(std::path::Path::new("/dev/tty"), pts));
        assert!(!is_session_terminal(
            std::path::Path::new("/dev/pts/8"),
            pts
        ));
        assert!(!is_session_terminal(
            std::path::Path::new("pipe:[123]"),
            pts
        ));
    }

    /// 在自己的终端里跑 `command`，直到它给出 `want` 或五秒过去；返回
    /// 最后一个结论。
    #[cfg(target_os = "linux")]
    fn probe_until(command: &str, want: Probe) -> Probe {
        use crate::pty::spawn::{spawn, terminal_path};
        let mut session = spawn(crate::subprocess::test_detach_helper(), command).expect("spawns");
        let path = terminal_path(&session.master).expect("the terminal has a path");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut last = Probe::Unknown;
        while std::time::Instant::now() < deadline {
            last = probe(session.child.id(), &path, &mut Work::default());
            if last == want {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        crate::subprocess::kill_process_group(&mut session.child);
        last
    }

    /// `program` 在 `PATH` 上吗？需要解释器的活体测试没有它就跳过。
    #[cfg(target_os = "linux")]
    fn on_path(program: &str) -> bool {
        std::env::var_os("PATH")
            .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(program).is_file()))
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_live_event_loop_and_one_on_the_terminal() {
        // 真的解释器，装了才跑：内核给它们打印的东西，正是这份解析的
        // 依据。
        for (program, command, want) in [
            (
                "python3",
                "python3 -c 'import asyncio; asyncio.run(asyncio.sleep(30))'",
                Probe::Elsewhere,
            ),
            (
                "python3",
                "python3 -c 'import select; e = select.epoll(); \
                 e.register(0, select.EPOLLIN); e.poll(30)'",
                Probe::Polling,
            ),
            (
                "python3",
                "python3 -c 'import select, sys; select.select([sys.stdin], [], [])'",
                Probe::Polling,
            ),
            (
                "perl",
                "perl -e 'select(undef, undef, undef, 30)'",
                Probe::Idle,
            ),
        ] {
            if !on_path(program) {
                eprintln!("skipped, no {program}: {command}");
                continue;
            }
            assert_eq!(probe_until(command, want), want, "{command}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_live_millisecond_loop_never_polls() {
        // 一个忙碌的事件循环——下载在落地、定时器在响——每秒几百次离开
        // 等待又回来，每次都是新的超时。探测在哪儿逮到它，它都在干活，
        // 或者在等自己那组东西，绝不在等终端：这里若出现可能的提示符
        // （`Probe::Polling`），就是把一个安静但还开着行的下载读成了在等
        // 输入。
        use crate::pty::spawn::{spawn, terminal_path};
        use std::time::{Duration, Instant};
        if !on_path("python3") {
            eprintln!("skipped, no python3");
            return;
        }
        let mut session = spawn(
            crate::subprocess::test_detach_helper(),
            "python3 -c 'import asyncio\nasync def tick():\n    while True:\n        \
             await asyncio.sleep(0.001)\nasyncio.run(tick())'",
        )
        .expect("spawns");
        let path = terminal_path(&session.master).expect("the terminal has a path");
        let pid = session.child.id();
        let started = Instant::now();
        let mut work = Work::default();
        let mut verdicts = Vec::new();
        while started.elapsed() < Duration::from_secs(5) && !verdicts.contains(&Probe::Elsewhere) {
            verdicts.push(probe(pid, &path, &mut work));
            std::thread::sleep(Duration::from_millis(20));
        }
        let looping = Instant::now();
        while looping.elapsed() < Duration::from_secs(2) {
            verdicts.push(probe(pid, &path, &mut work));
            std::thread::sleep(Duration::from_millis(2));
        }
        crate::subprocess::kill_process_group(&mut session.child);
        assert!(verdicts.contains(&Probe::Elsewhere), "never seen waiting");
        let polls = verdicts.iter().filter(|&&v| v == Probe::Polling).count();
        assert_eq!(
            polls,
            0,
            "{polls} of {} probes said Polling",
            verdicts.len()
        );
    }

    /// 对 `command` 的五次结论：它在自己的终端里跑，`input` 打进去；等
    /// 程序有一秒半启动并安定下来，之后每 300 ms 探测一次，各程序 CPU 的
    /// 读数在探测之间保留，像监视器那样。
    #[cfg(target_os = "linux")]
    fn settled_verdicts(command: &str, input: &str) -> Vec<Probe> {
        use crate::pty::spawn::{spawn, terminal_path};
        use std::io::Write;
        use std::time::{Duration, Instant};
        let mut session = spawn(crate::subprocess::test_detach_helper(), command).expect("spawns");
        let path = terminal_path(&session.master).expect("the terminal has a path");
        let pid = session.child.id();
        (&session.master)
            .write_all(input.as_bytes())
            .expect("types");
        let mut work = Work::default();
        let started = Instant::now();
        while started.elapsed() < Duration::from_millis(1500) {
            let _ = probe(pid, &path, &mut work);
            std::thread::sleep(Duration::from_millis(300));
        }
        let seen = (0..5)
            .map(|_| {
                std::thread::sleep(Duration::from_millis(300));
                probe(pid, &path, &mut work)
            })
            .collect();
        crate::subprocess::kill_process_group(&mut session.child);
        seen
    }

    /// 一个算十秒的 Python 单行——有界的，因为独立进程组里的作业活得比
    /// 会话的组杀更久。
    #[cfg(target_os = "linux")]
    const COMPUTES: &str = "import time\nt = time.time()\nwhile time.time() - t < 10: pass";

    #[cfg(target_os = "linux")]
    #[test]
    fn a_live_prompt_over_a_working_child_is_still_a_prompt() {
        // 缩小的 REPL：一个程序启动了在计算的子进程，然后在终端的
        // `select` 里等接下来输入的东西。子进程的活不是提示符的。
        if !on_path("python3") {
            eprintln!("skipped, no python3");
            return;
        }
        let command = format!(
            "python3 -c 'import select, subprocess, sys\n\
             subprocess.Popen([sys.executable, \"-c\", \"{}\"])\n\
             select.select([sys.stdin], [], [])'",
            COMPUTES.replace('\n', "\\n")
        );
        assert_eq!(settled_verdicts(&command, ""), [Probe::Polling; 5]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_live_shell_prompt_over_a_job_is_still_a_prompt() {
        // bash 的 readline 回到提示符处，后台有个作业在算。
        if !on_path("python3") || !on_path("timeout") {
            eprintln!("skipped, no python3 or timeout");
            return;
        }
        assert_eq!(
            settled_verdicts(
                "bash --norc --noprofile -i",
                "timeout 10 python3 -c 'while True: pass' &\n"
            ),
            [Probe::Polling; 5]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_live_relay_over_work_and_over_a_prompt() {
        // `script` 在自己的终端里跑命令：压在计算的程序上就是干活；压在
        // 读那个终端的 shell 上、旁边有作业在算，后面的提示符就还在。
        if !on_path("script") || !on_path("python3") || !on_path("timeout") {
            eprintln!("skipped, no script, python3 or timeout");
            return;
        }
        assert_eq!(
            settled_verdicts(
                r#"script -qfc "timeout 10 python3 -c 'while True: pass'" /dev/null"#,
                ""
            ),
            [Probe::Idle; 5]
        );
        assert_eq!(
            settled_verdicts(
                r#"script -qfc "bash --norc --noprofile -c 'timeout 10 python3 -c \"while True: pass\" & read x'" /dev/null"#,
                ""
            ),
            [Probe::Polling; 5]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_live_parent_waiting_on_a_working_child() {
        // 缩小的 cargo：父进程轮询子进程的 stdout 和 stderr——cargo 读
        // rustc 的方式——子进程在计算；同一个父进程换成只睡觉的子进程。
        if !on_path("python3") {
            eprintln!("skipped, no python3");
            return;
        }
        let verdicts = |child: &str| {
            settled_verdicts(
                &format!(
                    "python3 -c 'import subprocess; subprocess.run([\"python3\", \"-c\", \
                     \"{child}\"], capture_output=True)'"
                ),
                "",
            )
        };
        assert_eq!(verdicts("while True: pass"), [Probe::Idle; 5]);
        assert_eq!(
            verdicts("import time; time.sleep(30)"),
            [Probe::Elsewhere; 5],
            "a child alive but asleep proves nothing: the parent's poll, read \
             off its memory, is on two pipes and no terminal"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_live_session_reading_and_sleeping() {
        assert_eq!(probe_until("read x", Probe::Reading), Probe::Reading);
        assert_eq!(
            probe_until("printf 'Working... '; sleep 30", Probe::Idle),
            Probe::Idle,
            "a prompt-shaped line over a sleeping command"
        );
        assert_eq!(
            probe_until("sh -c 'sleep 0.2; read x'; true", Probe::Reading),
            Probe::Reading,
            "a reader two processes down the tree"
        );
    }
}
