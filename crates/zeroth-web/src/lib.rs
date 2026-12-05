//! Web search and page-reading primitives for Zeroth.
//!
//! The pure model behind the `web_search` and `web_fetch` tools
//! (`docs/tools/web-search.md`): config parse, cooldown ladder, source
//! readers, result tidier, address gate and charset decode. No I/O.

pub mod http;
pub mod web;
