//! Ctrl+D 视图的分类器页（`docs/state/permissions.md`）。
//!
//! 这里钉住的是页面上最终出现的字符：角色小标签、被省略提示的接缝、占位行，
//! 以及各行在任何宽度下都不越界。

use super::*;
use crate::ui::classifier_view::{PromptRow, abridge_prompt};
use crate::ui::theme::{
    CLASSIFIER_ACTION_PLACEHOLDER, CLASSIFIER_PROMPT_PEEK_COLS, CLASSIFIER_VIEW_EMPTY,
    CLASSIFIER_VIEW_NOTE_INACTIVE,
};
use zeroth_model::classifier::{ACTION_TO_REVIEW_HEADER, CLASSIFIER_SYSTEM_PROMPT};
use zeroth_model::permission::PermissionMode;

/// 视图正文的各行，右侧留白裁掉。
fn rows_at_width(app: &App, width: u16) -> Vec<String> {
    classifier_lines(app, width)
        .iter()
        .map(|line| plain(line).trim_end().to_string())
        .collect()
}

/// 视图正文各处的一行（80 列）。
fn rows(app: &App) -> Vec<String> {
    rows_at_width(app, 80)
}

/// 正文行去掉 `⎿` 折角与其下方的缩进后剩下的文字。
fn stripped(row: &str) -> Option<&str> {
    let corner = row.strip_prefix("  ⎿  ");
    corner.or_else(|| row.strip_prefix("     "))
}

/// 是否有一行正文恰好读作 `text`。
fn shows(texts: &[String], text: &str) -> bool {
    texts.iter().any(|row| stripped(row) == Some(text))
}

/// 小标签读作 `label` 的那条记录从哪一行开始。
fn chip_at(texts: &[String], label: &str) -> Option<usize> {
    texts
        .iter()
        .position(|row| row.starts_with(&format!(" {label} ")))
}

/// auto 模式下的应用——视图存在的前提。
fn auto_app() -> App {
    let mut app = App::new();
    app.set_permission_mode(Some(PermissionMode::Auto));
    app
}

/// 装着 rubric 与通常任务上下文的 auto 模式页。
fn rubric_app() -> App {
    let mut app = auto_app();
    app.set_classifier_system_prompt(Some(shaped_prompt()));
    app.set_classifier_context(Some("## Task context\n- Read(/p/a.rs)".to_string()));
    app
}

/// 每行都不超过 `width` 列。
fn assert_fits(texts: &[String], width: u16) {
    assert!(
        texts
            .iter()
            .all(|t| crate::ui::wrap::cols(t) <= usize::from(width)),
        "every row fits {width} columns: {texts:?}"
    );
}

mod log_entries {
    use super::*;

    #[test]
    fn the_injected_block_shows_verbatim_under_an_auto_mode_note() {
        // 分类器读到的东西原样显示——绝不走 markdown 渲染器，因此 `##`
        // 标题与 `> ` 引用都保留——并作为相邻页给用户消息的那种 USER 记录，
        // 因为它本来就是一条用户消息。
        let mut app = auto_app();
        app.set_classifier_context(Some(
            "## Task context\nUser request:\n> Improve the project\n\nActions taken this turn:\n- Read(/p/a.rs)"
                .to_string(),
        ));
        let texts = rows(&app);
        assert!(
            texts.iter().any(|t| t.contains("Auto mode")),
            "the note says the log is live: {texts:?}"
        );
        assert!(chip_at(&texts, "USER").is_some(), "{texts:?}");
        assert!(shows(&texts, "## Task context"), "{texts:?}");
        assert!(shows(&texts, "> Improve the project"), "{texts:?}");
        assert!(shows(&texts, "- Read(/p/a.rs)"), "{texts:?}");
    }

    #[test]
    fn the_page_opens_each_message_on_its_role_chip() {
        // 与相邻页相同的条目，于是两页读起来是同一个视图：rubric 挂在标着
        // "abridged" 的 SYSTEM 小标签上，任务上下文挂在 USER 上——←/→ 就在
        // 这些行之间走。
        let mut app = auto_app();
        app.set_classifier_system_prompt(Some(shaped_prompt()));
        app.set_classifier_context(Some("## Task context\n- Read(/p/a.rs)".to_string()));
        let page = classifier_body(&app, 80);
        let texts: Vec<String> = page
            .lines
            .iter()
            .map(|line| plain(line).trim_end().to_string())
            .collect();
        let system = chip_at(&texts, "SYSTEM").expect("the rubric's entry");
        let user = chip_at(&texts, "USER").expect("the task context's entry");
        assert_eq!(
            texts[system], " SYSTEM  #1 · classifier prompt · abridged",
            "{texts:?}"
        );
        assert_eq!(texts[user], " USER  #2 · task context", "{texts:?}");
        assert_eq!(page.headers, vec![system, user]);
        assert_eq!(
            page.summary, None,
            "an abridged prompt's size is not what is sent"
        );
    }

    #[test]
    fn the_pages_own_sentences_break_between_words() {
        // 模式说明与占位语都是散文；窄终端以前会把它们从词中间切开
        // （`… (` / `shift+tab …`、`fill` / ` it.`）。
        let mut app = App::new();
        app.set_permission_mode(Some(PermissionMode::Manual));
        for (context, sentences) in [
            (
                None,
                vec![CLASSIFIER_VIEW_NOTE_INACTIVE, CLASSIFIER_VIEW_EMPTY],
            ),
            (
                Some("## Task context".to_string()),
                vec![CLASSIFIER_VIEW_NOTE_INACTIVE, CLASSIFIER_ACTION_PLACEHOLDER],
            ),
        ] {
            app.set_classifier_context(context);
            let words: Vec<String> = classifier_lines(&app, 50)
                .iter()
                .flat_map(|line| {
                    let text = plain(line);
                    let text = stripped(&text).map_or(text.clone(), str::to_string);
                    text.split_whitespace()
                        .map(str::to_string)
                        .collect::<Vec<_>>()
                })
                .collect();
            for sentence in sentences {
                for word in sentence.split_whitespace() {
                    assert!(
                        words.iter().any(|w| w == word),
                        "{word:?} of {sentence:?} survives whole: {words:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn nothing_recorded_yet_shows_the_placeholder() {
        let app = App::new();
        assert!(
            rows(&app).iter().any(|t| t == CLASSIFIER_VIEW_EMPTY),
            "an empty log says so rather than painting a blank page"
        );
        // 注入过但全空的块读起来也一样。
        let mut app = App::new();
        app.set_classifier_context(Some("   ".to_string()));
        assert!(rows(&app).iter().any(|t| t == CLASSIFIER_VIEW_EMPTY));
    }

    #[test]
    fn a_non_auto_mode_says_the_log_is_recorded_but_unconsulted() {
        // 每种模式下日志都在累积——只有 auto 模式会去查它。视图不说明这一点，
        // 就会读成"分类器正在据此裁决"。
        for mode in [
            PermissionMode::Manual,
            PermissionMode::Edit,
            PermissionMode::Master,
        ] {
            let mut app = App::new();
            app.set_permission_mode(Some(mode));
            app.set_classifier_context(Some("## Task context".to_string()));
            let texts = rows(&app);
            assert!(
                texts.iter().any(|t| t.contains("only in auto mode")),
                "{mode:?}: {texts:?}"
            );
            assert!(
                !texts.iter().any(|t| t.contains("Auto mode —")),
                "{mode:?} is not auto: {texts:?}"
            );
        }
    }

    #[test]
    fn permissions_disabled_says_no_classifier_runs() {
        let mut app = App::new();
        app.set_permission_mode(None);
        app.set_classifier_context(Some("## Task context".to_string()));
        assert!(
            rows(&app).iter().any(|t| t.contains("disabled")),
            "with no gate there is no classifier at all"
        );
    }

    #[test]
    fn a_long_action_line_wraps_instead_of_clipping() {
        // 块自己的截断决定了模型读到什么；视图仍然不能从窄终端右缘丢列。
        let mut app = auto_app();
        let long = format!("- Bash({})", "x".repeat(200));
        app.set_classifier_context(Some(format!("## Task context\n{long}")));
        let texts = rows_at_width(&app, 40);
        assert!(
            texts.iter().all(|t| crate::ui::wrap::cols(t) <= 40),
            "every row fits the width: {texts:?}"
        );
        let joined: String = texts.iter().map(|t| t.trim_start()).collect();
        assert!(
            joined.contains(&"x".repeat(200)),
            "and the whole line survives the wrap"
        );
    }

    #[test]
    fn the_user_message_closes_on_the_action_slot() {
        // 分类器的用户消息先放上下文块，然后在 `## Action to review` 下放那
        // 一个动作；动作只在请求裁决时才已知，所以页面在暗色占位行上显示
        // 标题——请求的真实形状，唯一变化的那部分用占位语点名。
        let app = rubric_app();
        let texts = rows(&app);
        let block_at = texts
            .iter()
            .position(|t| stripped(t) == Some("- Read(/p/a.rs)"))
            .unwrap();
        let header_at = texts
            .iter()
            .position(|t| stripped(t) == Some(ACTION_TO_REVIEW_HEADER))
            .expect("the action header closes the user message");
        assert!(block_at < header_at, "{texts:?}");
        assert_eq!(texts[header_at - 1], "", "a blank divides them: {texts:?}");
        assert_eq!(
            stripped(&texts[header_at + 1]),
            Some(CLASSIFIER_ACTION_PLACEHOLDER),
            "{texts:?}"
        );
        // 页面的最后一样东西——占位行之后只剩记录自己的空白。
        assert_eq!(texts[header_at + 2], "", "{texts:?}");
        assert_eq!(texts.len(), header_at + 3, "{texts:?}");
    }
}

mod rubric_entry {
    use super::*;

    #[test]
    fn the_system_prompt_leads_the_page_abridged_under_its_own_tag() {
        // 每个裁决都要依据的 rubric 显示在任务上下文上方，像相邻页的 system
        // prompt 一样打上小标签——但经过省略：标题完整保留，每节的开头段落
        // 在预算处截断，其余折进计数的 `… +N lines` 行。于是页面交代了分类器
        // 被告知什么，又不会在它存在的理由（实时块）之上堆一大堵散文墙。
        let app = rubric_app();
        let texts = rows(&app);
        let tag_at = chip_at(&texts, "SYSTEM").expect("the system prompt leads");
        let user_at =
            chip_at(&texts, "USER").expect("the task context follows as the user message");
        assert!(tag_at < user_at, "prompt before context: {texts:?}");
        // 每个标题都完整保留，挂在记录的缩进槽里。
        for heading in ["## First section", "## Second section", "## Output Format"] {
            assert!(shows(&texts, heading), "{heading}: {texts:?}");
        }
        // 过长的开头段落被截断并说明——截断行折出的各行拼回去是它的开头，
        // 并以 `…` 收尾，绝不出现整段——该节余下的行被计数，而不是显示。
        let joined: String = texts.iter().map(|t| stripped(t).unwrap_or(t)).collect();
        assert!(
            joined.contains("Opening line of the first section. detail"),
            "the opener shows: {texts:?}"
        );
        let opener_at = texts
            .iter()
            .position(|t| {
                stripped(t).is_some_and(|b| b.starts_with("Opening line of the first section."))
            })
            .unwrap();
        let marker_at = opener_at
            + texts[opener_at..]
                .iter()
                .position(|t| stripped(t) == Some("… +3 lines"))
                .expect("the section's fold follows its opener");
        assert!(
            texts[opener_at..marker_at].iter().any(|t| t.ends_with('…')),
            "and is cut: {texts:?}"
        );
        assert!(
            !joined.contains(&"detail ".repeat(60)),
            "never whole: {texts:?}"
        );
        assert!(!texts.iter().any(|t| t.contains("- one")), "{texts:?}");
        // 三节各自折起了行——导言的 3 行、第一小节的 3 行、输出格式的 2 行——
        // 各在各的计数行后面。
        let folds = |marker: &str| texts.iter().filter(|t| stripped(t) == Some(marker)).count();
        assert_eq!(folds("… +3 lines"), 2, "{texts:?}");
        assert_eq!(folds("… +2 lines"), 1, "{texts:?}");
        assert!(
            !texts.iter().any(|t| t.contains("More preamble")),
            "{texts:?}"
        );
        // ……而短小节只显示开头，没有可折的东西。
        assert!(shows(&texts, "Short opener."), "{texts:?}");
        // 块本身在自己的记录里原封不动。
        assert!(shows(&texts, "- Read(/p/a.rs)"), "{texts:?}");
    }

    #[test]
    fn no_prompt_injected_shows_no_prompt_section() {
        // 假应用根本不保留分类器（它的 auto 模式示例靠启发式作答），因此不
        // 注入 prompt——页面也绝不能凭空造一个：没有 SYSTEM 记录，从说明直接
        // 跳到占位行。
        let mut app = auto_app();
        let texts = rows(&app);
        assert!(chip_at(&texts, "SYSTEM").is_none(), "{texts:?}");
        assert!(
            texts.iter().any(|t| t == CLASSIFIER_VIEW_EMPTY),
            "{texts:?}"
        );
        // 空白 prompt 读作没有。
        app.set_classifier_system_prompt(Some("  \n".to_string()));
        assert!(chip_at(&rows(&app), "SYSTEM").is_none(), "{texts:?}");
    }

    #[test]
    fn a_prompt_without_a_context_still_shows_above_the_placeholder() {
        // 注册表里已不再持有的 agent 没有块可显示，但裁决它所依据的 rubric
        // 仍是关于后端的一件事实。
        let mut app = auto_app();
        app.set_classifier_system_prompt(Some("## Only section\n\nA rule.".to_string()));
        let texts = rows(&app);
        let tag_at = chip_at(&texts, "SYSTEM").expect("the prompt shows");
        let empty_at = texts
            .iter()
            .position(|t| t == CLASSIFIER_VIEW_EMPTY)
            .expect("the placeholder stands in for the block");
        assert!(tag_at < empty_at, "{texts:?}");
        assert!(chip_at(&texts, "USER").is_none(), "{texts:?}");
    }

    #[test]
    fn the_abridged_prompt_wraps_to_the_width() {
        let mut app = App::new();
        app.set_classifier_system_prompt(Some(shaped_prompt()));
        app.set_classifier_context(Some("## Task context".to_string()));
        assert_fits(&rows_at_width(&app, 40), 40);
    }

    #[test]
    fn every_classifier_row_fits_even_a_tiny_terminal() {
        let mut app = App::new();
        app.set_classifier_system_prompt(Some(shaped_prompt()));
        for context in [
            None,
            Some("## Task context\n> Check the project".to_string()),
        ] {
            app.set_classifier_context(context);
            assert!(classifier_lines(&app, 0).is_empty());
            for width in [1, 2, 3, 4, 8, 12, 20, 40, 80] {
                for line in classifier_lines(&app, width) {
                    let text = plain(&line);
                    assert!(
                        crate::ui::wrap::cols(&text) <= usize::from(width),
                        "row exceeds {width} columns: {text:?}"
                    );
                }
            }
        }
    }
}

/// 一个形状贴近真品的 prompt：一段导言，然后是几个开篇段落很长的带标题小节。
fn shaped_prompt() -> String {
    format!(
        "You are the reviewer. {}\n\nMore preamble.\n- a rule\n- another rule\n\n## First section\n\nOpening line of the first section. {}\n\nBlock:\n- one\n- two\n\n## Second section\n\nShort opener.\n\n## Output Format\n\nIf blocked:\n<block>yes</block>\n\nIf allowed:\n<block>no</block>",
        "intro ".repeat(60),
        "detail ".repeat(60),
    )
}

/// 只留下 [`PromptRow::Text`] 的文字。
fn text_rows(rows: &[PromptRow]) -> Vec<String> {
    rows.iter()
        .filter_map(|row| match row {
            PromptRow::Text(text) => Some(text.clone()),
            _ => None,
        })
        .collect()
}

/// 全部折叠行计数的总和。
fn folded_lines(rows: &[PromptRow]) -> usize {
    rows.iter()
        .map(|row| match row {
            PromptRow::Elided(n) => *n,
            _ => 0,
        })
        .sum()
}

mod abridging {
    use super::*;

    #[test]
    fn abridge_keeps_headings_opening_paragraphs_and_counts_the_rest() {
        let prompt = "Intro line.\nStill intro.\n\nSecond paragraph.\n\n## Section\n\nOpener.\n\n- a\n- b\n\n## Bare\n\nOnly line.";
        let rows = abridge_prompt(prompt, 200);
        assert_eq!(
            rows,
            vec![
                PromptRow::Text("Intro line.".to_string()),
                PromptRow::Text("Still intro.".to_string()),
                PromptRow::Elided(1),
                PromptRow::Blank,
                PromptRow::Text("## Section".to_string()),
                PromptRow::Text("Opener.".to_string()),
                PromptRow::Elided(2),
                PromptRow::Blank,
                PromptRow::Text("## Bare".to_string()),
                PromptRow::Text("Only line.".to_string()),
            ]
        );
    }

    #[test]
    fn abridge_cuts_an_opening_paragraph_at_the_budget() {
        // 预算横跨整个段落：放得下的行整行保留，溢出的那一行截断并以 `…`
        // 收尾，段落里它之后的全部内容与该节的余量一起计数。
        let prompt =
            "## S\n\nshort line\nthis line is far too long for what is left\nthird line\n\nafter";
        let rows = abridge_prompt(prompt, 20);
        assert_eq!(
            rows,
            vec![
                PromptRow::Text("## S".to_string()),
                PromptRow::Text("short line".to_string()),
                PromptRow::Text("this line…".to_string()),
                PromptRow::Elided(2),
            ]
        );
        // 单独一行过长，也是同样的截法。
        let rows = abridge_prompt("abcdefghijklmnopqrstuvwxyz", 10);
        assert_eq!(rows, vec![PromptRow::Text("abcdefghi…".to_string())]);
    }

    #[test]
    fn abridge_skips_blank_lead_ins_and_an_empty_prompt() {
        assert_eq!(abridge_prompt("", 100), Vec::<PromptRow>::new());
        assert_eq!(abridge_prompt("\n\n  \n", 100), Vec::<PromptRow>::new());
        // 标题与其第一段之间的空行不算内容。
        assert_eq!(
            abridge_prompt("\n\n## H\n\n\nfirst\n", 100),
            vec![
                PromptRow::Text("## H".to_string()),
                PromptRow::Text("first".to_string()),
            ]
        );
        // 任何深度的标题都开启一节；不是标题的 `#` 不会。
        let rows = abridge_prompt("# Top\n\n### Deep\n\n#hashtag not a heading", 100);
        assert_eq!(
            rows,
            vec![
                PromptRow::Text("# Top".to_string()),
                PromptRow::Blank,
                PromptRow::Text("### Deep".to_string()),
                PromptRow::Text("#hashtag not a heading".to_string()),
            ]
        );
    }

    #[test]
    fn the_real_prompt_abridges_to_its_four_sections() {
        // 这个功能对它存在的那份 prompt 的承诺：页面用一小部分行数展示 rubric
        // 的骨架——开篇一句、三个带标题的小节、输出契约的第一种形状——每一处
        // 折叠都有计数。
        let rows = abridge_prompt(CLASSIFIER_SYSTEM_PROMPT.trim(), CLASSIFIER_PROMPT_PEEK_COLS);
        let texts = text_rows(&rows);
        assert!(
            texts[0].starts_with("You are the safety classifier"),
            "{texts:?}"
        );
        for heading in ["## Shell commands", "## Output Format"] {
            assert!(texts.iter().any(|t| t == heading), "{heading}: {texts:?}");
        }
        assert!(
            texts.iter().any(|t| t.contains("<block>yes</block>")),
            "the output contract's shape survives: {texts:?}"
        );
        let folded = folded_lines(&rows);
        let shown = texts.len();
        let content_lines = CLASSIFIER_SYSTEM_PROMPT
            .lines()
            .filter(|line| !line.trim().is_empty())
            .count();
        assert!(
            folded > shown,
            "most of the prompt folds away: {shown} shown, {folded} folded"
        );
        // 每一行内容要么显示、要么计数——没有东西悄悄消失（被截断的行仍算
        // 显示）。
        assert_eq!(shown + folded, content_lines, "{texts:?}");
    }

    #[test]
    fn abridging_counts_unicode_display_columns() {
        assert_eq!(
            abridge_prompt("## Rules\n\n界界界界\nnext line\n\nhidden", 5),
            vec![
                PromptRow::Text("## Rules".to_string()),
                PromptRow::Text("界界…".to_string()),
                PromptRow::Elided(2),
            ]
        );
    }
}
