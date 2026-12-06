//! The startup review where it meets the filesystem
//! (`docs/state/config-review.md`): it reads the hooks it is asked about —
//! the user's file and the project's — along with `trust.json`, renders the
//! pages, applies answers as they arrive, and handles the later `/hooks`
//! toggles. Each decision lands in the session's in-memory copy first, so a
//! session with no writable config home still honours what it was told; only
//! then is it written over `trust.json` **as the file stands at that
//! instant** (`trust::update_store`). Writing the startup copy instead would
//! wipe whatever another session recorded meanwhile, so the write re-reads
//! and refuses a file that will not parse.

use std::path::{Path, PathBuf};

use zeroth::app::{
    ItemChange, ReviewAnswer, ReviewItem, ReviewKey, ReviewKind, ReviewPage, ReviewSection,
    ToastKind,
};
use zeroth::hooks;
use zeroth::trust::{self, HookIdentity, HookTrust, TrustFile};

use super::Session;
use super::config;

/// A project config file as bootstrap found it: location, byte
/// fingerprint, and parse result.
#[derive(Debug, Clone)]
pub(crate) struct ProjectFile<T> {
    pub(crate) path: PathBuf,
    /// The approval key `/trust` used (`trust::fingerprint` of the bytes);
    /// carrying an old approval over compares against this.
    pub(crate) fingerprint: String,
    pub(crate) parsed: Result<T, String>,
}

impl<T: Clone> ProjectFile<T> {
    /// The triple `/trust`'s approvals are carried over against —
    /// `(path, fingerprint, parse)` — but only for a file that parsed.
    fn approval_basis(&self) -> Option<(String, String, T)> {
        let parsed = self.parsed.as_ref().ok()?.clone();
        Some((
            self.path.display().to_string(),
            self.fingerprint.clone(),
            parsed,
        ))
    }
}

/// The project's `.zeroth` layer, read once at startup
/// (`docs/state/project-config.md`).
#[derive(Debug, Clone)]
pub(crate) struct ProjectLayer {
    /// Project root; also the key `/trust`-era approvals were stored under.
    pub(crate) root: PathBuf,
    /// `{root}/.zeroth/hooks.json` if it exists.
    pub(crate) hooks: Option<ProjectFile<hooks::HooksFile>>,
}

/// Everything the review decides over: the trust store and the files it
/// concerns.
#[derive(Debug, Default)]
pub(crate) struct TrustState {
    /// The trust store as this session sees it: the startup read — empty
    /// when the file will not parse, failing closed — plus decisions made
    /// since.
    ledger: TrustFile,
    /// Location of the store; `None` without a config home, in which case
    /// decisions live only as long as the session.
    ledger_path: Option<PathBuf>,
    /// The user's hooks file and its parse. Absent when there is no file or
    /// it is broken (the broken case is toasted by `report_hooks_error`).
    user_file: Option<(PathBuf, hooks::HooksFile)>,
    /// The project layer; `None` if `ZEROTH_PROJECT_CONFIG` is off or the
    /// working directory turns out to be the home directory.
    pub(crate) project: Option<ProjectLayer>,
}

impl TrustState {
    /// Load `trust.json`, keeping the user's hooks file and the project
    /// layer alongside; first, carry over the project's `/trust`-era
    /// approvals. The optional second value is a toast-worthy error — a
    /// store that does not parse must be said out loud.
    pub(crate) fn load(
        user_hooks: Option<(PathBuf, hooks::HooksFile)>,
        project: Option<ProjectLayer>,
    ) -> (Self, Option<String>) {
        let ledger_path = config::trust_json_path();
        let (ledger, read_error) = config::load_trust_file(ledger_path.as_deref());
        let mut state = Self {
            ledger,
            ledger_path,
            user_file: user_hooks,
            project,
        };
        let carry_error = state.carry_over_legacy().err();
        (state, read_error.or(carry_error))
    }

    /// Move approvals `/trust` granted for this project onto the current
    /// bytes of its files (`TrustFile::migrate_legacy`), so upgrading does
    /// not re-ask. Written back only if something actually moved.
    fn carry_over_legacy(&mut self) -> Result<(), String> {
        let Some(project) = self.project.as_ref() else {
            return Ok(());
        };
        let root = project.root.display().to_string();
        let basis = project.hooks.as_ref().and_then(ProjectFile::approval_basis);
        let apply = |ledger: &mut TrustFile| {
            let hooks = basis
                .as_ref()
                .map(|(path, fingerprint, file)| (path.as_str(), fingerprint.as_str(), file));
            ledger.migrate_legacy(&root, hooks)
        };
        if !apply(&mut self.ledger) {
            return Ok(());
        }
        self.flush_to_disk(|ledger| {
            apply(ledger);
        })
    }

    /// All hooks files that parsed, as `(absolute path, parse, scope)` —
    /// user's first, then the project's, which is also the merge order.
    fn layers(&self) -> Vec<(String, &hooks::HooksFile, &'static str)> {
        let mut layers = Vec::new();
        if let Some((path, file)) = &self.user_file {
            layers.push((
                path.display().to_string(),
                file,
                zeroth::i18n::tui::trust_scope_user(),
            ));
        }
        let project_hooks = self
            .project
            .as_ref()
            .and_then(|project| project.hooks.as_ref());
        if let Some(file) = project_hooks
            && let Ok(parsed) = &file.parsed
        {
            layers.push((
                file.path.display().to_string(),
                parsed,
                zeroth::i18n::tui::trust_scope_project(),
            ));
        }
        layers
    }

    /// Every configured hook whether trusted or not: the user's file with
    /// the project's merged in behind it (`HooksFile::merged`). `/hooks`
    /// browses this, and the `/settings` row asks whether it is non-empty.
    pub(crate) fn configured_hooks(&self) -> hooks::HooksFile {
        let mut merged = hooks::HooksFile::default();
        for (_, file, _) in self.layers() {
            merged = merged.merged(file);
        }
        merged
    }

    /// The hooks the session actually runs: configured ones filtered by
    /// trust (`trust::trusted_only`), each layer checked against its own
    /// file's records.
    pub(crate) fn runner_hooks(&self) -> hooks::HooksFile {
        let mut merged = hooks::HooksFile::default();
        for (source, file, _) in self.layers() {
            let trusted = trust::trusted_only(file, &|identity| {
                self.ledger.is_hook_trusted(&source, identity)
            });
            merged = merged.merged(&trusted);
        }
        merged
    }

    /// Whether `identity` is trusted in the hooks file `source`.
    pub(crate) fn is_hook_trusted(&self, source: &str, identity: &HookIdentity) -> bool {
        self.ledger.is_hook_trusted(source, identity)
    }

    /// Build the hooks review page: newly seen and changed hooks, grouped
    /// under their file.
    pub(crate) fn hooks_page(&self, home: Option<&Path>) -> Option<ReviewPage> {
        let mut sections = Vec::new();
        for (source, file, scope) in self.layers() {
            let mut items = Vec::new();
            for review in self.ledger.review_hooks(&source, file) {
                // Trusted hooks are settled and never asked again. A NEW one is
                // exactly what this page exists for, so it is listed with no
                // change badge; a CHANGED one is listed with what it used to be.
                let change = match review.trust {
                    HookTrust::Trusted => continue,
                    HookTrust::New => None,
                    HookTrust::Changed { previous } => Some(ItemChange::Was(previous)),
                };
                items.push(ReviewItem {
                    title: review.identity.label(),
                    detail: vec![review.identity.command.clone()],
                    change,
                    checked: true,
                    key: ReviewKey::Hook {
                        source: source.clone(),
                        identity: review.identity,
                    },
                });
            }
            if items.is_empty() {
                continue;
            }
            sections.push(ReviewSection {
                scope: Some(scope.to_string()),
                path: zeroth::ui::display_cwd(Path::new(&source), home),
                items,
            });
        }
        if sections.is_empty() {
            None
        } else {
            Some(ReviewPage::new(ReviewKind::Hooks, sections))
        }
    }

    /// Persist a hooks decision for the file named `source`. An `Err` means
    /// the write failed; the decision still stands for this session.
    fn record_hooks(
        &mut self,
        source: &str,
        trusted: &[HookIdentity],
        distrusted: &[HookIdentity],
    ) -> Result<(), String> {
        let file = self
            .layers()
            .into_iter()
            .find(|(path, _, _)| path == source)
            .map(|(_, file, _)| file.clone());
        let Some(file) = file else {
            return Ok(());
        };
        self.commit(|ledger| ledger.record_hooks(source, &file, trusted, distrusted))
    }

    /// Apply `change` to the in-memory store, then write it through.
    fn commit(&mut self, change: impl Fn(&mut TrustFile)) -> Result<(), String> {
        change(&mut self.ledger);
        self.flush_to_disk(change)
    }

    /// Write `change` over `trust.json` as it stands **right now**: the file
    /// is read again, so records another session added since startup
    /// survive, and a file that will not parse is left untouched
    /// (`trust::update_store`). A typo should cost this session's choices
    /// their persistence, not every decision ever made. `Ok` when there is
    /// nowhere to write.
    fn flush_to_disk(&self, change: impl FnOnce(&mut TrustFile)) -> Result<(), String> {
        let Some(path) = self.ledger_path.as_ref() else {
            return Ok(());
        };
        let not_saved =
            |err: &dyn std::fmt::Display| zeroth::i18n::tui::trust_not_saved(&err.to_string());
        let existing = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(err) => return Err(not_saved(&err)),
        };
        let text = trust::update_store(&existing, change).map_err(|err| not_saved(&err))?;
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(path, text)
            .map_err(|err| zeroth::i18n::tui::trust_save_failed(&err.to_string()))
    }
}

/// Resolve the project layer at bootstrap: locate the root and read its
/// files. `None` when `ZEROTH_PROJECT_CONFIG` is disabled or the root is the
/// home directory, which is never treated as a project
/// (`trust::is_project_root`).
pub(crate) fn load_project_layer(cwd: &Path) -> Option<ProjectLayer> {
    if !config::project_config_enabled() {
        return None;
    }
    let root = zeroth::project_doc::find_project_root(cwd).unwrap_or_else(|| cwd.to_path_buf());
    let home = zeroth_model::paths::home_dir();
    if !trust::is_project_root(&root, home.as_deref()) {
        return None;
    }
    // When `ZEROTH_CONFIG_DIR` points inside the project, a project path can
    // equal the user layer's own file; that file is already loaded as the
    // user's and must not be read a second time.
    let user_file = config::user_hooks_path();
    let not_user_file = |path: PathBuf| (user_file.as_ref() != Some(&path)).then_some(path);
    let read = |path: PathBuf| -> Option<(PathBuf, String, Result<String, String>)> {
        match std::fs::read_to_string(&path) {
            Ok(text) => Some((path, trust::fingerprint(text.as_bytes()), Ok(text))),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => Some((path, String::new(), Err(err.to_string()))),
        }
    };
    let hooks = not_user_file(trust::project_hooks_file(&root))
        .and_then(read)
        .map(|(path, fingerprint, text)| ProjectFile {
            // The parse remembers where the file lives, so a verdict can
            // name it next to the user's file.
            parsed: text.and_then(|text| {
                hooks::HooksFile::parse(&text).map(|file| file.with_source(&path))
            }),
            fingerprint,
            path,
        });
    Some(ProjectLayer { root, hooks })
}

impl Session<'_> {
    /// Startup toasts for the files the review reads, least severe first so
    /// the single toast slot ends on the worst news: a project hooks file
    /// that failed to parse (red), then a malformed `trust.json` (also red —
    /// the guard file limits everything).
    pub(crate) fn report_trust_state(&mut self, trust_error: Option<String>) {
        let hooks_error = self
            .trust
            .project
            .as_ref()
            .and_then(|project| project.hooks.as_ref())
            .and_then(|file| match &file.parsed {
                Err(err) => Some(zeroth::i18n::tui::project_hooks_off(
                    &file.path.display().to_string(),
                    &err.to_string(),
                )),
                Ok(_) => None,
            });
        if let Some(message) = hooks_error {
            self.toast(message, ToastKind::Error);
        }
        if let Some(error) = trust_error {
            self.toast(error, ToastKind::Error);
        }
    }

    /// The hooks page for the startup review, when hooks are enabled and at
    /// least one waits for a decision.
    pub(crate) fn review_pages(&self, hooks: bool) -> Vec<ReviewPage> {
        let home = zeroth_model::paths::home_dir();
        let mut pages = Vec::new();
        if !hooks || !self.conversation.models.hooks_enabled() {
            return pages;
        }
        if let Some(page) = self.trust.hooks_page(home.as_deref()) {
            pages.push(page);
        }
        pages
    }

    /// Open the startup review over everything awaiting a decision, holding
    /// `SessionStart` until it closes (`docs/state/config-review.md`). The
    /// return says whether it opened; the caller holds a `[PROMPT]` likewise.
    pub(crate) fn open_startup_review(&mut self) -> bool {
        let pages = self.review_pages(true);
        self.conversation.app.open_config_review(pages);
        let opened = self.conversation.app.menus.config_review.is_some();
        if opened {
            self.conversation.models.hold_session_start();
        }
        opened
    }

    /// Open only the hooks page — the `/settings` **Hooks** row switched on
    /// while hooks still wait for trust.
    pub(crate) fn open_hooks_review(&mut self) {
        let pages = self.review_pages(true);
        self.conversation.app.open_requested_review(pages);
    }

    /// Apply one page's answer (`docs/state/config-review.md`) and, once the
    /// whole review has closed, release whatever it held.
    pub(crate) fn apply_review_answer(&mut self, answer: ReviewAnswer) {
        let outcome = match answer.kind {
            ReviewKind::Hooks => self.apply_hooks_answer(&answer),
        };
        if let Err(error) = outcome {
            self.toast(error, ToastKind::Error);
        }
        if self.conversation.app.menus.config_review.is_none() {
            self.finish_review();
        }
        self.frame.schedule_frame();
    }

    /// Hooks page: a confirmed answer records the selected hooks as trusted
    /// and they run from now on. Everything else stays untrusted and
    /// unrecorded, so the next launch asks about it again; a declined page
    /// treats everything that way.
    fn apply_hooks_answer(&mut self, answer: &ReviewAnswer) -> Result<(), String> {
        if !answer.confirmed {
            return Ok(());
        }
        let mut per_file: Vec<(String, Vec<HookIdentity>)> = Vec::new();
        for (key, checked) in &answer.choices {
            let (ReviewKey::Hook { source, identity }, true) = (key, checked) else {
                continue;
            };
            match per_file.iter_mut().find(|(file, _)| file == source) {
                Some((_, list)) => list.push(identity.clone()),
                None => per_file.push((source.clone(), vec![identity.clone()])),
            }
        }
        let mut outcome = Ok(());
        for (source, trusted) in &per_file {
            if let Err(error) = self.trust.record_hooks(source, trusted, &[]) {
                outcome = Err(error);
            }
        }
        self.conversation
            .models
            .set_hooks_file(self.trust.runner_hooks());
        outcome
    }

    /// The review closed: fire the held `SessionStart` with the hooks that
    /// were trusted, and submit a held `[PROMPT]` with those hooks active.
    fn finish_review(&mut self) {
        self.conversation.models.release_session_start();
        if let Some(prompt) = self.conversation.held_prompt.take() {
            self.submit_startup_prompt(prompt);
        }
    }

    /// `/hooks`: trust a hook or withdraw trust. The decision is recorded
    /// and the session's running hooks are rebound immediately.
    pub(crate) fn set_hook_trust(&mut self, source: &str, identity: HookIdentity, trusted: bool) {
        let mut trust = Vec::new();
        let mut distrust = Vec::new();
        if trusted {
            trust.push(identity);
        } else {
            distrust.push(identity);
        }
        let outcome = self.trust.record_hooks(source, &trust, &distrust);
        self.conversation
            .models
            .set_hooks_file(self.trust.runner_hooks());
        match outcome {
            Err(error) => self.toast(error, ToastKind::Error),
            Ok(()) if trusted => self.toast(zeroth::i18n::tui::hook_trusted(), ToastKind::Info),
            Ok(()) => self.toast(zeroth::i18n::tui::hook_untrusted(), ToastKind::Info),
        }
        self.frame.schedule_frame();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A one-hook file, parsed — what a project's `.zeroth/hooks.json`
    /// looks like on its first launch.
    fn stopped_hook() -> hooks::HooksFile {
        hooks::HooksFile::parse(
            r#"{"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "./a.sh"}]}]}}"#,
        )
        .expect("the fixture parses")
    }

    fn state_with(text: &str) -> (TrustState, String) {
        let path = PathBuf::from("/tmp/trust-test/.zeroth/hooks.json");
        let source = path.display().to_string();
        let file = hooks::HooksFile::parse(text).expect("the fixture parses");
        (
            TrustState {
                user_file: Some((path, file)),
                ..TrustState::default()
            },
            source,
        )
    }

    #[test]
    fn a_new_hook_is_what_the_review_asks_about() {
        // The whole point of the startup review: a hook nobody has decided on
        // yet must appear, with no "changed" badge. Dropping it from the page
        // makes the review silently never open, which is how this regressed
        // once already.
        let (state, _source) = state_with(
            r#"{"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "./a.sh"}]}]}}"#,
        );
        let page = state.hooks_page(None).expect("a new hook opens the review");
        assert_eq!(page.sections.len(), 1, "one file, one section");
        let items = &page.sections[0].items;
        assert_eq!(items.len(), 1, "the one configured hook");
        assert!(
            items[0].change.is_none(),
            "a new hook carries no change badge"
        );
        assert!(items[0].checked, "it starts selected");
    }

    #[test]
    fn a_trusted_hook_is_not_asked_again() {
        let (mut state, source) = state_with(
            r#"{"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "./a.sh"}]}]}}"#,
        );
        let (_, file) = state.user_file.clone().expect("the fixture file");
        let identities: Vec<HookIdentity> = state
            .ledger
            .review_hooks(&source, &file)
            .into_iter()
            .map(|review| review.identity)
            .collect();
        assert_eq!(identities.len(), 1, "the fixture holds one hook");
        state.ledger.record_hooks(&source, &file, &identities, &[]);

        assert!(
            state.hooks_page(None).is_none(),
            "a hook already trusted must not be asked about again"
        );
    }

    #[test]
    fn a_changed_hook_is_asked_again_with_what_it_was() {
        let (mut state, source) = state_with(
            r#"{"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "./a.sh"}]}]}}"#,
        );
        let old = stopped_hook();
        let identities: Vec<HookIdentity> = state
            .ledger
            .review_hooks(&source, &old)
            .into_iter()
            .map(|review| review.identity)
            .collect();
        state.ledger.record_hooks(&source, &old, &identities, &[]);

        // The file now runs something else, so its identity differs.
        let changed = hooks::HooksFile::parse(
            r#"{"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "./b.sh"}]}]}}"#,
        )
        .expect("the fixture parses");
        state.user_file = Some((PathBuf::from(&source), changed));

        let page = state
            .hooks_page(None)
            .expect("a changed hook opens the review");
        let items = &page.sections[0].items;
        assert_eq!(items.len(), 1, "the changed hook");
        assert!(
            matches!(items[0].change, Some(ItemChange::Was(_))),
            "a changed hook says what it used to be"
        );
    }
}
