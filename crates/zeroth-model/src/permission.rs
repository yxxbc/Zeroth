use zeroth_state::i18n::app;

/// What a pending request is asking permission to do — the prompt's title, its
/// body shape, and which option-2 label it offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PermissionKind {
    /// A `write` that creates a brand-new file: the body is its numbered
    /// contents.
    Write,
    /// An `edit`, or a `write` over an existing file: the body is the numbered
    /// diff hunks.
    Edit,
    /// A `bash` command: no framed body — the command and its description sit
    /// indented under the title.
    Bash,
    /// Input typed into an interactive session a `tty` command left running
    /// (`bash_session`, `docs/tools/interactive-shell.md`): the target is the
    /// session id (what "don't ask again for this session" remembers — never
    /// persisted), the body the input on one line (`print(1)⏎`), the detail
    /// the command the session runs — whose allowlist rule covers its input
    /// too, since `python3 *` already trusts that program with anything.
    Session,
}

/// One tool call waiting on the user's approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionRequest {
    /// The gate id this request is resolved by (`PermissionGate::next_id`).
    pub id: String,
    /// The **call** this request is about, when the asker has one — the same
    /// id the call's `ToolStart` and its batch summary carry
    /// (`docs/tools/parallel-tools.md`). A parallel batch asks every call's
    /// permission in the model's order *before* any of them starts, so the
    /// prompt cannot assume the asked-about call is the queue front: this id
    /// is what lets it show **that** call's `● name(args)` cell as its
    /// context, with the rest behind it. `None` for a request no wire call
    /// made — a scripted turn, a resumed prompt, a session hand-off.
    pub call_id: Option<String>,
    pub kind: PermissionKind,
    /// The file path (`Write`/`Edit`), the whole command (`Bash`), or the
    /// session id (`Session`).
    pub target: String,
    /// The framed body: the numbered contents / diff for a file change, the
    /// input on one line for a session, empty for a command (whose `target`
    /// *is* the body).
    pub body: String,
    /// The one-line description shown dim under the target: the model's own
    /// `description` argument for a `bash` call, the command a session runs.
    /// `None` for a file change (and for either when none is known).
    pub detail: Option<String>,
    /// The subagent type that asked (`general-purpose`), so the title can say
    /// `· from the general-purpose agent`. `None` for the main agent.
    pub agent: Option<String>,
    /// **Which** subagent asked — its roster id, stamped by the boundary that
    /// routes the request (`agents::AgentEvent` carries it), `None`
    /// for the main turn's own calls.
    ///
    /// The type above names the asker in the title; this identifies it. The
    /// prompt's context cells are "what raised this, on the screen you are
    /// looking at" (`docs/state/permissions.md`), and inside an agent session view
    /// that screen is one conversation among several running at once — so
    /// only an id can tell the viewed agent's own `⎿ Waiting…` batch from
    /// another agent's, or from the main turn's. Two agents can share a type.
    pub agent_id: Option<String>,
}

/// The session's permission posture — which tool calls ask before running.
/// Pinned at the footer's right edge (`{model} · {cwd}      auto`), cycled
/// with **Shift+Tab** in increasing autonomy (option 2 on a `write`/`edit`
/// prompt switches to `Edit` too), and persisted per project in
/// `permissions.json`. A session starts in [`Auto`](Self::Auto), the default,
/// unless the project saved another mode or the run is seeded with one.
/// See `docs/state/permissions.md`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PermissionMode {
    /// Ask before every `write`/`edit` **and** every `bash` command — Claude
    /// Code's default posture, and the only one that can't be wrong about
    /// what is safe, so a mode that can't be read degrades to it.
    Manual,
    /// Auto-approve `write`/`edit` (Claude Code's "auto-accept edits on");
    /// `bash` commands still ask until allow-listed.
    Edit,
    /// Claude Code's auto mode, and **the default**: `write`/`edit` run
    /// unasked like [`Edit`], and a `bash` command is reviewed by the
    /// **auto mode classifier** — a silent LLM safety check — instead of
    /// the user. An allowed call runs
    /// (its cell noting [`CLASSIFIER_ALLOWED_NOTE`]); a denied one is
    /// rejected with the classifier's reason; a classifier *failure* falls
    /// back to the ordinary prompt. See `docs/state/permissions.md`.
    ///
    /// [`Edit`]: Self::Edit
    #[default]
    Auto,
    /// Everything runs unasked — Claude Code's bypass-permissions posture.
    /// No prompt, no classifier: the user has taken the seatbelt off.
    Master,
}

impl PermissionMode {
    /// The footer / permissions-file label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Edit => "edit",
            Self::Auto => "auto",
            Self::Master => "master",
        }
    }

    /// The mode's **display** label — `label` stays the canonical,
    /// persisted/wire spelling (`manual`, `edit`, …) that `parse` and a
    /// hooks payload read; this is only what the footer paints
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

    /// Parse a persisted label; unknown text is `None` (callers default to
    /// [`Manual`](Self::Manual), so a hand-edited file degrades safely).
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim() {
            "manual" => Some(Self::Manual),
            "edit" => Some(Self::Edit),
            "auto" => Some(Self::Auto),
            "master" => Some(Self::Master),
            _ => None,
        }
    }

    /// The next mode in Shift+Tab's cycle — manual → edit → auto → master →
    /// manual, each step handing the session more autonomy.
    #[must_use]
    pub const fn cycled(self) -> Self {
        match self {
            Self::Manual => Self::Edit,
            Self::Edit => Self::Auto,
            Self::Auto => Self::Master,
            Self::Master => Self::Manual,
        }
    }
}

/// The mode `ZEROTH_PERMISSION_MODE` seeds a run with, given its value —
/// the `checkpoint::enabled_by_env` pattern: the boundary reads the variable
/// and this decides. Unset or blank seeds nothing, leaving it to the
/// project's saved mode or the default (`PermissionsFile::starting_mode`);
/// a mode name seeds that mode, in any case; anything else seeds
/// [`Manual`](PermissionMode::Manual) — the rule an unreadable saved label
/// follows too, so a seed that can't be read asks more, never less.
#[must_use]
pub fn mode_by_env(value: Option<&str>) -> Option<PermissionMode> {
    let value = value.map(str::trim).filter(|v| !v.is_empty())?;
    Some(PermissionMode::parse(&value.to_ascii_lowercase()).unwrap_or(PermissionMode::Manual))
}

/// A call an unattended gate refused (`docs/cli/headless.md` *Permissions*): the
/// request a prompt would have shown, and the call as the model made it —
/// what a headless run's `permission_denials` report, in Claude Code's terms.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermissionDecision {
    /// Option 1 — run this call, ask again next time.
    Approve,
    /// Option 2 — run it and remember the scope (`PermissionRules::remember`).
    ApproveAlways,
    /// Option 3 (or Tab's amended rejection) — don't run it; the model is told
    /// to stop and wait, with this feedback appended when present.
    Deny(Option<String>),
    /// Ctrl+E on a `bash` prompt — don't run it; ask the model to explain the
    /// command first.
    Explain,
}

/// What `crate::agent::run_agent`'s `approve` seam returns: run the
/// call, or resolve it without running it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Approval {
    /// Proceed — emit `ToolStart`, run the tool, emit `ToolEnd`.
    Allow,
    /// Proceed like [`Allow`](Self::Allow), and record `note` on the cell —
    /// how the call came to run without the user: the auto mode classifier's
    /// [`CLASSIFIER_ALLOWED_NOTE`], shown as a dim `⎿` row once the call
    /// resolves (`ToolCall::approval_note`, `docs/state/permissions.md`).
    AllowNoted { note: String },
    /// Don't run it. `display` is the short red cell output the user sees;
    /// `result` is the longer text the *model* reads as the tool result. Two
    /// fields so the cell can stay a one-liner while the instruction is
    /// complete (`docs/state/permissions.md`). `kind` says who refused it — the
    /// user, auto mode's classifier, a hook, nobody there to ask — which the
    /// rollout's `tool` line records as its `error_kind`
    /// (`docs/state/rollout-records.md`).
    Reject {
        display: String,
        result: String,
        kind: crate::events::ToolErrorKind,
    },
}

/// The prompt's title for a request kind — coloured in the rendered prompt.
#[must_use]
pub fn title(kind: PermissionKind) -> &'static str {
    match kind {
        PermissionKind::Write => app::permission_title_write(),
        PermissionKind::Edit => app::permission_title_edit(),
        PermissionKind::Bash => app::permission_title_bash(),
        PermissionKind::Session => app::permission_title_session(),
    }
}

/// The last path component of `path` (what the question names), falling back to
/// the whole string when there is no separator.
#[must_use]
pub fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// The prompt's question line.
#[must_use]
pub fn question(request: &PermissionRequest) -> String {
    match request.kind {
        PermissionKind::Write => app::permission_question_create(file_name(&request.target)),
        PermissionKind::Edit => app::permission_question_edit(file_name(&request.target)),
        PermissionKind::Bash => app::permission_question_proceed().to_string(),
        PermissionKind::Session => app::permission_question_send_input().to_string(),
    }
}

/// How many options every prompt offers (Yes / remember / No) — the length of
/// [`options`]. Shared so the key map's clamp and the cursor's seat on the
/// highlighted row (`ui::cursor_position`) count the same rows the renderer
/// draws.
pub const OPTION_COUNT: usize = 3;

/// The three option labels, in order — the numbered rows under the question.
///
/// The `bash` remember row names the rule it would store —
/// [`CommandScope::display`]'s `{prefix} *`, the star saying "this program,
/// any arguments" (an exact-only scope shows the whole command, no star) —
/// and is picked with `2` or ↑/↓ + Enter, like Claude Code. The file-change
/// remember row carries its shortcut: **Shift+Tab**, the permission-mode toggle,
/// because choosing it *is* the switch to [`PermissionMode::Edit`].
#[must_use]
pub fn options(request: &PermissionRequest, _project: Option<&str>) -> [String; OPTION_COUNT] {
    let remember = match request.kind {
        PermissionKind::Bash => {
            app::permission_option_remember_bash(&command_scope(&request.target).display())
        }
        // The session is the scope: its id is remembered in memory for as
        // long as it runs, never as a rule (docs/tools/interactive-shell.md).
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

/// The hint row's `(key, label)` pairs — Ctrl+E only exists for a command.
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

/// The label introducing Tab's amended instructions on the rejected cell's
/// second line — the user-facing short form of the sentence
/// [`denial_result`] hands the model.
fn amend_display_label() -> &'static str {
    app::permission_amend_label()
}

/// The short output recorded on the rejected call's red cell, with Tab's
/// amended instructions on a second line when the user typed some — the only
/// place the transcript records what they asked for instead (the model reads
/// the fuller [`denial_result`]). Whitespace-only feedback is no feedback.
#[must_use]
pub fn denied_display(request: &PermissionRequest, feedback: Option<&str>) -> String {
    let headline = match request.kind {
        PermissionKind::Write => app::permission_denied_write(file_name(&request.target)),
        PermissionKind::Edit => app::permission_denied_edit(file_name(&request.target)),
        PermissionKind::Bash => app::permission_denied_command().to_string(),
        PermissionKind::Session => app::permission_denied_input().to_string(),
    };
    match feedback.map(str::trim).filter(|f| !f.is_empty()) {
        Some(text) => format!("{headline}\n{}{text}", amend_display_label()),
        None => headline,
    }
}

/// The model-facing tool result for a rejection — Claude Code's wording, with
/// the amended feedback appended when the user typed some.
#[must_use]
pub fn denial_result(feedback: Option<&str>) -> String {
    let base = "The user doesn't want to proceed with this tool use. The tool use was rejected \
                (eg. if it was a file edit, the new_string was NOT written to the file). STOP \
                what you are doing and wait for the user to tell you how to proceed.";
    match feedback.map(str::trim).filter(|f| !f.is_empty()) {
        Some(text) => {
            format!("{base}\nThe user provided the following instructions instead: {text}")
        }
        None => base.to_string(),
    }
}

/// The short output a call refused by an **unattended** gate records — a
/// headless run's, where nobody can answer a prompt (`docs/cli/headless.md`).
pub const UNATTENDED_DISPLAY: &str = "Not run: needs approval (headless run)";

/// The model-facing tool result for a call an unattended gate refused: it
/// did not run, nobody can approve it, and what to do instead — the
/// classifier denial's posture (carry on, never bypass the intent), minus
/// its "stop and ask", since nobody is there to ask.
pub const UNATTENDED_RESULT: &str = "This tool call needs the user's approval, and this run \
     is non-interactive (headless): nobody can approve it, so it was not executed (a file \
     change was not written). Do not retry it, and do not work around it with another tool \
     that does the same thing. Continue with what does not need it; if it is essential, end \
     your answer by saying what you needed to run and why — the user can allow it with \
     --permission-mode or an allowlist rule.";

/// The short output a call records when an **unattended** gate refused it
/// because auto mode's safety check failed rather than ruled — an error, not
/// a denial (`docs/cli/headless.md` *Permissions*).
pub const CHECK_FAILED_DISPLAY: &str = "Not run: the safety check failed (headless run)";

/// The model-facing tool result for that call: the check failed, nobody else
/// can approve the call, and the model may retry it **once** — where
/// [`UNATTENDED_RESULT`] says a retry would be refused the same way. A
/// second failure on the same call answers with [`CHECK_FAILED_AGAIN_RESULT`]
/// instead (`PermissionGate::first_check_failure`).
pub const CHECK_FAILED_RESULT: &str = "This tool call was not executed. In this \
     non-interactive (headless) run, auto mode's safety check approves calls in place of the \
     user, and the check failed with an error before it reached a decision — this is not a \
     denial, and nobody else can approve the call. You may retry this exact call once. If the \
     check fails again, do not retry it: continue with what does not need it, and if it is \
     essential, end your answer by saying what you needed to run and why.";

/// The short output of a call whose safety check failed again.
pub const CHECK_FAILED_AGAIN_DISPLAY: &str =
    "Not run: the safety check failed again (headless run)";

/// The model-facing tool result once the check has failed on the same call
/// before: no invitation left, so a check that keeps failing can never hold
/// the model in a loop of retries.
pub const CHECK_FAILED_AGAIN_RESULT: &str = "This tool call was not executed: auto mode's \
     safety check failed again, and nobody else can approve the call in this non-interactive \
     (headless) run. Do not retry it. Continue with what does not need it; if it is essential, \
     end your answer by saying what you needed to run and why.";

/// The model-facing tool result for Ctrl+E — explain the command instead of
/// running it.
#[must_use]
pub fn explain_result(request: &PermissionRequest) -> String {
    format!(
        "The user asked for an explanation instead of running this command. Do NOT run it yet. \
         Explain what `{}` does, what it would change, and why you want to run it, then ask \
         whether to proceed.",
        request.target
    )
}

/// The short output recorded on the cell for a Ctrl+E rejection.
#[must_use]
pub fn explain_display() -> String {
    app::permission_explain_display().to_string()
}

/// The dim note appended to a cell the classifier allowed — the transcript's
/// record that no human approved this call.
pub const CLASSIFIER_ALLOWED_NOTE: &str = "Allowed by auto mode classifier";

/// The short output recorded on a cell the classifier **denied** — the red
/// counterpart of [`CLASSIFIER_ALLOWED_NOTE`], with the classifier's reason
/// on a second line when it gave one (the amend-feedback shape).
#[must_use]
pub fn classifier_denied_display(reason: Option<&str>) -> String {
    match reason.map(str::trim).filter(|r| !r.is_empty()) {
        Some(reason) => app::permission_classifier_reason(reason),
        None => app::permission_classifier_denied().to_string(),
    }
}

/// The model-facing tool result for a classifier denial — adapted from
/// Claude Code's auto-mode rejection message: the call did not run, other
/// work may continue, a safer approach is fine, but the intent behind the
/// denial must not be bypassed; if the capability is essential, stop and ask
/// the user.
#[must_use]
pub fn classifier_denial_result(reason: Option<&str>) -> String {
    let reason = match reason.map(str::trim).filter(|r| !r.is_empty()) {
        Some(reason) => format!(" Reason: {reason}."),
        None => String::new(),
    };
    format!(
        "Permission for this tool call was denied by the auto mode classifier.{reason} \
         The call was not executed. If you have other tasks that don't depend on this \
         action, continue working on those. You may try to accomplish the goal in a safer, \
         narrower way, but do not attempt to bypass the intent behind this denial. If this \
         capability is essential to the user's request, STOP and explain what you were \
         trying to do and why — the user can approve it in manual mode, run the action \
         themselves, or switch modes (shift+tab)."
    )
}

/// What a `bash` command's "don't ask again" remembers — see
/// `docs/state/permissions.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandScope {
    /// Every segment reduced to a safe prefix. `keys` are all of them (all must
    /// be allow-listed for a later command to pass); `label` names the last —
    /// the command the user reads as the action.
    Prefixes { keys: Vec<String>, label: String },
    /// A segment carries a redirect or a substitution, which a prefix can't
    /// summarize: only this exact command is ever remembered or matched.
    Exact(String),
}

impl CommandScope {
    /// The rule's bare name: the labelled prefix, or the exact command.
    #[must_use]
    pub fn label(&self) -> &str {
        match self {
            Self::Prefixes { label, .. } => label,
            Self::Exact(command) => command,
        }
    }

    /// What the option-2 label and the boundary's toast show: a prefix rule
    /// as `{prefix} *` — the star saying "this program, any arguments",
    /// Claude Code's `Bash(prefix:*)` — and an exact rule as the whole
    /// command, whose promise is exactly itself.
    #[must_use]
    pub fn display(&self) -> String {
        match self {
            Self::Prefixes { label, .. } => format!("{label} *"),
            Self::Exact(command) => command.clone(),
        }
    }

    /// The keys stored in the session allowlist when the user picks option 2.
    #[must_use]
    pub fn keys(&self) -> Vec<String> {
        match self {
            Self::Prefixes { keys, .. } => keys.clone(),
            Self::Exact(command) => vec![command.clone()],
        }
    }
}

/// Split a command into its pipeline/list segments on `|`, `||`, `&&`, `&`,
/// `;` and newlines the way `bash -c` does (`scan_command`): quotes keep an
/// operator literal, a backslash escapes the next character, and a `#`
/// comment hides nothing. Empty segments are dropped; a quote that never
/// closes leaves the command whole, as one segment.
#[must_use]
pub fn command_segments(command: &str) -> Vec<String> {
    scan_command(command).map_or_else(
        || {
            Some(command.trim())
                .filter(|command| !command.is_empty())
                .map(String::from)
                .into_iter()
                .collect()
        },
        |scanned| scanned.segments,
    )
}

/// A command as `bash -c` splits it: its segments, and whether anything in
/// it is beyond what a prefix can summarize.
struct Scanned {
    /// Each segment's text as written — trimmed, comments dropped, blank ones
    /// left out.
    segments: Vec<String>,
    /// A redirect, a substitution or a subshell's parenthesis outside quotes,
    /// or a substitution inside double quotes, where it still runs: a prefix
    /// would silently drop it, so the scope can only be exact. Quotes defuse
    /// the rest — `echo "a > b"` redirects nothing.
    exact: bool,
}

/// The quotes the scanner is inside.
#[derive(Clone, Copy)]
enum Quoting {
    /// `'…'`: nothing is special but the closing quote.
    Single,
    /// `"…"` and `$"…"`: a backslash escapes, a substitution runs.
    Double,
    /// `$'…'`: a backslash escapes, `\'` included, and nothing runs.
    AnsiC,
}

/// Read `command` the way `bash -c` does, as far as splitting it goes. A
/// saved rule matches a command segment by segment, so a segment read as one
/// that bash runs as two lets a rule cover a command nobody approved: the
/// old quote-only splitter read `echo \"; rm -rf ~; echo \"` as one `echo`.
/// Outside quotes a backslash escapes the next character (before a newline
/// it continues the line, and is removed whole), and a `#` opening a word
/// comments out the rest of its line. `None` for a quote that never closes —
/// a line bash refuses.
fn scan_command(command: &str) -> Option<Scanned> {
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut exact = false;
    let mut quoting: Option<Quoting> = None;
    // Whether the next character opens a word — where a `#` comments.
    let mut word_start = true;
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        if let Some(inside) = quoting {
            current.push(c);
            match (inside, c) {
                (Quoting::Single | Quoting::AnsiC, '\'') | (Quoting::Double, '"') => {
                    quoting = None;
                }
                (Quoting::Double | Quoting::AnsiC, '\\') => current.extend(chars.next()),
                (Quoting::Double, '`') => exact = true,
                (Quoting::Double, '$') if chars.peek() == Some(&'(') => exact = true,
                _ => {}
            }
            continue;
        }
        match c {
            ' ' | '\t' => {
                current.push(c);
                word_start = true;
            }
            '\n' => {
                end_segment(&mut segments, &mut current);
                word_start = true;
            }
            '#' if word_start => while chars.next_if(|&next| next != '\n').is_some() {},
            '\\' => {
                current.push(c);
                match chars.next() {
                    // The word state a continuation interrupts carries on
                    // past it: `ls \` + newline + `#…` still comments.
                    Some('\n') => current.push('\n'),
                    escaped => {
                        current.extend(escaped);
                        word_start = false;
                    }
                }
            }
            '\'' | '"' => {
                current.push(c);
                quoting = Some(if c == '\'' {
                    Quoting::Single
                } else {
                    Quoting::Double
                });
                word_start = false;
            }
            '$' => {
                current.push(c);
                word_start = false;
                match chars.peek() {
                    Some('\'') => quoting = Some(Quoting::AnsiC),
                    Some('"') => quoting = Some(Quoting::Double),
                    Some('(') => exact = true,
                    _ => {}
                }
                if quoting.is_some() {
                    current.extend(chars.next());
                }
            }
            '`' => {
                current.push(c);
                exact = true;
                word_start = false;
            }
            ';' | '|' | '&' if !(c == '&' && chars.peek() == Some(&'>')) => {
                // `;;`, `||`, `|&` and `&&` are one operator each.
                if matches!(
                    (c, chars.peek()),
                    (';', Some(';')) | ('|', Some('|' | '&')) | ('&', Some('&'))
                ) {
                    chars.next();
                }
                end_segment(&mut segments, &mut current);
                word_start = true;
            }
            '<' | '>' | '&' | '(' | ')' => {
                // A redirect — its `&` (`2>&1`, `&>`) and `>|` included, so
                // neither reads as a separator — or a subshell.
                current.push(c);
                if matches!((c, chars.peek()), ('<' | '>', Some('&')) | ('>', Some('|'))) {
                    current.extend(chars.next());
                }
                exact = true;
                word_start = true;
            }
            _ => {
                current.push(c);
                word_start = false;
            }
        }
    }
    if quoting.is_some() {
        return None;
    }
    end_segment(&mut segments, &mut current);
    Some(Scanned { segments, exact })
}

/// Move the segment being read into `segments`, unless it is blank.
fn end_segment(segments: &mut Vec<String>, current: &mut String) {
    let segment = std::mem::take(current);
    let segment = segment.trim();
    if !segment.is_empty() {
        segments.push(segment.to_string());
    }
}

/// Programs whose second word is a *subcommand* worth keeping in the rule:
/// `git *` would cover `git push --force`, so `git status` keeps its verb —
/// while for everything else the second token is an argument
/// (`python3 script.py` → `python3`), Claude Code's `prefix:*` shape.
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

/// Programs that *run other commands* — shells taking inline code, privilege
/// escalators, wrappers. A prefix like `sudo` or `sh` would allow-list every
/// command they can carry, so a segment led by one is never summarized.
const COMMAND_WRAPPERS: &[&str] = &[
    "bash", "busybox", "command", "dash", "doas", "env", "eval", "exec", "fish", "ksh", "nohup",
    "setsid", "sh", "source", "su", "sudo", "time", "timeout", "watch", "xargs", "zsh",
];

/// Bash's reserved words, and the builtins that run what they are handed
/// (`.` sources a file, `builtin` runs a builtin by name): each leads a
/// segment without being its program, so a rule stored for one would cover
/// whatever runs behind it — `then rm -rf ~` under the `then *` an earlier
/// `if …; then …; fi` stored.
const RESERVED_LEADS: &[&str] = &[
    "!", ".", "[[", "builtin", "case", "coproc", "do", "elif", "else", "for", "function", "if",
    "select", "then", "until", "while", "{", "}",
];

/// Is this token a bare subcommand word (letters/digits/`-`/`_`) rather than a
/// flag, a path, or a value?
fn subcommand_like(token: &str) -> bool {
    !token.is_empty()
        && !token.starts_with('-')
        && token
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// One segment's allowlist prefix — the program word, plus its subcommand for
/// the tools that have them (`git status --short` → `git status`,
/// `python3 script.py` → `python3`, `ls -la` → `ls`). `None` when no prefix
/// can honestly summarize the segment: an env assignment (`FOO=1 …` can
/// redirect what the program does — think `PATH=…`), a command wrapper
/// (`sudo …`, `sh -c …` — the "argument" is itself a command) or a reserved
/// word (`then …`, `{ …`, `. file`), all of which degrade the whole scope to
/// an exact match.
#[must_use]
pub fn segment_prefix(segment: &str) -> Option<String> {
    let mut tokens = segment.split_whitespace();
    let first = tokens.next()?;
    if first.contains('=') || COMMAND_WRAPPERS.contains(&first) || RESERVED_LEADS.contains(&first) {
        return None;
    }
    match tokens.next() {
        Some(second) if SUBCOMMAND_TOOLS.contains(&first) && subcommand_like(second) => {
            Some(format!("{first} {second}"))
        }
        _ => Some(first.to_string()),
    }
}

/// Reduce a command to what the session allowlist stores and shows.
#[must_use]
pub fn command_scope(command: &str) -> CommandScope {
    let exact = || CommandScope::Exact(command.trim().to_string());
    // A quote that never closes is a line bash refuses whole: there is no
    // segment to summarize, so only the byte-identical command matches.
    let Some(scanned) = scan_command(command) else {
        return exact();
    };
    if scanned.exact || scanned.segments.is_empty() {
        return exact();
    }
    let mut keys = Vec::new();
    for segment in &scanned.segments {
        match segment_prefix(segment) {
            Some(prefix) => keys.push(prefix),
            None => return exact(),
        }
    }
    let label = keys.last().cloned().unwrap_or_default();
    CommandScope::Prefixes { keys, label }
}
