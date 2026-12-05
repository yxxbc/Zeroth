//! The inline `/login` onboarding: the pure state machine (keys, server
//! test) and the [`App`] orchestration over it. Split by
//! responsibility: [`model`] has no `App` behaviour, [`app`] only applies
//! transitions.

mod app;
mod model;

pub use model::*;
