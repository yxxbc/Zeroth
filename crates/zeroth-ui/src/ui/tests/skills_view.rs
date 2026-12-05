//! 内联 `/skills` 菜单的渲染（`docs/tools/skills.md`）。
//!
//! 断言钉的是最终画在终端上的行：标题、计数、搜索行、状态标记、值列的对齐、
//! 折行与截断，以及矮终端下的窗口。期望值原样保留。

use zeroth_model::input::{KeyCode, KeyEvent, KeyModifiers};

use super::*;
use crate::ui::theme::{
    GAP_ROWS, SKILLS_HINT, SKILLS_NO_MATCH, SKILLS_NONE_FOUND, SKILLS_OFF_MARK, SKILLS_ON_MARK,
    SKILLS_SESSION_OFF, SKILLS_TITLE, STATUS_GAP_ROWS, STATUS_ROWS, model_active_color,
    model_meta_color, model_selected_color, settings_value_color, settings_value_off_color,
};
use zeroth_model::skills::SkillMetadata;

/// 第一条技能在页面上占的行：顶边（0）、标题（1）、计数（2）、间隔（3）、
/// 搜索（4）、间隔（5）——适用时，会话关闭提示会占计数下方的行。
const SKILL_ROW: u16 = 6;

/// 没有提示时 `❯` 搜索行所在的页行。
const QUERY_ROW: u16 = 4;

/// 放得下任何整页的终端高度。
const TALL: u16 = 200;

/// 放不下 [`eight_skill_app`] 的整页（17 行），但放得下保留页头的紧凑页
/// （12 行）。
const SHORT: u16 = 15;

fn skill_meta(name: &str, description: &str) -> SkillMetadata {
    SkillMetadata {
        name: name.to_string(),
        description: description.to_string(),
        dir: std::path::PathBuf::from("/skills").join(name),
        path: std::path::PathBuf::from("/skills")
            .join(name)
            .join("SKILL.md"),
    }
}

/// 菜单开着、列两条技能、第二条关闭的应用。
fn two_skill_app() -> App {
    let mut app = App::new();
    app.open_skills_menu(
        vec![
            skill_meta("commit-helper", "Write a commit message in house style"),
            skill_meta("dataviz", "Charts and dashboards"),
        ],
        ["dataviz".to_string()].into_iter().collect(),
        true,
        vec!["~/.zeroth/skills".to_string()],
    );
    app
}

/// 按边界面使用的方式、以自然高度绘制菜单——否则列表的 `Min(0)` 会撑开，
/// 把下方的行推走。
fn paint_menu(app: &App, width: u16) -> Buffer {
    let height = skills_menu_height(app, width, 200).expect("the menu is open");
    let mut buf = buffer(width, height);
    render_skills_menu(buf.area, &mut buf, app);
    buf
}

/// 把缓冲区整个摊成用换行连接的文字。
fn frame_text(buf: &Buffer, width: u16) -> String {
    let mut text = String::new();
    for y in 0..buf.area.height {
        if y > 0 {
            text.push('\n');
        }
        text.push_str(&row(buf, y, width));
    }
    text
}

/// 把菜单整页画成一个纯文本行列表。
fn page_rows(app: &App, width: u16) -> Vec<String> {
    page_rows_at(app, width, TALL)
}

/// `height` 行高的终端上，菜单整页的纯文本行。
fn page_rows_at(app: &App, width: u16, height: u16) -> Vec<String> {
    crate::ui::skills_view::skills_view_lines(app, width, height)
        .iter()
        .map(|l| plain(l).trim_end().to_string())
        .collect()
}

/// 页面上是不是一条横线。
fn rule_row(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c == '─')
}

/// `needle` 在 `y` 行上的起始显示列——逐格走：`→`、`✔`、`◯` 等多字节字形
/// 只占一格，按字符串字节偏移取列会偏到它右边。
fn column_of(buf: &Buffer, y: u16, width: u16, needle: &str) -> u16 {
    (0..width)
        .find(|&x| {
            (x..width)
                .map(|cx| buf[(cx, y)].symbol())
                .collect::<String>()
                .starts_with(needle)
        })
        .unwrap_or_else(|| panic!("{needle:?} on row {y}: {:?}", row(buf, y, width)))
}

/// `y` 行上 `needle` 第一次出现处的格子颜色——沿用设置页测试的写法。
fn colour_of(buf: &Buffer, y: u16, width: u16, needle: &str) -> ratatui::style::Color {
    buf[(column_of(buf, y, width, needle), y)].fg
}

/// 用户模拟清单上的七条技能，全部开启。
fn seven_skill_app() -> App {
    let mut app = App::new();
    app.open_skills_menu(
        vec![
            skill_meta("frontend-design", "Shape an intentional interface"),
            skill_meta("zeroth-project", "Answer questions about Zeroth"),
            skill_meta("linting", "Run the linter in house style"),
            skill_meta("release-notes", "Draft release notes"),
            skill_meta("docs", "Write project documentation"),
            skill_meta("alpha", "The alpha skill"),
            skill_meta("beta", "The beta skill"),
        ],
        Default::default(),
        true,
        vec!["~/.zeroth/skills".to_string()],
    );
    app
}

/// 八条技能、`pdf` 关闭的应用——足够让三行窗口在中部选中时两侧都藏行。首个
/// 名字最长，只按视口内的行定值列宽会在窗口滚动时移动。
fn eight_skill_app() -> App {
    let names = [
        "commit-message-helper",
        "dataviz",
        "haiku-writer",
        "linting",
        "pdf",
        "changelog",
        "docs",
        "linter",
    ];
    let mut app = App::new();
    app.open_skills_menu(
        names
            .iter()
            .map(|name| skill_meta(name, &format!("What {name} does")))
            .collect(),
        ["pdf".to_string()].into_iter().collect(),
        true,
        vec!["~/.zeroth/skills".to_string()],
    );
    app
}

/// 选中过滤后列表的第 `i` 行。
fn highlight(app: &mut App, i: usize) {
    app.menus.skills_menu.as_mut().expect("open").selected = i;
}

/// `texts` 里有几行是技能行（带状态标记）。
fn count_skill_rows(texts: &[String]) -> usize {
    texts
        .iter()
        .filter(|t| value_mark_column(t).is_some())
        .count()
}

/// 这一行的 `✔`/`◯` 状态标记所在的显示列；没有标记为 `None`。
fn value_mark_column(text: &str) -> Option<usize> {
    text.find(SKILLS_ON_MARK)
        .or_else(|| text.find(SKILLS_OFF_MARK))
        .map(|i| crate::ui::wrap::cols(&text[..i]))
}

mod header {
    use super::*;

    #[test]
    fn each_skill_shows_its_state_and_the_first_is_marked() {
        let buf = paint_menu(&two_skill_app(), 78);
        let text = frame_text(&buf, 78);
        assert!(
            text.contains("→ commit-helper") && text.contains("enabled"),
            "{text}"
        );
        assert!(
            text.contains("dataviz") && text.contains("disabled"),
            "{text}"
        );
        // 计数器、高亮行自己的说明，以及按键提示。
        assert!(text.contains("(1/2)"), "{text}");
        assert!(
            text.contains("Write a commit message in house style"),
            "the description names the highlighted skill: {text}"
        );
        assert!(text.contains(SKILLS_HINT), "{text}");
    }

    #[test]
    fn the_whole_page_lists_five_skills_under_the_search_prompt() {
        // 用户模拟稿：标题在计数之上、间隔、搜索行、间隔、五行的 `→` 正对
        // `❯`、计数与高亮技能的说明吊在名字下、间隔、提示说 Space 切换。
        let rule = "─".repeat(78);
        assert_eq!(
            page_rows(&seven_skill_app(), 78),
            [
                rule.as_str(),
                "  Skills",
                "  7 skills · 7 enabled",
                "",
                "  ❯",
                "",
                "  → frontend-design   ✔ enabled",
                "    zeroth-project    ✔ enabled",
                "    linting           ✔ enabled",
                "    release-notes     ✔ enabled",
                "    docs              ✔ enabled",
                "    (1/7)",
                "",
                "    Shape an intentional interface",
                "",
                "  Type to search · Space to toggle · Esc to cancel",
                rule.as_str(),
            ]
        );
    }

    #[test]
    fn the_page_opens_on_a_title_over_the_skill_count() {
        // 各页共用的页头（`/hooks`、`/mcp`）：标题紧贴顶边、穿同一套标题
        // 装扮，目录大小在它下面，然后一个间隔与搜索行。
        let app = two_skill_app();
        let lines = crate::ui::skills_view::skills_view_lines(&app, 78, TALL);
        let texts: Vec<String> = lines
            .iter()
            .map(|l| plain(l).trim_end().to_string())
            .collect();
        assert_eq!(texts[1], format!("  {SKILLS_TITLE}"), "{texts:?}");
        assert!(wears_the_title_dress(&lines[1]), "{:?}", lines[1]);
        assert_eq!(texts[2], "  2 skills · 1 enabled", "{texts:?}");
        assert_eq!(texts[3], "", "{texts:?}");
        assert!(texts[4].contains('❯'), "the search line follows: {texts:?}");
    }

    #[test]
    fn the_count_line_is_dim_and_counts_the_catalog_not_the_search() {
        // `(n/total)` 计数器已经跟着搜索；页头说的是装了什么，查询不能让它
        // 缩水。
        let mut app = two_skill_app();
        for c in "dataviz".chars() {
            app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        let buf = paint_menu(&app, 78);
        assert_eq!(row(&buf, 2, 78).trim_end(), "  2 skills · 1 enabled");
        assert_eq!(
            buf[(2, 2)].fg,
            model_meta_color(),
            "dim, like /hooks' count"
        );
    }

    #[test]
    fn the_count_follows_a_toggle_in_the_same_frame() {
        let mut app = two_skill_app();
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(page_rows(&app, 78)[2], "  2 skills · 0 enabled");
    }

    #[test]
    fn a_lone_skill_is_counted_in_the_singular() {
        let mut app = App::new();
        app.open_skills_menu(
            vec![skill_meta("pdf", "d")],
            Default::default(),
            true,
            vec![],
        );
        assert_eq!(page_rows(&app, 78)[2], "  1 skill · 1 enabled");
    }

    #[test]
    fn an_empty_catalog_counts_zero_with_no_enabled_clause() {
        // “0 skills · 0 enabled”把同一件事说了两遍；空列表由下面的占位语
        // 回答。
        let mut app = App::new();
        app.open_skills_menu(
            Vec::new(),
            Default::default(),
            true,
            vec!["~/.zeroth/skills".to_string()],
        );
        assert_eq!(page_rows(&app, 78)[2], "  0 skills");
    }

    #[test]
    fn the_height_is_the_chrome_plus_the_listed_rows() {
        let mut app = two_skill_app();
        let full = skills_menu_height(&app, 78, 200).expect("open");
        // 收窄搜索会缩短列表——区域也随之缩短。
        for c in "dataviz".chars() {
            app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        let narrowed = skills_menu_height(&app, 78, 200).expect("open");
        assert_eq!(narrowed + 1, full, "one row fewer");
        // ……且被夹到终端高度。
        assert_eq!(skills_menu_height(&app, 78, 5), Some(5));
        // 关闭后根本没有菜单高度。
        app.close_skills_menu();
        assert_eq!(skills_menu_height(&app, 78, 200), None);
    }

    #[test]
    fn the_menu_reserves_the_running_turn_strip_above_it() {
        // `/skills` 只取代输入区——流式条带保留自己的行，回合中打开它绝不会
        // 遮住正在执行的内容。
        let mut app = two_skill_app();
        let idle = skills_menu_height(&app, 78, 200).expect("open");
        app.begin_stream();
        app.start_tool("Bash", "cargo test", None);
        let preview = preview_rows(&app, 78);
        assert!(preview > 0, "the running tool previews mid-turn");
        let strip = preview + GAP_ROWS + STATUS_ROWS + STATUS_GAP_ROWS;
        assert_eq!(skills_menu_height(&app, 78, 200), Some(idle + strip));
    }
}

mod values {
    use super::*;

    #[test]
    fn an_on_value_and_an_off_value_are_coloured_apart() {
        // 顺着值列扫一眼就该看出哪个是活的——`/settings` 菜单的双色规则，
        // 在这里原样用于这两个词。
        let buf = paint_menu(&two_skill_app(), 78);
        assert_eq!(
            colour_of(&buf, SKILL_ROW, 78, "enabled"),
            settings_value_color()
        );
        assert_eq!(
            colour_of(&buf, SKILL_ROW + 1, 78, "disabled"),
            settings_value_off_color()
        );
    }

    #[test]
    fn every_value_leads_with_its_state_mark() {
        // `/login` 行的标记：眼睛顺着一列名字找的是勾，所以只有它穿绿色
        // ——选中行也是——圆圈保持暗色。两者坐进同一列。
        let buf = paint_menu(&two_skill_app(), 78);
        let on = row(&buf, SKILL_ROW, 78);
        let off = row(&buf, SKILL_ROW + 1, 78);
        assert!(
            on.trim_end()
                .ends_with(&format!("{SKILLS_ON_MARK} enabled")),
            "{on:?}"
        );
        assert!(
            off.trim_end()
                .ends_with(&format!("{SKILLS_OFF_MARK} disabled")),
            "{off:?}"
        );
        assert_eq!(
            colour_of(&buf, SKILL_ROW, 78, SKILLS_ON_MARK),
            model_active_color()
        );
        assert_eq!(
            colour_of(&buf, SKILL_ROW + 1, 78, SKILLS_OFF_MARK),
            model_meta_color()
        );
        assert_eq!(
            column_of(&buf, SKILL_ROW, 78, SKILLS_ON_MARK),
            column_of(&buf, SKILL_ROW + 1, 78, SKILLS_OFF_MARK),
            "the marks line up down the list"
        );
    }

    #[test]
    fn the_selected_row_lights_up_like_every_sibling_picker() {
        let buf = paint_menu(&two_skill_app(), 78);
        assert_eq!(colour_of(&buf, SKILL_ROW, 78, "→"), model_selected_color());
    }

    #[test]
    fn a_long_skill_name_marks_its_cut_and_keeps_the_value_seated() {
        // 过宽（用户可控）的名字以前会在缓冲区边缘被画裁，把 enabled/
        // disabled 整个挤出这一行。
        let mut app = App::new();
        app.open_skills_menu(
            vec![skill_meta(
                "an-extremely-long-skill-directory-name-indeed",
                "d",
            )],
            Default::default(),
            true,
            vec![],
        );
        let lines = crate::ui::skills_view::skills_view_lines(&app, 36, TALL);
        let row = lines
            .iter()
            .map(plain)
            .find(|l| l.contains("an-extremely"))
            .expect("the skill row");
        assert!(
            crate::ui::wrap::cols(row.trim_end()) <= 36,
            "the row fits: {row:?}"
        );
        assert!(
            row.contains('…')
                && row
                    .trim_end()
                    .ends_with(&format!("{SKILLS_ON_MARK} enabled")),
            "the name marks its cut and the value keeps its seat: {row:?}"
        );
    }

    #[test]
    fn a_narrow_row_cuts_the_word_but_keeps_the_mark() {
        // `/mcp` 行的规则：值放不下整段时，词用 `…` 截断、字形留下——标记
        // 就是状态，词只是复述。
        let lines = crate::ui::skills_view::skills_view_lines(&two_skill_app(), 12, TALL);
        let row = lines
            .iter()
            .map(plain)
            .find(|l| l.trim_start().starts_with('→'))
            .expect("the selected row");
        assert!(
            crate::ui::wrap::cols(row.trim_end()) <= 12,
            "the row fits: {row:?}"
        );
        assert!(
            row.contains(SKILLS_ON_MARK) && row.trim_end().ends_with('…'),
            "the mark survives and the word marks its cut: {row:?}"
        );
    }
}

mod placeholders {
    use super::*;

    #[test]
    fn a_search_matching_nothing_shows_its_placeholder() {
        let mut app = two_skill_app();
        for c in "zzzz".chars() {
            app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        let buf = paint_menu(&app, 78);
        let text = frame_text(&buf, 78);
        assert!(text.contains(SKILLS_NO_MATCH), "{text}");
    }

    #[test]
    fn an_empty_list_names_where_a_skill_would_go() {
        // “我的技能为什么不在这儿？”是空列表唯一的问题，占位语直接回答它，
        // 而不是只说“没有”。
        let mut app = App::new();
        app.open_skills_menu(
            Vec::new(),
            Default::default(),
            true,
            vec!["~/.zeroth/skills".to_string()],
        );
        let buf = paint_menu(&app, 78);
        let text = frame_text(&buf, 78);
        assert!(text.contains(SKILLS_NONE_FOUND), "{text}");
        assert!(
            text.contains("~/.zeroth/skills/<name>/SKILL.md"),
            "the root is spelled out: {text}"
        );
    }

    #[test]
    fn the_session_off_note_shows_only_when_it_applies() {
        // 开启：没有提示——也不占一行预留它。
        let on = paint_menu(&two_skill_app(), 78);
        let on_text = frame_text(&on, 78);
        assert!(!on_text.contains(SKILLS_SESSION_OFF), "{on_text}");

        // 同一组技能、关闭会话：提示出现，且恰好多占它自己那一行（以前会
        // 预留成空行，在间隔上叠一条空白）。
        let mut app = two_skill_app();
        app.menus
            .skills_menu
            .as_mut()
            .expect("open")
            .session_enabled = false;
        let off = paint_menu(&app, 78);
        let off_text = frame_text(&off, 78);
        assert!(off_text.contains(SKILLS_SESSION_OFF), "{off_text}");
        assert_eq!(
            off.area.height,
            on.area.height + 1,
            "the note costs exactly one row, and only when shown"
        );
    }

    #[test]
    fn an_unmatched_search_collapses_to_placeholder_and_hint() {
        // 没有技能匹配：没有计数、没有说明——一个空行把占位语送到提示处
        // （`/model` 选择器的占位规则）。页头留下：它描述目录，搜索不改
        // 目录。
        let mut app = two_skill_app();
        app.menus.skills_menu.as_mut().expect("open").query = "zzz".to_string();
        let texts = page_rows(&app, 78);
        assert_eq!(texts.len(), 10, "the collapsed page is 10 rows: {texts:?}");
        assert!(rule_row(&texts[0]), "{texts:?}");
        assert_eq!(texts[1], format!("  {SKILLS_TITLE}"), "{texts:?}");
        assert_eq!(texts[2], "  2 skills · 1 enabled", "{texts:?}");
        assert_eq!(texts[3], "", "{texts:?}");
        assert!(texts[4].contains('❯'), "{texts:?}");
        assert_eq!(texts[5], "", "{texts:?}");
        assert!(texts[6].contains(SKILLS_NO_MATCH), "{texts:?}");
        assert_eq!(texts[7], "", "one gap under the placeholder: {texts:?}");
        assert!(texts[8].contains("Type to search"), "{texts:?}");
        assert!(rule_row(&texts[9]), "{texts:?}");
    }

    #[test]
    fn the_session_off_note_joins_the_header_only_when_it_applies() {
        // 开启：计数行、一个间隔、搜索行——没有行花在提示上。
        let on = two_skill_app();
        let texts = page_rows(&on, 78);
        assert_eq!(texts[2], "  2 skills · 1 enabled", "{texts:?}");
        assert_eq!(texts[3], "", "one gap under the header: {texts:?}");
        assert!(texts[4].contains('❯'), "{texts:?}");

        // 关闭时提示紧贴计数——它说的是整个目录的状态，属于页头，不该夹在
        // 搜索行与被它过滤的行之间。
        let mut off = App::new();
        off.open_skills_menu(
            vec![skill_meta(
                "commit-helper",
                "Write a commit message in house style",
            )],
            Default::default(),
            false,
            vec!["~/.zeroth/skills".to_string()],
        );
        let texts = page_rows(&off, 78);
        assert_eq!(texts[2], "  1 skill · 1 enabled", "{texts:?}");
        assert!(texts[3].contains(SKILLS_SESSION_OFF), "{texts:?}");
        assert_eq!(texts[4], "", "{texts:?}");
        assert!(texts[5].contains('❯'), "{texts:?}");
    }

    #[test]
    fn an_empty_catalog_shows_no_session_off_note() {
        // 什么都没装时 `/settings` 的 Skills 行不可用，会话读作关闭——但提示
        // 的存在是为了解释**已列出**的行为什么不生效，而“去 /settings 打开”
        // 正是那一行拒绝给的建。空列表的唯一问题交给占位语。
        let mut app = App::new();
        app.open_skills_menu(
            Vec::new(),
            Default::default(),
            false,
            vec!["~/.zeroth/skills".to_string()],
        );
        let texts = page_rows(&app, 78);
        assert!(
            !texts.iter().any(|t| t.contains(SKILLS_SESSION_OFF)),
            "{texts:?}"
        );
        assert!(
            texts.iter().any(|t| t.contains(SKILLS_NONE_FOUND)),
            "{texts:?}"
        );
    }
}

mod frame {
    use super::*;

    #[test]
    fn every_page_hugs_its_frame() {
        // 标题紧贴顶边，按键提示紧贴底边——会话开或关、搜索显示什么、空
        // 目录的“放哪儿”答案，都是如此。
        let mut app = two_skill_app();
        for session_enabled in [true, false] {
            app.menus
                .skills_menu
                .as_mut()
                .expect("open")
                .session_enabled = session_enabled;
            for query in ["", "commit", "zzz"] {
                app.menus.skills_menu.as_mut().expect("open").query = query.to_string();
                assert_frame_hugs_content(
                    &format!("the menu (session {session_enabled}) searching {query:?}"),
                    &crate::ui::skills_view::skills_view_lines(&app, 78, 200),
                );
            }
        }
        let mut empty = App::new();
        empty.open_skills_menu(
            Vec::new(),
            Default::default(),
            true,
            vec!["~/.zeroth/skills".to_string()],
        );
        assert_frame_hugs_content(
            "an empty catalog",
            &crate::ui::skills_view::skills_view_lines(&empty, 78, 200),
        );
    }

    #[test]
    fn no_page_ever_stacks_two_blank_rows() {
        let mut app = two_skill_app();
        for session_enabled in [true, false] {
            app.menus
                .skills_menu
                .as_mut()
                .expect("open")
                .session_enabled = session_enabled;
            for query in ["", "commit", "zzz"] {
                app.menus.skills_menu.as_mut().expect("open").query = query.to_string();
                let texts = page_rows(&app, 78);
                for pair in texts.windows(2) {
                    assert!(
                        !(pair[0].is_empty() && pair[1].is_empty()),
                        "query {query:?} stacked two blank rows: {texts:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_long_description_wraps_instead_of_clipping() {
        // 选择器兼作浏览器，回答“这个技能是干什么的”——SKILL.md 的说明经常
        // 超过 100 列，所以它在计数器下整段折行，而不是在宽度处无声结束。
        let mut app = App::new();
        app.open_skills_menu(
            vec![skill_meta(
                "dataviz",
                "Generate or edit charts, graphs and dashboards for websites, \
                 games and applications with a validated accessible palette",
            )],
            Default::default(),
            true,
            vec!["~/.zeroth/skills".to_string()],
        );
        let lines = crate::ui::skills_view::skills_view_lines(&app, 40, TALL);
        for line in &lines {
            assert!(
                crate::ui::wrap::cols(plain(line).trim_end()) <= 40,
                "no row leaks past the width: {:?}",
                plain(line)
            );
        }
        let all = lines
            .iter()
            .map(plain)
            .collect::<Vec<_>>()
            .join(" ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            all.contains("validated accessible palette"),
            "the description's tail survives: {all:?}"
        );
    }

    #[test]
    fn the_empty_state_paths_wrap_instead_of_clipping() {
        // `{root}/<name>/SKILL.md` 这一行**就是**指引——长根目录不能吃掉
        // `/SKILL.md` 尾巴。
        let mut app = App::new();
        app.open_skills_menu(
            vec![],
            Default::default(),
            true,
            vec!["~/.config/some/deeply/nested/zeroth/project/skills".to_string()],
        );
        let lines = crate::ui::skills_view::skills_view_lines(&app, 40, TALL);
        let all = lines
            .iter()
            .map(plain)
            .collect::<Vec<_>>()
            .join("")
            .replace(' ', "");
        assert!(
            all.contains("SKILL.md"),
            "the path's tail survives: {lines:#?}"
        );
    }

    #[test]
    fn the_session_off_note_wraps_instead_of_clipping() {
        // 提示解释每个开关为什么不生效；可操作的尾巴（`/settings`）在窄终端
        // 下必须存活。
        let mut app = App::new();
        app.open_skills_menu(
            vec![skill_meta("s", "d")],
            Default::default(),
            false,
            vec![],
        );
        let lines = crate::ui::skills_view::skills_view_lines(&app, 40, TALL);
        let all = lines
            .iter()
            .map(plain)
            .collect::<Vec<_>>()
            .join(" ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(all.contains("/settings"), "the fix survives: {all:?}");
    }
}

mod cursor {
    use super::*;

    #[test]
    fn the_caret_sits_past_the_search_query() {
        let mut app = two_skill_app();
        for c in "data".chars() {
            app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        let height = skills_menu_height(&app, 78, 200).expect("open");
        let area = Rect::new(0, 3, 78, height);
        let (x, y) = cursor_position(area, &app);
        assert_eq!(y, 3 + QUERY_ROW, "on the search row, under the header");
        // 缩进（2）+ `❯ `（2）+ 四个字符的查询。
        assert_eq!(x, 2 + 2 + 4);
    }

    #[test]
    fn the_caret_finds_the_search_line_under_a_wrapped_note() {
        // 提示属于页头、随宽度折行，所以搜索行的行号从绘制出的页面里找，
        // 绝不靠数：40 列下提示占两行，把搜索行推到第 6 行。
        let mut app = two_skill_app();
        app.menus
            .skills_menu
            .as_mut()
            .expect("open")
            .session_enabled = false;
        let width = 40;
        let texts = page_rows(&app, width);
        let search = texts
            .iter()
            .position(|t| t.contains('❯'))
            .expect("the search line");
        assert_eq!(search, 6, "below a two-row note: {texts:?}");
        let height = skills_menu_height(&app, width, 200).expect("open");
        let (_, y) = cursor_position(Rect::new(0, 0, width, height), &app);
        assert_eq!(usize::from(y), search, "the caret sits on the drawn line");
    }
}

mod compact {
    use super::*;

    #[test]
    fn a_short_terminal_keeps_the_choices_on_screen() {
        // 这里整页 17 行。在 15 行上，底部锚定曾把搜索行与高亮行推进回滚
        // 缓冲，只剩说明与选中行以下的内容——屏幕上什么都看不出 Enter 会
        // 切换谁。按 codex 的短面板规则，先让说明让位：搜索行、三行技能与
        // 提示因此仍在屏上。
        let app = eight_skill_app();
        assert_eq!(page_rows_at(&app, 78, TALL).len(), 17, "the whole page");
        let texts = page_rows_at(&app, 78, SHORT);
        assert!(texts.len() <= usize::from(SHORT), "fits: {texts:#?}");
        assert!(
            texts.iter().any(|t| t == "  ❯"),
            "the search line: {texts:#?}"
        );
        assert!(
            texts
                .iter()
                .any(|t| t.starts_with("  → commit-message-helper")),
            "the highlighted skill: {texts:#?}"
        );
        assert_eq!(count_skill_rows(&texts), 3, "three skill rows: {texts:#?}");
        assert!(
            texts.iter().any(|t| t == "  ↓ 5 more below"),
            "the rest named under them: {texts:#?}"
        );
        assert!(
            texts.iter().any(|t| t.contains(SKILLS_HINT)),
            "the hint: {texts:#?}"
        );
        assert!(
            !texts
                .iter()
                .any(|t| t.contains("What commit-message-helper does")),
            "no description: {texts:#?}"
        );
        assert!(
            !texts.iter().any(|t| t.contains("(1/8)")),
            "no counter — the overflow slots say what is hidden: {texts:#?}"
        );
    }

    #[test]
    fn the_compact_page_keeps_the_header_while_it_fits() {
        // codex 在放得下时保留选择器页头：横线、标题盖着计数、间隔、搜索行
        // 与其正下方的 `↑` 槽、三行、紧贴提示上方的 `↓` 槽、横线——两条横线
        // 旁都没有空行。两个槽始终在（那侧没藏东西时为空），页面因此在每个
        // 选中上都同高，而空槽正是页面本该留的间隔。
        let texts = page_rows_at(&eight_skill_app(), 78, SHORT);
        assert_eq!(texts.len(), 12, "{texts:#?}");
        assert!(rule_row(&texts[0]), "{texts:#?}");
        assert_eq!(texts[1], format!("  {SKILLS_TITLE}"), "{texts:#?}");
        assert_eq!(texts[2], "  8 skills · 7 enabled", "{texts:#?}");
        assert_eq!(texts[3], "", "{texts:#?}");
        assert_eq!(texts[4], "  ❯", "the search line: {texts:#?}");
        assert_eq!(texts[5], "", "nothing above the first row: {texts:#?}");
        assert!(
            texts[6].starts_with("  → commit-message-helper"),
            "{texts:#?}"
        );
        assert!(texts[7].starts_with("    dataviz"), "{texts:#?}");
        assert!(texts[8].starts_with("    haiku-writer"), "{texts:#?}");
        assert_eq!(texts[9], "  ↓ 5 more below", "{texts:#?}");
        assert_eq!(texts[10], format!("  {SKILLS_HINT}"), "{texts:#?}");
        assert!(rule_row(&texts[11]), "{texts:#?}");
    }

    #[test]
    fn a_terminal_too_short_for_the_header_drops_it_too() {
        // 页头在说明之后让位：横线、搜索行、三行两侧的槽、提示、横线——
        // 正是 /theme 选择器的紧凑页，一行不差。
        let texts = page_rows_at(&eight_skill_app(), 78, 11);
        assert_eq!(texts.len(), 9, "{texts:#?}");
        assert!(rule_row(&texts[0]), "{texts:#?}");
        assert_eq!(texts[1], "  ❯", "the search line: {texts:#?}");
        assert_eq!(texts[2], "", "{texts:#?}");
        assert!(
            texts[3].starts_with("  → commit-message-helper"),
            "{texts:#?}"
        );
        assert!(texts[4].starts_with("    dataviz"), "{texts:#?}");
        assert!(texts[5].starts_with("    haiku-writer"), "{texts:#?}");
        assert_eq!(texts[6], "  ↓ 5 more below", "{texts:#?}");
        assert_eq!(texts[7], format!("  {SKILLS_HINT}"), "{texts:#?}");
        assert!(rule_row(&texts[8]), "{texts:#?}");
        assert!(
            !texts.iter().any(|t| t.contains(SKILLS_TITLE)),
            "no header: {texts:#?}"
        );
    }

    #[test]
    fn the_compact_window_keeps_the_selection_in_its_middle() {
        let mut app = eight_skill_app();
        highlight(&mut app, 3); // linting：两侧各一行，其余点名
        let middle = page_rows_at(&app, 78, SHORT);
        assert_eq!(middle[5], "  ↑ 2 more above", "{middle:#?}");
        assert!(middle[6].starts_with("    haiku-writer"), "{middle:#?}");
        assert!(middle[7].starts_with("  → linting"), "{middle:#?}");
        assert!(middle[8].starts_with("    pdf"), "{middle:#?}");
        assert_eq!(middle[9], "  ↓ 3 more below", "{middle:#?}");
        highlight(&mut app, 7); // linter：窗口钉在末尾
        let end = page_rows_at(&app, 78, SHORT);
        assert_eq!(end[5], "  ↑ 5 more above", "{end:#?}");
        assert!(end[6].starts_with("    changelog"), "{end:#?}");
        assert!(end[7].starts_with("    docs"), "{end:#?}");
        assert!(end[8].starts_with("  → linter"), "{end:#?}");
        assert_eq!(end[9], "", "nothing below the last row: {end:#?}");
    }

    #[test]
    fn the_compact_page_holds_still_across_selections() {
        // ↑/↓ 走过窗口时框架与值列都不移动：每个选中上页面同高，值列按所有
        // 列出的行定宽，而不是视口里的三行。
        for height in [SHORT, 11] {
            let mut app = eight_skill_app();
            let h0 = page_rows_at(&app, 78, height).len();
            let col0 = page_rows_at(&app, 78, height)
                .iter()
                .find_map(|t| value_mark_column(t))
                .expect("a skill row");
            for i in 0..8 {
                highlight(&mut app, i);
                let texts = page_rows_at(&app, 78, height);
                assert_eq!(
                    texts.len(),
                    h0,
                    "selection {i} moved the frame at height {height}"
                );
                for text in texts.iter().filter(|t| value_mark_column(t).is_some()) {
                    assert_eq!(
                        value_mark_column(text),
                        Some(col0),
                        "selection {i} moved the value column: {texts:#?}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_whole_page_returns_once_it_fits() {
        // 紧凑页只给放不下整页的终端：整页自己的高度上它就是整页，矮一行
        // 就是紧凑页。
        let app = eight_skill_app();
        let has_description = |texts: &[String]| {
            texts
                .iter()
                .any(|t| t.contains("What commit-message-helper does"))
        };
        let whole = u16::try_from(page_rows_at(&app, 78, TALL).len()).expect("rows");
        assert!(
            has_description(&page_rows_at(&app, 78, whole)),
            "at its own height"
        );
        assert!(
            !has_description(&page_rows_at(&app, 78, whole - 1)),
            "compact one row short of it"
        );
    }

    #[test]
    fn the_session_off_note_yields_with_the_header() {
        // 提示属于页头——它说的是整个目录的状态——所以紧凑页在页头放得下时
        // 保留它，页头让位时一起让位。
        let mut app = eight_skill_app();
        app.menus
            .skills_menu
            .as_mut()
            .expect("open")
            .session_enabled = false;
        let kept = page_rows_at(&app, 78, SHORT);
        assert_eq!(kept.len(), 13, "the note costs its row: {kept:#?}");
        assert!(kept[3].contains(SKILLS_SESSION_OFF), "{kept:#?}");
        let dropped = page_rows_at(&app, 78, 12);
        assert_eq!(dropped.len(), 9, "{dropped:#?}");
        assert!(
            !dropped.iter().any(|t| t.contains(SKILLS_SESSION_OFF)),
            "{dropped:#?}"
        );
    }

    #[test]
    fn a_page_with_nothing_to_choose_drops_only_its_header() {
        // 无匹配的搜索与空目录都不列任何东西，没有窗口可压缩；矮到放不下
        // 整页时仍会丢页头，把搜索行与占位语留在屏上。
        let mut app = eight_skill_app();
        app.menus.skills_menu.as_mut().expect("open").query = "zzz".to_string();
        assert_eq!(
            page_rows_at(&app, 78, TALL).len(),
            10,
            "the whole no-match page"
        );
        let texts = page_rows_at(&app, 78, 9);
        assert_eq!(texts.len(), 7, "{texts:#?}");
        assert_eq!(texts[1], "  ❯ zzz", "{texts:#?}");
        assert_eq!(texts[2], "", "{texts:#?}");
        assert!(texts[3].contains(SKILLS_NO_MATCH), "{texts:#?}");
        assert_eq!(texts[4], "", "{texts:#?}");
        assert!(texts[5].contains(SKILLS_HINT), "{texts:#?}");
    }

    #[test]
    fn a_compact_page_fits_and_never_overflows_a_row_or_stacks_blanks() {
        let mut app = eight_skill_app();
        for session_enabled in [true, false] {
            app.menus
                .skills_menu
                .as_mut()
                .expect("open")
                .session_enabled = session_enabled;
            for width in [24u16, 40, 78] {
                for query in ["", "er", "pdf", "zzz"] {
                    app.menus.skills_menu.as_mut().expect("open").query = query.to_string();
                    let len = app.skill_menu_rows().len().max(1);
                    for i in 0..len {
                        highlight(&mut app, i);
                        for height in [11u16, 13, SHORT] {
                            let texts = page_rows_at(&app, width, height);
                            let context = format!(
                                "width {width} height {height} query {query:?} selection {i} \
                                 session {session_enabled}"
                            );
                            assert!(
                                texts.len() <= usize::from(height),
                                "{context} overflows the height: {texts:#?}"
                            );
                            for text in &texts {
                                assert!(
                                    crate::ui::wrap::cols(text) <= usize::from(width),
                                    "{context}: {text:?} overflows"
                                );
                            }
                            for pair in texts.windows(2) {
                                assert!(
                                    !(pair[0].is_empty() && pair[1].is_empty()),
                                    "{context} stacked two blank rows: {texts:#?}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_caret_sits_on_the_compact_pages_search_line() {
        let mut app = eight_skill_app();
        for c in "er".chars() {
            app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        // 三条技能匹配 `er`：13 行上放不下整页，保留紧凑页头；11 行丢掉它。
        for (term, search_row) in [(13, 4u16), (11, 1)] {
            let height = skills_menu_height(&app, 78, term).expect("open");
            assert!(height <= term, "the compact page fits the terminal");
            let area = Rect::new(0, term - height, 78, height);
            let (x, y) = cursor_position(area, &app);
            assert_eq!(y, area.y + search_row, "on the search line at {term} rows");
            // 缩进（2）+ `❯ `（2）+ 两个字符的查询。
            assert_eq!(x, 2 + 2 + 2);
        }
    }

    #[test]
    fn a_long_description_is_cut_to_one_row_before_the_list_shrinks() {
        // 说明折成不同高度，整页高度因此随选中移动；只看它决定整页/紧凑页
        // 会让页面在 ↑/↓ 穿过长说明时来回跳。矮一行时改为整份列表 + 说明截
        // 到一行，每个选中上都同高。
        let mut app = eight_skill_app();
        let long = "Write a commit message in the house style, with a short subject and a body \
                    that explains what changed and why";
        app.menus.skills_menu.as_mut().expect("open").skills[0].description = long.to_string();
        let wrapped = page_rows_at(&app, 78, TALL);
        assert_eq!(
            wrapped.len(),
            18,
            "the description wraps to two rows: {wrapped:#?}"
        );
        let texts = page_rows_at(&app, 78, 17);
        assert_eq!(texts.len(), 17, "{texts:#?}");
        assert_eq!(
            count_skill_rows(&texts),
            5,
            "the whole window stays: {texts:#?}"
        );
        assert!(texts.iter().any(|t| t.contains("(1/8)")), "{texts:#?}");
        let description = texts
            .iter()
            .find(|t| t.contains("Write a commit message"))
            .expect("the description");
        assert!(
            description.ends_with('…'),
            "cut to one row: {description:?}"
        );
        // 说明本就放得下一行的技能，两种页面上看起来一样。
        highlight(&mut app, 1);
        assert_eq!(page_rows_at(&app, 78, 17), page_rows_at(&app, 78, TALL));
    }
}

mod shedding {
    use super::*;

    /// 按自然高度画的页面——从矮往高长时用于“只剩搜索行”的阶梯检查。
    fn skills_page_at(app: &App, width: u16, height: u16) -> Vec<String> {
        crate::ui::skills_view::skills_view_lines(app, width, height)
            .iter()
            .map(|l| plain(l).trim_end().to_string())
            .collect()
    }

    #[test]
    fn the_menu_never_flows() {
        // 紧凑页的存在就是为了让矮终端把页面留在屏上，底下的阶梯一路减到
        // 只剩搜索行：无论高度多少，上面的内容都不流进回滚缓冲。
        let app = eight_skill_app();
        for term in (1..=12).chain([SHORT, TALL]) {
            assert!(
                crate::ui::view_flow(&app, 78, term, 1000).is_none(),
                "a page fits {term} rows"
            );
        }
    }

    #[test]
    fn the_menu_renders_the_page_its_height_reserves() {
        // 12 行终端上菜单预留紧凑页的行，绘制恰好填满：搜索行、高亮技能、
        // 提示与底边都在屏上。
        let app = eight_skill_app();
        let height = skills_menu_height(&app, 78, 12).expect("open");
        assert_eq!(height, 12, "the compact page, its header kept");
        let mut buf = buffer(78, height);
        render_skills_menu(buf.area, &mut buf, &app);
        let rows: Vec<String> = (0..height).map(|y| row(&buf, y, 78)).collect();
        assert!(
            rule_row(rows.last().expect("rows").trim()),
            "the closing rule on the last row: {rows:#?}"
        );
        assert!(
            rows.iter().any(|r| r.trim() == "❯"),
            "the search line: {rows:#?}"
        );
        assert!(
            rows.iter()
                .any(|r| r.starts_with("  → commit-message-helper")),
            "the highlighted skill: {rows:#?}"
        );
        assert!(
            rows.iter().any(|r| r.contains(SKILLS_HINT)),
            "the hint: {rows:#?}"
        );
    }

    #[test]
    fn a_tiny_terminal_keeps_the_search_line() {
        let app = two_skill_app();
        assert_sheds_to_its_search_line(
            |height| skills_page_at(&app, 78, height),
            "",
            "→ commit-helper",
            "Space to toggle",
        );
        for height in 1..=10 {
            assert_caret_on_search_line(&app, &skills_page_at(&app, 78, height), 78, "");
        }
        let mut app = two_skill_app();
        app.menus.skills_menu.as_mut().expect("open").query = "zzz".to_string();
        assert_sheds_to_its_search_line(
            |height| skills_page_at(&app, 78, height),
            "zzz",
            "No matching skills",
            "Space to toggle",
        );
    }
}
