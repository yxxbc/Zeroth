//! Starting and ending turns.
//!
//! Every way a turn can begin funnels through this module, and they all do the
//! same four things: record what caused it, reset the per-turn clocks and the
//! renderer, derive the context, and spawn the backend on it. The four kinds:
//!
//! - [`Session::start_turn`] — the user's message(s). A `Submit` is a batch of
//!   one; a queue flush sends one batch as a single turn (`docs/input/queue.md`).
//! - [`Session::run_shell`] — a `!command`, run locally but on the same reply
//!   channel, so the status strip, the Esc interrupt and the resize repaint work
//!   with no special cases (`docs/input/shell-command.md`).
//! - [`Session::start_background_turn`] — the automatic follow-up that tells the
//!   model a background shell or agent finished (`docs/tools/background.md`).
//! - [`Session::start_compact_turn`] — summarization turn, whose reply is
//!   diverted into the compact buffer instead of the transcript
//!   (`docs/architecture/compact.md`).
//! - [`Session::submit_startup_prompt`] — the `[PROMPT]` given on the command
//!   line, submitted at bootstrap exactly as Enter would have (`docs/cli/cli.md`).
//!
//! The end of a turn is one function too: [`Session::dispatch_after_turn`], run
//! at *every* turn-end site (`StreamDone`, a backend error, both Esc-interrupt
//! outcomes, and an idle completion arrival) so those paths can never drift. It
//! snapshots the code state, settles held notices, then dispatches whatever
//! comes next — a queued batch, or a follow-up turn about a completion the model
//! never heard about.
//!
//! Stopping a turn is [`super::conversation::Conversation::abandon_inflight`], and the one rule there is
//! **never `join()` on the loop**: a real backend can be parked in a blocking
//! read for up to an op-timeout, and joining froze the whole UI for that long
//! (`docs/input/interrupt.md`).

use std::ops::Range;
use std::path::PathBuf;
use std::time::Instant;

use ratatui::text::Line;

use zeroth::app::{App, HistoryItem, QueuedTurn, Role};
use zeroth::background::PendingNotice;
use zeroth::checkpoint;
use zeroth::context;
use zeroth::paste;
use zeroth::project_doc;
use zeroth::stream::{CancelToken, ReplySource};
use zeroth::ui;

use super::Session;
use super::conversation::Conversation;
use super::shell::spawn_shell_command;

/// One turn's user input handed to [`Session::start_turn`]: the text message(s)
/// — a Submit is a batch of one, a queue flush a batch — plus any Ctrl+V-attached
/// images as their `(placeholder, path)` pairs (`UserMessage`'s `text` +
/// `local_images`): the names let recording match each path to the message whose
/// text carries its placeholder. See `docs/input/image-paste.md`.
pub(crate) struct TurnInput {
    pub(crate) texts: Vec<String>,
    pub(crate) images: Vec<(String, PathBuf)>,
}

/// A recorded submission. The runtime uses the prompt and attachment paths;
/// a frontend may render only the newly appended history items.
struct RecordedUserTurn {
    history: Range<usize>,
    prompt: String,
    paths: Vec<PathBuf>,
}

fn record_user_turn(app: &mut App, input: TurnInput) -> RecordedUserTurn {
    let TurnInput { texts, images } = input;
    let start = app.conversation.history.len();
    let paths = images.iter().map(|(_, path)| path.clone()).collect();
    // The same placeholder may appear in more than one queued message.
    let attachments = paste::distribute_images(&texts, images);
    for (text, attachments) in texts.iter().zip(attachments) {
        app.record_user_message_with_images(text, attachments);
    }
    RecordedUserTurn {
        history: start..app.conversation.history.len(),
        prompt: texts.join("\n"),
        paths,
    }
}

/// A turn-end snapshot that finished on its own thread
/// (`docs/state/checkpoint.md`): the history length it was taken at, the
/// rewind epoch it belongs to, and the store's commit when git succeeded.
pub(crate) struct CheckpointDone {
    pub(crate) after: usize,
    pub(crate) epoch: u64,
    /// The session-start snapshot (`after == 0`) has no pending turn to
    /// dispatch; it only records its base commit.
    pub(crate) session_start: bool,
    pub(crate) commit: Option<String>,
}

/// A checkpoint **restore** that finished on its own thread — the code reset a
/// backtrack or a `/resume` performs (`docs/state/checkpoint.md`). `token` is the
/// restore's identity: a later rewind bumps [`Session::restore_token`], so a
/// result that lands after another restore started is dropped rather than
/// reporting a tree state it no longer describes.
pub(crate) struct RestoreDone {
    pub(crate) token: u64,
    pub(crate) restored: bool,
    pub(crate) backup_succeeded: bool,
    /// The confirmation to toast on success — the caller's own wording
    /// ("checkpoint restored" for a `/resume`, "code rewound" for a backtrack),
    /// carried across the thread so the two paths keep their own copy.
    pub(crate) notice: &'static str,
}

/// The restore in flight. New turns wait in the input queue until the worker
/// finishes, so its reset cannot overwrite a later turn's edits.
pub(crate) struct PendingRestore {
    pub(crate) token: u64,
    pub(crate) began: Instant,
    /// The worker running `snapshot` + `git reset`/`clean`. Joined before the
    /// next restore starts, so two git processes never hold the store's index at
    /// once.
    pub(crate) handle: std::thread::JoinHandle<()>,
}

/// The snapshot in flight, with the turn-end dispatch it deferred. A queued
/// follow-up (or the automatic completion turn) must not start editing before
/// the just-ended state is captured; it waits for this result instead of
/// blocking the loop.
pub(crate) struct PendingCheckpoint {
    after: usize,
    epoch: u64,
    began: Instant,
    /// The worker running `git`. Joined on a rewind: the restore must not run
    /// against the store while the snapshot still holds its index lock.
    handle: std::thread::JoinHandle<()>,
    /// The unheard completion notices collected for the deferred dispatch.
    /// `None` until `dispatch_after_turn` has finished its non-checkpoint
    /// work.
    dispatch: Option<Vec<PendingNotice>>,
}

impl Session<'_> {
    /// Start one turn for `input`'s texts: record + commit each user bullet to
    /// scrollback, open the stream, reset the per-turn clocks, and spawn the
    /// backend on the joined prompt. Shared by the `Submit` key arm *and* every
    /// queue flush, so the paths can never drift. Empty batches are the caller's
    /// job to skip. See `docs/input/queue.md`.
    pub(crate) fn start_turn(&mut self, input: TurnInput) {
        // 空屏壁纸是 welcome 的一次性图片：第一回合开始后丢掉编码缓存，
        // 把空闲内存还给会话（docs/ui/redesign.md 的性能红线）。
        let first_turn = self.screen.fullscreen()
            && self.conversation.app.conversation.history.is_empty()
            && !self.conversation.app.turn_active();
        let Some(recorded) = self.conversation.record_or_queue_user_turn(input) else {
            return;
        };
        if first_turn {
            self.screen.invalidate_images();
        }
        // A suspended view rebuilds from recorded history when it returns.
        if self.commits_allowed() {
            let width = self.screen.screen().width;
            for item in &self.conversation.app.conversation.history[recorded.history.clone()] {
                if let HistoryItem::Message(message) = item {
                    self.screen
                        .insert_before(ui::message_lines(Role::User, &message.text, width));
                    self.screen
                        .insert_before(ui::image_block_lines(item, width));
                    self.screen.insert_before(vec![Line::default()]);
                }
            }
        }
        self.view.render.reset();
        self.conversation.prepare_user_turn(&recorded);

        // These host callbacks still report through the Session. Refresh them
        // before the runtime derives the model request.
        self.rescan_skills_and_agents();
        self.update_day_check();
        self.conversation.launch_user_turn(recorded);
    }

    /// The `[PROMPT]` CLI shortcut (`docs/cli/cli.md`): the message given on the
    /// command line, submitted as the session's first turn the way the
    /// `Submit` key arm submits a draft — a stored secret's value redacted to
    /// its placeholder as a draft's is (`docs/state/secrets.md`), recorded into the
    /// ↑ input history (it *was* submitted), then [`Session::start_turn`] on a
    /// batch of one with no attachments. Called once by `bootstrap`, after the
    /// session directive is applied and the first frame is scheduled, so a
    /// `--continue`/`--resume` load's transcript sits above the new bubble
    /// and the turn appends to the adopted rollout file.
    pub(crate) fn submit_startup_prompt(&mut self, prompt: String) {
        let prompt = self.conversation.app.redact_typed(prompt);
        self.toast_masked_secrets();
        // A headless run's prompt is a script's, not something the user
        // typed: ↑ in the TUI never walks through it (docs/cli/headless.md).
        if !self.screen.is_headless() {
            self.conversation.app.composer.input_history.record(&prompt);
        }
        self.start_turn(TurnInput {
            texts: vec![prompt],
            images: Vec::new(),
        });
    }

    /// Run a `!command` locally as a turn (the `Action::RunShell` arm; see
    /// `docs/input/shell-command.md`). Echoes `❯ !command` to scrollback + history,
    /// calls `App::begin_shell` (which sets up the status strip with the command
    /// as its running tool), then spawns the runner on the same streamed-reply
    /// channel — so the existing `ToolEnd`/`StreamDone` arms commit the cell with
    /// **no** `Ran for Ns` summary (`App::end_turn` deliberately returns `None`
    /// for a shell turn — the cell is the record, parity), and Esc routes
    /// through the normal interrupt path.
    pub(crate) fn run_shell(&mut self, command: String) {
        // See `start_turn`: a `!` command is a turn too, and must not run
        // while the turn-end snapshot is still reading the tree.
        if self.conversation.checkpoint_pending() {
            self.conversation.app.queue_shell_command(command);
            return;
        }
        let width = self.screen.screen().width;
        // begin_shell records the cell's `! command` header (Role::Shell) in
        // history; commit it with NO trailing blank — the `⎿ Running…` preview
        // (and later the committed `⎿` output) sits flush below it, forming the
        // exec cell (docs/input/shell-command.md). Suppressed under an
        // agent session view — and an active view flow — like every main
        // commit (docs/agents/agent-tool.md, docs/ui/view-flow.md).
        self.conversation.app.begin_shell(&command);
        if self.commits_allowed() {
            self.screen
                .insert_before(ui::message_lines(Role::Shell, &command, width));
        }
        self.view.render.reset();
        self.conversation.clocks.start_turn();
        // The `!` shell run IS the command (no separate ToolStart), so start its
        // Ctrl+B-hint clock here — a quick `!` command never flashes the hint.
        self.conversation.clocks.command_start = Some(Instant::now());
        let cancel = CancelToken::new();
        let handle = spawn_shell_command(
            command,
            self.conversation.tx.clone(),
            cancel.clone(),
            self.conversation.registry.clone(),
        );
        self.conversation.inflight = Some((cancel, handle));
    }

    /// Start the automatic follow-up turn for background completions the model
    /// has not heard about: like [`Session::start_turn`] but with **no new user
    /// message** — the just-settled notices are the turn's cause and already sit
    /// in history, so the derived context carries them (the prompt text is their
    /// context form, for the empty-context fallback / the dummy). The model then
    /// reports the result, exactly like the user's example transcript. See
    /// `docs/tools/background.md`.
    fn start_background_turn(&mut self, notices: &[PendingNotice]) {
        // A loop-initiated turn: its prompt is synthesized from the notice
        // board, so the UserPromptSubmit hook must not fire for it
        // (docs/tools/hooks.md).
        self.conversation.models.mark_synthetic_turn();
        self.conversation.app.begin_stream();
        let prompt = notices
            .iter()
            .map(|note| note.context.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        self.conversation.app.count_user_input(&prompt);
        self.view.render.reset();
        // A follow-up turn about background completions — text, no command yet.
        self.conversation.clocks.start_turn();
        // The agent that just finished in the background may have written a
        // skill; this turn is a real model turn, so it re-walks like any other
        // (docs/tools/skills.md).
        self.rescan_skills_and_agents();
        let context = context::context_messages_full(
            self.conversation.app.user_instructions.as_deref(),
            self.conversation.app.memory.as_deref(),
            self.conversation.app.listings.as_deref(),
            &self.conversation.app.conversation.history,
        );
        self.conversation.spawn_reply(prompt, Vec::new(), context);
    }

    /// Start a `/compact` summarization turn (`docs/architecture/compact.md`) — manual
    /// (`Action::Compact`) or auto-triggered (the loop bottom's
    /// `should_auto_compact`). Like [`Session::start_background_turn`], no user
    /// message is recorded: the context is derived as-is and
    /// summarization prompt rides as its final user entry (the real backend
    /// ignores the bare `prompt` whenever the context is non-empty; the prompt
    /// argument still serves the dummy, which scripts a text-only canned summary
    /// for it). Spawns on the **tools-free** one-off backend when one resolved,
    /// else the session backend.
    pub(crate) fn start_compact_turn(&mut self, auto: bool) {
        let compact_backend = self.conversation.models.compact_backend(
            self.conversation.app.thinking.as_ref().and_then(|t| t.mode),
            auto,
        );
        self.conversation.app.begin_compact(auto);
        self.conversation
            .app
            .count_user_input(context::SUMMARIZATION_PROMPT);
        self.view.render.reset();
        self.conversation.clocks.start_turn();
        let cancel = CancelToken::new();
        // The summarizer reads the same window the model does — the AGENTS.md
        // instructions in front (compact request keeps its initial
        // context too). See docs/state/project-doc.md.
        // …but **not** the skill listing: the summarizer runs on the
        // tools-free backend, so naming a `skill` tool it was never given is
        // the very inconsistency the listing's gate exists to prevent — and
        // the handoff summary has no use for the roster either
        // (`docs/tools/skills.md`).
        let mut compact_context = context::context_messages_full(
            self.conversation.app.user_instructions.as_deref(),
            self.conversation.app.memory.as_deref(),
            None,
            &self.conversation.app.conversation.history,
        );
        compact_context.push(context::ContextMessage::new(
            context::ContextRole::User,
            context::SUMMARIZATION_PROMPT,
        ));
        let spawn_on: &dyn ReplySource = match compact_backend.as_ref() {
            Some(one_off) => one_off,
            None => self.conversation.models.backend(),
        };
        let handle = spawn_on.spawn(
            context::SUMMARIZATION_PROMPT.to_string(),
            Vec::new(),
            compact_context,
            self.conversation.tx.clone(),
            cancel.clone(),
        );
        self.conversation.inflight = Some((cancel, handle));
    }

    /// The every-turn-end dispatch (`docs/tools/background.md`, `docs/input/queue.md`):
    /// snapshot the code state, settle held background completions, then send the
    /// next queued entry — or, with nothing queued and a model-launched
    /// completion **the in-flight agent never heard about** (its note still on
    /// the registry's board — an agent that read it mid-turn owes no follow-up),
    /// start the **automatic follow-up turn** that tells the model its command
    /// finished (the notices are already in history, so they ride the derived
    /// context either way — a queued user batch simply carries them along with no
    /// extra request).
    ///
    /// Shared by every turn-end site (`StreamDone`, a backend error, both
    /// Esc-interrupt outcomes) *and* the idle completion arrival, so the paths
    /// can never drift.
    pub(crate) fn dispatch_after_turn(&mut self) {
        // A background completion can reach the idle session during restore.
        // Leave its notices on the board until the tree has stopped moving.
        if self.conversation.restore_pending.is_some() {
            return;
        }
        let _timing = super::timing::TimingGuard::new("turn-end");
        // Every turn end closes the open read/search group where the turn
        // ended (docs/ui/tool-groups.md); this is the backstop, so a group no
        // close point reached can never hold its reads out of scrollback.
        let committing = self.commits_allowed();
        self.close_tool_group(committing, self.screen.screen().width);
        // 首轮对话完成后在后台静默生成会话主题标题并追加到 rollout 文件末尾。
        if !self.conversation.title_requested
            && let Some(path) = self
                .conversation
                .recorder
                .active_path()
                .map(std::path::Path::to_path_buf)
            && let Some((user_text, assistant_text)) =
                zeroth::session::first_turn_texts(&self.conversation.app.conversation.history)
            && !assistant_text.is_empty()
            && let Some(cfg) = self.conversation.models.title_model_config()
        {
            self.conversation.title_requested = true;
            super::workers::spawn_session_title(
                cfg,
                path,
                user_text,
                assistant_text,
                self.conversation.worker_tx.clone(),
            );
        }
        // The turn just ended and its history is settled. The snapshot runs
        // on its own thread; when it lands, the queued follow-up (or the
        // automatic completion turn) is dispatched — so nothing starts
        // editing before the just-ended state is captured, and the loop never
        // waits on `git` (docs/state/checkpoint.md).
        let snapshotting = self.conversation.start_checkpoint_snapshot();
        let (git_branch, git_dirty) = super::host::git_status(&self.conversation.work_dir.path());
        self.conversation.app.set_git_status(git_branch, git_dirty);
        self.settle_bg_completions();
        // A plan whose every task is completed retires here — the turn that
        // finished it showed the all-green rows, and from now on the list is
        // gone rather than hidden, so the model's next `taskcreate` starts a
        // genuinely new plan instead of appending to the old ticks. The
        // shared registry follows, so its next `tasklist` agrees with the
        // strip (docs/tools/task-tools.md).
        if self.conversation.app.retire_finished_tasks() {
            self.conversation.sync_task_registry();
        }
        let unheard = self.conversation.registry.take_pending_notices();
        // A message the turn never reached a round boundary to read — it
        // simply answered — becomes the next turn instead of being dropped
        // (docs/input/queue.md). Taken from the shared handle first so the backend
        // can't read it after the fact, then off the strip and onto the front
        // of the follow-up queue, which `flush_next_queued` dispatches below.
        let _ = self.conversation.steer.take();
        self.conversation.app.reclaim_steered();
        // The finished turn's handle is spent; whatever dispatches below takes
        // its place (and nothing dispatching leaves the loop idle).
        self.conversation.inflight = None;
        if snapshotting {
            if let Some(pending) = self.conversation.checkpoint_pending.as_mut() {
                pending.dispatch = Some(unheard);
            }
            return;
        }
        self.dispatch_after_checkpoint(unheard);
    }

    /// Dispatch whatever comes after the turn-end snapshot: the next queued
    /// turn, else the automatic follow-up about a completion the model never
    /// heard. Shared by the synchronous and deferred paths so they cannot
    /// drift.
    pub(crate) fn dispatch_after_checkpoint(&mut self, unheard: Vec<PendingNotice>) {
        if self.conversation.checkpoint_pending() {
            return;
        }
        if !self.flush_next_queued() && unheard.iter().any(|note| note.from_model) {
            self.start_background_turn(&unheard);
        } else if self.conversation.inflight.is_none() {
            self.dispatch_loop_or_goal_after_turn();
        }
    }

    /// Flush the next queued turn, if any, dispatching by its kind: a text batch
    /// goes to the model ([`Session::start_turn`]) and a `!` command runs locally
    /// ([`Session::run_shell`]) — action-tagged drain
    /// (`maybe_send_next_queued_input`). Returns whether anything dispatched.
    /// Shared by every turn-end drain site (`StreamDone`/`Error` — in the overlay
    /// too — and an Esc interrupt) so they can't drift. See `docs/input/queue.md`.
    fn flush_next_queued(&mut self) -> bool {
        match self.conversation.app.drain_next_batch() {
            // The batch's Ctrl+V attachments dispatch with it — the whole
            // (placeholder, path) pairs, so start_turn can record each path on
            // the message carrying its placeholder (docs/input/image-paste.md).
            Some(QueuedTurn::Messages { texts, images }) => {
                self.start_turn(TurnInput { texts, images });
                true
            }
            Some(QueuedTurn::Shell(command)) => {
                self.run_shell(command);
                true
            }
            None => false,
        }
    }

    /// A turn-end snapshot landed: record the commit when it still belongs to
    /// this conversation, then dispatch what the turn-end deferred. A snapshot
    /// that started before a rewind (`checkpoint_epoch`) or whose history
    /// position no longer exists is dropped.
    pub(crate) fn on_checkpoint_done(&mut self, done: CheckpointDone) {
        if done.session_start {
            if let Some(commit) = done.commit {
                self.conversation
                    .recorder
                    .record_checkpoint(checkpoint::Checkpoint { after: 0, commit });
            }
            return;
        }
        let Some(pending) = self.conversation.checkpoint_pending.take() else {
            return;
        };
        super::timing::record("checkpoint.dispatch-wait", pending.began.elapsed());
        if !checkpoint_applies(
            &pending,
            &done,
            self.conversation.checkpoint_epoch,
            self.conversation.app.conversation.history.len(),
        ) {
            return;
        }
        if let Some(commit) = done.commit {
            self.conversation
                .recorder
                .record_checkpoint(checkpoint::Checkpoint {
                    after: done.after,
                    commit,
                });
        }
        if let Some(unheard) = pending.dispatch {
            self.dispatch_after_checkpoint(unheard);
        }
    }

    /// Drain a snapshot still in flight before the session ends, recording it
    /// if it still belongs to the conversation. Never dispatches the deferred
    /// turn: the session is closing. Bounded, so a stuck `git` cannot hold
    /// the process past `grace`.
    pub(crate) async fn settle_checkpoint_quietly(&mut self, grace: std::time::Duration) {
        if self.conversation.checkpoint_pending.is_none() {
            return;
        }
        let deadline = tokio::time::Instant::now() + grace;
        while self.conversation.checkpoint_pending.is_some() {
            let received =
                tokio::time::timeout_at(deadline, self.conversation.checkpoint_rx.recv()).await;
            let Ok(Some(done)) = received else {
                self.conversation.checkpoint_pending = None;
                return;
            };
            let Some(pending) = self.conversation.checkpoint_pending.take() else {
                return;
            };
            if checkpoint_applies(
                &pending,
                &done,
                self.conversation.checkpoint_epoch,
                self.conversation.app.conversation.history.len(),
            ) && let Some(commit) = done.commit
            {
                self.conversation
                    .recorder
                    .record_checkpoint(checkpoint::Checkpoint {
                        after: done.after,
                        commit,
                    });
            }
        }
    }
}

/// Whether a snapshot that landed still describes this conversation: it must
/// be the one requested (same `after`), from before any rewind (both epochs
/// agree with the session's), and the history must still reach its position.
fn checkpoint_applies(
    pending: &PendingCheckpoint,
    done: &CheckpointDone,
    epoch: u64,
    history_len: usize,
) -> bool {
    pending.after == done.after
        && pending.epoch == done.epoch
        && done.epoch == epoch
        && done.after <= history_len
}

impl Conversation {
    fn record_or_queue_user_turn(&mut self, input: TurnInput) -> Option<RecordedUserTurn> {
        // A snapshot or restore owns the work tree until its result arrives.
        // Queue before changing history or allowing the backend to edit.
        if self.checkpoint_pending() {
            self.app.queue_messages(input.texts, input.images);
            return None;
        }
        Some(record_user_turn(&mut self.app, input))
    }

    fn prepare_user_turn(&mut self, turn: &RecordedUserTurn) {
        self.app.begin_stream();
        self.app.count_user_input(&turn.prompt);
        self.app.count_input_images(turn.paths.len());
        self.clocks.start_turn();
        // Keep the existing working-directory and settings behavior; headless
        // and TUI still load the same instructions and memory before a turn.
        if self.app.settings().project_docs
            && let Ok(cwd) = std::env::current_dir()
        {
            self.app
                .set_user_instructions(project_doc::load_user_instructions_on_demand(&cwd));
            self.app
                .set_memory(super::config::load_memory_on_demand(&cwd));
        }
    }

    fn launch_user_turn(&mut self, turn: RecordedUserTurn) {
        let context = context::context_messages_full(
            self.app.user_instructions.as_deref(),
            self.app.memory.as_deref(),
            self.app.listings.as_deref(),
            &self.app.conversation.history,
        );
        // 这一回合要上传多少字节（`ZEROTH_TIMING=1` 时记一行）：每次请求都发
        // 整份上下文，缓存只省 prefill、不省上传，所以"要等 10 秒"通常是这个
        // 数字大，而不是 provider 慢（`docs/providers/request-size.md`）。
        let request_bytes: u64 = context
            .iter()
            .map(|message| message.text.len() as u64)
            .sum();
        super::timing::note("request.context-bytes", request_bytes);
        super::timing::note("request.messages", context.len() as u64);
        // The UserPromptSubmit hook must see the persisted transcript even
        // when the reply starts before the next host event-loop iteration.
        self.recorder.sync(
            &self.app.conversation.history,
            self.app.history_generation(),
        );
        self.models.clear_synthetic_turn();
        self.spawn_reply(turn.prompt, turn.paths, context);
    }

    /// Stop tracking the in-flight turn **without blocking the event loop**,
    /// swapping in a fresh reply channel — both ends, in place.
    ///
    /// The backend observes cancellation *cooperatively*, but a real network
    /// backend can be parked in a blocking read (waiting for the response headers
    /// or the first SSE byte) for up to one op-timeout before it notices — so
    /// `join`ing the thread here would freeze the whole UI (spinner, timer,
    /// composer) for that long: the interrupt-lag bug. Instead we **detach** the
    /// thread (it exits on its own once its read returns and it re-checks the
    /// token) and mint a **fresh** channel. Any last event the dying thread emits
    /// goes to its old sender, whose receiver this call has just dropped, so it
    /// can never leak into the next turn (which spawns on the new sender). This
    /// replaces the old `cancel + join + drain` teardown wholesale — the channel
    /// swap is both the "thread stopped sending" guarantee *and* the drain. The
    /// detached handle is parked in `reaping`, swept when finished (invariant: a
    /// cancelled `LlmBackend` / `DummyAi` / `StallAi` / shell runner streams
    /// nothing further and returns within one op-timeout). See
    /// `docs/input/interrupt.md`.
    pub(crate) fn abandon_inflight(&mut self) {
        if let Some((cancel, handle)) = self.inflight.take() {
            cancel.cancel();
            self.reaping.push(handle);
        }
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        self.tx = tx;
        self.reply_rx = rx;
        self.clocks.end_turn();
    }
    /// Whether a snapshot or restore still owns the work tree — the headless
    /// idle rule and the input queue's gate.
    pub(crate) fn checkpoint_pending(&self) -> bool {
        self.checkpoint_pending.is_some() || self.restore_pending.is_some()
    }

    /// A rewind (`/clear`, a `/resume` load, a backtrack) makes any snapshot
    /// in flight describe a conversation that no longer exists: bump the
    /// epoch and forget the pending dispatch.
    pub(crate) fn invalidate_checkpoints(&mut self) {
        // Join first: the restore that follows rewinds the same private git
        // store, and two git processes must not hold its index at once.
        if let Some(pending) = self.checkpoint_pending.take() {
            let _ = pending.handle.join();
        }
        self.checkpoint_epoch = self.checkpoint_epoch.wrapping_add(1);
    }

    /// Start the turn-end snapshot on its own thread
    /// (`docs/state/checkpoint.md`). Returns whether the dispatch after the
    /// turn must wait for it; a disabled store or a snapshot already in
    /// flight dispatches immediately. A failed git step is a silent no-op
    /// (the TUI never dies for a checkpoint); the recorded line flushes with
    /// the loop's next `recorder.sync`.
    fn start_checkpoint_snapshot(&mut self) -> bool {
        if !self.checkpoints.is_enabled() || self.checkpoint_pending.is_some() {
            return false;
        }
        let after = self.app.conversation.history.len();
        let epoch = self.checkpoint_epoch;
        let store = self.checkpoints.clone();
        let tx = self.checkpoint_tx.clone();
        let message = format!("checkpoint after {after} items");
        let handle = std::thread::spawn(move || {
            let began = Instant::now();
            let commit = store.snapshot(&message);
            super::timing::record("checkpoint.snapshot", began.elapsed());
            let _ = tx.send(CheckpointDone {
                after,
                epoch,
                session_start: false,
                commit,
            });
        });
        self.checkpoint_pending = Some(PendingCheckpoint {
            after,
            epoch,
            began: Instant::now(),
            handle,
            dispatch: None,
        });
        true
    }

    /// Spawn the session backend on `prompt` and hold the turn's cancel token +
    /// thread handle, so a quit or an interrupt can stop it. The tail every
    /// model-facing turn start shares.
    fn spawn_reply(
        &mut self,
        prompt: String,
        images: Vec<PathBuf>,
        context: Vec<context::ContextMessage>,
    ) {
        let cancel = CancelToken::new();
        let handle =
            self.models
                .backend()
                .spawn(prompt, images, context, self.tx.clone(), cancel.clone());
        self.inflight = Some((cancel, handle));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_a_user_turn_without_a_view_preserves_the_batch_and_attachments() {
        let mut app = App::new();
        app.record_system_message("existing history");
        let recorded = record_user_turn(
            &mut app,
            TurnInput {
                texts: vec!["first [Image #1]".into(), "second [Image #1]".into()],
                images: vec![
                    ("[Image #1]".into(), PathBuf::from("first.png")),
                    ("[Image #1]".into(), PathBuf::from("second.png")),
                ],
            },
        );

        assert_eq!(recorded.history, 1..3);
        assert_eq!(recorded.prompt, "first [Image #1]\nsecond [Image #1]");
        assert_eq!(
            recorded.paths,
            [PathBuf::from("first.png"), PathBuf::from("second.png")]
        );
        for (index, expected) in ["first.png", "second.png"].iter().enumerate() {
            let HistoryItem::Message(message) = &app.conversation.history[index + 1] else {
                panic!("user input was not recorded as a message");
            };
            assert_eq!(message.role, Role::User);
            assert_eq!(message.images, [PathBuf::from(expected)]);
        }
    }

    fn pending(after: usize, epoch: u64) -> PendingCheckpoint {
        PendingCheckpoint {
            after,
            epoch,
            began: Instant::now(),
            handle: std::thread::spawn(|| {}),
            dispatch: None,
        }
    }

    fn done(after: usize, epoch: u64) -> CheckpointDone {
        CheckpointDone {
            after,
            epoch,
            session_start: false,
            commit: Some("abc".to_string()),
        }
    }

    #[test]
    fn a_restore_result_only_applies_to_the_newest_request() {
        // `restore_to` bumps `restore_token` per request and joins the previous
        // worker before starting, so at most one restore is ever in flight. The
        // arrival check is what keeps a result that raced a *newer* request from
        // reporting a tree state it no longer describes.
        let applies = |pending_token: u64, done_token: u64, current: u64| {
            pending_token == done_token && done_token == current
        };
        assert!(applies(3, 3, 3), "the newest restore reports");
        assert!(
            !applies(3, 2, 3),
            "a result from the previous restore must not report"
        );
        assert!(
            !applies(3, 4, 4),
            "a result whose pending was already joined is stale"
        );
    }

    #[test]
    fn a_checkpoint_only_applies_to_its_own_unchanged_history() {
        assert!(checkpoint_applies(&pending(7, 1), &done(7, 1), 1, 7));
        assert!(
            checkpoint_applies(&pending(7, 1), &done(7, 1), 1, 9),
            "a later turn may have grown the history"
        );
        assert!(
            !checkpoint_applies(&pending(7, 1), &done(7, 1), 1, 6),
            "a rewind past the snapshot's position must drop it"
        );
        assert!(
            !checkpoint_applies(&pending(7, 1), &done(7, 2), 2, 7),
            "a result from another epoch is stale"
        );
        assert!(
            !checkpoint_applies(&pending(7, 1), &done(7, 1), 2, 7),
            "the session rewound after the snapshot started"
        );
        assert!(
            !checkpoint_applies(&pending(7, 1), &done(6, 1), 1, 7),
            "the result names a different history position"
        );
    }
}
