//! The pager/view state: scroll offsets, tail-follow flags and the Ctrl+D
//! page selection. Kept together so `App` holds one slot; rendering stays in
//! `zeroth-ui`.

use super::*;

/// One pager's position and the debug page's selection.
#[derive(Debug, Default)]
pub struct PagerState {
    pub tool_scroll: usize,
    pub tool_follow: bool,
    pub debug_scroll: usize,
    pub debug_follow: bool,
    pub debug_page: DebugPage,
    pub classifier_scroll: usize,
    pub classifier_follow: bool,
}
