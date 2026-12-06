use std::path::PathBuf;
use std::sync::Arc;

/// How a context message is labelled on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextRole {
    /// Provider-side instructions. This is reserved for the backend's system
    /// prompt, which always leads the request. TUI notices are bracketed
    /// `user` notes instead, because a few OpenAI-compatible providers refuse
    /// a `system` message that is not first, and the Responses wire lifts
    /// `system`/`developer` into `instructions` with no per-message system
    /// item (`src/llm/responses.rs`).
    System,
    /// A person: typed input, `!` shell runs, bracketed TUI notices.
    User,
    /// The model: reply text, plus any tool calls it asked for.
    Assistant,
    /// The output of a model tool call. It answers the assistant entry whose
    /// `tool_calls` carry the same id ([`ContextMessage::tool_call_id`]) and
    /// is sent as the Chat Completions `role:"tool"` message.
    Tool,
}

impl ContextRole {
    /// The `role` string sent to OpenAI-compatible backends.
    #[must_use]
    pub const fn wire_name(self) -> &'static str {
        const WIRE_NAMES: [&str; 4] = ["system", "user", "assistant", "tool"];
        WIRE_NAMES[self as usize]
    }
}

/// One entry of an assistant message's native `tool_calls`: a tool run the
/// model asked for, replayed on later turns in the provider-native Chat
/// Completions shape (see `docs/architecture/context.md`). `id` links it to the
/// `tool`-role result that follows; `name` is the wire tool name
/// (`bash`/`read`/`write`/`edit`); `arguments` is a JSON object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextToolCall {
    pub name: String,
    pub arguments: String,
    pub id: String,
}

impl ContextToolCall {
    /// Build a call from its id, wire name, and JSON arguments.
    #[must_use]
    pub fn new(
        call_id: impl Into<String>,
        tool_name: impl Into<String>,
        args: impl Into<String>,
    ) -> Self {
        Self {
            name: tool_name.into(),
            arguments: args.into(),
            id: call_id.into(),
        }
    }
}

/// A raw window message. It carries the role it is sent as; the text itself
/// (verbatim content, a `$ command` transcript, or a bracketed notice); the
/// temp-file paths behind a user message's Ctrl+V images, which a vision
/// backend re-encodes every turn (`docs/input/image-paste.md`); the native
/// `tool_calls` of an assistant entry; and, for a `tool` entry, the id of the
/// call being answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextMessage {
    pub role: ContextRole,
    pub text: String,
    pub images: Vec<PathBuf>,
    /// Calls this assistant entry requested. Only an
    /// [`ContextRole::Assistant`] entry sets these, and its content may be
    /// empty when it does.
    pub tool_calls: Vec<ContextToolCall>,
    /// The answered call id, set only on a [`ContextRole::Tool`] entry.
    pub tool_call_id: Option<String>,
}

impl ContextMessage {
    /// The shared skeleton: the role and text filled in, every optional part
    /// left empty.
    fn bare(role: ContextRole, text: String) -> Self {
        Self {
            role,
            text,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }
    }

    /// A message with no images and no tool traffic.
    #[must_use]
    pub fn new(role: ContextRole, text: impl Into<String>) -> Self {
        Self::bare(role, text.into())
    }

    /// An assistant entry whose content may be empty because it consists
    /// mostly of native tool calls.
    #[must_use]
    pub fn assistant_tool_calls(text: impl Into<String>, tool_calls: Vec<ContextToolCall>) -> Self {
        Self {
            tool_calls,
            ..Self::bare(ContextRole::Assistant, text.into())
        }
    }

    /// A tool result answering call `id`.
    #[must_use]
    pub fn tool_result(id: impl Into<String>, output: impl Into<String>) -> Self {
        Self {
            tool_call_id: Some(id.into()),
            ..Self::bare(ContextRole::Tool, output.into())
        }
    }
}

/// A tool offered to the model on the next request. `schema` is kept exactly
/// as the client serializes it, which is what the page uses to count the
/// tool's slice of the window. The client's shape is Chat Completions; wires
/// that translate it (Anthropic, Responses, Ollama) reframe the same fields
/// and differ by a few tokens.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ToolDefinition {
    /// The name the model calls the tool by (`bash`, `web_search`).
    pub name: String,
    /// The entire `{"type":"function",…}` Chat Completions entry, as JSON.
    pub schema: String,
}

impl ToolDefinition {
    /// Convert one Chat Completions tool spec — an entry of a client's
    /// `tools` array, shaped `{"type":"function","function":{"name":…}}`.
    #[must_use]
    pub fn from_spec(spec: &serde_json::Value) -> Self {
        let name = spec["function"]["name"].as_str().unwrap_or_default();
        Self {
            name: name.to_string(),
            schema: spec.to_string(),
        }
    }

    /// Convert a whole spec set, keeping its order.
    #[must_use]
    pub fn from_specs(specs: &[serde_json::Value]) -> Arc<[Self]> {
        specs.iter().map(Self::from_spec).collect()
    }
}
