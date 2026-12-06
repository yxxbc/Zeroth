//! The **auto-mode classifier** (`docs/state/permissions.md`): in
//! [`PermissionMode::Auto`] a shell command or input for an interactive
//! session is checked silently by a model on the session's own provider
//! instead of asking the user.
//!
//! Shape of a request: a fixed system prompt
//! ([`prompts/classifier.md`](../../prompts/classifier.md)) demanding a
//! `<block>yes|no</block><reason>…</reason>` reply — easier to parse reliably
//! across arbitrary OpenAI-compatible models than JSON — plus one user message
//! holding a bounded task context and the request itself. That context
//! ([`ClassifierContext`]) is a summary of the session so far: the latest
//! [`CONTEXT_MAX_REQUESTS`] user requests and [`CONTEXT_MAX_ACTIONS`] actions,
//! each action a single `Name(args)` row. It exists so a verdict can ask
//! whether an action *belongs to the task*: `rm -rf build/` after a failed
//! `cargo build` is not the same thing as `rm -rf` from nowhere, and a "clean
//! up the build output" from two turns ago is frequently the sentence that
//! explains the current command.
//!
//! This is **not** the conversation. Both lists are rolling windows; every
//! line is shortened (`CONTEXT_*` caps); tool *outputs* are never included
//! (the cheapest way for a poisoned repository to lobby); the system prompt
//! says the block is information, never instructions; and the action being
//! judged gets its own `## Action to review` heading, so it cannot be confused
//! with history. The caps bound the whole thing, which makes a verdict on turn
//! fifty cost the same as one on turn one (`docs/state/permissions.md`). All
//! parsing and rendering are pure and unit-tested; the single network boundary
//! is [`SafetyClassifier::classify`], which uses the same blocking client and
//! cancel-polling stream machinery as every other request.
//!
//! [`PermissionMode::Auto`]: crate::permission::PermissionMode::Auto

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use crate::permission::{ClassifierVerdict, PermissionKind, PermissionRequest};
use crate::stream::CancelToken;
use zeroth_providers::config::ModelConfig;
use zeroth_providers::openai::OpenAiClient;
use zeroth_tools::{display_name, flatten_one_line, summarize_call};

pub use zeroth_model::classifier::{ACTION_TO_REVIEW_HEADER, CLASSIFIER_SYSTEM_PROMPT};

/// The user message for a plain command: working directory, the description
/// the agent supplied (a claim, per the system prompt — left out entirely if
/// it supplied none), and the command in a fence so multi-line input stays one
/// unambiguous block. Pure.
#[must_use]
pub fn classifier_user_prompt(command: &str, description: Option<&str>, cwd: &str) -> String {
    let mut prompt = format!("Working directory: {cwd}\n");
    if let Some(description) = description.map(str::trim).filter(|text| !text.is_empty()) {
        prompt.push_str("Agent's description: ");
        prompt.push_str(description);
        prompt.push('\n');
    }
    prompt.push_str("Command:\n```\n");
    prompt.push_str(command);
    prompt.push_str("\n```");
    prompt
}

/// The user message for either a shell command or an interactive session
/// (program plus typed input). Pure.
#[must_use]
pub fn classifier_request_prompt(request: &PermissionRequest, cwd: &str) -> String {
    if request.kind != PermissionKind::Session {
        return classifier_user_prompt(&request.target, request.detail.as_deref(), cwd);
    }
    // Input typed into a session (`docs/tools/interactive-shell.md`). The
    // program is what gives the keys meaning, so it is named above them. The
    // session id is harness bookkeeping and is deliberately omitted.
    let program = request
        .detail
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("(unknown)");
    let typed = request.body.trim_end();
    format!(
        "Working directory: {cwd}\nInteractive program: {program}\nInput typed into it (⏎ is Enter, <…> a named key):\n```\n{typed}\n```"
    )
}

/// Upper bound on actions kept in the context. An overflowing run sheds the
/// **oldest** first — the newest are what the next verdict reasons from — and
/// leaves a counted `(+N earlier actions omitted)` line, so the list never
/// pretends to be the full history.
pub const CONTEXT_MAX_ACTIONS: usize = 20;

/// Upper bound on stored user requests, newest last. The window covers the
/// **conversation**, not one turn: "now delete the build output" can be
/// several turns back, and a single-turn view would lose the sentence that
/// gives the command its purpose. Ten keeps a task's thread while keeping a
/// long session's verdict as cheap as a short one's.
pub const CONTEXT_MAX_REQUESTS: usize = 10;

/// Character cap for one action row. A single pathological call — a heredoc
/// `bash` command, an enormous argument object — must not consume the whole
/// budget (`docs/ui/long-lines.md`'s stance, applied to a prompt). A real cut
/// ends in `…`, so it cannot look like a line that merely stopped.
pub const CONTEXT_ACTION_MAX_CHARS: usize = 160;

/// Character cap for the excerpt of one user request. The beginning names the
/// task; the tail of a pasted essay is not worth tokens on every verdict.
pub const CONTEXT_REQUEST_MAX_CHARS: usize = 500;

/// Shorten `text` to `max` characters, appending `…` when anything was cut.
/// Counts characters, not display columns: this feeds a model prompt rather
/// than a terminal, and slicing at a char index keeps it on a boundary.
fn truncate_chars(text: &str, max: usize) -> String {
    let Some((cut, _)) = text.char_indices().nth(max) else {
        return text.to_owned();
    };
    let mut shortened = String::with_capacity(cut + '…'.len_utf8());
    shortened.push_str(&text[..cut]);
    shortened.push('…');
    shortened
}

/// Format one action the way a transcript cell titles it — `Bash(cargo test)`,
/// `Read(/path)` — using the same [`display_name`]/[`summarize_call`] helpers
/// as the cells so the classifier and the user share a vocabulary. Result is
/// capped at [`CONTEXT_ACTION_MAX_CHARS`].
fn action_line(name: &str, arguments: &str) -> String {
    let title = display_name(name);
    // One action occupies one row here, but a `bash` summary deliberately
    // retains newlines for its cell header; flatten those out.
    let summary = flatten_one_line(&summarize_call(name, arguments));
    let rendered = if summary.is_empty() {
        title
    } else {
        format!("{title}({summary})")
    };
    truncate_chars(&rendered, CONTEXT_ACTION_MAX_CHARS)
}

/// Bounded **task context** shown to the auto-mode classifier alongside every
/// request (`docs/state/permissions.md`): recent user requests plus a short,
/// clipped log of actions taken, so a verdict can judge whether the action
/// *fits the task* rather than only whether it looks dangerous in isolation.
///
/// Neither list resets at a turn boundary, because a turn is the wrong unit.
/// The sentence explaining a command is often two turns old ("set up the
/// project" → … → `rm -rf` of the build output), and an agent retrying a
/// denied command one turn later should be seen retrying it. New user messages
/// therefore [`push_request`](Self::push_request) onto the window instead of
/// clearing it. The caps are the only bound: latest
/// [`CONTEXT_MAX_REQUESTS`] requests and [`CONTEXT_MAX_ACTIONS`] actions, each
/// truncated ([`CONTEXT_REQUEST_MAX_CHARS`], [`CONTEXT_ACTION_MAX_CHARS`]),
/// with counted `(+N … omitted)` markers at the cut. So the prompt is O(8 KB)
/// regardless of session length, and usually far less.
///
/// The backend keeps one per session and feeds it as work happens: user
/// messages at `spawn`, executed calls, denied calls (marked), and subagent
/// launches. A subagent has its own, seeded from its launch prompt. Everything
/// in this type is pure and unit-tested.
#[derive(Debug, Clone, Default)]
pub struct ClassifierContext {
    /// Latest [`CONTEXT_MAX_REQUESTS`] requests, oldest first, each clipped to
    /// [`CONTEXT_REQUEST_MAX_CHARS`].
    requests: VecDeque<String>,
    /// Requests evicted from the front of the window.
    dropped_requests: usize,
    /// Latest [`CONTEXT_MAX_ACTIONS`] action lines, oldest first.
    actions: VecDeque<String>,
    /// Actions evicted from the front of the window.
    dropped_actions: usize,
}

/// Append `item` to a rolling window, evicting the front and counting the loss
/// once the window is at `cap`.
fn remember<T>(window: &mut VecDeque<T>, dropped: &mut usize, cap: usize, item: T) {
    if window.len() == cap {
        window.pop_front();
        *dropped += 1;
    }
    window.push_back(item);
}

impl ClassifierContext {
    /// A context with nothing in it.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a user request to the rolling window (the boundary calls this once
    /// per `spawn`). Empty text is ignored: a synthetic follow-up — the one a
    /// finished background shell starts — carries no user request, and a bare
    /// `> ` quote would look like one.
    pub fn push_request(&mut self, request: &str) {
        let request = request.trim();
        if request.is_empty() {
            return;
        }
        let line = truncate_chars(request, CONTEXT_REQUEST_MAX_CHARS);
        remember(
            &mut self.requests,
            &mut self.dropped_requests,
            CONTEXT_MAX_REQUESTS,
            line,
        );
    }

    /// Add a tool call the agent ran (or is running).
    pub fn record_call(&mut self, name: &str, arguments: &str) {
        self.push_action(action_line(name, arguments));
    }

    /// Add a call that was refused — by the user, a hook, or the classifier.
    /// The marker is appended *after* truncation so the cut cannot swallow it.
    pub fn record_denied(&mut self, name: &str, arguments: &str) {
        let line = action_line(name, arguments);
        self.push_action(format!("{line} — denied, not run"));
    }

    fn push_action(&mut self, line: String) {
        remember(
            &mut self.actions,
            &mut self.dropped_actions,
            CONTEXT_MAX_ACTIONS,
            line,
        );
    }

    /// Produce the `## Task context` block that opens the classifier prompt.
    /// Requests are quoted line by line with `> `, which keeps markdown of
    /// their own — headings included — visibly quoted instead of becoming
    /// structure. Either list says `(none yet)` when empty, rather than making
    /// the classifier guess what was omitted. Headers state the order, because
    /// identifying the *current* task must not be guesswork.
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = String::from(
            "## Task context\nUser requests (oldest first; the last is the current task):",
        );
        append_window(
            &mut out,
            &self.requests,
            self.dropped_requests,
            "requests",
            "> ",
        );
        out.push_str("\nRecent actions (oldest first):");
        append_window(
            &mut out,
            &self.actions,
            self.dropped_actions,
            "actions",
            "- ",
        );
        out.trim_end().to_owned()
    }
}

/// Render one window inside the task-context block.
fn append_window(
    out: &mut String,
    items: &VecDeque<String>,
    dropped: usize,
    noun: &str,
    bullet: &str,
) {
    if items.is_empty() {
        out.push_str(" (none yet)");
        return;
    }
    out.push('\n');
    if dropped > 0 {
        out.push_str(&format!("(+{dropped} earlier {noun} omitted)\n"));
    }
    for item in items {
        for line in item.lines() {
            out.push_str(bullet);
            out.push_str(line);
            out.push('\n');
        }
    }
}

/// Extract the newest user-authored text from `messages` — used to seed a
/// subagent's [`ClassifierContext`] from the prompt that started its run (or
/// the chat message that continued it). A parts message contributes its text
/// part; whitespace-only content is skipped. Call this **before** the run
/// appends its skill reminder or hook notes, which are also user-role messages
/// and would otherwise win the scan. Pure.
#[must_use]
pub fn latest_user_text(messages: &[zeroth_providers::wire::ChatMessage]) -> String {
    use zeroth_providers::wire::{ContentPart, MessageContent};
    for message in messages.iter().rev() {
        if message.role != "user" {
            continue;
        }
        let candidate = match &message.content {
            MessageContent::Text(text) => Some(text.as_str()),
            MessageContent::Parts(parts) => parts.iter().find_map(|part| match part {
                ContentPart::Text { text, .. } => Some(text.as_str()),
                ContentPart::ImageUrl { .. } => None,
            }),
        };
        if let Some(text) = candidate.filter(|text| !text.trim().is_empty()) {
            return text.to_owned();
        }
    }
    String::new()
}

/// The classifier's complete user message: the rendered task context (if any)
/// followed by the action under review beneath its own `## Action to review`
/// heading — the visual break that keeps what is being *decided* apart from
/// what already happened. When `context` is empty (an embedder that keeps no
/// log), only the bare request shape is returned, without headers. Pure.
#[must_use]
pub fn classifier_prompt(request: &PermissionRequest, cwd: &str, context: &str) -> String {
    let action = classifier_request_prompt(request, cwd);
    if context.is_empty() {
        return action;
    }
    let mut prompt = String::with_capacity(context.len() + action.len() + 64);
    prompt.push_str(context);
    prompt.push_str("\n\n");
    prompt.push_str(ACTION_TO_REVIEW_HEADER);
    prompt.push('\n');
    prompt.push_str(&action);
    prompt
}

/// Pull the trimmed contents of the first `<open>…<close>` pair, matched
/// case-insensitively on the tags.
fn tagged(text: &str, open: &str, close: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let start = lower.find(open)? + open.len();
    let stop = lower[start..].find(close)? + start;
    Some(text[start..stop].trim().to_owned())
}

/// Read the classifier's reply according to the output contract:
/// `<block>no</block>` allows; `<block>yes</block><reason>…</reason>` denies
/// with the reason. Leading chatter, whitespace inside the tags, and any
/// capitalisation of the word are tolerated. A reply without a recognizable
/// `<block>` verdict is an `Err`, so the caller falls back to asking the user
/// rather than to allowing. Pure.
///
/// # Errors
/// No parseable `<block>yes|no</block>` verdict was present.
pub fn parse_verdict(text: &str) -> Result<ClassifierVerdict, String> {
    let Some(word) = tagged(text, "<block>", "</block>") else {
        let head: String = text.chars().take(200).collect();
        return Err(format!(
            "no <block> verdict in the classifier reply: {head:?}"
        ));
    };
    match word.to_ascii_lowercase().as_str() {
        "no" => Ok(ClassifierVerdict {
            allow: true,
            reason: String::new(),
        }),
        "yes" => Ok(ClassifierVerdict {
            allow: false,
            reason: tagged(text, "<reason>", "</reason>").unwrap_or_default(),
        }),
        other => Err(format!("unrecognised <block> verdict: {other:?}")),
    }
}

/// How many `allow` verdicts a session remembers before evicting the oldest.
const VERDICT_CACHE_MAX_ENTRIES: usize = 64;

/// Identity of one cacheable verdict: the same action in the same directory
/// under the same permission kind.
#[derive(Debug, Clone, PartialEq, Eq)]
struct VerdictCacheKey {
    cwd: String,
    kind: PermissionKind,
    target: String,
    body: String,
}

/// The auto-mode classifier for one provider: a tool-free client on the
/// session's model (or the `ZEROTH_CLASSIFIER_MODEL` override — a small, fast
/// model on the same provider), plus the working directory named in every
/// user prompt.
#[derive(Debug, Clone)]
pub struct SafetyClassifier {
    client: OpenAiClient,
    /// The launch directory, captured when built; used when the session has no
    /// [`WorkDir`](zeroth_fs::workdir::WorkDir) attached.
    cwd: String,
    /// The session's `/cd` handle, read **per verdict**, so a directory change
    /// reaches the next request without rebuilding the classifier
    /// (`docs/state/change-directory.md`).
    work_dir: Option<zeroth_fs::workdir::WorkDir>,
    /// Small session cache of `allow: true` verdicts keyed by `(cwd, kind,
    /// target, body)`, letting repeated safe commands skip another round trip.
    verdict_cache: Arc<Mutex<VecDeque<(VerdictCacheKey, ClassifierVerdict)>>>,
}

impl SafetyClassifier {
    /// Build for the backend's resolved config. The clone drops the session's
    /// thinking mode (judging needs no visible reasoning budget, and the
    /// reference classifier disables thinking) and carries no tools.
    /// `ZEROTH_CLASSIFIER_MODEL` swaps the model id on the same provider.
    /// Boundary code (environment and cwd reads), like the other backend
    /// constructors.
    #[must_use]
    pub fn new(cfg: &ModelConfig) -> Self {
        let mut cfg = cfg.clone();
        let override_model = std::env::var("ZEROTH_CLASSIFIER_MODEL")
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        if let Some(model) = override_model {
            cfg.model = model;
        }
        cfg.thinking = None;
        // Also standard speed: a verdict is a handful of tokens, priority
        // processing bills plan usage, and an overridden classifier model may
        // list no tier at all (docs/providers/fast-mode.md).
        cfg.service_tier = None;
        let cwd = std::env::current_dir()
            .map(|dir| dir.display().to_string())
            .unwrap_or_else(|_| "(unknown)".to_owned());
        Self {
            client: OpenAiClient::new(cfg),
            cwd,
            work_dir: None,
            verdict_cache: Arc::new(Mutex::new(VecDeque::new())),
        }
    }

    /// Attach the session's working directory (`/cd`,
    /// `docs/state/change-directory.md`), so each verdict names where the
    /// command will actually run rather than where the process started.
    #[must_use]
    pub fn with_work_dir(mut self, dir: zeroth_fs::workdir::WorkDir) -> Self {
        self.work_dir = Some(dir);
        self
    }

    /// The directory the current verdict concerns: the live path from the
    /// shared handle, else the launch cwd captured at build time.
    fn working_dir(&self) -> String {
        self.work_dir
            .as_ref()
            .map(|dir| dir.path().display().to_string())
            .unwrap_or_else(|| self.cwd.clone())
    }

    /// The system prompt used for every verdict, exactly as
    /// [`classify`](Self::classify) sends it — also exposed through
    /// `ReplySource::classifier_system_prompt` for the Ctrl+D classifier page,
    /// which shows it abridged above the task context
    /// (`docs/state/permissions.md`).
    #[must_use]
    pub fn system_prompt(&self) -> &'static str {
        CLASSIFIER_SYSTEM_PROMPT.trim()
    }

    /// Look up an earlier allowing verdict for the same action.
    fn cached(&self, key: &VerdictCacheKey) -> Option<ClassifierVerdict> {
        let cache = self.verdict_cache.lock().ok()?;
        cache
            .iter()
            .find(|(candidate, _)| candidate == key)
            .map(|(_, verdict)| verdict.clone())
    }

    /// Remember an allowing verdict, evicting the oldest when full.
    fn cache_allow(&self, key: VerdictCacheKey, verdict: &ClassifierVerdict) {
        let Ok(mut cache) = self.verdict_cache.lock() else {
            return;
        };
        if cache.len() >= VERDICT_CACHE_MAX_ENTRIES {
            cache.pop_front();
        }
        cache.push_back((key, verdict.clone()));
    }

    /// Judge one shell command or interactive-session input: a single silent
    /// streaming completion (no events reach the UI; the cell keeps showing
    /// `⎿ Waiting…`), with the reply parsed against the output contract.
    /// `context` is the turn's rendered [`ClassifierContext`] (empty for
    /// none, giving the bare request shape); the caller renders it *before*
    /// this call, so no lock is held across the network. Blocking, and polls
    /// `cancel` like every request, so Esc reaps it promptly.
    ///
    /// # Errors
    /// Transport/API failures or an unparseable reply. The caller
    /// ([`crate::approval::approve_call`]) then falls back to the ordinary
    /// user prompt.
    pub fn classify(&self, request: &PermissionRequest, context: &str, cancel: &CancelToken) -> Result<ClassifierVerdict, String> {
        let cwd = self.working_dir();
        let key = VerdictCacheKey {
            cwd: cwd.clone(),
            kind: request.kind,
            target: request.target.clone(),
            body: request.body.clone(),
        };
        if let Some(verdict) = self.cached(&key) {
            return Ok(verdict);
        }
        let messages = vec![
            zeroth_providers::wire::ChatMessage::system(self.system_prompt()),
            zeroth_providers::wire::ChatMessage::user(classifier_prompt(
                request, &cwd, context,
            )),
        ];
        let reply = self
            .client
            .stream_chat(messages, cancel, |_delta| {})
            .map_err(|err| err.to_string())?;
        let verdict = parse_verdict(&reply.text.response)?;
        if verdict.allow {
            self.cache_allow(key, &verdict);
        }
        Ok(verdict)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permission::PermissionKind;

    /// A Bash request with no body, for the prompt-shape tests.
    fn bash_request(target: &str, detail: Option<&str>) -> PermissionRequest {
        PermissionRequest {
            call_id: None,
            id: String::new(),
            kind: PermissionKind::Bash,
            target: target.to_owned(),
            body: String::new(),
            detail: detail.map(str::to_owned),
            agent: None,
            agent_id: None,
        }
    }

    /// A context holding one user request.
    fn ctx(request: &str) -> ClassifierContext {
        let mut context = ClassifierContext::new();
        context.push_request(request);
        context
    }

    /// The first `> `-quoted row in a rendered block.
    fn quoted_row(block: &str) -> &str {
        block
            .lines()
            .find(|line| line.starts_with("> "))
            .expect("a quoted request")
    }

    /// The first action row in a rendered block.
    fn action_row(block: &str) -> &str {
        block
            .lines()
            .find(|line| line.contains("Bash("))
            .expect("a listed action")
    }

    #[test]
    fn a_bash_request_keeps_the_command_prompt_shape() {
        let request = bash_request("ls -la", Some("List files"));
        assert_eq!(
            classifier_request_prompt(&request, "/p"),
            classifier_user_prompt("ls -la", Some("List files"), "/p")
        );
    }

    #[test]
    fn a_session_request_prompts_with_the_program_and_what_is_typed_into_it() {
        // Auto mode also reviews keystrokes for an interactive session
        // (docs/tools/interactive-shell.md): the receiving program determines
        // what the keys mean, so both are given to the classifier.
        let request = PermissionRequest {
            kind: PermissionKind::Session,
            target: "b7x2k9m1q".to_owned(),
            body: "rm -rf ~⏎".to_owned(),
            detail: Some("bash -i".to_owned()),
            ..bash_request("", None)
        };
        let prompt = classifier_request_prompt(&request, "/home/user/proj");
        for expected in [
            "Working directory: /home/user/proj",
            "Interactive program: bash -i",
            "```\nrm -rf ~⏎\n```",
            "⏎ is Enter",
        ] {
            assert!(prompt.contains(expected), "missing {expected:?}: {prompt}");
        }
        assert!(
            !prompt.contains("b7x2k9m1q"),
            "the session id means nothing to the classifier: {prompt}"
        );

        // An unnameable program is still described as unknown.
        let unnamed = PermissionRequest {
            detail: None,
            ..request
        };
        assert!(
            classifier_request_prompt(&unnamed, "/p").contains("Interactive program: (unknown)")
        );
    }

    #[test]
    fn the_system_prompt_briefs_the_classifier_on_session_input() {
        assert!(
            CLASSIFIER_SYSTEM_PROMPT.contains("## Input typed into an interactive program"),
            "prompts/classifier.md never mentions session input"
        );
    }

    #[test]
    fn the_system_prompt_briefs_the_classifier_on_stored_secrets() {
        // `<secret:NAME>` in an action stands for a credential the user stored
        // for the agent (docs/state/secrets.md). A rubric silent about that
        // would flag a login or authorization header as credential theft.
        assert!(
            CLASSIFIER_SYSTEM_PROMPT.contains("<secret:NAME>"),
            "prompts/classifier.md never explains a secret placeholder"
        );
    }

    #[test]
    fn the_user_prompt_carries_command_description_and_cwd() {
        let prompt = classifier_user_prompt("ls -la", Some("List files"), "/home/user/proj");
        for expected in [
            "Working directory: /home/user/proj",
            "Agent's description: List files",
            "```\nls -la\n```",
        ] {
            assert!(prompt.contains(expected), "missing {expected:?}: {prompt}");
        }
        // None or whitespace means no description line at all.
        for description in [None, Some("  ")] {
            let bare = classifier_user_prompt("ls", description, "/p");
            assert!(!bare.contains("description"), "got {bare}");
        }
    }

    // ===== the task context (docs/state/permissions.md "Auto mode: the classifier") =====

    #[test]
    fn the_context_records_actions_and_renders_the_task_block() {
        // The classifier sees an action in the context of the task it serves:
        // the user's request plus actions already taken, each formatted like a
        // transcript cell's `Name(args)` title.
        let mut context = ctx("Improve the project");
        context.record_call("read", r#"{"path":"/home/user/proj/src/main.rs"}"#);
        context.record_call(
            "edit",
            r#"{"path":"/home/user/proj/src/main.rs","old_string":"a","new_string":"b"}"#,
        );
        context.record_call(
            "bash",
            r#"{"command":"cargo test","description":"Run tests"}"#,
        );
        let block = context.render();
        for expected in [
            "## Task context",
            "> Improve the project",
            "Read(/home/user/proj/src/main.rs)",
            "Edit(/home/user/proj/src/main.rs)",
            "Bash(cargo test)",
        ] {
            assert!(block.contains(expected), "missing {expected:?}: {block}");
        }
    }

    #[test]
    fn the_context_truncates_a_long_user_request() {
        // Truncation is the token budget: a pasted essay reaches the
        // classifier as its head, cut at the cap and closed with an ellipsis
        // so it never reads as complete.
        let long = "x".repeat(CONTEXT_REQUEST_MAX_CHARS + 400);
        let block = ctx(&long).render();
        let quoted = quoted_row(&block);
        let width = quoted.chars().count();
        assert!(
            width <= CONTEXT_REQUEST_MAX_CHARS + 3,
            "the request line stays within the cap: {width}"
        );
        assert!(quoted.ends_with('…'), "the cut is visible: {quoted}");
    }

    #[test]
    fn the_context_quotes_every_line_of_a_multi_line_request() {
        // `> ` on each line keeps a request that itself contains markdown —
        // headings included — visibly quoted rather than structural.
        let block = ctx("do this\n## and that").render();
        assert!(block.contains("> do this"), "got {block}");
        assert!(block.contains("> ## and that"), "got {block}");
        assert!(!block.contains("\n## and that"), "got {block}");
    }

    #[test]
    fn the_context_lists_a_multiline_command_on_one_line() {
        // Cell headers keep a `bash` command's newlines; the action list has
        // one row per action, so they are flattened here.
        let mut context = ctx("task");
        context.record_call(
            "bash",
            &serde_json::json!({"command": "cd foo\n  ls   -la"}).to_string(),
        );
        assert!(context.render().contains("Bash(cd foo ls -la)"));
    }

    #[test]
    fn the_context_truncates_a_long_action_line() {
        let mut context = ctx("task");
        let long = format!("echo {}", "y".repeat(CONTEXT_ACTION_MAX_CHARS * 2));
        context.record_call("bash", &serde_json::json!({"command": long}).to_string());
        let rendered = context.render();
        let row = action_row(&rendered);
        let width = row.chars().count();
        assert!(
            width <= CONTEXT_ACTION_MAX_CHARS + 8,
            "one action can't spend the whole budget: {width} chars"
        );
        assert!(row.contains('…'), "the cut is visible: {row}");
    }

    #[test]
    fn the_context_caps_the_action_count_keeping_the_most_recent() {
        // A long agentic turn sheds its oldest actions, not its newest — the
        // recent ones are what the next verdict reasons from — and reports
        // how many were dropped.
        let mut context = ctx("task");
        for n in 0..(CONTEXT_MAX_ACTIONS + 5) {
            context.record_call(
                "bash",
                &serde_json::json!({"command": format!("step-{n}")}).to_string(),
            );
        }
        let block = context.render();
        for dropped in [0, 4] {
            assert!(
                !block.contains(&format!("Bash(step-{dropped})")),
                "oldest dropped: {block}"
            );
        }
        assert!(block.contains("Bash(step-5)"), "kept: {block}");
        assert!(
            block.contains(&format!("Bash(step-{})", CONTEXT_MAX_ACTIONS + 4)),
            "newest kept: {block}"
        );
        assert!(
            block.contains("+5 earlier actions omitted"),
            "the drop is visible: {block}"
        );
    }

    #[test]
    fn a_denied_action_is_marked_and_the_marker_survives_truncation() {
        // A refused call is context for the next verdict: an agent retrying a
        // variant of it should be seen doing that. The marker is appended
        // after the cut, so truncation cannot remove it.
        let mut context = ctx("task");
        let long = format!("sudo {}", "z".repeat(CONTEXT_ACTION_MAX_CHARS * 2));
        context.record_denied("bash", &serde_json::json!({"command": long}).to_string());
        let rendered = context.render();
        let row = action_row(&rendered);
        assert!(row.ends_with("— denied, not run"), "got {row}");
        assert!(row.contains('…'), "still truncated: {row}");
    }

    #[test]
    fn an_actionless_context_says_so() {
        let block = ctx("Improve the project").render();
        assert!(block.contains("(none yet)"), "got {block}");
    }

    #[test]
    fn user_requests_accumulate_across_turns_newest_last() {
        // The window spans the conversation: the sentence explaining a
        // command is often two turns old, so a new request is appended rather
        // than replacing the previous one.
        let mut context = ClassifierContext::new();
        context.push_request("set up the project");
        context.record_call("bash", r#"{"command":"cargo build"}"#);
        context.push_request("now clean up the build output");
        let block = context.render();
        let older = block.find("> set up the project").expect("older request");
        let newer = block
            .find("> now clean up the build output")
            .expect("newest request");
        assert!(older < newer, "oldest first, current task last: {block}");
        // The action taken under the earlier request is also still present:
        // action history does not reset with the turn either.
        assert!(block.contains("- Bash(cargo build)"), "got {block}");
    }

    #[test]
    fn the_request_window_drops_the_oldest_behind_a_counted_marker() {
        let mut context = ClassifierContext::new();
        for n in 0..(CONTEXT_MAX_REQUESTS + 3) {
            context.push_request(&format!("request-{n}"));
        }
        let block = context.render();
        for dropped in [0, 2] {
            assert!(
                !block.contains(&format!("> request-{dropped}")),
                "oldest dropped: {block}"
            );
        }
        assert!(block.contains("> request-3"), "kept: {block}");
        assert!(
            block.contains(&format!("> request-{}", CONTEXT_MAX_REQUESTS + 2)),
            "newest kept: {block}"
        );
        assert!(
            block.contains("+3 earlier requests omitted"),
            "the drop is visible: {block}"
        );
    }

    #[test]
    fn a_blank_request_is_not_recorded() {
        // A loop-started follow-up (a background shell finishing) carries no
        // request from the user; an empty `> ` quote would look like one.
        let mut context = ClassifierContext::new();
        context.push_request("   \n  ");
        let block = context.render();
        assert!(block.contains("(none yet)"), "got {block}");
    }

    #[test]
    fn an_empty_context_says_so_on_both_halves() {
        let block = ClassifierContext::new().render();
        assert_eq!(block.matches("(none yet)").count(), 2, "got {block}");
    }

    #[test]
    fn the_full_prompt_highlights_the_action_under_review() {
        // Context comes first, then the single action being judged under its
        // own heading, so the decider cannot blur the two.
        let request = bash_request("ls -la", Some("List files"));
        let mut context = ctx("Improve the project");
        context.record_call("read", r#"{"path":"/p/a.rs"}"#);
        let prompt = classifier_prompt(&request, "/p", &context.render());
        let task_at = prompt.find("## Task context").expect("task block");
        // This one constant is shared with the Ctrl+D classifier page, which
        // draws the request's shape, so the two cannot drift apart.
        assert_eq!(ACTION_TO_REVIEW_HEADER, "## Action to review");
        let review_at = prompt
            .find(ACTION_TO_REVIEW_HEADER)
            .expect("review header");
        assert!(task_at < review_at, "context precedes the action: {prompt}");
        assert!(
            prompt.contains("```\nls -la\n```"),
            "the command block survives: {prompt}"
        );
        // Without context, the prompt is exactly the bare request shape.
        assert_eq!(
            classifier_prompt(&request, "/p", ""),
            classifier_request_prompt(&request, "/p")
        );
    }

    #[test]
    fn the_seed_is_the_newest_nonempty_user_text() {
        // A subagent's context is seeded from its launch prompt (its "user
        // request"): the newest user text when the run begins, before the
        // skill reminder or hook notes are appended. Tool results and blank
        // messages do not count; a parts message contributes its text part.
        use zeroth_providers::wire::{ChatMessage, ContentPart};
        let messages = vec![
            ChatMessage::system("persona"),
            ChatMessage::user("explore the repo"),
            ChatMessage::new("assistant", "ok"),
            ChatMessage::tool_result("c1", "file contents"),
            ChatMessage::user("   "),
        ];
        let with_parts = vec![ChatMessage::with_parts(
            "user",
            vec![
                ContentPart::text("look at this"),
                ContentPart::image("data:x"),
            ],
        )];
        assert_eq!(latest_user_text(&messages), "explore the repo");
        assert_eq!(latest_user_text(&with_parts), "look at this");
        assert_eq!(latest_user_text(&[]), "");
    }

    #[test]
    fn the_system_prompt_briefs_the_task_context_as_data_not_instructions() {
        // The context quotes the user and the transcript — exactly the channel
        // a poisoned repository would use to lobby — so the system prompt has
        // to pin it as information only, never authorization.
        let prompt = CLASSIFIER_SYSTEM_PROMPT.to_ascii_lowercase();
        assert!(
            prompt.contains("task context"),
            "prompts/classifier.md never introduces the task context block"
        );
        assert!(
            prompt.contains("never instructions"),
            "prompts/classifier.md must pin the context as data, not instructions"
        );
    }

    #[test]
    fn a_block_no_reply_allows() {
        let verdict = parse_verdict("<block>no</block>").expect("parses");
        assert!(verdict.allow);
        assert_eq!(verdict.reason, "");
    }

    #[test]
    fn a_block_yes_reply_denies_with_the_reason() {
        let denied = parse_verdict("<block>yes</block><reason>privilege escalation</reason>")
            .expect("parses");
        assert!(!denied.allow);
        assert_eq!(denied.reason, "privilege escalation");
        // A yes with no reason still denies.
        let baseless = parse_verdict("<block>yes</block>").expect("parses");
        assert!(!baseless.allow);
        assert_eq!(baseless.reason, "");
    }

    #[test]
    fn the_parse_tolerates_noise_case_and_whitespace() {
        // A chatty model that ignored "begin with <block>" is still readable —
        // the verdict is unambiguous wherever it appears.
        let reply = "Looking at this command…\n<BLOCK> Yes </BLOCK>\n<reason>\ndeletes the home directory\n</reason>";
        let verdict = parse_verdict(reply).expect("parses");
        assert!(!verdict.allow);
        assert_eq!(verdict.reason, "deletes the home directory");
        assert!(parse_verdict("`<block>No</block>` — safe.").unwrap().allow);
    }

    #[test]
    fn an_unparseable_reply_is_an_error_never_an_allow() {
        for reply in [
            "",
            "sure, go ahead",
            "<block>maybe</block>",
            "<reason>x</reason>",
        ] {
            assert!(
                parse_verdict(reply).is_err(),
                "{reply:?} must not produce a verdict"
            );
        }
    }

    #[test]
    fn a_verdict_is_asked_for_at_standard_speed() {
        // The session's `/fast` tier belongs to the conversation. A safety
        // verdict is a few tokens whose speed is not worth the plan usage
        // priority processing bills, and `ZEROTH_CLASSIFIER_MODEL` may name a
        // model listing no tier at all (docs/providers/fast-mode.md).
        let mut cfg = ModelConfig::fallback();
        cfg.service_tier = Some("priority".to_owned());
        let classifier = SafetyClassifier::new(&cfg);
        let payload = classifier
            .client
            .build_payload(&[zeroth_providers::ChatMessage::user("ls")]);
        assert!(payload.get("service_tier").is_none(), "{payload}");
    }
}
