//! The conversation state machine of Zeroth.
//!
//! `App` and the per-area modules that update it: history and turns, the
//! composer and its queue, the pickers and pages, permissions and hooks
//! state, the agent roster, the settings and tips the boundary persists.
//!
//! Pure: no terminal, no socket, no clock read. A frontend (the TUI today,
//! a desktop shell later) owns the terminal and calls in; this crate never
//! calls out to one.
//!
//! ## Pending boundary cleanup (for ongoing crate extraction)
//!
//! `zeroth-app` no longer hosts host-level state, and it speaks a
//! frontend-neutral key vocabulary (`zeroth_model::input`) — no renderer, no
//! terminal crate. `herdr` and `update` live in `zeroth-host`; `settings` and
//! `tips` in `zeroth-model`. What remains is the kernel vocabulary it edits
//! (permission, ask, stream); a desktop or embedded frontend can now drive the
//! same state machine directly (see `docs/architecture/workspace-crates.md`
//! and [`multi-client.md`](multi-client.md)).

pub mod app;
pub use zeroth_model::settings;
pub use zeroth_model::tips;
