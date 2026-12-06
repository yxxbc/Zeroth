//! Drives `zeroth -p` as the real built binary with no terminal attached
//! (`docs/cli/headless.md`): standard input, output and error are all pipes,
//! exactly how cron, a CI runner or an n8n node invokes it. The regression
//! behind this suite is the binary dying with `Device not configured` before it
//! ever read a prompt.
//!
//! There are two backends. The offline demo (`ZEROTH_DUMMY=1`) covers output
//! formats, prompt sources and `--continue`. What a real backend adds — the
//! permission decision around a `bash` call and the `--max-turns` budget — is
//! covered by a stand-in provider on the loopback interface: a handful of
//! `std::net` lines that answer Chat Completions. Isolation is complete; each
//! run gets its own config home, session store, `HOME` and working directory,
//! and no packet leaves the loopback.

use std::time::{Duration, Instant};

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};

/// Path of the binary compiled for this test run.
fn binary_path() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_zeroth"))
}

/// A run's hermetic tree: config home, sessions, `HOME`, skills, agents and a
/// working directory.
struct Sandbox {
    root: scratch::Dir,
}

/// A `std`-only temporary directory that deletes itself when the test ends.
mod scratch {
    use std::path::{Path, PathBuf};

    pub struct Dir {
        owner: PathBuf,
    }

    impl Dir {
        pub fn new(tag: &str) -> Self {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos());
            let unique = format!("zeroth-headless-{tag}-{}-{stamp}", std::process::id());
            let owner = std::env::temp_dir().join(unique);
            std::fs::create_dir_all(&owner).expect("a scratch dir");
            Self { owner }
        }

        pub fn path(&self) -> &Path {
            self.owner.as_path()
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.owner).ok();
        }
    }
}

impl Sandbox {
    const SUBDIRS: [&str; 6] = ["cfg", "sessions", "home", "skills", "agents", "work"];

    fn new(tag: &str) -> Self {
        let root = scratch::Dir::new(tag);
        Self::SUBDIRS
            .into_iter()
            .map(|leaf| root.path().join(leaf))
            .for_each(|leaf| std::fs::create_dir_all(leaf).expect("a sandbox dir"));
        Self { root }
    }

    fn dir(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    /// A `zeroth …` invocation in this sandbox. The environment is scrubbed so
    /// the developer's config, a real provider or an unaware proxy cannot leak
    /// in.
    fn command<S: AsRef<str>>(&self, args: &[S]) -> Command {
        let mut cmd = Command::new(binary_path());
        cmd.env("HOME", self.dir("home"))
            .args(args.iter().map(AsRef::as_ref))
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("ZEROTH_CONFIG_DIR", self.dir("cfg"))
            .env("ZEROTH_SESSIONS_DIR", self.dir("sessions"))
            .env("ZEROTH_SKILLS_DIR", self.dir("skills"))
            .env("ZEROTH_AGENTS_DIR", self.dir("agents"))
            .env("ZEROTH_HISTORY_FILE", "/dev/null")
            .env("ZEROTH_PROJECT_CONFIG", "0")
            .env("ZEROTH_CHECKPOINTS", "0")
            .env("ZEROTH_UPDATE_CHECK", "0")
            .env("ZEROTH_STARTUP_DELAY_MS", "0")
            .env("ZEROTH_CHUNK_DELAY_MS", "0")
            .env("NO_PROXY", "127.0.0.1,localhost")
            .env("no_proxy", "127.0.0.1,localhost")
            .current_dir(self.dir("work"));
        cmd
    }

    /// One offline-demo run with stdin closed.
    fn demo(&self, args: &[&str]) -> Output {
        self.demo_with(args, Stdio::null())
    }

    /// An offline-demo run reading `stdin`.
    fn demo_with(&self, args: &[&str], stdin: Stdio) -> Output {
        self.command(args)
            .env("ZEROTH_DUMMY", "1")
            .stdin(stdin)
            .output()
            .expect("the binary runs")
    }

    /// A demo run with piped streams, for tests that write the prompt slowly.
    fn spawn_demo(&self, args: &[&str]) -> std::process::Child {
        self.command(args)
            .env("ZEROTH_DUMMY", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the binary runs")
    }

    /// A non-demo run reading `stdin`; these are refused before a backend is
    /// chosen, so no provider has to be configured.
    fn refuse_with<S: AsRef<str>>(&self, args: &[S], stdin: Stdio) -> Output {
        self.command(args)
            .stdin(stdin)
            .output()
            .expect("the binary runs")
    }
}

fn stdout_text(finished: &Output) -> String {
    String::from_utf8_lossy(finished.stdout.as_slice()).into_owned()
}

fn stderr_text(finished: &Output) -> String {
    String::from_utf8_lossy(finished.stderr.as_slice()).into_owned()
}

fn json_events(finished: &Output) -> Vec<serde_json::Value> {
    stdout_text(finished)
        .lines()
        .map(|row| serde_json::from_str(row).unwrap_or_else(|err| panic!("{err}: {row}")))
        .collect()
}

/// The closing line of every offline-demo reply
/// (`docs/architecture/dummy-backend.md`).
const DEMO_HANDOFF: &str = "`/login` signs you in";

// ===== offline demo: wire formats, prompt sources, sessions =====

#[test]
fn text_output_is_the_answer_and_stderr_stays_empty() {
    let finished = Sandbox::new("text").demo(&["-p", "hello there"]);
    assert!(finished.status.success(), "{}", stderr_text(&finished));
    let answer = stdout_text(&finished);
    assert!(answer.contains(DEMO_HANDOFF), "{answer}");
    assert!(
        !answer.contains('\x1b'),
        "stdout carried an escape: {answer:?}"
    );
    // A successful run is quiet: stderr carries only diagnostics.
    assert_eq!(stderr_text(&finished), "");
}

#[test]
fn verbose_moves_the_log_to_stderr_and_keeps_stdout_clean() {
    let sandbox = Sandbox::new("verbose");
    let plain = sandbox.demo(&["-p", "hello there"]);
    let chatty = sandbox.demo(&["-p", "--verbose", "hello there"]);
    assert!(chatty.status.success(), "{}", stderr_text(&chatty));
    assert_eq!(stdout_text(&chatty), stdout_text(&plain));
    let log = stderr_text(&chatty);
    assert!(log.starts_with("zeroth "), "{log}");
    assert!(log.contains("● Read(about.py)"), "{log}");
    assert!(log.contains("● Bash(python3 about.py)"), "{log}");
    assert!(log.contains("\nDone in "), "{log}");
    assert!(!log.contains('\x1b'), "stderr carried an escape: {log:?}");
}

#[test]
fn stream_json_emits_one_event_per_line_from_session_to_result() {
    let finished =
        Sandbox::new("stream").demo(&["-p", "--output-format", "stream-json", "hello there"]);
    assert!(finished.status.success(), "{}", stderr_text(&finished));
    let wire = json_events(&finished);
    assert_eq!(wire[0]["type"], "session.started");
    let session = wire[0]["session_id"].as_str().expect("a session id");
    assert_eq!(wire[1]["type"], "item.completed");
    assert_eq!(wire[1]["item"]["type"], "user_message");
    assert_eq!(wire[1]["item"]["text"], "hello there");
    // Each call opens and closes under a single id.
    let opened: Vec<&str> = wire
        .iter()
        .filter(|event| event["type"] == "item.started")
        .map(|event| event["item"]["id"].as_str().unwrap())
        .collect();
    assert!(!opened.is_empty(), "{wire:?}");
    for id in &opened {
        let closed = wire
            .iter()
            .any(|event| event["type"] == "item.completed" && event["item"]["id"] == *id);
        assert!(closed, "{id} never completed");
    }
    let closing = wire.last().expect("a result");
    assert_eq!(closing["type"], "result");
    assert_eq!(closing["subtype"], "success");
    assert_eq!(closing["session_id"], session);
    assert!(closing["result"].as_str().unwrap().contains(DEMO_HANDOFF));
}

#[test]
fn json_emits_a_single_result_object() {
    let finished = Sandbox::new("json").demo(&["-p", "--output-format", "json", "hello there"]);
    assert!(finished.status.success(), "{}", stderr_text(&finished));
    let wire = json_events(&finished);
    assert_eq!(wire.len(), 1, "{wire:?}");
    assert_eq!(wire[0]["type"], "result");
    assert_eq!(wire[0]["is_error"], false);
    assert_eq!(wire[0]["permission_denials"], serde_json::json!([]));
}

#[test]
fn a_piped_prompt_needs_no_positional_argument() {
    let sandbox = Sandbox::new("stdin");
    let mut child = sandbox.spawn_demo(&["-p", "--output-format", "stream-json"]);
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"hello there\n")
        .expect("the prompt goes in");
    let finished = child.wait_with_output().expect("the run ends");
    assert!(finished.status.success(), "{}", stderr_text(&finished));
    assert_eq!(json_events(&finished)[1]["item"]["text"], "hello there");
}

#[test]
fn stdin_file_travels_beside_the_argument_in_a_tagged_block() {
    let sandbox = Sandbox::new("stdinfile");
    let input = sandbox.dir("diff.txt");
    std::fs::write(&input, "+added line\n").expect("the input file");
    let finished = sandbox.demo_with(
        &["-p", "--output-format", "stream-json", "Review this"],
        Stdio::from(std::fs::File::open(&input).expect("the input opens")),
    );
    assert!(finished.status.success(), "{}", stderr_text(&finished));
    assert_eq!(
        json_events(&finished)[1]["item"]["text"],
        "Review this\n\n<stdin>\n+added line\n</stdin>"
    );
}

#[test]
fn an_open_socket_with_silence_is_not_awaited() {
    // What n8n's command node does: hand the child a socket on stdin and never
    // write to or close it.
    let sandbox = Sandbox::new("opensocket");
    let (held, child_end) = std::os::unix::net::UnixStream::pair().expect("a socket pair");
    let began = Instant::now();
    let finished = sandbox.demo_with(
        &["-p", "--output-format", "json", "hello there"],
        Stdio::from(std::os::fd::OwnedFd::from(child_end)),
    );
    drop(held);
    assert!(finished.status.success(), "{}", stderr_text(&finished));
    assert!(
        stderr_text(&finished).contains("stdin said nothing"),
        "{}",
        stderr_text(&finished)
    );
    assert!(began.elapsed() < Duration::from_secs(60));
}

#[test]
fn a_slow_writer_is_awaited_and_its_bytes_used() {
    // In `slow-command | zeroth -p summarize` the pipe closes only when the
    // writer exits, so the run must wait instead of losing the input.
    let sandbox = Sandbox::new("slowpipe");
    let mut child = sandbox.spawn_demo(&["-p", "--output-format", "stream-json", "summarize"]);
    let mut pipe = child.stdin.take().expect("the pipe");
    std::thread::sleep(Duration::from_secs(4));
    pipe.write_all(b"LATE_DATA\n").expect("written");
    drop(pipe);
    let finished = child.wait_with_output().expect("the run ends");
    assert!(finished.status.success(), "{}", stderr_text(&finished));
    let prompt = json_events(&finished)
        .into_iter()
        .find(|event| event["item"]["type"] == "user_message")
        .expect("the prompt's item");
    assert_eq!(
        prompt["item"]["text"],
        "summarize\n\n<stdin>\nLATE_DATA\n</stdin>"
    );
    assert_eq!(stderr_text(&finished), "", "nothing went wrong");
}

#[test]
fn an_empty_prompt_is_a_usage_error() {
    let finished = Sandbox::new("empty").demo(&["-p"]);
    assert_eq!(
        finished.status.code(),
        Some(2),
        "{}",
        stderr_text(&finished)
    );
    assert!(
        stderr_text(&finished).contains("the prompt is empty"),
        "{}",
        stderr_text(&finished)
    );
    assert!(stdout_text(&finished).is_empty());
}

#[test]
fn a_headless_flag_without_print_is_rejected() {
    let finished = Sandbox::new("usage").demo(&["--output-format", "json", "x"]);
    assert_eq!(finished.status.code(), Some(2));
    assert!(
        stderr_text(&finished).contains("needs --print"),
        "{}",
        stderr_text(&finished)
    );
}

#[test]
fn continue_feeds_the_prompt_to_the_previous_run() {
    let sandbox = Sandbox::new("continue");
    let opening = sandbox.demo(&["-p", "--output-format", "json", "hello there"]);
    assert!(opening.status.success(), "{}", stderr_text(&opening));
    let session = json_events(&opening)[0]["session_id"].clone();
    let resumed = sandbox.demo(&["-p", "-c", "--output-format", "json", "hello again"]);
    assert!(resumed.status.success(), "{}", stderr_text(&resumed));
    assert_eq!(json_events(&resumed)[0]["session_id"], session);
}

#[test]
fn cwd_selects_the_session_directory() {
    let sandbox = Sandbox::new("cwd");
    let elsewhere = sandbox.dir("elsewhere");
    std::fs::create_dir_all(&elsewhere).expect("the other dir");
    let finished = sandbox.demo(&[
        "-p",
        "--output-format",
        "stream-json",
        "-C",
        elsewhere.to_str().unwrap(),
        "hello there",
    ]);
    assert!(finished.status.success(), "{}", stderr_text(&finished));
    let resolved = std::fs::canonicalize(&elsewhere).expect("the dir resolves");
    assert_eq!(
        json_events(&finished)[0]["cwd"],
        resolved.display().to_string()
    );
}

#[test]
fn an_unconfigured_model_is_refused_not_demoed() {
    let finished = Sandbox::new("nomodel").refuse_with(&["-p", "hello there"], Stdio::null());
    assert_eq!(
        finished.status.code(),
        Some(1),
        "{}",
        stderr_text(&finished)
    );
    assert!(
        stderr_text(&finished).contains("no model is configured"),
        "{}",
        stderr_text(&finished)
    );
    assert!(
        stdout_text(&finished).is_empty(),
        "{}",
        stdout_text(&finished)
    );
}

#[test]
fn a_failed_start_still_yields_a_json_result() {
    let sandbox = Sandbox::new("notstarted");
    let attempts: [(Vec<String>, &str); 3] = [
        (
            invocation(Some("json"), &[], "hello"),
            "no model is configured",
        ),
        (
            invocation(Some("stream-json"), &["-c"], "hello"),
            "No conversation found to continue",
        ),
        (
            invocation(Some("json"), &["--resume", "no-such-session"], "hello"),
            "No session found for id: no-such-session",
        ),
    ];
    for (args, reason) in attempts {
        let finished = sandbox.refuse_with(&args, Stdio::null());
        assert_eq!(
            finished.status.code(),
            Some(1),
            "{args:?}: {}",
            stderr_text(&finished)
        );
        let wire = json_events(&finished);
        assert_eq!(wire.len(), 1, "{args:?}: {wire:?}");
        let closing = &wire[0];
        assert_eq!(closing["type"], "result", "{args:?}");
        assert_eq!(closing["subtype"], "error_during_execution", "{args:?}");
        assert_eq!(closing["is_error"], true, "{args:?}");
        assert!(
            closing["error"]
                .as_str()
                .is_some_and(|text| text.contains(reason)),
            "{args:?}: {closing}"
        );
        // Stderr repeats the reason, as it does for every failure.
        assert!(
            stderr_text(&finished).contains(reason),
            "{args:?}: {}",
            stderr_text(&finished)
        );
    }
}

// ===== a real backend: permissions and the reply budget =====

/// The command the stand-in's model asks to run: it leaves a marker file,
/// the proof it ran.
const MARKER: &str = "headless-marker";

/// A stand-in Chat Completions provider: its "model" answers a user message
/// with one `bash` call making the marker, and anything after a tool result
/// with `Done.` It keeps every chat request's body.
struct StubProvider {
    base: String,
    transcripts: Arc<Mutex<Vec<String>>>,
}

impl StubProvider {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback port");
        let base = format!("http://{}/v1", listener.local_addr().expect("an address"));
        let transcripts = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&transcripts);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { return };
                // A connection of its own: a held reply (`STALL`) must not
                // hold up the lead's next request.
                let log = Arc::clone(&log);
                std::thread::spawn(move || answer_request(stream, &log));
            }
        });
        Self { base, transcripts }
    }

    /// The CONVERSATION requests, oldest first. A finished turn also asks the
    /// model for a session title (`session::summarize_session_title`), a side
    /// request with its own one-shot system prompt; it is not part of the
    /// conversation these tests count or index, so it is filtered out here
    /// rather than in each caller.
    fn chat_requests(&self) -> Vec<String> {
        self.transcripts
            .lock()
            .expect("the log")
            .iter()
            .filter(|payload| !is_title_probe(payload))
            .cloned()
            .collect()
    }

    /// Point a world's runs at this provider.
    fn configure(&self, sandbox: &Sandbox, command: &mut Command) {
        let file = sandbox.dir("providers.toml");
        std::fs::write(
            &file,
            format!(
                "[providers.stub]\nname = \"Stub\"\n\n[providers.stub.kwargs]\napi_base = \"{}\"\n",
                self.base
            ),
        )
        .expect("the providers file");
        command
            .env("ZEROTH_PROVIDERS_FILE", file)
            .env("ZEROTH_PROVIDER", "stub")
            .env("ZEROTH_MODEL", "stub-model")
            .env("STUB_API_KEY", "stand-in");
    }
}

fn answer_request(mut stream: TcpStream, log: &Mutex<Vec<String>>) {
    let Some((head, payload)) = read_http_request(&mut stream) else {
        return;
    };
    let (kind, reply) = if head.starts_with("GET") {
        (
            "application/json",
            r#"{"object":"list","data":[{"id":"stub-model"}]}"#.to_string(),
        )
    } else {
        log.lock().expect("the log").push(payload.clone());
        ("text/event-stream", model_reply(&payload))
    };
    let response = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
        reply.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

/// What a prompt says to make the stand-in delegate, or start a command
/// that outlives the run — words no notice the app writes can contain.
/// Beside `DELEGATE`, `STALL` gives the subagent a task the stand-in never
/// answers in time: an agent that never finishes.
const DELEGATE: &str = "HEADLESS_DELEGATE";
const OUTLIVE: &str = "HEADLESS_OUTLIVE";
const STALL: &str = "HEADLESS_STALL";
const SIGNAL_TOOL: &str = "HEADLESS_SIGNAL_TOOL";
/// What a prompt says to make the stand-in run a command that fails, and
/// report usage on every reply of that conversation — what the rollout's
/// `tool` and `usage` lines record (docs/state/rollout-records.md).
const RECORD: &str = "HEADLESS_RECORD";
const NO_SCRATCHPAD: &str = "HEADLESS_NO_SCRATCHPAD";

#[test]
fn sessions_create_no_agent_scratchpad() {
    for kind in ["main", "subagent", "batch"] {
        let sandbox = Sandbox::new("no-scratchpad");
        let upstream = StubProvider::start();
        let retired = sandbox.dir("retired-scratchpad");
        let jobs = sandbox.dir("jobs.jsonl");
        std::fs::write(
            &jobs,
            format!("{{\"prompt\":\"{NO_SCRATCHPAD}\"}}\n{{\"prompt\":\"{NO_SCRATCHPAD}\"}}\n"),
        )
        .unwrap();
        let args = if kind == "batch" {
            vec![
                "-p",
                "--permission-mode",
                "master",
                "--jobs",
                jobs.to_str().unwrap(),
                "--concurrency",
                "1",
            ]
        } else {
            vec![
                "-p",
                "--permission-mode",
                "master",
                if kind == "subagent" {
                    DELEGATE
                } else {
                    NO_SCRATCHPAD
                },
            ]
        };
        let mut command = sandbox.command(&args);
        upstream.configure(&sandbox, &mut command);
        let finished = command
            .env("ZEROTH_SCRATCHPAD", "1")
            .env("ZEROTH_SCRATCHPAD_DIR", &retired)
            .output()
            .unwrap();
        assert!(finished.status.success(), "{}", stderr_text(&finished));
        assert!(
            !retired.exists(),
            "the retired directory must not be created"
        );
        let probes = upstream.chat_requests();
        for payload in &probes {
            let probe: serde_json::Value = serde_json::from_str(payload).unwrap();
            for message in probe["messages"].as_array().unwrap() {
                if message["role"] == "system" {
                    let system = message["content"].as_str().unwrap();
                    assert!(!system.contains("## Scratchpad"), "{system}");
                    assert!(!system.contains("ZEROTH_SCRATCHPAD"), "{system}");
                    assert!(!system.contains(retired.to_str().unwrap()), "{system}");
                }
            }
        }
        if kind == "subagent" {
            assert!(
                sandbox.dir("work").join(MARKER).exists(),
                "the subagent must actually execute its task"
            );
        }
        if kind != "subagent" {
            assert!(
                probes
                    .iter()
                    .any(|payload| payload.contains("NO_SCRATCHPAD_ENV")),
                "the shell must not inherit the removed scratchpad variables: {probes:?}"
            );
        }
    }
}

/// Whether a body is the session-title side request rather than a
/// conversation turn: its single system message is the title instruction, and
/// it is asked once a turn has finished to name the session.
fn is_title_probe(payload: &str) -> bool {
    const TITLE_INSTRUCTION: &str = "Summarize the conversation topic into a concise title";
    let Ok(probe) = serde_json::from_str::<serde_json::Value>(payload) else {
        return false;
    };
    probe["messages"]
        .as_array()
        .and_then(|messages| messages.first())
        .filter(|message| message["role"] == "system")
        .and_then(|message| message["content"].as_str())
        .is_some_and(|system| system.starts_with(TITLE_INSTRUCTION))
}

/// The stand-in model's turn. After a tool result it answers `Done.`; to a
/// user message it makes one call, chosen by what the message says:
/// [`DELEGATE`] launches a background subagent with the task, [`OUTLIVE`]
/// starts a command that outlives the run, anything else makes the marker.
fn model_reply(payload: &str) -> String {
    let probe: serde_json::Value = serde_json::from_str(payload).expect("a JSON request");
    let tail = probe["messages"]
        .as_array()
        .and_then(|messages| messages.last())
        .cloned()
        .unwrap_or_default();
    let utterance = tail["content"].to_string();
    // The stalled subagent's task: answered long after any run waits for it.
    if tail["role"] == "user" && utterance.contains(STALL) && !utterance.contains(DELEGATE) {
        std::thread::sleep(Duration::from_secs(30));
    }
    let call = |name: &str, arguments: serde_json::Value| {
        vec![
            serde_json::json!({"choices": [{"delta": {"tool_calls": [{
                "index": 0, "id": "call_1", "type": "function",
                "function": {"name": name, "arguments": arguments.to_string()},
            }]}}]}),
            serde_json::json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
        ]
    };
    // A request offering no tools is a `/compact` summarization: it is
    // answered in text, never with a call it could not make.
    let offers_tools = probe["tools"]
        .as_array()
        .is_some_and(|tools| !tools.is_empty());
    let chunks = if !offers_tools {
        vec![
            serde_json::json!({"choices": [{"delta": {"content": "The user ran a command."}}]}),
            serde_json::json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
        ]
    } else if tail["role"] == "tool" {
        vec![
            serde_json::json!({"choices": [{"delta": {"content": "Done."}}]}),
            serde_json::json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
        ]
    } else if utterance.contains(DELEGATE) {
        let task = if utterance.contains(STALL) {
            format!("{STALL} make the marker")
        } else if utterance.contains(RECORD) {
            // A recorded conversation's subagent is recorded too.
            format!("{RECORD} make the marker")
        } else {
            "make the marker".to_string()
        };
        call(
            "agent",
            serde_json::json!({
                "description": "Make the marker",
                "prompt": task,
                "subagent_type": "general-purpose",
                "run_in_background": true,
            }),
        )
    } else if utterance.contains(NO_SCRATCHPAD) {
        call(
            "bash",
            serde_json::json!({"command":
            "test -z \"${ZEROTH_SCRATCHPAD+x}\" && test -z \"${ZEROTH_SCRATCHPAD_DIR+x}\" && printf NO_SCRATCHPAD_ENV"}),
        )
    } else if utterance.contains(OUTLIVE) {
        call(
            "bash",
            serde_json::json!({"command": "sleep 300", "wait": 0}),
        )
    } else if utterance.contains(SIGNAL_TOOL) {
        call(
            "bash",
            serde_json::json!({"command": "sleep 30; touch headless-after-signal"}),
        )
    } else if utterance.contains(RECORD) {
        call(
            "bash",
            serde_json::json!({"command": "sleep 0.2; echo recorded; exit 3"}),
        )
    } else {
        call(
            "bash",
            serde_json::json!({
                "command": format!("touch {MARKER} && echo made"),
                "description": "Make the marker",
            }),
        )
    };
    let mut sse: String = chunks
        .iter()
        .map(|frame| format!("data: {frame}\n\n"))
        .collect();
    // A recorded conversation's every reply ends on its usage frame — the
    // one that read the tool result told apart by its counts.
    if payload.contains(RECORD) {
        let spend = if tail["role"] == "tool" {
            serde_json::json!({"prompt_tokens": 2400, "completion_tokens": 12,
                "prompt_tokens_details": {"cached_tokens": 2000}})
        } else {
            serde_json::json!({"prompt_tokens": 1800, "completion_tokens": 40,
                "completion_tokens_details": {"reasoning_tokens": 16}})
        };
        let frame = serde_json::json!({"choices": [], "usage": spend});
        sse.push_str(&format!("data: {frame}\n\n"));
    }
    sse.push_str("data: [DONE]\n\n");
    sse
}

/// One request: its head and its sized body. `None` for a connection that
/// closed without one.
fn read_http_request(stream: &mut TcpStream) -> Option<(String, String)> {
    let mut taken = Vec::new();
    let mut buf = [0u8; 8192];
    let split = loop {
        let got = stream.read(&mut buf).ok()?;
        if got == 0 {
            return None;
        }
        taken.extend_from_slice(&buf[..got]);
        if let Some(at) = window_start(&taken, b"\r\n\r\n") {
            break at + 4;
        }
    };
    let head = String::from_utf8_lossy(taken.get(..split)?).to_string();
    let expected = split + announced_length(&head);
    while taken.len() < expected {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(got) => taken.extend_from_slice(&buf[..got]),
        }
    }
    let payload = String::from_utf8_lossy(taken.get(split..)?).to_string();
    Some((head, payload))
}

fn window_start(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn announced_length(head: &str) -> usize {
    head.to_ascii_lowercase()
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(0)
}

/// A headless run against the stand-in, stdin closed.
fn backend_run<S: AsRef<str>>(sandbox: &Sandbox, stub: &StubProvider, args: &[S]) -> Output {
    let mut command = sandbox.command(args);
    stub.configure(sandbox, &mut command);
    command
        .stdin(Stdio::null())
        .output()
        .expect("the binary runs")
}

/// Build a headless argument list. `format` is omitted when `None`; `flags`
/// follow it so each test names only what it varies.
fn invocation(format: Option<&str>, flags: &[&str], prompt: &str) -> Vec<String> {
    let mut argv = vec!["-p".to_owned()];
    if let Some(format) = format {
        argv.push("--output-format".to_owned());
        argv.push(format.to_owned());
    }
    argv.extend(flags.iter().map(|flag| flag.to_string()));
    argv.push(prompt.to_owned());
    argv
}

fn marker_exists(sandbox: &Sandbox) -> bool {
    Path::new(&sandbox.dir("work")).join(MARKER).exists()
}

#[test]
fn continuing_keeps_the_project_reminder_at_the_front() {
    let sandbox = Sandbox::new("reminder-prefix");
    let stub = StubProvider::start();
    let guidance = "Keep the prefix fixture inside its isolated directory.";
    std::fs::write(
        sandbox.dir("work").join("AGENTS.md"),
        format!("# Guide\n\n{guidance}\n"),
    )
    .expect("the project guide");
    let initial = backend_run(
        &sandbox,
        &stub,
        &invocation(None, &["--permission-mode", "master"], "first request"),
    );
    assert!(initial.status.success(), "{}", stderr_text(&initial));
    let earlier = stub.chat_requests();
    assert_eq!(earlier.len(), 2, "the fixture makes one shell call");
    let follow_up = backend_run(
        &sandbox,
        &stub,
        &invocation(
            None,
            &["--continue", "--permission-mode", "master"],
            "next request",
        ),
    );
    assert!(follow_up.status.success(), "{}", stderr_text(&follow_up));
    let transcripts = stub.chat_requests();
    assert_eq!(
        transcripts.len(),
        4,
        "the continued run also makes one shell call"
    );

    let earlier: serde_json::Value = serde_json::from_str(&earlier[1]).expect("initial request");
    let later: serde_json::Value =
        serde_json::from_str(&transcripts[2]).expect("continued request");
    let prefix = earlier["messages"].as_array().expect("original messages");
    let next = later["messages"].as_array().expect("continued messages");
    let original_user = prefix
        .iter()
        .find(|m| m["role"] == "user")
        .expect("first user message");
    let opening = original_user["content"].as_str().expect("text prompt");
    assert!(
        opening.contains(guidance) && opening.ends_with("first request"),
        "{opening}"
    );
    assert_eq!(
        later["tools"], earlier["tools"],
        "tool schemas stay unchanged"
    );
    assert!(
        next.starts_with(prefix),
        "the continued request rewrote its cached prefix: {next:?}"
    );
    assert_eq!(next.last().expect("new prompt")["content"], "next request");
    assert_eq!(transcripts[2].matches("<system-reminder>").count(), 1);
}

#[test]
fn approval_required_is_refused_and_reported_to_the_model() {
    let sandbox = Sandbox::new("manual");
    let stub = StubProvider::start();
    let finished = backend_run(
        &sandbox,
        &stub,
        &invocation(Some("json"), &["--permission-mode", "manual"], "make it"),
    );
    assert!(finished.status.success(), "{}", stderr_text(&finished));
    assert!(!marker_exists(&sandbox), "the refused command never ran");
    let result = &json_events(&finished)[0];
    assert_eq!(result["result"], "Done.");
    assert_eq!(result["num_turns"], 2);
    // Claude Code's entry: the tool as the model called it, and its input.
    let denial = &result["permission_denials"][0];
    assert_eq!(denial["tool_name"], "bash");
    assert_eq!(denial["tool_use_id"], "call_1");
    assert_eq!(
        denial["tool_input"]["command"],
        format!("touch {MARKER} && echo made")
    );
    // The model read why, in the tool result of its second request.
    let transcripts = stub.chat_requests();
    assert_eq!(transcripts.len(), 2, "{transcripts:?}");
    assert!(
        transcripts[1].contains("non-interactive"),
        "{}",
        transcripts[1]
    );
    // …and it is said on stderr, beside the flag that decides it.
    assert!(
        stderr_text(&finished).contains("needed approval"),
        "{}",
        stderr_text(&finished)
    );
    // AskUserQuestion is never offered to a run nobody can answer. Check the
    // tool definitions, not the raw body: the system prompt may *mention* the
    // tool's name while explaining the tool groups.
    let initial: serde_json::Value =
        serde_json::from_str(&transcripts[0]).expect("the request body");
    let offers_ask = initial["tools"].as_array().is_some_and(|tools| {
        tools.iter().any(|call_line| {
            call_line
                .get("function")
                .and_then(|function| function.get("name"))
                .and_then(serde_json::Value::as_str)
                == Some("askuserquestion")
        })
    });
    assert!(!offers_ask, "{}", transcripts[0]);
}

#[test]
fn master_mode_executes_the_call_successfully() {
    let sandbox = Sandbox::new("master");
    let stub = StubProvider::start();
    let finished = backend_run(
        &sandbox,
        &stub,
        &invocation(
            None,
            &["--verbose", "--permission-mode", "master"],
            "make it",
        ),
    );
    assert!(finished.status.success(), "{}", stderr_text(&finished));
    assert!(marker_exists(&sandbox), "the command ran");
    assert_eq!(stdout_text(&finished), "Done.\n");
    assert!(
        stderr_text(&finished).contains("● Bash(touch headless-marker && echo made)"),
        "{}",
        stderr_text(&finished)
    );
}

#[test]
fn max_turns_stops_before_the_unaffordable_reply() {
    let sandbox = Sandbox::new("maxturns");
    let stub = StubProvider::start();
    let finished = backend_run(
        &sandbox,
        &stub,
        &invocation(
            Some("json"),
            &["--permission-mode", "master", "--max-turns", "1"],
            "make it",
        ),
    );
    assert_eq!(
        finished.status.code(),
        Some(1),
        "{}",
        stderr_text(&finished)
    );
    let result = &json_events(&finished)[0];
    assert_eq!(result["subtype"], "error_max_turns");
    assert_eq!(result["is_error"], true);
    assert_eq!(result["num_turns"], 1);
    assert_eq!(result["result"], "");
    assert!(
        result["error"].as_str().unwrap().contains("--max-turns"),
        "{result}"
    );
    assert_eq!(
        stub.chat_requests().len(),
        1,
        "the second reply was never asked for"
    );
}

#[test]
fn the_system_prompt_declares_headless_execution() {
    let sandbox = Sandbox::new("prompt");
    let stub = StubProvider::start();
    let finished = backend_run(
        &sandbox,
        &stub,
        &invocation(None, &["--permission-mode", "master"], "make it"),
    );
    assert!(finished.status.success(), "{}", stderr_text(&finished));
    let transcripts = stub.chat_requests();
    assert!(transcripts[0].contains("## Headless"), "{}", transcripts[0]);
}

#[test]
fn a_never_finishing_background_agent_is_bounded() {
    let sandbox = Sandbox::new("stuckagent");
    let stub = StubProvider::start();
    let mut command = sandbox.command(&invocation(
        None,
        &["--permission-mode", "master"],
        &format!("{DELEGATE} {STALL}"),
    ));
    stub.configure(&sandbox, &mut command);
    let began = Instant::now();
    let finished = command
        .env("ZEROTH_HEADLESS_AGENT_WAIT_SECS", "1")
        .stdin(Stdio::null())
        .output()
        .expect("the binary runs");
    assert!(
        began.elapsed() < Duration::from_secs(20),
        "the run waited out the stalled agent: {:?}",
        began.elapsed()
    );
    // It ends on the lead's last reply, and says what it stopped.
    assert!(finished.status.success(), "{}", stderr_text(&finished));
    assert_eq!(stdout_text(&finished), "Done.\n");
    assert!(
        stderr_text(&finished)
            .contains("stopped 1 background agent still running: Make the marker"),
        "{}",
        stderr_text(&finished)
    );
    assert!(
        !marker_exists(&sandbox),
        "the stalled agent never ran its command"
    );
}

#[test]
fn a_background_agent_completion_produces_the_answer() {
    // "Launch the critic agent, write a report": the lead's turn ends with
    // the agent still working in the background; the run waits for it and
    // the turn its completion starts is the one that answers.
    let sandbox = Sandbox::new("agent");
    let stub = StubProvider::start();
    let finished = backend_run(
        &sandbox,
        &stub,
        &invocation(
            Some("stream-json"),
            &["--permission-mode", "master"],
            &format!("{DELEGATE} the marker"),
        ),
    );
    assert!(finished.status.success(), "{}", stderr_text(&finished));
    assert!(marker_exists(&sandbox), "the subagent ran its command");
    let json_events = json_events(&finished);
    let categories: Vec<&str> = json_events
        .iter()
        .filter_map(|e| e["item"]["type"].as_str())
        .collect();
    assert!(categories.contains(&"subagents"), "{categories:?}");
    assert!(categories.contains(&"agent_notice"), "{categories:?}");
    // The lead's turn, then the one the agent's completion started.
    let turns = json_events
        .iter()
        .filter(|e| e["type"] == "turn.completed")
        .count();
    assert_eq!(turns, 2, "{json_events:?}");
    let result = json_events.last().expect("a result");
    assert_eq!(result["subtype"], "success");
    assert_eq!(result["result"], "Done.");
    assert!(
        !stderr_text(&finished).contains("stopped"),
        "{}",
        stderr_text(&finished)
    );
}

#[test]
fn a_command_alive_at_exit_is_stopped_and_named() {
    let sandbox = Sandbox::new("shell");
    let stub = StubProvider::start();
    let began = Instant::now();
    let finished = backend_run(
        &sandbox,
        &stub,
        &invocation(
            None,
            &["--permission-mode", "master"],
            &format!("{OUTLIVE} please"),
        ),
    );
    assert!(finished.status.success(), "{}", stderr_text(&finished));
    assert!(
        began.elapsed() < Duration::from_secs(60),
        "the run never waits on a command that does not end"
    );
    assert!(
        stderr_text(&finished).contains("stopped 1 background command still running: sleep 300"),
        "{}",
        stderr_text(&finished)
    );
}

#[test]
fn a_signal_finalises_an_open_tool_call() {
    use std::io::{BufRead, BufReader};

    let sandbox = Sandbox::new("signal-tool");
    let upstream = StubProvider::start();
    let mut command = sandbox.command(&invocation(
        Some("stream-json"),
        &["--permission-mode", "master"],
        SIGNAL_TOOL,
    ));
    upstream.configure(&sandbox, &mut command);
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the binary runs");

    let stdout_text = child.stdout.take().expect("stdout is piped");
    let mut reader = BufReader::new(stdout_text);
    let mut captured = String::new();
    let mut started_id = None;
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line).expect("event line reads");
        if read == 0 {
            break;
        }
        if let Ok(event) = serde_json::from_str::<serde_json::Value>(&line)
            && event["type"] == "item.started"
        {
            started_id = event["item"]["id"].as_str().map(str::to_string);
            captured.push_str(&line);
            break;
        }
        captured.push_str(&line);
    }
    let id = started_id.expect("the tool call started before the signal");
    let sent = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .expect("kill runs");
    assert!(sent.success());
    let mut rest = String::new();
    reader
        .read_to_string(&mut rest)
        .expect("remaining events read");
    captured.push_str(&rest);
    let status = child.wait().expect("the run ends");
    let json_events: Vec<_> = captured
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("a JSON event"))
        .collect();
    let completed = json_events
        .iter()
        .find(|event| event["type"] == "item.completed" && event["item"]["id"] == id)
        .expect("the started tool gets a persisted completion");
    assert_eq!(completed["item"]["status"], "failed", "{completed}");
    assert!(
        completed["item"]["output"]
            .as_str()
            .is_some_and(|output| output.contains("Interrupted")),
        "{completed}"
    );
    assert_eq!(status.code(), Some(143));

    let recorded = read_rollout(&sandbox);
    let call_line = recorded
        .iter()
        .find(|line| line["type"] == "tool")
        .expect("the interrupted tool is present in the rollout");
    assert_eq!(call_line["payload"]["ok"], false, "{call_line}");
}

#[test]
fn a_signal_halts_the_run_but_still_reports() {
    let sandbox = Sandbox::new("signal");
    let child = sandbox
        .command(&invocation(Some("stream-json"), &[], "hello there"))
        .env("ZEROTH_DUMMY", "1")
        // The demo waits before its first word: long enough to be stopped.
        .env("ZEROTH_STARTUP_DELAY_MS", "30000")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the binary runs");
    // Stopped once the run has announced itself.
    std::thread::sleep(Duration::from_secs(1));
    let sent = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .expect("kill runs");
    assert!(sent.success());
    let finished = child.wait_with_output().expect("the run ends");
    assert_eq!(
        finished.status.code(),
        Some(143),
        "{}",
        stderr_text(&finished)
    );
    let json_events = json_events(&finished);
    let result = json_events.last().expect("a result, even interrupted");
    assert_eq!(result["type"], "result");
    assert_eq!(result["subtype"], "error_interrupted");
    assert_eq!(result["error"], "interrupted by SIGTERM");
    let recorded = read_rollout(&sandbox);
    assert!(
        recorded.iter().any(|line| line["type"] == "message"
            && line["payload"]["role"] == "user"
            && line["payload"]["text"] == "hello there"),
        "headless shutdown must retain the prompt, not put it in an invisible composer: {recorded:?}"
    );
}

// ===== what the rollout records (docs/state/rollout-records.md) =====

/// Every line of the one rollout file a world's runs wrote, parsed.
fn read_rollout(sandbox: &Sandbox) -> Vec<serde_json::Value> {
    let mut pending = vec![sandbox.dir("sessions")];
    let mut found = Vec::new();
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|ext| ext == "jsonl") {
                found.push(path);
            }
        }
    }
    let [file] = found.as_slice() else {
        panic!("expected exactly one rollout, found {found:?}");
    };
    std::fs::read_to_string(file)
        .expect("the rollout reads")
        .lines()
        .map(|line| serde_json::from_str(line).expect("a JSON line"))
        .collect()
}

#[test]
fn the_rollout_logs_requests_and_call_outcomes() {
    let sandbox = Sandbox::new("records");
    let stub = StubProvider::start();
    let finished = backend_run(
        &sandbox,
        &stub,
        &invocation(
            None,
            &["--permission-mode", "master"],
            &format!("{RECORD} run it"),
        ),
    );
    assert!(finished.status.success(), "{}", stderr_text(&finished));
    assert_eq!(stub.chat_requests().len(), 2);
    let lines = read_rollout(&sandbox);
    let categories: Vec<&str> = lines
        .iter()
        .filter_map(|line| line["type"].as_str())
        .filter(|kind| ["message", "tool", "usage", "summary"].contains(kind))
        .collect();
    // The request that asked for the call heads it, the one that read its
    // result follows it: a step's cost reads off file order.
    assert_eq!(
        categories,
        ["message", "usage", "tool", "usage", "message", "summary"],
        "{lines:#?}"
    );
    let spend: Vec<&serde_json::Value> = lines
        .iter()
        .filter(|line| line["type"] == "usage")
        .map(|line| &line["payload"])
        .collect();
    assert_eq!(
        (
            &spend[0]["input"],
            &spend[0]["output"],
            &spend[0]["reasoning"]
        ),
        (&1800.into(), &40.into(), &16.into())
    );
    assert_eq!(
        (&spend[1]["input"], &spend[1]["output"], &spend[1]["cached"]),
        (&2400.into(), &12.into(), &2000.into())
    );
    assert!(spend.iter().all(|line| line.get("agent").is_none()));
    // The call ran and failed: its exit code, its runtime and why, as data.
    let call_line = &lines
        .iter()
        .find(|line| line["type"] == "tool")
        .expect("the call")["payload"];
    assert_eq!(call_line["ok"], false);
    assert_eq!(call_line["exit_code"], 3);
    assert_eq!(call_line["error_kind"], "tool_error");
    assert!(
        call_line["duration_ms"]
            .as_u64()
            .is_some_and(|ms| ms >= 200),
        "{call_line}"
    );
    assert!(
        call_line["output"]
            .as_str()
            .is_some_and(|finished| finished.contains("Exit code: 3")),
        "the text the model read is unchanged: {call_line}"
    );
    // …and the turn's summary is still the sum of its requests.
    let totals = &lines
        .iter()
        .find(|line| line["type"] == "summary")
        .expect("the summary")["payload"];
    assert_eq!(totals["tokens"], 1800 + 40 + 2400 + 12);
    assert_eq!(totals["cached"], 2000);

    // A continued conversation keeps the file's lines where they were and
    // appends its own the same way.
    let finished = backend_run(
        &sandbox,
        &stub,
        &invocation(
            None,
            &["-c", "--permission-mode", "master"],
            &format!("{RECORD} again"),
        ),
    );
    assert!(finished.status.success(), "{}", stderr_text(&finished));
    let categories: Vec<String> = read_rollout(&sandbox)
        .iter()
        .filter_map(|line| line["type"].as_str().map(str::to_string))
        .filter(|kind| ["message", "tool", "usage", "summary"].contains(&kind.as_str()))
        .collect();
    let turn = ["message", "usage", "tool", "usage", "message", "summary"];
    assert_eq!(categories, [turn, turn].concat());
}

#[test]
fn a_subagents_requests_carry_its_id() {
    // A subagent's requests are paid for by the conversation that launched
    // it: their lines land in its rollout, tagged with the id its
    // `agent_group` entry carries (docs/state/rollout-records.md).
    let sandbox = Sandbox::new("agent-usage");
    let stub = StubProvider::start();
    let finished = backend_run(
        &sandbox,
        &stub,
        &invocation(
            None,
            &["--permission-mode", "master"],
            &format!("{DELEGATE} {RECORD} go"),
        ),
    );
    assert!(finished.status.success(), "{}", stderr_text(&finished));
    let lines = read_rollout(&sandbox);
    let mut group = Vec::new();
    for line in &lines {
        if line["type"] != "agent_group" {
            continue;
        }
        for agent in line["payload"]["agents"].as_array().expect("agents") {
            group.push(agent["id"].as_str().expect("an agent id"));
        }
    }
    let tagged: Vec<&str> = lines
        .iter()
        .filter(|line| line["type"] == "usage")
        .filter_map(|line| line["payload"]["agent"].as_str())
        .collect();
    // The subagent's call and its answer: two requests, both its own.
    assert_eq!(tagged.len(), 2, "{lines:#?}");
    assert!(
        tagged.iter().all(|id| group == [*id]),
        "{tagged:?} vs {group:?}"
    );
}

#[test]
fn a_compaction_request_is_marked_as_such() {
    // A conversation continued past its window compacts before the prompt
    // goes out; that summarization's usage line says so and sits right
    // ahead of the compaction it made (docs/state/rollout-records.md).
    let sandbox = Sandbox::new("compact-usage");
    let stub = StubProvider::start();
    let run = |args: &[String]| {
        let mut command = sandbox.command(args);
        stub.configure(&sandbox, &mut command);
        command
            .env("ZEROTH_CONTEXT_WINDOW", "2000")
            .stdin(Stdio::null())
            .output()
            .expect("the binary runs")
    };
    let initial = run(&invocation(
        None,
        &["--permission-mode", "master"],
        &format!("{RECORD} run it"),
    ));
    assert!(initial.status.success(), "{}", stderr_text(&initial));
    let follow_up = run(&invocation(
        None,
        &["-c", "--permission-mode", "master"],
        &format!("{RECORD} again"),
    ));
    assert!(follow_up.status.success(), "{}", stderr_text(&follow_up));
    let lines = read_rollout(&sandbox);
    let compaction = lines
        .iter()
        .position(|line| line["type"] == "compaction")
        .unwrap_or_else(|| panic!("the conversation compacted: {lines:#?}"));
    assert_eq!(lines[compaction - 1]["type"], "usage", "{lines:#?}");
    assert_eq!(lines[compaction - 1]["payload"]["compact"], true);
    // Every other request is the conversation's own, untagged.
    let tagged = lines
        .iter()
        .filter(|line| line["type"] == "usage" && line["payload"].get("compact").is_some())
        .count();
    assert_eq!(tagged, 1, "{lines:#?}");
}

#[test]
fn the_rollout_explains_why_a_call_was_skipped() {
    // A headless run refuses what needs an approval nobody can give: the
    // call's line says so, with no exit status and no time — it never ran
    // (docs/state/rollout-records.md).
    let sandbox = Sandbox::new("refusal-kind");
    let stub = StubProvider::start();
    let finished = backend_run(
        &sandbox,
        &stub,
        &invocation(None, &["--permission-mode", "manual"], "make it"),
    );
    assert!(finished.status.success(), "{}", stderr_text(&finished));
    let lines = read_rollout(&sandbox);
    let call = &lines
        .iter()
        .find(|line| line["type"] == "tool")
        .expect("the refused call is recorded")["payload"];
    assert_eq!(call["ok"], false);
    assert_eq!(call["error_kind"], "approval_required", "{call}");
    assert!(call.get("exit_code").is_none(), "{call}");
    assert!(call.get("duration_ms").is_none(), "{call}");
}
