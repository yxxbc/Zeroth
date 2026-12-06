//! Command-line parsing: the half of the CLI that can be tested without a
//! terminal (`docs/cli/cli.md`).
//!
//! The session flags select what a launch opens: `--continue` the newest
//! conversation under the current directory, `--resume <id>` a named one,
//! and a bare `--resume` the interactive picker. A quoted `[PROMPT]` becomes
//! the first turn of whichever conversation is opened. On exit, a session
//! that recorded anything prints the reusable command from [`resume_hint`].
//!
//! Parsing is pure: `argv` (minus `argv[0]`) goes in, a [`Cli`] or a usage
//! message comes out. The same module renders the `--help` page in plain or
//! ANSI form ([`help`], [`HelpStyle`]), wraps a grammar error with its usage
//! block ([`usage_error`]), and decides when colour is allowed
//! ([`colour_enabled`]). Everything with side effects — reading the real
//! environment, checking `IsTerminal`, scanning the sessions directory for a
//! rollout path, printing, exiting — belongs to `tui::startup`, which parses
//! only after the detached-exec hook has had its chance (a helper re-exec
//! must never interpret TUI flags).

use std::num::NonZeroUsize;
use std::path::PathBuf;

use unicode_width::UnicodeWidthStr;

use crate::headless::OutputFormat;
use crate::permission::PermissionMode;
use crate::update::UpdateChannel;

/// What one invocation asked for: a normal session run (also the flagless
/// default), a help or version request, or the `update` subcommand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cli {
    /// Run the interface with these session arguments.
    Session(SessionArgs),
    /// `-h` / `--help`: show the main page.
    Help,
    /// `-V` / `--version`: show the version.
    Version,
    /// `update` in first position: replace this binary with the newest
    /// release when one exists (`docs/ops/update.md`).
    Update(Option<UpdateChannel>),
}

/// Everything a session run needs (`docs/cli/cli.md`): which conversation,
/// its optional opening message, the working directory, the permission
/// posture, whether to print instead of drawing a screen, and which viewport
/// was requested.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionArgs {
    /// The conversation this run opens.
    pub start: SessionStart,
    /// The `[PROMPT]` positional exactly as typed. It seeds a fresh
    /// conversation or continues the one being reopened. The parser rejects
    /// empty prompts and a prompt paired with the bare picker. A print run
    /// without one reads stdin.
    pub prompt: Option<String>,
    /// `-C` / `--cwd`: change here before anything inspects the working
    /// directory, including `--continue`'s search for the newest session.
    pub cwd: Option<PathBuf>,
    /// `--permission-mode`: this run's posture, overriding both
    /// `ZEROTH_PERMISSION_MODE` and the saved project mode. It is never
    /// persisted (`docs/state/permissions.md`).
    pub permission_mode: Option<PermissionMode>,
    /// `-p` / `--print`: print-mode options; `None` means the terminal UI
    /// (`docs/cli/headless.md`).
    pub print: Option<PrintOptions>,
    /// The viewport request, three-valued: `Some(true)` for
    /// `--fullscreen`, `Some(false)` for `--inline`, and `None` when the flag
    /// was absent so `ZEROTH_TUI` and then the default decide
    /// (`docs/ui/full-screen.md`). A bool would conflate "no request" with
    /// "inline".
    pub fullscreen: Option<bool>,
}

/// Flags that only make sense for a print run (`docs/cli/headless.md`);
/// without `-p` the parser rejects each of them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrintOptions {
    /// `--output-format`: the reporting style.
    pub output_format: OutputFormat,
    /// `--max-turns`: cap on the lead agent's model replies for the whole
    /// run; `None` means unlimited.
    pub max_turns: Option<NonZeroUsize>,
    /// `--verbose`: write each step to stderr. Quiet stderr carries only
    /// failures and things needing attention.
    pub verbose: bool,
    /// `--jobs`: a JSONL file whose rows are independent sessions run in
    /// this one process (`docs/cli/batch.md`).
    pub jobs: Option<PathBuf>,
    /// `--concurrency`: upper bound on jobs in flight; `None` uses the batch
    /// runner's default.
    pub concurrency: Option<NonZeroUsize>,
    /// `--out-dir`: write each job's full report to `<dir>/<id>.log`.
    pub out_dir: Option<PathBuf>,
}

/// How a run begins, one variant per session flag.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum SessionStart {
    /// No session flag: start a new conversation.
    #[default]
    Fresh,
    /// `-c` / `--continue`: reopen the newest session for this directory.
    Continue,
    /// `-r` / `--resume [id]`: reopen the named session, or with no id open
    /// the `/resume` picker.
    Resume(Option<String>),
}

// ===== help pages (docs/cli/cli.md) =====

/// The line under the page title: one sentence about what the command does.
/// It intentionally mirrors the shape used by comparable tools ("starts an
/// interactive session by default; ..."), answers "how do I invoke this",
/// and stays under the 80-column limit. Nothing wraps at render time, so the
/// source reads exactly like the printed page.
pub const DESCRIPTION: &str = "\
Starts an interactive session by default; with -p, answers once and exits.";

/// Which help page to render.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelpPage {
    /// The page behind `zeroth --help`.
    Main,
}

/// How a page is coloured. `Plain` produces no escapes at all, which is what
/// pipes, log files and tests see. `Ansi` makes the title and group labels
/// bold cyan (the app's accent), bolds command words and flags, and leaves
/// placeholders like `[PROMPT]` and `[ID]` unstyled. The boundary chooses
/// with [`colour_enabled`] plus `IsTerminal`; both renderings carry the same
/// text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelpStyle {
    Plain,
    Ansi,
}

impl HelpStyle {
    /// Title and group labels.
    fn title(self, text: &str) -> String {
        self.styled("1;36", text)
    }

    /// A command word, flag or subcommand.
    fn keyword(self, text: &str) -> String {
        self.styled("1", text)
    }

    /// The `error:` lead of a usage failure.
    fn failure(self, text: &str) -> String {
        self.styled("1;31", text)
    }

    /// Wrap `text` in `ESC[{sgr}m` … `ESC[0m` under `Ansi`; return it
    /// unchanged under `Plain`. Empty input stays empty either way, since a
    /// bare escape pair is noise that a stripped comparison would notice.
    fn styled(self, sgr: &str, text: &str) -> String {
        match self {
            Self::Ansi if !text.is_empty() => format!("\x1b[{sgr}m{text}\x1b[0m"),
            Self::Ansi | Self::Plain => text.to_string(),
        }
    }
}

/// Indent before each row of a group.
const SECTION_INDENT: usize = 2;
/// Gap between the widest keyword cell and the description column.
const DESC_GAP: usize = 3;
/// Indent that aligns continuation lines under the first `Usage:` form.
const USAGE_INDENT: &str = "       ";

/// All content of one help page; [`help`] turns it into text and nothing
/// prints it directly.
struct PageData {
    /// First line, styled as a title: the product name.
    name: &'static str,
    /// One plain paragraph below the title.
    blurb: &'static str,
    /// `Usage:` forms as `(keyword, tail)`: the keyword is bold, the tail
    /// (placeholders, brackets) is not.
    forms: &'static [(&'static str, &'static str)],
    /// Groups in printing order.
    groups: &'static [Group],
}

/// A labelled set of aligned entries.
struct Group {
    label: &'static str,
    entries: &'static [Entry],
}

/// One `  {word}{tail}   {note}` row. Continuation lines of a multi-line note
/// start at the description column.
struct Entry {
    /// Bold keyword (`-r, --resume`, `update`); empty for a bare positional.
    word: &'static str,
    /// Unstyled suffix next to the keyword (` [ID]`, `[PROMPT]`), with its
    /// leading space when one is wanted.
    tail: &'static str,
    note: &'static str,
}

const MAIN_PAGE_DATA: PageData = PageData {
    name: crate::APP_NAME,
    blurb: DESCRIPTION,
    forms: &[
        ("zeroth", " [OPTIONS] [PROMPT]"),
        ("zeroth -p", " [OPTIONS] [PROMPT]"),
        ("zeroth update", " [--channel <latest|rc|dev>]"),
    ],
    groups: &[
        Group {
            label: "Commands:",
            entries: &[Entry {
                word: "update",
                tail: "",
                note: "Install the newest release over this binary,\n\
                                  if one is out (the checksum-verified installer)",
            }],
        },
        Group {
            label: "Arguments:",
            entries: &[Entry {
                word: "",
                tail: "[PROMPT]",
                note: "First message of a new conversation, or the\n\
                              next of the one --continue/--resume reopens",
            }],
        },
        Group {
            label: "Options:",
            entries: &[
                Entry {
                    word: "-c, --continue",
                    tail: "",
                    note: "Continue the most recent conversation recorded\n\
                                  in this directory",
                },
                Entry {
                    word: "-r, --resume",
                    tail: " [ID]",
                    note: "Resume a conversation by the id the exit hint\n\
                                  prints — or pick it from a list, given no ID",
                },
                Entry {
                    word: "-C, --cwd",
                    tail: " <DIR>",
                    note: "Run in DIR instead of the current directory",
                },
                // A long-only flag lines its `--` up under the others'
                // (clap's four-column pad), so the pad rides the literal.
                Entry {
                    word: "    --permission-mode",
                    tail: " <MODE>",
                    note: "manual, edit, auto or master, for this run only",
                },
                Entry {
                    word: "    --fullscreen",
                    tail: "",
                    note: "Run the terminal UI on the alternate screen\n\
                                  (conversation laid out inside the window;\n\
                                  the default; ZEROTH_TUI=full)",
                },
                Entry {
                    word: "    --inline",
                    tail: "",
                    note: "Keep the conversation in the terminal's own\n\
                                  scrollback instead (ZEROTH_TUI=inline)",
                },
                Entry {
                    word: "-h, --help",
                    tail: "",
                    note: "Print help",
                },
                Entry {
                    word: "-V, --version",
                    tail: "",
                    note: "Print version",
                },
            ],
        },
        // The headless run's own flags (docs/cli/headless.md) — a section of
        // their own, since they mean nothing without -p.
        Group {
            label: "Print mode:",
            entries: &[
                Entry {
                    word: "-p, --print",
                    tail: "",
                    note: "Answer PROMPT (or stdin) with no screen: the\n\
                                  answer on stdout, problems on stderr, then exit",
                },
                Entry {
                    word: "    --output-format",
                    tail: " <FORMAT>",
                    note: "text (the answer), json (one result object) or\n\
                                  stream-json (one event per line)",
                },
                Entry {
                    word: "    --max-turns",
                    tail: " <N>",
                    note: "Stop after N model replies",
                },
                Entry {
                    word: "    --verbose",
                    tail: "",
                    note: "Log each step of the run to stderr",
                },
                Entry {
                    word: "    --jobs",
                    tail: " <FILE>",
                    note: "Run FILE's JSONL jobs as concurrent sessions,\n\
                                  one result object per job on stdout",
                },
                Entry {
                    word: "    --concurrency",
                    tail: " <N>",
                    note: "At most N jobs at once (default 4)",
                },
                Entry {
                    word: "    --out-dir",
                    tail: " <DIR>",
                    note: "Keep each job's full log in DIR/<id>.log",
                },
            ],
        },
    ],
};

impl HelpPage {
    /// The static content behind this page.
    const fn data(self) -> &'static PageData {
        match self {
            Self::Main => &MAIN_PAGE_DATA,
        }
    }
}

/// Render a help page (`docs/cli/cli.md`). Output order: name, blank line,
/// blurb, blank line, the `Usage:` block, then each group separated by a
/// blank line — label first, then one line per entry (with continuation
/// lines when the note wraps). Every keyword cell is padded to the page-wide
/// widest, so descriptions line up in a single column whichever style is
/// used. The result has no trailing newline; the caller uses `println!`.
#[must_use]
pub fn help(page: HelpPage, style: HelpStyle) -> String {
    let page = page.data();
    let mut page_text = style.title(page.name);
    page_text.push_str("\n\n");
    page_text.push_str(page.blurb);
    page_text.push_str("\n\n");
    page_text.push_str(&render_usage(page, style));

    // Width of the widest keyword cell on the whole page, plus the indent;
    // descriptions start there.
    let widest = SECTION_INDENT
        + DESC_GAP
        + page
            .groups
            .iter()
            .flat_map(|group| group.entries)
            .map(|entry| entry.word.width() + entry.tail.width())
            .max()
            .unwrap_or(0);

    for group in page.groups {
        page_text.push_str("\n\n");
        page_text.push_str(&style.title(group.label));
        for entry in group.entries {
            let keyword_end = SECTION_INDENT + entry.word.width() + entry.tail.width();
            for (line_index, line) in entry.note.lines().enumerate() {
                page_text.push('\n');
                if line_index == 0 {
                    page_text.push_str(&" ".repeat(SECTION_INDENT));
                    page_text.push_str(&style.keyword(entry.word));
                    page_text.push_str(entry.tail);
                    page_text.push_str(&" ".repeat(widest - keyword_end));
                } else {
                    page_text.push_str(&" ".repeat(widest));
                }
                page_text.push_str(line);
            }
        }
    }
    page_text
}

/// Only the `Usage:` forms of a page — no title or groups.
fn render_usage(page: &PageData, style: HelpStyle) -> String {
    let mut usage = String::new();
    for (index, (keyword, tail)) in page.forms.iter().enumerate() {
        if index == 0 {
            usage.push_str(&style.title("Usage:"));
            usage.push(' ');
        } else {
            usage.push('\n');
            usage.push_str(USAGE_INDENT);
        }
        usage.push_str(&style.keyword(keyword));
        usage.push_str(tail);
    }
    usage
}

/// The message under a grammar error, in clap's shape: `error: {message}`,
/// a blank line, the page's usage block, a blank line, and the pointer to
/// `--help`. The boundary writes it to stderr and exits 2; `error:` is bold
/// red under [`HelpStyle::Ansi`].
#[must_use]
pub fn usage_error(page: HelpPage, message: &str, style: HelpStyle) -> String {
    format!(
        "{} {message}\n\n{}\n\nFor more information, try '--help'.",
        style.failure("error:"),
        render_usage(page.data(), style)
    )
}

/// Whether colour is acceptable given `NO_COLOR` and `TERM`: colour is on
/// unless `NO_COLOR` is non-empty (<https://no-color.org>) or `TERM=dumb`.
/// The caller also requires the stream to be a terminal; a pipe is plain
/// without consulting this.
#[must_use]
pub fn colour_enabled(no_color: Option<&str>, term: Option<&str>) -> bool {
    no_color.is_none_or(str::is_empty) && term != Some("dumb")
}

// ===== the argument grammar (docs/cli/cli.md) =====

/// Parse just the `update` subcommand's arguments.
fn parse_update_args(mut rest: impl Iterator<Item = String>) -> Result<Cli, String> {
    let Some(first) = rest.next() else {
        return Ok(Cli::Update(None));
    };
    if matches!(first.as_str(), "--help" | "-h") && rest.next().is_none() {
        return Ok(Cli::Help);
    }
    let channel_name = if first == "--channel" {
        rest.next()
            .ok_or("update --channel requires latest, rc, or dev")?
    } else if let Some(attached) = first.strip_prefix("--channel=") {
        attached.to_owned()
    } else {
        return Err(format!("unrecognized update argument: {first}"));
    };
    let channel = UpdateChannel::from_name(&channel_name).ok_or_else(|| {
        format!("invalid update channel '{channel_name}': choose latest, rc, or dev")
    })?;
    if let Some(extra) = rest.next() {
        return Err(format!("unexpected update argument: {extra}"));
    }
    Ok(Cli::Update(Some(channel)))
}

/// Parse process arguments, excluding `argv[0]`.
///
/// Any grammar violation is returned as `Err(message)` — unknown flags, a
/// second positional, a blank prompt, a value where `--continue` takes none,
/// two session flags, a prompt together with the bare picker, a repeated
/// flag, or a print-only flag without `-p`. The boundary renders it through
/// [`usage_error`] and exits 2.
///
/// `--help` and `--version` win wherever they occur before `--`, so
/// `--resume --help` shows help instead of treating `--help` as an id.
/// `--resume` accepts its id attached with `=` or as the next argument, but
/// never takes a following flag as an id. All value-taking flags use the
/// same rule. At most one positional is allowed; `--` ends flag parsing so a
/// prompt may begin with a dash.
pub fn parse<I>(args: I) -> Result<Cli, String>
where
    I: IntoIterator<Item = String>,
{
    let mut begin: Option<SessionStart> = None;
    let mut first_message: Option<String> = None;
    // Print-mode switches and their companions, each accepted once.
    let mut wants_print: Option<()> = None;
    let mut format: Option<OutputFormat> = None;
    let mut turn_cap: Option<NonZeroUsize> = None;
    let mut log_steps: Option<()> = None;
    let mut batch: Option<PathBuf> = None;
    let mut workers: Option<NonZeroUsize> = None;
    let mut log_dir: Option<PathBuf> = None;
    let mut posture: Option<PermissionMode> = None;
    let mut directory: Option<PathBuf> = None;
    let mut screen_flag: Option<()> = None;
    let mut inline_flag: Option<()> = None;

    let mut args = args.into_iter().peekable();
    // `update` is a subcommand only in first position (`docs/ops/update.md`).
    if args.peek().is_some_and(|first| first == "update") {
        args.next();
        return parse_update_args(args);
    }

    while let Some(arg) = args.next() {
        if arg == "--" {
            // Everything after this point is positional; only one is legal.
            for rest in args.by_ref() {
                set_prompt(&mut first_message, rest)?;
            }
            break;
        }
        if !is_option(&arg) {
            set_prompt(&mut first_message, arg)?;
            continue;
        }
        // `--name=value` splits now; a bare option has no attached value.
        let (flag, attached) = match arg.split_once('=') {
            Some((name, value)) => (name.to_string(), Some(value.to_string())),
            None => (arg.clone(), None),
        };
        let chosen = match flag.as_str() {
            "--help" | "-h" => return Ok(Cli::Help),
            "--version" | "-V" => return Ok(Cli::Version),
            "--continue" | "-c" => {
                if attached.is_some() {
                    return Err(format!("{flag} takes no value"));
                }
                SessionStart::Continue
            }
            "--resume" | "-r" => {
                // Prefer the attached id. `--resume=` means "picker" and must
                // not consume the next token. Otherwise take the next token
                // unless it looks like a flag; this is greedy on purpose, so
                // `--resume "fix the bug"` names a session.
                let id = match attached {
                    Some(id) if !id.is_empty() => Some(id),
                    Some(_) => None,
                    None => args.next_if(|next| !next.starts_with('-')),
                };
                SessionStart::Resume(id)
            }
            "--print" | "-p" => {
                if attached.is_some() {
                    return Err(format!("{flag} takes no value"));
                }
                single_use(&mut wants_print, (), "--print")?;
                continue;
            }
            "--verbose" => {
                if attached.is_some() {
                    return Err(format!("{flag} takes no value"));
                }
                single_use(&mut log_steps, (), "--verbose")?;
                continue;
            }
            "--fullscreen" => {
                if attached.is_some() {
                    return Err(format!("{flag} takes no value"));
                }
                single_use(&mut screen_flag, (), "--fullscreen")?;
                continue;
            }
            // `--inline` spells out the non-default viewport; accepting it
            // lets a script pin the mode that will one day become the default
            // (`docs/ui/full-screen.md`).
            "--inline" => {
                if attached.is_some() {
                    return Err(format!("{flag} takes no value"));
                }
                single_use(&mut inline_flag, (), "--inline")?;
                continue;
            }
            "--output-format" => {
                let raw = value_of(&flag, attached, &mut args)?;
                let parsed = OutputFormat::parse(&raw).ok_or_else(|| {
                    format!("invalid --output-format \"{raw}\" (use text, json or stream-json)")
                })?;
                single_use(&mut format, parsed, "--output-format")?;
                continue;
            }
            "--max-turns" => {
                let raw = value_of(&flag, attached, &mut args)?;
                let cap = raw
                    .parse::<usize>()
                    .ok()
                    .and_then(NonZeroUsize::new)
                    .ok_or_else(|| {
                        format!(
                            "--max-turns needs a number of model replies above 0, not \"{raw}\""
                        )
                    })?;
                single_use(&mut turn_cap, cap, "--max-turns")?;
                continue;
            }
            "--jobs" => {
                let raw = value_of(&flag, attached, &mut args)?;
                single_use(&mut batch, PathBuf::from(raw), "--jobs")?;
                continue;
            }
            "--concurrency" => {
                let raw = value_of(&flag, attached, &mut args)?;
                let parsed = raw
                    .parse::<usize>()
                    .ok()
                    .and_then(NonZeroUsize::new)
                    .ok_or_else(|| {
                        format!("--concurrency needs a number of jobs above 0, not \"{raw}\"")
                    })?;
                single_use(&mut workers, parsed, "--concurrency")?;
                continue;
            }
            "--out-dir" => {
                let raw = value_of(&flag, attached, &mut args)?;
                single_use(&mut log_dir, PathBuf::from(raw), "--out-dir")?;
                continue;
            }
            "--permission-mode" => {
                let raw = value_of(&flag, attached, &mut args)?;
                let parsed = PermissionMode::parse(&raw).ok_or_else(|| {
                    format!(
                        "invalid --permission-mode \"{raw}\" (use manual, edit, auto or master)"
                    )
                })?;
                single_use(&mut posture, parsed, "--permission-mode")?;
                continue;
            }
            "--cwd" | "-C" => {
                let raw = value_of(&flag, attached, &mut args)?;
                single_use(&mut directory, PathBuf::from(raw), "--cwd")?;
                continue;
            }
            _ => return Err(format!("unrecognized argument: {arg}")),
        };
        if begin.replace(chosen).is_some() {
            return Err("pass at most one of --continue / --resume".to_string());
        }
    }

    let begin = begin.unwrap_or(SessionStart::Fresh);

    // Batch-only companions cannot stand without the batch file.
    if workers.is_some() && batch.is_none() {
        return Err("--concurrency needs --jobs <FILE>".to_string());
    }
    if log_dir.is_some() && batch.is_none() {
        return Err("--out-dir needs --jobs <FILE>".to_string());
    }
    // A batch starts fresh jobs from the file, so neither a positional prompt
    // nor a session to reopen has anywhere to go.
    if batch.is_some() {
        if first_message.is_some() {
            return Err("--jobs takes its prompts from the file, not [PROMPT]".to_string());
        }
        if begin != SessionStart::Fresh {
            return Err(
                "--jobs starts fresh sessions: --continue / --resume can't be used".to_string(),
            );
        }
    }

    let print = if wants_print.is_some() {
        Some(PrintOptions {
            output_format: format.unwrap_or_default(),
            max_turns: turn_cap,
            verbose: log_steps.is_some(),
            jobs: batch,
            concurrency: workers,
            out_dir: log_dir,
        })
    } else {
        // Print-only flags are refused on a screen run rather than ignored.
        if format.is_some() {
            return Err("--output-format needs --print (-p)".to_string());
        }
        if turn_cap.is_some() {
            return Err("--max-turns needs --print (-p)".to_string());
        }
        if log_steps.is_some() {
            return Err("--verbose needs --print (-p)".to_string());
        }
        if batch.is_some() {
            return Err("--jobs needs --print (-p)".to_string());
        }
        if workers.is_some() {
            return Err("--concurrency needs --jobs <FILE>".to_string());
        }
        if log_dir.is_some() {
            return Err("--out-dir needs --jobs <FILE>".to_string());
        }
        None
    };

    // The picker needs a screen; print mode must name its session.
    if print.is_some() && begin == SessionStart::Resume(None) {
        return Err(
            "--print can't open the session picker: name the session with --resume <ID>, \
             or use --continue"
                .to_string(),
        );
    }
    // A prompt behind the picker would have no defined fate on Esc, so the
    // grammar refuses it early.
    if first_message.is_some() && begin == SessionStart::Resume(None) {
        return Err(
            "--resume needs a session id to send a prompt into (or use --continue)".to_string(),
        );
    }
    // Screen ownership is a UI mode; it cannot combine with print.
    if screen_flag.is_some() && print.is_some() {
        return Err("--fullscreen needs the terminal UI (not --print)".to_string());
    }
    // Two different viewport requests cannot both be honoured.
    if screen_flag.is_some() && inline_flag.is_some() {
        return Err("--fullscreen and --inline name two different viewports".to_string());
    }

    Ok(Cli::Session(SessionArgs {
        start: begin,
        prompt: first_message,
        cwd: directory,
        permission_mode: posture,
        print,
        fullscreen: if screen_flag.is_some() {
            Some(true)
        } else {
            inline_flag.is_some().then_some(false)
        },
    }))
}

/// Store into a flag slot, refusing a second write. `name` is the long form,
/// regardless of which spelling the user typed.
fn single_use<T>(slot: &mut Option<T>, value: T, name: &str) -> Result<(), String> {
    if slot.replace(value).is_some() {
        return Err(format!("{name} was given more than once"));
    }
    Ok(())
}

/// Whether the token is a flag: a dash followed by at least one more byte. A
/// lone `-` is a positional (and conventionally means stdin).
fn is_option(arg: &str) -> bool {
    arg.starts_with('-') && arg.len() > 1
}

/// Record the single `[PROMPT]`. A second positional gets an error with the
/// quoting hint instead of being merged, because the shell would otherwise
/// split `zeroth write a -c program` and turn `-c` into `--continue`.
fn set_prompt(slot: &mut Option<String>, arg: String) -> Result<(), String> {
    if slot.is_some() {
        return Err(format!(
            "unexpected argument: {arg} (quote the prompt so the shell passes it as one argument)"
        ));
    }
    if arg.trim().is_empty() {
        return Err("the prompt is empty".to_string());
    }
    *slot = Some(arg);
    Ok(())
}

/// Read a value-taking flag's value: the `=`-attached part if present,
/// otherwise the next argument when it does not look like a flag. Empty is
/// treated as missing, so `--cwd=` never reaches for the next token.
fn value_of<I>(
    flag: &str,
    attached: Option<String>,
    rest: &mut std::iter::Peekable<I>,
) -> Result<String, String>
where
    I: Iterator<Item = String>,
{
    let value = attached.unwrap_or_else(|| {
        rest.next_if(|next| !next.starts_with('-'))
            .unwrap_or_default()
    });
    if value.is_empty() {
        return Err(format!("{flag} needs a value"));
    }
    Ok(value)
}

/// The two-line hint printed after restoring the terminal when a quit left a
/// recorded conversation behind (`docs/cli/cli.md`):
///
/// ```text
/// Resume this session with:
/// zeroth --resume 18a9f2c33d41e5b6-1a2b
/// ```
#[must_use]
pub fn resume_hint(bin: &str, session_id: &str) -> String {
    format!("Resume this session with:\n{bin} --resume {session_id}")
}

/// The message for a launch with no usable terminal — no tty at all (cron,
/// CI, a pipe) or one that did not answer the cursor query
/// (`docs/cli/headless.md`). The cause is echoed verbatim, then print mode is
/// suggested: it needs no terminal, but switching automatically would run
/// something nobody can approve.
///
/// ```text
/// error: could not start the interface: No such device or address (os error 6)
/// It needs a terminal; to run without one (cron, CI, a script), use print mode:
/// zeroth -p "your prompt"
/// ```
#[must_use]
pub fn no_terminal_error(bin: &str, cause: &str) -> String {
    format!(
        "error: could not start the interface: {cause}\n\
         It needs a terminal; to run without one (cron, CI, a script), use print mode:\n\
         {bin} -p \"your prompt\""
    )
}

/// The program name for the exit hint: the basename of `argv[0]`, so a
/// renamed or symlinked install echoes its actual name, falling back to
/// `zeroth` when `argv[0]` is missing or empty.
#[must_use]
pub fn bin_name(arg0: Option<&str>) -> String {
    arg0.map(std::path::Path::new)
        .and_then(std::path::Path::file_name)
        .and_then(std::ffi::OsStr::to_str)
        .filter(|name| !name.is_empty())
        .map_or_else(|| "zeroth".to_string(), str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parse a slice of literal arguments.
    fn cli(args: &[&str]) -> Result<Cli, String> {
        parse(args.iter().map(|s| (*s).to_string()))
    }

    /// The expected TUI shape for a start mode and prompt.
    fn tui(start: SessionStart, prompt: Option<&str>) -> Result<Cli, String> {
        Ok(Cli::Session(SessionArgs {
            start,
            prompt: prompt.map(str::to_string),
            ..SessionArgs::default()
        }))
    }

    /// Wrap already-built session arguments as a successful parse.
    fn ok(args: SessionArgs) -> Result<Cli, String> {
        Ok(Cli::Session(args))
    }

    /// The expected headless shape for a prompt and print options.
    fn headless(prompt: Option<&str>, options: PrintOptions) -> Result<Cli, String> {
        ok(SessionArgs {
            prompt: prompt.map(str::to_string),
            print: Some(options),
            ..SessionArgs::default()
        })
    }

    #[test]
    fn no_args_means_a_fresh_run() {
        assert_eq!(cli(&[]), tui(SessionStart::Fresh, None));
    }

    #[test]
    fn continue_accepts_both_spellings() {
        assert_eq!(cli(&["--continue"]), tui(SessionStart::Continue, None));
        assert_eq!(cli(&["-c"]), tui(SessionStart::Continue, None));
    }

    #[test]
    fn bare_resume_opens_the_picker() {
        let picker = tui(SessionStart::Resume(None), None);
        assert_eq!(cli(&["--resume"]), picker);
        assert_eq!(cli(&["-r"]), picker);
        // `--resume=` carries an empty attached id: still the picker, never a
        // search for the session named "".
        assert_eq!(cli(&["--resume="]), picker);
    }

    #[test]
    fn resume_accepts_an_id_in_three_positions() {
        let want = tui(SessionStart::Resume(Some("18a9f2c3-1a2b".into())), None);
        assert_eq!(cli(&["--resume", "18a9f2c3-1a2b"]), want);
        assert_eq!(cli(&["--resume=18a9f2c3-1a2b"]), want);
        assert_eq!(cli(&["-r", "18a9f2c3-1a2b"]), want);
    }

    #[test]
    fn resume_does_not_swallow_a_following_flag() {
        // `--resume --help` asks for help about resume; it is not a session
        // whose id happens to be "--help".
        assert_eq!(cli(&["--resume", "--help"]), Ok(Cli::Help));
    }

    #[test]
    fn help_and_version_win_anywhere_on_the_line() {
        for args in [
            &["--help"][..],
            &["-h"],
            &["-p", "--help", "x"],
            &["x", "--help"],
            &["--help=1"],
        ] {
            assert_eq!(cli(args), Ok(Cli::Help), "{args:?}");
        }
        for args in [
            &["--version"][..],
            &["-V"],
            &["--version=1"],
            &["--resume", "-V"],
        ] {
            assert_eq!(cli(args), Ok(Cli::Version), "{args:?}");
        }
    }

    #[test]
    fn an_unknown_flag_is_named_in_the_error() {
        for args in [&["--frobnicate"][..], &["-Z"], &["--print", "--nope", "x"]] {
            let err = cli(args).expect_err("must fail");
            assert!(
                err.starts_with("unrecognized argument: "),
                "{args:?}: {err}"
            );
        }
        let err = cli(&["--frobnicate"]).expect_err("must fail");
        assert!(err.contains("--frobnicate"), "{err}");
    }

    #[test]
    fn continue_never_takes_a_value() {
        for args in [&["--continue=1"][..], &["-c=1"]] {
            let err = cli(args).expect_err("no value allowed");
            assert!(err.contains("no value"), "{args:?}: {err}");
        }
    }

    #[test]
    fn session_flags_are_exclusive() {
        for args in [
            &["-c", "-r"][..],
            &["-r", "--continue"],
            &["--resume=", "-c"],
        ] {
            let err = cli(args).expect_err("must fail");
            assert!(
                err.contains("--continue") && err.contains("--resume"),
                "{args:?}: {err}"
            );
        }
    }

    #[test]
    fn a_positional_starts_a_fresh_session_prompt() {
        assert_eq!(
            cli(&["hello world"]),
            tui(SessionStart::Fresh, Some("hello world"))
        );
    }

    #[test]
    fn mcp_is_a_prompt_not_a_subcommand() {
        assert_eq!(cli(&["mcp"]), tui(SessionStart::Fresh, Some("mcp")));
    }

    #[test]
    fn the_prompt_may_sit_before_or_after_a_session_flag() {
        for args in [
            &["-c", "next"][..],
            &["next", "-c"],
            &["--continue", "next"],
            &["next", "--continue"],
        ] {
            assert_eq!(
                cli(args),
                tui(SessionStart::Continue, Some("next")),
                "{args:?}"
            );
        }
        for args in [
            &["-r", "id", "next"][..],
            &["next", "-r", "id"],
            &["--resume", "id", "next"],
            &["next", "--resume", "id"],
            &["--resume=id", "next"],
            &["next", "--resume=id"],
        ] {
            assert_eq!(
                cli(args),
                tui(SessionStart::Resume(Some("id".into())), Some("next")),
                "{args:?}"
            );
        }
    }

    #[test]
    fn a_second_positional_reports_the_quote_hint() {
        let err = cli(&["one", "two"]).expect_err("two positionals");
        assert!(
            err.contains("one two") || err.contains("unexpected argument"),
            "{err}"
        );
        assert!(err.contains("quote the prompt"), "{err}");
    }

    #[test]
    fn a_blank_prompt_is_refused() {
        for args in [&[""][..], &["   "], &["-c", " "]] {
            let err = cli(args).expect_err("blank");
            assert!(err.contains("prompt is empty"), "{args:?}: {err}");
        }
    }

    #[test]
    fn a_prompt_with_the_bare_picker_is_refused() {
        let err = cli(&["fix it", "--resume"]).expect_err("picker + prompt");
        assert!(
            err.contains("--resume") && err.contains("session id") && err.contains("--continue"),
            "{err}"
        );
        let err = cli(&["--resume=", "fix it"]).expect_err("picker + prompt");
        assert!(err.contains("--resume"), "{err}");
    }

    #[test]
    fn a_double_dash_lets_a_dash_leading_prompt_through() {
        assert_eq!(
            cli(&["--", "-v is not a flag here"]),
            tui(SessionStart::Fresh, Some("-v is not a flag here"))
        );
        assert_eq!(
            cli(&["-c", "--", "--continue"]),
            tui(SessionStart::Continue, Some("--continue"))
        );
        assert_eq!(
            cli(&["--", "--help"]),
            tui(SessionStart::Fresh, Some("--help"))
        );
    }

    #[test]
    fn a_resume_argument_is_greedily_an_id() {
        // `--resume "fix the bug"` is read as an id and fails at resolution;
        // the prompt of a reopened session comes after the id.
        assert_eq!(
            cli(&["--resume", "fix the bug"]),
            tui(SessionStart::Resume(Some("fix the bug".into())), None)
        );
    }

    #[test]
    fn print_defaults_to_text_output() {
        let want = headless(Some("Reply with OK"), PrintOptions::default());
        assert_eq!(cli(&["-p", "Reply with OK"]), want);
        assert_eq!(cli(&["--print", "Reply with OK"]), want);
        // `-p` is a switch: the prompt can precede it.
        assert_eq!(cli(&["Reply with OK", "-p"]), want);
        assert_eq!(
            PrintOptions::default().output_format,
            OutputFormat::Text,
            "text is the default format"
        );
    }

    #[test]
    fn print_without_a_prompt_reads_stdin() {
        assert_eq!(cli(&["-p"]), headless(None, PrintOptions::default()));
        // A lone `-` is a positional the boundary treats as stdin.
        assert_eq!(
            cli(&["-p", "-"]),
            headless(Some("-"), PrintOptions::default())
        );
    }

    #[test]
    fn print_rejects_a_value() {
        let err = cli(&["--print=yes", "x"]).expect_err("value on --print");
        assert!(err.contains("--print") && err.contains("no value"), "{err}");
    }

    #[test]
    fn inline_opts_out_and_viewports_are_exclusive() {
        // No flag means no viewport request at all; the default lives in
        // `term::DEFAULT_VIEWPORT`, resolved by main.
        let Ok(Cli::Session(args)) = cli(&["x"]) else {
            panic!("a session run parses");
        };
        assert_eq!(args.fullscreen, None, "a bare run asks for no viewport");

        let Ok(Cli::Session(args)) = cli(&["--inline", "x"]) else {
            panic!("--inline parses: {:?}", cli(&["--inline", "x"]).err());
        };
        assert_eq!(args.fullscreen, Some(false), "inline is not screen mode");

        let err = cli(&["--fullscreen", "--inline", "x"]).expect_err("contradictory");
        assert!(
            err.contains("--fullscreen") && err.contains("--inline"),
            "{err}"
        );
        assert!(cli(&["--inline=1", "x"]).is_err());
        assert!(cli(&["--inline", "--inline", "x"]).is_err());
    }

    #[test]
    fn fullscreen_belongs_to_the_tui_and_refuses_print() {
        let Ok(Cli::Session(args)) = cli(&["--fullscreen", "x"]) else {
            panic!("--fullscreen parses as a session run");
        };
        assert_eq!(args.fullscreen, Some(true));
        assert_eq!(args.prompt.as_deref(), Some("x"));
        assert!(matches!(
            cli(&["--fullscreen"]),
            Ok(Cli::Session(SessionArgs {
                fullscreen: Some(true),
                ..
            }))
        ));
        let err = cli(&["-p", "--fullscreen", "x"]).expect_err("headless has no screen");
        assert!(
            err.contains("--fullscreen") && err.contains("--print"),
            "{err}"
        );
        let err = cli(&["--fullscreen=1"]).expect_err("a value on --fullscreen");
        assert!(
            err.contains("--fullscreen") && err.contains("no value"),
            "{err}"
        );
        let err = cli(&["--fullscreen", "--fullscreen"]).expect_err("twice");
        assert!(err.contains("more than once"), "{err}");
    }

    #[test]
    fn verbose_logs_each_step_of_a_print_run() {
        let verbose = headless(
            Some("x"),
            PrintOptions {
                verbose: true,
                ..PrintOptions::default()
            },
        );
        assert_eq!(cli(&["-p", "--verbose", "x"]), verbose);
        assert_eq!(cli(&["x", "--verbose", "-p"]), verbose);
        assert_eq!(
            cli(&["-p", "x"]),
            headless(Some("x"), PrintOptions::default())
        );
        let err = cli(&["--verbose=yes", "-p", "x"]).expect_err("a value");
        assert!(
            err.contains("--verbose") && err.contains("no value"),
            "{err}"
        );
        let err = cli(&["-p", "--verbose", "--verbose", "x"]).expect_err("twice");
        assert!(err.contains("more than once"), "{err}");
    }

    #[test]
    fn jobs_read_prompts_from_a_file_with_a_bounded_pool() {
        let want = headless(
            None,
            PrintOptions {
                jobs: Some(PathBuf::from("jobs.jsonl")),
                concurrency: NonZeroUsize::new(8),
                out_dir: Some(PathBuf::from("logs")),
                ..PrintOptions::default()
            },
        );
        assert_eq!(
            cli(&[
                "-p",
                "--jobs",
                "jobs.jsonl",
                "--concurrency",
                "8",
                "--out-dir",
                "logs"
            ]),
            want
        );
        assert_eq!(
            cli(&[
                "-p",
                "--jobs=jobs.jsonl",
                "--concurrency=8",
                "--out-dir=logs"
            ]),
            want
        );

        let err = cli(&["--jobs", "jobs.jsonl"]).expect_err("needs -p");
        assert!(err.contains("--jobs needs --print"), "{err}");
        let err = cli(&["-p", "--concurrency", "2"]).expect_err("needs jobs");
        assert!(err.contains("--concurrency needs --jobs"), "{err}");
        let err = cli(&["-p", "--out-dir", "logs"]).expect_err("needs jobs");
        assert!(err.contains("--out-dir needs --jobs"), "{err}");
        let err = cli(&["-p", "--jobs", "j", "prompt"]).expect_err("no positional prompt");
        assert!(err.contains("takes its prompts from the file"), "{err}");
        let err = cli(&["-p", "--jobs", "j", "--continue"]).expect_err("no session");
        assert!(err.contains("fresh sessions"), "{err}");
        let err = cli(&["-p", "--jobs", "j", "--concurrency", "0"]).expect_err("zero");
        assert!(err.contains("above 0"), "{err}");
    }

    #[test]
    fn every_output_format_parses_separately_or_attached() {
        for format in OutputFormat::ALL {
            let want = headless(
                Some("x"),
                PrintOptions {
                    output_format: format,
                    ..PrintOptions::default()
                },
            );
            assert_eq!(cli(&["-p", "--output-format", format.label(), "x"]), want);
            let attached = format!("--output-format={}", format.label());
            assert_eq!(cli(&["x", &attached, "-p"]), want);
        }
    }

    #[test]
    fn an_unknown_output_format_lists_the_choices() {
        let err = cli(&["-p", "--output-format", "xml", "x"]).expect_err("xml");
        assert!(
            err.contains("\"xml\"") && err.contains("text, json or stream-json"),
            "{err}"
        );
    }

    #[test]
    fn a_missing_value_for_a_value_flag_is_a_usage_error() {
        for args in [
            &["-p", "--output-format"][..],
            &["-p", "--output-format="],
            &["-p", "--output-format", "--max-turns", "3"],
            &["-p", "--max-turns"],
            &["--permission-mode"],
            &["-C"],
            &["--cwd="],
        ] {
            let err = cli(args).expect_err("a missing value");
            assert!(err.contains("needs a value"), "{args:?}: {err}");
        }
    }

    #[test]
    fn max_turns_accepts_a_positive_count() {
        let want = |n: usize| {
            headless(
                Some("x"),
                PrintOptions {
                    max_turns: NonZeroUsize::new(n),
                    ..PrintOptions::default()
                },
            )
        };
        assert_eq!(cli(&["-p", "--max-turns", "5", "x"]), want(5));
        assert_eq!(cli(&["-p", "--max-turns=12", "x"]), want(12));
    }

    #[test]
    fn max_turns_refuses_zero_and_non_counts() {
        for value in ["0", "many", "2.5", "-3"] {
            let attached = format!("--max-turns={value}");
            let err = cli(&["-p", &attached, "x"]).expect_err("not a count");
            assert!(
                err.contains("--max-turns") && err.contains(value),
                "{value}: {err}"
            );
        }
    }

    #[test]
    fn print_only_flags_demand_print() {
        for args in [
            &["--output-format", "json", "x"][..],
            &["--max-turns", "3", "x"],
            &["-c", "--output-format=stream-json"],
            &["--verbose", "x"],
        ] {
            let err = cli(args).expect_err("a headless flag without -p");
            assert!(err.contains("needs --print"), "{args:?}: {err}");
        }
    }

    #[test]
    fn permission_mode_seeds_both_kinds_of_run() {
        for mode in [
            PermissionMode::Manual,
            PermissionMode::Edit,
            PermissionMode::Auto,
            PermissionMode::Master,
        ] {
            assert_eq!(
                cli(&["--permission-mode", mode.label()]),
                ok(SessionArgs {
                    permission_mode: Some(mode),
                    ..SessionArgs::default()
                })
            );
            let attached = format!("--permission-mode={}", mode.label());
            assert_eq!(
                cli(&["-p", &attached, "x"]),
                ok(SessionArgs {
                    prompt: Some("x".into()),
                    permission_mode: Some(mode),
                    print: Some(PrintOptions::default()),
                    ..SessionArgs::default()
                })
            );
        }
    }

    #[test]
    fn an_unknown_permission_mode_lists_the_choices() {
        let err = cli(&["--permission-mode", "yolo"]).expect_err("yolo");
        assert!(
            err.contains("\"yolo\"") && err.contains("manual, edit, auto or master"),
            "{err}"
        );
    }

    #[test]
    fn cwd_accepts_short_long_or_attached_in_either_run() {
        let want = |print: Option<PrintOptions>| {
            ok(SessionArgs {
                cwd: Some(PathBuf::from("/srv/repo")),
                print,
                ..SessionArgs::default()
            })
        };
        assert_eq!(cli(&["-C", "/srv/repo"]), want(None));
        assert_eq!(cli(&["--cwd", "/srv/repo"]), want(None));
        assert_eq!(cli(&["--cwd=/srv/repo"]), want(None));
        assert_eq!(
            cli(&["-p", "-C", "/srv/repo"]),
            want(Some(PrintOptions::default()))
        );
        // `-C` names the directory; `-c` still means --continue.
        assert_eq!(
            cli(&["-c", "-C", "/srv/repo"]),
            ok(SessionArgs {
                start: SessionStart::Continue,
                cwd: Some(PathBuf::from("/srv/repo")),
                ..SessionArgs::default()
            })
        );
    }

    #[test]
    fn repeating_a_flag_is_a_usage_error() {
        for args in [
            &["-p", "-p", "x"][..],
            &["-p", "--print", "x"],
            &["-C", "a", "--cwd", "b"],
            &["--permission-mode", "auto", "--permission-mode=master"],
            &["-p", "--output-format", "json", "--output-format", "text"],
            &["-p", "--max-turns", "1", "--max-turns=2"],
        ] {
            let err = cli(args).expect_err("twice");
            assert!(err.contains("more than once"), "{args:?}: {err}");
        }
    }

    #[test]
    fn printing_with_the_bare_picker_is_refused() {
        for args in [&["-p", "--resume"][..], &["-r", "-p"], &["--resume=", "-p"]] {
            let err = cli(args).expect_err("the picker headless");
            assert!(
                err.contains("--resume") && err.contains("--continue"),
                "{args:?}: {err}"
            );
        }
    }

    #[test]
    fn printing_sends_the_prompt_into_a_reopened_session() {
        assert_eq!(
            cli(&["-p", "-c", "and the docs"]),
            ok(SessionArgs {
                start: SessionStart::Continue,
                prompt: Some("and the docs".into()),
                print: Some(PrintOptions::default()),
                ..SessionArgs::default()
            })
        );
        assert_eq!(
            cli(&["--resume", "18a9f2c3-1a2b", "-p"]),
            ok(SessionArgs {
                start: SessionStart::Resume(Some("18a9f2c3-1a2b".into())),
                print: Some(PrintOptions::default()),
                ..SessionArgs::default()
            })
        );
    }

    #[test]
    fn the_resume_hint_is_two_lines_of_command() {
        assert_eq!(
            resume_hint("zeroth", "18a9f2c3-1a2b"),
            "Resume this session with:\nzeroth --resume 18a9f2c3-1a2b",
        );
    }

    #[test]
    fn the_no_terminal_error_keeps_the_cause_and_names_print_mode() {
        assert_eq!(
            no_terminal_error("az", "No such device or address (os error 6)"),
            "error: could not start the interface: No such device or address (os error 6)\n\
             It needs a terminal; to run without one (cron, CI, a script), use print mode:\n\
             az -p \"your prompt\"",
        );
    }

    #[test]
    fn bin_name_takes_the_basename_or_falls_back() {
        assert_eq!(bin_name(Some("target/debug/zeroth")), "zeroth");
        assert_eq!(bin_name(Some("/usr/local/bin/zeroth")), "zeroth");
        assert_eq!(bin_name(Some("az")), "az");
        assert_eq!(bin_name(Some("")), "zeroth");
        assert_eq!(bin_name(None), "zeroth");
    }

    /// What a pipe receives from `--help`, byte for byte.
    const MAIN_PAGE: &str = "\
Zeroth

Starts an interactive session by default; with -p, answers once and exits.

Usage: zeroth [OPTIONS] [PROMPT]
       zeroth -p [OPTIONS] [PROMPT]
       zeroth update [--channel <latest|rc|dev>]

Commands:
  update                         Install the newest release over this binary,
                                 if one is out (the checksum-verified installer)

Arguments:
  [PROMPT]                       First message of a new conversation, or the
                                 next of the one --continue/--resume reopens

Options:
  -c, --continue                 Continue the most recent conversation recorded
                                 in this directory
  -r, --resume [ID]              Resume a conversation by the id the exit hint
                                 prints — or pick it from a list, given no ID
  -C, --cwd <DIR>                Run in DIR instead of the current directory
      --permission-mode <MODE>   manual, edit, auto or master, for this run only
      --fullscreen               Run the terminal UI on the alternate screen
                                 (conversation laid out inside the window;
                                 the default; ZEROTH_TUI=full)
      --inline                   Keep the conversation in the terminal's own
                                 scrollback instead (ZEROTH_TUI=inline)
  -h, --help                     Print help
  -V, --version                  Print version

Print mode:
  -p, --print                    Answer PROMPT (or stdin) with no screen: the
                                 answer on stdout, problems on stderr, then exit
      --output-format <FORMAT>   text (the answer), json (one result object) or
                                 stream-json (one event per line)
      --max-turns <N>            Stop after N model replies
      --verbose                  Log each step of the run to stderr
      --jobs <FILE>              Run FILE's JSONL jobs as concurrent sessions,
                                 one result object per job on stdout
      --concurrency <N>          At most N jobs at once (default 4)
      --out-dir <DIR>            Keep each job's full log in DIR/<id>.log";

    /// Remove every `ESC[…m` sequence.
    fn drop_sgr(text: &str) -> String {
        let mut plain = String::new();
        let mut tail = text;
        while let Some(mark) = tail.find("\x1b[") {
            plain.push_str(&tail[..mark]);
            let after = &tail[mark + 2..];
            let stop = after.find('m').expect("a closed SGR sequence");
            tail = &after[stop + 1..];
        }
        plain.push_str(tail);
        plain
    }

    #[test]
    fn the_plain_page_is_the_documented_text() {
        assert_eq!(help(HelpPage::Main, HelpStyle::Plain), MAIN_PAGE);
    }

    #[test]
    fn the_page_begins_with_the_product_name() {
        let page = help(HelpPage::Main, HelpStyle::Plain);
        assert_eq!(page.lines().next(), Some(crate::APP_NAME));
        assert!(page.contains("\nUsage: zeroth "), "{page}");
    }

    #[test]
    fn help_stays_within_eighty_columns_and_has_no_trailing_space() {
        use unicode_width::UnicodeWidthStr;
        for line in help(HelpPage::Main, HelpStyle::Plain).lines() {
            assert!(line.width() <= 80, "{line:?}");
            assert_eq!(line.trim_end(), line, "{line:?}");
        }
    }

    #[test]
    fn stripping_ansi_returns_the_plain_page() {
        let styled = help(HelpPage::Main, HelpStyle::Ansi);
        let plain = help(HelpPage::Main, HelpStyle::Plain);
        assert_ne!(styled, plain, "the main page is dressed");
        assert_eq!(drop_sgr(&styled), plain);
    }

    #[test]
    fn ansi_styles_the_title_headings_and_keywords() {
        let styled = help(HelpPage::Main, HelpStyle::Ansi);
        let heading = |text: &str| format!("\x1b[1;36m{text}\x1b[0m");
        assert!(styled.starts_with(&heading("Zeroth")), "{styled}");
        for h in ["Usage:", "Commands:", "Arguments:", "Options:"] {
            assert!(
                styled.contains(&heading(h)),
                "{h} styled as a heading:\n{styled}"
            );
        }
        assert!(
            styled.contains("\x1b[1mzeroth\x1b[0m [OPTIONS] [PROMPT]"),
            "{styled}"
        );
        assert!(styled.contains("\x1b[1mzeroth update\x1b[0m"), "{styled}");
        assert!(
            styled.contains("\x1b[1m-r, --resume\x1b[0m [ID]              Resume"),
            "{styled}"
        );
        assert!(
            styled.contains("\n  [PROMPT]                       First"),
            "{styled}"
        );
        assert!(styled.contains("\x1b[1;36mPrint mode:\x1b[0m"), "{styled}");
        assert!(
            styled.contains("\x1b[1mzeroth -p\x1b[0m [OPTIONS] [PROMPT]"),
            "{styled}"
        );
        assert!(
            styled.contains("\x1b[1m    --max-turns\x1b[0m <N>"),
            "{styled}"
        );
        assert!(!styled.contains("\x1b[1m[PROMPT]"), "{styled}");
        assert!(!styled.contains("\x1b[1m\x1b[0m"), "{styled}");
    }

    #[test]
    fn usage_errors_show_the_error_the_usage_and_the_help_pointer() {
        let text = usage_error(
            HelpPage::Main,
            "unrecognized argument: --frob",
            HelpStyle::Plain,
        );
        assert_eq!(
            text,
            "error: unrecognized argument: --frob\n\n\
             Usage: zeroth [OPTIONS] [PROMPT]\n       zeroth -p [OPTIONS] [PROMPT]\n       \
             zeroth update [--channel <latest|rc|dev>]\n\n\
             For more information, try '--help'."
        );
        let styled = usage_error(HelpPage::Main, "x", HelpStyle::Ansi);
        assert!(
            styled.starts_with("\x1b[1;31merror:\x1b[0m x\n"),
            "{styled}"
        );
        assert_eq!(
            drop_sgr(&styled),
            usage_error(HelpPage::Main, "x", HelpStyle::Plain)
        );
    }

    #[test]
    fn colour_is_on_unless_no_color_or_a_dumb_terminal_says_otherwise() {
        assert!(colour_enabled(None, Some("xterm-256color")));
        assert!(colour_enabled(None, None));
        // https://no-color.org: only a NON-empty NO_COLOR disables.
        assert!(colour_enabled(Some(""), Some("xterm")));
        assert!(!colour_enabled(Some("1"), Some("xterm")));
        assert!(!colour_enabled(None, Some("dumb")));
    }

    #[test]
    fn update_is_the_first_word_and_takes_one_channel() {
        assert_eq!(cli(&["update"]), Ok(Cli::Update(None)));
        assert_eq!(cli(&["update", "--help"]), Ok(Cli::Help));
        for channel in [UpdateChannel::Latest, UpdateChannel::Rc, UpdateChannel::Dev] {
            let name = channel.name();
            assert_eq!(
                cli(&["update", "--channel", name]),
                Ok(Cli::Update(Some(channel)))
            );
            assert_eq!(
                cli(&["update", &format!("--channel={name}")]),
                Ok(Cli::Update(Some(channel)))
            );
        }
        for args in [
            &["update", "now"][..],
            &["update", "--channel"],
            &["update", "--channel="],
            &["update", "--channel=typo"],
            &["update", "--channel=rc", "--channel=dev"],
        ] {
            assert!(cli(args).is_err(), "{args:?}");
        }
        // The word is an ordinary prompt anywhere else.
        assert!(matches!(
            cli(&["-c", "update"]),
            Ok(Cli::Session(SessionArgs { prompt: Some(p), .. })) if p == "update"
        ));
    }
}
