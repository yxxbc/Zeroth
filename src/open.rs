//! Opening a link in the desktop's own handler — the pure target classification
//! and the small boundary that spawns the opener (`docs/ui/links.md`
//! *Opening a link*).
//!
//! Two things the earlier one-liner got wrong on Linux, and both of them made a
//! click on a `file://` target do nothing or open the wrong program:
//!
//! 1. **A `file://` URI is not a path.** `xdg-open`, and `exo-open` behind it on
//!    XFCE, dispatch a URI by its *scheme handler* (`x-scheme-handler/file`),
//!    while a bare path is dispatched by its *content type*
//!    (`inode/directory` → the file manager). On a Debian + XFCE box where a
//!    browser has claimed `x-scheme-handler/file`, clicking a directory opened a
//!    browser tab; exo's own tracker records the same preference order as
//!    [bug 6167](https://bugzilla.xfce.org/show_bug.cgi?id=6167) and its
//!    URL-encoded-path failures as
//!    [bug 12017](https://bugzilla.xfce.org/show_bug.cgi?id=12017). So a local
//!    target is **decoded back to a path** and handed over as one.
//! 2. **A failed launch was invisible.** The old call detached stdio and reaped
//!    the child on a thread it never looked at, so `xdg-open: no method
//!    available` went to `/dev/null` and the user saw nothing happen at all —
//!    indistinguishable from a click that never landed. Failures now come back
//!    as a toast.
//!
//! The `file://` rules are the OSC 8 spec's (`docs/ui/links.md`): an empty host,
//! `localhost` and this machine's own name are local; anything else is refused
//! rather than opened against a same-named local path, which is what would
//! silently open the wrong file after an `ssh`.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

/// What a link target actually is, once the URI is peeled off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A `http(s)://` URL, handed to the opener verbatim.
    Url(String),
    /// A local file or directory, handed over as a **path** (see the module
    /// doc's first paragraph).
    Local(PathBuf),
}

/// `ZEROTH_OPENER` — a program to run instead of the platform's opener chain,
/// given the target as its single argument. The smoke suite's stand-in
/// (`scripts/smoke/phases/166-opener.sh`), and the escape hatch for a desktop
/// whose own opener is broken (`ZEROTH_OPENER=thunar`).
pub const OPENER_ENV: &str = "ZEROTH_OPENER";

/// Classify a link target. `None` for a scheme this crate never opened (a
/// `mailto:` in a hook note, say) or a `file://` URI whose host is someone
/// else's machine.
///
/// `local_hosts` are the names this machine answers to — the boundary passes
/// `gethostname`'s answer, since a pure function cannot ask. The OSC 8 spec
/// makes the empty host and `localhost` local unconditionally.
#[must_use]
pub fn classify(url: &str, local_host: Option<&str>) -> Option<Target> {
    if url.starts_with("http://") || url.starts_with("https://") {
        return Some(Target::Url(url.to_string()));
    }
    let rest = url.strip_prefix("file://")?;
    // Split the authority (up to the first `/`) from the path.
    let at = rest.find('/')?;
    let (host, path) = (&rest[..at], &rest[at..]);
    if !is_local_host(host, local_host) {
        return None;
    }
    // A raw `#`/`?` is a fragment/query here: `links::file_url` percent-encodes
    // both, so anything left is genuinely not part of the name.
    let path = path.split(['#', '?']).next().unwrap_or(path);
    if path.is_empty() || path == "/" {
        return None;
    }
    Some(Target::Local(PathBuf::from(decode_percent(path))))
}

/// Whether a `file://` authority names this machine.
///
/// `gethostname` on most Linux boxes returns the short name while a URI may
/// carry the fully qualified one (and the OSC 8 spec asks for `gethostname`'s
/// answer, so the *short* name is what a well-behaved tool writes). Only that
/// direction is allowed: a qualified `local_host` also answers to its first
/// label (`box.lan` accepts `box`), but a short one answers to nothing longer.
/// The reverse would accept `box.lan`, and worse `box.evil.com`, as a machine
/// called `box` — a stranger's host wearing our first label.
#[must_use]
fn is_local_host(host: &str, local_host: Option<&str>) -> bool {
    if host.is_empty() || host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let Some(name) = local_host else {
        return false;
    };
    if host.eq_ignore_ascii_case(name) {
        return true;
    }
    name.contains('.') && host.eq_ignore_ascii_case(name.split('.').next().unwrap_or(name))
}

/// The inverse of `links::push_percent_encoded`: every `%XX` becomes its byte,
/// and the bytes are read back as UTF-8. A malformed escape (`%2`, `%ZZ`) is
/// kept literally rather than dropped — a file name is not the place to guess.
#[must_use]
pub fn decode_percent(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let (Some(&high), Some(&low)) = (bytes.get(i + 1), bytes.get(i + 2))
            && let (Some(high), Some(low)) = (hex(high), hex(low))
        {
            out.push(high << 4 | low);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// One hex digit's value, `0-9`/`a-f`/`A-F`.
fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// The opener chain, in the order it is tried. Each takes the target as its
/// one argument; a program that is not installed is skipped.
///
/// `gio open` first because it dispatches a path by content type, which is the
/// whole point; then the desktop's own helper, then the portable fallback.
/// macOS and Windows keep their one-opener answer.
#[must_use]
pub fn candidates(target: &Target) -> &'static [&'static str] {
    match target {
        Target::Url(_) => {
            #[cfg(target_os = "linux")]
            {
                &["xdg-open", "gio", "exo-open"]
            }
            #[cfg(not(target_os = "linux"))]
            {
                &[]
            }
        }
        // `gio open` reads a bare path; the others accept one too (and taking a
        // path instead of a URI is exactly what avoids the scheme-handler
        // dispatch). `kde-open`/`gnome-open` are deliberately absent: both are
        // wrappers over the same association database `xdg-open` reads.
        Target::Local(_) => {
            #[cfg(target_os = "linux")]
            {
                &["gio", "exo-open", "xdg-open"]
            }
            #[cfg(not(target_os = "linux"))]
            {
                &[]
            }
        }
    }
}

/// The argument list for one candidate: `gio` needs its `open` subcommand, the
/// rest take the target bare.
#[must_use]
fn argv(program: &str, argument: &str) -> Vec<String> {
    if program == "gio" {
        vec!["open".to_string(), argument.to_string()]
    } else {
        vec![argument.to_string()]
    }
}

/// How many trailing punctuation characters / line-reference groups are
/// peeled off before giving up on a local path.
const TRIM_ATTEMPTS: usize = 8;

/// The local path to hand the opener: `path` itself when it exists, else the
/// same path with trailing prose punctuation peeled off — `src/main.rs，`
/// writes a link whose target is `…/src/main.rs，`, and the file on disk is
/// `…/src/main.rs`. Returns the first existing candidate, or `None`.
///
/// The trim is deliberately the same set `links::trim_tail` drops; a path that
/// genuinely ends in one of those characters exists as written, so it is found
/// by the first check and never trimmed.
#[must_use]
fn existing_local(path: &Path) -> Option<PathBuf> {
    if path.exists() {
        return Some(path.to_path_buf());
    }
    let mut current = path.to_path_buf();
    for _ in 0..TRIM_ATTEMPTS {
        let text = current.to_string_lossy();
        let mut candidate = text.trim_end();
        // A lone `(第39行)` / `(39, 12)` group goes in one step.
        if let Some(open) = candidate.rfind('(')
            && candidate.ends_with(')')
            && candidate[open + 1..candidate.len() - 1].chars().all(|c| {
                c.is_ascii_digit()
                    || c.is_whitespace()
                    || matches!(c, ',' | ':' | '-' | '#' | 'L' | 'l')
                    || matches!(c, '第' | '行' | '列' | '页')
            })
        {
            candidate = candidate[..open].trim_end();
        }
        if let Some(stripped) = candidate.strip_suffix(|c: char| {
            matches!(
                c,
                '.' | ','
                    | ';'
                    | ':'
                    | '!'
                    | '?'
                    | '`'
                    | '…'
                    | '。'
                    | '，'
                    | '、'
                    | '；'
                    | '：'
                    | '！'
                    | '？'
                    | '）'
                    | '】'
                    | '」'
                    | '』'
                    | '》'
                    | '〉'
                    | '”'
                    | '’'
            ) || c.is_whitespace()
        }) {
            candidate = stripped;
        }
        if candidate == text || candidate.is_empty() {
            return None;
        }
        current = PathBuf::from(candidate);
        if current.exists() {
            return Some(current);
        }
    }
    None
}

/// The string a candidate is handed: a path for a local target, the URL
/// otherwise.
#[must_use]
fn argument(target: &Target) -> String {
    match target {
        Target::Url(url) => url.clone(),
        Target::Local(path) => path.display().to_string(),
    }
}

/// Build the [`Command`] for one candidate, with stdio detached (an opener's
/// chatter must never land on the TUI's terminal).
#[must_use]
fn command_for(program: &str, argument: &str) -> Command {
    let mut command = Command::new(program);
    command.args(argv(program, argument));
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    command
}

/// Why a click could not open its target. The toast formats these, so each
/// variant carries the whole reason in the active language instead of leaking
/// the opener's English stderr for the common failures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenError {
    /// The local path does not exist (any more): a stale link, a path the
    /// model wrote that is not on disk, or prose punctuation that was not
    /// trimmed. The opener is not spawned for it.
    NotFound(PathBuf),
    /// Every candidate was absent, or the override named one that is not
    /// installed.
    NoOpener,
    /// The opener itself failed; `program: detail`, kept verbatim.
    Failed(String),
}

impl OpenError {
    /// One-line, user-facing reason in the active language.
    #[must_use]
    pub fn reason(&self) -> String {
        match self {
            Self::NotFound(path) => crate::i18n::open_not_found(&path.display().to_string()),
            Self::NoOpener => crate::i18n::open_no_opener().to_string(),
            Self::Failed(detail) => detail.clone(),
        }
    }
}

/// Launch `target` in the platform's opener, trying each candidate until one
/// accepts the target. **Blocking**: it waits for each attempt, so it belongs on
/// a worker thread (`tui::workers::spawn_open`).
///
/// `opener` is `ZEROTH_OPENER`'s value, if set — it replaces the chain, and its
/// own failure is the one reported.
///
/// A local target is checked for existence first (with the prose punctuation a
/// link may carry trimmed off), so a stale path reports "file not found"
/// instead of the opener's own wording.
pub fn launch(target: &Target, opener: Option<&Path>) -> Result<(), OpenError> {
    let trimmed;
    let target = match target {
        Target::Local(path) => match existing_local(path) {
            Some(found) => {
                trimmed = Target::Local(found);
                &trimmed
            }
            None => return Err(OpenError::NotFound(path.clone())),
        },
        Target::Url(url) => {
            trimmed = Target::Url(url.clone());
            &trimmed
        }
    };
    if let Some(opener) = opener {
        let mut command = Command::new(opener);
        command
            .arg(argument(target))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        // Name it by its file name: a toast carries one line, and a full path to
        // the opener is the part a user can already see in `ZEROTH_OPENER`.
        let name = opener
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| opener.display().to_string());
        // The chain treats `Err("")` as "this candidate is absent, try the
        // next"; an override has no next, so its absence is the failure to
        // report — never a toast with a blank reason.
        return finish(command, &name).map_err(|reason| {
            if reason.is_empty() {
                OpenError::Failed(format!("{name}: not found"))
            } else {
                OpenError::Failed(reason)
            }
        });
    }
    let argument = argument(target);
    let candidates = candidates(target);
    if candidates.is_empty() {
        return launch_platform(target);
    }
    let mut last: Option<String> = None;
    for program in candidates {
        let command = command_for(program, &argument);
        match finish(command, program) {
            Ok(()) => return Ok(()),
            // Not installed: not a failure, just not this one.
            Err(reason) if reason.is_empty() => {}
            Err(reason) => last = Some(reason),
        }
    }
    Err(last.map_or(OpenError::NoOpener, OpenError::Failed))
}

/// The `open` / `cmd start` answer on the platforms that have exactly one.
fn launch_platform(target: &Target) -> Result<(), OpenError> {
    let argument = argument(target);
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut command = Command::new("open");
        // `--` so a path that starts with `-` is an operand, not an option.
        command.args(["--", &argument]);
        command
    };
    #[cfg(windows)]
    let mut command = {
        let mut command = Command::new("cmd");
        command.args(["/C", "start", "", &argument]);
        command
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut command = {
        let mut command = Command::new("xdg-open");
        command.arg(&argument);
        command
    };
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    finish(command, "opener").map_err(|reason| {
        if reason.is_empty() {
            OpenError::NoOpener
        } else {
            OpenError::Failed(reason)
        }
    })
}

/// Run one candidate to completion. `Err("")` means "this program is not
/// installed" (so the chain moves on quietly); any other `Err` is the reason to
/// report.
fn finish(mut command: Command, program: &str) -> Result<(), String> {
    let mut attempts = 0;
    let child: Child = loop {
        match command.spawn() {
            Ok(child) => break child,
            Err(error) if error.raw_os_error() == Some(26) && attempts < 5 => {
                // Parallel test threads forking can briefly hold a freshly written script's fd (ETXTBSY).
                attempts += 1;
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Err(String::new()),
            Err(error) => return Err(format!("{program}: {error}")),
        }
    };
    let output = match child.wait_with_output() {
        Ok(output) => output,
        Err(error) => return Err(format!("{program}: {error}")),
    };
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let line = stderr.lines().find(|line| !line.trim().is_empty());
    Err(match line {
        Some(line) => format!("{}: {}", program, line.trim()),
        None => format!("{program}: exited with {}", output.status),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_web_url_is_handed_over_verbatim() {
        assert_eq!(
            classify("https://example.com/a?b#c", None),
            Some(Target::Url("https://example.com/a?b#c".into()))
        );
        assert_eq!(
            classify("http://127.0.0.1:8080/", None),
            Some(Target::Url("http://127.0.0.1:8080/".into()))
        );
    }

    #[test]
    fn a_file_url_becomes_a_decoded_local_path() {
        // The exact shape `links::file_url` emits, round-tripped.
        assert_eq!(
            classify("file:///tmp/notes.txt", None),
            Some(Target::Local(PathBuf::from("/tmp/notes.txt")))
        );
        assert_eq!(
            classify("file:///tmp/my%20file%231%3F.txt", None),
            Some(Target::Local(PathBuf::from("/tmp/my file#1?.txt")))
        );
        assert_eq!(
            classify("file:///tmp/caf%C3%A9.txt", None),
            Some(Target::Local(PathBuf::from("/tmp/café.txt")))
        );
        assert_eq!(
            classify("file:///home/u/src", None),
            Some(Target::Local(PathBuf::from("/home/u/src"))),
            "a directory is a path like any other"
        );
    }

    #[test]
    fn a_file_url_round_trips_through_the_encoder() {
        for path in [
            "/tmp/plain.txt",
            "/tmp/my file.txt",
            "/tmp/100%.txt",
            "/tmp/a#b?c.txt",
            "/tmp/naïve/目录",
        ] {
            let url = crate::links::file_url(path, None).expect("an absolute path links");
            assert_eq!(
                classify(&url, None),
                Some(Target::Local(PathBuf::from(path))),
                "{url} did not decode back to {path}"
            );
        }
    }

    #[test]
    fn only_this_machine_s_own_file_urls_are_opened() {
        // The OSC 8 rule: an empty host and `localhost` are local, this
        // machine's name is local, a stranger's is not.
        assert!(classify("file:///etc/hosts", None).is_some());
        assert!(classify("file://localhost/etc/hosts", None).is_some());
        assert_eq!(
            classify("file://box/etc/hosts", Some("box")),
            Some(Target::Local(PathBuf::from("/etc/hosts")))
        );
        assert_eq!(
            classify("file://box.lan/etc/hosts", Some("box")),
            None,
            "a machine called `box` does not own a longer name that starts with it"
        );
        assert_eq!(
            classify("file://box.evil.com/etc/hosts", Some("box")),
            None,
            "`box.evil.com` is a stranger wearing our first label"
        );
        assert_eq!(
            classify("file://box/etc/hosts", Some("box.lan")),
            Some(Target::Local(PathBuf::from("/etc/hosts"))),
            "a qualified name answers to its short form too"
        );
        assert_eq!(
            classify("file://box.lan/etc/hosts", Some("box.lan")),
            Some(Target::Local(PathBuf::from("/etc/hosts")))
        );
        assert_eq!(classify("file://elsewhere/etc/hosts", Some("box")), None);
        assert_eq!(
            classify("file://elsewhere/etc/hosts", None),
            None,
            "with no name to compare, a host is not ours"
        );
    }

    #[test]
    fn a_fragment_is_not_part_of_the_name() {
        assert_eq!(
            classify("file:///tmp/a.txt#12:3", None),
            Some(Target::Local(PathBuf::from("/tmp/a.txt"))),
            "an unencoded `#` is the OSC 8 fragment, not a file name byte"
        );
    }

    #[test]
    fn other_schemes_and_empty_targets_are_refused() {
        assert_eq!(classify("mailto:a@b.c", None), None);
        assert_eq!(classify("ssh://host/x", None), None);
        assert_eq!(classify("file://", None), None);
        assert_eq!(classify("file:///", None), None);
        assert_eq!(classify("file://host", None), None, "no path to open");
        assert_eq!(classify("", None), None);
    }

    #[test]
    fn percent_decoding_keeps_what_it_cannot_read() {
        assert_eq!(decode_percent("a%20b"), "a b");
        assert_eq!(decode_percent("%2Ftmp"), "/tmp");
        assert_eq!(decode_percent("100%25"), "100%");
        assert_eq!(decode_percent("%2"), "%2", "a truncated escape stays");
        assert_eq!(decode_percent("%ZZ"), "%ZZ", "an invalid escape stays");
        assert_eq!(decode_percent("plain"), "plain");
        assert_eq!(decode_percent("%c3%a9"), "é");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_linux_chain_puts_content_type_dispatch_first_for_a_path() {
        let candidates = candidates(&Target::Local(PathBuf::from("/tmp/x")));
        assert_eq!(candidates.first(), Some(&"gio"));
        assert!(candidates.contains(&"xdg-open"));
    }

    #[test]
    fn only_gio_takes_a_subcommand() {
        assert_eq!(argv("gio", "/tmp/x"), vec!["open", "/tmp/x"]);
        assert_eq!(argv("exo-open", "/tmp/x"), vec!["/tmp/x"]);
        assert_eq!(argv("xdg-open", "https://x"), vec!["https://x"]);
    }

    #[test]
    fn a_local_target_is_handed_over_as_a_path_not_a_uri() {
        let target = Target::Local(PathBuf::from("/tmp/my file"));
        assert_eq!(argument(&target), "/tmp/my file");
        assert_eq!(argument(&Target::Url("https://x/y".into())), "https://x/y");
    }

    fn write_test_script(path: &Path, body: &str) {
        std::fs::write(path, body).expect("write test script");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
                .expect("make test script executable");
        }
    }

    /// A stand-in opener: records its one argument to a file, then exits 0.
    fn recording_opener(dir: &Path) -> (PathBuf, PathBuf) {
        let script = dir.join("opener.sh");
        let log = dir.join("argv.log");
        write_test_script(
            &script,
            &format!("#!/bin/sh\nprintf '%s\\n' \"$1\" >> '{}'\n", log.display()),
        );
        (script, log)
    }

    #[test]
    #[cfg(unix)]
    fn launch_hands_a_file_target_over_as_a_decoded_path() {
        let dir = std::env::temp_dir().join(format!(
            "zeroth-open-test-{}-{}",
            std::process::id(),
            line!()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let (script, log) = recording_opener(&dir);

        let file = dir.join("my file#1.txt");
        std::fs::write(&file, b"x").expect("temp file");
        let target = Target::Local(file.clone());
        launch(&target, Some(&script)).expect("the stand-in opener succeeds");

        let recorded = std::fs::read_to_string(&log).expect("the opener recorded its argument");
        assert_eq!(
            recorded.trim_end(),
            file.display().to_string(),
            "a local target is a path — percent-decoded, and no `file://` prefix"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(unix)]
    fn launch_hands_a_url_over_verbatim_and_reports_a_failing_opener() {
        let dir = std::env::temp_dir().join(format!(
            "zeroth-open-test-{}-{}",
            std::process::id(),
            line!()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let (script, log) = recording_opener(&dir);

        launch(
            &Target::Url("https://example.com/a?b".into()),
            Some(&script),
        )
        .expect("the stand-in opener succeeds");
        assert_eq!(
            std::fs::read_to_string(&log).expect("recorded").trim_end(),
            "https://example.com/a?b"
        );

        let failing = dir.join("failing.sh");
        write_test_script(
            &failing,
            "#!/bin/sh\necho 'no method available' >&2\nexit 3\n",
        );
        let reason = launch(&Target::Url("https://example.com/b".into()), Some(&failing))
            .expect_err("a failing opener is reported, not swallowed");
        assert!(
            reason.reason().contains("no method available"),
            "{reason:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_override_is_reported_by_name() {
        // `ZEROTH_OPENER` names the only program to run; when it is absent the
        // toast must not carry an empty reason (the chain's "skip" sentinel).
        let reason = launch(
            &Target::Url("https://example.com".into()),
            Some(Path::new("/zeroth-no-such-opener-98765")),
        )
        .expect_err("a missing override is a failure, not a skipped candidate");
        assert_eq!(
            reason,
            OpenError::Failed("zeroth-no-such-opener-98765: not found".into())
        );
    }

    #[test]
    fn a_stale_local_path_reports_not_found_without_spawning_the_opener() {
        // The exact shape a Chinese reply produces: `见 src/main.rs，然后…`
        // used to make `src/main.rs，` the target. The file exists as
        // `src/main.rs`, so the trim finds it.
        let dir = std::env::temp_dir().join(format!(
            "zeroth-open-trim-{}-{}",
            std::process::id(),
            line!()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let file = dir.join("main.rs");
        std::fs::write(&file, b"fn main() {}").expect("temp file");
        let with_punct = PathBuf::from(format!("{}，", file.display()));
        assert_eq!(existing_local(&with_punct), Some(file.clone()));
        let with_line = PathBuf::from(format!("{}(第 39 行)", file.display()));
        assert_eq!(existing_local(&with_line), Some(file));

        let missing = dir.join("nope.rs");
        assert_eq!(
            launch(&Target::Local(missing.clone()), None),
            Err(OpenError::NotFound(missing))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_opener_is_skipped_and_a_failing_one_is_reported() {
        // Not installed → the chain moves on quietly (`Err("")`).
        assert_eq!(
            finish(
                command_for("zeroth-no-such-opener-12345", "x"),
                "zeroth-no-such-opener-12345"
            ),
            Err(String::new())
        );
        // Installed and failing → its stderr is the reason.
        let mut failing = Command::new("sh");
        failing
            .args(["-c", "echo boom >&2; exit 4"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let reason = finish(failing, "sh").expect_err("must fail");
        assert!(reason.starts_with("sh:"), "{reason}");
        assert!(reason.contains("boom"), "{reason}");
        // Installed and succeeding → done.
        assert_eq!(finish(command_for("true", "x"), "true"), Ok(()));
    }
}
