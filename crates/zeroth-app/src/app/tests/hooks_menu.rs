//! 只读 `/hooks` 菜单的状态与按键映射（`docs/tools/hooks-menu.md`）。

use super::*;

use zeroth_model::hooks::{HookEvent, HooksFile, HooksOverview};

/// 足够走完全部层级和两种下钻形态的样例：PreToolUse 有两行 matcher
/// （`bash` 下两个 handler，匹配一切的组下一个），Stop 只有一个 handler。
const SAMPLE: &str = r#"{
  "hooks": {
    "PreToolUse": [
      { "matcher": "bash",
        "hooks": [
          { "type": "command", "command": "./guard.sh" },
          { "type": "command", "command": "./lint.sh" }
        ] },
      { "hooks": [ { "type": "command", "command": "./always.sh" } ] }
    ],
    "Stop": [
      { "hooks": [ { "type": "command", "command": "./done.sh" } ] }
    ]
  }
}"#;

/// Stop 在事件列表里的下标 —— 没有 matcher、但配了 hook 的事件。
const STOP: usize = 8;

fn sample_overview() -> HooksOverview {
    HooksOverview::from_file(&HooksFile::parse(SAMPLE).expect("fixture parses"))
}

/// 菜单打开、停在样例配置上的 App —— 即 `Action::OpenHooksMenu` 之后主循环
/// 得到的普通状态。
fn hooks_app() -> App {
    let mut app = App::new();
    app.open_hooks_menu(sample_overview(), Some("~/.zeroth/hooks.json".into()), true);
    app
}

/// 当前所在的层级。
fn at(app: &App) -> HooksLevel {
    app.menus
        .hooks_menu
        .as_ref()
        .expect("the menu is open")
        .level
}

// 层级字面量的短写法，让断言只说“在哪一层、选中什么”。
fn events(selected: usize) -> HooksLevel {
    HooksLevel::Events { selected }
}

fn matchers(event: usize, selected: usize) -> HooksLevel {
    HooksLevel::Matchers { event, selected }
}

fn hooks(event: usize, matcher: Option<usize>, selected: usize) -> HooksLevel {
    HooksLevel::Hooks {
        event,
        matcher,
        selected,
    }
}

fn detail(event: usize, matcher: Option<usize>, hook: usize) -> HooksLevel {
    HooksLevel::Detail {
        event,
        matcher,
        hook,
    }
}

#[test]
fn stop_is_where_this_suite_thinks_it_is() {
    assert_eq!(HookEvent::ALL[STOP], HookEvent::Stop);
}

#[test]
fn slash_hooks_dispatches_the_open_action_mid_turn_too() {
    let mut app = App::new();
    type_chars(&mut app, "/hooks");
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::OpenHooksMenu);
    assert!(
        app.editor.input.is_empty(),
        "running the command consumes the token"
    );
    assert!(app.command_menu.is_none());

    // 回合中途也一样 —— 菜单只替换输入框（/model 规则），浏览配置文件
    // 不碰任何正在运行的东西。
    let mut busy = App::new();
    busy.begin_stream();
    type_chars(&mut busy, "/hooks");
    assert_eq!(busy.on_key(key(KeyCode::Enter)), Action::OpenHooksMenu);
}

#[test]
fn opening_lands_on_the_events_level_and_abandons_the_composer_bands() {
    let mut app = App::new();
    app.shortcuts_open = true;
    type_chars(&mut app, "/hoo");
    assert!(app.command_menu.is_some());
    app.open_hooks_menu(sample_overview(), None, true);
    assert!(app.command_menu.is_none());
    assert!(!app.shortcuts_open);
    assert!(app.overlays.file_search.is_none());
    assert_eq!(at(&app), events(0));
}

#[test]
fn arrows_move_within_the_events_and_wrap_at_both_ends() {
    let mut app = hooks_app();
    let last = HookEvent::ALL.len() - 1;
    app.on_key(key(KeyCode::Up));
    assert_eq!(
        at(&app),
        events(last),
        "Up from the first event wraps to the last"
    );
    app.on_key(key(KeyCode::Down));
    assert_eq!(
        at(&app),
        events(0),
        "Down from the last event wraps back to the first"
    );
    app.on_key(key(KeyCode::Down));
    assert_eq!(at(&app), events(1));
    app.on_key(key(KeyCode::End));
    assert_eq!(at(&app), events(last));
    app.on_key(key(KeyCode::Home));
    assert_eq!(at(&app), events(0));
}

#[test]
fn enter_descends_events_matchers_hooks_detail_and_esc_walks_back() {
    let mut app = hooks_app();
    app.on_key(key(KeyCode::Enter));
    assert_eq!(
        at(&app),
        matchers(0, 0),
        "PreToolUse matches on the tool name, so Enter lands on its matchers"
    );
    app.on_key(key(KeyCode::Enter));
    assert_eq!(at(&app), hooks(0, Some(0), 0));
    app.on_key(key(KeyCode::Enter));
    assert_eq!(at(&app), detail(0, Some(0), 0));
    // 栈底再按 Enter 什么都不做。
    app.on_key(key(KeyCode::Enter));
    assert!(matches!(at(&app), HooksLevel::Detail { .. }));
    // Esc 一次弹一层，并恢复父层的选择……
    app.on_key(key(KeyCode::Esc));
    assert_eq!(at(&app), hooks(0, Some(0), 0));
    app.on_key(key(KeyCode::Esc));
    assert_eq!(at(&app), matchers(0, 0));
    app.on_key(key(KeyCode::Esc));
    assert_eq!(at(&app), events(0));
    // ……在顶层则关闭菜单。
    assert_eq!(app.on_key(key(KeyCode::Esc)), Action::CloseHooksMenu);
    assert!(app.menus.hooks_menu.is_none());
}

#[test]
fn a_matcherless_event_skips_the_matcher_level_both_ways() {
    let mut app = hooks_app();
    // 数字键跳到绝对行并激活（询问弹窗的规则）。
    app.on_key(key(KeyCode::Char('9')));
    assert_eq!(
        at(&app),
        hooks(STOP, None, 0),
        "Stop matches on nothing — no matcher level to show"
    );
    app.on_key(key(KeyCode::Esc));
    assert_eq!(
        at(&app),
        events(STOP),
        "Esc returns to the event row it came from"
    );
    // 它的详情页带着无 matcher 的路径。
    app.on_key(key(KeyCode::Enter));
    app.on_key(key(KeyCode::Enter));
    assert_eq!(at(&app), detail(STOP, None, 0));
}

#[test]
fn an_event_with_nothing_configured_still_descends_to_its_empty_state() {
    let mut app = hooks_app();
    app.on_key(key(KeyCode::Down)); // PostToolUse —— 什么都没配。
    app.on_key(key(KeyCode::Enter));
    assert_eq!(
        at(&app),
        matchers(1, 0),
        "the empty state keeps the event's description reachable"
    );
    app.on_key(key(KeyCode::Enter));
    assert!(
        matches!(at(&app), HooksLevel::Matchers { .. }),
        "Enter with no rows is a no-op"
    );
    app.on_key(key(KeyCode::Esc));
    assert_eq!(at(&app), events(1));
}

#[test]
fn a_digit_past_the_rows_is_ignored() {
    let mut app = hooks_app();
    app.on_key(key(KeyCode::Char('9'))); // Stop → 它唯一的 hook 列表。
    app.on_key(key(KeyCode::Char('5')));
    assert_eq!(
        at(&app),
        hooks(STOP, None, 0),
        "digit 5 names no row here — no jump, no descent"
    );
}

#[test]
fn the_menu_owns_every_key_and_ctrl_c_closes_it() {
    let mut app = hooks_app();
    assert_eq!(app.on_key(key(KeyCode::Char('x'))), Action::None);
    assert!(
        app.editor.input.is_empty(),
        "typing never reaches the composer"
    );
    assert_eq!(app.on_key(ctrl('o')), Action::None);
    assert_eq!(
        app.nav.view,
        View::Conversation,
        "Ctrl+O is swallowed while the menu owns the keys"
    );
    assert_eq!(app.on_key(ctrl('c')), Action::CloseHooksMenu);
    assert!(app.menus.hooks_menu.is_none());
}

#[test]
fn navigation_walks_the_matcher_and_hook_rows_too() {
    let mut app = hooks_app();
    app.on_key(key(KeyCode::Enter)); // PreToolUse → matchers（两行）。
    app.on_key(key(KeyCode::Down));
    assert_eq!(at(&app), matchers(0, 1));
    app.on_key(key(KeyCode::Down));
    assert_eq!(
        at(&app),
        matchers(0, 0),
        "Down past the last matcher row wraps to the first"
    );
    app.on_key(key(KeyCode::Up));
    assert_eq!(
        at(&app),
        matchers(0, 1),
        "Up from the first wraps back to the last"
    );
    app.on_key(key(KeyCode::Enter)); // (all) 行 → 它唯一的 hook。
    app.on_key(key(KeyCode::Down));
    assert_eq!(
        at(&app),
        hooks(0, Some(1), 0),
        "one row — ↓ wraps onto itself"
    );
    // hooks 层按数字 1 打开详情页。
    app.on_key(key(KeyCode::Char('1')));
    assert_eq!(at(&app), detail(0, Some(1), 0));
    // 从详情 Esc 回到 hook 行，再回到 matcher 行。
    app.on_key(key(KeyCode::Esc));
    assert_eq!(at(&app), hooks(0, Some(1), 0));
    app.on_key(key(KeyCode::Esc));
    assert_eq!(
        at(&app),
        matchers(0, 1),
        "the matcher selection survives the round trip"
    );
}

#[test]
fn enter_on_a_hooks_detail_page_toggles_its_trust() {
    // `/hooks` 是启动之后改变 hook 信任的地方（`docs/state/config-review.md`）：
    // 在可运行 hook 的详情页按 Enter 即信任它，再按一次取消信任 —— 摘要立刻
    // 更新，动作用来告诉主循环该记录什么。
    let source = std::path::Path::new("/home/u/.zeroth/hooks.json");
    let overview = HooksOverview::from_file(
        &HooksFile::parse(SAMPLE)
            .expect("fixture parses")
            .with_source(source),
    );
    let mut app = App::new();
    app.open_hooks_menu(overview, Some("~/.zeroth/hooks.json".into()), true);
    // PreToolUse → bash → ./guard.sh → 它的详情页。
    for _ in 0..3 {
        app.on_key(key(KeyCode::Enter));
    }
    assert!(matches!(at(&app), HooksLevel::Detail { .. }));
    let Action::SetHookTrust {
        source: path,
        identity,
        trusted,
    } = app.on_key(key(KeyCode::Enter))
    else {
        panic!("Enter on the detail page toggles the hook's trust");
    };
    assert_eq!(path, "/home/u/.zeroth/hooks.json");
    assert_eq!(identity.command, "./guard.sh");
    assert!(trusted);
    let menu = app.menus.hooks_menu.as_ref().expect("the menu stays open");
    assert!(menu.overview.events[0].matchers[0].hooks[0].trusted);
    assert!(
        matches!(at(&app), HooksLevel::Detail { .. }),
        "it stays on the page"
    );
    let Action::SetHookTrust { trusted, .. } = app.on_key(key(KeyCode::Enter)) else {
        panic!("Enter again stops trusting it");
    };
    assert!(!trusted);
    assert!(
        !app.menus.hooks_menu.as_ref().unwrap().overview.events[0].matchers[0].hooks[0].trusted
    );
}

#[test]
fn a_hook_read_from_no_file_has_no_trust_to_toggle() {
    let mut app = hooks_app();
    for _ in 0..3 {
        app.on_key(key(KeyCode::Enter));
    }
    assert!(matches!(at(&app), HooksLevel::Detail { .. }));
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::None);
}
