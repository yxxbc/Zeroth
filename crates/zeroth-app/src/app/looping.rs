//! `/loop` and `/goal` command parsing and pure state
//! (`crates/lm-engine/src/schedule/parse.rs` style).

/// Minimum wakeup / loop interval in seconds (clamped so tight loops cannot
/// spin uncontrollably).
pub const WAKEUP_MIN_SECS: u64 = 60;

/// Maximum automatic rounds for a single `/goal` run before pausing.
pub const MAX_GOAL_ROUNDS: usize = 20;

/// Maximum wakeups one `/loop` run may consume before it stops itself.
/// A 60s fixed loop reaches this in about 50 minutes; a dynamic loop can
/// still stop earlier by not re-arming.
pub const MAX_LOOP_ROUNDS: usize = 50;

/// Built-in prompt for a bare `/loop` (autonomous self-paced check-in).
pub const AUTONOMOUS_LOOP_PROMPT: &str = "Autonomous loop check-in: inspect any ongoing work, background tasks, workflows, or repository state, make progress if needed, and call schedule_wakeup when you want to check again (or stop=true when finished).";

/// Parsed `/loop` invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoopCommand {
    /// `/loop` with no arguments: autonomous self-paced loop.
    Autonomous,
    /// `/loop <interval> <prompt>` / `/loop every <interval> <prompt>` / `/loop <prompt> every <interval>`.
    Fixed { interval_secs: u64, prompt: String },
    /// `/loop <prompt>`: dynamic loop where the model calls `schedule_wakeup` each turn.
    Dynamic { prompt: String },
    /// `/loop off|stop|clear`.
    Off,
}

/// Active loop mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopMode {
    Autonomous,
    Fixed,
    Dynamic,
}

/// Active `/loop` state tracked by [`super::App`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopState {
    pub mode: LoopMode,
    pub prompt: String,
    pub interval_secs: Option<u64>,
    pub wakeup_called_this_turn: bool,
    /// Wakeups this run has already consumed; capped by [`MAX_LOOP_ROUNDS`].
    pub rounds: usize,
}

impl LoopState {
    /// Advance one wakeup; `false` when this run has reached
    /// [`MAX_LOOP_ROUNDS`] and should stop.
    #[must_use]
    pub fn tick(&mut self) -> bool {
        self.rounds = self.rounds.saturating_add(1);
        self.rounds < MAX_LOOP_ROUNDS
    }
}

/// Parsed `/goal` invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoalCommand {
    /// `/goal <objective>`.
    Start(String),
    /// `/goal off|stop|clear`.
    Off,
    /// `/goal` with no arguments.
    Help,
}

/// What the strip shows about automation (`docs/ui/schedule.md`): the active
/// `/loop` or `/goal`, and — when a timer is armed — how long until the next
/// wakeup.
///
/// Pure data. The boundary stamps `remaining` once a frame, exactly the way
/// [`super::App::set_status_times`] stamps the turn clock: the countdown ticks
/// without the UI owning a clock, and a test can put any instant in it.
///
/// This exists because the frontend used to show **nothing**: a session could
/// be armed for a wakeup in fifty minutes, or be cancelled, and the screen
/// looked the same (reported). Automation the user cannot see is automation
/// they cannot trust.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleStatus {
    /// The `/loop` mode, when a loop is running.
    pub loop_mode: Option<LoopMode>,
    /// Rounds this loop has already run (1-based inside the prompt, shown as
    /// "round {n} of the cap").
    pub loop_rounds: usize,
    /// The fixed interval, when the loop is `every N`.
    pub loop_interval_secs: Option<u64>,
    /// The `/goal` round, when a goal is running.
    pub goal_round: Option<usize>,
    /// Time until the armed wakeup; `None` when no timer is set (the turn is
    /// running, or a dynamic loop has not asked for the next one yet).
    pub remaining: Option<std::time::Duration>,
}

impl ScheduleStatus {
    /// Build the display state from the live panels, or `None` when neither
    /// automation is running.
    #[must_use]
    pub fn from_state(
        loop_state: Option<&LoopState>,
        goal: Option<&GoalState>,
        remaining: Option<std::time::Duration>,
    ) -> Option<Self> {
        let loop_mode = loop_state.map(|state| state.mode);
        // A bare wakeup — `schedule_wakeup` called outside `/loop` — is a real
        // timer too: it must be visible, or the one-shot would be as invisible
        // as the loop used to be.
        if loop_mode.is_none() && goal.is_none() && remaining.is_none() {
            return None;
        }
        Some(Self {
            loop_mode,
            loop_rounds: loop_state.map_or(0, |state| state.rounds),
            loop_interval_secs: loop_state.and_then(|state| state.interval_secs),
            goal_round: goal.map(|state| state.round),
            // A goal's next round is not a timer: a goal never carries a
            // countdown, so it can never show a frozen or invented one. A bare
            // wakeup keeps its own.
            remaining: if goal.is_some() { None } else { remaining },
        })
    }
}

/// Active `/goal` state tracked by [`super::App`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalState {
    pub objective: String,
    pub round: usize,
}

impl GoalState {
    /// The prompt sent for the initial or subsequent round of a `/goal`.
    #[must_use]
    pub fn round_prompt(&self) -> String {
        if self.round <= 1 {
            format!(
                "Goal: {}\n\nWork step by step toward this goal. The goal is user-owned: do not try to change or stop it with tools. When you believe it is achieved, summarize the evidence and stop; the user decides whether to end the goal.",
                self.objective
            )
        } else {
            format!(
                "Continue working toward the goal (round {}/{}): {}\n\nVerify what has been done and take the next step. The goal is user-owned: do not try to change or stop it with tools. When you believe it is achieved, summarize the evidence and stop; the user decides whether to end the goal.",
                self.round, MAX_GOAL_ROUNDS, self.objective
            )
        }
    }
}

/// Parse `/loop` arguments (`""`, `"off|stop|clear"`, `"<interval> <prompt>"`,
/// `"every <interval> <prompt>"`, `"<prompt> every <interval>"`, or `"<prompt>"`).
#[must_use]
pub fn parse_loop_command(args: &str) -> LoopCommand {
    let trimmed = args.trim();
    if trimmed.is_empty() {
        return LoopCommand::Autonomous;
    }
    if matches!(
        trimmed.to_ascii_lowercase().as_str(),
        "off" | "stop" | "clear"
    ) {
        return LoopCommand::Off;
    }

    let words: Vec<&str> = trimmed.split_whitespace().collect();
    // `/loop every <interval> <prompt...>`
    if words.len() >= 3
        && words[0].eq_ignore_ascii_case("every")
        && let Some(secs) = parse_interval_secs(words[1])
    {
        return LoopCommand::Fixed {
            interval_secs: secs.max(WAKEUP_MIN_SECS),
            prompt: words[2..].join(" "),
        };
    }
    // `/loop <interval> <prompt...>`
    if words.len() >= 2
        && let Some(secs) = parse_interval_secs(words[0])
    {
        return LoopCommand::Fixed {
            interval_secs: secs.max(WAKEUP_MIN_SECS),
            prompt: words[1..].join(" "),
        };
    }
    // `/loop <prompt...> every <interval>`
    if words.len() >= 3
        && words[words.len() - 2].eq_ignore_ascii_case("every")
        && let Some(secs) = parse_interval_secs(words[words.len() - 1])
    {
        return LoopCommand::Fixed {
            interval_secs: secs.max(WAKEUP_MIN_SECS),
            prompt: words[..words.len() - 2].join(" "),
        };
    }

    LoopCommand::Dynamic {
        prompt: trimmed.to_string(),
    }
}

/// Parse `/goal` arguments.
#[must_use]
pub fn parse_goal_command(args: &str) -> GoalCommand {
    let trimmed = args.trim();
    if trimmed.is_empty() {
        return GoalCommand::Help;
    }
    if matches!(
        trimmed.to_ascii_lowercase().as_str(),
        "off" | "stop" | "clear"
    ) {
        return GoalCommand::Off;
    }
    GoalCommand::Start(trimmed.to_string())
}

/// Parse an interval token like `30s`, `5m`, `2h`, `1d`.
#[must_use]
pub fn parse_interval_secs(token: &str) -> Option<u64> {
    let token = token.trim();
    let split = token.find(|c: char| !c.is_ascii_digit())?;
    let (num, unit) = token.split_at(split);
    let value: u64 = num.parse().ok()?;
    if value == 0 {
        return None;
    }
    let mult = match unit.to_ascii_lowercase().as_str() {
        "s" | "sec" | "secs" => 1,
        "m" | "min" | "mins" => 60,
        "h" | "hr" | "hrs" => 3600,
        "d" | "day" | "days" => 86_400,
        _ => return None,
    };
    value.checked_mul(mult)
}

impl super::App {
    /// Recompute the strip's automation line (`docs/ui/schedule.md`).
    ///
    /// Called once a frame by the boundary with the time left on the armed
    /// wakeup — the [`set_status_times`](super::App::set_status_times) pattern, so the
    /// countdown ticks without the UI holding a clock. It derives from
    /// `active_loop`/`active_goal` on every call and stores only the rendered
    /// view: there is never a second copy of the loop state to keep in step.
    pub fn refresh_schedule_view(&mut self, remaining: Option<std::time::Duration>) {
        let view = ScheduleStatus::from_state(
            self.panels.active_loop.as_ref(),
            self.panels.active_goal.as_ref(),
            remaining,
        );
        self.panels.schedule = view;
    }

    /// The automation line's state, `None` when nothing is scheduled.
    #[must_use]
    pub const fn schedule(&self) -> Option<&ScheduleStatus> {
        self.panels.schedule.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_loop_variants_match_litemiyu_syntax() {
        assert_eq!(parse_loop_command(""), LoopCommand::Autonomous);
        assert_eq!(parse_loop_command("OFF"), LoopCommand::Off);
        assert_eq!(parse_loop_command("stop"), LoopCommand::Off);
        assert_eq!(
            parse_loop_command("10m check CI"),
            LoopCommand::Fixed {
                interval_secs: 600,
                prompt: "check CI".into(),
            }
        );
        assert_eq!(
            parse_loop_command("every 30s check release"),
            LoopCommand::Fixed {
                interval_secs: 60, // clamped to WAKEUP_MIN_SECS
                prompt: "check release".into(),
            }
        );
        assert_eq!(
            parse_loop_command("watch build every 2h"),
            LoopCommand::Fixed {
                interval_secs: 7200,
                prompt: "watch build".into(),
            }
        );
        assert_eq!(
            parse_loop_command("monitor deployment"),
            LoopCommand::Dynamic {
                prompt: "monitor deployment".into(),
            }
        );
    }

    #[test]
    fn goal_prompts_never_ask_the_model_to_change_goal_state() {
        for round in 1..=MAX_GOAL_ROUNDS {
            let prompt = GoalState {
                objective: "make tests green".into(),
                round,
            }
            .round_prompt();
            assert!(prompt.contains("user-owned"), "{prompt}");
            assert!(
                !prompt.contains("schedule_wakeup"),
                "goal state is user-only: {prompt}"
            );
        }
    }

    #[test]
    fn a_loop_tick_stops_at_the_cap() {
        let mut state = LoopState {
            mode: LoopMode::Dynamic,
            prompt: "check".into(),
            interval_secs: None,
            wakeup_called_this_turn: false,
            rounds: 0,
        };
        for _ in 1..MAX_LOOP_ROUNDS {
            assert!(state.tick());
        }
        assert!(!state.tick(), "the cap tick must stop the loop");
    }

    #[test]
    fn a_loop_has_a_finite_round_cap() {
        const { assert!(MAX_LOOP_ROUNDS > 0) };
        const {
            assert!(
                MAX_LOOP_ROUNDS >= MAX_GOAL_ROUNDS,
                "loop cap should not be tighter than goal"
            )
        };
    }

    #[test]
    fn parse_goal_variants() {
        assert_eq!(parse_goal_command(""), GoalCommand::Help);
        assert_eq!(parse_goal_command("off"), GoalCommand::Off);
        assert_eq!(
            parse_goal_command("make all tests green"),
            GoalCommand::Start("make all tests green".into())
        );
    }
}
