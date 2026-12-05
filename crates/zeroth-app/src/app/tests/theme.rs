//! 主题目录、`/theme` 选择器及其持久化格式（`docs/ui/theme.md`）。

use super::*;

/// 已打开 `/theme` 选择器的 App。
fn open_theme() -> App {
    let mut app = App::new();
    app.open_theme_picker();
    app
}

/// 选择器当前列出的行名。
fn row_names(app: &App) -> Vec<&'static str> {
    app.theme_rows()
        .iter()
        .map(|row| row.theme.name())
        .collect()
}

// ===== 目录 =====

#[test]
fn the_catalog_holds_the_eleven_themes_zeroth_first() {
    let catalog: Vec<&str> = Theme::ALL.iter().map(|theme| theme.name()).collect();
    assert_eq!(
        catalog,
        [
            "zeroth",
            "macchiato",
            "frappe",
            "latte",
            "onedark",
            "dracula",
            "nord",
            "gruvbox",
            "solarized",
            "monokai",
            "ansi",
        ]
    );
    assert_eq!(
        Theme::default(),
        Theme::Zeroth,
        "the product palette is the default"
    );
}

#[test]
fn from_name_round_trips_case_insensitively() {
    for theme in Theme::ALL {
        assert_eq!(Theme::from_name(theme.name()), Some(theme));
        assert_eq!(Theme::from_name(&theme.name().to_uppercase()), Some(theme));
    }
    assert_eq!(Theme::from_name("no-such-theme"), None);
    assert_eq!(Theme::from_name(""), None);
}

#[test]
fn every_theme_has_a_distinct_lowercase_name_a_title_and_a_description() {
    let mut seen = std::collections::HashSet::new();
    for theme in Theme::ALL {
        let name = theme.name();
        assert!(!name.is_empty());
        assert_eq!(name, name.to_lowercase(), "{name}: names are lowercase");
        assert!(
            name.chars().all(|c| c.is_ascii_alphanumeric()),
            "{name}: a name is one bare word (the search and the file read it)"
        );
        assert!(seen.insert(name), "{name}: duplicate name");
        assert!(!theme.title().is_empty(), "{name}: missing title");
        assert!(
            !theme.description().is_empty(),
            "{name}: missing description"
        );
        assert!(
            theme.description().starts_with(theme.title()),
            "{name}: the description opens with the title, so the row's bare \
             name is explained right under the preview: {:?}",
            theme.description()
        );
    }
}

#[test]
fn the_light_theme_and_the_terminal_theme_say_so() {
    // 两个“行为特殊”的主题必须在说明里自己讲清楚：选择器的说明行正是用户
    // 弄明白“为什么这个主题在我终端上不对劲”的地方。
    assert!(Theme::Latte.is_light(), "latte is the light flavour");
    assert!(
        Theme::ALL.iter().filter(|theme| theme.is_light()).count() == 1,
        "latte is the only light theme in the catalog"
    );
    assert!(
        Theme::Latte.description().to_lowercase().contains("light"),
        "{:?}",
        Theme::Latte.description()
    );
    assert!(
        Theme::Ansi
            .description()
            .to_lowercase()
            .contains("terminal"),
        "{:?}",
        Theme::Ansi.description()
    );
}

// ===== 持久化格式（docs/ui/theme.md）=====

#[test]
fn the_theme_file_round_trips() {
    for theme in Theme::ALL {
        let json = theme_file_json(theme);
        assert_eq!(parse_theme_file(&json), Some(theme), "{json}");
    }
    assert_eq!(
        theme_file_json(Theme::Dracula),
        "{\n  \"theme\": \"dracula\"\n}\n"
    );
}

#[test]
fn a_missing_or_corrupt_theme_file_reads_as_none() {
    assert_eq!(parse_theme_file(""), None);
    assert_eq!(parse_theme_file("not json"), None);
    assert_eq!(parse_theme_file("{}"), None);
    assert_eq!(parse_theme_file(r#"{"theme": "unknown"}"#), None);
    assert_eq!(
        parse_theme_file(r#"{"spinner": "mocha"}"#),
        None,
        "the spinner file's key is not this file's"
    );
}

// ===== `/theme` 命令 =====

#[test]
fn slash_theme_opens_the_picker() {
    let mut app = App::new();
    type_chars(&mut app, "/theme");
    assert!(app.command_menu.is_some());
    let action = app.on_key(key(KeyCode::Enter));
    assert_eq!(action, Action::OpenThemePicker);
    assert!(app.menus.theme_picker.is_some(), "the pure open happened");
    assert!(app.editor.input.is_empty(), "the /theme token was consumed");
    assert!(app.command_menu.is_none(), "the palette closed");
}

#[test]
fn the_palette_lists_theme_ahead_of_spinner() {
    let names: Vec<&str> = COMMANDS.iter().map(|c| c.name.as_ref()).collect();
    let theme = names.iter().position(|n| *n == "theme").expect("theme");
    assert_eq!(
        names.get(theme + 1),
        Some(&"spinner"),
        "the look-and-feel pickers sit together, the theme first: {names:?}"
    );
}

#[test]
fn the_open_lands_on_the_active_theme() {
    let mut app = App::new();
    app.set_theme(Theme::Nord);
    app.open_theme_picker();
    assert_eq!(
        app.highlighted_theme(),
        Some(Theme::Nord),
        "the picker opens with the current theme highlighted"
    );
}

#[test]
fn opening_abandons_the_bands_that_share_the_composer() {
    let mut app = App::new();
    app.shortcuts_open = true;
    app.open_theme_picker();
    assert!(!app.shortcuts_open);
    assert!(app.command_menu.is_none());
    assert!(app.overlays.file_search.is_none());
    assert!(app.menus.theme_picker.is_some());
}

#[test]
fn the_open_picker_needs_no_animation_frames() {
    // 页面是静止的 —— 没有任何东西在走 —— 所以与 `/spinner` 不同，它从不
    // 重新挂上 32ms 的帧链。
    let mut app = App::new();
    app.open_theme_picker();
    assert!(!app.wants_animation_frames());
}

#[test]
fn the_open_picker_hides_the_ctrl_b_hint_like_its_siblings() {
    let mut app = App::new();
    app.set_command_elapsed(Some(Duration::from_secs(5)));
    assert!(app.background_hint_elapsed().is_some());
    app.open_theme_picker();
    assert_eq!(
        app.background_hint_elapsed(),
        None,
        "the picker swallows Ctrl+B"
    );
    app.close_theme_picker();
    assert!(
        app.background_hint_elapsed().is_some(),
        "closed: the hint comes back"
    );
}

// ===== 选择器的按键语法（/settings 家族）=====

#[test]
fn up_and_down_wrap_at_the_ends() {
    let mut app = open_theme();
    assert_eq!(
        app.highlighted_theme(),
        Some(Theme::Zeroth),
        "opens on the active theme"
    );
    app.on_key(key(KeyCode::Up));
    assert_eq!(
        app.highlighted_theme(),
        Some(Theme::Ansi),
        "↑ from the first row wraps to the last"
    );
    app.on_key(key(KeyCode::Down));
    assert_eq!(
        app.highlighted_theme(),
        Some(Theme::Zeroth),
        "↓ from the last row wraps to the first"
    );
    app.on_key(key(KeyCode::End));
    assert_eq!(
        app.highlighted_theme(),
        Some(Theme::Ansi),
        "End clamps at the bottom"
    );
    app.on_key(key(KeyCode::PageUp));
    assert_eq!(
        app.highlighted_theme(),
        Some(Theme::Zeroth),
        "PageUp clamps at the top"
    );
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Home));
    assert_eq!(app.highlighted_theme(), Some(Theme::Zeroth), "Home");
}

#[test]
fn typing_filters_the_rows_and_resets_the_selection() {
    let mut app = open_theme();
    app.on_key(key(KeyCode::Down));
    type_chars(&mut app, "drac");
    assert_eq!(row_names(&app), ["dracula"]);
    assert_eq!(app.highlighted_theme(), Some(Theme::Dracula));
    for _ in 0..4 {
        app.on_key(key(KeyCode::Backspace));
    }
    assert_eq!(row_names(&app).len(), Theme::ALL.len(), "Backspace widens");
}

#[test]
fn the_search_matches_titles_and_descriptions_too() {
    let mut app = open_theme();
    type_chars(&mut app, "catppuccin");
    assert_eq!(
        row_names(&app),
        ["macchiato", "frappe", "latte"],
        "the four flavours are found by the family name in their titles"
    );
    for _ in 0..10 {
        app.on_key(key(KeyCode::Backspace));
    }
    // （一个词：空格是*选择*键，这是本家族的 Enter/空格语法。）
    type_chars(&mut app, "follows");
    assert_eq!(
        row_names(&app),
        ["ansi"],
        "the terminal theme is found by its description"
    );
}

#[test]
fn enter_selects_the_highlighted_theme_and_closes() {
    let mut app = open_theme();
    app.on_key(key(KeyCode::Down)); // 打开时的位置 → macchiato
    let action = app.on_key(key(KeyCode::Enter));
    assert_eq!(action, Action::SelectTheme(Theme::Macchiato));
    assert_eq!(
        app.theme(),
        Theme::Macchiato,
        "the pure state already moved"
    );
    assert!(app.menus.theme_picker.is_none(), "the picker closed");
}

#[test]
fn space_selects_like_enter() {
    let mut app = open_theme();
    app.on_key(key(KeyCode::End));
    let action = app.on_key(key(KeyCode::Char(' ')));
    assert_eq!(action, Action::SelectTheme(Theme::Ansi));
    assert!(app.menus.theme_picker.is_none());
}

#[test]
fn enter_on_an_empty_filter_is_a_no_op() {
    let mut app = open_theme();
    type_chars(&mut app, "zzz");
    assert!(row_names(&app).is_empty());
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::None);
    assert!(
        app.menus.theme_picker.is_some(),
        "nothing selected, stays open"
    );
    assert_eq!(app.theme(), Theme::Zeroth, "the theme is untouched");
}

#[test]
fn esc_clears_the_query_first_then_closes() {
    let mut app = open_theme();
    type_chars(&mut app, "no");
    assert_eq!(app.on_key(key(KeyCode::Esc)), Action::None);
    let picker = app.menus.theme_picker.as_ref().expect("still open");
    assert!(picker.query.is_empty(), "Esc cleared the query");
    assert_eq!(app.on_key(key(KeyCode::Esc)), Action::CloseThemePicker);
    assert!(app.menus.theme_picker.is_none());
}

#[test]
fn ctrl_c_closes_without_quitting() {
    let mut app = open_theme();
    assert_eq!(app.on_key(ctrl('c')), Action::CloseThemePicker);
    assert!(app.menus.theme_picker.is_none());
}

#[test]
fn the_picker_owns_every_key_while_open() {
    let mut app = open_theme();
    app.on_key(key(KeyCode::Char('?')));
    assert!(!app.shortcuts_open, "`?` types, never opens the band");
    let picker = app.menus.theme_picker.as_ref().expect("open");
    assert_eq!(picker.query, "?");
}

#[test]
fn typing_reseats_the_highlight_on_the_first_match() {
    let mut app = open_theme();
    app.on_key(key(KeyCode::End));
    type_chars(&mut app, "nord");
    assert_eq!(row_names(&app), ["nord"]);
    assert_eq!(app.highlighted_theme(), Some(Theme::Nord));
}

#[test]
fn the_active_row_is_marked() {
    let mut app = App::new();
    app.set_theme(Theme::Gruvbox);
    app.open_theme_picker();
    let active: Vec<&'static str> = app
        .theme_rows()
        .iter()
        .filter(|row| row.active)
        .map(|row| row.theme.name())
        .collect();
    assert_eq!(active, ["gruvbox"], "exactly the session's theme is marked");
}

#[test]
fn the_picker_works_mid_turn_without_touching_the_turn() {
    // 与 `/mascot`、`/spinner` 一样，它只替换输入框：打开、浏览、选中都让
    // 正在流式的回合保持原样。
    let mut app = App::new();
    app.record_user_message("hi");
    app.begin_stream();
    app.push_chunk("streaming");
    type_chars(&mut app, "/theme");
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::OpenThemePicker);
    app.on_key(key(KeyCode::Down));
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::SelectTheme(Theme::Macchiato)
    );
    assert!(app.is_streaming(), "the turn is untouched");
    assert!(app.turn_active());
}
