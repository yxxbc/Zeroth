//! 将 Swift 的会话数据交给同一套 Rust 上下文与传输边界。
use std::sync::Arc;
use zeroth_ios_chat as chat;
use zeroth_model::cancel::CancelToken;

#[derive(uniffi::Enum)]
pub enum LiveAttachment {
    Text { name: String, content: String },
    Jpeg { name: String, bytes: Vec<u8> },
    Png { name: String, bytes: Vec<u8> },
}

impl From<LiveAttachment> for chat::Attachment {
    fn from(value: LiveAttachment) -> Self {
        match value {
            LiveAttachment::Text { name, content } => Self::Text { name, content },
            LiveAttachment::Jpeg { name, bytes } => Self::Image {
                name,
                bytes,
                format: chat::ImageFormat::Jpeg,
            },
            LiveAttachment::Png { name, bytes } => Self::Image {
                name,
                bytes,
                format: chat::ImageFormat::Png,
            },
        }
    }
}

#[derive(uniffi::Record)]
pub struct LiveInput {
    pub text: String,
    pub attachments: Vec<LiveAttachment>,
}

impl From<LiveInput> for chat::Message {
    fn from(value: LiveInput) -> Self {
        Self {
            text: value.text,
            attachments: value.attachments.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(uniffi::Record)]
pub struct LiveTurn {
    pub user: LiveInput,
    pub answer: String,
}

#[derive(uniffi::Record)]
pub struct LiveCheckpoint {
    pub through: u32,
    pub summary: String,
}

#[derive(uniffi::Enum)]
pub enum LiveSkill {
    ZerothProject,
    FrontendDesign,
}

#[derive(uniffi::Record)]
pub struct LiveOptions {
    pub api_key: String,
    pub model: String,
    pub session: String,
    pub max_input_bytes: u32,
    pub max_output: u32,
    pub jpeg: bool,
    pub png: bool,
    pub web: bool,
}

#[derive(uniffi::Record)]
pub struct LiveResult {
    pub text: String,
    pub checkpoint: Option<LiveCheckpoint>,
    pub web_calls: u32,
}

#[derive(uniffi::Object, Default)]
pub struct LiveCancellation(CancelToken);

#[uniffi::export]
impl LiveCancellation {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn cancel(&self) {
        self.0.cancel();
    }
}

#[uniffi::export(callback_interface)]
pub trait LiveDeltaSink: Send + Sync {
    fn on_text(&self, text: String);
    fn on_web_action(&self, name: String);
}

#[derive(Debug, uniffi::Error)]
pub enum LiveError {
    Cancelled,
    Settings,
    Credential,
    RateLimited,
    Attachment,
    TooLarge,
    Summary,
    Provider,
}

impl std::fmt::Display for LiveError {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(output, "{self:?}")
    }
}

impl std::error::Error for LiveError {}

impl From<chat::go::GoError> for LiveError {
    fn from(error: chat::go::GoError) -> Self {
        use chat::{ContextError as C, go::GoError as E};
        match error {
            E::Cancelled => Self::Cancelled,
            E::InvalidSettings | E::Context(C::EmptyInput) => Self::Settings,
            E::RejectedCredential => Self::Credential,
            E::RateLimited => Self::RateLimited,
            E::Context(C::AttachmentNotSupported | C::AttachmentTooLarge | C::InvalidImage) => {
                Self::Attachment
            }
            E::Context(C::InputTooLarge) => Self::TooLarge,
            E::Context(C::InvalidCheckpoint | C::EmptySummary) => Self::Summary,
            E::Provider | E::EmptyResponse | E::IncompleteResponse => Self::Provider,
        }
    }
}

#[uniffi::export]
pub fn run_live_chat(
    options: LiveOptions,
    history: Vec<LiveTurn>,
    checkpoint: Option<LiveCheckpoint>,
    input: LiveInput,
    skill: Option<LiveSkill>,
    cancellation: Arc<LiveCancellation>,
    sink: Box<dyn LiveDeltaSink>,
) -> Result<LiveResult, LiveError> {
    let history = history
        .into_iter()
        .map(|turn| chat::Turn {
            user: turn.user.into(),
            answer: turn.answer,
        })
        .collect::<Vec<_>>();
    let checkpoint = checkpoint.map(|checkpoint| chat::Checkpoint {
        through: checkpoint.through as usize,
        summary: checkpoint.summary,
    });
    let skill = skill.map(|skill| match skill {
        LiveSkill::ZerothProject => chat::Skill::ZerothProject,
        LiveSkill::FrontendDesign => chat::Skill::FrontendDesign,
    });
    let result = chat::go::run(
        chat::go::GoOptions {
            api_key: &options.api_key,
            model_id: &options.model,
            session_id: &options.session,
            max_output: u64::from(options.max_output),
            budget: chat::Budget {
                max_input_bytes: options.max_input_bytes as usize,
                accepts_jpeg: options.jpeg,
                accepts_png: options.png,
            },
            web: options.web,
        },
        &history,
        checkpoint.as_ref(),
        &input.into(),
        skill,
        &cancellation.0,
        |event| match event {
            chat::go::Event::Text(delta) => sink.on_text(delta.to_owned()),
            chat::go::Event::WebAction(name) => sink.on_web_action(name.to_owned()),
        },
    )?;
    Ok(LiveResult {
        text: result.text,
        web_calls: result.web_calls,
        checkpoint: result.checkpoint.map(|checkpoint| LiveCheckpoint {
            through: u32::try_from(checkpoint.through).unwrap_or(u32::MAX),
            summary: checkpoint.summary,
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoUpdates;
    impl LiveDeltaSink for NoUpdates {
        fn on_text(&self, _: String) {
            panic!("Invalid configuration streamed output");
        }

        fn on_web_action(&self, _: String) {
            panic!("Invalid configuration ran a web tool");
        }
    }

    #[test]
    fn missing_credential_is_rejected_without_streaming() {
        let result = run_live_chat(
            LiveOptions {
                api_key: "".into(),
                model: "fixture".into(),
                session: "fixture-thread".into(),
                max_input_bytes: 4096,
                max_output: 256,
                jpeg: false,
                png: false,
                web: false,
            },
            vec![],
            None,
            LiveInput {
                text: "Hello".into(),
                attachments: vec![],
            },
            None,
            LiveCancellation::new(),
            Box::new(NoUpdates),
        );
        assert!(matches!(result, Err(LiveError::Settings)));
    }
}
