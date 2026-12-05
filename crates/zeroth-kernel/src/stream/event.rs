//! The reply protocol: what a backend sends the event loop.
//!
//! `StreamEvent` and its payload types are the whole wire between a
//! [`ReplySource`](crate::stream::ReplySource) and the app — plain data with no I/O, so
//! a real backend, the offline dummy and the tests all speak the same language.

pub use zeroth_model::events::{
    AgentCallDone, AgentSpec, RoundCall, TokenUsage, ToolCallFragment, ToolCallSummary,
    ToolErrorKind, ToolRun,
};
