//! Side panels and automation: the diff review, the background manager view
//! and the `/loop`/`/goal` state. Behaviour stays in the feature modules.

use super::*;

/// Panels and automation slots.
#[derive(Debug, Default)]
pub struct PanelsState {
    pub diff_review: Option<DiffReview>,
    pub background_view: Option<BackgroundView>,
    pub active_loop: Option<LoopState>,
    pub active_goal: Option<GoalState>,
    /// The strip's view of the two above plus the wakeup countdown
    /// (`ScheduleStatus`). Refreshed once a frame by
    /// [`super::App::refresh_schedule_view`]; never a second copy of the state.
    pub schedule: Option<ScheduleStatus>,
}
