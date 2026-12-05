//! What one full-screen history build and visible-window copy cost.
//!
//! The screen-owning mode is the default viewport, and it keeps the finished
//! conversation as owned rows in `FullTail` (bounded to 20,000 rows by the
//! view). This probe measures the two costs a frame actually pays:
//!
//! - rebuilding the history rows when a commit changes it (one per committed
//!   item, not per streaming chunk);
//! - copying only the visible window into `full_window` (O(viewport), not
//!   O(conversation)).
//!
//! It also times one whole-tail clone, the old per-frame path, so the
//! difference has a number. NOT part of the app.
//!
//! Run:  cargo run --release --example frame_cost [turns] [lines_per_turn]
//!
//! Nothing here touches the terminal, the network or a model.

use std::time::Instant;

use zeroth::app::{HistoryItem, Message, PathDisplay, Role, ToolCall, ToolStatus};
use zeroth::ui;

fn mb(bytes: usize) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

/// This process's resident set, in bytes (a subprocess `ps`; no `unsafe`).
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

/// One turn as the transcript keeps it: the user's prompt, the assistant's
/// prose, a tool cell with its output, and the turn's summary row.
fn turn(index: usize, lines: usize) -> Vec<HistoryItem> {
    let body: String = (0..lines)
        .map(|line| format!("    return {{ id: {line}, title: 'Task {line}', done: false }};\n"))
        .collect();
    let output: String = (0..lines)
        .map(|line| format!("{line:>5} \t{line:>4} \treturn {{ id: {line} }};\n"))
        .collect();
    vec![
        message(Role::User, &format!("Add the task list, pass {index}.")),
        message(
            Role::Assistant,
            "I'll add the list to the component and wire the handler.",
        ),
        HistoryItem::Tool(ToolCall {
            name: "Write".into(),
            args: format!("src/App{index}.tsx"),
            status: ToolStatus::Ok,
            output,
            timestamp: String::new(),
            shell: false,
            truncated: false,
            context_output: None,
            arguments: None,
            approval_note: None,
            batch: None,
            call_id: None,
            position: None,
            run: zeroth::stream::ToolRun::default(),
        }),
        message(Role::Assistant, &body),
    ]
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let turns: usize = args.first().and_then(|s| s.parse().ok()).unwrap_or(50);
    let lines: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(200);
    let width = 120;

    let mut history = Vec::new();
    for index in 0..turns {
        history.extend(turn(index, lines));
    }
    let rss_start = rss();

    // What a commit pays once: the history rows the frame cache stores.
    let start = Instant::now();
    let tail = ui::conversation_lines(&history, width, &PathDisplay::VERBATIM, false);
    let build = start.elapsed();
    let rows = tail.len();
    let rss_built = rss();
    println!(
        "{turns} turns, {rows} rendered rows: build {:>7.2} ms, resident {:.1} MB (+{:.1})",
        build.as_secs_f64() * 1e3,
        rss_built.map_or(f64::NAN, mb),
        match (rss_start, rss_built) {
            (Some(a), Some(b)) => mb(b.saturating_sub(a)),
            _ => f64::NAN,
        }
    );

    // What a frame pays: copy the visible window only.
    let visible = 40.min(rows);
    let frames = 20;
    let start = Instant::now();
    for _ in 0..frames {
        let _window: Vec<_> = tail[rows - visible..].to_vec();
    }
    let per_window = start.elapsed() / frames;
    println!(
        "visible window: {:>7.3} ms to copy {visible} of {rows} rows",
        per_window.as_secs_f64() * 1e3,
    );

    // The old path: clone the whole tail every frame. Kept as the comparison
    // the view no longer pays.
    let start = Instant::now();
    let _clone = tail.clone();
    let whole_clone = start.elapsed();
    println!(
        "whole tail:     {:>7.2} ms for one clone of {rows} rows ({} B of Line records)",
        whole_clone.as_secs_f64() * 1e3,
        rows * std::mem::size_of::<ratatui::text::Line<'static>>()
    );

    let text_bytes: usize = tail
        .iter()
        .flat_map(|line| line.spans.iter())
        .map(|span| span.content.len())
        .sum();
    println!(
        "stored text:    {:.2} MB over {} spans in the cached rows",
        mb(text_bytes),
        tail.iter().map(|line| line.spans.len()).sum::<usize>()
    );
}
