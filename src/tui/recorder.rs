//! Writing the conversation to a rollout file as it grows —
//! `RolloutRecorder`, trimmed to this loop (`docs/state/resume.md`).
//!
//! The wire format itself lives in the library's `session` module. This
//! type handles the impure parts and one invariant: **the file mirrors
//! `App::history`**. History only appends or truncates, so a single
//! watermark (`items_on_disk`) tells [`SessionRecorder::sync`] which of three
//! things to do — append the new tail, rewrite from scratch after a
//! truncation (the Esc-Esc backtrack), or nothing, which is what keeps
//! streaming chunks from touching the disk.
//!
//! Two rules to keep in mind:
//!
//! - **Create lazily.** Nothing is written until the first history item, so
//!   a session that never says anything leaves no file; a checkpoint by
//!   itself must not bring one into existence either.
//! - **Swallow failures.** Recording must never bring down the TUI. A write
//!   that fails still advances the watermark; a later rewrite writes the
//!   whole history and repairs the damage.

use std::path::{Path, PathBuf};

use zeroth::app::HistoryItem;
use zeroth::checkpoint;
use zeroth::llm::ModelSelection;
use zeroth::session::{self, RequestUsage, SessionMeta};

use super::host::{session_id, utc_stamp};
use super::resume::sessions_root;

/// The rollout writer: keeps the file in step with history.
///
/// Everything impure is here — the root directory resolved from the
/// environment, the local clock for the dated path, UTC stamps, and the
/// appends themselves. `items_on_disk` is the watermark shared with
/// scrollback's `committed`: [`sync`](Self::sync) appends what grew,
/// rewrites after a truncation, and idles while the length holds. Errors
/// never propagate; recording is best-effort by design.
pub(crate) struct SessionRecorder {
    /// The sessions root (`~/.zeroth/sessions`, overridable through
    /// `ZEROTH_SESSIONS_DIR`, which the smoke test redirects to a temp
    /// directory). `None` switches recording off.
    sessions_dir: Option<PathBuf>,
    /// The open file and its meta, once an item has been recorded. Created
    /// on the first item only (lazy create); the meta is reused by rewrites.
    current: Option<(PathBuf, SessionMeta)>,
    /// The open-file marker this session holds, once it adopted a rollout
    /// (`docs/state/resume.md`). Dropping it releases the conversation for the
    /// next process that wants to continue it.
    lease: Option<super::lease::SessionLease>,
    /// Count of history items already present in the file.
    items_on_disk: usize,
    /// A resumed file ended without a final newline — a torn write. The next
    /// append prepends one so the first new line is not glued to the junk.
    mend_newline: bool,
    /// Checkpoints recorded during this session
    /// (`docs/state/checkpoint.md`), mirrored in memory so a rewrite can
    /// re-emit them and a resume can adopt the file's own. They sit
    /// interleaved among the item lines.
    checkpoint_log: Vec<checkpoint::Checkpoint>,
    /// The checkpoint counterpart of `items_on_disk`: how many were flushed.
    checkpoints_on_disk: usize,
    /// Request usages recorded in this conversation
    /// (`docs/state/rollout-records.md`), in completion order — the memory
    /// mirror of the `usage` lines. Held like checkpoints so a rewrite can
    /// put each survivor back where it was; each carries its position in
    /// [`RequestUsage::after`].
    usage_log: Vec<RequestUsage>,
    /// How many usage records are already in the file.
    usage_on_disk: usize,
    /// 会话所在工作目录的原始字符串、稳定项目标识与项目名称。
    cwd: String,
    project_id: String,
    project_name: String,
    model: String,
    /// The model picked for this conversation
    /// (`docs/state/session-model.md`). It becomes the file's `model`
    /// sidecar line, so resuming restores the same backend. `None` on the
    /// dummy session, where there is nothing to restore.
    selection: Option<ModelSelection>,
    /// What the newest `model` line in the current file says — `None`
    /// before the file exists or when it has no line. This is the
    /// selection's on-disk watermark: a differing selection is flushed as a
    /// new line on the next sync, the first write carries it just after the
    /// meta, and a rewrite re-emits it.
    model_on_disk: Option<ModelSelection>,
    /// The adopted file named a model this session cannot honour (no key
    /// for its provider, or an environment pin outranked it). Rather than
    /// overwrite the record with the forced fallback, it is kept: a forced
    /// model is not a choice. A `/model` pick clears this
    /// ([`pick_model`](Self::pick_model)), as does `/clear`.
    keep_record: bool,
    /// Id for the *next* file. It is the conversation's id from the start,
    /// not minted at create time, so a hook fired before the first item
    /// already names the id `--resume` will use (`docs/tools/hooks.md`).
    /// Startup's id for the first conversation; a fresh one after `/clear`.
    next_id: String,
    /// The hook sink's view (`docs/tools/hooks.md`): id plus rollout path,
    /// refreshed whenever `current` changes. Thus a payload's `session_id`
    /// is the resume handle and `transcript_path` is the file actually
    /// written — `None` before the file exists, matching the contract's
    /// nullable field.
    conversation: zeroth::llm::hooks::ConversationCell,
    /// The `App::history_generation` this recorder last mirrored. Length
    /// alone cannot detect a *replacement*: a blocked prompt removes the
    /// submission and records a notice in one mutation, so the length stays
    /// put while the content changes. Any generation change forces a full
    /// rewrite, which is what closed that resume leak.
    generation: u64,
}

/// Write a file only the owner can read (0600 on Unix): rollouts contain the
/// conversation, tool output and paths, and `permissions.json` contains the
/// command allowlist. One helper for both, so a new private file cannot forget
/// the mode.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    use std::io::Write as _;
    options.open(path)?.write_all(bytes)
}

impl SessionRecorder {
    /// `id` belongs to the first conversation — the startup id, shared by
    /// its rollout, temp tree and hook payloads until `/clear` or `/resume`
    /// moves the conversation on.
    pub(crate) fn new(
        model: &str,
        selection: Option<ModelSelection>,
        cwd: &Path,
        id: String,
    ) -> Self {
        let (project_id, project_name) = super::resume::resolve_project_identity(cwd);
        Self {
            sessions_dir: sessions_root(),
            current: None,
            lease: None,
            items_on_disk: 0,
            mend_newline: false,
            checkpoint_log: Vec::new(),
            checkpoints_on_disk: 0,
            usage_log: Vec::new(),
            usage_on_disk: 0,
            cwd: cwd.display().to_string(),
            project_id,
            project_name,
            model: model.to_string(),
            selection,
            model_on_disk: None,
            keep_record: false,
            next_id: id,
            conversation: zeroth::llm::hooks::ConversationCell::default(),
            generation: 0,
        }
    }

    /// The session's model moved, or more was learned about it — a Ctrl+T
    /// cycle, the capability probe's answer, a resume restoring its own
    /// (`docs/state/session-model.md`). `model` is the backend name that the
    /// next file's meta line carries; `selection` is what its next `model`
    /// line records, flushed on a later sync if it differs from disk.
    pub(crate) fn set_model(&mut self, model: &str, selection: Option<ModelSelection>) {
        self.model = model.to_string();
        self.selection = selection;
    }

    /// A `/model` pick: the one change allowed to override a kept record
    /// ([`keep_record`](Self::keep_record)). The user chose, so the file
    /// follows the session from now on.
    pub(crate) fn pick_model(&mut self, model: &str, selection: Option<ModelSelection>) {
        self.keep_record = false;
        self.set_model(model, selection);
    }

    /// The selection the file ought to name: the session's own, unless an
    /// adopted record is being preserved.
    fn desired_selection(&self) -> Option<&ModelSelection> {
        if self.keep_record {
            self.model_on_disk.as_ref()
        } else {
            self.selection.as_ref()
        }
    }

    /// Whether the newest `model` line is behind the desired selection.
    fn model_flush_due(&self) -> bool {
        let wanted = self.desired_selection();
        wanted.is_some() && wanted != self.model_on_disk.as_ref()
    }

    /// Share the conversation with the hook sink (`docs/tools/hooks.md`).
    /// The cell is republished on each `current` transition: lazy create,
    /// `/clear` reset, `/resume` adopt.
    pub(crate) fn with_conversation(mut self, cell: zeroth::llm::hooks::ConversationCell) -> Self {
        self.conversation = cell;
        self.share_conversation();
        self
    }

    /// Copy the conversation into the shared cell: the current file's id
    /// and path, or — before it exists — the id it will be created with.
    fn share_conversation(&self) {
        if let Ok(mut cell) = self.conversation.write() {
            *cell = match &self.current {
                Some((path, meta)) => zeroth::llm::hooks::Conversation {
                    id: Some(meta.id.clone()),
                    transcript_path: Some(path.display().to_string()),
                },
                None => zeroth::llm::hooks::Conversation {
                    id: Some(self.next_id.clone()),
                    transcript_path: None,
                },
            };
        }
    }

    /// Note a filesystem checkpoint against the current history length
    /// (`docs/state/checkpoint.md`). It stays in memory until the next
    /// [`sync`](Self::sync) flushes it — a turn always grows history, so
    /// the flush rides that append, and a session that never grows history
    /// never creates a file.
    pub(crate) fn record_checkpoint(&mut self, snapshot: checkpoint::Checkpoint) {
        self.checkpoint_log.push(snapshot);
    }

    /// Record one request's usage where it finished
    /// (`docs/state/rollout-records.md`): held now, written by the next
    /// [`sync`](Self::sync) among the surrounding items. A request always
    /// follows the message that opened its turn, so it cannot create a file
    /// by itself. With recording off nothing is held — an unwritten record
    /// per request would only accumulate for the session's lifetime.
    pub(crate) fn record_usage(&mut self, record: RequestUsage) {
        if self.sessions_dir.is_some() {
            self.usage_log.push(record);
        }
    }

    /// The checkpoints known this session, for the loop's Esc-Esc restore
    /// target (`docs/input/backtrack.md`).
    pub(crate) fn checkpoints(&self) -> &[checkpoint::Checkpoint] {
        &self.checkpoint_log
    }

    /// The sessions root, for the `/resume` scan.
    pub(crate) fn root(&self) -> Option<&Path> {
        self.sessions_dir.as_deref()
    }

    /// The file being written, if any. The picker excludes it — the session
    /// you are in is not somewhere to "return" to.
    pub(crate) fn active_path(&self) -> Option<&Path> {
        self.current.as_ref().map(|(path, _)| path.as_path())
    }

    /// The active session's id, the handle `--resume` takes and the exit
    /// hint prints (`docs/cli/cli.md`). `None` until something was recorded,
    /// so an empty session advertises nothing.
    pub(crate) fn session_id(&self) -> Option<&str> {
        self.current.as_ref().map(|(_, meta)| meta.id.as_str())
    }

    /// The id this conversation is recorded under — or, before its first
    /// record, the one it will be. A headless run prints this before its
    /// prompt creates the file (`docs/cli/headless.md`).
    pub(crate) fn conversation_id(&self) -> &str {
        self.session_id().unwrap_or(&self.next_id)
    }

    /// Bring the file in line with `history`: append fresh items (creating
    /// file and meta first) together with any pending checkpoint lines,
    /// rewrite wholesale when history shrank (backtrack rewind), do nothing
    /// otherwise. Since history only appends or truncates, comparing the
    /// watermark is sound. Checkpoints alone never create a file.
    pub(crate) fn sync(&mut self, history: &[HistoryItem], generation: u64) {
        // A non-append mutation (backtrack, interrupt-undo, a blocked
        // prompt's pop-and-notice, `/clear`) needs a full re-serialization.
        // The length compare below cannot see a replacement — `block_prompt`
        // removes the submission and records the notice at once, leaving
        // `history.len()` unchanged. `App::history_generation` exists for
        // exactly that, and the recorder keys on it.
        if generation != self.generation {
            self.generation = generation;
            if self.current.is_some() {
                self.rewrite(history);
                return;
            }
            // No file yet: nothing to rewrite. `items_on_disk` is 0 whenever
            // `current` is `None`, so the append below records whatever the
            // mutation left and creates the file only for a real item.
        }
        if history.len() < self.items_on_disk {
            self.rewrite(history);
            return;
        }
        let grew = history.len() > self.items_on_disk;
        let checkpoints_waiting = self.checkpoint_log.len() > self.checkpoints_on_disk;
        let usage_waiting = self.usage_log.len() > self.usage_on_disk;
        // Nothing to do: no items, no checkpoints, no request usage and no
        // changed selection.
        if !grew && !checkpoints_waiting && !usage_waiting && !self.model_flush_due() {
            return;
        }
        // A checkpoint with no file yet (the startup or `/clear` pristine
        // snapshot) must not create a rollout: deferred create. It waits in
        // memory until an item creates the file and `append` flushes it. A
        // pending checkpoint with an existing file does flush now, and a
        // lone selection is held the same way — the create writes it.
        if !grew && self.current.is_none() {
            return;
        }
        let fresh = &history[self.items_on_disk..];
        // Move the watermark whether or not the write succeeds: a failed
        // append loses those lines until a rewrite restores them, instead of
        // retrying on every event.
        self.items_on_disk = history.len();
        self.append(fresh);
    }

    /// `/clear` begins a new session: the next recorded item creates a new
    /// file, and the old file keeps what it had.
    pub(crate) fn start_new(&mut self) {
        self.current = None;
        self.items_on_disk = 0;
        self.mend_newline = false;
        self.checkpoint_log.clear();
        self.checkpoints_on_disk = 0;
        // The requests the old session paid for go too.
        self.usage_log.clear();
        self.usage_on_disk = 0;
        // The new conversation runs on the session's model and records it
        // at creation; a kept record belonged to the old file.
        self.model_on_disk = None;
        self.keep_record = false;
        // Give the new conversation its id now, so the
        // `SessionStart(clear)` announcing it already names the file's id
        // (docs/tools/hooks.md).
        self.next_id = session_id();
        self.share_conversation();
    }

    /// Adopt a resumed session's file: later items append there, and a
    /// rewrite rebuilds its meta. `torn` says the file's last line lost its
    /// newline, which the next append repairs. `checkpoints` are the file's
    /// snapshots (`docs/state/checkpoint.md`), taken as already written so
    /// later turns extend the chain and a post-resume backtrack restores
    /// against them. `model` is the file's newest `model` record and
    /// `honoured` whether this session now runs it; an unhonourable record
    /// is preserved until a `/model` pick, while a file without one takes
    /// the session's model at the next sync. `usage` are the file's own
    /// `usage` lines (`session::parse_usage`,
    /// `docs/state/rollout-records.md`), taken as written so a rewrite keeps
    /// each in place.
    #[allow(clippy::too_many_arguments)] // everything one adopted file carries
    pub(crate) fn adopt(
        &mut self,
        path: PathBuf,
        lease: super::lease::SessionLease,
        meta: SessionMeta,
        recorded: usize,
        torn: bool,
        checkpoints: Vec<checkpoint::Checkpoint>,
        usage: Vec<RequestUsage>,
        generation: u64,
        model: Option<ModelSelection>,
        honoured: bool,
    ) {
        // Kept for as long as this session owns the file: dropping it is what
        // lets another process open the conversation (`docs/state/resume.md`).
        self.lease = Some(lease);
        self.current = Some((path, meta));
        self.items_on_disk = recorded;
        self.mend_newline = torn;
        self.checkpoint_log = checkpoints;
        self.checkpoints_on_disk = self.checkpoint_log.len();
        self.usage_log = usage;
        self.usage_on_disk = self.usage_log.len();
        self.keep_record = !honoured && model.is_some();
        self.model_on_disk = model;
        // Loading the file bumped the generation; adopting it here avoids
        // rewriting the file that was just read on the next sync.
        self.generation = generation;
        self.share_conversation();
    }

    /// Append `items` as rollout lines, creating the file (dated dirs plus
    /// meta line) on the very first append. Any failure is dropped.
    fn append(&mut self, items: &[HistoryItem]) {
        use std::io::Write;
        self.ensure_file();
        let Some((path, _)) = self.current.as_ref() else {
            return; // recording off, or the create failed
        };
        let Ok(mut file) = std::fs::OpenOptions::new().append(true).open(path) else {
            return;
        };
        let stamp = utc_stamp();
        let mut text = String::new();
        // Close an adopted file's torn final line so the new item begins on
        // its own line (the leftover bytes stay; the reader skips them).
        if std::mem::take(&mut self.mend_newline) {
            text.push('\n');
        }
        // A changed selection goes BEFORE the items it produced; the newest
        // line is what a resume reads.
        self.push_model_line(&mut text, &stamp);
        // The new items, with each request's usage where it finished.
        // `items_on_disk` already includes `items`.
        let start = self.items_on_disk - items.len();
        text.push_str(&session::history_lines(
            items,
            start,
            &self.usage_log[self.usage_on_disk..],
            &stamp,
        ));
        self.usage_on_disk = self.usage_log.len();
        // Checkpoints recorded since the last append, interleaved among the
        // item lines and parsed back by their own reader.
        for snapshot in &self.checkpoint_log[self.checkpoints_on_disk..] {
            text.push_str(&session::checkpoint_line(snapshot, &stamp));
            text.push('\n');
        }
        self.checkpoints_on_disk = self.checkpoint_log.len();
        let _ = file.write_all(text.as_bytes());
    }

    /// Create the file lazily if there is none: pick the dated path from
    /// the local clock, make the date directories, write the meta line.
    fn ensure_file(&mut self) {
        if self.current.is_some() {
            return;
        }
        self.current = self.create_session();
        // A fresh file is claimed the same way an adopted one is: whoever records
        // must hold the marker, so a second `-c` cannot open it while this
        // process is still writing (`docs/state/resume.md`).
        if let Some((path, _)) = &self.current {
            self.lease = super::lease::SessionLease::claim(path).ok();
        }
        self.share_conversation();
        // The create wrote the meta and model lines together.
        if self.current.is_some() {
            self.model_on_disk = self.desired_selection().cloned();
        }
    }

    /// Add the session's model line to `text` when disk is behind, and move
    /// the watermark.
    fn push_model_line(&mut self, text: &mut String, stamp: &str) {
        if !self.model_flush_due() {
            return;
        }
        let Some(selection) = self.desired_selection().cloned() else {
            return;
        };
        text.push_str(&session::model_line(&selection, stamp));
        text.push('\n');
        self.model_on_disk = Some(selection);
    }

    /// Create the session file: derive the dated path from the local clock,
    /// create the date dirs, and write the meta line. `None` when recording
    /// is disabled or any I/O fails.
    fn create_session(&self) -> Option<(PathBuf, SessionMeta)> {
        use chrono::{Datelike, Timelike};
        let root = self.sessions_dir.as_ref()?;
        let now = chrono::Local::now();
        let id = self.next_id.clone();
        let rel = session::rollout_rel_path(
            (now.year(), now.month(), now.day()),
            (now.hour(), now.minute(), now.second()),
            &id,
        );
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent()?).ok()?;
        let meta = SessionMeta {
            id,
            timestamp: utc_stamp(),
            cwd: self.cwd.clone(),
            model: self.model.clone(),
            originator: String::new(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            project_id: Some(self.project_id.clone()),
            project_name: Some(self.project_name.clone()),
        };
        let mut head = format!("{}\n", session::meta_line(&meta, &meta.timestamp));
        // The session's model, immediately after the meta.
        if let Some(selection) = self.desired_selection() {
            head.push_str(&session::model_line(selection, &meta.timestamp));
            head.push('\n');
        }
        write_private(&path, head.as_bytes()).ok()?;
        Some((path, meta))
    }

    /// Rewrite the whole file (meta plus every item) after a truncation:
    /// the backtrack cut history, and the file follows. This also
    /// normalizes the file to what this build understands — lines a future
    /// build wrote and this one skipped disappear
    /// (see `docs/state/resume.md`).
    fn rewrite(&mut self, history: &[HistoryItem]) {
        self.items_on_disk = history.len();
        self.mend_newline = false;
        // A truncation drops checkpoints that describe the rewound-away
        // future; the file keeps the survivors, in lockstep with memory.
        checkpoint::retain_surviving(&mut self.checkpoint_log, history.len());
        self.checkpoints_on_disk = self.checkpoint_log.len();
        // Likewise the requests of the cut turns go with their lines, while
        // a subagent's billed request stays; survivors are re-placed at their
        // old positions.
        session::retain_usage(&mut self.usage_log, history.len());
        self.usage_on_disk = self.usage_log.len();
        let Some((path, meta)) = self.current.clone() else {
            return;
        };
        let stamp = utc_stamp();
        let chosen = self.desired_selection().cloned();
        let mut text = format!("{}\n", session::meta_line(&meta, &meta.timestamp));
        // One model line right after the meta: the selection the file
        // should name.
        if let Some(selection) = &chosen {
            text.push_str(&session::model_line(selection, &stamp));
            text.push('\n');
        }
        text.push_str(&session::history_lines(history, 0, &self.usage_log, &stamp));
        for snapshot in &self.checkpoint_log {
            text.push_str(&session::checkpoint_line(snapshot, &stamp));
            text.push('\n');
        }
        self.model_on_disk = chosen;
        let _ = write_private(&path, text.as_bytes());
    }
}
