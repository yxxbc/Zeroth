//! 派生测试共用的历史夹具。
//!
//! 每个夹具只构造**一种**历史条目，参数保持最少，好让测试读起来就是它
//! 断言的那件事：一条用户消息、一次工具调用、一次被拒的调用、一个并行批次
//! 里的调用、一个压缩标记、一次带记录参数（或记录坏了）的调用。

use zeroth_model::tools::{ToolCall, ToolStatus};
use zeroth_model::types::{HistoryItem, Message, Role};

use crate::TextOrigin;
use crate::derive::{context_messages, context_messages_with_origins};

pub(crate) fn message(role: Role, text: &str) -> HistoryItem {
        HistoryItem::Message(Message {
            role,
            text: text.to_string(),
            timestamp: String::new(),
            images: Vec::new(),
        })
    }

pub(crate) fn tool(name: &str, args: &str, output: &str, status: ToolStatus, shell: bool) -> HistoryItem {
        HistoryItem::Tool(ToolCall {
            name: name.to_string(),
            args: args.to_string(),
            status,
            output: output.to_string(),
            timestamp: String::new(),
            shell,
            truncated: false,
            context_output: None,
            arguments: None,
            approval_note: None,
            batch: None,
            call_id: None,
            position: None,
            run: zeroth_model::events::ToolRun::default(),
        })
    }

pub(crate) fn rejected_tool(name: &str, args: &str, display: &str, result: &str) -> HistoryItem {
        HistoryItem::Tool(ToolCall {
            name: name.to_string(),
            args: args.to_string(),
            status: ToolStatus::Failed,
            output: display.to_string(),
            timestamp: String::new(),
            shell: false,
            truncated: false,
            context_output: Some(result.to_string()),
            arguments: None,
            approval_note: None,
            batch: None,
            call_id: None,
            position: None,
            run: zeroth_model::events::ToolRun::default(),
        })
    }

pub(crate) fn batched(name: &str, args: &str, output: &str, batch: u64, call_id: &str) -> HistoryItem {
        let HistoryItem::Tool(mut call) = tool(name, args, output, ToolStatus::Ok, false) else {
            unreachable!("tool() builds a tool item");
        };
        call.batch = Some(batch);
        call.call_id = Some(call_id.to_string());
        HistoryItem::Tool(call)
    }

pub(crate) fn compaction(summary: &str) -> HistoryItem {
        HistoryItem::Compaction(zeroth_model::types::Compaction {
            summary: summary.to_string(),
            timestamp: String::new(),
            before: 0,
            after: 0,
            auto: false,
            secs: 0,
        })
    }

pub(crate) fn named(history: &[HistoryItem]) -> Vec<(usize, String, TextOrigin)> {
        let (messages, origins) = context_messages_with_origins(history);
        assert_eq!(
            messages,
            context_messages(history),
            "the derivation is untouched"
        );
        origins
            .iter()
            .map(|segment| {
                let text = messages[segment.message].text[segment.range.clone()].to_string();
                (segment.message, text, segment.origin)
            })
            .collect()
    }

pub(crate) fn tool_with_arguments(name: &str, args: &str, arguments: &str, output: &str) -> HistoryItem {
        let HistoryItem::Tool(mut call) = tool(name, args, output, ToolStatus::Ok, false) else {
            unreachable!()
        };
        call.arguments = Some(arguments.to_string());
        HistoryItem::Tool(call)
    }
