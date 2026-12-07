//! The `bash` tool family — the command runner and its running sessions.
//!
//! `bash` starts a command in a terminal of its own and waits for it to settle;
//! `bashsend` / `bashwait` / `bashkill` / `bashlist` work the sessions that
//! outlive their call (`docs/tools/bash-tools.md`). The process machinery lives
//! in [`zeroth_runtime`]; this crate owns the model-facing shapes and the
//! executor's live sink.

use std::io::Read;
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use zeroth_model::cancel::CancelToken;
use zeroth_model::events::ToolErrorKind;
use zeroth_runtime::background::{self, BackgroundRegistry, BgOrigin};
use zeroth_runtime::{pty, subprocess};
use zeroth_tools::{
    BASH_KILL_TOOL, BASH_SEND_TOOL, BASH_SESSION_TOOL_NAME, BASH_WAIT_TOOL, BashArgs, KillArgs,
    SendArgs, SessionArgs, TOOL_OUTPUT_MAX_BYTES, ToolOutcome, ToolProgress, WaitArgs,
};

/// How often the `bash` runner polls a running child for completion, a cancel,
/// or a timeout — short enough that Esc / a timeout reaps promptly.
const BASH_POLL_INTERVAL: Duration = Duration::from_millis(20);

/// The model-facing result of a `bash` call started in the background on a
/// **pipe** — where no terminal could be had (docs/tools/bash-tools.md) — what the
/// tool result says (the cell shows the fixed backgrounded row instead): the
/// session id `bashwait`/`bashkill` take back, the log to `read` mid-run,
/// and the promise of the final output. See `docs/tools/background.md`.
#[must_use]
pub fn background_launch_text(task: &background::LaunchedTask) -> String {
    format!(
        "Command running in the background as session {}. Its output streams to {} — \
         bashwait checks on it, bashkill stops it.\n\
         You will be notified with the final output when it finishes.",
        task.id,
        task.output_path.display(),
    )
}

/// The model-facing result of a `bash` call started in the background — in
/// a terminal of its own, so a question it asks can be answered
/// (docs/tools/bash-tools.md).
#[must_use]
pub fn tty_background_launch_text(task: &background::LaunchedTask) -> String {
    format!(
        "Command started in the background as session {}. Its output streams to {} — \
         bashwait checks on it, bashsend types into it, bashkill stops it.\n\
         You will be notified with its final output when it exits.",
        task.id,
        task.output_path.display(),
    )
}

/// The model-facing result of a **Ctrl+B handoff** of a command that had
/// not yet settled: the user moved it on, the session keeps running, and the
/// model can come back to it (docs/tools/bash-tools.md).
#[must_use]
pub fn tty_handoff_text(task: &background::LaunchedTask) -> String {
    format!(
        "The user moved this command to the background while it was running — \
         it has not failed and keeps running as session {}. Its output streams \
         to {} — bashwait checks on it, bashsend types into it, and bashkill \
         stops it once you no longer need it. Do not run the command again.",
        task.id,
        task.output_path.display(),
    )
}

/// The model-facing result of a **Ctrl+B handoff** — the *user* moved a
/// foreground `bash` call to the background mid-run. Unlike
/// [`background_launch_text`] (a background launch the model asked for),
/// the model here requested a foreground run and expects the full output in
/// this result — so the text must say who moved it and steer the model off
/// waiting, or it treats the acknowledgement as an anomaly and re-reads the
/// log round after round. The launch facts (the log, the completion promise)
/// are embedded verbatim so the two variants can never drift. See
/// `docs/tools/background.md`.
#[must_use]
pub fn background_handoff_text(task: &background::LaunchedTask) -> String {
    format!(
        "The user moved this command to the background while it was running — \
         it has not failed and keeps running there, so its remaining output \
         will not arrive in this result.\n\
         {}\n\
         Do not run the command again, and do not wait for it by repeatedly \
         reading the log — continue with the rest of the task, or end the turn.",
        background_launch_text(task),
    )
}

/// `bash` (`docs/tools/bash-tools.md`): run the command in a **terminal of its
/// own** (`run_tty`) and return once it exits, stops to wait for input, or
/// its `wait` passes — the command still running then goes on as a session.
/// `wait: 0` (or the old `run_in_background`, or a trailing `&`) starts it in
/// the background. Where no terminal can be had — off Unix, no `setsid` and
/// no helper, no registry to hold a session — the command runs on a pipe
/// instead (`run_piped`), reporting the same frames.
#[allow(clippy::too_many_arguments)] // the dispatch's own list, one field at a time
pub fn run_bash(
    arguments: &str,
    cancel: &CancelToken,
    background: Option<&BackgroundRegistry>,
    origin: Option<&BgOrigin>,
    detach_helper: Option<&Path>,
    call_id: &str,
    work_dir: &Path,
    on_output: &mut dyn FnMut(ToolProgress<'_>),
) -> ToolOutcome {
    let args: BashArgs = match zeroth_tools::parse_args(arguments) {
        Ok(a) => a,
        Err(e) => return arg_error(e),
    };
    // A Ctrl+B pressed before this command started belongs to nothing — drop
    // it so it can't instantly background us (docs/tools/background.md). The latch
    // is the MAIN turn's alone: a subagent's executor (origin set) leaves it
    // for the foreground command it actually belongs to.
    if let Some(registry) = background
        && origin.is_none()
    {
        registry.clear_background_request();
    }
    // A bare `sleep` while a session is running is a poll, and a bad one: it
    // burns a whole tool call (a model that sleeps ten times spends ten rounds)
    // and tells it nothing new. `bashwait` is the answer, and naming the
    // session ids here is what makes the refusal actionable. A sleep with real
    // work around it (`sleep 2 && curl …`) is left alone.
    if is_bare_sleep(args.command())
        && let Some(registry) = background
    {
        let running: Vec<String> = registry.sessions().into_iter().map(|(id, _)| id).collect();
        if !running.is_empty() {
            return ToolOutcome::error(format!(
                "Refusing a bare sleep: {} session(s) are running ({}). Call bashwait with the \
                 session_id you are waiting for — it returns as soon as there is new output or \
                 the command exits, so it is both faster and accurate.",
                running.len(),
                running.join(", ")
            ));
        }
    }
    if let Some(registry) = background
        && let Some(outcome) = run_tty(
            &args, cancel, registry, origin, call_id, work_dir, on_output,
        )
    {
        return outcome;
    }
    run_piped(
        &args,
        cancel,
        background,
        origin,
        detach_helper,
        call_id,
        work_dir,
        on_output,
    )
}

/// Is `command` nothing but a wait — `sleep 3`, `sleep 0.5` (surrounding
/// whitespace or a trailing `;` aside)? Such a call cannot learn anything: the
/// sessions it would be waiting for are the registry's, and `bashwait` reports
/// them the moment they move.
fn is_bare_sleep(command: &str) -> bool {
    let trimmed = command.trim().trim_end_matches(';').trim();
    let Some(rest) = trimmed.strip_prefix("sleep ") else {
        return false;
    };
    let rest = rest.trim();
    !rest.is_empty()
        && rest
            .chars()
            .all(|c| c.is_ascii_digit() || c == '.' || matches!(c, 's' | 'm' | 'h'))
}

/// `bash` on a **pipe** — the fallback where no terminal can be had
/// (docs/tools/bash-tools.md): stdin `/dev/null`, combined stdout+stderr folded
/// the way a terminal would show it and kept with both ends ([`PipeOutput`]),
/// streamed as it arrives so the TUI tails the running cell
/// (`docs/ui/tool-streaming.md`), framed as does (`Exit code: N` +
/// output). A `wait` that passes hands the command to the background
/// registry, still running, as a session; with no registry to hold it, it is
/// stopped there.
#[allow(clippy::too_many_arguments)] // run_bash's list plus the directory
fn run_piped(
    args: &BashArgs,
    cancel: &CancelToken,
    background: Option<&BackgroundRegistry>,
    origin: Option<&BgOrigin>,
    detach_helper: Option<&Path>,
    call_id: &str,
    work_dir: &Path,
    on_output: &mut dyn FnMut(ToolProgress<'_>),
) -> ToolOutcome {
    // Nowhere to keep a background command: a `wait: 0` is refused, while a
    // trailing `&` runs as written — the shell backgrounds it, and the reap
    // below stops it (and says so) when the command exits.
    let command = match background {
        Some(registry) if args.background() => {
            // A trailing `&` would background it twice: the task's shell
            // would exit at once and its reap stop what it started.
            return match registry.launch_from(
                args.command(),
                args.description.clone(),
                true,
                origin.cloned(),
            ) {
                Ok(task) => {
                    ToolOutcome::backgrounded(task.id.clone(), background_launch_text(&task))
                }
                Err(err) => ToolOutcome::error(err),
            };
        }
        None if args.explicit_background() => {
            return ToolOutcome::error(
                "a background launch is not available here — give the command a wait instead",
            );
        }
        _ => args.command.as_str(),
    };
    let wait = Duration::from_millis(args.wait_ms());

    // Group + terminal membership come from `subprocess::spawn_detached_in`
    // (stdio too — stdin null, stdout/stderr piped): the child leads its own
    // process group (pgid == pid — a command that forks or backgrounds a
    // grandchild leaves it holding the stdout/stderr pipe, and only a
    // **group** kill reaps the whole tree, so the reader-thread joins can't
    // hang) and has **no controlling terminal** — a `/dev/tty` password
    // prompt (`sudo`) errors at once instead of hijacking the TUI (see
    // `zeroth_runtime::subprocess`, docs/tools/tools.md).
    let mut child = match subprocess::spawn_detached_in_dir(
        detach_helper,
        subprocess::tool_shell(),
        command,
        work_dir,
    ) {
        Ok(child) => child,
        Err(err) => return ToolOutcome::error(format!("failed to run command: {err}")),
    };

    // Drain both pipes on their own threads (so a chatty command can't deadlock
    // on a full pipe), forwarding raw chunks over a channel; the poll loop below
    // folds them in arrival order ([`PipeOutput`]) and streams the running
    // cell through `on_output`.
    let cap = TOOL_OUTPUT_MAX_BYTES;
    let (chunk_tx, chunk_rx) = mpsc::channel::<Vec<u8>>();
    let out_pipe = child.stdout.take();
    let out_tx = chunk_tx.clone();
    let out_reader = std::thread::spawn(move || {
        if let Some(pipe) = out_pipe {
            drain_pipe(pipe, &out_tx);
        }
    });
    let err_pipe = child.stderr.take();
    let err_tx = chunk_tx.clone();
    let err_reader = std::thread::spawn(move || {
        if let Some(pipe) = err_pipe {
            drain_pipe(pipe, &err_tx);
        }
    });
    drop(chunk_tx); // only the readers hold senders now, so the channel ends at EOF

    let mut output = PipeOutput::new(cap);
    let start = Instant::now();
    let mut timed_out = false;
    let status = loop {
        // Absorb whatever output is available right now.
        while let Ok(chunk) = chunk_rx.try_recv() {
            output.absorb(&chunk, on_output);
        }
        if cancel.is_cancelled() {
            subprocess::kill_process_group(&mut child);
            // The interrupt path owns the UI; return a terse outcome (the loop
            // discards it — the channel is already swapped). The group kill has
            // reaped any straggler, so the detached readers finish on their own.
            return ToolOutcome::error("Interrupted by user")
                .with_error_kind(ToolErrorKind::Interrupted);
        }
        // Ctrl+B — or the model's own `wait` passing: hand the run off to
        // the background registry mid-flight. It replays what we already read
        // (as read) and keeps streaming from our pipe channel; the detached
        // reader threads keep feeding it and exit at EOF on their own. A
        // subagent's executor never consumes the Ctrl+B latch — that targets
        // the main turn's command (or its agent group's wait loop), not
        // whatever bash a subagent happens to be running concurrently.
        let handoff = origin.is_none()
            && background.is_some_and(|registry| registry.take_background_request_for(call_id));
        let waited_out = start.elapsed() >= wait;
        if let Some(registry) = background
            && (handoff || waited_out)
        {
            let task = registry.adopt(
                command,
                args.description.clone(),
                true,
                child,
                chunk_rx,
                output.into_raw(),
            );
            if handoff {
                return ToolOutcome::backgrounded(task.id.clone(), background_handoff_text(&task));
            }
            // The report is the adopted session's own first look, so the
            // next one — a `bashwait` — carries only what is new.
            let running = pty::report::Status::Running {
                waiting: pty::report::Waiting::No,
            };
            let report = registry.session(&task.id).map_or_else(
                || {
                    pty::report::report(
                        &task.id,
                        running,
                        &pty::report::View::Data {
                            text: String::new(),
                        },
                    )
                },
                |session| session.io.look(&task.id, running),
            );
            let id = task.id.clone();
            return ToolOutcome::ok(report.clone())
                .with_context(format!("{report}\n{}", pty::report::continued_note(&id)))
                .with_session(id);
        }
        if waited_out {
            subprocess::kill_process_group(&mut child);
            timed_out = true;
            break None;
        }
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            // Wait briefly for the next chunk (so we tail promptly) or wake to
            // re-poll the cancel/timeout above — or to send an update held for
            // the output to pause; `Disconnected` (both readers done before
            // the child is reaped) just paces the re-poll.
            Ok(None) => match chunk_rx.recv_timeout(output.poll_interval()) {
                Ok(chunk) => output.absorb(&chunk, on_output),
                // A quiet moment still delivers what the pacing held back.
                Err(mpsc::RecvTimeoutError::Timeout) => output.stream(on_output, false),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    output.stream(on_output, false);
                    std::thread::sleep(Duration::from_millis(1));
                }
            },
            Err(err) => {
                subprocess::kill_process_group(&mut child);
                return ToolOutcome::error(format!("error waiting on command: {err}"));
            }
        }
    };
    // Even on a clean exit, reap any process the command backgrounded — it holds
    // the pipe open, so joining the readers below would otherwise block on it.
    // The model is told when there was one (`server &`): it would otherwise go
    // looking for what it started (docs/tools/bash-tools.md).
    let stranded = !timed_out && subprocess::group_outlives(&child);
    subprocess::kill_process_group(&mut child);
    let _ = out_reader.join();
    let _ = err_reader.join();
    // Drain any output buffered after the last poll, then settle the line
    // still being drawn (never newline-terminated) so `on_output` has seen it
    // all.
    while let Ok(chunk) = chunk_rx.try_recv() {
        output.absorb(&chunk, on_output);
    }
    let combined = output.finish(on_output);

    if timed_out {
        let body = zeroth_tools::format_exec_output(None, &combined);
        return ToolOutcome::error(format!(
            "command timed out after {} ms and was stopped — nothing here can keep it running \
             past its wait\n{body}",
            wait.as_millis()
        ))
        .with_error_kind(ToolErrorKind::TimedOut);
    }
    let exit_code = status.as_ref().and_then(std::process::ExitStatus::code);
    let ok = status
        .as_ref()
        .is_some_and(std::process::ExitStatus::success);
    let output = zeroth_tools::format_exec_output(exit_code, &combined);
    // A process the command left running, stopped by the reap above: the
    // model is told, pointed at a background launch — its own `bash` call
    // with `wait: 0`.
    let context =
        stranded.then(|| format!("{}\n\n{}", output.trim_end(), zeroth_tools::REAPED_NOTE));
    ToolOutcome {
        output,
        ok,
        truncated: false,
        background: None,
        session: None,
        image: None,
        tasks: None,
        context,
        // The status the frame above names, as data (docs/state/rollout-records.md).
        exit_code,
        error_kind: None,
    }
}

/// `bash` in a terminal of its own (`docs/tools/bash-tools.md`): start the command
/// and wait for it to **settle** — exit, stop at a prompt, or pass its `wait`
/// (`pty::settle`: a quiet command is not a waiting one). A command that
/// finished reports its whole output as data, exactly what a pipe returned
/// (`pty::session`'s data view); one still running is announced to the event
/// loop (the footer, the ↓ manager) and reported under its session's frame,
/// for `bashsend`/`bashwait`/`bashkill` to continue. `wait: 0` starts it in
/// the background at once. Esc takes the session down with the call — it
/// never outlived it; Ctrl+B (the main turn's alone) hands it to the
/// background as it stands.
///
/// `None` when no terminal can be given to the command here — the caller
/// runs it on a pipe instead.
#[allow(clippy::too_many_arguments)] // run_bash's list minus the detach helper
fn run_tty(
    args: &BashArgs,
    cancel: &CancelToken,
    registry: &BackgroundRegistry,
    origin: Option<&BgOrigin>,
    call_id: &str,
    work_dir: &Path,
    on_output: &mut dyn FnMut(ToolProgress<'_>),
) -> Option<ToolOutcome> {
    use background::TtyLaunchError;
    use pty::report::{Status, Waiting};
    use pty::session::WaitEnd;
    use pty::settle::{Settle, WaitKind};
    let background = args.background();
    let launch = match registry.launch_tty_in(
        args.command(),
        args.description.clone(),
        origin.cloned(),
        background,
        Some(work_dir),
    ) {
        Ok(launch) => launch,
        Err(TtyLaunchError::NoTerminal(_)) => return None,
        Err(TtyLaunchError::Refused(err)) => return Some(ToolOutcome::error(err)),
    };
    let (task, io) = (launch.task, launch.io);
    if background {
        return Some(ToolOutcome::backgrounded(
            task.id.clone(),
            tty_background_launch_text(&task),
        ));
    }
    // The session was created with this call as its waiter, so even a
    // command that exits before the wait below begins leaves its exit here.
    let handoff = || origin.is_none() && registry.take_background_request_for(call_id);
    // The running cell shows what the report will say as it builds up —
    // settled lines appended, the rows in reach redrawn in place.
    let on_output =
        &mut |settled: &str, live: &str| on_output(ToolProgress::Screen { settled, live });
    let end = io.wait(
        WaitKind::Launch,
        io.origin_mark(),
        Duration::from_millis(args.wait_ms()),
        &|| cancel.is_cancelled(),
        &handoff,
        on_output,
    );
    let outcome = match end {
        WaitEnd::Cancelled => {
            registry.kill(&task.id);
            ToolOutcome::error("Interrupted by user").with_error_kind(ToolErrorKind::Interrupted)
        }
        WaitEnd::Handoff => {
            registry.announce(&task.id);
            ToolOutcome::backgrounded(task.id.clone(), tty_handoff_text(&task))
        }
        WaitEnd::Settled(Settle::Exited) => {
            let code = io.exit().flatten();
            let report = io.look(&task.id, Status::Exited(code));
            // A process the command left running (`server & …`), stopped with
            // it: the model is told how to keep one running.
            let context = io
                .stranded()
                .then(|| format!("{}\n\n{}", report.trim_end(), zeroth_tools::REAPED_NOTE));
            ToolOutcome {
                ok: code == Some(0),
                context,
                exit_code: code,
                ..ToolOutcome::ok(report)
            }
        }
        WaitEnd::Settled(settled) => {
            registry.announce(&task.id);
            let at_prompt =
                settled == Settle::Prompt || io.waiting(WaitKind::Launch, io.origin_mark());
            let report = io.look(
                &task.id,
                Status::Running {
                    waiting: Waiting::of(at_prompt, io.password_prompt()),
                },
            );
            // Where the command goes next, said once, when it first outlives
            // a call — in the model's text only; the cell's state row says it
            // for the user.
            let context = format!("{report}\n{}", pty::report::continued_note(&task.id));
            ToolOutcome::ok(report)
                .with_context(context)
                .with_session(task.id.clone())
        }
    };
    if let Some(observed) = io.end_wait() {
        registry.finalize(&task.id, observed);
    }
    Some(outcome)
}

/// One call to a running session, whichever tool made it
/// (`docs/tools/bash-tools.md`): `bashsend` types and waits briefly for the
/// answer, `bashwait` only waits, `bashkill` stops — and the legacy
/// `bash_session` any mix of the three.
struct SessionCall {
    id: String,
    /// What to type (`pty::keys` notation); `None` for a pure wait or a kill.
    input: Option<String>,
    kill: bool,
    /// How long to wait for the session to settle.
    wait: Duration,
}

impl SessionCall {
    fn send(args: zeroth_tools::SendArgs) -> Self {
        Self {
            id: args.session_id,
            input: Some(args.input),
            kill: false,
            wait: Duration::from_millis(zeroth_tools::SEND_WAIT_MS),
        }
    }

    fn wait(args: zeroth_tools::WaitArgs) -> Self {
        let wait = Duration::from_millis(args.wait_ms());
        Self {
            id: args.session_id,
            input: None,
            kill: false,
            wait,
        }
    }

    fn kill(args: zeroth_tools::KillArgs) -> Self {
        Self {
            id: args.session_id,
            input: None,
            kill: true,
            wait: Duration::ZERO,
        }
    }

    fn legacy(args: zeroth_tools::SessionArgs) -> Self {
        let wait = Duration::from_millis(args.timeout_ms());
        Self {
            id: args.session_id,
            input: args.input,
            kill: args.kill,
            wait,
        }
    }
}

/// A call to a running session (`docs/tools/bash-tools.md`): type into it, wait on
/// it, or stop it — then report what it printed since the model's last look,
/// under the frame saying where it stands. Works on every shell the registry
/// holds: a terminal session takes typed input, a pipe task only a `<C-c>`
/// (as `SIGINT`). Esc stops the *waiting*, never the session — it outlived
/// its launch, and the ↓ manager is where the user stops it.
fn run_session(
    call: SessionCall,
    cancel: &CancelToken,
    background: Option<&BackgroundRegistry>,
    origin: Option<&BgOrigin>,
    call_id: &str,
    on_output: &mut dyn FnMut(ToolProgress<'_>),
) -> ToolOutcome {
    use pty::keys::{
        bare_key, encode, html_escaped, is_interrupt, leaves_line_open, parse_input,
        strip_output_codes, typed_tail,
    };
    use pty::report::{
        EMPTY_INPUT_NOTE, HTML_ESCAPED_NOTE, NOT_KILLED_NOTE, Status, UNSUBMITTED_NOTE,
        WAIT_ENDED_NOTE, Waiting, dropped_codes_note,
    };
    use pty::session::WaitEnd;
    use pty::settle::{Settle, WaitKind};
    let Some(registry) = background else {
        return ToolOutcome::error("there are no sessions here — run the command with bash");
    };
    let id = call.id.trim();
    let Some(session) = registry.session(id) else {
        // Ended while the model was writing this call, before any note could
        // tell it: the call reports the exit, and that note is not owed.
        let caller = origin.map(|origin| origin.agent_id.as_str());
        if let Some(exit) = registry.claim_exit(id, caller) {
            return claimed_exit_report(&call, id, &exit, on_output);
        }
        let ended = registry.ended(id);
        return ToolOutcome::error(unknown_session_text(
            id,
            &registry.sessions(),
            ended.as_ref().map(|ended| (ended, caller)),
        ));
    };
    let io = session.io;
    let mut parts = parse_input(call.input.as_deref().unwrap_or_default());
    // A key named alone with its brackets forgotten (`F3`, `Esc`) is that
    // key to a full-screen program, which reads every keystroke as a command
    // — at a line prompt the name may be the answer (docs/tools/interactive-shell.md).
    if io.modes().full_screen
        && let Some(key) = call.input.as_deref().and_then(bare_key)
    {
        parts = vec![pty::keys::InputPart::Key(key)];
    }
    // Codes a terminal writes to programs are no keys: a program would take
    // them as typing (docs/tools/interactive-shell.md).
    let dropped = strip_output_codes(&mut parts);
    // A secret is typed as text, whatever its characters: its placeholder is
    // expanded here, inside the text runs the key notation left — never
    // before it, where a value holding `\n`, `<Up>` or `&lt;` would be read
    // as keys — and a placeholder naming nothing stored refuses the call
    // before a key is typed (docs/state/secrets.md).
    if let Some(secrets) = registry.secrets() {
        let refused = secrets.with(|store| {
            let refusal = store.refusal_for(parts.iter().filter_map(|part| match part {
                pty::keys::InputPart::Text(text) => Some(text.as_str()),
                pty::keys::InputPart::Key(_) => None,
            }));
            if refusal.is_some() {
                return refusal;
            }
            for part in &mut parts {
                if let pty::keys::InputPart::Text(text) = part
                    && let std::borrow::Cow::Owned(expanded) = store.expand(text)
                {
                    *text = expanded;
                }
            }
            None
        });
        if let Some(refusal) = refused {
            return ToolOutcome::error(refusal);
        }
    }
    // The header names the command the keys go to
    // (docs/tools/interactive-shell.md).
    on_output(ToolProgress::Title(&zeroth_tools::session_title(
        &session.command,
        call.input.as_deref(),
        call.kill && call.input.is_some(),
    )));
    let on_output =
        &mut |settled: &str, live: &str| on_output(ToolProgress::Screen { settled, live });
    if !parts.is_empty() && !io.is_tty() && !is_interrupt(&parts) {
        return ToolOutcome::error(format!(
            "session {id} has no terminal to type into — it runs on a pipe (its stdin is \
             /dev/null); you can still wait on it with bashwait, send <C-c> with bashsend, \
             or stop it with bashkill"
        ));
    }
    // A waiter before anything is done to the session, so an exit the call
    // causes — typing `exit`, a kill — is this call's to report
    // (`pty::session`).
    let since = io.begin_wait();
    let cancelled = || cancel.is_cancelled();
    // Ctrl+B on a waiting call just ends the wait — the session is already
    // in the background; only the main turn's call answers the latch.
    if origin.is_none() {
        registry.clear_background_request();
    }
    let handoff = || origin.is_none() && registry.take_background_request_for(call_id);
    let end = if parts.is_empty() {
        // A bare kill has nothing to wait for before it; a bare wait waits.
        (!call.kill).then(|| {
            io.wait(
                WaitKind::Wait,
                since,
                call.wait,
                &cancelled,
                &handoff,
                on_output,
            )
        })
    } else {
        if io.is_tty() {
            // What the screen shows, and what only the terminal knows: whether
            // the program reads key by key, and who it is.
            let mut modes = io.modes();
            modes.key_by_key = registry.line_mode(id).is_some_and(|mode| !mode.canonical);
            modes.reader = registry.reader(id);
            let chunks = encode(&parts, modes);
            if let Err(err) = registry.send_input(id, chunks) {
                if let Some(observed) = io.end_wait() {
                    registry.finalize(id, observed);
                }
                return ToolOutcome::error(err);
            }
        } else {
            registry.interrupt(id);
        }
        // Input then `kill` (the legacy tool) means "type this, then end
        // it": the answer is given its chance to land before the kill — and
        // a command it ends by itself reports its own exit.
        Some(io.wait(
            WaitKind::Input,
            since,
            call.wait,
            &cancelled,
            &handoff,
            on_output,
        ))
    };
    // Where the session stands now: at a prompt even when the wait ended on
    // its timeout (a poll that saw nothing new), since the report must keep
    // saying so.
    let kind = if parts.is_empty() {
        WaitKind::Wait
    } else {
        WaitKind::Input
    };
    let at_prompt =
        matches!(end, Some(WaitEnd::Settled(Settle::Prompt))) || io.waiting(kind, since);
    let waiting = Waiting::of(at_prompt, io.password_prompt());
    // A `kill` sent with an answer the program met by asking for more is
    // not carried out: the program is waiting on the model, not done.
    let typed = !parts.is_empty();
    let spare = call.kill && typed && at_prompt;
    let status = match end {
        Some(WaitEnd::Cancelled) => {
            if let Some(observed) = io.end_wait() {
                registry.finalize(id, observed);
            }
            return ToolOutcome::error("Interrupted by user")
                .with_error_kind(ToolErrorKind::Interrupted);
        }
        Some(WaitEnd::Settled(Settle::Exited)) => Status::Exited(io.exit().flatten()),
        _ if call.kill && !spare => {
            stop_session(registry, id, &io, &cancelled, on_output);
            Status::Stopped
        }
        _ => Status::Running { waiting },
    };
    let report = io.look(id, status);
    // The look showed the model whatever the session was asking: a `… is
    // waiting for input` note still on the board would only reach it after
    // this answer. After the look, not before it — a note the loop posts
    // later finds the prompt seen and is not posted at all
    // (docs/tools/bash-tools.md *One notice per exit*).
    registry.retract_shell_notices(id, origin.map(|origin| origin.agent_id.as_str()));
    // What the model is told beyond the report — never the cell, which shows
    // what happened (its state row says where the session stands).
    let note = match status {
        Status::Running { .. } if spare => Some(NOT_KILLED_NOTE),
        Status::Running { .. } if matches!(end, Some(WaitEnd::Handoff)) => Some(WAIT_ENDED_NOTE),
        Status::Running { .. } if call.input.as_deref() == Some("") => Some(EMPTY_INPUT_NOTE),
        // Typed text without its Enter, still sitting on the line being
        // edited: a terminal in line mode holds it for the program, and a
        // line editor (a REPL's readline, in raw mode) shows it echoed at its
        // prompt with the cursor right after it.
        Status::Running { .. }
            if leaves_line_open(&parts)
                && (registry.line_mode(id).is_some_and(|mode| mode.canonical)
                    || typed_tail(&parts).is_some_and(|tail| io.holds_typed(tail))) =>
        {
            Some(UNSUBMITTED_NOTE)
        }
        _ => None,
    };
    let escaped = html_escaped(call.input.as_deref().unwrap_or_default());
    let notes: Vec<String> = escaped
        .then(|| HTML_ESCAPED_NOTE.to_string())
        .into_iter()
        .chain((!dropped.is_empty()).then(|| dropped_codes_note(&dropped)))
        .chain(note.map(str::to_string))
        .collect();
    if let Some(observed) = io.end_wait() {
        registry.finalize(id, observed);
    }
    ToolOutcome {
        ok: !matches!(status, Status::Exited(code) if code != Some(0)),
        context: (!notes.is_empty()).then(|| format!("{report}\n{}", notes.join("\n"))),
        // The call that saw the session exit records how (docs/state/rollout-records.md).
        exit_code: match status {
            Status::Exited(code) => code,
            _ => None,
        },
        ..ToolOutcome::ok(report)
    }
}

/// A call to a session that exited before it could act — the session ended
/// while the model was writing the call, so no note had told the model yet
/// (`docs/tools/bash-tools.md` *One notice per exit*). The look covers the exit, as
/// a call that saw it happen reports it: what the command printed since the
/// model's last look under its exit code — and, for the model alone, what
/// became of the call's own keys or kill, and who stopped the session when
/// the user did.
fn claimed_exit_report(
    call: &SessionCall,
    id: &str,
    exit: &background::ClaimedExit,
    on_output: &mut dyn FnMut(ToolProgress<'_>),
) -> ToolOutcome {
    use pty::report::{
        EXITED_BEFORE_INPUT_NOTE, EXITED_BEFORE_KILL_NOTE, Status, USER_STOPPED_NOTE,
    };
    on_output(ToolProgress::Title(&zeroth_tools::session_title(
        &exit.command,
        call.input.as_deref(),
        call.kill && call.input.is_some(),
    )));
    let report = exit.io.look(id, Status::Exited(exit.code));
    let typed = call.input.as_deref().is_some_and(|input| !input.is_empty());
    let notes: Vec<&str> = [
        exit.killed.then_some(USER_STOPPED_NOTE),
        typed.then_some(EXITED_BEFORE_INPUT_NOTE),
        (call.kill && !typed).then_some(EXITED_BEFORE_KILL_NOTE),
    ]
    .into_iter()
    .flatten()
    .collect();
    ToolOutcome {
        ok: exit.code == Some(0),
        context: (!notes.is_empty()).then(|| format!("{report}\n{}", notes.join("\n"))),
        exit_code: exit.code,
        ..ToolOutcome::ok(report)
    }
}

/// How long a stop gives the command to end by itself (`docs/tools/bash-tools.md`):
/// half after the `SIGINT` a person's Ctrl+C sends, half after the `SIGTERM`
/// every daemon handles, before whatever is left is killed. A `docker compose
/// up` stopped with `SIGKILL` alone leaves its containers running.
pub const KILL_GRACE: Duration = Duration::from_secs(2);

/// Stop a session the way a person would, then make sure
/// (`docs/tools/bash-tools.md`): `SIGINT` to everything in it, then `SIGTERM`, each
/// given half of [`KILL_GRACE`] to end it — a program still waiting at a
/// prompt after one gets the next at once — and `SIGKILL` for whatever is
/// left, the session's whole process tree included.
fn stop_session(
    registry: &BackgroundRegistry,
    id: &str,
    io: &pty::session::SessionIo,
    cancelled: &dyn Fn() -> bool,
    on_output: &mut dyn FnMut(&str, &str),
) {
    use pty::session::WaitEnd;
    use pty::settle::{Settle, WaitKind};
    let never = || false;
    for signal in ["INT", "TERM"] {
        registry.signal(id, signal);
        let end = io.wait(
            WaitKind::Wait,
            io.mark(),
            KILL_GRACE / 2,
            cancelled,
            &never,
            on_output,
        );
        if end == WaitEnd::Settled(Settle::Exited) {
            return;
        }
    }
    registry.kill(id);
    let _ = io.wait(
        WaitKind::Wait,
        io.mark(),
        SESSION_STOP_WAIT,
        cancelled,
        &never,
        on_output,
    );
}

/// How long a kill waits for the killed command's last output and exit.
const SESSION_STOP_WAIT: Duration = Duration::from_secs(3);

/// `bashlist` (`docs/tools/bash-tools.md`): every running session — its id, its
/// command, how long it has run, and whether it waits for input — so a model
/// that lost an id to a `/compact` or a `/resume` finds it without guessing.
pub fn run_list(background: Option<&BackgroundRegistry>) -> ToolOutcome {
    let running = background
        .map(BackgroundRegistry::running)
        .unwrap_or_default();
    ToolOutcome::ok(pty::report::list(&running))
}

/// The model-facing error for a session id nothing answers to — naming the
/// ones that are running, so a model that lost track (after a `/compact`, a
/// `/resume`) can find its way back rather than guess.
///
/// A session the registry remembers ending (`ended`, with the calling
/// subagent — `None` for the lead) is said to have ended, and how: its final
/// output was already reported when the note was the caller's to read, or a
/// report covered the exit; otherwise the session is another conversation's,
/// which its exit is reported to. "Already reported or never existed" sent a
/// model looking for an output it had never been shown
/// (`docs/tools/bash-tools.md` *One notice per exit*).
fn unknown_session_text(
    id: &str,
    running: &[(String, String)],
    ended: Option<(&background::EndedSession, Option<&str>)>,
) -> String {
    // An id run together with more — a model's other arguments leaking into
    // the field — still holds the session it names: say so, rather than that
    // the session is gone (which a model believes, and starts over).
    let mut held = running.iter().filter(|(session, _)| {
        id.split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| word == session)
    });
    if let (Some((session, command)), None) = (held.next(), held.next()) {
        return format!(
            "`session_id` takes the id alone, and {id:?} is not one. Session {session} \
             ({command}) is still running: call again with \"session_id\": \"{session}\"."
        );
    }
    let head = match ended {
        Some((ended, caller)) => {
            // The registry's kill under a watching call may have been the
            // model's own `bashkill`: stopped, not by whom.
            let outcome = if ended.killed && ended.observed {
                "was stopped".to_string()
            } else {
                background::exit_outcome(ended.code, ended.killed)
            };
            if ended.observed || ended.reader.as_deref() == caller {
                format!(
                    "Session {id} is no longer running — it {outcome}, and its final output \
                     was already reported."
                )
            } else {
                let reader = ended.reader.as_ref().map_or_else(
                    || "the main conversation".to_string(),
                    |agent| format!("agent {agent}"),
                );
                format!(
                    "Session {id} is no longer running — it {outcome}, so this call did \
                     nothing. It is not this conversation's session: its exit is reported to \
                     {reader}."
                )
            }
        }
        None => format!(
            "No running session {id} — it has exited (its final output was already reported) \
             or never existed."
        ),
    };
    if running.is_empty() {
        return format!("{head} No sessions are running.");
    }
    let list: Vec<String> = running
        .iter()
        .map(|(id, command)| format!("{id} ({command})"))
        .collect();
    format!("{head} Running sessions: {}.", list.join(", "))
}

/// Read `pipe` to EOF in chunks, forwarding each raw chunk over `tx` so the
/// caller can merge and stream it. Draining to EOF (rather than stopping at a
/// cap) keeps a chatty command from blocking on a full pipe; the caller bounds
/// what it *retains*. Stops early if the receiver has hung up.
fn drain_pipe(mut pipe: impl Read, tx: &mpsc::Sender<Vec<u8>>) {
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) => break, // EOF
            Ok(n) => {
                if tx.send(chunk[..n].to_vec()).is_err() {
                    break; // receiver gone — stop draining
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
}

/// How often a plain command's running cell is sent its output while it
/// flows — every line still arrives, batched; a burst of progress frames
/// costs one redraw per interval, not one per frame, each sampled between
/// two frames ([`pty::pace`]).
const PIPE_STREAM_INTERVAL: Duration = Duration::from_millis(50);

/// A plain command's output as it arrives (`docs/tools/interactive-shell.md`):
/// folded the way a terminal would show it ([`Fold`] — a `\r`-redrawn
/// progress bar is one line in its final state, colour escapes gone), each
/// line kept once it ends — both ends of the output past the cap, the cut
/// marked ([`HeadTail`], `docs/tools/bash-tools.md`) — and streamed to the running
/// cell as [`ToolProgress::Screen`]: the ended lines appended, the line still
/// being drawn redrawn in place.
///
/// [`Fold`]: pty::fold::Fold
/// [`HeadTail`]: pty::fold::HeadTail
struct PipeOutput {
    fold: pty::fold::Fold,
    /// What the model reads: the ended lines, both ends kept.
    kept: pty::fold::HeadTail,
    /// Ended lines the running cell has not been sent yet.
    pending: String,
    /// Ended lines sent to the running cell so far, in bytes: past the cap
    /// only the line in progress keeps moving, as a session's stream does.
    streamed: usize,
    /// The line in progress as the running cell last showed it.
    shown: String,
    /// When the running cell is sent its next update — between two of the
    /// output's frames, never inside one.
    pace: pty::pace::Pace,
    /// When output last arrived: what tells the pace a frame is whole.
    output_at: Option<Instant>,
    /// The bytes as they were read, within `cap` — what a Ctrl+B handoff
    /// replays, so the background shell folds the whole stream itself.
    raw: Vec<u8>,
    cap: usize,
}

impl PipeOutput {
    fn new(cap: usize) -> Self {
        Self {
            fold: pty::fold::Fold::with_line_cap(cap),
            kept: pty::fold::HeadTail::new(),
            pending: String::new(),
            streamed: 0,
            shown: String::new(),
            pace: pty::pace::Pace::new(PIPE_STREAM_INTERVAL),
            output_at: None,
            raw: Vec::new(),
            cap,
        }
    }

    /// Fold a chunk in, streaming the running cell (paced).
    fn absorb(&mut self, chunk: &[u8], on_output: &mut dyn FnMut(ToolProgress<'_>)) {
        let room = self.cap.saturating_sub(self.raw.len()).min(chunk.len());
        self.raw.extend_from_slice(&chunk[..room]);
        self.fold.feed(chunk);
        let lines = self.fold.take_settled();
        self.keep(&lines);
        self.output_at = Some(Instant::now());
        self.stream(on_output, false);
    }

    /// How long the poll loop may wait for the next chunk: no longer than
    /// an update held for the output to pause has left, so the update goes
    /// out in that pause.
    fn poll_interval(&self) -> Duration {
        self.pace
            .hold_left(Instant::now(), self.output_at)
            .map_or(BASH_POLL_INTERVAL, |left| {
                left.clamp(Duration::from_millis(1), BASH_POLL_INTERVAL)
            })
    }

    /// Keep ended lines: for the model, both ends; for the running cell,
    /// within the stream's cap.
    fn keep(&mut self, lines: &str) {
        self.kept.push(lines);
        let room = self.cap.saturating_sub(self.streamed + self.pending.len());
        let take = lines.floor_char_boundary(room);
        self.pending.push_str(&lines[..take]);
    }

    /// Send the running cell what changed since the last send — when the
    /// pace says an update is due ([`PIPE_STREAM_INTERVAL`], at a pause in
    /// the output), or always for the `last`.
    fn stream(&mut self, on_output: &mut dyn FnMut(ToolProgress<'_>), last: bool) {
        if !last && !self.pace.due(Instant::now(), self.output_at) {
            return;
        }
        let live = self.fold.current();
        if self.pending.is_empty() && live == self.shown {
            return;
        }
        on_output(ToolProgress::Screen {
            settled: &self.pending,
            live: &live,
        });
        self.streamed += self.pending.len();
        self.pending.clear();
        self.shown = live;
    }

    /// What a Ctrl+B handoff replays: the output as it was read.
    fn into_raw(self) -> Vec<u8> {
        self.raw
    }

    /// The command is done: the line still being drawn ends where it stands.
    /// Returns the output the model reads — both ends of it, the cut marked
    /// on a line of its own.
    fn finish(mut self, on_output: &mut dyn FnMut(ToolProgress<'_>)) -> String {
        let rest = std::mem::take(&mut self.fold).finish();
        self.keep(&rest);
        self.stream(on_output, true);
        self.kept.render(None)
    }
}

fn arg_error(err: String) -> ToolOutcome {
    ToolOutcome::error(format!("invalid arguments: {err}"))
}

/// Run one of the session tools (`bashsend` / `bashwait` / `bashkill` /
/// `bash_session`) by name, parsing its arguments here so the executor only
/// dispatches.
#[allow(clippy::too_many_arguments)] // the dispatch's own list, one field at a time
pub fn run_session_tool(
    name: &str,
    arguments: &str,
    cancel: &CancelToken,
    background: Option<&BackgroundRegistry>,
    origin: Option<&BgOrigin>,
    call_id: &str,
    on_output: &mut dyn FnMut(ToolProgress<'_>),
) -> ToolOutcome {
    let parsed = match name {
        BASH_SEND_TOOL => zeroth_tools::parse_args::<SendArgs>(arguments).map(SessionCall::send),
        BASH_WAIT_TOOL => zeroth_tools::parse_args::<WaitArgs>(arguments).map(SessionCall::wait),
        BASH_KILL_TOOL => zeroth_tools::parse_args::<KillArgs>(arguments).map(SessionCall::kill),
        BASH_SESSION_TOOL_NAME => {
            zeroth_tools::parse_args::<SessionArgs>(arguments).map(SessionCall::legacy)
        }
        other => return ToolOutcome::error(format!("unknown session tool: {other}")),
    };
    match parsed {
        Ok(call) => run_session(call, cancel, background, origin, call_id, on_output),
        Err(err) => arg_error(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_pure_sleep_counts_as_a_poll() {
        for yes in [
            "sleep 3",
            "sleep 0.5",
            "  sleep 20 ;  ",
            "sleep 2s",
            "sleep 1m",
        ] {
            assert!(is_bare_sleep(yes), "{yes:?}");
        }
        for no in [
            "sleep 2 && curl http://x",
            "sleep 2; curl http://x",
            "ls && sleep 1",
            "sleep",
            "sleeping 3",
            "echo sleep 3",
        ] {
            assert!(!is_bare_sleep(no), "{no:?}");
        }
    }
}
