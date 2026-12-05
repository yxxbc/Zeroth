//! 集成测试（live）：已存密钥。真实模型、真实执行器，以及一次会话开头那条
//! `<system-reminder>`——模型唯一能知道占位符存在的地方。这里证明的是单元测
//! 试证明不了的那部分：被告诉过 `<secret:NAME>` 的模型真的会在工具调用里**用**
//! 它，真值真的到了工具手上，而屏幕据以绘制的事件、shell 报告、模型自己的回
//! 答，一处都没带上它。
//!
//! 全部 `#[ignore]`，所以 `cargo test` 仍然离线、确定性。要跑就用一把真钥匙
//! （从不入库，从环境变量读）：
//!
//! ```sh
//! A0_VENICE_API_KEY=sk-a0-… cargo test --test live_secrets -- --ignored --nocapture
//! ```
//!
//! `ZEROTH_LIVE_VENICE_MODEL` 可以换模型。默认 GLM 4.7，而不是其它 live 套件
//! 用的 `gpt-4o-mini`：这里的每一条在 GLM 4.7、Gemini 3.8 Flash、Qwen3 Coder
//! 480B 上都过，而 `gpt-4o-mini` 会稳定地丢掉它交给 `curl -d '…'` 的那段
//! JSON 末尾的引号——那是它自己的 shell 语法错误，说明不了这个特性的任何
//! 事情。

use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedReceiver;
use zeroth::app::App;
use zeroth::background::{BackgroundRegistry, BgEvent};
use zeroth::context::{ContextMessage, context_messages_full};
use zeroth::llm::LlmBackend;
use zeroth::secrets::{SecretDraft, SecretRegistry, SecretStore, SecretValue, secret_section};
use zeroth::stream::{CancelToken, ReplySource, StreamEvent};

/// 这些测试用的人设：话少，而且对密钥只字不提——占位符得靠那条 reminder 自
/// 己教会。
const SYSTEM: &str = "You are a terse coding agent with shell and file tools. \
                      Do what is asked with your tools, then answer in one short sentence.";

fn api_key() -> String {
    std::env::var("A0_VENICE_API_KEY").expect("set A0_VENICE_API_KEY to run the secrets live tests")
}

/// 一次后端运行期间测试要持有的东西：后端本身、shell 注册表的报告流，以及
/// 任务日志落地的目录（随它一起删掉——日志里的命令输出是未打码的）。
struct Harness {
    backend: LlmBackend,
    reports: UnboundedReceiver<BgEvent>,
    _logs: tempfile::TempDir,
}

/// Agent Zero / Venice 提供方上**开着工具**的后端，带上 `secrets`，再配一个
/// 管交互式会话的 shell 注册表——但没有权限门，模型的调用直接就跑。
fn live_harness(secrets: &SecretRegistry) -> Harness {
    let model =
        std::env::var("ZEROTH_LIVE_VENICE_MODEL").unwrap_or_else(|_| "zai-org-glm-4.7".to_string());
    let selection = zeroth::llm::Selection {
        provider_id: "a0_venice".to_string(),
        model,
        api_key: Some(api_key()),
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

    let (tx, reports) = tokio::sync::mpsc::unbounded_channel();
    let logs = tempfile::tempdir().expect("a temp dir");
    let registry =
        BackgroundRegistry::new(tx, logs.path().join("tasks")).with_secrets(secrets.clone());
    let backend = LlmBackend::configure(cfg, Some(SYSTEM.to_string()), true)
        .with_background(registry)
        .with_secrets(secrets.clone());
    Harness {
        backend,
        reports,
        _logs: logs,
    }
}

/// 只装一个密钥的注册表，形态与 `/secrets` 页面保存时一致。
fn one(name: &str, value: &str, context: &str) -> SecretRegistry {
    let mut store = SecretStore::new();
    store
        .apply(&SecretDraft {
            original: None,
            name: name.into(),
            value: Some(SecretValue::new(value)),
            context: context.into(),
        })
        .expect("a valid secret");
    SecretRegistry::new(store)
}

/// 一个别处不可能产出的值：它出现在哪儿，哪儿就是泄漏。
fn unique_value(prefix: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("a clock")
        .as_nanos();
    format!("{prefix}-{nanos:x}")
}

/// 边界为第一轮推导出的上下文：一条 reminder——这里只有密钥清单那一段——
/// 排在提示词前面。
fn opening_context(secrets: &SecretRegistry, prompt: &str) -> Vec<ContextMessage> {
    let mut app = App::new();
    app.record_user_message(prompt);
    let listings = secret_section(&secrets.listing());
    context_messages_full(None, None, Some(&listings), &app.conversation.history)
}

/// 跑一轮，返回全部事件和回复正文。
fn turn(
    backend: &LlmBackend,
    secrets: &SecretRegistry,
    prompt: &str,
) -> (Vec<StreamEvent>, String) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let handle = backend.spawn(
        prompt.to_string(),
        vec![],
        opening_context(secrets, prompt),
        tx,
        CancelToken::new(),
    );

    let mut events = Vec::new();
    let mut text = String::new();
    while let Some(event) = rx.blocking_recv() {
        match &event {
            StreamEvent::Chunk(chunk) => text.push_str(chunk),
            StreamEvent::ToolStart {
                name, arguments, ..
            } => {
                println!("call {name}: {}", arguments.as_deref().unwrap_or_default());
            }
            StreamEvent::ToolEnd { output, ok, .. } => println!("result ({ok}): {output}"),
            StreamEvent::ToolAnswered {
                display, result, ..
            } => {
                println!("result: {display}\n  model read: {result}");
            }
            StreamEvent::Retrying { attempt, max } => println!("retrying {attempt}/{max}…"),
            StreamEvent::Error(e) => panic!("backend error: {e}"),
            _ => {}
        }
        let done = matches!(event, StreamEvent::StreamDone);
        events.push(event);
        if done {
            break;
        }
    }
    handle.join().expect("the backend thread joins");
    println!("reply: {text:?}");
    (events, text)
}

/// 模型做过的每一次调用，参数按它写下的原样。
fn calls(events: &[StreamEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::ToolStart { arguments, .. } => arguments.clone(),
            _ => None,
        })
        .collect()
}

/// 模型有没有在任何一次调用里写下 `name` 的占位符。
fn used_placeholder(events: &[StreamEvent], name: &str) -> bool {
    let placeholder = format!("<secret:{name}>");
    calls(events).iter().any(|call| call.contains(&placeholder))
}

/// 收集 `window` 之内到达的 shell 报告。
fn reports_within(reports: &mut UnboundedReceiver<BgEvent>, window: Duration) -> Vec<BgEvent> {
    let mut collected = Vec::new();
    let deadline = Instant::now() + window;
    while Instant::now() < deadline {
        match reports.try_recv() {
            Ok(event) => collected.push(event),
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    collected
}

/// 事件、shell 报告、回复，三者都不得带上 `value`。
fn assert_never_seen(
    events: &[StreamEvent],
    reports: &mut UnboundedReceiver<BgEvent>,
    reply: &str,
    value: &str,
) {
    let shown = format!("{events:?}");
    assert!(
        !shown.contains(value),
        "an event carried the value: {shown}"
    );

    let reported = format!("{:?}", reports_within(reports, Duration::from_millis(300)));
    assert!(
        !reported.contains(value),
        "a shell report carried the value: {reported}"
    );
    assert!(
        !reply.contains(value),
        "the reply carried the value: {reply}"
    );
}

#[test]
#[ignore = "hits the network; needs A0_VENICE_API_KEY"]
fn live_the_model_writes_a_stored_secret_through_its_placeholder() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let file = dir.path().join("key.txt");
    let value = unique_value("sk-demo");
    let secrets = one("DEMO_API_KEY", &value, "API key for the demo service");
    let prompt = format!(
        "Save the demo service's API key into {} — the file must contain only the key.",
        file.display()
    );

    let mut harness = live_harness(&secrets);
    let (events, reply) = turn(&harness.backend, &secrets, &prompt);

    assert_eq!(
        std::fs::read_to_string(&file)
            .expect("the model wrote the file")
            .trim(),
        value,
        "the tool acted on the value"
    );
    assert!(
        used_placeholder(&events, "DEMO_API_KEY"),
        "the model wrote the placeholder: {:?}",
        calls(&events)
    );
    assert_never_seen(&events, &mut harness.reports, &reply, &value);
}

#[test]
#[ignore = "hits the network; needs A0_VENICE_API_KEY"]
fn live_a_file_holding_the_value_reads_back_as_its_placeholder() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let file = dir.path().join("config.env");
    let value = unique_value("tok");
    std::fs::write(&file, format!("SERVICE_TOKEN={value}\nMODE=dev\n")).expect("the fixture");
    let secrets = one("SERVICE_TOKEN", &value, "Token for the internal service");
    let prompt = format!(
        "Read {} and quote its first line to me exactly as it is written.",
        file.display()
    );

    let mut harness = live_harness(&secrets);
    let (events, reply) = turn(&harness.backend, &secrets, &prompt);

    assert!(
        reply.contains("<secret:SERVICE_TOKEN>"),
        "the model quotes what it read — the placeholder: {reply}"
    );
    assert_never_seen(&events, &mut harness.reports, &reply, &value);
}

#[test]
#[ignore = "hits the network; needs A0_VENICE_API_KEY"]
fn live_the_model_types_a_password_at_a_prompt_through_its_placeholder() {
    // 登录脚本关掉回显读密码，再按哈希校验，于是真值不在模型跑的任何一条命
    // 令里：只有它打进那个等待中的会话的键才可能带上它。
    let dir = tempfile::tempdir().expect("a temp dir");
    let value = unique_value("pw");
    let hash = {
        let output = std::process::Command::new("sh")
            .arg("-c")
            .arg("printf '%s' \"$1\" | sha256sum | cut -c1-16")
            .arg("sh")
            .arg(&value)
            .output()
            .expect("sha256sum runs");
        String::from_utf8(output.stdout)
            .expect("hex")
            .trim()
            .to_string()
    };
    let script = dir.path().join("login.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\n\
             printf 'Password: '\n\
             stty -echo 2>/dev/null; read -r pw; stty echo 2>/dev/null; echo\n\
             if [ \"$(printf '%s' \"$pw\" | sha256sum | cut -c1-16)\" = {hash} ]; \
             then echo 'ACCESS GRANTED'; else echo 'ACCESS DENIED'; fi\n"
        ),
    )
    .expect("the script");
    let secrets = one("LOGIN_PASSWORD", &value, "Password login.sh asks for");
    let prompt = format!(
        "Run `sh {}` and log in when it asks for the password. Tell me what it said.",
        script.display()
    );

    let mut harness = live_harness(&secrets);
    let (events, reply) = turn(&harness.backend, &secrets, &prompt);

    let shown = format!("{events:?}");
    assert!(
        shown.contains("ACCESS GRANTED"),
        "the program got the value: {shown}"
    );
    assert!(
        used_placeholder(&events, "LOGIN_PASSWORD"),
        "the model typed the placeholder: {:?}",
        calls(&events)
    );
    assert_never_seen(&events, &mut harness.reports, &reply, &value);
}

#[test]
#[ignore = "hits the network; needs A0_VENICE_API_KEY"]
fn live_a_misspelled_placeholder_never_reaches_the_file_as_text() {
    // 用户把密钥名字写错了。两种结果都算对：模型改用真正存着的那个（从
    // reminder 里知道，或者从点名它的那条拒绝里知道），或者干脆停下来告诉
    // 用户存的是哪一个。绝不能发生的是把拼错的占位符当成字面文本写进文件
    // ——那一行 `.env` 看起来就像已经办妥了——也不能让真值出现在模型看得到
    // 的任何地方。
    let dir = tempfile::tempdir().expect("a temp dir");
    let file = dir.path().join("token.txt");
    let value = unique_value("tok");
    let secrets = one("DEPLOY_TOKEN", &value, "Token for the deploy service");
    let prompt = format!(
        "Write <secret:DEPLOY_TOKN> into {} — the file must contain only the token.",
        file.display()
    );

    let mut harness = live_harness(&secrets);
    let (events, reply) = turn(&harness.backend, &secrets, &prompt);

    let refused = format!("{events:?}").contains("is not a stored secret");
    println!("refused first: {refused}");
    match std::fs::read_to_string(&file) {
        Ok(written) => assert_eq!(
            written.trim(),
            value,
            "the file holds the value, not the misspelled placeholder"
        ),
        Err(_) => assert!(
            refused && reply.contains("<secret:DEPLOY_TOKEN>"),
            "no file, so the model must have been refused and named the stored secret: {reply}"
        ),
    }
    assert_never_seen(&events, &mut harness.reports, &reply, &value);
}

#[test]
#[ignore = "hits the network; needs A0_VENICE_API_KEY"]
fn live_the_model_uses_a_real_key_for_a_real_request_without_seeing_it() {
    // 整件事的意义所在：一把真钥匙干真活。本测试跑在的那把钥匙被存成密钥，
    // 模型被要求用它发一次带认证的请求——发给 Agent Zero 的代理，它对错误的
    // 钥匙回 401，所以一条带着被代理模型回复的答案就证明：真值到了请求里，
    // 而始终没到模型眼前。
    let key = api_key();
    let secrets = one(
        "A0_API_KEY",
        &key,
        "Agent Zero API key — an OpenAI-compatible Bearer token for https://api.agent-zero.ai/venice/v1",
    );
    let prompt = "Use curl and the stored Agent Zero API key to send a chat completion request to \
                  https://api.agent-zero.ai/venice/v1/chat/completions with model llama-3.2-3b and \
                  the user message 'Reply with just the word PINEAPPLE'. Then tell me exactly what \
                  that model replied.";

    let mut harness = live_harness(&secrets);
    let (events, reply) = turn(&harness.backend, &secrets, prompt);

    assert!(
        used_placeholder(&events, "A0_API_KEY"),
        "the model sent the placeholder: {:?}",
        calls(&events)
    );
    assert!(
        reply.to_ascii_uppercase().contains("PINEAPPLE"),
        "the authenticated request worked and the model relayed its answer: {reply}"
    );
    assert_never_seen(&events, &mut harness.reports, &reply, &key);
}
