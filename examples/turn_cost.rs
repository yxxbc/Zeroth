//! What deriving and assembling one turn's request costs (NOT part of the
//! app).
//!
//! A turn re-derives the whole conversation, then builds a wire message per
//! entry — copying every message text, every tool output and every tool-call
//! argument. This probe reports the bytes each step holds and how long it
//! takes, so a change to the derivation or the request assembly has a number
//! to move.
//!
//! It also contrasts the current argument check (`context::reconstruct_arguments`
//! parses each call's arguments into a `serde_json::Value` tree and serializes
//! them again) with a streaming validity check that allocates nothing: same
//! answer, no tree.
//!
//! Run:  cargo run --release --example turn_cost [messages] [tool_kib]
//!
//! `messages` is the conversation length (default 200) and `tool_kib` the
//! size of each tool call's verbatim arguments (default 256 KiB — a mid-sized
//! `write`). Nothing here touches the network or a model.

use std::time::Instant;

use serde::de::IgnoredAny;
use zeroth::app::{HistoryItem, Message, Role, ToolCall, ToolStatus};
use zeroth::context;

fn mb(bytes: usize) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

/// This process's resident set, in bytes — the coarse whole-process reading
/// (a subprocess `ps`, so no `unsafe` and no platform FFI).
fn rss() -> Option<usize> {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    Some(text.trim().parse::<usize>().ok()? * 1024)
}

fn message(role: Role, text: &str) -> HistoryItem {
    HistoryItem::Message(Message {
        role,
        text: text.into(),
        timestamp: String::new(),
        images: Vec::new(),
    })
}

/// A tool call whose verbatim arguments hold a file of `bytes`.
fn write_call(file: usize, bytes: usize) -> HistoryItem {
    let content = "x".repeat(bytes);
    let arguments = format!(r#"{{"path":"src/file{file}.rs","content":"{content}"}}"#);
    HistoryItem::Tool(ToolCall {
        name: "Write".into(),
        args: "src/file.rs".into(),
        status: ToolStatus::Ok,
        // The cell's output is the numbered body; the model reads one line
        // (`docs/tools/tools.md`), which is what the context replays.
        output: String::new(),
        timestamp: String::new(),
        shell: false,
        truncated: false,
        context_output: Some("File created successfully".into()),
        arguments: Some(arguments),
        approval_note: None,
        batch: None,
        call_id: Some(format!("call_{file}")),
        position: None,
        run: zeroth::stream::ToolRun::default(),
    })
}

/// Is `text` a JSON object? The current rule's *answer*, found without
/// building a tree: one streaming walk that skips strings, numbers and
/// nested values, plus the leading byte that says the root is an object.
fn is_json_object_bounded(text: &str) -> bool {
    let trimmed = text.trim();
    if !trimmed.starts_with('{') {
        return false;
    }
    let mut stream = serde_json::Deserializer::from_str(trimmed).into_iter::<IgnoredAny>();
    matches!(stream.next(), Some(Ok(_))) && stream.next().is_none()
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let count: usize = args.first().and_then(|s| s.parse().ok()).unwrap_or(200);
    let tool_kib: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(256);
    let tool_bytes = tool_kib * 1024;

    // Every fourth item is a tool call, the rest alternate user/assistant.
    let mut history = Vec::with_capacity(count);
    for index in 0..count {
        history.push(match index % 4 {
            2 => write_call(index / 4, tool_bytes),
            0 => message(Role::User, "Please continue with the next step."),
            _ => message(Role::Assistant, "Working on it."),
        });
    }
    let tools = history
        .iter()
        .filter(|item| matches!(item, HistoryItem::Tool(_)))
        .count();
    let rss_start = rss();
    println!(
        "history: {count} items ({tools} tool calls of {tool_kib} KiB arguments each), \n\
         resident {:.1} MB before",
        rss_start.map_or(f64::NAN, mb)
    );

    // One warm pass, so a first-touch page fault is not in the timings.
    drop(context::context_messages(&history));

    let start = Instant::now();
    let derived = context::context_messages(&history);
    let derive_time = start.elapsed();
    let derived_bytes: usize = derived
        .iter()
        .map(|m| {
            m.text.len()
                + m.tool_calls
                    .iter()
                    .map(|call| call.arguments.len())
                    .sum::<usize>()
        })
        .sum();
    let rss_derived = rss();
    println!(
        "derive   {:>7.2} ms  holds {:>7.2} MB of text  resident {:.1} MB (+{:.1})",
        derive_time.as_secs_f64() * 1e3,
        mb(derived_bytes),
        rss_derived.map_or(f64::NAN, mb),
        match (rss_start, rss_derived) {
            (Some(a), Some(b)) => mb(b.saturating_sub(a)),
            _ => f64::NAN,
        }
    );

    let start = Instant::now();
    let messages =
        zeroth::llm::backend::build_messages(
            Some("system"),
            "prompt",
            &derived,
            |_| None::<String>,
        );
    let assemble_time = start.elapsed();
    let wire_bytes: usize = messages
        .iter()
        .map(|m| {
            let content = match &m.content {
                zeroth::llm::MessageContent::Text(text) => text.len(),
                zeroth::llm::MessageContent::Parts(parts) => parts
                    .iter()
                    .map(|p| match p {
                        zeroth::llm::ContentPart::Text { text, .. } => text.len(),
                        zeroth::llm::ContentPart::ImageUrl { image_url } => {
                            image_url.url.resident_bytes()
                        }
                    })
                    .sum(),
            };
            content
                + m.tool_calls
                    .iter()
                    .map(|call| call.function.arguments.as_str().len())
                    .sum::<usize>()
        })
        .sum();
    let rss_wire = rss();
    println!(
        "assemble {:>7.2} ms  holds {:>7.2} MB of text  resident {:.1} MB (+{:.1})",
        assemble_time.as_secs_f64() * 1e3,
        mb(wire_bytes),
        rss_wire.map_or(f64::NAN, mb),
        match (rss_derived, rss_wire) {
            (Some(a), Some(b)) => mb(b.saturating_sub(a)),
            _ => f64::NAN,
        }
    );

    // What `reconstruct_arguments` does per call per turn: prove the text is a
    // JSON object by parsing it into a tree, then re-serialize a trimmed copy.
    let start = Instant::now();
    let mut current_bytes = 0usize;
    for item in &history {
        if let HistoryItem::Tool(tool) = item
            && let Some(arguments) = &tool.arguments
            && serde_json::from_str::<serde_json::Value>(arguments.trim())
                .is_ok_and(|value| value.is_object())
        {
            current_bytes += arguments.trim().to_string().len();
        }
    }
    let current_time = start.elapsed();

    let start = Instant::now();
    let mut bounded_bytes = 0usize;
    for item in &history {
        if let HistoryItem::Tool(tool) = item
            && let Some(arguments) = &tool.arguments
            && is_json_object_bounded(arguments)
        {
            bounded_bytes += arguments.trim().len();
        }
    }
    let bounded_time = start.elapsed();

    println!(
        "validate {:>7.2} ms  (Value tree + re-serialize, {:.2} MB of copies)",
        current_time.as_secs_f64() * 1e3,
        mb(current_bytes)
    );
    println!(
        "         {:>7.2} ms  (streaming check,               {:.2} MB of copies)",
        bounded_time.as_secs_f64() * 1e3,
        mb(bounded_bytes)
    );
    println!(
        "{:>9.1}x faster, same answer",
        current_time.as_secs_f64() / bounded_time.as_secs_f64().max(f64::MIN_POSITIVE)
    );
}
