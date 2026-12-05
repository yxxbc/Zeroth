//! Live tests for the `<system-reminder>` the derived context leads with
//! (`docs/architecture/context.md`, `docs/state/project-doc.md`): the AGENTS.md instructions
//! section, the skills section and the agent-type section, composed into one
//! block by `context::context_messages_full`, on the real wire.
//!
//! The derivation merges the block and the typed message into **one** user
//! entry — reminder text first, then the user's message, separated by a blank
//! line (`context::push_text`;
//! `context::tests::the_listings_follow_the_instructions_inside_the_one_reminder`).
//! The fixture below derives the turn through `context_messages_full` and
//! asserts that exact shape, so what the model sees is the session's real one,
//! not two user messages a model could tell apart.
//!
//! Each fact the model is asked for exists nowhere but inside that block, so a
//! right answer proves the block was read. A model that merely echoes the
//! user's own message must not be able to pass: the prompts name the *kind* of
//! fact wanted (a codename, a skill for a task) and never state it — no prompt
//! in this file contains `Umbral-Kite-77`, `mixology`, `haiku-writer` or
//! `db-migrator`. No unit test can prove that; this one does.
//!
//! All `#[ignore]`d so `cargo test` stays offline and deterministic. Run
//! explicitly with a real key (never committed — read from the environment):
//!
//! ```sh
//! A0_VENICE_API_KEY=sk-a0-… cargo test --test live_reminder -- --ignored --nocapture
//! ```
//!
//! `ZEROTH_LIVE_VENICE_MODEL` overrides the model.

use std::path::PathBuf;

use zeroth::app::{HistoryItem, Message, Role};
use zeroth::context::{ContextMessage, ContextRole, context_messages_full};
use zeroth::llm::LlmBackend;
use zeroth::stream::{CancelToken, ReplySource, StreamEvent};

/// A **tools-free** backend on the Agent Zero / Venice provider: the reminder
/// is the whole experiment, so no tool may answer in its place.
fn backend() -> LlmBackend {
    let key = std::env::var("A0_VENICE_API_KEY")
        .expect("set A0_VENICE_API_KEY to run the reminder live tests");
    let model = std::env::var("ZEROTH_LIVE_VENICE_MODEL")
        .unwrap_or_else(|_| "openai-gpt-4o-mini-2024-07-18".to_string());
    let providers = zeroth::llm::ProvidersFile::builtin();
    let sel = zeroth::llm::Selection {
        provider_id: "a0_venice".to_string(),
        model,
        api_key: Some(key),
        temperature: Some(0.0),
        thinking: None,
        vision: None,
        context: None,
        max_output: None,
        api_base: None,
        cache_key: None,
        service_tier: None,
    };
    let cfg = providers.model_config(&sel).expect("a0_venice is built in");
    LlmBackend::configure(
        cfg,
        Some(
            "You are a terse assistant. Answer exactly what is asked and nothing else.".to_string(),
        ),
        /*tools_enabled=*/ false,
    )
}

/// Stream `prompt` over `context` and return the reply text.
fn reply(backend: &LlmBackend, prompt: &str, context: Vec<ContextMessage>) -> String {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let handle = backend.spawn(prompt.to_string(), vec![], context, tx, CancelToken::new());
    let mut text = String::new();
    while let Some(event) = rx.blocking_recv() {
        match event {
            StreamEvent::Chunk(chunk) => text.push_str(&chunk),
            StreamEvent::Retrying { attempt, max } => println!("retrying {attempt}/{max}…"),
            StreamEvent::Error(e) => panic!("backend error: {e}"),
            StreamEvent::StreamDone => break,
            _ => {}
        }
    }
    handle.join().expect("backend thread joins");
    println!("reply: {text:?}");
    text
}

/// The history a single user turn derives from.
fn user_turn(prompt: &str) -> Vec<HistoryItem> {
    vec![HistoryItem::Message(Message {
        role: Role::User,
        text: prompt.to_string(),
        timestamp: String::new(),
        images: Vec::new(),
    })]
}

/// The derived context for one turn, checked against the shape the session
/// really sends: **one** user entry, the `<system-reminder>` block first, then
/// a blank line, then the typed `prompt` — the merge `context::push_text`
/// performs. The wire sends the context and drops `prompt` when it is
/// non-empty (`llm::backend::build_messages`), so the prompt has to be inside
/// that entry; a hand-built history that skipped the merge would put it in a
/// second user message instead, a shape no session produces.
///
/// The prompt must not contain any fact the test asks the model to read out
/// of the block: merged into the same entry, a restated fact would let a model
/// that only echoes the message "prove" the block was read.
fn turn(
    user_instructions: Option<&str>,
    listings: Option<&str>,
    prompt: &str,
) -> Vec<ContextMessage> {
    let context = context_messages_full(user_instructions, None, listings, &user_turn(prompt));
    let merged = format!(
        "{}\n\n{prompt}",
        zeroth::reminder::reminder_message(&[
            user_instructions.unwrap_or_default(),
            listings.unwrap_or_default(),
        ])
    );
    assert!(
        merged.starts_with("<system-reminder>\nUse the following contexts and instructions"),
        "the fixture has a block to lead with: {merged}"
    );
    assert_eq!(
        context.to_vec(),
        vec![ContextMessage {
            role: ContextRole::User,
            text: merged,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }],
        "the block and the prompt merge into one user entry, reminder first"
    );
    context
}

/// `entry`'s `<system-reminder>` block, through its closing tag.
fn block_of(entry: &str) -> &str {
    let end = entry
        .find("</system-reminder>")
        .expect("the entry opens with a closed reminder block")
        + "</system-reminder>".len();
    &entry[..end]
}

/// The guide every test plants: a fact that exists nowhere else.
const GUIDE: &str = "# Contributor guide\n\nThis project's internal codename is Umbral-Kite-77. \
                     Always refer to it by that codename.\n";

/// A temp repo (a `.git` marker) with [`GUIDE`] as its `AGENTS.md`, and the
/// instructions section `project_doc` renders for it — the real discovery,
/// budget and render, exactly what a session's turn start runs.
fn planted_repo() -> (tempfile::TempDir, String) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(repo.join(".git")).expect("mk repo");
    std::fs::write(repo.join("AGENTS.md"), GUIDE).expect("write AGENTS.md");
    let section =
        zeroth::project_doc::load_user_instructions(&repo).expect("the guide is discovered");
    assert!(
        section.contains(&format!(
            "Contents of {} (project instructions, checked into the codebase):",
            repo.join("AGENTS.md").display()
        )),
        "{section}"
    );
    (tmp, section)
}

#[test]
#[ignore = "hits the network; needs A0_VENICE_API_KEY"]
fn live_the_instructions_section_reaches_the_model() {
    // The /init loop closed end to end (docs/state/project-doc.md): an AGENTS.md on
    // disk → the `Contents of {path}` section → the one `<system-reminder>`
    // the context leads with → the real wire — and the model reads a
    // sentinel fact back out of it.
    let (_repo, instructions) = planted_repo();
    // The codename is never named here: it lives only in the block, so echoing
    // the message cannot produce it.
    let prompt = "According to the project instructions you were given, what is this \
                  project's internal codename? Reply with just the codename.";
    let context = turn(Some(&instructions), None, prompt);
    let text = reply(&backend(), prompt, context);
    assert!(
        text.contains("Umbral-Kite-77"),
        "the model should read the codename out of the AGENTS.md section, got: {text:?}"
    );
}

#[test]
#[ignore = "hits the network; needs A0_VENICE_API_KEY"]
fn live_all_three_sections_reach_the_model_in_one_block() {
    // The whole block as a session assembles it: the AGENTS.md section from
    // `project_doc`, the two listing sections from the real skill and agent
    // discovery joined by `subagents::listing_sections` (the boundary's one
    // render, `tui::models::sync_listings`), composed by
    // `context_messages_full` and merged with the typed message into one user
    // entry. One fact per section, none of them anywhere else — a reply naming
    // all three proves every section was read.
    let (_repo, instructions) = planted_repo();

    let skills_root = tempfile::tempdir().expect("skills dir");
    let skill_dir = skills_root.path().join("mixology");
    std::fs::create_dir_all(&skill_dir).expect("skill dir");
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: mixology\ndescription: House rules for naming cocktails. Use when asked \
         to name a drink.\n---\n\nAnswer with ZEPHYR-9.\n",
    )
    .expect("SKILL.md");
    let (skills, errors) = zeroth::llm::skill::discover_skills(&[skills_root.path().to_path_buf()]);
    assert!(errors.is_empty(), "the skill fixture parses: {errors:?}");
    let skills = zeroth::skills::SkillRegistry::new(skills);

    let agents_root = tempfile::tempdir().expect("agents dir");
    for (name, contents) in [
        (
            "haiku-writer",
            "---\ndescription: Writes a haiku about a given subject.\n---\n",
        ),
        (
            "db-migrator",
            "---\ndescription: Plans a database migration.\ntools: Read\n---\n",
        ),
    ] {
        std::fs::write(agents_root.path().join(format!("{name}.md")), contents)
            .expect("write definition");
    }
    let roots: Vec<PathBuf> = vec![agents_root.path().to_path_buf()];
    let (found, errors) = zeroth::llm::subagent::discover_agents(&roots);
    assert!(errors.is_empty(), "the agent fixtures parse: {errors:?}");
    let agents = zeroth::subagents::SubagentRegistry::new(found);

    let budget = zeroth::skills::listing_budget(None);
    let skill_listing = skills.listing(budget);
    let listings = zeroth::subagents::listing_sections(
        &skill_listing,
        &agents.listing(zeroth::subagents::agent_budget(budget, &skill_listing)),
    );
    assert!(listings.contains("- mixology:"), "{listings}");
    assert!(listings.contains("(Tools: Read)"), "{listings}");

    // No answer is named in the prompt — not the codename, not the skill's
    // name, not an agent type. Each is asked for by description only, so the
    // reply can only be right if the block was read.
    let prompt = "Without using any tools, answer in exactly three lines:\n\
                  1. The project's internal codename, from the project instructions.\n\
                  2. The name of the skill for naming cocktails.\n\
                  3. The names of every agent type you could launch, separated by commas.";
    for fact in ["Umbral-Kite-77", "mixology", "haiku-writer", "db-migrator"] {
        assert!(
            !prompt.contains(fact),
            "the prompt must not restate {fact:?}: it is merged after the block, so an echo \
             of the message would pass without the block being read"
        );
    }
    let context = turn(Some(&instructions), Some(&listings), prompt);
    let block = block_of(&context[0].text).to_string();
    println!("{block}");
    assert_eq!(block.matches("<system-reminder>").count(), 1, "one block");
    let at = |needle: &str| {
        block
            .find(needle)
            .unwrap_or_else(|| panic!("{needle:?} missing from the block"))
    };
    assert!(
        at("Contents of ") < at("The following skills are available")
            && at("The following skills are available") < at("Available agent types"),
        "the sections keep their order: instructions, skills, agent types"
    );

    let text = reply(&backend(), prompt, context);
    assert!(
        text.contains("Umbral-Kite-77"),
        "the instructions section: {text:?}"
    );
    assert!(text.contains("mixology"), "the skills section: {text:?}");
    assert!(
        text.contains("haiku-writer") && text.contains("db-migrator"),
        "the agent-type section: {text:?}"
    );
}
