//! 卡死后端的测试替身（`ZEROTH_STALL_MS`，见 `docs/input/interrupt.md`）。

use std::path::PathBuf;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use tokio::sync::mpsc::UnboundedSender;

use zeroth_model::context::ContextMessage;

use crate::stream::{CancelToken, ReplySource, StreamEvent};

/// 仅用于测试的后端，模拟一个**卡在无法中断的阻塞读取里**的真实网络后端。
///
/// 它的线程会一次性睡满 `stall`，期间完全不检查 [`CancelToken`]。睡醒之后才回头
/// 看取消标记：若已被取消就什么都不发，直接结束；否则发一条单词回复并收尾。
///
/// 这正对应真实后端在首 token 之前停顿的样子（卡在 `req.send()` 或第一次 SSE
/// `read`，要等一次 op-timeout 才会醒，参见 `src/llm/openai.rs`），这里用离线、
/// 可复现的方式重现它。因此事件循环**绝不能**在自己的线程上 `join()` 一个已取消
/// 的后端，否则界面会僵住整整一个 stall（即中断延迟那个 bug）。通过
/// `ZEROTH_STALL_MS` 选择，只给 `scripts/smoke.sh` 用，正常运行时不会启用。
/// 另见 `docs/input/interrupt.md`。
#[derive(Debug, Clone, Copy)]
pub struct StallAi {
    stall: Duration,
}

impl StallAi {
    /// 构造一个在停止前无视取消、先卡住 `stall` 的后端。
    #[must_use]
    pub fn new(stall: Duration) -> Self {
        Self { stall }
    }
}

impl ReplySource for StallAi {
    fn spawn(
        &self,
        prompt: String,
        _images: Vec<PathBuf>,
        _context: Vec<ContextMessage>,
        tx: UnboundedSender<StreamEvent>,
        cancel: CancelToken,
    ) -> JoinHandle<()> {
        let stall = self.stall;
        thread::spawn(move || {
            // 一口气睡完 `stall`，刻意不轮询取消标记——这个替身要的就是“线程陷在
            // 阻塞系统调用里”的状态。表现良好的事件循环会取消并脱离我们，界面保持
            // 响应；若它在这里 join 我们，就得实打实等满整个 stall。
            thread::sleep(stall);
            if cancel.is_cancelled() {
                // 阻塞期间已被取消：安静收场，不产出任何事件。
                return;
            }
            let _ = tx.send(StreamEvent::Chunk(format!("Echo: {prompt}")));
            let _ = tx.send(StreamEvent::StreamDone);
        })
    }

    fn model_name(&self) -> String {
        "stall_model".to_string()
    }
}
