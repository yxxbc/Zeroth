//! The provider gateway of Zeroth.
//!
//! One adapter per wire (Chat Completions, Responses, Anthropic Messages, Ollama
//! native, Cloud Code and the vendor bridges), the model catalog, the credential
//! stores, the retry and connectivity policy, and the reasoning/thinking
//! schedule each provider needs. The kernel keeps the trait they implement;
//! the tools keep their schemas. Nothing here names the app, a terminal or a
//! frontend.

pub mod advice;
pub mod anthropic;
pub mod auth;
pub mod body;
pub mod cache;
pub mod chat_reasoning;
pub mod config;
pub mod keystore;
pub mod local;
pub mod models;
pub mod ollama;
pub mod openai;
pub mod opencode;
pub mod reasoning;
pub mod responses;
pub mod retry;
pub mod route;
pub mod service_tier;
pub mod settings;
pub mod thinking;
pub mod tool_arguments;
pub mod util;
pub mod wire;

pub use crate::wire::{
    CacheControl, ChatMessage, ContentPart, LlmError, MessageContent, ToolCallSpec,
};

pub type Result<T> = std::result::Result<T, LlmError>;
