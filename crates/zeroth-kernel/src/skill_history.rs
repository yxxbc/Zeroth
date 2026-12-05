//! Rebuild the skill loads still present in one agent's wire history.
//!
//! The skill crate owns what a load looks like ([`SkillHistory`]); this
//! adapter is the one place that knows a provider's `ChatMessage` shape, so
//! the tool crate stays free of wire types.

use zeroth_model::secrets::SecretRegistry;
use zeroth_providers::wire::{ChatMessage, MessageContent};
use zeroth_tools_skill::skill::{LoadedSkills, SkillHistory};
use zeroth_tools_skill::skills::SkillRegistry;

/// The successful skill loads still present in `messages`.
#[must_use]
pub fn loaded_skills(
    registry: &SkillRegistry,
    messages: &[ChatMessage],
    secrets: Option<&SecretRegistry>,
) -> LoadedSkills {
    let entries = messages.iter().map(|message| {
        if message.role == "assistant" {
            SkillHistory::Assistant {
                calls: message
                    .tool_calls
                    .iter()
                    .map(|call| (call.id.as_str(), call.function.name.as_str()))
                    .collect(),
            }
        } else if message.role == "tool" {
            match (message.tool_call_id.as_deref(), &message.content) {
                (Some(call_id), MessageContent::Text(text)) => SkillHistory::Tool { call_id, text },
                _ => SkillHistory::Other,
            }
        } else {
            SkillHistory::Other
        }
    });
    LoadedSkills::from_history(registry, entries, secrets)
}
