//! [`StallAi`] 的测试：一个卡在阻塞读取里的后端（`docs/input/interrupt.md`）。

use std::time::Duration;

use tokio::sync::mpsc::unbounded_channel;

use super::*;

/// 取消不能把它从阻塞里拽出来——这正是循环必须绕开的“中断延迟”冻结。
const STALL: Duration = Duration::from_millis(200);

#[test]
fn a_cancelled_stall_still_pays_its_whole_wait_when_joined() {
    let (tx, mut rx) = unbounded_channel();
    let cancel = CancelToken::new();
    let started = std::time::Instant::now();
    let handle = StallAi::new(STALL).spawn("hi".to_string(), vec![], vec![], tx, cancel.clone());

    // 立刻中断：卡住的后端不理它，join 只能等满整段卡顿。
    cancel.cancel();
    handle.join().unwrap();

    assert!(
        started.elapsed() >= STALL,
        "join 一个已取消的卡顿后端，必须等满整段卡顿——这正是循环要改用 detached 的原因"
    );
    assert!(
        rx.try_recv().is_err(),
        "阻塞中途被取消的卡顿后端，一个字节都不该流出来"
    );
}

#[test]
fn an_uncancelled_stall_completes_an_ordinary_turn() {
    // 放着不管时它就是一个正常回合，冒烟脚本靠它演练“卡住但没被打断”的回合。
    let (tx, mut rx) = unbounded_channel();
    let handle = StallAi::new(Duration::from_millis(10)).spawn(
        "ping".to_string(),
        vec![],
        vec![],
        tx,
        CancelToken::new(),
    );

    assert!(matches!(rx.blocking_recv(), Some(StreamEvent::Chunk(_)),));
    assert_eq!(rx.blocking_recv(), Some(StreamEvent::StreamDone));
    handle.join().unwrap();
}
