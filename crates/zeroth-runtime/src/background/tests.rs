use super::*;
use std::process::Stdio;

fn registry() -> (
    BackgroundRegistry,
    tokio::sync::mpsc::UnboundedReceiver<BgEvent>,
) {
    // 每个测试使用唯一目录：测试套件并行运行，因此给每个注册表
    // 自己的 tee 文件目录（id 是在每个注册表内做碰撞重掷的，
    // 而非全局）。
    static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let dir = std::env::temp_dir().join(format!("zeroth-bg-test-{}-{seq}", std::process::id()));
    // `main()` 安装的 helper，因此在没有 `setsid` 二进制文件的地方
    //（macOS）也能启动终端会话。
    let helper = crate::subprocess::test_detach_helper().map(std::path::Path::to_path_buf);
    (
        BackgroundRegistry::new(tx, dir).with_detach_helper(helper),
        rx,
    )
}

/// 等待（有界地）下一个事件。
fn next(rx: &mut tokio::sync::mpsc::UnboundedReceiver<BgEvent>) -> BgEvent {
    for _ in 0..500 {
        if let Ok(ev) = rx.try_recv() {
            return ev;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("no BgEvent arrived in time");
}

#[cfg(unix)]
#[test]
fn a_pty_setup_failure_is_fatal_and_reaps_the_started_child() {
    for fail_at in [1, 2] {
        let mut session =
            crate::pty::spawn::spawn(crate::subprocess::test_detach_helper(), "sleep 30")
                .expect("spawns");
        let mut calls = 0;
        let result = prepare_pty_handles(&mut session, |master| {
            calls += 1;
            if calls == fail_at {
                Err(std::io::Error::other("injected descriptor exhaustion"))
            } else {
                master.try_clone()
            }
        });
        assert!(
            matches!(result, Err(TtyLaunchError::Refused(_))),
            "a started command must not trigger pipe fallback"
        );
        assert!(
            session.child.try_wait().unwrap().is_some(),
            "failed setup must reap its child"
        );
    }
}

#[test]
fn task_id_is_a_deterministic_b_plus_eight_base36() {
    // Claude Code 的 id 形态（`bvyo7tkbe`）：`b` 前缀 + 8 个小写
    // base36 字符。对种子是纯函数——注册表在每次启动时向其
    // 注入新熵（docs/tools/background.md）。
    assert_eq!(task_id(42), task_id(42), "pure in the seed");
    assert_ne!(task_id(1), task_id(2), "seeds differentiate");
    for seed in 0..64 {
        let id = task_id(seed);
        assert_eq!(id.len(), 9, "b + 8 chars: {id}");
        assert!(id.starts_with('b'), "the b prefix: {id}");
        assert!(
            id[1..]
                .chars()
                .all(|c| c.is_ascii_digit() || c.is_ascii_lowercase()),
            "a base36 body: {id}"
        );
    }
}

#[test]
fn launched_ids_are_claude_code_style_and_unique() {
    // 一次启动铸造一个 `bvyo7tkbe` 风格的 id（绝不是旧的 `bash_1`
    // 那样的计数器），第二次启动绝不重复它，过渡文件也以它命名
    // （docs/tools/background.md）。
    let (reg, _rx) = registry();
    let a = reg.launch("true", None, false).expect("launches");
    let b = reg.launch("true", None, false).expect("launches");
    assert_ne!(a.id, b.id, "two launches never share an id");
    for id in [&a.id, &b.id] {
        assert_eq!(id.len(), 9, "b + 8 chars: {id}");
        assert!(id.starts_with('b'), "the b prefix: {id}");
        assert!(
            id[1..]
                .chars()
                .all(|c| c.is_ascii_digit() || c.is_ascii_lowercase()),
            "a base36 body: {id}"
        );
    }
    assert!(
        a.output_path.ends_with(format!("{}.output", a.id)),
        "the interim file is named after the id: {}",
        a.output_path.display()
    );
}

#[test]
fn launch_streams_started_output_and_a_clean_exit() {
    let (reg, mut rx) = registry();
    let task = reg
        .launch("printf 'a\\nb\\n'", Some("print two lines".into()), true)
        .expect("launches");

    let started = next(&mut rx);
    assert_eq!(
        started,
        BgEvent::Started {
            id: task.id.clone(),
            command: "printf 'a\\nb\\n'".into(),
            description: Some("print two lines".into()),
            from_model: true,
            origin: None,
        }
    );
    // 输出（可能被拆分到多个数据块中），然后干净退出。
    let mut output = String::new();
    loop {
        match next(&mut rx) {
            BgEvent::Output { id, chunk } => {
                assert_eq!(id, task.id);
                output.push_str(&chunk);
            }
            BgEvent::Exited {
                id,
                code,
                killed,
                observed,
            } => {
                assert_eq!(id, task.id);
                assert_eq!(code, Some(0));
                assert!(!killed);
                assert!(!observed, "nobody was waiting on it");
                break;
            }
            other => panic!("unexpected event {other:?}"),
        }
    }
    assert_eq!(output, "a\nb\n");
    // 过渡文件也获得了完整输出。
    let teed = std::fs::read_to_string(&task.output_path).expect("tee file exists");
    assert_eq!(teed, "a\nb\n");
    std::fs::remove_file(&task.output_path).ok();
}

fn test_secrets() -> zeroth_model::secrets::SecretRegistry {
    let mut store = zeroth_model::secrets::SecretStore::new();
    store
        .apply(&zeroth_model::secrets::SecretDraft {
            original: None,
            name: "ROOT_PASSWORD".into(),
            value: Some(zeroth_model::secrets::SecretValue::new("hunter22")),
            context: String::new(),
        })
        .unwrap();
    zeroth_model::secrets::SecretRegistry::new(store)
}

#[test]
fn a_registry_with_secrets_never_reports_a_value() {
    // 命令及其描述到达注册表时已展开——执行器会展开调用中的每个字符串——
    // 而其输出打印了该值：↓ 管理器、shell 列表、完成通知和模型的完成便笺
    // 读到的都是占位符（docs/state/secrets.md）。
    let (reg, mut rx) = registry();
    let reg = reg.with_secrets(test_secrets());
    let task = reg
        .launch(
            "printf 'pw=%s\\n' hunter22; sleep 1",
            Some("Print hunter22".into()),
            true,
        )
        .expect("launches");
    let BgEvent::Started {
        command,
        description,
        ..
    } = next(&mut rx)
    else {
        panic!("expected Started first");
    };
    assert_eq!(command, "printf 'pw=%s\\n' <secret:ROOT_PASSWORD>; sleep 1");
    assert_eq!(description.as_deref(), Some("Print <secret:ROOT_PASSWORD>"));
    let listed = reg.running();
    assert!(
        listed
            .iter()
            .all(|shell| !shell.command.contains("hunter22")),
        "{listed:?}"
    );
    assert_eq!(output_until_exit(&mut rx), "pw=<secret:ROOT_PASSWORD>\n");
    std::fs::remove_file(&task.output_path).ok();
}

#[cfg(unix)]
#[test]
fn a_tasks_output_file_is_owner_only() {
    // 日志在临时目录下保存命令的原始输出——当命令打印秘密的值时
    // 也包括该值（docs/state/secrets.md）——因此其他用户不得读取。
    use std::os::unix::fs::PermissionsExt;
    let (reg, mut rx) = registry();
    let task = reg.launch("printf 'x\\n'", None, true).expect("launches");
    let _ = output_until_exit(&mut rx);
    let mode = std::fs::metadata(&task.output_path)
        .expect("the tee file exists")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    std::fs::remove_file(&task.output_path).ok();
}

#[test]
fn launch_from_carries_the_subagent_origin_on_started() {
    // 子代理的 `run_in_background` 启动会标明自身：Started 事件携带
    // 启动者的 id + 类型，以便 shell 列表（以及完成路由）知道
    // 它来自哪里（docs/tools/background.md）。
    let (reg, mut rx) = registry();
    let origin = BgOrigin {
        agent_id: "a7k2m9x4q".into(),
        agent_type: "general-purpose".into(),
    };
    let task = reg
        .launch_from("true", Some("noop".into()), true, Some(origin.clone()))
        .expect("launches");
    match next(&mut rx) {
        BgEvent::Started {
            id, origin: got, ..
        } => {
            assert_eq!(id, task.id);
            assert_eq!(got, Some(origin));
        }
        other => panic!("expected Started, got {other:?}"),
    }
    std::fs::remove_file(&task.output_path).ok();
}

#[test]
fn a_nonzero_exit_reports_its_code() {
    let (reg, mut rx) = registry();
    reg.launch("exit 3", None, false).expect("launches");
    loop {
        if let BgEvent::Exited { code, killed, .. } = next(&mut rx) {
            assert_eq!(code, Some(3));
            assert!(!killed);
            break;
        }
    }
}

#[test]
fn kill_stops_the_task_and_reports_killed() {
    let (reg, mut rx) = registry();
    let task = reg.launch("sleep 30", None, true).expect("launches");
    assert!(matches!(next(&mut rx), BgEvent::Started { .. }));
    let start = std::time::Instant::now();
    reg.kill(&task.id);
    loop {
        if let BgEvent::Exited { id, killed, .. } = next(&mut rx) {
            assert_eq!(id, task.id);
            assert!(killed, "a registry kill reports killed: true");
            break;
        }
    }
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "the kill reaps promptly, not after the sleep"
    );
    std::fs::remove_file(&task.output_path).ok();
}

#[test]
fn kill_reaps_a_backgrounded_grandchild_via_the_process_group() {
    // `sleep 30 &` 将一个孙进程放入组中；杀死该组必须迅速结束任务
    //（否则监视线程会一直等到持有管道的孙进程结束）。
    let (reg, mut rx) = registry();
    let task = reg
        .launch("sleep 30 & wait", None, false)
        .expect("launches");
    assert!(matches!(next(&mut rx), BgEvent::Started { .. }));
    let start = std::time::Instant::now();
    reg.kill(&task.id);
    loop {
        if let BgEvent::Exited { .. } = next(&mut rx) {
            break;
        }
    }
    assert!(start.elapsed() < Duration::from_secs(5));
    std::fs::remove_file(&task.output_path).ok();
}

#[test]
fn kill_all_sweeps_every_running_task() {
    let (reg, mut rx) = registry();
    reg.launch("sleep 30", None, true).expect("launches");
    reg.launch("sleep 30", None, true).expect("launches");
    let start = std::time::Instant::now();
    reg.kill_all();
    let mut exits = 0;
    while exits < 2 {
        if let BgEvent::Exited { killed, .. } = next(&mut rx) {
            assert!(killed);
            exits += 1;
        }
    }
    assert!(start.elapsed() < Duration::from_secs(5));
}

/// macOS 的 `pkill` 在 macOS 26 上的行为：没有 `-s`（Apple 编译它时
/// 没有该选项，因此请求会话是用法错误，退出码 2，不发送任何信号），
/// 且 `-t` 匹配不到任何东西（退出码 1），尽管 `ps -t` 列出了终端的进程。
/// 其他任何参数都交给真正的 `pkill`。这是给 `sh -c` 的脚本，
/// 因此无需先写文件再 exec。
#[cfg(unix)]
const SESSIONLESS_PKILL: &[&str] = &[
    "sh",
    "-c",
    "for arg do case $arg in -s) echo 'pkill: illegal option -- s' >&2; exit 2;; \
         -t) exit 1;; esac; done; exec pkill \"$@\"",
    "pkill",
];

/// 终端的 master 逐块读取的输出，直到持有该终端的每个进程都已释放它。
#[cfg(unix)]
fn master_reader(master: &File) -> mpsc::Receiver<Vec<u8>> {
    let mut master = master.try_clone().expect("clones");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while let Ok(n) = master.read(&mut buf) {
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    rx
}

/// 收集终端输出，直到 `done` 表示它已等到所需内容。
#[cfg(unix)]
fn master_read_until(rx: &mpsc::Receiver<Vec<u8>>, done: impl Fn(&str) -> bool) -> String {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let mut out = Vec::new();
    while std::time::Instant::now() < deadline && !done(&String::from_utf8_lossy(&out)) {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(chunk) => out.extend_from_slice(&chunk),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 进程 `pid` 是否在 `limit` 内消失——没有此进程，或是其新父进程
/// 尚未回收的僵尸进程？通过 `ps` 询问，procps 和 BSD 的答复方式相同：
/// 在 macOS 上，领导者已死的会话即使其某个作业仍在运行也会释放终端，
/// 因此在那里终端被释放并不能证明任何事。
#[cfg(unix)]
fn gone_within(pid: u32, limit: Duration) -> bool {
    let deadline = std::time::Instant::now() + limit;
    while std::time::Instant::now() < deadline {
        let stat = Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string());
        if stat.is_ok_and(|stat| stat.is_empty() || stat.starts_with('Z')) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

/// 最多等待 `limit` 让 `child` 退出；未退出者会被杀死。
#[cfg(unix)]
fn exits_within(child: &mut Child, limit: Duration) -> bool {
    let deadline = std::time::Instant::now() + limit;
    while std::time::Instant::now() < deadline {
        if let Ok(Some(_)) = child.try_wait() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    kill_group(child.id());
    let _ = child.wait();
    false
}

#[cfg(unix)]
#[test]
fn a_terminal_is_named_by_its_path_under_dev() {
    use std::path::Path;
    assert_eq!(terminal_name(Path::new("/dev/pts/3")), Some("pts/3"));
    assert_eq!(terminal_name(Path::new("/dev/ttys003")), Some("ttys003"));
    assert_eq!(
        terminal_name(Path::new("/tmp/pts/3")),
        None,
        "no ps resolves a terminal outside /dev"
    );
    assert_eq!(terminal_name(Path::new("/dev")), None);
}

#[cfg(unix)]
#[test]
fn a_ps_listing_gives_the_pids_it_names() {
    // 每行一个 pid，无论 `ps` 如何填充（procps 右对齐，BSD 也是）。
    assert_eq!(listed_pids("  1005\n 1007\n1008\n"), vec![1005, 1007, 1008]);
    assert_eq!(listed_pids(""), Vec::<u32>::new());
    assert_eq!(
        listed_pids("  PID\n   12\n"),
        vec![12],
        "a header is no pid"
    );
}

#[cfg(unix)]
#[test]
fn only_a_pkill_that_took_the_request_settles_it() {
    assert!(pkill_answered(Some(0)), "it signalled what matched");
    assert!(
        pkill_answered(Some(1)),
        "nothing matched: nothing to signal"
    );
    assert!(
        !pkill_answered(Some(2)),
        "a usage error: macOS's pkill has no -s"
    );
    assert!(!pkill_answered(Some(3)), "pkill failed");
    assert!(!pkill_answered(None), "no pkill ran");
}

#[cfg(unix)]
#[test]
fn a_stop_reaches_a_session_whose_pkill_cannot_name_sessions() {
    // macOS 的 `pkill` 没有 `-s`：请求会话时它以退出码 2 退出且不发送任何
    // 信号，因此 `bashkill` 的 SIGINT 和 SIGTERM 在那里从未到达命令，
    // 每次停止都是 SIGKILL（issue #4）。改由会话的终端来命名它。
    let marker =
        std::env::temp_dir().join(format!("zeroth-stopped-session-{}", std::process::id()));
    let mut session = crate::pty::spawn::spawn(
        crate::subprocess::test_detach_helper(),
        &format!(
            "trap 'echo cleaned > {}; exit 0' TERM; echo up; while :; do sleep 0.1; done",
            marker.display()
        ),
    )
    .expect("spawns");
    let rx = master_reader(&session.master);
    let out = master_read_until(&rx, |out| out.contains("up"));
    assert!(out.contains("up"), "{out:?}");
    let path = crate::pty::spawn::terminal_path(&session.master).expect("a terminal path");
    signal_session_with(
        SESSIONLESS_PKILL,
        session.child.id(),
        terminal_name(&path),
        "TERM",
    );
    let exited = exits_within(&mut session.child, Duration::from_secs(5));
    let cleaned = std::fs::read_to_string(&marker).unwrap_or_default();
    std::fs::remove_file(&marker).ok();
    assert!(exited, "SIGTERM ended the command");
    assert_eq!(cleaned.trim(), "cleaned", "and it cleaned up first");
}

#[cfg(unix)]
#[test]
fn a_kill_reaches_a_sessions_jobs_where_pkill_cannot_name_sessions() {
    // 启用了作业控制的 shell 会为每个作业分配自己的进程组，
    // 超出组 kill 的触及范围：结束它的是会话清扫。
    // 在 `pkill` 无法命名会话的地方（macOS），只有会话领导者仍持有它时
    // 终端才能命名它。
    let mut session = crate::pty::spawn::spawn(
        crate::subprocess::test_detach_helper(),
        "set -m; sleep 300 & echo \"job=$!\"; wait",
    )
    .expect("spawns");
    let rx = master_reader(&session.master);
    let out = master_read_until(&rx, |out| {
        out.split("job=")
            .nth(1)
            .is_some_and(|rest| rest.contains('\n'))
    });
    let job = out
        .split("job=")
        .nth(1)
        .and_then(|rest| rest.lines().next())
        .and_then(|pid| pid.trim().parse().ok())
        .and_then(rustix::process::Pid::from_raw)
        .expect("the job's pid");
    let leader = rustix::process::Pid::from_child(&session.child);
    assert_ne!(
        rustix::process::getpgid(Some(job)).ok(),
        Some(leader),
        "the job has a process group of its own"
    );
    let path = crate::pty::spawn::terminal_path(&session.master).expect("a terminal path");
    kill_session_with(SESSIONLESS_PKILL, session.child.id(), terminal_name(&path));
    let gone = gone_within(
        job.as_raw_nonzero().get().unsigned_abs(),
        Duration::from_secs(5),
    );
    if !gone {
        let _ = rustix::process::kill_process(job, rustix::process::Signal::KILL);
    }
    let _ = session.child.wait();
    assert!(gone, "the job was killed with the session: {out:?}");
}

#[cfg(unix)]
#[test]
fn a_registry_kill_sweeps_the_session_before_the_monitor_ends_its_leader() {
    // 这是 `bashkill` 和退出清扫所执行的 kill，包含监视线程在内：
    // 监视线程通过结束领导者的组来响应 kill 令牌，而在清扫之前
    // 死去的领导者会带走其会话的终端——在 macOS 上，终端正是用来命名
    // 会话的，因此其作业会活得比 kill 更久。在以 macOS 的 `pkill` 作为
    // 替身时，在 kill 之后再触发令牌之前，这个测试 20 次运行中失败了 19 次。
    let dir = tempfile::tempdir().expect("a temp dir");
    let job_file = dir.path().join("job");
    let (reg, _rx) = registry();
    let task = reg
        .launch_tty(
            &format!(
                "set -m; sleep 300 & echo $! > '{}'; wait",
                job_file.display()
            ),
            None,
            None,
            true,
        )
        .expect("launches")
        .task;
    let deadline = std::time::Instant::now() + LONG;
    let job: u32 = loop {
        if let Some(pid) = std::fs::read_to_string(&job_file)
            .ok()
            .and_then(|text| text.trim().parse().ok())
        {
            break pid;
        }
        assert!(std::time::Instant::now() < deadline, "the job started");
        std::thread::sleep(Duration::from_millis(20));
    };
    reg.kill(&task.id);
    let gone = gone_within(job, Duration::from_secs(5));
    if let Some(job) = i32::try_from(job)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
        .filter(|_| !gone)
    {
        let _ = rustix::process::kill_process(job, rustix::process::Signal::KILL);
    }
    assert!(gone, "the job was killed with its session");
}

#[test]
fn posted_notices_are_taken_once_in_order() {
    // 完成通知板（docs/tools/background.md）：循环在 Exited 事件被处理的
    // 那一刻发布已完成 shell 的面向模型便笺；在途代理（或回合边界分发——
    // 谁先到就是谁）按到达顺序取走它们，每条恰好一次，
    // 并附带 from_model 标志用于自动后续回合的决策。
    let (reg, _rx) = registry();
    assert!(reg.take_pending_notices().is_empty(), "starts empty");
    // 每条便笺在发布时编号——代理的投递回显所引用的编号，
    // 这样循环就知道模型刚刚读取的是哪个所持单元
    //（`StreamEvent::NoticeDelivered`）。
    let first = reg.post_notice("[background] a terminated".to_string(), true);
    let second = reg.post_notice("[background] b completed".to_string(), false);
    assert!(first < second, "numbered in posting order");
    assert_eq!(
        reg.take_pending_notices(),
        vec![
            PendingNotice {
                seq: first,
                context: "[background] a terminated".to_string(),
                from_model: true,
                agent: None,
                shell: None,
                resumed: None,
                run: None,
            },
            PendingNotice {
                seq: second,
                context: "[background] b completed".to_string(),
                from_model: false,
                agent: None,
                shell: None,
                resumed: None,
                run: None,
            },
        ]
    );
    assert!(
        reg.take_pending_notices().is_empty(),
        "a take drains the board — nothing is delivered twice"
    );
}

#[test]
fn an_agents_resume_note_starts_no_follow_up_turn_of_its_own() {
    // 用户重新启动了一个已结算的代理（docs/agents/agent-tools.md）：
    // 主代理必须得知此事，但暂时还没有可答复的内容——真正触发回合的是
    // 该次运行的完成通知。
    let (reg, _rx) = registry();
    let seq = reg.post_agent_resume_notice("[background agent] resumed".into(), "a1", 1);
    assert_eq!(
        reg.take_pending_notices(),
        vec![PendingNotice {
            seq,
            context: "[background agent] resumed".into(),
            from_model: false,
            agent: None,
            shell: None,
            resumed: Some("a1".into()),
            run: Some(1),
        }]
    );
}

#[test]
fn a_resume_note_is_taken_back_apart_from_the_agents_completions() {
    // 对恢复之前那次运行的报告会收回该次运行的完成，并留下
    // 表示代理再次运行的便笺——该便笺涉及一次主代理尚未听说的运行；
    // 只有对恢复后那次运行自身结束的报告才会收回该便笺
    //（docs/agents/agent-tools.md *A resume is news when it starts*）。
    let (reg, _rx) = registry();
    let completion = reg.post_agent_notice("[background agent] failed".into(), "a1", Some(0));
    let resume = reg.post_agent_resume_notice("[background agent] resumed".into(), "a1", 1);
    let other = reg.post_agent_resume_notice("[background agent] resumed".into(), "a2", 0);
    assert!(reg.retract_agent_notice("a1", 0));
    assert!(reg.take_retracted(completion));
    assert!(!reg.take_retracted(resume), "the resume note stays");
    assert!(reg.retract_agent_resume_notice("a1"));
    assert!(reg.take_retracted(resume));
    assert!(
        !reg.retract_agent_resume_notice("a1"),
        "nothing of a1's is left"
    );
    let left = reg.take_pending_notices();
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(left[0].seq, other, "another agent's note stays");
}

#[test]
fn an_agents_completion_is_taken_back_by_its_run() {
    // 一份报告涵盖一次运行：它收回该次运行的完成，并交还更早几次运行
    // ——仍未被读取——的完成以供其携带，最旧的在前；另一个代理的便笺
    // 和 shell 的便笺则保留（docs/agents/agent-tools.md *One notice per answer*）。
    let (reg, _rx) = registry();
    let first = reg.post_agent_notice("first".into(), "a1", Some(0));
    let second = reg.post_agent_notice("second".into(), "a1", Some(1));
    let third = reg.post_agent_notice("third".into(), "a1", Some(2));
    let other = reg.post_agent_notice("other".into(), "a2", Some(0));
    let shell = reg.post_notice("[background] a shell".into(), true);
    assert!(reg.retract_agent_notice("a1", 2));
    assert!(!reg.retract_agent_notice("a1", 2), "once");
    assert_eq!(reg.take_earlier_agent_notices("a1", 2), ["first", "second"]);
    assert!(reg.take_earlier_agent_notices("a1", 2).is_empty(), "once");
    for seq in [first, second, third] {
        assert!(reg.take_retracted(seq), "note {seq} owes no cell");
    }
    let left: Vec<u64> = reg
        .take_pending_notices()
        .iter()
        .map(|notice| notice.seq)
        .collect();
    assert_eq!(left, [other, shell]);
}

#[test]
fn launch_survives_a_stale_detach_helper() {
    // helper 是一个回退层级（`subprocess::tiers`）：不再存在的路径
    //（TUI 二进制文件在会话中途被替换）绝不能破坏启动——无论如何，
    // 调用链都会落到可用的层级上。真正 helper 的行为由
    // tests/detached_exec.rs 和 smoke 覆盖。
    let (reg, mut rx) = registry();
    let reg = reg.with_detach_helper(Some(PathBuf::from("/definitely/not/a/real/zeroth-helper")));
    let task = reg
        .launch("echo hi", None, true)
        .expect("the chain survives a stale helper");
    // 任务像任何其他启动一样运行到完成。
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        match rx.try_recv() {
            Ok(BgEvent::Exited { code, .. }) => {
                assert_eq!(code, Some(0));
                break;
            }
            Ok(_) => {}
            Err(_) => {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the launched task exits"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
    std::fs::remove_file(&task.output_path).ok();
}

#[test]
fn the_background_request_latch_is_consumed_once() {
    let (reg, _rx) = registry();
    assert!(!reg.take_background_request(), "starts lowered");
    reg.request_background();
    assert!(reg.take_background_request(), "a raise is consumed");
    assert!(!reg.take_background_request(), "…exactly once");
    reg.request_background();
    reg.clear_background_request();
    assert!(
        !reg.take_background_request(),
        "a stale raise can be cleared"
    );
}

#[test]
fn a_targeted_background_request_belongs_to_its_call() {
    let (reg, _rx) = registry();
    reg.request_background_for("c1");
    assert!(
        !reg.take_background_request_for("c2"),
        "a sibling's runner leaves it"
    );
    assert!(
        !reg.take_background_request(),
        "the global take leaves a targeted one alone"
    );
    assert!(
        reg.take_background_request_for("c1"),
        "its own runner takes it"
    );
    assert!(!reg.take_background_request_for("c1"), "…exactly once");
    // 全局提升仍能到达按 id 轮询的运行器。
    reg.request_background();
    assert!(reg.take_background_request_for("c9"));
}

#[test]
fn adopt_replays_prior_output_then_keeps_streaming() {
    // 模拟 Ctrl+B 转移：子进程运行中，部分输出已被前台运行器读取，
    // 其余仍通过管道传来。
    let (reg, mut rx) = registry();
    let mut cmd = Command::new("sh");
    cmd.arg("-c")
        .arg("sleep 0.3; printf 'later\\n'")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd.spawn().expect("spawns");
    let (chunk_tx, chunk_rx) = mpsc::channel::<Vec<u8>>();
    if let Some(pipe) = child.stdout.take() {
        let tx = chunk_tx.clone();
        std::thread::spawn(move || drain_pipe(pipe, &tx));
    }
    if let Some(pipe) = child.stderr.take() {
        let tx = chunk_tx.clone();
        std::thread::spawn(move || drain_pipe(pipe, &tx));
    }
    drop(chunk_tx);

    let task = reg.adopt("demo", None, false, child, chunk_rx, b"earlier\n".to_vec());
    assert!(matches!(next(&mut rx), BgEvent::Started { .. }));
    // 先前输出先重放，然后是仍在流式传输的尾部，最后是退出。
    let mut output = String::new();
    loop {
        match next(&mut rx) {
            BgEvent::Output { chunk, .. } => output.push_str(&chunk),
            BgEvent::Exited { code, .. } => {
                assert_eq!(code, Some(0));
                break;
            }
            other => panic!("unexpected event {other:?}"),
        }
    }
    assert_eq!(output, "earlier\nlater\n");
    let teed = std::fs::read_to_string(&task.output_path).expect("tee file");
    assert_eq!(teed, "earlier\nlater\n");
    std::fs::remove_file(&task.output_path).ok();
}

/// 任务退出前的每个 `Output` 数据块，连接在一起。
fn output_until_exit(rx: &mut tokio::sync::mpsc::UnboundedReceiver<BgEvent>) -> String {
    let mut output = String::new();
    loop {
        match next(rx) {
            BgEvent::Output { chunk, .. } => output.push_str(&chunk),
            BgEvent::Exited { .. } => return output,
            _ => {}
        }
    }
}

#[test]
fn a_pipe_tasks_output_streams_folded_the_way_a_terminal_shows_it() {
    // 后台运行的 curl 或 pip：`\r` 进度条以其最终状态到达管理器和完成通知
    // 一次，颜色转义序列从不出现——而 tee 文件按原样保留该流
    //（docs/tools/interactive-shell.md）。
    let (reg, mut rx) = registry();
    let task = reg
            .launch_from(
                r"printf 'get\n'; for p in 10 60 100; do printf '\r%3d%%' $p; done; printf '\n\033[1mok\033[0m\n'",
                None,
                true,
                None,
            )
            .expect("launches");
    assert_eq!(output_until_exit(&mut rx), "get\n100%\nok\n");
    let teed = std::fs::read_to_string(&task.output_path).expect("tee file");
    assert!(
        teed.contains("\r 10%"),
        "the file is the raw stream: {teed:?}"
    );
    std::fs::remove_file(&task.output_path).ok();
}

#[test]
fn a_pipe_tasks_unfinished_last_line_arrives_at_the_exit() {
    let (reg, mut rx) = registry();
    let task = reg
        .launch_from(r"printf 'a\n 50%%\r 99%%'", None, true, None)
        .expect("launches");
    assert_eq!(output_until_exit(&mut rx), "a\n 99%");
    std::fs::remove_file(&task.output_path).ok();
}

#[test]
fn an_adopted_commands_replay_and_the_rest_fold_as_one_stream() {
    // 进度条中途按 Ctrl+B：前台运行器已将该行读到 40% 帧处，
    // 管道仍在传输其余部分——后台流只显示该行一次，且是完成态。
    let (reg, mut rx) = registry();
    let mut cmd = Command::new("sh");
    cmd.arg("-c")
        .arg(r"sleep 0.2; printf '\r100%%\n'")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd.spawn().expect("spawns");
    let (chunk_tx, chunk_rx) = mpsc::channel::<Vec<u8>>();
    if let Some(pipe) = child.stdout.take() {
        let tx = chunk_tx.clone();
        std::thread::spawn(move || drain_pipe(pipe, &tx));
    }
    drop(chunk_tx);
    let task = reg.adopt(
        "fetch",
        None,
        false,
        child,
        chunk_rx,
        b"get\n 10%\r 40%".to_vec(),
    );
    assert_eq!(output_until_exit(&mut rx), "get\n100%\n");
    std::fs::remove_file(&task.output_path).ok();
}

// --- TTY 会话（docs/tools/interactive-shell.md）---

use crate::pty::keys::{encode, parse_input};
use crate::pty::report::{Status, Waiting};
use crate::pty::session::WaitEnd;
use crate::pty::settle::{Settle, WaitKind};

const LONG: Duration = Duration::from_secs(10);

fn never() -> bool {
    false
}

/// 将 `input`（`bash_session` 记法）输入到会话 `id`。
fn type_into(reg: &BackgroundRegistry, id: &str, input: &str) {
    let io = reg.session(id).expect("a running session").io;
    let chunks = encode(&parse_input(input), io.modes());
    reg.send_input(id, chunks).expect("types");
}

/// 排空 `window` 内到达的每个事件。
fn drain(rx: &mut tokio::sync::mpsc::UnboundedReceiver<BgEvent>, window: Duration) -> Vec<BgEvent> {
    let deadline = std::time::Instant::now() + window;
    let mut events = Vec::new();
    while std::time::Instant::now() < deadline {
        match rx.try_recv() {
            Ok(event) => events.push(event),
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    events
}

#[cfg(unix)]
#[test]
fn a_tty_session_answered_and_finished_inside_its_calls_is_never_announced() {
    // 一个提示符的完整生命周期，如同 `bash` + `bash_session` 驱动它的方式：
    // 启动、在提示符处稳定、输入答案、看到退出。
    // 没有任何东西活得比调用更久，因此事件循环从未听说它。
    let (reg, mut rx) = registry();
    let launch = reg
        .launch_tty("printf 'Name? '; read n; echo \"hi $n\"", None, None, false)
        .expect("launches");
    let (task, io) = (launch.task, launch.io);
    let end = io.wait(
        WaitKind::Launch,
        io.origin_mark(),
        LONG,
        &never,
        &never,
        &mut |_, _| {},
    );
    assert_eq!(end, WaitEnd::Settled(Settle::Prompt));
    assert_eq!(
        io.look(
            &task.id,
            Status::Running {
                waiting: Waiting::Input
            }
        ),
        format!("Running (session {}, waiting for input)\nName?", task.id)
    );
    assert_eq!(io.end_wait(), None);

    let since = io.begin_wait();
    type_into(&reg, &task.id, "World\n");
    let end = io.wait(WaitKind::Input, since, LONG, &never, &never, &mut |_, _| {});
    assert_eq!(end, WaitEnd::Settled(Settle::Exited));
    let code = io.exit().expect("finished");
    assert_eq!(
        io.look(&task.id, Status::Exited(code)),
        "Exit code: 0\nName? World\nhi World"
    );
    let observed = io.end_wait().expect("this call finalizes");
    assert!(observed);
    reg.finalize(&task.id, observed);
    assert!(reg.session(&task.id).is_none(), "the task is gone");
    assert!(
        drain(&mut rx, Duration::from_millis(200)).is_empty(),
        "never announced, so never reported"
    );
}

#[cfg(unix)]
#[test]
fn a_background_session_that_stops_to_ask_is_reported_once() {
    // 无人等待的会话停在问题处时会说明（docs/tools/bash-tools.md）；
    // 只打印一行日志的会话则不会。
    let (reg, mut rx) = registry();
    let asking = reg
        .launch_tty(
            "printf 'Port 3000 is in use. Use another? (Y/n) '; read answer; sleep 30",
            None,
            None,
            true,
        )
        .expect("launches")
        .task;
    let logging = reg
        .launch_tty("echo 'listening on :3000'; sleep 30", None, None, true)
        .expect("launches")
        .task;
    let events = drain(&mut rx, WAITING_NOTICE_QUIET + Duration::from_secs(2));
    let waiting: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            BgEvent::Waiting { id } => Some(id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(waiting, [asking.id.as_str()], "{events:?}");
    reg.kill(&asking.id);
    reg.kill(&logging.id);
}

/// `gh run watch` 的替身：备用屏幕，每次长时间等待后重绘，
/// 终端保持整行读取——不读取按键。它的等待是对管道的一次定时读取，
/// 阻塞在 `pselect6` 中，内核探测无法将其与在终端上的等待区分开。
#[cfg(unix)]
const DISPLAY_LOOP: &str = "printf '\\033[?1049h'; while :; do \
        printf '\\033[H\\033[JRefreshing run status every 30 seconds. Press Ctrl+C to quit.\\n\\n\
        * v0.7.0 Release\\n'; read -t 30 -u 3 _ 3< <(sleep 60); done";

/// 同一屏幕叠加菜单：程序在终端本身上等待按键，终端以逐键方式持有。
const MENU_LOOP: &str = "stty -icanon -echo; printf '\\033[?1049h'; while :; do \
        printf '\\033[H\\033[JRefreshing run status every 30 seconds. Press Ctrl+C to quit.\\n\\n\
        * v0.7.0 Release\\n'; read -s -n 1 -t 30 _; done";

#[cfg(unix)]
#[test]
fn a_background_display_that_reads_whole_lines_is_never_told_of() {
    // 保持行模式的显示内容不读取任何按键：模型不会被告知问题——
    // 而同一屏幕若叠加逐键读取的程序，则仍是要告知的
    //（docs/tools/bash-tools.md）。以逐键方式持有终端但在管道上等待的
    // 显示内容同样不提出任何问题：它的等待从其内存读出，不在任何
    // 终端上（`pty::probe`）。只有 Linux 允许探测读取该信息；在其他平台上
    // 仅由屏幕决定，而逐键持有的屏幕就是提出问题的屏幕
    //（docs/tools/interactive-shell.md *Limits*）。
    let (reg, mut rx) = registry();
    let display = reg
        .launch_tty(DISPLAY_LOOP, None, None, true)
        .expect("launches")
        .task;
    #[cfg(target_os = "linux")]
    let raw_display = reg
        .launch_tty(
            &format!("stty -icanon -echo; {DISPLAY_LOOP}"),
            None,
            None,
            true,
        )
        .expect("launches")
        .task;
    let menu = reg
        .launch_tty(MENU_LOOP, None, None, true)
        .expect("launches")
        .task;
    let events = drain(&mut rx, WAITING_NOTICE_QUIET + Duration::from_secs(2));
    let waiting: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            BgEvent::Waiting { id } => Some(id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(waiting, [menu.id.as_str()], "{events:?}");
    assert_ne!(display.id, menu.id);
    #[cfg(target_os = "linux")]
    assert_ne!(raw_display.id, menu.id);
    reg.kill_all();
}

#[cfg(unix)]
#[test]
fn announcing_a_session_that_outlived_its_call_lists_it_with_its_screen() {
    let (reg, mut rx) = registry();
    let launch = reg
        .launch_tty(
            "printf 'ready> '; sleep 30",
            Some("wait".into()),
            None,
            false,
        )
        .expect("launches");
    let (task, io) = (launch.task, launch.io);
    let _ = io.wait(
        WaitKind::Launch,
        io.origin_mark(),
        LONG,
        &never,
        &never,
        &mut |_, _| {},
    );
    let _ = io.end_wait();
    assert!(drain(&mut rx, Duration::from_millis(100)).is_empty());
    reg.announce(&task.id);
    let events = drain(&mut rx, Duration::from_millis(200));
    assert!(
        matches!(&events[0], BgEvent::Started { id, from_model: true, .. } if *id == task.id),
        "{events:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, BgEvent::Screen { text, .. } if text == "ready>")),
        "the screen as it stands: {events:?}"
    );
    reg.announce(&task.id);
    assert!(
        drain(&mut rx, Duration::from_millis(100)).is_empty(),
        "announced once"
    );
    reg.kill(&task.id);
    let events = drain(&mut rx, Duration::from_secs(2));
    assert!(
        events.iter().any(|e| matches!(
            e,
            BgEvent::Exited {
                killed: true,
                observed: false,
                ..
            }
        )),
        "{events:?}"
    );
}

#[cfg(unix)]
#[test]
fn an_exit_a_waiting_call_reports_is_announced_as_observed() {
    let (reg, mut rx) = registry();
    let launch = reg
        .launch_tty("read line; echo got-$line", None, None, true)
        .expect("launches");
    let (task, io) = (launch.task, launch.io);
    let since = io.begin_wait();
    type_into(&reg, &task.id, "x\n");
    let end = io.wait(WaitKind::Input, since, LONG, &never, &never, &mut |_, _| {});
    assert_eq!(end, WaitEnd::Settled(Settle::Exited));
    let _ = io.look(&task.id, Status::Exited(io.exit().flatten()));
    let observed = io.end_wait().expect("the call finalizes");
    reg.finalize(&task.id, observed);
    let events = drain(&mut rx, Duration::from_millis(300));
    assert!(
        events.iter().any(|e| matches!(
            e,
            BgEvent::Exited {
                observed: true,
                code: Some(0),
                ..
            }
        )),
        "{events:?}"
    );
}

#[cfg(unix)]
#[test]
fn a_session_nobody_waits_on_reports_its_exit_unobserved() {
    let (reg, mut rx) = registry();
    reg.launch_tty("sleep 0.2; echo done", None, None, true)
        .expect("launches");
    let events = drain(&mut rx, Duration::from_secs(2));
    assert!(
        events.iter().any(|e| matches!(
            e,
            BgEvent::Exited {
                observed: false,
                code: Some(0),
                ..
            }
        )),
        "{events:?}"
    );
}

/// 将 `command` 作为已通告的管道任务启动，并等待没有调用报告过的退出——
/// 即后台 shell 自行完成时发送的内容。
#[cfg(unix)]
fn exited_unread(command: &str) -> (BackgroundRegistry, String) {
    exited_unread_from(command, None)
}

/// 对 `agent` 启动的 shell 的 [`exited_unread`]（`None`：主代理）。
#[cfg(unix)]
fn exited_unread_from(command: &str, agent: Option<&str>) -> (BackgroundRegistry, String) {
    let (reg, mut rx) = registry();
    let origin = agent.map(|agent| BgOrigin {
        agent_id: agent.to_string(),
        agent_type: "general-purpose".to_string(),
    });
    let task = reg
        .launch_from(command, None, true, origin)
        .expect("launches");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        match rx.try_recv() {
            Ok(BgEvent::Exited {
                id,
                observed: false,
                ..
            }) if id == task.id => return (reg, id),
            Ok(_) => {}
            Err(_) => {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the task never exited"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn a_companion_call_claims_an_exit_before_its_note_is_posted() {
    // `bashsend` 进入一个刚刚结束的会话背后的竞态：它在模型撰写调用时
    // 退出了，因此没有便笺到达模型。该调用自行报告退出——命令自模型上次
    // 查看以来打印的内容，位于其退出码之下——而本会说同样内容的便笺
    // 不再欠（每次退出一条通知，docs/tools/bash-tools.md）。
    let (reg, id) = exited_unread("echo removed");
    let exit = reg.claim_exit(&id, None).expect("an exit no call reported");
    assert_eq!(exit.code, Some(0));
    assert!(!exit.killed);
    let report = exit
        .io
        .look(&id, crate::pty::report::Status::Exited(exit.code));
    assert!(report.starts_with("Exit code: 0"), "{report}");
    assert!(report.contains("removed"), "{report}");
    assert_eq!(
        reg.post_exit_notice(&id, "[background] note".into(), true),
        None,
        "the model has it from the call: no note is owed"
    );
    assert!(reg.take_pending_notices().is_empty());
    assert!(reg.claim_exit(&id, None).is_none(), "reported once");
}

#[cfg(unix)]
#[test]
fn a_claim_takes_a_posted_exit_note_back_unread() {
    let (reg, id) = exited_unread("echo removed");
    let seq = reg
        .post_exit_notice(&id, "[background] note".into(), true)
        .expect("owed: nothing reported the exit");
    assert!(reg.claim_exit(&id, None).is_some());
    assert!(reg.take_pending_notices().is_empty(), "off the board");
    assert!(reg.take_retracted(seq), "and its held cell is not owed");
}

#[cfg(unix)]
#[test]
fn an_exit_whose_note_a_model_read_is_not_claimed() {
    let (reg, id) = exited_unread("echo removed");
    let seq = reg
        .post_exit_notice(&id, "[background] note".into(), true)
        .expect("owed");
    let read: Vec<u64> = reg
        .take_pending_notices()
        .into_iter()
        .map(|note| note.seq)
        .collect();
    assert_eq!(read, [seq]);
    assert!(
        reg.claim_exit(&id, None).is_none(),
        "the model already read what a report would say"
    );
}

#[cfg(unix)]
#[test]
fn only_the_lead_claims_an_exit_whose_note_is_on_its_board() {
    // 通知板属于主代理：子代理的调用即使引用了主代理的会话——
    // 它不知怎么得知了该 id——也绝不能收回便笺，
    // 否则主代理就永远听不到自己的命令是如何结束的。
    let (reg, id) = exited_unread("echo removed");
    assert!(
        reg.claim_exit(&id, Some("a1")).is_none(),
        "a subagent cannot claim the lead's unposted exit"
    );
    let seq = reg
        .post_exit_notice(&id, "[background] note".into(), true)
        .expect("still owed to the lead");
    assert!(
        reg.claim_exit(&id, Some("a1")).is_none(),
        "nor its posted note"
    );
    assert!(reg.claim_exit(&id, None).is_some(), "the lead can");
    assert!(reg.take_retracted(seq));
}

#[cfg(unix)]
#[test]
fn a_subagents_unposted_exit_is_its_own_to_claim() {
    // 它的便笺是送往该代理自己的队列的：主代理若先拿走该退出，
    // 会让该代理永远听不到它。
    let (reg, id) = exited_unread_from("echo removed", Some("a1"));
    assert!(reg.claim_exit(&id, None).is_none(), "not the lead's");
    assert!(reg.claim_exit(&id, Some("a2")).is_none(), "nor another's");
    assert!(reg.claim_exit(&id, Some("a1")).is_some(), "its launcher's");
}

#[test]
fn a_look_takes_back_the_waiting_notes_of_its_own_session() {
    // 查看过会话的调用已向模型展示它当时所问的内容：
    // 仍留在通知板上的 `… is waiting for input` 便笺只会在答案之后
    // 才到达模型（docs/tools/bash-tools.md）。
    let (reg, _rx) = registry();
    let mine = reg
        .post_waiting_notice("b1", "[background] b1 waits".into(), true)
        .expect("posted");
    let other = reg
        .post_waiting_notice("b2", "[background] b2 waits".into(), true)
        .expect("posted");
    reg.retract_shell_notices("b1", None);
    let left: Vec<u64> = reg
        .take_pending_notices()
        .into_iter()
        .map(|note| note.seq)
        .collect();
    assert_eq!(left, [other], "only its own session's notes");
    assert!(reg.take_retracted(mine));
    assert!(!reg.take_retracted(other));
}

#[test]
fn a_subagents_look_leaves_the_leads_waiting_note() {
    // 通知板上的便笺属于主代理：查看过主代理会话的子代理看到了提示符，
    // 但主代理还没有。
    let (reg, _rx) = registry();
    let seq = reg
        .post_waiting_notice("b1", "[background] b1 waits".into(), true)
        .expect("posted");
    reg.retract_shell_notices("b1", Some("a1"));
    assert!(!reg.take_retracted(seq), "still the lead's to read");
    assert_eq!(reg.take_pending_notices().len(), 1);
}

#[cfg(unix)]
#[test]
fn an_exit_nobody_will_report_is_forgotten() {
    // `/clear` 在其退出到达前清扫了该 shell：循环不欠任何便笺，
    // 因此注册表绝不能为永远不会到来的认领而保留该会话的输出。
    let (reg, id) = exited_unread("echo swept");
    reg.forget_exit(&id);
    assert!(reg.claim_exit(&id, None).is_none());
}

#[cfg(unix)]
#[test]
fn a_pipe_task_takes_no_typing_but_does_take_ctrl_c() {
    let (reg, mut rx) = registry();
    let task = reg.launch("sleep 30", None, true).expect("launches");
    let err = reg
        .send_input(&task.id, encode(&parse_input("y\n"), Default::default()))
        .unwrap_err();
    assert!(err.contains("runs on a pipe"), "{err}");
    assert!(
        err.contains("bashkill"),
        "what the model can do instead: {err}"
    );
    // 先让子进程完成 `setsid`：在它领导自己的进程组之前，
    // 组信号没有可到达的组（模型的 `<C-c>` 在启动后很久才来；
    // 测试的则立刻就来）。
    std::thread::sleep(Duration::from_millis(300));
    let start = std::time::Instant::now();
    reg.interrupt(&task.id);
    let events = drain(&mut rx, Duration::from_secs(2));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, BgEvent::Exited { killed: false, .. })),
        "SIGINT ends it without counting as a user stop: {events:?}"
    );
    assert!(start.elapsed() < Duration::from_secs(5));
    std::fs::remove_file(&task.output_path).ok();
}

#[cfg(unix)]
#[test]
fn a_session_answers_the_terminal_queries_its_program_sends() {
    // raw 模式的程序询问光标位置并等待答案——只有终端
    //（此处是会话的屏幕）才能给出。
    if std::process::Command::new("python3")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let (reg, _rx) = registry();
    let launch = reg
        .launch_tty(
            "python3 -c 'import os,sys,tty,termios\n\
                 fd=sys.stdin.fileno(); old=termios.tcgetattr(fd); tty.setraw(fd)\n\
                 os.write(1,b\"ab\\x1b[6n\"); r=b\"\"\n\
                 while not r.endswith(b\"R\"): r+=os.read(fd,1)\n\
                 termios.tcsetattr(fd,termios.TCSADRAIN,old); print(\"\\nreply\", r[2:].decode())'",
            None,
            None,
            false,
        )
        .expect("launches");
    let (task, io) = (launch.task, launch.io);
    let end = io.wait(
        WaitKind::Launch,
        io.origin_mark(),
        LONG,
        &never,
        &never,
        &mut |_, _| {},
    );
    assert_eq!(end, WaitEnd::Settled(Settle::Exited));
    let look = io.look(&task.id, Status::Exited(io.exit().flatten()));
    assert!(look.contains("reply 1;3R"), "{look}");
    if let Some(observed) = io.end_wait() {
        reg.finalize(&task.id, observed);
    }
}

#[cfg(unix)]
#[test]
fn a_tty_sessions_interim_file_holds_readable_text() {
    let (reg, _rx) = registry();
    let launch = reg
        .launch_tty(
            "printf '\\033[31mred\\033[0m 10%%\\r100%%\\r\\ndone\\r\\n'",
            None,
            None,
            false,
        )
        .expect("launches");
    let (task, io) = (launch.task, launch.io);
    let _ = io.wait(
        WaitKind::Launch,
        io.origin_mark(),
        LONG,
        &never,
        &never,
        &mut |_, _| {},
    );
    if let Some(observed) = io.end_wait() {
        reg.finalize(&task.id, observed);
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let text = std::fs::read_to_string(&task.output_path).unwrap_or_default();
        if text.contains("done") {
            // `red 10%` 被 `100%` 从第 1 列覆盖后读作 `100%10%`——
            // 颜色码已去除，回车符已应用。
            assert_eq!(text, "100%10%\ndone\n");
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the file fills: {text:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    std::fs::remove_file(&task.output_path).ok();
}

#[cfg(unix)]
#[test]
fn the_tty_session_cap_refuses_one_more_and_names_the_running_ones() {
    let (reg, _rx) = registry();
    for _ in 0..MAX_TTY_SESSIONS {
        reg.launch_tty("sleep 30", None, None, true)
            .expect("launches");
    }
    let Err(TtyLaunchError::Refused(err)) = reg.launch_tty("sleep 30", None, None, true) else {
        panic!("one too many is refused");
    };
    assert!(err.contains("already running"), "{err}");
    assert!(
        err.contains("(sleep 30)"),
        "the running ones are listed: {err}"
    );
    assert!(
        err.contains("bashkill"),
        "the tool that frees one, so the model can act on it: {err}"
    );
    assert!(
        reg.launch("sleep 0", None, true).is_ok(),
        "a background pipe task is not a session and is not capped"
    );
    reg.kill_all();
}

#[cfg(unix)]
#[test]
fn a_command_still_inside_its_call_is_not_counted_against_the_cap() {
    // 每条命令都在终端中运行（docs/tools/bash-tools.md）：一批子代理的
    // 普通命令，每条仍在自己的调用内，绝不能因为它们并不是会话而被拒绝。
    let (reg, _rx) = registry();
    let mut launches = Vec::new();
    for _ in 0..MAX_TTY_SESSIONS {
        launches.push(
            reg.launch_tty("sleep 30", None, None, false)
                .expect("launches"),
        );
    }
    assert!(
        reg.launch_tty("sleep 30", None, None, true).is_ok(),
        "none of them has outlived its call"
    );
    reg.kill_all();
    drop(launches);
}

#[cfg(unix)]
#[test]
fn a_tty_sessions_line_mode_is_read_off_its_terminal() {
    let (reg, _rx) = registry();
    let launch = reg
        .launch_tty("printf 'x? '; read x", None, None, true)
        .expect("launches");
    let (task, io) = (launch.task, launch.io);
    let _ = io.wait(
        WaitKind::Launch,
        io.origin_mark(),
        LONG,
        &never,
        &never,
        &mut |_, _| {},
    );
    assert_eq!(
        reg.line_mode(&task.id),
        Some(crate::pty::spawn::LineMode {
            canonical: true,
            echo: true,
            processed_output: true,
        })
    );
    let pipe = reg.launch("sleep 30", None, true).expect("launches");
    assert_eq!(reg.line_mode(&pipe.id), None, "a pipe has no terminal");
    assert_eq!(reg.line_mode("bnope"), None);
    reg.kill_all();
}

#[cfg(unix)]
#[test]
fn each_key_goes_once_a_slow_program_has_read_the_last() {
    // 在一个对每个键花 50 ms 的程序上观察到：固定间隔 20 ms 的按键
    // 会有两三个落入同一次读取，它将其当作没有按键。这里的每次读取
    // 都在上一次之后 100 ms 到来，且必须恰好包含一个键。
    use crate::pty::keys::{InputChunk, Pace};
    let (reg, _rx) = registry();
    let launch = reg
        .launch_tty(
            "stty -icanon -echo; echo ready; for i in 1 2 3 4 5; do \
                 n=$(dd bs=64 count=1 2>/dev/null | wc -c); printf '%s ' $n; sleep 0.1; \
                 done; echo done",
            None,
            None,
            false,
        )
        .expect("launches");
    let (task, io) = (launch.task, launch.io);
    let _ = io.wait(
        WaitKind::Launch,
        io.origin_mark(),
        LONG,
        &never,
        &never,
        &mut |_, _| {},
    );
    let since = io.begin_wait();
    let chunks = ["a", "b", "c", "d", "e"]
        .iter()
        .enumerate()
        .map(|(i, key)| InputChunk {
            bytes: key.as_bytes().to_vec(),
            then: if i == 4 { Pace::Last } else { Pace::Read },
        })
        .collect();
    reg.send_input(&task.id, chunks).expect("types");
    let end = io.wait(WaitKind::Input, since, LONG, &never, &never, &mut |_, _| {});
    assert_eq!(end, WaitEnd::Settled(Settle::Exited));
    let report = io.look(&task.id, Status::Exited(io.exit().flatten()));
    assert!(report.contains("1 1 1 1 1 done"), "{report}");
    reg.kill_all();
}

#[cfg(target_os = "linux")]
#[test]
fn a_sessions_reader_is_its_terminals_foreground_program() {
    use crate::pty::keys::Reader;
    let (reg, _rx) = registry();
    let shell = reg
        .launch_tty("exec bash --norc --noprofile -i", None, None, false)
        .expect("launches");
    let program = reg
        .launch_tty("echo ready; cat", None, None, false)
        .expect("launches");
    for launch in [&shell, &program] {
        let _ = launch.io.wait(
            WaitKind::Launch,
            launch.io.origin_mark(),
            LONG,
            &never,
            &never,
            &mut |_, _| {},
        );
    }
    assert_eq!(reg.reader(&shell.task.id), Reader::Shell);
    assert_eq!(reg.reader(&program.task.id), Reader::Program);
    assert_eq!(reg.reader("bnope"), Reader::Unknown);
    reg.kill_all();
}

#[cfg(unix)]
#[test]
fn a_relay_holding_the_terminal_raw_makes_no_pause_a_prompt() {
    // sudo（ssh、`docker run -it`）在其命令运行的整个期间将终端保持
    // raw——输出处理也关闭：命令两行之间的停顿仍然只是停顿。
    let (reg, _rx) = registry();
    let launch = reg
        .launch_tty(
            "stty raw -echo; printf 'working\\r\\n'; sleep 0.8; \
                 printf 'still working\\r\\n'; sleep 0.8; printf 'done\\r\\n'",
            None,
            None,
            false,
        )
        .expect("launches");
    let (task, io) = (launch.task, launch.io);
    let end = io.wait(
        WaitKind::Launch,
        io.origin_mark(),
        LONG,
        &never,
        &never,
        &mut |_, _| {},
    );
    assert_eq!(end, WaitEnd::Settled(Settle::Exited));
    if let Some(observed) = io.end_wait() {
        reg.finalize(&task.id, observed);
    }
    reg.kill_all();
}

#[cfg(target_os = "linux")]
#[test]
fn a_picker_reading_its_terminal_waits_however_its_line_animated() {
    // 在询问前对行做过动画的选择器有着进度条的屏幕——但内核看到它
    // 阻塞在读取终端上（`pty::probe`），而后者才是算数的依据；
    // 向其中输入后，它会重绘并再次等待。仅限 Linux：其他地方没有探测，
    // 只能依靠进度条的屏幕（docs/tools/interactive-shell.md *Limits*）。
    let (reg, _rx) = registry();
    let launch = reg
        .launch_tty(
            "stty -icanon -echo; printf 'Pick: Apple'; sleep 0.2; \
                 printf '\\rPick: Banana'; sleep 0.2; printf '\\rPick: Cherry'; \
                 dd bs=1 count=1 >/dev/null 2>&1; printf '\\rPick: Durian'; \
                 dd bs=1 count=1 >/dev/null 2>&1; sleep 30",
            None,
            None,
            false,
        )
        .expect("launches");
    let (task, io) = (launch.task, launch.io);
    let deadline = std::time::Instant::now() + LONG;
    while !io.screen_text().unwrap_or_default().contains("Cherry") {
        assert!(std::time::Instant::now() < deadline, "the picker drew");
        std::thread::sleep(Duration::from_millis(20));
    }
    let since = io.begin_wait();
    std::thread::sleep(crate::pty::settle::PROMPT_QUIET + Duration::from_millis(300));
    assert!(
        io.waiting(WaitKind::Input, io.origin_mark()),
        "a program reading its terminal is waiting, its line animated or not"
    );
    type_into(&reg, &task.id, "x");
    let started = std::time::Instant::now();
    let end = io.wait(WaitKind::Input, since, LONG, &never, &never, &mut |_, _| {});
    assert_eq!(end, WaitEnd::Settled(Settle::Prompt));
    assert!(
        started.elapsed() < crate::pty::settle::LINE_QUIET,
        "{:?}",
        started.elapsed()
    );
    let _ = io.end_wait();
    let _ = io.end_wait();
    reg.kill_all();
}

#[cfg(unix)]
#[test]
fn a_menu_in_raw_mode_settles_as_waiting_for_input() {
    // 方向键菜单将光标留在新行的开头——按光标规则不算提示符——
    // 但它逐键读取，监视线程从终端读出这一点
    //（`pty::spawn::line_mode`），且内核看到它阻塞在该读取中（`pty::probe`）。
    let (reg, _rx) = registry();
    let launch = reg
        .launch_tty(
            "stty -icanon -echo; printf 'pick one\\r\\n> a\\r\\n  b\\r\\n'; \
                 dd bs=1 count=1 >/dev/null 2>&1; sleep 30",
            None,
            None,
            false,
        )
        .expect("launches");
    let (task, io) = (launch.task, launch.io);
    let started = std::time::Instant::now();
    let end = io.wait(
        WaitKind::Launch,
        io.origin_mark(),
        LONG,
        &never,
        &never,
        &mut |_, _| {},
    );
    assert_eq!(end, WaitEnd::Settled(Settle::Prompt));
    assert!(
        started.elapsed() < crate::pty::settle::LINE_QUIET,
        "a prompt, not the line-quiet fallback: {:?}",
        started.elapsed()
    );
    if let Some(observed) = io.end_wait() {
        reg.finalize(&task.id, observed);
    }
    reg.kill_all();
}
