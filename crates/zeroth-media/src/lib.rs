//! Inline pictures and clipboard I/O — the two boundaries that need a
//! terminal, a codec or the OS clipboard, split out of `zeroth-model` so the
//! vocabulary crate stays pure (`docs/architecture/workspace-crates.md`).
//!
//! - [`images`] — inline terminal pictures: the cell footprint a picture takes,
//!   the per-cell carrier that reserves its rows, the process-global render
//!   policy and placement interner, the model-facing downscale/attachment
//!   cache, and the paint boundary (`docs/ui/images.md`).
//! - [`clipboard`] — Ctrl+V image paste and `/copy`: arboard, the Linux
//!   streamed owner bytes and the macOS 16-bit float fallback, the OSC 52
//!   fallback, and the pure base64 framing (`docs/input/image-paste.md`,
//!   `docs/ui/copy.md`).
//!
//! `zeroth-model` keeps only the vocabulary (`AttachmentUrl`, the image-read
//! result types); this crate is the one that depends on `image`, `png`,
//! `ratatui-image`, `arboard` and `rustix`.

pub mod clipboard;
pub mod images;
