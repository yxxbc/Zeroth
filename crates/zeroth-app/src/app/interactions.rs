//! The session's blocking interactions: the tool-permission prompt, the
//! `AskUserQuestion` modal, their pending and abandoned queues, and the
//! permission posture. State and transitions stay in `permission`/`ask`.

use super::*;

/// Open prompts and their queues.
#[derive(Debug, Default)]
pub struct Interactions {
    pub permission: Option<PermissionPrompt>,
    pub ask: Option<AskPrompt>,
    pub pending_asks: std::collections::VecDeque<AskRequest>,
    pub abandoned_asks: Vec<String>,
    pub pending_permissions: std::collections::VecDeque<PermissionRequest>,
    pub abandoned_permissions: Vec<String>,
    pub permission_mode: Option<PermissionMode>,
}
