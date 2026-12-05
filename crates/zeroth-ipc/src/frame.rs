//! The length-prefixed host/client frame.

use std::fmt;
use std::io::{self, Read, Write};

/// The wire version carried by `Hello`/`Welcome`.
pub const PROTOCOL_VERSION: u16 = 1;

/// The largest body a frame may carry, prefix excluded. Checked before the
/// body is allocated, so a corrupt or hostile length cannot reserve memory.
pub const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;

/// `kind` (1) + `flags` (2) + `session` (8) + `request` (8).
pub const HEADER_LEN: usize = 19;

/// What a frame is for. The first byte of every body.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameKind {
    /// Client → host: protocol version and client name.
    Hello = 1,
    /// Host → client: accepted version and the host's capabilities.
    Welcome = 2,
    /// Client → host: attach to `session` (0 = the current one).
    Attach = 3,
    /// Client → host: stop receiving `session`.
    Detach = 4,
    /// Client → host: raw terminal input bytes.
    Input = 5,
    /// Client → host: `[u16 cols][u16 rows]`.
    Resize = 6,
    /// Host → client: rendered bytes for `session`.
    Output = 7,
    /// Host → client: the session list (a small JSON payload).
    SessionList = 8,
    /// Either direction: a rare structured command (a small JSON payload).
    Control = 9,
    /// Either direction: a human-readable error.
    Error = 10,
    /// Either direction: liveness.
    Ping = 11,
    /// Either direction: liveness answer.
    Pong = 12,
}

impl TryFrom<u8> for FrameKind {
    type Error = FrameError;

    fn try_from(value: u8) -> Result<Self, FrameError> {
        match value {
            1 => Ok(Self::Hello),
            2 => Ok(Self::Welcome),
            3 => Ok(Self::Attach),
            4 => Ok(Self::Detach),
            5 => Ok(Self::Input),
            6 => Ok(Self::Resize),
            7 => Ok(Self::Output),
            8 => Ok(Self::SessionList),
            9 => Ok(Self::Control),
            10 => Ok(Self::Error),
            11 => Ok(Self::Ping),
            12 => Ok(Self::Pong),
            other => Err(FrameError::UnknownKind(other)),
        }
    }
}

/// One frame. `session` is the conversation it belongs to (0 when it names
/// none); `request` is a request or sequence id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub kind: FrameKind,
    pub flags: u16,
    pub session: u64,
    pub request: u64,
    pub payload: Vec<u8>,
}

impl Frame {
    /// A frame with an empty payload.
    #[must_use]
    pub fn new(kind: FrameKind, session: u64, request: u64) -> Self {
        Self {
            kind,
            flags: 0,
            session,
            request,
            payload: Vec::new(),
        }
    }

    /// A frame carrying `payload`.
    #[must_use]
    pub fn with_payload(
        kind: FrameKind,
        session: u64,
        request: u64,
        payload: impl Into<Vec<u8>>,
    ) -> Self {
        Self {
            kind,
            flags: 0,
            session,
            request,
            payload: payload.into(),
        }
    }

    /// Client → host: raw terminal input.
    #[must_use]
    pub fn input(session: u64, bytes: impl Into<Vec<u8>>) -> Self {
        Self::with_payload(FrameKind::Input, session, 0, bytes)
    }

    /// Client → host: terminal size, four bytes big-endian.
    #[must_use]
    pub fn resize(session: u64, cols: u16, rows: u16) -> Self {
        let mut payload = Vec::with_capacity(4);
        payload.extend_from_slice(&cols.to_be_bytes());
        payload.extend_from_slice(&rows.to_be_bytes());
        Self::with_payload(FrameKind::Resize, session, 0, payload)
    }

    /// Host → client: rendered bytes for `session`, with `request` as the
    /// output sequence.
    #[must_use]
    pub fn output(session: u64, sequence: u64, bytes: impl Into<Vec<u8>>) -> Self {
        Self::with_payload(FrameKind::Output, session, sequence, bytes)
    }

    /// The body, header included.
    #[must_use]
    pub fn body(&self) -> Vec<u8> {
        let mut body = Vec::with_capacity(HEADER_LEN + self.payload.len());
        body.push(self.kind as u8);
        body.extend_from_slice(&self.flags.to_be_bytes());
        body.extend_from_slice(&self.session.to_be_bytes());
        body.extend_from_slice(&self.request.to_be_bytes());
        body.extend_from_slice(&self.payload);
        body
    }

    /// Decode a body (without the four-byte prefix).
    ///
    /// # Errors
    /// A short header, an unknown kind, or a body above the cap.
    pub fn decode(body: &[u8]) -> Result<Self, FrameError> {
        if body.len() > MAX_FRAME_BYTES {
            return Err(FrameError::TooLarge(body.len()));
        }
        if body.len() < HEADER_LEN {
            return Err(FrameError::ShortHeader(body.len()));
        }
        let kind = FrameKind::try_from(body[0])?;
        let flags = u16::from_be_bytes([body[1], body[2]]);
        let session = u64::from_be_bytes(body[3..11].try_into().expect("eight bytes"));
        let request = u64::from_be_bytes(body[11..19].try_into().expect("eight bytes"));
        Ok(Self {
            kind,
            flags,
            session,
            request,
            payload: body[HEADER_LEN..].to_vec(),
        })
    }

    /// The complete wire form: prefix and body.
    ///
    /// # Errors
    /// The body is larger than [`MAX_FRAME_BYTES`] or cannot be described by
    /// a `u32` prefix.
    pub fn encode(&self) -> Result<Vec<u8>, FrameError> {
        let body = self.body();
        if body.len() > MAX_FRAME_BYTES {
            return Err(FrameError::TooLarge(body.len()));
        }
        let len = u32::try_from(body.len()).map_err(|_| FrameError::TooLarge(body.len()))?;
        let mut wire = Vec::with_capacity(4 + body.len());
        wire.extend_from_slice(&len.to_be_bytes());
        wire.extend_from_slice(&body);
        Ok(wire)
    }
}

/// Write one frame.
///
/// # Errors
/// The frame is too large, or the writer fails.
pub fn write_frame<W: Write>(writer: &mut W, frame: &Frame) -> Result<(), FrameError> {
    let wire = frame.encode()?;
    writer.write_all(&wire)?;
    Ok(())
}

/// Read one frame. `Ok(None)` is a clean EOF before any byte of the next
/// prefix.
///
/// # Errors
/// A truncated prefix/body, a length above the cap, or a malformed frame.
pub fn read_frame<R: Read>(reader: &mut R) -> Result<Option<Frame>, FrameError> {
    let mut prefix = [0u8; 4];
    match read_exact_or_eof(reader, &mut prefix) {
        Ok(true) => {}
        Ok(false) => return Ok(None),
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
            return Err(FrameError::Truncated);
        }
        Err(error) => return Err(error.into()),
    }
    let body_len = u32::from_be_bytes(prefix) as usize;
    if body_len > MAX_FRAME_BYTES {
        return Err(FrameError::TooLarge(body_len));
    }
    let mut body = vec![0u8; body_len];
    match read_exact_or_eof(reader, &mut body) {
        Ok(true) => {}
        Ok(false) => return Err(FrameError::Truncated),
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
            return Err(FrameError::Truncated);
        }
        Err(error) => return Err(error.into()),
    }
    Frame::decode(&body).map(Some)
}

/// Fill `buf`; `false` means EOF before the first byte, an error means EOF
/// after a partial fill. `Interrupted` is retried.
fn read_exact_or_eof<R: Read>(reader: &mut R, buf: &mut [u8]) -> io::Result<bool> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) if filled == 0 => return Ok(false),
            Ok(0) => return Err(io::Error::from(io::ErrorKind::UnexpectedEof)),
            Ok(n) => filled += n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(true)
}

/// A framing failure.
#[derive(Debug)]
pub enum FrameError {
    /// The underlying stream failed.
    Io(io::Error),
    /// The body length exceeds [`MAX_FRAME_BYTES`].
    TooLarge(usize),
    /// EOF arrived in the middle of a frame.
    Truncated,
    /// The body is shorter than [`HEADER_LEN`].
    ShortHeader(usize),
    /// The first body byte is not a known [`FrameKind`].
    UnknownKind(u8),
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "frame I/O failed: {error}"),
            Self::TooLarge(len) => write!(
                f,
                "frame body is {len} bytes, above the {MAX_FRAME_BYTES}-byte cap"
            ),
            Self::Truncated => f.write_str("frame ended in the middle of a body"),
            Self::ShortHeader(len) => {
                write!(f, "frame body is {len} bytes, shorter than {HEADER_LEN}")
            }
            Self::UnknownKind(kind) => write!(f, "unknown frame kind {kind}"),
        }
    }
}

impl std::error::Error for FrameError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for FrameError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reader that hands out at most one byte per call, so the codec must
    /// handle a prefix and a body split at every boundary.
    struct Trickle<'a> {
        bytes: &'a [u8],
    }

    impl Read for Trickle<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.bytes.is_empty() || buf.is_empty() {
                return Ok(0);
            }
            buf[0] = self.bytes[0];
            self.bytes = &self.bytes[1..];
            Ok(1)
        }
    }

    fn frame() -> Frame {
        Frame::with_payload(FrameKind::Output, 7, 42, b"hello\nworld".to_vec())
    }

    #[test]
    fn a_frame_round_trips() {
        let wire = frame().encode().expect("encode");
        let mut reader = wire.as_slice();
        let decoded = read_frame(&mut reader).expect("read").expect("one frame");
        assert_eq!(decoded, frame());
        assert!(read_frame(&mut reader).expect("clean eof").is_none());
    }

    #[test]
    fn two_frames_in_one_buffer_are_read_in_order() {
        let mut wire = frame().encode().expect("first");
        wire.extend(Frame::output(8, 43, b"second").encode().expect("second"));
        let mut reader = wire.as_slice();
        assert_eq!(read_frame(&mut reader).expect("first"), Some(frame()));
        assert_eq!(
            read_frame(&mut reader).expect("second"),
            Some(Frame::output(8, 43, b"second"))
        );
        assert!(read_frame(&mut reader).expect("eof").is_none());
    }

    #[test]
    fn a_frame_trickled_one_byte_at_a_time_is_still_read() {
        let wire = frame().encode().expect("encode");
        let mut reader = Trickle { bytes: &wire };
        assert_eq!(read_frame(&mut reader).expect("read"), Some(frame()));
    }

    #[test]
    fn a_clean_eof_is_none_but_a_truncated_body_is_an_error() {
        let mut empty: &[u8] = &[];
        assert!(read_frame(&mut empty).expect("empty").is_none());

        let wire = frame().encode().expect("encode");
        let mut short = &wire[..wire.len() - 1];
        assert!(matches!(read_frame(&mut short), Err(FrameError::Truncated)));
    }

    #[test]
    fn an_oversized_prefix_is_rejected_before_allocating_the_body() {
        let mut wire = Vec::new();
        wire.extend_from_slice(&u32::try_from(MAX_FRAME_BYTES + 1).unwrap().to_be_bytes());
        // No body follows: a length check that waited for it would block.
        let mut reader = wire.as_slice();
        assert!(matches!(
            read_frame(&mut reader),
            Err(FrameError::TooLarge(len)) if len == MAX_FRAME_BYTES + 1
        ));
    }

    #[test]
    fn a_body_shorter_than_the_header_is_rejected() {
        let wire = (3u32).to_be_bytes();
        let mut full = Vec::new();
        full.extend_from_slice(&wire);
        full.extend_from_slice(&[1, 2, 3]);
        let mut reader = full.as_slice();
        assert!(matches!(
            read_frame(&mut reader),
            Err(FrameError::ShortHeader(3))
        ));
    }

    #[test]
    fn an_unknown_kind_is_rejected() {
        let mut body = Frame::new(FrameKind::Ping, 0, 0).body();
        body[0] = 200;
        assert!(matches!(
            Frame::decode(&body),
            Err(FrameError::UnknownKind(200))
        ));
    }

    #[test]
    fn typed_helpers_encode_their_payloads() {
        assert_eq!(Frame::input(3, b"x").payload, b"x");
        assert_eq!(Frame::resize(3, 120, 40).payload, [0, 120, 0, 40]);
        let output = Frame::output(3, 9, b"frame");
        assert_eq!(output.kind, FrameKind::Output);
        assert_eq!(output.request, 9);
    }

    #[test]
    fn a_frame_above_the_cap_does_not_encode() {
        let big = Frame::with_payload(
            FrameKind::Input,
            0,
            0,
            vec![0; MAX_FRAME_BYTES - HEADER_LEN + 1],
        );
        assert!(matches!(big.encode(), Err(FrameError::TooLarge(_))));
    }

    #[test]
    fn a_hello_carries_the_protocol_version() {
        let hello = Frame::with_payload(FrameKind::Hello, 0, 0, PROTOCOL_VERSION.to_be_bytes());
        let wire = hello.encode().expect("encode");
        let mut reader = wire.as_slice();
        let decoded = read_frame(&mut reader).expect("read").expect("hello");
        assert_eq!(decoded.payload, PROTOCOL_VERSION.to_be_bytes());
    }
}
