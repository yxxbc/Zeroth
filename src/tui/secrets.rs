//! Where `/secrets` meets the disk (`docs/state/secrets.md`): saving, deleting,
//! reloading when the page opens, copying a placeholder, and the sync that keeps
//! the page, the `<system-reminder>` and the shared store in step with each
//! other.
//!
//! The pure side settles *what* — a validated [`SecretDraft`] arrives on
//! [`Action::SaveSecret`], a name on the delete and on the copy. *How* lives
//! here, and every change is a single read-modify-write of `secrets.json`
//! (`llm::keystore::update_secrets_file`: one process-wide lock, owner-only
//! permissions, and a file that will not parse refused rather than
//! overwritten). Only a change the file accepted is pushed on to the shared
//! store, so the executor, the reminder and the page cannot drift from what is
//! on disk.
//!
//! [`Action::SaveSecret`]: zeroth::app::Action::SaveSecret

use zeroth::app::ToastKind;
use zeroth::clipboard;
use zeroth::llm::keystore::{load_secrets_file, update_secrets_file};
use zeroth::secrets::{SecretDraft, SecretStore, masked_notice, placeholder};

use super::{Session, config};

impl Session<'_> {
    /// Reports a `secrets.json` that failed to load at startup. The session
    /// then runs with no secrets at all, so a placeholder the user expects to
    /// work would reach its tool unexpanded; a red toast says so rather than
    /// letting that happen quietly.
    pub(crate) fn report_secrets_error(&mut self, error: Option<String>) {
        if let Some(error) = error {
            self.toast(zeroth::i18n::tui::secrets_off(&error), ToastKind::Error);
        }
    }

    /// Explains a bubble that no longer reads as typed because a stored value
    /// was masked out of it (`App::take_masked_secrets`). This runs before the
    /// send's own action, so if that action refuses (say a subagent declining
    /// the chat) its toast is the one left standing — the policy in
    /// docs/state/secrets.md, *What the user types*.
    pub(crate) fn toast_masked_secrets(&mut self) {
        let masked = self.conversation.app.take_masked_secrets();
        if let Some(notice) = masked_notice(&masked) {
            self.toast(notice, ToastKind::Info);
        }
    }

    /// Hands `App` what the page is allowed to know — names and context,
    /// never a value — and re-renders the reminder's listing sections, whose
    /// last one names the secrets (`Session::sync_listings`).
    pub(crate) fn sync_secrets(&mut self) {
        let metas = self.secrets.metas();
        self.conversation.app.set_secret_metas(metas);
        self.sync_listings();
    }

    /// `/secrets` has just opened (the pure open already happened): reload the
    /// file so a secret another session saved is listed and usable. If the file
    /// no longer parses, the store the session already holds stays — loudly.
    pub(crate) fn open_secrets_page(&mut self) {
        let Some(path) = config::secrets_json_path() else {
            self.sync_secrets();
            return;
        };
        match load_secrets_file(&path) {
            Ok(store) => self.secrets.replace(store),
            Err(error) => self.toast(error, ToastKind::Error),
        }
        self.sync_secrets();
    }

    /// Enter in the form. The draft goes to the file first, then to the shared
    /// store — which is what makes the next tool call expand it and the next
    /// turn's reminder name it — and only then does the form close onto the
    /// saved row. A refusal (an unparsable file, a name another session just
    /// took) leaves the draft open with the reason.
    pub(crate) fn save_secret(&mut self, draft: &SecretDraft) {
        let written = self.change_secrets(|store| store.apply(draft).map_err(|e| e.to_string()));
        match written {
            Ok(name) => {
                self.conversation.app.secret_saved(&name);
                let notice = zeroth::i18n::tui::secret_saved(&placeholder(&name));
                self.toast(notice, ToastKind::Info);
            }
            Err(error) => self.conversation.app.secret_save_failed(&error),
        }
    }

    /// A confirmed `d` on the list: gone from the file and from the store, so
    /// from the next call on the placeholder naming it is ordinary text.
    pub(crate) fn delete_secret(&mut self, name: &str) {
        match self.change_secrets(|store| Ok(store.remove(name))) {
            Ok(_) => {
                let notice = zeroth::i18n::tui::secret_deleted(&placeholder(name));
                self.toast(notice, ToastKind::Info);
            }
            Err(error) => self.toast(error, ToastKind::Error),
        }
    }

    /// `c` on the list: the placeholder — never the value — goes to the
    /// clipboard down `/copy`'s path (`docs/ui/copy.md`), ready to paste into a
    /// message. The page stays where it is.
    pub(crate) fn copy_secret_placeholder(&mut self, name: &str) {
        let text = placeholder(name);
        match clipboard::copy_to_clipboard(&text) {
            Ok(lease) => {
                self.clipboard_lease = lease;
                self.toast(zeroth::i18n::tui::copied_text(&text), ToastKind::Info);
            }
            Err(reason) => self.toast(zeroth::i18n::tui::copy_failed(&reason), ToastKind::Error),
        }
    }

    /// Runs one change against the secrets and propagates it: through the file
    /// when there is a config home (a read-modify-write, so two sessions cannot
    /// drop each other's secrets), in memory only when there is none. Either
    /// way the result goes on to the shared store, the page and the reminder —
    /// and nothing reaches the store unless the file took it.
    fn change_secrets<R>(
        &mut self,
        change: impl FnOnce(&mut SecretStore) -> Result<R, String>,
    ) -> Result<R, String> {
        let (store, result) = match config::secrets_json_path() {
            Some(path) => update_secrets_file(&path, change)?,
            None => {
                let mut store = self.secrets.snapshot();
                let result = change(&mut store)?;
                (store, result)
            }
        };
        self.secrets.replace(store);
        self.sync_secrets();
        Ok(result)
    }
}
