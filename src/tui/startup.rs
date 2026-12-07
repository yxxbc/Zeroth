//! Resolving the process arguments before the TUI exists (`docs/cli/cli.md`).
//!
//! `--continue` and `--resume {id}` name a conversation to reopen, so they are
//! resolved **here, in cooked mode**: [`resolve_cli`] reads and parses the
//! rollout file itself and hands the loop a [`Startup`] directive that cannot
//! fail. That ordering is the whole point — a bad id, an unreadable file or a
//! `--help` prints to normal stdout/stderr and exits, with no terminal to
//! restore and no TUI flash. The `[PROMPT]` positional rides the directive
//! untouched; the session it goes into is decided here, the turn it starts
//! belongs to `bootstrap` (`Session::submit_startup_prompt`).
//!
//! The argument grammar, the help pages and the colour rule are the pure
//! `cli` module's; this is the resolution (which file, does it parse), the
//! one impure half of the colour decision (is the stream a terminal), and
//! the printing.

use std::io::IsTerminal;
use std::path::PathBuf;
use std::time::Instant;

use zeroth::cli::{self, Cli, HelpPage, HelpStyle, SessionArgs, SessionStart};
use zeroth::headless;
use zeroth::session;

use super::resume::{find_session_by_id, list_sessions, sessions_root};

/// What [`resolve_cli`] hands `run` (`docs/cli/cli.md`): the session to open —
/// or `None` for a fresh one — and the `[PROMPT]` to send into it as its
/// first turn, if one was given.
pub(crate) struct Startup {
    pub(crate) session: Option<StartupSession>,
    pub(crate) prompt: Option<String>,
    /// `--permission-mode`: the run's permission seed, in either kind of run.
    pub(crate) permission_mode: Option<zeroth::permission::PermissionMode>,
    /// `-p`: run headless, reporting this way (`docs/cli/headless.md`) — the
    /// prompt above then already holds what stdin added. `None` is the TUI.
    pub(crate) print: Option<zeroth::cli::PrintOptions>,
    /// The viewport the run asked for: `Some(true)` is `--fullscreen`,
    /// `Some(false)` is `--inline`, `None` leaves it to `ZEROTH_TUI` and then
    /// to [`zeroth::term::DEFAULT_VIEWPORT`] (`docs/ui/full-screen.md`).
    pub(crate) fullscreen: Option<bool>,
}

/// The `--continue`/`--resume` directive — the session to install before the
/// first frame, or the `/resume` picker as the first screen.
pub(crate) enum StartupSession {
    /// `--continue` / `--resume {id}`: the chosen rollout, read + parsed in
    /// `main` (fail-fast), so the in-TUI path cannot fail. Boxed — the
    /// payload dwarfs `Picker` (clippy's large-enum-variant).
    Load(Box<LoadedSession>),
    /// Bare `--resume`: boot into the `/resume` session picker.
    Picker,
}

/// TUI 启动前流式解析完的 rollout 会话，避免把整个文件读入大 `String` 或多次扫描。
pub(crate) struct LoadedSession {
    pub(crate) path: PathBuf,
    pub(crate) parsed: zeroth::session::ParsedSession,
}

/// Parse the process arguments and resolve them to a [`Startup`] directive
/// (`docs/cli/cli.md`). `Err(code)` means "exit now with this status": usage
/// errors are 2 (the clap-shaped `error:` trailer on stderr), resolution
/// failures — nothing to continue, an unknown id, an unreadable file — are
/// 1, and `--help` / `--version` exit 0 after printing. All printing happens
/// here; the TUI never starts on an error path.
pub(crate) fn resolve_cli() -> Result<Startup, i32> {
    let parsed = cli::parse(std::env::args().skip(1)).map_err(|message| {
        let style = help_style(std::io::stderr().is_terminal());
        eprintln!("{}", cli::usage_error(HelpPage::Main, &message, style));
        2
    })?;
    match parsed {
        Cli::Help => {
            println!("{}", cli::help(HelpPage::Main, stdout_style()));
            Err(0)
        }
        // `zeroth update` (docs/ops/update.md): the same print-and-exit path.
        Cli::Update(channel) => Err(super::update_cli::run(channel)),
        Cli::Version => {
            println!("{} {}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"));
            Err(0)
        }
        Cli::Session(SessionArgs {
            start,
            prompt,
            cwd,
            permission_mode,
            print,
            fullscreen,
        }) => {
            let began = Instant::now();
            let batch = print.as_ref().is_some_and(|options| options.jobs.is_some());
            let (session, prompt) =
                prepare(start, prompt, cwd, print.is_some(), batch).map_err(|halt| match halt {
                    Halt::Usage(message) => {
                        let style = help_style(std::io::stderr().is_terminal());
                        eprintln!("{}", cli::usage_error(HelpPage::Main, message, style));
                        2
                    }
                    Halt::Failed(message) => {
                        match &print {
                            // A headless run's failure is its result too: a
                            // script reading JSON meets an error object.
                            Some(options) => super::headless::write(&headless::not_started(
                                options.output_format,
                                &message,
                                began.elapsed(),
                            )),
                            None => eprintln!("{message}"),
                        }
                        1
                    }
                })?;
            Ok(Startup {
                session,
                prompt,
                permission_mode,
                print,
                fullscreen,
            })
        }
    }
}

/// Why a launch stops before it starts — said once, by [`resolve_cli`].
pub(crate) enum Halt {
    /// Nothing sound to run: the usage block, exit 2.
    Usage(&'static str),
    /// Something to say about it, exit 1 — for a headless run in the form
    /// its output format promises.
    Failed(String),
}

/// The working directory, the conversation and — for a headless run — the
/// prompt, resolved in that order, in cooked mode, before anything starts.
fn prepare(
    start: SessionStart,
    prompt: Option<String>,
    cwd: Option<PathBuf>,
    headless: bool,
    batch: bool,
) -> Result<(Option<StartupSession>, Option<String>), Halt> {
    // `-C` first: everything after reads the working directory —
    // `--continue` looks for the newest conversation *there*.
    if let Some(dir) = cwd
        && let Err(err) = std::env::set_current_dir(&dir)
    {
        return Err(Halt::Failed(zeroth::i18n::tui::cannot_run_in(
            &dir.display().to_string(),
            &err.to_string(),
        )));
    }
    let session = resolve_session(start).map_err(Halt::Failed)?;
    // A headless run reads its prompt now, before anything else starts: an
    // argument, stdin, or both (docs/cli/headless.md). A batch reads its
    // prompts from the jobs file, and must not consume stdin the parent may
    // be using.
    let prompt = if headless && !batch {
        Some(super::headless::read_prompt(prompt.as_deref())?)
    } else {
        prompt
    };
    Ok((session, prompt))
}

/// The style for a page written to a stream: the app's colour when the
/// stream is a terminal and the environment allows it, plain text otherwise
/// — a pipe, a log file, `NO_COLOR`, `TERM=dumb` (`docs/cli/cli.md`).
pub(crate) fn help_style(is_terminal: bool) -> HelpStyle {
    let no_color = std::env::var("NO_COLOR").ok();
    let term = std::env::var("TERM").ok();
    if is_terminal && cli::colour_enabled(no_color.as_deref(), term.as_deref()) {
        HelpStyle::Ansi
    } else {
        HelpStyle::Plain
    }
}

/// [`help_style`] for stdout — the `--help` pages' stream.
pub(crate) fn stdout_style() -> HelpStyle {
    help_style(std::io::stdout().is_terminal())
}

/// Resolve a session flag to the directive: `None` for a fresh session, the
/// picker for a bare `--resume`, else the rollout file — found and parsed
/// here, failing fast on stderr with exit 1.
fn resolve_session(start: SessionStart) -> Result<Option<StartupSession>, String> {
    match start {
        SessionStart::Fresh => Ok(None),
        SessionStart::Resume(None) => Ok(Some(StartupSession::Picker)),
        SessionStart::Resume(Some(id)) => {
            let path = find_session_by_id(sessions_root().as_deref(), &id)?;
            // Before booting the TUI: a conversation another process is writing
            // is reported here, where the message is a plain line on stderr, not
            // a toast under a screen the user did not ask for
            // (`docs/state/resume.md`).
            if let Some(pid) = super::lease::SessionLease::occupied_by(&path) {
                return Err(zeroth::i18n::tui::session_open_elsewhere(&pid.to_string()));
            }
            Ok(Some(StartupSession::Load(Box::new(load_rollout(path)?))))
        }
        SessionStart::Continue => {
            // 按项目归属匹配最近更新的会话（优先匹配 Git 项目指纹或项目名，回退到精确 cwd）。
            let cwd = std::env::current_dir().unwrap_or_default();
            let (project_id, project_name) = super::resume::resolve_project_identity(&cwd);
            let root = sessions_root();
            let sessions = list_sessions(root.as_deref(), None);
            match session::latest_for_project(
                &sessions,
                &project_id,
                &project_name,
                &cwd.display().to_string(),
            ) {
                Some(path) => {
                    if let Some(pid) = super::lease::SessionLease::occupied_by(path) {
                        return Err(zeroth::i18n::tui::session_open_elsewhere(&pid.to_string()));
                    }
                    Ok(Some(StartupSession::Load(Box::new(load_rollout(
                        path.to_path_buf(),
                    )?))))
                }
                None => Err(zeroth::i18n::tui::no_conversation_to_continue(
                    &cwd.display().to_string(),
                )),
            }
        }
    }
}

/// Read + parse one rollout file for [`StartupSession::Load`], failing fast
/// with what went wrong — the CLI twin of the picker arm's read, run before
/// the terminal boots so an error never flashes a TUI.
fn load_rollout(path: PathBuf) -> Result<LoadedSession, String> {
    let parsed = session::parse_session_file(&path)
        .map_err(|err| {
            zeroth::i18n::tui::failed_read_session(&path.display().to_string(), &err.to_string())
        })?
        .ok_or_else(|| zeroth::i18n::tui::not_session_file(&path.display().to_string()))?;
    Ok(LoadedSession { path, parsed })
}
