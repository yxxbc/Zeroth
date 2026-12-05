//! Retry policy for the streaming backend.
//!
//! The network is not reliable, so one streaming attempt can end in a
//! transport error (`request failed: error sending request for url…`) or a
//! retryable server status (429, 5xx). Everything in here that decides whether
//! a failure is worth another try ([`is_retryable`]), how long to wait before
//! it ([`retry_backoff`]), and what the driver does next ([`next_step`]) is
//! pure; [`run_stream`] is a small generic driver that sequences the attempts
//! and announces every retry on the event channel, and only
//! [`sleep_cancellable`] touches the clock. The fakes in the tests need no
//! network. See `docs/providers/llm.md`.
//!
//! The two kinds of failure get different policies.
//!
//! A host that **answers badly** — `503`, a reset mid-exchange, a stall —
//! gets the bounded retry: a few attempts a short backoff apart, then the
//! error. That includes a reply whose connection broke **under** it: the
//! request is re-sent and the [`StreamEvent::Retrying`] announcement voids
//! the failed attempt, so what it streamed is withdrawn instead of
//! duplicated (`docs/providers/offline.md` *A connection lost mid-reply*).
//!
//! A host that **cannot be reached at all** ([`LlmError::Unreachable`]: the
//! machine is offline, or the host is) gets neither a budget nor a deadline.
//! The driver announces the outage ([`StreamEvent::Offline`]), waits a few
//! seconds ([`offline_backoff`]), and tries again for as long as it takes.
//! Esc is the way out; whichever attempt gets through is the one that
//! streams. See `docs/providers/offline.md`.

use std::time::Duration;

pub use zeroth_model::limits::MAX_RETRIES;

use tokio::sync::mpsc::UnboundedSender;

use crate::wire::LlmError;
use zeroth_model::cancel::CancelToken;
use zeroth_model::events::StreamEvent;

/// One streaming attempt's outcome as the driver sees it — the success
/// payload is dropped, since the driver only needs the disposition.
pub enum AttemptResult {
    /// The stream completed normally.
    Ok,
    /// The request was cancelled (Esc / quit): a silent stop, never retried.
    Cancelled,
    /// The attempt failed with this error.
    Failed(LlmError),
}

/// What the driver should do after one attempt.
#[derive(Debug, PartialEq, Eq)]
pub enum RetryStep {
    /// Stop looping and act on the outcome (send `StreamDone` / `Error` / nothing).
    Proceed,
    /// Announce this retry `number`, wait `wait`, then attempt again.
    Retry { number: u32, wait: Duration },
    /// No connection could be made to `host`: announce the outage with the
    /// running count of failed attempts (`attempt`, 1-based), wait `wait`,
    /// then try again — **never counted** against the bounded budget
    /// (`docs/providers/offline.md`).
    AwaitConnection {
        attempt: u32,
        wait: Duration,
        host: String,
    },
}

/// Where a stream's attempts stand, as [`next_step`] reads them: how many of
/// the bounded retries have been spent, and how many connection attempts in a
/// row have failed since the host last answered. The two are kept apart
/// because they answer different questions — a host that cannot be reached
/// spends none of the budget meant for one that answers badly.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Attempts {
    /// Bounded retries spent so far (`retrying {n}/{max}`'s `n`).
    pub retried: u32,
    /// Connection attempts that failed in a row — reset once the host answers
    /// at all, even with an error.
    pub unreachable: u32,
}

impl Attempts {
    /// Book a bounded retry: number `number` was spent, and the host has
    /// answered (badly), so a later outage is a fresh one.
    fn spend_retry(&mut self, number: u32) {
        self.retried = number;
        self.unreachable = 0;
    }
}

/// How a failure should be treated; the four cases drive [`next_step`].
#[derive(Debug, Clone, PartialEq, Eq)]
enum Failure {
    /// The connection broke under a request that had connected.
    LostConnection,
    /// No connection at all — carries the host to name in the notice.
    Unreachable(String),
    /// A status worth trying again shortly.
    Transient,
    /// Anything else: retrying would only fail the same way.
    Fatal,
}

/// Classify one error. Transport failures and the transient server statuses
/// (`408` request-timeout, `429` rate-limit, and the `5xx` family) are
/// retryable; a client error (`4xx` auth/not-found/bad-request), a decode
/// failure, and a cancellation are not.
fn classify(err: &LlmError) -> Failure {
    match err {
        LlmError::Http(_) => Failure::LostConnection,
        LlmError::Unreachable { host, .. } => Failure::Unreachable(host.clone()),
        LlmError::Api { status, .. } if is_transient_status(*status) => Failure::Transient,
        LlmError::Api { .. } | LlmError::Decode(_) | LlmError::Cancelled => Failure::Fatal,
    }
}

/// The statuses a new attempt may well succeed on: request timeout,
/// rate-limit, and the `5xx` family.
fn is_transient_status(status: u16) -> bool {
    matches!(status, 408 | 429 | 500 | 502 | 503 | 504)
}

/// Is this failure worth retrying? See [`classify`].
#[must_use]
pub fn is_retryable(err: &LlmError) -> bool {
    matches!(
        classify(err),
        Failure::LostConnection | Failure::Unreachable(_) | Failure::Transient
    )
}

/// The first retry's backoff; each subsequent retry doubles it.
const BACKOFF_BASE: Duration = Duration::from_millis(500);
/// The ceiling on a single backoff, so a high retry count can't wait forever.
const BACKOFF_CAP: Duration = Duration::from_secs(8);
/// Doublings beyond this are clamped: they cap out long before, and the loop
/// must stay bounded for absurd inputs.
const MAX_DOUBLINGS: u32 = 32;

/// Wait `base`, doubled once per step beyond the first, never past `cap`.
fn doubling_backoff(base: Duration, cap: Duration, step: u32) -> Duration {
    let mut wait = base;
    for _ in 1..step.min(MAX_DOUBLINGS) {
        wait = wait.saturating_mul(2);
    }
    wait.min(cap)
}

/// The backoff before the `retry_number`-th retry (1-based): exponential from
/// `BACKOFF_BASE`, doubling each retry, capped at `BACKOFF_CAP` — so the
/// three retries wait 500 ms, 1 s, then 2 s.
#[must_use]
pub fn retry_backoff(retry_number: u32) -> Duration {
    doubling_backoff(BACKOFF_BASE, BACKOFF_CAP, retry_number)
}

/// The first wait for a lost connection; each failed attempt after it doubles
/// the wait up to [`OFFLINE_BACKOFF_CAP`].
const OFFLINE_BACKOFF_BASE: Duration = Duration::from_secs(1);
/// The longest wait between two connection attempts while offline. Short on
/// purpose: a connect that fails costs nothing while the network is gone, and
/// the turn should pick up within seconds of its return.
pub const OFFLINE_BACKOFF_CAP: Duration = Duration::from_secs(5);

/// The wait before the `attempt`-th connection attempt (1-based) while the
/// host cannot be reached: 1 s, 2 s, 4 s, then [`OFFLINE_BACKOFF_CAP`] for
/// every attempt after — for as long as the outage lasts.
#[must_use]
pub fn offline_backoff(attempt: u32) -> Duration {
    doubling_backoff(OFFLINE_BACKOFF_BASE, OFFLINE_BACKOFF_CAP, attempt)
}

/// The next bounded retry, while the budget lasts.
fn bounded_retry(attempts: Attempts, max: u32) -> RetryStep {
    if attempts.retried >= max {
        return RetryStep::Proceed;
    }
    let number = attempts.retried + 1;
    RetryStep::Retry {
        number,
        wait: retry_backoff(number),
    }
}

/// The wait that follows a failed connection attempt, counted and paced.
fn await_connection(attempts: Attempts, host: String) -> RetryStep {
    let attempt = attempts.unreachable + 1;
    RetryStep::AwaitConnection {
        attempt,
        wait: offline_backoff(attempt),
        host,
    }
}

/// Decide what to do after an attempt.
///
/// - Nothing failed (`Ok` / `Cancelled`), or retries are off (`max == 0`):
///   proceed.
/// - The attempt had **emitted content**: re-send only when the connection
///   broke under it, and only on the bounded retry. Restarting after bytes
///   have streamed would duplicate them, so the [`StreamEvent::Retrying`]
///   announcement **voids** the failed attempt — every consumer withdraws
///   what it streamed before the next attempt's first byte. Anything the
///   provider itself reported mid-reply is surfaced.
/// - The attempt had emitted nothing: an unreachable host is **waited for**
///   ([`RetryStep::AwaitConnection`], counted on `attempts.unreachable`, no
///   budget spent), and any other retryable failure takes the bounded retry
///   while `attempts.retried < max`.
#[must_use]
pub fn next_step(result: &AttemptResult, attempts: Attempts, emitted: bool, max: u32) -> RetryStep {
    let AttemptResult::Failed(err) = result else {
        return RetryStep::Proceed;
    };
    if max == 0 {
        return RetryStep::Proceed;
    }
    match (emitted, classify(err)) {
        (true, Failure::LostConnection) | (false, Failure::LostConnection | Failure::Transient) => {
            bounded_retry(attempts, max)
        }
        (false, Failure::Unreachable(host)) => await_connection(attempts, host),
        _ => RetryStep::Proceed,
    }
}

/// Drive one streamed turn with retries.
///
/// `attempt` performs a single streaming attempt — it sends the
/// `Chunk`/`Thinking*` events itself and returns its outcome plus whether it
/// emitted any content — and `sleep` is an interruptible wait. On a retryable
/// failure ([`next_step`]: one that emitted nothing, or a connection lost
/// mid-reply) the driver announces a [`StreamEvent::Retrying`] — voiding the
/// failed attempt's output — waits, and calls `attempt` again, up to `max`
/// times. Finally it sends the terminal `StreamDone` (success) / `Error`
/// (give-up) or nothing (cancelled). Generic over `attempt`/`sleep` so it is
/// unit-testable with fakes and no network.
pub fn run_stream(
    tx: &UnboundedSender<StreamEvent>,
    cancel: &CancelToken,
    max: u32,
    attempt: impl FnMut() -> (AttemptResult, bool),
    sleep: impl Fn(Duration, &CancelToken),
) {
    // The terminal event depends only on the disposition [`run_attempts`]
    // returns; a cancel is a silent stop (the loop's interrupt path commits
    // the notice, mirroring the dummy).
    match run_attempts(tx, cancel, max, attempt, sleep) {
        AttemptResult::Ok => {
            let _ = tx.send(StreamEvent::StreamDone);
        }
        AttemptResult::Cancelled => {}
        AttemptResult::Failed(err) => {
            let _ = tx.send(StreamEvent::Error(err.to_string()));
        }
    }
}

/// Drive the retry sequence and **return** the final disposition instead of
/// sending a terminal event — announcing each [`StreamEvent::Retrying`] and
/// each [`StreamEvent::Offline`] on the way. This is the reusable core of
/// [`run_stream`]; the agentic tool loop (`crate::wire::agent::run_agent`)
/// uses it directly, because *it* decides when the turn is really done (a
/// successful round that requested tool calls is not the end). Generic over
/// `attempt`/`sleep` for the same fake-driven tests. A cancel — mid-attempt,
/// during a backoff, or while waiting for the connection — returns
/// [`AttemptResult::Cancelled`].
pub fn run_attempts(
    tx: &UnboundedSender<StreamEvent>,
    cancel: &CancelToken,
    max: u32,
    mut attempt: impl FnMut() -> (AttemptResult, bool),
    sleep: impl Fn(Duration, &CancelToken),
) -> AttemptResult {
    let mut attempts = Attempts::default();
    loop {
        // Each attempt is judged on its own output alone: the `Retrying`
        // that follows a failed one voids it — its consumers withdraw what it
        // streamed — so nothing of an earlier attempt is left to duplicate
        // (docs/providers/offline.md *A connection lost mid-reply*).
        let (result, emitted) = attempt();
        let wait = match next_step(&result, attempts, emitted, max) {
            RetryStep::Proceed => return result,
            RetryStep::Retry { number, wait } => {
                attempts.spend_retry(number);
                let _ = tx.send(StreamEvent::Retrying {
                    attempt: number,
                    max,
                });
                wait
            }
            RetryStep::AwaitConnection {
                attempt: number,
                wait,
                host,
            } => {
                attempts.unreachable = number;
                let _ = tx.send(StreamEvent::Offline {
                    host,
                    attempts: number,
                });
                wait
            }
        };
        sleep(wait, cancel);
        // A cancel during the wait reaps us here — a silent stop, exactly as
        // a cancel mid-attempt would.
        if cancel.is_cancelled() {
            return AttemptResult::Cancelled;
        }
    }
}

/// Sleep up to `dur`, in short slices, returning early the moment `cancel`
/// trips — so an Esc/quit during a retry backoff is reaped promptly (mirrors
/// the dummy's `nap`). Boundary code: the module's only real clock use.
pub fn sleep_cancellable(dur: Duration, cancel: &CancelToken) {
    const SLICE: Duration = Duration::from_millis(50);
    let mut left = dur;
    while left > Duration::ZERO {
        if cancel.is_cancelled() {
            return;
        }
        let slice = SLICE.min(left);
        std::thread::sleep(slice);
        left = left.saturating_sub(slice);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc::unbounded_channel;

    const MAX: u32 = MAX_RETRIES;

    fn http(message: &str) -> AttemptResult {
        AttemptResult::Failed(LlmError::Http(message.into()))
    }

    fn api(status: u16) -> AttemptResult {
        AttemptResult::Failed(LlmError::Api {
            status,
            body: String::new(),
        })
    }

    fn offline(host: &str) -> AttemptResult {
        AttemptResult::Failed(LlmError::Unreachable {
            host: host.into(),
            message: "tcp connect error: Network is unreachable".into(),
        })
    }

    const VENICE: &str = "api.venice.ai";

    /// `retried` bounded retries spent, no connection attempt failed.
    const fn spent(retried: u32) -> Attempts {
        Attempts {
            retried,
            unreachable: 0,
        }
    }

    #[test]
    fn transport_and_unreachable_failures_are_retryable() {
        assert!(is_retryable(&LlmError::Http(
            "error sending request".into()
        )));
        assert!(is_retryable(&LlmError::Unreachable {
            host: VENICE.into(),
            message: "refused".into(),
        }));
    }

    #[test]
    fn transient_statuses_are_retryable() {
        for status in [408, 429, 500, 502, 503, 504] {
            assert!(
                is_retryable(&LlmError::Api {
                    status,
                    body: String::new()
                }),
                "HTTP {status} should retry"
            );
        }
    }

    #[test]
    fn client_errors_and_non_transport_failures_are_not() {
        for status in [400, 401, 403, 404, 422] {
            assert!(
                !is_retryable(&LlmError::Api {
                    status,
                    body: String::new()
                }),
                "HTTP {status} should not retry"
            );
        }
        assert!(!is_retryable(&LlmError::Decode("bad shape".into())));
        assert!(!is_retryable(&LlmError::Cancelled));
    }

    #[test]
    fn the_retry_backoff_doubles_and_caps() {
        assert_eq!(retry_backoff(1), Duration::from_millis(500));
        assert_eq!(retry_backoff(2), Duration::from_secs(1));
        assert_eq!(retry_backoff(3), Duration::from_secs(2));
        // Far-out retries never exceed the cap (and never overflow).
        assert!(retry_backoff(100) <= Duration::from_secs(8));
        assert_eq!(retry_backoff(u32::MAX), BACKOFF_CAP);
    }

    #[test]
    fn the_offline_backoff_doubles_to_a_low_cap() {
        // Short on purpose: when the network returns, the turn should pick up
        // within seconds, and a failed connect costs nothing while it is gone.
        assert_eq!(offline_backoff(1), Duration::from_secs(1));
        assert_eq!(offline_backoff(2), Duration::from_secs(2));
        assert_eq!(offline_backoff(3), Duration::from_secs(4));
        assert_eq!(offline_backoff(4), OFFLINE_BACKOFF_CAP);
        assert_eq!(offline_backoff(100), OFFLINE_BACKOFF_CAP);
        assert!(OFFLINE_BACKOFF_CAP <= Duration::from_secs(5));
    }

    #[test]
    fn an_unreachable_host_is_waited_for_not_charged_a_retry() {
        assert_eq!(
            next_step(&offline(VENICE), spent(0), false, MAX),
            RetryStep::AwaitConnection {
                attempt: 1,
                wait: offline_backoff(1),
                host: VENICE.into(),
            }
        );
    }

    #[test]
    fn the_wait_for_a_connection_is_unbounded() {
        // Every retry spent and a hundred failed connects later, the answer is
        // still to wait — the budget is for a host that answers badly, not
        // for one that cannot be reached (`docs/providers/offline.md`).
        let attempts = Attempts {
            retried: MAX,
            unreachable: 100,
        };
        assert_eq!(
            next_step(&offline(VENICE), attempts, false, MAX),
            RetryStep::AwaitConnection {
                attempt: 101,
                wait: OFFLINE_BACKOFF_CAP,
                host: VENICE.into(),
            }
        );
    }

    #[test]
    fn retries_turned_off_surface_a_lost_connection_at_once() {
        // `Error retry` 0 means never retry — a lost connection included.
        assert_eq!(
            next_step(&offline(VENICE), spent(0), false, 0),
            RetryStep::Proceed
        );
    }

    #[test]
    fn a_connection_lost_after_content_streamed_is_surfaced() {
        // Only a request that emitted nothing can be re-sent; a drop after
        // bytes streamed would duplicate them (the bounded rule's twin).
        assert_eq!(
            next_step(&offline(VENICE), spent(0), true, MAX),
            RetryStep::Proceed
        );
    }

    #[test]
    fn a_content_free_transport_failure_takes_the_first_retry() {
        assert_eq!(
            next_step(&http("boom"), spent(0), false, MAX),
            RetryStep::Retry {
                number: 1,
                wait: retry_backoff(1)
            }
        );
    }

    /// The failure a reply's connection dying under it reaches the driver as
    /// — the user's report, word for word (`docs/providers/offline.md`).
    fn dropped_mid_reply() -> AttemptResult {
        AttemptResult::Failed(LlmError::Http(
            "request or response body error: error reading a body from connection: \
             Connection timed out (os error 110)"
                .into(),
        ))
    }

    #[test]
    fn a_reply_whose_connection_dropped_is_restarted() {
        // Content had streamed, so re-sending duplicates it — unless the
        // retry withdraws it first, which `Retrying` announces
        // (docs/providers/offline.md *A connection lost mid-reply*). The
        // bounded retry, numbered and backed off like any other.
        assert_eq!(
            next_step(&dropped_mid_reply(), spent(0), true, MAX),
            RetryStep::Retry {
                number: 1,
                wait: retry_backoff(1)
            }
        );
    }

    #[test]
    fn restarting_a_dropped_reply_spends_the_bounded_budget() {
        // Each restart regenerates the round from its first token: the
        // budget caps them like any retry, and `0` still means never.
        assert_eq!(
            next_step(&dropped_mid_reply(), spent(MAX), true, MAX),
            RetryStep::Proceed
        );
        assert_eq!(
            next_step(&dropped_mid_reply(), spent(0), true, 0),
            RetryStep::Proceed
        );
    }

    #[test]
    fn a_failure_the_provider_reported_mid_reply_is_surfaced() {
        // Only a connection that broke restarts a reply: an error the
        // provider sent inside the stream, or a body that would not decode,
        // is information, surfaced with the partial as before.
        let in_band = AttemptResult::Failed(LlmError::Api {
            status: 0,
            body: "Model unloaded.".into(),
        });
        assert_eq!(next_step(&in_band, spent(0), true, MAX), RetryStep::Proceed);
        assert_eq!(
            next_step(
                &AttemptResult::Failed(LlmError::Decode("bad frame".into())),
                spent(0),
                true,
                MAX
            ),
            RetryStep::Proceed
        );
    }

    #[test]
    fn no_retry_once_the_budget_is_exhausted() {
        assert_eq!(
            next_step(&http("boom"), spent(MAX), false, MAX),
            RetryStep::Proceed
        );
    }

    #[test]
    fn a_non_retryable_error_is_not_retried() {
        assert_eq!(
            next_step(&api(401), spent(0), false, MAX),
            RetryStep::Proceed
        );
    }

    #[test]
    fn success_and_cancel_proceed() {
        assert_eq!(
            next_step(&AttemptResult::Ok, spent(0), false, MAX),
            RetryStep::Proceed
        );
        assert_eq!(
            next_step(&AttemptResult::Cancelled, spent(0), false, MAX),
            RetryStep::Proceed
        );
    }

    // ---- driver tests ----

    /// A no-op sleep so the driver tests don't wait.
    fn no_wait(_: Duration, _: &CancelToken) {}

    fn collect(rx: &mut tokio::sync::mpsc::UnboundedReceiver<StreamEvent>) -> Vec<StreamEvent> {
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    fn retrying(number: u32) -> StreamEvent {
        StreamEvent::Retrying {
            attempt: number,
            max: MAX,
        }
    }

    #[test]
    fn a_clean_attempt_sends_stream_done_once() {
        let (tx, mut rx) = unbounded_channel();
        let cancel = CancelToken::new();
        let mut calls = 0;
        run_stream(
            &tx,
            &cancel,
            MAX,
            || {
                calls += 1;
                let _ = tx.send(StreamEvent::Chunk("hi".into()));
                (AttemptResult::Ok, true)
            },
            no_wait,
        );
        assert_eq!(calls, 1);
        assert_eq!(
            collect(&mut rx),
            vec![StreamEvent::Chunk("hi".into()), StreamEvent::StreamDone]
        );
    }

    #[test]
    fn a_content_free_failure_retries_then_succeeds() {
        let (tx, mut rx) = unbounded_channel();
        let cancel = CancelToken::new();
        let mut calls = 0;
        run_stream(
            &tx,
            &cancel,
            MAX,
            || {
                calls += 1;
                if calls == 1 {
                    (http("send failed"), false)
                } else {
                    let _ = tx.send(StreamEvent::Chunk("recovered".into()));
                    (AttemptResult::Ok, true)
                }
            },
            no_wait,
        );
        assert_eq!(calls, 2);
        assert_eq!(
            collect(&mut rx),
            vec![
                retrying(1),
                StreamEvent::Chunk("recovered".into()),
                StreamEvent::StreamDone,
            ]
        );
    }

    #[test]
    fn exhausting_the_retries_surfaces_the_error() {
        let (tx, mut rx) = unbounded_channel();
        let cancel = CancelToken::new();
        let mut calls = 0;
        run_stream(
            &tx,
            &cancel,
            MAX,
            || {
                calls += 1;
                (http("still down"), false)
            },
            no_wait,
        );
        assert_eq!(calls, 1 + MAX as usize, "initial + MAX retries");
        let events = collect(&mut rx);
        assert_eq!(
            events[..MAX as usize],
            [retrying(1), retrying(2), retrying(3)]
        );
        assert!(matches!(events.last(), Some(StreamEvent::Error(_))));
    }

    #[test]
    fn a_connection_lost_mid_reply_restarts_the_round() {
        // The reply had begun when the connection died: the driver announces
        // the retry — whose consumers withdraw the partial — and sends the
        // request again; the attempt that gets through streams whole.
        let (tx, mut rx) = unbounded_channel();
        let cancel = CancelToken::new();
        let mut calls = 0;
        run_stream(
            &tx,
            &cancel,
            MAX,
            || {
                calls += 1;
                if calls == 1 {
                    let _ = tx.send(StreamEvent::Chunk("Half a rep".into()));
                    (dropped_mid_reply(), true)
                } else {
                    let _ = tx.send(StreamEvent::Chunk("The whole reply.".into()));
                    (AttemptResult::Ok, true)
                }
            },
            no_wait,
        );
        assert_eq!(calls, 2, "the dropped reply was sent again, once");
        assert_eq!(
            collect(&mut rx),
            vec![
                StreamEvent::Chunk("Half a rep".into()),
                retrying(1),
                StreamEvent::Chunk("The whole reply.".into()),
                StreamEvent::StreamDone,
            ]
        );
    }

    #[test]
    fn a_restarted_attempt_is_judged_on_its_own_output() {
        // The restart withdrew what the first attempt streamed, so nothing
        // is left to duplicate: a 503 before the second attempt's first byte
        // takes the bounded retry like any content-free failure.
        let (tx, mut rx) = unbounded_channel();
        let cancel = CancelToken::new();
        let mut calls = 0;
        run_stream(
            &tx,
            &cancel,
            MAX,
            || {
                calls += 1;
                match calls {
                    1 => {
                        let _ = tx.send(StreamEvent::Chunk("Half".into()));
                        (dropped_mid_reply(), true)
                    }
                    2 => (api(503), false),
                    _ => {
                        let _ = tx.send(StreamEvent::Chunk("Whole".into()));
                        (AttemptResult::Ok, true)
                    }
                }
            },
            no_wait,
        );
        assert_eq!(calls, 3);
        assert_eq!(
            collect(&mut rx),
            vec![
                StreamEvent::Chunk("Half".into()),
                retrying(1),
                retrying(2),
                StreamEvent::Chunk("Whole".into()),
                StreamEvent::StreamDone,
            ]
        );
    }

    #[test]
    fn a_reply_that_keeps_dropping_surfaces_the_transport_error() {
        // A connection that dies under every attempt spends the budget and
        // then says why, in the transport's own words — with the last
        // attempt's partial left standing, as a surfaced failure always did.
        let (tx, mut rx) = unbounded_channel();
        let cancel = CancelToken::new();
        let mut calls = 0;
        run_stream(
            &tx,
            &cancel,
            MAX,
            || {
                calls += 1;
                let _ = tx.send(StreamEvent::Chunk("Half".into()));
                (dropped_mid_reply(), true)
            },
            no_wait,
        );
        assert_eq!(calls, 1 + MAX as usize);
        let events = collect(&mut rx);
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, StreamEvent::Retrying { .. }))
                .count(),
            MAX as usize
        );
        match events.last() {
            Some(StreamEvent::Error(message)) => assert!(
                message.ends_with("Connection timed out (os error 110)"),
                "{message}"
            ),
            other => panic!("expected the surfaced error last, got {other:?}"),
        }
    }

    #[test]
    fn a_cancel_during_backoff_stops_silently() {
        let (tx, mut rx) = unbounded_channel();
        let cancel = CancelToken::new();
        let mut calls = 0;
        run_stream(
            &tx,
            &cancel,
            MAX,
            || {
                calls += 1;
                (http("down"), false)
            },
            |_, c| c.cancel(), // the "sleep" trips the cancel, as an Esc would
        );
        assert_eq!(calls, 1, "no further attempts after the cancel");
        // Retrying was announced before the wait; then the cancel stops it with
        // no Error (a cancel is silent, like the dummy).
        assert_eq!(collect(&mut rx), vec![retrying(1)]);
    }

    #[test]
    fn a_lost_connection_waits_without_spending_the_budget_and_recovers() {
        // Offline for longer than the whole bounded budget would allow, then
        // the network comes back: the request goes through, every wait
        // announced with its running count and the host it waits for.
        let (tx, mut rx) = unbounded_channel();
        let cancel = CancelToken::new();
        let mut calls = 0;
        let outages = MAX as usize + 2;
        run_stream(
            &tx,
            &cancel,
            MAX,
            || {
                calls += 1;
                if calls <= outages {
                    (offline(VENICE), false)
                } else {
                    let _ = tx.send(StreamEvent::Chunk("back".into()));
                    (AttemptResult::Ok, true)
                }
            },
            no_wait,
        );
        assert_eq!(calls, outages + 1, "one attempt per outage, then success");
        let mut expected: Vec<StreamEvent> = (1..=outages)
            .map(|n| StreamEvent::Offline {
                host: VENICE.into(),
                attempts: n as u32,
            })
            .collect();
        expected.push(StreamEvent::Chunk("back".into()));
        expected.push(StreamEvent::StreamDone);
        assert_eq!(collect(&mut rx), expected);
    }

    #[test]
    fn a_host_that_answers_badly_after_an_outage_takes_the_bounded_retry() {
        // Offline, then reachable but failing (503): the bounded retry opens
        // on its first number — the outage spent none of it — and the outage
        // count starts over once the host has answered.
        let (tx, mut rx) = unbounded_channel();
        let cancel = CancelToken::new();
        let mut calls = 0;
        run_stream(
            &tx,
            &cancel,
            MAX,
            || {
                calls += 1;
                match calls {
                    1 => (offline(VENICE), false),
                    2 => (api(503), false),
                    3 => (offline(VENICE), false),
                    _ => {
                        let _ = tx.send(StreamEvent::Chunk("ok".into()));
                        (AttemptResult::Ok, true)
                    }
                }
            },
            no_wait,
        );
        assert_eq!(
            collect(&mut rx),
            vec![
                StreamEvent::Offline {
                    host: VENICE.into(),
                    attempts: 1
                },
                retrying(1),
                StreamEvent::Offline {
                    host: VENICE.into(),
                    attempts: 1
                },
                StreamEvent::Chunk("ok".into()),
                StreamEvent::StreamDone,
            ]
        );
    }

    #[test]
    fn a_cancel_while_waiting_for_the_connection_stops_silently() {
        // Esc while offline: no further attempt, no Error — the loop's
        // interrupt path owns the outcome (the submission is handed back).
        let (tx, mut rx) = unbounded_channel();
        let cancel = CancelToken::new();
        let mut calls = 0;
        run_stream(
            &tx,
            &cancel,
            MAX,
            || {
                calls += 1;
                (offline(VENICE), false)
            },
            |_, c| c.cancel(),
        );
        assert_eq!(calls, 1);
        assert_eq!(
            collect(&mut rx),
            vec![StreamEvent::Offline {
                host: VENICE.into(),
                attempts: 1
            }]
        );
    }

    #[test]
    fn with_retries_off_a_lost_connection_is_the_surfaced_error() {
        let (tx, mut rx) = unbounded_channel();
        let cancel = CancelToken::new();
        let mut calls = 0;
        run_stream(
            &tx,
            &cancel,
            0,
            || {
                calls += 1;
                (offline(VENICE), false)
            },
            no_wait,
        );
        assert_eq!(calls, 1, "never retried");
        match collect(&mut rx).as_slice() {
            [StreamEvent::Error(message)] => {
                assert!(
                    message.starts_with("could not reach api.venice.ai"),
                    "{message}"
                );
            }
            other => panic!("expected the surfaced error alone, got {other:?}"),
        }
    }

    #[test]
    fn a_non_retryable_failure_surfaces_immediately() {
        let (tx, mut rx) = unbounded_channel();
        let cancel = CancelToken::new();
        let mut calls = 0;
        run_stream(
            &tx,
            &cancel,
            MAX,
            || {
                calls += 1;
                (
                    AttemptResult::Failed(LlmError::Api {
                        status: 401,
                        body: "bad key".into(),
                    }),
                    false,
                )
            },
            no_wait,
        );
        assert_eq!(calls, 1, "an auth error is not retried");
        assert!(matches!(
            collect(&mut rx).as_slice(),
            [StreamEvent::Error(_)]
        ));
    }
}
