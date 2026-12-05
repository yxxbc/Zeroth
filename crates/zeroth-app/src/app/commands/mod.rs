//! The slash-command palette: the [`COMMANDS`] registry, the `/token` filter
//! behind it, and the [`App`] side of opening, scrolling, and running the
//! highlighted command.
//!
//! Split by responsibility: [`registry`] is pure data and filtering (no `App`
//! behaviour), [`run`] is the `impl App` that opens the menu and dispatches an
//! effect. Adding a command is one registry entry plus one effect arm.

mod registry;
mod run;

pub use registry::*;
