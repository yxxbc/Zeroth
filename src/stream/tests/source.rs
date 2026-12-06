//! The [`ReplySource`] seam itself: the contract every backend keeps.

use std::path::PathBuf;
use std::thread::{self, JoinHandle};

use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::context::ContextMessage;

use super::*;

/// A backend with one fixed system prompt, for exercising the trait's default
/// methods.
struct Fixed;

impl ReplySource for Fixed {
    fn spawn(
        &self,
        _prompt: String,
        _images: Vec<PathBuf>,
        _context: Vec<ContextMessage>,
        _tx: UnboundedSender<StreamEvent>,
        _cancel: CancelToken,
    ) -> JoinHandle<()> {
        thread::spawn(|| {})
    }

    fn model_name(&self) -> String {
        "fixed".to_owned()
    }

    fn system_prompt(&self) -> Option<String> {
        Some("base".to_owned())
    }
}

/// A backend that fails the moment it starts, for proving an error event
/// crosses the seam.
struct Failing;

impl ReplySource for Failing {
    fn spawn(
        &self,
        _prompt: String,
        _images: Vec<PathBuf>,
        _context: Vec<ContextMessage>,
        tx: UnboundedSender<StreamEvent>,
        _cancel: CancelToken,
    ) -> JoinHandle<()> {
        thread::spawn(move || {
            let _ = tx.send(StreamEvent::Error("backend exploded".to_string()));
        })
    }

    fn model_name(&self) -> String {
        "failing".to_owned()
    }
}

#[test]
fn an_agents_prompt_falls_back_to_the_backends_own() {
    // A backend with no separate subagent prompt hands its own over untouched —
    // that is the trait default, and the dummy's `None` is no exception. Only
    // `LlmBackend` overrides it, appending the note.
    let inherited = Fixed.agent_system_prompt("general-purpose");
    assert_eq!(inherited.as_deref(), Some("base"));
    let dummy = DummyAi::new().agent_system_prompt("general-purpose");
    assert!(dummy.is_none());
}

#[test]
fn a_backend_can_report_an_error() {
    // A failing backend is just an event on the seam; nothing about it is
    // dummy-specific.
    let (tx, mut rx) = unbounded_channel();
    let handle = Failing.spawn("x".to_string(), vec![], vec![], tx, CancelToken::new());
    handle.join().unwrap();
    let received = rx.blocking_recv().unwrap();
    assert_eq!(received, StreamEvent::Error("backend exploded".to_string()));
}
