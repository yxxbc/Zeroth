//! What one request's standing context costs, in bytes and estimated tokens.
//!
//! The system prompt, the **initial** tool schemas, and the per-turn
//! `<system-reminder>` ride every request. Deferred tool schemas do not: they
//! are loaded by `tool_search` and join the request only after a call. This
//! probe prints both sets so a change can be weighed before it ships.
//!
//! Run:  cargo run --release --example prompt_cost [repo]
//!
//! `[repo]` is the project whose AGENTS.md and skills are measured (default
//! `.`). Nothing here touches the network or a model.

use std::path::PathBuf;

use zeroth::llm::backend::{DEFAULT_SYSTEM_PROMPT, augment_with_environment};
use zeroth::llm::tools;
use zeroth::tokens;

/// `text`'s bytes and the estimator's token count, as one printable row.
fn row(label: &str, text: &str) {
    println!(
        "{label:<44} {:>7} bytes  {:>7} est. tokens",
        text.len(),
        tokens::estimate(text)
    );
}

fn spec_name(spec: &serde_json::Value) -> &str {
    spec["function"]["name"].as_str().unwrap_or("?")
}

fn print_specs(label: &str, specs: &[serde_json::Value]) -> usize {
    let bytes: usize = specs.iter().map(|spec| spec.to_string().len()).sum();
    println!("{label:<44} {:>7} bytes  {:>3} tools", bytes, specs.len());
    for spec in specs {
        println!(
            "  {:<40} {:>7} bytes",
            spec_name(spec),
            spec.to_string().len()
        );
    }
    bytes
}

fn main() {
    let repo = std::env::args()
        .nth(1)
        .map_or_else(|| PathBuf::from("."), PathBuf::from);

    println!("== system prompt ==");
    row("prompts/zeroth.md alone", DEFAULT_SYSTEM_PROMPT);
    let system = augment_with_environment(
        DEFAULT_SYSTEM_PROMPT,
        "Sunday 2026-11-29",
        "macos",
        "mac",
        &repo.display().to_string(),
    );
    row("with the environment block", &system);

    // 默认交互会话挂的工具：核心集、agent 家族、ask、tasks、skills、web 与
    // wakeup。Project memory 默认开启，所以 `remember` 也在其中。
    let mut all = tools::tool_specs_with_agents();
    all.push(tools::remember_spec());
    all.push(tools::ask_spec());
    all.extend(tools::task_specs());
    all.push(tools::skill_spec());
    all.extend(tools::web_specs());
    all.push(tools::schedule_wakeup_spec());
    let (initial, deferred) = tools::partition_initial_specs(all);

    println!("\n== tool schemas ==");
    let initial_bytes = print_specs("initial (rides every request)", &initial);
    let deferred_bytes = print_specs("deferred (tool_search, once loaded)", &deferred);
    println!(
        "{:<44} {:>7} bytes",
        "all attached schemas",
        initial_bytes + deferred_bytes
    );

    println!("\n== per-turn reminder (this repo) ==");
    let instructions = zeroth::project_doc::load_user_instructions_on_demand(&repo);
    if let Some(section) = &instructions {
        row("AGENTS.md section", section);
    }
    // The skills this machine actually resolves — the project's roots, the
    // config home, and `~/.claude/skills` (`llm::skill::resolved_skill_roots`),
    // not only the built-ins under `prompts/skills`. That is what a real
    // session's listing is built from.
    let config_home = std::env::var_os("ZEROTH_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".zeroth")));
    let roots = zeroth::llm::skill::resolved_skill_roots(&repo, config_home.as_deref());
    let (skills, _errors) = zeroth::llm::skill::discover_skills(&roots);
    let window = std::env::var("ZEROTH_CONTEXT_WINDOW")
        .ok()
        .and_then(|value| value.parse::<usize>().ok());
    let budget = zeroth::skills::listing_budget(window);
    let listing = zeroth::skills::skill_listing(&skills, budget);
    let skill_section = zeroth::skills::skill_section(&listing);
    println!(
        "{:<44} {:>3} skills over {} roots, {} char budget",
        "  resolved",
        skills.len(),
        roots.len(),
        budget
    );
    row("skills listing section", &skill_section);
    let reminder = zeroth::reminder::reminder_message(&[
        instructions.as_deref().unwrap_or_default(),
        skill_section.as_str(),
    ]);
    if !reminder.is_empty() {
        row("whole reminder", &reminder);
    }

    println!("\n== every request carries ==");
    let standing = system.len() + initial_bytes + reminder.len();
    println!(
        "{:<44} {:>7} bytes  {:>7} est. tokens",
        "system + initial tools + reminder",
        standing,
        tokens::estimate(&system) + tokens::estimate(&reminder) + initial_bytes / 4
    );
    println!(
        "{:<44} {:>7} bytes  {:>7} est. tokens",
        "system + all schemas + reminder",
        system.len() + initial_bytes + deferred_bytes + reminder.len(),
        tokens::estimate(&system)
            + tokens::estimate(&reminder)
            + (initial_bytes + deferred_bytes) / 4
    );
    println!("(schema tokens are the bytes / 4 rule of thumb; the estimate has no JSON mode)");
    println!("(agent-type and secret listings are omitted from the reminder here)");
}
