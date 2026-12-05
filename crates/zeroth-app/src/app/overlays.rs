//! The non-menu overlays grouped into one slot: the resume and model pickers,
//! the inline `/login` onboarding, and the agent session view. Their state and
//! transitions stay in the feature modules.

use super::*;

/// Overlays that are not composer-replacing menus, `None` when closed.
#[derive(Debug, Default)]
pub struct Overlays {
    pub resume_picker: Option<ResumePicker>,
    pub model_picker: Option<ModelPicker>,
    pub key_onboarding: Option<KeyOnboarding>,
    pub agent_view: Option<String>,
    /// The composer-attached pickers: Ctrl+R history search, `@` files, `$`
    /// skills. They share the composer and are mutually exclusive with it.
    pub history_search: Option<HistorySearch>,
    pub file_search: Option<FileSearch>,
    pub skill_picker: Option<SkillPicker>,
}
