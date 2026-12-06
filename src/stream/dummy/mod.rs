//! The offline backend bundled with the app: [`DummyAi`].
//!
//! A real model is not needed to demo or smoke-test the UI: every feature a
//! provider would drive has a scripted equivalent here, and its timing is
//! deterministic enough for `scripts/smoke.sh` to assert on. The pieces are
//! deliberately separate:
//!
//! - `scenario` — the lookup table from prompt to demo; a new demo is one
//!   entry plus a turn function (`docs/architecture/dummy-backend.md`).
//! - `script` — fixed reply text and the low-level streaming helpers.
//! - `turns` — pure turns (`Cue → Vec<StreamEvent>`) that tests can walk
//!   event by event.
//! - `gated` — turns that pause on the permission gate, mirroring how a real
//!   backend's tool thread blocks (`docs/state/permissions.md`).
//!
//! Everything below is the driver: resolve the prompt's scenario, then either
//! replay its script with human-scale delays or give a gated demo the channel
//! and let it ask.

use std::path::PathBuf;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use tokio::sync::mpsc::UnboundedSender;

use crate::context::ContextMessage;

use self::scenario::{Cue, Play, Stage};
use super::{CancelToken, ReplySource, StreamEvent};

pub(super) mod agent;
mod gated;
pub(super) mod scenario;
pub(super) mod script;
mod turns;

pub use self::script::{TOKEN_MAX_CHARS, dummy_response, image_ack};
pub use self::turns::AGENT_DELAY;
pub use zeroth_model::demo::{MARKDOWN_TOUR, chunks, tokens};

/// The complete, ordered event list of one dummy turn — the **pure** sibling
/// of [`DummyAi::spawn`], and what every offline test drives.
///
/// Which turn the prompt gets is decided by the registry
/// (`docs/architecture/dummy-backend.md`): "table" streams the markdown-table
/// demo, "agents" the subagent group, "parallel" the three-`Bash` batch,
/// `/compact` a text-only summary, and every other prompt the default turn —
/// half a reply, some thinking, a `Read`+`Bash` batch, then the rest.
///
/// Since nothing is selected with a gate, ask channel or registry attached
/// here, the gated, asked and agent demos cannot be chosen and *every* prompt
/// resolves to a script. The result is deterministic, so a turn's full order
/// is testable; [`DummyAi`] runs the same script with pauses inserted.
#[must_use]
pub fn turn_events(prompt: &str, image_count: usize) -> Vec<StreamEvent> {
    let cue = Cue::new(prompt, image_count);
    match scenario::select(&cue, false, false, false).play {
        Play::Script(script) => script(&cue),
        // With no gate, ask channel or registry attached the selection above
        // can never yield these. Falling back to the default turn is safer
        // than panicking.
        Play::Gated(_) | Play::Asked(_) | Play::Agent(_) => turns::tools_turn(&cue),
    }
}

/// Pause [`DummyAi`] makes before its first streamed chunk, so the status
/// indicator — spinner, elapsed timer, and the `↑ N tokens` count for the
/// message just sent — is on screen before any reply text arrives. The draw
/// loop re-arms a 32ms frame while a turn runs (see `main.rs`), so the status
/// keeps animating through this wait, and because [`nap`] sleeps in slices an
/// Esc reaps it immediately. Overridable per backend through
/// [`DummyAi::with_startup_delay`] (the app feeds it
/// `ZEROTH_STARTUP_DELAY_MS`; tests pick something short).
pub const STARTUP_DELAY: Duration = Duration::from_secs(3);

/// Pause between streamed chunks: short enough to stay responsive, long
/// enough to see the reply appear word by word. This is the default of
/// [`DummyAi::with_chunk_delay`]; the app sets it from
/// `ZEROTH_CHUNK_DELAY_MS` to imitate a slow model
/// (`docs/ui/slow-stream.md`).
pub const CHUNK_DELAY: Duration = Duration::from_millis(45);

/// Simulated duration of a dummy tool call — the gap from `ToolStart` to
/// `ToolEnd` that keeps its blue running state visible for a moment.
pub const TOOL_DELAY: Duration = Duration::from_millis(450);

/// How long one scripted terminal frame stays up before the next one replaces
/// it, slow enough that a progress bar can be watched moving.
pub const SCREEN_FRAME_DELAY: Duration = Duration::from_millis(250);

/// Delay after `ThinkingStart` and between successive `ThinkingChunk`s. The
/// reasoning thus appears gradually in its live block
/// (`docs/ui/thinking-stream.md`) while the token count ticks upward. One
/// step per event means the phase lasts `(1 + chunks) × THINK_CHUNK_DELAY`,
/// roughly two seconds for the canned twelve-word reasoning — enough for
/// `Thinking for Ns` to advance from 0s.
pub const THINK_CHUNK_DELAY: Duration = Duration::from_millis(150);

/// The canned-reply backend the demo runs on.
#[derive(Debug, Clone)]
pub struct DummyAi {
    /// Time to wait before anything is streamed, so the status indicator can
    /// appear first ([`STARTUP_DELAY`] unless overridden, e.g. by the app
    /// from `ZEROTH_STARTUP_DELAY_MS`; tests shorten it).
    startup_delay: Duration,
    /// Time between successive pieces of reply text and live tool output.
    /// [`CHUNK_DELAY`] by default; `ZEROTH_CHUNK_DELAY_MS` lets the app slow
    /// it down to imitate a model producing only a few tokens per second
    /// (`docs/ui/slow-stream.md`).
    chunk_delay: Duration,
    /// The session's tool-permission gate, if the app supplied one. It lets
    /// the offline dummy exercise the full approval exchange when a prompt
    /// says "permission" (`docs/state/permissions.md`, smoke phase 55).
    permissions: Option<crate::permission::PermissionGate>,
    /// The session's ask gate, when attached: drives the whole
    /// `AskUserQuestion` exchange for a prompt containing "ask" and
    /// "question" (`docs/tools/ask.md`).
    ask: Option<crate::ask::AskGate>,
    /// The session's subagent registry, when attached: the channel a demo
    /// agent's own round streams on, which is what makes the agent session
    /// view observable without a network
    /// (`docs/agents/agent-view-streaming.md`).
    agents: Option<crate::agents::AgentRegistry>,
    /// The mid-turn message queue (`docs/input/queue.md`). A scripted turn
    /// drains it at each **resolved tool round** — the last call of an
    /// announced batch — and emits [`StreamEvent::Steered`], matching what
    /// `run_agent` does.
    steer: crate::steer::SteerQueue,
    /// The session's background registry, when attached. Its notice board is
    /// polled at the same round boundaries as the queue, and each waiting
    /// note is emitted as [`StreamEvent::NoticeDelivered`] just as
    /// `run_agent` emits it, so a notice arriving mid-turn lands offline
    /// exactly as it would live (`docs/tools/background.md`).
    background: Option<crate::background::BackgroundRegistry>,
}

impl Default for DummyAi {
    fn default() -> Self {
        Self {
            startup_delay: STARTUP_DELAY,
            chunk_delay: CHUNK_DELAY,
            permissions: None,
            ask: None,
            agents: None,
            steer: crate::steer::SteerQueue::new(),
            background: None,
        }
    }
}

impl DummyAi {
    /// A dummy with the default delays.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A dummy that waits `startup_delay` before streaming. The app passes
    /// `ZEROTH_STARTUP_DELAY_MS` here; tests use a short value.
    #[must_use]
    pub fn with_startup_delay(startup_delay: Duration) -> Self {
        Self {
            startup_delay,
            ..Self::default()
        }
    }

    /// Set the per-chunk pace. The app supplies `ZEROTH_CHUNK_DELAY_MS` so
    /// the demo can stream as slowly as a struggling model, and the smoke
    /// suite exercises the inline pipeline at that speed
    /// (`docs/ui/slow-stream.md`).
    #[must_use]
    pub fn with_chunk_delay(mut self, chunk_delay: Duration) -> Self {
        self.chunk_delay = chunk_delay;
        self
    }

    /// Supply the permission gate so a "permission" prompt can play the
    /// scripted `Write` approval — the offline counterpart of a real
    /// backend's `write` call (`docs/state/permissions.md`).
    #[must_use]
    pub fn with_permissions(mut self, gate: crate::permission::PermissionGate) -> Self {
        self.permissions = Some(gate);
        self
    }

    /// Supply the ask gate so a prompt mentioning "ask" and "question" can
    /// play the `AskUserQuestion` exchange (`docs/tools/ask.md`).
    #[must_use]
    pub fn with_ask(mut self, gate: crate::ask::AskGate) -> Self {
        self.ask = Some(gate);
        self
    }

    /// Supply the subagent registry, turning on the "subagent" demo: the new
    /// agent's own round streams over that channel, making the agent session
    /// view drivable offline (`docs/agents/agent-view-streaming.md`).
    #[must_use]
    pub fn with_agents(mut self, registry: crate::agents::AgentRegistry) -> Self {
        self.agents = Some(registry);
        self
    }

    /// Supply the mid-turn queue so a scripted turn drains it at its round
    /// boundary, mirroring a live agent (`docs/input/queue.md`).
    #[must_use]
    pub fn with_steer(mut self, queue: crate::steer::SteerQueue) -> Self {
        self.steer = queue;
        self
    }

    /// Supply the background registry so a scripted turn polls its notice
    /// board at the round boundary, mirroring a live agent
    /// (`docs/tools/background.md`).
    #[must_use]
    pub fn with_background(mut self, registry: crate::background::BackgroundRegistry) -> Self {
        self.background = Some(registry);
        self
    }
}

impl ReplySource for DummyAi {
    /// Waits out the startup delay, then plays whichever scenario the prompt
    /// selects (`docs/architecture/dummy-backend.md`).
    ///
    /// A **scripted** scenario is the list from [`turn_events`], replayed with
    /// pauses so the text appears gradually: [`CHUNK_DELAY`] between words,
    /// a parallel batch announced as a group (so pending calls read
    /// `⎿ Waiting…` while the first runs), [`TOOL_DELAY`] after each
    /// `ToolStart` to show the running state, and a final
    /// [`StreamEvent::StreamDone`]. A **gated** scenario streams as it goes
    /// and blocks on the attached gate for each answer
    /// (`docs/state/permissions.md`); it is only selectable when
    /// [`with_permissions`](DummyAi::with_permissions) provided a gate.
    ///
    /// Both stop immediately — emitting nothing more — when `cancel` trips or
    /// the receiver is gone. If `images` were attached the reply starts with
    /// an acknowledgement; the dummy has no vision (`docs/input/image-paste.md`).
    fn spawn(
        &self,
        prompt: String,
        images: Vec<PathBuf>,
        _context: Vec<ContextMessage>, // canned replies use no context
        tx: UnboundedSender<StreamEvent>,
        cancel: CancelToken,
    ) -> JoinHandle<()> {
        let startup_delay = self.startup_delay;
        let chunk_delay = self.chunk_delay;
        let image_count = images.len();
        let permissions = self.permissions.clone();
        let ask = self.ask.clone();
        let agents = self.agents.clone();
        let inputs = Inputs {
            steer: self.steer.clone(),
            board: self.background.clone(),
        };
        thread::spawn(move || {
            nap(startup_delay, &cancel);
            if cancel.is_cancelled() {
                return;
            }
            // `ZEROTH_BENCH_STREAM=1000x20000` streams 1,000 chunks spread
            // over 20 s for the LiteMiyu benchmark (`docs/ops/litemiyu-benchmark.md`).
            // Unset in normal use, so demos keep their scripted turns.
            if let Some(spec) = bench_spec() {
                stream_benchmark(spec, &tx, &cancel);
                return;
            }
            let cue = Cue::new(&prompt, image_count);
            let player = Playback {
                tx: &tx,
                cancel: &cancel,
                inputs: &inputs,
                chunk_delay,
            };
            match scenario::select(&cue, permissions.is_some(), ask.is_some(), agents.is_some())
                .play
            {
                // A gated demo asks, blocking on the permission gate the way
                // a real backend's tool thread does, and streams as answers
                // arrive. Selection only offers it when a gate is attached,
                // so the fallback cannot be reached in practice; replaying a
                // script is the safe response.
                Play::Gated(play) => match &permissions {
                    Some(gate) => play(&Stage {
                        gate,
                        tx: &tx,
                        cancel: &cancel,
                    }),
                    None => player.run(turns::tools_turn(&cue)),
                },
                // The ask demo opens the question modal and blocks on the ask
                // gate in the same way (`docs/tools/ask.md`).
                Play::Asked(play) => match &ask {
                    Some(gate) => play(&scenario::AskStage {
                        gate,
                        tx: &tx,
                        cancel: &cancel,
                    }),
                    None => player.run(turns::tools_turn(&cue)),
                },
                // The subagent demo also streams over the agent channel, from
                // the launched agent's own thread
                // (`docs/agents/agent-view-streaming.md`).
                Play::Agent(play) => match &agents {
                    Some(registry) => play(&scenario::AgentStage {
                        agents: registry,
                        tx: &tx,
                        cancel: &cancel,
                        // A subagent's call asks on the same gate the main
                        // turn uses; `None` when permissions are off
                        // (`docs/state/permissions.md`).
                        gate: permissions.as_ref(),
                    }),
                    None => player.run(turns::tools_turn(&cue)),
                },
                Play::Script(script) => player.run(script(&cue)),
            }
        })
    }

    /// Placeholder model id; a real backend returns its actual one.
    fn model_name(&self) -> String {
        "dummy_model_name".to_string()
    }

    /// Route a message to the demo subagent's session
    /// (`docs/input/queue.md`). The **registry**, as with a real backend,
    /// makes the call: if the agent is running, the text joins its queue for
    /// the next round boundary; if it has settled, a short continuation round
    /// is scripted. With no registry attached there is no agent, so the
    /// message is declined.
    fn spawn_agent_chat(&self, id: &str, text: &str) -> super::AgentChatDelivery {
        let Some(registry) = &self.agents else {
            return super::AgentChatDelivery::Declined;
        };
        if registry.queue_user_input(id, text) {
            return super::AgentChatDelivery::Queued;
        }
        let Some((_messages, cancel)) = registry.begin_continuation(id) else {
            return super::AgentChatDelivery::Declined;
        };
        registry.note_user_message(id, text);
        agent::spawn_chat_continuation(registry.clone(), id.to_string(), cancel);
        super::AgentChatDelivery::Started
    }

    fn agent_ready_for_turn(&self, id: &str) -> bool {
        self.agents
            .as_ref()
            .is_some_and(|registry| registry.ready_for_turn(id))
    }

    fn reclaim_agent_input(&self, id: &str) -> Option<String> {
        self.agents.as_ref()?.take_last_input(id)
    }
}

/// What a scripted turn reads at round boundaries: the mid-turn message
/// queue, plus the background notice board when a registry is attached. It
/// stands in for `run_agent`'s `pending_inputs` seam.
struct Inputs {
    steer: crate::steer::SteerQueue,
    board: Option<crate::background::BackgroundRegistry>,
}

impl Inputs {
    /// Drain what is waiting and emit it in `run_agent`'s order — board
    /// notices by sequence number first, then the user's messages. Returns
    /// `false` if the receiver has hung up.
    fn deliver(&self, tx: &UnboundedSender<StreamEvent>) -> bool {
        let mut events = Vec::new();
        if let Some(board) = &self.board {
            for note in board.take_pending_notices() {
                events.push(StreamEvent::NoticeDelivered { seq: note.seq });
            }
        }
        for text in self.steer.take() {
            events.push(StreamEvent::Steered { text });
        }
        for event in events {
            if tx.send(event).is_err() {
                return false;
            }
        }
        true
    }
}

/// A channel and its pacing, so a script can be replayed in one call.
struct Playback<'a> {
    tx: &'a UnboundedSender<StreamEvent>,
    cancel: &'a CancelToken,
    inputs: &'a Inputs,
    chunk_delay: Duration,
}

impl Playback<'_> {
    /// Send every event, pausing afterwards for as long as [`pause_after`]
    /// prescribes, so the reply visibly streams (reply text one `chunk_delay`
    /// apart). Stops sending the moment `cancel` trips or the receiver hangs
    /// up.
    ///
    /// **A finished tool round is a round boundary** (`docs/input/queue.md`):
    /// a live agent builds its next request once the round is over — the last
    /// call of the announced batch has resolved. That is therefore where a
    /// message queued mid-turn is taken and emitted as
    /// [`StreamEvent::Steered`], and where a waiting background note is read
    /// and emitted as [`StreamEvent::NoticeDelivered`]
    /// (`docs/tools/background.md`). A call with no announced batch counts as
    /// a round by itself. Without this split the offline demo would only
    /// move a queued row at the end of the turn — the old behaviour this
    /// seam replaced — while taking messages after a batch's *first* call
    /// would record them in a round the model never saw.
    fn run(&self, events: Vec<StreamEvent>) {
        // Calls of the current announced batch still awaiting resolution.
        let mut remaining = 0usize;
        for event in events {
            if self.cancel.is_cancelled() {
                return; // cancelled — drop the rest quietly
            }
            if let StreamEvent::ToolBatch(calls) = &event {
                remaining = calls.len();
            }
            let resolves = matches!(
                event,
                StreamEvent::ToolEnd { .. }
                    | StreamEvent::ToolAnswered { .. }
                    | StreamEvent::ToolRejected { .. }
                    | StreamEvent::ToolBackgrounded { .. }
            );
            let pause = pause_after(&event, self.chunk_delay);
            if self.tx.send(event).is_err() {
                return; // receiver gone — stop quietly
            }
            if resolves {
                remaining = remaining.saturating_sub(1);
                if remaining == 0 && !self.inputs.deliver(self.tx) {
                    return;
                }
            }
            if let Some(pause) = pause {
                nap(pause, self.cancel);
            }
        }
    }
}

/// Pause to take *after* `event` so playback runs at human speed: a tool
/// appears to work for [`TOOL_DELAY`] before its `ToolEnd`, the model thinks
/// one [`THINK_CHUNK_DELAY`] step per reasoning event, and words or output
/// lines trickle at `chunk_delay` ([`CHUNK_DELAY`] unless configured slower).
/// `None` means the next event is due immediately.
fn pause_after(event: &StreamEvent, chunk_delay: Duration) -> Option<Duration> {
    match event {
        StreamEvent::Chunk(_) => Some(chunk_delay),
        StreamEvent::ToolStart { .. } => Some(TOOL_DELAY),
        // A foreground agent group stays visible between its announcement and
        // its resolution; a background launch resolves at once
        // (docs/agents/agent-tool.md).
        StreamEvent::AgentBatch { background, .. } if !background => Some(AGENT_DELAY),
        // Output lines pace like words so the live cell visibly tails
        // (docs/ui/tool-streaming.md).
        StreamEvent::ToolOutput { .. } => Some(chunk_delay),
        // A terminal frame holds long enough to be read before it is replaced
        // (docs/tools/interactive-shell.md).
        StreamEvent::ToolScreen { .. } => Some(SCREEN_FRAME_DELAY),
        // A task-tool call pauses like a running tool so the checklist under
        // the status line grows one row at a time (docs/tools/task-tools.md).
        StreamEvent::TaskCall { .. } => Some(TOOL_DELAY),
        // Argument fragments trickle like reply text so a `write` streams into
        // its cell readably (docs/ui/write-streaming.md); the fragment that
        // names the call pauses like a thought.
        StreamEvent::ToolCallDelta(piece) if piece.name.is_empty() => Some(chunk_delay),
        StreamEvent::ThinkingStart
        | StreamEvent::ThinkingChunk(_)
        | StreamEvent::ToolCallDelta(_) => Some(THINK_CHUNK_DELAY),
        _ => None,
    }
}

/// Play the synthetic benchmark stream: `tokens` chunks spread `per` apart.
fn stream_benchmark(
    (tokens, per): (u32, Duration),
    tx: &UnboundedSender<StreamEvent>,
    cancel: &CancelToken,
) {
    let start = std::time::Instant::now();
    for i in 0..tokens {
        let target = start + per * i;
        let now = std::time::Instant::now();
        if target > now {
            nap(target - now, cancel);
        }
        if cancel.is_cancelled() {
            return;
        }
        if tx.send(StreamEvent::Chunk("tok ".to_string())).is_err() {
            return;
        }
    }
    let _ = tx.send(StreamEvent::StreamDone);
}

/// Read `ZEROTH_BENCH_STREAM=tokensxmilliseconds`, the synthetic stream used
/// by the performance comparison. Returns `None` unless both halves parse.
fn bench_spec() -> Option<(u32, Duration)> {
    let raw = std::env::var("ZEROTH_BENCH_STREAM").ok()?;
    let (tokens, millis) = raw.split_once('x')?;
    let tokens = tokens.trim().parse::<u32>().ok()?;
    let millis = millis.trim().parse::<u64>().ok()?;
    if tokens == 0 || millis == 0 {
        return None;
    }
    Some((tokens, Duration::from_millis(millis) / tokens))
}

/// Sleep for up to `dur` in short slices, returning as soon as `cancel` trips
/// so a quit during a long tool "run" is still handled promptly.
fn nap(dur: Duration, cancel: &CancelToken) {
    const SLICE: Duration = Duration::from_millis(20);
    let mut remaining = dur;
    while !remaining.is_zero() {
        if cancel.is_cancelled() {
            return;
        }
        let step = remaining.min(SLICE);
        thread::sleep(step);
        remaining -= step;
    }
}
