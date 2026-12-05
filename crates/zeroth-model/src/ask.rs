use std::time::Duration;

use serde::Deserialize;

/// How long a question waits on an idle user before it resolves unanswered
/// (`docs/tools/ask.md`). The clock restarts on every key press; ten minutes
/// covers a short break, past it the user is away.
pub const DEFAULT_ASK_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// One choice of a question: the short `label` the user picks, the dim
/// `description` under it, and an optional `preview` — content rendered in the
/// side-by-side panel while the option is focused (a code snippet, a mockup).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AskOption {
    pub label: String,
    pub description: String,
    #[serde(default)]
    pub preview: Option<String>,
}

/// One question of an [`AskRequest`]: the full `question` text, the short
/// `header` chip naming its tab, its 2–4 [`AskOption`]s, and whether several
/// may be picked (`multiSelect` on the wire).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AskQuestion {
    pub question: String,
    pub header: String,
    pub options: Vec<AskOption>,
    #[serde(default, rename = "multiSelect")]
    pub multi_select: bool,
}

impl AskQuestion {
    /// Whether any option carries a preview — the question then renders the
    /// side-by-side panel and offers the `n` notes field (`docs/tools/ask.md`).
    #[must_use]
    pub fn has_previews(&self) -> bool {
        self.options.iter().any(|o| o.preview.is_some())
    }
}

/// One pending `AskUserQuestion` call: the gate id it resolves under and the
/// questions the modal shows. Built by the tool thread
/// (`crate::llm::ask::ask_user`) and carried to the loop on
/// `stream::StreamEvent::AskUser`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskRequest {
    /// The gate id this request is resolved by (`AskGate::next_id`).
    pub id: String,
    pub questions: Vec<AskQuestion>,
}

/// What the user decided, handed back to the blocked tool thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AskDecision {
    /// The answered questions, in question order (an unanswered question of a
    /// partial submission simply isn't in the list).
    Submitted(Vec<AskAnswer>),
    /// Esc (or the Submit page's `Cancel`): no answers; the model is told to
    /// stop and wait.
    Declined,
    /// The `Chat about this` row: the user wants to discuss the questions
    /// before deciding; the model is told to stop and wait for their message.
    Chat,
    /// Nobody answered: the user was idle for `after` while the question
    /// waited, so the boundary's clock resolved it (`DEFAULT_ASK_TIMEOUT`).
    /// `answers` holds whatever the user had already answered (in question
    /// order, often none); the model is told the user is away and to keep
    /// working on its own judgment.
    TimedOut {
        answers: Vec<AskAnswer>,
        after: Duration,
    },
}

/// One answered question: the question text (the `answers` object's key), the
/// chosen labels (a custom "Other" text is just another label), and the
/// optional annotations — free-text `notes` and the selected option's
/// `preview` — a preview question collects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskAnswer {
    pub question: String,
    pub labels: Vec<String>,
    pub notes: Option<String>,
    pub preview: Option<String>,
}
