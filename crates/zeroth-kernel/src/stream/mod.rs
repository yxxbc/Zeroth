//! The backend seam: the reply protocol and the [`ReplySource`] trait.
//!
//! A frontend depends on **this module's seam only** — never on a concrete
//! backend — so swapping in a real model is one `let backend = …;` line (see
//! `docs/design.md`). Everything a backend must speak is here; everything a
//! backend *is* lives behind the trait, outside this crate.
//!
//! One module per area, like `app/` and `ui/` (see `docs/architecture/module-layout.md`):
//!
//! - `event`  — [`StreamEvent`] and its payloads: the whole wire format.
//! - `source` — [`ReplySource`], the trait a backend implements.
//! - `cancel` — [`CancelToken`], the shared stop flag a backend polls.
//! - `stall`  — [`StallAi`], the wedged-backend test double
//!   (`docs/input/interrupt.md`).
//!
//! The real backends live outside this crate (`zeroth-providers`), as does the
//! offline demo (`zeroth::stream::dummy`); both implement the same trait and
//! speak the same events.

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
