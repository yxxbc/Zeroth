//! Host-injected session facts: the model/cwd label, the local UTC offset and
//! the wall-clock function. Pure state; the boundary fills it at startup.

use super::*;

/// Values only the I/O boundary can know.
#[derive(Debug, Default)]
pub struct HostState {
    pub session: Option<SessionInfo>,
    pub local_offset: Option<fn(i64) -> i32>,
    pub clock: Option<fn() -> String>,
}
