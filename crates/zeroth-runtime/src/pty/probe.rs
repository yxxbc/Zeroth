//! Where, exactly, are a session's processes stuck? This module answers *is
//! the program waiting for input* from the kernel itself
//! (`docs/tools/interactive-shell.md`), where the screen can only offer a
//! shape.
//!
//! Linux only. `/proc/PID/task/TID/syscall` names the system call a sleeping
//! thread is blocked in — its number plus six arguments — and for a read the
//! first argument is the descriptor, which `/proc/PID/fd/N` resolves to a
//! path. A thread blocked in `read` on the session's terminal (`/dev/pts/N`)
//! is waiting for input, and that outranks anything painted on the screen:
//! `gh run watch` also draws something prompt-shaped, and so does `vim`'s
//! command line.
//!
//! A thread need not read the terminal directly; it may wait for it to become
//! readable. `poll`, `select` and `epoll_wait` keep their objects in process
//! memory, so every file an event loop watches is followed there — including
//! an epoll nested inside another — all the way down to `/proc/PID/fd`. Only
//! "waiting for input" counts: waiting solely for writability, or solely for
//! an eventfd, does not. `splice` deserves care: Linux checks the output pipe
//! for room earlier it checks the terminal, so a thread parked in
//! `pipe_wait_writable` is writing, not reading.
//!
//! A probe sees the whole tree: every process of the session, every thread.
//! One thread reading the session terminal makes it [`Probe::Reading`]. When
//! everything is visible, nobody reads, but somebody waits on a terminal — a
//! REPL, `vim`, a relay like `ssh` — or is stuck in a wait that cannot be
//! resolved, it is [`Probe::Polling`]. When everything is visible and nobody
//! waits on a terminal or reads one, it is [`Probe::Idle`]: at work. When no
//! thread could be seen at all, or some process is off limits, it is
//! [`Probe::Unknown`].
//!
//! Work comes in two kinds. A tree actually computing is [`Probe::Idle`]; a
//! tree merely waiting for something else is [`Probe::Elsewhere`] — an event
//! loop between two network calls, a parent reading its child's output.
//! Neither is reading input, but either may sleep for a long while, so their
//! silence only ends a launch after a long quiet period, while [`Probe::Idle`]
//! silence never does.
//!
//! A user may only read these files of their own processes, so a program run
//! as root through `sudo` blinds the probe — its prompt is still judged by the
//! screen and the terminal mode ([`Probe::Unknown`]).
//!
//! Parsing and judging are pure functions: [`classify`] asks a process's
//! descriptors through [`Descriptors`], which in tests is a lookup table.
//! Walking the session's processes ([`probe`]) is boundary work, run by the
//! monitor while a call waits on a quiet session (`crate::background`).

use std::path::{Path, PathBuf};

/// What a probe concluded about the session's processes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Probe {
    /// A thread is blocked reading the session terminal: the program wants
    /// input, wherever the cursor is.
    Reading,
    /// Every thread was visible, none reads the terminal, none waits on
    /// anything that might be one: the program is busy.
    Idle,
    /// Every thread was visible, none reads the terminal, but one waits on a
    /// terminal — a REPL, `vim`, or a relay like `ssh` — or sits in a wait
    /// that cannot be resolved.
    Polling,
    /// Every thread was visible, none reads the terminal, none waits on
    /// anything that might be one, but one waits on something else — a socket,
    /// a pipe, a timer: an event loop between two network calls or two
    /// repaints, a parent reading its child's output. Not input; yet a network
    /// wait can last as long as the server idles, so unlike [`Probe::Idle`] it
    /// does not count as busy.
    Elsewhere,
    /// Nothing is certain — no probe since the session last changed, a process
    /// that may not be readable, or no `/proc` at all.
    #[default]
    Unknown,
}

/// The system call a blocked thread sits in, parsed from its
/// `/proc/PID/syscall` line (`281 0x3 0x7f… 0x80 0x752f 0x0 0x8 …`): the
/// number and six arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Syscall {
    pub number: u64,
    pub args: [u64; 6],
}

/// Parses one `/proc/PID/syscall` line. A running thread (`running`), one
/// outside any call (`-1 …`), and anything unparsable all give `None`.
#[must_use]
pub fn parse_syscall(line: &str) -> Option<Syscall> {
    let mut fields = line.split_whitespace();
    let number: u64 = fields.next()?.parse().ok()?;
    let mut args = [0u64; 6];
    for arg in args.iter_mut() {
        let hex = fields.next()?.strip_prefix("0x")?;
        *arg = u64::from_str_radix(hex, 16).ok()?;
    }
    Some(Syscall { number, args })
}

/// The syscall table: the calls the probe distinguishes carry different
/// numbers per architecture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arch {
    X86_64,
    Aarch64,
    /// Anything else: no call numbers are recognised, which only leaves the
    /// probe blind.
    Other,
}

impl Arch {
    /// The architecture this build runs on.
    pub const HOST: Self = if cfg!(target_arch = "x86_64") {
        Self::X86_64
    } else if cfg!(target_arch = "aarch64") {
        Self::Aarch64
    } else {
        Self::Other
    };

    /// When `call` is a wait the probe knows, what is it waiting on: a read
    /// (`read`, `readv`, `pread64`), `splice`, `poll`/`ppoll`,
    /// `select`/`pselect6`, or `epoll_wait` and its `pwait` siblings.
    #[must_use]
    pub fn wait(self, call: Syscall) -> Option<Wait> {
        let args = call.args;
        match self {
            Self::X86_64 => x86_wait(call.number, args),
            Self::Aarch64 => arm_wait(call.number, args),
            Self::Other => None,
        }
    }
}

/// The waits on x86_64, by call number.
fn x86_wait(number: u64, args: [u64; 6]) -> Option<Wait> {
    let got = match number {
        // read, pread64, readv
        0 | 17 | 19 => Wait::Read { fd: args[0] },
        // splice
        275 => Wait::Splice { fd: args[0] },
        // poll, ppoll
        7 | 271 => Wait::Poll {
            at: args[0],
            count: args[1],
        },
        // select, pselect6
        23 | 270 => Wait::Select {
            count: args[0],
            read_set: args[1],
        },
        // epoll_wait, epoll_pwait, epoll_pwait2
        232 | 281 | 441 => Wait::Epoll { epfd: args[0] },
        _ => return None,
    };
    Some(got)
}

/// The same list for aarch64, whose numbers differ throughout.
fn arm_wait(number: u64, args: [u64; 6]) -> Option<Wait> {
    let got = match number {
        63 | 65 | 67 => Wait::Read { fd: args[0] },
        76 => Wait::Splice { fd: args[0] },
        73 => Wait::Poll {
            at: args[0],
            count: args[1],
        },
        72 => Wait::Select {
            count: args[0],
            read_set: args[1],
        },
        22 | 441 => Wait::Epoll { epfd: args[0] },
        _ => return None,
    };
    Some(got)
}

/// A wait the probe recognises, with the argument that says what it waits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    /// Reads descriptor `fd`.
    Read { fd: u64 },
    /// Splices from descriptor `fd`: it may first wait for room in an output
    /// pipe.
    Splice { fd: u64 },
    /// `poll` or `ppoll` over `count` `pollfd`s at address `at` — zero of them
    /// is just a sleep.
    Poll { at: u64, count: u64 },
    /// `select` or `pselect6`, over the "wants to read" bits at address
    /// `read_set` for descriptors below `count` (0 means none) — no bits is
    /// just a sleep.
    Select { count: u64, read_set: u64 },
    /// Waits on the epoll instance at descriptor `epfd`.
    Epoll { epfd: u64 },
}

/// A file as the kernel sees it: inode plus the device of the filesystem it
/// lives on — the same whichever descriptor, or descriptor number, names it.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct FileId {
    pub ino: u64,
    /// The filesystem's device, as `(major, minor)`.
    pub dev: (u32, u32),
}

impl FileId {
    /// From a file's `stat`, which carries the encoding Linux hands to user
    /// space — glibc's `major()` and `minor()`.
    #[must_use]
    pub fn from_stat(ino: u64, dev: u64) -> Self {
        let hi = ((dev >> 8) & 0xfff) | ((dev >> 32) & 0xffff_f000);
        let lo = (dev & 0xff) | ((dev >> 12) & 0xffff_ff00);
        Self {
            dev: (hi as u32, lo as u32),
            ino,
        }
    }

    /// From an epoll instance's `fdinfo`: `sdev` uses the kernel's own
    /// encoding, minor in the low twenty bits.
    #[must_use]
    pub fn from_kernel(ino: u64, sdev: u64) -> Self {
        Self {
            ino,
            dev: ((sdev >> 20) as u32, (sdev & 0xf_ffff) as u32),
        }
    }
}

/// One file an epoll instance watches, from a `tfd:` line of its fdinfo
/// (`tfd: 4 events: 19 data: 986650  pos:0 ino:80e sdev:10`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EpollTarget {
    /// The descriptor number it was added under — possibly closed since, or
    /// reused for another file.
    pub fd: u64,
    /// The events it is watched for.
    pub events: u32,
    /// The file itself — written since Linux 4.13, and exact.
    pub file: Option<FileId>,
}

/// Events that mean input arrived: `EPOLLIN`, `EPOLLPRI`, `EPOLLRDNORM`,
/// `EPOLLRDBAND`.
const READ_EVENTS: u32 = 0x001 | 0x002 | 0x040 | 0x080;

impl EpollTarget {
    /// Is it watched for input — not merely for writability?
    #[must_use]
    pub fn reads(&self) -> bool {
        self.events & READ_EVENTS != 0
    }
}

/// The files an epoll instance watches, from its fdinfo — `None` as soon as
/// one `tfd:` line will not parse, because what it names could then only be
/// guessed at.
#[must_use]
pub fn epoll_targets(fdinfo: &str) -> Option<Vec<EpollTarget>> {
    fdinfo
        .lines()
        .filter_map(|line| line.strip_prefix("tfd:"))
        .map(epoll_target)
        .collect()
}

/// The rest of a line after its `tfd:` label.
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

/// Where an epoll instance's descriptor points.
const EPOLL_LINK: &str = "anon_inode:[eventpoll]";

/// How many layers of epoll-inside-epoll the probe will follow.
const EPOLL_MAX_DEPTH: usize = 4;

/// What the probe uses to ask a process about its descriptors — `/proc` in
/// [`probe`], a lookup table in tests.
pub trait Descriptors {
    /// Where descriptor `fd` points (`/proc/PID/fd/N`): a path, or a kernel
    /// object's name — `anon_inode:[eventpoll]`, `socket:[123]`.
    fn link(&self, fd: u64) -> Option<String>;
    /// The file descriptor `fd` currently points at.
    fn file(&self, fd: u64) -> Option<FileId>;
    /// Descriptor `fd`'s fdinfo (`/proc/PID/fdinfo/N`) — the watch list, for
    /// an epoll instance.
    fn fdinfo(&self, fd: u64) -> Option<String>;
    /// `len` bytes of process memory at `address` (`/proc/PID/mem`), where
    /// `poll` or `select` keeps the descriptors to wait on — `None` if not
    /// enough could be read.
    fn memory(&self, address: u64, len: usize) -> Option<Vec<u8>>;
    /// Where this task sleeps (`/proc/PID/task/TID/wchan`), when readable. A
    /// splice can be waiting for terminal input, or for room in an output
    /// pipe.
    fn wait_channel(&self) -> Option<String> {
        None
    }
}

/// How many bytes one `poll` array entry takes: `int fd; short events; short
/// revents`, the same on every architecture the probe knows.
const POLLFD_SIZE: usize = 8;

/// The descriptors a `poll` waits to read, read out of its `pollfd` array:
/// those watched for input (`POLLIN`, `POLLPRI`, `POLLRDNORM`, `POLLRDBAND` —
/// the same bits as epoll's read events), skipping negative descriptors the
/// way the kernel does.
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

/// How many bytes one tally of a `select` set takes — an `unsigned long`,
/// whose bit `fd % 64` marks `fd` among the sixty-four descriptors the tally
/// covers.
const FD_SET_WORD: usize = 8;

/// The descriptors below `count` that a `select` waits to read, read out of
/// its read set.
#[must_use]
pub fn select_inputs(set: &[u8], count: u64) -> Vec<u64> {
    let mut probes = Vec::new();
    // `as_chunks` already hands out `[u8; FD_SET_WORD]`, so the conversion is
    // total — no `try_into` that could fail.
    for (index, tally) in (0u64..).zip(set.as_chunks::<FD_SET_WORD>().0.iter()) {
        let tally = u64::from_ne_bytes(*tally);
        probes.extend(
            (0..64)
                .filter(|bit| tally & (1 << bit) != 0)
                .map(|bit| index * 64 + bit)
                .filter(|&fd| fd < count),
        );
    }
    probes
}

/// The most descriptors one `poll` or `select` may ask the probe to look at.
const WAIT_LIST_MAX: usize = 1024;

/// The session terminal as the probe sees it: its path (as descriptor links
/// show it), the files behind it and `/dev/tty` — what every process in the
/// session calls its controlling terminal — and, so that other terminals can
/// also be recognised by file, the filesystem their slaves share and the file
/// the master side is opened as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Terminal {
    pub path: PathBuf,
    pub files: Vec<FileId>,
    /// The filesystem (`devpts`) every terminal slave lives on, read from the
    /// session's own terminal.
    pub slaves: Option<(u32, u32)>,
    /// The file a terminal master is opened as: `/dev/ptmx`, and the
    /// `/dev/pts/ptmx` it points to in containers.
    pub masters: Vec<FileId>,
}

/// The file `path` names, or `None` when it cannot be examined.
#[cfg(target_os = "linux")]
fn identify(path: &Path) -> Option<FileId> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path).ok()?;
    Some(FileId::from_stat(meta.ino(), meta.dev()))
}

impl Terminal {
    /// The terminal at `path` (its `/dev/pts/N`), with the files behind it,
    /// `/dev/tty`, and the master names all read from themselves.
    #[cfg(target_os = "linux")]
    #[must_use]
    pub fn of(path: &Path) -> Self {
        let own = identify(path);
        // `/dev/pts/ptmx` is what `/dev/ptmx` points to in a container; if
        // both resolve, one entry is enough.
        let mut masters = Vec::new();
        for name in ["/dev/ptmx", "/dev/pts/ptmx"] {
            if let Some(id) = identify(Path::new(name))
                && !masters.contains(&id)
            {
                masters.push(id);
            }
        }
        let mut files = Vec::new();
        if let Some(own) = own {
            files.push(own);
        }
        if let Some(tty) = identify(Path::new("/dev/tty")) {
            files.push(tty);
        }
        Self {
            slaves: own.map(|own| own.dev),
            files,
            masters,
            path: path.to_path_buf(),
        }
    }

    fn leads_here(&self, link: &str) -> bool {
        is_session_terminal(Path::new(link), &self.path)
    }
}

/// What a thread's `/proc/…/syscall` line says about terminals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Thread {
    /// Blocked reading the session terminal.
    Reading,
    /// Waiting on a terminal — the session's, or one a relay opened for its
    /// own program — through `poll`, `select` or epoll, or reading a terminal
    /// a relay opened: possibly a prompt, whatever else is busy.
    Terminal,
    /// Waiting on a terminal *and* a terminal's master side at once: a relay
    /// (`script`, sudo's own terminal) passing keys into the program in its
    /// terminal, whose prompt it is, if there is one.
    Relay,
    /// Blocked in a wait the probe cannot resolve: possibly on the terminal.
    Maybe,
    /// Waiting on files that are no terminal — pipes, sockets, the program's
    /// own wakeups.
    Elsewhere,
    /// Anything else: running, sleeping, reading a pipe, waiting on a child.
    Busy,
}

/// Judges one syscall line under `arch`, asking `probes` about the descriptors of
/// the process it belongs to.
#[must_use]
pub fn classify(arch: Arch, line: &str, probes: &impl Descriptors, terminal: &Terminal) -> Thread {
    match parse_syscall(line).and_then(|call| arch.wait(call)) {
        Some(Wait::Read { fd }) => read_thread(probes, terminal, fd),
        Some(Wait::Splice { fd }) => splice_thread(probes, terminal, fd),
        Some(Wait::Poll { count: 0, .. }) | Some(Wait::Select { count: 0, .. }) | None => {
            Thread::Busy
        }
        Some(Wait::Poll { at, count }) => poll_watch(probes, terminal, at, count).thread(),
        Some(Wait::Select { count, read_set }) => {
            select_watch(probes, terminal, count, read_set).thread()
        }
        Some(Wait::Epoll { epfd }) => epoll_watch(probes, terminal, epfd, EPOLL_MAX_DEPTH).thread(),
    }
}

/// What reading `fd` means: reading on the session terminal is reading,
/// another terminal is "possibly waiting", and the rest is busy.
fn read_thread(probes: &impl Descriptors, terminal: &Terminal, fd: u64) -> Thread {
    match probes.link(fd) {
        Some(link) if terminal.leads_here(&link) => Thread::Reading,
        Some(link) if is_terminal_slave(&link) => Thread::Terminal,
        _ => Thread::Busy,
    }
}

/// A splice: Linux first looks for room in an output pipe, then reads from the
/// terminal. Only being parked in the terminal read means input is wanted; an
/// unresolved or unseen wait channel does not.
fn splice_thread(probes: &impl Descriptors, terminal: &Terminal, fd: u64) -> Thread {
    let reading = read_thread(probes, terminal, fd);
    if !matches!(reading, Thread::Reading | Thread::Terminal) {
        return reading;
    }
    match probes.wait_channel().as_deref().map(str::trim) {
        Some("wait_woken" | "n_tty_read") => reading,
        Some("pipe_wait_writable") => Thread::Busy,
        _ => Thread::Maybe,
    }
}

/// What one wait's files mean for the terminal, judged by the strongest among
/// them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Signal {
    /// No terminal among what it waits to read.
    Other,
    /// Something among what it waits on cannot be resolved.
    Unclear,
    /// It waits on a terminal's input.
    Terminal,
}

/// What one wait's files add up to: the strongest statement, and whether a
/// terminal's master side is among them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Word {
    weight: Signal,
    master: bool,
}

impl Word {
    const OTHER: Self = Self {
        weight: Signal::Other,
        master: false,
    };
    const UNCLEAR: Self = Self {
        weight: Signal::Unclear,
        master: false,
    };
    const TERMINAL: Self = Self {
        weight: Signal::Terminal,
        master: false,
    };
    /// A terminal's master side: what the program in that terminal prints
    /// comes out here, and a relay's forwarded keys go in here.
    const MASTER: Self = Self {
        weight: Signal::Other,
        master: true,
    };

    /// What both sets of files say together.
    fn and(self, other: Self) -> Self {
        Self {
            weight: self.weight.max(other.weight),
            master: self.master || other.master,
        }
    }

    /// With files still to come, would anything change?
    fn settled(self) -> bool {
        self.weight == Signal::Terminal && self.master
    }

    /// The thread these files make: a master together with a terminal is a
    /// relay's; a master alone is waiting on the program behind it, like a
    /// pipe.
    fn thread(self) -> Thread {
        match self.weight {
            Signal::Terminal if self.master => Thread::Relay,
            Signal::Terminal => Thread::Terminal,
            Signal::Unclear => Thread::Maybe,
            Signal::Other => Thread::Elsewhere,
        }
    }
}

/// What the epoll instance on descriptor `epfd` watches — following instances
/// nested inside it down to `depth`.
fn epoll_watch(probes: &impl Descriptors, terminal: &Terminal, epfd: u64, depth: usize) -> Word {
    // No instance there — a misread number, or a descriptor closed since.
    if probes.link(epfd).as_deref() != Some(EPOLL_LINK) {
        return Word::UNCLEAR;
    }
    // Every eventpoll, eventfd, timerfd and signalfd is this one anonymous
    // inode: a file that is not it is no epoll instance.
    let Some(anonymous) = probes.file(epfd) else {
        return Word::UNCLEAR;
    };
    // Even a long list is walked in full: a line carrying its own file name
    // needs no descriptor question, and only anonymous files — or lines from
    // old kernels without a name — are asked about their descriptor.
    let Some(targets) = probes.fdinfo(epfd).and_then(|info| epoll_targets(&info)) else {
        return Word::UNCLEAR;
    };
    let mut tally = Word::OTHER;
    for target in targets.iter().filter(|target| target.reads()) {
        tally = tally.and(match target.file {
            Some(file) if terminal.files.contains(&file) => Word::TERMINAL,
            Some(file) if terminal.masters.contains(&file) => Word::MASTER,
            Some(file) if Some(file.dev) == terminal.slaves => Word::TERMINAL,
            Some(file) if file != anonymous => Word::OTHER,
            _ => target_watch(probes, terminal, target, depth),
        });
        if tally.settled() {
            break;
        }
    }
    tally
}

/// What a watched file is, asked of its descriptor: an anonymous file —
/// possibly its own epoll instance — or a line an old kernel wrote without a
/// name.
fn target_watch(
    probes: &impl Descriptors,
    terminal: &Terminal,
    target: &EpollTarget,
    depth: usize,
) -> Word {
    // Once the number is closed or reused, what it used to name is hidden.
    if target.file.is_some() && probes.file(target.fd) != target.file {
        return Word::UNCLEAR;
    }
    descriptor_watch(probes, terminal, target.fd, depth)
}

/// What descriptor `fd` means for a wait, judged by where it points: a
/// terminal — the session's or another — a terminal's master side, an epoll
/// instance `depth` layers down, or something else.
fn descriptor_watch(probes: &impl Descriptors, terminal: &Terminal, fd: u64, depth: usize) -> Word {
    match probes.link(fd) {
        None => Word::UNCLEAR,
        Some(link) if link == EPOLL_LINK => match depth.checked_sub(1) {
            Some(depth) => epoll_watch(probes, terminal, fd, depth),
            None => Word::UNCLEAR,
        },
        Some(link) if terminal.leads_here(&link) || is_terminal_slave(&link) => Word::TERMINAL,
        Some(link) if is_terminal_master(&link) => Word::MASTER,
        Some(_) => Word::OTHER,
    }
}

/// What the descriptors a `poll` or `select` waits to read turn out to be.
fn list_watch(probes: &impl Descriptors, terminal: &Terminal, inputs: &[u64]) -> Word {
    let mut tally = Word::OTHER;
    for &fd in inputs {
        tally = tally.and(descriptor_watch(probes, terminal, fd, EPOLL_MAX_DEPTH));
        if tally.settled() {
            break;
        }
    }
    tally
}

/// What the `poll` over `count` entries at `at` waits to read: its array, read
/// from process memory at the position the argument gives.
fn poll_watch(probes: &impl Descriptors, terminal: &Terminal, at: u64, count: u64) -> Word {
    let Some(count) = usize::try_from(count)
        .ok()
        .filter(|&count| count <= WAIT_LIST_MAX)
    else {
        return Word::UNCLEAR;
    };
    match probes.memory(at, count * POLLFD_SIZE) {
        Some(array) => list_watch(probes, terminal, &poll_inputs(&array)),
        None => Word::UNCLEAR,
    }
}

/// What the `select` below `count` waits to read: its read set, read from
/// process memory — without a set it waits to read nothing.
fn select_watch(probes: &impl Descriptors, terminal: &Terminal, count: u64, read_set: u64) -> Word {
    if read_set == 0 {
        return Word::OTHER;
    }
    let Some(bits) = usize::try_from(count)
        .ok()
        .filter(|&bits| bits <= WAIT_LIST_MAX)
    else {
        return Word::UNCLEAR;
    };
    match probes.memory(read_set, bits.div_ceil(64) * FD_SET_WORD) {
        Some(set) => list_watch(probes, terminal, &select_inputs(&set, count)),
        None => Word::UNCLEAR,
    }
}

/// Does `link` name a terminal's slave, `/dev/pts/N` — the kind of terminal
/// the program behind a relay has, the same as the session's?
fn is_terminal_slave(link: &str) -> bool {
    link.strip_prefix("/dev/pts/")
        .is_some_and(|name| !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_digit()))
}

/// Does `link` name a terminal's master side — `/dev/ptmx`, or the
/// `/dev/pts/ptmx` it points to in containers?
fn is_terminal_master(link: &str) -> bool {
    link == "/dev/ptmx" || link == "/dev/pts/ptmx"
}

/// Concludes from every thread seen: a reader anywhere is [`Probe::Reading`];
/// otherwise anything unseen (`blind`) makes it [`Probe::Unknown`] — as does
/// seeing nothing at all; a thread possibly waiting on a terminal makes it
/// [`Probe::Polling`], waiting only on others [`Probe::Elsewhere`], and all
/// busy [`Probe::Idle`].
#[must_use]
pub fn combine(threads: &[Thread], blind: bool) -> Probe {
    if threads.contains(&Thread::Reading) {
        return Probe::Reading;
    }
    if blind || threads.is_empty() {
        return Probe::Unknown;
    }
    let possibly_asking = threads
        .iter()
        .any(|thread| matches!(thread, Thread::Terminal | Thread::Relay | Thread::Maybe));
    if possibly_asking {
        return Probe::Polling;
    }
    if threads.contains(&Thread::Elsewhere) {
        return Probe::Elsewhere;
    }
    Probe::Idle
}

/// When a process started and how much CPU it has used, from its
/// `/proc/PID/stat` line, in clock ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessClock {
    /// The start instant — what tells a new process from the old one under the
    /// same pid.
    pub start: u64,
    /// User plus system time.
    pub cpu: u64,
}

/// One session process as a probe saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessSample {
    pub pid: u32,
    /// The process it was found under — `None` at the root of the tree.
    pub parent: Option<u32>,
    /// Its clock — `None` when the stat line could not be read.
    pub clock: Option<ProcessClock>,
    /// What each of its threads is stuck in.
    pub threads: Vec<Thread>,
}

/// The CPU every process had used when a probe looked — what the next probe
/// measures work against ([`verdict`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Work {
    /// CPU used, keyed by pid and start instant.
    cpu: std::collections::HashMap<(u32, u64), u64>,
}

impl Work {
    /// What `observed` says each process has used.
    #[must_use]
    pub fn of(observed: &[ProcessSample]) -> Self {
        let cpu = observed
            .iter()
            .filter_map(|sample| {
                let clock = sample.clock?;
                Some(((sample.pid, clock.start), clock.cpu))
            })
            .collect();
        Self { cpu }
    }

    /// Has process `pid` (as `clock` now identifies it) worked since this
    /// reading? One seen earlier must have used CPU since; one not seen —
    /// started after, or a pid newly taken over by another process — counts at
    /// once: work has begun whatever it has used, because a linker rustc has
    /// just handed work to may not have used a single tick in its first ten
    /// milliseconds. With no reading at all, there is neither a new process
    /// nor growth.
    fn worked(&self, pid: u32, clock: ProcessClock) -> bool {
        match self.cpu.get(&(pid, clock.start)) {
            Some(&then) => clock.cpu > then,
            None => !self.cpu.is_empty(),
        }
    }
}

/// The verdict for a whole tree: [`combine`] over every thread, except that a
/// process with a descendant at work — having used CPU since `earlier` — has
/// its waits that cannot hide a prompt counted as work. A parent waiting on a
/// compiling child's output is part of that work: cargo polls rustc's pipe,
/// npm's event loop waits on webpack's — neither waits on a terminal
/// ([`Thread::Elsewhere`]). A relay's wait ([`Thread::Relay`]) is the same:
/// the program it forwards keys to has a terminal of its own, and a prompt
/// there will be seen there. A wait on a terminal never counts as work,
/// whatever children are doing — bash at its prompt with jobs in the
/// background, a REPL with a child it started — and neither do unclear waits
/// or reads of the terminal. Only processes **above** the working one count: a
/// program with a working thread of its own, or next to a busy sibling, waits
/// on something that is not theirs.
#[must_use]
pub fn verdict(observed: &[ProcessSample], earlier: &Work, blind: bool) -> Probe {
    let hierarchy: std::collections::HashMap<u32, Option<u32>> = observed
        .iter()
        .map(|sample| (sample.pid, sample.parent))
        .collect();
    let mut marked = std::collections::HashSet::new();
    for sample in observed {
        if !sample
            .clock
            .is_some_and(|clock| earlier.worked(sample.pid, clock))
        {
            continue;
        }
        let mut above = sample.parent;
        // A marked ancestor has its own ancestors marked already.
        while let Some(pid) = above
            && marked.insert(pid)
        {
            above = hierarchy.get(&pid).copied().flatten();
        }
    }
    let threads: Vec<Thread> = observed
        .iter()
        .flat_map(|sample| {
            let marked = marked.contains(&sample.pid);
            sample.threads.iter().map(move |&thread| match thread {
                Thread::Elsewhere | Thread::Relay if marked => Thread::Busy,
                other => other,
            })
        })
        .collect();
    combine(&threads, blind)
}

/// A process's clock, from its `/proc/PID/stat` line: fields 14 and 15 (user
/// and system time) and field 22 (start instant), counted after the name in
/// parentheses — which may hold any character at all.
#[must_use]
pub fn stat_clock(stat: &str) -> Option<ProcessClock> {
    Some(ProcessClock {
        start: stat_field(stat, 22)?,
        cpu: stat_field(stat, 14)?.checked_add(stat_field(stat, 15)?)?,
    })
}

/// Field `n` of a stat line after the parentheses (`n` counted over the whole
/// line, the name being field 2).
fn stat_field(stat: &str, n: usize) -> Option<u64> {
    let (_, rest) = stat.rsplit_once(')')?;
    rest.split_whitespace().nth(n.checked_sub(3)?)?.parse().ok()
}

/// Does descriptor link `target` point at the session's terminal — its own
/// path, or `/dev/tty`, the controlling terminal of every process in the
/// session (where `ssh` and `git` read passwords)?
#[must_use]
pub fn is_session_terminal(target: &Path, terminal: &Path) -> bool {
    target == terminal || target == Path::new("/dev/tty")
}

/// The most threads one probe will look at; a bigger tree is left
/// [`Probe::Unknown`] rather than walked forever.
#[cfg(target_os = "linux")]
const PROBE_MAX_TASKS: usize = 1024;

/// What the processes of the tree rooted at `pid` are stuck in, judged against
/// the terminal at `terminal` (its `/dev/pts/N` path). `work` holds the CPU
/// each process had used at the previous probe; this probe compares against
/// it, then replaces it ([`verdict`]).
#[cfg(target_os = "linux")]
#[must_use]
pub fn probe(pid: u32, terminal: &Path, work: &mut Work) -> Probe {
    if Arch::HOST == Arch::Other {
        return Probe::Unknown;
    }
    let terminal = Terminal::of(terminal);
    let mut observed = Vec::new();
    let mut blind = false;
    let mut todo = vec![(pid, None)];
    let mut seen = 0usize;
    while let Some((pid, parent)) = todo.pop() {
        let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
            continue; // gone since it was listed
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
                // Read it anyway, though the thread may have left this wait
                // by the time its descriptors are read: the next probe will
                // see where it went. Doubting a wait that has already moved
                // would turn a busy event loop that keeps entering and leaving
                // waits into a possible prompt over and over.
                Ok(line) => {
                    let probes = TaskDescriptors { dir: &dir };
                    threads.push(classify(Arch::HOST, &line, &probes, &terminal));
                }
                // Somebody else's process — `sudo` and what it runs.
                Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => blind = true,
                Err(_) => continue, // exited, or a zombie: waiting on nothing
            }
            // A kernel without a `children` file hides the rest of the tree;
            // and a busy parent would not tell it either.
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
        observed.push(ProcessSample {
            pid,
            parent,
            clock,
            threads,
        });
    }
    let verdict = verdict(&observed, work, blind);
    *work = Work::of(&observed);
    verdict
}

/// One thread's descriptors, read from its `/proc/PID/task/TID` directory.
#[cfg(target_os = "linux")]
struct TaskDescriptors<'a> {
    dir: &'a Path,
}

#[cfg(target_os = "linux")]
impl Descriptors for TaskDescriptors<'_> {
    fn fdinfo(&self, fd: u64) -> Option<String> {
        let info = self.dir.join("fdinfo").join(fd.to_string());
        std::fs::read_to_string(info).ok()
    }

    fn memory(&self, address: u64, len: usize) -> Option<Vec<u8>> {
        use std::os::unix::fs::FileExt;
        let mut bytes = vec![0u8; len];
        let memory = std::fs::File::open(self.dir.join("mem")).ok()?;
        match memory.read_exact_at(&mut bytes, address) {
            Ok(()) => Some(bytes),
            Err(_) => None,
        }
    }

    fn file(&self, fd: u64) -> Option<FileId> {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(self.dir.join("fd").join(fd.to_string())).ok()?;
        Some(FileId::from_stat(meta.ino(), meta.dev()))
    }

    fn link(&self, fd: u64) -> Option<String> {
        let target = std::fs::read_link(self.dir.join("fd").join(fd.to_string())).ok()?;
        Some(target.to_string_lossy().into_owned())
    }

    fn wait_channel(&self) -> Option<String> {
        let channel = self.dir.join("wchan");
        std::fs::read_to_string(channel).ok()
    }
}

/// There is no `/proc` elsewhere: other clues decide.
#[cfg(not(target_os = "linux"))]
#[must_use]
pub fn probe(_pid: u32, _terminal: &Path, _work: &mut Work) -> Probe {
    Probe::Unknown
}

/// The process group written in a `/proc/PID/stat` line — the fifth field
/// after the parentheses, whose name may hold any character.
#[must_use]
pub fn stat_group(stat: &str) -> Option<u32> {
    let (_, rest) = stat.rsplit_once(')')?;
    rest.split_whitespace().nth(2)?.parse().ok()
}

/// The entry points of ts-node and tsx, the compilers Node's REPL hides
/// behind.
const COMPILER_ENTRIES: [&str; 4] = [
    "/node_modules/ts-node/dist/bin.js",
    "/node_modules/tsx/dist/cli.mjs",
    "/node_modules/tsx/dist/cli.cjs",
    "/node_modules/tsx/dist/cli.js",
];

/// Is `argv` **Node's own REPL** — `node` with no script at all, or ts-node
/// or tsx, the Node REPL behind a compiler? In the REPLs measured, this is the
/// one that keeps the terminal raw while it runs a line handed to it (a
/// top-level `await`), so that silence is work, not a question
/// (`pty::session`). It reads conservatively: whatever is not plainly a REPL —
/// a script, an evaluation, an option whose value might be a script — is not.
#[must_use]
pub fn node_repl_argv(argv: &[&str]) -> bool {
    node_repl_argv_with(argv, &|script| Some(PathBuf::from(script)))
}

/// Only genuine script operands go through `resolve`: option values, preload
/// names and evaluated JavaScript are never filesystem paths here.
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

/// V8's size options: their value must be attached with `=` and must be a
/// number.
const SIZE_OPTIONS: [&str; 4] = [
    "--max-old-space-size",
    "--max-semi-space-size",
    "--initial-old-space-size",
    "--stack-size",
];

/// Options whose value sits in the next argument.
const VALUE_OPTIONS: [&str; 7] = [
    "-r",
    "--require",
    "--import",
    "--loader",
    "--experimental-loader",
    "-C",
    "--conditions",
];

/// Switches that say nothing about whether this is a REPL.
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

/// GC switches that hold only for a non-compiler REPL.
const GC_FLAGS: [&str; 6] = [
    "--expose-gc",
    "--no-expose-gc",
    "--trace-gc",
    "--no-trace-gc",
    "--jitless",
    "--no-jitless",
];

/// Switches that hold only for a compiler REPL.
const COMPILER_FLAGS: [&str; 4] = ["--transpile-only", "--transpileOnly", "--esm", "--swc"];

/// Options whose value follows `=`, and which do not change the REPL verdict
/// themselves.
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

/// Only options with known effects are accepted. Application modes such as
/// `--run` and `--test`, in particular, are no REPL.
fn node_repl_args<'a>(
    mut args: impl Iterator<Item = &'a str>,
    compiler: bool,
    resolve: &dyn Fn(&str) -> Option<PathBuf>,
) -> bool {
    let mut evaluates = false;
    let mut interactive = false;
    while let Some(raw) = args.next() {
        // Node/V8 also accept underscores in option names. Operands are never
        // normalised: a preload path or an evaluation is opaque text.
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
            // V8 wants the value after `=`. A missing or malformed size must
            // not turn an invalid invocation into a REPL.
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

/// Turns underscores in a long option's name into hyphens, leaving its value
/// untouched.
fn normalize_option(arg: &str) -> String {
    let end = arg.find('=').unwrap_or(arg.len());
    format!("{}{}", arg[..end].replace('_', "-"), &arg[end..])
}

/// Is `script`, run by node with `rest`, the REPL of ts-node or tsx — their
/// entry point, with no script of its own?
fn compiler_repl<'a>(
    script: &str,
    rest: impl Iterator<Item = &'a str>,
    resolve: &dyn Fn(&str) -> Option<PathBuf>,
) -> bool {
    let entry = |script: &str| COMPILER_ENTRIES.iter().any(|end| script.ends_with(end));
    // A REPL may change cwd after loading, and a known entry is still
    // evidence. Only an unrecognised alias needs filesystem resolution.
    let recognised =
        entry(script) || resolve(script).is_some_and(|path| path.to_str().is_some_and(entry));
    recognised && node_repl_args(rest, true, resolve)
}

/// Resolves a running process's script, following the symlinks of a PATH
/// launcher. A relative operand belongs to its cwd, never to the assistant's.
/// An absolute path resolves even when `/proc/PID/cwd` cannot be read.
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

/// Does process group `group` run **Node's REPL** ([`node_repl_argv`]) — as
/// its leader, or as any process below it, so that a REPL started by a shell
/// command (`cd app && node`) counts too? Read from `/proc/PID/cmdline`;
/// `false` when the process cannot be read.
#[cfg(target_os = "linux")]
#[must_use]
pub fn group_runs_node_repl(group: u32) -> bool {
    let belongs = |pid: u32| runs_in_group(pid, group);
    let mut queue = vec![group];
    let mut budget = PROBE_MAX_TASKS;
    while let Some(pid) = queue.pop() {
        if budget == 0 {
            break;
        }
        budget -= 1;
        if is_node_repl_process(pid) {
            return true;
        }
        queue.extend(children_of(pid).into_iter().filter(|&child| belongs(child)));
    }
    false
}

/// The process group `pid` runs in, read from its stat line.
#[cfg(target_os = "linux")]
fn runs_in_group(pid: u32, group: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| stat_group(&stat))
        == Some(group)
}

/// Every process listed as a child of `pid`; a process without a readable
/// table has none.
#[cfg(target_os = "linux")]
fn children_of(pid: u32) -> Vec<u32> {
    let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for task in tasks.flatten() {
        let Ok(list) = std::fs::read_to_string(task.path().join("children")) else {
            continue;
        };
        found.extend(
            list.split_whitespace()
                .filter_map(|child| child.parse::<u32>().ok()),
        );
    }
    found
}

/// Does process `pid` run Node's REPL? Its command line, with a relative
/// script resolved against the process's own cwd.
#[cfg(target_os = "linux")]
fn is_node_repl_process(pid: u32) -> bool {
    let Ok(raw) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
        return false;
    };
    let text = String::from_utf8_lossy(&raw);
    let argv: Vec<&str> = text.split_terminator('\0').collect();
    node_repl_argv_with(&argv, &|script| resolve_process_script(pid, script))
}

/// The name (`/proc/PID/comm`) of the program at the bottom of process group
/// `group` — the end of its lineage within the group: the terminal's
/// foreground program. A shell with job control gives every job a group of its
/// own, led by that program; a shell running a single command (`sh -c 'vim
/// x.py'`) keeps it in its own group, below the shell. `None` when the process
/// cannot be read.
#[cfg(target_os = "linux")]
#[must_use]
pub fn group_program(group: u32) -> Option<String> {
    let mut pid = group;
    for _ in 0..PROBE_MAX_DEPTH {
        // The LAST candidate, which is the one the kernel listed most
        // recently — the shell's newest child.
        let next = children_of(pid)
            .into_iter()
            .rfind(|&candidate| runs_in_group(candidate, group));
        match next {
            Some(child) => pid = child,
            None => break,
        }
    }
    let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    Some(name.trim_end().to_string())
}

/// How far below a process group [`group_program`] will follow.
#[cfg(target_os = "linux")]
const PROBE_MAX_DEPTH: usize = 64;

#[cfg(test)]
mod tests {
    use super::*;

    /// The files a session's processes see: its terminal, `/dev/tty`, the one
    /// anonymous inode every eventpoll and eventfd share, and a socket.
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
    /// A spawned's stdout and stderr as its parent holds them while reading.
    const PIPE: FileId = FileId {
        ino: 77,
        dev: (0, 13),
    };
    const PIPE_2: FileId = FileId {
        ino: 78,
        dev: (0, 13),
    };
    /// Another terminal on the same `devpts` — the one `operand` gives the
    /// cmdline it runs, `/dev/pts/1`.
    const OTHER_PTS: FileId = FileId {
        ino: 4,
        dev: (0, 27),
    };
    /// A terminal's master side, opened as `/dev/ptmx`.
    const PTMX: FileId = FileId {
        ino: 0x57,
        dev: (0, 6),
    };

    /// One process's descriptor table: where each descriptor points, which
    /// file it names, an epoll instance's watch list, and the process memory
    /// where `poll`/`select` keeps its descriptors.
    #[derive(Default)]
    struct Table {
        links: std::collections::HashMap<u64, String>,
        files: std::collections::HashMap<u64, FileId>,
        infos: std::collections::HashMap<u64, String>,
        mem: std::collections::HashMap<u64, Vec<u8>>,
        wait_channel: Option<String>,
    }

    impl Table {
        fn at(mut self, fd: u64, link: &str, file: FileId) -> Self {
            self.links.insert(fd, link.to_string());
            self.files.insert(fd, file);
            self
        }

        /// `len` bytes of process memory at `address`.
        fn bytes_at(mut self, address: u64, bytes: Vec<u8>) -> Self {
            self.mem.insert(address, bytes);
            self
        }

        /// An epoll instance on `fd`, watching the fdinfo lines in `lines`.
        fn watches(self, fd: u64, lines: &[&str]) -> Self {
            let mut table = self.at(fd, EPOLL_LINK, ANON);
            let info = format!(
                "pos:\t0\nflags:\t02000002\nmnt_id:\t15\nino:\t2062\n{}\n",
                lines.join("\n")
            );
            table.infos.insert(fd, info);
            table
        }
    }

    impl Descriptors for Table {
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
            let bytes = self.mem.get(&address)?;
            Some(bytes.get(..len)?.to_vec())
        }
    }

    fn this_session_terminal() -> Terminal {
        Terminal {
            path: std::path::PathBuf::from("/dev/pts/0"),
            files: vec![PTS, DEV_TTY],
            slaves: Some(PTS.dev),
            masters: vec![PTMX],
        }
    }

    /// A `poll` array as the kernel reads it: each entry `int fd; short
    /// events; short revents`.
    fn poll_array(entries: &[(i32, u16)]) -> Vec<u8> {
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

    /// A `select` set of `words` words marking `table`: bit `fd % 64` of word
    /// `fd / 64`.
    fn select_set(table: &[u64], words: usize) -> Vec<u8> {
        let mut set = vec![0u64; words];
        for &fd in table {
            set[usize::try_from(fd / 64).expect("small")] |= 1 << (fd % 64);
        }
        set.iter().flat_map(|word| word.to_ne_bytes()).collect()
    }

    /// A `poll` (x86_64) over `count` entries at `at`.
    fn poll_line(at: u64, count: u64) -> String {
        format!("7 {at:#x} {count:#x} 0xffffffff 0x0 0x0 0x0 0x7ffd 0x7f")
    }

    /// A `pselect6` (x86_64) over descriptors below `count`, read set at
    /// `read_set`.
    fn select_line(count: u64, read_set: u64) -> String {
        format!("270 {count:#x} {read_set:#x} 0x0 0x0 0x0 0x7ffd 0x7ffd 0x7f")
    }

    /// A process with a terminal on its first three descriptors.
    fn on_a_terminal() -> Table {
        Table::default()
            .at(0, "/dev/pts/0", PTS)
            .at(1, "/dev/pts/0", PTS)
            .at(2, "/dev/pts/0", PTS)
    }

    /// An `epoll_pwait` (x86_64) on `epfd`.
    fn epoll_line(epfd: u64) -> String {
        format!("281 {epfd:#x} 0x7f1cd77fd5dc 0x80 0x752f 0x0 0x8 0x7f1cd77fd4f8 0x46f4a3")
    }

    fn judge(sentence: &str, table: &Table) -> Thread {
        classify(Arch::X86_64, sentence, table, &this_session_terminal())
    }

    /// One process in a sampled tree: pid, who it hangs under, when it
    /// started, the CPU it has used, and what each thread is stuck in.
    fn process(pid: u32, parent: Option<u32>, cpu: u64, threads: &[Thread]) -> ProcessSample {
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

    /// cargo's stat sentence halfway through a tree: 150 user ticks, 30 system
    /// ticks, started 8 765 432 ticks after boot.
    const CARGO_STAT: &str = "397 (cargo) S 396 397 1 34816 397 4194560 12345 0 0 0 150 \
        30 0 0 20 0 5 0 8765432 123456789 5000 18446744073709551615";

    #[cfg(target_os = "linux")]
    #[test]
    fn compiler_repl_path_resolves_in_the_process_cwd() {
        use std::io::Read;
        use std::os::unix::{fs::symlink, process::CommandExt};
        use std::process::{Command, Stdio};

        let dir = tempfile::tempdir().unwrap();
        let runs = |operand: &str, rest: &[&str]| {
            let mut spawned = Command::new("/bin/sh")
                .arg0("node")
                .arg(operand)
                .args(rest)
                .current_dir(dir.path())
                .process_group(0)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            // `spawn` may return while exec is still passing through `/proc`.
            // The terminal tools, too, only recognise the REPL after its first
            // prompt.
            let mut ready = [0; 5];
            spawned
                .stdout
                .as_mut()
                .unwrap()
                .read_exact(&mut ready)
                .unwrap();
            assert_eq!(&ready, b"ready");
            let recognised = group_runs_node_repl(spawned.id());
            let _ = spawned.kill();
            spawned.wait().unwrap();
            recognised
        };
        for (package, entry) in [("ts-node", "bin.js"), ("tsx", "cli.mjs")] {
            let target = dir
                .path()
                .join(format!("node_modules/{package}/dist/{entry}"));
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            // A shell fixture: real `/proc` files supply an words and cwd the
            // test controls, while the built-in `read` keeps it alive without
            // children.
            std::fs::write(&target, "printf ready; read answer\n").unwrap();
            let alias = dir.path().join(package);
            symlink(&target, &alias).unwrap();
            for operand in [alias.to_str().unwrap(), package] {
                assert!(
                    runs(operand, &[]),
                    "the process runs its compiler through {operand}"
                );
                assert!(
                    !runs(operand, &["app.ts"]),
                    "a compiler running a operand is no REPL"
                );
                assert!(
                    !node_repl_argv(&["node", operand]),
                    "the public words matcher does no I/O"
                );
            }
            // An absolute operand does not depend on a readable process cwd.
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
        let resolve = |_: &str| -> Option<PathBuf> { panic!("this argument is not a operand") };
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
        // A REPL may change cwd after loading its relative entry point; the
        // known operand path it started with is still evidence, no filesystem
        // touched.
        let unavailable = |_: &str| None;
        for operand in [
            "./node_modules/ts-node/dist/bin.js",
            "./node_modules/tsx/dist/cli.mjs",
            "/app/node_modules/ts-node/dist/bin.js",
        ] {
            assert!(
                node_repl_argv_with(&["node", operand], &unavailable),
                "{operand}"
            );
            assert!(!node_repl_argv_with(
                &["node", operand, "app.ts"],
                &unavailable
            ));
        }
    }

    #[test]
    fn nodes_own_repl_is_read_from_its_arguments() {
        // Node's REPL keeps the terminal raw while a top-level `await` runs
        // (`pty::session`): `node` with no script at all is one…
        let plain_repls = [
            &[][..],
            &["--inspect", "--no-warnings"],
            &["-i"],
            &["-e", "globalThis.x = 1", "-i"],
        ];
        for extra in plain_repls {
            let mut words = vec!["node"];
            words.extend_from_slice(extra);
            assert!(node_repl_argv(&words), "{words:?}");
        }
        // …whatever name it is called by, and with options that load code
        // into it…
        for words in [
            &["nodejs"][..],
            &["/usr/bin/node"],
            &["node", "-r", "dotenv/config"],
            &["node", "--require", "x", "--import=tsx"],
        ] {
            assert!(node_repl_argv(words), "{words:?}");
        }
        // …and so is ts-node or tsx, a Node REPL behind a compiler.
        for words in [
            &["node", "/app/node_modules/tsx/dist/cli.mjs"][..],
            &["node", "/root/.npm/_npx/9f1/node_modules/tsx/dist/cli.mjs"],
            &["node", "/usr/lib/node_modules/ts-node/dist/bin.js"],
            &[
                "node",
                "/opt/node22/lib/node_modules/ts-node/dist/bin.js",
                "--transpile-only",
            ],
        ] {
            assert!(node_repl_argv(words), "{words:?}");
        }
        // A script — a readline program that asks its own questions — is not.
        for words in [
            &["node", "count.js"][..],
            &["node", "--", "count.js"],
            &["node", "/opt/node22/bin/ts-node", "app.ts"],
            &["node", "/tmp/tsx/dist/cli.mjs"],
            &[
                "node",
                "/app/node_modules/tsx/dist/cli.mjs",
                "watch",
                "src/x.ts",
            ],
        ] {
            assert!(!node_repl_argv(words), "{words:?}");
        }
        // Neither is an evaluation, nor an unreadable invocation…
        for words in [
            &["node", "-e", "require('readline')"][..],
            &["node", "-p", "1 + 1"],
            &["node", "-econsole.log(1)"],
            &["node", "--require"],
            &["node", "--mystery-option=value"],
            &["node", "/app/node_modules/tsx/dist/cli.mjs", "--eval=1"],
        ] {
            assert!(!node_repl_argv(words), "{words:?}");
        }
        // …nor any other program, nor a compiler under an unknown path.
        for words in [
            &["node", "--run=dev"][..],
            &["node", "/tmp/tsx"],
            &["node", "/tmp/ts-node"],
            &["node", "/tmp/ts-node/dist/bin.js"],
            &["python3"],
            &["bash", "-c", "node"],
            &[],
        ] {
            assert!(!node_repl_argv(words), "{words:?}");
        }
    }

    #[test]
    fn node_runtime_options_keep_the_repl_but_not_app_modes() {
        // V8's size options and the flags of the runtime itself leave a REPL a
        // REPL.
        for words in [
            &["node", "--max-old-space-size=4096"][..],
            &["node", "--max_semi_space_size=16"],
            &["node", "--initial-old-space-size=0", "--stack-size=984"],
            &["node", "--max-old-space-size=4096", "-i", "-e", "0"],
        ] {
            assert!(node_repl_argv(words), "{words:?}");
        }
        for words in [
            &["node", "--max_old_space_size=4096"][..],
            &["node", "--expose-gc", "--trace-gc", "--jitless"],
            &["node", "--no-expose-gc", "--no-trace-gc", "--no-jitless"],
            &[
                "node",
                "--max-old-space-size=4096",
                "--require",
                "my_module",
            ],
        ] {
            assert!(node_repl_argv(words), "{words:?}");
        }
        // A size option whose value is missing, malformed or in the next
        // argument is no invocation Node would run as a REPL.
        for words in [
            &["node", "--max-old-space-size"][..],
            &["node", "--max-old-space-size", "4096"],
            &["node", "--max-old-space-size="],
            &["node", "--max-old-space-size=not-a-number"],
            &["node", "--max-old-space-size=18446744073709551616"],
            &["node", "--stack-size=-1"],
        ] {
            assert!(!node_repl_argv(words), "{words:?}");
        }
        // Application modes — run, test, watch, check, snapshots — are no
        // REPL, whichever way the size travels.
        for words in [
            &["node", "--max-old-space-size=4096", "--run=dev"][..],
            &["node", "--max-old-space-size=4096", "--test"],
            &["node", "--max-old-space-size=4096", "--watch"],
            &["node", "--max-old-space-size=4096", "--check"],
            &["node", "--max-old-space-size=4096", "--build-snapshot"],
            &["node", "--max-old-space-size=4096", "--tree-snapshot"],
            &["node", "--max-old-space-size=4096", "--print=1"],
            &["node", "--max-old-space-size=4096", "-i", "app.js"],
        ] {
            assert!(!node_repl_argv(words), "{words:?}");
        }
        // A script operand, a following `--` script, or an unknown option
        // settles it too.
        for words in [
            &["node", "--max-old-space-size=4096", "app.js"][..],
            &["node", "--max-old-space-size", "4096", "--", "app.js"],
            &["node", "--max-old-space-size=4096", "--", "app.js"],
            &["node", "--max-old-space-size", "--run=dev"],
            &["node", "--unrecognized-runtime-option=4096"],
            &[
                "node",
                "--max-old-space-size=4096",
                "-e",
                "process.stdin.resume()",
            ],
        ] {
            assert!(!node_repl_argv(words), "{words:?}");
        }
        // Configuration files and a compiler taking a script are likewise out.
        for words in [
            &[
                "node",
                "--max-old-space-size=4096",
                "--experimental-config-file=config.json",
            ][..],
            &[
                "node",
                "--max-old-space-size=4096",
                "--experimental-sea-config=sea.json",
            ],
            &[
                "node",
                "--max-old-space-size",
                "4096",
                "/app/node_modules/ts-node/dist/bin.js",
                "app.ts",
            ],
            &["node", "--max_semi_space_size", "16"],
            &["node", "--stack-size", "984"],
        ] {
            assert!(!node_repl_argv(words), "{words:?}");
        }
    }

    #[test]
    fn a_stat_line_gives_the_process_group() {
        assert_eq!(
            stat_group("4242 (python3) S 4200 4242 4200 34816 4242 4194560"),
            Some(4242)
        );
        // A name may hold spaces and parentheses: the fields are counted from
        // after the last closing parenthesis.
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
        // `cargo tree` as a probe sees it: bash waits on cargo, two cargo
        // threads poll rustc's stdout and stderr, and rustc compiles in
        // silence. Alone, waiting on two pipes only says cargo waits elsewhere
        // — much like a network client — but the spawned that has used CPU since
        // the last probe is exactly what it waits on.
        let tree = |rustc_cpu| {
            vec![
                process(1, None, 5, &[Thread::Busy]),
                process(
                    2,
                    Some(1),
                    300,
                    &[Thread::Elsewhere, Thread::Elsewhere, Thread::Busy],
                ),
                process(3, Some(2), rustc_cpu, &[Thread::Busy, Thread::Busy]),
            ]
        };
        let earlier = Work::of(&tree(900));
        assert_eq!(verdict(&tree(920), &earlier, false), Probe::Idle);
        assert_eq!(
            verdict(&tree(900), &earlier, false),
            Probe::Elsewhere,
            "a spawned alive but idle proves nothing"
        );
        assert_eq!(
            verdict(&tree(920), &Work::default(), false),
            Probe::Elsewhere,
            "nothing to measure against yet"
        );
    }

    #[test]
    fn an_event_loop_over_a_working_grandchild_is_work() {
        // `npm run tree`: npm's event loop waits on sh's pipe, sh waits on
        // webpack, and webpack works.
        let tree = |webpack_cpu| {
            vec![
                process(1, None, 40, &[Thread::Elsewhere, Thread::Busy]),
                process(2, Some(1), 1, &[Thread::Busy]),
                process(3, Some(2), webpack_cpu, &[Thread::Busy]),
            ]
        };
        let earlier = Work::of(&tree(650));
        assert_eq!(verdict(&tree(700), &earlier, false), Probe::Idle);
        assert_eq!(verdict(&tree(650), &earlier, false), Probe::Elsewhere);
    }

    #[test]
    fn only_ancestors_of_the_worker_count_their_waits() {
        // An event loop beside a busy sibling, and a program working in one of
        // its own threads: neither waits on a spawned of its own that works.
        let siblings = |cpu| {
            vec![
                process(1, None, 5, &[Thread::Busy]),
                process(2, Some(1), 50, &[Thread::Elsewhere]),
                process(3, Some(1), cpu, &[Thread::Busy]),
            ]
        };
        let earlier = Work::of(&siblings(100));
        assert_eq!(verdict(&siblings(150), &earlier, false), Probe::Elsewhere);
        let alone = |cpu| vec![process(1, None, cpu, &[Thread::Elsewhere, Thread::Busy])];
        assert_eq!(
            verdict(&alone(150), &Work::of(&alone(100)), false),
            Probe::Elsewhere,
            "its own work is no spawned's"
        );
    }

    #[test]
    fn a_process_new_since_the_last_probe_is_work_begun() {
        // rustc hands object files to the linker, seen at the end of a tree:
        // rustc polls the linker's stdout and stderr, cc waits on ld, and the
        // freshly started ld has not used a single tick. A process absent from
        // the last probe started since — work has begun, whatever it has used.
        // Counting ticks alone would find nothing at work and hand back a
        // tree silent for ten seconds.
        let earlier = Work::of(&[
            process(1, None, 5, &[Thread::Busy]),
            process(2, Some(1), 300, &[Thread::Elsewhere, Thread::Elsewhere]),
            process(3, Some(2), 900, &[Thread::Busy]),
        ]);
        let linking = |ld_cpu| {
            vec![
                process(1, None, 5, &[Thread::Busy]),
                process(2, Some(1), 300, &[Thread::Elsewhere, Thread::Elsewhere]),
                process(3, Some(2), 900, &[Thread::Elsewhere]),
                process(4, Some(3), 0, &[Thread::Busy]),
                process(5, Some(4), ld_cpu, &[Thread::Busy]),
            ]
        };
        assert_eq!(verdict(&linking(30), &earlier, false), Probe::Idle);
        assert_eq!(
            verdict(&linking(0), &earlier, false),
            Probe::Idle,
            "earlier its first tick"
        );
        assert_eq!(
            verdict(&linking(0), &Work::of(&linking(0)), false),
            Probe::Elsewhere,
            "one seen earlier that has used nothing since proves nothing"
        );
        assert_eq!(
            verdict(&linking(30), &Work::default(), false),
            Probe::Elsewhere,
            "with no reading at all, nothing is new"
        );
        // A pid taken over by a new process is a new process: measure what it
        // uses, never compare against the old process's CPU.
        let mut reused = process(3, Some(2), 700, &[Thread::Busy]);
        reused.clock = Some(ProcessClock {
            start: 999,
            cpu: 700,
        });
        let now = [
            process(1, None, 5, &[Thread::Busy]),
            process(2, Some(1), 300, &[Thread::Elsewhere]),
            reused,
        ];
        assert_eq!(verdict(&now, &earlier, false), Probe::Idle);
    }

    #[test]
    fn a_reader_stays_a_reader_and_blind_stays_blind() {
        let tree = |first: Thread, cpu| {
            vec![
                process(1, None, 5, &[first]),
                process(2, Some(1), cpu, &[Thread::Busy]),
            ]
        };
        let earlier = Work::of(&tree(Thread::Reading, 50));
        assert_eq!(
            verdict(&tree(Thread::Reading, 60), &earlier, false),
            Probe::Reading,
            "a read on the terminal is a question, whatever its children do"
        );
        assert_eq!(
            verdict(&tree(Thread::Maybe, 60), &earlier, true),
            Probe::Unknown,
            "a process the probe could not see may be the one asking"
        );
    }

    #[test]
    fn a_terminal_wait_is_never_work() {
        // bash at its prompt with a job working in the background — and
        // Node's REPL holding on to a spawned it started, with the idle
        // scheduler threads every Node process has: the prompt is theirs, the
        // work is the spawned's.
        let bash = |job_cpu| {
            vec![
                process(1, None, 5, &[Thread::Terminal]),
                process(2, Some(1), job_cpu, &[Thread::Busy]),
            ]
        };
        let earlier = Work::of(&bash(100));
        assert_eq!(verdict(&bash(140), &earlier, false), Probe::Polling);
        let node = |child_cpu| {
            vec![
                process(1, None, 60, &[Thread::Terminal, Thread::Elsewhere]),
                process(2, Some(1), child_cpu, &[Thread::Busy]),
            ]
        };
        let earlier = Work::of(&node(100));
        assert_eq!(verdict(&node(140), &earlier, false), Probe::Polling);
    }

    #[test]
    fn a_relay_over_work_is_at_work() {
        // `operand` running a tree: it waits on the terminal and on the master
        // side of its own terminal; below it a shell waits on the tree, and
        // the tree works.
        let relayed = |cpu| {
            vec![
                process(1, None, 2, &[Thread::Relay]),
                process(2, Some(1), 1, &[Thread::Busy]),
                process(3, Some(2), cpu, &[Thread::Busy]),
            ]
        };
        let earlier = Work::of(&relayed(400));
        assert_eq!(verdict(&relayed(440), &earlier, false), Probe::Idle);
        assert_eq!(
            verdict(&relayed(400), &earlier, false),
            Probe::Polling,
            "a relay over nothing at work may be over a prompt"
        );
        // A prompt behind a relay is still a prompt: bash inside `operand` sits
        // at its prompt with a background job working.
        let prompt = |cpu| {
            vec![
                process(1, None, 2, &[Thread::Relay]),
                process(2, Some(1), 3, &[Thread::Terminal]),
                process(3, Some(2), cpu, &[Thread::Busy]),
            ]
        };
        let earlier = Work::of(&prompt(400));
        assert_eq!(verdict(&prompt(440), &earlier, false), Probe::Polling);
    }

    #[test]
    fn an_unreadable_wait_is_left_alone() {
        // The array cannot be read, so this wait may be on the terminal: a
        // working spawned changes nothing.
        let tree = |cpu| {
            vec![
                process(1, None, 5, &[Thread::Maybe]),
                process(2, Some(1), cpu, &[Thread::Busy]),
            ]
        };
        let earlier = Work::of(&tree(100));
        assert_eq!(verdict(&tree(140), &earlier, false), Probe::Polling);
    }

    #[test]
    fn a_blocked_call_names_its_number_and_six_args() {
        // `gh run watch` between two repaints: the Go runtime sits in
        // `epoll_pwait` on the instance at descriptor 3, waiting for a timer
        // 29 999 milliseconds away.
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
        assert_eq!(parse_syscall("0 0x0 0x1"), None, "a sentence cut short");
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
            (202, None), // a futex: not parked on a descriptor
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
            (7, None), // x86_64's poll number, a different call here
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
        // Before Linux 4.13 the sentence names no file.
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
            "a sentence that will not parse"
        );
        assert_eq!(epoll_targets("tfd:        4 data: 0\n"), None, "no events");
    }

    #[test]
    fn kernel_and_stat_device_numbers_agree() {
        // fdinfo prints the kernel's own encoding, minor in the low twenty
        // bits of the major; stat hands user space glibc's.
        let agree = |ino: u64, kernel: u64, stat: u64| {
            assert_eq!(
                FileId::from_kernel(ino, kernel),
                FileId::from_stat(ino, stat)
            );
        };
        agree(3, 0x1b, 27);
        agree(7, (253 << 20) | 1, 0xfd01);
        agree(7, 300, 0x10_002c);
        agree(7, 4096 << 20, 0x1000_0000_0000);
        assert_eq!(FileId::from_kernel(3, 0x1b), PTS);
        assert_ne!(FileId::from_kernel(3, 0x1b), FileId::from_stat(3, 28));
    }

    #[test]
    fn only_interest_in_input_counts() {
        for (events, reads, why) in [
            (0x19, true, "EPOLLIN, and the hangups the kernel adds"),
            (0x8000_201d, true, "Go's edge-triggered read and write"),
            (0x2, true, "EPOLLPRI"),
            (0x8000_001c, false, "watched for room to write alone"),
        ] {
            let watched = EpollTarget {
                fd: 0,
                events,
                file: None,
            };
            assert_eq!(watched.reads(), reads, "{why}");
        }
    }

    #[test]
    fn an_event_loop_on_its_own_wakeup_waits_elsewhere() {
        // `gh run watch` between two repaints: one thread parked in a futex,
        // one in `epoll_pwait` on the instance watching the Go runtime's
        // eventfd — neither on a terminal.
        let gh = on_a_terminal()
            .watches(
                3,
                &["tfd:        4 events:       19 data:           986650  pos:0 ino:80e sdev:10"],
            )
            .at(4, "anon_inode:[eventfd]", ANON);
        assert_eq!(judge(&epoll_line(3), &gh), Thread::Elsewhere);
        assert_eq!(
            judge("202 0x9667f8 0x80 0x0 0x0 0x0 0x0 0x7ffd 0x46f4a3", &gh),
            Thread::Busy,
            "a futex: parked"
        );
    }

    #[test]
    fn an_event_loop_between_network_calls_waits_elsewhere() {
        // asyncio asleep: its instance watches a socket, and the file named on
        // the sentence says it is no terminal.
        let asyncio = on_a_terminal().watches(
            3,
            &["tfd:        4 events:       19 data:     7fd800000004  pos:0 ino:303c sdev:9"],
        );
        assert_eq!(
            judge(
                "232 0x3 0x7fd8aa92c7e0 0x2 0xffffffff 0x0 0x0 0x7ffd 0x7f",
                &asyncio
            ),
            Thread::Elsewhere
        );
    }

    #[test]
    fn an_epoll_on_the_terminal_may_wait_on_it() {
        // `epoll.register(0)` as seen — and tcell's pattern: Go opens
        // `/dev/tty`, named by that file.
        let stdin = on_a_terminal().watches(
            3,
            &["tfd:        0 events:       19 data:     7f0000000000  pos:0 ino:3 sdev:1b"],
        );
        assert_eq!(judge(&epoll_line(3), &stdin), Thread::Terminal);
        let tty = on_a_terminal()
            .watches(
                3,
                &[
                    "tfd:        4 events:       19 data:           986650  pos:0 ino:80e sdev:10",
                    "tfd:        7 events: 8000201d data:           986650  pos:0 ino:9 sdev:6",
                ],
            )
            .at(4, "anon_inode:[eventfd]", ANON)
            .at(7, "/dev/tty", DEV_TTY);
        assert_eq!(judge(&epoll_line(3), &tty), Thread::Terminal);
    }

    #[test]
    fn a_reused_number_still_names_the_old_terminal() {
        // A spawned of a process sharing the parent's instance closed descriptor
        // 0 and opened /dev/null there: the number on the sentence misleads, the
        // file on it does not.
        let spawned = Table::default()
            .at(
                0,
                "/dev/null",
                FileId {
                    ino: 5,
                    dev: (0, 6),
                },
            )
            .watches(
                3,
                &["tfd:        0 events:       19 data:               0  pos:0 ino:3 sdev:1b"],
            );
        assert_eq!(judge(&epoll_line(3), &spawned), Thread::Terminal);
    }

    #[test]
    fn a_terminal_watched_for_writing_is_not_read() {
        let writer = on_a_terminal().watches(
            3,
            &["tfd:        1 events: 8000001c data:               1  pos:0 ino:3 sdev:1b"],
        );
        assert_eq!(judge(&epoll_line(3), &writer), Thread::Elsewhere);
    }

    #[test]
    fn an_epoll_inside_an_epoll_is_looked_into() {
        let nested = |inner: &str| {
            on_a_terminal()
                .watches(
                    3,
                    &["tfd:        5 events:       19 data:               5  pos:0 ino:80e sdev:10"],
                )
                .watches(5, &[inner])
        };
        let terminal =
            nested("tfd:        0 events:       19 data:               0  pos:0 ino:3 sdev:1b");
        assert_eq!(judge(&epoll_line(3), &terminal), Thread::Terminal);
        let socket =
            nested("tfd:        6 events:       19 data:               6  pos:0 ino:303c sdev:9");
        assert_eq!(judge(&epoll_line(3), &socket), Thread::Elsewhere);
        // Nested deeper than the probe follows: left uncertain.
        let mut deep = on_a_terminal();
        let last = 10 + EPOLL_MAX_DEPTH as u64 + 1;
        for fd in 10..last {
            let sentence = format!(
                "tfd: {:8} events:       19 data:               0  pos:0 ino:80e sdev:10",
                fd + 1
            );
            deep = deep.watches(fd, &[&sentence]);
        }
        deep = deep.watches(
            last,
            &["tfd:        6 events:       19 data:               6  pos:0 ino:303c sdev:9"],
        );
        assert_eq!(judge(&epoll_line(10), &deep), Thread::Maybe);
    }

    #[test]
    fn every_file_of_a_long_list_is_weighed() {
        // A server holding thousands of connections: each sentence names its file,
        // so all of them are weighed without asking about any descriptor. A
        // list too long to get through stays uncertain, and a prompt-shaped
        // sentence on top of it reads as waiting for keys.
        let sockets: Vec<String> = (10..6010u64)
            .map(|fd| {
                format!(
                    "tfd: {fd:8} events: 8000201d data: {fd:16x}  pos:0 ino:{:x} sdev:9",
                    0x10_0000 + fd
                )
            })
            .collect();
        let mut lines: Vec<&str> = sockets.iter().map(String::as_str).collect();
        let server = on_a_terminal().watches(3, &lines);
        assert_eq!(judge(&epoll_line(3), &server), Thread::Elsewhere);
        lines.push("tfd:        0 events:       19 data:               0  pos:0 ino:3 sdev:1b");
        let terminal_last = on_a_terminal().watches(3, &lines);
        assert_eq!(
            judge(&epoll_line(3), &terminal_last),
            Thread::Terminal,
            "the terminal, last of them all"
        );
    }

    #[test]
    fn what_cannot_be_seen_stays_open() {
        let eventfd =
            "tfd:        4 events:       19 data:           986650  pos:0 ino:80e sdev:10";
        let mut unreadable =
            on_a_terminal()
                .watches(3, &[eventfd])
                .at(4, "anon_inode:[eventfd]", ANON);
        unreadable.infos.clear();
        assert_eq!(
            judge(&epoll_line(3), &unreadable),
            Thread::Maybe,
            "no list to read"
        );
        let not_epoll = on_a_terminal().at(3, "socket:[9]", SOCKET);
        assert_eq!(
            judge(&epoll_line(3), &not_epoll),
            Thread::Maybe,
            "no epoll instance there: a number misread, or closed since"
        );
        let reused = on_a_terminal()
            .watches(3, &[eventfd])
            .at(4, "socket:[9]", SOCKET);
        assert_eq!(
            judge(&epoll_line(3), &reused),
            Thread::Maybe,
            "an anonymous file whose number now names another: an epoll instance, perhaps"
        );
        let closed = on_a_terminal().watches(3, &[eventfd]);
        assert_eq!(judge(&epoll_line(3), &closed), Thread::Maybe);
        let garbled = on_a_terminal().watches(3, &["tfd: four events: 19"]);
        assert_eq!(judge(&epoll_line(3), &garbled), Thread::Maybe);
    }

    #[test]
    fn an_old_kernels_list_is_read_off_descriptors() {
        // Before Linux 4.13 the sentence names no file: ask its descriptor.
        let old = |fd: u64| {
            on_a_terminal()
                .watches(
                    3,
                    &[&format!(
                        "tfd: {fd:8} events:       19 data:               0"
                    )],
                )
                .at(4, "socket:[9]", SOCKET)
        };
        assert_eq!(
            judge(&epoll_line(3), &old(0)),
            Thread::Terminal,
            "the terminal"
        );
        assert_eq!(
            judge(&epoll_line(3), &old(4)),
            Thread::Elsewhere,
            "a socket"
        );
        assert_eq!(
            judge(&epoll_line(3), &old(8)),
            Thread::Maybe,
            "a descriptor gone"
        );
    }

    #[test]
    fn a_poll_over_nothing_is_a_sleep() {
        // perl's `select(undef, undef, undef, 30)`: a `pselect6` with no
        // descriptors waits on nothing.
        let table = on_a_terminal();
        assert_eq!(
            judge("270 0x0 0x0 0x0 0x0 0x7ffd 0x0 0x7ffd 0x7f", &table),
            Thread::Busy
        );
        assert_eq!(
            judge("7 0x0 0x0 0x7530 0x0 0x0 0x0 0x7ffd 0x7f", &table),
            Thread::Busy,
            "poll"
        );
        assert_eq!(
            judge("270 0x1 0x7ffd15110d40 0x0 0x0 0x0 0x0 0x7ffd 0x7f", &table),
            Thread::Maybe,
            "select on stdin, seen live"
        );
        assert_eq!(
            judge("271 0x7ffd 0x2 0x0 0x0 0x8 0x0 0x7ffd 0x7f", &table),
            Thread::Maybe,
            "ppoll over two, whose array could not be read"
        );
    }

    #[test]
    fn poll_inputs_are_the_ones_watched_for_input() {
        // Python's `subprocess.run(capture_output=True)`: `POLLIN` on the
        // spawned's stdout and stderr — beside entries poll never reads: those
        // waiting for writability alone, and the negative descriptors the
        // kernel skips.
        let array = poll_array(&[(3, 0x1), (5, 0x1), (1, 0x4), (-1, 0x1), (7, 0x2), (8, 0x40)]);
        assert_eq!(poll_inputs(&array), vec![3, 5, 7, 8]);
        assert_eq!(poll_inputs(&[]), Vec::<u64>::new());
        assert_eq!(poll_inputs(&array[..12]), vec![3], "a torn entry is none");
    }

    #[test]
    fn select_inputs_are_the_marked_ones() {
        // make waiting for a jobserver token: a `pselect6` over four
        // descriptors, the read set marking descriptor 3.
        assert_eq!(select_inputs(&select_set(&[3], 1), 4), vec![3]);
        let set = select_set(&[0, 5, 64, 70], 2);
        assert_eq!(select_inputs(&set, 71), vec![0, 5, 64, 70]);
        assert_eq!(
            select_inputs(&set, 70),
            vec![0, 5, 64],
            "only those below the count"
        );
    }

    #[test]
    fn a_poll_on_the_terminal_may_be_a_prompt() {
        // Python 3.13's REPL at its prompt polls the terminal on descriptor 3;
        // cargo polls rustc's stdout and stderr.
        let repl = on_a_terminal()
            .at(3, "/dev/pts/0", PTS)
            .bytes_at(0x7ffd_0000, poll_array(&[(3, 0x1)]));
        assert_eq!(judge(&poll_line(0x7ffd_0000, 1), &repl), Thread::Terminal);
        let cargo = on_a_terminal()
            .at(11, "pipe:[77]", PIPE)
            .at(13, "pipe:[78]", PIPE_2)
            .bytes_at(0x7f00_0000, poll_array(&[(11, 0x1), (13, 0x1)]));
        assert_eq!(judge(&poll_line(0x7f00_0000, 2), &cargo), Thread::Elsewhere);
        let writer = on_a_terminal().bytes_at(0x7f00_1000, poll_array(&[(1, 0x4)]));
        assert_eq!(
            judge(&poll_line(0x7f00_1000, 1), &writer),
            Thread::Elsewhere,
            "the terminal, watched for room to write alone"
        );
    }

    #[test]
    fn a_select_on_the_terminal_may_be_a_prompt() {
        // bash's readline at its prompt: a `pselect6` over one descriptor, the
        // read set marking descriptor 0 — and make on its jobserver pipe.
        let bash = on_a_terminal().bytes_at(0x7ffd_1000, select_set(&[0], 1));
        assert_eq!(judge(&select_line(1, 0x7ffd_1000), &bash), Thread::Terminal);
        let make = on_a_terminal()
            .at(3, "pipe:[77]", PIPE)
            .bytes_at(0x7ffd_2000, select_set(&[3], 1));
        assert_eq!(
            judge(&select_line(4, 0x7ffd_2000), &make),
            Thread::Elsewhere
        );
        assert_eq!(
            judge(&select_line(4, 0), &make),
            Thread::Elsewhere,
            "no read set: waiting to read nothing"
        );
    }

    #[test]
    fn a_terminal_and_a_master_is_a_relay() {
        // `operand`: one poll watching its signalfd, the master side of the
        // terminal it runs the cmdline in, and the session's terminal.
        let operand = on_a_terminal()
            .at(3, "/dev/ptmx", PTMX)
            .at(5, "anon_inode:[signalfd]", ANON)
            .bytes_at(0x7ffd_3000, poll_array(&[(5, 0x1), (3, 0x1), (0, 0x1)]));
        assert_eq!(judge(&poll_line(0x7ffd_3000, 3), &operand), Thread::Relay);
        // sudo's own terminal: a socket, a master side, and the session
        // terminal as /dev/tty.
        let sudo = Table::default()
            .at(7, "/dev/tty", DEV_TTY)
            .at(8, "/dev/ptmx", PTMX)
            .at(10, "socket:[9]", SOCKET)
            .bytes_at(0x7ffd_4000, poll_array(&[(10, 0x1), (8, 0x1), (7, 0x1)]));
        assert_eq!(judge(&poll_line(0x7ffd_4000, 3), &sudo), Thread::Relay);
        // A master side alone waits on the program behind it, like a pipe.
        let unbuffer = Table::default()
            .at(3, "/dev/ptmx", PTMX)
            .bytes_at(0x7ffd_5000, poll_array(&[(3, 0x1)]));
        assert_eq!(
            judge(&poll_line(0x7ffd_5000, 1), &unbuffer),
            Thread::Elsewhere
        );
        // A relay in an event loop: its instance watches the terminal and a
        // master side, named by their files.
        let relay = on_a_terminal().watches(
            3,
            &[
                "tfd:        0 events:       19 data:               0  pos:0 ino:3 sdev:1b",
                "tfd:        6 events:       19 data:               6  pos:0 ino:57 sdev:6",
            ],
        );
        assert_eq!(judge(&epoll_line(3), &relay), Thread::Relay);
    }

    #[test]
    fn another_terminal_may_be_a_prompt_behind_a_relay() {
        // bash's prompt inside `operand`: readline selecting on the terminal
        // `operand` gave it.
        let inner = Table::default()
            .at(0, "/dev/pts/1", OTHER_PTS)
            .bytes_at(0x7ffd_6000, select_set(&[0], 1));
        assert_eq!(
            judge(&select_line(1, 0x7ffd_6000), &inner),
            Thread::Terminal
        );
        assert_eq!(
            judge("0 0x0 0x7ffd 0x1 0x0 0x0 0x0 0x7ffd 0x7f2d", &inner),
            Thread::Terminal,
            "a read on it"
        );
        // Node's REPL behind a relay: an epoll naming that terminal's file.
        let node = Table::default().watches(
            3,
            &["tfd:        0 events:       19 data:               0  pos:0 ino:4 sdev:1b"],
        );
        assert_eq!(judge(&epoll_line(3), &node), Thread::Terminal);
    }

    #[test]
    fn an_unreadable_poll_stays_open() {
        let unread = on_a_terminal();
        assert_eq!(
            judge(&poll_line(0x7ffd_7000, 1), &unread),
            Thread::Maybe,
            "no memory to read"
        );
        let gone = on_a_terminal().bytes_at(0x7ffd_7000, poll_array(&[(9, 0x1)]));
        assert_eq!(
            judge(&poll_line(0x7ffd_7000, 1), &gone),
            Thread::Maybe,
            "a descriptor gone since"
        );
        let torn = on_a_terminal().bytes_at(0x7ffd_7000, poll_array(&[(0, 0x1)])[..4].to_vec());
        assert_eq!(
            judge(&poll_line(0x7ffd_7000, 1), &torn),
            Thread::Maybe,
            "less memory than the array"
        );
        let many = WAIT_LIST_MAX + 1;
        let long = on_a_terminal().bytes_at(0x7ffd_8000, poll_array(&vec![(1, 0x4); many]));
        assert_eq!(
            judge(&poll_line(0x7ffd_8000, many as u64), &long),
            Thread::Maybe,
            "more descriptors than the probe looks up"
        );
    }

    #[test]
    fn splice_waits_for_input_only_on_its_read_side() {
        // Modern cat splices stdin into an internal pipe, then copies it out.
        // The very same system call can also be stuck on a full output pipe.
        let splice = |number, keys| {
            let output = if keys == 0 { 4 } else { 0 };
            format!("{number} {keys:#x} 0x0 {output:#x} 0x0 0x80000 0x0 0x7ffd 0x7f2d")
        };
        for (arch, number) in [(Arch::X86_64, 275), (Arch::Aarch64, 76)] {
            for (channel, expected) in [
                (Some("wait_woken"), Thread::Reading),
                (Some("n_tty_read"), Thread::Reading),
                (Some("pipe_wait_writable"), Thread::Busy),
                (Some("0"), Thread::Maybe),
                (None, Thread::Maybe),
            ] {
                let mut table = on_a_terminal().at(4, "pipe:[77]", PIPE);
                table.wait_channel = channel.map(str::to_string);
                assert_eq!(
                    classify(arch, &splice(number, 0), &table, &this_session_terminal()),
                    expected,
                    "{arch:?}, {channel:?}"
                );
                assert_eq!(
                    classify(arch, &splice(number, 4), &table, &this_session_terminal()),
                    Thread::Busy,
                    "a splice from a pipe is not terminal keys"
                );
            }
        }
    }

    #[test]
    fn a_read_is_reading_only_on_the_terminal() {
        let table = on_a_terminal().at(
            5,
            "pipe:[77]",
            FileId {
                ino: 77,
                dev: (0, 13),
            },
        );
        let read = |fd: u64| format!("0 {fd:#x} 0x7ffd 0x1 0x0 0x0 0x0 0x7ffd 0x7f2d");
        assert_eq!(judge(&read(0), &table), Thread::Reading);
        assert_eq!(judge(&read(5), &table), Thread::Busy, "a pipe");
        assert_eq!(judge(&read(9), &table), Thread::Busy, "a descriptor gone");
        assert_eq!(judge("running", &table), Thread::Busy);
        assert_eq!(
            classify(
                Arch::Aarch64,
                "63 0x0 0x7ffd 0x1 0x0 0x0 0x0 0x7ffd 0x7f2d",
                &table,
                &this_session_terminal()
            ),
            Thread::Reading,
            "aarch64's read"
        );
    }

    #[test]
    fn one_reader_anywhere_wins() {
        let tree = [
            Thread::Busy,
            Thread::Maybe,
            Thread::Elsewhere,
            Thread::Reading,
        ];
        assert_eq!(combine(&tree, true), Probe::Reading);
    }

    #[test]
    fn a_tree_on_other_things_waits_elsewhere() {
        let cases: [(&[Thread], bool, Probe); 3] = [
            (&[Thread::Busy, Thread::Elsewhere], false, Probe::Elsewhere),
            (&[Thread::Elsewhere, Thread::Maybe], false, Probe::Polling),
            (&[Thread::Elsewhere], true, Probe::Unknown),
        ];
        for (tree, blind, expected) in cases {
            assert_eq!(combine(tree, blind), expected, "{tree:?}");
        }
        assert_eq!(
            combine(&[Thread::Elsewhere, Thread::Maybe], false),
            Probe::Polling,
            "one wait may still be on the terminal"
        );
    }

    #[test]
    fn only_a_whole_busy_tree_is_idle() {
        let cases: [(&[Thread], bool, Probe); 6] = [
            (&[Thread::Busy, Thread::Busy], false, Probe::Idle),
            (&[Thread::Busy, Thread::Maybe], false, Probe::Polling),
            (&[Thread::Busy, Thread::Terminal], false, Probe::Polling),
            (&[Thread::Busy, Thread::Relay], false, Probe::Polling),
            (&[Thread::Busy], true, Probe::Unknown),
            (&[], false, Probe::Unknown),
        ];
        for (tree, blind, expected) in cases {
            assert_eq!(combine(tree, blind), expected, "{tree:?}, blind {blind}");
        }
        assert_eq!(
            combine(&[Thread::Busy, Thread::Maybe], false),
            Probe::Polling,
            "a wait the probe could not see into may be on the terminal"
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
    }

    #[test]
    fn the_controlling_terminal_is_the_session_terminal() {
        let pts = std::path::Path::new("/dev/pts/7");
        for (path, same) in [
            ("/dev/pts/7", true),
            ("/dev/tty", true),
            ("/dev/pts/8", false),
            ("pipe:[123]", false),
        ] {
            let path = std::path::Path::new(path);
            assert_eq!(is_session_terminal(path, pts), same, "{path:?}");
        }
    }

    /// Runs `cmdline` in a terminal of its own until it reports `expected` or five
    /// seconds pass; returns the last verdict.
    #[cfg(target_os = "linux")]
    fn probe_until(cmdline: &str, expected: Probe) -> Probe {
        use crate::pty::spawn::{spawn, terminal_path};
        let mut session = spawn(crate::subprocess::test_detach_helper(), cmdline).expect("spawns");
        let path = terminal_path(&session.master).expect("the terminal has a path");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut last = Probe::Unknown;
        while std::time::Instant::now() < deadline {
            last = probe(session.child.id(), &path, &mut Work::default());
            if last == expected {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        crate::subprocess::kill_process_group(&mut session.child);
        last
    }

    /// Is `program` on `PATH`? Live tests that need an interpreter skip
    /// without it.
    #[cfg(target_os = "linux")]
    fn on_path(program: &str) -> bool {
        std::env::var_os("PATH")
            .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(program).is_file()))
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_live_event_loop_and_one_on_the_terminal() {
        // Real interpreters, where installed: what the kernel prints for them
        // is exactly what this parsing rests on.
        for (program, cmdline, expected) in [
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
                eprintln!("skipped, no {program}: {cmdline}");
                continue;
            }
            assert_eq!(probe_until(cmdline, expected), expected, "{cmdline}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_live_millisecond_loop_never_polls() {
        // A busy event loop — a download landing, timers firing — leaves its
        // wait and comes back hundreds of times a second, each time with a
        // fresh timeout. Wherever the probe catches it, it is at work or
        // waiting on its own things, never on the terminal: a possible prompt
        // here (`Probe::Polling`) would read a quiet but still-open download
        // as waiting for keys.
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

    /// Five verdicts on `cmdline`: it runs in a terminal of its own, `keys` is
    /// typed in, the program gets a second and a half to start and settle, and
    /// then it is probed every 300 ms, each process's CPU carried between
    /// probes the way the monitor does.
    #[cfg(target_os = "linux")]
    fn settled_verdicts(cmdline: &str, keys: &str) -> Vec<Probe> {
        use crate::pty::spawn::{spawn, terminal_path};
        use std::io::Write;
        use std::time::{Duration, Instant};
        let mut session = spawn(crate::subprocess::test_detach_helper(), cmdline).expect("spawns");
        let path = terminal_path(&session.master).expect("the terminal has a path");
        let pid = session.child.id();
        (&session.master).write_all(keys.as_bytes()).expect("types");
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

    /// A Python one-liner computing for ten seconds — bounded, because a job in
    /// its own process group outlives the kill of the session's group.
    #[cfg(target_os = "linux")]
    const COMPUTES: &str = "import time\nt = time.time()\nwhile time.time() - t < 10: pass";

    #[cfg(target_os = "linux")]
    #[test]
    fn a_live_prompt_over_a_working_child_is_still_a_prompt() {
        // A scaled-down REPL: a program starts a spawned that computes, then
        // waits in `select` on the terminal for what is typed next. The
        // spawned's work is no prompt's.
        if !on_path("python3") {
            eprintln!("skipped, no python3");
            return;
        }
        let cmdline = format!(
            "python3 -c 'import select, subprocess, sys\n\
             subprocess.Popen([sys.executable, \"-c\", \"{}\"])\n\
             select.select([sys.stdin], [], [])'",
            COMPUTES.replace('\n', "\\n")
        );
        assert_eq!(settled_verdicts(&cmdline, ""), [Probe::Polling; 5]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_live_shell_prompt_over_a_job_is_still_a_prompt() {
        // bash's readline back at its prompt with a background job computing.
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
        // `operand` runs a cmdline in a terminal of its own: over a computing
        // program that is work; over a shell reading that terminal beside a
        // computing job, the prompt behind it still stands.
        if !on_path("operand") || !on_path("python3") || !on_path("timeout") {
            eprintln!("skipped, no operand, python3 or timeout");
            return;
        }
        assert_eq!(
            settled_verdicts(
                r#"operand -qfc "timeout 10 python3 -c 'while True: pass'" /dev/null"#,
                ""
            ),
            [Probe::Idle; 5]
        );
        assert_eq!(
            settled_verdicts(
                r#"operand -qfc "bash --norc --noprofile -c 'timeout 10 python3 -c \"while True: pass\" & read x'" /dev/null"#,
                ""
            ),
            [Probe::Polling; 5]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_live_parent_waiting_on_a_working_child() {
        // A scaled-down cargo: the parent polls the spawned's stdout and stderr —
        // the way cargo reads rustc — while the spawned computes; the same
        // parent over a merely sleeping spawned.
        if !on_path("python3") {
            eprintln!("skipped, no python3");
            return;
        }
        let verdicts = |spawned: &str| {
            settled_verdicts(
                &format!(
                    "python3 -c 'import subprocess; subprocess.run([\"python3\", \"-c\", \
                     \"{spawned}\"], capture_output=True)'"
                ),
                "",
            )
        };
        assert_eq!(verdicts("while True: pass"), [Probe::Idle; 5]);
        assert_eq!(
            verdicts("import time; time.sleep(30)"),
            [Probe::Elsewhere; 5],
            "a spawned alive but asleep proves nothing: the parent's poll, read \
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
            "a prompt-shaped sentence over a sleeping cmdline"
        );
        assert_eq!(
            probe_until("sh -c 'sleep 0.2; read x'; true", Probe::Reading),
            Probe::Reading,
            "a reader two processes down the tree"
        );
    }
}
