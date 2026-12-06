//! `/settings` 的纯模型：行清单、取值渲染、循环、可用性，以及
//! `settings.json` 的往返。见 `docs/state/settings.md`。

use super::*;

/// 权限开启时，一个会话会带的权限姿态。
const GATED: Option<PermissionMode> = Some(PermissionMode::Manual);

/// 从 `start` 出发把 `row` 循环 `times` 次，返回途中显示过的每个值。
fn walk_values(mut start: SessionSettings, row: SettingKey, times: usize) -> Vec<String> {
    let mut shown = vec![start.value_text(row, GATED)];
    for _ in 0..times {
        assert!(start.cycle(row), "{row:?} should cycle");
        shown.push(start.value_text(row, GATED));
    }
    shown
}

#[test]
fn every_setting_has_a_label_and_a_description() {
    // 菜单会给每一行渲染这两列，列表下方那行说明也从不留白——某行说明为空
    // 会露出布局仍然预留的空隙。
    for &row in SettingKey::ALL {
        assert!(!row.label().is_empty(), "{row:?} has no label");
        assert!(!row.description().is_empty(), "{row:?} has no description");
    }
}

#[test]
fn mcp_is_not_a_setting_and_legacy_values_are_discarded() {
    assert!(
        SettingKey::ALL
            .iter()
            .all(|row| !row.label().eq_ignore_ascii_case("mcp"))
    );
    let settings = SessionSettings::parse(r#"{"mcp":false,"hooks":false}"#);
    assert!(!settings.hooks, "unrelated preferences survive");
    assert!(!settings.to_json().contains("mcp"));
    let stored = SettingsFile::parse(r#"{"projects":{"/a":{"mcp":false,"hooks":false}}}"#);
    assert!(
        !stored.settings_for("/a").hooks,
        "directory preferences survive"
    );
    assert!(!stored.to_json().contains("mcp"));
}

#[test]
fn the_labels_are_unique() {
    // 输入即搜索是按标签匹配的，两行共用一个标签，在过滤后的列表里就分不开。
    let mut labels: Vec<&str> = SettingKey::ALL.iter().map(|row| row.label()).collect();
    labels.sort_unstable();
    let total = labels.len();
    labels.dedup();
    assert_eq!(labels.len(), total, "duplicate setting labels");
}

#[test]
fn the_defaults_match_the_pre_feature_behaviour() {
    // 用户没动之前，/settings 不能改变任何东西：每个默认值都是菜单出现之前
    // 应用的行为——刻意的偏离由下面各自的测试钉住。
    let defaults = SessionSettings::default();
    assert!(!defaults.hide_thinking, "thinking showed by default");
    assert!(defaults.show_thinking());
    assert_eq!(defaults.error_retry, crate::limits::MAX_RETRIES);
    assert!(defaults.tools, "tools were on by default");
    assert!(defaults.auto_compact);
    assert!(defaults.project_docs);
    assert_eq!(
        defaults.temperature, None,
        "no temperature is sent by default"
    );
    // 应用发版时不设上限，而库自己的兜底曾是 20 轮——见下面专门的测试和
    // `docs/state/settings.md`。
    assert_eq!(defaults.max_tool_calls, 0);
}

#[test]
fn hooks_are_on_until_a_directory_turns_them_off() {
    // 钩子默认运行——每个都要等用户在启动审查里信任它
    // （docs/state/config-review.md）。关掉它，正是目录条目记录的内容，而
    // 默认值不会写到文件里。
    let defaults = SessionSettings::default();
    assert!(defaults.hooks, "hooks are on by default");
    assert!(defaults.hooks_active());
    assert_eq!(defaults.to_json().trim(), "{}");
    let mut disabled = defaults;
    assert!(disabled.cycle(SettingKey::Hooks));
    assert!(!disabled.hooks_active());
    let wire = disabled.to_json();
    assert!(wire.contains("\"hooks\": false"), "{wire}");
    assert_eq!(SessionSettings::parse(&wire), disabled);
}

#[test]
fn checkpoints_are_off_until_a_directory_turns_them_on() {
    // 第一帧之前先来一次整目录的 `git add -A`，所以目录是主动选择加入而不是
    // 默认加入（docs/state/per-directory-state.md）。打开它，正是目录条目
    // 记录的内容，而默认值不会写到文件里。
    let defaults = SessionSettings::default();
    assert!(!defaults.checkpoints, "checkpoints are off until turned on");
    assert!(!defaults.checkpoints_active());
    let mut enabled = defaults;
    assert!(enabled.cycle(SettingKey::Checkpoints));
    assert!(enabled.checkpoints_active());
    let wire = enabled.to_json();
    assert!(wire.contains("\"checkpoints\": true"), "{wire}");
    assert_eq!(SessionSettings::parse(&wire), enabled);
}

#[test]
fn verbose_output_is_off_so_reads_and_searches_collapse_by_default() {
    // 的 `verbose: false` 默认（docs/ui/tool-groups.md）：一串
    // 读、搜索和列目录会折叠成一行，直到用户要求看每一次调用。关闭不会写到
    // 文件里；打开才是目录条目记录的内容。
    let defaults = SessionSettings::default();
    assert!(!defaults.verbose, "collapsed by default");
    assert_eq!(defaults.value_text(SettingKey::Verbose, GATED), "false");
    assert_eq!(defaults.to_json().trim(), "{}");
    let mut expanded = defaults;
    assert!(expanded.cycle(SettingKey::Verbose));
    assert!(expanded.verbose);
    let wire = expanded.to_json();
    assert!(wire.contains("\"verbose\": true"), "{wire}");
    assert_eq!(SessionSettings::parse(&wire), expanded);
}

#[test]
fn verbose_output_sits_beside_hide_thinking() {
    // 决定对话里展示多少模型工作痕迹的两行，放在一起读。
    let position = |row| SettingKey::ALL.iter().position(|k| *k == row).unwrap();
    assert_eq!(
        position(SettingKey::Verbose),
        position(SettingKey::HideThinking) + 1
    );
    assert_eq!(SettingKey::Verbose.label(), "Verbose output");
}

#[test]
fn markdown_catppuccin_is_off_and_cycles_on() {
    let mut settings = SessionSettings::default();
    assert!(!settings.markdown_catppuccin);
    assert!(settings.cycle(SettingKey::MarkdownCatppuccin));
    assert!(settings.markdown_catppuccin);
    assert_eq!(
        SettingKey::MarkdownCatppuccin.label(),
        "Markdown Catppuccin"
    );
}

#[test]
fn a_cycled_verbose_row_is_what_the_directory_records() {
    let mut stored = SettingsFile::default();
    let runtime = SessionSettings {
        verbose: true,
        ..SessionSettings::default()
    };
    stored.record_value("/a", SettingKey::Verbose, &runtime);
    assert!(stored.settings_for("/a").verbose, "the cycled key is saved");
    assert!(
        !stored.settings_for("/b").verbose,
        "another directory keeps the default"
    );
}

#[test]
fn booleans_cycle_between_true_and_false() {
    for row in [
        SettingKey::HideThinking,
        SettingKey::Verbose,
        SettingKey::Tools,
        SettingKey::Checkpoints,
        SettingKey::AutoCompact,
        SettingKey::ProjectDocs,
    ] {
        let shown = walk_values(SessionSettings::default(), row, 2);
        assert_eq!(shown[0], shown[2], "{row:?} returns to where it started");
        assert_ne!(shown[0], shown[1], "{row:?} actually moved");
        assert!(
            shown
                .iter()
                .all(|value| value == "true" || value == "false"),
            "{row:?} shows a boolean: {shown:?}"
        );
    }
}

#[test]
fn max_tool_calls_defaults_to_no_limit_and_cycles_the_offered_ceilings() {
    // 0 既是默认值也是“不设限”的取值：把长 agentic 任务半路砍掉会留下做了一半
    // 的活，而 Esc 本来就是停止键。列出的上限是给想要硬顶的人用的。
    let defaults = SessionSettings::default();
    assert_eq!(defaults.max_tool_calls, 0, "uncapped by default");
    assert_eq!(defaults.value_text(SettingKey::MaxToolCalls, GATED), "0");

    let shown = walk_values(
        SessionSettings::default(),
        SettingKey::MaxToolCalls,
        TOOL_CALL_CHOICES.len(),
    );
    assert_eq!(shown.first().unwrap(), "0");
    assert_eq!(
        shown.last().unwrap(),
        "0",
        "the cycle wraps back to no limit"
    );
    for ceiling in TOOL_CALL_CHOICES {
        assert!(
            shown.contains(&ceiling.to_string()),
            "{ceiling} never appeared in {shown:?}"
        );
    }
    assert!(
        TOOL_CALL_CHOICES.contains(&crate::limits::MAX_TOOL_ITERATIONS),
        "the library's own backstop is one of the offered ceilings"
    );
}

#[test]
fn error_retry_cycles_the_offered_counts_and_wraps() {
    let shown = walk_values(
        SessionSettings::default(),
        SettingKey::ErrorRetry,
        RETRY_CHOICES.len(),
    );
    // 从默认值（3）开始，走完其余选项，再绕回来。
    assert_eq!(shown.first().unwrap(), "3");
    assert_eq!(shown.last().unwrap(), "3", "the cycle wraps");
    for count in RETRY_CHOICES {
        assert!(
            shown.contains(&count.to_string()),
            "{count} never appeared in {shown:?}"
        );
    }
}

#[test]
fn temperature_cycles_from_default_through_the_offered_values() {
    let shown = walk_values(
        SessionSettings::default(),
        SettingKey::Temperature,
        TEMPERATURE_CHOICES.len(),
    );
    assert_eq!(
        shown,
        vec!["default", "0.0", "0.3", "0.5", "0.7", "1.0", "default"],
        "one decimal place, and `default` sends none"
    );
}

#[test]
fn a_value_the_menu_does_not_offer_cycles_back_into_the_list() {
    // `ZEROTH_TEMPERATURE=0.42` 的覆盖（或手改过的文件）会如实显示，但按一下
    // 就重新并入菜单提供的循环，而不是卡住。
    let mut settings = SessionSettings {
        temperature: Some(0.42),
        error_retry: 7,
        ..SessionSettings::default()
    };
    assert_eq!(settings.value_text(SettingKey::Temperature, GATED), "0.4");
    assert_eq!(settings.value_text(SettingKey::ErrorRetry, GATED), "7");
    settings.cycle(SettingKey::Temperature);
    settings.cycle(SettingKey::ErrorRetry);
    assert_eq!(settings.temperature, TEMPERATURE_CHOICES[0]);
    assert_eq!(settings.error_retry, RETRY_CHOICES[0]);
}

#[test]
fn the_permission_row_reads_the_mode_it_is_given_and_never_stores_one() {
    // 姿态住在 `App` 上（Shift+Tab 掌管它）——菜单只是通向同一状态的第二扇
    // 门，所以在这里循环是空操作，调用方改走 Action::SetPermissionMode。
    let mut settings = SessionSettings::default();
    assert_eq!(
        settings.value_text(SettingKey::PermissionMode, Some(PermissionMode::Auto)),
        "auto"
    );
    assert!(
        !settings.cycle(SettingKey::PermissionMode),
        "the pure blob has no mode to move"
    );
}

#[test]
fn the_permission_row_reads_disabled_and_unavailable_with_no_gate() {
    // `ZEROTH_PERMISSIONS=0` 表示完全没有闸门：App 不带姿态，于是这一行如实
    // 说明，而不是假装 `manual` 仍在生效。
    let settings = SessionSettings::default();
    assert!(!settings.is_available(SettingKey::PermissionMode, None));
    assert_eq!(
        settings.value_text(SettingKey::PermissionMode, None),
        format!("disabled{UNAVAILABLE_SUFFIX}")
    );
    assert!(
        settings.is_available(SettingKey::PermissionMode, GATED),
        "with a gate it is an ordinary row"
    );
}

#[test]
fn an_unavailable_checkpoint_row_shows_its_effective_value_not_the_stored_one() {
    // 存储的偏好仍是 `true`（换到能提供该功能的项目里它会重新生效），但本次
    // 会话的*实际*取值是 false。
    let settings = SessionSettings {
        checkpoints: true,
        availability: SettingAvailability {
            checkpoints: false,
            hooks: true,
            skills: true,
            images: true,
            update_check: true,
        },
        ..SessionSettings::default()
    };
    assert!(settings.checkpoints, "the preference survives");
    assert_eq!(
        settings.value_text(SettingKey::Checkpoints, GATED),
        format!("false{UNAVAILABLE_SUFFIX}")
    );
}

#[test]
fn an_unavailable_setting_says_so_and_refuses_to_cycle() {
    // 没有 git / 没有配置目录 / 当前目录拒绝 checkpoints：这一行对此诚实，
    // 而不是假装开关有用。
    let mut settings = SessionSettings {
        checkpoints: true,
        availability: SettingAvailability {
            checkpoints: false,
            hooks: true,
            skills: true,
            images: true,
            update_check: true,
        },
        ..SessionSettings::default()
    };
    assert!(!settings.is_available(SettingKey::Checkpoints, GATED));
    assert_eq!(
        settings.value_text(SettingKey::Checkpoints, GATED),
        format!("false{UNAVAILABLE_SUFFIX}")
    );
    assert!(!settings.cycle(SettingKey::Checkpoints));
    assert!(
        settings.checkpoints,
        "the stored preference is left untouched"
    );
    assert!(
        !settings.checkpoints_active(),
        "the host's verdict wins over the preference"
    );
    // 其余每一行都不受影响。
    assert!(settings.is_available(SettingKey::Tools, GATED));
    assert!(settings.cycle(SettingKey::Tools));
}

#[test]
fn checkpoints_are_active_only_when_both_the_knob_and_the_host_agree() {
    let mut settings = SessionSettings::default();
    assert!(!settings.checkpoints_active(), "off until turned on");
    settings.cycle(SettingKey::Checkpoints);
    assert!(settings.checkpoints_active(), "the user turned them on");
    settings.availability.checkpoints = false;
    assert!(
        !settings.checkpoints_active(),
        "…but the host has the last word"
    );
}

#[test]
fn json_round_trips_every_changed_value() {
    // settings.json 拥有的每个开关。按用户的行住在别处
    // （update.json、tips.json——docs/state/per-directory-state.md），它们
    // 各自的测试钉住它们从不进这个文件。
    let mut settings = SessionSettings::default();
    for row in SettingKey::ALL
        .iter()
        .filter(|row| !matches!(row, SettingKey::UpdateCheck | SettingKey::Tips))
    {
        settings.cycle(*row);
    }
    let restored = SessionSettings::parse(&settings.to_json());
    assert_eq!(restored, settings);
}

#[test]
fn defaults_stay_off_the_wire_and_a_partial_file_still_loads() {
    // 只写出用户改过的内容——文件读起来像相对默认值的 diff，而旧版或残缺的
    // 文件会把其余字段补上。
    let wire = SessionSettings::default().to_json();
    assert_eq!(
        wire.trim(),
        "{}",
        "an untouched session writes nothing: {wire}"
    );

    let changed = SessionSettings {
        hide_thinking: true,
        ..SessionSettings::default()
    };
    let wire = changed.to_json();
    assert!(wire.contains("hide_thinking"), "{wire}");
    assert!(
        !wire.contains("tools"),
        "unchanged fields are skipped: {wire}"
    );

    let restored = SessionSettings::parse(r#"{"error_retry":10}"#);
    assert_eq!(restored.error_retry, 10);
    assert!(restored.tools, "the rest take their defaults");
}

#[test]
fn parse_of_garbage_or_unknown_keys_degrades_to_the_defaults() {
    // 损坏的或来自未来的文件都不能挡住启动（llm::Settings 的姿态）。
    assert_eq!(SessionSettings::parse(""), SessionSettings::default());
    assert_eq!(
        SessionSettings::parse("not json at all"),
        SessionSettings::default()
    );
    let forward = SessionSettings::parse(r#"{"tools":false,"warp_drive":true}"#);
    assert!(!forward.tools, "the keys it knows still apply");
}

#[test]
fn copy_value_moves_exactly_one_setting_and_never_the_environment() {
    // 写路径的全部意义：启动时合并到文件之上的 `ZEROTH_*` 覆盖，不能在用户改
    // 别的东西时被持久化。边界层保留文件自己的 blob，只把被循环的那个键搬
    // 过去。
    let saved = SessionSettings::default();
    // 会话实际在跑的东西：用户循环了重试次数，环境只为这一次运行把 tools 关
    // 掉、把 checkpoints 打开。
    let runtime = SessionSettings {
        error_retry: 10,
        tools: false,
        checkpoints: true,
        ..SessionSettings::default()
    };
    let mut stored = saved;
    stored.copy_value(SettingKey::ErrorRetry, &runtime);
    assert_eq!(stored.error_retry, 10, "the cycled key is saved");
    assert!(stored.tools, "the env override did not stick");
    assert!(!stored.checkpoints, "…nor this one");
    // 把那一行也循环一次*确实*会持久化——显式选择对之后的运行压过覆盖。
    stored.copy_value(SettingKey::Tools, &runtime);
    assert!(!stored.tools);
    // 权限姿态不归它管；它住在 permissions.json。
    let mut untouched = SessionSettings::default();
    untouched.copy_value(SettingKey::PermissionMode, &runtime);
    assert_eq!(untouched, SessionSettings::default());
}

#[test]
fn availability_is_never_persisted() {
    // 这是关于宿主的事实，每次运行都重新推导——写进去会让一次坏会话教会
    // 文件一个谎言。
    let settings = SessionSettings {
        availability: SettingAvailability {
            checkpoints: false,
            hooks: true,
            skills: true,
            images: true,
            update_check: true,
        },
        ..SessionSettings::default()
    };
    assert!(
        !settings.to_json().contains("availability"),
        "{}",
        settings.to_json()
    );
    assert!(
        SessionSettings::parse(r#"{"availability":{"checkpoints":false}}"#)
            .availability
            .checkpoints,
        "a stale file can't disable a capable host"
    );
}

#[test]
fn skills_are_not_offered_with_tools_off() {
    // `skill` 工具随工具集一起走，所以 `/settings` → Tools = false 会把它
    // 撤掉——`<system-reminder>` 的清单也必须跟着撤。上下文宣传一个请求根本
    // 不携带的工具，是模型会花一整轮去找的死路（`docs/tools/skills.md`）。
    let mut settings = SessionSettings {
        availability: SettingAvailability {
            checkpoints: true,
            hooks: true,
            skills: true,
            images: true,
            update_check: true,
        },
        ..SessionSettings::default()
    };
    assert!(
        settings.skills_active() && settings.skills_offered(),
        "both on by default"
    );
    settings.tools = false;
    assert!(
        settings.skills_active(),
        "the Skills row keeps its own value — Tools is a separate knob"
    );
    assert!(!settings.skills_offered(), "…but nothing is offered");
    // 而且一个技能都没装时，无论怎样都没有可提供的东西。
    settings.tools = true;
    settings.availability.skills = false;
    assert!(!settings.skills_offered());
}

// ===== 按目录的设置（docs/state/per-directory-state.md） =====

#[test]
fn a_pre_directory_file_seeds_every_directory_that_has_no_entry() {
    // 旧的扁平文件成了新文件的顶层：它说的内容适用于每个目录，直到那个目录
    // 改了自己的东西。
    let stored = SettingsFile::parse(r#"{"error_retry": 5, "hide_thinking": true}"#);
    let first = stored.settings_for("/a");
    assert_eq!(first.error_retry, 5);
    assert!(first.hide_thinking);
    assert!(first.tools, "the rest take their defaults");
    assert!(stored.projects.is_empty());
    assert_eq!(stored.seed, first);
}

#[test]
fn a_directory_entry_outranks_the_seed_and_is_a_whole_blob() {
    // 条目和种子本身一样，是相对默认值的 diff——绝不是种子之上的一层，diff
    // 格式表达不了后者（留在默认值上的 `true` 和刻意选择的无法区分）。
    let stored = SettingsFile::parse(r#"{"error_retry": 5, "projects": {"/a": {"tools": false}}}"#);
    let first = stored.settings_for("/a");
    assert!(!first.tools);
    assert_eq!(
        first.error_retry, 3,
        "the entry says nothing about retries: the default"
    );
    let second = stored.settings_for("/b");
    assert!(second.tools);
    assert_eq!(second.error_retry, 5, "no entry: the seed");
}

#[test]
fn record_value_moves_one_key_onto_the_directory_entry_seeded_from_the_file() {
    // 写路径：取这个目录的条目（没有就用种子），只搬用户循环的那个键——绝不
    // 搬环境的覆盖——并把它留作目录自己的条目。种子从不被改写。
    let mut stored = SettingsFile::parse(r#"{"error_retry": 5}"#);
    let runtime = SessionSettings {
        error_retry: 5,
        hide_thinking: true,
        tools: false, // 一次 ZEROTH_TOOLS=0 覆盖，只影响本次运行
        ..SessionSettings::default()
    };
    stored.record_value("/a", SettingKey::HideThinking, &runtime);
    let first = stored.settings_for("/a");
    assert!(first.hide_thinking, "the cycled key is saved");
    assert_eq!(
        first.error_retry, 5,
        "the seed's value came along into the entry"
    );
    assert!(first.tools, "the env override did not stick");
    assert_eq!(stored.seed.error_retry, 5);
    assert!(!stored.seed.hide_thinking, "the seed is never rewritten");
    assert!(
        !stored.settings_for("/b").hide_thinking,
        "another directory is untouched"
    );
    // 同一目录里的第二次循环，建立在它自己的条目之上。
    let runtime = SessionSettings {
        error_retry: 10,
        hide_thinking: true,
        ..SessionSettings::default()
    };
    stored.record_value("/a", SettingKey::ErrorRetry, &runtime);
    let first = stored.settings_for("/a");
    assert_eq!(first.error_retry, 10);
    assert!(first.hide_thinking);
}

#[test]
fn an_entry_is_kept_even_when_it_returns_to_the_defaults() {
    // 丢掉它会让种子重新进来：一个目录把 Error retry 从文件的 5 循环回 3，
    // 就是选择了 3。
    let mut stored = SettingsFile::parse(r#"{"error_retry": 5}"#);
    stored.record_value("/a", SettingKey::ErrorRetry, &SessionSettings::default());
    assert_eq!(stored.settings_for("/a").error_retry, 3);
    let wire = stored.to_json();
    assert!(wire.contains("\"/a\""), "{wire}");
    assert_eq!(SettingsFile::parse(&wire).settings_for("/a").error_retry, 3);
}

#[test]
fn settings_file_round_trips_and_an_empty_one_is_the_old_shape() {
    let mut stored = SettingsFile::default();
    assert_eq!(stored.to_json().trim(), "{}");
    stored.record_value(
        "/home/u/a",
        SettingKey::Tools,
        &SessionSettings {
            tools: false,
            ..SessionSettings::default()
        },
    );
    stored.record_value(
        "/home/u/b",
        SettingKey::Checkpoints,
        &SessionSettings {
            checkpoints: true,
            ..SessionSettings::default()
        },
    );
    let wire = stored.to_json();
    assert!(wire.contains("\"projects\""), "{wire}");
    let reread = SettingsFile::parse(&wire);
    assert_eq!(reread, stored);
    assert!(!reread.settings_for("/home/u/a").tools);
    assert!(reread.settings_for("/home/u/b").checkpoints);
    assert!(
        reread.settings_for("/home/u/c").tools,
        "a third directory: the defaults"
    );
    // 损坏或空文件都不能挡住启动。
    assert_eq!(SettingsFile::parse(""), SettingsFile::default());
    assert_eq!(SettingsFile::parse("not json"), SettingsFile::default());
    // 种子和条目并存，含义逐字节不变。
    let legacy = SettingsFile::parse(r#"{"auto_compact": false}"#);
    let mut legacy_plus = legacy.clone();
    legacy_plus.record_value("/x", SettingKey::Tools, &SessionSettings::default());
    let reread = SettingsFile::parse(&legacy_plus.to_json());
    assert!(!reread.seed.auto_compact);
    assert!(
        !reread.settings_for("/y").auto_compact,
        "still seeds the next directory"
    );
}

#[test]
fn the_update_check_row_sits_above_the_tips_row_cycles_and_needs_a_config_home() {
    // 和它上面的 tips 行一样是退出选项。没有配置目录，就没有地方记住上次
    // 检查是哪天，于是这一行和宿主提供不了的每个开关一样显示为不可用。
    let mut settings = SessionSettings::default();
    assert!(settings.update_check, "on by default");
    assert!(settings.update_check_active());
    let rows = SettingKey::ALL;
    assert_eq!(rows[rows.len() - 2], SettingKey::Tips);
    assert_eq!(rows.last(), Some(&SettingKey::UpdateCheck));
    assert_eq!(settings.value_text(SettingKey::UpdateCheck, GATED), "true");
    assert!(settings.cycle(SettingKey::UpdateCheck));
    assert!(!settings.update_check && !settings.update_check_active());
    assert_eq!(settings.value_text(SettingKey::UpdateCheck, GATED), "false");
    assert!(settings.cycle(SettingKey::UpdateCheck));
    assert!(settings.update_check, "a boolean: back on");
    settings.availability.update_check = false;
    assert!(!settings.is_available(SettingKey::UpdateCheck, GATED));
    assert!(
        !settings.update_check_active(),
        "a stored yes the host can't honour"
    );
    assert_eq!(
        settings.value_text(SettingKey::UpdateCheck, GATED),
        format!("false{UNAVAILABLE_SUFFIX}")
    );
    assert!(
        !settings.cycle(SettingKey::UpdateCheck),
        "unavailable rows refuse"
    );
    assert!(settings.update_check, "…and leave the value alone");
    assert!(
        SettingKey::UpdateCheck.description().contains("release"),
        "the description says what is checked"
    );
}

#[test]
fn the_update_check_never_reaches_settings_json() {
    // 这是用户的偏好，不是项目的：它住在 update.json。所以 blob 从不序列化
    // 它，指名它的 settings.json 会被忽略，`copy_value` 也从不搬它——按用户
    // 存储的模式。
    let disabled = SessionSettings {
        update_check: false,
        ..SessionSettings::default()
    };
    assert_eq!(disabled.to_json().trim(), "{}", "not written");
    assert!(
        SessionSettings::parse(r#"{"update_check": false}"#).update_check,
        "not read"
    );
    let mut stored = SessionSettings::default();
    stored.copy_value(SettingKey::UpdateCheck, &disabled);
    assert!(stored.update_check, "not this file's to record");
    assert_eq!(stored, SessionSettings::default());
}

// ===== Show tips 行（docs/ui/tips.md） =====

#[test]
fn the_show_tips_row_is_on_by_default_and_cycles_anywhere() {
    // 的 `spinnerTipsEnabled`：默认开，直到被关掉。它不需要宿主
    // 提供任何东西——不要配置目录，也不要闸门——所以永远不会不可用（没有
    // 配置目录时，选择只是不会被保存）。
    let mut settings = SessionSettings::default();
    assert!(settings.tips, "on by default");
    assert_eq!(SettingKey::Tips.label(), "Show tips");
    assert!(
        SettingKey::Tips.description().contains("tip"),
        "the description says what the row shows"
    );
    assert!(settings.is_available(SettingKey::Tips, GATED));
    assert!(
        settings.is_available(SettingKey::Tips, None),
        "with no gate too"
    );
    assert_eq!(settings.value_text(SettingKey::Tips, GATED), "true");
    assert!(settings.cycle(SettingKey::Tips));
    assert!(!settings.tips);
    assert_eq!(settings.value_text(SettingKey::Tips, GATED), "false");
    assert!(settings.cycle(SettingKey::Tips));
    assert!(settings.tips, "a boolean: back on");
}

#[test]
fn the_show_tips_row_joins_the_per_user_rows_at_the_foot_of_the_menu() {
    // 按用户持久化的行在菜单末尾聚在一起。
    let rows = SettingKey::ALL;
    assert_eq!(
        &rows[rows.len() - 2..],
        &[SettingKey::Tips, SettingKey::UpdateCheck]
    );
}

#[test]
fn show_tips_never_reaches_settings_json() {
    // 想不想要提示是你的事，不是项目的事：开关住在 tips.json，和行走位置
    // 相邻。所以 blob 从不序列化它，指名它的 settings.json 会被忽略，
    // `copy_value` 也从不搬它——按用户存储的模式。
    let disabled = SessionSettings {
        tips: false,
        ..SessionSettings::default()
    };
    assert_eq!(disabled.to_json().trim(), "{}", "not written");
    assert!(
        SessionSettings::parse(r#"{"tips": false}"#).tips,
        "not read"
    );
    let mut stored = SessionSettings::default();
    stored.copy_value(SettingKey::Tips, &disabled);
    assert!(stored.tips, "not this file's to record");
    assert_eq!(stored, SessionSettings::default());
}

#[test]
fn ask_timeout_defaults_to_ten_minutes_and_cycles_the_offered_waits() {
    // 用户闲置时，一个问题等多久之后 agent 就不等答案继续往下走
    // （docs/tools/ask.md）。`never` 是等待序列的远端。
    let defaults = SessionSettings::default();
    assert_eq!(
        defaults.ask_timeout(),
        Some(crate::ask::DEFAULT_ASK_TIMEOUT),
        "ten minutes by default"
    );
    let shown = walk_values(defaults, SettingKey::AskTimeout, ASK_TIMEOUT_CHOICES.len());
    assert_eq!(shown, ["10m", "20m", "30m", "1h", "never", "5m", "10m"]);
}

#[test]
fn an_ask_timeout_of_never_stops_the_clock() {
    let settings = SessionSettings {
        ask_timeout_secs: 0,
        ..SessionSettings::default()
    };
    assert_eq!(settings.ask_timeout(), None, "no clock runs at all");
    assert_eq!(settings.value_text(SettingKey::AskTimeout, GATED), "never");
}

#[test]
fn an_ask_timeout_the_menu_does_not_offer_reads_whole_and_cycles_back_in() {
    // `ZEROTH_ASK_TIMEOUT_SECS=90` 设了一个菜单从不列出的等待：它仍按实际的
    // 上限显示，而循环一次就并入列表的起点。
    let mut settings = SessionSettings {
        ask_timeout_secs: 90,
        ..SessionSettings::default()
    };
    assert_eq!(
        settings.ask_timeout(),
        Some(std::time::Duration::from_secs(90))
    );
    assert_eq!(settings.value_text(SettingKey::AskTimeout, GATED), "1m 30s");
    assert!(settings.cycle(SettingKey::AskTimeout));
    assert_eq!(settings.ask_timeout_secs, ASK_TIMEOUT_CHOICES[0]);
}

#[test]
fn the_ask_timeout_persists_per_directory_and_its_override_never_sticks() {
    // 环境的等待（冒烟运行时是 3 秒）只搭在实时 blob 上；循环别的行不能把
    // 它写下去，循环这一行才会。
    let runtime = SessionSettings {
        ask_timeout_secs: 3,
        error_retry: 10,
        ..SessionSettings::default()
    };
    let mut stored = SessionSettings::default();
    stored.copy_value(SettingKey::ErrorRetry, &runtime);
    assert_eq!(
        stored.ask_timeout(),
        Some(crate::ask::DEFAULT_ASK_TIMEOUT),
        "the override did not stick"
    );
    stored.copy_value(SettingKey::AskTimeout, &runtime);
    assert_eq!(stored.ask_timeout_secs, 3, "cycling the row records it");
    let wire = stored.to_json();
    assert!(wire.contains("\"ask_timeout_secs\": 3"), "{wire}");
    assert_eq!(SessionSettings::parse(&wire), stored);
}

#[test]
fn the_ask_timeout_row_follows_max_tool_calls() {
    // 两者都在说没人盯着时一轮怎么跑——而按用户的行仍守在菜单末尾。
    let rows = SettingKey::ALL;
    let at = rows
        .iter()
        .position(|row| *row == SettingKey::AskTimeout)
        .expect("listed");
    assert_eq!(rows[at - 1], SettingKey::MaxToolCalls);
    assert_eq!(rows[at + 1], SettingKey::Language);
}

#[test]
fn language_setting_cycles_and_defaults_to_auto() {
    let mut settings = SessionSettings::default();
    assert_eq!(settings.language, LanguageSetting::Auto);
    assert_eq!(settings.value_text(SettingKey::Language, None), "auto");
    // 默认 Auto 不写入 JSON，保持向后兼容。
    assert!(!settings.to_json().contains("language"));

    assert!(settings.cycle(SettingKey::Language));
    assert_eq!(settings.language, LanguageSetting::En);
    assert_eq!(settings.value_text(SettingKey::Language, None), "English");

    assert!(settings.cycle(SettingKey::Language));
    assert_eq!(settings.language, LanguageSetting::Zh);
    assert_eq!(settings.value_text(SettingKey::Language, None), "中文");

    assert!(settings.cycle(SettingKey::Language));
    assert_eq!(settings.language, LanguageSetting::Auto);
}
