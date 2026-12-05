//! The host/client wire.
//!
//! A Unix `SOCK_STREAM` carries length-prefixed frames between a host that
//! owns conversations and a client that owns a terminal. The design and the
//! migration order are in `docs/architecture/multi-client.md`; this crate is
//! the first slice: the frame codec and the protocol version, with no socket
//! or host policy in it.
//!
//! ```text
//! [u32 BE body_len]
//! body = [u8 kind][u16 flags][u64 session][u64 request][payload...]
//! ```
//!
//! `body_len` excludes the prefix and is checked against [`MAX_FRAME_BYTES`]
//! *before* the body is allocated. A length-prefixed frame is used instead of
//! newline-delimited JSON because terminal output and tool results contain
//! newlines, and because a client must never have to guess where a frame ends.

mod frame;

pub use frame::{
    Frame, FrameError, FrameKind, HEADER_LEN, MAX_FRAME_BYTES, PROTOCOL_VERSION, read_frame,
    write_frame,
};
