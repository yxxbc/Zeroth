//! 复用现有 Go 流式适配器，在必要时先压缩历史，再发送本轮请求。
use std::cell::RefCell;

use zeroth_model::cancel::CancelToken;
use zeroth_providers::{
    ChatMessage,
    config::{AuthScheme, ModelConfig, WireApi},
    openai::{OpenAiClient, StopReason, StreamOutcome},
    opencode::request_headers,
};

use crate::{Budget, Checkpoint, ContextError, Message, Prepared, Skill, Turn, prepare};

const GO_BASE: &str = "https://opencode.ai/inference/go/openai/v1";
const SUMMARY_OUTPUT_CAP: u64 = 768;

pub struct GoOptions<'a> {
    pub api_key: &'a str,
    pub model_id: &'a str,
    pub session_id: &'a str,
    pub max_output: u64,
    pub budget: Budget,
    pub web: bool,
}

pub struct Reply {
    pub text: String,
    /// 仅在成功生成且能装入下一条请求时返回新检查点。
    pub checkpoint: Option<Checkpoint>,
    pub web_calls: u32,
}

pub enum Event<'a> {
    Text(&'a str),
    WebAction(&'a str),
}

#[derive(Debug, PartialEq, Eq)]
pub enum GoError {
    InvalidSettings,
    Context(ContextError),
    Cancelled,
    RejectedCredential,
    RateLimited,
    Provider,
    IncompleteResponse,
    EmptyResponse,
}

impl From<ContextError> for GoError {
    fn from(error: ContextError) -> Self {
        Self::Context(error)
    }
}

enum Request {
    Compact,
    Reply,
}

/// 由应用的后台边界调用；密钥由调用方读取，不持久化也不写入可上屏错误。
pub fn run(
    options: GoOptions<'_>,
    turns: &[Turn],
    checkpoint: Option<&Checkpoint>,
    next: &Message,
    skill: Option<Skill>,
    cancel: &CancelToken,
    on_event: impl FnMut(Event<'_>),
) -> Result<Reply, GoError> {
    if options.api_key.trim().is_empty()
        || options.model_id.trim().is_empty()
        || options.session_id.trim().is_empty()
        || options.max_output == 0
    {
        return Err(GoError::InvalidSettings);
    }

    let access = crate::web::Access::new(options.web, options.budget.max_input_bytes);
    let budget = Budget {
        max_input_bytes: options
            .budget
            .max_input_bytes
            .saturating_sub(access.as_ref().map_or(0, |web| web.reserve)),
        ..options.budget
    };
    let on_event = RefCell::new(on_event);
    let mut calls = 0;
    let mut result = run_with(turns, checkpoint, next, skill, budget, |stage, messages| {
        if cancel.is_cancelled() {
            return Err(GoError::Cancelled);
        }
        let cap = match stage {
            Request::Compact => SUMMARY_OUTPUT_CAP.min(options.max_output),
            Request::Reply => options.max_output,
        };
        let config = ModelConfig {
            provider_id: "opencode-go".into(),
            provider_name: "OpenCode Go".into(),
            model: options.model_id.into(),
            api_base: GO_BASE.into(),
            api_key: Some(options.api_key.into()),
            auth: AuthScheme::ApiKey,
            wire_api: WireApi::Chat,
            max_output: Some(cap),
            extra_headers: request_headers(GO_BASE, Some(options.session_id)),
            ..ModelConfig::default()
        };
        if let (Request::Reply, Some(web)) = (&stage, &access) {
            return crate::web::reply(
                messages,
                web.trace_budget,
                cancel,
                |messages, tools| {
                    let mut client = OpenAiClient::new(config.clone());
                    if tools {
                        client = client.with_tools(web.specs.clone());
                    }
                    let mut outcome = stream(&client, messages.to_vec(), cancel, |delta| {
                        on_event.borrow_mut()(Event::Text(delta));
                    })?;
                    let reasoning = if outcome.tool_calls.is_empty() {
                        None
                    } else {
                        client.provider_reasoning(&mut outcome)
                    };
                    Ok((outcome, reasoning))
                },
                |call| {
                    calls += 1;
                    on_event.borrow_mut()(Event::WebAction(&call.name));
                    web.execute(call)
                },
                || on_event.borrow_mut()(Event::Text("\n\n")),
            );
        }

        let client = OpenAiClient::new(config);
        let outcome = stream(&client, messages, cancel, |delta| {
            if matches!(stage, Request::Reply) {
                on_event.borrow_mut()(Event::Text(delta));
            }
        })?;
        if outcome.stop_reason() != StopReason::Finished || !outcome.tool_calls.is_empty() {
            return Err(GoError::IncompleteResponse);
        }
        Ok(outcome.text.response)
    })?;
    result.web_calls = calls;
    Ok(result)
}

fn stream(
    client: &OpenAiClient,
    messages: Vec<ChatMessage>,
    cancel: &CancelToken,
    mut emit: impl FnMut(&str),
) -> Result<StreamOutcome, GoError> {
    let result = client.stream_chat(messages, cancel, |event| {
        if !event.response.is_empty() && !cancel.is_cancelled() {
            emit(&event.response);
        }
    });
    if cancel.is_cancelled() {
        return Err(GoError::Cancelled);
    }
    result.map_err(|error| match error {
        zeroth_providers::LlmError::Api {
            status: 401 | 403, ..
        } => GoError::RejectedCredential,
        zeroth_providers::LlmError::Api { status: 429, .. } => GoError::RateLimited,
        zeroth_providers::LlmError::Cancelled => GoError::Cancelled,
        _ => GoError::Provider,
    })
}

fn run_with(
    turns: &[Turn],
    checkpoint: Option<&Checkpoint>,
    next: &Message,
    skill: Option<Skill>,
    budget: Budget,
    mut send: impl FnMut(Request, Vec<ChatMessage>) -> Result<String, GoError>,
) -> Result<Reply, GoError> {
    let mut replacement = None;
    let request = match prepare(turns, checkpoint, next, skill, budget)? {
        Prepared::Reply(request) => request,
        Prepared::Compact { through, request } => {
            let summary = send(Request::Compact, request)?;
            let next_checkpoint = Checkpoint { through, summary };
            let Prepared::Reply(request) =
                prepare(turns, Some(&next_checkpoint), next, skill, budget)?
            else {
                return Err(ContextError::InputTooLarge.into());
            };
            replacement = Some(next_checkpoint);
            request
        }
    };
    let text = send(Request::Reply, request)?;
    if text.trim().is_empty() {
        return Err(GoError::EmptyResponse);
    }
    Ok(Reply {
        text,
        checkpoint: replacement,
        web_calls: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compacts_before_reply_and_never_exposes_old_raw_image_to_summary() {
        let turns = (0..6)
            .map(|i| Turn {
                user: Message {
                    text: format!("past-{i} {}", "x".repeat(430)),
                    attachments: if i == 0 {
                        vec![crate::Attachment::Image {
                            name: String::from("/private/folder/diagram.png"),
                            format: crate::ImageFormat::Png,
                            bytes: b"\x89PNG\r\n\x1a\n".to_vec(),
                        }]
                    } else {
                        vec![]
                    },
                },
                answer: "y".repeat(380),
            })
            .collect::<Vec<_>>();
        let next = Message {
            text: "What were the findings?".into(),
            attachments: vec![],
        };
        let budget = Budget {
            max_input_bytes: 5_300,
            accepts_png: false,
            accepts_jpeg: false,
        };
        let mut stages = vec![];
        let result = run_with(&turns, None, &next, None, budget, |stage, messages| {
            let wire = serde_json::to_string(&messages).unwrap();
            match stage {
                Request::Compact => {
                    stages.push("compact");
                    assert!(wire.contains("past-0"));
                    assert!(wire.contains("diagram.png"));
                    assert!(!wire.contains("/private/"));
                    assert!(!wire.contains("data:image/") && !wire.contains("What were"));
                    Ok("We agreed to keep Pinery as the project name.".into())
                }
                Request::Reply => {
                    stages.push("reply");
                    assert!(wire.contains("Pinery") && wire.contains("past-5"));
                    assert!(!wire.contains("past-0"));
                    Ok("The project name is Pinery.".into())
                }
            }
        })
        .unwrap();
        assert_eq!(stages, ["compact", "reply"]);
        assert_eq!(result.checkpoint.unwrap().through, 4);
    }

    #[test]
    fn empty_summary_is_not_replayed_or_committed() {
        let turns = (0..5)
            .map(|_| Turn {
                user: Message {
                    text: "x".repeat(610),
                    attachments: vec![],
                },
                answer: "y".repeat(270),
            })
            .collect::<Vec<_>>();
        let next = Message {
            text: "Continue.".into(),
            attachments: vec![],
        };
        let budget = Budget {
            max_input_bytes: 4_600,
            accepts_png: false,
            accepts_jpeg: false,
        };
        let result = run_with(&turns, None, &next, None, budget, |stage, _| {
            assert!(matches!(stage, Request::Compact));
            Ok(" ".into())
        });
        assert!(matches!(
            result,
            Err(GoError::Context(ContextError::EmptySummary))
        ));
    }
}
