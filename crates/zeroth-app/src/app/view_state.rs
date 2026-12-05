//! The current page/overlay selection. Kept separate from the content state
//! it selects; rendering stays in `zeroth-ui`.

use super::*;

/// The app's current view.
#[derive(Debug, Default)]
pub struct ViewState {
    pub view: View,
}
