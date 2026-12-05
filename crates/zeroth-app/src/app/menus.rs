//! The composer-replacing menus and read-only pages, grouped so `App` holds
//! one field instead of ten. Their state and transitions stay in the feature
//! modules; this is the shared slot the input and renderers reach.

use super::*;

/// Every composer-replacing menu/page, `None` when closed.
#[derive(Debug, Default)]
pub struct Menus {
    pub settings_picker: Option<SettingsPicker>,
    pub hooks_menu: Option<HooksMenu>,
    pub skills_menu: Option<SkillsMenu>,
    pub config_review: Option<ConfigReview>,
    pub spinner_picker: Option<SpinnerPicker>,
    pub theme_picker: Option<ThemePicker>,
    pub donate_picker: Option<DonatePicker>,
    pub export_picker: Option<ExportPicker>,
    pub context_usage: Option<ContextUsagePage>,
}
