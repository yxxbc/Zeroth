//! The pure engine behind the `/context` page: explain how the context window
//! is spent, category by category, and what usage the provider reported for
//! the requests that carried it. See `docs/architecture/context-usage.md`.
//!
//! [`breakdown`] receives the window the request **actually sends** — system
//! prompt, tool schemas exactly as serialized, the `<system-reminder>` block at
//! the head of the derived context, the derived messages — and assigns every
//! token to a [`Category`], with a [`Part`] per expandable row. Nothing here
//! remodels the request: the reminder is the session's own stored text, its
//! listings are found by the headers their contributors wrote, tools are keyed
//! by wire name, and messages by role and the origins recorded while deriving.
//! The page therefore cannot drift from what the model was handed. The token
//! counter is injected so tests can check every attribution by hand (one token
//! equals one byte there).
//!
//! [`UsageLedger`] is the other half: usage frames the provider reported
//! itself, summed, never estimated.
//!
//! [`CountMemo`] keeps the live page cheap: counts are recomputed whenever the
//! conversation changes, and a memo of per-text counts means a recompute only
//! tokenizes what is new.

use crate::context::{ContextMessage, ContextRole, TextOrigin, TextSegment};
#[cfg(test)]
use crate::stream::TokenUsage;
pub use zeroth_model::context::ToolDefinition;
pub use zeroth_model::context_usage::{
    Breakdown, Category, CountMemo, Part, Slice, UsageLedger, cache_share,
};
use zeroth_text::markdown::{BlockScanner, LineKind, heading_level};

/// Everything one request carries, borrowed — the input [`breakdown`] assigns.
#[derive(Debug, Clone, Copy, Default)]
pub struct Sources<'a> {
    /// The system prompt, as sent.
    pub system_prompt: Option<&'a str>,
    /// Tools offered on this request.
    pub tools: &'a [ToolDefinition],
    /// The whole `<system-reminder>` block that opens the derived context: the
    /// block assembled for the main session (`reminder::reminder_message`), or
    /// the briefing wrapped verbatim for a subagent launch.
    pub reminder: Option<&'a str>,
    /// The explanatory paragraph at the top of the reminder, as stored by the
    /// session (`App::user_instructions`). `None` when there is none — a
    /// subagent briefing, for example.
    pub instructions: Option<&'a str>,
    /// The derived conversation, **without** the reminder
    /// (`context::context_messages_with_origins`).
    pub messages: &'a [ContextMessage],
    /// Where each user-role text in those messages came from, in message
    /// order — this is what splits the user's share. User text with no
    /// recorded origin counts as typed.
    pub origins: &'a [TextSegment],
    /// Tokens charged for one attached image.
    pub image_tokens: usize,
}

/// Assign every token carried by `sources` to its [`Category`]; `count` is the
/// token counter (the app's `app::count_tokens`, anything in tests).
#[must_use]
pub fn breakdown(sources: &Sources<'_>, count: &dyn Fn(&str) -> usize) -> Breakdown {
    let mut slices: Vec<Slice> = Vec::new();
    let prompt = sources
        .system_prompt
        .filter(|prompt| !prompt.trim().is_empty());
    if let Some(prompt) = prompt {
        slices.push(prompt_slice(prompt, count));
    }
    slices.push(tools_slice(sources.tools, count));

    // Any part of the reminder no section header claims: the session never
    // writes such text, but its tokens must not vanish from the total. It
    // travels as a user message, so it is counted with the messages.
    let (mut sections, stray) = reminder_slices(sources.reminder, sources.instructions, count);
    slices.append(&mut sections);
    slices.push(messages_slice(sources, count, stray));

    slices.retain(|slice| slice.tokens > 0 || slice.category == Category::Messages);
    slices.sort_by_key(|slice| slice.category);
    Breakdown { slices }
}

/// One expandable row.
fn part(label: impl Into<String>, tokens: usize) -> Part {
    Part {
        label: label.into(),
        tokens,
    }
}

/// The system-prompt block: one part per markdown heading — the persona's
/// `# System prompt`, the boundary-appended `## Environment` and
/// `## Scratchpad` (`docs/architecture/environment.md`). The label is the
/// heading text and the range runs to the next heading; `#` lines in fenced
/// examples belong to their block's body. Text before the first heading (an
/// override prompt with no headings at all) forms its own block.
fn prompt_slice(prompt: &str, count: &dyn Fn(&str) -> usize) -> Slice {
    let parts: Vec<Part> = prompt_blocks(prompt)
        .into_iter()
        .map(|(label, text)| part(label, count(text)))
        .collect();
    Slice::of(Category::SystemPrompt, count(prompt), parts.len(), parts)
}

/// Tools: one part per definition, labelled with its wire name.
fn tools_slice(tools: &[ToolDefinition], count: &dyn Fn(&str) -> usize) -> Slice {
    let parts: Vec<Part> = tools
        .iter()
        .map(|tool| part(tool.name.clone(), count(&tool.schema)))
        .collect();
    Slice::summed(Category::SystemTools, tools.len(), parts)
}

/// The conversation slice: a part for the messages, plus the stray reminder
/// text (possibly zero).
fn messages_slice(sources: &Sources<'_>, count: &dyn Fn(&str) -> usize, stray: usize) -> Slice {
    Slice::summed(
        Category::Messages,
        sources.messages.len(),
        message_parts(sources, count, stray),
    )
}

/// Split the system prompt at its headings.
fn prompt_blocks(prompt: &str) -> Vec<(String, &str)> {
    let mut starts: Vec<(usize, String)> = Vec::new();
    let mut scanner = BlockScanner::new();
    let mut offset = 0;
    for piece in prompt.split_inclusive('\n') {
        let line = piece.trim_end_matches(['\n', '\r']);
        let is_prose = scanner.classify(line) == LineKind::Prose;
        // A fenced example's `#` line is body text, not a heading.
        if let Some((_, heading)) = is_prose.then(|| heading_level(line)).flatten() {
            starts.push((offset, heading.to_owned()));
        }
        offset += piece.len();
    }
    if starts.first().is_none_or(|(start, _)| *start > 0) {
        starts.insert(0, (0, Category::SystemPrompt.label().to_owned()));
    }
    let mut blocks = Vec::with_capacity(starts.len());
    for (index, (start, label)) in starts.iter().enumerate() {
        let stop = starts
            .get(index + 1)
            .map_or(prompt.len(), |(next, _)| *next);
        let text = prompt[*start..stop].trim_end();
        if !text.trim().is_empty() {
            blocks.push((label.clone(), text));
        }
    }
    blocks
}

/// Cut the reminder into sections; also returns the byte count of text no
/// section claimed.
///
/// The instructions paragraph is the stored text itself (`instructions`),
/// located whole inside the reminder: `AGENTS.md` is the user's own writing
/// and may quote any heading, so no heading inside it may split it. The
/// listings that follow — skills, agent types and secrets, in the order the
/// session renders them — are cut by heading, each searched for from the
/// **end**, where the session wrote it. The ranges cover the whole text: the
/// opening shell joins the first section and the closing tag joins the last,
/// so the parts add up to the reminder exactly. No recognizable section means
/// an empty list.
fn reminder_slices<'a>(
    reminder: Option<&'a str>,
    instructions: Option<&str>,
    count: &dyn Fn(&str) -> usize,
) -> (Vec<Slice>, usize) {
    let Some(text) = reminder.filter(|text| !text.trim().is_empty()) else {
        return (Vec::new(), 0);
    };
    let sections = reminder_sections(text, instructions);
    if sections.is_empty() {
        return (Vec::new(), count(text));
    }
    let slices = sections
        .into_iter()
        .map(|(category, section)| {
            let items = section_items(category, section);
            let parts: Vec<Part> = items
                .iter()
                .map(|(label, item)| part(label.clone(), count(item)))
                .collect();
            Slice::of(category, count(section), items.len(), parts)
        })
        .collect();
    (slices, 0)
}

fn reminder_sections<'a>(
    reminder: &'a str,
    instructions: Option<&str>,
) -> Vec<(Category, &'a str)> {
    let mut cuts: Vec<(usize, Category)> = Vec::new();
    // Where listings may start: after the instructions, when there are any.
    let mut listings_start = 0;
    let instructions = instructions.map(str::trim).filter(|text| !text.is_empty());
    if let Some(docs) = instructions
        && let Some(at) = reminder.find(docs)
    {
        cuts.push((0, Category::ProjectDocs));
        listings_start = at + docs.len();
    }
    let headers = [
        (
            Category::Secrets,
            zeroth_model::secrets::SECRET_LISTING_HEADER,
        ),
        (Category::AgentTypes, crate::subagents::AGENT_LISTING_HEADER),
        (Category::Skills, crate::skills::SKILL_LISTING_HEADER),
    ];
    // Search rendered order backwards, narrowing the window on every hit.
    let mut end = reminder.len();
    for (category, header) in headers {
        let hit = line_start_rfind(&reminder[..end], header);
        if let Some(at) = hit.filter(|at| *at >= listings_start) {
            cuts.push((at, category));
            end = at;
        }
    }
    cuts.sort_by_key(|(at, _)| *at);
    (0..cuts.len())
        .map(|index| {
            let start = if index == 0 { 0 } else { cuts[index].0 };
            let stop = cuts
                .get(index + 1)
                .map_or(reminder.len(), |(next, _)| *next);
            (cuts[index].1, &reminder[start..stop])
        })
        .collect()
}

/// The last place `needle` starts a line in `hay`.
fn line_start_rfind(hay: &str, needle: &str) -> Option<usize> {
    for (at, _) in hay.rmatch_indices(needle) {
        if at == 0 || hay[..at].ends_with('\n') {
            return Some(at);
        }
    }
    None
}

/// A section's items, each labelled: `AGENTS.md` files by their
/// `Contents of {path} (…):` heading, listings by their `- name: …` rows.
fn section_items(category: Category, section: &str) -> Vec<(String, &str)> {
    if category == Category::ProjectDocs {
        return doc_files(section);
    }
    section
        .lines()
        .filter_map(|line| {
            let row = line.strip_prefix("- ")?;
            Some((listing_label(row).to_owned(), line))
        })
        .collect()
}

/// The name on a listing row: a skill or agent type up to `: ` (or its
/// ` (Tools: …)` suffix), a secret up to the end of its `<secret:NAME>`
/// placeholder.
fn listing_label(row: &str) -> &str {
    if let Some(secret) = row.strip_prefix("<secret:") {
        return secret.split('>').next().unwrap_or(secret);
    }
    let colon = row.find(": ");
    let suffix = row.find(" (");
    let end = match (colon, suffix) {
        (Some(a), Some(b)) => a.min(b),
        (Some(at), None) | (None, Some(at)) => at,
        (None, None) => row.len(),
    };
    row[..end].trim()
}

/// The files inside the instructions section: each `Contents of {path}
/// ({note}):` heading (`project_doc::doc_heading`) through the next one,
/// labelled with the path.
fn doc_files(section: &str) -> Vec<(String, &str)> {
    let mut marks: Vec<(usize, String)> = Vec::new();
    let mut offset = 0;
    for line in section.split_inclusive('\n') {
        if let Some(path) = doc_heading_path(line.trim_end()) {
            marks.push((offset, path.to_owned()));
        }
        offset += line.len();
    }
    (0..marks.len())
        .map(|index| {
            let (start, path) = &marks[index];
            let end = marks
                .get(index + 1)
                .map_or(section.len(), |(next, _)| *next);
            (path.clone(), section[*start..end].trim_end())
        })
        .collect()
}

/// The path in a `Contents of {path} ({note}):` heading.
fn doc_heading_path(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("Contents of ")?;
    let notes = [
        zeroth_fs::project_doc::DOC_CHECKED_IN_NOTE,
        zeroth_fs::project_doc::DOC_OVERRIDE_NOTE,
    ];
    for note in notes {
        if let Some(path) = rest.strip_suffix(&format!(" ({note}):")) {
            return Some(path);
        }
    }
    None
}

/// Running per-category totals for the conversation's parts.
#[derive(Debug, Default)]
struct Tallies {
    typed: usize,
    shell: usize,
    notices: usize,
    summary: usize,
    replies: usize,
    calls: usize,
    results: usize,
    images: usize,
    reminder: usize,
}

impl Tallies {
    fn into_parts(self) -> Vec<Part> {
        let rows = [
            ("Your messages", self.typed),
            ("Shell commands", self.shell),
            ("App notices", self.notices),
            ("Summary", self.summary),
            ("Replies", self.replies),
            ("Tool calls", self.calls),
            ("Tool results", self.results),
            ("Images", self.images),
            ("Reminder", self.reminder),
        ];
        rows.into_iter()
            .map(|(label, tokens)| part(label, tokens))
            .collect()
    }
}

/// The conversation's parts: typed text, `!` commands and their output, app
/// notices, compaction summaries, replies, tool calls (name and arguments),
/// tool results (including image-read attachment notes), attached images — and
/// any reminder text `stray` that no heading claimed. User-role messages count
/// whole, which is the dashboard rule (`app::estimate_messages_tokens`);
/// derived-origin text is then taken back out of that share, so the parts
/// still add up to the message.
fn message_parts(sources: &Sources<'_>, count: &dyn Fn(&str) -> usize, stray: usize) -> Vec<Part> {
    let mut tally = Tallies {
        reminder: stray,
        ..Tallies::default()
    };
    let mut origins = sources.origins.iter().peekable();
    for (index, message) in sources.messages.iter().enumerate() {
        // Origins arrive in message order, so one cursor walks them all.
        while origins.next_if(|segment| segment.message < index).is_some() {}
        if matches!(message.role, ContextRole::User | ContextRole::System) {
            let whole = count(&message.text);
            let claimed = apply_origins(&mut tally, message, index, &mut origins, count, whole);
            tally.typed += whole.saturating_sub(claimed);
        } else if message.role == ContextRole::Assistant {
            tally.replies += count(&message.text);
        } else {
            tally.results += count(&message.text);
        }
        tally.images += message.images.len() * sources.image_tokens;
        for call in &message.tool_calls {
            tally.calls += count(&call.name) + count(&call.arguments);
        }
    }
    tally.into_parts()
}

/// Move the text covered by this message's recorded origins into the matching
/// buckets; returns how many tokens were claimed, capped at `whole`.
fn apply_origins(
    tally: &mut Tallies,
    message: &ContextMessage,
    index: usize,
    origins: &mut std::iter::Peekable<std::slice::Iter<'_, TextSegment>>,
    count: &dyn Fn(&str) -> usize,
    whole: usize,
) -> usize {
    let mut claimed = 0;
    while let Some(segment) = origins.next_if(|segment| segment.message == index) {
        let bucket = match segment.origin {
            TextOrigin::Typed => continue,
            TextOrigin::Shell => &mut tally.shell,
            TextOrigin::Notice => &mut tally.notices,
            TextOrigin::Attachment => &mut tally.results,
            TextOrigin::Summary => &mut tally.summary,
            TextOrigin::Reminder => &mut tally.reminder,
        };
        let tokens = message
            .text
            .get(segment.range.clone())
            .map_or(0, count)
            // An overlapping or out-of-range origin must never drive the
            // already-counted share negative: this is a display, so undercount
            // rather than panic.
            .min(whole.saturating_sub(claimed));
        *bucket += tokens;
        claimed += tokens;
    }
    claimed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::{ContextToolCall, TextOrigin, TextSegment};

    /// The test counter: a token is one byte, so every sum is checkable by
    /// hand.
    fn bytes(text: &str) -> usize {
        text.len()
    }

    fn tool(name: &str, schema: &str) -> ToolDefinition {
        ToolDefinition {
            name: name.into(),
            schema: schema.into(),
        }
    }

    fn of(sources: Sources<'_>) -> Breakdown {
        breakdown(&sources, &bytes)
    }

    fn tokens(breakdown: &Breakdown, category: Category) -> usize {
        breakdown.slice(category).map_or(0, |slice| slice.tokens)
    }

    fn pairs(breakdown: &Breakdown, category: Category) -> Vec<(String, usize)> {
        let Some(slice) = breakdown.slice(category) else {
            return Vec::new();
        };
        let mut rows: Vec<(String, usize)> = slice
            .parts
            .iter()
            .map(|part| (part.label.clone(), part.tokens))
            .collect();
        rows.truncate(slice.parts.len());
        rows
    }

    fn pair(label: &str, tokens: usize) -> (String, usize) {
        (label.to_owned(), tokens)
    }

    fn item_count(breakdown: &Breakdown, category: Category) -> usize {
        breakdown.slice(category).map_or(0, |slice| slice.items)
    }

    /// A breakdown whose only sources are the fields passed in.
    fn only(
        prompt: Option<&str>,
        tools: &[ToolDefinition],
        reminder: Option<&str>,
        instructions: Option<&str>,
        messages: &[ContextMessage],
        origins: &[TextSegment],
        image_tokens: usize,
    ) -> Breakdown {
        breakdown(
            &Sources {
                system_prompt: prompt,
                tools,
                reminder,
                instructions,
                messages,
                origins,
                image_tokens,
            },
            &bytes,
        )
    }

    fn prompt_only(prompt: &str) -> Breakdown {
        only(Some(prompt), &[], None, None, &[], &[], 0)
    }

    fn tools_only(tools: &[ToolDefinition]) -> Breakdown {
        only(None, tools, None, None, &[], &[], 0)
    }

    fn reminder_only(text: &str) -> Breakdown {
        only(None, &[], Some(text), None, &[], &[], 0)
    }

    fn reminder_docs(text: &str, docs: &str) -> Breakdown {
        only(None, &[], Some(text), Some(docs), &[], &[], 0)
    }

    fn messages_only(
        messages: &[ContextMessage],
        origins: &[TextSegment],
        image_tokens: usize,
    ) -> Breakdown {
        only(None, &[], None, None, messages, origins, image_tokens)
    }

    /// A counter over `Rc<Cell<usize>>` that reports how often it ran.
    fn ticking() -> (std::rc::Rc<std::cell::Cell<usize>>, impl Fn(&str) -> usize) {
        let calls = std::rc::Rc::new(std::cell::Cell::new(0));
        let seen = std::rc::Rc::clone(&calls);
        let counter = move |text: &str| {
            seen.set(seen.get() + 1);
            text.len()
        };
        (calls, counter)
    }

    // ---- offered tools ----

    #[test]
    fn a_definition_carries_the_wire_name_and_the_schema_as_sent() {
        let spec = serde_json::json!({
            "type": "function",
            "function": {
                "name": "bash",
                "description": "Run it.",
                "parameters": {},
            },
        });
        let def = ToolDefinition::from_spec(&spec);
        assert_eq!(def.schema, spec.to_string());
        assert_eq!(def.name, "bash");
        let offered = ToolDefinition::from_specs(&[spec.clone(), spec]);
        assert_eq!(offered.len(), 2, "one definition per offered tool");
    }

    // ===== the usage ledger =====

    #[test]
    fn the_ledger_sums_every_frame_and_counts_the_requests() {
        let frame = |input, output, cached, cache_write, reasoning| TokenUsage {
            input,
            output,
            cached,
            cache_write,
            reasoning,
        };
        let mut ledger = UsageLedger::default();
        assert_eq!(ledger.cache_share(), None, "nothing reported yet");
        for usage in [
            frame(1_000, 50, 800, 100, 10),
            frame(3_000, 150, 2_200, 0, 0),
        ] {
            ledger.record(&usage);
        }
        assert_eq!(ledger.requests, 2);
        assert_eq!((ledger.input, ledger.output), (4_000, 200));
        assert_eq!((ledger.cached, ledger.cache_write), (3_000, 100));
        assert_eq!(ledger.cache_share(), Some(0.75));
    }

    #[test]
    fn one_requests_cache_share_is_its_reads_over_its_input() {
        let usage = TokenUsage {
            input: 400,
            output: 9,
            cached: 100,
            ..TokenUsage::default()
        };
        assert_eq!(cache_share(&usage), Some(0.25), "100 of 400 input tokens");
        assert_eq!(
            cache_share(&TokenUsage::default()),
            None,
            "no input, no share"
        );
    }

    // ===== system prompt and tools =====

    #[test]
    fn the_system_prompt_is_one_slice_split_at_its_headings() {
        let persona = "# System prompt\n\nBe terse.";
        let env = "## Environment\n\nDate x";
        let scratch = "## Scratchpad\n\n/tmp/s";
        let prompt = format!("{persona}\n\n{env}\n\n{scratch}");
        let breakdown = prompt_only(&prompt);
        assert_eq!(tokens(&breakdown, Category::SystemPrompt), prompt.len());
        assert_eq!(
            pairs(&breakdown, Category::SystemPrompt),
            vec![
                pair("System prompt", persona.len()),
                pair("Environment", env.len()),
                pair("Scratchpad", scratch.len()),
            ]
        );
        assert_eq!(item_count(&breakdown, Category::SystemPrompt), 3);
    }

    #[test]
    fn a_hash_inside_a_code_fence_is_not_a_heading() {
        // A shell comment inside a fenced example is body text and starts no
        // block; `#` without a following space is not a heading either.
        let body = "# System prompt\n\n#1 rule. Run:\n\n```bash\n# install first\nmake\n```";
        let prompt = format!("{body}\n\n## Environment\n\nDate x");
        let breakdown = prompt_only(&prompt);
        assert_eq!(
            pairs(&breakdown, Category::SystemPrompt),
            vec![
                pair("System prompt", body.len()),
                pair("Environment", "## Environment\n\nDate x".len()),
            ]
        );
    }

    #[test]
    fn a_prompt_with_no_heading_is_one_block() {
        let breakdown = prompt_only("You are a helpful bot.");
        assert_eq!(
            pairs(&breakdown, Category::SystemPrompt),
            vec![pair("System prompt", "You are a helpful bot.".len())]
        );
    }

    #[test]
    fn tools_are_counted_individually_in_one_slice() {
        let tools = [
            tool("bash", "aaaaaaaaaa"),
            tool("read", "bbbbb"),
            tool("web_search", "cccccccc"),
        ];
        let breakdown = tools_only(&tools);
        assert_eq!(tokens(&breakdown, Category::SystemTools), 23);
        assert_eq!(
            pairs(&breakdown, Category::SystemTools),
            vec![pair("bash", 10), pair("web_search", 8), pair("read", 5)]
        );
        assert_eq!(item_count(&breakdown, Category::SystemTools), 3);
        let categories: Vec<Category> = breakdown.slices.iter().map(|s| s.category).collect();
        assert_eq!(categories, [Category::SystemTools, Category::Messages]);
    }

    #[test]
    fn parts_are_largest_first_and_ties_keep_their_order() {
        let tools = [tool("a", "x"), tool("b", "xxx"), tool("c", "xxx")];
        let breakdown = tools_only(&tools);
        assert_eq!(
            pairs(&breakdown, Category::SystemTools),
            vec![pair("b", 3), pair("c", 3), pair("a", 1)]
        );
    }

    // ===== reminder sections =====

    /// The reminder the session actually assembles.
    fn reminder(sections: &[&str]) -> String {
        zeroth_state::reminder::reminder_message(sections)
    }

    fn docs_section() -> String {
        format!(
            "{}\n\nContents of /repo/AGENTS.md (project instructions, checked into the codebase):\n\nUse TDD.\n\nContents of /repo/app/AGENTS.md (project instructions, checked into the codebase):\n\nKeep it pure.",
            zeroth_fs::project_doc::INSTRUCTIONS_PREAMBLE
        )
    }

    const SKILL_ROWS: &str = "- dataviz: Charts and plots\n- haiku-writer: Poems";
    const AGENT_ROWS: &str =
        "- general-purpose: Anything (Tools: All)\n- explore (Tools: Read, Grep)";
    const SECRET_ROWS: &str = "- <secret:GITHUB_TOKEN>: the CI bot\n- <secret:NPM>";

    fn skills_section() -> String {
        crate::skills::skill_section(SKILL_ROWS)
    }

    fn agents_section() -> String {
        crate::subagents::agent_section(AGENT_ROWS)
    }

    fn secrets_section() -> String {
        zeroth_model::secrets::secret_section(SECRET_ROWS)
    }

    /// The complete four-section reminder, plus the sections themselves.
    fn full_reminder() -> (String, [String; 4]) {
        let sections = [
            docs_section(),
            skills_section(),
            agents_section(),
            secrets_section(),
        ];
        let refs: Vec<&str> = sections.iter().map(String::as_str).collect();
        (reminder(&refs), sections)
    }

    fn sorted_labels(breakdown: &Breakdown, category: Category) -> Vec<String> {
        let mut labels: Vec<String> = pairs(breakdown, category)
            .into_iter()
            .map(|(label, _)| label)
            .collect();
        labels.sort();
        labels
    }

    #[test]
    fn the_reminder_splits_into_its_sections_and_adds_up() {
        let (text, [docs, skills, agents, secrets]) = full_reminder();
        let breakdown = reminder_docs(&text, &docs);
        // Every byte of the reminder lands in exactly one section.
        let categories = [
            Category::ProjectDocs,
            Category::Skills,
            Category::AgentTypes,
            Category::Secrets,
        ];
        let summed: usize = categories.iter().map(|&c| tokens(&breakdown, c)).sum();
        assert_eq!(summed, text.len());
        // The shell's opening — tags and preamble — joins the first section;
        // each later one runs from its heading to the next (the closing tag
        // rides with the last).
        let opening = text.find(&docs).expect("docs appear in the reminder");
        let closing = "\n</system-reminder>".len();
        let expected = [
            (Category::ProjectDocs, opening + docs.len() + 2),
            (Category::Skills, skills.len() + 2),
            (Category::AgentTypes, agents.len() + 2),
            (Category::Secrets, secrets.len() + closing),
        ];
        for (category, want) in expected {
            assert_eq!(tokens(&breakdown, category), want, "{category:?}");
        }
    }

    #[test]
    fn each_section_names_its_items() {
        let (text, [docs, ..]) = full_reminder();
        let breakdown = reminder_docs(&text, &docs);
        assert_eq!(
            sorted_labels(&breakdown, Category::ProjectDocs),
            ["/repo/AGENTS.md", "/repo/app/AGENTS.md"]
        );
        assert_eq!(
            sorted_labels(&breakdown, Category::Skills),
            ["dataviz", "haiku-writer"]
        );
        assert_eq!(
            sorted_labels(&breakdown, Category::AgentTypes),
            ["explore", "general-purpose"]
        );
        assert_eq!(
            sorted_labels(&breakdown, Category::Secrets),
            ["GITHUB_TOKEN", "NPM"]
        );
        // A listed item costs only its own row.
        let dataviz = pair("dataviz", "- dataviz: Charts and plots".len());
        assert!(
            pairs(&breakdown, Category::Skills).contains(&dataviz),
            "{:?}",
            pairs(&breakdown, Category::Skills)
        );
        assert_eq!(item_count(&breakdown, Category::ProjectDocs), 2);
        assert_eq!(item_count(&breakdown, Category::Secrets), 2);
    }

    #[test]
    fn a_subagents_briefing_is_split_the_same_way() {
        // A launched subagent opens with a separately wrapped skills section.
        let text = crate::skills::listing_message("- dataviz: Charts and plots");
        let breakdown = reminder_only(&text);
        assert_eq!(tokens(&breakdown, Category::Skills), text.len());
        assert_eq!(tokens(&breakdown, Category::ProjectDocs), 0);
        assert_eq!(
            pairs(&breakdown, Category::Skills),
            vec![pair("dataviz", "- dataviz: Charts and plots".len())]
        );
    }

    #[test]
    fn instructions_quoting_a_listing_header_stay_instructions() {
        // `AGENTS.md` is the user's own text and may quote anything, a skills
        // header included. Listings are searched only after the stored
        // instructions, so the quote stays part of docs.
        let docs = format!(
            "{}\n\nContents of /repo/AGENTS.md (project instructions, checked into the codebase):\n\nThe reminder reads:\n{}\n- not-a-skill: quoted",
            zeroth_fs::project_doc::INSTRUCTIONS_PREAMBLE,
            crate::skills::SKILL_LISTING_HEADER
        );
        let skills = skills_section();
        let text = reminder(&[&docs, &skills]);
        let breakdown = reminder_docs(&text, &docs);
        let closing = "\n</system-reminder>".len();
        assert_eq!(tokens(&breakdown, Category::Skills), skills.len() + closing);
        assert_eq!(
            sorted_labels(&breakdown, Category::Skills),
            ["dataviz", "haiku-writer"]
        );
    }

    #[test]
    fn instructions_quoting_a_header_the_reminder_lacks_stay_instructions() {
        // The instructions count as the session stored them, never by heading:
        // when `AGENTS.md` quotes skill and secret headers and the session
        // lists neither, the quote is still the user's whole text.
        let docs = format!(
            "{}\n\nContents of /repo/AGENTS.md (project instructions, checked into the codebase):\n\nThe reminder reads:\n{}\n- not-a-skill: quoted\n{}\n- <secret:NOT_ONE>",
            zeroth_fs::project_doc::INSTRUCTIONS_PREAMBLE,
            crate::skills::SKILL_LISTING_HEADER,
            zeroth_model::secrets::SECRET_LISTING_HEADER,
        );
        let agents = agents_section();
        let text = reminder(&[&docs, &agents]);
        let breakdown = reminder_docs(&text, &docs);
        let opening = text.find(&docs).expect("docs appear in the reminder");
        assert_eq!(
            tokens(&breakdown, Category::ProjectDocs),
            opening + docs.len() + 2
        );
        for absent in [Category::Skills, Category::Secrets] {
            assert_eq!(tokens(&breakdown, absent), 0, "{absent:?} listed nothing");
        }
        assert_eq!(
            tokens(&breakdown, Category::AgentTypes),
            agents.len() + "\n</system-reminder>".len()
        );
    }

    #[test]
    fn a_reminder_with_no_known_section_still_counts_as_conversation() {
        // The session never writes this, but its tokens must not leak out of
        // the total: an unrecognized reminder travels as a user message, so it
        // counts with the messages.
        let text = "<system-reminder>\nsomething else\n</system-reminder>";
        let breakdown = reminder_only(text);
        assert_eq!(tokens(&breakdown, Category::Messages), text.len());
        assert_eq!(
            pairs(&breakdown, Category::Messages),
            vec![pair("Reminder", text.len())]
        );
    }

    // ===== messages =====

    fn msg(role: ContextRole, text: &str) -> ContextMessage {
        ContextMessage::new(role, text)
    }

    fn seg(message: usize, range: std::ops::Range<usize>, origin: TextOrigin) -> TextSegment {
        TextSegment {
            message,
            range,
            origin,
        }
    }

    #[test]
    fn messages_split_by_what_they_are() {
        let mut user = msg(ContextRole::User, "look at this");
        user.images = vec!["/a.png".into(), "/b.png".into()];
        let call = ContextToolCall {
            id: "call_0".into(),
            name: "read".into(),
            arguments: "{\"path\":\"x\"}".into(),
        };
        let calls = ContextMessage::assistant_tool_calls("On it.", vec![call]);
        let result = ContextMessage::tool_result("call_0", "file contents here");
        let reply = msg(ContextRole::Assistant, "Done.");
        let messages = [user, calls, result, reply];
        let breakdown = messages_only(&messages, &[], 100);
        assert_eq!(
            pairs(&breakdown, Category::Messages),
            vec![
                pair("Images", 200),
                pair("Tool results", "file contents here".len()),
                pair("Tool calls", "read".len() + "{\"path\":\"x\"}".len()),
                pair("Your messages", "look at this".len()),
                pair("Replies", "On it.".len() + "Done.".len()),
            ]
        );
        assert_eq!(
            tokens(&breakdown, Category::Messages),
            200 + 18 + 4 + 12 + 12 + 6 + 5
        );
        assert_eq!(item_count(&breakdown, Category::Messages), 4);
    }

    #[test]
    fn the_users_share_splits_by_where_each_text_came_from() {
        // `!` commands and app notices ride as user text and merge with the
        // typed input around them; the origins recorded while deriving tell
        // them apart, leaving only typed text under "Your messages".
        let text = "hello\n\n$ ls\nfile.txt\n\n[system] Copied\n\nand now";
        let messages = [msg(ContextRole::User, text)];
        let origins = [
            seg(0, 0..5, TextOrigin::Typed),
            seg(0, 7..20, TextOrigin::Shell),
            seg(0, 22..37, TextOrigin::Notice),
            seg(0, 39..46, TextOrigin::Typed),
        ];
        let breakdown = messages_only(&messages, &origins, 0);
        let shell = 13;
        let notice = 15;
        assert_eq!(
            pairs(&breakdown, Category::Messages),
            vec![
                pair("Your messages", text.len() - shell - notice),
                pair("App notices", notice),
                pair("Shell commands", shell),
            ]
        );
        assert_eq!(tokens(&breakdown, Category::Messages), text.len());
    }

    #[test]
    fn the_compaction_summary_and_an_image_reads_note_are_their_own_parts() {
        let bridge = "PREFIX\nwe did the thing";
        let merged = format!("do the thing\n\n{bridge}");
        let note = "[image read: /a.png]";
        let mut attached = msg(ContextRole::User, note);
        attached.images = vec!["/a.png".into()];
        let messages = [
            msg(ContextRole::User, &merged),
            msg(ContextRole::Assistant, "ok"),
            attached,
        ];
        let origins = [
            seg(0, 0..12, TextOrigin::Typed),
            seg(0, 14..merged.len(), TextOrigin::Summary),
            seg(2, 0..note.len(), TextOrigin::Attachment),
        ];
        let breakdown = messages_only(&messages, &origins, 100);
        assert_eq!(
            pairs(&breakdown, Category::Messages),
            vec![
                pair("Images", 100),
                pair("Summary", bridge.len()),
                pair("Tool results", note.len()),
                pair("Your messages", merged.len() - bridge.len()),
                pair("Replies", 2),
            ]
        );
    }

    #[test]
    fn user_text_with_no_noted_origin_is_the_users() {
        let messages = [msg(ContextRole::User, "typed")];
        let breakdown = messages_only(&messages, &[], 0);
        assert_eq!(
            pairs(&breakdown, Category::Messages),
            vec![pair("Your messages", 5)]
        );
    }

    #[test]
    fn an_empty_conversation_still_lists_its_messages() {
        let breakdown = of(Sources::default());
        assert_eq!(breakdown.total(), 0);
        assert_eq!(breakdown.slices.len(), 1, "only Messages: {breakdown:?}");
        let listed = breakdown.slice(Category::Messages).expect("always listed");
        assert_eq!(listed.tokens, 0);
        assert!(listed.parts.is_empty());
    }

    // ===== the memo =====

    #[test]
    fn a_memo_counts_each_text_once_across_passes() {
        let (calls, counter) = ticking();
        let mut memo = CountMemo::default();
        assert_eq!(memo.count("hello", &counter), 5);
        assert_eq!(memo.count("hello", &counter), 5, "the same pass, again");
        assert_eq!(calls.get(), 1);
        memo.finish_pass();
        assert_eq!(memo.count("hello", &counter), 5, "the next pass");
        assert_eq!(memo.count("world!", &counter), 6);
        assert_eq!(calls.get(), 2, "only a text never seen was counted");
    }

    #[test]
    fn a_memo_forgets_what_the_last_pass_did_not_count() {
        let (calls, counter) = ticking();
        let mut memo = CountMemo::default();
        memo.count("left the window", &counter);
        memo.finish_pass();
        memo.count("stayed", &counter);
        memo.finish_pass();
        memo.count("stayed", &counter);
        assert_eq!(calls.get(), 2, "one per pass, not one per call");
        memo.count("left the window", &counter);
        assert_eq!(calls.get(), 3, "a text a pass skipped starts over");
    }

    #[test]
    fn a_memoized_count_is_the_counters_own() {
        let tools = [tool("bash", "xxxx"), tool("web_search", "yy")];
        let skills = skills_section();
        let text = reminder(&[&skills]);
        let messages = [
            msg(ContextRole::User, "hi"),
            msg(ContextRole::Assistant, "hello"),
            msg(ContextRole::User, "hi"),
        ];
        let sources = Sources {
            system_prompt: Some("# A\n\nBe terse.\n\n# B\n\nBe kind."),
            tools: &tools,
            reminder: Some(&text),
            messages: &messages,
            ..Sources::default()
        };
        let memo = std::cell::RefCell::new(CountMemo::default());
        let from_memo = || {
            breakdown(&sources, &|text: &str| {
                memo.borrow_mut().count(text, &bytes)
            })
        };
        let direct = of(sources);
        assert_eq!(from_memo(), direct);
        memo.borrow_mut().finish_pass();
        assert_eq!(from_memo(), direct, "the second pass reuses the memo");
    }

    // ===== the whole page =====

    #[test]
    fn slices_run_in_request_order_and_empty_ones_are_left_out() {
        let tools = [tool("bash", "xxxx")];
        let skills = skills_section();
        let text = reminder(&[&skills]);
        let messages = [msg(ContextRole::User, "hi")];
        let breakdown = only(
            Some("Be terse."),
            &tools,
            Some(&text),
            None,
            &messages,
            &[],
            0,
        );
        let seen: Vec<Category> = breakdown.slices.iter().map(|s| s.category).collect();
        let expected = [
            Category::SystemPrompt,
            Category::SystemTools,
            Category::Skills,
            Category::Messages,
        ];
        assert_eq!(seen, expected);
        let fixed = "Be terse.".len() + "xxxx".len() + 2;
        assert_eq!(breakdown.total(), text.len() + fixed);
        assert_eq!(breakdown.largest(), Some(Category::Skills));
    }

    #[test]
    fn the_categories_read_as_the_page_names_them() {
        let labels: Vec<&str> = Category::ALL.iter().map(|c| c.label()).collect();
        let expected = [
            "System prompt",
            "System tools",
            "Project docs",
            "Skills",
            "Agent types",
            "Secrets",
            "Messages",
        ];
        assert_eq!(labels, expected);
        assert_eq!(Category::SystemTools.unit(), ("tool", "tools"));
    }
}
