//! Starts a command inside a pseudo-terminal of its own
//! (`docs/tools/interactive-shell.md`). This is the boundary of an interactive
//! session: a terminal gets allocated, its slave side becomes the command's
//! stdin, stdout, stderr *and* controlling terminal, and the caller keeps the
//! master side to read what the program writes and to type into it.
//!
//! Because this crate forbids `unsafe`, the terminal comes from `rustix`'s
//! safe wrappers (`openpt`/`grantpt`/`unlockpt`, followed by Linux's
//! `TIOCGPTPEER` or the portable `ptsname` route), and the controlling
//! terminal comes from the TTY variant of the same tier chain used for
//! detaching ([`crate::subprocess::tty_tiers`]): `setsid -c` first, then a
//! helper re-exec — never a shell attached somewhere, whose `/dev/tty` would
//! point at the user's own terminal.
//!
//! Both layers preserve the invariant every kill relies on: the returned child
//! leads its session, leads its process group, and — by `exec`-ing in place —
//! *is* the command's own shell, so `child.id()` doubles as the group id.
//!
//! All of it is checked against real processes (the tests below, and the
//! `llm::exec` call sites): a terminal of the right size, a working `/dev/tty`,
//! and an exit status that survives every layer.

use std::path::Path;
#[cfg(unix)]
use std::process::{Child, Command, Stdio};

use crate::pty::screen::{COLUMNS, ROWS};

/// What a session tells its terminal (the one it actually owns) about itself,
/// plus the pagers turned into plain printers so that `git log`, `man` or
/// `systemctl status` come out directly instead of stopping in a pager nobody
/// is watching. Running a program *as* the pager (`less file`) is unaffected.
pub const TERMINAL_ENV: [(&str, &str); 5] = [
    ("TERM", "xterm-256color"),
    // A pager in a captured session has no reader to page for.
    ("PAGER", "cat"),
    ("GIT_PAGER", "cat"),
    ("MANPAGER", "cat"),
    ("SYSTEMD_PAGER", "cat"),
];

/// Variables that describe *another* terminal — the one the TUI itself lives
/// in. They would steer a program towards features the session emulator does
/// not have (tmux passthrough, kitty's protocol), override the session size
/// with a stale one, or point the program at the TUI's own pane: a nested
/// agent's herdr integration reporting under `HERDR_PANE_ID` would make itself
/// the owner of the pane zeroth reports on, and `herdr … --current` would type
/// into the TUI (`docs/architecture/herdr.md`; `HERDR_ENV` and herdr's socket
/// stay, so the herdr CLI and agent skill remain usable — the pipe path strips
/// the pane id as well, see `subprocess::command_in`).
pub const FOREIGN_TERMINAL_VARS: [&str; 15] = [
    // Multiplexers.
    "TMUX",
    "TMUX_PANE",
    "HERDR_PANE_ID",
    "STY",
    // Terminal emulators.
    "TERM_PROGRAM_VERSION",
    "TERM_PROGRAM",
    "KITTY_PID",
    "KITTY_LISTEN_ON",
    "KITTY_WINDOW_ID",
    "ITERM_SESSION_ID",
    "WEZTERM_PANE",
    "VTE_VERSION",
    "WT_SESSION",
    // A size that belongs to the TUI's window.
    "COLUMNS",
    "LINES",
];

/// The locale a session program is given when the environment holds no UTF-8
/// one at all (see [`utf8_locale`]).
#[cfg(target_os = "macos")]
pub const UTF8_LOCALE: &str = "en_US.UTF-8";
/// As above.
#[cfg(not(target_os = "macos"))]
pub const UTF8_LOCALE: &str = "C.UTF-8";

/// Which locale variable a session should set, and to what, so that its
/// programs know the terminal speaks UTF-8 — `None` when the environment (read
/// through `var`) already says so.
///
/// The session's terminal is an emulator: it speaks UTF-8 whatever the TUI's
/// terminal does, the same rule as for `TERM`. Without a UTF-8 locale `btop`
/// refuses to start ("No UTF-8 locale detected!"), and ncurses draws its boxes
/// with the line-drawing charset; a container or CI job that sets no `LANG` is
/// the usual case. Precedence runs `LC_ALL`, then `LC_CTYPE`, then `LANG`:
/// with nothing set, set `LANG`; when `LANG` names some other locale, set only
/// `LC_CTYPE` — that covers the encoding alone and leaves messages and sorting
/// intact; touch `LC_ALL` only when it itself speaks otherwise, since it
/// outranks everything else.
pub fn utf8_locale(var: impl Fn(&str) -> Option<String>) -> Option<(&'static str, &'static str)> {
    fn has_it(var: &impl Fn(&str) -> Option<String>, name: &str) -> bool {
        var(name).is_some_and(|value| !value.is_empty())
    }

    let effective = ["LC_ALL", "LC_CTYPE", "LANG"]
        .into_iter()
        .filter(|name| has_it(&var, name))
        .find_map(&var);
    if effective.as_deref().is_some_and(names_utf8) {
        return None;
    }
    let slot = if has_it(&var, "LC_ALL") {
        "LC_ALL"
    } else if has_it(&var, "LC_CTYPE") || has_it(&var, "LANG") {
        // Narrow the encoding only: whatever exists keeps its messages and
        // its sorting.
        "LC_CTYPE"
    } else {
        // Nothing at all is set: `LANG` is the least surprising place for it.
        "LANG"
    };
    Some((slot, UTF8_LOCALE))
}

/// Does the locale name say UTF-8 (`en_US.UTF-8`, `C.utf8`)?
fn names_utf8(locale: &str) -> bool {
    let lowered = locale.to_ascii_lowercase();
    lowered.contains("utf8") || lowered.contains("utf-8")
}

/// Applies the session's environment to `command`: sets [`TERMINAL_ENV`],
/// drops every name in [`FOREIGN_TERMINAL_VARS`], and adds a UTF-8 locale when
/// the environment has none ([`utf8_locale`]).
#[cfg(unix)]
pub fn apply_terminal_env(command: &mut Command) {
    for name in FOREIGN_TERMINAL_VARS {
        command.env_remove(name);
    }
    command.envs(TERMINAL_ENV);
    if let Some(pair) = utf8_locale(|name| std::env::var(name).ok()) {
        command.env(pair.0, pair.1);
    }
    command
        .env_remove("ZEROTH_SCRATCHPAD_DIR")
        .env_remove("ZEROTH_SCRATCHPAD");
}

/// A command running inside a pseudo-terminal it owns.
#[cfg(unix)]
#[derive(Debug)]
pub struct PtyProcess {
    /// Session leader — its `id()` is also the id of its process group and of
    /// its session.
    pub child: Child,
    /// The terminal's master side: the program's output is read here, its
    /// input written here. Once the last process holding the terminal lets go,
    /// reads end with `EIO` — the end of the stream.
    pub master: std::fs::File,
}

/// Starts `command` in a fresh pseudo-terminal ([`ROWS`] × [`COLUMNS`]) as a
/// session leader whose controlling terminal is that pseudo-terminal; the
/// command runs under the model's shell ([`crate::subprocess::tool_shell`] —
/// `bash -c`, `sh -c` otherwise).
///
/// # Errors
/// If the terminal cannot be allocated, spawning fails, or — `NotFound` —
/// there is no layer here that can start a session with a controlling
/// terminal (neither a `setsid` executable nor the helper).
#[cfg(unix)]
pub fn spawn(detach_helper: Option<&Path>, command: &str) -> std::io::Result<PtyProcess> {
    spawn_in(&crate::subprocess::tty_tiers(detach_helper), command)
}

/// [`spawn`], except the session starts inside `dir` — the shape `/cd` needs
/// (`docs/state/change-directory.md`).
///
/// # Errors
/// As [`spawn`].
#[cfg(unix)]
pub fn spawn_dir(
    detach_helper: Option<&Path>,
    command: &str,
    dir: Option<&Path>,
) -> std::io::Result<PtyProcess> {
    spawn_in_dir(&crate::subprocess::tty_tiers(detach_helper), command, dir)
}

/// [`spawn`] with the tier chain supplied by the caller — the seam integration
/// tests use to drive the helper tier on its own, the way a machine without a
/// `setsid` executable (macOS) would.
///
/// # Errors
/// As [`spawn`].
#[cfg(unix)]
pub fn spawn_in(
    chain: &[crate::subprocess::DetachTier<'_>],
    command: &str,
) -> std::io::Result<PtyProcess> {
    spawn_in_dir(chain, command, None)
}

/// [`spawn_in`] with the command started in `dir` — the `/cd` shape of an
/// interactive shell (`docs/state/change-directory.md`): a session opened after
/// a move begins where the session now works, exactly like one `bash` call.
///
/// # Errors
/// As [`spawn_in`].
#[cfg(unix)]
pub fn spawn_in_dir(
    chain: &[crate::subprocess::DetachTier<'_>],
    command: &str,
    dir: Option<&Path>,
) -> std::io::Result<PtyProcess> {
    let (master, slave) = open_terminal()?;
    let shell = crate::subprocess::tool_shell();
    for tier in chain {
        let mut cmd = match crate::subprocess::tty_command_for(tier, shell, command) {
            Some(cmd) => cmd,
            None => continue,
        };
        if let Some(dir) = dir {
            cmd.current_dir(dir);
        }
        wire_stdio(&mut cmd, &slave)?;
        apply_terminal_env(&mut cmd);
        let spawned = match cmd.spawn() {
            Ok(child) => child,
            // This tier does not exist (no `setsid` executable; the helper path
            // went stale) — try the next one.
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err),
        };
        // Our copy of the slave side goes now — and so do the three inside
        // `Command` — leaving only the child holding them, so the master side
        // sees end-of-stream as soon as the session lets go.
        drop(slave);
        drop(cmd);
        return Ok(PtyProcess {
            child: spawned,
            master: std::fs::File::from(master),
        });
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::NotFound,
        "no way to give the command a terminal of its own here \
         (neither `setsid` nor the zeroth helper is available)",
    ))
}

/// Connects the terminal's slave side to all three standard streams of the
/// command.
#[cfg(unix)]
fn wire_stdio(cmd: &mut Command, slave: &std::os::fd::OwnedFd) -> std::io::Result<()> {
    let out = slave.try_clone()?;
    let err = slave.try_clone()?;
    cmd.stdin(Stdio::from(slave.try_clone()?))
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err));
    Ok(())
}

/// How a program on the far end of the terminal reads it — the termios flags
/// session reports are built from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineMode {
    /// Canonical mode (`ICANON`): input arrives line by line, and what was
    /// typed reaches the program only when Enter submits it. Menus, editors
    /// and readline prompts turn it off to read key by key.
    pub canonical: bool,
    /// `ECHO`: what is typed appears on the screen — switched off at a
    /// password prompt.
    pub echo: bool,
    /// `OPOST`: the terminal processes output (turns `\n` into `\r\n`).
    pub processed_output: bool,
}

impl LineMode {
    /// Is the program reading this terminal **key by key** at its prompt — a
    /// menu, a line editor, `read -n1`? Canonical mode being off says yes,
    /// unless output processing is off too: that is a **relay** keeping the
    /// terminal raw (sudo running a command in its own terminal, ssh,
    /// `docker run -it`), forwarding output the far end already processed. Its
    /// raw mode lasts as long as the command and says nothing about whether
    /// anything waits for keys; programs behind it are judged by the screen
    /// alone. A key-reading program keeps output processing on (readline,
    /// Node, `prompt_toolkit`, `stty -icanon`).
    #[must_use]
    pub fn reads_keys(self) -> bool {
        self.processed_output && !self.canonical
    }

    /// Is the terminal held raw with output processing off — the mode of a
    /// **relay** (sudo running a command in its own terminal, ssh,
    /// `docker exec -it`, `script`)? A relay reads and hands on each key the
    /// moment it lands, so the terminal's input queue cannot say whether a
    /// program on the far end read it (`crate::background`'s typing pace).
    #[must_use]
    pub fn relays(self) -> bool {
        !self.canonical && !self.processed_output
    }

    /// Is the program reading a whole line with echo off — a password prompt
    /// (sudo, ssh, `read -s`, getpass)? Even a program running as another user,
    /// whose `/proc` files a probe cannot read, shows this on the terminal
    /// (`docs/tools/interactive-shell.md`). Key-reading programs turn echo off
    /// too, to draw what they read themselves: those are not this.
    #[must_use]
    pub fn hides_input(self) -> bool {
        self.canonical && !self.echo
    }
}

/// The path of the terminal behind `master` (`/dev/pts/N`, `/dev/ttysNNN`) —
/// the name a process holding it shows in `/proc/PID/fd`, for probing
/// ([`crate::pty::probe::probe`]), and the one `ps -t` takes to find session
/// processes where `pkill -s` fails (`crate::background`). `None` when the
/// system will not say.
#[cfg(unix)]
#[must_use]
pub fn terminal_path(master: &std::fs::File) -> Option<std::path::PathBuf> {
    let named = rustix::pty::ptsname(master, Vec::new()).ok()?;
    let text = named.into_string().ok()?;
    Some(std::path::PathBuf::from(text))
}

/// The terminal's **input queue** — bytes already typed but not yet read —
/// asked of its slave side, opened just for the question: a slave kept open
/// would stop the master from reading end-of-stream when the session's
/// processes let go. Used to pace typed keys by how fast the program reads
/// (`crate::background`).
#[cfg(unix)]
#[derive(Debug)]
pub struct InputQueue(rustix::fd::OwnedFd);

#[cfg(unix)]
impl InputQueue {
    /// The input queue of the terminal behind `master` — `None` when the
    /// terminal will not open (it is gone, or the system will not say).
    #[must_use]
    pub fn of(master: &std::fs::File) -> Option<Self> {
        let path = terminal_path(master)?;
        let mode = rustix::fs::Mode::empty();
        let flags = rustix::fs::OFlags::RDONLY
            | rustix::fs::OFlags::NOCTTY
            | rustix::fs::OFlags::NONBLOCK
            | rustix::fs::OFlags::CLOEXEC;
        rustix::fs::open(path, flags, mode).ok().map(Self)
    }

    /// How many typed bytes are still unread — `None` when the terminal will
    /// not say. For a program reading whole lines, an unfinished line counts
    /// as zero: nothing is readable before Enter.
    ///
    /// Linux hands writes on the master to the line discipline one beat later,
    /// on a worker thread, so counting alone would miss keys still in flight —
    /// which is almost always the case right after a write. A poll that finds
    /// nothing to read first waits for that handoff (`n_tty_poll`), so the
    /// count that follows it includes every key written before it. The poll's
    /// answer itself is not wanted; it only has to have run.
    #[must_use]
    pub fn pending(&self) -> Option<u64> {
        let now = rustix::event::Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        let mut watched = [rustix::event::PollFd::new(
            &self.0,
            rustix::event::PollFlags::IN,
        )];
        let _ = rustix::event::poll(&mut watched, Some(&now));
        rustix::io::ioctl_fionread(&self.0).ok()
    }
}

/// The name of the terminal's **foreground program** — the one at the bottom
/// of its foreground process group (`crate::pty::probe::group_program`, and
/// like the `/proc` reads behind it, Linux only): the shell at its prompt, a
/// job it started, or what the shell runs for a command. `None` when there is
/// no process table to ask (not Linux) or the terminal is gone. It decides how
/// text reaches the program (`crate::pty::keys::Reader`).
#[cfg(unix)]
#[must_use]
pub fn foreground_program(master: &std::fs::File) -> Option<String> {
    // Linux reads the group name out of /proc; everywhere else there is no
    // process table to ask.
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

/// The terminal's foreground process group number, asked of the terminal
/// itself.
#[cfg(all(unix, target_os = "linux"))]
fn foreground_group(master: &std::fs::File) -> Option<u32> {
    let group = rustix::termios::tcgetpgrp(master).ok()?;
    u32::try_from(group.as_raw_nonzero().get()).ok()
}

/// Is the terminal's foreground program **Node's REPL**
/// (`crate::pty::probe::node_repl_argv`) — where raw mode says nothing while a
/// line typed at the prompt runs, so that line must be held until the answer
/// arrives (`crate::pty::session::SessionIo::note_repl_input`)? Read from
/// `/proc`, hence `false` elsewhere, where terminal modes decide as usual.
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

/// The terminal's [`LineMode`], read through the master side — `None` when the
/// terminal is gone.
#[cfg(unix)]
#[must_use]
pub fn line_mode(master: &std::fs::File) -> Option<LineMode> {
    use rustix::termios::{LocalModes, OutputModes};
    // On Linux and the BSDs the master's termios *is* the slave's: the pair
    // share one line discipline, so the session need not open the slave again.
    let attrs = rustix::termios::tcgetattr(master).ok()?;
    let local = attrs.local_modes;
    Some(LineMode {
        canonical: local.contains(LocalModes::ICANON),
        echo: local.contains(LocalModes::ECHO),
        processed_output: attrs.output_modes.contains(OutputModes::OPOST),
    })
}

/// Allocates a pseudo-terminal: a master side (close-on-exec, so children do
/// not inherit it) and its slave, already sized [`ROWS`] × [`COLUMNS`].
#[cfg(unix)]
fn open_terminal() -> std::io::Result<(std::os::fd::OwnedFd, std::os::fd::OwnedFd)> {
    let master = open_master()?;
    rustix::pty::grantpt(&master)?;
    rustix::pty::unlockpt(&master)?;
    let slave = open_slave(&master)?;
    let size = rustix::termios::Winsize {
        ws_row: ROWS,
        ws_col: COLUMNS,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    rustix::termios::tcsetwinsize(&slave, size)?;
    Ok((master, slave))
}

/// Opens the terminal's master side, close-on-exec.
#[cfg(unix)]
fn open_master() -> std::io::Result<std::os::fd::OwnedFd> {
    use rustix::pty::OpenptFlags;
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        // Linux's `openpt` takes the CLOEXEC flag directly. Its errors are
        // `rustix::io::Errno` while the caller wants `std::io::Error`; `From`
        // bridges them, but the conversion has to be spelled out.
        let flags = OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC;
        rustix::pty::openpt(flags).map_err(std::io::Error::from)
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        let master = rustix::pty::openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY)?;
        rustix::io::fcntl_setfd(&master, rustix::io::FdFlags::CLOEXEC)?;
        Ok(master)
    }
}

/// The slave side of `master`: on Linux it is opened straight from the master
/// (`TIOCGPTPEER` — never through a path, so nothing can race to open that
/// path first); elsewhere, or on kernels older than 4.13, through the name
/// `ptsname` gives.
#[cfg(unix)]
fn open_slave(master: &std::os::fd::OwnedFd) -> std::io::Result<std::os::fd::OwnedFd> {
    #[cfg(target_os = "linux")]
    {
        use rustix::pty::OpenptFlags;
        let flags = OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC;
        if let Ok(slave) = rustix::pty::ioctl_tiocgptpeer(master, flags) {
            return Ok(slave);
        }
    }
    let named = rustix::pty::ptsname(master, Vec::new())?;
    Ok(rustix::fs::open(
        named.as_c_str(),
        rustix::fs::OFlags::RDWR | rustix::fs::OFlags::NOCTTY | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )?)
}

/// A pseudo-terminal is a Unix facility.
///
/// # Errors
/// Always.
#[cfg(not(unix))]
pub fn spawn(detach_helper: Option<&Path>, command: &str) -> std::io::Result<()> {
    // Keep every parameter used, so this stub stays in step with the real one.
    let _ignored = (detach_helper, command, ROWS, COLUMNS);
    let why = "interactive sessions need a Unix pseudo-terminal";
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, why))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::subprocess::test_detach_helper;
    use std::io::{Read, Write};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    /// Reads the master on a thread, forwarding each chunk.
    fn pump(master: &std::fs::File) -> mpsc::Receiver<Vec<u8>> {
        let mut handle = master.try_clone().expect("clones");
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut chunk = [0u8; 4096];
            loop {
                let n = match handle.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(_) => break,
                };
                if tx.send(chunk[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        rx
    }

    /// Collects output until it holds `needle` or the stream ends.
    fn collect_until(rx: &mpsc::Receiver<Vec<u8>>, needle: &str) -> String {
        let give_up = Instant::now() + Duration::from_secs(10);
        let mut seen = Vec::new();
        while Instant::now() < give_up {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(bytes) => seen.extend_from_slice(&bytes),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            if String::from_utf8_lossy(&seen).contains(needle) {
                break;
            }
        }
        String::from_utf8_lossy(&seen).into_owned()
    }

    fn flags(canonical: bool, echo: bool, processed_output: bool) -> LineMode {
        LineMode {
            canonical,
            echo,
            processed_output,
        }
    }

    #[test]
    fn the_session_terminal_is_real_and_sized() {
        let mut session = spawn(test_detach_helper(), "tty; stty size; echo END").expect("spawns");
        let out = collect_until(&pump(&session.master), "END");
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
        // `/dev/tty` is what a password prompt opens: it has to reach this
        // session's terminal (so the model can answer it), never fail, and
        // never end up on the TUI's terminal.
        let mut session = spawn(
            test_detach_helper(),
            "printf 'pw: ' > /dev/tty; read p < /dev/tty; echo got-$p",
        )
        .expect("spawns");
        let rx = pump(&session.master);
        let prompt = collect_until(&rx, "pw: ");
        assert!(prompt.contains("pw: "), "{prompt:?}");
        session.master.write_all(b"secret\r").expect("types");
        let out = collect_until(&rx, "got-secret");
        let _ = session.child.wait();
        assert!(out.contains("got-secret"), "{out:?}");
    }

    #[test]
    fn line_mode_is_read_off_the_master() {
        // Whether the program reads whole lines (`read`, `input()`) or key by
        // key (a menu, an editor), whether echo is on, whether output is still
        // processed — all of it reads off the master, the only side of the
        // terminal a session keeps.
        let mut session = spawn(
            test_detach_helper(),
            "printf 'one? '; read x; stty -icanon -echo; printf 'two> '; read y; \
             stty raw; printf 'three'; sleep 30",
        )
        .expect("spawns");
        let rx = pump(&session.master);
        let _ = collect_until(&rx, "one? ");
        assert_eq!(
            line_mode(&session.master),
            Some(flags(true, true, true)),
            "a fresh terminal is cooked"
        );
        session.master.write_all(b"\r").expect("types");
        let _ = collect_until(&rx, "two> ");
        assert_eq!(
            line_mode(&session.master),
            Some(flags(false, false, true)),
            "a key-reading program leaves output processing alone"
        );
        session.master.write_all(b"\r").expect("types");
        let _ = collect_until(&rx, "three");
        assert_eq!(
            line_mode(&session.master),
            Some(flags(false, false, false)),
            "raw through and through, the way a relay holds it"
        );
        crate::subprocess::kill_process_group(&mut session.child);
    }

    #[test]
    fn a_raw_terminal_is_a_relay() {
        assert!(
            flags(false, false, false).relays(),
            "sudo, ssh, docker, script"
        );
        assert!(
            !flags(false, false, true).relays(),
            "readline, a menu, btop"
        );
        assert!(!flags(true, true, true).relays(), "a line-reading prompt");
    }

    #[test]
    fn the_input_queue_counts_unread_keys() {
        use rustix::fs::{Mode, OFlags};
        let mut session =
            spawn(test_detach_helper(), "stty raw -echo; echo ready; sleep 5").expect("spawns");
        let rx = pump(&session.master);
        assert!(collect_until(&rx, "ready").contains("ready"));
        let queue = InputQueue::of(&session.master).expect("the terminal opens");
        assert_eq!(queue.pending(), Some(0));
        // The program's side of the terminal, read here the way the program
        // would.
        let path = terminal_path(&session.master).expect("named");
        let open_flags = OFlags::RDONLY | OFlags::NOCTTY | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let mut program =
            std::fs::File::from(rustix::fs::open(path, open_flags, Mode::empty()).expect("opens"));
        // Linux hands a write to the line discipline one beat later, on a
        // worker thread: keys still in flight must count too, or typing paced
        // by the count would push two keys into one read under load.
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
        // Who is reading the terminal: the program at the bottom of its
        // foreground process group — the shell at the prompt, a job it
        // started, or whatever the shell runs for a single command (this `sh`
        // does not exec a lone command, so it stays the group's leader).
        let mut session = spawn(test_detach_helper(), "echo ready; sleep 30").expect("spawns");
        let rx = pump(&session.master);
        let _ = collect_until(&rx, "ready");
        let give_up = Instant::now() + Duration::from_secs(5);
        let mut named = foreground_program(&session.master);
        while named.as_deref() != Some("sleep") && Instant::now() < give_up {
            std::thread::sleep(Duration::from_millis(20));
            named = foreground_program(&session.master);
        }
        assert_eq!(named.as_deref(), Some("sleep"));
        crate::subprocess::kill_process_group(&mut session.child);
        let _ = session.child.wait();
    }

    #[test]
    fn only_output_processing_programs_read_keys() {
        assert!(
            flags(false, false, true).reads_keys(),
            "readline, a menu, `read -n1`"
        );
        assert!(
            !flags(false, false, false).reads_keys(),
            "sudo, ssh or docker relaying another terminal — raw through and through"
        );
        assert!(
            !flags(true, true, true).reads_keys(),
            "a line-reading prompt"
        );
    }

    #[test]
    fn echo_off_line_read_hides_its_input() {
        // sudo, ssh, `read -s`, getpass: a password prompt, and the terminal
        // itself shows it — a program running as another user cannot hide that
        // the way it hides `/proc` files (`docs/tools/interactive-shell.md`).
        assert!(flags(true, false, true).hides_input());
        assert!(!flags(true, true, true).hides_input(), "an ordinary prompt");
        assert!(
            !flags(false, false, true).hides_input(),
            "an editor or a menu turns echo off to draw what it reads itself"
        );
    }

    #[test]
    fn the_session_leads_its_group_and_session() {
        // The ids come from the kernel, not `ps`: macOS's `ps` has no session
        // column (its `sess` is a kernel address, shown as 0).
        let mut session =
            spawn(test_detach_helper(), "echo \"shell=$$ ready\"; read _").expect("spawns");
        let rx = pump(&session.master);
        let out = collect_until(&rx, "ready");
        let shell = out.lines().find_map(|row| {
            row.strip_prefix("shell=")
                .and_then(|rest| rest.split_whitespace().next())
                .and_then(|pid| pid.parse::<u32>().ok())
        });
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
        let _rx = pump(&session.master);
        let status = session.child.wait().expect("waits");
        assert_eq!(status.code(), Some(7));
    }

    #[test]
    fn a_missing_helper_falls_through_to_the_next_tier() {
        // A helper whose file is gone (the binary was replaced mid-rebuild) is
        // a tier that does not exist: the chain moves on — to util-linux's
        // `setsid`, or where there is none (macOS) to the helper that does
        // exist.
        let stale = std::path::PathBuf::from("/definitely/not/a/real/helper");
        let mut tiers = vec![crate::subprocess::DetachTier::HelperReexec(&stale)];
        tiers.extend(crate::subprocess::tty_tiers(test_detach_helper()));
        let mut session = spawn_in(&tiers, "echo ok").expect("spawns");
        let rx = pump(&session.master);
        assert!(collect_until(&rx, "ok").contains("ok"));
        let _ = session.child.wait();
    }

    #[test]
    fn the_environment_names_the_sessions_terminal() {
        let mut command = Command::new("sh");
        for (name, value) in [
            ("TMUX", "/tmp/tmux-0/default,1,0"),
            ("COLUMNS", "80"),
            ("HERDR_PANE_ID", "w1:p3"),
            ("HERDR_SOCKET_PATH", "/run/herdr.sock"),
        ] {
            command.env(name, value);
        }
        apply_terminal_env(&mut command);
        let envs: Vec<(String, Option<String>)> = command
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().into_owned(),
                    value.map(|v| v.to_string_lossy().into_owned()),
                )
            })
            .collect();
        let lookup = |name: &str| {
            envs.iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
        };
        assert_eq!(lookup("TERM"), Some(Some("xterm-256color".to_string())));
        assert_eq!(lookup("PAGER"), Some(Some("cat".to_string())));
        assert_eq!(lookup("GIT_PAGER"), Some(Some("cat".to_string())));
        assert_eq!(lookup("TMUX"), Some(None), "removed, not inherited");
        assert_eq!(lookup("COLUMNS"), Some(None), "a stale size is removed");
        // herdr's pane belongs to the TUI, not to the session: a nested agent
        // must not claim it, nor may `herdr … --current` type into the TUI
        // (`docs/architecture/herdr.md`). herdr itself stays reachable.
        assert_eq!(lookup("HERDR_PANE_ID"), Some(None), "the pane is the TUI's");
        assert_eq!(
            lookup("HERDR_SOCKET_PATH"),
            Some(Some("/run/herdr.sock".to_string())),
            "herdr stays reachable"
        );
    }

    /// An environment made from `pairs`, for [`utf8_locale`].
    fn env(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |asked| {
            pairs
                .iter()
                .find(|(key, _)| *key == asked)
                .map(|(_, value)| (*value).to_string())
        }
    }

    #[test]
    fn a_session_without_utf8_gets_one() {
        // Without it btop refuses to start ("No UTF-8 locale detected!") and
        // ncurses falls back to line-drawing letters — yet the session's
        // terminal is an emulator, which speaks UTF-8 whatever the TUI's
        // terminal does.
        let plain = Some(("LANG", UTF8_LOCALE));
        assert_eq!(utf8_locale(env(&[])), plain);
        assert_eq!(utf8_locale(env(&[("LANG", "")])), plain, "empty is unset");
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
        let cases: [&[(&str, &str)]; 4] = [
            &[("LANG", "en_US.UTF-8")],
            &[("LANG", "de_DE.utf8")],
            &[("LC_CTYPE", "C.UTF-8"), ("LANG", "C")],
            &[("LC_ALL", "fr_FR.UTF-8"), ("LANG", "C")],
        ];
        for pairs in cases {
            let pairs: &'static [(&str, &str)] = pairs;
            assert_eq!(utf8_locale(env(pairs)), None, "{pairs:?}");
        }
    }

    #[test]
    fn the_command_sees_the_session_environment() {
        let mut session =
            spawn(test_detach_helper(), "echo \"[$TERM] [$PAGER]\"; echo END").expect("spawns");
        let out = collect_until(&pump(&session.master), "END");
        let _ = session.child.wait();
        assert!(out.contains("[xterm-256color] [cat]"), "{out:?}");
    }
}
