//! The sealed kernel of Zeroth.
//!
//! The reply protocol, the context assembly, the model-call loop and the
//! policy it enforces: permissions, hooks, skills, subagents, background
//! shells and the pty sessions a tool runs in. Nothing here names the app
//! state machine, a terminal or a frontend; a client calls in, and the run
//! reports back on its own channel.

pub mod agent;
pub use zeroth_tools_memory as agent_memory;
pub mod agent_tools;
pub mod agents;
pub mod approval;
pub use zeroth_tools_ask as ask;
pub use zeroth_tools_tasks as task;
pub mod ask_gate;
pub mod backend;
pub use zeroth_runtime::background;
pub mod checkpoint;
pub mod classifier;
pub mod compact_retry;
pub use zeroth_context as context;
pub mod context_usage;
pub mod exec;
pub mod hooks;
pub mod permission;
pub use zeroth_runtime::pty;
pub mod secret_exec;
pub mod session;
pub use zeroth_tools_skill::{skill, skills};
pub mod skill_history;
pub mod stream;
pub mod subagent;
pub mod subagents;
pub use zeroth_runtime::subprocess;
#[cfg(feature = "web-tools")]
pub use zeroth_tools_web::web_exec;
pub mod wire_history;
