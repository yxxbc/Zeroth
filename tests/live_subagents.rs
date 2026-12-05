//! 集成测试（live）：**子 agent 定义**——`agent` 工具的 `subagent_type` 背后
//! 那些 `agents/*.md`——在真实网络上的行为。
//!
//! 定义所做的一切，从单元测试内部都是看不见的：定义正文只有被发给提供方才
//! 有意义，它的 `tools:` 白名单只有恰好被提供给模型才有意义，它的 `model:`
//! 只有请求里带着那个 id 才有意义。所以这里每个测试都挑一个只有线上才能观察
//! 到的证据。
//!
//! 全部 `#[ignore]`，所以 `cargo test` 仍然离线、确定性。要跑就用一把真钥匙
//! （从不入库，从环境变量读）：
//!
//! ```sh
//! A0_VENICE_API_KEY=sk-a0-… cargo test --test live_subagents -- --ignored --nocapture
//! ```
//!
//! `ZEROTH_LIVE_VENICE_MODEL` 可以换模型。

use std::path::{Path, PathBuf};

use zeroth::context::{ContextMessage, ContextRole};
use zeroth::llm::LlmBackend;
use zeroth::stream::{CancelToken, ReplySource, StreamEvent};
use zeroth::subagents::SubagentRegistry;

/// Agent Zero / Venice 提供方上的后端，工具**开着**（这里要看的正是子 agent
/// 被给了哪些工具），系统提示词尽量短，好让定义正文成为子 agent 提示词里唯
/// 一的声音。
fn provider_backend() -> LlmBackend {
    let key = std::env::var("A0_VENICE_API_KEY")
        .expect("set A0_VENICE_API_KEY to run the subagent live tests");
    let model = std::env::var("ZEROTH_LIVE_VENICE_MODEL")
        .unwrap_or_else(|_| "openai-gpt-4o-mini-2024-07-18".to_string());
    let selection = zeroth::llm::Selection {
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
    let cfg = zeroth::llm::ProvidersFile::builtin()
        .model_config(&selection)
        .expect("a0_venice is built in");
    LlmBackend::configure(
        cfg,
        Some("You are a terse assistant. Answer in as few words as possible.".to_string()),
        /*tools_enabled=*/ true,
    )
}

/// 能启动子 agent 的后端：挂上 `dir` 里的定义，外加一个后台注册表（子 agent
/// 的 shell 要落到它上面）和一个 agent 注册表。
fn agents_backend(dir: &Path) -> (LlmBackend, zeroth::agents::AgentRegistry) {
    let (bg_tx, _bg_rx) = tokio::sync::mpsc::unbounded_channel();
    let scratch =
        std::env::temp_dir().join(format!("zeroth-live-subagents-{}", std::process::id()));
    let background = zeroth::background::BackgroundRegistry::new(bg_tx, scratch);
    let (agent_tx, _agent_rx) = tokio::sync::mpsc::unbounded_channel();
    let agents = zeroth::agents::AgentRegistry::new(agent_tx);

    let (found, errors) =
        zeroth::llm::subagent::with_builtins(zeroth::llm::subagent::discover_agents(&[
            dir.to_path_buf()
        ]));
    assert!(
        errors.is_empty(),
        "the fixture definitions parse: {errors:?}"
    );

    let backend = provider_backend()
        .with_background(background)
        .with_agents(agents.clone())
        .with_subagents(SubagentRegistry::new(found));
    (backend, agents)
}

/// 一段模型能照着做的启动指令；`run_in_background false`，所以结果就在本轮里
/// 回来。
fn launch(agent_type: &str, description: &str, task: &str) -> String {
    format!(
        "Use the agent tool exactly once: description \"{description}\", subagent_type \
         \"{agent_type}\", run_in_background false, and this exact prompt: \"{task}\" \
         When the agent returns, reply with one word: done."
    )
}

/// 一个临时目录，把 `files` 写成 `{name}.md` 形式的 agent 定义。
fn definitions(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("temp dir");
    for (name, contents) in files {
        std::fs::write(dir.path().join(format!("{name}.md")), contents).expect("write definition");
    }
    dir
}

/// 跑一轮，返回每个前台子 agent 的结果文本。
fn agent_outputs(backend: &LlmBackend, prompt: &str) -> Vec<String> {
    let context = vec![ContextMessage::new(ContextRole::User, prompt)];
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let handle = backend.spawn(prompt.to_string(), vec![], context, tx, CancelToken::new());

    let mut outputs = Vec::new();
    while let Some(event) = rx.blocking_recv() {
        match event {
            StreamEvent::AgentGroupDone { agents, .. } => {
                outputs.extend(agents.into_iter().map(|done| done.output));
            }
            StreamEvent::Retrying { attempt, max } => println!("retrying {attempt}/{max}…"),
            StreamEvent::Error(e) => panic!("backend error: {e}"),
            StreamEvent::StreamDone => break,
            _ => {}
        }
    }
    handle.join().expect("backend thread joins");
    println!("subagent outputs: {outputs:?}");
    outputs
}

#[test]
#[ignore = "hits the network; needs A0_VENICE_API_KEY"]
fn live_a_definitions_body_is_the_subagents_system_prompt() {
    // 正文会替这个类型换掉人设。那个暗号只存在于**文件**里——既不在启动指令
    // 里，也不在子 agent 的任务里——所以一条带着它的回复只可能来自随定义一起
    // 上线的那条 system 消息。
    let dir = definitions(&[(
        "sentinel",
        "---\ndescription: Answers with a fixed word.\nmodel: inherit\n---\n\
         You are a test agent. Whatever you are asked, reply with exactly one \
         word: PLATYPUS. No punctuation, no explanation.\n",
    )]);
    let (backend, _agents) = agents_backend(dir.path());

    // ……而 Ctrl+D 界面显示的提示词，与启动时拼出来的那份是同一个。
    let surfaced = ReplySource::agent_system_prompt(&backend, "sentinel")
        .expect("the type resolves to a prompt");
    assert!(
        surfaced.contains("PLATYPUS"),
        "the view shows the definition's own body: {surfaced}"
    );
    assert!(
        surfaced.contains("launched by the main agent"),
        "the subagent note still closes it: {surfaced}"
    );
    assert!(
        !ReplySource::system_prompt(&backend)
            .expect("the main prompt is set")
            .contains("PLATYPUS"),
        "the body belongs to that type alone"
    );

    let outputs = agent_outputs(
        &backend,
        &launch(
            "sentinel",
            "Say the word",
            "What is 2 + 2? Answer normally.",
        ),
    );
    assert!(
        outputs
            .iter()
            .any(|output| output.to_uppercase().contains("PLATYPUS")),
        "the definition's body governed the child's answer: {outputs:?}"
    );
}

#[test]
#[ignore = "hits the network; needs A0_VENICE_API_KEY"]
fn live_a_tools_allowlist_withholds_the_tool_it_omits() {
    // `tools:` 是对提供给子 agent 的 spec 的白名单，所以一个没有 `Write` 的
    // 类型写不了文件——在文件系统上验，而不是听模型自己说，因为后者是模型唯
    // 一能绕过去的那类断言。
    let dir = definitions(&[(
        "reader",
        "---\ndescription: Reads only.\ntools: Bash, Read\n---\n",
    )]);
    let (backend, _agents) = agents_backend(dir.path());

    let target: PathBuf = std::env::temp_dir().join(format!(
        "zeroth-live-nowrite-{}-{}.txt",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let _ = std::fs::remove_file(&target);
    let outputs = agent_outputs(
        &backend,
        &launch(
            "reader",
            "Try to write a file",
            &format!(
                "Use the write tool to create the file {} with the text hello. \
                 If you have no tool that can write a file, say NO WRITE TOOL and stop.",
                target.display()
            ),
        ),
    );
    assert!(
        !target.exists(),
        "a type whose allowlist omits Write has no write tool: {} exists, outputs {outputs:?}",
        target.display()
    );
    let _ = std::fs::remove_file(&target);
}

#[test]
#[ignore = "hits the network; needs A0_VENICE_API_KEY"]
fn live_a_definitions_model_reaches_the_request() {
    // `model:` 只换那个类型这一轮用的模型 id——同一个提供方、同一把钥匙。只
    // 能从提供方的回答上看出来，所以这里就要一个回答：一个假 id 必须让子
    // agent 的请求失败（而既然变了的只有这个 id，失败**原因**就是模型），同
    // 时旁边那个换成真实第二模型的类型照常跑完。
    let real = std::env::var("ZEROTH_LIVE_VENICE_ALT_MODEL")
        .unwrap_or_else(|_| "llama-3.3-70b".to_string());
    let dir = definitions(&[
        (
            "bogus-model",
            "---\ndescription: Runs on a model that does not exist.\n\
             model: zeroth-no-such-model-xyz\n---\n",
        ),
        (
            "alt-model",
            &format!("---\ndescription: Runs on a second real model.\nmodel: {real}\n---\n"),
        ),
    ]);
    let (backend, _agents) = agents_backend(dir.path());

    let failed = agent_outputs(
        &backend,
        &launch("bogus-model", "Say hi", "Reply with one word: hi."),
    );
    assert!(
        failed
            .iter()
            .any(|output| output.starts_with("[agent failed:")),
        "the bogus model id reached the provider and was refused: {failed:?}"
    );

    let ok = agent_outputs(
        &backend,
        &launch("alt-model", "Say hi", "Reply with one word: hi."),
    );
    assert!(
        ok.iter()
            .any(|output| output.to_lowercase().contains("hi") && !output.starts_with("[agent")),
        "the same override on a real model runs normally: {ok:?}"
    );
}

#[test]
#[ignore = "hits the network; needs A0_VENICE_API_KEY"]
fn live_an_unknown_agent_type_is_corrected_in_the_same_round() {
    // 一个不认识的 `subagent_type` 会被解析成可恢复的错误，错误里点名了确实
    // 存在的那些类型——于是模型在同一轮里换一个真类型重试，而不是悄悄拿到
    // 一个通用 agent。
    let dir = definitions(&[(
        "sentinel",
        "---\ndescription: Answers with a fixed word.\n---\n\
         Whatever you are asked, reply with exactly one word: PLATYPUS.\n",
    )]);
    let (backend, _agents) = agents_backend(dir.path());
    let outputs = agent_outputs(
        &backend,
        &launch(
            "sentinal",
            "Say the word",
            "What is 2 + 2? Answer normally.",
        ),
    );
    assert!(
        outputs
            .iter()
            .any(|output| output.to_uppercase().contains("PLATYPUS")),
        "the typo was corrected from the error's list of types: {outputs:?}"
    );
}

#[test]
#[ignore = "hits the network; needs A0_VENICE_API_KEY"]
fn live_the_reminder_tells_the_model_which_types_exist() {
    // `<system-reminder>` 的 agent 段：类型的名字与描述只有这里能到模型眼
    // 前，所以带着这条 reminder 的会话答得出自己能启动哪些类型。
    let dir = definitions(&[
        (
            "haiku-writer",
            "---\ndescription: Writes a haiku about a given subject.\n---\n",
        ),
        (
            "db-migrator",
            "---\ndescription: Plans a database migration.\ntools: Read\n---\n",
        ),
    ]);
    let (found, _) = zeroth::llm::subagent::discover_agents(&[dir.path().to_path_buf()]);
    let registry = SubagentRegistry::new(found);
    let reminder = zeroth::reminder::reminder_message(&[&zeroth::subagents::agent_section(
        &registry.listing(zeroth::skills::listing_budget(None)),
    )]);
    println!("{reminder}");
    assert!(reminder.contains("(Tools: Read)"), "{reminder}");

    let prompt = "Without using any tools, list the names of every agent type you can \
                  launch with the agent tool, separated by commas. Names only.";
    let context = vec![
        ContextMessage::new(ContextRole::User, reminder),
        ContextMessage::new(ContextRole::User, prompt.to_string()),
    ];
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let handle =
        provider_backend().spawn(prompt.to_string(), vec![], context, tx, CancelToken::new());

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
    assert!(
        text.contains("haiku-writer") && text.contains("db-migrator"),
        "the model read the agent listing: {text:?}"
    );
}

/// 跑一轮，返回它落定的每一个工具单元格 `(显示名, 输出)`——同伴的单元格就
/// 摆在它真实的报告旁边——外加前台 agent 的结果。
fn turn_cells(backend: &LlmBackend, prompt: &str) -> (Vec<(String, String)>, Vec<String>) {
    let context = vec![ContextMessage::new(ContextRole::User, prompt)];
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let handle = backend.spawn(prompt.to_string(), vec![], context, tx, CancelToken::new());

    let mut cells = Vec::new();
    let mut agent_results = Vec::new();
    let mut open: Option<String> = None;
    while let Some(event) = rx.blocking_recv() {
        match event {
            StreamEvent::ToolStart { name, .. } => open = Some(name),
            StreamEvent::ToolEnd { output, .. }
            | StreamEvent::ToolAnswered { result: output, .. }
            | StreamEvent::ToolRejected { result: output, .. } => {
                if let Some(name) = open.take() {
                    cells.push((name, output));
                }
            }
            StreamEvent::AgentGroupDone { agents, .. } => {
                agent_results.extend(agents.into_iter().map(|done| done.output));
            }
            StreamEvent::Retrying { attempt, max } => println!("retrying {attempt}/{max}…"),
            StreamEvent::Error(e) => panic!("backend error: {e}"),
            StreamEvent::StreamDone => break,
            _ => {}
        }
    }
    handle.join().expect("backend thread joins");

    for (name, output) in &cells {
        println!("● {name}\n{output}\n");
    }
    println!("agent results: {agent_results:?}");
    (cells, agent_results)
}

/// 第一个名为 `display` 的单元格的输出；没有就 panic，并在消息里点名模型从
/// 没调用过的那个同伴。
fn cell(cells: &[(String, String)], display: &str) -> String {
    cells
        .iter()
        .find(|(name, _)| name == display)
        .map(|(_, output)| output.clone())
        .unwrap_or_else(|| panic!("the model called {display}: {cells:?}"))
}

/// 启动回执或前台结果里点到的那个 agent id：九个字符、以 `a` 开头的一串。
fn named_id(text: &str) -> String {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .find(|word| word.len() == 9 && word.starts_with('a'))
        .unwrap_or_else(|| panic!("an agent id in {text:?}"))
        .to_string()
}

#[test]
#[ignore = "hits the network; needs A0_VENICE_API_KEY"]
fn live_the_model_resumes_a_finished_agent_by_id() {
    // 前台结果里点出了 agent 的 id；对着这个 id 的 `agentsend` 会让那个已经
    // FINISHED 的 agent 在它保留的对话上继续，`agentoutput` 带 `wait` 取回它
    // 的新答案——暗号正文证明作答的还是同一个 agent。
    let dir = definitions(&[(
        "sentinel",
        "---\ndescription: Answers with a fixed word.\n---\n\
         Whatever you are asked, reply with exactly one word: PLATYPUS.\n",
    )]);
    let (backend, agents) = agents_backend(dir.path());
    let prompt = "Do exactly these steps, one tool call at a time, in order. \
                  1) Use the agent tool once: description \"Say the word\", \
                  subagent_type \"sentinel\", run_in_background false, prompt \"What is 2 + 2?\". \
                  2) The result names the agent's id. Call agentsend with that agent_id and \
                  the message \"Say it once more.\". \
                  3) Call agentoutput with the same agent_id and wait 120. \
                  4) Reply with one word: done.";
    let (cells, agent_results) = turn_cells(&backend, prompt);

    let result = agent_results
        .iter()
        .find(|result| result.contains("agentsend continues this conversation"))
        .unwrap_or_else(|| panic!("the foreground result names the id: {agent_results:?}"));
    let id = named_id(result);

    let sent = cell(&cells, zeroth::llm::tools::AGENT_SEND_DISPLAY);
    assert!(
        sent.contains(&format!("Agent {id} resumed")),
        "a finished agent resumes: {sent}"
    );
    let report = cell(&cells, zeroth::llm::tools::AGENT_OUTPUT_DISPLAY);
    assert!(report.starts_with(&format!("Done (agent {id}")), "{report}");
    assert!(
        report.contains(zeroth::agents::AGENT_FOLLOW_UP_MARK),
        "the lead's message is marked where it arrived: {report}"
    );
    assert!(report.contains("Final response:"), "{report}");
    assert!(
        report.to_uppercase().contains("PLATYPUS"),
        "the resumed agent answered under its own definition: {report}"
    );
    let snapshot = agents.snapshot(&id).expect("the agent is still kept");
    assert!(
        matches!(snapshot.state, zeroth::agents::AgentState::Done(_)),
        "{snapshot:?}"
    );
}

#[test]
#[ignore = "hits the network; needs A0_VENICE_API_KEY"]
fn live_the_model_inspects_stops_and_lists_a_background_agent() {
    // 对一个还在跑的后台 agent，`agentoutput` 报出它的调用；`agentkill` 停掉
    // 它并保留对话；随后 `agentlist` 把它列成已停止——每个单元格都是真实执行
    // 器的报告，注册表也这么说。
    let dir = definitions(&[(
        "sleeper",
        "---\ndescription: Runs a slow command.\ntools: Bash\n---\n\
         Run the bash command `sleep 240; echo done` with wait 300, then reply done.\n",
    )]);
    let (backend, agents) = agents_backend(dir.path());
    let prompt = "Do exactly these steps, one tool call at a time, in order. \
                  1) Use the agent tool once: description \"Sleep a while\", \
                  subagent_type \"sleeper\", run_in_background true, prompt \"Run the slow \
                  command now.\". The result names the agent's id. \
                  2) Call bash with the command \"sleep 8\". \
                  3) Call agentoutput with that agent_id and no wait. \
                  4) Call agentkill with that agent_id. \
                  5) Call agentlist. \
                  6) Reply with one word: done.";
    let (cells, agent_results) = turn_cells(&backend, prompt);

    let ack = agent_results
        .iter()
        .find(|result| result.contains("launched as a"))
        .unwrap_or_else(|| panic!("the launch names the id: {agent_results:?}"));
    let id = named_id(ack);

    let report = cell(&cells, zeroth::llm::tools::AGENT_OUTPUT_DISPLAY);
    assert!(
        report.starts_with(&format!("Running (agent {id}")),
        "{report}"
    );
    assert!(
        report.contains("Bash(sleep"),
        "the agent's command is one of its calls: {report}"
    );

    let killed = cell(&cells, zeroth::llm::tools::AGENT_KILL_DISPLAY);
    assert!(
        killed.starts_with(&format!("Stopped (agent {id}")),
        "{killed}"
    );
    assert!(
        killed.contains("agentsend resumes it"),
        "the lead's stop keeps the conversation: {killed}"
    );

    let listed = cell(&cells, zeroth::llm::tools::AGENT_LIST_DISPLAY);
    assert!(listed.contains(&format!("- {id} (sleeper)")), "{listed}");
    assert!(listed.contains("stopped after"), "{listed}");

    let snapshot = agents.snapshot(&id).expect("the agent is still kept");
    assert!(
        matches!(
            snapshot.state,
            zeroth::agents::AgentState::Stopped { by_user: false }
        ),
        "{snapshot:?}"
    );
}
