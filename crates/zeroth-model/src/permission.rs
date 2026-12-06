use zeroth_state::i18n::app;

/// The sort of action a pending prompt is about. It picks the prompt title,
/// how the body is framed, and the wording of the second option.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PermissionKind {
    /// Creating a file with `write`: the body holds the numbered new text.
    Write,
    /// `edit`, or `write` onto an existing file: the body holds numbered diff
    /// hunks.
    Edit,
    /// A shell command. There is no framed body; the command and its
    /// description appear indented below the title.
    Bash,
    /// Text sent to an interactive session that a `tty` command left running
    /// (`bash_session`, `docs/tools/interactive-shell.md`). `target` is the
    /// session id, which is what "don't ask again for this session" remembers
    /// (in memory only); the body is the input as one line (`print(1)⏎`);
    /// `detail` is the command the session runs. That command's allowlist rule
    /// covers this input too — `python3 *` already trusts the program with
    /// anything.
    Session,
}

/// A tool call that is blocked awaiting the user's yes or no.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionRequest {
    /// The gate id used to resolve this request (`PermissionGate::next_id`).
    pub id: String,
    /// The **call** being asked about, if the asker has one. It matches the id
    /// on that call's `ToolStart` and batch summary
    /// (`docs/tools/parallel-tools.md`). A parallel batch asks for every
    /// call's permission in model order before anything starts, so the prompt
    /// cannot just assume the queue's front is the call in question: this id
    /// lets it display **that** call's `● name(args)` cell as context, all
    /// the others behind it. Requests not raised by a wire call — a scripted
    /// turn, a resumed prompt, a session hand-off — leave it `None`.
    pub call_id: Option<String>,
    pub kind: PermissionKind,
    /// For `Write`/`Edit` the path, for `Bash` the entire command, for
    /// `Session` the session id.
    pub target: String,
    /// The framed payload: numbered contents or diff for a file change, one
    /// line of input for a session, empty for a command (there `target` is
    /// the body).
    pub body: String,
    /// The one-line description painted dim under the target: the model's
    /// `description` argument for `bash`, or the command a session runs.
    /// `None` for file changes, and whenever nothing is known.
    pub detail: Option<String>,
    /// The type of subagent that asked (`general-purpose`), which lets the
    /// title read `· from the general-purpose agent`. `None` means the main
    /// agent.
    pub agent: Option<String>,
    /// **Which** subagent asked — its roster id, set by the routing boundary
    /// (`agents::AgentEvent` carries it). `None` for calls from the main turn.
    ///
    /// The type above names the asker in the title; the id distinguishes it.
    /// Context cells answer "what raised this, on the screen being viewed"
    /// (`docs/state/permissions.md`), and an agent session view is one
    /// conversation among several running at once; only an id can separate
    /// the viewed agent's `⎿ Waiting…` batch from another agent's, or from
    /// the main turn's. Different agents may share a type.
    pub agent_id: Option<String>,
}

/// The session-wide permission posture, deciding which calls prompt before
/// running. It is shown pinned at the footer's right edge
/// (`{model} · {cwd}      auto`), cycles with **Shift+Tab** toward more
/// autonomy (option 2 on a `write`/`edit` prompt also switches to `Edit`),
/// and is saved per project in `permissions.json`. Unless the project stored
/// a mode or the run was seeded with one, a session begins in
/// [`Auto`](Self::Auto), the default. See `docs/state/permissions.md`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PermissionMode {
    /// Prompt before every `write`/`edit` **and** every `bash` command.
    /// Claude Code's default, and the only posture that cannot be mistaken
    /// about safety, so an unreadable mode falls back to it.
    Manual,
    /// `write`/`edit` are auto-approved ; `bash` commands still prompt
    /// unless allow-listed.
    Edit,
    /// The default: `write`/`edit` run unasked like [`Edit`], while `bash`
    /// goes to the **auto mode classifier**, a quiet LLM safety check, in
    /// place of the user. An allowed call runs and its cell carries
    /// [`CLASSIFIER_ALLOWED_NOTE`]; a denied one is rejected with the
    /// classifier's reason; if the classifier itself fails, the ordinary
    /// prompt takes over. See `docs/state/permissions.md`.
    ///
    /// [`Edit`]: Self::Edit
    #[default]
    Auto,
    /// Nothing prompts and nothing is classified — bypass-permissions. The
    /// seatbelt is off by the user's own choice.
    Master,
}

impl PermissionMode {
    /// The canonical label, used by the footer and the permissions file.
    #[must_use]
    pub const fn label(self) -> &'static str {
        const SPELLINGS: [&str; 4] = ["manual", "edit", "auto", "master"];
        SPELLINGS[self as usize]
    }

    /// The label painted in the UI. [`label`](Self::label) stays the
    /// persisted/wire spelling (`manual`, `edit`, …) that [`parse`](Self::parse)
    /// and hooks payloads read; this one only feeds the footer
    /// (`src/i18n.rs`).
    #[must_use]
    pub fn display_label(self) -> &'static str {
        use zeroth_state::i18n::{Key, tr};
        match self {
            Self::Manual => tr(Key::ModeManual),
            Self::Edit => tr(Key::ModeEdit),
            Self::Auto => tr(Key::ModeAuto),
            Self::Master => tr(Key::ModeMaster),
        }
    }

    /// Read a persisted label. Unknown text yields `None`, and callers fall
    /// back to [`Manual`](Self::Manual), so hand-editing the file cannot
    /// loosen the gate by accident.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim() {
            "master" => Some(Self::Master),
            "auto" => Some(Self::Auto),
            "edit" => Some(Self::Edit),
            "manual" => Some(Self::Manual),
            _ => None,
        }
    }

    /// The next step of Shift+Tab's cycle: manual → edit → auto → master →
    /// manual, each one granting more autonomy.
    #[must_use]
    pub const fn cycled(self) -> Self {
        match self {
            Self::Master => Self::Manual,
            Self::Auto => Self::Master,
            Self::Edit => Self::Auto,
            Self::Manual => Self::Edit,
        }
    }
}

/// The mode a run is seeded with by `ZEROTH_PERMISSION_MODE`, given the
/// variable's value — the boundary reads the environment, this decides,
/// mirroring `checkpoint::enabled_by_env`. Unset or blank seeds nothing, so
/// the project's saved mode or the default applies
/// (`PermissionsFile::starting_mode`). A mode name seeds that mode in any
/// case; any other text seeds [`Manual`](PermissionMode::Manual), the same
/// rule an unreadable saved label follows, so an unreadable seed asks more
/// rather than less.
#[must_use]
pub fn mode_by_env(value: Option<&str>) -> Option<PermissionMode> {
    let value = value.map(str::trim).filter(|v| !v.is_empty())?;
    Some(PermissionMode::parse(&value.to_ascii_lowercase()).unwrap_or(PermissionMode::Manual))
}

/// How an unattended gate turned a call away (`docs/cli/headless.md`
/// *Permissions*): the prompt that would have been shown, and the call as the
/// model wrote it — which is what a headless run's `permission_denials`
/// report lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermissionDecision {
    /// Option 1: run it now, ask again next time.
    Approve,
    /// Option 2: run it and record the scope (`PermissionRules::remember`).
    ApproveAlways,
    /// Option 3, or Tab's amended rejection: do not run it. The model is told
    /// to stop and wait, and this feedback is appended when present.
    Deny(Option<String>),
    /// Ctrl+E on a `bash` prompt: do not run it, ask the model to explain the
    /// command first.
    Explain,
}

/// What `crate::agent::run_agent`'s `approve` seam hands back: either run the
/// call, or settle it without running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Approval {
    /// Go ahead: emit `ToolStart`, run the tool, emit `ToolEnd`.
    Allow,
    /// Go ahead like [`Allow`](Self::Allow), and attach `note` to the cell.
    /// That is how a call ran without the user — e.g. the auto mode
    /// classifier's [`CLASSIFIER_ALLOWED_NOTE`], displayed as a dim `⎿` row
    /// once the call resolves (`ToolCall::approval_note`,
    /// `docs/state/permissions.md`).
    AllowNoted { note: String },
    /// Do not run it. `display` is the short red cell output shown to the
    /// user; `result` is the longer text the *model* receives as the tool
    /// result. Keeping them apart lets the cell stay one line while the
    /// instruction stays complete (`docs/state/permissions.md`). `kind`
    /// records who refused — the user, auto mode's classifier, a hook, or
    /// nobody being present to ask — and the rollout's `tool` line writes it
    /// as `error_kind` (`docs/state/rollout-records.md`).
    Reject {
        display: String,
        result: String,
        kind: crate::events::ToolErrorKind,
    },
}

/// The title painted on the prompt for a given request kind.
#[must_use]
pub fn title(kind: PermissionKind) -> &'static str {
    match kind {
        PermissionKind::Write => app::permission_title_write(),
        PermissionKind::Edit => app::permission_title_edit(),
        PermissionKind::Bash => app::permission_title_bash(),
        PermissionKind::Session => app::permission_title_session(),
    }
}

/// The final component of `path`, which is the name the question mentions.
/// Without any separator the whole string is returned.
#[must_use]
pub fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// The question row of the prompt.
#[must_use]
pub fn question(request: &PermissionRequest) -> String {
    match request.kind {
        PermissionKind::Write => app::permission_question_create(file_name(&request.target)),
        PermissionKind::Edit => app::permission_question_edit(file_name(&request.target)),
        PermissionKind::Bash => app::permission_question_proceed().to_string(),
        PermissionKind::Session => app::permission_question_send_input().to_string(),
    }
}

/// The number of options a prompt always shows (Yes / remember / No), i.e.
/// the length of [`options`]. The key map's clamp and the cursor's position
/// (`ui::cursor_position`) share it so they count the same rows the renderer
/// draws.
pub const OPTION_COUNT: usize = 3;

/// The three option labels in display order, the numbered rows below the
/// question.
///
/// The `bash` remember row shows the rule it would save —
/// [`CommandScope::display`]'s `{prefix} *`, where the star means "this
/// program, any arguments" (an exact-only scope shows the full command with
/// no star) — and is selected with `2` or ↑/↓ + Enter,. The file-change
/// remember row names its shortcut, **Shift+Tab**, the permission-mode
/// toggle, since picking it *is* the switch to [`PermissionMode::Edit`].
#[must_use]
pub fn options(request: &PermissionRequest, _project: Option<&str>) -> [String; OPTION_COUNT] {
    let remember = match request.kind {
        PermissionKind::Bash => {
            app::permission_option_remember_bash(&command_scope(&request.target).display())
        }
        // A session is its own scope: its id stays in memory while it runs
        // and never becomes a rule (docs/tools/interactive-shell.md).
        PermissionKind::Session => app::permission_option_remember_session().to_string(),
        PermissionKind::Write | PermissionKind::Edit => {
            app::permission_option_allow_edits().to_string()
        }
    };
    [
        app::permission_option_yes().to_string(),
        remember,
        app::permission_option_no().to_string(),
    ]
}

/// The `(key, label)` pairs for the hint row. Ctrl+E exists only for a
/// command.
#[must_use]
pub fn hints(request: &PermissionRequest) -> Vec<(&'static str, &'static str)> {
    let mut out = vec![
        ("Esc", app::permission_hint_cancel()),
        ("Tab", app::permission_hint_amend()),
    ];
    if request.kind == PermissionKind::Bash {
        out.push(("ctrl+e", app::permission_hint_explain()));
    }
    out
}

/// The label that introduces Tab's amended instructions on the rejected
/// cell's second line — the short user-facing form of what
/// [`denial_result`] tells the model.
fn amend_display_label() -> &'static str {
    app::permission_amend_label()
}

/// The short output written to a rejected call's red cell. When the user
/// typed amended instructions, they follow on a second line; this is the only
/// place the transcript keeps what they asked for instead (the model reads
/// the fuller [`denial_result`]). Feedback that is only whitespace counts as
/// none.
#[must_use]
pub fn denied_display(request: &PermissionRequest, feedback: Option<&str>) -> String {
    let headline = match request.kind {
        PermissionKind::Write => app::permission_denied_write(file_name(&request.target)),
        PermissionKind::Edit => app::permission_denied_edit(file_name(&request.target)),
        PermissionKind::Bash => app::permission_denied_command().to_string(),
        PermissionKind::Session => app::permission_denied_input().to_string(),
    };
    match trimmed(feedback) {
        Some(text) => format!("{headline}\n{}{text}", amend_display_label()),
        None => headline,
    }
}

/// The model-facing tool result for a rejection, with the amended feedback
/// appended when the user typed any.
#[must_use]
pub fn denial_result(feedback: Option<&str>) -> String {
    let base = "The user doesn't want to proceed with this tool use. The tool use was rejected \
                (eg. if it was a file edit, the new_string was NOT written to the file). STOP \
                what you are doing and wait for the user to tell you how to proceed.";
    match trimmed(feedback) {
        Some(text) => {
            format!("{base}\nThe user provided the following instructions instead: {text}")
        }
        None => base.to_string(),
    }
}

/// The short output recorded when an **unattended** gate refused a call — in
/// a headless run, where no prompt can be answered (`docs/cli/headless.md`).
pub const UNATTENDED_DISPLAY: &str = "Not run: needs approval (headless run)";

/// The model-facing result for a call an unattended gate refused: it did not
/// run, nobody can approve it, and here is what to do instead. This follows
/// the classifier denial's posture (carry on, never bypass the intent) but
/// drops "stop and ask", since there is nobody to ask.
pub const UNATTENDED_RESULT: &str = concat!(
    "This tool call needs the user's approval, and this run is non-interactive (headless): ",
    "nobody can approve it, so it was not executed (a file change was not written). Do not ",
    "retry it, and do not work around it with another tool that does the same thing. Continue ",
    "with what does not need it; if it is essential, end your answer by saying what you ",
    "needed to run and why — the user can allow it with --permission-mode or an allowlist rule."
);

/// The short output recorded when an **unattended** gate refused a call
/// because auto mode's safety check errored out rather than delivering a
/// verdict — an error, not a denial (`docs/cli/headless.md` *Permissions*).
pub const CHECK_FAILED_DISPLAY: &str = "Not run: the safety check failed (headless run)";

/// The model-facing result for the above: the check failed, nobody else can
/// approve the call, and the model gets **one** retry — unlike
/// [`UNATTENDED_RESULT`], which says a retry would be refused the same way. A
/// second failure on the same call is answered with
/// [`CHECK_FAILED_AGAIN_RESULT`] (`PermissionGate::first_check_failure`).
pub const CHECK_FAILED_RESULT: &str = concat!(
    "This tool call was not executed. In this non-interactive (headless) run, auto mode's ",
    "safety check approves calls in place of the user, and the check failed with an error ",
    "before it reached a decision — this is not a denial, and nobody else can approve the ",
    "call. You may retry this exact call once. If the check fails again, do not retry it: ",
    "continue with what does not need it, and if it is essential, end your answer by saying ",
    "what you needed to run and why."
);

/// The short output recorded for a call whose safety check failed a second
/// time.
pub const CHECK_FAILED_AGAIN_DISPLAY: &str =
    "Not run: the safety check failed again (headless run)";

/// The model-facing result once the check has already failed on this call:
/// there is no retry left, so a check that keeps failing can never trap the
/// model in a retry loop.
pub const CHECK_FAILED_AGAIN_RESULT: &str = "This tool call was not executed: auto mode's \
     safety check failed again, and nobody else can approve the call in this non-interactive \
     (headless) run. Do not retry it. Continue with what does not need it; if it is essential, \
     end your answer by saying what you needed to run and why.";

/// The model-facing result for Ctrl+E: explain the command rather than run
/// it.
#[must_use]
pub fn explain_result(request: &PermissionRequest) -> String {
    format!(
        "The user asked for an explanation instead of running this command. Do NOT run it \
         yet. Explain what `{}` does, what it would change, and why you want to run it, then \
         ask whether to proceed.",
        request.target
    )
}

/// The short output recorded on the cell for a Ctrl+E rejection.
#[must_use]
pub fn explain_display() -> String {
    app::permission_explain_display().to_string()
}

/// The dim note attached to a cell the classifier allowed — the transcript's
/// record that no human approved this call.
pub const CLASSIFIER_ALLOWED_NOTE: &str = "Allowed by auto mode classifier";

/// The short output recorded on a cell the classifier **denied** — the red
/// opposite of [`CLASSIFIER_ALLOWED_NOTE`]. A reason, when the classifier gave
/// one, goes on a second line in the amend-feedback shape.
#[must_use]
pub fn classifier_denied_display(reason: Option<&str>) -> String {
    match trimmed(reason) {
        Some(reason) => app::permission_classifier_reason(reason),
        None => app::permission_classifier_denied().to_string(),
    }
}

/// The model-facing result for a classifier denial, adapted from the
/// auto-mode rejection message: the call did not run, other work may go on, a
/// safer route is fine, but the intent behind the denial must not be
/// bypassed; if the capability is essential, stop and ask the user.
#[must_use]
pub fn classifier_denial_result(reason: Option<&str>) -> String {
    let reason = match trimmed(reason) {
        None => String::new(),
        Some(detail) => format!(" Reason: {detail}."),
    };
    format!(
        "Permission for this tool call was denied by the auto mode classifier.{reason} The \
         call was not executed. If you have other tasks that don't depend on this action, \
         continue working on those. You may try to accomplish the goal in a safer, narrower \
         way, but do not attempt to bypass the intent behind this denial. If this capability \
         is essential to the user's request, STOP and explain what you were trying to do and \
         why — the user can approve it in manual mode, run the action themselves, or switch \
         modes (shift+tab)."
    )
}

/// Trim `text` and treat an empty result as absent — the rule all the
/// feedback-carrying outputs above share.
fn trimmed(text: Option<&str>) -> Option<&str> {
    text.map(str::trim).filter(|text| !text.is_empty())
}

/// What a `bash` command's "don't ask again" stores — see
/// `docs/state/permissions.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandScope {
    /// Some segment has a redirect or substitution that a prefix cannot
    /// summarize, so only this exact command will be remembered or matched.
    Exact(String),
    /// Every segment was reduced to a safe prefix. `keys` holds all of them
    /// (each must be allow-listed for a later command to pass); `label` names
    /// the last one — the command the user reads as the action.
    Prefixes { keys: Vec<String>, label: String },
}

impl CommandScope {
    /// The rule's bare name: either the labelled prefix or the whole command.
    #[must_use]
    pub fn label(&self) -> &str {
        let named = match self {
            Self::Exact(command) => command.as_str(),
            Self::Prefixes { label, .. } => label.as_str(),
        };
        named
    }

    /// What the option-2 label and the boundary's toast show: a prefix rule
    /// as `{prefix} *` (the star meaning "this program, any arguments",
    /// `Bash(prefix:*)`), and an exact rule as the whole command, whose
    /// promise is exactly itself.
    #[must_use]
    pub fn display(&self) -> String {
        match self {
            Self::Exact(command) => command.clone(),
            Self::Prefixes { label, .. } => format!("{label} *"),
        }
    }

    /// The keys to store in the session allowlist when the user picks
    /// option 2.
    #[must_use]
    pub fn keys(&self) -> Vec<String> {
        match self {
            Self::Exact(command) => vec![command.clone()],
            Self::Prefixes { keys, .. } => keys.clone(),
        }
    }
}

/// Split a command into pipeline/list segments at `|`, `||`, `&&`, `&`, `;`
/// and newlines, the way `bash -c` does (see [`split_command`]): a quote
/// keeps an operator literal, a backslash escapes the next character, and a
/// `#` comment hides nothing. Blank segments are dropped; a quote left open
/// leaves the command whole, as a single segment.
#[must_use]
pub fn command_segments(command: &str) -> Vec<String> {
    match parse_command(command) {
        Some(split) => split.parts,
        None => match command.trim() {
            "" => Vec::new(),
            whole => vec![whole.to_string()],
        },
    }
}

/// A command as bash splits it: the parts, and whether any part exceeds
/// what a prefix can describe.
struct SplitCommand {
    /// Each segment as written — trimmed, comments removed, blanks skipped.
    parts: Vec<String>,
    /// Set for a redirect, substitution, or subshell parenthesis outside
    /// quotes, or for a substitution mode d_quoted quotes (where it still
    /// runs). A prefix would silently drop such a part, so the scope has to
    /// be verbatim. Quotes neutralize the rest — `echo "a > b"` redirects
    /// nothing.
    verbatim: bool,
}

/// The quote context the scanner is currently inside.
#[derive(Clone, Copy)]
enum Quote {
    /// `'…'`, where only the closing quote is special.
    SQuoted,
    /// `"…"` and `$"…"`: backslashes escape and substitutions run.
    DQuoted,
    /// `$'…'`: backslashes escape (including `\'`) and nothing runs.
    AnsicQuoted,
}

/// Read `command` the way `bash -c` does, as far as segmentation matters. A
/// saved rule matches segment by segment, so mistaking one bash segment for
/// two would let a rule cover a command nobody approved; an older splitter
/// that only tracked quotes read `echo \"; rm -rf ~; echo \"` as a single
/// `echo`. Outside quotes a backslash escapes the next character (before a
/// newline it continues the line and is removed as a whole), and a `#` that
/// opens a word comments out the rest of its line. Returns `None` for an
/// unclosed quote — a line bash refuses.
fn parse_command(command: &str) -> Option<SplitCommand> {
    let mut parts = Vec::new();
    let mut pending = String::new();
    let mut verbatim = false;
    let mut quoting: Option<Quote> = None;
    // True when the next character begins a word, which is where `#` comments.
    let mut word_begin = true;
    let mut stream = command.chars().peekable();

    while let Some(c) = stream.next() {
        if let Some(mode) = quoting {
            pending.push(c);
            match (mode, c) {
                (Quote::SQuoted | Quote::AnsicQuoted, '\'') | (Quote::DQuoted, '"') => {
                    quoting = None;
                }
                (Quote::DQuoted | Quote::AnsicQuoted, '\\') => pending.extend(stream.next()),
                (Quote::DQuoted, '`') => verbatim = true,
                (Quote::DQuoted, '$') if stream.peek() == Some(&'(') => verbatim = true,
                _ => {}
            }
            continue;
        }

        match c {
            ' ' | '\t' => {
                pending.push(c);
                word_begin = true;
            }
            '\n' => {
                push_segment(&mut parts, &mut pending);
                word_begin = true;
            }
            '#' if word_begin => while stream.next_if(|&next| next != '\n').is_some() {},
            '\\' => {
                pending.push(c);
                match stream.next() {
                    // A continuation does not end a word: `ls \` + newline +
                    // `#…` still comments.
                    Some('\n') => pending.push('\n'),
                    escaped => {
                        pending.extend(escaped);
                        word_begin = false;
                    }
                }
            }
            '\'' | '"' => {
                pending.push(c);
                quoting = Some(if c == '\'' {
                    Quote::SQuoted
                } else {
                    Quote::DQuoted
                });
                word_begin = false;
            }
            '$' => {
                pending.push(c);
                word_begin = false;
                match stream.peek() {
                    Some('\'') => quoting = Some(Quote::AnsicQuoted),
                    Some('"') => quoting = Some(Quote::DQuoted),
                    Some('(') => verbatim = true,
                    _ => {}
                }
                if quoting.is_some() {
                    pending.extend(stream.next());
                }
            }
            '`' => {
                pending.push(c);
                verbatim = true;
                word_begin = false;
            }
            ';' | '|' | '&' if !(c == '&' && stream.peek() == Some(&'>')) => {
                // `;;`, `||`, `|&` and `&&` each count as one operator.
                if matches!(
                    (c, stream.peek()),
                    (';', Some(';')) | ('|', Some('|' | '&')) | ('&', Some('&'))
                ) {
                    stream.next();
                }
                push_segment(&mut parts, &mut pending);
                word_begin = true;
            }
            '<' | '>' | '&' | '(' | ')' => {
                // A redirect — including its `&` (`2>&1`, `&>`) and `>|`, so
                // that neither reads as a separator — or a subshell.
                pending.push(c);
                if matches!(
                    (c, stream.peek()),
                    ('<' | '>', Some('&')) | ('>', Some('|'))
                ) {
                    pending.extend(stream.next());
                }
                verbatim = true;
                word_begin = true;
            }
            _ => {
                pending.push(c);
                word_begin = false;
            }
        }
    }

    if quoting.is_some() {
        return None;
    }
    push_segment(&mut parts, &mut pending);
    Some(SplitCommand { parts, verbatim })
}

/// Push the segment under construction onto `parts` unless it is blank.
fn push_segment(parts: &mut Vec<String>, pending: &mut String) {
    let done = std::mem::take(pending);
    match done.trim() {
        "" => {}
        segment => parts.push(segment.to_string()),
    }
}

/// Programs whose second word is a *subcommand* worth keeping in the rule.
/// `git *` would also cover `git push --force`, so `git status` keeps its
/// verb; for other programs the second token is merely an argument
/// (`python3 script.py` → `python3`), giving the `prefix:*` shape.
const SUBCOMMAND_TOOLS: &[&str] = &[
    "apt",
    "apt-get",
    "aws",
    "az",
    "brew",
    "bun",
    "bundle",
    "cargo",
    "composer",
    "conda",
    "deno",
    "dnf",
    "docker",
    "gcloud",
    "gem",
    "gh",
    "git",
    "glab",
    "go",
    "gradle",
    "helm",
    "just",
    "kubectl",
    "mise",
    "mvn",
    "npm",
    "pacman",
    "pip",
    "pip3",
    "pnpm",
    "podman",
    "poetry",
    "rake",
    "rustup",
    "snap",
    "systemctl",
    "terraform",
    "uv",
    "uvx",
    "yarn",
    "yum",
];

/// Programs that *execute other commands* — shells fed inline code, privilege
/// escalators, wrappers. A prefix such as `sudo` or `sh` would allow-list
/// anything they carry, so a segment led by one is never summarized.
const COMMAND_WRAPPERS: &[&str] = &[
    "bash", "busybox", "command", "dash", "doas", "env", "eval", "exec", "fish", "ksh", "nohup",
    "setsid", "sh", "source", "su", "sudo", "time", "timeout", "watch", "xargs", "zsh",
];

/// Bash's reserved words plus the builtins that run what they are handed
/// (`.` sources a file, `builtin` invokes a builtin by name). Each can lead a
/// segment without being its program, so a rule saved for one would cover
/// whatever runs behind it — say `then rm -rf ~` under the `then *` that an
/// earlier `if …; then …; fi` stored.
const RESERVED_LEADS: &[&str] = &[
    "!", ".", "[[", "builtin", "case", "coproc", "do", "elif", "else", "for", "function", "if",
    "select", "then", "until", "while", "{", "}",
];

/// Is this token a plain subcommand word (letters/digits/`-`/`_`) instead of
/// a flag, a path, or a value?
fn looks_like_subcommand(token: &str) -> bool {
    !token.is_empty()
        && !token.starts_with('-')
        && token
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The allowlist prefix for one segment: the program word, plus its
/// subcommand for tools that have them (`git status --short` → `git status`,
/// `python3 script.py` → `python3`, `ls -la` → `ls`). `None` when no prefix
/// can honestly summarize it: an environment assignment (`FOO=1 …` can
/// redirect what the program does — think `PATH=…`), a command wrapper
/// (`sudo …`, `sh -c …`, whose "argument" is itself a command), or a
/// reserved word (`then …`, `{ …`, `. file`). Any of these forces the whole
/// scope to an exact match.
#[must_use]
pub fn segment_prefix(segment: &str) -> Option<String> {
    let mut tokens = segment.split_whitespace();
    let first = tokens.next()?;
    let unsummarizable =
        first.contains('=') || COMMAND_WRAPPERS.contains(&first) || RESERVED_LEADS.contains(&first);
    match (unsummarizable, tokens.next()) {
        (true, _) => None,
        (false, Some(second))
            if SUBCOMMAND_TOOLS.contains(&first) && looks_like_subcommand(second) =>
        {
            Some(format!("{first} {second}"))
        }
        (false, _) => Some(first.to_string()),
    }
}

/// Reduce a command to what the session allowlist stores and displays.
#[must_use]
pub fn command_scope(command: &str) -> CommandScope {
    let exact = || CommandScope::Exact(command.trim().to_string());
    // An unclosed quote makes the line one bash refuses whole; nothing can be
    // summarized, so only the byte-identical command matches.
    let Some(split) = parse_command(command) else {
        return exact();
    };
    if split.verbatim || split.parts.is_empty() {
        return exact();
    }
    let mut keys = Vec::with_capacity(split.parts.len());
    for segment in &split.parts {
        let Some(prefix) = segment_prefix(segment) else {
            return exact();
        };
        keys.push(prefix);
    }
    let label = keys.last().cloned().unwrap_or_default();
    CommandScope::Prefixes { keys, label }
}
