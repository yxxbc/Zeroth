//! Pure system-pressure state machine (`docs/architecture/pressure.md`).
//!
//! Holds no clock and no I/O: the TUI host boundary samples the OS and feeds
//! [`PressureSample`] + elapsed session duration into [`PressureMonitor::observe`].

use std::time::Duration;

/// Suppress alerts during the first 20 s of a session (e.g. heavy `/resume`).
pub const PRESSURE_WARMUP: Duration = Duration::from_secs(20);
/// Minimum cooldown between alerts at the same or lower level.
pub const PRESSURE_COOLDOWN: Duration = Duration::from_secs(300);

/// Discrete system memory pressure level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PressureLevel {
    Normal,
    Warning,
    Critical,
}

/// One OS-level pressure reading produced by the boundary sampler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PressureSample {
    pub level: PressureLevel,
    pub detail: String,
}

/// Actionable alert emitted when sustained pressure crosses the threshold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PressureAlert {
    pub level: PressureLevel,
    pub detail: String,
}

impl PressureAlert {
    /// Model-facing notice text posted to the shared background notice board.
    #[must_use]
    pub fn notice(&self) -> String {
        let severity = match self.level {
            PressureLevel::Normal => "normal",
            PressureLevel::Warning => "warning",
            PressureLevel::Critical => "critical",
        };
        format!(
            "[System memory pressure: {severity}] {}. Avoid spawning heavy parallel builds or large memory allocations unless necessary.",
            self.detail
        )
    }
}

/// Stateful hysteresis + cooldown filter over [`PressureSample`] readings.
#[derive(Debug, Default)]
pub struct PressureMonitor {
    consecutive_elevated: u8,
    last_alert_level: Option<PressureLevel>,
    last_alert_at: Option<Duration>,
}

impl PressureMonitor {
    /// Observe one sample at `elapsed` since session start.
    ///
    /// Returns `Some(PressureAlert)` when sustained pressure warrants notifying
    /// the model and evicting rebuildable caches.
    pub fn observe(
        &mut self,
        sample: Option<PressureSample>,
        elapsed: Duration,
    ) -> Option<PressureAlert> {
        let sample = sample?;
        if elapsed < PRESSURE_WARMUP {
            return None;
        }
        if sample.level == PressureLevel::Normal {
            self.consecutive_elevated = 0;
            self.last_alert_level = None;
            return None;
        }
        self.consecutive_elevated = self.consecutive_elevated.saturating_add(1);
        // Require two consecutive elevated samples to filter brief spikes.
        if self.consecutive_elevated < 2 {
            return None;
        }
        let escalated = self.last_alert_level.is_none_or(|prev| sample.level > prev);
        let cooled_down = self
            .last_alert_at
            .is_none_or(|last| elapsed.saturating_sub(last) >= PRESSURE_COOLDOWN);
        if !escalated && !cooled_down {
            return None;
        }
        self.last_alert_level = Some(sample.level);
        self.last_alert_at = Some(elapsed);
        Some(PressureAlert {
            level: sample.level,
            detail: sample.detail,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(level: PressureLevel) -> Option<PressureSample> {
        Some(PressureSample {
            level,
            detail: "test".to_string(),
        })
    }

    #[test]
    fn suppresses_warmup_and_single_spike() {
        let mut m = PressureMonitor::default();
        assert_eq!(
            m.observe(sample(PressureLevel::Warning), Duration::from_secs(10)),
            None
        );
        assert_eq!(
            m.observe(sample(PressureLevel::Warning), Duration::from_secs(25)),
            None
        );
        assert!(
            m.observe(sample(PressureLevel::Warning), Duration::from_secs(55))
                .is_some()
        );
    }

    #[test]
    fn cooldown_and_escalation_and_reset() {
        let mut m = PressureMonitor::default();
        let _ = m.observe(sample(PressureLevel::Warning), Duration::from_secs(25));
        assert!(
            m.observe(sample(PressureLevel::Warning), Duration::from_secs(55))
                .is_some()
        );
        // Same level inside cooldown is suppressed.
        assert_eq!(
            m.observe(sample(PressureLevel::Warning), Duration::from_secs(100)),
            None
        );
        // Escalation to Critical fires once even inside cooldown.
        let crit = m.observe(sample(PressureLevel::Critical), Duration::from_secs(120));
        assert_eq!(crit.map(|a| a.level), Some(PressureLevel::Critical));
        // Normal clears the latch.
        assert_eq!(
            m.observe(sample(PressureLevel::Normal), Duration::from_secs(150)),
            None
        );
    }
}
