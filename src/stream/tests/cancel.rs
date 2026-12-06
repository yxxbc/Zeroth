//! [`CancelToken`]: a stop flag shared by cloning.

use super::*;

/// Whether the token has been told to stop.
fn stopped(token: &CancelToken) -> bool {
    token.is_cancelled()
}

#[test]
fn a_new_token_is_live_and_cancelling_latches() {
    // Fresh is live; once cancelled it stays cancelled — there is no reset.
    let token = CancelToken::new();
    assert!(!stopped(&token), "a fresh token has not been stopped");
    token.cancel();
    assert!(stopped(&token), "cancel() latches");
}

#[test]
fn clones_see_one_flag() {
    // A clone holds the same flag, so cancelling either side is visible on the
    // other.
    let original = CancelToken::new();
    let mirror = original.clone();
    original.cancel();
    assert!(stopped(&mirror), "a clone observes the cancellation");
}
