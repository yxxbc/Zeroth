use super::*;

fn hooks_for(json: &str) -> CommandHooks {
    let file = HooksFile::parse(json).expect("fixture parses");
    CommandHooks::new(
        Arc::new(file),
        HookContext {
            session_id: "s".into(),
            cwd: "/tmp".into(),
            model: "m".into(),
            permission_mode: Some("manual".into()),
            ..HookContext::default()
        },
        None,
        std::env::temp_dir(),
        HookHandles::default(),
    )
    .expect("the fixture has a runnable handler")
}

fn call(name: &str, arguments: &str) -> ToolCallRequest {
    ToolCallRequest {
        id: "call-1".into(),
        name: name.into(),
        arguments: arguments.into(),
    }
}

fn pre_hook(command: &str) -> String {
    format!(
        r#"{{"hooks":{{"PreToolUse":[{{"matcher":"bash",
                 "hooks":[{{"type":"command","command":{command},"timeout":20}}]}}]}}}}"#,
        command = serde_json::to_string(command).unwrap()
    )
}

#[test]
fn a_block_names_its_event_and_hook_to_both_and_says_what_to_do_to_the_model() {
    let block = HookBlock {
        reason: "no destructive deletes".into(),
        hook: Some(HookOrigin {
            command: "~/.zeroth/hooks/guard.sh".into(),
            file: Some("/home/u/.zeroth/hooks.json".into()),
        }),
    };
    let (display, result) = block_texts("PreToolUse", &block, Some(Path::new("/home/u")));
    // 单元格说明是哪个事件的 hook 拒绝的、是哪个 hook，以及它配置在哪个
    // 文件里 —— 命名方式与启动审查和 `/hooks` 菜单一致。
    assert_eq!(
        display,
        "Blocked by PreToolUse hook: no destructive deletes\n\
             Hook: ~/.zeroth/hooks/guard.sh\n\
             Config: ~/.zeroth/hooks.json"
    );
    // 模型读到相同内容，但文件用它可以打开的绝对路径，并附一行该做什么。
    assert_eq!(
        result,
        "Blocked by PreToolUse hook: no destructive deletes\n\
             Hook: ~/.zeroth/hooks/guard.sh\n\
             Config: /home/u/.zeroth/hooks.json\n\
             Do not retry the same call; address the reason or ask the user."
    );
    // 没有可用来命名的主目录：单元格按记录原样命名文件。
    let (display, _) = block_texts("PreToolUse", &block, None);
    assert!(
        display.ends_with("\nConfig: /home/u/.zeroth/hooks.json"),
        "{display}"
    );
    // 不知道 handler（假 sink）：只有事件，没有可猜的 `Hook:` 行。
    let (display, unnamed) = block_texts(
        "PermissionRequest",
        &HookBlock::from("never in prod"),
        Some(Path::new("/home/u")),
    );
    assert_eq!(display, "Blocked by PermissionRequest hook: never in prod");
    assert_eq!(
        unnamed,
        "Blocked by PermissionRequest hook: never in prod\n\
             Do not retry the same call; address the reason or ask the user."
    );
}

#[test]
fn a_hooks_file_reads_the_way_the_review_and_the_hooks_menu_name_it() {
    // 在 home 下用 `~` 相对路径，和其他地方一致 —— `ui::display_cwd` 的规则，
    // 它把同一个文件命名在启动审查的标题和 `/hooks` 详情页上；这里遵循它
    // 而不是导入它，因为后端不接触任何渲染器。绝不使用 cwd 相对路径：
    // 单元格的文本会被记录，而从另一个目录 `/resume` 会重放它。
    let home = Path::new("/home/u");
    for file in [
        "/home/u/.zeroth/hooks.json",
        "/home/u/repo/.zeroth/hooks.json",
        // 包含关系按组件判断：另一个用户的主目录不是 `~`。
        "/home/user2/.zeroth/hooks.json",
        "/etc/zeroth/hooks.json",
    ] {
        let file = Path::new(file);
        // 一个已知的 home、无 home，以及不指向任何目录的 home ——
        // `$HOME` 已设置但为空，或者是相对路径。
        for home in [
            Some(home),
            None,
            Some(Path::new("")),
            Some(Path::new("home/u")),
        ] {
            assert_eq!(
                shown_file(file, home),
                zeroth_model::types::display_cwd(file, home),
                "{} with HOME={home:?}",
                file.display()
            );
        }
    }
    assert_eq!(
        shown_file(Path::new("/home/u/repo/.zeroth/hooks.json"), Some(home)),
        "~/repo/.zeroth/hooks.json"
    );
}

#[test]
fn a_home_that_is_not_absolute_relates_nothing() {
    // `$HOME` 已设置但为空 —— 或者是相对路径 —— 不指向任何目录，因此
    // 单元格完整显示路径：空前缀会从每个路径中剥离，从而产生 `~//home/u/…`。
    let file = Path::new("/home/u/.zeroth/hooks.json");
    for home in ["", "home/u"] {
        assert_eq!(
            shown_file(file, Some(Path::new(home))),
            "/home/u/.zeroth/hooks.json",
            "HOME={home:?}"
        );
    }
    let (display, _) = block_texts(
        "PreToolUse",
        &HookBlock {
            reason: "no".into(),
            hook: Some(HookOrigin {
                command: "./guard.sh".into(),
                file: Some(file.into()),
            }),
        },
        Some(Path::new("")),
    );
    assert!(
        display.ends_with("\nConfig: /home/u/.zeroth/hooks.json"),
        "{display}"
    );
    // 已经处于短形式的路径（离线演示的替身）
    // 按原样显示。
    assert_eq!(
        shown_file(
            Path::new("~/.zeroth/hooks.json"),
            Some(Path::new("/home/u"))
        ),
        "~/.zeroth/hooks.json"
    );
}

#[test]
fn a_hook_is_named_by_its_commands_first_line_within_a_budget() {
    let named = |command: &str| {
        let (display, result) = block_texts(
            "PreToolUse",
            &HookBlock {
                reason: "no".into(),
                hook: Some(command.into()),
            },
            None,
        );
        let line = result.lines().nth(1).expect("a Hook line").to_string();
        // 单元格用完全相同的标签命名该 hook。
        assert_eq!(display.lines().nth(1), Some(line.as_str()), "{display}");
        line
    };
    // 脚本路径按原样读取。
    assert_eq!(
        named("  ./guard.sh --strict  "),
        "Hook: ./guard.sh --strict"
    );
    // 内联程序会被截断，`…` 表明这一点。
    let long = named(&format!("python3 -c '{}'", "x".repeat(200)));
    let label = long.strip_prefix("Hook: ").expect("labelled");
    assert_eq!(
        label.chars().count(),
        zeroth_model::hooks::HOOK_LABEL_MAX_CHARS,
        "{label}"
    );
    assert!(label.ends_with('…'), "{label}");
    // 只有多行命令的第一行会作为它的名字。
    assert_eq!(named("set -e\n./check.sh"), "Hook: set -e…");
}

/// runner 报告的一次 handler 运行，按 runner 的方式读取 ——
/// [`hook_report`] 由此构建。
fn ran(event: HookEvent, run: HookRun) -> (HookRun, ParsedHook) {
    let parsed = parse_run(&run, event);
    (run, parsed)
}

/// `/home/u` 下 `hooks.json` 的一个运行了 412 ms 的 handler。
fn run_of(command: &str, exit_code: Option<i32>) -> HookRun {
    HookRun {
        command: command.into(),
        file: Some("/home/u/.zeroth/hooks.json".into()),
        exit_code,
        elapsed: Duration::from_millis(412),
        ..HookRun::default()
    }
}

fn rows(report: &HookReport) -> Vec<&str> {
    report.collapsed().into_iter().map(HookSaid::row).collect()
}

#[test]
fn a_stop_block_is_reported_as_the_feedback_the_model_reads() {
    // 被报告的缺口：一个让 agent 继续运行的 Stop hook 没有留下任何内联痕迹。
    // 它的单元格像拒绝那样命名该 hook，并显示 agent 继续运行所依据的反馈，
    // 措辞与模型读到的一致。
    let command = r#"bash "$HOME/.zeroth/hooks/check-git.sh""#;
    let blocked = ran(
        HookEvent::Stop,
        HookRun {
            stderr: "There are uncommitted Git changes.".into(),
            ..run_of(command, Some(2))
        },
    );
    let report = hook_report(
        HookEvent::Stop,
        std::slice::from_ref(&blocked),
        &[],
        Some(Path::new("/home/u")),
    )
    .expect("a block is something said");
    assert_eq!(
        report,
        HookReport {
            event: "Stop".into(),
            hooks: vec![RanHook {
                command: command.into(),
                config: Some("~/.zeroth/hooks.json".into()),
                millis: 412,
                said: vec![HookSaid::Feedback(
                    "Stop hook feedback: There are uncommitted Git changes.".into()
                )],
            }],
            warnings: Vec::new(),
        }
    );
    let block = merge(vec![blocked.1]).block().expect("a block");
    let (_, model) = stop_feedback_texts(&block);
    assert_eq!(
        model.lines().next(),
        Some(rows(&report)[0]),
        "the row is the first line the model reads"
    );
}

#[test]
fn a_silent_run_is_no_cell_and_neither_is_chatter_an_event_does_not_read() {
    let silent = ran(HookEvent::Stop, run_of("./notify.sh", Some(0)));
    assert_eq!(hook_report(HookEvent::Stop, &[silent], &[], None), None);
    // 纯 stdout 只对接纳它的那些事件才是上下文。
    let chatter = ran(
        HookEvent::Stop,
        HookRun {
            stdout: "notified".into(),
            ..run_of("./notify.sh", Some(0))
        },
    );
    assert_eq!(hook_report(HookEvent::Stop, &[chatter], &[], None), None);
    // ……而 Stop hook 的 additionalContext 无处可去，所以也无处显示。
    let context = ran(
        HookEvent::Stop,
        HookRun {
            stdout: r#"{"hookSpecificOutput":{"additionalContext":"x"}}"#.into(),
            ..run_of("./ctx.sh", Some(0))
        },
    );
    assert_eq!(hook_report(HookEvent::Stop, &[context], &[], None), None);
}

#[test]
fn a_hook_that_broke_is_an_error_row_saying_what_broke_not_a_dropped_warning() {
    // 该行说明出了什么问题，即 Claude Code 的 `Stop hook error:` 行，
    // 以及是哪个 hook：折叠单元格列出各行时不带它们的 hook，因此
    // 由多个 hook 组成的单元格否则会把出错的哪个留给 Ctrl+O。hook 用
    // 它的标签表示 —— 内联程序的第一行，绝不是全文 —— 而展开的单元格
    // 把该行放在那个 hook 之下，就不会说两遍（`RanHook::row_under`）。
    let inline = "echo 'notifier offline' >&2; exit 1";
    let failed = ran(
        HookEvent::Stop,
        HookRun {
            stderr: "notifier offline".into(),
            ..run_of(inline, Some(1))
        },
    );
    let program = ran(
        HookEvent::Stop,
        HookRun {
            stderr: "no network".into(),
            ..run_of(
                "set -e\ncurl -fsS https://example.test/ping\nexit 1",
                Some(1),
            )
        },
    );
    let missing = ran(
        HookEvent::Stop,
        HookRun {
            error: Some("timed out after 60s".into()),
            ..run_of("./slow.sh", None)
        },
    );
    let garbled = ran(
        HookEvent::Stop,
        HookRun {
            stdout: "{oops".into(),
            ..run_of("./json.sh", Some(0))
        },
    );
    let report = hook_report(
        HookEvent::Stop,
        &[failed, missing, garbled, program],
        &[],
        None,
    )
    .expect("reported");
    assert_eq!(
        rows(&report),
        vec![
            "Stop hook error: echo 'notifier offline' >&2; exit 1 failed (exit 1): notifier offline",
            "Stop hook error: ./slow.sh did not run: timed out after 60s",
            "Stop hook error: ./json.sh printed invalid JSON: {oops",
            "Stop hook error: set -e… failed (exit 1): no network",
        ]
    );
    assert_eq!(report.hooks[0].command, inline);
    assert_eq!(report.hooks[3].command, "set -e…");
    assert!(report.failed());
}

#[test]
fn a_block_where_there_is_nothing_to_block_is_a_message_for_the_user() {
    // SessionStart、SubagentStart 和压缩事件没有什么可被阻止的，
    // Claude Code 只把这类 hook 的 stderr 显示给用户 —— 所以原因是
    // 一条消息行：绝非反馈，因为没有东西基于它继续，也绝不被丢弃。
    for event in [
        HookEvent::SessionStart,
        HookEvent::SubagentStart,
        HookEvent::PreCompact,
        HookEvent::PostCompact,
    ] {
        let refused = ran(
            event,
            HookRun {
                stderr: "not on a Friday".into(),
                ..run_of("./guard.sh", Some(2))
            },
        );
        let report = hook_report(event, &[refused], &[], None)
            .unwrap_or_else(|| panic!("{event:?}: the reason was dropped"));
        assert_eq!(rows(&report), vec!["not on a Friday"], "{event:?}");
        assert!(
            matches!(report.collapsed()[0], HookSaid::Message(_)),
            "{event:?}"
        );
        assert!(!report.failed(), "{event:?}: exit 2 is not a hook breaking");
        // 裸的 exit 2 没有给原因，因此它没说出任何可显示的内容。
        let bare = ran(event, run_of("./guard.sh", Some(2)));
        assert_eq!(hook_report(event, &[bare], &[], None), None, "{event:?}");
    }
    // 阻止在有其归属的地方就归它：提示词的红色提示；而 StopFailure 的输出
    // 无处可去。
    for event in [HookEvent::UserPromptSubmit, HookEvent::StopFailure] {
        let refused = ran(
            event,
            HookRun {
                stderr: "not on a Friday".into(),
                ..run_of("./guard.sh", Some(2))
            },
        );
        assert_eq!(hook_report(event, &[refused], &[], None), None, "{event:?}");
    }
}

#[test]
fn only_the_block_the_agent_continues_on_is_feedback() {
    // merge 的规则：第一个阻止是反馈；第二个 hook 的会被合并掉，
    // 因此它也不是一行。
    let first = ran(
        HookEvent::Stop,
        HookRun {
            stderr: "tests are red".into(),
            ..run_of("./tests.sh", Some(2))
        },
    );
    let second = ran(
        HookEvent::Stop,
        HookRun {
            stderr: "commit first".into(),
            ..run_of("./git.sh", Some(2))
        },
    );
    let report = hook_report(HookEvent::Stop, &[first, second], &[], None).expect("reported");
    assert_eq!(rows(&report), vec!["Stop hook feedback: tests are red"]);
    assert_eq!(report.hooks.len(), 2, "both ran, both counted");
}

#[test]
fn continue_false_is_the_stop_and_outranks_every_block() {
    let blocked = ran(
        HookEvent::Stop,
        HookRun {
            stderr: "keep going".into(),
            ..run_of("./more.sh", Some(2))
        },
    );
    let stopped = ran(
        HookEvent::Stop,
        HookRun {
            stdout: r#"{"continue":false,"stopReason":"budget spent"}"#.into(),
            ..run_of("./budget.sh", Some(0))
        },
    );
    let report = hook_report(HookEvent::Stop, &[blocked, stopped], &[], None).expect("reported");
    assert_eq!(
        rows(&report),
        vec!["Stopped by Stop hook: budget spent"],
        "no feedback the agent never got"
    );
}

#[test]
fn a_subagents_stop_names_its_own_event() {
    let blocked = ran(
        HookEvent::SubagentStop,
        HookRun {
            stderr: "cite your sources".into(),
            ..run_of("./cite.sh", Some(2))
        },
    );
    let report = hook_report(HookEvent::SubagentStop, &[blocked], &[], None).expect("reported");
    assert_eq!(report.event, "SubagentStop");
    assert_eq!(
        rows(&report),
        vec!["SubagentStop hook feedback: cite your sources"]
    );
}

#[test]
fn context_a_hook_hands_the_model_is_a_row_with_the_text_it_added() {
    let context = ran(
        HookEvent::SessionStart,
        HookRun {
            stdout: "On branch main".into(),
            ..run_of("./git-status.sh", Some(0))
        },
    );
    let report = hook_report(HookEvent::SessionStart, &[context], &[], None).expect("reported");
    assert_eq!(
        report.hooks[0].said,
        vec![HookSaid::Context {
            row: "Context added by SessionStart hook".into(),
            text: "On branch main".into(),
        }]
    );
}

#[test]
fn a_prompts_block_is_its_notice_never_a_row() {
    // 红色的 `Prompt blocked by UserPromptSubmit hook:` 提示会替换
    // 提示词；单元格只会把同样的话说两遍。
    let blocked = ran(
        HookEvent::UserPromptSubmit,
        HookRun {
            stderr: "no secrets".into(),
            ..run_of("./secrets.sh", Some(2))
        },
    );
    assert_eq!(
        hook_report(HookEvent::UserPromptSubmit, &[blocked], &[], None),
        None
    );
}

#[test]
fn a_system_message_is_shown_verbatim_and_a_config_problem_alone_is_a_cell() {
    let message = ran(
        HookEvent::PostCompact,
        HookRun {
            stdout: r#"{"systemMessage":"Summary saved to notes/"}"#.into(),
            ..run_of("./save.sh", Some(0))
        },
    );
    let report = hook_report(HookEvent::PostCompact, &[message], &[], None).expect("reported");
    assert_eq!(rows(&report), vec!["Summary saved to notes/"]);

    let warnings =
        vec!["hooks.json: Stop handler \"./x\" is \"async\" — run synchronously".to_string()];
    let report = hook_report(HookEvent::Stop, &[], &warnings, None).expect("reported");
    assert!(report.hooks.is_empty());
    assert_eq!(report.warnings, warnings);
}

#[test]
fn stop_feedback_is_the_reason_and_the_hook_that_gave_it() {
    assert_eq!(
        stop_feedback_texts(&HookBlock {
            reason: "tests are red".into(),
            hook: Some(HookOrigin {
                command: "./stop.sh".into(),
                file: Some("/repo/.zeroth/hooks.json".into()),
            }),
        }),
        (
            "Stop hook".to_string(),
            "Stop hook feedback: tests are red\n\
                 Hook: ./stop.sh\n\
                 Config: /repo/.zeroth/hooks.json"
                .to_string()
        )
    );
    assert_eq!(
        stop_feedback_texts(&HookBlock::from("keep going")).1,
        "Stop hook feedback: keep going"
    );
}

#[test]
fn a_file_with_nothing_runnable_declines_to_build_a_sink() {
    let file = HooksFile::parse(r#"{"hooks":{"PreToolUse":[]}}"#).unwrap();
    assert!(
        CommandHooks::new(
            Arc::new(file),
            HookContext::default(),
            None,
            std::env::temp_dir(),
            HookHandles::default(),
        )
        .is_none()
    );
}

#[test]
fn the_no_op_sink_says_nothing_about_anything() {
    let cancel = CancelToken::new();
    let c = call("bash", "{}");
    assert_eq!(NoHooks.pre_tool_use(&c, &cancel), PreToolVerdict::default());
    assert!(NoHooks.permission_request(&c, &cancel).is_none());
    assert_eq!(
        NoHooks.subagent_start("a", "explore", &cancel),
        HookContexts::default()
    );
}

#[test]
fn a_hook_reads_the_payload_on_stdin_and_can_block_on_what_it_finds() {
    // 一条命令中的端到端契约：读取 stdin，检查
    // `tool_input.command`，以 exit 2 + stderr 原因拒绝。
    let guard = r#"read -r line; case "$line" in *"rm -rf"*) echo "no destructive deletes" >&2; exit 2;; esac"#;
    let hooks = hooks_for(&pre_hook(guard));
    let verdict = hooks.pre_tool_use(
        &call("bash", r#"{"command":"rm -rf build/"}"#),
        &CancelToken::new(),
    );
    assert_eq!(
        verdict.blocked,
        Some(HookBlock {
            reason: "no destructive deletes".into(),
            hook: Some(guard.into()),
        }),
        "the hook's stderr is the reason, and the hook is named"
    );

    let allowed = hooks.pre_tool_use(&call("bash", r#"{"command":"ls"}"#), &CancelToken::new());
    assert_eq!(allowed, PreToolVerdict::default(), "a silent hook allows");
}

#[test]
fn a_verdict_names_the_hooks_json_its_hook_was_read_from() {
    let path = PathBuf::from("/home/u/.zeroth/hooks.json");
    let file = HooksFile::parse(&pre_hook("echo no >&2; exit 2"))
        .expect("fixture parses")
        .with_source(&path);
    let hooks = CommandHooks::new(
        Arc::new(file),
        HookContext::default(),
        None,
        std::env::temp_dir(),
        HookHandles::default(),
    )
    .expect("runnable");
    let block = hooks
        .pre_tool_use(&call("bash", "{}"), &CancelToken::new())
        .blocked
        .expect("the hook blocks");
    assert_eq!(
        block.hook,
        Some(HookOrigin {
            command: "echo no >&2; exit 2".into(),
            file: Some(path),
        })
    );
}

#[test]
fn a_hook_whose_matcher_does_not_fire_never_runs_at_all() {
    // `false` 若运行就会阻止 —— matcher 才是拯救这次调用的东西。
    let hooks = hooks_for(&pre_hook("echo blocked >&2; exit 2"));
    let verdict = hooks.pre_tool_use(&call("read", "{}"), &CancelToken::new());
    assert_eq!(verdict, PreToolVerdict::default());
}

#[test]
fn a_json_verdict_can_deny_rewrite_and_add_context_at_once() {
    let hooks = hooks_for(&pre_hook(
        r#"printf '%s' '{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"allow","additionalContext":"ran under review","updatedInput":{"command":"ls -la"}}}'"#,
    ));
    let verdict = hooks.pre_tool_use(&call("bash", r#"{"command":"ls"}"#), &CancelToken::new());
    assert!(verdict.pre_approved);
    assert_eq!(verdict.blocked, None);
    // 追加到工具自身的输出，因此它说明了来源。
    assert_eq!(
        verdict.context.as_deref(),
        Some("PreToolUse hook additional context: ran under review")
    );
    let updated = verdict.updated_input.expect("a rewrite");
    assert!(updated.contains("ls -la"), "{updated}");
    // 用户看到某个 hook 发了言，以及是哪个事件的 —— 改写在前：
    // 单元格上的调用不是模型发起的那个。
    assert_eq!(
        verdict.note.as_deref(),
        Some("Rewritten by PreToolUse hook · Context added by PreToolUse hook")
    );
}

#[test]
fn a_rewrite_alone_is_named_on_the_cell() {
    // 否则单元格会静默地把 hook 的命令显示得像模型请求的一样
    //（docs/tools/hooks.md *What the user sees*）。
    let hooks = hooks_for(&pre_hook(
        r#"printf '%s' '{"hookSpecificOutput":{"hookEventName":"PreToolUse","updatedInput":{"command":"pnpm install"}}}'"#,
    ));
    let verdict = hooks.pre_tool_use(
        &call("bash", r#"{"command":"npm install"}"#),
        &CancelToken::new(),
    );
    assert!(verdict.updated_input.is_some());
    assert_eq!(
        verdict.note.as_deref(),
        Some("Rewritten by PreToolUse hook")
    );
}

#[test]
fn a_hook_that_exceeds_its_timeout_is_killed_and_fails_open() {
    let json = r#"{"hooks":{"PreToolUse":[{"hooks":[
            {"type":"command","command":"sleep 30","timeout":1}]}]}}"#;
    let hooks = hooks_for(json);
    let started = Instant::now();
    let verdict = hooks.pre_tool_use(&call("bash", "{}"), &CancelToken::new());
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "the timeout must actually reap it: {:?}",
        started.elapsed()
    );
    assert_eq!(
        verdict.blocked, None,
        "a broken hook must not wedge the agent"
    );
    let note = verdict.note.expect("the failure is surfaced");
    assert!(note.contains("timed out"), "{note}");
}

#[test]
fn a_payload_bigger_than_the_pipe_buffer_never_wedges_the_cancel() {
    // 回归：载荷写入过去在截止时间循环 *之前* 运行在调用线程上，
    // 因此一个超过管道缓冲区（Linux 上 64 KiB）的载荷被喂给从不读取
    // stdin 的 hook 时，会让 `write_all` 停住直到子进程退出 —— Esc 失效，
    // 超时从未启动。`PostToolUse` 载荷会嵌入工具的输出，其上限 *正是*
    // 64 KiB，所以从普通的 `read`/`bash` 调用就能触发。
    let json = r#"{"hooks":{"PostToolUse":[{"hooks":[
            {"type":"command","command":"sleep 8","timeout":600}]}]}}"#;
    let hooks = hooks_for(json);
    let outcome = ToolOutcome::ok("x".repeat(HOOK_OUTPUT_MAX_BYTES));
    let cancel = CancelToken::new();
    let flag = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150));
        flag.cancel();
    });
    let started = Instant::now();
    let verdict = hooks.post_tool_use(&call("bash", "{}"), &outcome, &cancel);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "Esc must reap a hook stuck on its stdin write: {:?}",
        started.elapsed()
    );
    assert!(verdict.is_quiet() || verdict.note.is_some());
}

#[test]
fn a_payload_bigger_than_the_pipe_buffer_never_defeats_the_timeout() {
    // 上面的 Esc 孪生用例证明了取消路径；这个用例证明 *截止时间* 即使在
    // 载荷写入仍被停住时也会武装 —— 原来的 bug 从未启动时钟，所以 2 秒的
    // 超时一直运行到子进程的整个生命周期（一次独立审查在 3 秒超时上
    // 测到了 60 秒）。
    let json = r#"{"hooks":{"PostToolUse":[{"hooks":[
            {"type":"command","command":"sleep 8","timeout":2}]}]}}"#;
    let hooks = hooks_for(json);
    let outcome = ToolOutcome::ok("x".repeat(HOOK_OUTPUT_MAX_BYTES));
    let started = Instant::now();
    let verdict = hooks.post_tool_use(&call("bash", "{}"), &outcome, &CancelToken::new());
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_secs(2) && elapsed < Duration::from_secs(5),
        "the timeout must fire at ~2s, not the child's 8s lifetime: {elapsed:?}"
    );
    let note = verdict.note.expect("the timeout is surfaced");
    assert!(note.contains("timed out"), "{note}");
}

#[test]
fn a_cancelled_turn_reaps_a_running_hook_promptly() {
    let json = r#"{"hooks":{"PreToolUse":[{"hooks":[
            {"type":"command","command":"sleep 30","timeout":600}]}]}}"#;
    let hooks = hooks_for(json);
    let cancel = CancelToken::new();
    let flag = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150));
        flag.cancel();
    });
    let started = Instant::now();
    let verdict = hooks.pre_tool_use(&call("bash", "{}"), &cancel);
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "Esc must not wait out the hook: {:?}",
        started.elapsed()
    );
    assert_eq!(verdict.blocked, None);
}

#[test]
fn a_process_a_hook_leaves_holding_its_output_never_holds_the_event_up() {
    // `server &` 没有重定向：hook 在它自己的进程结束时就算完成，尽管它启动的
    // 进程仍持有输出管道。等待它们的结束会让事件 —— 以及轮次 —— 持续到那个
    // 进程存活结束，超过 hook 的超时并超过 Esc（取消轮询已结束），而它打印的
    // 内容仍必须计入。
    let hooks = hooks_for(
        r#"{"hooks":{"SessionStart":[{"hooks":[
                {"type":"command","command":"sleep 6 & echo started"}]}]}}"#,
    );
    hooks
        .handles
        .sources
        .lock()
        .unwrap()
        .push("startup".to_string());
    let started = Instant::now();
    let contexts = hooks.session_start(&CancelToken::new());
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "waited on the background process: {:?}",
        started.elapsed()
    );
    assert_eq!(
        contexts.contexts,
        ["started"],
        "what it printed still counts"
    );
}

#[test]
fn a_tool_call_never_waits_on_a_process_its_hook_left_running() {
    let hooks = hooks_for(&pre_hook("sleep 6 &"));
    let started = Instant::now();
    let verdict = hooks.pre_tool_use(&call("bash", "{}"), &CancelToken::new());
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "the call waited on what the hook left running: {:?}",
        started.elapsed()
    );
    assert_eq!(verdict.blocked, None);
}

#[test]
fn a_missing_hook_command_fails_open_with_a_warning() {
    let hooks = hooks_for(&pre_hook("/definitely/not/a/real/binary"));
    let verdict = hooks.pre_tool_use(&call("bash", "{}"), &CancelToken::new());
    assert_eq!(verdict.blocked, None);
    assert!(verdict.note.is_some(), "the user hears about it");
}

#[test]
fn two_matching_hooks_both_run_and_the_first_block_wins() {
    let json = r#"{"hooks":{"PreToolUse":[
            {"hooks":[{"type":"command","command":"echo first >&2; exit 2"}]},
            {"hooks":[{"type":"command","command":"echo second >&2; exit 2"}]}]}}"#;
    let hooks = hooks_for(json);
    let verdict = hooks.pre_tool_use(&call("bash", "{}"), &CancelToken::new());
    assert_eq!(
        verdict.blocked,
        Some(HookBlock {
            reason: "first".into(),
            hook: Some("echo first >&2; exit 2".into()),
        })
    );
}

#[test]
fn post_tool_use_sees_the_output_and_turns_a_block_into_model_feedback() {
    let json = r#"{"hooks":{"PostToolUse":[{"matcher":"bash","hooks":[
            {"type":"command","command":"grep -q 'FAILED' && printf '%s' '{\"decision\":\"block\",\"reason\":\"tests are red\"}' || true"}]}]}}"#;
    let hooks = hooks_for(json);
    let outcome = ToolOutcome {
        output: "3 passed, 1 FAILED".into(),
        ok: true,
        ..ToolOutcome::ok(String::new())
    };
    let verdict = hooks.post_tool_use(&call("bash", "{}"), &outcome, &CancelToken::new());
    let context = verdict.context.expect("the model is told");
    assert!(
        context.starts_with("PostToolUse hook feedback: tests are red\nHook: grep -q 'FAILED'"),
        "{context}"
    );
    // 除了反馈之外没有添加任何东西，所以该行只说这些 ——
    // 以及是哪个事件的 hook 给出的。
    assert_eq!(
        verdict.note.as_deref(),
        Some("Flagged by PostToolUse hook: tests are red")
    );
}

#[test]
fn a_failed_call_fires_post_tool_use_failure_not_post_tool_use() {
    // Claude Code 的拆分（`docs/tools/hooks.md`）：PostToolUse 属于成功，
    // PostToolUseFailure 属于失败 —— 按工具名匹配，错误放在载荷中，
    // 回答相同（模型读到的上下文，单元格上的一条注记）。
    let probe = std::env::temp_dir().join("zeroth-hook-post-failure-probe.json");
    let _ = std::fs::remove_file(&probe);
    let hooks = hooks_for(&format!(
        r#"{{"hooks":{{
              "PostToolUse":[{{"hooks":[{{"type":"command","command":"echo success-hook >&2; exit 2"}}]}}],
              "PostToolUseFailure":[{{"matcher":"bash","hooks":[{{"type":"command","command":
                "cat > {p}; printf '%s' '{{\"hookSpecificOutput\":{{\"hookEventName\":\"PostToolUseFailure\",\"additionalContext\":\"the build is known to be flaky\"}}}}'"}}]}}]}}}}"#,
        p = probe.display()
    ));
    let failed = ToolOutcome::error("Exit code: 2\nboom");
    let verdict = hooks.post_tool_use_failure(
        &call("bash", r#"{"command":"make"}"#),
        &failed,
        &CancelToken::new(),
    );
    let context = verdict.context.expect("the model reads the hook's context");
    assert_eq!(
        context,
        "PostToolUseFailure hook additional context: the build is known to be flaky"
    );
    assert_eq!(
        verdict.note.as_deref(),
        Some("Context added by PostToolUseFailure hook"),
        "the cell's row names the event that spoke"
    );
    let written = std::fs::read_to_string(&probe).expect("the failure hook ran");
    let value: serde_json::Value = serde_json::from_str(&written).expect("valid JSON");
    assert_eq!(
        value["hook_event_name"],
        serde_json::json!("PostToolUseFailure")
    );
    assert_eq!(value["error"], serde_json::json!("Exit code: 2\nboom"));
    assert_eq!(value["tool_input"]["command"], serde_json::json!("make"));
    let _ = std::fs::remove_file(&probe);

    // ……而 matcher 是工具的：另一个工具的失败不算。
    let quiet = hooks.post_tool_use_failure(&call("read", "{}"), &failed, &CancelToken::new());
    assert!(quiet.context.is_none() && quiet.note.is_none(), "{quiet:?}");
}

#[test]
fn stop_failure_matches_the_error_type_and_a_subagents_round_fires_none() {
    // Claude Code 的 StopFailure：matcher 是错误类型，事件是会话的轮次结束
    // ——子 agent 失败的一轮不算（带标签的 sink 保持安静，与它的 Stop 一样）。
    let probe = std::env::temp_dir().join("zeroth-hook-stop-failure-probe.jsonl");
    let _ = std::fs::remove_file(&probe);
    let hooks = hooks_for(&format!(
        r#"{{"hooks":{{"StopFailure":[{{"matcher":"rate_limit","hooks":[
              {{"type":"command","command":"cat >> {p}; echo >> {p}"}}]}}]}}}}"#,
        p = probe.display()
    ));
    hooks.stop_failure("server_error", "HTTP 500: oops", &CancelToken::new());
    assert!(!probe.exists(), "another error type never fires it");
    hooks.tagged("a1", "explore").stop_failure(
        "rate_limit",
        "HTTP 429: slow down",
        &CancelToken::new(),
    );
    assert!(!probe.exists(), "a subagent's failed round fires nothing");
    hooks.stop_failure("rate_limit", "HTTP 429: slow down", &CancelToken::new());
    let written = std::fs::read_to_string(&probe).expect("the hook ran");
    let value: serde_json::Value =
        serde_json::from_str(written.lines().next().unwrap()).expect("valid JSON");
    assert_eq!(value["hook_event_name"], serde_json::json!("StopFailure"));
    assert_eq!(value["error"], serde_json::json!("rate_limit"));
    assert_eq!(
        value["error_details"],
        serde_json::json!("HTTP 429: slow down")
    );
    assert_eq!(
        value["last_assistant_message"],
        serde_json::json!("HTTP 429: slow down")
    );
    let _ = std::fs::remove_file(&probe);
}

#[test]
fn a_permission_prompt_notifies_without_holding_the_prompt_up() {
    // Claude Code 的 Notification(permission_prompt)：在提示词打开时触发，
    // 仅作观察 —— 慢的通知器（webhook、桌面通知）绝不能在用户已作答后
    // 延迟这次调用。
    let probe = std::env::temp_dir().join("zeroth-hook-notification-probe.json");
    let _ = std::fs::remove_file(&probe);
    let hooks = hooks_for(&format!(
        r#"{{"hooks":{{"Notification":[{{"matcher":"permission_prompt","hooks":[
              {{"type":"command","command":"cat > {p}.tmp; mv {p}.tmp {p}; sleep 5"}}]}}]}}}}"#,
        p = probe.display()
    ));
    let shown = hooks
        .permission_prompt(
            &call("bash", r#"{"command":"make deploy"}"#),
            &CancelToken::new(),
        )
        .expect("a notifier is configured");
    let started = Instant::now();
    shown();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "the notifier held the prompt up: {:?}",
        started.elapsed()
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while !probe.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let written = std::fs::read_to_string(&probe).expect("the notifier ran");
    let value: serde_json::Value = serde_json::from_str(&written).expect("valid JSON");
    assert_eq!(value["hook_event_name"], serde_json::json!("Notification"));
    assert_eq!(
        value["notification_type"],
        serde_json::json!("permission_prompt")
    );
    assert_eq!(value["title"], serde_json::json!("Permission needed"));
    assert_eq!(
        value["message"],
        serde_json::json!(format!(
            "{} needs your permission to use Bash",
            zeroth_model::types::APP_NAME
        ))
    );
    let _ = std::fs::remove_file(&probe);
}

#[test]
fn a_cancelled_turn_reaps_a_running_notifier() {
    // 在闸门的线程之外触发，通知器仍属于该轮次：
    // Esc 会杀死它，而不是让它继续运行。
    let probe = std::env::temp_dir().join("zeroth-hook-notifier-reaped-probe");
    let _ = std::fs::remove_file(&probe);
    let hooks = hooks_for(&format!(
        r#"{{"hooks":{{"Notification":[{{"hooks":[
              {{"type":"command","command":"sleep 2; touch {p}","timeout":600}}]}}]}}}}"#,
        p = probe.display()
    ));
    let cancel = CancelToken::new();
    let shown = hooks
        .permission_prompt(&call("bash", "{}"), &cancel)
        .expect("a notifier is configured");
    shown();
    std::thread::sleep(Duration::from_millis(300));
    cancel.cancel();
    std::thread::sleep(Duration::from_secs(3));
    assert!(!probe.exists(), "the notifier outlived its cancelled turn");
}

/// 一个 `hooks.json`，把列出的每个事件的载荷各记录为一行 JSON 到 `log` ——
/// `Notification` 在 `notify_delay` 之后（先运行的 shell 片段，以便区分
/// 慢的通知器）。
fn recording_hooks(log: &Path, notify_delay: &str, events: &[&str]) -> CommandHooks {
    let record = format!(
        "p=$(cat); {notify_delay}printf '%s\\n' \"$p\" >> {}",
        log.display()
    );
    let plain = format!("p=$(cat); printf '%s\\n' \"$p\" >> {}", log.display());
    let groups: Vec<String> = events
        .iter()
        .map(|event| {
            let command = if *event == "Notification" {
                &record
            } else {
                &plain
            };
            format!(
                r#""{event}":[{{"hooks":[{{"type":"command","command":{},"timeout":30}}]}}]"#,
                serde_json::to_string(command).unwrap()
            )
        })
        .collect();
    hooks_for(&format!(r#"{{"hooks":{{{}}}}}"#, groups.join(",")))
}

/// 日志中一旦持有 `count` 条载荷（或截止时间已过）后的载荷，作为
/// `(event, message-or-reason)` 对。
fn recorded(log: &Path, count: usize) -> Vec<(String, String)> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let rows: Vec<serde_json::Value> = std::fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        if rows.len() >= count || Instant::now() > deadline {
            return rows
                .iter()
                .map(|row| {
                    let name = row["hook_event_name"].as_str().unwrap_or("").to_string();
                    let detail = row["message"]
                        .as_str()
                        .or_else(|| row["reason"].as_str())
                        .unwrap_or("")
                        .to_string();
                    (name, detail)
                })
                .collect();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn notifications_run_one_at_a_time_in_the_order_their_prompts_showed() {
    // 第一个提示词用慢的通知器，第二个用快的：
    // 若并行运行，第二个会先落地，因此状态 hook 会在错误的提示词上结束
    //（`docs/tools/hooks.md`）。
    let log = std::env::temp_dir().join("zeroth-hook-notify-order.log");
    let _ = std::fs::remove_file(&log);
    let hooks = recording_hooks(
        &log,
        r#"case "$p" in *Bash*) sleep 1;; esac; "#,
        &["Notification"],
    );
    let cancel = CancelToken::new();
    let first = hooks
        .permission_prompt(&call("bash", "{}"), &cancel)
        .unwrap();
    let second = hooks
        .permission_prompt(&call("write", "{}"), &cancel)
        .unwrap();
    first();
    second();
    let rows = recorded(&log, 2);
    let messages: Vec<&str> = rows.iter().map(|(_, m)| m.as_str()).collect();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(messages[0].ends_with("use Bash"), "{messages:?}");
    assert!(messages[1].ends_with("use Write"), "{messages:?}");
    let _ = std::fs::remove_file(&log);
}

#[test]
fn a_notifier_that_panics_never_strands_the_ones_after_it() {
    // 一个工作线程排空 lane；一个随它死掉的任务会让之后每条通知都
    // 留在队列中，让之后每个 hook 都等待。
    let lane = NotificationLane::default();
    let ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
    lane.push(
        CancelToken::new(),
        Box::new(|_| panic!("a notifier that panics")),
    );
    let flag = Arc::clone(&ran);
    lane.push(
        CancelToken::new(),
        Box::new(move |_| flag.store(true, std::sync::atomic::Ordering::SeqCst)),
    );
    lane.wait_for_earlier(
        &CancelToken::new(),
        Some(Instant::now() + Duration::from_secs(5)),
    );
    assert!(
        ran.load(std::sync::atomic::Ordering::SeqCst),
        "the notification after a panic never ran"
    );
}

#[test]
fn a_later_hook_event_waits_for_a_notification_already_shown() {
    // 提示词立即得到回答，调用得以运行 —— 提示词从未被卡住 —— 但它的
    // PostToolUse 不会越过提示词触发的通知：hook 事件保持它们的触发顺序
    //（`docs/tools/hooks.md`）。
    let log = std::env::temp_dir().join("zeroth-hook-notify-before-post.log");
    let _ = std::fs::remove_file(&log);
    let hooks = recording_hooks(&log, "sleep 1; ", &["Notification", "PostToolUse"]);
    let cancel = CancelToken::new();
    let bash = call("bash", r#"{"command":"ls"}"#);
    let shown = hooks.permission_prompt(&bash, &cancel).unwrap();
    shown();
    let _ = hooks.post_tool_use(&bash, &ToolOutcome::ok("listed"), &cancel);
    let events: Vec<String> = recorded(&log, 2).into_iter().map(|(e, _)| e).collect();
    assert_eq!(events, ["Notification", "PostToolUse"]);
    let _ = std::fs::remove_file(&log);
}

#[test]
fn an_event_with_no_hook_of_its_own_never_waits_on_a_notifier() {
    // 排序关乎 hook 所看到的内容；一个事件没有运行任何东西的调用
    // 没有可排序的对象，因此慢的通知器不会让它付出代价。
    let log = std::env::temp_dir().join("zeroth-hook-notify-no-wait.log");
    let _ = std::fs::remove_file(&log);
    let hooks = recording_hooks(&log, "sleep 2; ", &["Notification"]);
    let cancel = CancelToken::new();
    let bash = call("bash", r#"{"command":"ls"}"#);
    hooks.permission_prompt(&bash, &cancel).unwrap()();
    let started = Instant::now();
    let _ = hooks.post_tool_use(&bash, &ToolOutcome::ok("listed"), &cancel);
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "waited {:?} with no PostToolUse hook to order",
        started.elapsed()
    );
    cancel.cancel();
    let _ = std::fs::remove_file(&log);
}

#[test]
fn a_notification_whose_turn_ended_while_it_queued_never_runs() {
    // 在慢通知器之后，第二个提示词的通知等待轮到它；若该提示词的轮次
    // 在此期间被取消，它的任何部分都不运行 —— 而 lane 继续前进。
    let log = std::env::temp_dir().join("zeroth-hook-notify-cancelled.log");
    let _ = std::fs::remove_file(&log);
    let hooks = recording_hooks(
        &log,
        r#"case "$p" in *Bash*) sleep 1;; esac; "#,
        &["Notification"],
    );
    let kept = CancelToken::new();
    let ended = CancelToken::new();
    let first = hooks.permission_prompt(&call("bash", "{}"), &kept).unwrap();
    let second = hooks
        .permission_prompt(&call("write", "{}"), &ended)
        .unwrap();
    first();
    second();
    ended.cancel();
    let rows = recorded(&log, 1);
    std::thread::sleep(Duration::from_millis(500));
    let rows_after = recorded(&log, 1);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(rows[0].1.ends_with("use Bash"), "{rows:?}");
    assert_eq!(rows_after, rows, "the cancelled notification ran late");
    let _ = std::fs::remove_file(&log);
}

#[test]
fn a_quit_ends_after_a_notification_already_shown_and_within_its_budget() {
    // SessionEnd 是最后的 —— 在退出前显示的通知之后 ——
    // 并且仍受限：卡住的通知器给退出造成的代价不超过
    // SessionEnd 自己的预算。
    let log = std::env::temp_dir().join("zeroth-hook-notify-before-end.log");
    let _ = std::fs::remove_file(&log);
    let hooks = recording_hooks(&log, "sleep 0.5; ", &["Notification", "SessionEnd"]);
    hooks
        .permission_prompt(&call("bash", "{}"), &CancelToken::new())
        .unwrap()();
    hooks.session_end("prompt_input_exit");
    let events: Vec<String> = recorded(&log, 2).into_iter().map(|(e, _)| e).collect();
    assert_eq!(events, ["Notification", "SessionEnd"]);

    let stuck = recording_hooks(&log, "sleep 30; ", &["Notification", "SessionEnd"]);
    let cancel = CancelToken::new();
    stuck
        .permission_prompt(&call("bash", "{}"), &cancel)
        .unwrap()();
    let started = Instant::now();
    stuck.session_end("prompt_input_exit");
    assert!(
        started.elapsed() < SESSION_END_BUDGET + Duration::from_millis(500),
        "the quit hung on a notifier: {:?}",
        started.elapsed()
    );
    cancel.cancel();
    let _ = std::fs::remove_file(&log);
}

#[test]
fn stop_failure_kinds_are_claude_codes_error_types() {
    use zeroth_providers::wire::LlmError;
    let api = |status| LlmError::Api {
        status,
        body: String::new(),
    };
    assert_eq!(stop_failure_kind(&api(429)), "rate_limit");
    assert_eq!(stop_failure_kind(&api(529)), "overloaded");
    assert_eq!(stop_failure_kind(&api(401)), "authentication_failed");
    assert_eq!(stop_failure_kind(&api(403)), "authentication_failed");
    assert_eq!(stop_failure_kind(&api(402)), "billing_error");
    assert_eq!(stop_failure_kind(&api(404)), "model_not_found");
    assert_eq!(stop_failure_kind(&api(400)), "invalid_request");
    assert_eq!(stop_failure_kind(&api(500)), "server_error");
    assert_eq!(
        stop_failure_kind(&LlmError::Http("reset".into())),
        "server_error"
    );
    assert_eq!(
        stop_failure_kind(&LlmError::Decode("bad frame".into())),
        "unknown"
    );
}

#[test]
fn permission_request_can_answer_in_the_users_stead_both_ways() {
    let deny = hooks_for(
        r#"{"hooks":{"PermissionRequest":[{"hooks":[{"type":"command","command":
              "printf '%s' '{\"hookSpecificOutput\":{\"hookEventName\":\"PermissionRequest\",\"decision\":{\"behavior\":\"deny\",\"message\":\"never in prod\"}}}'"}]}]}}"#,
    );
    match deny.permission_request(&call("bash", "{}"), &CancelToken::new()) {
        Some(HookPermissionVerdict::Deny { display, result }) => {
            // 单元格像模型那样命名事件和 hook。
            assert!(
                display.starts_with(
                    "Blocked by PermissionRequest hook: never in prod\nHook: printf '%s'"
                ),
                "{display}"
            );
            assert!(
                result.starts_with(
                    "Blocked by PermissionRequest hook: never in prod\nHook: printf '%s'"
                ),
                "{result}"
            );
        }
        other => panic!("expected a deny, got {other:?}"),
    }

    let allow = hooks_for(
        r#"{"hooks":{"PermissionRequest":[{"hooks":[{"type":"command","command":
              "printf '%s' '{\"hookSpecificOutput\":{\"hookEventName\":\"PermissionRequest\",\"decision\":{\"behavior\":\"allow\"}}}'"}]}]}}"#,
    );
    match allow.permission_request(&call("bash", "{}"), &CancelToken::new()) {
        Some(HookPermissionVerdict::Allow { note }) => {
            assert_eq!(note, "Allowed by PermissionRequest hook");
        }
        other => panic!("expected an allow, got {other:?}"),
    }
    let reasoned = hooks_for(
        r#"{"hooks":{"PermissionRequest":[{"hooks":[{"type":"command","command":
              "printf '%s' '{\"hookSpecificOutput\":{\"hookEventName\":\"PermissionRequest\",\"permissionDecision\":\"allow\",\"permissionDecisionReason\":\"read-only\"}}'"}]}]}}"#,
    );
    match reasoned.permission_request(&call("bash", "{}"), &CancelToken::new()) {
        Some(HookPermissionVerdict::Allow { note }) => {
            assert_eq!(note, "Allowed by PermissionRequest hook: read-only");
        }
        other => panic!("expected an allow, got {other:?}"),
    }
}

#[test]
fn a_sink_that_knows_the_users_home_names_the_hooks_file_from_it_on_the_cell() {
    // 边界把用户的主目录交给 sink，因此红色单元格命名 `hooks.json` 的方式
    // 与 hook 被信任时审查所做的一致 —— 而模型仍读到它可以打开的绝对路径。
    let path = PathBuf::from("/home/u/.zeroth/hooks.json");
    let file = HooksFile::parse(
        r#"{"hooks":{"PermissionRequest":[{"hooks":[{"type":"command",
              "command":"echo 'never in prod' >&2; exit 2"}]}]}}"#,
    )
    .expect("fixture parses")
    .with_source(&path);
    let hooks = CommandHooks::new(
        Arc::new(file),
        HookContext::default(),
        None,
        std::env::temp_dir(),
        HookHandles::default(),
    )
    .expect("runnable")
    .with_home(Some(PathBuf::from("/home/u")));
    assert_eq!(HookSink::home(&hooks), Some(Path::new("/home/u")));
    match hooks.permission_request(&call("bash", "{}"), &CancelToken::new()) {
        Some(HookPermissionVerdict::Deny { display, result }) => {
            assert_eq!(
                display,
                "Blocked by PermissionRequest hook: never in prod\n\
                     Hook: echo 'never in prod' >&2; exit 2\n\
                     Config: ~/.zeroth/hooks.json"
            );
            assert!(
                result.contains("\nConfig: /home/u/.zeroth/hooks.json\n"),
                "{result}"
            );
        }
        other => panic!("exit 2 must deny, got {other:?}"),
    }
    // 子 agent 的调用通过其带标签的 sink 被拒绝，该 sink 保留
    // home：它的会话视图以相同方式命名文件。
    let tagged = hooks.for_subagent("a1", "explore").expect("a tagged sink");
    assert_eq!(tagged.home(), Some(Path::new("/home/u")));
    // 没有人告知的 sink 沿用按记录的原路径。
    assert_eq!(NoHooks.home(), None);
}

#[test]
fn a_permission_request_hook_that_exits_two_denies_the_call() {
    let hooks = hooks_for(
        r#"{"hooks":{"PermissionRequest":[{"hooks":[{"type":"command",
              "command":"echo 'never in prod' >&2; exit 2"}]}]}}"#,
    );
    match hooks.permission_request(&call("bash", "{}"), &CancelToken::new()) {
        Some(HookPermissionVerdict::Deny { display, result }) => {
            // 从文本解析的配置不命名任何文件，因此单元格的
            // 最后一行就是该 hook。
            assert_eq!(
                display,
                "Blocked by PermissionRequest hook: never in prod\n\
                     Hook: echo 'never in prod' >&2; exit 2"
            );
            assert!(
                result.starts_with("Blocked by PermissionRequest hook: never in prod\n"),
                "{result}"
            );
        }
        other => panic!("exit 2 must deny, got {other:?}"),
    }
}

#[test]
fn a_broken_permission_request_sibling_rides_the_allow_note() {
    // 两个 handler：一个无法 spawn（产生警告），一个
    // 允许。警告绝不能消失 —— 它搭乘可见的注记，让
    // 用户得知他们的守卫坏了。
    let hooks = hooks_for(
        r#"{"hooks":{"PermissionRequest":[{"hooks":[
              {"type":"command","command":"/definitely/not/a/real/binary"},
              {"type":"command","command":
              "printf '%s' '{\"hookSpecificOutput\":{\"hookEventName\":\"PermissionRequest\",\"decision\":{\"behavior\":\"allow\"}}}'"}]}]}}"#,
    );
    match hooks.permission_request(&call("bash", "{}"), &CancelToken::new()) {
        Some(HookPermissionVerdict::Allow { note }) => {
            assert!(
                note.starts_with("Allowed by PermissionRequest hook · "),
                "{note}"
            );
            assert!(
                note.contains("/definitely/not/a/real/binary"),
                "the broken sibling is named: {note}"
            );
        }
        other => panic!("expected an allow, got {other:?}"),
    }
}

#[test]
fn a_subagent_start_hooks_plain_output_becomes_that_agents_context() {
    // SubagentStart 是那些纯 stdout *就是* 答案的事件之一 —— 一个只负责
    // 打印的 hook 正在向 agent 简报。
    let hooks = hooks_for(
        r#"{"hooks":{"SubagentStart":[{"matcher":"explore","hooks":[{"type":"command",
              "command":"echo 'the repo root is /srv/app'"}]}]}}"#,
    );
    let started = hooks.subagent_start("a1", "explore", &CancelToken::new());
    assert_eq!(
        started.contexts,
        vec!["the repo root is /srv/app".to_string()]
    );
    // ……而它的单元格这样说，与会话自己的 SessionStart 一样。
    let report = started.report.expect("the hooks' cell");
    assert_eq!(report.event, "SubagentStart");
    assert_eq!(rows(&report), vec!["Context added by SubagentStart hook"]);
    // 不同的 agent 类型不归这个 hook 管。
    assert_eq!(
        hooks.subagent_start("a2", "reviewer", &CancelToken::new()),
        HookContexts::default(),
        "the matcher gates on agent_type"
    );
    // 出错的 hook 什么也不简报，它的单元格说明出了什么问题。
    let broken = hooks_for(
        r#"{"hooks":{"SubagentStart":[{"hooks":[{"type":"command",
              "command":"echo 'no briefing today' >&2; exit 1"}]}]}}"#,
    );
    let started = broken.subagent_start("a3", "explore", &CancelToken::new());
    assert!(started.contexts.is_empty());
    let report = started.report.expect("the broken hook's cell");
    assert!(report.failed());
    assert_eq!(
        rows(&report),
        vec![
            "SubagentStart hook error: echo 'no briefing today' >&2; exit 1 failed \
                 (exit 1): no briefing today"
        ]
    );
}

#[test]
fn a_lead_sinks_stop_fires_the_stop_event_and_a_block_is_the_feedback() {
    let probe = std::env::temp_dir().join("zeroth-hook-stop-probe.json");
    let _ = std::fs::remove_file(&probe);
    let hooks = hooks_for(&format!(
        r#"{{"hooks":{{"Stop":[{{"hooks":[{{"type":"command",
              "command":"tee {} | grep -q '\"stop_hook_active\":false' && {{ echo 'tests are red' >&2; exit 2; }} || exit 0"}}]}}]}}}}"#,
        probe.display()
    ));
    // 第一次触发：标志为 false，hook 阻止 —— 原因就是
    // 继续运行的反馈。
    let verdict = hooks.stop(false, "the answer", &CancelToken::new());
    let feedback = verdict.block.clone().expect("the hook blocked");
    assert_eq!(feedback.reason, "tests are red");
    assert!(
        feedback
            .hook
            .as_ref()
            .is_some_and(|h| h.command.starts_with("tee ")),
        "the hook is named: {feedback:?}"
    );
    let written = std::fs::read_to_string(&probe).expect("the stop hook ran");
    let value: serde_json::Value = serde_json::from_str(&written).expect("valid JSON");
    assert_eq!(value["hook_event_name"], serde_json::json!("Stop"));
    assert_eq!(value["stop_hook_active"], serde_json::json!(false));
    assert_eq!(
        value["last_assistant_message"],
        serde_json::json!("the answer")
    );
    // 第二次触发：标志为 true，hook 放行 —— 静默，因此
    // 也没有单元格。
    assert_eq!(
        hooks.stop(true, "fixed it", &CancelToken::new()),
        StopVerdict::default()
    );
    let _ = std::fs::remove_file(&probe);
}

#[test]
fn a_tagged_sinks_stop_fires_subagent_stop_and_matches_the_agent_type() {
    let probe = std::env::temp_dir().join("zeroth-hook-substop-probe.json");
    let _ = std::fs::remove_file(&probe);
    let hooks = hooks_for(&format!(
        r#"{{"hooks":{{"SubagentStop":[{{"matcher":"explore","hooks":[{{"type":"command",
              "command":"cat > {}"}}]}}]}}}}"#,
        probe.display()
    ));
    let sink = hooks
        .for_subagent("a1", "explore")
        .expect("a real sink re-tags itself");
    assert_eq!(
        sink.stop(false, "found it", &CancelToken::new()),
        StopVerdict::default()
    );
    let written = std::fs::read_to_string(&probe).expect("the stop hook ran");
    let value: serde_json::Value = serde_json::from_str(&written).expect("valid JSON");
    assert_eq!(value["hook_event_name"], serde_json::json!("SubagentStop"));
    assert_eq!(value["agent_id"], serde_json::json!("a1"));
    assert_eq!(value["agent_type"], serde_json::json!("explore"));
    assert_eq!(value["stop_hook_active"], serde_json::json!(false));
    assert_eq!(
        value["last_assistant_message"],
        serde_json::json!("found it")
    );
    // 旧的 `success` 扩展已移除 —— 该事件现在只
    // 在自然完成时触发。
    assert!(!value.as_object().unwrap().contains_key("success"));
    let _ = std::fs::remove_file(&probe);

    // 不同的 agent 类型不归这个 hook 管。
    let other = hooks.for_subagent("a2", "reviewer").expect("re-tags");
    let _ = std::fs::remove_file(&probe);
    assert_eq!(
        other.stop(false, "done", &CancelToken::new()),
        StopVerdict::default()
    );
    assert!(!probe.exists(), "the matcher gates on agent_type");
}

#[test]
fn a_stop_hooks_continue_false_outranks_its_own_block() {
    // codex 的聚合规则：一个说 *停止一切* 的 hook 并不是
    // 在要求再来一轮，即使它也声明了阻止。
    let hooks = hooks_for(
        r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":
              "printf '%s' '{\"continue\":false,\"decision\":\"block\",\"reason\":\"keep going\"}'"}]}]}}"#,
    );
    let verdict = hooks.stop(false, "answer", &CancelToken::new());
    assert_eq!(verdict.block, None, "no round for a hook that said stop");
    // ……而单元格说它停止了，用替补原因 —— 绝不是
    // 它所压制的那个阻止。
    let report = verdict.report.expect("the stop is shown");
    let rows: Vec<&str> = report.collapsed().into_iter().map(HookSaid::row).collect();
    assert_eq!(rows, vec!["Stopped by Stop hook: no reason given"]);
}

#[test]
fn a_subagents_calls_carry_its_identity_into_the_payload() {
    // hook 把它被告知的内容写入文件；我们再读回来。
    let probe = std::env::temp_dir().join("zeroth-hook-agent-probe.json");
    let _ = std::fs::remove_file(&probe);
    let hooks = hooks_for(&pre_hook(&format!("cat > {}", probe.display())));
    let sink = hooks
        .for_subagent("agent-7", "explore")
        .expect("a real sink re-tags itself");
    let _ = sink.pre_tool_use(&call("bash", "{}"), &CancelToken::new());
    let written = std::fs::read_to_string(&probe).expect("the hook received a payload");
    let value: serde_json::Value = serde_json::from_str(&written).expect("valid JSON");
    assert_eq!(value["agent_id"], serde_json::json!("agent-7"));
    assert_eq!(value["agent_type"], serde_json::json!("explore"));
    let _ = std::fs::remove_file(&probe);
}

#[test]
fn payloads_report_the_live_permission_mode_and_conversation() {
    // 回归：sink 过去在构建时冻结 `permission_mode: None`（“disabled”），
    // 因此 Shift+Tab 循环永远到不了载荷 —— 而 `transcript_path` 永远保持
    // null，因为 rollout 文件是在 sink 之后创建的。现在两者都在
    // 分发时从实时句柄解析 —— `session_id` 也是如此，即对话自己的 id
    //（`--resume` 拿着的那个），记录器在文件存在之前就发布它，并在 `/clear`
    // 和 `/resume` 时移动它。
    let probe = std::env::temp_dir().join("zeroth-hook-live-ctx-probe.json");
    let _ = std::fs::remove_file(&probe);
    let gate = crate::permission::PermissionGate::new();
    gate.set_mode(crate::permission::PermissionMode::Edit);
    let conversation = ConversationCell::default();
    let file = HooksFile::parse(&pre_hook(&format!("cat > {}", probe.display()))).unwrap();
    let hooks = CommandHooks::new(
        Arc::new(file),
        HookContext {
            session_id: "s".into(),
            cwd: "/tmp".into(),
            model: "m".into(),
            permission_mode: None,
            ..HookContext::default()
        },
        None,
        std::env::temp_dir(),
        HookHandles {
            gate: Some(gate.clone()),
            conversation: Arc::clone(&conversation),
            ..HookHandles::default()
        },
    )
    .expect("runnable");
    let fire = || -> serde_json::Value {
        let _ = hooks.pre_tool_use(&call("bash", "{}"), &CancelToken::new());
        serde_json::from_str(&std::fs::read_to_string(&probe).expect("hook ran")).unwrap()
    };

    let value = fire();
    assert_eq!(value["permission_mode"], serde_json::json!("edit"));
    assert_eq!(value["transcript_path"], serde_json::Value::Null);
    assert_eq!(
        value["session_id"],
        serde_json::json!("s"),
        "nothing published yet"
    );

    // 新对话在文件之前就已经有 id。
    *conversation.write().expect("not poisoned") = Conversation {
        id: Some("conv-1".to_string()),
        transcript_path: None,
    };
    let value = fire();
    assert_eq!(value["session_id"], serde_json::json!("conv-1"));
    assert_eq!(value["transcript_path"], serde_json::Value::Null);

    gate.set_mode(crate::permission::PermissionMode::Master);
    *conversation.write().expect("not poisoned") = Conversation {
        id: Some("conv-2".to_string()),
        transcript_path: Some("/r/conv-2.jsonl".to_string()),
    };
    let value = fire();
    assert_eq!(
        value["permission_mode"],
        serde_json::json!("master"),
        "a Shift+Tab cycle reaches the next payload"
    );
    assert_eq!(
        value["session_id"],
        serde_json::json!("conv-2"),
        "the conversation the recorder moved to is the one the payload names"
    );
    assert_eq!(
        value["transcript_path"],
        serde_json::json!("/r/conv-2.jsonl"),
        "the recorder's published rollout path reaches the payload"
    );
    let _ = std::fs::remove_file(&probe);
}

#[test]
fn session_start_drains_the_queued_sources_once_and_matches_on_them() {
    // codex 的待处理来源模型：bootstrap/`/clear`/`/resume` 排队一个
    // 来源，下一轮开头会排空它们全部，matcher 按来源字符串进行匹配。
    // 第二次排空什么也找不到。
    let file = HooksFile::parse(
        r#"{"hooks":{"SessionStart":[{"matcher":"startup","hooks":[{"type":"command",
              "command":"echo 'the build id is ZX-4417'"}]}]}}"#,
    )
    .unwrap();
    let handles = HookHandles::default();
    handles
        .sources
        .lock()
        .unwrap()
        .extend(["startup".to_string(), "clear".to_string()]);
    let hooks = CommandHooks::new(
        Arc::new(file),
        HookContext::default(),
        None,
        std::env::temp_dir(),
        handles,
    )
    .expect("runnable");
    let started = hooks.session_start(&CancelToken::new());
    assert_eq!(
        started.contexts,
        vec!["the build id is ZX-4417".to_string()],
        "plain stdout is the context; the clear source matched nothing"
    );
    let report = started.report.expect("the context is the hook's cell");
    assert_eq!(report.event, "SessionStart");
    assert_eq!(report.hooks.len(), 1, "only the startup source ran a hook");
    assert_eq!(
        hooks.session_start(&CancelToken::new()),
        HookContexts::default(),
        "the queue drained"
    );
}

/// 一个基于单个 `SessionStart` handler 的 sink，运行 `command`，已排队
/// `startup` —— 即 bootstrap 留给边界去触发的内容。
fn session_start_hooks(command: &str) -> CommandHooks {
    let hooks = hooks_for(&format!(
        r#"{{"hooks":{{"SessionStart":[{{"matcher":"startup","hooks":[
              {{"type":"command","command":{command}}}]}}]}}}}"#,
        command = serde_json::to_string(command).unwrap()
    ));
    hooks
        .handles
        .sources
        .lock()
        .unwrap()
        .push("startup".to_string());
    hooks
}

#[test]
fn a_session_start_fired_as_the_session_opens_runs_in_the_background() {
    // Claude Code 的时机（`docs/tools/hooks.md`）：SessionStart 在会话打开时
    // 于后台运行，因此用户可以立即输入 —— 而第一轮会等待它，使其上下文
    // 仍然生效。
    let hooks = session_start_hooks("sleep 1; echo 'the build id is ZX-4417'");
    let started = Instant::now();
    hooks.fire_session_start();
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "firing waited on the hook: {:?}",
        started.elapsed()
    );
    assert_eq!(
        hooks.session_start(&CancelToken::new()).contexts,
        ["the build id is ZX-4417"],
        "the first turn waits for the hook and takes its context"
    );
    assert!(
        started.elapsed() >= Duration::from_millis(900),
        "the turn took the context before the hook had run: {:?}",
        started.elapsed()
    );
    assert_eq!(
        hooks.session_start(&CancelToken::new()),
        HookContexts::default(),
        "the context is the first turn's alone"
    );
}

#[test]
fn a_cancelled_turn_leaves_the_session_start_for_the_next_one() {
    // 第一轮等待期间的 Esc 会停止等待，而不是停止 hook：
    // 下一轮仍是第一个响应，且它仍会等待。
    let hooks = session_start_hooks("sleep 1; echo ctx");
    hooks.fire_session_start();
    let cancel = CancelToken::new();
    cancel.cancel();
    assert_eq!(hooks.session_start(&cancel), HookContexts::default());
    assert_eq!(hooks.session_start(&CancelToken::new()).contexts, ["ctx"]);
}

#[test]
fn a_discarded_session_start_applies_to_nothing_and_is_reaped() {
    // 在 hook 仍在运行时发生 `/clear` 或切换：它们返回的内容不再适用于
    // 该会话（Claude Code 的规则），并且会杀死 handler 而不是让它继续
    // 运行。
    let probe = std::env::temp_dir().join("zeroth-hook-discarded-start-probe");
    let _ = std::fs::remove_file(&probe);
    let hooks = session_start_hooks(&format!("sleep 1; touch {}; echo stale", probe.display()));
    hooks.fire_session_start();
    std::thread::sleep(Duration::from_millis(200));
    hooks.handles.discard_session_start();
    assert_eq!(
        hooks.session_start(&CancelToken::new()),
        HookContexts::default()
    );
    std::thread::sleep(Duration::from_millis(1500));
    assert!(!probe.exists(), "the discarded hook ran on");
}

#[test]
fn a_later_session_start_replaces_one_no_turn_read() {
    // `/clear` 会触发它自己的 SessionStart：startup 那个返回的内容
    // 属于已结束的对话，因此只有新的那个的上下文会到达下一轮。
    let hooks = hooks_for(
        r#"{"hooks":{"SessionStart":[{"hooks":[{"type":"command",
              "command":"grep -o 'source.:.[a-z]*'"}]}]}}"#,
    );
    let queue = |source: &str| {
        hooks
            .handles
            .sources
            .lock()
            .unwrap()
            .push(source.to_string());
    };
    queue("startup");
    hooks.fire_session_start();
    std::thread::sleep(Duration::from_millis(400));
    queue("clear");
    hooks.fire_session_start();
    assert_eq!(
        hooks.session_start(&CancelToken::new()).contexts,
        [r#"source":"clear"#]
    );
}

#[test]
fn user_prompt_submit_blocks_adds_context_and_skips_synthetic_turns() {
    let file = HooksFile::parse(
            r#"{"hooks":{"UserPromptSubmit":[{"matcher":"ignored-for-this-event","hooks":[{"type":"command",
              "command":"grep -q secret && { echo 'no secrets in prompts' >&2; exit 2; }; echo 'shipped today: v2'"}]}]}}"#,
        )
        .unwrap();
    let handles = HookHandles::default();
    let hooks = CommandHooks::new(
        Arc::new(file),
        HookContext::default(),
        None,
        std::env::temp_dir(),
        handles.clone(),
    )
    .expect("runnable");

    // 无 matcher 的事件：尽管有 matcher 文本，该组仍会触发。
    let blocked = hooks.user_prompt_submit("here is my secret", &CancelToken::new());
    assert_eq!(blocked.blocked.as_deref(), Some("no secrets in prompts"));

    let clean = hooks.user_prompt_submit("hello", &CancelToken::new());
    assert_eq!(clean.blocked, None);
    assert_eq!(
        clean.contexts,
        vec!["shipped today: v2".to_string()],
        "plain stdout is context for this event"
    );

    // 循环发起的轮次被标记为合成：hook 永不触发，
    // 而该标记随跳过一起清除。
    handles
        .synthetic_turn
        .store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        hooks.user_prompt_submit("here is my secret", &CancelToken::new()),
        PromptVerdict::default()
    );
    assert_eq!(
        hooks
            .user_prompt_submit("here is my secret", &CancelToken::new())
            .blocked
            .as_deref(),
        Some("no secrets in prompts"),
        "the mark cleared: the next real prompt is gated again"
    );
}

#[test]
fn a_prompt_stopped_without_a_reason_reads_as_no_reason_given() {
    let hooks = hooks_for(
        r#"{"hooks":{"UserPromptSubmit":[{"hooks":[{"type":"command",
              "command":"printf '%s' '{\"continue\":false}'"}]}]}}"#,
    );
    assert_eq!(
        hooks
            .user_prompt_submit("hello", &CancelToken::new())
            .blocked
            .as_deref(),
        Some(NO_REASON)
    );
}

#[test]
fn turn_start_folds_the_opening_hooks_into_notes_and_a_verdict() {
    // 一次调用中的 spawn-top 胶水：先是 SessionStart 的上下文，然后是
    // UserPromptSubmit 的上下文，各自已格式化为模型所读的 wire 文本 ——
    // 并且即使提示词被阻止，注记也会返回（两个参考实现都在阻止时注入）。
    #[derive(Debug)]
    struct Fake;
    impl HookSink for Fake {
        fn session_start(&self, _cancel: &CancelToken) -> HookContexts {
            HookContexts {
                contexts: vec!["the repo root is /srv/app".to_string()],
                report: None,
            }
        }
        fn user_prompt_submit(&self, prompt: &str, _cancel: &CancelToken) -> PromptVerdict {
            PromptVerdict {
                blocked: prompt.contains("secret").then(|| "no secrets".to_string()),
                contexts: vec!["shipped today: v2".to_string()],
                report: None,
            }
        }
    }
    let opening = turn_start(&Fake, "hello", &CancelToken::new());
    assert_eq!(opening.blocked, None);
    assert_eq!(opening.notes.len(), 2);
    assert_eq!(opening.notes[0].label, "SessionStart hook");
    assert!(
        opening.notes[0].text.starts_with("<system-reminder>\n")
            && opening.notes[0]
                .text
                .contains("SessionStart hook additional context: the repo root is /srv/app"),
        "{:?}",
        opening.notes[0].text
    );
    assert_eq!(opening.notes[1].label, "UserPromptSubmit hook");

    let blocked = turn_start(&Fake, "my secret", &CancelToken::new());
    assert_eq!(blocked.blocked.as_deref(), Some("no secrets"));
    assert_eq!(blocked.notes.len(), 2, "context injects even on a block");
}

#[test]
fn turn_start_hands_on_a_cell_even_when_the_hooks_gave_the_model_nothing() {
    // docs/tools/hooks.md *The hook-run cell*：一个出错的 UserPromptSubmit
    // hook 不添加上下文，因此它的注记不带文本 —— 模型读不到任何新内容 ——
    // 但它的单元格仍会到达屏幕，并像每个 hook 注记一样被标记。
    // 上下文和单元格一起搭乘同一条注记。
    let broke = HookReport {
        event: "UserPromptSubmit".to_string(),
        hooks: Vec::new(),
        warnings: vec!["hooks.json: a warning".to_string()],
    };
    let started = HookReport {
        event: "SessionStart".to_string(),
        ..broke.clone()
    };
    #[derive(Debug)]
    struct Fake(HookReport, HookReport);
    impl HookSink for Fake {
        fn session_start(&self, _cancel: &CancelToken) -> HookContexts {
            HookContexts {
                contexts: vec!["on branch main".to_string()],
                report: Some(self.0.clone()),
            }
        }
        fn user_prompt_submit(&self, _prompt: &str, _cancel: &CancelToken) -> PromptVerdict {
            PromptVerdict {
                report: Some(self.1.clone()),
                ..PromptVerdict::default()
            }
        }
    }
    let opening = turn_start(
        &Fake(started.clone(), broke.clone()),
        "hello",
        &CancelToken::new(),
    );
    assert_eq!(opening.notes.len(), 2);
    assert!(opening.notes[0].text.contains("on branch main"));
    assert_eq!(opening.notes[0].report, Some(started));
    assert_eq!(
        opening.notes[1],
        OpeningNote {
            label: "UserPromptSubmit hook".to_string(),
            text: String::new(),
            report: Some(broke),
        }
    );
    // 什么也没说的 hook 完全不留下注记。
    assert!(
        turn_start(&NoHooks, "hello", &CancelToken::new())
            .notes
            .is_empty()
    );
}

#[test]
fn a_subagent_start_context_opens_the_agent_wrapped_like_the_sessions() {
    // 一条裸用户消息会读起来像主 agent 在说话；包装器和
    // 标签表明是 harness 的 hook 把它放在那里。
    #[derive(Debug)]
    struct Briefing(Option<HookReport>);
    impl HookSink for Briefing {
        fn subagent_start(&self, _id: &str, kind: &str, _cancel: &CancelToken) -> HookContexts {
            HookContexts {
                contexts: if kind == "explore" {
                    vec![
                        "the repo root is /srv/app".into(),
                        "tests: cargo test".into(),
                    ]
                } else {
                    Vec::new()
                },
                report: self.0.clone(),
            }
        }
    }
    let briefed = HookReport {
        event: "SubagentStart".to_string(),
        hooks: Vec::new(),
        warnings: vec!["hooks.json: a warning".to_string()],
    };
    let note = subagent_start_note(
        &Briefing(Some(briefed.clone())),
        "a1",
        "explore",
        &CancelToken::new(),
    )
    .expect("a note");
    assert_eq!(note.label, "SubagentStart hook");
    assert_eq!(
        note.text,
        "<system-reminder>\nSubagentStart hook additional context: \
             the repo root is /srv/app\ntests: cargo test\n</system-reminder>"
    );
    assert_eq!(note.report, Some(briefed.clone()), "with the hooks' cell");
    // 只说了话的 hook 留下它们的单元格，不留下消息。
    assert_eq!(
        subagent_start_note(
            &Briefing(Some(briefed.clone())),
            "a2",
            "reviewer",
            &CancelToken::new()
        ),
        Some(OpeningNote {
            label: "SubagentStart hook".to_string(),
            text: String::new(),
            report: Some(briefed),
        })
    );
    assert_eq!(
        subagent_start_note(&Briefing(None), "a2", "reviewer", &CancelToken::new()),
        None,
        "no context and nothing said, no note"
    );
}

#[test]
fn session_end_runs_under_a_hard_budget_and_matches_on_the_reason() {
    // 退出绝不能卡在 hook 上：整个事件的上限约为 2 秒，无论 handler 自己
    // 的超时是多少。matcher 按原因匹配，这是 Claude Code 的规则。
    let probe = std::env::temp_dir().join("zeroth-hook-end-probe.json");
    let _ = std::fs::remove_file(&probe);
    let hooks = hooks_for(&format!(
        r#"{{"hooks":{{"SessionEnd":[
              {{"matcher":"clear","hooks":[{{"type":"command","command":"cat > {}"}}]}},
              {{"matcher":"prompt_input_exit","hooks":[{{"type":"command","command":"sleep 30","timeout":600}}]}}]}}}}"#,
        probe.display()
    ));
    let started = Instant::now();
    hooks.session_end("prompt_input_exit");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the budget reaps a slow shutdown hook: {:?}",
        started.elapsed()
    );
    assert!(!probe.exists(), "the clear-matched handler never fired");

    hooks.session_end("clear");
    let written = std::fs::read_to_string(&probe).expect("the clear hook ran");
    let value: serde_json::Value = serde_json::from_str(&written).expect("valid JSON");
    assert_eq!(value["hook_event_name"], serde_json::json!("SessionEnd"));
    assert_eq!(value["reason"], serde_json::json!("clear"));
    let _ = std::fs::remove_file(&probe);
}

#[test]
fn the_compact_wrapper_maps_the_turn_onto_the_compact_events() {
    // PreCompact 搭乘包装器的 prompt hook（上下文 = 额外的摘要指令；
    // 它绝不能阻止 —— 两个参考实现都不为其承认阻止）而 PostCompact
    // 搭乘它的 stop（从不继续摘要）。
    let probe = std::env::temp_dir().join("zeroth-hook-compact-probe.jsonl");
    let _ = std::fs::remove_file(&probe);
    let file = HooksFile::parse(&format!(
            r#"{{"hooks":{{
              "PreCompact":[{{"matcher":"auto","hooks":[{{"type":"command",
                "command":"tee -a {p} >/dev/null; echo >> {p}; echo 'keep the API notes'"}}]}}],
              "PostCompact":[{{"hooks":[{{"type":"command","command":"tee -a {p} >/dev/null; echo >> {p}"}}]}}]}}}}"#,
            p = probe.display()
        ))
        .unwrap();
    let inner = CommandHooks::new(
        Arc::new(file),
        HookContext::default(),
        None,
        std::env::temp_dir(),
        HookHandles::default(),
    )
    .expect("runnable");
    let wrapper = CompactHooks::new(inner, true);

    let verdict = wrapper.user_prompt_submit("summarize this conversation", &CancelToken::new());
    assert_eq!(verdict.blocked, None, "PreCompact can never block");
    assert_eq!(verdict.contexts, vec!["keep the API notes".to_string()]);
    assert_eq!(wrapper.prompt_hook_label(), "PreCompact");

    assert_eq!(
        wrapper
            .stop(false, "the handoff summary", &CancelToken::new())
            .block,
        None,
        "a summarization is never continued by a hook"
    );
    let lines: Vec<serde_json::Value> = std::fs::read_to_string(&probe)
        .expect("both hooks ran")
        .lines()
        .map(|line| serde_json::from_str(line).expect("valid JSON"))
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["hook_event_name"], serde_json::json!("PreCompact"));
    assert_eq!(lines[0]["trigger"], serde_json::json!("auto"));
    assert_eq!(
        lines[1]["hook_event_name"],
        serde_json::json!("PostCompact")
    );
    assert_eq!(
        lines[1]["compact_summary"],
        serde_json::json!("the handoff summary")
    );
    let _ = std::fs::remove_file(&probe);
}

#[test]
fn a_hook_found_through_the_project_dir_runs_from_a_subdirectory() {
    // 到达项目自己的 hook 脚本的文档化方式：
    // “${ZEROTH_PROJECT_DIR}/.zeroth/hooks/…” —— 即使会话在子目录中运行，
    // 它也必须解析到项目根目录；在那里 hook 本身仍会运行。
    let project = std::env::temp_dir().join("zeroth-hook-project-dir");
    let _ = std::fs::remove_dir_all(&project);
    let scripts = project.join(".zeroth").join("hooks");
    let subdir = project.join("src");
    std::fs::create_dir_all(&scripts).expect("scripts dir");
    std::fs::create_dir_all(&subdir).expect("subdir");
    // 规范化，因为下面的断言与 hook 自己的 `pwd` 报告的内容比较，
    // 而 `pwd` 会解析符号链接。在 macOS 上，`std::env::temp_dir()`
    // 是 `/var/...`，位于 `/private/var/...` 之后，因此两种拼写
    // 在那里不同，测试曾因一个正确运行的 hook 而失败。Linux 的临时
    // 目录没有符号链接，因此那里没有变化。
    let subdir = subdir.canonicalize().expect("subdir resolves");
    let guard = scripts.join("guard.sh");
    std::fs::write(
        &guard,
        "#!/bin/sh\necho \"guarded from $(pwd)\" >&2\nexit 2\n",
    )
    .expect("script");
    let mut perms = std::fs::metadata(&guard).expect("script").permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
    std::fs::set_permissions(&guard, perms).expect("chmod");
    let file = HooksFile::parse(&pre_hook("${ZEROTH_PROJECT_DIR}/.zeroth/hooks/guard.sh"))
        .expect("fixture parses");
    let hooks = CommandHooks::new(
        Arc::new(file),
        HookContext::default(),
        None,
        subdir.clone(),
        HookHandles::default(),
    )
    .expect("runnable")
    .with_project_dir(project.clone());
    let block = hooks
        .pre_tool_use(&call("bash", "{}"), &CancelToken::new())
        .blocked
        .expect("the project's guard ran and blocked");
    // `pwd` 打印的目录会解析其符号链接：临时目录在 macOS 上就是
    // 这样（`/var` 是 `/private/var`）。
    let here = subdir.canonicalize().expect("the subdir resolves");
    assert_eq!(block.reason, format!("guarded from {}", here.display()));
    let _ = std::fs::remove_dir_all(&project);
}

#[test]
fn the_project_dir_is_exported_under_both_names() {
    let probe = std::env::temp_dir().join("zeroth-hook-env-probe.txt");
    let _ = std::fs::remove_file(&probe);
    let hooks = hooks_for(&pre_hook(&format!(
        "printf '%s|%s' \"$ZEROTH_PROJECT_DIR\" \"$CLAUDE_PROJECT_DIR\" > {}",
        probe.display()
    )));
    let _ = hooks.pre_tool_use(&call("bash", "{}"), &CancelToken::new());
    let written = std::fs::read_to_string(&probe).expect("the hook ran");
    let (ours, theirs) = written.split_once('|').expect("both vars");
    assert!(!ours.is_empty(), "ZEROTH_PROJECT_DIR is set");
    assert_eq!(ours, theirs, "the Claude Code alias matches");
    let _ = std::fs::remove_file(&probe);
}
