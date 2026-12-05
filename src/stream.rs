//! The backend seam, as the frontends see it.
//!
//! The protocol itself (the events, the trait, the cancellation token and the
//! wedged test double) is `zeroth_kernel::stream`, so the kernel owns it and a
//! frontend only speaks it. What stays here is the offline demo backend, whose
//! scripted turns drive the smoke suite, and the seam's tests: both need the
//! whole binary, which the sealed kernel must not.

pub use zeroth_kernel::stream::*;

pub mod dummy;

pub use self::dummy::{
    AGENT_DELAY, CHUNK_DELAY, DummyAi, MARKDOWN_TOUR, STARTUP_DELAY, THINK_CHUNK_DELAY,
    TOKEN_MAX_CHARS, TOOL_DELAY, chunks, dummy_response, image_ack, tokens, turn_events,
};

#[cfg(test)]
mod tests;
