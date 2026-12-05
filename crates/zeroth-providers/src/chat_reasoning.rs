//! Reassemble OpenRouter's opaque reasoning blocks for its next tool round.
use serde::Deserialize;
use serde_json::{Map, Value};

pub const REPLAY_MAX_BYTES: usize = 4 * 1024 * 1024;

#[derive(Default)]
pub struct DetailBuffer {
    blocks: Vec<Map<String, Value>>,
    bytes: usize,
    unusable: bool,
}

#[derive(Deserialize)]
struct Frame {
    choices: Vec<Choice>,
}

#[derive(Deserialize)]
struct Choice {
    delta: Option<Parts>,
    message: Option<Parts>,
}

#[derive(Deserialize)]
struct Parts {
    reasoning_details: Option<Vec<Map<String, Value>>>,
}

impl DetailBuffer {
    pub fn feed(&mut self, data: &str) {
        if self.unusable || !data.contains("\"reasoning_details\"") {
            return;
        }
        if self.bytes.saturating_add(data.len()) > REPLAY_MAX_BYTES {
            self.blocks.clear();
            self.unusable = true;
            return;
        }
        let Ok(frame) = serde_json::from_str::<Frame>(data) else {
            // Never send a partially assembled sequence back.
            self.blocks.clear();
            self.unusable = true;
            return;
        };
        let Some(choice) = frame.choices.into_iter().next() else {
            return;
        };
        let Some(blocks) = choice
            .delta
            .and_then(|parts| parts.reasoning_details)
            .or_else(|| choice.message.and_then(|parts| parts.reasoning_details))
        else {
            return;
        };
        self.bytes += data.len();
        for incoming in blocks {
            if let Some(last) = self
                .blocks
                .last_mut()
                .filter(|last| same_block(last, &incoming))
            {
                for (key, value) in incoming {
                    // Only these stream fields contain incremental strings.
                    // Preserve the sequence and everything else from the wire.
                    if matches!(key.as_str(), "text" | "summary")
                        && let Some(Value::String(previous)) = last.get_mut(&key)
                        && let Some(part) = value.as_str()
                    {
                        previous.push_str(part);
                    } else if last.get(&key).is_none_or(|old| {
                        old.is_null() || (key == "signature" && old.as_str() == Some(""))
                    }) {
                        last.insert(key, value);
                    }
                }
            } else {
                self.blocks.push(incoming);
            }
        }
    }

    pub fn finish(self) -> Option<ReasoningDetails> {
        (!self.blocks.is_empty()).then(|| ReasoningDetails {
            blocks: self.blocks.into_iter().map(Value::Object).collect(),
            bytes: self.bytes,
        })
    }
}

/// An opaque provider payload. Never expose it through diagnostic formatting.
#[derive(Clone, PartialEq, Eq)]
pub struct ReasoningDetails {
    pub blocks: Vec<Value>,
    pub bytes: usize,
}

impl std::fmt::Debug for ReasoningDetails {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReasoningDetails").finish_non_exhaustive()
    }
}

fn same_block(a: &Map<String, Value>, b: &Map<String, Value>) -> bool {
    fn present<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
        map.get(key).filter(|value| !value.is_null())
    }
    // Only text and summary are incremental. Encrypted payloads and
    // signatures are opaque; concatenating two can invalidate both. Some
    // OpenRouter routes omit the index on continuation chunks.
    let kind = present(a, "type").and_then(Value::as_str);
    matches!(kind, Some("reasoning.text" | "reasoning.summary"))
        && kind == present(b, "type").and_then(Value::as_str)
        && ["index", "id", "format"].into_iter().all(|key| {
            !matches!((present(a, key), present(b, key)), (Some(left), Some(right)) if left != right)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_order_and_merges_only_matching_fragments() {
        let mut buffer = DetailBuffer::default();
        buffer.feed(r#"{"choices":[{"delta":{"reasoning_details":[{"type":"reasoning.text","index":0,"text":"part ","signature":null}]}}]}"#);
        buffer.feed(r#"{"choices":[{"delta":{"reasoning_details":[{"type":"reasoning.text","index":0,"text":"two","signature":"signature"},{"type":"reasoning.encrypted","index":1,"data":"opaque"}]}}]}"#);
        let details = buffer.finish().unwrap().blocks;
        assert_eq!(details.len(), 2);
        assert_eq!(details[0]["text"], "part two");
        assert_eq!(details[0]["signature"], "signature");
        assert_eq!(details[1]["data"], "opaque");
    }
    #[test]
    fn unindexed_continuation_merges_text_but_keeps_opaque_blocks_independent() {
        let mut buffer = DetailBuffer::default();
        buffer.feed(r#"{"choices":[{"delta":{"reasoning_details":[{"type":"reasoning.text","index":0,"text":"a","signature":""}]}}]}"#);
        buffer.feed(r#"{"choices":[{"delta":{"reasoning_details":[{"type":"reasoning.text","text":"b","signature":"one"},{"type":"reasoning.text","signature":"ignored"},{"type":"reasoning.encrypted","index":1,"data":"x"},{"type":"reasoning.encrypted","index":1,"data":"y"}]}}]}"#);
        let details = buffer.finish().unwrap().blocks;
        assert_eq!(details.len(), 3);
        assert_eq!(details[0]["text"], "ab");
        assert_eq!(details[0]["signature"], "one");
        assert_eq!(details[1]["data"], "x");
        assert_eq!(details[2]["data"], "y");
    }
}
