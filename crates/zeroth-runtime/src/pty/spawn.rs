//! 在一个**自己的伪终端**里启动命令（`docs/tools/interactive-shell.md`）——
//! 交互式会话的边界部分：分配终端，把它的从端交给命令作为
//! stdin/stdout/stderr **以及**控制终端，再把主端交给调用方，用来读程序的
//! 输出、写它的输入。
//!
//! 本 crate 禁止 `unsafe`，所以终端来自 `rustix` 的安全封装
//! （`openpt`/`grantpt`/`unlockpt`，然后 Linux 的 `TIOCGPTPEER` 或可移植的
//! `ptsname` 路径），控制终端则来自脱钩所用的同一条层级链的 TTY 形态
//! （[`crate::subprocess::tty_tiers`]）：先 `setsid -c`，再辅助程序 re-exec——
//! 绝不是一个附着的 shell，它的 `/dev/tty` 会指向用户自己的终端。
//!
//! 两层都保持每次 kill 依赖的不变量：返回的子进程是会话首进程、进程组首进程，
//! 并且——通过在原地 `exec`——就是命令自己的 shell，因此 `child.id()` 就是
//! 组号。
//!
//! 这一切都用真实进程验证（下面的测试、`llm::exec` 的用法）：尺寸正确的真
//! 终端、可用的 `/dev/tty`、穿过各层拿到的退出状态。

use std::path::Path;
#[cfg(unix)]
use std::process::{Child, Command, Stdio};

use crate::pty::screen::{COLUMNS, ROWS};

/// 会话环境对它的终端（它实际拥有的那一个）的说明，以及被改成普通打印的分页
/// 器，好让 `git log`、`man` 或 `systemctl status` 直接打印，而不是停在没人要
/// 的分页器里。把程序**当作**分页器运行（`less file`）不受影响。
pub const TERMINAL_ENV: [(&str, &str); 5] = [
    ("TERM", "xterm-256color"),
    ("PAGER", "cat"),
    ("GIT_PAGER", "cat"),
    ("MANPAGER", "cat"),
    ("SYSTEMD_PAGER", "cat"),
];

/// 描述**另一个**终端——TUI 自己所在的那个——的变量：它们会把程序引向会话
/// 模拟器没有的特性（tmux 透传、kitty 的协议），用过期尺寸覆盖会话尺寸，或者
/// 把程序指向 TUI 自己的窗格：嵌套 agent 的 herdr 集成若在 `HERDR_PANE_ID`
/// 下上报，就会把自己变成 zeroth 所报告窗格的主人，`herdr … --current` 则会
/// 往 TUI 里打字（`docs/architecture/herdr.md`；`HERDR_ENV` 和 herdr 的 socket
/// 保留，herdr 的 CLI 与 agent skill 仍然可用——管道路径也会去掉窗格 id，见
/// `subprocess::command_in`）。
pub const FOREIGN_TERMINAL_VARS: [&str; 15] = [
    "TMUX",
    "TMUX_PANE",
    "HERDR_PANE_ID",
    "STY",
    "TERM_PROGRAM",
    "TERM_PROGRAM_VERSION",
    "KITTY_WINDOW_ID",
    "KITTY_PID",
    "KITTY_LISTEN_ON",
    "WEZTERM_PANE",
    "ITERM_SESSION_ID",
    "WT_SESSION",
    "VTE_VERSION",
    "COLUMNS",
    "LINES",
];

/// 环境里没有任何 UTF-8 locale 时，给会话程序设置的语言环境
/// （[`utf8_locale`]）。
#[cfg(target_os = "macos")]
pub const UTF8_LOCALE: &str = "en_US.UTF-8";
/// 同上。
#[cfg(not(target_os = "macos"))]
pub const UTF8_LOCALE: &str = "C.UTF-8";

/// 会话该设置哪个 locale 变量、设成什么，好让它的程序知道终端会说 UTF-8——
/// 环境（通过 `var` 读）已经说了就是 `None`。
///
/// 会话的终端是模拟器，无论 TUI 的终端如何，它都说 UTF-8——和 `TERM` 的规则
/// 一样。没有 UTF-8 locale 时 `btop` 拒绝启动（“No UTF-8 locale detected!”），
/// ncurses 会用线条绘制字符集画框；不设 `LANG` 的容器或 CI 任务是常见情形。
/// 生效的取值依次是 `LC_ALL`、`LC_CTYPE`、`LANG`：什么都没设时给 `LANG`；`LANG`
/// 指向别的 locale 时只给 `LC_CTYPE`——只管编码，保留它的消息和排序；只有
/// `LC_ALL` 自己在说别的时才动它，因为它压过其余所有变量。
pub fn utf8_locale(var: impl Fn(&str) -> Option<String>) -> Option<(&'static str, &'static str)> {
    let present = |name: &str| var(name).filter(|value| !value.is_empty());
    let current = present("LC_ALL")
        .or_else(|| present("LC_CTYPE"))
        .or_else(|| present("LANG"));
    if current.as_deref().is_some_and(names_utf8) {
        return None;
    }
    let target = match (
        present("LC_ALL").is_some(),
        present("LC_CTYPE").is_some(),
        present("LANG").is_some(),
    ) {
        (true, _, _) => "LC_ALL",
        (false, true, _) | (false, false, true) => "LC_CTYPE",
        (false, false, false) => "LANG",
    };
    Some((target, UTF8_LOCALE))
}

/// locale 名字里写着 UTF-8 吗（`en_US.UTF-8`、`C.utf8`）？
fn names_utf8(locale: &str) -> bool {
    let lower = locale.to_ascii_lowercase();
    lower.contains("utf-8") || lower.contains("utf8")
}

/// 把会话环境应用到 `command`：设上 [`TERMINAL_ENV`]，删掉
/// [`FOREIGN_TERMINAL_VARS`]，环境里没有 UTF-8 locale 时补一个
/// （[`utf8_locale`]）。
#[cfg(unix)]
pub fn apply_terminal_env(command: &mut Command) {
    for name in FOREIGN_TERMINAL_VARS {
        command.env_remove(name);
    }
    for (name, value) in TERMINAL_ENV {
        command.env(name, value);
    }
    if let Some((name, value)) = utf8_locale(|name| std::env::var(name).ok()) {
        command.env(name, value);
    }
    command
        .env_remove("ZEROTH_SCRATCHPAD")
        .env_remove("ZEROTH_SCRATCHPAD_DIR");
}

/// 一个跑在自己伪终端里的命令。
#[cfg(unix)]
#[derive(Debug)]
pub struct PtyProcess {
    /// 会话首进程——`id()` 同时也是它进程组和会话的 id。
    pub child: Child,
    /// 终端的主端：程序的输出从这里读，输入往这里写。最后一个持有终端的进程
    /// 放手后，读会以 `EIO` 结束——流的尽头。
    pub master: std::fs::File,
}

/// 在新的伪终端（[`ROWS`] × [`COLUMNS`]）里、以会话首进程的身份启动
/// `command`，该会话的控制终端就是这个伪终端；命令跑在模型的 shell 下
/// （[`crate::subprocess::tool_shell`]——`bash -c`，否则 `sh -c`）。
///
/// # 错误
/// 终端分配失败、spawn 失败，或者——`NotFound`——这里没有任何一层能启动一个带
/// 控制终端的会话（既没有 `setsid` 可执行文件，也没有辅助程序）。
#[cfg(unix)]
pub fn spawn(detach_helper: Option<&Path>, command: &str) -> std::io::Result<PtyProcess> {
    spawn_in(&crate::subprocess::tty_tiers(detach_helper), command)
}

/// [`spawn`]，但会话在 `dir` 里启动——`/cd` 的形态
/// （`docs/state/change-directory.md`）。
///
/// # 错误
/// 同 [`spawn`]。
#[cfg(unix)]
pub fn spawn_dir(
    detach_helper: Option<&Path>,
    command: &str,
    dir: Option<&Path>,
) -> std::io::Result<PtyProcess> {
    spawn_in_dir(&crate::subprocess::tty_tiers(detach_helper), command, dir)
}

/// [`spawn`]，但层级链由调用方显式给出——集成测试用这个缝单独驱动辅助程序
/// 那一层，就像一台没有 `setsid` 可执行文件的机器（macOS）那样。
///
/// # 错误
/// 同 [`spawn`]。
#[cfg(unix)]
pub fn spawn_in(
    tiers: &[crate::subprocess::DetachTier<'_>],
    command: &str,
) -> std::io::Result<PtyProcess> {
    spawn_in_dir(tiers, command, None)
}

/// [`spawn_in`]，但命令在 `dir` 里启动——交互式 shell 的 `/cd` 形态
/// （`docs/state/change-directory.md`）：移动之后打开的会话，就从会话现在工作
/// 的地方开始，和一次 `bash` 调用完全一样。
///
/// # 错误
/// 同 [`spawn_in`]。
#[cfg(unix)]
pub fn spawn_in_dir(
    tiers: &[crate::subprocess::DetachTier<'_>],
    command: &str,
    dir: Option<&Path>,
) -> std::io::Result<PtyProcess> {
    let (master, slave) = open_terminal()?;
    let shell = crate::subprocess::tool_shell();
    for tier in tiers {
        let Some(mut cmd) = crate::subprocess::tty_command_for(tier, shell, command) else {
            continue;
        };
        if let Some(dir) = dir {
            cmd.current_dir(dir);
        }
        wire_stdio(&mut cmd, &slave)?;
        apply_terminal_env(&mut cmd);
        match cmd.spawn() {
            Ok(child) => {
                // 我们这边的从端副本现在就走——`Command` 里的三份也跟着走——
                // 于是只剩子进程持有它们，会话一放手，主端立刻读到流结束。
                drop(cmd);
                drop(slave);
                return Ok(PtyProcess {
                    child,
                    master: std::fs::File::from(master),
                });
            }
            // 这一层不存在（没有 `setsid` 可执行文件；辅助程序路径已失效）——
            // 换下一层。
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::NotFound,
        "no way to give the command a terminal of its own here \
         (neither `setsid` nor the zeroth helper is available)",
    ))
}

/// 把终端从端接到命令的三个标准流上。
#[cfg(unix)]
fn wire_stdio(cmd: &mut Command, slave: &std::os::fd::OwnedFd) -> std::io::Result<()> {
    cmd.stdin(Stdio::from(slave.try_clone()?))
        .stdout(Stdio::from(slave.try_clone()?))
        .stderr(Stdio::from(slave.try_clone()?));
    Ok(())
}

/// 终端另一端程序是怎样读它的——会话报告所依赖的 termios 标志。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineMode {
    /// 规范模式（`ICANON`）：输入按整行送达，敲的文本只有 Enter 提交时才到
    /// 程序。菜单、编辑器或 readline 提示符会关掉它，逐键读取。
    pub canonical: bool,
    /// `ECHO`：敲的东西显示在屏幕上——密码提示符处关闭。
    pub echo: bool,
    /// `OPOST`：终端处理输出（把 `\n` 变成 `\r\n`）。
    pub processed_output: bool,
}

impl LineMode {
    /// 程序是否在提示符处**逐键**读这个终端——菜单、行编辑器、`read -n1`？
    /// 规范模式关闭就说明是——除非输出处理也关了：那是一个把终端保持 raw 的
    /// **中继**（sudo 在自己的终端里跑命令、ssh、`docker run -it`），转发的
    /// 是远端已经处理过的输出。它的 raw 模式持续整个命令，说明不了是否有东西
    /// 在等键；它后面的程序只看屏幕来判断。逐键读取的程序会保留输出处理
    /// （readline、Node、`prompt_toolkit`、`stty -icanon`）。
    #[must_use]
    pub fn reads_keys(self) -> bool {
        !self.canonical && self.processed_output
    }

    /// 终端是否被保持 raw 且输出处理关闭——一个**中继**的模式（sudo 在自己的
    /// 终端里跑命令、ssh、`docker exec -it`、`script`）？中继在按键落下的瞬间
    /// 就读走并转交，所以终端输入队列说明不了远端的程序有没有读它
    /// （`crate::background` 的打字节奏）。
    #[must_use]
    pub fn relays(self) -> bool {
        !self.canonical && !self.processed_output
    }

    /// 程序是否关着回显读一整行——密码提示符（sudo、ssh、`read -s`、getpass）？
    /// 即使程序以别的用户身份运行、探测读不到它的 /proc 文件，也能从终端上
    /// 读出来（`docs/tools/interactive-shell.md`）。逐键读取的程序也会关回显，
    /// 为了自己画出读到的内容：那不是这一种。
    #[must_use]
    pub fn hides_input(self) -> bool {
        self.canonical && !self.echo
    }
}

/// `master` 背后终端的路径（`/dev/pts/N`、`/dev/ttysNNN`）——持有它的进程在
/// `/proc/PID/fd` 里显示的名字，供探测使用（[`crate::pty::probe::probe`]），
/// 也是 `ps -t` 找会话进程、而 `pkill -s` 找不到时用的名字
/// （`crate::background`）。系统不肯说时是 `None`。
#[cfg(unix)]
#[must_use]
pub fn terminal_path(master: &std::fs::File) -> Option<std::path::PathBuf> {
    let name = rustix::pty::ptsname(master, Vec::new()).ok()?;
    let name = name.into_string().ok()?;
    Some(std::path::PathBuf::from(name))
}

/// 终端的**输入队列**——已经敲进去、还没被读走的字节——向它的从端询问，只为
/// 这一次询问打开：一直开着的从端会让主端在会话进程放手时读不到流结束。用来
/// 按程序读取的速率给敲入的键定节奏（`crate::background`）。
#[cfg(unix)]
#[derive(Debug)]
pub struct InputQueue(rustix::fd::OwnedFd);

#[cfg(unix)]
impl InputQueue {
    /// `master` 背后终端的输入队列——终端打不开（没了，或系统不肯说）时是
    /// `None`。
    #[must_use]
    pub fn of(master: &std::fs::File) -> Option<Self> {
        use rustix::fs::{Mode, OFlags};
        let path = terminal_path(master)?;
        let flags = OFlags::RDONLY | OFlags::NOCTTY | OFlags::NONBLOCK | OFlags::CLOEXEC;
        rustix::fs::open(path, flags, Mode::empty()).ok().map(Self)
    }

    /// 已敲入、尚未读走的字节数——终端不肯说时是 `None`。按整行读的程序，
    /// 没写完的一行算作零：Enter 之前它读不到。
    ///
    /// Linux 会把主端上的写入交给行规程，但晚一拍、在 worker 线程里，只看计数
    /// 会漏掉还在路上的键——几乎每次都在写入之后立刻发生。一次发现没东西可读的
    /// poll 会先等这次交接（`n_tty_poll`），所以它之后的计数包含此前写入的每个
    /// 键。poll 的答案本身不需要，只要它跑过。
    #[must_use]
    pub fn pending(&self) -> Option<u64> {
        use rustix::event::{PollFd, PollFlags, Timespec, poll};
        let now = Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        let _ = poll(&mut [PollFd::new(&self.0, PollFlags::IN)], Some(&now));
        rustix::io::ioctl_fionread(&self.0).ok()
    }
}

/// 终端**前台程序**的名字——它前台进程组最底下的那个程序
/// （`crate::pty::probe::group_program`，和它背后的 `/proc` 读取一样只在
/// Linux 上）：提示符处的 shell、它启动的任务，或 shell 运行的命令。没有进程
/// 表可问（非 Linux）或终端没了时是 `None`。它决定文本如何到达程序
/// （`crate::pty::keys::Reader`）。
#[cfg(unix)]
#[must_use]
pub fn foreground_program(master: &std::fs::File) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        crate::pty::probe::group_program(foreground_group(master)?)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = master;
        None
    }
}

/// 终端前台进程组的号，向终端本身询问。
#[cfg(all(unix, target_os = "linux"))]
fn foreground_group(master: &std::fs::File) -> Option<u32> {
    let group = rustix::termios::tcgetpgrp(master).ok()?;
    u32::try_from(group.as_raw_nonzero().get()).ok()
}

/// 终端的前台程序是不是 **Node 的 REPL**
/// （`crate::pty::probe::node_repl_argv`）——它在提示符处敲的一行运行期间，
/// raw 模式说明不了什么，所以那一行要被握住等回答
/// （`crate::pty::session::SessionIo::note_repl_input`）？从 `/proc` 读出，
/// 所以在别处是 `false`，由终端模式照旧决定。
#[cfg(unix)]
#[must_use]
pub fn foreground_node_repl(master: &std::fs::File) -> bool {
    #[cfg(target_os = "linux")]
    {
        foreground_group(master).is_some_and(crate::pty::probe::group_runs_node_repl)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = master;
        false
    }
}

/// 终端的 [`LineMode`]，通过主端读取——终端没了时是 `None`。
#[cfg(unix)]
#[must_use]
pub fn line_mode(master: &std::fs::File) -> Option<LineMode> {
    use rustix::termios::{LocalModes, OutputModes};
    // 在 Linux 和 BSD 上，主端的 termios *就是*从端的——这一对共享同一条行
    // 规程——所以会话不需要自己再开一个从端。
    let termios = rustix::termios::tcgetattr(master).ok()?;
    let local = termios.local_modes;
    Some(LineMode {
        canonical: local.contains(LocalModes::ICANON),
        echo: local.contains(LocalModes::ECHO),
        processed_output: termios.output_modes.contains(OutputModes::OPOST),
    })
}

/// 分配一个伪终端：主端（close-on-exec，子进程不会继承）和它的从端，尺寸已
/// 设为 [`ROWS`] × [`COLUMNS`]。
#[cfg(unix)]
fn open_terminal() -> std::io::Result<(std::os::fd::OwnedFd, std::os::fd::OwnedFd)> {
    let master = open_master()?;
    rustix::pty::grantpt(&master)?;
    rustix::pty::unlockpt(&master)?;
    let slave = open_slave(&master)?;
    rustix::termios::tcsetwinsize(
        &slave,
        rustix::termios::Winsize {
            ws_row: ROWS,
            ws_col: COLUMNS,
            ws_xpixel: 0,
            ws_ypixel: 0,
        },
    )?;
    Ok((master, slave))
}

/// 打开终端主端，带上 close-on-exec。
#[cfg(unix)]
fn open_master() -> std::io::Result<std::os::fd::OwnedFd> {
    use rustix::pty::OpenptFlags;
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        // Linux 的 `openpt` 直接接受 CLOEXEC 标志；它的错误是 `rustix::io::Errno`，
        // 而调用方要的是 `std::io::Error`——两者之间有 `From`，所以显式转一次。
        rustix::pty::openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC)
            .map_err(std::io::Error::from)
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        let master = rustix::pty::openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY)?;
        rustix::io::fcntl_setfd(&master, rustix::io::FdFlags::CLOEXEC)?;
        Ok(master)
    }
}

/// `master` 的从端：Linux 直接从主端打开（`TIOCGPTPEER`——不经过路径，也就
/// 没有谁来打开它的竞争）；别处，或 4.13 之前的内核，走 `ptsname` 给出的路径。
#[cfg(unix)]
fn open_slave(master: &std::os::fd::OwnedFd) -> std::io::Result<std::os::fd::OwnedFd> {
    #[cfg(target_os = "linux")]
    {
        use rustix::pty::OpenptFlags;
        if let Ok(slave) = rustix::pty::ioctl_tiocgptpeer(
            master,
            OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC,
        ) {
            return Ok(slave);
        }
    }
    use rustix::fs::{Mode, OFlags};
    let path = rustix::pty::ptsname(master, Vec::new())?;
    Ok(rustix::fs::open(
        path.as_c_str(),
        OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )?)
}

/// 伪终端是 Unix 的设施。
///
/// # 错误
/// 总是。
#[cfg(not(unix))]
pub fn spawn(detach_helper: Option<&Path>, command: &str) -> std::io::Result<()> {
    let _ = (detach_helper, command, ROWS, COLUMNS);
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "interactive sessions need a Unix pseudo-terminal",
    ))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::subprocess::test_detach_helper;
    use std::io::{Read, Write};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    /// 在线程上读主端，把每块转发出去。
    fn reader(master: &std::fs::File) -> mpsc::Receiver<Vec<u8>> {
        let mut master = master.try_clone().expect("clones");
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = master.read(&mut buf) {
                if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        rx
    }

    /// 一直收集输出，直到其中出现 `until` 或流结束。
    fn read_until(rx: &mpsc::Receiver<Vec<u8>>, until: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut out = Vec::new();
        while Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(chunk) => out.extend_from_slice(&chunk),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            if String::from_utf8_lossy(&out).contains(until) {
                break;
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    #[test]
    fn the_session_terminal_is_real_and_sized() {
        let mut session = spawn(test_detach_helper(), "tty; stty size; echo END").expect("spawns");
        let rx = reader(&session.master);
        let out = read_until(&rx, "END");
        let _ = session.child.wait();
        assert!(!out.contains("not a tty"), "stdin is a terminal: {out:?}");
        assert!(out.contains("/dev/"), "tty names a device: {out:?}");
        assert!(
            out.contains(&format!("{ROWS} {COLUMNS}")),
            "the session's size: {out:?}"
        );
    }

    #[test]
    fn dev_tty_reaches_the_session_terminal() {
        // `/dev/tty` 是密码提示符打开的东西——它必须到达这个会话的终端（好让
        // 模型能回答它），绝不能失败，也绝不能跑到 TUI 的终端上。
        let mut session = spawn(
            test_detach_helper(),
            "printf 'pw: ' > /dev/tty; read p < /dev/tty; echo got-$p",
        )
        .expect("spawns");
        let rx = reader(&session.master);
        let prompt = read_until(&rx, "pw: ");
        assert!(prompt.contains("pw: "), "{prompt:?}");
        session.master.write_all(b"secret\r").expect("types");
        let out = read_until(&rx, "got-secret");
        let _ = session.child.wait();
        assert!(out.contains("got-secret"), "{out:?}");
    }

    #[test]
    fn line_mode_is_read_off_the_master() {
        // 程序是整行读（`read`、`input()`）还是逐键读（菜单、编辑器），回显
        // 开不开，终端还处不处理输出——都从主端读，那是会话保留的终端唯一
        // 一侧。
        let mut session = spawn(
            test_detach_helper(),
            "printf 'one? '; read x; stty -icanon -echo; printf 'two> '; read y; \
             stty raw; printf 'three'; sleep 30",
        )
        .expect("spawns");
        let rx = reader(&session.master);
        read_until(&rx, "one? ");
        assert_eq!(
            line_mode(&session.master),
            Some(LineMode {
                canonical: true,
                echo: true,
                processed_output: true,
            }),
            "a fresh terminal is cooked"
        );
        session.master.write_all(b"\r").expect("types");
        read_until(&rx, "two> ");
        assert_eq!(
            line_mode(&session.master),
            Some(LineMode {
                canonical: false,
                echo: false,
                processed_output: true,
            }),
            "a key-reading program leaves output processing alone"
        );
        session.master.write_all(b"\r").expect("types");
        read_until(&rx, "three");
        assert_eq!(
            line_mode(&session.master),
            Some(LineMode {
                canonical: false,
                echo: false,
                processed_output: false,
            }),
            "raw through and through, the way a relay holds it"
        );
        crate::subprocess::kill_process_group(&mut session.child);
    }

    #[test]
    fn a_raw_terminal_is_a_relay() {
        let mode = |canonical, processed_output| LineMode {
            canonical,
            echo: false,
            processed_output,
        };
        assert!(mode(false, false).relays(), "sudo, ssh, docker, script");
        assert!(!mode(false, true).relays(), "readline, a menu, btop");
        assert!(!mode(true, true).relays(), "a line-reading prompt");
    }

    #[test]
    fn the_input_queue_counts_unread_keys() {
        use rustix::fs::{Mode, OFlags};
        let mut session =
            spawn(test_detach_helper(), "stty raw -echo; echo ready; sleep 5").expect("spawns");
        let rx = reader(&session.master);
        assert!(read_until(&rx, "ready").contains("ready"));
        let queue = InputQueue::of(&session.master).expect("the terminal opens");
        assert_eq!(queue.pending(), Some(0));
        // 终端的程序那一侧，这里按程序的方式读它。
        let path = terminal_path(&session.master).expect("named");
        let flags = OFlags::RDONLY | OFlags::NOCTTY | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let mut program =
            std::fs::File::from(rustix::fs::open(path, flags, Mode::empty()).expect("opens"));
        // Linux 把一次写入交给行规程要晚一拍、在 worker 线程里：还在路上的键
        // 照样要算上，否则按计数定节奏的打字在负载下会把两个键塞进一次读取。
        for _ in 0..50 {
            (&session.master).write_all(b"k").expect("types");
            assert_eq!(queue.pending(), Some(1), "typed, not yet read");
            let mut key = [0u8; 8];
            assert_eq!(program.read(&mut key).expect("reads"), 1);
            assert_eq!(queue.pending(), Some(0), "read");
        }
        crate::subprocess::kill_process_group(&mut session.child);
        let _ = session.child.wait();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_process_table_names_the_foreground_program() {
        // 谁在读终端：它前台进程组最底下的程序——提示符处的 shell、它启动的
        // 任务，或者跑单条命令的 shell 所运行的东西（这里的 `sh` 不会 exec
        // 一条单独的命令，仍是组的首进程）。
        let mut session = spawn(test_detach_helper(), "echo ready; sleep 30").expect("spawns");
        let rx = reader(&session.master);
        read_until(&rx, "ready");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut named = foreground_program(&session.master);
        while named.as_deref() != Some("sleep") && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
            named = foreground_program(&session.master);
        }
        assert_eq!(named.as_deref(), Some("sleep"));
        crate::subprocess::kill_process_group(&mut session.child);
        let _ = session.child.wait();
    }

    #[test]
    fn only_output_processing_programs_read_keys() {
        let mode = |canonical, processed_output| LineMode {
            canonical,
            echo: false,
            processed_output,
        };
        assert!(
            mode(false, true).reads_keys(),
            "readline, a menu, `read -n1`"
        );
        assert!(
            !mode(false, false).reads_keys(),
            "sudo, ssh or docker relaying another terminal — raw through and through"
        );
        assert!(!mode(true, true).reads_keys(), "a line-reading prompt");
    }

    #[test]
    fn echo_off_line_read_hides_its_input() {
        // sudo、ssh、`read -s`、getpass：密码提示符，由终端自己说明——以别的
        // 用户身份运行的程序没法像藏 /proc 文件那样藏住它
        // （`docs/tools/interactive-shell.md`）。
        let mode = |canonical, echo| LineMode {
            canonical,
            echo,
            processed_output: true,
        };
        assert!(mode(true, false).hides_input());
        assert!(!mode(true, true).hides_input(), "an ordinary prompt");
        assert!(
            !mode(false, false).hides_input(),
            "an editor or a menu turns echo off to draw what it reads itself"
        );
    }

    #[test]
    fn the_session_leads_its_group_and_session() {
        // id 来自内核，不是 `ps`：macOS 的 `ps` 没有会话列（它的 `sess` 是内核
        // 地址，显示成 0）。
        let mut session =
            spawn(test_detach_helper(), "echo \"shell=$$ ready\"; read _").expect("spawns");
        let rx = reader(&session.master);
        let out = read_until(&rx, "ready");
        let shell = out
            .split("shell=")
            .nth(1)
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|pid| pid.parse::<u32>().ok());
        assert_eq!(
            shell,
            Some(session.child.id()),
            "the process spawned is the command's shell: {out:?}"
        );
        let pid = rustix::process::Pid::from_child(&session.child);
        assert_eq!(rustix::process::getpgid(Some(pid)), Ok(pid), "pid == pgid");
        assert_eq!(rustix::process::getsid(Some(pid)), Ok(pid), "pid == sid");
        (&session.master).write_all(b"\n").expect("ends the read");
        let _ = session.child.wait();
    }

    #[test]
    fn the_exit_status_survives_every_layer() {
        let mut session = spawn(test_detach_helper(), "exit 7").expect("spawns");
        let _rx = reader(&session.master);
        let status = session.child.wait().expect("waits");
        assert_eq!(status.code(), Some(7));
    }

    #[test]
    fn a_missing_helper_falls_through_to_the_next_tier() {
        // 文件已经不在的辅助程序（重建时二进制被换掉了）就是不存在的一层：
        // 链继续走——走到 util-linux 的 `setsid`，或者在没有它的地方
        // （macOS）走到确实存在的辅助程序。
        let stale = std::path::PathBuf::from("/definitely/not/a/real/helper");
        let mut tiers = vec![crate::subprocess::DetachTier::HelperReexec(&stale)];
        tiers.extend(crate::subprocess::tty_tiers(test_detach_helper()));
        let mut session = spawn_in(&tiers, "echo ok").expect("spawns");
        let rx = reader(&session.master);
        assert!(read_until(&rx, "ok").contains("ok"));
        let _ = session.child.wait();
    }

    #[test]
    fn the_environment_names_the_sessions_terminal() {
        let mut command = Command::new("sh");
        command.env("TMUX", "/tmp/tmux-0/default,1,0");
        command.env("COLUMNS", "80");
        command.env("HERDR_PANE_ID", "w1:p3");
        command.env("HERDR_SOCKET_PATH", "/run/herdr.sock");
        apply_terminal_env(&mut command);
        let envs: Vec<(String, Option<String>)> = command
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|v| v.to_string_lossy().into_owned()),
                )
            })
            .collect();
        let value = |name: &str| envs.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone());
        assert_eq!(value("TERM"), Some(Some("xterm-256color".to_string())));
        assert_eq!(value("PAGER"), Some(Some("cat".to_string())));
        assert_eq!(value("GIT_PAGER"), Some(Some("cat".to_string())));
        assert_eq!(value("TMUX"), Some(None), "removed, not inherited");
        assert_eq!(value("COLUMNS"), Some(None), "a stale size is removed");
        // herdr 的窗格是 TUI 的，不是会话的：嵌套 agent 不能认领它，
        // `herdr … --current` 也不能往 TUI 里打字
        // （`docs/architecture/herdr.md`）。herdr 本身仍然可达。
        assert_eq!(value("HERDR_PANE_ID"), Some(None), "the pane is the TUI's");
        assert_eq!(
            value("HERDR_SOCKET_PATH"),
            Some(Some("/run/herdr.sock".to_string())),
            "herdr stays reachable"
        );
    }

    /// 用 `pairs` 组成的环境，供 [`utf8_locale`] 使用。
    fn env(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_string())
        }
    }

    #[test]
    fn a_session_without_utf8_gets_one() {
        // 没有它 btop 拒绝启动（“No UTF-8 locale detected!”），ncurses 会退回
        // 线条绘制字母——可会话的终端是模拟器，无论 TUI 的终端如何它都说
        // UTF-8。
        assert_eq!(utf8_locale(env(&[])), Some(("LANG", UTF8_LOCALE)));
        assert_eq!(
            utf8_locale(env(&[("LANG", "")])),
            Some(("LANG", UTF8_LOCALE)),
            "empty is unset"
        );
        assert_eq!(
            utf8_locale(env(&[("LANG", "en_US")])),
            Some(("LC_CTYPE", UTF8_LOCALE)),
            "the encoding alone: LANG keeps its messages and its sorting"
        );
        assert_eq!(
            utf8_locale(env(&[("LC_ALL", "C"), ("LANG", "en_US.UTF-8")])),
            Some(("LC_ALL", UTF8_LOCALE)),
            "LC_ALL outranks the rest — the one variable that would take"
        );
    }

    #[test]
    fn an_existing_utf8_locale_is_left_alone() {
        for pairs in [
            &[("LANG", "en_US.UTF-8")][..],
            &[("LANG", "de_DE.utf8")],
            &[("LC_CTYPE", "C.UTF-8"), ("LANG", "C")],
            &[("LC_ALL", "fr_FR.UTF-8"), ("LANG", "C")],
        ] {
            let pairs: &'static [(&str, &str)] = pairs;
            assert_eq!(utf8_locale(env(pairs)), None, "{pairs:?}");
        }
    }

    #[test]
    fn the_command_sees_the_session_environment() {
        let mut session =
            spawn(test_detach_helper(), "echo \"[$TERM] [$PAGER]\"; echo END").expect("spawns");
        let rx = reader(&session.master);
        let out = read_until(&rx, "END");
        let _ = session.child.wait();
        assert!(out.contains("[xterm-256color] [cat]"), "{out:?}");
    }
}
