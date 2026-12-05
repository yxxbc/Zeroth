//! spinner 样式目录、`/spinner` 选择器及其持久化格式
//! （`docs/ui/spinner.md`）。

use std::collections::BTreeMap;

use super::*;

/// 已打开 `/spinner` 选择器的 App。
fn spinner_app() -> App {
    let mut app = App::new();
    app.open_spinner_picker();
    app
}

/// 选择器当前列出的行名。
fn listed(app: &App) -> Vec<&'static str> {
    app.spinner_rows()
        .iter()
        .map(|row| row.spinner.name())
        .collect()
}

// ===== 目录 =====

#[test]
fn the_catalog_holds_the_nine_styles_in_picker_order() {
    let catalog: Vec<&str> = Spinner::ALL.iter().map(|style| style.name()).collect();
    assert_eq!(
        catalog,
        [
            "comet", "gravity", "wave", "sparkle", "dots", "blocks", "pulse", "bars", "line"
        ]
    );
}

#[test]
fn gravity_is_the_default_style() {
    // 没有 `spinner.json` 条目的会话从这里开始 —— 也就是 `ui::status_line`
    // 画出的样子（docs/ui/spinner.md）。目录仍把彗星排在第一：列表顺序与
    // 默认值是两回事，而选择器总会把高亮停在当前样式上。
    assert_eq!(
        Spinner::default(),
        Spinner::Gravity,
        "the gravity track is the default"
    );
    assert_eq!(App::new().spinner(), Spinner::Gravity, "a fresh session");
}

#[test]
fn every_style_has_a_distinct_lowercase_name_and_a_description() {
    let mut seen = std::collections::HashSet::new();
    for style in Spinner::ALL {
        let name = style.name();
        assert!(!name.is_empty());
        assert_eq!(name, name.to_lowercase(), "{name}: names are lowercase");
        assert!(
            name.chars().all(|c| c.is_ascii_alphanumeric()),
            "{name}: a name is one bare word (the search and the file read it)"
        );
        assert!(seen.insert(name), "{name}: duplicate name");
        assert!(
            !style.description().is_empty(),
            "{name}: missing description"
        );
    }
}

#[test]
fn from_name_round_trips_case_insensitively() {
    for style in Spinner::ALL {
        assert_eq!(Spinner::from_name(style.name()), Some(style));
        assert_eq!(
            Spinner::from_name(&style.name().to_uppercase()),
            Some(style)
        );
    }
    assert_eq!(Spinner::from_name("no-such-style"), None);
    assert_eq!(Spinner::from_name(""), None);
}

// ===== 持久化格式 —— 按工作目录（docs/ui/spinner.md,
// docs/state/per-directory-state.md）=====

#[test]
fn the_spinner_file_round_trips_under_its_own_key() {
    for style in Spinner::ALL {
        let file = SpinnerFile {
            last: Some(style),
            projects: BTreeMap::new(),
        };
        let json = file.to_json();
        assert_eq!(SpinnerFile::parse(&json), file, "{json}");
    }
    // 没有目录条目的文件与旧版单值文件逐字节相同。
    let old = SpinnerFile {
        last: Some(Spinner::Sparkle),
        projects: BTreeMap::new(),
    };
    assert_eq!(old.to_json(), "{\n  \"spinner\": \"sparkle\"\n}\n");
    let mut file = SpinnerFile::default();
    file.record("/a", Spinner::Dots);
    assert_eq!(
        file.to_json(),
        "{\n  \"spinner\": \"dots\",\n  \"projects\": {\n    \"/a\": {\n      \"spinner\": \"dots\"\n    }\n  }\n}\n"
    );
}

#[test]
fn a_spinner_choice_is_the_directorys_own_and_the_last_made_anywhere() {
    // 分目录规则（docs/state/per-directory-state.md）：新目录从最近一次选择
    // 起步并把它固化；别处的选择永远不移动已经固化的目录。
    let mut file = SpinnerFile::parse(r#"{"spinner": "wave"}"#);
    assert_eq!(file.choice_for("/a"), Some(Spinner::Wave));
    assert!(file.adopt("/a"));
    file.record("/b", Spinner::Line);
    assert_eq!(file.choice_for("/a"), Some(Spinner::Wave), "pinned");
    assert_eq!(file.choice_for("/b"), Some(Spinner::Line));
    assert_eq!(file.last, Some(Spinner::Line));
    assert_eq!(file.choice_for("/c"), Some(Spinner::Line));
}

#[test]
fn a_missing_or_corrupt_spinner_file_reads_as_nothing_chosen() {
    for text in ["", "not json", "{}", r#"{"spinner": "unknown"}"#] {
        assert_eq!(SpinnerFile::parse(text), SpinnerFile::default(), "{text:?}");
    }
    assert_eq!(
        SpinnerFile::parse(r#"{"mascot": "comet"}"#).last,
        None,
        "the mascot file's key is not this file's"
    );
    assert_eq!(
        SpinnerFile::parse(r#"{"spinner": "comet", "projects": {"/a": {"mascot": "dots"}}}"#)
            .project("/a"),
        None,
        "nor under an entry"
    );
}

// ===== `/spinner` 命令 =====

#[test]
fn slash_spinner_opens_the_picker() {
    let mut app = App::new();
    type_chars(&mut app, "/spinner");
    assert!(app.command_menu.is_some());
    let action = app.on_key(key(KeyCode::Enter));
    assert_eq!(action, Action::OpenSpinnerPicker);
    assert!(app.menus.spinner_picker.is_some(), "the pure open happened");
    assert!(
        app.editor.input.is_empty(),
        "the /spinner token was consumed"
    );
    assert!(app.command_menu.is_none(), "the palette closed");
}

#[test]
fn the_palette_lists_spinner_after_theme() {
    let names: Vec<&str> = COMMANDS.iter().map(|c| c.name.as_ref()).collect();
    let theme = names.iter().position(|n| *n == "theme").expect("theme");
    assert_eq!(
        names.get(theme + 1),
        Some(&"spinner"),
        "the look-and-feel pickers sit together: {names:?}"
    );
}

#[test]
fn the_open_lands_on_the_active_style() {
    let mut app = App::new();
    app.set_spinner(Spinner::Bars);
    app.open_spinner_picker();
    assert_eq!(
        app.highlighted_spinner(),
        Some(Spinner::Bars),
        "the picker opens with the current style highlighted"
    );
}

#[test]
fn opening_abandons_the_bands_that_share_the_composer() {
    let mut app = App::new();
    app.shortcuts_open = true;
    app.open_spinner_picker();
    assert!(!app.shortcuts_open);
    assert!(app.command_menu.is_none());
    assert!(app.overlays.file_search.is_none());
    assert!(app.menus.spinner_picker.is_some());
}

#[test]
fn the_open_picker_asks_for_animation_frames() {
    // 页面是活的 —— 每行的 spinner 都在转，预览行也在计数 —— 所以选择器
    // 像活动中的回合一样重新挂上 32ms 的帧链，关闭的那一刻就不再要求。
    let mut app = App::new();
    assert!(!app.wants_animation_frames());
    app.open_spinner_picker();
    assert!(app.wants_animation_frames(), "the open picker animates");
    app.close_spinner_picker();
    assert!(!app.wants_animation_frames(), "closed: the chain stops");
}

#[test]
fn the_preview_clock_counts_from_the_open() {
    // 预览的 elapsed 是从选择器打开那一刻量起的帧时钟，因此示例行出现时
    // 读作 `0s`，用户浏览期间一路计数 —— 像一个刚开始的回合。
    let mut app = App::new();
    app.set_pulse(Duration::from_millis(90_500));
    assert_eq!(
        app.spinner_preview_elapsed(),
        Duration::ZERO,
        "no picker: nothing to preview"
    );
    app.open_spinner_picker();
    assert_eq!(app.spinner_preview_elapsed(), Duration::ZERO);
    app.set_pulse(Duration::from_millis(92_250));
    assert_eq!(
        app.spinner_preview_elapsed(),
        Duration::from_millis(1750),
        "the clock advanced 1.75s since the open"
    );
}

#[test]
fn the_open_picker_hides_the_ctrl_b_hint_like_its_siblings() {
    // 选择器打开期间独占所有按键，Ctrl+B 在那里没有作用 —— 而运行中单元格
    // 的 `(ctrl+b to run in background)` 提示挂在 `command_elapsed` 上，
    // 每个替换输入框的选择器都会把它清空。
    let mut app = App::new();
    app.set_command_elapsed(Some(Duration::from_secs(5)));
    assert!(app.background_hint_elapsed().is_some());
    app.open_spinner_picker();
    assert_eq!(
        app.background_hint_elapsed(),
        None,
        "the picker swallows Ctrl+B"
    );
    app.close_spinner_picker();
    assert!(
        app.background_hint_elapsed().is_some(),
        "closed: the hint comes back"
    );
}

// ===== 选择器的按键语法（/settings 家族）=====

#[test]
fn up_and_down_wrap_at_the_ends() {
    let mut app = spinner_app();
    assert_eq!(
        app.highlighted_spinner(),
        Some(Spinner::Gravity),
        "opens on the active style — the default, the list's second row"
    );
    app.on_key(key(KeyCode::Up));
    assert_eq!(
        app.highlighted_spinner(),
        Some(Spinner::Comet),
        "↑ steps up the list"
    );
    app.on_key(key(KeyCode::Up));
    assert_eq!(
        app.highlighted_spinner(),
        Some(Spinner::Line),
        "↑ from the first row wraps to the last"
    );
    app.on_key(key(KeyCode::Down));
    assert_eq!(
        app.highlighted_spinner(),
        Some(Spinner::Comet),
        "↓ from the last row wraps to the first"
    );
    app.on_key(key(KeyCode::End));
    assert_eq!(
        app.highlighted_spinner(),
        Some(Spinner::Line),
        "End clamps at the bottom"
    );
    app.on_key(key(KeyCode::PageUp));
    assert_eq!(
        app.highlighted_spinner(),
        Some(Spinner::Comet),
        "PageUp clamps at the top"
    );
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Home));
    assert_eq!(app.highlighted_spinner(), Some(Spinner::Comet), "Home");
}

#[test]
fn typing_filters_the_rows_and_resets_the_selection() {
    let mut app = spinner_app();
    app.on_key(key(KeyCode::Down));
    type_chars(&mut app, "spa");
    assert_eq!(listed(&app), ["sparkle"]);
    assert_eq!(app.highlighted_spinner(), Some(Spinner::Sparkle));
    for _ in 0..3 {
        app.on_key(key(KeyCode::Backspace));
    }
    assert_eq!(listed(&app).len(), Spinner::ALL.len(), "Backspace widens");
}

#[test]
fn the_search_matches_descriptions_too() {
    let mut app = spinner_app();
    type_chars(&mut app, "braille");
    assert_eq!(
        listed(&app),
        ["dots"],
        "the braille spinner is found by its description"
    );
}

#[test]
fn enter_selects_the_highlighted_style_and_closes() {
    let mut app = spinner_app();
    app.on_key(key(KeyCode::Down)); // gravity (the open seat) → wave
    let action = app.on_key(key(KeyCode::Enter));
    assert_eq!(action, Action::SelectSpinner(Spinner::Wave));
    assert_eq!(app.spinner(), Spinner::Wave, "the pure state already moved");
    assert!(app.menus.spinner_picker.is_none(), "the picker closed");
}

#[test]
fn space_selects_like_enter() {
    let mut app = spinner_app();
    app.on_key(key(KeyCode::End));
    let action = app.on_key(key(KeyCode::Char(' ')));
    assert_eq!(action, Action::SelectSpinner(Spinner::Line));
    assert!(app.menus.spinner_picker.is_none());
}

#[test]
fn enter_on_an_empty_filter_is_a_no_op() {
    let mut app = spinner_app();
    type_chars(&mut app, "zzz");
    assert!(listed(&app).is_empty());
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::None);
    assert!(
        app.menus.spinner_picker.is_some(),
        "nothing selected, stays open"
    );
    assert_eq!(app.spinner(), Spinner::Gravity, "the style is untouched");
}

#[test]
fn esc_clears_the_query_first_then_closes() {
    let mut app = spinner_app();
    type_chars(&mut app, "or");
    assert_eq!(app.on_key(key(KeyCode::Esc)), Action::None);
    let picker = app.menus.spinner_picker.as_ref().expect("still open");
    assert!(picker.query.is_empty(), "Esc cleared the query");
    assert_eq!(app.on_key(key(KeyCode::Esc)), Action::CloseSpinnerPicker);
    assert!(app.menus.spinner_picker.is_none());
}

#[test]
fn ctrl_c_closes_without_quitting() {
    let mut app = spinner_app();
    assert_eq!(app.on_key(ctrl('c')), Action::CloseSpinnerPicker);
    assert!(app.menus.spinner_picker.is_none());
}

#[test]
fn the_picker_owns_every_key_while_open() {
    let mut app = spinner_app();
    app.on_key(key(KeyCode::Char('?')));
    assert!(!app.shortcuts_open, "`?` types, never opens the band");
    let picker = app.menus.spinner_picker.as_ref().expect("open");
    assert_eq!(picker.query, "?");
}

#[test]
fn typing_reseats_the_highlight_on_the_first_match() {
    // /settings 规则：搜索里的一次按键把高亮重置到收窄后的第一行，而不是让
    // 它停在新列表末尾之外。
    let mut app = spinner_app();
    app.on_key(key(KeyCode::End));
    type_chars(&mut app, "bar");
    assert_eq!(listed(&app), ["bars"]);
    assert_eq!(app.highlighted_spinner(), Some(Spinner::Bars));
}

#[test]
fn the_active_row_is_marked() {
    let mut app = App::new();
    app.set_spinner(Spinner::Wave);
    app.open_spinner_picker();
    let active: Vec<&'static str> = app
        .spinner_rows()
        .iter()
        .filter(|row| row.active)
        .map(|row| row.spinner.name())
        .collect();
    assert_eq!(active, ["wave"], "exactly the session's style is marked");
}

#[test]
fn the_picker_works_mid_turn_without_touching_the_turn() {
    // 与 /mascot、/settings 一样，它只替换输入框：打开、浏览、选中都让正在
    // 流式的回合保持原样。
    let mut app = App::new();
    app.record_user_message("hi");
    app.begin_stream();
    app.push_chunk("streaming");
    type_chars(&mut app, "/spinner");
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::OpenSpinnerPicker);
    app.on_key(key(KeyCode::Down));
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::SelectSpinner(Spinner::Wave)
    );
    assert!(app.is_streaming(), "the turn is untouched");
    assert!(app.turn_active());
}
