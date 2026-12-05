//! 集成测试：已存密钥的端到端行为——一个真实的 [`LlmBackend`] 轮次，配真实
//! 执行器，对面是回环地址上的替身提供方。替身的模型把占位符写进它的工具调
//! 用；这里核对的是整套承诺：工具作用在**真值**上，而屏幕据以绘制的任何一
//! 个事件、任何一份后台 shell 报告、任何一次请求的任何一个字节都不带它。反
//! 方向也一样：用户在输入框里敲的真值，抵达请求时已经是它的占位符。

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedReceiver;
use zeroth::app::{Action, App};
use zeroth::background::{BackgroundRegistry, BgEvent};
use zeroth::context::{ContextMessage, context_messages_full};
use zeroth::llm::{LlmBackend, ModelConfig, WireApi};
use zeroth::permission::PermissionGate;
use zeroth::secrets::{SecretDraft, SecretRegistry, SecretStore, SecretValue, secret_section};
use zeroth::stream::{CancelToken, ReplySource, StreamEvent};
use zeroth_model::input::{KeyCode, KeyEvent, KeyModifiers};

/// 替身的模型始终不知道的那个真值。
const VALUE: &str = "s3cr3t-demo-value-9";

/// 本次会话唯一的已存密钥，形态与 `/secrets` 页面保存时一致。
fn demo_secrets() -> SecretRegistry {
    let mut store = SecretStore::new();
    store
        .apply(&SecretDraft {
            original: None,
            name: "DEMO_TOKEN".into(),
            value: Some(SecretValue::new(VALUE)),
            context: "The demo API token".into(),
        })
        .expect("a valid secret");
    SecretRegistry::new(store)
}

/// 一轮 Chat Completions：让模型以 `arguments` 调用 `name`。
fn call_round(id: &str, name: &str, arguments: &serde_json::Value) -> String {
    let delta = serde_json::json!({
        "choices": [{"delta": {"tool_calls": [{
            "index": 0,
            "id": id,
            "type": "function",
            "function": {"name": name, "arguments": arguments.to_string()},
        }]}}]
    });
    format!(
        "data: {delta}\n\n\
         data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"tool_calls\"}}]}}\n\n\
         data: [DONE]\n\n"
    )
}

/// 一轮纯文本回复，直接结束本轮。
fn answer_round(text: &str) -> String {
    let delta = serde_json::json!({"choices": [{"delta": {"content": text}}]});
    format!(
        "data: {delta}\n\n\
         data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\n\
         data: [DONE]\n\n"
    )
}

/// 替身的一次回答，由它正在回答的那份请求算出来——后一轮才可能知道上一轮
/// 结果里告诉它的会话 id。
type Round = Box<dyn FnOnce(&str) -> String + Send>;

/// 不论被问什么都回 `body` 的一轮。
fn fixed(body: String) -> Round {
    Box::new(move |_| body)
}

/// 提供方替身：按顺序用下一轮的内容回答每个请求，并原样留下收到的每一份
/// 请求体。
fn stand_in(rounds: Vec<Round>) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback port");
    let addr = listener.local_addr().expect("the bound address");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&requests);

    std::thread::spawn(move || {
        for round in rounds {
            let (mut stream, _) = listener.accept().expect("a connection");
            let request = read_http_body(&mut stream);
            let response = round(&request);
            log.lock().expect("the request log").push(request);
            let _ = stream.write_all(&sse_reply(&response));
            stream.flush().expect("the flush");
        }
    });

    (format!("http://{addr}/v1"), requests)
}

/// 一条完整的 SSE 响应：固定头部加上 `body`。
fn sse_reply(body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

/// 按 `content-length` 从 `stream` 上读走一份请求体。
fn read_http_body(stream: &mut TcpStream) -> String {
    let mut chunk = [0u8; 4096];
    let mut seen: Vec<u8> = Vec::new();

    // 头部到空行为止：`\r\n\r\n` 的结尾就是正文起点。
    let body_start = loop {
        let n = stream.read(&mut chunk).expect("request bytes");
        assert!(n > 0, "the request ended before its headers did");
        seen.extend_from_slice(&chunk[..n]);
        if let Some(at) = seen.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
    };

    let length = content_length(&seen[..body_start]).expect("a sized body");
    while seen.len() < body_start + length {
        let n = stream.read(&mut chunk).expect("body bytes");
        assert!(n > 0, "the request ended before its body did");
        seen.extend_from_slice(&chunk[..n]);
    }
    String::from_utf8_lossy(&seen[body_start..body_start + length]).into_owned()
}

/// 从请求头部取出 `content-length`。
fn content_length(headers: &[u8]) -> Option<usize> {
    String::from_utf8_lossy(headers)
        .to_ascii_lowercase()
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .and_then(|value| value.trim().parse().ok())
}

/// 边界为 `prompt` 上第一轮推导出的上下文：先是带密钥清单的
/// `<system-reminder>`，然后是这条消息本身。
fn opening_context(secrets: &SecretRegistry, prompt: &str) -> Vec<ContextMessage> {
    let mut app = App::new();
    app.record_user_message(prompt);
    let listings = secret_section(&secrets.listing());
    context_messages_full(None, None, Some(&listings), &app.conversation.history)
}

/// 跑一轮，收事件直到终态。权限提示会立刻让测试失败——先取消这一轮，好让
/// 后端线程不会干等一个没人会给的答复。
fn run_turn(backend: &LlmBackend, secrets: &SecretRegistry, prompt: &str) -> Vec<StreamEvent> {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let cancel = CancelToken::new();
    let handle = backend.spawn(
        prompt.to_string(),
        vec![],
        opening_context(secrets, prompt),
        tx,
        cancel.clone(),
    );

    let mut events = Vec::new();
    while let Some(event) = rx.blocking_recv() {
        if let StreamEvent::Permission(request) = &event {
            cancel.cancel();
            let _ = handle.join();
            panic!("a prompt was raised: {request:?}");
        }
        let terminal = matches!(event, StreamEvent::StreamDone | StreamEvent::Error(_));
        events.push(event);
        if terminal {
            break;
        }
    }
    handle.join().expect("the backend thread joins");
    events
}

/// 指向替身、开着工具、并带着 `secrets` 的后端。
fn tools_backend(base: &str, secrets: &SecretRegistry) -> LlmBackend {
    let mut cfg = ModelConfig::fallback();
    cfg.api_base = base.to_string();
    cfg.api_key = Some("stand-in".to_string());
    cfg.wire_api = WireApi::Chat;
    LlmBackend::configure(cfg, Some("be terse".to_string()), true)
        .with_max_retries(0)
        .with_secrets(secrets.clone())
}

/// 带着 `secrets` 的 shell 注册表——也就是边界处的接法
/// （`tui::models::session_backend`）——以及它的事件流。
fn shell_registry(
    secrets: &SecretRegistry,
    dir: &std::path::Path,
) -> (BackgroundRegistry, UnboundedReceiver<BgEvent>) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let registry = BackgroundRegistry::new(tx, dir.join("tasks")).with_secrets(secrets.clone());
    (registry, rx)
}

/// 逐条检查替身收到的每一份请求，都不含真值。
fn assert_no_request_carries_the_value(requests: &Arc<Mutex<Vec<String>>>) {
    for (round, request) in requests.lock().expect("the request log").iter().enumerate() {
        assert!(
            !request.contains(VALUE),
            "request {round} carried the value: {request}"
        );
    }
}

/// 第一个 `ToolEnd` 的输出，以及它是否以成功收场。
fn first_call_end(events: &[StreamEvent]) -> (String, bool) {
    events
        .iter()
        .find_map(|event| match event {
            StreamEvent::ToolEnd { output, ok, .. } => Some((output.clone(), *ok)),
            _ => None,
        })
        .expect("a call resolved")
}

/// 屏幕据以绘制的全部事件拼成的调试文本，用来整体搜真值。
fn drawn(events: &[StreamEvent]) -> String {
    format!("{events:?}")
}

#[test]
fn a_command_gets_the_value_while_the_screen_and_the_model_get_the_placeholder() {
    let secrets = demo_secrets();
    let dir = tempfile::tempdir().expect("a temp dir");
    let file = dir.path().join("token.txt");
    let command = format!(
        "printf 'token=%s\\n' '<secret:DEMO_TOKEN>' > '{0}' && cat '{0}'",
        file.display()
    );
    let (base, requests) = stand_in(vec![
        fixed(call_round(
            "call_1",
            "bash",
            &serde_json::json!({"command": command, "description": "Use the token"}),
        )),
        fixed(answer_round("done")),
    ]);
    let events = run_turn(
        &tools_backend(&base, &secrets),
        &secrets,
        "use the demo token",
    );

    // 命令作用在真值上……
    assert_eq!(
        std::fs::read_to_string(&file).expect("the command wrote its file"),
        format!("token={VALUE}\n")
    );

    // ……而屏幕据以绘制的任何东西都不曾持有它。
    let shown = drawn(&events);
    assert!(
        !shown.contains(VALUE),
        "an event carried the value: {shown}"
    );
    let (output, ok) = first_call_end(&events);
    assert!(ok, "{output}");
    assert!(
        output.contains("token=<secret:DEMO_TOKEN>"),
        "the output names the placeholder: {output}"
    );

    // 标题行与记下来的参数保留模型写下的原样。
    assert!(
        events.iter().any(|event| matches!(
            event,
            StreamEvent::ToolStart { arguments: Some(arguments), .. }
                if arguments.contains("<secret:DEMO_TOKEN>")
        )),
        "{shown}"
    );

    // 模型拿到的是占位符和它的上下文，回给它的结果是打过码的——真值一次都
    // 没出现。
    assert_no_request_carries_the_value(&requests);
    let requests = requests.lock().expect("the request log");
    assert_eq!(requests.len(), 2, "one tool round, then the answer");
    assert!(
        requests[0].contains("- <secret:DEMO_TOKEN>: The demo API token"),
        "the reminder lists the secret: {}",
        requests[0]
    );
    assert!(requests[1].contains("token=<secret:DEMO_TOKEN>"));
}

#[test]
fn a_file_written_through_a_placeholder_reads_back_masked_and_edits_through_it() {
    let secrets = demo_secrets();
    let dir = tempfile::tempdir().expect("a temp dir");
    let file = dir.path().join(".env");
    let path = file.display().to_string();
    let (base, requests) = stand_in(vec![
        fixed(call_round(
            "call_w",
            "write",
            &serde_json::json!({"path": path, "content": "API_KEY=<secret:DEMO_TOKEN>\nMODE=dev\n"}),
        )),
        fixed(call_round(
            "call_r",
            "read",
            &serde_json::json!({"path": path}),
        )),
        fixed(call_round(
            "call_e",
            "edit",
            &serde_json::json!({
                "path": path,
                "old_string": "API_KEY=<secret:DEMO_TOKEN>\nMODE=dev",
                "new_string": "API_KEY=<secret:DEMO_TOKEN>\nMODE=prod",
            }),
        )),
        fixed(answer_round("done")),
    ]);
    let events = run_turn(
        &tools_backend(&base, &secrets),
        &secrets,
        "configure the app",
    );

    // 文件里是真值——先被写入，再经由模型读回来的那个占位符编辑。
    assert_eq!(
        std::fs::read_to_string(&file).expect("the file exists"),
        format!("API_KEY={VALUE}\nMODE=prod\n")
    );
    let shown = drawn(&events);
    assert!(
        !shown.contains(VALUE),
        "an event carried the value: {shown}"
    );
    assert_no_request_carries_the_value(&requests);

    let requests = requests.lock().expect("the request log");
    assert_eq!(requests.len(), 4);
    // 读取交给模型的是占位符，形状与文件里一致。
    assert!(
        requests[2].contains("API_KEY=<secret:DEMO_TOKEN>"),
        "{}",
        requests[2]
    );
}

#[test]
fn a_password_typed_through_a_placeholder_reaches_the_program_alone() {
    // 这个特性存在的理由：一个程序关掉回显读密码，模型敲的是占位符，程序自
    // 己校验收到的东西——按哈希校验，所以真值不在模型写过的任何参数里。
    let secrets = demo_secrets();
    let dir = tempfile::tempdir().expect("a temp dir");
    let (registry, mut bg) = shell_registry(&secrets, dir.path());
    let hash = sha256_prefix(VALUE);
    let command = format!(
        "read -r -s -p 'Password: ' pw; echo; \
         if [ \"$(printf '%s' \"$pw\" | sha256sum | cut -c1-16)\" = {hash} ]; \
         then echo ACCESS GRANTED; else echo ACCESS DENIED; fi"
    );
    let (base, requests) = stand_in(vec![
        fixed(call_round(
            "call_login",
            "bash",
            &serde_json::json!({"command": command, "description": "Log in"}),
        )),
        // 会话 id 要等登录进程等在那里才知道。
        Box::new(|request: &str| {
            call_round(
                "call_type",
                "bashsend",
                &serde_json::json!({
                    "session_id": session_named_in(request),
                    "input": "<secret:DEMO_TOKEN>\n",
                }),
            )
        }),
        fixed(answer_round("logged in")),
    ]);
    let backend = tools_backend(&base, &secrets).with_background(registry);
    let events = run_turn(&backend, &secrets, "log in with the demo token");

    let shown = drawn(&events);
    assert!(
        shown.contains("ACCESS GRANTED"),
        "the program got the value: {shown}"
    );
    assert!(
        !shown.contains(VALUE),
        "an event carried the value: {shown}"
    );
    assert_no_request_carries_the_value(&requests);
    let reported = format!("{:?}", reports_within(&mut bg, Duration::from_millis(300)));
    assert!(
        !reported.contains(VALUE),
        "a shell report carried the value: {reported}"
    );
}

#[test]
fn a_background_command_is_named_by_its_placeholder() {
    // 凡是给一个后台 shell 命名的地方——↓ 管理器、完成通知、模型的完成备注
    // ——读到的命令与描述都是模型写下的原样。
    let secrets = demo_secrets();
    let dir = tempfile::tempdir().expect("a temp dir");
    let (registry, mut bg) = shell_registry(&secrets, dir.path());
    let (base, requests) = stand_in(vec![
        fixed(call_round(
            "call_bg",
            "bash",
            &serde_json::json!({
                "command": "printf 'bg=%s\\n' '<secret:DEMO_TOKEN>'",
                "description": "Print <secret:DEMO_TOKEN>",
                "wait": 0,
            }),
        )),
        fixed(answer_round("started")),
    ]);
    let backend = tools_backend(&base, &secrets).with_background(registry);
    let events = run_turn(&backend, &secrets, "start it in the background");
    assert!(
        !drawn(&events).contains(VALUE),
        "an event carried the value: {events:?}"
    );

    let reports = reports_until_exit(&mut bg);
    let (command, description) = reports
        .iter()
        .find_map(|event| match event {
            BgEvent::Started {
                command,
                description,
                ..
            } => Some((command.clone(), description.clone())),
            _ => None,
        })
        .expect("the shell was announced");
    assert_eq!(command, "printf 'bg=%s\\n' '<secret:DEMO_TOKEN>'");
    assert_eq!(description.as_deref(), Some("Print <secret:DEMO_TOKEN>"));

    // 它打印出来的东西——终端的屏幕，或者管道的行——都在真值的位置显示占
    // 位符。
    assert!(
        reports.iter().any(|event| match event {
            BgEvent::Screen { text, .. } => text.contains("bg=<secret:DEMO_TOKEN>"),
            BgEvent::Output { chunk, .. } => chunk.contains("bg=<secret:DEMO_TOKEN>"),
            _ => false,
        }),
        "{reports:?}"
    );
    assert!(
        !format!("{reports:?}").contains(VALUE),
        "a shell report carried the value: {reports:?}"
    );
    assert_no_request_carries_the_value(&requests);
}

#[test]
fn a_placeholder_naming_nothing_stored_is_refused_before_anything_runs() {
    let secrets = demo_secrets();
    let dir = tempfile::tempdir().expect("a temp dir");
    let marker = dir.path().join("ran");
    let command = format!("touch '{}' && echo <secret:DEMO_TOKN>", marker.display());
    let (base, requests) = stand_in(vec![
        fixed(call_round(
            "call_1",
            "bash",
            &serde_json::json!({"command": command}),
        )),
        fixed(answer_round("done")),
    ]);
    let events = run_turn(&tools_backend(&base, &secrets), &secrets, "try it");

    assert!(!marker.exists(), "the command must not have run");
    let (refusal, ok) = first_call_end(&events);
    assert!(!ok, "{refusal}");
    assert!(
        refusal.starts_with("Not run: <secret:DEMO_TOKN> is not a stored secret.")
            && refusal.contains("Stored: <secret:DEMO_TOKEN>."),
        "{refusal}"
    );

    // 模型读到这条拒绝，一步之内就能自我纠正。
    let requests = requests.lock().expect("the request log");
    assert!(requests[1].contains("Stored: <secret:DEMO_TOKEN>."));
}

#[test]
fn a_refused_placeholder_never_asks_for_permission() {
    // 在权限门后面，拒绝排在前面：这次调用什么都不许跑，所以用户根本不会
    // 被问到它（`run_turn` 一旦见到提示就让测试失败）。
    let secrets = demo_secrets();
    let dir = tempfile::tempdir().expect("a temp dir");
    let marker = dir.path().join("ran");
    let command = format!("touch '{}' && echo <secret:DEMO_TOKN>", marker.display());
    let (base, _requests) = stand_in(vec![
        fixed(call_round(
            "call_1",
            "bash",
            &serde_json::json!({"command": command}),
        )),
        fixed(answer_round("done")),
    ]);
    let backend = tools_backend(&base, &secrets).with_permissions(PermissionGate::new());
    let events = run_turn(&backend, &secrets, "try it");

    assert!(!marker.exists(), "the command must not have run");
    let refusal = events
        .iter()
        .find_map(|event| match event {
            StreamEvent::ToolRejected { display, .. } => Some(display.clone()),
            _ => None,
        })
        .expect("the call was refused");
    assert!(
        refusal.starts_with("Not run: <secret:DEMO_TOKN> is not a stored secret."),
        "{refusal}"
    );
}

#[test]
fn a_value_the_user_types_reaches_the_model_as_its_placeholder() {
    // 反方向：用户在一条消息里直接敲真值。输入框在任何东西记录它之前先打好
    // 码，所以边界基于这条消息开启的那一轮——以及之后的每一次请求——只带
    // 占位符。
    let secrets = demo_secrets();
    let mut app = App::new();
    app.set_secret_redactor(secrets.redactor());
    for c in format!("my token is {VALUE}, check it").chars() {
        app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    let action = app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let Action::Submit(sent) = action else {
        panic!("Enter submits, got {action:?}");
    };
    assert_eq!(sent, "my token is <secret:DEMO_TOKEN>, check it");
    assert_eq!(app.take_masked_secrets(), ["DEMO_TOKEN"]);

    let (base, requests) = stand_in(vec![fixed(answer_round("noted"))]);
    let events = run_turn(&tools_backend(&base, &secrets), &secrets, &sent);
    assert!(
        !drawn(&events).contains(VALUE),
        "an event carried the value"
    );
    assert_no_request_carries_the_value(&requests);

    let requests = requests.lock().expect("the request log");
    assert_eq!(requests.len(), 1, "a plain answer");
    assert!(
        requests[0].contains("my token is <secret:DEMO_TOKEN>, check it"),
        "the message reached the model as its placeholder: {}",
        requests[0]
    );
}

/// `text` 的 SHA-256 前 16 个十六进制位——等价于 `sha256sum | cut -c1-16`，
/// 由工具自己算，测试因此不必新增依赖。
fn sha256_prefix(text: &str) -> String {
    let output = std::process::Command::new("sh")
        .arg("-c")
        .arg("printf '%s' \"$1\" | sha256sum | cut -c1-16")
        .arg("sh")
        .arg(text)
        .output()
        .expect("sha256sum runs");
    String::from_utf8(output.stdout)
        .expect("hex")
        .trim()
        .to_string()
}

/// `request` 里最后一条工具结果提到的会话 id——也就是一条正在等待的命令
/// 报出的 `Running (session …` 帧。
fn session_named_in(request: &str) -> String {
    let value: serde_json::Value = serde_json::from_str(request).expect("a JSON request");
    let result = value["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .rev()
        .find(|message| message["role"] == "tool")
        .and_then(|message| message["content"].as_str())
        .expect("a tool result")
        .to_string();
    let first = result.lines().next().unwrap_or_default();
    match zeroth::pty::report::parse_frame(first) {
        Some(zeroth::pty::report::Frame::Running { session, .. }) => session.to_string(),
        other => panic!("not a running frame ({other:?}): {result}"),
    }
}

/// 把 `rx` 上的 shell 报告收到 `deadline` 为止；`stop` 一旦返回 true 就提前
/// 收工。返回值第二项说明是否是被 `stop` 停下的。
fn drain_reports(
    rx: &mut UnboundedReceiver<BgEvent>,
    deadline: Instant,
    stop: impl Fn(&BgEvent) -> bool,
) -> (Vec<BgEvent>, bool) {
    let mut events = Vec::new();
    while Instant::now() < deadline {
        match rx.try_recv() {
            Ok(event) => {
                let halt = stop(&event);
                events.push(event);
                if halt {
                    return (events, true);
                }
            }
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    (events, false)
}

/// `window` 之内到达的全部 shell 报告。
fn reports_within(rx: &mut UnboundedReceiver<BgEvent>, window: Duration) -> Vec<BgEvent> {
    drain_reports(rx, Instant::now() + window, |_| false).0
}

/// 到第一次退出为止的 shell 报告，最多等十秒。
fn reports_until_exit(rx: &mut UnboundedReceiver<BgEvent>) -> Vec<BgEvent> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let (events, exited) = drain_reports(rx, deadline, |event| {
        matches!(event, BgEvent::Exited { .. })
    });
    assert!(exited, "the shell never exited: {events:?}");
    events
}
