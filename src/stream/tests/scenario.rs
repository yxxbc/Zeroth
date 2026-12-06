//! 场景表：一段 prompt 究竟会让 dummy 演哪一出。

use super::super::dummy::scenario::{Cue, Play, SCENARIOS, Scenario, select};
use super::super::dummy::script::HANDOFF;
use super::*;

/// 依次能选中 [`SCENARIOS`] 每一项的 prompt。
///
/// 这张表是把注册表和测试钉在一起的胶水：新增一出戏却忘了配例子，
/// [`every_scenario_is_reachable_by_its_example`] 会因为长度不等而失败；
/// 例子被*更靠前*的记录抢走——旧的手写 `if`/`else` 链曾掩盖这种情况——则
/// 会在名字比对时暴露。
const EXAMPLES: &[&str] = &[
    "launch a subagent that needs permission",
    "ask me some questions",
    "auto permission demo",
    "parallel permission demo",
    "staggered permission demo",
    "permission demo",
    crate::context::SUMMARIZATION_PROMPT,
    "hook demo: block my prompt",
    "show me the hooks demo",
    "send an agent a follow-up",
    "launch a subagent that streams a table",
    "show me a table",
    "stream some markdown to me",
    "call agents for weather",
    "run three pings in parallel",
    "show me a diff",
    "demo the todo tool and finish every task",
    "demo the todo tool i want to see how it works",
    "load a skill for me",
    "refresh the package databases with pacman",
    "run an interactive installer",
    "explore the project for me",
    "hello there",
];

/// 全套句柄（权限闸门、ask 闸门、子代理注册表）都挂上时，`prompt` 选出
/// 哪一出——也就是应用的默认姿态。
fn with_everything(prompt: &str) -> &'static str {
    select(&Cue::new(prompt, 0), true, true, true).name
}

/// 一个句柄都不挂时（`turn_events` 走的路），`prompt` 选出哪一出。
/// gated、asked 和 agent 演示在这条路上都够不着。
fn bare(prompt: &str) -> &'static str {
    select(&Cue::new(prompt, 0), false, false, false).name
}

/// 按名字从注册表里取记录。
fn scenario_named(name: &str) -> &'static Scenario {
    SCENARIOS
        .iter()
        .find(|entry| entry.name == name)
        .unwrap_or_else(|| panic!("scenario {name:?} is missing from the registry"))
}

/// 取一条脚本演示的剧本函数。
fn script_of(name: &str) -> fn(&Cue) -> Vec<StreamEvent> {
    match scenario_named(name).play {
        Play::Script(script) => script,
        _ => panic!("{name} carries no script"),
    }
}

/// 用 `prompt` 和 `images` 张图片跑一遍 `name` 的剧本。
fn play(name: &str, prompt: &str, images: usize) -> Vec<StreamEvent> {
    script_of(name)(&Cue::new(prompt, images))
}

/// 所有 `ToolScreen` 的实时帧；顺带钉住“没有任何东西被折叠”这一前提。
fn live_frames(events: &[StreamEvent]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::ToolScreen { settled, live, .. } => {
                assert!(
                    settled.is_empty(),
                    "the demo keeps everything in reach: {settled:?}"
                );
                Some(live.as_str())
            }
            _ => None,
        })
        .collect()
}

/// 所有 `ToolEnd` 的输出；顺带钉住每一步都成功。
fn successful_outputs(events: &[StreamEvent]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::ToolEnd { output, ok, .. } => {
                assert!(ok, "the demo succeeded: {output}");
                Some(output.as_str())
            }
            _ => None,
        })
        .collect()
}

fn count_batches(events: &[StreamEvent]) -> Vec<usize> {
    events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::ToolBatch(calls) => Some(calls.len()),
            _ => None,
        })
        .collect()
}

#[test]
fn every_scenario_is_reachable_by_its_example() {
    // 表是有序的，一条 cue 可能落进“是它超集”的更早记录——"staggered
    // permission demo" 就同时含有 "permission"。所以每条记录自己的例子必须
    // 选中*它*：将来被遮住的场景在这里报错，而不是悄无声息地再也演不到。
    assert_eq!(
        SCENARIOS.len(),
        EXAMPLES.len(),
        "each scenario needs an example prompt that selects it"
    );
    for (scenario, example) in SCENARIOS.iter().zip(EXAMPLES) {
        assert_eq!(
            with_everything(example),
            scenario.name,
            "example {:?} does not select {}",
            example,
            scenario.name
        );
    }
}

#[test]
fn scenario_names_are_unique() {
    // 名字是注册表的键：文档、本文件、冒烟 prompt 都用它。重名会让上面的
    // 可达性测试照样通过，运行时却演错记录。
    let mut seen: Vec<&str> = SCENARIOS.iter().map(|entry| entry.name).collect();
    let total = seen.len();
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(seen.len(), total, "duplicate name among {seen:?}");
}

#[test]
fn selection_always_resolves_to_a_scenario() {
    // `select` 是全函数：末尾那条兜底记录接住一切，prompt 不会落到注册表
    // 之外。（空串是最极端的输入。）
    for prompt in ["", "hello there", "!@#$", "tell me about compaction"] {
        let chosen = bare(prompt);
        assert!(
            SCENARIOS.iter().any(|entry| entry.name == chosen),
            "{prompt:?} selected something outside the registry"
        );
    }
}

#[test]
fn the_last_scenario_really_catches_everything() {
    // `select` 用“没有匹配就取最后一条”收尾，`turn_events` 又把 gated 分支
    // 视为不可达。两点都押在表尾记录的性质上，而调用点看不出来：它的 cue
    // 匹配**一切**，并且它是 `Script`，所以没挂闸门的会话也能演。
    //
    // 兜底会掩盖第一点——把 cue 收窄后 `select` 仍返回它，只是对它本该拒绝的
    // prompt 也返回，别的测试依旧全绿。于是两条性质都在这里断言，坏掉哪条
    // 都能直接读到原因。
    let catch_all = SCENARIOS.last().expect("the registry is never empty");
    for prompt in [
        "",
        "hello there",
        "!@#$",
        crate::context::SUMMARIZATION_PROMPT,
    ] {
        assert!(
            (catch_all.selects)(&Cue::new(prompt, 0)),
            "the catch-all refused {prompt:?}; select's fallback would answer it anyway"
        );
    }
    assert!(
        matches!(catch_all.play, Play::Script(_)),
        "the catch-all must remain playable without any gate"
    );
}

#[test]
fn a_gated_scenario_is_only_selected_when_a_gate_is_attached() {
    // 权限演示停在一个闸门上，没有闸门就到不了；同一个 prompt 会落到后面的
    // 脚本回合。也正因如此，没有闸门的 `turn_events` 仍能回应*任意* prompt。
    let prompts = [
        "auto permission demo",
        "parallel permission demo",
        "staggered permission demo",
        "permission demo",
    ];
    for prompt in prompts {
        assert!(
            matches!(
                select(&Cue::new(prompt, 0), true, true, true).play,
                Play::Gated(_)
            ),
            "{prompt:?} must reach a gated demo when gates are attached"
        );
        assert!(
            matches!(
                select(&Cue::new(prompt, 0), false, false, false).play,
                Play::Script(_)
            ),
            "{prompt:?} must fall through to a script when no gate is attached"
        );
    }
}

#[test]
fn the_agent_demo_is_only_selected_when_the_registry_is_attached() {
    // 子代理演示沿注册表的通道推流它正在跑的一轮；没有注册表就没处发，于是
    // 选择跳过它，prompt 落到脚本上——和 gated 演示同一个道理。它的 cue 还
    // 提到 "table"，所以落点正是它有意覆盖的表格演示。
    let prompt = "launch a subagent that streams a table";
    assert!(
        matches!(
            select(&Cue::new(prompt, 0), false, false, true).play,
            Play::Agent(_)
        ),
        "{prompt:?} should pick the agent demo while a registry is attached"
    );
    assert_eq!(
        select(&Cue::new(prompt, 0), true, true, false).name,
        "table",
        "without a registry the next matching script takes over"
    );
}

#[test]
fn the_ask_demo_is_only_selected_when_an_ask_gate_is_attached() {
    // ask 演示等在一个 ask 闸门上，没有它就会永远停住，所以选择会跳过它，
    // prompt 落到脚本回合——与上面的权限演示一致。权限闸门对它无关紧要。
    let prompt = "ask me some questions";
    assert!(
        matches!(
            select(&Cue::new(prompt, 0), false, true, false).play,
            Play::Asked(_)
        ),
        "{prompt:?} should pick the ask demo when its gate exists"
    );
    assert!(
        matches!(
            select(&Cue::new(prompt, 0), true, false, false).play,
            Play::Script(_)
        ),
        "{prompt:?} must fall through to a script without an ask gate"
    );
}

#[test]
fn the_cue_matches_words_case_insensitively_but_markers_exactly() {
    // 词 cue（"table"、"agents"）匹配的是小写化后的 prompt，用户大小写怎么
    // 打都行；`/compact` 请求靠精确的行首标记识别——那是机器生成的文本，
    // 模糊匹配会把真正在聊同一话题的问题也劫走。
    let cue = Cue::new("Show Me A TABLE", 0);
    assert!(cue.mentions("table"), "word cues ignore case");
    assert!(!cue.starts_with("Show me"), "marker matching is exact");
    assert!(cue.starts_with("Show Me"));
    assert_eq!(with_everything("SHOW ME A TABLE"), "table");
}

/// 面向用户的脚本演示。`/compact` 和 prompt 拦截不在内：前者的请求由循环
/// 自己拼、从不附图片，后者完全不推流，循环的通知就是全部。
fn user_facing_scripts() -> impl Iterator<Item = (&'static str, fn(&Cue) -> Vec<StreamEvent>)> {
    SCENARIOS.iter().filter_map(|scenario| {
        let name = scenario.name;
        if matches!(name, "compact" | "prompt-block") {
            return None;
        }
        // gated 演示是现场推流的，没有剧本可查。
        match scenario.play {
            Play::Script(script) => Some((name, script)),
            _ => None,
        }
    })
}

#[test]
fn every_user_facing_script_acknowledges_attached_images() {
    // dummy 没有视觉，所以带 Ctrl+V 图片的回合会先确认图片——这是图片通道
    // 真的抵达后端的可见证据。用户能聊到的每个脚本场景都得做到；唯一例外是
    // `/compact` 的总结请求（循环自己拼、从不附图片）。新场景漏了会在这里
    // 失败。
    let mut checked = 0;
    for (name, script) in user_facing_scripts() {
        let events = script(&Cue::new("hello", 2));
        assert!(
            chunk_text(&events).starts_with("Looking at your 2 images. "),
            "{name} ignores the attached images"
        );
        checked += 1;
    }
    assert!(
        checked >= 3,
        "only {checked} scripted scenarios were examined"
    );
}

#[test]
fn every_user_facing_script_hands_the_user_off_to_a_real_model() {
    // dummy 背后没有模型，能补上的只有 `/login` 与 `/model`。用户误入哪一出，
    // 都得把出路说清楚——否则离线首跑就是一条永远不解释自己的死路。
    for (name, script) in user_facing_scripts() {
        let text = chunk_text(&script(&Cue::new("hello", 0)));
        assert!(
            text.trim_end().ends_with(HANDOFF),
            "{name} does not close on the /login → /model hand-off: {text}"
        );
    }
}

#[test]
fn the_download_demo_keeps_its_finished_bars_below_the_moving_ones() {
    // 运行窗口的意义：pacman 那些小库早早跑完，却排在仍在下载的条下面；每帧
    // 替换上一帧，最后的报告由真格式化函数针对最后那屏生成。
    let events = play("download", "refresh the package databases with pacman", 0);
    let frames = live_frames(&events);
    assert!(
        frames.len() >= 12,
        "the bars need to outlast the active span, got {} frames",
        frames.len()
    );
    assert!(
        frames
            .iter()
            .all(|frame| frame.matches(" core ").count() == 1 && frame.lines().count() == 5),
        "every frame shows one row per bar under the heading: {frames:?}"
    );
    let finished_low = frames
        .iter()
        .filter(|frame| {
            let rows: Vec<&str> = frame.lines().collect();
            rows[3].ends_with("100%") && rows[4].ends_with("100%") && !rows[1].ends_with("100%")
        })
        .count();
    assert!(
        finished_low >= 8,
        "finished small bars should sit below the moving ones most of the demo: \
         {finished_low} of {} frames",
        frames.len()
    );
    let final_frame = frames.last().expect("the demo streams frames");
    assert!(
        final_frame.lines().skip(1).all(|row| row.ends_with("100%")),
        "all bars complete: {final_frame}"
    );
    let (report_text, ok) = events
        .iter()
        .find_map(|event| match event {
            StreamEvent::ToolEnd { output, ok, .. } => Some((output.as_str(), *ok)),
            _ => None,
        })
        .expect("the download call resolves");
    assert!(ok);
    assert!(
        report_text.starts_with("Exit code: 0\n") && report_text.contains(final_frame),
        "the output must embed the formatter's last frame: {report_text}"
    );
}

#[test]
fn the_interactive_demo_answers_prompts_through_a_session() {
    // 一次停在提示符上的 `bash` 启动，每个答案都由一个 `bashsend` 敲进去，
    // 最后一个答案让它退出——每个结果都出自真报告格式化函数，所以离线单元
    // 格与线上所见一致。
    use crate::pty::report::{Status, View, Waiting, report};

    let events = play("interactive", "run an interactive installer", 0);
    let starts: Vec<(&str, &str)> = events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::ToolStart {
                name, arguments, ..
            } => Some((name.as_str(), arguments.as_deref().unwrap_or_default())),
            _ => None,
        })
        .collect();
    assert_eq!(starts.len(), 3, "one launch plus two answers: {starts:?}");
    assert_eq!(starts[0].0, "Bash");
    assert!(
        !starts[0].1.contains("tty"),
        "the launch keeps an ordinary terminal: {}",
        starts[0].1
    );
    assert!(starts[1..].iter().all(|(name, _)| *name == "BashSend"));
    assert!(
        starts[1..].iter().all(|(_, args)| args.contains("<Enter>")),
        "answers press Enter by name as the schema teaches: {starts:?}"
    );

    // 每个答案的标题都点名它进入的那条命令——和真执行器识别出会话后改写的
    // 结果相同。
    let titles: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::ToolTitle { title, .. } => Some(title.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        titles,
        ["./configure.sh ← demo⏎", "./configure.sh ← y⏎"],
        "{events:?}"
    );

    // 一轮一次调用，每次都播报——模型先读结果再回答。
    assert_eq!(count_batches(&events), [1, 1, 1]);
    let ends = successful_outputs(&events);
    assert_eq!(ends.len(), 3);
    let lines = |text: &str| View::Lines {
        text: text.to_string(),
        omitted: 0,
        at: String::new(),
    };
    let waiting = Status::Running {
        waiting: Waiting::Input,
    };
    assert_eq!(
        ends[0],
        report("b7x2k9m1q", waiting, &lines("Project name:"))
    );
    assert_eq!(
        ends[1],
        report(
            "b7x2k9m1q",
            waiting,
            &lines("Project name: demo\nInstall into ./demo? [Y/n]")
        )
    );
    assert!(
        ends[2].starts_with("Exit code: 0\n"),
        "exit report: {}",
        ends[2]
    );

    // 最后一个答案的安装进度条按实时单元格逐帧推流：一行一帧地替换，绝不
    // 一帧追加一行。
    let third_call = events
        .iter()
        .enumerate()
        .filter(|(_, event)| matches!(event, StreamEvent::ToolStart { .. }))
        .nth(2)
        .map(|(index, _)| index)
        .expect("a third call exists");
    let frames: Vec<&str> = events[third_call..]
        .iter()
        .take_while(|event| !matches!(event, StreamEvent::ToolEnd { .. }))
        .filter_map(|event| match event {
            StreamEvent::ToolScreen { settled, live, .. } => {
                assert!(settled.is_empty(), "no collapsed rows: {settled:?}");
                Some(live.as_str())
            }
            _ => None,
        })
        .collect();
    assert!(frames.len() >= 3, "the bar must move: {frames:?}");
    assert!(
        frames
            .iter()
            .all(|frame| frame.matches("Installing").count() == 1),
        "one progress row per frame: {frames:?}"
    );
    let last_frame = frames.last().expect("the bar streams frames");
    assert!(
        ends[2].contains(last_frame),
        "the final report embeds the last frame {last_frame:?}: {}",
        ends[2]
    );
}

#[test]
fn the_explore_demo_reads_its_way_in_and_then_runs_one_command() {
    // 折叠的读/搜组离线演示：列一次目录、想一下、并行搜索加两次读，最后跑
    // 一条真干活的命令。最后一个调用之前的每个调用都归组，彼此之间一言不发，
    // 所以组横跨三轮；最后一个不是读，它关掉组并独占一个单元格。
    let events = play("explore", "explore the project for me", 0);
    let starts: Vec<(&str, &str)> = events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::ToolStart { name, args, .. } => Some((name.as_str(), args.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        starts,
        [
            ("Bash", "ls -la"),
            ("Bash", "grep -rn 'card()' ."),
            ("Read", "about.py"),
            ("Bash", "head -n 20 README.md"),
            ("Bash", "python3 about.py"),
        ]
    );
    let is_read =
        |name: &str, args: &str| name == "Read" || crate::read_only::read_kind(args).is_some();
    let (closer, grouped) = starts.split_last().expect("the demo makes calls");
    assert!(
        grouped.iter().all(|(name, args)| is_read(name, args)),
        "every earlier call belongs to the read group: {grouped:?}"
    );
    assert!(
        !is_read(closer.0, closer.1),
        "the final call closes the group: {closer:?}"
    );
    assert_eq!(count_batches(&events), [1, 3, 1]);

    // 第一次调用到最后一次之间没有一句话，所以没有东西提前关闭组；模型会在
    // 前两轮之间思考，那个念头在仍开着的组里定案。
    let first_batch = events
        .iter()
        .position(|event| matches!(event, StreamEvent::ToolBatch(_)))
        .expect("a batch exists");
    let final_start = events
        .iter()
        .rposition(|event| matches!(event, StreamEvent::ToolStart { .. }))
        .expect("a start exists");
    assert!(
        !events[first_batch..final_start]
            .iter()
            .any(|event| matches!(event, StreamEvent::Chunk(_))),
        "the reads are not interrupted by reply text"
    );

    // 两个念头：一个在前两轮之间，一个在并行轮之后——真模型调用前的停顿；
    // 那一行在这期间依次走完本轮每个值。
    let thoughts: Vec<usize> = events
        .iter()
        .enumerate()
        .filter(|(_, event)| matches!(event, StreamEvent::ThinkingStart))
        .map(|(index, _)| index)
        .collect();
    let batches_at: Vec<usize> = events
        .iter()
        .enumerate()
        .filter(|(_, event)| matches!(event, StreamEvent::ToolBatch(_)))
        .map(|(index, _)| index)
        .collect();
    assert_eq!(thoughts.len(), 2, "{events:?}");
    assert!(batches_at[0] < thoughts[0] && thoughts[0] < batches_at[1]);
    assert!(batches_at[1] < thoughts[1] && thoughts[1] < batches_at[2]);

    let ends = successful_outputs(&events);
    assert_eq!(ends.len(), 5);
    assert!(
        ends[2].trim_start().starts_with("1 #!/usr/bin/env python3"),
        "reads carry the executor's numbered gutter: {}",
        ends[2]
    );
    assert!(
        ends[1].contains("about.py:10:def card() -> str:"),
        "the search surfaces what the read shows: {}",
        ends[1]
    );
}

#[test]
fn the_tasks_demo_drives_a_real_store_through_the_whole_lifecycle() {
    // dummy 后端的规矩：脚本调用用真执行器的结果定案。任务演示驱动活的
    // `TaskStore`，所以它的结果串与快照逐字节等同于线上路径的产物。
    let events = play("tasks", "demo the todo tool", 0);
    let calls: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::TaskCall {
                name,
                output,
                ok,
                tasks,
                ..
            } => Some((name.clone(), output.clone(), *ok, tasks.clone())),
            _ => None,
        })
        .collect();
    assert!(
        calls.len() >= 6,
        "creation, links and status flips need several calls: {calls:?}"
    );
    assert!(calls.iter().all(|(_, _, ok, _)| *ok), "a demo never errors");
    assert_eq!(calls[0].0, "TaskCreate");
    assert_eq!(
        calls[0].1,
        "Task #1 created successfully: Set up the project structure"
    );
    assert_eq!(calls[0].3.tasks().len(), 1, "snapshots grow with each call");
    // 剧本刻意不推任何可见的工具单元格——清单本身就是全部展示。
    assert!(
        !events.iter().any(|event| matches!(
            event,
            StreamEvent::ToolBatch(_) | StreamEvent::ToolStart { .. } | StreamEvent::ToolEnd { .. }
        )),
        "task calls must not script cell events"
    );

    use crate::tasks::TaskStatus;

    // 终局：#1 完成，#2 进行中（只被已完成的 #1 挡着，等于解锁），#3 待办
    // 且被 #2 挡着。
    let final_snapshot = &calls.last().expect("task calls exist").3;
    assert_eq!(
        final_snapshot.get(1).expect("task 1").status,
        TaskStatus::Completed
    );
    assert_eq!(
        final_snapshot.get(2).expect("task 2").status,
        TaskStatus::InProgress
    );
    assert_eq!(
        final_snapshot.get(3).expect("task 3").status,
        TaskStatus::Pending
    );
    assert_eq!(
        final_snapshot.open_blockers(final_snapshot.get(3).expect("task 3")),
        [2]
    );
    assert_eq!(
        final_snapshot.running_form(),
        Some("Writing the core logic"),
        "the spinner override ends on the active task's label"
    );
}

#[test]
fn the_finished_twin_ends_with_every_task_ticked() {
    // `tasks` 演示刻意不去的终局：什么都不剩的清单。它这一轮把全绿的清单
    // 展示到底（那就是回报），循环在*下一*轮开始时清走它——离线套件借此
    // 驱动那个被报告过的过期清单缺陷。
    let events = play(
        "tasks-finished",
        "demo the todo tool and finish every task",
        0,
    );
    let snapshots: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::TaskCall { ok, tasks, .. } => Some((*ok, tasks.clone())),
            _ => None,
        })
        .collect();
    assert!(snapshots.iter().all(|(ok, _)| *ok), "a demo never errors");
    let (_, final_snapshot) = snapshots.last().expect("the demo runs task calls");
    use crate::tasks::TaskStatus;
    assert!(
        !final_snapshot.tasks().is_empty(),
        "the demo plans real work"
    );
    assert!(
        final_snapshot
            .tasks()
            .iter()
            .all(|task| task.status == TaskStatus::Completed),
        "the turn ends with everything checked: {:?}",
        final_snapshot.tasks()
    );
    assert_eq!(
        final_snapshot.running_form(),
        None,
        "nothing is in progress, so the spinner keeps the turn's own verb"
    );
}

#[test]
fn a_dollar_mention_of_the_demo_skill_selects_the_skills_demo() {
    // 输入框的 `$` 选择器会插入 `$dataviz` 这样的提及；带着它的 prompt 必须
    // 演技能演示，哪怕 "skill" 一词根本没出现——离线 dummy 由此能像真模型
    // 那样回应提及：把技能装上。
    assert_eq!(with_everything("use $dataviz to chart this"), "skills");
}

#[test]
fn the_init_prompt_never_selects_the_file_change_demo() {
    // `/init` 把一段写 AGENTS.md 的固定 prompt 当普通用户回合提交。文件变更
    // 演示的 cue 用的正是那段 prompt 的词汇，所以这里和上面的 `agents.md`
    // 护栏一样钉住它：它必须落到默认回合，而不是被演成脚本化的 fizzbuzz
    // `Write`。
    assert_eq!(with_everything(zeroth_model::types::INIT_PROMPT), "tools");
}

#[test]
fn turn_events_plays_the_scenario_the_registry_selects() {
    // `turn_events` 是无闸门入口，所以它必须直接跟注册表一致，不能另留一份
    // 分发——那种漂移正是这次重构去掉的东西。
    let prompts = [
        "hello there",
        "show me a table",
        "run three pings in parallel",
        "call agents for weather",
        crate::context::SUMMARIZATION_PROMPT,
    ];
    for prompt in prompts {
        let cue = Cue::new(prompt, 0);
        let Play::Script(script) = select(&cue, false, false, false).play else {
            panic!("{prompt:?} reached a gated demo without a gate");
        };
        assert_eq!(
            turn_events(prompt, 0),
            script(&cue),
            "turn_events and the registry disagree on {prompt:?}"
        );
    }
}
