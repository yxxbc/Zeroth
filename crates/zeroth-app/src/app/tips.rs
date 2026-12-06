//! The walk of tips under the spinner (`docs/ui/tips.md`): which catalog entry
//! a running turn shows, when the row is allowed to appear at all, and what
//! holds it — and the walk's position — steady.
//!
//! The catalog and the slot arithmetic are the pure [`crate::tips`]; the row
//! is drawn by `ui::tips`. This module keeps the state that sits between them:
//! the **cursor** seeded once by the boundary from `tips.json` and persisted
//! back as it moves, and the per-frame draw
//! [`App::set_status_times`] performs.

use super::*;
use crate::tips::{tip, tip_slot};
pub use zeroth_model::status::ShownTip;

impl App {
    /// Start the walk at catalog index `next`, the entry `tips.json` recorded
    /// for the next tip to be shown. The boundary calls this once (same shape
    /// as [`set_session_info`](App::set_session_info)). Without it no turn
    /// ever draws a tip — the unit-test default, which is why tests that hold
    /// a turn past the delay still see the plain strip.
    pub fn seed_tips(&mut self, next: usize) {
        self.tip_cursor = Some(next);
    }

    /// Where the walk stands: the index of the tip after the last one drawn.
    /// The boundary reads it to persist progress, and gets `None` until
    /// [`seed_tips`](App::seed_tips) has run.
    #[must_use]
    pub const fn tip_cursor(&self) -> Option<usize> {
        self.tip_cursor
    }

    /// The tip currently attached to the status line, if one is. This is the
    /// entry the turn drew last, provided nothing is hiding the row: `None`
    /// while idle, before the delay has passed, and whenever one of the rules
    /// in `tip_slot_open` fails. The check is repeated here (not only at the
    /// draw) so that a hide that happens between frames — Show tips switched
    /// off, a task list appearing — takes the row away immediately.
    #[must_use]
    pub fn tip(&self) -> Option<&'static str> {
        let shown = self.turn.status.as_ref()?.tip?;
        if self.tip_slot_open() {
            Some(tip(shown.index))
        } else {
            None
        }
    }

    /// Can a tip appear beside the status line at all, ignoring the clock?
    /// Requirements, in order: the walk was seeded, **Show tips** is enabled,
    /// the status line belongs to the main session (a `!` shell turn has none,
    /// and an agent session view carries the subagent's line), no task
    /// checklist owns the slot (`docs/tools/task-tools.md`), the connection is
    /// not lost (`No connection to …` would compete,
    /// `docs/providers/offline.md`), and the strip is actually visible —
    /// neither an inline modal (it replaces the live region) nor an overlay
    /// covers it. A tip drawn under either would be spent unseen.
    fn tip_slot_open(&self) -> bool {
        if self.tip_cursor.is_none() || !self.settings.tips {
            return false;
        }
        let status_ok = self
            .turn
            .status
            .as_ref()
            .is_some_and(|status| !status.shell && status.offline.is_none());
        status_ok
            && self.viewed_agent().is_none()
            && self.tasks.is_empty()
            && !self.modal_open()
            && !self.nav.view.is_overlay()
    }

    /// Draw the tip for the slot `elapsed` falls in. Called by
    /// [`set_status_times`](App::set_status_times) once per frame.
    ///
    /// The first frame of a fresh slot picks the cursor's entry and advances
    /// the cursor; frames in the same slot keep what is already shown. The
    /// cursor therefore advances only when a tip has really been seen — a turn
    /// that ends during the delay, or runs under the task checklist, leaves
    /// the tip it owed to the next one.
    pub(super) fn draw_tip(&mut self, elapsed: Duration) {
        let Some(slot) = tip_slot(elapsed) else {
            return;
        };
        if !self.tip_slot_open() {
            return;
        }
        let (Some(cursor), Some(status)) = (self.tip_cursor, self.turn.status.as_mut()) else {
            return;
        };
        if status.tip.is_some_and(|shown| shown.slot == slot) {
            return;
        }
        let total = crate::tips::TIPS.len();
        let index = cursor % total;
        status.tip = Some(ShownTip { index, slot });
        self.tip_cursor = Some((index + 1) % total);
    }
}
