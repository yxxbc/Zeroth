//! Choosing the moment a running command's cell gets its next update
//! (`docs/tools/interactive-shell.md`, *Streaming the running cell*).
//!
//! A redrawing program does not write a frame atomically. npm's spinner, for
//! one, sends a cursor move, an erase and a glyph as three separate writes,
//! and a reader sampling between them would show the blank the erase just
//! left: the cell empties, the `⎿ Running…` fallback appears, and the box
//! jumps a row. Sampling at that instant also tends to repeat, because the
//! read that woke the sampler is itself the first piece of a frame.
//!
//! An update therefore lands on a **frame boundary**: it falls due once per
//! interval, then waits for the output to be quiet for [`FRAME_SETTLE`] —
//! the pieces of one frame are microseconds apart, whole frames tens of
//! milliseconds — unless output never pauses, in which case [`MAX_HOLD`]
//! puts a ceiling on the wait.

use std::time::{Duration, Instant};

/// How long the output must be quiet before an update may be taken. Longer
/// than the gap inside one frame, shorter than the gap between frames of
/// anything that animates (npm draws every 80 ms, a 30 fps display every 33).
pub const FRAME_SETTLE: Duration = Duration::from_millis(10);

/// The longest a due update waits for quiet: a stream that never pauses
/// still reaches the cell, at worst an interval plus this apart.
pub const MAX_HOLD: Duration = Duration::from_millis(100);

/// The update pacer. See the module docs.
#[derive(Debug, Clone)]
pub struct Pace {
    /// The least time between two updates.
    interval: Duration,
    /// When the last update was taken.
    last: Option<Instant>,
    /// When the update now waiting first became due.
    waiting_since: Option<Instant>,
}

impl Pace {
    /// Updates no more often than `interval`.
    #[must_use]
    pub const fn new(interval: Duration) -> Self {
        Self {
            interval,
            last: None,
            waiting_since: None,
        }
    }

    /// Is an update due at `now`? `output` is when the session last wrote
    /// (`None` if never). An update falls due an interval after the previous
    /// one, then waits for quiet or [`MAX_HOLD`]. A `true` starts the next
    /// interval.
    pub fn due(&mut self, now: Instant, output: Option<Instant>) -> bool {
        if let Some(last) = self.last
            && now.saturating_duration_since(last) < self.interval
        {
            return false;
        }
        let since = *self.waiting_since.get_or_insert(now);
        let quiet = output.is_none_or(|at| now.saturating_duration_since(at) >= FRAME_SETTLE);
        if !quiet && now.saturating_duration_since(since) < MAX_HOLD {
            return false;
        }
        self.last = Some(now);
        self.waiting_since = None;
        true
    }

    /// How long a waiting loop should sleep, at `now` with the output last
    /// written at `output`, so the sample lands in a pause instead of the
    /// loop's next poll — `None` when nothing is waiting.
    #[must_use]
    pub fn hold_left(&self, now: Instant, output: Option<Instant>) -> Option<Duration> {
        let since = self.waiting_since?;
        let quiet_for = output.map_or(FRAME_SETTLE, |at| now.saturating_duration_since(at));
        let until_quiet = FRAME_SETTLE.saturating_sub(quiet_for);
        let until_cap = MAX_HOLD.saturating_sub(now.saturating_duration_since(since));
        Some(until_quiet.min(until_cap))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INTERVAL: Duration = Duration::from_millis(50);

    fn at(t0: Instant, ms: u64) -> Instant {
        t0 + Duration::from_millis(ms)
    }

    #[test]
    fn the_first_update_goes_at_once_then_the_interval_holds() {
        let t0 = Instant::now();
        let mut pace = Pace::new(INTERVAL);
        assert!(pace.due(t0, None));
        assert!(!pace.due(at(t0, 49), None));
        assert!(pace.due(at(t0, 50), None));
    }

    #[test]
    fn a_frame_half_written_is_not_sampled() {
        // The erase has landed; the glyph has not. Sampling here is the
        // flicker this module exists to prevent.
        let t0 = Instant::now();
        let mut pace = Pace::new(INTERVAL);
        assert!(!pace.due(t0, Some(t0)));
        assert_eq!(pace.hold_left(t0, Some(t0)), Some(FRAME_SETTLE));

        let piece = at(t0, 1);
        assert!(!pace.due(piece, Some(piece)), "the gap restarts");
        assert_eq!(
            pace.hold_left(at(t0, 5), Some(piece)),
            Some(FRAME_SETTLE - Duration::from_millis(4))
        );
        assert!(pace.due(at(t0, 11), Some(piece)));
        assert_eq!(pace.hold_left(at(t0, 11), Some(piece)), None);
    }

    #[test]
    fn a_stream_with_no_pause_is_taken_at_the_cap() {
        let t0 = Instant::now();
        let mut pace = Pace::new(INTERVAL);
        let mut now = t0;
        while now < t0 + MAX_HOLD {
            assert!(!pace.due(now, Some(now)), "held at {:?}", now - t0);
            now += Duration::from_millis(5);
        }
        assert!(pace.due(now, Some(now)));
        assert_eq!(pace.hold_left(now, Some(now)), None);
    }

    #[test]
    fn the_wait_is_capped_not_the_settle() {
        let t0 = Instant::now();
        let mut pace = Pace::new(INTERVAL);
        assert!(!pace.due(t0, Some(t0)));
        let late = at(t0, MAX_HOLD.as_millis() as u64 - 3);
        assert_eq!(
            pace.hold_left(late, Some(late)),
            Some(Duration::from_millis(3))
        );
    }

    #[test]
    fn output_that_stopped_long_ago_does_not_delay_anything() {
        let t0 = Instant::now();
        let mut pace = Pace::new(INTERVAL);
        assert!(pace.due(t0, Some(t0 - FRAME_SETTLE)));
        assert!(pace.due(at(t0, 50), Some(t0)), "quiet since before");
    }
}
