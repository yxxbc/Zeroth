//! The permission gate as the loop uses it (`docs/state/permissions.md`).
//!
//! A `write`, `edit` or `bash` call raises the inline prompt and parks its own
//! thread on [`PermissionGate`] until the user answers. Three things have to
//! move together for that to hold: the gate, the file rules persist to, and
//! this project's key inside that file. [`PermissionStore`] therefore owns all
//! three, and every method that changes a rule saves it in the same call — a
//! rule cannot be granted and left unsaved.
//!
//! Two answers outlive the request that raised them:
//!
//! - **"Don't ask again" sweeps the queue.** When parallel agents ask, they all
//!   ask before any answer lands, so a new rule must also approve whatever is
//!   already waiting behind it ([`PermissionStore::approve_covered`]). Without
//!   that, three agents running one command ask three times after you have said
//!   not to.
//! - **An abandoned request has to be released.** A prompt dropped unanswered
//!   (Esc, `/clear`) parks a thread forever. A cancelled turn's thread reaps
//!   itself; a background agent's has nothing to cancel it, so the loop bottom
//!   denies those explicitly ([`PermissionStore::release_abandoned`]).
//!
//! The gate also needs to know when a prompt reaches the **screen**
//! ([`PermissionStore::mark_shown`]): a request can queue behind another and be
//! settled there unseen, so only the loop can say which prompt someone was
//! actually shown — which is what a `Notification` hook announces
//! (`docs/tools/hooks.md`).
//!
//! A session starts in **auto**, unless this project saved another mode or
//! `ZEROTH_PERMISSION_MODE` seeds one for this run
//! ([`PermissionsFile::starting_mode`](zeroth::permission::PermissionsFile::starting_mode)).
//! A seed reaches the gate's live rules but never the file: changing the mode
//! saves the mode, granting a rule saves the allowlist.
//!
//! With `ZEROTH_PERMISSIONS=0` there is no gate at all — nothing asks, every
//! tool runs unasked, and the footer shows no mode, since a mode with nothing
//! asking would be a lie.

use std::path::{Path, PathBuf};

use zeroth::app::{App, ToastKind};
use zeroth::permission::{
    PermissionDecision, PermissionGate, PermissionKind, PermissionMode, PermissionRequest,
};
use zeroth::ui;

use super::{Session, config};

/// The session's permission gate, and where its rules are kept.
pub(crate) struct PermissionStore {
    /// The gate every tool thread blocks on, shared by the whole session — so
    /// "allow all edits" and "don't ask again" survive both turns and a
    /// `/model` rebuild. `None` when permissions are off.
    gate: Option<PermissionGate>,
    /// `~/.zeroth/permissions.json`. `None` means nothing persists, so each
    /// session starts with no rules and the default mode.
    path: Option<PathBuf>,
    /// The working directory, used as the file's key: a rule granted here never
    /// leaks into another project.
    project: String,
    /// The request whose prompt was last announced, so each prompt is announced
    /// once, as it opens.
    shown: Option<String>,
}

impl PermissionStore {
    /// Opens the store for `cwd`.
    ///
    /// Builds the gate (unless `ZEROTH_PERMISSIONS` is falsy), seeds it with the
    /// command rules saved for this project — so "don't ask again" outlives a
    /// restart in the same directory — and settles the starting mode: the run's
    /// seed (`--permission-mode`, else `ZEROTH_PERMISSION_MODE`), else the saved
    /// mode, else auto. The seed itself is never written.
    pub(crate) fn open(cwd: &Path, seed: Option<PermissionMode>) -> Self {
        let store = Self {
            gate: config::permissions_enabled().then(PermissionGate::new),
            path: config::permissions_file_path(),
            project: cwd.display().to_string(),
            shown: None,
        };
        let Some(gate) = store.gate.as_ref() else {
            return store;
        };
        let saved = config::load_permissions(store.path.as_deref());
        if let Some(entry) = saved.project(&store.project) {
            let (prefixes, exact) = entry.command_sets();
            gate.seed_commands(prefixes, exact);
        }
        let seed = seed.or_else(config::permission_mode_seed);
        gate.set_mode(saved.starting_mode(&store.project, seed));
        store
    }

    /// The gate to hand a backend build — `None` with permissions off, and
    /// every tool then runs unasked.
    pub(crate) fn gate(&self) -> Option<&PermissionGate> {
        self.gate.as_ref()
    }

    /// The mode the footer's right edge shows; `None` hides that segment.
    pub(crate) fn mode(&self) -> Option<PermissionMode> {
        self.gate.as_ref().map(PermissionGate::mode)
    }

    /// Takes `request`'s scope as a standing per-project rule (option 2) and
    /// saves it.
    ///
    /// Called **before** the decision is posted, so the rule is in force by the
    /// time [`Self::approve_covered`] asks what it now covers; the tool thread
    /// would only get as far as remembering once it woke.
    pub(crate) fn remember(&self, request: &PermissionRequest) {
        let Some(gate) = self.gate.as_ref() else {
            return;
        };
        gate.remember(request);
        match request.kind {
            // Option 2 on a file prompt *is* a switch to edit mode: the user's
            // own pick, saved the way a Shift+Tab is.
            PermissionKind::Write | PermissionKind::Edit => self.save_mode(gate.mode()),
            // A rule saves the allowlist and nothing else — the live mode may
            // be this run's seed and must not be written.
            PermissionKind::Bash => config::save_permission_commands(
                self.path.as_deref(),
                &self.project,
                &gate.rules(),
            ),
            // A session approval is not a rule; there is nothing to save.
            PermissionKind::Session => {}
        }
    }

    /// Posts a decision, waking the thread parked on it.
    pub(crate) fn resolve(&self, id: &str, decision: PermissionDecision) {
        if let Some(gate) = self.gate.as_ref() {
            gate.resolve(id, decision);
        }
    }

    /// Switches the session's mode (Shift+Tab, the `/settings` row) and saves
    /// it. The approve seam reads the gate's rules, so the next `write`, `edit`
    /// or `bash` already obeys the new posture.
    pub(crate) fn set_mode(&self, mode: PermissionMode) {
        let Some(gate) = self.gate.as_ref() else {
            return;
        };
        gate.set_mode(mode);
        self.save_mode(mode);
    }

    /// Approves every queued request the current rules cover — the sweep a new
    /// rule or a looser mode owes the prompts already waiting.
    pub(crate) fn approve_covered(&self, app: &mut App) {
        let Some(gate) = self.gate.as_ref() else {
            return;
        };
        let covered = app.drain_covered_permissions(&|r| gate.allows(r));
        for id in covered {
            gate.resolve(&id, PermissionDecision::Approve);
        }
    }

    /// Denies every request `app` dropped without an answer, so no thread parks
    /// on a decision that will never come.
    pub(crate) fn release_abandoned(&self, app: &mut App) {
        let Some(gate) = self.gate.as_ref() else {
            return;
        };
        let dropped = app.take_abandoned_permissions();
        for id in dropped {
            gate.resolve(&id, PermissionDecision::Deny(None));
        }
    }

    /// Tells the gate that the open prompt is on screen — once per prompt, as it
    /// opens — releasing whatever its thread left waiting on that, the
    /// `Notification` hook (`docs/tools/hooks.md`).
    ///
    /// The prompt open at the loop bottom is the one the next frame paints. One
    /// opened and settled within a single iteration never reached the screen,
    /// and one settled while still queued never opens at all.
    pub(crate) fn mark_shown(&mut self, app: &App) {
        let open = app.permission().map(|prompt| prompt.request.id.as_str());
        let newly_open = open != self.shown.as_deref();
        if !newly_open {
            return;
        }
        self.shown = open.map(str::to_string);
        let announced = self.gate.as_ref().zip(open);
        if let Some((gate, id)) = announced {
            gate.mark_shown(id);
        }
    }

    /// Drops every pending decision: `/clear`'s fresh slate. Its cancelled
    /// threads reap themselves, so no unclaimed answer may linger into the next
    /// turn.
    pub(crate) fn clear(&self) {
        let Some(gate) = self.gate.as_ref() else {
            return;
        };
        gate.clear();
    }

    /// Saves a user-picked mode as this project's. Only the mode, so the
    /// entry's allowlist stands; read-modify-write and best-effort, like every
    /// write at this boundary.
    fn save_mode(&self, mode: PermissionMode) {
        config::save_permission_mode(self.path.as_deref(), &self.project, mode);
    }
}

impl Session<'_> {
    /// The user answered the inline prompt: post the decision, waking the tool
    /// thread. The prompt is already closed and the draft restored by the pure
    /// core, and a queued second request has already opened. See
    /// `docs/state/permissions.md`.
    pub(crate) fn resolve_permission(
        &mut self,
        request: &PermissionRequest,
        decision: PermissionDecision,
    ) {
        if decision == PermissionDecision::ApproveAlways {
            // Remember the scope BEFORE posting: the sweep below asks what the
            // rule covers, and the tool thread would only remember once it woke.
            self.conversation.permissions.remember(request);
            let toast = match request.kind {
                PermissionKind::Bash => zeroth::i18n::tui::permission_remember_project(
                    &ui::permission_remember_label(request),
                ),
                // Kept in memory for the rest of the session, never saved
                // (docs/tools/interactive-shell.md).
                PermissionKind::Session => {
                    zeroth::i18n::tui::permission_remember_session().to_string()
                }
                PermissionKind::Write | PermissionKind::Edit => {
                    self.conversation
                        .app
                        .set_permission_mode(Some(PermissionMode::Edit));
                    zeroth::i18n::tui::mode_edit_switch().to_string()
                }
            };
            self.toast(toast, ToastKind::Info);
        }
        self.conversation.permissions.resolve(&request.id, decision);
        // Parallel agents ask before any of them is answered, so "don't ask
        // again" must reach the requests queued behind this one.
        self.conversation
            .permissions
            .approve_covered(&mut self.conversation.app);
        self.frame.schedule_frame();
    }

    /// Shift+Tab (from the composer or on an open bash prompt). `App` has
    /// already advanced the mode; this mirrors it onto the gate's rules — the
    /// approve seam reads those, so the next write or edit obeys the new
    /// posture — sweeps the queued requests the looser mode now covers, and
    /// saves this project's entry. See `docs/state/permissions.md`.
    pub(crate) fn set_permission_mode(&mut self, mode: PermissionMode) {
        self.conversation.permissions.set_mode(mode);
        self.conversation
            .permissions
            .approve_covered(&mut self.conversation.app);
        let toast = match mode {
            PermissionMode::Edit => zeroth::i18n::tui::mode_edit_keep(),
            PermissionMode::Auto => zeroth::i18n::tui::mode_auto(),
            PermissionMode::Master => zeroth::i18n::tui::mode_master(),
            PermissionMode::Manual => zeroth::i18n::tui::mode_manual(),
        };
        self.toast(toast, ToastKind::Info);
        self.frame.schedule_frame();
    }
}
