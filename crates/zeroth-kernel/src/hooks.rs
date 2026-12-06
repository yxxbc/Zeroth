//! The executing half of the lifecycle hooks (contract: `docs/tools/hooks.md`).
//!
//! Deciding which handlers an event picks, what JSON reaches them and how their
//! replies are folded together belongs to [`crate::hooks`]; everything here is
//! the part that touches the operating system. Each handler gets its own shell,
//! its payload on stdin, a bounded wait, and its output captured — while the
//! turn's [`CancelToken`] stays live so Esc never goes deaf.
//!
//! Two things in here are easy to get wrong:
//!
//! * Hooks block. They do it on the backend's own threads, which is fine — the
//!   permission gate parks on a `Condvar` too — but each park has to re-check
//!   the cancel token. A runner that simply slept for the duration would swallow
//!   Esc, so the loop below wakes every `POLL_INTERVAL`, matching the 20 ms
//!   cadence of `llm::exec`.
//! * The child must not own the terminal. It is started through
//!   [`crate::subprocess::spawn_shell_with`], so a hook that opens `/dev/tty`
//!   (a stray `sudo`) dies quickly instead of scribbling on the live region.
//!
//! [`HookSink`] at the bottom is the seam the agent loop talks to. All of its
//! methods do nothing by default: [`NoHooks`] stays free, tests need no fixture,
//! and adding an event means adding one defaulted method and one call site,
//! never widening `run_agent`'s signature.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::stream::CancelToken;
use crate::subprocess;
use zeroth_model::hooks::{
    CommandHook, HOOK_OUTPUT_MAX_BYTES, HookBlock, HookContext, HookEvent, HookOrigin, HookOutcome,
    HookPermission, HookReport, HookRun, HookSaid, HooksFile, NO_REASON, ParsedHook, RanHook,
    hook_label, merge, parse_run, truncate_output,
};

use zeroth_tools::{ToolCallRequest, ToolOutcome};

mod state;
use state::StartRun;
mod verdicts;

pub use state::{
    CompactHooks, Conversation, ConversationCell, HookHandles, NoHooks, NotificationLane,
    SessionSources, SessionStartRun,
};
pub use verdicts::{
    HookContexts, HookPermissionVerdict, PostToolVerdict, PreToolVerdict, PromptVerdict,
    StopVerdict, stop_failure_kind,
};

/// How often the wait loop wakes to look at the clock and the cancel flag. The
/// same 20 ms as `llm::exec`'s `BASH_POLL_INTERVAL`, for the same reason: short
/// enough that Esc lands promptly, long enough not to spin.
const POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Total wall-clock allowance for the whole `SessionEnd` event. Quitting (or
/// `/clear`) must never be held hostage by a hook: this event is capped at two
/// seconds, every other event gets the handler's own timeout.
const SESSION_END_BUDGET: Duration = Duration::from_secs(2);

/// After the hook process exits, how much longer its output pipes may stay
/// open. This is time for the reader to collect the final bytes, not for a
/// process the hook left behind to keep the pipe alive — such a process would
/// otherwise pin the event for as long as it runs
/// (see [`PipeReader::take`]).
const PIPE_DRAIN_GRACE: Duration = Duration::from_secs(1);

/// Project-root environment variables exported to hook scripts. The
/// `CLAUDE_PROJECT_DIR` alias sits deliberately next to the native name: the
/// point of the compatibility contract is that a script written for it works
/// unchanged, and locating the project root is the first thing such scripts do.
const PROJECT_DIR_VARS: &[&str] = &["ZEROTH_PROJECT_DIR", "CLAUDE_PROJECT_DIR"];

/// Title carried by the `Notification` that announces a permission prompt.
const PERMISSION_PROMPT_TITLE: &str = "Permission needed";

/// The seam queried by the agent loop and by the approval gate.
///
/// Each method defaults to "nothing happened", which is why [`NoHooks`] is a
/// unit struct and no existing test needed touching. A new event is a new
/// method with a default plus exactly one call site; a change that breaks that
/// property is the wrong change (`docs/tools/hooks.md`).
pub trait HookSink: Send + Sync + std::fmt::Debug {
    /// Before a tool call reaches the permission gate.
    fn pre_tool_use(&self, _request: &ToolCallRequest, _token: &CancelToken) -> PreToolVerdict {
        PreToolVerdict::default()
    }

    /// After a call ran, carrying whatever it produced.
    fn post_tool_use(
        &self,
        _request: &ToolCallRequest,
        _result: &ToolOutcome,
        _token: &CancelToken,
    ) -> PostToolVerdict {
        PostToolVerdict::default()
    }

    /// The failing twin of [`post_tool_use`](Self::post_tool_use); same reply
    /// shape.
    fn post_tool_use_failure(
        &self,
        _request: &ToolCallRequest,
        _result: &ToolOutcome,
        _token: &CancelToken,
    ) -> PostToolVerdict {
        PostToolVerdict::default()
    }

    /// A substitute for asking the human. `None` falls back to what would have
    /// happened anyway: the classifier first, then the prompt.
    fn permission_request(
        &self,
        _request: &ToolCallRequest,
        _token: &CancelToken,
    ) -> Option<HookPermissionVerdict> {
        None
    }

    /// A permission prompt for `call` is appearing: work to run once it is
    /// actually **on screen**. This is a `Notification` with
    /// `notification_type` of `permission_prompt`, the moment a human is truly
    /// being asked (`PermissionRequest`, consulted before the classifier, cannot
    /// tell us that). The gate runs the job when the loop opens the prompt
    /// ([`PermissionGate::on_shown`]) and never for a prompt that only waits
    /// behind others. Observation only, and it must not delay the prompt: the
    /// job runs on the loop's thread, so a command sink hands the hook to its
    /// notification lane and returns immediately.
    ///
    /// [`PermissionGate::on_shown`]: crate::permission::PermissionGate::on_shown
    fn permission_prompt(
        &self,
        _request: &ToolCallRequest,
        _token: &CancelToken,
    ) -> Option<crate::permission::OnShown> {
        None
    }

    /// A subagent started. The returned contexts are extra context for **that**
    /// agent's own conversation, and the report is the cell on its transcript
    /// (`docs/tools/hooks.md`, *The hook-run cell*).
    ///
    /// Like every blocking method here it receives the agent's own
    /// [`CancelToken`]: Esc during startup has to reclaim its hook rather than
    /// wait out the handler's timeout.
    fn subagent_start(
        &self,
        _id: &str,
        _kind: &str,
        _token: &CancelToken,
    ) -> HookContexts {
        HookContexts::default()
    }

    /// The model finished answering. The main sink fires `Stop`; a sink marked
    /// by [`for_subagent`](Self::for_subagent) fires `SubagentStop` (the event
    /// follows the presence of an agent id). `run_agent` fires this just before
    /// the turn completes — never on cancel, errors, a compact turn or a `!`
    /// shell.
    ///
    /// A [`block`](StopVerdict::block) keeps the agent going, with
    /// [`stop_feedback_texts`] spelling the next user message. [`report`]
    /// ([StopVerdict::report]) is the hooks' cell whether or not they blocked
    /// (`docs/tools/hooks.md`, *The hook-run cell*). On the second and later
    /// firings within one turn `stop_hook_active` is true — the loop guard that
    /// hooks check themselves; the engine never refuses another block, and Esc
    /// remains the stop key.
    fn stop(
        &self,
        _active: bool,
        _message: &str,
        _token: &CancelToken,
    ) -> StopVerdict {
        StopVerdict::default()
    }

    /// The turn ended in an error instead of an answer — `StopFailure`.
    /// `error` is a [`stop_failure_kind`] (and the matcher); `details` is the
    /// text the conversation shows. `run_agent` fires this before reporting the
    /// error, and only for a session turn: a failed subagent turn is not the
    /// end of the session's turn. The output decides nothing; the returned
    /// report is the cell for whatever the hooks did say — a `systemMessage`, a
    /// broken hook — or `None`.
    fn stop_failure(
        &self,
        _error: &str,
        _details: &str,
        _token: &CancelToken,
    ) -> Option<HookReport> {
        None
    }

    /// `SessionStart` context for the turn that is about to run, gathered on
    /// the backend thread at the top of that turn. When crossing
    /// `startup`/`resume`/`clear` the boundary fires the event in the
    /// background itself ([`CommandHooks::fire_session_start`]) so the first
    /// frame is never delayed; here we wait for those hooks, take what they
    /// returned, and then run any source still queued (one crossed while hooks
    /// were off or no real backend existed yet). Returns the hooks'
    /// `additionalContext` strings and their cell; the matcher selects by
    /// source.
    fn session_start(&self, _token: &CancelToken) -> HookContexts {
        HookContexts::default()
    }

    /// The user submitted `prompt`, right after SessionStart drained and before
    /// the first request. Never for loop-driven turns (a background completion
    /// continues an existing turn), `/compact` summaries, subagent prompts or
    /// `!` commands — none of those are user prompts.
    fn user_prompt_submit(&self, _prompt: &str, _token: &CancelToken) -> PromptVerdict {
        PromptVerdict::default()
    }

    /// A view of this sink that reports its calls as coming from a subagent, so
    /// `agent_id`/`agent_type` reach every payload it builds. `None` — the
    /// default — means there is nothing to re-tag and the caller keeps the sink
    /// it has. Deliberately object-safe: the backend holds an
    /// `Arc<dyn HookSink>` and must be able to call this through it.
    fn for_subagent(&self, _id: &str, _kind: &str) -> Option<Arc<dyn HookSink>> {
        None
    }

    /// The conversation is closing. `reason` is `clear` (a `/clear` starts a new
    /// one), `resume` (a `/resume` switches to another) or `prompt_input_exit`
    /// (quitting); these are the upstream spellings. Envelope only, output
    /// ignored, and **bounded**: quitting must not hang on a hook, so the whole
    /// event runs under a hard budget (`SESSION_END_BUDGET`, 2 s; upstream
    /// documents 1.5 s with a 3 s ceiling). No cancel token — the session is
    /// past the point of being cancellable.
    fn session_end(&self, _reason: &str) {}

    /// The event name [`turn_start`] stamps on this sink's prompt-time context.
    /// `UserPromptSubmit` nearly everywhere, except the compact wrapper, whose
    /// "prompt" hook is really `PreCompact` (`docs/tools/hooks.md`).
    fn prompt_hook_label(&self) -> &'static str {
        "UserPromptSubmit"
    }

    /// The user's home directory. Rejected calls' cells use it to name the
    /// hook's `hooks.json` (`~/.zeroth/hooks.json`) the way the startup review
    /// and the `/hooks` menu do, while the model keeps the absolute path
    /// ([`block_texts`], `docs/tools/hooks.md`, *What the user sees*).
    /// `None`, the default for a sink nobody told, names the file as recorded.
    fn home(&self) -> Option<&Path> {
        None
    }
}

/// A sink attached to a loaded `hooks.json`, together with everything a payload
/// needs to be built.
#[derive(Debug, Clone)]
pub struct CommandHooks {
    file: Arc<HooksFile>,
    context: HookContext,
    /// Detach-helper path handed in by `main` — see [`subprocess`].
    detach_helper: Option<PathBuf>,
    /// Where handlers execute.
    cwd: PathBuf,
    /// What `*_PROJECT_DIR` is set to: the project root, or `cwd` unless
    /// [`with_project_dir`](Self::with_project_dir) says otherwise.
    project_dir: PathBuf,
    /// The live handles — gate, conversation, pending session sources —
    /// resolved at **dispatch** time so a payload describes the session as it is
    /// when the hook fires.
    handles: HookHandles,
    /// The user's home directory, used by rejected calls' cells to name the
    /// hook's file ([`HookSink::home`]). `None` until the boundary says
    /// otherwise ([`with_home`](Self::with_home)).
    home: Option<PathBuf>,
}

impl CommandHooks {
    /// Build a sink over `file`. Returns `None` when nothing could ever run, so
    /// the caller keeps [`NoHooks`] and pays nothing.
    #[must_use]
    pub fn new(
        hooks: Arc<HooksFile>,
        ctx: HookContext,
        helper: Option<PathBuf>,
        dir: PathBuf,
        handles: HookHandles,
    ) -> Option<Self> {
        if hooks.is_empty() {
            return None;
        }
        let project_dir = dir.clone();
        Some(Self {
            file: hooks,
            context: ctx,
            detach_helper: helper,
            project_dir,
            cwd: dir,
            handles,
            home: None,
        })
    }

    /// Let cells name a rejected call's `hooks.json` relative to `home`. The
    /// boundary passes the user's home directory exactly as it does for the
    /// application's own path display, so cells name the file the same way the
    /// startup review does once its hooks are trusted (`docs/tools/hooks.md`,
    /// *What the user sees*).
    #[must_use]
    pub fn with_home(mut self, home: Option<PathBuf>) -> Self {
        self.home = home;
        self
    }

    /// Export `dir` as `$ZEROTH_PROJECT_DIR` (and `$CLAUDE_PROJECT_DIR`) while
    /// handlers keep running in `cwd`. The boundary passes the project root
    /// ([`zeroth_model::trust::hooks_project_dir`]), so a command written as
    /// `${ZEROTH_PROJECT_DIR}/.zeroth/hooks/…` finds the project's scripts from
    /// any subdirectory.
    #[must_use]
    pub fn with_project_dir(mut self, dir: PathBuf) -> Self {
        self.project_dir = dir;
        self
    }

    /// The context **as of now**: stored session facts plus the permission
    /// mode, conversation id and transcript path resolved from the live
    /// handles. Every payload is built from this, never from a frozen snapshot.
    fn context_now(&self) -> HookContext {
        let mut ctx = self.context.clone();
        if let Some(mode) = self
            .handles
            .gate
            .as_ref()
            .map(|gate| gate.mode().label().to_string())
        {
            ctx.permission_mode = Some(mode);
        }
        let conversation = self.handles.conversation.read().ok();
        if let Some(conversation) = conversation.as_ref() {
            if let Some(id) = conversation.id.as_ref() {
                ctx.session_id.clone_from(id);
            }
            if let Some(path) = conversation.transcript_path.as_ref() {
                ctx.transcript_path = Some(path.clone());
            }
        }
        ctx
    }

    /// Run every handler that `event` selects for `query`, in order, and fold
    /// their replies. Handlers are **sequential**: they may block each other's
    /// tool calls anyway, and a bounded pool is a second-phase concern.
    fn call_event(
        &self,
        event: HookEvent,
        query: Option<&str>,
        payload: &str,
        cancel: &CancelToken,
    ) -> HookOutcome {
        self.run_event(event, query, payload, cancel).verdict()
    }

    /// [`call_event`](Self::call_event) but keeping what each handler that
    /// actually ran answered — cells for events that have one are built from
    /// this ([`hook_report`]).
    fn run_event(
        &self,
        event: HookEvent,
        query: Option<&str>,
        payload: &str,
        cancel: &CancelToken,
    ) -> Batch {
        let selection = self.file.select(event, query);
        // Notifications that have already been shown go first, so this event's
        // hooks see the session in the order things happened
        // (`docs/tools/hooks.md`) — unless there is nothing to run here, or this
        // is the lane's own dispatch.
        if event != HookEvent::Notification && !selection.handlers.is_empty() {
            self.handles.notifications.wait_for_earlier(cancel, None);
        }
        let mut runs = Vec::new();
        for handler in &selection.handlers {
            if cancel.is_cancelled() {
                break;
            }
            let raw = self.invoke(handler, payload, cancel);
            let parsed = parse_run(&raw, event);
            runs.push((raw, parsed));
        }
        Batch {
            event,
            runs,
            warnings: selection.warnings,
        }
    }

    /// The cell for what one batch of hooks said ([`hook_report`]), naming its
    /// file from this sink's home the same way rejected cells do.
    fn report(&self, batch: &Batch) -> Option<HookReport> {
        hook_report(
            batch.event,
            &batch.runs,
            &batch.warnings,
            self.home.as_deref(),
        )
    }

    /// Start one handler, feed it `payload` on stdin, and wait for it.
    fn invoke(&self, handler: &CommandHook, payload: &str, cancel: &CancelToken) -> HookRun {
        let mut run = HookRun {
            command: handler.command.clone(),
            file: handler.source.clone(),
            ..HookRun::default()
        };
        let cwd = self.cwd.clone();
        let project_dir = self.project_dir.clone();
        let spawned = subprocess::spawn_shell_with(
            self.detach_helper.as_deref(),
            &handler.command,
            move |cmd| {
                cmd.stdin(std::process::Stdio::piped());
                cmd.current_dir(&cwd);
                for key in PROJECT_DIR_VARS {
                    cmd.env(key, &project_dir);
                }
            },
        );
        let mut child = match spawned {
            Ok(proc) => proc,
            Err(e) => {
                run.error = Some(format!("failed to spawn: {e}"));
                return run;
            }
        };

        // Write the payload on its own thread and close the pipe, so handlers
        // that wait for EOF (`cat`, `jq`, `read`) can proceed. `BrokenPipe`
        // means the handler exited without reading stdin, which is legitimate:
        // a guard that only cares *whether* it was called never reads.
        //
        // A thread rather than an inline `write_all`: a payload larger than the
        // pipe buffer (a `PostToolUse` carrying 64 KiB of tool output) handed to
        // a handler that never reads would otherwise stall until the child
        // exits — before the deadline loop below even starts, where neither Esc
        // nor the timeout can reclaim it. The wait loop owns cancellation; the
        // writer simply finishes (or is interrupted) when the child goes away.
        let writer = child.stdin.take().map(|mut sink| {
            let bytes = payload.to_owned();
            std::thread::spawn(move || {
                match sink.write_all(bytes.as_bytes()).and_then(|()| sink.flush()) {
                    Ok(()) => None,
                    Err(err) if err.kind() == std::io::ErrorKind::BrokenPipe => None,
                    Err(err) => Some(format!("failed to write payload: {err}")),
                }
            })
        });

        // Drain both pipes on threads of their own; otherwise a handler that
        // prints more than a pipe buffer would deadlock against our wait.
        let out_reader = PipeReader::start(child.stdout.take());
        let err_reader = PipeReader::start(child.stderr.take());

        let deadline = Duration::from_secs(handler.timeout_secs);
        let started = Instant::now();
        let mut pause = Duration::from_millis(1);
        let status = loop {
            match child.try_wait() {
                Ok(Some(exit)) => break Some(exit),
                Ok(None) => {}
                Err(err) => {
                    // Reap before returning: a child left running would keep
                    // its pipes open past the drain below — the same reason we
                    // kill on a wait error.
                    subprocess::kill_process_group(&mut child);
                    run.error = Some(format!("failed to wait: {err}"));
                    break None;
                }
            }
            // Esc, `/clear`, quit: reclaim the whole tree and stop. The turn is
            // being torn down, so the verdict no longer matters — but a hook
            // left running would keep a reader thread and its pipe alive.
            let give_up = if cancel.is_cancelled() {
                Some("interrupted".to_string())
            } else if started.elapsed() >= deadline {
                Some(format!("timed out after {}s", handler.timeout_secs))
            } else {
                None
            };
            if let Some(reason) = give_up {
                subprocess::kill_process_group(&mut child);
                run.error = Some(reason);
                break None;
            }
            std::thread::sleep(pause);
            pause = (pause * 2).min(POLL_INTERVAL);
        };

        // The hook ends when its own process does. Its pipes normally close with
        // it — or with the process-group kill above — but a process the hook
        // left behind (an unredirected `server &`, or one that escaped the
        // group) holds them for as long as it lives. What it already printed is
        // what the short grace period reads; the reader is then left to drain
        // the rest into nothing. Waiting for them instead would pin the event
        // and the turns behind it for that process's whole lifetime — and past
        // Esc, since the cancel polling above has already ended by then.
        let drained_by = Instant::now() + PIPE_DRAIN_GRACE;
        run.stdout = out_reader.take(drained_by, cancel);
        run.stderr = err_reader.take(drained_by, cancel);
        // The writer ends when the child's stdin closes; the same lingering
        // holder can leave a large payload write parked, so it gets the same
        // grace period.
        let write_failure = writer.and_then(|handle| {
            while !handle.is_finished() && Instant::now() < drained_by && !cancel.is_cancelled() {
                std::thread::sleep(Duration::from_millis(5));
            }
            if handle.is_finished() {
                handle.join().unwrap_or_default()
            } else {
                None
            }
        });
        if run.error.is_none() {
            run.error = write_failure;
        }
        if run.error.is_none() {
            run.exit_code = status.and_then(|exit| exit.code());
            if run.exit_code.is_none() {
                run.error = Some("killed by a signal".to_string());
            }
        }
        run.elapsed = started.elapsed();
        run
    }

    /// Move the queued `SessionStart` sources into their payloads, built
    /// against the conversation **as of now** — the event names the
    /// conversation that just began.
    fn drain_start_sources(&self) -> Vec<(String, String)> {
        let sources: Vec<String> = match self.handles.sources.lock() {
            Ok(mut queue) => queue.drain(..).collect(),
            Err(_) => Vec::new(),
        };
        let context = self.context_now();
        sources
            .into_iter()
            .map(|source| {
                let payload = zeroth_model::hooks::session_start_payload(&context, &source);
                (source, payload)
            })
            .collect()
    }

    /// Fire the queued `SessionStart` sources in the background, **now** —
    /// upstream's timing (*hooks run in the background so you can type at once;
    /// Claude's first response still waits for them*). The context they return
    /// is awaited by [`HookHandles::started`] at the next turn, whose
    /// [`session_start`](HookSink::session_start) waits on this run first. The
    /// caller is never blocked.
    pub fn fire_session_start(&self) {
        let jobs = self.drain_start_sources();
        if jobs.is_empty() {
            return;
        }
        let cancel = CancelToken::new();
        let handle = self.spawn_start_jobs(jobs, cancel.clone());
        self.handles.started.hold(StartRun { cancel, handle });
    }

    /// Drive `jobs` to completion on a fresh thread, stopping early if the
    /// supplied token is cancelled.
    fn spawn_start_jobs(
        &self,
        jobs: Vec<(String, String)>,
        cancel: CancelToken,
    ) -> std::thread::JoinHandle<HookContexts> {
        let hooks = self.clone();
        std::thread::spawn(move || {
            let mut started = HookContexts::default();
            for (source, payload) in jobs {
                if cancel.is_cancelled() {
                    break;
                }
                started = hooks.run_start_source(started, &source, &payload, &cancel);
            }
            started
        })
    }

    /// Dispatch one `SessionStart` source and fold its context and cell into
    /// `started` — the shape both the background firing and the top-of-turn
    /// drain build.
    fn run_start_source(
        &self,
        mut started: HookContexts,
        source: &str,
        payload: &str,
        cancel: &CancelToken,
    ) -> HookContexts {
        let batch = self.run_event(HookEvent::SessionStart, Some(source), payload, cancel);
        started.report = HookReport::joined(started.report, self.report(&batch));
        started
            .contexts
            .extend(batch.verdict().additional_context);
        started
    }

    /// `Notification(permission_prompt)`, dispatched. The payload is built at
    /// the instant the prompt appears, so it reports the session as it is then.
    fn emit_permission_prompt(&self, tool: &str, cancel: &CancelToken) {
        let message = format!(
            "{} needs your permission to use {tool}",
            zeroth_model::types::APP_NAME
        );
        let payload = zeroth_model::hooks::notification_payload(
            &self.context_now(),
            "permission_prompt",
            PERMISSION_PROMPT_TITLE,
            &message,
        );
        let _ = self.call_event(
            HookEvent::Notification,
            Some("permission_prompt"),
            &payload,
            cancel,
        );
    }

    /// `PreCompact` (`docs/tools/hooks.md`), fired by the compact wrapper on
    /// the thread that spawns the summary request. It cannot block — **both
    /// reference implementations behave that way** (their own docs claim exit 2
    /// prevents compaction, but no call site ever reads `blocked`, and no exit-2
    /// branch exists). The real contract is that stdout / `additionalContext`
    /// becomes extra instructions for the summary prompt, i.e. the returned
    /// strings.
    fn pre_compact(&self, trigger: &str, custom: &str, cancel: &CancelToken) -> HookContexts {
        let payload =
            zeroth_model::hooks::pre_compact_payload(&self.context_now(), trigger, custom);
        let batch = self.run_event(HookEvent::PreCompact, Some(trigger), &payload, cancel);
        HookContexts {
            report: self.report(&batch),
            contexts: batch.verdict().additional_context,
        }
    }

    /// `PostCompact` (`docs/tools/hooks.md`): the summary that replaces the
    /// conversation. Envelope only — it decides nothing, and the cell is
    /// whatever its hooks still had to say.
    fn post_compact(
        &self,
        cause: &str,
        summary: &str,
        cancel: &CancelToken,
    ) -> Option<HookReport> {
        let payload =
            zeroth_model::hooks::post_compact_payload(&self.context_now(), cause, summary);
        let batch = self.run_event(HookEvent::PostCompact, Some(cause), &payload, cancel);
        self.report(&batch)
    }

    /// A `HookContext` naming the subagent that is acting.
    fn tagged(&self, agent_id: &str, agent_type: &str) -> Self {
        let mut tagged = self.clone();
        tagged.context.agent_id = Some(agent_id.to_string());
        tagged.context.agent_type = Some(agent_type.to_string());
        tagged
    }
}

/// What dispatching one event produced: every handler that actually ran with
/// its parsed answer, in run order, plus configuration complaints met on the
/// way.
#[derive(Debug)]
struct Batch {
    event: HookEvent,
    runs: Vec<(HookRun, ParsedHook)>,
    warnings: Vec<String>,
}

impl Batch {
    /// The merged verdict the caller acts on. Configuration warnings come
    /// before handlers' answers, matching their usual merge order.
    fn verdict(self) -> HookOutcome {
        let mut answers: Vec<ParsedHook> = self
            .warnings
            .into_iter()
            .map(|warning| ParsedHook {
                warning: Some(warning),
                ..ParsedHook::default()
            })
            .collect();
        answers.extend(self.runs.into_iter().map(|(_, parsed)| parsed));
        merge(answers)
    }
}

/// One of a handler's output pipes, read on its own thread into a buffer
/// **capped while reading** (the `tui::shell::append_capped` rule: a hook that
/// spews gigabytes must never inflate RSS). The first
/// [`HOOK_OUTPUT_MAX_BYTES`] bytes are kept, the rest is drained and dropped, so
/// the writer never blocks on a full pipe and [`truncate_output`] can mark the
/// result. The buffer is shared rather than handed back at the end, letting the
/// runner stop waiting for an EOF that a process left behind by the hook might
/// never produce ([`take`](Self::take)). A pipe that never existed reads empty.
struct PipeReader {
    shared: Arc<(Mutex<CapturedPipe>, Condvar)>,
}

#[derive(Default)]
struct CapturedPipe {
    kept: Vec<u8>,
    /// The pipe reached its end (or never existed).
    eof: bool,
}

impl PipeReader {
    fn start<R: Read + Send + 'static>(pipe: Option<R>) -> Self {
        let shared = Arc::new((Mutex::new(CapturedPipe::default()), Condvar::new()));
        let reader = Arc::clone(&shared);

        let mark_eof = |reader: &(Mutex<CapturedPipe>, Condvar)| {
            reader
                .0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .eof = true;
            reader.1.notify_all();
        };
        match pipe {
            None => mark_eof(&reader),
            Some(mut pipe) => {
                std::thread::spawn(move || {
                    let mut chunk = [0u8; 8192];
                    while let Ok(n) = pipe.read(&mut chunk) {
                        if n == 0 {
                            break;
                        }
                        let mut captured = reader
                            .0
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        // One byte past the cap, so `truncate_output` can tell
                        // "exactly full" from "overflowed" and only flag the
                        // latter.
                        let room =
                            (HOOK_OUTPUT_MAX_BYTES + 1).saturating_sub(captured.kept.len());
                        captured.kept.extend_from_slice(&chunk[..n.min(room)]);
                    }
                    mark_eof(&reader);
                });
            }
        }
        Self { shared }
    }

    /// What was read once the pipe closed — or once `until` or cancellation
    /// arrives first — as a lossy `String` marked by [`truncate_output`]. A
    /// reader still running is left to drain the rest.
    fn take(&self, until: Instant, cancel: &CancelToken) -> String {
        let (state, signal) = &*self.shared;
        let mut state = state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while !state.eof && !cancel.is_cancelled() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            state = signal
                .wait_timeout(state, left.min(POLL_INTERVAL))
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .0;
        }
        truncate_output(&String::from_utf8_lossy(&state.kept))
    }
}

/// What a `PostToolUse` / `PostToolUseFailure` hook said, folded for the loop.
/// The call has already run, so `block` here is not a rejection — it is feedback
/// the model must read, with any context appended after the call's own output
/// (`docs/tools/hooks.md`, *What the model reads*).
fn tool_after_verdict(event: HookEvent, hooked: HookOutcome) -> PostToolVerdict {
    if hooked.is_quiet() {
        return PostToolVerdict::default();
    }
    let label = event.name();
    let added = context_sentence(label, &hooked.additional_context);
    let mut blocks: Vec<String> = Vec::new();
    if let Some(block) = hooked.block() {
        blocks.push(format!(
            "{}{}",
            feedback_text(label, &block.reason),
            origin_lines(block.hook.as_ref(), None)
        ));
    }
    blocks.extend(added.clone());
    let mut warnings = hooked.warnings.clone();
    if let Some(reason) = hooked.block_reason.as_ref() {
        warnings.insert(0, format!("Flagged by {label} hook: {reason}"));
    }
    PostToolVerdict {
        note: source_note(
            label,
            false,
            &warnings,
            added.as_ref(),
            &hooked.system_messages,
        ),
        context: if blocks.is_empty() {
            None
        } else {
            Some(blocks.join("\n\n"))
        },
    }
}

/// The lines a decision uses to identify its handler, each preceded by a
/// newline: `Hook: {command}` — the command's label ([`hook_label`]: its first
/// line, trimmed, with `…` marking what was dropped) — then `Config: {path}`,
/// the `hooks.json` that configured it, named from `home` when one is given
/// ([`shown_file`], the cell form) and absolute otherwise (the model form);
/// empty for an unknown handler. The command is user-written, so it is the
/// name the user knows this hook by and the path is where the agent can go to
/// read the rule (the `hook_run_id` on a Stop prompt names it).
fn origin_lines(origin: Option<&HookOrigin>, home: Option<&Path>) -> String {
    let Some(origin) = origin else {
        return String::new();
    };
    let command = origin.command.trim();
    let mut out = String::new();
    if !command.is_empty() {
        out.push_str("\nHook: ");
        out.push_str(&hook_label(&origin.command));
    }
    if let Some(file) = origin.file.as_ref() {
        out.push_str("\nConfig: ");
        out.push_str(&shown_file(file, home));
    }
    out
}

/// How the screen names a config file: `~`-relative under `home`
/// (`~/.zeroth/hooks.json`), otherwise as given — the `ui::display_cwd` rule,
/// used by the startup review's title and the `/hooks` detail page for the same
/// file (pinned by tests rather than imported, because the backend touches no
/// renderer). A `home` that is not absolute — `$HOME` set but empty — matches
/// nothing: an empty prefix strips from every path and once produced
/// `~//home/u/…`. Relative to home and never to cwd, because cell text gets
/// recorded: a `/resume` from another directory replays it verbatim.
fn shown_file(file: &Path, home: Option<&Path>) -> String {
    let Some(home) = home.filter(|root| root.is_absolute()) else {
        return file.display().to_string();
    };
    match file.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        Err(_) => file.display().to_string(),
    }
}

/// The dim line a hook's context leaves on its call — `Context added by
/// PostToolUse hook`: which event's hook spoke (`docs/tools/hooks.md`, *What
/// the user sees*). The offline demo builds its own line with it, so the two
/// cannot drift.
#[must_use]
pub fn context_added_note(event: &str) -> String {
    format!("Context added by {event} hook")
}

/// The dim line for a call a hook let through without asking — `Allowed by
/// PreToolUse hook`, or `Allowed by PermissionRequest hook: {reason}` when the
/// hook gave a reason: which event's hook answered in the user's place.
#[must_use]
pub fn allowed_note(event: &str, reason: Option<&str>) -> String {
    let mut line = format!("Allowed by {event} hook");
    if let Some(reason) = reason {
        line.push_str(": ");
        line.push_str(reason);
    }
    line
}

/// The line a block is read through — `Stop hook feedback: {reason}` — on both
/// the model side (above the hook's `Hook:`/`Config:` lines) and the hook-run
/// cell, so the two cannot drift.
fn feedback_text(event: &str, reason: &str) -> String {
    format!("{event} hook feedback: {reason}")
}

/// The `continue: false` line in a hook-run cell — `Stopped by Stop hook:
/// {reason}` — shaped like the rejection line's `{Verb} by {event} hook`, with
/// [`NO_REASON`] when the hook gave none.
fn stop_note(event: &str, reason: Option<&str>) -> String {
    format!("Stopped by {event} hook: {}", reason.unwrap_or(NO_REASON))
}

/// Whether `event`'s hooks get to decide that the agent continues: a block is
/// feedback that keeps it going, `continue: false` stops it.
const fn controls_continuation(event: HookEvent) -> bool {
    matches!(event, HookEvent::Stop | HookEvent::SubagentStop)
}

/// Whether `event`'s hooks have nothing a block could stop. Per the upstream
/// rule, a block for these events (exit code `2`, `decision: "block"`) is only
/// shown to the user: it is a message the hook wants said, and only its cell
/// can say it. `UserPromptSubmit` is not among them (its block rejects the
/// prompt), nor is `StopFailure`, whose output has nowhere to go.
const fn block_is_advisory(event: HookEvent) -> bool {
    matches!(event, HookEvent::SessionStart | HookEvent::SubagentStart | HookEvent::PreCompact | HookEvent::PostCompact)
}

/// Whether `event`'s hooks hand context to the model: their
/// `additionalContext` (or plain stdout) is read by the conversation, the agent
/// or the summary.
const fn passes_context(event: HookEvent) -> bool {
    matches!(event, HookEvent::SessionStart | HookEvent::UserPromptSubmit | HookEvent::SubagentStart | HookEvent::PreCompact)
}

/// What `event`'s hooks did, as its cell shows it (`docs/tools/hooks.md`, *The
/// hook-run cell*) — or `None` when they said nothing worth showing, so a quiet
/// run produces no cell at all, neither inline nor under Ctrl+O. `runs` are the
/// handlers that ran, in order, with their parsed answers; `warnings` are
/// configuration problems met along the way.
///
/// Only lines that had an effect appear. Feedback comes from the first block —
/// the one the agent continues on, [`merge`]'s rule — and a `continue: false`
/// reply suppresses it, since that takes precedence. A block where there is
/// nothing to block is a message to the user (`block_is_advisory`), unless it
/// carries no reason. Context is a line only for events that pass it along. A
/// `UserPromptSubmit` block is the red prompt-replacement notice, never a line.
/// Plain stdout an event does not read is chatter. Every hook is named the way
/// a rejected cell names it — the label of its command and its `hooks.json`
/// from `home`. The offline demo builds its cell here too, so they cannot
/// drift.
#[must_use]
pub fn hook_report(
    kind: HookEvent,
    executed: &[(HookRun, ParsedHook)],
    complaints: &[String],
    root: Option<&Path>,
) -> Option<HookReport> {
    let label = kind.name();
    let continues = controls_continuation(kind);
    let halted = continues && executed.iter().any(|(_, parsed)| parsed.stopped);
    let mut feedback_seen = false;
    let mut hooks = Vec::with_capacity(executed.len());
    for (run, parsed) in executed {
        let mut said = Vec::new();
        if continues && parsed.stopped {
            said.push(HookSaid::Stopped(stop_note(
                label,
                parsed.stop_reason.as_deref(),
            )));
        } else if continues
            && !halted
            && !feedback_seen
            && let Some(reason) = parsed.block_reason.as_ref()
        {
            feedback_seen = true;
            said.push(HookSaid::Feedback(feedback_text(label, reason)));
        }
        if block_is_advisory(kind)
            && let Some(reason) = parsed.block_reason.as_ref()
            && reason != NO_REASON
        {
            said.push(HookSaid::Message(reason.clone()));
        }
        if passes_context(kind)
            && let Some(text) = parsed.additional_context.as_ref()
        {
            said.push(HookSaid::Context {
                row: context_added_note(label),
                text: text.clone(),
            });
        }
        if let Some(message) = parsed.system_message.as_ref() {
            said.push(HookSaid::Message(message.clone()));
        }
        if let Some(warning) = parsed.warning.as_ref() {
            said.push(HookSaid::error(label, warning));
        }
        hooks.push(RanHook {
            command: hook_label(&run.command),
            config: run.file.as_deref().map(|file| shown_file(file, root)),
            millis: u64::try_from(run.elapsed.as_millis()).unwrap_or(u64::MAX),
            said,
        });
    }
    if complaints.is_empty() && hooks.iter().all(|hook| hook.said.is_empty()) {
        return None;
    }
    Some(HookReport {
        event: label.to_string(),
        hooks,
        warnings: complaints.to_vec(),
    })
}

/// The instruction a rejected call carries: do not make the same call again,
/// and here are the two ways forward.
const BLOCKED_NEXT_STEP: &str = "Do not retry the same call; address the reason or ask the user.";

/// The cell/model text pair for a hook's rejection — the same two-text shape
/// the permission gate's denial uses, so the whole record, transcript and
/// `/resume` path reuse what already exists. Both are
/// `Blocked by PreToolUse hook: {reason}` with the hook named underneath;
/// `event` is the event whose hook rejected, `PreToolUse` or
/// `PermissionRequest`. The cell names the hook's `hooks.json` from `home`
/// (`~/.zeroth/hooks.json`, `docs/tools/hooks.md`, *What the user sees*); the
/// model gets its absolute path plus one line on what to do (*What the model
/// reads*).
#[must_use]
pub fn block_texts(event: &str, block: &HookBlock, home: Option<&Path>) -> (String, String) {
    let headline = format!("Blocked by {event} hook: {}", block.reason);
    let origin = block.hook.as_ref();
    (
        format!("{headline}{}", origin_lines(origin, home)),
        format!(
            "{headline}{}\n{BLOCKED_NEXT_STEP}",
            origin_lines(origin, None)
        ),
    )
}

/// What this turn's opening hooks decided (`docs/tools/hooks.md`): the notes to
/// record and inject (SessionStart first, then UserPromptSubmit), and the block
/// reason when the prompt was rejected. Notes are returned even alongside a
/// block — the rule both reference implementations follow. The glue in
/// `LlmBackend::spawn` sends each note as a
/// [`crate::stream::StreamEvent::HookNote`] and appends any text as one user
/// message after the prompt; a block emits `PromptBlocked` and returns.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnStart {
    pub notes: Vec<OpeningNote>,
    pub blocked: Option<String>,
}

/// An opening event's note: its transcript label, the user-role wire text the
/// model reads — **empty** when the hooks gave nothing — and the hooks' cell
/// (`docs/tools/hooks.md`, *The hook-run cell*).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpeningNote {
    pub report: Option<HookReport>,
    pub label: String,
    pub text: String,
}

impl OpeningNote {
    /// The note an event's hooks leave behind: labeled context when they added
    /// some, just the cell when they only spoke, `None` when they said nothing.
    fn of(event: &str, contexts: &[String], report: Option<HookReport>) -> Option<Self> {
        if let Some((label, text)) = context_note_texts(event, contexts) {
            return Some(Self {
                label,
                text,
                report,
            });
        }
        report.map(|report| Self {
            label: report.note_label(),
            text: String::new(),
            report: Some(report),
        })
    }
}

/// Run this turn's opening hooks — the SessionStart drain, then
/// UserPromptSubmit — and fold the answers into one [`TurnStart`]. Pure with
/// respect to the sink, so the whole flow at the top of `spawn` is testable with
/// a fake.
#[must_use]
pub fn turn_start(hooks: &dyn HookSink, prompt: &str, cancel: &CancelToken) -> TurnStart {
    let started = hooks.session_start(cancel);
    let submitted = hooks.user_prompt_submit(prompt, cancel);
    let mut notes = Vec::new();
    if let Some(note) = OpeningNote::of(
        HookEvent::SessionStart.name(),
        &started.contexts,
        started.report,
    ) {
        notes.push(note);
    }
    if let Some(note) = OpeningNote::of(
        hooks.prompt_hook_label(),
        &submitted.contexts,
        submitted.report,
    ) {
        notes.push(note);
    }
    TurnStart {
        blocked: submitted.blocked,
        notes,
    }
}

/// The note a launched agent opens with when its `SubagentStart` hooks had
/// something to say: the context they added, wrapped and labeled like the
/// session's own ([`context_note_texts`]), because a bare user message would be
/// read as the launching agent's words; plus the cell the hooks prepared for
/// that agent's transcript — cell only when no context was added. Pure with
/// respect to the sink, the [`turn_start`] pattern; `None` when the hooks said
/// nothing.
#[must_use]
pub fn subagent_start_note(
    hooks: &dyn HookSink,
    agent_id: &str,
    agent_type: &str,
    cancel: &CancelToken,
) -> Option<OpeningNote> {
    let HookContexts { report, contexts } = hooks.subagent_start(agent_id, agent_type, cancel);
    OpeningNote::of(HookEvent::SubagentStart.name(), &contexts, report)
}

/// How the model reads an `additionalContext` — the `{hookName} hook additional
/// context:` label, because it always lands next to other text (a call's output,
/// the user's prompt) and must never be mistaken for it.
fn context_sentence(event: &str, contexts: &[String]) -> Option<String> {
    (!contexts.is_empty())
        .then(|| format!("{event} hook additional context: {}", contexts.join("\n")))
}

/// A hook's `additionalContext` as transcript label + the user-role wire text
/// the model reads. The labeled line is wrapped in a system-reminder so facts
/// injected by a script can never be read as the user's own words.
#[must_use]
pub fn context_note_texts(event: &str, contexts: &[String]) -> Option<(String, String)> {
    let line = context_sentence(event, contexts)?;
    Some((
        format!("{event} hook"),
        format!("<system-reminder>\n{line}\n</system-reminder>"),
    ))
}

/// The continuation feedback of a `Stop`/`SubagentStop` block, as transcript
/// label + the verbatim user-role message the model reads — upstream's
/// `Stop hook feedback:` prefix with the hook's reason, then the hook itself,
/// whose `hook_prompt` names its origin the same way. The dummy scenario calls
/// this too, keeping the offline cell byte-identical to the live one.
#[must_use]
pub fn stop_feedback_texts(block: &HookBlock) -> (String, String) {
    (
        "Stop hook".to_string(),
        format!(
            "{}{}",
            feedback_text(HookEvent::Stop.name(), &block.reason),
            origin_lines(block.hook.as_ref(), None)
        ),
    )
}

/// The dim line a `PreToolUse` hook's `updatedInput` leaves on the call it
/// rewrote — `Rewritten by PreToolUse hook`: the cell shows the hook's
/// arguments, and without this line they would read as the model's own.
fn rewrite_note(event: &str) -> String {
    format!("Rewritten by {event} hook")
}

/// The dim `⎿` provenance line a hook's context or note leaves on a cell — the
/// auto-mode classifier's `⎿ Allowed by auto mode classifier` pattern, naming
/// the `event` whose hook rewrote the call (listed first: the call on the cell
/// is not the one the model issued) or added context.
fn source_note(
    event: &str,
    rewritten: bool,
    warnings: &[String],
    context: Option<&String>,
    systems: &[String],
) -> Option<String> {
    let mut bits: Vec<String> = Vec::new();
    if rewritten {
        bits.push(rewrite_note(event));
    }
    if context.is_some() {
        bits.push(context_added_note(event));
    }
    bits.extend_from_slice(systems);
    bits.extend_from_slice(warnings);
    if bits.is_empty() {
        None
    } else {
        Some(bits.join(" · "))
    }
}

impl HookSink for CommandHooks {
    fn pre_tool_use(&self, request: &ToolCallRequest, token: &CancelToken) -> PreToolVerdict {
        let payload = zeroth_model::hooks::pre_tool_use_payload(
            &self.context_now(),
            &request.name,
            &request.arguments,
            &request.id,
        );
        let result = self.call_event(HookEvent::PreToolUse, Some(&request.name), &payload, token);
        if result.is_quiet() {
            return PreToolVerdict::default();
        }
        let added = context_sentence(HookEvent::PreToolUse.name(), &result.additional_context);
        let changes_input = result.updated_input.is_some();
        let note = source_note(
            HookEvent::PreToolUse.name(),
            changes_input,
            &result.warnings,
            added.as_ref(),
            &result.system_messages,
        );
        PreToolVerdict {
            context: added,
            note,
            blocked: result.block(),
            pre_approved: result.permission == Some(HookPermission::Allow),
            force_ask: result.permission == Some(HookPermission::Ask),
            updated_input: result.updated_input,
        }
    }

    fn post_tool_use(
        &self,
        request: &ToolCallRequest,
        result: &ToolOutcome,
        token: &CancelToken,
    ) -> PostToolVerdict {
        let payload = zeroth_model::hooks::post_tool_use_payload(
            &self.context_now(),
            &request.name,
            &request.arguments,
            &result.output,
            result.ok,
            &request.id,
        );
        let ran = self.call_event(HookEvent::PostToolUse, Some(&request.name), &payload, token);
        tool_after_verdict(HookEvent::PostToolUse, ran)
    }

    fn post_tool_use_failure(
        &self,
        request: &ToolCallRequest,
        result: &ToolOutcome,
        token: &CancelToken,
    ) -> PostToolVerdict {
        let payload = zeroth_model::hooks::post_tool_use_failure_payload(
            &self.context_now(),
            &request.name,
            &request.arguments,
            &result.output,
            &request.id,
        );
        let event = HookEvent::PostToolUseFailure;
        let ran = self.call_event(event, Some(&request.name), &payload, token);
        tool_after_verdict(event, ran)
    }

    fn permission_prompt(
        &self,
        request: &ToolCallRequest,
        token: &CancelToken,
    ) -> Option<crate::permission::OnShown> {
        // Every prompt passes through here, so build nothing for a session with
        // no notifier to deliver to.
        if self
            .file
            .select(HookEvent::Notification, Some("permission_prompt"))
            .handlers
            .is_empty()
        {
            return None;
        }
        let tool = zeroth_tools::display_name(&request.name);
        let hooks = self.clone();
        let token = token.clone();
        // Runs on the loop's thread when the prompt opens, so the hook enters
        // that lane: the gate's wait has already begun and an answer given while
        // a slow notifier is running is accepted instead of queueing behind it.
        // Under the same turn token, so Esc can reclaim a stuck notifier or drop
        // one still queued (`docs/tools/hooks.md`).
        let lane = self.handles.notifications.clone();
        Some(Box::new(move || {
            lane.push(
                token,
                Box::new(move |cancel| hooks.emit_permission_prompt(&tool, cancel)),
            );
        }))
    }

    fn permission_request(
        &self,
        request: &ToolCallRequest,
        token: &CancelToken,
    ) -> Option<HookPermissionVerdict> {
        let payload = zeroth_model::hooks::permission_request_payload(
            &self.context_now(),
            &request.name,
            &request.arguments,
            &request.id,
        );
        let event = HookEvent::PermissionRequest;
        let outcome = self.call_event(event, Some(&request.name), &payload, token);
        match outcome.permission? {
            HookPermission::Allow => Some(HookPermissionVerdict::Allow {
                // Warnings from broken sibling hooks ride on the note — this
                // verdict has no other channel — so "my guard is broken" is
                // never silent. (A verdict-less outcome has no channel at all;
                // its warnings are dropped, the documented fail-open stance.)
                note: {
                    let mut lines = vec![allowed_note(
                        HookEvent::PermissionRequest.name(),
                        outcome.permission_reason.as_deref(),
                    )];
                    lines.extend(outcome.warnings);
                    lines.join(" · ")
                },
            }),
            HookPermission::Deny => {
                // A deny always carries its reason as the block's reason; the
                // fallback only guards the shape.
                let explicit = outcome.block();
                let fallback = HookBlock {
                    reason: outcome
                        .permission_reason
                        .unwrap_or_else(|| NO_REASON.to_string()),
                    hook: None,
                };
                let (display, result) = block_texts(
                    HookEvent::PermissionRequest.name(),
                    &explicit.unwrap_or(fallback),
                    self.home.as_deref(),
                );
                Some(HookPermissionVerdict::Deny { display, result })
            }
            // An explicit `ask` is the default path, stated loudly.
            HookPermission::Ask => None,
        }
    }

    fn subagent_start(&self, id: &str, kind: &str, token: &CancelToken) -> HookContexts {
        let scoped = self.tagged(id, kind);
        let payload =
            zeroth_model::hooks::subagent_start_payload(&scoped.context_now(), id, kind);
        let batch = scoped.run_event(HookEvent::SubagentStart, Some(kind), &payload, token);
        let report = scoped.report(&batch);
        HookContexts {
            contexts: batch.verdict().additional_context,
            report,
        }
    }

    fn stop(&self, active: bool, message: &str, token: &CancelToken) -> StopVerdict {
        // The sink's tag decides the event — its own rule (main sinks use
        // `Stop`, an agent id means `SubagentStop`); subagent events match by
        // agent type, and the main sink matches nothing.
        let context = self.context_now();
        let (event, query, payload) = match (context.agent_id.as_ref(), context.agent_type.as_ref())
        {
            (Some(id), Some(kind)) => (
                HookEvent::SubagentStop,
                Some(kind.clone()),
                zeroth_model::hooks::subagent_stop_payload(&context, id, kind, active, message),
            ),
            _ => (
                HookEvent::Stop,
                None,
                zeroth_model::hooks::stop_payload(&context, active, message),
            ),
        };
        let batch = self.run_event(event, query.as_deref(), &payload, token);
        let report = self.report(&batch);
        let outcome = batch.verdict();
        // `continue: false` outranks a block: a hook saying *stop everything*
        // is not asking for another round.
        let block = if outcome.stopped {
            None
        } else {
            outcome.block()
        };
        StopVerdict { block, report }
    }

    fn stop_failure(&self, error: &str, text: &str, token: &CancelToken) -> Option<HookReport> {
        // The session's turn, not a subagent's: a tagged sink belongs to a
        // subagent.
        if self.context.agent_id.is_some() {
            return None;
        }
        let payload =
            zeroth_model::hooks::stop_failure_payload(&self.context_now(), error, text, text);
        // As upstream: the output decides nothing — the cell is whatever the
        // hooks still said: a message, a broken hook.
        let batch = self.run_event(HookEvent::StopFailure, Some(error), &payload, token);
        self.report(&batch)
    }

    fn session_start(&self, token: &CancelToken) -> HookContexts {
        // What the boundary fired in the background when the session opened —
        // wait for it first (the rule that the first response waits for its
        // SessionStart hooks), so its context belongs to this turn.
        let mut started = self.handles.started.take(token);
        // …and then anything still queued: a source the boundary could not fire
        // (hooks off, no real backend yet) runs here, upstream's drain.
        for (source, payload) in self.drain_start_sources() {
            started = self.run_start_source(started, &source, &payload, token);
        }
        started
    }

    fn user_prompt_submit(&self, prompt: &str, token: &CancelToken) -> PromptVerdict {
        // A loop-driven turn's prompt is synthetic, not the user's — the
        // boundary marks it, and the mark is cleared by skipping.
        if self
            .handles
            .synthetic_turn
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return PromptVerdict::default();
        }
        let payload = zeroth_model::hooks::user_prompt_submit_payload(&self.context_now(), prompt);
        // No matcher, the rule both implementations share: every configured
        // group fires.
        let batch = self.run_event(HookEvent::UserPromptSubmit, None, &payload, token);
        let report = self.report(&batch);
        let outcome = batch.verdict();
        let mut blocked = outcome.block_reason.clone();
        if blocked.is_none() && outcome.stopped {
            blocked = Some(
                outcome
                    .stop_reason
                    .clone()
                    .unwrap_or_else(|| NO_REASON.to_string()),
            );
        }
        PromptVerdict {
            contexts: outcome.additional_context,
            report,
            blocked,
        }
    }

    fn session_end(&self, why: &str) {
        let payload = zeroth_model::hooks::session_end_payload(&self.context_now(), why);
        let selection = self.file.select(HookEvent::SessionEnd, Some(why));
        let started = Instant::now();
        let cancel = CancelToken::new();
        // Last, after every notification already shown — within the event's own
        // budget, so a stuck notifier cannot stall the exit.
        if !selection.handlers.is_empty() {
            self.handles
                .notifications
                .wait_for_earlier(&cancel, Some(started + SESSION_END_BUDGET));
        }
        for handler in &selection.handlers {
            let left = SESSION_END_BUDGET.saturating_sub(started.elapsed());
            if left.is_zero() {
                break;
            }
            // Each handler gets what is left of the event budget, never more
            // than its own timeout (and at least the 1 s floor that a zero
            // would break).
            let allowed = handler.timeout_secs.min(left.as_secs().max(1));
            let capped = CommandHook {
                timeout_secs: allowed,
                ..handler.clone()
            };
            let _ = self.invoke(&capped, &payload, &cancel);
        }
    }

    fn for_subagent(&self, id: &str, kind: &str) -> Option<Arc<dyn HookSink>> {
        Some(Arc::new(self.tagged(id, kind)))
    }

    fn home(&self) -> Option<&Path> {
        self.home.as_deref()
    }
}

/// The path of `hooks.json`: `ZEROTH_HOOKS_FILE` if set, otherwise
/// `{config_home}/hooks.json`. Resolved like every other config file.
#[must_use]
pub fn hooks_file_path(config_home: Option<&Path>) -> Option<PathBuf> {
    if let Some(override_path) = std::env::var_os("ZEROTH_HOOKS_FILE") {
        return Some(PathBuf::from(override_path));
    }
    config_home.map(|dir| dir.join("hooks.json"))
}

#[cfg(test)]
mod tests;
