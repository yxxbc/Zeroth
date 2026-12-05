//! 场景表：一个 prompt 怎么选中 dummy 要演的戏。

use super::super::dummy::scenario::{Cue, Play, SCENARIOS, Scenario, select};
use super::super::dummy::script::HANDOFF;
use super::*;

/// 必须依次选中 [`SCENARIOS`] 每条记录的 prompt。
///
/// 这是注册表与测试之间的耦合：新加一出戏却没配例子，
/// [`every_scenario_is_reachable_by_its_example`] 会在长度上失败；例子落到
/// *更靠前*的记录上——以前手写 `if`/`else` 链遮住的那种情况——会在名字上
/// 失败。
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

/// 全套句柄都在（权限闸门、ask 闸门、子代理注册表——应用的默认姿态）时，
/// `prompt` 选中哪一出。
fn with_everything(prompt: &str) -> &'static str {
    select(&Cue::new(prompt, 0), true, true, true).name
}

/// 什么都不挂时——`turn_events` 那条路，gated/asked/agent 演示都够不着——
/// `prompt` 选中哪一出。
fn bare(prompt: &str) -> &'static str {
    select(&Cue::new(prompt, 0), false, false, false).name
}

/// 按名字取一条记录。
fn scenario_named(name: &str) -> &'static Scenario {
    SCENARIOS
        .iter()
        .find(|scenario| scenario.name == name)
        .unwrap_or_else(|| panic!("no scenario named {name:?}"))
}

/// 一条脚本演示的剧本函数。
fn script_of(name: &str) -> fn(&Cue) -> Vec<StreamEvent> {
    match scenario_named(name).play {
        Play::Script(script) => script,
        _ => panic!("{name} is not a script"),
    }
}

#[test]
fn every_scenario_is_reachable_by_its_example() {
    // 注册表是有序的，一条记录可能被 cue 是它超集的更早记录遮住——
    // "staggered permission demo" 也提到 "permission"。每条记录的例子必须
    // 选中*它*，新增才安全：被遮住的场景在这里失败，而不是悄悄再也演不到。
    assert_eq!(
        EXAMPLES.len(),
        SCENARIOS.len(),
        "every scenario needs an example prompt that selects it"
    );
    for (example, scenario) in EXAMPLES.iter().zip(SCENARIOS) {
        assert_eq!(
            with_everything(example),
            scenario.name,
            "{}'s example prompt selects a different scenario",
            scenario.name,
        );
    }
}

#[test]
fn scenario_names_are_unique() {
    // 名字是注册表的键——文档里、这些测试里、冒烟套件的 prompt 里都用它。
    // 重名会让上面的可达性测试通过，实际却演错记录。
    let mut names: Vec<&str> = SCENARIOS.iter().map(|s| s.name).collect();
    names.sort_unstable();
    let count = names.len();
    names.dedup();
    assert_eq!(count, names.len(), "duplicate scenario name: {names:?}");
}

#[test]
fn selection_always_resolves_to_a_scenario() {
    // `select` 是全函数：表尾那条匹配一切，任何 prompt 都不会掉出注册表。
    //（空 prompt 是极端情形。）
    for prompt in ["", "hello there", "!@#$", "tell me about compaction"] {
        assert!(
            SCENARIOS.iter().any(|s| s.name == bare(prompt)),
            "{prompt:?} resolved outside the registry"
        );
    }
}

#[test]
fn the_last_scenario_really_catches_everything() {
    // `select` 以“兜底取最后一条”收尾，`turn_events` 又把 gated 那一支标成
    // 不可达。两者都依赖表尾记录的两条性质，而调用点看不到它们：它匹配
    // **任何** cue，而且它是 `Script`，所以没挂闸门的会话也总能演它。
    //
    // 兜底恰恰会掩盖第一条——把那条的 cue 收窄，`select` 仍会返回它，只是
    // 对它刚刚拒掉的 prompt 也返回，而其它测试全绿。所以两条都在这里断言，
    // 破坏任何一条都会直接点名原因。
    let last = SCENARIOS.last().expect("the registry is never empty");
    for prompt in [
        "",
        "hello there",
        "!@#$",
        crate::context::SUMMARIZATION_PROMPT,
    ] {
        assert!(
            (last.selects)(&Cue::new(prompt, 0)),
            "the catch-all rejected {prompt:?} — `select`'s fallback would \
             return it anyway, silently answering a cue it does not match"
        );
    }
    assert!(
        matches!(last.play, Play::Script(_)),
        "the catch-all must be playable with no gate attached"
    );
}

#[test]
fn a_gated_scenario_is_only_selected_when_a_gate_is_attached() {
    // 权限演示阻塞在闸门上，没闸门就够不着：同一个 prompt 随后落到脚本
    // 回合。`turn_events`——它没有闸门——因此仍能回答*任何* prompt。
    for prompt in [
        "auto permission demo",
        "parallel permission demo",
        "staggered permission demo",
        "permission demo",
    ] {
        assert!(
            matches!(
                select(&Cue::new(prompt, 0), true, true, true).play,
                Play::Gated(_)
            ),
            "{prompt:?} should reach a gated demo when a gate is attached"
        );
        assert!(
            matches!(
                select(&Cue::new(prompt, 0), false, false, false).play,
                Play::Script(_)
            ),
            "{prompt:?} must fall through to a script with no gate attached"
        );
    }
}

#[test]
fn the_agent_demo_is_only_selected_when_the_registry_is_attached() {
    // 子代理演示在注册表的通道上推流它代理的一轮——没有注册表就没处发，
    // 所以选择会跳过它，prompt 落到脚本上，跟 gated 演示一样。它的 cue 也
    // 提到 "table"，所以落点正是它故意压过的表格演示。
    let prompt = "launch a subagent that streams a table";
    assert!(
        matches!(
            select(&Cue::new(prompt, 0), false, false, true).play,
            Play::Agent(_)
        ),
        "{prompt:?} should reach the agent demo when the registry is attached"
    );
    assert_eq!(
        select(&Cue::new(prompt, 0), true, true, false).name,
        "table",
        "with no registry it falls through to the next matching script"
    );
}

#[test]
fn the_ask_demo_is_only_selected_when_an_ask_gate_is_attached() {
    // ask 演示阻塞在 ask 闸门上——没有它就会永远停着，所以选择会跳过它，
    // prompt 落到脚本回合，跟上面的权限演示一样。
    let prompt = "ask me some questions";
    assert!(
        matches!(
            select(&Cue::new(prompt, 0), false, true, false).play,
            Play::Asked(_)
        ),
        "{prompt:?} should reach the ask demo when the ask gate is attached \
         (the permission gate is irrelevant to it)"
    );
    assert!(
        matches!(
            select(&Cue::new(prompt, 0), true, false, false).play,
            Play::Script(_)
        ),
        "{prompt:?} must fall through to a script with no ask gate attached"
    );
}

#[test]
fn the_cue_matches_words_case_insensitively_but_markers_exactly() {
    // 词 cue（"table"、"agents"）拿小写后的 prompt 去匹配，用户怎么打都
    // 行；`/compact` 请求则靠精确的行首标记识别，因为它是机器生成的文本，
    // 这里模糊匹配会劫走真正在问同一话题的问题。
    let cue = Cue::new("Show Me A TABLE", 0);
    assert!(cue.mentions("table"));
    assert!(!cue.starts_with("Show me"), "the marker match is exact");
    assert!(cue.starts_with("Show Me"));
    assert_eq!(with_everything("SHOW ME A TABLE"), "table");
}

/// 面向用户的脚本演示——`/compact` 与 prompt 拦截不算：前者由循环自己
/// 构造、从不附图片、摘要也从不渲染，后者什么都不推流，循环的通知就是
/// 全部。
fn user_facing_scripts() -> impl Iterator<Item = (&'static str, fn(&Cue) -> Vec<StreamEvent>)> {
    EXAMPLES.iter().zip(SCENARIOS).filter_map(|(_, scenario)| {
        let name = scenario.name;
        if name == "compact" || name == "prompt-block" {
            return None;
        }
        match scenario.play {
            // gated 演示是现场推流的，没有剧本可查。
            Play::Script(script) => Some((name, script)),
            _ => None,
        }
    })
}

#[test]
fn every_user_facing_script_acknowledges_attached_images() {
    // dummy 没有视觉，所以带着 Ctrl+V 图片的回合会先确认它们——这是图片
    // 通道真的到了后端的可见证据。用户能聊上的每个脚本场景都必须如此；
    // 唯一例外是 `/compact` 的总结请求（循环自己构造，从不附图片）。忘了
    // 的新场景会在这里失败。
    let mut checked = 0;
    for (name, script) in user_facing_scripts() {
        let events = script(&Cue::new("hello", 2));
        assert!(
            chunk_text(&events).starts_with("Looking at your 2 images. "),
            "{name} does not acknowledge attached images",
        );
        checked += 1;
    }
    assert!(checked >= 3, "the walk found the scripted scenarios");
}

#[test]
fn every_user_facing_script_hands_the_user_off_to_a_real_model() {
    // 跑在 dummy 上的会话背后没有模型，能补上的只有 `/login` 与 `/model`。
    // 用户误入哪一出，它都得说清楚——否则离线首跑就是一条永远不解释自己
    // 的死路。
    for (name, script) in user_facing_scripts() {
        let text = chunk_text(&script(&Cue::new("hello", 0)));
        assert!(
            text.trim_end().ends_with(HANDOFF),
            "{name} doesn't close on the /login → /model hand-off: {text}",
        );
    }
}

#[test]
fn the_download_demo_keeps_its_finished_bars_below_the_moving_ones() {
    // 运行窗口存在的理由：pacman 的小库早早跑完、排在仍在下载的条下面——
    // 每一帧替换上一帧，最终报告由真格式化函数对最后那屏生成。
    let script = script_of("download");
    let events = script(&Cue::new("refresh the package databases with pacman", 0));
    let frames: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::ToolScreen { settled, live, .. } => {
                assert!(settled.is_empty(), "everything stays in reach: {settled:?}");
                Some(live.as_str())
            }
            _ => None,
        })
        .collect();
    assert!(
        frames.len() >= 12,
        "the bars move long enough to outlast the active span: {} frames",
        frames.len()
    );
    assert!(
        frames
            .iter()
            .all(|f| f.matches(" core ").count() == 1 && f.lines().count() == 5),
        "one row per bar under the heading, every frame: {frames:?}"
    );
    let shaped = frames
        .iter()
        .filter(|f| {
            let rows: Vec<&str> = f.lines().collect();
            rows[3].ends_with("100%") && rows[4].ends_with("100%") && !rows[1].ends_with("100%")
        })
        .count();
    assert!(
        shaped >= 8,
        "the finished small bars sit below the moving ones for most of the demo: \
         {shaped} of {} frames",
        frames.len()
    );
    let last = frames.last().expect("frames");
    assert!(
        last.lines().skip(1).all(|row| row.ends_with("100%")),
        "every bar finishes: {last}"
    );
    let (output, ok) = events
        .iter()
        .find_map(|e| match e {
            StreamEvent::ToolEnd { output, ok, .. } => Some((output.as_str(), *ok)),
            _ => None,
        })
        .expect("the call resolves");
    assert!(ok);
    assert!(
        output.starts_with("Exit code: 0\n") && output.contains(last),
        "the report is the real formatter's frame over the final screen: {output}"
    );
}

#[test]
fn the_interactive_demo_answers_prompts_through_a_session() {
    // 一次停在提示符上的 `bash` 启动、每轮一个 `bashsend` 敲进去的答案、
    // 最后一个答案导致的退出——每个结果都出自真报告格式化函数，所以离线
    // 单元格就是线上那些。
    use crate::pty::report::{Status, View, Waiting, report};
    let script = script_of("interactive");
    let events = script(&Cue::new("run an interactive installer", 0));
    let starts: Vec<(&str, &str)> = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::ToolStart {
                name, arguments, ..
            } => Some((name.as_str(), arguments.as_deref().unwrap_or_default())),
            _ => None,
        })
        .collect();
    assert_eq!(starts.len(), 3, "a launch and two answers: {starts:?}");
    assert_eq!(starts[0].0, "Bash");
    assert!(
        !starts[0].1.contains("tty"),
        "every command has a terminal: {}",
        starts[0].1
    );
    assert!(starts[1..].iter().all(|(name, _)| *name == "BashSend"));
    assert!(
        starts[1..].iter().all(|(_, args)| args.contains("<Enter>")),
        "answers press Enter by name, the way the schema teaches: {starts:?}"
    );
    // 每个答案的表头点名它去的命令，跟真执行器知道会话之后改写的一样。
    let titles: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::ToolTitle { title, .. } => Some(title.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        titles,
        vec!["./configure.sh ← demo⏎", "./configure.sh ← y⏎"],
        "{events:?}"
    );
    // 一轮一次调用，每次都宣告——模型先读再答。
    let batches = events
        .iter()
        .filter(|e| matches!(e, StreamEvent::ToolBatch(calls) if calls.len() == 1))
        .count();
    assert_eq!(batches, 3);
    let ends: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::ToolEnd { output, ok, .. } => {
                assert!(ok, "every step succeeds: {output}");
                Some(output.as_str())
            }
            _ => None,
        })
        .collect();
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
    assert!(ends[2].starts_with("Exit code: 0\n"), "{}", ends[2]);
    // 最后一个答案的安装条以活单元格的屏幕推流：一行一帧地替换，绝不
    // 一行一帧。
    let third = events
        .iter()
        .enumerate()
        .filter(|(_, e)| matches!(e, StreamEvent::ToolStart { .. }))
        .nth(2)
        .map(|(i, _)| i)
        .expect("a third call");
    let frames: Vec<&str> = events[third..]
        .iter()
        .take_while(|e| !matches!(e, StreamEvent::ToolEnd { .. }))
        .filter_map(|e| match e {
            StreamEvent::ToolScreen { settled, live, .. } => {
                assert!(settled.is_empty(), "everything stays in reach: {settled:?}");
                Some(live.as_str())
            }
            _ => None,
        })
        .collect();
    assert!(frames.len() >= 3, "the bar moves: {frames:?}");
    assert!(
        frames
            .iter()
            .all(|live| live.matches("Installing").count() == 1),
        "one bar row per frame: {frames:?}"
    );
    let last = frames.last().expect("frames");
    assert!(
        ends[2].contains(last),
        "the last frame is what the report says: {last:?} in {}",
        ends[2]
    );
}

#[test]
fn the_explore_demo_reads_its_way_in_and_then_runs_one_command() {
    // 折叠的读/搜组的离线演示：一次列目录、一个念头、一轮并行的搜索加两次
    // 读，最后跑一条真干活的命令。最后一次之前的每个调用都会被组收走，
    // 它们之间什么都不说，所以组跨三轮一直开着；最后一次不是读，关掉它，
    // 自己保住一个单元格。
    let script = script_of("explore");
    let events = script(&Cue::new("explore the project for me", 0));
    let starts: Vec<(&str, &str)> = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::ToolStart { name, args, .. } => Some((name.as_str(), args.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        starts,
        vec![
            ("Bash", "ls -la"),
            ("Bash", "grep -rn 'card()' ."),
            ("Read", "about.py"),
            ("Bash", "head -n 20 README.md"),
            ("Bash", "python3 about.py"),
        ]
    );
    let reads =
        |name: &str, args: &str| name == "Read" || crate::read_only::read_kind(args).is_some();
    let (last, before) = starts.split_last().expect("calls");
    assert!(
        before.iter().all(|(name, args)| reads(name, args)),
        "every call before the last joins the group: {before:?}"
    );
    assert!(!reads(last.0, last.1), "the last call closes it: {last:?}");
    // 三轮，中间那轮是并行批次。
    let batches: Vec<usize> = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::ToolBatch(calls) => Some(calls.len()),
            _ => None,
        })
        .collect();
    assert_eq!(batches, vec![1, 3, 1]);
    // 从第一次调用到最后一次之间什么都不说，所以没有东西提前关掉组——但
    // 模型在前两轮之间会想，那个念头在开着的组里定案。
    let first = events
        .iter()
        .position(|e| matches!(e, StreamEvent::ToolBatch(_)))
        .expect("a batch");
    let last_start = events
        .iter()
        .rposition(|e| matches!(e, StreamEvent::ToolStart { .. }))
        .expect("a start");
    assert!(
        !events[first..last_start]
            .iter()
            .any(|e| matches!(e, StreamEvent::Chunk(_))),
        "no reply text between the reads"
    );
    // 两个念头：一个在前两轮之间，一个在并行轮之后——真模型下一次调用前的
    // 停顿，那一行在这期间依次走过本轮每个值。
    let thoughts: Vec<usize> = events
        .iter()
        .enumerate()
        .filter(|(_, e)| matches!(e, StreamEvent::ThinkingStart))
        .map(|(i, _)| i)
        .collect();
    let batches_at: Vec<usize> = events
        .iter()
        .enumerate()
        .filter(|(_, e)| matches!(e, StreamEvent::ToolBatch(_)))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(thoughts.len(), 2, "{events:?}");
    assert!(batches_at[0] < thoughts[0] && thoughts[0] < batches_at[1]);
    assert!(batches_at[1] < thoughts[1] && thoughts[1] < batches_at[2]);
    // 每次调用都以真执行器的输出记绿。
    let ends: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::ToolEnd { output, ok, .. } => {
                assert!(ok, "every call succeeds: {output}");
                Some(output.as_str())
            }
            _ => None,
        })
        .collect();
    assert_eq!(ends.len(), 5);
    assert!(
        ends[2].trim_start().starts_with("1 #!/usr/bin/env python3"),
        "the read is the executor's numbered gutter: {}",
        ends[2]
    );
    assert!(
        ends[1].contains("about.py:10:def card() -> str:"),
        "the search finds what the read shows: {}",
        ends[1]
    );
}

#[test]
fn the_tasks_demo_drives_a_real_store_through_the_whole_lifecycle() {
    // dummy 后端的规矩：脚本调用以真执行器的输出定案。任务演示驱动一个活
    // 的 `TaskStore`，所以它的结果串与快照逐字节就是线上路径的。
    let script = script_of("tasks");
    let events = script(&Cue::new("demo the todo tool", 0));
    let calls: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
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
        "creates + links + status flips: {calls:?}"
    );
    assert!(calls.iter().all(|(_, _, ok, _)| *ok), "a demo never errs");
    assert_eq!(calls[0].0, "TaskCreate");
    assert_eq!(
        calls[0].1,
        "Task #1 created successfully: Set up the project structure"
    );
    assert_eq!(calls[0].3.tasks().len(), 1, "snapshots grow call by call");
    // 剧本里一个可见的工具单元格都没有——清单就是全部展示。
    assert!(
        !events.iter().any(|e| matches!(
            e,
            StreamEvent::ToolBatch(_) | StreamEvent::ToolStart { .. } | StreamEvent::ToolEnd { .. }
        )),
        "task calls script no cell events"
    );
    // 最终快照：#1 完成，#2 进行中（只被已完成的 #1 挡着，等于解除），#3
    // 待办、被 #2 挡着。
    let last = &calls.last().unwrap().3;
    use crate::tasks::TaskStatus;
    assert_eq!(last.get(1).unwrap().status, TaskStatus::Completed);
    assert_eq!(last.get(2).unwrap().status, TaskStatus::InProgress);
    assert_eq!(last.get(3).unwrap().status, TaskStatus::Pending);
    assert_eq!(last.open_blockers(last.get(3).unwrap()), vec![2]);
    assert_eq!(
        last.running_form(),
        Some("Writing the core logic"),
        "the spinner override ends the demo on the active task's label"
    );
}

#[test]
fn the_finished_twin_ends_with_every_task_ticked() {
    // `tasks` 演示故意不去的终局：什么都不剩的清单。它这一轮把全绿的清单
    // 展示到底（这就是回报），循环在*下一*轮开始时清走它——离线套件因此
    // 能驱动那个被报告过的过期清单缺陷。
    let script = script_of("tasks-finished");
    let events = script(&Cue::new("demo the todo tool and finish every task", 0));
    let snapshots: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::TaskCall { ok, tasks, .. } => Some((*ok, tasks.clone())),
            _ => None,
        })
        .collect();
    assert!(snapshots.iter().all(|(ok, _)| *ok), "a demo never errs");
    let last = &snapshots.last().expect("the demo runs task calls").1;
    use crate::tasks::TaskStatus;
    assert!(!last.tasks().is_empty(), "the demo plans real work");
    assert!(
        last.tasks()
            .iter()
            .all(|t| t.status == TaskStatus::Completed),
        "the turn ends all-✔: {:?}",
        last.tasks()
    );
    assert_eq!(
        last.running_form(),
        None,
        "nothing is in progress, so the spinner keeps the turn's own verb"
    );
}

#[test]
fn a_dollar_mention_of_the_demo_skill_selects_the_skills_demo() {
    // 输入框的 `$` 选择器会插入 `$dataviz` 这样的提及；带着它的 prompt
    // 必须演技能演示，哪怕 "skill" 一词根本没出现——离线 dummy 因此能像
    // 真模型那样回应提及：把技能装上。
    assert_eq!(with_everything("use $dataviz to chart this"), "skills");
}

#[test]
fn the_init_prompt_never_selects_the_file_change_demo() {
    // `/init` 把一段写 AGENTS.md 的固定 prompt 当普通用户回合提交。文件
    // 变更演示的 cue 正是那段 prompt 所在的词汇，所以——跟上面的
    // `agents.md` 护栏一样——这里钉住它仍然落到默认回合，而不是被演成一段
    // 脚本化的 fizzbuzz `Write`。
    assert_eq!(with_everything(zeroth_model::types::INIT_PROMPT), "tools");
}

#[test]
fn turn_events_plays_the_scenario_the_registry_selects() {
    // `turn_events` 是没闸门的入口，所以它必须与注册表一致，而不是再留
    // 一份分发——这次重构去掉的正是那种漂移。
    for prompt in [
        "hello there",
        "show me a table",
        "run three pings in parallel",
        "call agents for weather",
        crate::context::SUMMARIZATION_PROMPT,
    ] {
        let cue = Cue::new(prompt, 0);
        let Play::Script(script) = select(&cue, false, false, false).play else {
            panic!("{prompt:?} selected a gated demo with no gate attached");
        };
        assert_eq!(
            turn_events(prompt, 0),
            script(&cue),
            "turn_events disagrees with the registry for {prompt:?}"
        );
    }
}
