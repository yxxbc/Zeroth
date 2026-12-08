//! Unit tests for [`crate::app`], one module per area of the app.
//!
//! Each file below sits inside `crate::app`, which is what lets the tests
//! touch `App`'s private state just as the former flat `mod tests` did.

// Re-exported rather than merely imported: the area modules reach everything
// in `crate::app`, private items included, through their own `use super::*`.
pub(super) use super::*;

// Ctrl+T thinking mode — docs/providers/reasoning.md
use zeroth_model::catalog::{ReasoningEffort, ServiceTier, SpeedState};

mod agent;
mod ask;
mod background;
mod backtrack;
mod commands;
mod compact;
mod composer;
mod config_review;
mod context_usage;
mod donate;
mod drafts;
mod export;
mod file_picker;
mod hooks_menu;
mod input_history;
mod keys;
mod login;
mod looping;
mod model_picker;
mod permission;
mod queue;
mod reasoning;
mod resume;
mod secrets;
mod sessions;
mod settings;
mod skill_picker;
mod skills_menu;
mod spinner;
mod tasks;
mod theme;
mod tips;
mod tool_group;
mod tools;
mod turn;
mod types;
mod views;

pub(super) fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

/// The role of every `Message` item in the history, in order. Summaries and
/// tool records are left out.
pub(super) fn roles(app: &App) -> Vec<Role> {
    let mut roles = Vec::new();
    for item in &app.conversation.history {
        if let HistoryItem::Message(message) = item {
            roles.push(message.role);
        }
    }
    roles
}

/// The `Message` stored at history position `i`; panics when that item is of
/// another kind.
pub(super) fn message_at(app: &App, i: usize) -> &Message {
    let item = &app.conversation.history[i];
    let HistoryItem::Message(message) = item else {
        panic!("history[{i}] is not a message");
    };
    message
}

// ↑/↓ shell-style recall — docs/input/input-history.md

/// Enters `text` and presses Enter through the real key path, so the input is
/// recorded.
pub(super) fn submit(app: &mut App, text: &str) {
    app.editor.input = TextArea::from_text(text);
    let action = app.on_key(key(KeyCode::Enter));
    assert_eq!(action, Action::Submit(text.to_owned()));
}

/// A file match with an unset score, for the file-picker tests.
pub(super) fn fm(path: &str) -> FileMatch {
    FileMatch {
        score: 0,
        path: path.to_owned(),
    }
}

/// A three-way parallel batch, written as the header `name`/`args` pairs.
pub(super) fn ping_batch() -> Vec<ToolCallSummary> {
    let mut batch = Vec::new();
    for command in ["ping google.com", "ping facebook.com", "ping x.com"] {
        batch.push(ToolCallSummary {
            call_id: None,
            name: "Bash".into(),
            args: command.into(),
        });
    }
    batch
}

// tool-output view (Ctrl+O)

pub(super) fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

// message queue — docs/input/queue.md

/// Ctrl+Enter sends at once (`docs/ui/redesign.md` §1.13).
pub(super) fn ctrl_enter() -> KeyEvent {
    KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL)
}

pub(super) fn alt(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::ALT)
}

/// A queued batch of texts carrying no attachments — the shape most queue
/// tests use.
pub(super) fn batch(texts: &[&str]) -> QueuedTurn {
    QueuedTurn::Messages {
        images: Vec::new(),
        texts: texts.iter().map(|text| (*text).to_owned()).collect(),
    }
}

// slash-command palette

pub(super) fn type_str(app: &mut App, s: &str) {
    for character in s.chars() {
        app.on_key(key(KeyCode::Char(character)));
    }
}

// auto-compact and the context gauge — docs/architecture/compact.md

pub(super) fn usage_of(total_input: u64, output: u64) -> zeroth_kernel::stream::TokenUsage {
    zeroth_kernel::stream::TokenUsage {
        output,
        cached: 0,
        cache_write: 0,
        input: total_input,
        ..zeroth_kernel::stream::TokenUsage::default()
    }
}

// timestamps, shown only in Ctrl+O — docs/ui/timestamps.md

/// A fixed clock reading, keeping timestamp tests deterministic.
pub(super) const STAMP: &str = "2026-06-09 02:32:05 PM";

// Ctrl+R history search: InputHistory::search / entry / resume_at

/// An `InputHistory` holding `texts`, oldest first.
pub(super) fn history_of(texts: &[&str]) -> InputHistory {
    texts
        .iter()
        .fold(InputHistory::default(), |mut history, text| {
            history.record(text);
            history
        })
}

// Ctrl+R history search over `App` (docs/input/history-search.md —
// HistorySearchSession in chat_composer/history_search.rs)

/// An app into which every entry of `texts` has been submitted as its own
/// turn, with the composer left empty.
pub(super) fn searchable_app(texts: &[&str]) -> App {
    let mut app = App::new();
    texts.iter().for_each(|text| submit(&mut app, text));
    app
}

/// Feeds `text` into the open search query key by key.
pub(super) fn type_query(app: &mut App, text: &str) {
    type_str(app, text);
}

// Esc-Esc backtrack, editing an earlier message — docs/input/backtrack.md

/// Plays a complete exchange (user, assistant reply, summary) so the app is
/// idle again, the state a finished real turn leaves behind.
pub(super) fn exchange(app: &mut App, user: &str, reply: &str) {
    app.record_user_message(user);
    app.begin_stream();
    app.push_chunk(reply);
    app.finish_stream();
    app.end_turn(1);
}

// /resume session picker — docs/state/resume.md

pub(super) fn summary(path: &str, preview: &str) -> zeroth_kernel::session::SessionSummary {
    zeroth_kernel::session::SessionSummary {
        preview: preview.into(),
        path: PathBuf::from(path),
        cwd: "/repo".into(),
        updated_secs: 300,
        created_secs: 300,
        cwd_exists: true,
        ..Default::default()
    }
}

/// An app whose picker is open over one session for each `(path, preview)`
/// pair; every session records `/repo` as its cwd.
pub(super) fn picker_app(sessions: &[(&str, &str)]) -> App {
    let mut app = App::new();
    let entries = sessions
        .iter()
        .map(|(path, preview)| summary(path, preview))
        .collect();
    app.open_resume_picker(entries, "/repo".into());
    app
}

/// Types `text` into the composer, one key at a time.
pub(super) fn type_chars(app: &mut App, text: &str) {
    type_str(app, text);
}

// /model picker — docs/providers/llm.md

pub(super) fn model(id: &str, provider: &str, name: &str) -> ModelEntry {
    ModelEntry {
        display_name: name.into(),
        id: id.into(),
        provider: provider.into(),
        reasoning: None,
        vision: None,
        context: None,
        max_output: None,
        service_tiers: Vec::new(),
    }
}

/// An app with the model picker already loaded over `models`, whose first
/// entry is marked active.
pub(super) fn model_app(models: &[ModelEntry]) -> App {
    let mut app = App::new();
    let active = match models.first() {
        Some(entry) => entry.id.clone(),
        None => String::new(),
    };
    app.open_model_picker(active);
    app.set_models(models.to_vec());
    app
}

pub(super) fn sample_models() -> Vec<ModelEntry> {
    vec![
        model(
            "anthropic/claude-3.5-haiku",
            "openrouter",
            "Anthropic: Claude 3.5 Haiku",
        ),
        model(
            "anthropic/claude-fable-5",
            "openrouter",
            "Anthropic: Claude Fable 5",
        ),
        model(
            "moonshotai/kimi-k2.6",
            "openrouter",
            "MoonshotAI: Kimi K2.6",
        ),
    ]
}

/// The usual support shape: a low/medium/high ladder that can be disabled.
pub(super) fn trio_support() -> ReasoningSupport {
    ReasoningSupport {
        default_effort: None,
        can_disable: true,
        efforts: vec![
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
    }
}

pub(super) fn backtab() -> KeyEvent {
    key(KeyCode::BackTab)
}

// The `/login` API-key onboarding flow — docs/providers/llm.md

pub(super) fn sample_choices() -> Vec<ProviderChoice> {
    [
        ("a0_venice", "Agent Zero API", "A0_VENICE_API_KEY", false),
        ("openrouter", "OpenRouter", "OPENROUTER_API_KEY", true),
        ("together", "Together AI", "TOGETHER_API_KEY", false),
    ]
    .into_iter()
    .map(|(id, name, env_var, configured)| ProviderChoice {
        id: id.into(),
        name: name.into(),
        env_var: env_var.into(),
        configured,
        description: String::new(),
        key_url: String::new(),
    })
    .collect()
}

/// The local server rows the boundary injects
/// (`docs/providers/local-models.md`): LM Studio (never configured), Ollama
/// (pointed at a machine on the network) — each storing its address under its
/// own variable — and a vLLM server pinned by the user's provider block, so
/// nothing needs saving.
pub(super) fn sample_locals() -> Vec<LocalChoice> {
    [
        (
            "lmstudio",
            "LM Studio",
            "Open models running in LM Studio.",
            "https://lmstudio.ai/download",
            false,
            Some("LMSTUDIO_HOST"),
            "http://127.0.0.1:1234",
            "LM_API_TOKEN",
        ),
        (
            "ollama",
            "Ollama",
            "Open models running locally.",
            "https://ollama.com/download",
            true,
            Some("OLLAMA_HOST"),
            "gpu-box:11434",
            "OLLAMA_HOST_API_KEY",
        ),
        (
            "vllm",
            "vLLM",
            "",
            "",
            true,
            None,
            "http://localhost:8000/v1",
            "VLLM_API_KEY",
        ),
    ]
    .into_iter()
    .map(
        |(id, name, description, install_url, configured, host_env, host, token_env)| LocalChoice {
            id: id.into(),
            name: name.into(),
            description: description.into(),
            install_url: install_url.into(),
            configured,
            host_env: host_env.map(Into::into),
            host: host.into(),
            token_env: token_env.into(),
        },
    )
    .collect()
}

/// Takes the flow to the local server list, the second row of the method
/// step.
pub(super) fn local_app() -> App {
    let mut app = login_app();
    // Move to "Sign in with a local model".
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Enter));
    let step = app.overlays.key_onboarding.as_ref().unwrap().step;
    assert_eq!(step, KeyStep::Local);
    app
}

/// Takes the flow to the server page of the local choice `id`.
pub(super) fn server_app(id: &str) -> App {
    let mut app = local_app();
    let position = app
        .overlays
        .key_onboarding
        .as_ref()
        .unwrap()
        .local_matches()
        .iter()
        .position(|local| local.id == id)
        .unwrap();
    app.overlays.key_onboarding.as_mut().unwrap().selected = position;
    app.on_key(key(KeyCode::Enter));
    let step = app.overlays.key_onboarding.as_ref().unwrap().step;
    assert_eq!(step, KeyStep::Server);
    app
}

/// The server page's state, for assertions.
pub(super) fn server_page(app: &App) -> &ServerPage {
    app.overlays
        .key_onboarding
        .as_ref()
        .and_then(|onboarding| onboarding.server.as_ref())
        .expect("the server page should be open")
}

pub(super) fn login_app() -> App {
    let mut app = App::new();
    app.open_key_onboarding(sample_choices(), sample_locals(), "~/.zeroth/.env");
    app
}

/// Takes the flow to the API-key provider list, one step below the method
/// choice.
pub(super) fn provider_app() -> App {
    let mut app = login_app();
    // "Sign in with an API key" sits first in the list now.
    app.on_key(key(KeyCode::Enter));
    let step = app.overlays.key_onboarding.as_ref().unwrap().step;
    assert_eq!(step, KeyStep::Provider);
    app
}

/// Takes the flow to the key-entry step for the provider `provider_id`.
pub(super) fn key_app(provider_id: &str) -> App {
    let mut app = provider_app();
    let position = sample_choices()
        .iter()
        .position(|provider| provider.id == provider_id)
        .unwrap();
    {
        let onboarding = app.overlays.key_onboarding.as_mut().unwrap();
        let chosen = onboarding
            .matches()
            .iter()
            .position(|provider| provider.id == provider_id)
            .unwrap();
        onboarding.selected = chosen;
    }
    app.on_key(key(KeyCode::Enter));
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    assert_eq!(onboarding.step, KeyStep::Key);
    assert_eq!(onboarding.chosen, Some(position));
    app
}

// background shells — docs/tools/background.md

/// An app with one registered running shell per command, for the manager
/// tests.
pub(super) fn app_with_shells(commands: &[&str]) -> App {
    let mut app = App::new();
    for (i, command) in commands.iter().enumerate() {
        let id = format!("bash_{}", i + 1);
        app.bg_started(&id, command, None, true, None);
    }
    app
}

// The Agent tool — docs/agents/agent-tool.md

/// A two-agent batch announcement shaped like the dummy demo's.
pub(super) fn agent_specs(background: bool) -> Vec<AgentSpec> {
    let spec = |id: &str, description: &str, prompt: &str| AgentSpec {
        description: description.to_owned(),
        id: id.to_owned(),
        agent_type: zeroth_kernel::agents::GENERAL_PURPOSE.to_owned(),
        prompt: prompt.to_owned(),
        background,
        call_id: None,
        arguments: None,
    };
    let weather = |id: &str, city: &str| {
        spec(
            id,
            &format!("Fetch {city} weather"),
            &format!("What is the weather in {city}?"),
        )
    };
    vec![weather("a1", "Warsaw"), weather("a2", "Manila")]
}
