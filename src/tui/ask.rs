//! The edge half of the idle clock behind `AskUserQuestion`
//! (`docs/tools/ask.md`): the instants fed to the pure [`AskTimer`], and what
//! the resulting readings trigger.
//!
//! A question is a wait on a person, and that person may be gone. Any key or
//! paste restarts the wait (`Conversation::note_user_activity`); the draw
//! tick reads the clock before painting (`Session::tick_ask_clock`) and,
//! when the wait runs out, settles every outstanding question as
//! unanswered (`App::expire_asks`) and puts the decisions on the gate — the
//! blocked tool thread wakes, and the model learns the user is away and
//! should carry on. All of the clock's own rules, and their unit tests, are
//! in [`AskTimer`]; this file only supplies `Instant::now()` and books the
//! next frame.
//!
//! [`AskTimer`]: zeroth::ask::AskTimer

use std::time::{Duration, Instant};

use zeroth::ask::AskClock;

use super::Session;

/// How often the open modal's countdown advances: one second, matching the
/// `m:ss` display and the `/login` device page's cadence.
const COUNTDOWN_STEP: Duration = Duration::from_secs(1);

/// The longest frame booked while an overlay hides the countdown and only
/// expiry matters — an hour costs nothing to wake for, and the scheduler
/// never adds a decades-long delay to `now`.
const OVERLAY_WAKE_CAP: Duration = Duration::from_secs(60 * 60);

impl Session<'_> {
    /// The draw tick's half, run before the paint. Past the wait, every
    /// waiting question settles unanswered and posts its decision on the
    /// gate — the current frame paints the modal closed. Before that, the
    /// open modal gets its countdown and a frame stays booked: one second
    /// out while the countdown shows, or no later than expiry (capped) under
    /// an overlay — where the status chain stops re-arming, and an idle
    /// overlay is precisely where a question is left waiting.
    pub(crate) fn tick_ask_clock(&mut self) {
        let clock = self.conversation.ask_timer.tick(
            self.conversation.app.has_pending_asks(),
            self.conversation
                .app
                .ask()
                .map(|prompt| prompt.request.id.as_str()),
            self.conversation.app.settings().ask_timeout(),
            Instant::now(),
        );
        match clock {
            AskClock::Idle => self.conversation.app.set_ask_remaining(None),
            AskClock::Running(left) => {
                self.conversation.app.set_ask_remaining(Some(left));
                let delay = if self.conversation.app.nav.view.is_overlay() {
                    left.min(OVERLAY_WAKE_CAP)
                } else {
                    left.min(COUNTDOWN_STEP)
                };
                self.frame.schedule_frame_in(delay);
            }
            AskClock::Expired(after) => {
                let expired = self.conversation.app.expire_asks(after);
                for (id, decision) in expired {
                    self.conversation.ask.resolve(&id, decision);
                }
            }
        }
    }
}

impl super::conversation::Conversation {
    /// A key press or paste: the user is here, so a waiting question's wait
    /// starts over — no matter where the key lands, overlays included.
    pub(crate) fn note_user_activity(&mut self) {
        self.ask_timer.touch(Instant::now());
    }
}
