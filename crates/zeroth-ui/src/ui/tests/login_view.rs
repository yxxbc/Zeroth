//! The inline `/login` onboarding (`docs/providers/llm.md`).

use super::*;

#[test]
fn logout_confirmation_names_the_connection_and_explains_local_removal() {
    let mut app = login_app();
    app.open_connection_manager(vec![zeroth_app::app::ConnectionChoice {
        provider: "openrouter".into(),
        name: "OpenRouter".into(),
    }]);
    app.on_key(zeroth_model::input::KeyEvent::new(
        zeroth_model::input::KeyCode::Enter,
        zeroth_model::input::KeyModifiers::NONE,
    ));
    let texts = login_page_at(&app, 90, 30).join("\n");
    assert!(texts.contains("OpenRouter"));
    assert!(texts.contains("Remove API key"));
    assert!(texts.contains("Cancel"));
    assert!(texts.contains("local"));
}

/// The key step's whole page height for a provider the file describes in no
/// words (see `key_onboarding_lines`); a description block grows it.
const LOGIN_KEY_ROWS: u16 = 7;

/// The row every list step's `❯` filter sits on — top(0) search(1), straight
/// under the rule. Pinned *here* rather than in the theme: it is a claim
/// about the page's shape, which is a thing to test, while the paint finds
/// its own caret seat in the page it just built (`view_prompt_row`).
const LOGIN_SEARCH_ROW: u16 = 1;

/// The row the key step's `❯` field sits on when nothing stands between it
/// and the title — top(0) title(1) gap(2) field(3). A described provider
/// pushes it down, which is the whole reason the seat is found and not
/// counted.
const LOGIN_KEY_INPUT_ROW: u16 = 3;
use crate::ui::login_view::login_key_prompt;
use crate::ui::theme::{DEVICE_CURSOR_ROW, error_color, model_meta_color, model_selected_color};

#[test]
fn model_rows_show_marker_provider_tag_and_active_check() {
    // Selected = row 0, active = row 1 (claude-fable-5).
    let picker = model_picker(three_models(), 0, "anthropic/claude-fable-5");
    let mut buf = buffer(60, 20);
    render_model_picker(buf.area, &mut buf, &picker);
    // First list row (y = 6: rule, title, subtitle, gap, search, gap), the
    // `→` under the search line's `❯`.
    let first = row(&buf, 6, 60);
    assert!(
        first.starts_with("  → anthropic/claude-3-haiku"),
        "{first:?}"
    );
    assert!(first.contains("[openrouter]"), "provider tag: {first:?}");
    // The selected marker is cyan.
    assert_eq!(buf[(2, 6)].fg, model_selected_color());
    // The active model (row 1, y=7) carries the ✓.
    let second = row(&buf, 7, 60);
    assert!(second.contains('✓'), "active model has a check: {second:?}");
}

#[test]
fn counter_notes_more_providers_still_loading() {
    // A partial list (one provider in, another still fetching) shows the
    // list now with a dim "loading more…" hint beside the counter.
    let mut picker = model_picker(three_models(), 0, "x");
    picker.pending = 1;
    let mut buf = buffer(60, 13);
    render_model_picker(buf.area, &mut buf, &picker);
    let counter = row(&buf, 9, 60);
    assert!(counter.contains("(1/3)"), "{counter:?}");
    assert!(counter.contains("loading more"), "{counter:?}");
}

#[test]
fn counter_notes_a_provider_that_failed() {
    let mut picker = model_picker(three_models(), 0, "x");
    picker.errors.push(ModelFetchError {
        provider: "Agent Zero API".into(),
        message: "HTTP 401".into(),
    });
    // Found by content, not by row index: the page grew a reason row under the
    // list (`model_error_lines`) and it is bottom-anchored, so a fixed row
    // number pins the assertion to a layout rather than to the behaviour.
    let lines = crate::ui::model_view::model_view_lines(&picker, 60, 200);
    let counter = lines
        .iter()
        .map(plain)
        .find(|l| l.contains("unavailable"))
        .expect("the counter's failure note");
    assert!(counter.contains("Agent Zero API"), "{counter:?}");
    // …and the reason itself now sits below it, so the note is not a dead end.
    let text = lines.iter().map(plain).collect::<Vec<_>>().join("\n");
    assert!(text.contains("HTTP 401"), "{text}");
}

#[test]
fn all_failed_picker_shows_one_red_row_per_provider() {
    let mut picker = model_picker(vec![], 0, "x");
    picker.status = ModelLoad::Error(String::new());
    picker.errors = vec![
        ModelFetchError {
            provider: "OpenRouter".into(),
            message: "HTTP 500".into(),
        },
        ModelFetchError {
            provider: "Agent Zero API".into(),
            message: "HTTP 401".into(),
        },
    ];
    // Natural height: collapsed chrome (4) + 2 error rows = 6.
    let mut buf = buffer(60, 6);
    render_model_picker(buf.area, &mut buf, &picker);
    let r0 = row(&buf, 3, 60);
    let r1 = row(&buf, 4, 60);
    assert!(r0.contains("OpenRouter"), "{r0:?}");
    assert!(r0.contains("HTTP 500"), "{r0:?}");
    assert!(r1.contains("Agent Zero API"), "{r1:?}");
    assert_eq!(buf[(2, 3)].fg, error_color(), "error rows are red");
}

#[test]
fn render_login_provider_step_frames_lists_and_marks_configured() {
    let app = login_app_provider();
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    // rule(0) ❯(1) gap(2) rows(3,4) counter(5) gap(6) path(7) nav(8)
    // rule(9).
    let mut buf = buffer(60, 10);
    render_key_onboarding(buf.area, &mut buf, onboarding);
    assert!(row(&buf, 0, 60).starts_with('─'), "top rule");
    // The `❯` filter line, straight under the rule — no heading over it, and
    // no padding row either.
    assert!(row(&buf, LOGIN_SEARCH_ROW, 60).contains('❯'));
    // First provider row (y = LOGIN_SEARCH_ROW + 2 = 3): selected →, the name,
    // and its configured status — and nothing else. The env var it saves under
    // is named by the hint below and by the save toast; repeating it on every
    // row only crowds the list.
    let first = row(&buf, 3, 60);
    assert!(first.starts_with("  → OpenRouter"), "{first:?}");
    assert!(
        !first.contains('[') && !first.contains("OPENROUTER_API_KEY"),
        "the env var does not ride the row: {first:?}"
    );
    assert!(
        first.contains("✔ configured"),
        "a configured provider says so: {first:?}"
    );
    // Together AI (row 1, y=4) has no key — and says *that*, rather than
    // leaving the reader to notice a missing mark.
    assert!(
        row(&buf, 4, 60).contains("◯ unconfigured"),
        "{:?}",
        row(&buf, 4, 60)
    );
    // The hints name the real .env path and the step's own key grammar, the
    // last of them straight over the bottom rule.
    assert!(
        row(&buf, 7, 60).contains("Keys are saved to ~/.zeroth/.env"),
        "hint: {:?}",
        row(&buf, 7, 60)
    );
    assert!(
        row(&buf, 8, 60).contains("esc back"),
        "{:?}",
        row(&buf, 8, 60)
    );
    assert!(row(&buf, 9, 60).starts_with('─'), "bottom rule");
}

#[test]
fn render_login_key_step_masks_the_entered_key() {
    let mut app = login_app_key();
    // Chose the highlighted provider (OpenRouter) and typed a key.
    app.overlays.key_onboarding.as_mut().unwrap().key_input = "sk-secret-1234".into();
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    assert_eq!(onboarding.step, KeyStep::Key);
    let mut buf = buffer(60, LOGIN_KEY_ROWS);
    render_key_onboarding(buf.area, &mut buf, onboarding);
    // The cyan title (row 1, straight under the top rule) names the provider.
    assert!(row(&buf, 1, 60).contains("Enter your OpenRouter API key"));
    assert!(
        painted_title_wears_the_dress(&buf, 1),
        "titles wear the theme's gradient"
    );
    // The field is masked: dots, never the plaintext key.
    let field = row(&buf, LOGIN_KEY_INPUT_ROW, 60);
    assert!(field.contains('•'), "masked: {field:?}");
    assert!(
        !field.contains("sk-secret"),
        "no plaintext leaks: {field:?}"
    );
}

#[test]
fn login_key_prompt_avoids_a_doubled_api() {
    // A provider whose name already ends in "API" doesn't gain a second one.
    assert_eq!(
        login_key_prompt("Agent Zero API"),
        "Enter your Agent Zero API key"
    );
    // A normal name still gets the "API key" suffix.
    assert_eq!(
        login_key_prompt("OpenRouter"),
        "Enter your OpenRouter API key"
    );
}

#[test]
fn render_login_key_step_shows_a_placeholder_when_empty() {
    let app = login_app_key();
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    let mut buf = buffer(60, LOGIN_KEY_ROWS);
    render_key_onboarding(buf.area, &mut buf, onboarding);
    assert!(row(&buf, LOGIN_KEY_INPUT_ROW, 60).contains("paste your API key"));
}

#[test]
fn render_live_shows_the_onboarding_when_open() {
    let app = login_app_provider();
    // Its natural height, like the boundary paints it (the flow is pinned at
    // the region's bottom — the strip above it owns any slack).
    let mut buf = buffer(60, key_onboarding_height(&app, 60, 40).unwrap());
    render_live(buf.area, &mut buf, &app);
    // The onboarding stands in for the composer: top rule, `❯` filter, and
    // the provider list.
    assert!(row(&buf, 0, 60).starts_with('─'), "top rule");
    assert!(row(&buf, LOGIN_SEARCH_ROW, 60).contains('❯'), "filter line");
    assert!(row(&buf, 3, 60).contains("OpenRouter"), "a provider row");
}

#[test]
fn cursor_tracks_the_login_filter_then_the_masked_key() {
    let mut app = login_app_provider();
    app.overlays.key_onboarding.as_mut().unwrap().query = "tog".into();
    let area = Rect::new(0, 0, 60, key_onboarding_height(&app, 60, 40).unwrap());
    let (x, y) = cursor_position(area, &app);
    // indent(2) + "❯ "(2) + "tog"(3) = 7 on the filter row.
    assert_eq!((x, y), (7, LOGIN_SEARCH_ROW));
    // Advance to the key step and type: the cursor tracks the mask length.
    {
        let onboarding = app.overlays.key_onboarding.as_mut().unwrap();
        onboarding.step = KeyStep::Key;
        onboarding.chosen = Some(0);
        onboarding.key_input = "abcd".into();
    }
    let area = Rect::new(0, 0, 60, key_onboarding_height(&app, 60, 40).unwrap());
    let (x, y) = cursor_position(area, &app);
    // indent(2) + "❯ "(2) + 4 mask glyphs = 8 on the key row.
    assert_eq!((x, y), (8, LOGIN_KEY_INPUT_ROW));
}

#[test]
fn model_picker_shows_a_login_hint_when_no_provider_is_configured() {
    let mut app = App::new();
    app.open_model_picker("x");
    app.set_models_needs_login();
    let picker = app.overlays.model_picker.as_ref().unwrap();
    let mut buf = buffer(60, 12);
    render_model_picker(buf.area, &mut buf, picker);
    // The list area (row 6, under the header and the search line) points at
    // /login, in cyan (not a red error).
    let list = row(&buf, 6, 60);
    assert!(list.contains("run /login"), "{list:?}");
    assert_eq!(buf[(2, 6)].fg, model_selected_color());
    // No counter or model-name line when there's nothing selectable.
    let text = (0..12)
        .map(|y| row(&buf, y, 60))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!text.contains("(1/"), "no counter: {text}");
    assert!(!text.contains("Model Name"), "no model name: {text}");
}

fn login_app_key() -> App {
    let mut app = login_app_provider();
    // Advance to the masked key step for the highlighted provider (index 0).
    let onboarding = app.overlays.key_onboarding.as_mut().unwrap();
    onboarding.step = KeyStep::Key;
    onboarding.chosen = Some(0);
    app
}

// --- the no-match provider page collapses its empty counter (docs/providers/llm.md) ---

#[test]
fn an_unmatched_provider_filter_collapses_to_placeholder_and_hint() {
    // No provider matched: the blank counter collapses into the single gap
    // that carries the placeholder to the hint (the `/model` picker's rule).
    let mut app = login_app_provider();
    app.overlays.key_onboarding.as_mut().expect("open").query = "zzz".to_string();
    let onboarding = app.overlays.key_onboarding.as_ref().expect("open");
    let texts: Vec<String> = crate::ui::login_view::key_onboarding_lines(onboarding, 78, 200)
        .iter()
        .map(|l| plain(l).trim_end().to_string())
        .collect();
    let is_rule = |t: &str| !t.is_empty() && t.chars().all(|c| c == '─');
    assert_eq!(texts.len(), 8, "the collapsed page is 8 rows: {texts:?}");
    assert!(is_rule(&texts[0]), "{texts:?}");
    assert!(texts[1].contains('❯'), "{texts:?}");
    assert_eq!(texts[2], "", "{texts:?}");
    assert!(texts[3].contains("No matching providers"), "{texts:?}");
    assert_eq!(texts[4], "", "one gap under the placeholder: {texts:?}");
    assert!(texts[5].contains("Keys are saved"), "the hint: {texts:?}");
    assert!(texts[6].contains("esc back"), "the key hint: {texts:?}");
    assert!(is_rule(&texts[7]), "{texts:?}");
}

#[test]
fn no_login_page_ever_stacks_two_blank_rows() {
    let mut app = login_app_provider();
    for query in ["", "open", "zzz"] {
        app.overlays.key_onboarding.as_mut().expect("open").query = query.to_string();
        let onboarding = app.overlays.key_onboarding.as_ref().expect("open");
        let texts: Vec<String> = crate::ui::login_view::key_onboarding_lines(onboarding, 78, 200)
            .iter()
            .map(|l| plain(l).trim_end().to_string())
            .collect();
        for pair in texts.windows(2) {
            assert!(
                !(pair[0].is_empty() && pair[1].is_empty()),
                "query {query:?} stacked two blank rows: {texts:?}"
            );
        }
    }
}

#[test]
fn the_env_path_hint_wraps_at_narrow_widths() {
    // "Keys are saved to {path}" names where the secret lives — the path is
    // the tail, so it was the first thing a narrow terminal lost. It sits
    // below the cursor's search row, so wrapping it moves nothing above.
    use crate::ui::login_view::key_onboarding_lines;
    let mut app = login_app_provider();
    let onboarding = app.overlays.key_onboarding.as_mut().unwrap();
    onboarding.env_path = "~/.config/zeroth/deeply/nested/credentials.env".into();
    let lines = key_onboarding_lines(onboarding, 40, 200);
    for line in &lines {
        assert!(
            crate::ui::wrap::cols(plain(line).trim_end()) <= 40,
            "no row leaks past the width: {:?}",
            plain(line)
        );
    }
    // A path is one long word, so the wrap hard-breaks it mid-token;
    // stripping spaces reassembles the pieces regardless of where they broke.
    let all = lines
        .iter()
        .map(plain)
        .collect::<Vec<_>>()
        .join("")
        .replace(' ', "");
    assert!(
        all.contains("credentials.env"),
        "the path's tail survives: {lines:#?}"
    );
}

#[test]
fn a_cut_provider_name_ends_with_an_ellipsis() {
    use crate::ui::login_view::key_onboarding_lines;
    let mut app = login_app_provider();
    let onboarding = app.overlays.key_onboarding.as_mut().unwrap();
    onboarding.providers[0].name = "An Extremely Long Provider Display Name".into();
    let lines = key_onboarding_lines(onboarding, 30, 200);
    // 38 columns of name into a 30-column row: the marker and the ✓ keep
    // their seats and the name shows its cut.
    let row = lines
        .iter()
        .map(plain)
        .find(|l| l.contains("An E"))
        .expect("the provider row");
    assert!(row.contains('…'), "the name marks its cut: {row:?}");
    assert!(
        crate::ui::wrap::cols(row.trim_end()) <= 30,
        "the row still fits the width: {row:?}"
    );
}

// --- the method root (docs/providers/llm.md) ---

#[test]
fn the_method_root_is_a_titled_question_with_no_filter() {
    // The user's mock: a title, a gap, the ways in under it with the `→`
    // inset like every picker's, a gap, the hint. No `❯` filter — a handful
    // of rows is a question, not a list to search — and no counter.
    let app = login_app();
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    let lines = crate::ui::login_view::key_onboarding_lines(onboarding, 70, 200);
    let texts: Vec<String> = lines
        .iter()
        .map(|l| plain(l).trim_end().to_string())
        .collect();
    let rule = "─".repeat(70);
    assert_eq!(
        texts,
        [
            rule.as_str(),
            "  Select login method",
            "",
            "  → Sign in with an API key",
            "    Sign in with a local model",
            "    Manage connections / sign out",
            "",
            "  ↑↓ navigate  enter select  escape/ctrl+c cancel",
            rule.as_str(),
        ]
    );
    assert!(wears_the_title_dress(&lines[1]), "{:?}", lines[1]);
}

#[test]
fn the_method_root_hides_the_cursor_like_the_method_choice() {
    // Nothing to type into — the sign-in method choice's rule.
    let app = login_app();
    assert!(!cursor_visible(&app), "a question, not a field");
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    let rows = crate::ui::login_view::key_onboarding_lines(onboarding, 70, 200).len() as u16;
    let (_, y) = cursor_position(Rect::new(0, 0, 70, rows), &app);
    assert_eq!(y, DEVICE_CURSOR_ROW, "the title, under the top rule");
}

#[test]
fn a_tiny_terminal_keeps_the_root_question_and_seats_the_cursor_on_its_title() {
    // On a terminal too short for the root page it sheds rows the compact
    // pages' way — the rules, the rows down to the highlighted one, the hint
    // — and never its title, which says what the rows answer. Once the top
    // rule has gone the title is the first row, and the hidden cursor follows
    // it there rather than landing on an answer.
    let app = login_app();
    for height in 1..=12_u16 {
        let texts = login_page_at(&app, 70, height);
        assert!(texts.len() <= usize::from(height), "{height}: {texts:#?}");
        let title = texts
            .iter()
            .position(|t| t == "  Select login method")
            .unwrap_or_else(|| panic!("{height}: the title stays: {texts:#?}"));
        if height >= 2 {
            assert!(
                texts.iter().any(|t| t == "  → Sign in with an API key"),
                "{height}: the highlighted way in stays: {texts:#?}"
            );
        }
        let area = Rect::new(0, 0, 70, u16::try_from(texts.len()).expect("rows"));
        let (_, y) = cursor_position(area, &app);
        assert_eq!(usize::from(y), title, "{height}: on the title: {texts:#?}");
    }
}

#[test]
fn a_short_terminal_keeps_the_ways_in_on_screen() {
    // On seven rows the title and the gaps yield before any of the method
    // rows does, and the page still fits whole — nothing flows.
    let app = login_app();
    for height in 1..=12_u16 {
        let texts = login_page_at(&app, 70, height);
        assert!(texts.len() <= usize::from(height), "{height}: {texts:#?}");
        if height >= 2 {
            assert!(
                texts.iter().any(|t| t == "  → Sign in with an API key"),
                "{height}: the highlighted row stays: {texts:#?}"
            );
        }
        assert!(
            crate::ui::view_flow(&app, 70, height, 1000).is_none(),
            "{height}: nothing flows"
        );
    }
    let seven = login_page_at(&app, 70, 7);
    for way in ["an API key", "a local model"] {
        assert!(
            seven
                .iter()
                .any(|t| t.ends_with(&format!("Sign in with {way}"))),
            "seven rows keep both ways in: {seven:#?}"
        );
    }
}

// --- the device-code page (docs/providers/copilot.md) ---

#[test]
fn the_countdown_pads_its_seconds_but_not_its_minutes() {
    use crate::ui::login_view::countdown;
    use std::time::Duration;
    assert_eq!(countdown(Duration::from_secs(851)), "14:11");
    assert_eq!(countdown(Duration::from_secs(65)), "1:05");
    assert_eq!(countdown(Duration::from_secs(9)), "0:09");
}

// --- clickable sign-in links (docs/ui/links.md) ---

/// Every link target carried by any span of `lines`.
fn link_targets(lines: &[Line<'static>]) -> Vec<String> {
    lines
        .iter()
        .flat_map(|l| l.spans.iter())
        .filter_map(|s| zeroth_text::links::style_link(&s.style).map(|u| u.to_string()))
        .collect()
}

// --- every list row says whether it is configured (docs/providers/llm.md) ---

/// The foreground of the first span of `line` containing `needle`.
fn span_fg(line: &Line, needle: &str) -> Option<ratatui::style::Color> {
    line.spans
        .iter()
        .find(|s| s.content.contains(needle))
        .and_then(|s| s.style.fg)
}

/// The row of a built `/login` page whose text contains `needle`.
fn page_row(onboarding: &KeyOnboarding, width: u16, needle: &str) -> Line<'static> {
    crate::ui::login_view::key_onboarding_lines(onboarding, width, 200)
        .into_iter()
        .find(|l| plain(l).contains(needle))
        .unwrap_or_else(|| panic!("no row matched {needle:?}"))
}

#[test]
fn a_provider_row_says_whether_its_key_is_configured() {
    // A bare row used to mean "no key yet" — a fact the reader could only get
    // from the *absence* of a ✓ two columns further right. Both states are
    // now spelled out, so the list answers "which of these can I use?" at a
    // glance.
    //
    // **Only the ✔ is coloured.** The mark is the thing worth finding down a
    // list — it wears the green the `/model` picker's ✓ does — while the word
    // beside it is a plain fact and stays dim, so a list of statuses reads as
    // statuses rather than as a column of alerts.
    use crate::ui::theme::{
        LOGIN_CONFIGURED_LABEL, LOGIN_CONFIGURED_MARK, LOGIN_UNCONFIGURED_LABEL,
        LOGIN_UNCONFIGURED_MARK, model_active_color, model_meta_color,
    };
    let app = login_app_provider();
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    let keyed = page_row(onboarding, 60, "OpenRouter");
    assert_eq!(
        plain(&keyed).trim_end(),
        format!("  → OpenRouter · {LOGIN_CONFIGURED_MARK}{LOGIN_CONFIGURED_LABEL}")
    );
    assert_eq!(
        span_fg(&keyed, LOGIN_CONFIGURED_MARK),
        Some(model_active_color()),
        "the ✔ is green"
    );
    assert_eq!(
        span_fg(&keyed, LOGIN_CONFIGURED_LABEL),
        Some(model_meta_color()),
        "the word beside it is not"
    );

    let bare = page_row(onboarding, 60, "Together AI");
    assert_eq!(
        plain(&bare).trim_end(),
        format!("    Together AI · {LOGIN_UNCONFIGURED_MARK}{LOGIN_UNCONFIGURED_LABEL}")
    );
    // Nothing to find on a row with no key: the ◯ is dim like its word, so the
    // green marks are the only thing standing out down the list.
    assert_eq!(
        span_fg(&bare, LOGIN_UNCONFIGURED_MARK),
        Some(model_meta_color())
    );
    assert_eq!(
        span_fg(&bare, LOGIN_UNCONFIGURED_LABEL),
        Some(model_meta_color())
    );
}

#[test]
fn the_method_root_rows_carry_no_configured_status() {
    // The two ways in are the *question*, not an answer: neither is a thing
    // that can be configured, so neither wears a status.
    let app = login_app();
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    for name in ["Sign in with an API key", "Sign in with a local model"] {
        let row = plain(&page_row(onboarding, 70, name));
        assert!(!row.contains("configured"), "{row:?}");
    }
}

// --- the two list steps carry no heading (docs/providers/llm.md) ---

/// A built `/login` page as trailing-trimmed row texts.
fn page_texts(onboarding: &KeyOnboarding, width: u16) -> Vec<String> {
    crate::ui::login_view::key_onboarding_lines(onboarding, width, 200)
        .iter()
        .map(|l| plain(l).trim_end().to_string())
        .collect()
}

// --- the key step introduces the provider it is asking for (docs/providers/llm.md) ---

/// The flow parked on the key step of a provider that carries a description
/// and the page its keys are created on.
fn login_app_described() -> App {
    let mut app = App::new();
    let choice = ProviderChoice {
        id: "openrouter".into(),
        name: "OpenRouter".into(),
        env_var: "OPENROUTER_API_KEY".into(),
        configured: false,
        description: "One key for models from every major lab, billed from a single balance."
            .into(),
        key_url: "https://openrouter.ai/workspaces/default/keys".into(),
    };
    app.open_key_onboarding(vec![choice], Vec::new(), "~/.zeroth/.env");
    let onboarding = app.overlays.key_onboarding.as_mut().unwrap();
    onboarding.step = KeyStep::Key;
    onboarding.chosen = Some(0);
    app
}

#[test]
fn the_key_step_describes_the_provider_and_links_its_key_page() {
    // "Enter your OpenRouter API key" tells a reader who already knows what
    // OpenRouter is nothing, and tells everyone else nothing at all — least
    // of all *where* the key they are being asked to paste comes from.
    let app = login_app_described();
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    let lines = crate::ui::login_view::key_onboarding_lines(onboarding, 70, 200);
    let text = lines.iter().map(plain).collect::<Vec<_>>().join("\n");
    assert!(text.contains("every major lab"), "the description: {text}");
    assert!(
        text.contains("Create a key at https://openrouter.ai/workspaces/default/keys"),
        "the key page: {text}"
    );
    // …and the URL is a real hyperlink, like every other URL this flow shows.
    assert_eq!(
        link_targets(&lines),
        vec!["https://openrouter.ai/workspaces/default/keys".to_string()]
    );
    // The description sits between the title and the field, so the field is
    // still the last thing above the hint.
    let texts = page_texts(onboarding, 70);
    let title = texts.iter().position(|t| t.contains("Enter your")).unwrap();
    let about = texts.iter().position(|t| t.contains("major lab")).unwrap();
    let field = texts.iter().position(|t| t.contains('❯')).unwrap();
    assert!(title < about && about < field, "{texts:?}");
}

#[test]
fn a_narrow_key_page_wraps_the_description_rather_than_cutting_it() {
    // Every row of the block must survive: a description clipped at the width
    // is a sentence that stops mid-word, and a clipped URL is a dead link.
    let app = login_app_described();
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    let lines = crate::ui::login_view::key_onboarding_lines(onboarding, 40, 200);
    for line in &lines {
        assert!(
            crate::ui::wrap::cols(plain(line).trim_end()) <= 40,
            "no row leaks past the width: {:?}",
            plain(line)
        );
    }
    let joined = lines.iter().map(plain).collect::<Vec<_>>().join(" ");
    assert!(
        joined.contains("single balance."),
        "the description's tail survives: {joined}"
    );
    // A URL is one long word, so the wrap hard-breaks it; stripping spaces
    // reassembles it wherever it broke — and each fragment still carries the
    // whole target (docs/ui/links.md).
    assert!(
        joined
            .replace(' ', "")
            .contains("openrouter.ai/workspaces/default/keys"),
        "the URL's tail survives: {joined}"
    );
    assert!(
        link_targets(&lines)
            .iter()
            .all(|u| u == "https://openrouter.ai/workspaces/default/keys"),
        "every fragment opens the whole page"
    );
}

#[test]
fn a_provider_with_nothing_to_say_keeps_the_bare_key_page() {
    // The block is omitted whole — never a blank band under the title.
    let app = login_app_key();
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    let texts = page_texts(onboarding, 70);
    assert_eq!(texts.len(), usize::from(LOGIN_KEY_ROWS), "{texts:?}");
    for pair in texts.windows(2) {
        assert!(
            !(pair[0].is_empty() && pair[1].is_empty()),
            "no stacked blanks: {texts:?}"
        );
    }
}

#[test]
fn the_cursor_follows_the_key_field_below_a_description_block() {
    // The field's row is no longer a constant — a description of any length
    // sits above it — so the seat is found in the page the paint builds.
    let mut app = login_app_described();
    app.overlays.key_onboarding.as_mut().unwrap().key_input = "abcd".into();
    let area = Rect::new(0, 0, 70, key_onboarding_height(&app, 70, 40).unwrap());
    let (x, y) = cursor_position(area, &app);
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    let field = page_texts(onboarding, 70)
        .iter()
        .position(|t| t.contains('❯'))
        .unwrap() as u16;
    assert_eq!(y, field, "the caret sits on the field row");
    // indent(2) + "❯ "(2) + 4 mask glyphs = 8.
    assert_eq!(x, 8);
}

// --- the sign-in method choice: browser or device code (docs/providers/chatgpt.md) ---

// --- the compact page: a short terminal keeps the choices on screen ---

/// The `/login` API-key list over seven providers, the first highlighted.
fn seven_providers() -> App {
    let mut app = login_app_provider();
    let onboarding = app.overlays.key_onboarding.as_mut().expect("open");
    let template = onboarding.providers[0].clone();
    onboarding.providers = (0..7)
        .map(|i| ProviderChoice {
            id: format!("provider-{i}"),
            name: format!("Provider {i}"),
            env_var: format!("PROVIDER_{i}_API_KEY"),
            ..template.clone()
        })
        .collect();
    app
}

fn login_page_at(app: &App, width: u16, height: u16) -> Vec<String> {
    let onboarding = app.overlays.key_onboarding.as_ref().expect("open");
    crate::ui::login_view::key_onboarding_lines(onboarding, width, height)
        .iter()
        .map(|l| plain(l).trim_end().to_string())
        .collect()
}

#[test]
fn a_short_terminal_keeps_the_provider_choices_on_screen() {
    // The provider list's whole page — seven rows, the counter, the
    // where-keys-are-saved note and the hint — is 15 rows; on 12 it flowed
    // the filter and the highlighted provider into scrollback. The counter
    // and the note yield, and three providers sit between the slots.
    let app = seven_providers();
    assert_eq!(login_page_at(&app, 70, 200).len(), 15, "the whole page");
    let texts = login_page_at(&app, 70, 12);
    let is_rule = |t: &str| !t.is_empty() && t.chars().all(|c| c == '─');
    assert_eq!(texts.len(), 9, "{texts:#?}");
    assert!(is_rule(&texts[0]), "{texts:#?}");
    assert_eq!(
        texts[LOGIN_SEARCH_ROW as usize], "  ❯",
        "the filter: {texts:#?}"
    );
    assert_eq!(texts[2], "", "{texts:#?}");
    assert!(texts[3].starts_with("  → Provider 0"), "{texts:#?}");
    assert!(texts[4].starts_with("    Provider 1"), "{texts:#?}");
    assert!(texts[5].starts_with("    Provider 2"), "{texts:#?}");
    assert_eq!(texts[6], "  ↓ 4 more below", "{texts:#?}");
    assert!(texts[7].contains("esc back"), "the hint: {texts:#?}");
    assert!(is_rule(&texts[8]), "{texts:#?}");
    assert!(
        !texts.iter().any(|t| t.contains("Keys are saved to")),
        "the note yields: {texts:#?}"
    );
    assert!(
        !texts.iter().any(|t| t.contains("(1/7)")),
        "no counter: {texts:#?}"
    );
}

#[test]
fn the_compact_provider_window_rides_the_selection() {
    let mut app = seven_providers();
    app.overlays.key_onboarding.as_mut().expect("open").selected = 6;
    let texts = login_page_at(&app, 70, 12);
    assert_eq!(texts[2], "  ↑ 4 more above", "{texts:#?}");
    assert!(texts[5].starts_with("  → Provider 6"), "{texts:#?}");
    assert_eq!(texts[6], "", "nothing below the last row: {texts:#?}");
    let whole = u16::try_from(login_page_at(&app, 70, 200).len()).expect("rows");
    let has_note = |texts: &[String]| texts.iter().any(|t| t.contains("Keys are saved to"));
    assert!(
        has_note(&login_page_at(&app, 70, whole)),
        "whole at its own height"
    );
    assert!(
        !has_note(&login_page_at(&app, 70, whole - 1)),
        "compact a row short"
    );
}

#[test]
fn the_cursor_sits_on_the_compact_provider_filter() {
    let app = seven_providers();
    let height = key_onboarding_height(&app, 70, 12).expect("open");
    assert_eq!(height, 9, "the compact page");
    let area = Rect::new(0, 1, 70, height);
    let (_, y) = cursor_position(area, &app);
    assert_eq!(y, 1 + LOGIN_SEARCH_ROW, "on the filter line");
    assert!(
        crate::ui::view_flow(&app, 70, 12, 1000).is_none(),
        "nothing flows"
    );
}

// --- a terminal shorter than the compact page keeps the filter line ---

#[test]
fn a_tiny_terminal_keeps_the_login_filter_line() {
    let app = login_app_provider();
    assert_sheds_to_its_search_line(
        |height| login_page_at(&app, 70, height),
        "",
        "→ OpenRouter",
        "enter select",
    );
    for height in 1..=10 {
        assert_caret_on_search_line(&app, &login_page_at(&app, 70, height), 70, "");
    }
    let app = seven_providers();
    assert_sheds_to_its_search_line(
        |height| login_page_at(&app, 70, height),
        "",
        "→ Provider 0",
        "esc back",
    );
    for height in 1..=10 {
        assert_caret_on_search_line(&app, &login_page_at(&app, 70, height), 70, "");
    }
    let mut app = seven_providers();
    app.overlays.key_onboarding.as_mut().expect("open").query = "zzz".to_string();
    assert_sheds_to_its_search_line(
        |height| login_page_at(&app, 70, height),
        "zzz",
        "No matching providers",
        "esc back",
    );
}

#[test]
fn the_key_fields_caret_follows_the_bottom_anchor() {
    // The key step keeps no ladder — its field already sits at the foot of
    // the page, where the anchor keeps it — so a terminal shorter than the
    // page paints it from a skipped top, and the caret must sit on the
    // painted field rather than on its page row (docs/ui/view-flow.md).
    let app = login_app_described();
    let onboarding = app.overlays.key_onboarding.as_ref().expect("open");
    let page = page_texts(onboarding, 70);
    let field = page
        .iter()
        .position(|t| t.trim_start().starts_with('❯'))
        .expect("the field");
    let height = u16::try_from(page.len() - 2).expect("rows");
    let (_, y) = cursor_position(Rect::new(0, 0, 70, height), &app);
    assert_eq!(usize::from(y), field - 2, "two rows skipped: {page:#?}");
}

// --- the local half: "Sign in with a local model" (docs/providers/local-models.md) ---

/// The `/login` flow on its local server list.
fn login_app_local() -> App {
    let mut app = login_app();
    app.overlays.key_onboarding.as_mut().unwrap().step = KeyStep::Local;
    app
}

/// The `/login` flow on `id`'s server page, nothing typed.
fn login_app_server(id: &str) -> App {
    let mut app = login_app_local();
    let onboarding = app.overlays.key_onboarding.as_mut().unwrap();
    onboarding.step = KeyStep::Server;
    onboarding.chosen_local = onboarding.locals.iter().position(|l| l.id == id);
    assert!(onboarding.chosen_local.is_some(), "no local server {id:?}");
    onboarding.server = Some(zeroth_app::app::ServerPage::default());
    app
}

/// The open server page, to set its state up.
fn server_mut(app: &mut App) -> &mut zeroth_app::app::ServerPage {
    app.overlays
        .key_onboarding
        .as_mut()
        .and_then(|o| o.server.as_mut())
        .expect("a server page is open")
}

/// A user's own keyless server, its address fixed by its provider block.
fn fixed_server() -> LocalChoice {
    LocalChoice {
        id: "vllm".into(),
        name: "vLLM".into(),
        configured: true,
        host_env: None,
        host: "http://localhost:8000/v1".into(),
        token_env: "VLLM_API_KEY".into(),
        ..LocalChoice::default()
    }
}

#[test]
fn the_local_list_names_each_server_and_whether_it_is_pointed_at() {
    use crate::ui::theme::{
        LOGIN_CONFIGURED_LABEL, LOGIN_CONFIGURED_MARK, LOGIN_UNCONFIGURED_LABEL,
        LOGIN_UNCONFIGURED_MARK,
    };
    let app = login_app_local();
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    let texts = page_texts(onboarding, 70);
    assert!(texts[1].contains('❯'), "the filter first: {texts:?}");
    assert_eq!(
        texts[3],
        format!("  → LM Studio · {LOGIN_UNCONFIGURED_MARK}{LOGIN_UNCONFIGURED_LABEL}")
    );
    assert_eq!(
        texts[4],
        format!("    Ollama · {LOGIN_CONFIGURED_MARK}{LOGIN_CONFIGURED_LABEL}")
    );
    assert!(texts.iter().any(|t| t.trim() == "(1/2)"), "{texts:?}");
    let hint = texts.iter().rev().nth(1).unwrap();
    assert!(
        hint.contains("enter connect") && hint.contains("esc back"),
        "{hint:?}"
    );
    // No heading repeating the root's row, like the other two lists.
    assert!(
        !texts
            .iter()
            .any(|t| t.contains("Sign in with a local model")),
        "{texts:?}"
    );
    assert_frame_hugs_content(
        "the local list",
        &crate::ui::login_view::key_onboarding_lines(onboarding, 70, 200),
    );
}

#[test]
fn a_local_filter_matching_nothing_says_so() {
    let mut app = login_app_local();
    app.overlays.key_onboarding.as_mut().unwrap().query = "zzz".into();
    let texts = page_texts(app.overlays.key_onboarding.as_ref().unwrap(), 70);
    assert!(
        texts.iter().any(|t| t.contains("No matching servers")),
        "{texts:?}"
    );
}

#[test]
fn the_server_page_asks_for_the_address_and_offers_the_one_in_force() {
    let app = login_app_server("lmstudio");
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    let lines = crate::ui::login_view::key_onboarding_lines(onboarding, 70, 200);
    let texts = page_texts(onboarding, 70);
    assert_eq!(
        texts[1].trim(),
        "Enter your LM Studio server URL",
        "{texts:?}"
    );
    let joined = texts.join("\n");
    assert!(
        joined.contains("Open models running in LM Studio"),
        "{joined}"
    );
    assert!(
        joined.contains("Install it from https://lmstudio.ai/download"),
        "{joined}"
    );
    assert_eq!(
        link_targets(&lines),
        vec!["https://lmstudio.ai/download".to_string()]
    );
    // The empty field offers the address in force, dim — what an empty
    // Enter tests.
    let field = page_row(onboarding, 70, "❯");
    assert_eq!(plain(&field).trim_end(), "  ❯ http://127.0.0.1:1234");
    assert_eq!(
        span_fg(&field, "http://127.0.0.1:1234"),
        Some(model_meta_color())
    );
    let hint = texts.iter().rev().nth(1).unwrap();
    assert_eq!(hint.trim(), "Enter to test and save · Esc to go back");
    // The about block sits between the title and the field.
    let about = texts
        .iter()
        .position(|t| t.contains("LM Studio on"))
        .unwrap();
    let at = texts.iter().position(|t| t.contains('❯')).unwrap();
    assert!(1 < about && about < at, "{texts:?}");
}

#[test]
fn a_typed_address_shows_as_typed() {
    // A URL typed blind is a URL typed wrong: no mask, the field's own ink.
    let mut app = login_app_server("lmstudio");
    server_mut(&mut app).address = "gpu-box:1234".into();
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    let field = page_row(onboarding, 70, "❯");
    assert_eq!(plain(&field).trim_end(), "  ❯ gpu-box:1234");
    assert_ne!(span_fg(&field, "gpu-box:1234"), Some(model_meta_color()));
}

#[test]
fn a_running_test_says_so_under_the_field() {
    let mut app = login_app_server("lmstudio");
    server_mut(&mut app).testing = Some(zeroth_app::app::ServerTest {
        host: "http://127.0.0.1:1234".into(),
        token: None,
    });
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    let texts = page_texts(onboarding, 70);
    let field = texts.iter().position(|t| t.contains('❯')).unwrap();
    assert_eq!(texts[field + 1], "", "{texts:?}");
    assert_eq!(
        texts[field + 2].trim(),
        "Testing the connection…",
        "{texts:?}"
    );
    let hint = texts.iter().rev().nth(1).unwrap();
    assert_eq!(hint.trim(), "Esc to stop the test");
    // The page waits rather than takes input, so the caret hides.
    assert!(!cursor_visible(&app));
}

#[test]
fn a_failed_test_reads_in_red_under_the_field() {
    let mut app = login_app_server("lmstudio");
    let reason = "Nothing is answering at 127.0.0.1:1234 — is LM Studio's server running?";
    server_mut(&mut app).failure = Some(reason.into());
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    let texts = page_texts(onboarding, 70);
    let field = texts.iter().position(|t| t.contains('❯')).unwrap();
    let failure = page_row(onboarding, 70, "Nothing is answering");
    // Wrapped into word-sized spans; the first word carries the colour.
    assert_eq!(span_fg(&failure, "Nothing"), Some(error_color()));
    assert!(
        texts[field + 2].starts_with("  Nothing is answering"),
        "under the field: {texts:?}"
    );
    // Wrapped, never cut: the question at its end survives.
    let joined = page_texts(onboarding, 40).join(" ");
    assert!(joined.contains("running?"), "{joined}");
    // The field still takes typing, so the hint is the field's own.
    let hint = texts.iter().rev().nth(1).unwrap();
    assert_eq!(hint.trim(), "Enter to test and save · Esc to go back");
    assert!(cursor_visible(&app));
}

#[test]
fn the_token_step_asks_for_the_token_masked() {
    let mut app = login_app_server("lmstudio");
    server_mut(&mut app).token_for = Some(zeroth_app::app::TokenAsk {
        host: "gpu-box:1234".into(),
        reason: "LM Studio at gpu-box:1234 wants an API token.".into(),
    });
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    let texts = page_texts(onboarding, 70);
    assert_eq!(
        texts[1].trim(),
        "Enter your LM Studio API token",
        "{texts:?}"
    );
    assert!(
        texts.iter().any(|t| t.contains("wants an API token")),
        "the server's ask is the page's subject: {texts:?}"
    );
    assert!(
        !texts.iter().any(|t| t.contains("Install it from")),
        "the install link is the address step's: {texts:?}"
    );
    let empty = page_row(onboarding, 70, "❯");
    assert!(plain(&empty).contains("paste the token, then press Enter"));
    server_mut(&mut app).token = "secret".into();
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    let field = plain(&page_row(onboarding, 70, "❯"));
    assert_eq!(field.trim_end(), "  ❯ ••••••", "masked: {field:?}");
    assert!(!field.contains("secret"));
}

#[test]
fn a_server_its_block_fixes_shows_its_address_as_the_value() {
    let mut app = login_app_local();
    {
        let onboarding = app.overlays.key_onboarding.as_mut().unwrap();
        onboarding.locals.push(fixed_server());
        onboarding.step = KeyStep::Server;
        onboarding.chosen_local = Some(2);
        onboarding.server = Some(zeroth_app::app::ServerPage::default());
    }
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    let field = page_row(onboarding, 70, "❯");
    assert_eq!(plain(&field).trim_end(), "  ❯ http://localhost:8000/v1");
    assert_ne!(
        span_fg(&field, "http://localhost:8000/v1"),
        Some(model_meta_color()),
        "the address itself, not a placeholder"
    );
    let texts = page_texts(onboarding, 70);
    let hint = texts.iter().rev().nth(1).unwrap();
    assert_eq!(hint.trim(), "Enter to test · Esc to go back");
    // Nothing to type, so no caret.
    assert!(!cursor_visible(&app));
}

#[test]
fn the_caret_follows_the_typed_address_then_the_token() {
    let mut app = login_app_server("lmstudio");
    server_mut(&mut app).address = "gpu-box".into();
    let area = Rect::new(0, 0, 70, key_onboarding_height(&app, 70, 40).unwrap());
    let (x, y) = cursor_position(area, &app);
    let field = page_texts(app.overlays.key_onboarding.as_ref().unwrap(), 70)
        .iter()
        .position(|t| t.contains('❯'))
        .unwrap() as u16;
    assert_eq!(y, field, "on the field row");
    // indent(2) + "❯ "(2) + "gpu-box"(7) = 11.
    assert_eq!(x, 11);
    assert!(cursor_visible(&app));
    {
        let page = server_mut(&mut app);
        page.token_for = Some(zeroth_app::app::TokenAsk {
            host: "gpu-box".into(),
            reason: "LM Studio at gpu-box:1234 wants an API token.".into(),
        });
        page.token = "abc".into();
    }
    let area = Rect::new(0, 0, 70, key_onboarding_height(&app, 70, 40).unwrap());
    let (x, _) = cursor_position(area, &app);
    // One mask glyph per token character.
    assert_eq!(x, 7);
}

#[test]
fn every_server_page_hugs_its_frame_and_never_stacks_blanks() {
    let mut testing = login_app_server("lmstudio");
    server_mut(&mut testing).testing = Some(zeroth_app::app::ServerTest::default());
    let mut failed = login_app_server("lmstudio");
    server_mut(&mut failed).failure = Some("it went wrong".into());
    let mut token = login_app_server("lmstudio");
    server_mut(&mut token).token_for = Some(zeroth_app::app::TokenAsk {
        host: "h".into(),
        reason: "LM Studio at h wants an API token.".into(),
    });
    let mut bare = login_app_server("lmstudio");
    {
        let onboarding = bare.overlays.key_onboarding.as_mut().unwrap();
        onboarding.locals[0].description.clear();
        onboarding.locals[0].install_url.clear();
    }
    for (what, app) in [
        ("the address step", login_app_server("lmstudio")),
        ("a running test", testing),
        ("a failed test", failed),
        ("the token step", token),
        ("a server described in no words", bare),
    ] {
        let onboarding = app.overlays.key_onboarding.as_ref().expect("open");
        let lines = crate::ui::login_view::key_onboarding_lines(onboarding, 70, 200);
        assert_frame_hugs_content(what, &lines);
        let texts: Vec<String> = lines
            .iter()
            .map(|l| plain(l).trim_end().to_string())
            .collect();
        for pair in texts.windows(2) {
            assert!(
                !(pair[0].is_empty() && pair[1].is_empty()),
                "{what} stacked two blank rows: {texts:?}"
            );
        }
    }
}
