//! A backend that wedges on purpose, for tests (`ZEROTH_STALL_MS`; see
//! `docs/input/interrupt.md`).

use std::path::PathBuf;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use tokio::sync::mpsc::UnboundedSender;

use zeroth_model::context::ContextMessage;

use crate::stream::{CancelToken, ReplySource, StreamEvent};

/// Stands in for a network backend stuck in a blocking read it cannot
/// interrupt.
///
/// Its thread sleeps for the whole `stall` without looking at the
/// [`CancelToken`] even once, and only checks afterwards: cancelled by then
/// means it emits nothing and ends, otherwise it sends one echoed word and
/// closes.
///
/// That is what a real backend looks like in the pause before its first token —
/// parked inside `req.send()` or the first SSE `read` until a socket timeout
/// fires (see `zeroth-providers`' `openai` client) — reproduced here offline and
/// deterministically. Which is why the event loop must never `join()` a
/// cancelled backend on its own thread: doing so freezes the UI for a full
/// stall, the interrupt-latency bug. Selected by `ZEROTH_STALL_MS` and used only
/// by `scripts/smoke.sh`; normal runs never construct it.
#[derive(Debug, Clone, Copy)]
pub struct StallAi {
    stall: Duration,
}

impl StallAi {
    /// A backend that ignores cancellation for `stall` before coming back.
    #[must_use]
    pub fn new(stall: Duration) -> Self {
        Self { stall }
    }
}

/// What the spawned thread does: sleep the stall out, then honour whichever
/// state the token is in by the time it wakes.
fn wedge(
    stall: Duration,
    prompt: String,
    tx: UnboundedSender<StreamEvent>,
    cancel: CancelToken,
) {
    // One uninterrupted sleep, on purpose: the point of this double is to be a
    // thread trapped in a blocking call. A well-behaved loop cancels and
    // detaches us and the UI keeps moving; a loop that joins us waits out the
    // entire stall.
    thread::sleep(stall);
    if cancel.is_cancelled() {
        // Cancelled while we were asleep: leave quietly, emit nothing.
        return;
    }
    let _ = tx.send(StreamEvent::Chunk(format!("Echo: {prompt}")));
    let _ = tx.send(StreamEvent::StreamDone);
}

impl ReplySource for StallAi {
    fn spawn(
        &self,
        prompt: String,
        _images: Vec<PathBuf>,
        _context: Vec<ContextMessage>,
        tx: UnboundedSender<StreamEvent>,
        cancel: CancelToken,
    ) -> JoinHandle<()> {
        let how_long = self.stall;
        thread::Builder::new()
            .name("stall-backend".into())
            .spawn(move || wedge(how_long, prompt, tx, cancel))
            .expect("the stall double's thread")
    }

    fn model_name(&self) -> String {
        MODEL.into()
    }
}

/// The name this double reports, so a pane says which backend answered.
const MODEL: &str = "stall_model";
