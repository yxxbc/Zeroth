//! `/theme` at the boundary: turning a picked theme into what the user sees
//! (`docs/ui/theme.md`).
//!
//! By the time Enter arrives here the pure side has already settled on the
//! new theme. What remains is the doing: writing `theme.json`, making the
//! palette ambient, repainting in it, and confirming with a toast — the same
//! shape `tui::mascot::Session::select_mascot` follows.

use std::io;

use zeroth::app::{Theme, ToastKind};
use zeroth::ui;

use super::{Session, config};

impl Session<'_> {
    /// Enter (or Space) in the `/theme` picker. Three steps, in this order,
    /// because each one depends on the previous:
    ///
    /// 1. the choice is persisted, so the next launch starts in it;
    /// 2. [`ui::activate_theme`] makes it the palette the renderers read;
    /// 3. the view is rebuilt, since scrollback rows keep the colours they
    ///    were committed with — only a purge rebuild (`repaint_active_view`)
    ///    recolours history, and it re-renders the banner, every cell and the
    ///    partial reply under the palette just made ambient. The transcript and
    ///    context caches key on the theme too, so they refill on next read.
    ///
    /// The toast goes up before the rebuild for that reason: the rebuilt frame
    /// then carries the confirmation instead of one paint later.
    pub(crate) fn select_theme(&mut self, theme: Theme) -> io::Result<()> {
        config::save_theme(config::theme_json_path().as_deref(), theme);
        ui::activate_theme(theme);
        let confirmation = zeroth::i18n::theme_set(theme.name());
        self.toast(confirmation, ToastKind::Info);
        self.repaint_active_view()
    }
}
