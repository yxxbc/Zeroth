//! 事件循环与后端共享的取消信号。
//!
//! 事件循环在退出等时机调用 [`CancelToken::cancel`]，后端则在分块之间轮询
//! [`CancelToken::is_cancelled`]，一旦看到信号就尽快收手。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// 一个廉价、可克隆的取消标志，由事件循环与正在运行的 `ReplySource` 共同持有。
///
/// 语义上它代表“某一次运行”：克隆共享同一个底层原子量，因此任意一处发出
/// 取消，所有副本都会立刻观察到。
#[derive(Debug, Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    /// 新建一个尚未取消的标志。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 是否已经请求过取消。
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    /// 请求取消。幂等，且对每一个克隆可见。
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// 相等性只看**是不是同一面旗**（即彼此互为克隆），而不是两个旗恰好处于
/// 相同状态：一个 token 的意义在于它终止哪一次运行。
impl PartialEq for CancelToken {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for CancelToken {}

#[cfg(test)]
mod tests {
    use super::CancelToken;

    #[test]
    fn fresh_token_is_not_cancelled() {
        assert!(!CancelToken::new().is_cancelled());
        assert!(!CancelToken::default().is_cancelled());
    }

    #[test]
    fn cancel_is_seen_by_every_clone() {
        let flag = CancelToken::new();
        let observer = flag.clone();
        assert!(!observer.is_cancelled());
        flag.cancel();
        assert!(observer.is_cancelled());
    }

    #[test]
    fn cancel_is_idempotent() {
        let flag = CancelToken::new();
        flag.cancel();
        flag.cancel();
        assert!(flag.is_cancelled());
    }

    #[test]
    fn equality_is_identity_of_the_flag() {
        let flag = CancelToken::new();
        let same = flag.clone();
        assert_eq!(flag, same);

        // 两个各自新建、状态相同的旗并不相等。
        let other = CancelToken::new();
        assert_ne!(flag, other);
        other.cancel();
        assert!(!flag.is_cancelled());
        assert_ne!(flag, other);
    }
}
