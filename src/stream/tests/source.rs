//! [`ReplySource`] 接缝本身：每个后端都必须遵守的契约。

use std::path::PathBuf;
use std::thread::{self, JoinHandle};

use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::context::ContextMessage;

use super::*;

/// 带一个固定系统提示的后端，用来检验 trait 的默认实现。
struct Fixed;

impl ReplySource for Fixed {
    fn spawn(
        &self,
        _prompt: String,
        _images: Vec<PathBuf>,
        _context: Vec<ContextMessage>,
        _tx: UnboundedSender<StreamEvent>,
        _cancel: CancelToken,
    ) -> JoinHandle<()> {
        thread::spawn(|| {})
    }

    fn model_name(&self) -> String {
        "fixed".to_owned()
    }

    fn system_prompt(&self) -> Option<String> {
        Some("base".to_owned())
    }
}

/// 启动后立即报错的后端，用来检验错误事件能穿过接缝。
struct Failing;

impl ReplySource for Failing {
    fn spawn(
        &self,
        _prompt: String,
        _images: Vec<PathBuf>,
        _context: Vec<ContextMessage>,
        tx: UnboundedSender<StreamEvent>,
        _cancel: CancelToken,
    ) -> JoinHandle<()> {
        thread::spawn(move || {
            let _ = tx.send(StreamEvent::Error("backend exploded".to_string()));
        })
    }

    fn model_name(&self) -> String {
        "failing".to_owned()
    }
}

#[test]
fn agent_system_prompt_defaults_to_the_backends_own_prompt() {
    // 没有独立子代理提示的后端，会把自己的提示原样交给被启动的代理：
    // trait 默认如此，dummy 的 None 也不例外。只有 `LlmBackend` 会覆盖
    // 成带 note 后缀的版本。
    assert_eq!(
        Fixed.agent_system_prompt("general-purpose").as_deref(),
        Some("base")
    );
    assert!(
        DummyAi::new()
            .agent_system_prompt("general-purpose")
            .is_none()
    );
}

#[test]
fn a_reply_source_can_report_an_error() {
    // 后端故障由 trait 与协议本身承载，不需要 dummy 的任何专属机制。
    let (tx, mut rx) = unbounded_channel();
    Failing
        .spawn("x".to_string(), vec![], vec![], tx, CancelToken::new())
        .join()
        .unwrap();
    assert_eq!(
        rx.blocking_recv().unwrap(),
        StreamEvent::Error("backend exploded".to_string())
    );
}
