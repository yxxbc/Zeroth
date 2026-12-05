use std::path::PathBuf;
use std::sync::Arc;

/// The wire role a context message is sent as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextRole {
    /// The provider-side instructions — only ever the backend's system
    /// prompt, at the front of the request. TUI notices ride as bracketed
    /// `user` notes instead: some OpenAI-compatible providers reject a
    /// `system` role that is not the leading message, and the Responses wire
    /// has no per-message system item at all — it hoists `system`/`developer`
    /// into `instructions` (`src/llm/responses.rs`).
    System,
    /// The human: typed messages, `!` shell runs, and bracketed TUI notices.
    User,
    /// The model: reply text and the tool calls it requested.
    Assistant,
    /// A tool result — the output of a model tool call, paired back to its
    /// assistant `tool_calls` entry by [`ContextMessage::tool_call_id`]. The
    /// Chat Completions `role:"tool"` message.
    Tool,
}

impl ContextRole {
    /// The OpenAI-compatible `role` string.
    #[must_use]
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::Tool => "tool",
        }
    }
}

/// One entry of an assistant message's native `tool_calls` array: the model's
/// request to run a tool, replayed on later turns in the provider-native Chat
/// Completions shape (see `docs/architecture/context.md`). `id` pairs it to the following
/// `tool`-role result; `name` is the wire tool name (`bash`/`read`/`write`/
/// `edit`); `arguments` is a JSON argument object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

impl ContextToolCall {
    /// A tool call with the given id, wire name, and JSON arguments.
    #[must_use]
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        arguments: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            arguments: arguments.into(),
        }
    }
}

/// One raw message of the context window: the role it is sent as, the raw text
/// (verbatim user/assistant content, a `$ command` shell transcript, or a
/// bracketed notice), the temp-file paths of a user message's Ctrl+V image
/// attachments (a vision backend re-encodes them each turn; see
/// `docs/input/image-paste.md`), the native `tool_calls` an assistant entry requested,
/// and — on a `tool`-role entry — the id of the call it answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextMessage {
    pub role: ContextRole,
    pub text: String,
    pub images: Vec<PathBuf>,
    /// The native tool calls this assistant entry requested — non-empty only on
    /// an [`ContextRole::Assistant`] entry (its `content` may then be empty).
    pub tool_calls: Vec<ContextToolCall>,
    /// The call id a [`ContextRole::Tool`] result answers — `Some` only on a
    /// tool entry.
    pub tool_call_id: Option<String>,
}

impl ContextMessage {
    /// A plain (imageless, tool-less) context message.
    #[must_use]
    pub fn new(role: ContextRole, text: impl Into<String>) -> Self {
        Self {
            role,
            text: text.into(),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }
    }

    /// An assistant entry carrying native tool calls (its `text`/content may be
    /// empty when the model only called tools).
    #[must_use]
    pub fn assistant_tool_calls(text: impl Into<String>, tool_calls: Vec<ContextToolCall>) -> Self {
        Self {
            role: ContextRole::Assistant,
            text: text.into(),
            images: Vec::new(),
            tool_calls,
            tool_call_id: None,
        }
    }

    /// A `tool`-role result answering the call `id`.
    #[must_use]
    pub fn tool_result(id: impl Into<String>, output: impl Into<String>) -> Self {
        Self {
            role: ContextRole::Tool,
            text: output.into(),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: Some(id.into()),
        }
    }
}

/// One tool the next request offers the model: its wire name and its schema
/// serialized exactly as the client keeps it — what the page counts a tool's
/// share of the window from. The client keeps the chat-completions shape; a
/// wire that translates it (Anthropic, Responses, Ollama) frames the same
/// fields its own way, a few tokens either side.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ToolDefinition {
    /// The wire name the model calls it by (`bash`, `web_search`).
    pub name: String,
    /// The whole Chat Completions `{"type":"function",…}` entry, as JSON.
    pub schema: String,
}

impl ToolDefinition {
    /// The definition of one Chat Completions tool spec — the
    /// `{"type":"function","function":{"name":…}}` entry a client's `tools`
    /// array holds.
    #[must_use]
    pub fn from_spec(spec: &serde_json::Value) -> Self {
        Self {
            name: spec["function"]["name"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
            schema: spec.to_string(),
        }
    }

    /// The definitions of a whole spec set, in its order.
    #[must_use]
    pub fn from_specs(specs: &[serde_json::Value]) -> Arc<[Self]> {
        specs.iter().map(Self::from_spec).collect()
    }
}
