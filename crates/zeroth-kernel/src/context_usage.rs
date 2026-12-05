//! `/context` 页面的纯逻辑内核：按类别说清上下文窗口被什么占满，以及提供方对承载
//! 它的那些请求报告了怎样的用量。见 `docs/architecture/context-usage.md`。
//!
//! [`breakdown`] 接收的是**请求实际携带的**窗口——系统提示词、客户端原样序列化的
//! 工具 schema、派生上下文开头那段 `<system-reminder>`、派生出的消息——再把每个
//! token 归到它所属的 [`Category`]，每个类别还带自己的 [`Part`] 供页面展开细节。
//! 这里绝不二次建模请求：reminder 的说明就是会话存下的那段文本，其中的清单按各自
//! 贡献者写下的标题定位，工具按 wire 名、消息按角色与派生时记下的来源归类，所以
//! 页面描述的上下文不可能偏离模型真正拿到的那份。计数器由外部注入，正因如此，测试
//! 里每个归属都能手算核对（在那里一个 token 就是一个字节）。
//!
//! [`UsageLedger`] 是另一半：提供方自己上报的用量帧，累加而成，从不估算。
//!
//! [`CountMemo`] 让实时页面保持廉价：对话一动就重新计数，而每段文本计数的备忘录
//! 意味着重算时只需对新增内容分词。

use crate::context::{ContextMessage, ContextRole, TextOrigin, TextSegment};
#[cfg(test)]
use crate::stream::TokenUsage;
pub use zeroth_model::context::ToolDefinition;
pub use zeroth_model::context_usage::{
    Breakdown, Category, CountMemo, Part, Slice, UsageLedger, cache_share,
};

/// 一次请求携带的全部材料，以借用形式传入——也就是 [`breakdown`] 要归属的输入。
#[derive(Debug, Clone, Copy, Default)]
pub struct Sources<'a> {
    /// 系统提示词，按发送时的样子。
    pub system_prompt: Option<&'a str>,
    /// 本次请求提供的工具。
    pub tools: &'a [ToolDefinition],
    /// 派生上下文开头的那整段 `<system-reminder>`——主会话拼好的块
    /// （`reminder::reminder_message`），或子代理启动时原样包好的简报。
    pub reminder: Option<&'a str>,
    /// reminder 开头的说明段落，按会话存下的样子（`App::user_instructions`）。
    /// 不带说明时为 `None`，子代理的简报就属于这种。
    pub instructions: Option<&'a str>,
    /// 派生出的对话，**不含** reminder（`context::context_messages_with_origins`）。
    pub messages: &'a [ContextMessage],
    /// 这些消息里每段 user 角色文本的来源，按消息顺序排列——用户份额据此按来源
    /// 拆分。没记来源的 user 文本算作手动输入。
    pub origins: &'a [TextSegment],
    /// 一张图片附件按多少 token 计。
    pub image_tokens: usize,
}

/// 把 `sources` 携带的每个 token 归到对应 [`Category`]；`count` 是 token 计数器
/// （应用里是 `app::count_tokens`，测试里随意）。
#[must_use]
pub fn breakdown(sources: &Sources<'_>, count: &dyn Fn(&str) -> usize) -> Breakdown {
    let mut slices: Vec<Slice> = Vec::new();
    if let Some(prompt) = sources
        .system_prompt
        .filter(|prompt| !prompt.trim().is_empty())
    {
        slices.push(prompt_slice(prompt, count));
    }
    slices.push(tools_slice(sources.tools, count));

    // reminder 里没有任何段落标题认领的部分：会话从不写这种东西，但 token 绝不能
    // 从总数里漏掉。它以 user 消息的身份随行，所以和消息一起计数。
    let (mut reminder_slices, stray) =
        reminder_slices(sources.reminder, sources.instructions, count);
    slices.append(&mut reminder_slices);
    slices.push(messages_slice(sources, count, stray));

    slices.retain(|slice| slice.tokens > 0 || slice.category == Category::Messages);
    slices.sort_by_key(|slice| slice.category);
    Breakdown { slices }
}

/// 系统提示词的块：每个 markdown 标题起一块——人设的 `# System prompt`，边界追加的
/// `## Environment` 与 `## Scratchpad`（`docs/architecture/environment.md`）。标签
/// 取自标题，范围一直到下一个标题；围栏示例里的 `#` 行属于所在块的正文。第一个
/// 标题之前的文字（完全没有标题的覆盖提示词）自成一个块。
fn prompt_slice(prompt: &str, count: &dyn Fn(&str) -> usize) -> Slice {
    let blocks: Vec<Part> = prompt_blocks(prompt)
        .into_iter()
        .map(|(label, text)| Part {
            label,
            tokens: count(text),
        })
        .collect();
    Slice::of(Category::SystemPrompt, count(prompt), blocks.len(), blocks)
}

/// 工具：每个定义一个部件，标签就是 wire 名。
fn tools_slice(tools: &[ToolDefinition], count: &dyn Fn(&str) -> usize) -> Slice {
    let parts: Vec<Part> = tools
        .iter()
        .map(|tool| Part {
            label: tool.name.clone(),
            tokens: count(&tool.schema),
        })
        .collect();
    Slice::summed(Category::SystemTools, tools.len(), parts)
}

/// 对话切片：消息本身的部件，外加（可能非零的）无主 reminder 文本。
fn messages_slice(sources: &Sources<'_>, count: &dyn Fn(&str) -> usize, stray: usize) -> Slice {
    Slice::summed(
        Category::Messages,
        sources.messages.len(),
        message_parts(sources, count, stray),
    )
}

/// 系统提示词按标题切块。
fn prompt_blocks(prompt: &str) -> Vec<(String, &str)> {
    let mut starts: Vec<(usize, String)> = Vec::new();
    let mut offset = 0;
    // 围栏示例里的 `#` 行是所在块的正文，不是新标题。
    let mut scanner = zeroth_text::markdown::BlockScanner::new();
    for line in prompt.split_inclusive('\n') {
        let text = line.trim_end_matches(['\n', '\r']);
        if scanner.classify(text) == zeroth_text::markdown::LineKind::Prose
            && let Some((_, heading)) = zeroth_text::markdown::heading_level(text)
        {
            starts.push((offset, heading.to_string()));
        }
        offset += line.len();
    }
    if starts.first().is_none_or(|(start, _)| *start > 0) {
        starts.insert(0, (0, Category::SystemPrompt.label().to_string()));
    }
    starts
        .iter()
        .enumerate()
        .filter_map(|(index, (start, label))| {
            let end = starts
                .get(index + 1)
                .map_or(prompt.len(), |(next, _)| *next);
            let text = prompt[*start..end].trim_end();
            (!text.trim().is_empty()).then(|| (label.clone(), text))
        })
        .collect()
}

/// reminder 切成段落，返回（各段切片，无主文本字节数）。
///
/// 说明段落取会话存下的那段文本（`instructions`），在 reminder 里整段定位：`AGENTS.md`
/// 是用户自己的文字，可能引用任意标题，所以它内部的任何标题都不许切它。其后的清单
/// ——会话自己渲染的技能、代理类型和密钥，按此顺序——才按标题切，而且每个标题都从
/// **末尾**找，也就是会话写下它的位置。切片覆盖整段文本：外壳的开头算进第一段，结尾
/// 标签算进最后一段，因此各段相加正好等于整段 reminder。一个段落都认不出时为空。
fn reminder_slices<'a>(
    reminder: Option<&'a str>,
    instructions: Option<&str>,
    count: &dyn Fn(&str) -> usize,
) -> (Vec<Slice>, usize) {
    let Some(reminder) = reminder.filter(|text| !text.trim().is_empty()) else {
        return (Vec::new(), 0);
    };
    let sections = reminder_sections(reminder, instructions);
    if sections.is_empty() {
        return (Vec::new(), count(reminder));
    }
    let slices = sections
        .into_iter()
        .map(|(category, text)| {
            let items = section_items(category, text);
            let parts: Vec<Part> = items
                .iter()
                .map(|(label, item)| Part {
                    label: label.clone(),
                    tokens: count(item),
                })
                .collect();
            Slice::of(category, count(text), items.len(), parts)
        })
        .collect();
    (slices, 0)
}

fn reminder_sections<'a>(
    reminder: &'a str,
    instructions: Option<&str>,
) -> Vec<(Category, &'a str)> {
    let mut cuts: Vec<(usize, Category)> = Vec::new();
    // 清单最早能从哪里开始：有说明段落时，只能在它之后。
    let mut listings = 0;
    if let Some(docs) = instructions.map(str::trim).filter(|docs| !docs.is_empty())
        && let Some(at) = reminder.find(docs)
    {
        cuts.push((0, Category::ProjectDocs));
        listings = at + docs.len();
    }
    let mut end = reminder.len();
    // 按渲染的逆序寻找，每找到一个就把搜索范围收窄到它之前。
    for (category, header) in [
        (
            Category::Secrets,
            zeroth_model::secrets::SECRET_LISTING_HEADER,
        ),
        (Category::AgentTypes, crate::subagents::AGENT_LISTING_HEADER),
        (Category::Skills, crate::skills::SKILL_LISTING_HEADER),
    ] {
        if let Some(at) = line_start_rfind(&reminder[..end], header).filter(|&at| at >= listings) {
            cuts.push((at, category));
            end = at;
        }
    }
    cuts.sort_by_key(|(at, _)| *at);
    cuts.iter()
        .enumerate()
        .map(|(index, (at, category))| {
            let start = if index == 0 { 0 } else { *at };
            let stop = cuts
                .get(index + 1)
                .map_or(reminder.len(), |(next, _)| *next);
            (*category, &reminder[start..stop])
        })
        .collect()
}

/// `needle` 在 `hay` 里最后一次出现在行首的位置。
fn line_start_rfind(hay: &str, needle: &str) -> Option<usize> {
    hay.rmatch_indices(needle)
        .map(|(at, _)| at)
        .find(|&at| at == 0 || hay[..at].ends_with('\n'))
}

/// 段落的条目，各带标签：`AGENTS.md` 文件按其 `Contents of {path} (…):` 标题，
/// 清单按其 `- name: …` 行。
fn section_items(category: Category, section: &str) -> Vec<(String, &str)> {
    if category == Category::ProjectDocs {
        return doc_files(section);
    }
    section
        .lines()
        .filter_map(|line| {
            let row = line.strip_prefix("- ")?;
            Some((listing_label(row).to_string(), line))
        })
        .collect()
}

/// 清单行的名字：技能或代理类型取到 `: `（或 ` (Tools: …)` 后缀）为止，密钥取
/// `<secret:NAME>` 占位符里的名字。
fn listing_label(row: &str) -> &str {
    if let Some(rest) = row.strip_prefix("<secret:") {
        return rest.split('>').next().unwrap_or(rest);
    }
    let end = [row.find(": "), row.find(" (")]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(row.len());
    row[..end].trim()
}

/// 说明段落里的文件：每个 `Contents of {path} ({note}):` 标题
/// （`project_doc::doc_heading`）到下一个标题，标签取路径。
fn doc_files(section: &str) -> Vec<(String, &str)> {
    let mut starts: Vec<(usize, String)> = Vec::new();
    let mut offset = 0;
    for line in section.split_inclusive('\n') {
        if let Some(path) = doc_heading_path(line.trim_end()) {
            starts.push((offset, path.to_string()));
        }
        offset += line.len();
    }
    starts
        .iter()
        .enumerate()
        .map(|(index, (start, path))| {
            let end = starts
                .get(index + 1)
                .map_or(section.len(), |(next, _)| *next);
            (path.clone(), section[*start..end].trim_end())
        })
        .collect()
}

/// `Contents of {path} ({note}):` 标题里的路径。
fn doc_heading_path(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("Contents of ")?;
    [
        zeroth_fs::project_doc::DOC_CHECKED_IN_NOTE,
        zeroth_fs::project_doc::DOC_OVERRIDE_NOTE,
    ]
    .iter()
    .find_map(|note| rest.strip_suffix(&format!(" ({note}):")))
}

/// 对话各部分按类别记账的累加器。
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
        [
            ("Your messages", self.typed),
            ("Shell commands", self.shell),
            ("App notices", self.notices),
            ("Summary", self.summary),
            ("Replies", self.replies),
            ("Tool calls", self.calls),
            ("Tool results", self.results),
            ("Images", self.images),
            ("Reminder", self.reminder),
        ]
        .into_iter()
        .map(|(label, tokens)| Part {
            label: label.to_string(),
            tokens,
        })
        .collect()
    }
}

/// 对话的各个部件：用户手动输入、他们用 `!` 跑的命令及其输出、应用发给模型的提示、
/// 压缩摘要、回复、工具调用（名称与参数）、工具结果（图片读取的附件说明也算在这里）、
/// 图片附件——以及没有任何标题认领的 reminder 文本（`stray`）。user 角色的消息整体
/// 计入，这是仪表盘的规则（`app::estimate_messages_tokens`）；派生时标记为来自别处的
/// 文本会从这一份额中扣出，于是各部件相加仍等于整条消息。
fn message_parts(sources: &Sources<'_>, count: &dyn Fn(&str) -> usize, stray: usize) -> Vec<Part> {
    let mut tally = Tallies {
        reminder: stray,
        ..Tallies::default()
    };
    // 来源按消息顺序到达，所以一个游标走完全程即可。
    let mut origins = sources.origins.iter().peekable();
    for (index, message) in sources.messages.iter().enumerate() {
        while origins.next_if(|segment| segment.message < index).is_some() {}
        match message.role {
            ContextRole::User | ContextRole::System => {
                let whole = count(&message.text);
                let mut elsewhere = 0;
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
                        // 重叠或越界的来源区间不能把已计份额扣成负数：
                        // 这里是显示层，宁可少算也不 panic。
                        .min(whole.saturating_sub(elsewhere));
                    *bucket += tokens;
                    elsewhere += tokens;
                }
                tally.typed += whole.saturating_sub(elsewhere);
            }
            ContextRole::Assistant => tally.replies += count(&message.text),
            ContextRole::Tool => tally.results += count(&message.text),
        }
        tally.images += message.images.len() * sources.image_tokens;
        tally.calls += message
            .tool_calls
            .iter()
            .map(|call| count(&call.name) + count(&call.arguments))
            .sum::<usize>();
    }
    tally.into_parts()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::{ContextToolCall, TextOrigin, TextSegment};

    /// 测试计数器：一个 token 就是一个字节，于是每个和都能手算。
    fn bytes(text: &str) -> usize {
        text.len()
    }

    fn tool(name: &str, schema: &str) -> ToolDefinition {
        ToolDefinition {
            name: name.to_string(),
            schema: schema.to_string(),
        }
    }

    fn of<'a>(sources: Sources<'a>) -> Breakdown {
        breakdown(&sources, &bytes)
    }

    fn tokens(breakdown: &Breakdown, category: Category) -> usize {
        breakdown.slice(category).map_or(0, |slice| slice.tokens)
    }

    fn parts(breakdown: &Breakdown, category: Category) -> Vec<(String, usize)> {
        breakdown
            .slice(category)
            .map(|slice| {
                slice
                    .parts
                    .iter()
                    .map(|part| (part.label.clone(), part.tokens))
                    .collect()
            })
            .unwrap_or_default()
    }

    // ===== 工具定义 =====

    #[test]
    fn a_definition_carries_the_wire_name_and_the_schema_as_sent() {
        let spec = serde_json::json!({
            "type": "function",
            "function": {"name": "bash", "description": "Run it.", "parameters": {}}
        });
        let definition = ToolDefinition::from_spec(&spec);
        assert_eq!(definition.name, "bash");
        assert_eq!(definition.schema, spec.to_string());
        let set = ToolDefinition::from_specs(&[spec.clone(), spec]);
        assert_eq!(set.len(), 2);
    }

    // ===== 用量账本 =====

    #[test]
    fn the_ledger_sums_every_frame_and_counts_the_requests() {
        let mut ledger = UsageLedger::default();
        assert_eq!(ledger.cache_share(), None, "nothing reported yet");
        ledger.record(&TokenUsage {
            input: 1_000,
            output: 50,
            cached: 800,
            cache_write: 100,
            reasoning: 10,
        });
        ledger.record(&TokenUsage {
            input: 3_000,
            output: 150,
            cached: 2_200,
            cache_write: 0,
            reasoning: 0,
        });
        assert_eq!(
            ledger,
            UsageLedger {
                requests: 2,
                input: 4_000,
                output: 200,
                cached: 3_000,
                cache_write: 100,
            }
        );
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
        assert_eq!(cache_share(&usage), Some(0.25));
        assert_eq!(cache_share(&TokenUsage::default()), None);
    }

    // ===== 系统提示词与工具 =====

    #[test]
    fn the_system_prompt_is_one_slice_split_at_its_headings() {
        let prompt =
            "# System prompt\n\nBe terse.\n\n## Environment\n\nDate x\n\n## Scratchpad\n\n/tmp/s";
        let breakdown = of(Sources {
            system_prompt: Some(prompt),
            ..Sources::default()
        });
        assert_eq!(tokens(&breakdown, Category::SystemPrompt), prompt.len());
        assert_eq!(
            parts(&breakdown, Category::SystemPrompt),
            [
                (
                    "System prompt".to_string(),
                    "# System prompt\n\nBe terse.".len()
                ),
                ("Environment".to_string(), "## Environment\n\nDate x".len()),
                ("Scratchpad".to_string(), "## Scratchpad\n\n/tmp/s".len()),
            ]
        );
        assert_eq!(breakdown.slice(Category::SystemPrompt).unwrap().items, 3);
    }

    #[test]
    fn a_hash_inside_a_code_fence_is_not_a_heading() {
        // 围栏示例里的 shell 注释属于块正文，不另起一块；`#` 后没有空格也不算
        // 标题。
        let prompt = "# System prompt\n\n#1 rule. Run:\n\n```bash\n# install first\nmake\n```\n\n## Environment\n\nDate x";
        let breakdown = of(Sources {
            system_prompt: Some(prompt),
            ..Sources::default()
        });
        assert_eq!(
            parts(&breakdown, Category::SystemPrompt),
            [
                (
                    "System prompt".to_string(),
                    "# System prompt\n\n#1 rule. Run:\n\n```bash\n# install first\nmake\n```".len()
                ),
                ("Environment".to_string(), "## Environment\n\nDate x".len()),
            ]
        );
    }

    #[test]
    fn a_prompt_with_no_heading_is_one_block() {
        let breakdown = of(Sources {
            system_prompt: Some("You are a helpful bot."),
            ..Sources::default()
        });
        assert_eq!(
            parts(&breakdown, Category::SystemPrompt),
            [("System prompt".to_string(), 22)]
        );
    }

    #[test]
    fn tools_are_counted_individually_in_one_slice() {
        let tools = [
            tool("bash", "aaaaaaaaaa"),
            tool("read", "bbbbb"),
            tool("web_search", "cccccccc"),
        ];
        let breakdown = of(Sources {
            tools: &tools,
            ..Sources::default()
        });
        assert_eq!(tokens(&breakdown, Category::SystemTools), 23);
        assert_eq!(
            parts(&breakdown, Category::SystemTools),
            [
                ("bash".to_string(), 10),
                ("web_search".to_string(), 8),
                ("read".to_string(), 5),
            ]
        );
        assert_eq!(breakdown.slice(Category::SystemTools).unwrap().items, 3);
        assert_eq!(
            breakdown
                .slices
                .iter()
                .map(|slice| slice.category)
                .collect::<Vec<_>>(),
            [Category::SystemTools, Category::Messages]
        );
    }

    #[test]
    fn parts_are_largest_first_and_ties_keep_their_order() {
        let tools = [tool("a", "x"), tool("b", "xxx"), tool("c", "xxx")];
        let breakdown = of(Sources {
            tools: &tools,
            ..Sources::default()
        });
        assert_eq!(
            parts(&breakdown, Category::SystemTools),
            [
                ("b".to_string(), 3),
                ("c".to_string(), 3),
                ("a".to_string(), 1)
            ]
        );
    }

    // ===== reminder 段落 =====

    /// 会话实际拼出的 reminder。
    fn reminder(sections: &[&str]) -> String {
        zeroth_state::reminder::reminder_message(sections)
    }

    fn docs_section() -> String {
        format!(
            "{}\n\nContents of /repo/AGENTS.md (project instructions, checked into the codebase):\n\nUse TDD.\n\nContents of /repo/app/AGENTS.md (project instructions, checked into the codebase):\n\nKeep it pure.",
            zeroth_fs::project_doc::INSTRUCTIONS_PREAMBLE
        )
    }

    fn skills_section() -> String {
        crate::skills::skill_section("- dataviz: Charts and plots\n- haiku-writer: Poems")
    }

    fn agents_section() -> String {
        crate::subagents::agent_section(
            "- general-purpose: Anything (Tools: All)\n- explore (Tools: Read, Grep)",
        )
    }

    fn secrets_section() -> String {
        zeroth_model::secrets::secret_section("- <secret:GITHUB_TOKEN>: the CI bot\n- <secret:NPM>")
    }

    /// 组装含四个段落的完整 reminder，返回文本和四个段落。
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

    #[test]
    fn the_reminder_splits_into_its_sections_and_adds_up() {
        let (text, [docs, skills, agents, secrets]) = full_reminder();
        let breakdown = of(Sources {
            reminder: Some(&text),
            instructions: Some(&docs),
            ..Sources::default()
        });
        // reminder 的每个字节都恰好归到一个段落。
        let sum: usize = [
            Category::ProjectDocs,
            Category::Skills,
            Category::AgentTypes,
            Category::Secrets,
        ]
        .iter()
        .map(|&category| tokens(&breakdown, category))
        .sum();
        assert_eq!(sum, text.len());
        // 外壳的开头——标签和前言——计入第一段；之后每段从自己的标题走到下一个
        // 标题（结尾标签随最后一段）。
        let opening = text
            .find(&docs)
            .expect("the docs section is in the reminder");
        assert_eq!(
            tokens(&breakdown, Category::ProjectDocs),
            opening + docs.len() + 2
        );
        assert_eq!(tokens(&breakdown, Category::Skills), skills.len() + 2);
        assert_eq!(tokens(&breakdown, Category::AgentTypes), agents.len() + 2);
        assert_eq!(
            tokens(&breakdown, Category::Secrets),
            secrets.len() + "\n</system-reminder>".len()
        );
    }

    #[test]
    fn each_section_names_its_items() {
        let (text, [docs, ..]) = full_reminder();
        let breakdown = of(Sources {
            reminder: Some(&text),
            instructions: Some(&docs),
            ..Sources::default()
        });
        let sorted_labels = |category| -> Vec<String> {
            let mut labels: Vec<String> = parts(&breakdown, category)
                .into_iter()
                .map(|(label, _)| label)
                .collect();
            labels.sort();
            labels
        };
        assert_eq!(
            sorted_labels(Category::ProjectDocs),
            ["/repo/AGENTS.md", "/repo/app/AGENTS.md"]
        );
        assert_eq!(sorted_labels(Category::Skills), ["dataviz", "haiku-writer"]);
        assert_eq!(
            sorted_labels(Category::AgentTypes),
            ["explore", "general-purpose"]
        );
        assert_eq!(sorted_labels(Category::Secrets), ["GITHUB_TOKEN", "NPM"]);
        // 列出的条目只花自己那一行的钱。
        assert!(
            parts(&breakdown, Category::Skills)
                .contains(&("dataviz".to_string(), "- dataviz: Charts and plots".len()))
        );
        assert_eq!(breakdown.slice(Category::ProjectDocs).unwrap().items, 2);
        assert_eq!(breakdown.slice(Category::Secrets).unwrap().items, 2);
    }

    #[test]
    fn a_subagents_briefing_is_split_the_same_way() {
        // 启动的子代理以单独包好的技能段开场。
        let text = crate::skills::listing_message("- dataviz: Charts and plots");
        let breakdown = of(Sources {
            reminder: Some(&text),
            ..Sources::default()
        });
        assert_eq!(tokens(&breakdown, Category::Skills), text.len());
        assert_eq!(tokens(&breakdown, Category::ProjectDocs), 0);
        assert_eq!(
            parts(&breakdown, Category::Skills),
            [("dataviz".to_string(), "- dataviz: Charts and plots".len())]
        );
    }

    #[test]
    fn instructions_quoting_a_listing_header_stay_instructions() {
        // `AGENTS.md` 是用户自己的文字，可以引用任何东西——包括技能标题。清单只在
        // 会话存下的说明之后才找，所以这段引用仍留在 docs 里。
        let docs = format!(
            "{}\n\nContents of /repo/AGENTS.md (project instructions, checked into the codebase):\n\nThe reminder reads:\n{}\n- not-a-skill: quoted",
            zeroth_fs::project_doc::INSTRUCTIONS_PREAMBLE,
            crate::skills::SKILL_LISTING_HEADER
        );
        let skills = skills_section();
        let text = reminder(&[&docs, &skills]);
        let breakdown = of(Sources {
            reminder: Some(&text),
            instructions: Some(&docs),
            ..Sources::default()
        });
        assert_eq!(
            tokens(&breakdown, Category::Skills),
            skills.len() + "\n</system-reminder>".len()
        );
        let mut labels: Vec<String> = parts(&breakdown, Category::Skills)
            .into_iter()
            .map(|(label, _)| label)
            .collect();
        labels.sort();
        assert_eq!(labels, ["dataviz", "haiku-writer"]);
    }

    #[test]
    fn instructions_quoting_a_header_the_reminder_lacks_stay_instructions() {
        // 说明段落按会话存下的样子计数，绝不按标题去找：`AGENTS.md` 引用技能和密钥
        // 标题、而会话一个都没列时，它仍是用户完整的文字。
        let docs = format!(
            "{}\n\nContents of /repo/AGENTS.md (project instructions, checked into the codebase):\n\nThe reminder reads:\n{}\n- not-a-skill: quoted\n{}\n- <secret:NOT_ONE>",
            zeroth_fs::project_doc::INSTRUCTIONS_PREAMBLE,
            crate::skills::SKILL_LISTING_HEADER,
            zeroth_model::secrets::SECRET_LISTING_HEADER,
        );
        let agents = agents_section();
        let text = reminder(&[&docs, &agents]);
        let breakdown = of(Sources {
            reminder: Some(&text),
            instructions: Some(&docs),
            ..Sources::default()
        });
        let opening = text
            .find(&docs)
            .expect("the docs section is in the reminder");
        assert_eq!(
            tokens(&breakdown, Category::ProjectDocs),
            opening + docs.len() + 2
        );
        assert_eq!(tokens(&breakdown, Category::Skills), 0);
        assert_eq!(tokens(&breakdown, Category::Secrets), 0);
        assert_eq!(
            tokens(&breakdown, Category::AgentTypes),
            agents.len() + "\n</system-reminder>".len()
        );
    }

    #[test]
    fn a_reminder_with_no_known_section_still_counts_as_conversation() {
        // 会话从不写出这种文本，但 token 绝不能从总数里漏掉：认不出的 reminder 以
        // user 消息身份随行，所以和消息一起计数。
        let text = "<system-reminder>\nsomething else\n</system-reminder>";
        let breakdown = of(Sources {
            reminder: Some(text),
            ..Sources::default()
        });
        assert_eq!(tokens(&breakdown, Category::Messages), text.len());
        assert_eq!(
            parts(&breakdown, Category::Messages),
            [("Reminder".to_string(), text.len())]
        );
    }

    // ===== 消息 =====

    fn message(role: ContextRole, text: &str) -> ContextMessage {
        ContextMessage::new(role, text)
    }

    #[test]
    fn messages_split_by_what_they_are() {
        let mut user = message(ContextRole::User, "look at this");
        user.images = vec!["/a.png".into(), "/b.png".into()];
        let calls = ContextMessage::assistant_tool_calls(
            "On it.",
            vec![ContextToolCall {
                id: "call_0".into(),
                name: "read".into(),
                arguments: "{\"path\":\"x\"}".into(),
            }],
        );
        let result = ContextMessage::tool_result("call_0", "file contents here");
        let reply = message(ContextRole::Assistant, "Done.");
        let messages = [user, calls, result, reply];
        let breakdown = of(Sources {
            messages: &messages,
            image_tokens: 100,
            ..Sources::default()
        });
        assert_eq!(
            parts(&breakdown, Category::Messages),
            [
                ("Images".to_string(), 200),
                ("Tool results".to_string(), "file contents here".len()),
                (
                    "Tool calls".to_string(),
                    "read".len() + "{\"path\":\"x\"}".len()
                ),
                ("Your messages".to_string(), "look at this".len()),
                ("Replies".to_string(), "On it.".len() + "Done.".len()),
            ]
        );
        assert_eq!(
            tokens(&breakdown, Category::Messages),
            200 + 18 + 4 + 12 + 12 + 6 + 5
        );
        assert_eq!(breakdown.slice(Category::Messages).unwrap().items, 4);
    }

    fn segment(range: std::ops::Range<usize>, origin: TextOrigin) -> TextSegment {
        TextSegment {
            message: 0,
            range,
            origin,
        }
    }

    #[test]
    fn the_users_share_splits_by_where_each_text_came_from() {
        // `!` 命令和应用的提示以 user 文本随行，并和前后手动输入合并：派生记下的
        // 来源负责区分，于是 “Your messages” 只剩手动输入的部分。
        let text = "hello\n\n$ ls\nfile.txt\n\n[system] Copied\n\nand now";
        let messages = [message(ContextRole::User, text)];
        let origins = [
            segment(0..5, TextOrigin::Typed),
            segment(7..20, TextOrigin::Shell),
            segment(22..37, TextOrigin::Notice),
            segment(39..46, TextOrigin::Typed),
        ];
        let breakdown = of(Sources {
            messages: &messages,
            origins: &origins,
            ..Sources::default()
        });
        assert_eq!(
            parts(&breakdown, Category::Messages),
            [
                ("Your messages".to_string(), text.len() - 13 - 15),
                ("App notices".to_string(), 15),
                ("Shell commands".to_string(), 13),
            ]
        );
        assert_eq!(
            tokens(&breakdown, Category::Messages),
            text.len(),
            "the parts still add up to the message"
        );
    }

    #[test]
    fn the_compaction_summary_and_an_image_reads_note_are_their_own_parts() {
        let bridge = "PREFIX\nwe did the thing";
        let merged = format!("do the thing\n\n{bridge}");
        let note = "[image read: /a.png]";
        let mut attached = message(ContextRole::User, note);
        attached.images = vec!["/a.png".into()];
        let messages = [
            message(ContextRole::User, &merged),
            message(ContextRole::Assistant, "ok"),
            attached,
        ];
        let origins = [
            segment(0..12, TextOrigin::Typed),
            segment(14..merged.len(), TextOrigin::Summary),
            TextSegment {
                message: 2,
                range: 0..note.len(),
                origin: TextOrigin::Attachment,
            },
        ];
        let breakdown = of(Sources {
            messages: &messages,
            origins: &origins,
            image_tokens: 100,
            ..Sources::default()
        });
        assert_eq!(
            parts(&breakdown, Category::Messages),
            [
                ("Images".to_string(), 100),
                ("Summary".to_string(), bridge.len()),
                ("Tool results".to_string(), note.len()),
                ("Your messages".to_string(), merged.len() - bridge.len()),
                ("Replies".to_string(), 2),
            ]
        );
    }

    #[test]
    fn user_text_with_no_noted_origin_is_the_users() {
        let messages = [message(ContextRole::User, "typed")];
        let breakdown = of(Sources {
            messages: &messages,
            ..Sources::default()
        });
        assert_eq!(
            parts(&breakdown, Category::Messages),
            [("Your messages".to_string(), 5)]
        );
    }

    #[test]
    fn an_empty_conversation_still_lists_its_messages() {
        let breakdown = of(Sources::default());
        assert_eq!(breakdown.slices.len(), 1, "only Messages: {breakdown:?}");
        let messages = breakdown.slice(Category::Messages).expect("always listed");
        assert_eq!(messages.tokens, 0);
        assert!(messages.parts.is_empty());
        assert_eq!(breakdown.total(), 0);
    }

    // ===== 备忘录 =====

    #[test]
    fn a_memo_counts_each_text_once_across_passes() {
        let calls = std::cell::Cell::new(0);
        let counter = |text: &str| {
            calls.set(calls.get() + 1);
            text.len()
        };
        let mut memo = CountMemo::default();
        assert_eq!(memo.count("hello", &counter), 5);
        assert_eq!(memo.count("hello", &counter), 5, "the same pass, again");
        memo.finish_pass();
        assert_eq!(memo.count("hello", &counter), 5, "the next pass");
        assert_eq!(memo.count("world!", &counter), 6);
        assert_eq!(calls.get(), 2, "only a text never seen was counted");
    }

    #[test]
    fn a_memo_forgets_what_the_last_pass_did_not_count() {
        let calls = std::cell::Cell::new(0);
        let counter = |text: &str| {
            calls.set(calls.get() + 1);
            text.len()
        };
        let mut memo = CountMemo::default();
        memo.count("left the window", &counter);
        memo.finish_pass();
        memo.count("stayed", &counter);
        memo.finish_pass();
        memo.count("stayed", &counter);
        assert_eq!(calls.get(), 2, "a text every pass counts is counted once");
        memo.count("left the window", &counter);
        assert_eq!(calls.get(), 3, "one a pass skipped is counted afresh");
    }

    #[test]
    fn a_memoized_count_is_the_counters_own() {
        let tools = [tool("bash", "xxxx"), tool("web_search", "yy")];
        let skills = skills_section();
        let text = reminder(&[&skills]);
        let messages = [
            message(ContextRole::User, "hi"),
            message(ContextRole::Assistant, "hello"),
            message(ContextRole::User, "hi"),
        ];
        let sources = Sources {
            system_prompt: Some("# A\n\nBe terse.\n\n# B\n\nBe kind."),
            tools: &tools,
            reminder: Some(&text),
            messages: &messages,
            ..Sources::default()
        };
        let memo = std::cell::RefCell::new(CountMemo::default());
        let memoized = |text: &str| memo.borrow_mut().count(text, &bytes);
        assert_eq!(breakdown(&sources, &memoized), of(sources));
        memo.borrow_mut().finish_pass();
        assert_eq!(
            breakdown(&sources, &memoized),
            of(sources),
            "and from the memo"
        );
    }

    // ===== 整体 =====

    #[test]
    fn slices_run_in_request_order_and_empty_ones_are_left_out() {
        let tools = [tool("bash", "xxxx")];
        let skills = skills_section();
        let text = reminder(&[&skills]);
        let messages = [message(ContextRole::User, "hi")];
        let breakdown = of(Sources {
            system_prompt: Some("Be terse."),
            tools: &tools,
            reminder: Some(&text),
            messages: &messages,
            ..Sources::default()
        });
        let order: Vec<Category> = breakdown.slices.iter().map(|s| s.category).collect();
        assert_eq!(
            order,
            [
                Category::SystemPrompt,
                Category::SystemTools,
                Category::Skills,
                Category::Messages
            ]
        );
        assert_eq!(breakdown.total(), 9 + 4 + text.len() + 2);
        assert_eq!(breakdown.largest(), Some(Category::Skills));
    }

    #[test]
    fn the_categories_read_as_the_page_names_them() {
        let labels: Vec<&str> = Category::ALL.iter().map(|c| c.label()).collect();
        assert_eq!(
            labels,
            [
                "System prompt",
                "System tools",
                "Project docs",
                "Skills",
                "Agent types",
                "Secrets",
                "Messages",
            ]
        );
        assert_eq!(Category::SystemTools.unit(), ("tool", "tools"));
    }
}
