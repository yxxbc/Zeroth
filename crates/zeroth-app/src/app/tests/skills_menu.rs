//! 行内 `/skills` 菜单的状态与按键表（`docs/tools/skills.md`）。

use super::*;

use std::collections::BTreeSet;
use std::path::PathBuf;
use zeroth_kernel::skills::SkillMetadata;

fn meta(name: &str, description: &str) -> SkillMetadata {
    SkillMetadata {
        name: name.to_string(),
        description: description.to_string(),
        dir: PathBuf::from("/skills").join(name),
        path: PathBuf::from("/skills").join(name).join("SKILL.md"),
    }
}

/// 菜单打开、列着三项技能、且没有任何一项被关掉的应用。
fn app_with_skills_menu() -> App {
    let mut app = App::new();
    app.open_skills_menu(
        vec![
            meta("commit", "Write a commit message"),
            meta("dataviz", "Charts and dashboards"),
            meta("pdf", "Extract text from PDFs"),
        ],
        BTreeSet::new(),
        true,
        vec!["~/.zeroth/skills".to_string()],
    );
    app
}

fn space() -> KeyEvent {
    key(KeyCode::Char(' '))
}

#[test]
fn the_menu_lists_every_skill_with_its_state() {
    // 菜单列出全部技能，默认全部启用。
    let app = app_with_skills_menu();
    let rows = app.skill_menu_rows();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].name, "commit");
    assert_eq!(rows[0].description, "Write a commit message");
    assert!(rows.iter().all(|row| row.enabled), "all on by default");
}

#[test]
fn a_disabled_skill_still_lists_showing_its_state() {
    // 菜单的意义所在：被关掉的技能恰恰需要能看见，才谈得上重新打开。
    let mut app = App::new();
    app.open_skills_menu(
        vec![meta("commit", "d"), meta("pdf", "d")],
        ["pdf".to_string()].into_iter().collect(),
        true,
        Vec::new(),
    );
    let rows = app.skill_menu_rows();
    assert_eq!(rows.len(), 2, "both listed");
    assert!(rows[0].enabled);
    assert!(!rows[1].enabled, "pdf reads as off");
}

#[test]
fn enter_toggles_the_highlighted_skill_and_reports_it() {
    // 回车切换高亮技能并上报；菜单自己的副本同步更新，同一帧行就变，不必等
    // 循环回传状态；再按一次切回来。
    let mut app = app_with_skills_menu();
    let action = app.on_key(key(KeyCode::Enter));
    assert_eq!(
        action,
        Action::SkillToggled {
            name: "commit".to_string(),
            enabled: false,
        }
    );
    assert!(!app.skill_menu_rows()[0].enabled);
    let action = app.on_key(key(KeyCode::Enter));
    assert_eq!(
        action,
        Action::SkillToggled {
            name: "commit".to_string(),
            enabled: true,
        }
    );
    assert!(app.skill_menu_rows()[0].enabled);
}

#[test]
fn space_toggles_too_and_never_reaches_the_search() {
    // 沿用 `/settings` 的规矩：空格是第二个切换键，所以普通空格不会变成搜索
    // 词的一部分。
    let mut app = app_with_skills_menu();
    assert!(matches!(app.on_key(space()), Action::SkillToggled { .. }));
    assert!(
        app.menus
            .skills_menu
            .as_ref()
            .expect("open")
            .query
            .is_empty(),
        "the space never landed in the query"
    );
}

#[test]
fn the_menu_stays_open_across_toggles() {
    // 一次访问可以调好几项——菜单不是一次性的。
    let mut app = app_with_skills_menu();
    app.on_key(key(KeyCode::Enter));
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Enter));
    assert!(app.menus.skills_menu.is_some(), "still open");
    let rows = app.skill_menu_rows();
    assert!(!rows[0].enabled && !rows[1].enabled && rows[2].enabled);
}

#[test]
fn typing_narrows_the_list_by_name_or_description() {
    // 输入按名称或描述收窄列表。
    let mut app = app_with_skills_menu();
    for c in "chart".chars() {
        app.on_key(key(KeyCode::Char(c)));
    }
    let rows = app.skill_menu_rows();
    assert_eq!(rows.len(), 1, "matched on the description: {rows:?}");
    assert_eq!(rows[0].name, "dataviz");
}

#[test]
fn a_toggle_under_a_search_names_the_row_it_shows() {
    // 动作必须点名*过滤后*的那一行，而不是同一下标在未过滤列表里的项——
    // 经典的“差一个过滤”错误。
    let mut app = app_with_skills_menu();
    for c in "pdf".chars() {
        app.on_key(key(KeyCode::Char(c)));
    }
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::SkillToggled {
            name: "pdf".to_string(),
            enabled: false,
        }
    );
}

#[test]
fn esc_clears_the_query_first_then_closes() {
    // Esc 先清查询，再关菜单。
    let mut app = app_with_skills_menu();
    app.on_key(key(KeyCode::Char('p')));
    assert_eq!(app.on_key(key(KeyCode::Esc)), Action::None);
    assert!(
        app.menus
            .skills_menu
            .as_ref()
            .expect("still open")
            .query
            .is_empty(),
        "the first Esc only cleared the query"
    );
    assert_eq!(app.on_key(key(KeyCode::Esc)), Action::CloseSkillsMenu);
    assert!(app.menus.skills_menu.is_none());
}

#[test]
fn ctrl_c_closes_the_menu_rather_than_quitting() {
    // Ctrl+C 关菜单，不退出。
    let mut app = app_with_skills_menu();
    assert_eq!(
        app.on_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
        Action::CloseSkillsMenu
    );
    assert!(app.menus.skills_menu.is_none());
}

#[test]
fn the_selection_clamps_to_the_filtered_rows() {
    // 选中项随过滤后的行数夹紧，高亮不会停在列表末尾之外。
    let mut app = app_with_skills_menu();
    app.on_key(key(KeyCode::End));
    assert_eq!(app.menus.skills_menu.as_ref().expect("open").selected, 2);
    for c in "commit".chars() {
        app.on_key(key(KeyCode::Char(c)));
    }
    assert_eq!(app.menus.skills_menu.as_ref().expect("open").selected, 0);
    assert_eq!(app.highlighted_skill().expect("a row").name, "commit");
}

#[test]
fn an_empty_menu_toggles_nothing() {
    // 一个技能都没发现时菜单照开（它会说明该把技能放到哪里），但回车没有
    // 可翻转的行，也不能 panic。
    let mut app = App::new();
    app.open_skills_menu(Vec::new(), BTreeSet::new(), true, vec!["~/x".to_string()]);
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::None);
    assert!(app.skill_menu_rows().is_empty());
    assert!(app.menus.skills_menu.is_some(), "still open");
}

#[test]
fn opening_the_menu_abandons_the_bands_it_replaces() {
    // 它接管输入区，原先借用输入区的命令面板、`?` 快捷键条、文件选择器
    // 都必须收起——`/settings` 菜单的规矩。
    let mut app = App::new();
    app.on_key(key(KeyCode::Char('?')));
    assert!(app.shortcuts_open);
    app.open_skills_menu(vec![meta("commit", "d")], BTreeSet::new(), true, Vec::new());
    assert!(!app.shortcuts_open);
    assert!(app.command_menu.is_none() && app.overlays.file_search.is_none());
}

#[test]
fn the_session_off_note_rides_the_menu() {
    // `/settings` 的技能总开关关着时，行仍可浏览、切换；那条说明正是为了
    // 避免用户误以为“我的切换毫无效果”。
    let mut app = App::new();
    app.open_skills_menu(
        vec![meta("commit", "d")],
        BTreeSet::new(),
        false,
        Vec::new(),
    );
    assert!(
        !app.menus
            .skills_menu
            .as_ref()
            .expect("open")
            .session_enabled
    );
}

#[test]
fn the_enabled_count_counts_the_skills_that_are_on() {
    // 标题里的 `{n} skills · {k} enabled`：每项初始为开，切换后计数与行在
    // 同一帧更新。
    let mut app = app_with_skills_menu();
    let menu = app.menus.skills_menu.as_ref().expect("open");
    assert_eq!((menu.skills.len(), menu.enabled_count()), (3, 3));
    app.on_key(key(KeyCode::Enter));
    let menu = app.menus.skills_menu.as_ref().expect("still open");
    assert_eq!(menu.enabled_count(), 2, "commit went off");
}

#[test]
fn the_enabled_count_ignores_a_disabled_name_not_installed_here() {
    // `skills.json` 里保留着当前检出目录没有的禁用名（同一份文件也服务另一台
    // 真有它的机器），所以用 `skills - disabled` 计数会把在开的技能少数一个。
    let mut app = App::new();
    app.open_skills_menu(
        vec![meta("commit", "d"), meta("pdf", "d")],
        ["pdf".to_string(), "elsewhere-only".to_string()]
            .into_iter()
            .collect(),
        true,
        Vec::new(),
    );
    assert_eq!(
        app.menus
            .skills_menu
            .as_ref()
            .expect("open")
            .enabled_count(),
        1,
        "only pdf is off here"
    );
}

#[test]
fn arrows_wrap_the_selection_at_both_ends() {
    // 上下箭头在两端回绕。
    let mut app = app_with_skills_menu();
    app.on_key(key(KeyCode::Up));
    assert_eq!(
        app.menus.skills_menu.as_ref().unwrap().selected,
        2,
        "Up from the first row wraps to the last"
    );
    app.on_key(key(KeyCode::Down));
    assert_eq!(
        app.menus.skills_menu.as_ref().unwrap().selected,
        0,
        "Down from the last row wraps back to the first"
    );
}
