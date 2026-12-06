//! Tests for [`StallAi`]: a backend parked in a blocking read
//! (`docs/input/interrupt.md`).

use std::time::Duration;

use tokio::sync::mpsc::unbounded_channel;

use super::*;

/// Short enough to keep the suite quick, long enough that a join cannot return
/// early by accident.
const STALL: Duration = Duration::from_millis(200);

#[test]
fn joining_a_cancelled_stall_waits_out_the_whole_stall() {
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let started = std::time::Instant::now();
    let handle = StallAi::new(STALL).spawn("hi".to_string(), vec![], vec![], tx, cancel.clone());

    // Cancelled at once, and the wedged backend does not care: joining it costs
    // the full stall, which is exactly why the loop detaches instead.
    cancel.cancel();
    handle.join().unwrap();

    let waited = started.elapsed();
    assert!(
        waited >= STALL,
        "joining a cancelled stall must cost the whole stall — this is why the loop detaches"
    );
    assert!(
        rx.try_recv().is_err(),
        "a stall cancelled while asleep must emit nothing at all"
    );
}

/// Runs one turn through a stall of `how_long` and hands back what it emitted,
/// in order.
fn turn_events(how_long: Duration, prompt: &str) -> Vec<StreamEvent> {
    let (tx, mut rx) = unbounded_channel();
    let handle = StallAi::new(how_long).spawn(
        prompt.to_string(),
        vec![],
        vec![],
        tx,
        CancelToken::new(),
    );
    handle.join().unwrap();
    let mut seen = Vec::new();
    while let Ok(event) = rx.try_recv() {
        seen.push(event);
    }
    seen
}

#[test]
fn an_undisturbed_stall_runs_an_ordinary_turn() {
    // Left alone it is a normal turn; the smoke suite leans on this to rehearse
    // a turn that hangs without being interrupted.
    let events = turn_events(Duration::from_millis(10), "ping");
    assert_eq!(events.len(), 2, "one chunk, then the done marker: {events:?}");
    assert!(matches!(events[0], StreamEvent::Chunk(_)));
    assert_eq!(events[1], StreamEvent::StreamDone);
}
