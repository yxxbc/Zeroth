//! Pure rendering for the Zeroth frontends.
//!
//! Every line builder that turns `App` plus a size into rows: the conversation
//! walk and its tail, the assistant renderer with markdown and syntax colour,
//! the tool cells and groups, the pickers, the overlays, the footer and the
//! status line. No terminal, no clock, no I/O — the frontend paints what these
//! return, in `term` and its viewport.

pub mod ui;
