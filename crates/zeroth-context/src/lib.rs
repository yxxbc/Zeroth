//! 每个会话的 LLM 对话上下文（`docs/architecture/context.md`）。
//!
//! 真实后端每回合都要拿到**整份**对话，否则模型就丢了上下文。这里从
//! `App::history` 派生出那份原始消息表——`App::history` 是 TUI 唯一的事实来源，
//! `/clear`、Esc-Esc 回溯、中断回滚、`/resume` 载入之后它都是对的，于是上下文
//! 永远不可能和用户看到的东西分叉。每一类历史条目都有对应：用户与助手文本原样
//! 重放（含图片占位符）、模型的工具调用按 **provider 原生**形状（一条 assistant
//! `tool_calls` 配上 `tool` 角色的结果，与在线回合流出来的协议同一个）、`!`
//! 命令回放成自然的 `$ command` 记录、错误与系统通知变成方括号的用户角色注记。
//!
//! 纯函数、可单测；派生在边界处、每次 `ReplySource::spawn` 之前跑。
//!
//! 模块划分（内部模块，公开面只经下面的重导出）：
//!
//! - `derive` —— 公开入口，把历史折成消息列表；
//! - `calls` —— 一轮工具调用按 wire 原样回放；
//! - `items` —— 不带调用的条目（文本、通知、`!` 命令）；
//! - `origins` —— 用户文本的来源记账，供 `/context` 拆分；
//! - `compaction` —— `/compact` 的预算与摘要桥。

pub mod agents;

#[cfg(test)]
mod test_support;

mod calls;
mod compaction;
mod derive;
mod items;
mod origins;

pub use zeroth_model::context::{ContextMessage, ContextRole, ContextToolCall};
pub use zeroth_model::types::wire_tool_name;

pub use derive::{
    context_messages, context_messages_behind, context_messages_full, context_messages_with,
    context_messages_with_origins, derives_conversation,
};
pub use origins::{MERGE_SEPARATOR, TextOrigin, TextSegment};

/// 压缩提示词本身，`prompts/compact_prompt.md` 原样内嵌。
pub const SUMMARIZATION_PROMPT: &str = include_str!("../../../prompts/compact_prompt.md");

/// 摘要桥的前缀：压缩后的摘要以它开头，好让模型知道那是一份总结而不是
/// 用户说的话。
pub const SUMMARY_PREFIX: &str = include_str!("../../../prompts/compact_summary_prefix.md");
