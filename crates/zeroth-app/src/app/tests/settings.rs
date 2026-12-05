//! 行内 `/settings` 菜单的状态与按键表（`docs/state/settings.md`）。

use super::*;

use crate::settings::{SettingAvailability, SettingKey};
use zeroth_kernel::permission::PermissionMode;

/// 打开设置菜单、且装着权限闸门的应用——普通会话的模样。
fn app_with_settings_open() -> App {
    let mut app = App::new();
    app.set_permission_mode(Some(PermissionMode::Manual));
    app.open_settings();
    app
}

fn space() -> KeyEvent {
    key(KeyCode::Char(' '))
}

/// 逐字符输入搜索词，模拟真实按键流而不是直接改字段。
fn type_search(app: &mut App, text: &str) {
    for c in text.chars() {
        app.on_key(key(KeyCode::Char(c)));
    }
}

/// 菜单当前列出的行标题。
fn row_labels(app: &App) -> Vec<&'static str> {
    app.setting_rows().iter().map(|r| r.label).collect()
}

#[test]
fn the_menu_opens_listing_every_setting_from_the_top() {
    // 打开即列出全部设置，高亮落在第一行。
    let app = app_with_settings_open();
    assert!(app.menus.settings_picker.is_some());
    assert_eq!(app.setting_rows().len(), SettingKey::ALL.len());
    assert_eq!(
        app.highlighted_setting().map(|r| r.key),
        Some(SettingKey::HideThinking),
        "opens on the first row"
    );
}

#[test]
fn opening_abandons_the_bands_that_share_the_composer() {
    // 菜单取代输入区，挂在输入区上的命令面板、`?` 快捷键条、`@` 选择器
    // 都随之收起——与 `/model` 选择器同一条规则。
    let mut app = App::new();
    app.shortcuts_open = true;
    type_chars(&mut app, "/set");
    assert!(app.command_menu.is_some());
    app.open_settings();
    assert!(app.command_menu.is_none());
    assert!(!app.shortcuts_open);
    assert!(app.overlays.file_search.is_none());
}

#[test]
fn the_rows_show_the_live_values() {
    // 行上显示的是会话当下真实的值，菜单自己不做缓存。
    let mut app = app_with_settings_open();
    let rows = app.setting_rows();
    let value = |key: SettingKey| {
        rows.iter()
            .find(|r| r.key == key)
            .map(|r| r.value.clone())
            .unwrap()
    };
    assert_eq!(value(SettingKey::HideThinking), "false");
    assert_eq!(value(SettingKey::ErrorRetry), "3");
    assert_eq!(value(SettingKey::PermissionMode), "manual");

    // 会话中途的任何改动都不需要重新开菜单即可反映。
    app.set_permission_mode(Some(PermissionMode::Master));
    assert_eq!(
        app.setting_rows()
            .iter()
            .find(|r| r.key == SettingKey::PermissionMode)
            .unwrap()
            .value,
        "master"
    );
}

#[test]
fn up_and_down_move_the_selection_wrapping_at_the_ends() {
    // ↑/↓ 移动高亮并在两端回绕；Home/End 直接跳到首尾。
    let mut app = app_with_settings_open();
    assert_eq!(app.on_key(key(KeyCode::Up)), Action::None);
    assert_eq!(
        app.highlighted_setting().map(|r| r.key),
        SettingKey::ALL.last().copied(),
        "Up from the first row wraps to the last"
    );
    app.on_key(key(KeyCode::Down));
    assert_eq!(
        app.highlighted_setting().map(|r| r.key),
        Some(SettingKey::HideThinking),
        "Down from the last row wraps back to the first"
    );
    app.on_key(key(KeyCode::Down));
    assert_eq!(
        app.highlighted_setting().map(|r| r.key),
        Some(SettingKey::Verbose)
    );
    app.on_key(key(KeyCode::End));
    assert_eq!(
        app.highlighted_setting().map(|r| r.key),
        SettingKey::ALL.last().copied()
    );
    app.on_key(key(KeyCode::Home));
    assert_eq!(
        app.highlighted_setting().map(|r| r.key),
        Some(SettingKey::HideThinking)
    );
}

#[test]
fn arrows_on_an_empty_filtered_list_do_nothing() {
    // 搜索词匹配不到任何行时，方向键无处可去，高亮保持空缺。
    let mut app = app_with_settings_open();
    for c in "zzzz".chars() {
        app.on_key(key(KeyCode::Char(c)));
    }
    assert!(app.setting_rows().is_empty(), "nothing matches zzzz");
    app.on_key(key(KeyCode::Up));
    app.on_key(key(KeyCode::Down));
    assert!(app.highlighted_setting().is_none());
    assert_eq!(app.menus.settings_picker.as_ref().unwrap().selected, 0);
}

#[test]
fn enter_and_space_both_cycle_the_highlighted_setting() {
    // 回车与空格都能切换高亮设置，且切换后菜单仍然开着，方便一次调多项。
    for press in [key(KeyCode::Enter), space()] {
        let mut app = app_with_settings_open();
        assert_eq!(
            app.on_key(press),
            Action::SettingChanged(SettingKey::HideThinking)
        );
        assert!(app.settings().hide_thinking, "the value moved");
        assert!(
            app.menus.settings_picker.is_some(),
            "the menu stays open so several knobs can be set in one visit"
        );
    }
}

#[test]
fn the_permission_row_routes_through_the_shift_tab_path() {
    // 同一个状态、两扇门：这里的循环必须产生与 Shift+Tab 相同的动作，
    // 这样权限闸门、项目级持久化和排队请求的清理才不会漏掉。
    let mut app = app_with_settings_open();
    type_search(&mut app, "permission");
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::SetPermissionMode(PermissionMode::Edit)
    );
    assert_eq!(app.permission_mode(), Some(PermissionMode::Edit));
}

#[test]
fn cycling_an_unavailable_setting_explains_itself_instead() {
    // 宿主跑不了检查点：行上标 `(unavailable)`，按键给出解释性提示，而不是
    // 悄悄什么都不做。
    let mut app = app_with_settings_open();
    // 目录里曾把检查点打开过，但这台宿主提供不了。
    app.settings_mut().checkpoints = true;
    app.set_setting_availability(SettingAvailability {
        checkpoints: false,
        hooks: true,
        skills: true,
        images: true,
        update_check: true,
    });
    type_search(&mut app, "checkpoint");
    let row = app.highlighted_setting().unwrap();
    assert!(!row.available);
    assert!(row.value.contains("unavailable"), "{}", row.value);
    match app.on_key(key(KeyCode::Enter)) {
        Action::Toast(text) => assert!(text.contains("Checkpoints"), "{text}"),
        other => panic!("expected an explanatory toast, got {other:?}"),
    }
    assert!(app.settings().checkpoints, "the preference is untouched");
}

#[test]
fn typing_filters_on_the_label_and_the_description() {
    // 搜索同时匹配标题与描述：知道概念但记不住标题的用户也能找到。
    let mut app = app_with_settings_open();
    type_search(&mut app, "retry");
    assert_eq!(row_labels(&app), vec!["Error retry"]);
    assert_eq!(
        app.highlighted_setting().map(|r| r.key),
        Some(SettingKey::ErrorRetry),
        "the highlight re-seats on the narrowed list"
    );

    app.on_key(key(KeyCode::Esc));
    type_search(&mut app, "agents.md");
    assert_eq!(row_labels(&app), vec!["Project docs"]);

    // 把草稿编辑折叠进概要行的那个开关用“scratchpad”也能搜到
    // （docs/ui/tool-groups.md *Scratchpad edits*）。
    app.on_key(key(KeyCode::Esc));
    type_search(&mut app, "scratchpad");
    assert_eq!(row_labels(&app), vec!["Verbose output"]);
}

#[test]
fn the_search_is_case_insensitive_and_backspace_pops_it() {
    // 搜索不区分大小写；退格逐字弹出查询，弹空后恢复完整列表。
    let mut app = app_with_settings_open();
    type_search(&mut app, "TOOLS");
    let shouted = row_labels(&app);
    assert_eq!(shouted, vec!["Tools"]);
    for _ in 0..5 {
        app.on_key(key(KeyCode::Backspace));
    }
    assert_eq!(
        row_labels(&app).len(),
        SettingKey::ALL.len(),
        "back to everything"
    );
    type_search(&mut app, "tools");
    assert_eq!(row_labels(&app), shouted, "case makes no difference");
}

#[test]
fn space_cycles_rather_than_typing_even_mid_search() {
    // 空格在这个菜单里始终是切换键——正因如此，设置标题里永远不需要空格。
    let mut app = app_with_settings_open();
    type_search(&mut app, "tools");
    assert_eq!(
        app.on_key(space()),
        Action::SettingChanged(SettingKey::Tools)
    );
    assert!(!app.settings().tools);
    assert_eq!(row_labels(&app), vec!["Tools"], "the query survived");
}

#[test]
fn a_query_matching_nothing_lists_nothing_and_enter_is_inert() {
    // 无匹配时不列任何行，回车也不产生动作。
    let mut app = app_with_settings_open();
    type_search(&mut app, "zzz");
    assert!(app.setting_rows().is_empty());
    assert!(app.highlighted_setting().is_none());
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::None);
}

#[test]
fn esc_clears_a_query_first_then_closes() {
    // Esc 分两步：先清查询，再关菜单。
    let mut app = app_with_settings_open();
    type_search(&mut app, "tools");
    assert_eq!(app.on_key(key(KeyCode::Esc)), Action::None);
    assert!(
        app.menus.settings_picker.is_some(),
        "the first Esc cleared the query"
    );
    assert_eq!(row_labels(&app).len(), SettingKey::ALL.len());
    assert_eq!(app.on_key(key(KeyCode::Esc)), Action::CloseSettings);
    assert!(app.menus.settings_picker.is_none());
}

#[test]
fn ctrl_c_closes_the_menu_and_never_quits() {
    // Ctrl+C 只关菜单，绝不退出程序。
    let mut app = app_with_settings_open();
    let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert_eq!(app.on_key(ctrl_c), Action::CloseSettings);
    assert!(app.menus.settings_picker.is_none());
}

#[test]
fn the_menu_owns_every_key_while_open() {
    // Ctrl+O、Ctrl+D、Shift+Tab、Ctrl+T 在输入区都动作不小；菜单打开期间
    // 任何一个都不能泄漏出去（`/model` 的规则）。
    let mut app = app_with_settings_open();
    for k in [
        KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL),
        KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL),
        KeyEvent::new(KeyCode::BackTab, KeyModifiers::NONE),
        KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL),
    ] {
        assert_eq!(app.on_key(k), Action::None, "{k:?} leaked out of the menu");
        assert_eq!(app.nav.view, View::Conversation);
        assert!(app.menus.settings_picker.is_some());
    }
}

#[test]
fn the_slash_command_opens_it() {
    // 输入 `/settings` 回车会打开菜单。
    let mut app = App::new();
    type_chars(&mut app, "/settings");
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::OpenSettings);
}

#[test]
fn the_settings_command_works_mid_turn() {
    // 像 `/model`、`/login` 一样只替换输入区——运行中的回合在自己的线程上
    // 继续流式输出，不受影响。
    let mut app = App::new();
    app.begin_stream();
    type_chars(&mut app, "/settings");
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::OpenSettings);
}

#[test]
fn auto_compaction_obeys_the_setting() {
    // 这个开关的效果是一道纯门：关掉之后，窗口再满，循环的空闲检查也不会
    // 触发压缩。
    let mut app = App::new();
    app.record_user_message("a long-running conversation");
    app.set_context_window(Some(1_000));
    app.begin_stream();
    app.apply_usage(&zeroth_kernel::stream::TokenUsage {
        input: 950,
        ..zeroth_kernel::stream::TokenUsage::default()
    });
    app.finish_stream();
    app.end_turn(1);
    assert!(app.should_auto_compact(), "the gauge is past the threshold");
    app.settings_mut().auto_compact = false;
    assert!(!app.should_auto_compact());
}
