//! Host-side boundaries: the work a session does **outside** the conversation
//! state machine but inside the process — the once-a-day update check and the herdr pane report today,
//! clipboard/terminal/process seams as they move here.
//!
//! `zeroth-app` is the pure conversation state machine; this crate is allowed
//! to touch the network, the clock and the environment. Keeping the split
//! explicit lets a desktop shell embed `zeroth-app` without inheriting the
//! updater, and lets `zeroth-app` stay free of the provider gateway
//! (`docs/architecture/workspace-crates.md`).

pub mod herdr;
pub mod update;
