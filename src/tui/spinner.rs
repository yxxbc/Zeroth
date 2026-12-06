//! `/spinner` at the boundary: what happens when a style is chosen
//! (`docs/ui/spinner.md`).
//!
//! By the time Enter reaches here the pure side already holds the new style.
//! Two things remain, and both are the boundary's: writing `spinner.json` —
//! keyed by the working directory, so the choice is per project
//! (`docs/state/per-directory-state.md`) — and confirming it with a toast. The
//! shape is `tui::mascot::Session::select_mascot`'s.

use zeroth::app::{Spinner, ToastKind};

use super::{Session, config};

impl Session<'_> {
    /// Enter (or Space) in the `/spinner` picker.
    ///
    /// The choice is persisted in one read-modify-write through
    /// `config::save_look`: this directory's entry, and the last one made
    /// anywhere.
    ///
    /// There is deliberately **no purge rebuild** here, unlike a `/mascot`
    /// switch. The status line lives only in the live region — its per-frame
    /// spinner and shimmer colours are never committed to scrollback
    /// (`docs/ui/status-indicator.md`) — so no committed row needs repainting.
    /// The very next frame already wears the new style, whether a turn is
    /// running or not, and `after_key` schedules that frame.
    pub(crate) fn select_spinner(&mut self, spinner: Spinner) {
        let path = config::spinner_json_path();
        let cwd = self.conversation.cwd.display().to_string();
        config::save_look(path.as_deref(), &cwd, spinner);
        let confirmation = zeroth::i18n::tui::spinner_set(spinner.name());
        self.toast(confirmation, ToastKind::Info);
    }
}
