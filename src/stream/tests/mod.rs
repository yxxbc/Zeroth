//! `crate::stream` 的单元测试，按子模块拆分，与实现结构一一对应。
//!
//! 这里的每个文件都是 `crate::stream` 的后代模块，因此仍能像拆分前那
//! 个扁平的 `mod tests` 一样触达接缝内部的私有项。

// 再次 glob 导入（而不是只挑几个符号），让下面的分区模块通过各自的
// `use super::*` 拿到整个 `crate::stream`，私有项也在其中。
use super::*;

mod cancel;
mod dummy;
mod event;
mod gated;
mod scenario;
mod script;
mod source;
mod stall;
mod turns;

/// 只拼接一轮回复里的 `Chunk` 文本，也就是用户可见的正文。
pub(super) fn chunk_text(events: &[StreamEvent]) -> String {
    let mut text = String::new();
    for event in events {
        if let StreamEvent::Chunk(chunk) = event {
            text.push_str(chunk.as_str());
        }
    }
    text
}
