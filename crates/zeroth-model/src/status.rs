//! The turn's live accounting: the [`TurnStatus`] the spinner line renders, the
//! token tally it counts into, and the [`TurnSummary`] committed when the turn
//! ends. See `docs/ui/status-indicator.md`.

use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenArrow {
    /// `↓` — output tokens, while the reply text streams.
    Down,
    /// `↑` — after a tool result is folded back in.
    Up,
}

/// The live status of the turn in flight, shown as a codex-style status line in
/// the strip above the input box (`● {verb}… ({elapsed}s · {arrow} {n} tokens ·
/// Thinking for {m}s)`). `Some` on `App` from `App::begin_stream` until the
/// turn ends; see `docs/ui/status-indicator.md`.
///
/// `verb`/`done_verb`, `tokens`, and `arrow` are pure turn state. `elapsed` and
/// `thinking` are **written by the I/O boundary each frame**
/// (`App::set_status_times`) — time is impure, so it never reaches the pure
/// core except as these already-computed values (mirrors the timestamp clock).
#[derive(Debug, Clone, PartialEq, Eq)]

pub struct TurnStatus {
    /// The whimsical working verb the line wears right now (e.g. `Working`) —
    /// moved on every `VERB_ROTATION` by `App::set_status_times` when the
    /// turn [rotates](Self::rotates_from).
    pub verb: &'static str,
    /// The past tense of [`verb`](Self::verb) (e.g. `Worked`), which the
    /// committed summary opens with. Always rotated together with it, so the
    /// summary names the verb the line last wore.
    pub done_verb: &'static str,
    /// The `STATUS_VERBS` index this turn's line opened on, when
    /// `App::set_status_times` rotates its verb with the turn's clock.
    /// `None` leaves the verb exactly as given: a fixed-verb turn — a `!`
    /// shell's `Running`, a `/compact`'s `Compacting` — whose verb names the
    /// operation rather than a mood, or a copy whose owner does the rotating
    /// (the agent session view's per-draw status, `ui::agent_view_status`).
    pub rotates_from: Option<usize>,
    /// Cumulative token estimate for the whole turn (text **and** tool output);
    /// never reset mid-turn. Shown only when > 0.
    pub tokens: usize,
    /// Which arrow the tally shows (`↓` streaming / `↑` after a tool).
    pub arrow: TokenArrow,
    /// Time since the turn was submitted — set by the boundary each frame. The
    /// renderer derives both the displayed whole seconds and the verb's shimmer
    /// phase from it (sub-second resolution drives the wave).
    pub elapsed: Duration,
    /// How long the *current* thinking phase has run, or `None` when not thinking
    /// — set by the boundary each frame. `Some` renders the `Thinking for Ns`
    /// suffix; cleared the moment thinking ends.
    pub thinking: Option<Duration>,
    /// Whether this is a `!` shell-command turn (`App::begin_shell`). A shell
    /// turn ends **without** a `"{verb} for Ns"` summary — the committed cell
    /// is its own record (`App::end_turn` returns `None`). See
    /// `docs/input/shell-command.md`.
    pub shell: bool,
    /// Set while a failed request is being retried — the connection/send failed
    /// (or a transient status came back) before any content streamed, so the
    /// backend is reconnecting. Rendered as a `retrying {attempt}/{max}` clause
    /// in the status line and cleared the moment content arrives (`App::push_chunk`
    /// / `App::push_thinking`). Set by `App::set_retry` from the backend's
    /// `stream::StreamEvent::Retrying`. See `docs/providers/llm.md`.
    pub retry: Option<RetryInfo>,
    /// Set while the backend **waits for a lost connection**: no connection
    /// could be made to the provider, and the request is re-sent every few
    /// seconds for as long as that lasts (`docs/providers/offline.md`). Rendered as the
    /// amber `Waiting for internet…` verb and an `offline for Ns` clause,
    /// with the `No connection to {host}` row hanging under the line. Set by
    /// `App::set_offline` from the backend's
    /// `stream::StreamEvent::Offline`, cleared the moment the host
    /// answers — content, a tool round, or a bounded retry announcement.
    /// Never `Some` beside [`retry`](Self::retry).
    pub offline: Option<OfflineInfo>,
    /// The tip this turn's line is showing — or last drew, while something
    /// hides it — once the turn has run `tips::TIP_DELAY`; drawn by
    /// `App::set_status_times` (`docs/ui/tips.md`). `None` until then, and
    /// for every status built with no turn behind it (a preview, a copy).
    pub tip: Option<ShownTip>,
}

/// A live retry indicator for the status line: the 1-based retry number and the
/// ceiling (`retrying {attempt}/{max}`). See [`TurnStatus::retry`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]

pub struct RetryInfo {
    /// Which retry this is (1-based — the first retry is `1`).
    pub attempt: u32,
    /// The maximum number of retries (`llm::retry::MAX_RETRIES`).
    pub max: u32,
}

/// A live **lost-connection** indicator (`docs/providers/offline.md`): which host
/// cannot be reached, how many connection attempts have failed since it
/// last answered, and when the wait began — the turn's own clock reading
/// (`TurnStatus::elapsed`, or an agent's runtime) at the first announcement,
/// so `offline for Ns` is one subtraction off the clock the boundary already
/// injects rather than a second clock of its own.
#[derive(Debug, Clone, PartialEq, Eq)]

pub struct OfflineInfo {
    /// The host (and port, when the URL names one) the request was for.
    pub host: String,
    /// Connection attempts that have failed in a row (1-based: the first
    /// announcement says one attempt failed).
    pub attempts: u32,
    /// The turn clock's reading when the outage began.
    pub began: Duration,
}

impl OfflineInfo {
    /// How long the host has been gone, given the turn clock's reading
    /// `now` (never negative — a clock that read earlier than the start
    /// answers zero).
    #[must_use]
    pub fn duration(&self, now: Duration) -> Duration {
        now.saturating_sub(self.began)
    }
}

impl TurnStatus {
    /// The host answered: whatever the request was waiting on — a bounded
    /// retry's backoff or a lost connection — is over, so both live
    /// indicators come down together. Content, a tool round and the
    /// announcements themselves all call this first.
    pub fn recovered(&mut self) {
        self.retry = None;
        self.offline = None;
    }
}

/// A turn's summary — a finished turn's, or an interrupted one's receipt under
/// its notice (`App::interrupt_turn`) — committed to scrollback as a dim
/// `"{verb} for {secs}s"` line and kept in `App::history` so it survives a
/// resize and lists in the Ctrl+O transcript (with a timestamp, like every
/// other item).
#[derive(Debug, Clone, PartialEq, Eq)]

pub struct TurnSummary {
    /// The past tense of the verb the turn's status line wore last (e.g.
    /// `Worked` after `Working…`) — [`TurnStatus::done_verb`] at turn end. A
    /// resumed older rollout may carry a verb from before the pairing
    /// (`Done`, `Finished`, …).
    pub verb: &'static str,
    /// The turn's total wall-clock duration in whole seconds.
    pub secs: u64,
    /// Wall-clock stamp of when the turn finished. Recorded but not currently
    /// displayed — only user-message stamps show. See `docs/ui/timestamps.md`.
    pub timestamp: String,
    /// How many background shells were still running when the turn ended —
    /// rendered as a `· {n} shells still running` suffix when non-zero
    /// (`Done for 22s · 3 shells still running`). Snapshotted at
    /// `App::end_turn` (or the interrupt); not persisted to the session
    /// file (a resumed session's shells are gone). See `docs/tools/background.md`.
    pub shells: usize,
    /// The turn's **real** billed tokens (input + output summed over the
    /// turn's request rounds), from the provider's usage frames
    /// (`App::apply_usage`) — rendered as a `· {n} tokens` suffix. `0` when
    /// the backend reported none (the dummy, a `!` shell), which hides the
    /// clause. Persisted with the summary. See `docs/providers/prompt-caching.md`.
    pub tokens: usize,
    /// Tokens the turn's live tally counted on top of [`tokens`](Self::tokens)
    /// that no usage frame ever reported — the app's estimate. Only an
    /// **interrupted** turn has any: a provider reports a round's usage when
    /// the round ends, so the round the Esc cut short never does
    /// (`docs/input/interrupt.md`). Folded into the receipt's total, which is then
    /// marked `≈`; always `0` for a finished turn, whose receipt is never a
    /// guess. Persisted with the summary.
    pub estimated: usize,
    /// How many of those input tokens were served from the provider's prompt
    /// cache — the `({n} cached)` suffix beside `tokens` when non-zero, the
    /// visible proof caching is working. See `docs/providers/prompt-caching.md`.
    pub cached: usize,
    /// How many input tokens this turn **wrote** to the provider's prompt
    /// cache (explicit caching bills a write at a premium; an implicit one
    /// reports it or not) — the `({n} written)` half of the receipt's
    /// parenthetical when non-zero, so the turn that *primed* the cache
    /// shows it did. See `docs/providers/prompt-caching.md`.
    pub cache_write: usize,
}

/// The tip a turn's status line is showing (`docs/ui/tips.md`): which catalog
/// entry, and the rotation slot it was drawn for. A later slot draws the next
/// tip; every frame of the same slot keeps this one — hidden or not — so a
/// checklist that comes and goes, or **Show tips** toggled off and on, brings
/// back the same tip rather than spending another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShownTip {
    /// Its index into `tips::TIPS`.
    pub index: usize,
    /// The slot it was drawn for (`tips::tip_slot`).
    pub slot: u64,
}
