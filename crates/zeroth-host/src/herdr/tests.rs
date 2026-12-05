//! herdr 的测试：环境判定、活动读取、文案、跟踪器、线上形状、发送与 worker。
//!
//! 有意放在一处而不是散进各模块：大半断言的是**跨层**契约（一条活动读成一份报告、一份
//! 报告写成一行 JSON、一行 JSON 写成一次 socket 往返），分开放只会到处重复同一套夹具。
//!
//! 按被断言的东西分成子模块；凡是“一批输入同一个结果”的，写成表驱动的一次断言。

use std::collections::HashMap;
use std::io;
use std::time::Duration;

use super::tracker::*;
use super::worker::*;
use super::*;
use zeroth_kernel::agents::AgentStatus;
use zeroth_kernel::ask::{AskOption, AskQuestion, AskRequest};
use zeroth_kernel::permission::{PermissionKind, PermissionRequest};
use zeroth_kernel::stream::{AgentSpec, StreamEvent};

// ===== 夹具 =====

/// 一张固定的环境表，当查询函数用。
fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
        .collect();
    move |key| map.get(key).cloned()
}

/// herdr 在窗格进程上设好的那三个变量。
const IN_PANE: [(&str, &str); 3] = [
    (HERDR_ENV, "1"),
    (PANE_ID_ENV, "w1:p3"),
    (SOCKET_PATH_ENV, "/run/user/1000/herdr/herdr.sock"),
];

/// 一份权限询问。
fn permission(kind: PermissionKind, target: &str) -> PermissionRequest {
    PermissionRequest {
        call_id: None,
        id: "p1".to_string(),
        kind,
        target: target.to_string(),
        body: String::new(),
        detail: None,
        agent: None,
        agent_id: None,
    }
}

/// 一个带 `questions` 的问题弹窗；每个问题两个选项，够描述形状。
fn ask(questions: &[&str]) -> AskRequest {
    let option = |label: &str| AskOption {
        label: label.to_string(),
        description: String::new(),
        preview: None,
    };
    AskRequest {
        id: "q1".to_string(),
        questions: questions
            .iter()
            .map(|question| AskQuestion {
                question: (*question).to_string(),
                header: "Pick".to_string(),
                options: vec![option("A"), option("B")],
                multi_select: false,
            })
            .collect(),
    }
}

/// 一个子代理的启动规格。
fn agent(id: &str, background: bool) -> AgentSpec {
    AgentSpec {
        id: id.to_string(),
        description: "Survey the tests".to_string(),
        agent_type: "explore".to_string(),
        prompt: "Look around.".to_string(),
        background,
        call_id: None,
        arguments: None,
    }
}

/// `app` 上开着的弹窗在问什么，按报告会带出去的样子。
fn waiting(app: &App) -> Option<String> {
    activity(app).waiting
}

/// 一串 `&str` 转成 argv。
fn words(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_string()).collect()
}

// ===== 三个词的线上写法 =====

mod wire_spelling {
    use super::*;

    #[test]
    fn the_states_are_herdrs_three_words() {
        for (state, wire) in [
            (State::Idle, "idle"),
            (State::Working, "working"),
            (State::Blocked, "blocked"),
        ] {
            assert_eq!(state.as_str(), wire, "{state:?}");
        }
    }

    #[test]
    fn the_source_passes_herdrs_strictest_source_rule() {
        // herdr 校验一个元数据 source：至多 80 个 ASCII 字母、数字、`:`、`.`、`_`、`-`，
        // 而 `herdr:` 前缀留给它自己的集成。
        assert!(SOURCE.len() <= 80);
        assert!(
            SOURCE
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b":._-".contains(&byte))
        );
        assert!(!SOURCE.starts_with("herdr:"));
    }
}

// ===== 从环境里找出窗格 =====

mod pane_discovery {
    use super::*;

    #[test]
    fn a_pane_is_found_from_its_three_variables() {
        assert_eq!(
            pane(env(&IN_PANE)),
            Some(Pane {
                id: "w1:p3".to_string(),
                socket: PathBuf::from("/run/user/1000/herdr/herdr.sock"),
            })
        );
    }

    #[test]
    fn outside_herdr_there_is_no_pane() {
        assert_eq!(pane(env(&[])), None);
        // 只剩窗格 id 或只剩 socket 都不是窗格：那个开关才是 herdr 亲手设下的。
        assert_eq!(pane(env(&IN_PANE[1..])), None);
        assert_eq!(pane(env(&[IN_PANE[0], IN_PANE[2]])), None, "没有窗格 id");
        assert_eq!(pane(env(&[IN_PANE[0], IN_PANE[1]])), None, "没有 socket");
    }

    #[test]
    fn the_flag_must_say_exactly_one() {
        // herdr 设的是 `1`，它的集成也只认 `1`：别的值无论读起来多像“开”，都不是它设的。
        for flag in [
            "0", "false", "off", "", "  ", "true", "yes", "on", "11", "2",
        ] {
            let mut vars = IN_PANE.to_vec();
            vars[0] = (HERDR_ENV, flag);
            assert_eq!(pane(env(&vars)), None, "HERDR_ENV={flag:?}");
        }
        let mut vars = IN_PANE.to_vec();
        vars[0] = (HERDR_ENV, " 1 ");
        assert!(pane(env(&vars)).is_some(), "两侧空白不算数");
    }

    #[test]
    fn a_blank_id_or_socket_is_no_pane() {
        let mut vars = IN_PANE.to_vec();
        vars[1] = (PANE_ID_ENV, "  ");
        assert_eq!(pane(env(&vars)), None, "空白的窗格 id");
        let mut vars = IN_PANE.to_vec();
        vars[2] = (SOCKET_PATH_ENV, "");
        assert_eq!(pane(env(&vars)), None, "空白的 socket 路径");
    }

    #[test]
    fn the_off_switch_hides_the_pane() {
        for off in ["0", "false", "no", "off", " OFF "] {
            let mut vars = IN_PANE.to_vec();
            vars.push((DISABLE_ENV, off));
            assert_eq!(pane(env(&vars)), None, "{DISABLE_ENV}={off:?}");
        }
        // 其余任何值都算开着——每个 `ZEROTH_*` 开关同一套写法。
        let mut vars = IN_PANE.to_vec();
        vars.push((DISABLE_ENV, "1"));
        assert!(pane(env(&vars)).is_some());
    }

    #[test]
    fn the_pane_id_is_trimmed_and_kept_verbatim_otherwise() {
        let mut vars = IN_PANE.to_vec();
        vars[1] = (PANE_ID_ENV, " w2:p10 ");
        assert_eq!(pane(env(&vars)).map(|pane| pane.id), Some("w2:p10".into()));
    }
}

// ===== 会话此刻在做什么 =====

mod activity_reading {
    use super::*;

    #[test]
    fn a_fresh_session_is_doing_nothing() {
        assert_eq!(activity(&App::new()), Activity::default());
    }

    #[test]
    fn every_kind_of_turn_counts_as_a_turn() {
        let mut reply = App::new();
        reply.begin_stream();
        assert!(activity(&reply).turn, "一次回复");
        let mut shell = App::new();
        shell.begin_shell("cargo test");
        assert!(activity(&shell).turn, "一条 `!` 命令");
        let mut compact = App::new();
        compact.begin_compact(false);
        assert!(activity(&compact).turn, "一次压缩");
    }

    #[test]
    fn a_turn_that_ended_is_no_longer_a_turn() {
        let mut done = App::new();
        done.begin_stream();
        done.end_turn(3);
        assert!(!activity(&done).turn);
        let mut failed = App::new();
        failed.begin_stream();
        failed.fail_stream("boom");
        assert!(!activity(&failed).turn);
    }

    #[test]
    fn a_permission_prompt_is_what_the_session_waits_on() {
        let mut app = App::new();
        app.begin_stream();
        app.open_permission(permission(PermissionKind::Bash, "cargo test --all"));
        assert_eq!(
            waiting(&app).as_deref(),
            Some("Bash command: cargo test --all")
        );
    }

    #[test]
    fn a_file_prompt_names_the_file_as_the_screen_shows_it() {
        // 提示自己的目标行：cwd 之下写相对路径，家目录之下写 `~` 相对路径——就是路径展示
        // 规则（`docs/tools/tools.md`）。
        let paths = PathDisplay::new("/home/u/repo", Some(PathBuf::from("/home/u")));
        let mut app = App::new();
        app.set_path_display(paths.clone());
        app.open_permission(permission(PermissionKind::Write, "/home/u/repo/src/new.rs"));
        assert_eq!(waiting(&app).as_deref(), Some("Create file: src/new.rs"));
        let mut app = App::new();
        app.set_path_display(paths);
        app.open_permission(permission(PermissionKind::Edit, "/home/u/notes.md"));
        assert_eq!(waiting(&app).as_deref(), Some("Edit file: ~/notes.md"));
        // 没有注入规则时，就是模型发来的那条路径。
        let mut app = App::new();
        app.open_permission(permission(PermissionKind::Edit, "/repo/src/main.rs"));
        assert_eq!(
            waiting(&app).as_deref(),
            Some("Edit file: /repo/src/main.rs")
        );
    }

    #[test]
    fn a_session_prompt_names_the_program_it_types_into() {
        let mut app = App::new();
        let mut request = permission(PermissionKind::Session, "s1");
        request.detail = Some("python3".to_string());
        app.open_permission(request);
        assert_eq!(waiting(&app).as_deref(), Some("Session input: python3"));
        // 不知道命令时，会话 id 就是能说的全部。
        let mut app = App::new();
        app.open_permission(permission(PermissionKind::Session, "s1"));
        assert_eq!(waiting(&app).as_deref(), Some("Session input: s1"));
    }

    #[test]
    fn a_question_is_what_the_session_waits_on() {
        let mut app = App::new();
        app.begin_stream();
        app.open_ask(ask(&["Which database should the cache use?"]));
        assert_eq!(
            waiting(&app).as_deref(),
            Some("Question: Which database should the cache use?")
        );
        let mut app = App::new();
        app.open_ask(ask(&["First?", "Second?", "Third?"]));
        assert_eq!(waiting(&app).as_deref(), Some("Question: First? (+2 more)"));
    }

    #[test]
    fn the_startup_review_is_what_the_session_waits_on() {
        // 它问的事在得到回答之前一件都不会执行（`docs/state/config-review.md`），所以窗格是
        // 阻塞的——而且要说清它在问“信任谁”。
        use zeroth_app::app::{ReviewItem, ReviewKey, ReviewKind, ReviewPage, ReviewSection};
        use zeroth_model::input::{KeyCode, KeyEvent, KeyModifiers};
        use zeroth_model::trust::HookIdentity;
        let hook = |event: &str, matcher: &str| {
            let identity = HookIdentity {
                event: event.to_string(),
                matcher: matcher.to_string(),
                command: "./x.sh".to_string(),
                timeout_secs: zeroth_model::hooks::CommandHook::DEFAULT_TIMEOUT_SECS,
            };
            ReviewItem {
                title: identity.label(),
                detail: vec!["./x.sh".to_string()],
                change: None,
                checked: true,
                key: ReviewKey::Hook {
                    source: "/h/hooks.json".to_string(),
                    identity,
                },
            }
        };
        let section = |items| ReviewSection {
            scope: None,
            path: "~/x".to_string(),
            items,
        };
        let mut app = App::new();
        app.open_config_review(vec![ReviewPage::new(
            ReviewKind::Hooks,
            vec![section(vec![hook("Stop", ""), hook("PreToolUse", "bash")])],
        )]);
        assert_eq!(
            waiting(&app).as_deref(),
            Some("Trust hooks: Stop, PreToolUse · bash")
        );
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        app.on_key(enter);
        assert_eq!(waiting(&app), None);
    }

    #[test]
    fn a_waiting_message_is_one_short_line() {
        let message = |command: &str| {
            let mut app = App::new();
            app.open_permission(permission(PermissionKind::Bash, command));
            waiting(&app).expect("一句话")
        };
        assert_eq!(
            message("for f in *.rs; do\n  rustfmt \"$f\"\ndone"),
            "Bash command: for f in *.rs; do rustfmt \"$f\" done"
        );
        // 控制字符当分隔符用，绝不外发：命令行里的终端转义不能跑到 herdr 的屏幕上。
        assert_eq!(
            message("printf '\u{1b}[31mred'\u{7}"),
            "Bash command: printf ' [31mred'"
        );
        let prefix = "Bash command: ".chars().count();
        let exact = "x".repeat(MESSAGE_MAX_CHARS - prefix);
        assert_eq!(message(&exact).chars().count(), MESSAGE_MAX_CHARS, "不截");
        let cut = message(&"x".repeat(500));
        assert_eq!(cut.chars().count(), MESSAGE_MAX_CHARS);
        assert!(cut.ends_with('…'), "{cut}");
        // 按字符数截，绝不按字节：截断处不会把一个字符切成两半。
        let wide = message(&"é".repeat(500));
        assert_eq!(wide.chars().count(), MESSAGE_MAX_CHARS);
        assert_eq!(MESSAGE_MAX_CHARS, 80, "侧栏一行，不是一段");
    }

    #[test]
    fn a_subagent_at_work_is_work_in_flight() {
        // 主回合结束了，但它起的代理还在干活——它们的结果会自己引出一个后续回合。
        let mut app = App::new();
        app.start_agent_group(true, &[agent("a1", true), agent("a2", true)]);
        assert!(activity(&app).agents);
        app.apply_agent_event("a1", &StreamEvent::StreamDone);
        assert!(activity(&app).agents, "a2 还在跑");
        app.apply_agent_event("a2", &StreamEvent::Error("boom".to_string()));
        assert!(!activity(&app).agents);
    }

    #[test]
    fn an_agent_is_busy_until_it_settles_with_nothing_queued() {
        let mut run = AgentRun::new("a1", "Survey", "general-purpose", "Look around", true);
        assert!(agent_busy(&run), "已通告，马上要跑");
        run.status = AgentStatus::Running;
        assert!(agent_busy(&run));
        for settled in [
            AgentStatus::Done,
            AgentStatus::Failed,
            AgentStatus::Interrupted,
        ] {
            run.status = settled;
            assert!(!agent_busy(&run), "{settled:?}");
        }
        run.status = AgentStatus::Done;
        run.queue_followup("and now the docs");
        assert!(agent_busy(&run), "一个后续回合会让它再跑起来");
        run.followups.clear();
        run.queue_chat("one more thing");
        assert!(agent_busy(&run), "它循环会取走的一条消息也一样");
    }

    #[test]
    fn a_settled_agent_with_a_follow_up_keeps_the_session_working() {
        // 边界在停下之后的那个 tick 才把 Tab 后续交过去：中间报空闲，herdr 会读成“做完了”。
        let mut app = App::new();
        app.start_agent_group(true, &[agent("a1", true)]);
        app.open_agent_view("a1");
        app.queue_agent_followup("and now the docs");
        app.apply_agent_event("a1", &StreamEvent::StreamDone);
        assert!(activity(&app).agents);
        assert_eq!(
            app.take_agent_followup("a1").as_deref(),
            Some("and now the docs")
        );
        assert!(!activity(&app).agents);
    }

    #[test]
    fn a_subagents_prompt_is_waited_on_with_no_turn_running() {
        let mut app = App::new();
        app.start_agent_group(true, &[agent("a1", true)]);
        let mut request = permission(PermissionKind::Bash, "ls -la");
        request.agent = Some("explore".to_string());
        request.agent_id = Some("a1".to_string());
        app.open_permission(request);
        assert_eq!(waiting(&app).as_deref(), Some("Bash command: ls -la"));
    }

    #[test]
    fn the_activity_names_the_conversation() {
        let mut app = App::new();
        let before = activity(&app).conversation;
        app.begin_stream();
        app.fail_stream("boom");
        assert_eq!(activity(&app).conversation, before, "一次失败只是往后追加");
        app.load_session(Vec::new());
        assert_ne!(activity(&app).conversation, before, "/resume 是整份替换");
    }
}
// ===== 恢复命令 =====

mod resume_command {
    use super::*;

    #[test]
    fn it_reopens_the_recorded_session() {
        assert_eq!(
            resume_argv("zeroth", Some("18a9f2c33d41e5b6-1a2b")),
            Some(words(&["zeroth", "--resume", "18a9f2c33d41e5b6-1a2b"]))
        );
        // 改过名的安装照样用它的名字。
        assert_eq!(
            resume_argv("az", Some("abc")),
            Some(words(&["az", "--resume", "abc"]))
        );
    }

    #[test]
    fn a_fresh_session_comes_back_as_a_fresh_launch() {
        // 第一条消息之前——以及 `/clear` 之后——没有可恢复的东西；把上一条命令留在 herdr
        // 手里，等于把用户刚清掉的对话又带回来。
        assert_eq!(resume_argv("zeroth", None), Some(words(&["zeroth"])));
    }

    #[test]
    fn it_starts_with_a_plain_command_name() {
        // herdr 对第一个词自己的规矩：字母、数字、`_`、`.`、`-`，不以 `-` 开头——路径、空白
        // 或别的字符都会被拒，而那条拒绝会把它搭车的那份状态报告一起带走。
        for bin in [
            "target/debug/zeroth",
            "/usr/local/bin/zeroth",
            "",
            "zeroth zero",
            "-zeroth",
            "zeroth+test",
            "zéroth",
        ] {
            assert_eq!(resume_argv(bin, Some("abc")), None, "{bin:?}");
            assert_eq!(resume_argv(bin, None), None, "{bin:?}");
        }
        assert!(resume_argv("zeroth.2", Some("abc")).is_some());
    }

    #[test]
    fn a_session_id_herdr_would_refuse_is_left_out() {
        for id in ["", "it's", "a\nb", "a\tb", "a\u{7f}b"] {
            assert_eq!(
                resume_argv("zeroth", Some(id)),
                Some(words(&["zeroth"])),
                "{id:?}"
            );
        }
        let long = "a".repeat(RESUME_MAX_BYTES);
        assert_eq!(
            resume_argv("zeroth", Some(&long)),
            Some(words(&["zeroth"])),
            "超过 8 KiB"
        );
    }
}

// ===== 要告诉 herdr 什么（Tracker） =====

mod tracker_reports {
    use super::*;

    /// 一个以 `zeroth` 为恢复命令开头的跟踪器。
    fn tracker() -> Tracker {
        Tracker::new(Some("zeroth".to_string()))
    }

    /// 什么都没在跑。
    fn idle() -> Activity {
        Activity::default()
    }

    /// 一个回合在跑。
    fn turn() -> Activity {
        Activity {
            turn: true,
            ..Activity::default()
        }
    }

    /// 开着一个弹窗。
    fn modal(message: &str) -> Activity {
        Activity {
            waiting: Some(message.to_string()),
            ..Activity::default()
        }
    }

    /// 子代理还在干活。
    fn agents() -> Activity {
        Activity {
            agents: true,
            ..Activity::default()
        }
    }

    /// 一份只有状态与消息的报告。
    fn status(state: State, message: Option<&str>) -> Status {
        Status {
            state,
            message: message.map(str::to_string),
        }
    }

    /// `update` 报了什么，按状态与它的消息。
    fn told(report: Option<Report>) -> (State, Option<String>) {
        let report = report.expect("有一份报告");
        (report.status.state, report.status.message)
    }

    #[test]
    fn the_first_update_claims_the_pane() {
        assert_eq!(
            tracker().update(&idle(), None),
            Some(Report {
                status: status(State::Idle, None),
                resume: Some(words(&["zeroth"])),
            })
        );
    }

    #[test]
    fn nothing_is_reported_while_nothing_changes() {
        let mut tracker = tracker();
        assert!(tracker.update(&idle(), None).is_some());
        assert_eq!(tracker.update(&idle(), None), None);
        assert_eq!(tracker.update(&idle(), None), None);
    }

    #[test]
    fn a_turn_is_working_and_its_end_is_idle() {
        let mut tracker = tracker();
        tracker.update(&idle(), None);
        assert_eq!(told(tracker.update(&turn(), None)), (State::Working, None));
        assert_eq!(tracker.update(&turn(), None), None, "还在跑");
        assert_eq!(told(tracker.update(&idle(), None)), (State::Idle, None));
    }

    #[test]
    fn a_modal_is_blocked_and_says_what_it_asks() {
        let mut tracker = tracker();
        assert_eq!(
            told(tracker.update(&modal("Bash command: cargo publish"), None)),
            (
                State::Blocked,
                Some("Bash command: cargo publish".to_string())
            )
        );
        // 一批里的下一个提示是**新闻**，哪怕状态没变。
        assert_eq!(
            told(tracker.update(&modal("Edit file: main.rs"), None)),
            (State::Blocked, Some("Edit file: main.rs".to_string()))
        );
        // 答完了：回到回合，没有消息。
        assert_eq!(told(tracker.update(&turn(), None)), (State::Working, None));
    }

    #[test]
    fn a_running_subagent_keeps_the_pane_working() {
        let mut tracker = tracker();
        tracker.update(&turn(), None);
        assert_eq!(
            tracker.update(&agents(), None),
            None,
            "主回合结束了但子代理还在干活：状态没变"
        );
        assert_eq!(told(tracker.update(&idle(), None)), (State::Idle, None));
    }

    #[test]
    fn a_failed_turn_holds_blocked_until_the_next_one_starts() {
        // 报空闲等于告诉 herdr 活儿干完了——它会给一个“完成”提示——而那个回合其实是在限流
        // 上半途死掉的。
        let mut tracker = tracker();
        tracker.update(&turn(), None);
        tracker.fail("HTTP 429: rate limited\n  try again later", 0);
        assert_eq!(
            told(tracker.update(&idle(), None)),
            (
                State::Blocked,
                Some("Turn failed: HTTP 429: rate limited try again later".to_string())
            )
        );
        assert_eq!(tracker.update(&idle(), None), None, "挡住，重发一次也没用");
        assert_eq!(told(tracker.update(&turn(), None)), (State::Working, None));
        assert_eq!(
            told(tracker.update(&idle(), None)),
            (State::Idle, None),
            "这次失败跟着已经过去的那个回合一起走了"
        );
    }

    #[test]
    fn a_failure_goes_with_the_conversation_it_ended() {
        // `/clear`、`/resume` 与一次回退都替换或倒回对话（一个新的历史代数）：那个失败的
        // 回合已经不在了，挡住它的理由也是。
        let mut tracker = tracker();
        tracker.fail("boom", 3);
        let same = Activity {
            conversation: 3,
            ..idle()
        };
        assert_eq!(told(tracker.update(&same, None)).0, State::Blocked);
        let replaced = Activity {
            conversation: 4,
            ..idle()
        };
        assert_eq!(told(tracker.update(&replaced, None)).0, State::Idle);
        assert_eq!(
            tracker.update(&same, None),
            None,
            "是真的没了，不是代数不同时先藏起来"
        );
    }

    #[test]
    fn the_states_rank_modal_turn_failure_agents_idle() {
        let mut tracker = tracker();
        tracker.fail("boom", 0);
        let everything = Activity {
            turn: true,
            agents: true,
            waiting: Some("Question: which?".to_string()),
            conversation: 0,
        };
        assert_eq!(
            told(tracker.update(&everything, None)),
            (State::Blocked, Some("Question: which?".to_string())),
            "弹窗压过一切"
        );
        // 开在失败回合之上的弹窗，报的是那个弹窗……
        tracker.fail("boom", 0);
        assert_eq!(
            told(tracker.update(&modal("Edit file: a.rs"), None)),
            (State::Blocked, Some("Edit file: a.rs".to_string()))
        );
        // ……答完之后，失败压过还在干活的子代理。
        assert_eq!(
            told(tracker.update(&agents(), None)),
            (State::Blocked, Some("Turn failed: boom".to_string()))
        );
    }

    #[test]
    fn the_resume_command_follows_the_conversation() {
        let resume = |report: Option<Report>| report.expect("有一份报告").resume;
        let mut tracker = tracker();
        assert_eq!(
            resume(tracker.update(&idle(), None)),
            Some(words(&["zeroth"]))
        );
        assert_eq!(
            resume(tracker.update(&idle(), Some("18a9f2c3-1a2b"))),
            Some(words(&["zeroth", "--resume", "18a9f2c3-1a2b"])),
            "第一条消息给了对话一个文件：这是新闻"
        );
        assert_eq!(tracker.update(&idle(), Some("18a9f2c3-1a2b")), None);
        assert_eq!(
            resume(tracker.update(&idle(), None)),
            Some(words(&["zeroth"])),
            "/clear：下一次恢复是一次全新启动"
        );
        assert_eq!(
            resume(tracker.update(&idle(), Some("0c1d"))),
            Some(words(&["zeroth", "--resume", "0c1d"])),
            "/resume 换了对话"
        );
    }

    #[test]
    fn without_a_runnable_name_no_resume_command_is_offered() {
        // 从 checkout 里跑起来的二进制：herdr 重启会打一条窗格 shell 找不到的命令，而 herdr
        // 对带恢复命令的窗格不再回放历史。
        let mut tracker = Tracker::new(None);
        assert_eq!(
            tracker.update(&turn(), Some("18a9f2c3-1a2b")),
            Some(Report {
                status: status(State::Working, None),
                resume: None,
            })
        );
    }
}

// ===== 序号 =====

mod sequence {
    use super::*;

    #[test]
    fn it_follows_the_clock() {
        assert_eq!(next_seq(0, 1_780_000_000_000_000), 1_780_000_000_000_000);
        assert_eq!(
            next_seq(1_780_000_000_000_000, 1_780_000_000_000_500),
            1_780_000_000_000_500
        );
    }

    #[test]
    fn it_never_repeats_or_goes_back() {
        // 同一微秒里的两份报告，以及被拨回去的时钟：herdr 会丢掉 seq 不高于上一次的请求，所以
        // 每一份都必须仍然更新。
        assert_eq!(
            next_seq(1_780_000_000_000_000, 1_780_000_000_000_000),
            1_780_000_000_000_001
        );
        assert_eq!(
            next_seq(1_780_000_000_000_000, 1_600_000_000_000_000),
            1_780_000_000_000_001
        );
        assert_eq!(next_seq(u64::MAX, 5), u64::MAX, "满了就停在满");
    }
}

// ===== 重发节奏 =====

mod pacing {
    use super::*;

    #[test]
    fn a_delivered_report_is_kept_alive_at_the_slow_cadence() {
        assert_eq!(Timing::DEFAULT.resend_after(0), KEEPALIVE);
    }

    #[test]
    fn a_failed_report_is_retried_soon_then_less_often() {
        let timing = Timing::DEFAULT;
        for (failures, wait) in [(1u32, 1u64), (2, 2), (3, 4), (5, 16)] {
            assert_eq!(
                timing.resend_after(failures),
                Duration::from_secs(wait),
                "{failures} 次失败"
            );
        }
        // 没有 herdr 时最多每半分钟一次连接失败，仅此而已。
        assert_eq!(timing.resend_after(6), KEEPALIVE);
        assert_eq!(timing.resend_after(u32::MAX), KEEPALIVE);
    }

    #[test]
    fn the_backoff_scales_with_the_first_retry_and_stops_at_the_keepalive() {
        let timing = Timing {
            request_timeout: REQUEST_TIMEOUT,
            first_retry: Duration::from_millis(50),
            keepalive: Duration::from_secs(1),
        };
        assert_eq!(timing.resend_after(0), Duration::from_secs(1));
        assert_eq!(timing.resend_after(1), Duration::from_millis(50));
        assert_eq!(timing.resend_after(2), Duration::from_millis(100));
        assert_eq!(timing.resend_after(5), Duration::from_millis(800));
        assert_eq!(timing.resend_after(6), Duration::from_secs(1));
        assert_eq!(timing.resend_after(u32::MAX), Duration::from_secs(1));
    }
}

// ===== 线上那一行 =====

mod wire_requests {
    use super::*;

    /// 测试用的窗格。
    fn test_pane() -> Pane {
        Pane {
            id: "w1:p3".to_string(),
            socket: PathBuf::from("/run/herdr.sock"),
        }
    }

    /// 一条请求解析回来——一行、一个 JSON 对象。
    fn parsed(request: &str) -> serde_json::Value {
        assert!(!request.contains('\n'), "一条请求一行：{request:?}");
        serde_json::from_str(request).expect("一个 JSON 请求")
    }

    /// 一份只有状态的报告。
    fn report(state: State) -> Report {
        Report {
            status: Status {
                state,
                message: None,
            },
            resume: None,
        }
    }

    #[test]
    fn a_state_report_names_the_pane_the_agent_and_the_state() {
        let request = parsed(&report_request(
            &test_pane(),
            &report(State::Working),
            1_780_000_000_000_000,
        ));
        assert_eq!(request["method"], "pane.report_agent");
        let params = &request["params"];
        assert_eq!(params["pane_id"], "w1:p3");
        assert_eq!(params["source"], SOURCE);
        assert_eq!(params["agent"], AGENT);
        assert_eq!(params["state"], "working");
        assert_eq!(params["seq"], 1_780_000_000_000_000_u64);
        // 它不知道的键一个都不出现：缺席的键，绝不是 null。
        for key in ["message", "agent_session_id", "resume_argv"] {
            assert!(params.get(key).is_none(), "{key} 出现在 {params}");
        }
    }

    #[test]
    fn a_blocked_report_carries_its_message() {
        let report = Report {
            status: Status {
                state: State::Blocked,
                message: Some("Bash command: say \"hi\"".to_string()),
            },
            resume: None,
        };
        let request = parsed(&report_request(&test_pane(), &report, 7));
        assert_eq!(request["params"]["state"], "blocked");
        assert_eq!(request["params"]["message"], "Bash command: say \"hi\"");
    }

    #[test]
    fn a_report_carries_its_resume_command_and_no_session_id() {
        // herdr 只从它自己的集成那里留 `agent_session_id`；把这个会话带回来的是恢复命令。
        let report = Report {
            status: Status {
                state: State::Idle,
                message: None,
            },
            resume: Some(words(&["zeroth", "--resume", "18a9f2c3-1a2b"])),
        };
        let request = parsed(&report_request(&test_pane(), &report, 9));
        let params = &request["params"];
        assert_eq!(
            params["resume_argv"],
            serde_json::json!(["zeroth", "--resume", "18a9f2c3-1a2b"])
        );
        assert!(params.get("agent_session_id").is_none(), "{params}");
    }

    #[test]
    fn the_release_names_the_pane_the_agent_and_its_seq() {
        let request = parsed(&release_request(&test_pane(), 42));
        assert_eq!(request["method"], "pane.release_agent");
        let params = &request["params"];
        assert_eq!(params["pane_id"], "w1:p3");
        assert_eq!(params["source"], SOURCE);
        assert_eq!(params["agent"], AGENT);
        assert_eq!(params["seq"], 42);
    }

    #[test]
    fn a_requests_id_is_its_sequence() {
        // herdr 在回复里回显这个 id，而且要求它是字符串；序号本来就不重复，于是它顺手让 id
        // 也唯一。
        assert_eq!(
            parsed(&report_request(&test_pane(), &report(State::Idle), 41))["id"],
            "zeroth:41"
        );
        assert_eq!(
            parsed(&release_request(&test_pane(), 42))["id"],
            "zeroth:42"
        );
    }
}

// ===== 回复 =====

mod reply_reading {
    use super::*;

    #[test]
    fn an_ok_reply_is_success() {
        assert_eq!(
            reply_outcome(br#"{"id":"zeroth:1","result":{"type":"ok"}}"#),
            Ok(())
        );
    }

    #[test]
    fn an_error_reply_is_its_code_and_message() {
        assert_eq!(
            reply_outcome(
                br#"{"id":"zeroth:1","error":{"code":"pane_not_found","message":"pane w9:p9 not found"}}"#
            ),
            Err("pane_not_found: pane w9:p9 not found".to_string())
        );
    }

    #[test]
    fn no_reply_or_an_unreadable_one_is_a_failure() {
        // herdr 读不懂的请求，它一声不吭就挂断。
        assert!(reply_outcome(b"").is_err());
        assert!(reply_outcome(b"not json").is_err());
        assert!(
            reply_outcome(br#"{"id":"x"}"#).is_err(),
            "既没有 result 也没有 error"
        );
    }
}

// ===== worker 的单格队列 =====

mod outbox_rules {
    use super::*;

    /// 一份只有状态的报告。
    fn report(state: State) -> Report {
        Report {
            status: Status {
                state,
                message: None,
            },
            resume: None,
        }
    }

    #[test]
    fn an_empty_outbox_has_no_work() {
        assert_eq!(Outbox::default().take(), None);
    }

    #[test]
    fn a_report_is_taken_once() {
        let mut outbox = Outbox::default();
        outbox.post(report(State::Working));
        assert_eq!(outbox.take(), Some(Job::Report(report(State::Working))));
        assert_eq!(outbox.take(), None);
    }

    #[test]
    fn only_the_newest_unsent_report_is_kept() {
        // herdr 要的是当前状态，不是它的历史：worker 还没取走的那份被顶掉，绝不排在后面。
        let mut outbox = Outbox::default();
        outbox.post(report(State::Working));
        outbox.post(report(State::Blocked));
        outbox.post(report(State::Idle));
        assert_eq!(outbox.take(), Some(Job::Report(report(State::Idle))));
        assert_eq!(outbox.take(), None);
    }

    #[test]
    fn the_release_replaces_an_unsent_report_and_ends_the_work() {
        let mut outbox = Outbox::default();
        outbox.post(report(State::Working));
        outbox.release();
        assert_eq!(outbox.take(), Some(Job::Release));
        assert_eq!(outbox.take(), None);
    }

    #[test]
    fn nothing_is_reported_after_the_release() {
        // 释放之后还排报告，等于替一个正在退出的进程把窗格又认领回去。
        let mut outbox = Outbox::default();
        outbox.release();
        outbox.post(report(State::Idle));
        assert_eq!(outbox.take(), Some(Job::Release));
        outbox.post(report(State::Idle));
        outbox.release();
        assert_eq!(outbox.take(), None, "释放只有一次");
    }
}
// ===== socket 与发送 =====

mod sending {
    use super::*;

    /// 一条请求写去哪个 socket：只有 socket，而且只有本用户拥有的那个。
    #[test]
    fn only_a_socket_this_user_owns_is_written_to() {
        assert!(socket_acceptable(true, 1000, 1000));
        for (is_socket, owner, me, why) in [
            (false, 1000, 1000, "不是 socket"),
            (true, 0, 1000, "别人的"),
            (true, 1000, 0, "连 root 都拿不走"),
        ] {
            assert!(!socket_acceptable(is_socket, owner, me), "{why}");
        }
    }

    /// 一条真实请求的形状，用来确认 stub 收到的就是发出去的那一行。
    fn request() -> String {
        release_request(
            &Pane {
                id: "w1:p3".to_string(),
                socket: PathBuf::from("/run/herdr.sock"),
            },
            1,
        )
    }

    /// 一个只接一次连接的 herdr 替身：把客户端写的那一行回给测试，同时按 `reply` 作答——
    /// 为 `None` 时一声不吭地把连接挂着。里面每一处等待都有上限，于是客户端不连就会**失败**
    /// 而不是挂住整套测试。
    fn stub(
        reply: Option<&'static str>,
    ) -> (
        tempfile::TempDir,
        PathBuf,
        std::thread::JoinHandle<Option<Vec<u8>>>,
    ) {
        use std::io::{BufRead, Write};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("herdr.sock");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        listener.set_nonblocking(true).unwrap();
        let server = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            let stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(_) if std::time::Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => return None,
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = std::io::BufReader::new(stream);
            let mut line = Vec::new();
            reader.read_until(b'\n', &mut line).ok()?;
            let mut stream = reader.into_inner();
            match reply {
                Some(reply) => stream.write_all(reply.as_bytes()).ok()?,
                None => std::thread::sleep(Duration::from_secs(2)),
            }
            Some(line)
        });
        (dir, path, server)
    }

    /// 一份健康的 `ok` 回复。
    const OK: &str = "{\"id\":\"zeroth:1\",\"result\":{\"type\":\"ok\"}}\n";

    #[test]
    fn a_send_writes_one_line_and_reads_the_reply() {
        let (_dir, path, server) = stub(Some(OK));
        let request = request();
        assert!(send(&path, &request, Duration::from_secs(2)).is_ok());
        assert_eq!(
            server.join().unwrap(),
            Some(format!("{request}\n").into_bytes())
        );
    }

    #[test]
    fn a_refusal_is_reported() {
        let (_dir, path, _server) = stub(Some(
            "{\"id\":\"x\",\"error\":{\"code\":\"pane_not_found\",\"message\":\"pane w1:p3 not found\"}}\n",
        ));
        let error = send(&path, "{}", Duration::from_secs(2)).unwrap_err();
        assert!(error.to_string().contains("pane_not_found"), "{error}");
    }

    #[test]
    fn a_silent_herdr_costs_the_timeout_and_nothing_more() {
        // 卡住的服务器必须只花掉 worker 的那次超时，绝不是挂住。
        let (_dir, path, _server) = stub(None);
        let began = std::time::Instant::now();
        assert!(send(&path, "{}", Duration::from_millis(100)).is_err());
        assert!(
            began.elapsed() < Duration::from_secs(1),
            "{:?}",
            began.elapsed()
        );
    }

    #[test]
    fn a_missing_socket_fails_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let began = std::time::Instant::now();
        assert!(send(&dir.path().join("gone.sock"), "{}", Duration::from_secs(2)).is_err());
        assert!(began.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn a_symlink_to_a_socket_is_never_followed() {
        // 查的是哪个、连的就是哪个：路径自己的那一条。一个链接，不管指向哪儿，都不是本用户
        // 拥有的 socket。
        let (dir, path, _server) = stub(Some(OK));
        let link = dir.path().join("link.sock");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        let error = send(&link, "{}", Duration::from_secs(2)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");
    }

    #[test]
    fn a_plain_file_is_never_written_to() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("herdr.sock");
        std::fs::write(&file, "").unwrap();
        assert!(send(&file, "{}", Duration::from_secs(2)).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"");
    }
}

// ===== worker，对着一个真的 socket =====

mod worker_against_a_socket {
    use super::*;

    /// 替身怎么回一条请求。
    enum Answer {
        /// `ok`——一台健康的 herdr。
        Ok,
        /// 一个 `error` 回复——herdr 拒绝了这条请求。
        Refuse,
        /// 什么都不回，把连接挂着——一台卡住的 herdr。
        Hold,
    }

    /// 一个“每条连接服务一条请求”的 herdr 替身，就像 herdr 自己那样：请求那一行解析之后
    /// 交给测试，再按 `answer(index)` 的判决作答。`answer` 可以阻塞（等测试那边的一个信号），
    /// 于是可以在 worker 正卡在一次发送里的时候，让它后面排上更多活。
    fn server(
        mut answer: impl FnMut(usize) -> Answer + Send + 'static,
    ) -> (
        tempfile::TempDir,
        PathBuf,
        std::sync::mpsc::Receiver<serde_json::Value>,
    ) {
        use std::io::{BufRead, Write};
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("herdr.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let (requests, received) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut held = Vec::new();
            for (index, stream) in listener.incoming().enumerate() {
                let Ok(stream) = stream else { return };
                let mut reader = std::io::BufReader::new(stream);
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() || line.is_empty() {
                    continue;
                }
                let request: serde_json::Value = serde_json::from_str(&line).unwrap();
                let id = request["id"].clone();
                if requests.send(request).is_err() {
                    return;
                }
                let mut stream = reader.into_inner();
                let reply = match answer(index) {
                    Answer::Ok => serde_json::json!({"id": id, "result": {"type": "ok"}}),
                    Answer::Refuse => serde_json::json!({
                        "id": id,
                        "error": {"code": "pane_not_found", "message": "pane w1:p3 not found"},
                    }),
                    Answer::Hold => {
                        held.push(stream);
                        continue;
                    }
                };
                let _ = writeln!(stream, "{reply}");
            }
        });
        (dir, socket, received)
    }

    /// 某个 socket 上的一个窗格。
    fn pane_at(socket: PathBuf) -> Pane {
        Pane {
            id: "w1:p3".to_string(),
            socket,
        }
    }

    /// 一份测试看得清的节奏：一次请求可以挂几秒，失败的 50 ms 内重试，其余一分钟内不重发。
    fn quick() -> Timing {
        Timing {
            request_timeout: Duration::from_secs(5),
            first_retry: Duration::from_millis(50),
            keepalive: Duration::from_secs(60),
        }
    }

    /// 一份只有状态的报告。
    fn report(state: State) -> Report {
        Report {
            status: Status {
                state,
                message: None,
            },
            resume: None,
        }
    }

    fn reporter_on(socket: PathBuf, timing: Timing) -> Reporter {
        Reporter::spawn_with(pane_at(socket), timing).expect("一个 worker")
    }

    fn next(requests: &std::sync::mpsc::Receiver<serde_json::Value>) -> serde_json::Value {
        requests
            .recv_timeout(Duration::from_secs(5))
            .expect("一条请求")
    }

    fn nothing_more(requests: &std::sync::mpsc::Receiver<serde_json::Value>, within: Duration) {
        if let Ok(request) = requests.recv_timeout(within) {
            panic!("不该再有请求了，却收到 {request}");
        }
    }

    fn state_of(request: &serde_json::Value) -> &str {
        request["params"]["state"].as_str().unwrap_or("")
    }

    fn seq_of(request: &serde_json::Value) -> u64 {
        request["params"]["seq"].as_u64().expect("一个序号")
    }

    #[test]
    fn each_report_goes_out_and_the_release_comes_last() {
        let (_dir, socket, requests) = server(|_| Answer::Ok);
        let mut reporter = reporter_on(socket, quick());
        // 每一条都在下一条排上之前落地，所以一条都没被折叠掉。
        reporter.post(report(State::Working));
        let first = next(&requests);
        reporter.post(report(State::Idle));
        let second = next(&requests);
        reporter.release(Duration::from_secs(5));
        let last = next(&requests);
        let seen: Vec<(serde_json::Value, String)> = [&first, &second, &last]
            .iter()
            .map(|request| (request["method"].clone(), state_of(request).to_string()))
            .collect();
        assert_eq!(
            seen,
            [
                (
                    serde_json::json!("pane.report_agent"),
                    "working".to_string()
                ),
                (serde_json::json!("pane.report_agent"), "idle".to_string()),
                (serde_json::json!("pane.release_agent"), String::new()),
            ]
        );
        let seqs = [seq_of(&first), seq_of(&second), seq_of(&last)];
        assert!(seqs.windows(2).all(|w| w[0] < w[1]), "一路往上：{seqs:?}");
        nothing_more(&requests, Duration::from_millis(200));
    }

    #[test]
    fn reports_queued_behind_a_slow_send_collapse_to_the_newest() {
        // herdr 自己给的建议：只发最新状态，把一条在途时排上来的更早的那些丢掉。
        let (go, gate) = std::sync::mpsc::channel::<()>();
        let (_dir, socket, requests) = server(move |_| {
            let _ = gate.recv();
            Answer::Ok
        });
        let mut reporter = reporter_on(socket, quick());
        reporter.post(report(State::Working));
        assert_eq!(state_of(&next(&requests)), "working");
        // worker 此刻在等 herdr 的回复；后面排上三条。
        reporter.post(report(State::Blocked));
        reporter.post(report(State::Working));
        reporter.post(report(State::Idle));
        go.send(()).unwrap();
        assert_eq!(state_of(&next(&requests)), "idle", "只发最新的那条");
        go.send(()).unwrap();
        go.send(()).unwrap();
        reporter.release(Duration::from_secs(5));
        assert_eq!(next(&requests)["method"], "pane.release_agent");
    }

    #[test]
    fn the_release_supersedes_a_report_still_waiting_to_go_out() {
        // 回合中途退出：释放本来就会清掉窗格的状态，被它超过的那份报告不值得再跑一个来回。
        let (go, gate) = std::sync::mpsc::channel::<()>();
        let (_dir, socket, requests) = server(move |_| {
            let _ = gate.recv();
            Answer::Ok
        });
        let mut reporter = reporter_on(socket, quick());
        reporter.post(report(State::Working));
        assert_eq!(state_of(&next(&requests)), "working");
        reporter.post(report(State::Idle));
        let answers = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            let _ = go.send(());
            let _ = go.send(());
        });
        reporter.release(Duration::from_secs(5));
        answers.join().unwrap();
        assert_eq!(next(&requests)["method"], "pane.release_agent");
        nothing_more(&requests, Duration::from_millis(200));
    }

    #[test]
    fn dropping_the_reporter_releases_the_pane() {
        // 一个因错误中途退出的循环走不到关机时的那次释放；drop 照样把窗格交回去。
        let (_dir, socket, requests) = server(|_| Answer::Ok);
        let reporter = reporter_on(socket, quick());
        reporter.post(report(State::Working));
        assert_eq!(state_of(&next(&requests)), "working");
        drop(reporter);
        assert_eq!(next(&requests)["method"], "pane.release_agent");
    }

    #[test]
    fn a_release_waits_no_longer_than_it_is_told_to() {
        // herdr 不出声了：退出不能挂在它身上。
        let (_dir, socket, requests) = server(|_| Answer::Hold);
        let mut reporter = reporter_on(socket, quick());
        reporter.post(report(State::Working));
        assert_eq!(state_of(&next(&requests)), "working");
        let began = std::time::Instant::now();
        reporter.release(Duration::from_millis(200));
        assert!(
            began.elapsed() < Duration::from_secs(2),
            "{:?}",
            began.elapsed()
        );
    }

    #[test]
    fn an_unreachable_herdr_never_blocks_the_caller() {
        let dir = tempfile::tempdir().unwrap();
        let mut reporter = reporter_on(dir.path().join("gone.sock"), quick());
        let began = std::time::Instant::now();
        for _ in 0..100 {
            reporter.post(report(State::Working));
            reporter.post(report(State::Idle));
        }
        assert!(began.elapsed() < Duration::from_millis(250), "posting 会等");
        let began = std::time::Instant::now();
        reporter.release(Duration::from_secs(5));
        assert!(
            began.elapsed() < Duration::from_secs(1),
            "被拒的连接立刻失败：{:?}",
            began.elapsed()
        );
    }

    #[test]
    fn a_refused_report_is_sent_again_soon() {
        // herdr 没收下的那份报告，让窗格停在它之前的状态上：worker 在第一次重试的间隔内再试
        // 一次，带一个新序号（它见过的不认），送达之后就歇到保活。
        let (_dir, socket, requests) = server(|index| {
            if index == 0 {
                Answer::Refuse
            } else {
                Answer::Ok
            }
        });
        let mut reporter = reporter_on(socket, quick());
        reporter.post(report(State::Blocked));
        let refused = next(&requests);
        let again = next(&requests);
        assert_eq!(state_of(&again), "blocked");
        assert!(seq_of(&again) > seq_of(&refused));
        nothing_more(&requests, Duration::from_millis(300));
        reporter.release(Duration::from_secs(5));
    }

    #[test]
    fn a_delivered_report_is_sent_again_on_the_keepalive() {
        // herdr 对自报状态不设过期，但一次就地升级会把它丢掉：保活在一个周期之内把它补回去。
        let (_dir, socket, requests) = server(|_| Answer::Ok);
        let timing = Timing {
            keepalive: Duration::from_millis(100),
            ..quick()
        };
        let mut reporter = reporter_on(socket, timing);
        reporter.post(report(State::Idle));
        let first = next(&requests);
        let again = next(&requests);
        assert_eq!(state_of(&again), "idle");
        assert!(seq_of(&again) > seq_of(&first));
        reporter.release(Duration::from_secs(5));
    }

    #[test]
    fn nothing_is_sent_before_the_first_report() {
        let (_dir, socket, requests) = server(|_| Answer::Ok);
        let timing = Timing {
            keepalive: Duration::from_millis(50),
            ..quick()
        };
        let mut reporter = reporter_on(socket, timing);
        nothing_more(&requests, Duration::from_millis(300));
        reporter.release(Duration::from_secs(5));
        assert_eq!(next(&requests)["method"], "pane.release_agent");
    }
}
