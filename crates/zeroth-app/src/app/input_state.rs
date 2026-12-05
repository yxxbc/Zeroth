//! The composer's text area, grouped as one slot. Cursor/wrap behaviour is
//! `zeroth-text::textarea`; this is the state the app owns.

use super::*;

/// The editable input line.
#[derive(Debug, Default)]
pub struct InputState {
    pub input: TextArea,
}
