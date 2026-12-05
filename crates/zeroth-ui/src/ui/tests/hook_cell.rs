//! hook 运行单元格——内联折叠成 `● Ran 1 Stop hook`，在 Ctrl+O 里展开
//! （`docs/tools/hooks.md` 的 *The hook-run cell*）。

use super::*;
use crate::ui::hook_cell::{hook_duration, hook_report_full_lines};
use crate::ui::theme::{tool_dim_color, tool_fail_color, tool_ok_color, tool_output_color};
use crate::ui::wrap::cols;
use zeroth_model::hooks::{HookReport, HookSaid, RanHook};

const FEEDBACK: &str = "Stop hook feedback: There are uncommitted Git changes.";

/// 一个跑过的 hook：命令、配置来源、耗时、它说了什么。
fn ran(command: &str, millis: u64, said: Vec<HookSaid>) -> RanHook {
    RanHook {
        command: command.to_string(),
        config: Some("~/.zeroth/hooks.json".to_string()),
        millis,
        said,
    }
}

/// Step 事件的报告。
fn stop(hooks: Vec<RanHook>) -> HookReport {
    HookReport {
        event: "Stop".to_string(),
        hooks,
        warnings: Vec::new(),
    }
}

/// 用户工作区里那个检查 git 的脚本。
fn check_git(said: Vec<HookSaid>) -> RanHook {
    ran("bash \"$HOME/.zeroth/hooks/check-git.sh\"", 412, said)
}

/// 单元格各行的文字，右侧留白裁掉。
fn texts(lines: &[Line]) -> Vec<String> {
    lines
        .iter()
        .map(|line| plain(line).trim_end().to_string())
        .collect()
}

/// 内联（折叠）单元格的文字。
fn inline(report: &HookReport, width: u16) -> Vec<String> {
    texts(&hook_report_lines(report, width))
}

/// Ctrl+O 展开后的文字。
fn expanded(report: &HookReport, width: u16) -> Vec<String> {
    texts(&hook_report_full_lines(report, width))
}

/// `line` 上包含 `needle` 的那个 span 的样式。
fn style_of(line: &Line, needle: &str) -> Style {
    line.spans
        .iter()
        .find(|span| span.content.contains(needle))
        .unwrap_or_else(|| panic!("no span holds {needle:?}: {line:?}"))
        .style
}

/// `n` 行编号文本作为一条消息：单元格里的一行，折成 `n` 个显示行。
fn lines_of(n: usize) -> HookSaid {
    HookSaid::Message(
        (1..=n)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

/// 发生错误、点名自己的 hook。
fn broken(command: &str) -> HookSaid {
    HookSaid::error("Stop", &format!("hook {command} failed (exit 1): offline"))
}

mod collapsed {
    use super::*;

    #[test]
    fn a_stop_block_shows_the_count_and_the_feedback_over_it() {
        // 最初的缺口：一个让 agent 继续干活的 Stop hook 内联时什么都不显示。
        // 它的单元格就是 Claude Code 的形状——圆点下的计数、提示，以及
        // agent 继续时依据的反馈，挂在折角之下。
        let report = stop(vec![check_git(vec![HookSaid::Feedback(FEEDBACK.into())])]);
        assert_eq!(
            inline(&report, 80),
            vec![
                "● Ran 1 Stop hook (ctrl+o to expand)",
                "  ⎿  Stop hook feedback: There are uncommitted Git changes.",
            ]
        );
    }

    #[test]
    fn the_header_wraps_under_its_bullet_where_one_row_cannot_hold_it() {
        // 已提交的一行宽过终端时会在边缘被切，因此在窄终端上页头改为折行——
        // 提示仍然暗色，最后一行放不下时独占一行。
        let report = HookReport {
            event: "UserPromptSubmit".to_string(),
            hooks: vec![
                ran("./a.sh", 1, Vec::new()),
                ran("./b.sh", 1, vec![HookSaid::Message("ok".into())]),
            ],
            warnings: Vec::new(),
        };
        let lines = hook_report_lines(&report, 32);
        assert_eq!(
            texts(&lines),
            vec![
                "● Ran 2 UserPromptSubmit hooks",
                "  (ctrl+o to expand)",
                "  ⎿  ok",
            ]
        );
        assert_eq!(
            style_of(&lines[1], "(ctrl+o to expand)").fg,
            Some(tool_dim_color())
        );
        assert_eq!(style_of(&lines[0], "●").fg, Some(tool_ok_color()));
        for width in [12u16, 20, 24, 40] {
            for row in texts(&hook_report_lines(&report, width)) {
                assert!(cols(&row) <= usize::from(width), "{row:?} at {width}");
            }
            for row in texts(&hook_report_full_lines(&report, width)) {
                assert!(cols(&row) <= usize::from(width), "{row:?} at {width}");
            }
        }
    }

    #[test]
    fn every_hook_is_counted_and_each_row_opens_its_own_corner() {
        let report = stop(vec![
            ran("./notify.sh", 9, Vec::new()),
            check_git(vec![
                HookSaid::Feedback(FEEDBACK.into()),
                HookSaid::Message("Checked 4 files".into()),
            ]),
        ]);
        assert_eq!(
            inline(&report, 80),
            vec![
                "● Ran 2 Stop hooks (ctrl+o to expand)",
                "  ⎿  Stop hook feedback: There are uncommitted Git changes.",
                "  ⎿  Checked 4 files",
            ],
            "a silent hook is counted, never given a row"
        );
    }

    #[test]
    fn a_long_row_wraps_under_its_own_text_not_under_the_corner() {
        // Claude Code 的 Ink 盒把折行送回 `⎿` 之下；这里的单元格让每个续行
        // 都挂在文字下方，和工具输出一样。
        let reason = "Stop hook feedback: There are uncommitted Git changes. Review the changes \
                      and commit the relevant files with a descriptive commit message before \
                      finishing.";
        let report = stop(vec![check_git(vec![HookSaid::Feedback(reason.into())])]);
        let rows = inline(&report, 60);
        assert_eq!(rows[0], "● Ran 1 Stop hook (ctrl+o to expand)");
        assert!(rows[1].starts_with("  ⎿  Stop hook feedback: "), "{rows:?}");
        assert!(rows.len() > 2, "the reason wraps at 60 columns: {rows:?}");
        for row in &rows[2..] {
            assert!(
                row.starts_with("     ") && !row.starts_with("      "),
                "a continuation hangs under the text: {row:?} in {rows:?}"
            );
        }
        assert!(rows.iter().all(|row| cols(row) <= 60), "{rows:?}");
    }

    #[test]
    fn a_long_row_folds_like_a_tool_cell_and_leaves_the_hint_to_the_header() {
        // 四行之后折成 `… +N lines`——页头已经写了 `ctrl+o to expand`，所以
        // 折叠行不再重复。
        let rows = inline(&stop(vec![check_git(vec![lines_of(6)])]), 80);
        assert_eq!(
            rows,
            vec![
                "● Ran 1 Stop hook (ctrl+o to expand)",
                "  ⎿  line 1",
                "     line 2",
                "     line 3",
                "     … +3 lines",
            ]
        );
        // 恰好四行时整行显示：再藏一行提示就等于白付一行。
        let rows = inline(&stop(vec![check_git(vec![lines_of(4)])]), 80);
        assert_eq!(rows.len(), 5, "header and four rows: {rows:?}");
        assert_eq!(rows[4], "     line 4");
    }

    #[test]
    fn each_row_folds_on_its_own_so_no_row_hides_behind_another() {
        // 整体折叠正文时，一条长反馈会把后面的错误顶出视野——红圆点下看不到
        // 红行。各行自己折叠，于是每一行的头都露着。
        let report = stop(vec![
            check_git(vec![lines_of(6)]),
            ran("./notify.sh", 9, vec![broken("./notify.sh")]),
        ]);
        let lines = hook_report_lines(&report, 80);
        assert_eq!(
            texts(&lines),
            vec![
                "● Ran 2 Stop hooks (ctrl+o to expand)",
                "  ⎿  line 1",
                "     line 2",
                "     line 3",
                "     … +3 lines",
                "  ⎿  Stop hook error: ./notify.sh failed (exit 1): offline",
            ]
        );
        assert_eq!(
            style_of(&lines[5], "Stop hook error").fg,
            Some(tool_fail_color())
        );
        // 六条单行消息就是六行：没有哪条该被折叠藏掉。
        let said = (1..=6)
            .map(|n| HookSaid::Message(format!("message {n}")))
            .collect();
        let rows = inline(&stop(vec![check_git(said)]), 80);
        assert_eq!(rows.len(), 7, "the header and every message: {rows:?}");
        assert_eq!(rows[6], "  ⎿  message 6");
    }

    #[test]
    fn the_fold_counts_the_display_rows_a_wrapped_row_hides() {
        // 一条折行后的长反馈越过折叠线：提示数的是 Ctrl+O 多出来的显示行，
        // 不是那一条源行。
        let reason = format!("Stop hook feedback: {}", "word ".repeat(80));
        let report = stop(vec![check_git(vec![HookSaid::Feedback(
            reason.trim_end().into(),
        )])]);
        let rows = inline(&report, 40);
        assert_eq!(rows.len(), 5, "header, three rows, the fold: {rows:?}");
        let hidden: usize = rows[4]
            .trim_start()
            .strip_prefix("… +")
            .and_then(|rest| rest.strip_suffix(" lines"))
            .and_then(|n| n.parse().ok())
            .unwrap_or_else(|| panic!("a fold row: {:?}", rows[4]));
        assert!(
            hidden > 1,
            "the wrapped rows past the fold are counted: {rows:?}"
        );
    }
}

mod ink {
    use super::*;

    #[test]
    fn a_working_hook_is_a_green_bullet_with_feedback_as_output() {
        let lines = hook_report_lines(
            &stop(vec![check_git(vec![HookSaid::Feedback(FEEDBACK.into())])]),
            80,
        );
        assert_eq!(style_of(&lines[0], "●").fg, Some(tool_ok_color()));
        assert_eq!(
            style_of(&lines[1], "Stop hook feedback").fg,
            Some(tool_output_color())
        );
        assert_eq!(
            style_of(&lines[0], "(ctrl+o to expand)").fg,
            Some(tool_dim_color()),
            "the hint is dim"
        );
    }

    #[test]
    fn a_hook_that_broke_is_a_red_row_and_turns_the_bullet_red() {
        let report = stop(vec![check_git(vec![HookSaid::Error(
            "Stop hook error: failed (exit 1): git: not found".into(),
        )])]);
        let lines = hook_report_lines(&report, 80);
        assert_eq!(style_of(&lines[0], "●").fg, Some(tool_fail_color()));
        assert_eq!(
            style_of(&lines[1], "Stop hook error").fg,
            Some(tool_fail_color())
        );
    }

    #[test]
    fn context_is_dim_and_a_config_problem_is_red_after_the_hooks() {
        let report = HookReport {
            event: "SessionStart".to_string(),
            hooks: vec![ran(
                "./git-status.sh",
                34,
                vec![HookSaid::Context {
                    row: "Context added by SessionStart hook".into(),
                    text: "On branch main".into(),
                }],
            )],
            warnings: vec![
                "hooks.json: SessionStart matcher \"[\" is not a valid regex — skipped".into(),
            ],
        };
        let lines = hook_report_lines(&report, 100);
        assert_eq!(
            texts(&lines),
            vec![
                "● Ran 1 SessionStart hook (ctrl+o to expand)",
                "  ⎿  Context added by SessionStart hook",
                "  ⎿  hooks.json: SessionStart matcher \"[\" is not a valid regex — skipped",
            ],
            "the text added is Ctrl+O's alone"
        );
        assert_eq!(
            style_of(&lines[1], "Context added").fg,
            Some(tool_dim_color())
        );
        assert_eq!(
            style_of(&lines[2], "hooks.json").fg,
            Some(tool_fail_color())
        );
        assert_eq!(style_of(&lines[0], "●").fg, Some(tool_fail_color()));
    }
}

mod expanded {
    use super::*;

    #[test]
    fn each_hook_lists_its_time_and_file_then_what_it_said() {
        // 用户自己的例子，在 Ctrl+O 里：跑过的命令，然后是它说的话——跑了
        // 多个 hook 时，因此能对上是哪一个。
        let report = stop(vec![
            ran("./notify.sh", 9, Vec::new()),
            check_git(vec![HookSaid::Feedback(FEEDBACK.into())]),
        ]);
        assert_eq!(
            expanded(&report, 80),
            vec![
                "● Ran 2 Stop hooks",
                "  ⎿  ./notify.sh (9ms)",
                "     Config: ~/.zeroth/hooks.json",
                "  ⎿  bash \"$HOME/.zeroth/hooks/check-git.sh\" (412ms)",
                "     Config: ~/.zeroth/hooks.json",
                "  ⎿  Stop hook feedback: There are uncommitted Git changes.",
            ]
        );
    }

    #[test]
    fn a_broken_hook_is_named_inline_but_not_twice_under_its_own_line() {
        // 折叠时各行不带着自己的 hook，所以错误行要说明是哪个 hook 坏了；
        // 展开时它就在那个 hook 的行下方，那行已经说了。
        let report = stop(vec![
            ran("./notify.sh", 9, vec![broken("./notify.sh")]),
            check_git(vec![HookSaid::Feedback(FEEDBACK.into())]),
        ]);
        assert_eq!(
            inline(&report, 80),
            vec![
                "● Ran 2 Stop hooks (ctrl+o to expand)",
                "  ⎿  Stop hook feedback: There are uncommitted Git changes.",
                "  ⎿  Stop hook error: ./notify.sh failed (exit 1): offline",
            ]
        );
        let full = hook_report_full_lines(&report, 80);
        assert_eq!(
            texts(&full),
            vec![
                "● Ran 2 Stop hooks",
                "  ⎿  ./notify.sh (9ms)",
                "     Config: ~/.zeroth/hooks.json",
                "  ⎿  Stop hook error: failed (exit 1): offline",
                "  ⎿  bash \"$HOME/.zeroth/hooks/check-git.sh\" (412ms)",
                "     Config: ~/.zeroth/hooks.json",
                "  ⎿  Stop hook feedback: There are uncommitted Git changes.",
            ]
        );
        assert_eq!(
            style_of(&full[3], "Stop hook error").fg,
            Some(tool_fail_color()),
            "still red under its hook"
        );
    }

    #[test]
    fn added_context_and_its_text_show_and_the_cell_never_folds() {
        let report = HookReport {
            event: "UserPromptSubmit".to_string(),
            hooks: vec![RanHook {
                config: None,
                ..ran(
                    "./branch.sh",
                    1_250,
                    vec![HookSaid::Context {
                        row: "Context added by UserPromptSubmit hook".into(),
                        text: "branch: main\nahead by 2".into(),
                    }],
                )
            }],
            warnings: Vec::new(),
        };
        let lines = hook_report_full_lines(&report, 80);
        assert_eq!(
            texts(&lines),
            vec![
                "● Ran 1 UserPromptSubmit hook",
                "  ⎿  ./branch.sh (1.2s)",
                "  ⎿  Context added by UserPromptSubmit hook",
                "     branch: main",
                "     ahead by 2",
            ],
            "a hook from no file has no Config row"
        );
        assert_eq!(
            style_of(&lines[3], "branch: main").fg,
            Some(tool_dim_color())
        );
    }
}

mod text_and_time {
    use super::*;

    #[test]
    fn a_tab_in_what_a_hook_said_is_spaced_out_not_lost() {
        // hook 输出常常是工具的输出（`git status` 用制表符缩进），而制表符
        // 画出来是空的——`modified:src/a.rs`——所以单元格像工具输出那样把它
        // 换成空格，内联与 Ctrl+O 都一样。
        let report = stop(vec![check_git(vec![
            HookSaid::Feedback("Stop hook feedback: commit first:\n\tmodified:\tsrc/a.rs".into()),
            HookSaid::Context {
                row: "Context added by Stop hook".into(),
                text: "\tbranch\tmain".into(),
            },
        ])]);
        for rows in [inline(&report, 80), expanded(&report, 80)] {
            assert!(rows.iter().all(|row| !row.contains('\t')), "{rows:?}");
            assert!(
                rows.iter().any(|row| row.contains("modified:    src/a.rs")),
                "{rows:?}"
            );
        }
        assert!(
            expanded(&report, 80)
                .iter()
                .any(|row| row.contains("branch    main")),
            "the context's text too"
        );
    }

    #[test]
    fn a_hooks_time_reads_in_the_unit_that_fits() {
        assert_eq!(hook_duration(0), "0ms");
        assert_eq!(hook_duration(999), "999ms");
        assert_eq!(hook_duration(1_000), "1.0s");
        assert_eq!(hook_duration(12_345), "12.3s");
        assert_eq!(hook_duration(59_999), "59.9s");
        assert_eq!(hook_duration(65_000), "1m 5s");
    }

    #[test]
    fn a_cell_with_only_a_config_problem_counts_no_hooks() {
        let report = HookReport {
            event: "Stop".to_string(),
            hooks: Vec::new(),
            warnings: vec!["hooks.json: Stop handler of type \"prompt\" is skipped".into()],
        };
        assert_eq!(
            inline(&report, 80),
            vec![
                "● Ran 0 Stop hooks (ctrl+o to expand)",
                "  ⎿  hooks.json: Stop handler of type \"prompt\" is skipped",
            ]
        );
    }
}
