//! The backend seam: the reply protocol itself, plus the [`ReplySource`] trait.
//!
//! A frontend imports this module and nothing else — never a concrete backend —
//! so replacing the dummy with a real model is a one-line change
//! (`docs/design.md`). What a backend has to speak lives here; what a backend
//! *is* stays behind the trait, in another crate.
//!
//! The seam is split by area, the way `app/` and `ui/` are
//! (`docs/architecture/module-layout.md`):
//!
//! - `event`  — [`StreamEvent`] and the payloads it carries: the wire format.
//! - `source` — [`ReplySource`], the thing a backend implements.
//! - `cancel` — [`CancelToken`], the flag a backend polls to stop early.
//! - `stall`  — [`StallAi`], the deliberately wedged backend used by
//!   `ZEROTH_STALL_MS` (`docs/input/interrupt.md`).
//!
//! Neither real backend is here: `zeroth-providers` holds the networked ones and
//! `zeroth::stream::dummy` the offline demo. Both implement this trait and emit
//! these events, which is all a frontend ever sees.

pub mod event;
pub mod source;
pub mod stall;

pub use self::event::{
    AgentCallDone, AgentSpec, RoundCall, TokenUsage, ToolCallFragment, ToolCallSummary,
    ToolErrorKind, ToolRun,
};
pub use self::source::{AgentChatDelivery, ReplySource};
pub use self::stall::StallAi;
pub use zeroth_model::cancel::CancelToken;
pub use zeroth_model::events::StreamEvent;
