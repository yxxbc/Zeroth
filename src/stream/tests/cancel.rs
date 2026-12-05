//! [`CancelToken`]：被克隆共享的停止标志。

use super::*;

#[test]
fn cancel_token_starts_uncancelled_and_latches() {
    // 新建时未取消；取消一旦发生就锁住，不会自行回退。
    let token = CancelToken::new();
    assert!(!token.is_cancelled());
    token.cancel();
    assert!(token.is_cancelled());
}

#[test]
fn cancel_token_clone_shares_the_same_flag() {
    // 克隆与原值共享同一个标志位，任一端取消，另一端都能看见。
    let original = CancelToken::new();
    let mirror = original.clone();
    original.cancel();
    assert!(mirror.is_cancelled(), "a clone observes the cancellation");
}
