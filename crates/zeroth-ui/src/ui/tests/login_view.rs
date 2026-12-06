//! Inline `/login` onboarding coverage (`docs/providers/llm.md`).

use super::*;

/// Height of a bare key step: no description block above the field.
const KEY_STEP_HEIGHT: u16 = 7;

/// The line a list step's `❯` filter occupies: directly under the rule, with
/// the title on top and no heading. This is a claim about page shape, so it is
/// pinned in the test rather than the theme; the paint locates its own caret
/// within the page it just built (`view_prompt_row`).
const SEARCH_LINE: u16 = 1;

/// Where the key field lands when nothing sits between it and the title:
/// rule(0) title(1) gap(2) field(3). A described provider pushes this down,
/// which is why the seat is discovered instead of assumed.
const KEY_FIELD_LINE: u16 = 3;

use crate::ui::login_view::login_key_prompt;
use crate::ui::theme::{DEVICE_CURSOR_ROW, error_color, model_meta_color, model_selected_color};

/// Plain, right-trimmed text of a page.
fn page_rows(onboarding: &KeyOnboarding, width: u16) -> Vec<String> {
    crate::ui::login_view::key_onboarding_lines(onboarding, width, 200)
        .iter()
        .map(|line| plain(line).trim_end().to_string())
        .collect()
}

/// One page row containing `needle`, as a styled line.
fn row_with(onboarding: &KeyOnboarding, width: u16, needle: &str) -> Line<'static> {
    crate::ui::login_view::key_onboarding_lines(onboarding, width, 200)
        .into_iter()
        .find(|line| plain(line).contains(needle))
        .unwrap_or_else(|| panic!("nothing on the page says {needle:?}"))
}

/// Foreground colour of the first span of `line` holding `needle`.
fn ink_of(line: &Line, needle: &str) -> Option<ratatui::style::Color> {
    line.spans
        .iter()
        .find(|span| span.content.contains(needle))
        .and_then(|span| span.style.fg)
}

/// Every hyperlink target in the page, in order.
fn urls_in(lines: &[Line<'static>]) -> Vec<String> {
    lines
        .iter()
        .flat_map(|line| line.spans.iter())
        .filter_map(|span| zeroth_text::links::style_link(&span.style).map(|url| url.to_string()))
        .collect()
}

/// A page built at `height`, trimmed.
fn page_at_height(app: &App, width: u16, height: u16) -> Vec<String> {
    let onboarding = app.overlays.key_onboarding.as_ref().expect("open");
    crate::ui::login_view::key_onboarding_lines(onboarding, width, height)
        .iter()
        .map(|line| plain(line).trim_end().to_string())
        .collect()
}

/// The flow parked on the key step for the highlighted provider.
fn key_step_app() -> App {
    let mut app = login_app_provider();
    let onboarding = app.overlays.key_onboarding.as_mut().unwrap();
    onboarding.step = KeyStep::Key;
    onboarding.chosen = Some(0);
    app
}

/// The flow on a provider carrying both a description and a key page.
fn described_key_app() -> App {
    let mut app = App::new();
    app.open_key_onboarding(
        vec![ProviderChoice {
            id: "openrouter".into(),
            name: "OpenRouter".into(),
            env_var: "OPENROUTER_API_KEY".into(),
            configured: false,
            description: "One key for models from every major lab, billed from a single balance."
                .into(),
            key_url: "https://openrouter.ai/workspaces/default/keys".into(),
        }],
        Vec::new(),
        "~/.zeroth/.env",
    );
    let onboarding = app.overlays.key_onboarding.as_mut().unwrap();
    onboarding.step = KeyStep::Key;
    onboarding.chosen = Some(0);
    app
}

/// The `/login` provider list over seven synthetic entries.
fn seven_provider_app() -> App {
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

/// The `/login` flow on its local server list.
fn local_step_app() -> App {
    let mut app = login_app();
    app.overlays.key_onboarding.as_mut().unwrap().step = KeyStep::Local;
    app
}

/// The `/login` flow on `id`'s server page, nothing typed.
fn server_page_app(id: &str) -> App {
    let mut app = local_step_app();
    let onboarding = app.overlays.key_onboarding.as_mut().unwrap();
    onboarding.step = KeyStep::Server;
    onboarding.chosen_local = onboarding.locals.iter().position(|entry| entry.id == id);
    assert!(
        onboarding.chosen_local.is_some(),
        "no local server named {id:?}"
    );
    onboarding.server = Some(zeroth_app::app::ServerPage::default());
    app
}

/// Mutable access to the open server page.
fn page_mut(app: &mut App) -> &mut zeroth_app::app::ServerPage {
    app.overlays
        .key_onboarding
        .as_mut()
        .and_then(|onboarding| onboarding.server.as_mut())
        .expect("a server page should be open")
}

/// A keyless server whose address comes from its provider block.
fn fixed_host_choice() -> LocalChoice {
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

fn list_is_rule(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c == '─')
}

#[test]
fn logout_confirmation_names_the_connection_and_local_removal() {
    let mut app = login_app();
    app.open_connection_manager(vec![zeroth_app::app::ConnectionChoice {
        provider: "openrouter".into(),
        name: "OpenRouter".into(),
    }]);
    app.on_key(zeroth_model::input::KeyEvent::new(
        zeroth_model::input::KeyCode::Enter,
        zeroth_model::input::KeyModifiers::NONE,
    ));
    let page = page_at_height(&app, 90, 30).join("\n");
    for expected in ["OpenRouter", "Remove API key", "Cancel", "local"] {
        assert!(page.contains(expected), "missing {expected:?}: {page}");
    }
}

#[test]
fn model_rows_carry_marker_provider_tag_and_active_check() {
    // Selection sits on row 0; the active model is row 1.
    let picker = model_picker(three_models(), 0, "anthropic/claude-fable-5");
    let mut buf = buffer(60, 20);
    render_model_picker(buf.area, &mut buf, &picker);

    // y = 6: rule, title, subtitle, gap, search, gap; `→` under the `❯`.
    let first = row(&buf, 6, 60);
    assert!(
        first.starts_with("  → anthropic/claude-3-haiku"),
        "first model row: {first:?}"
    );
    assert!(first.contains("[openrouter]"), "provider tag: {first:?}");
    assert_eq!(
        buf[(2, 6)].fg,
        model_selected_color(),
        "the selection marker is cyan"
    );
    assert!(
        row(&buf, 7, 60).contains('✓'),
        "the active model should carry a check"
    );
}

#[test]
fn partial_counter_mentions_more_providers_loading() {
    // One provider answered, one is still in flight.
    let mut picker = model_picker(three_models(), 0, "x");
    picker.pending = 1;
    let mut buf = buffer(60, 13);
    render_model_picker(buf.area, &mut buf, &picker);
    let counter = row(&buf, 9, 60);
    assert!(counter.contains("(1/3)"), "{counter:?}");
    assert!(counter.contains("loading more"), "{counter:?}");
}

#[test]
fn failed_provider_gets_a_note_and_a_reason() {
    let mut picker = model_picker(three_models(), 0, "x");
    picker.errors.push(ModelFetchError {
        provider: "Agent Zero API".into(),
        message: "HTTP 401".into(),
    });

    // Search by content, not row number: the reason row below the list is
    // bottom-anchored, so an index would pin layout rather than behaviour.
    let lines = crate::ui::model_view::model_view_lines(&picker, 60, 200);
    let note = lines
        .iter()
        .map(plain)
        .find(|line| line.contains("unavailable"))
        .expect("the counter should carry a failure note");
    assert!(note.contains("Agent Zero API"), "{note:?}");
    let all = lines.iter().map(plain).collect::<Vec<_>>().join("\n");
    assert!(
        all.contains("HTTP 401"),
        "the reason belongs below the note: {all}"
    );
}

#[test]
fn all_failed_picker_lists_one_red_row_per_provider() {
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

    // Collapsed chrome is 4 rows, plus two error rows.
    let mut buf = buffer(60, 6);
    render_model_picker(buf.area, &mut buf, &picker);
    let first = row(&buf, 3, 60);
    let second = row(&buf, 4, 60);
    assert!(first.contains("OpenRouter"), "{first:?}");
    assert!(first.contains("HTTP 500"), "{first:?}");
    assert!(second.contains("Agent Zero API"), "{second:?}");
    assert_eq!(buf[(2, 3)].fg, error_color(), "error rows are red");
}

#[test]
fn provider_step_marks_configured_choices_without_env_vars() {
    let app = login_app_provider();
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();

    // rule(0) ❯(1) gap(2) rows(3,4) counter(5) gap(6) path(7) nav(8) rule(9)
    let mut buf = buffer(60, 10);
    render_key_onboarding(buf.area, &mut buf, onboarding);
    assert!(row(&buf, 0, 60).starts_with('─'), "top rule");
    assert!(
        row(&buf, SEARCH_LINE, 60).contains('❯'),
        "the filter sits straight under the rule"
    );

    // The selected provider row: marker, name, status — nothing more. The
    // env var appears in the hint and save toast, not on every row.
    let first = row(&buf, 3, 60);
    assert!(first.starts_with("  → OpenRouter"), "{first:?}");
    assert!(
        !first.contains('[') && !first.contains("OPENROUTER_API_KEY"),
        "the env var should not ride the row: {first:?}"
    );
    assert!(first.contains("✔ configured"), "{first:?}");
    let second = row(&buf, 4, 60);
    assert!(second.contains("◯ unconfigured"), "{second:?}");

    assert!(
        row(&buf, 7, 60).contains("Keys are saved to ~/.zeroth/.env"),
        "hint row: {:?}",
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
fn key_step_masks_the_entered_secret() {
    let mut app = key_step_app();
    app.overlays.key_onboarding.as_mut().unwrap().key_input = "sk-secret-1234".into();
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    assert_eq!(onboarding.step, KeyStep::Key);

    let mut buf = buffer(60, KEY_STEP_HEIGHT);
    render_key_onboarding(buf.area, &mut buf, onboarding);
    assert!(
        row(&buf, 1, 60).contains("Enter your OpenRouter API key"),
        "the title names the provider"
    );
    assert!(
        painted_title_wears_the_dress(&buf, 1),
        "titles should wear the theme gradient"
    );
    let field = row(&buf, KEY_FIELD_LINE, 60);
    assert!(field.contains('•'), "the field should mask: {field:?}");
    assert!(
        !field.contains("sk-secret"),
        "plaintext leaked into the field: {field:?}"
    );
}

#[test]
fn key_prompt_never_doubles_the_word_api() {
    assert_eq!(
        login_key_prompt("Agent Zero API"),
        "Enter your Agent Zero API key",
        "a name ending in API needs no second one"
    );
    assert_eq!(
        login_key_prompt("OpenRouter"),
        "Enter your OpenRouter API key",
        "ordinary names take the API key suffix"
    );
}

#[test]
fn empty_key_field_shows_its_placeholder() {
    let app = key_step_app();
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    let mut buf = buffer(60, KEY_STEP_HEIGHT);
    render_key_onboarding(buf.area, &mut buf, onboarding);
    assert!(row(&buf, KEY_FIELD_LINE, 60).contains("paste your API key"));
}

#[test]
fn live_render_swaps_in_open_onboarding() {
    let app = login_app_provider();
    // Natural height, as the boundary paints it: the flow is bottom-pinned
    // and the strip above owns any slack.
    let height = key_onboarding_height(&app, 60, 40).unwrap();
    let mut buf = buffer(60, height);
    render_live(buf.area, &mut buf, &app);
    assert!(row(&buf, 0, 60).starts_with('─'), "top rule");
    assert!(row(&buf, SEARCH_LINE, 60).contains('❯'), "filter line");
    assert!(row(&buf, 3, 60).contains("OpenRouter"), "provider row");
}

#[test]
fn caret_moves_from_filter_to_masked_key() {
    let mut app = login_app_provider();
    app.overlays.key_onboarding.as_mut().unwrap().query = "tog".into();
    let area = Rect::new(0, 0, 60, key_onboarding_height(&app, 60, 40).unwrap());
    assert_eq!(
        cursor_position(area, &app),
        (7, SEARCH_LINE),
        "indent(2) + `❯ `(2) + `tog`(3)"
    );

    {
        let onboarding = app.overlays.key_onboarding.as_mut().unwrap();
        onboarding.step = KeyStep::Key;
        onboarding.chosen = Some(0);
        onboarding.key_input = "abcd".into();
    }
    let area = Rect::new(0, 0, 60, key_onboarding_height(&app, 60, 40).unwrap());
    assert_eq!(
        cursor_position(area, &app),
        (8, KEY_FIELD_LINE),
        "indent(2) + `❯ `(2) + four mask glyphs"
    );
}

#[test]
fn model_picker_points_at_login_when_no_provider_is_configured() {
    let mut app = App::new();
    app.open_model_picker("x");
    app.set_models_needs_login();
    let picker = app.overlays.model_picker.as_ref().unwrap();
    let mut buf = buffer(60, 12);
    render_model_picker(buf.area, &mut buf, picker);

    let list = row(&buf, 6, 60);
    assert!(list.contains("run /login"), "{list:?}");
    assert_eq!(
        buf[(2, 6)].fg,
        model_selected_color(),
        "the hint should be cyan, not an error"
    );
    let page = (0..12)
        .map(|y| row(&buf, y, 60))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!page.contains("(1/"), "no counter: {page}");
    assert!(!page.contains("Model Name"), "no model name line: {page}");
}

#[test]
fn unmatched_provider_filter_collapses_to_placeholder_and_hint() {
    // The blank counter collapses into the single gap that carries the
    // placeholder down to the hint, mirroring the `/model` picker.
    let mut app = login_app_provider();
    app.overlays.key_onboarding.as_mut().expect("open").query = "zzz".to_string();
    let onboarding = app.overlays.key_onboarding.as_ref().expect("open");
    let texts = page_rows(onboarding, 78);

    assert_eq!(
        texts.len(),
        8,
        "the collapsed page is eight rows: {texts:?}"
    );
    assert!(list_is_rule(&texts[0]), "{texts:?}");
    assert!(texts[1].contains('❯'), "{texts:?}");
    assert_eq!(texts[2], "", "{texts:?}");
    assert!(texts[3].contains("No matching providers"), "{texts:?}");
    assert_eq!(texts[4], "", "exactly one gap under the placeholder");
    assert!(texts[5].contains("Keys are saved"), "{texts:?}");
    assert!(texts[6].contains("esc back"), "{texts:?}");
    assert!(list_is_rule(&texts[7]), "{texts:?}");
}

#[test]
fn no_login_page_ever_stacks_blank_rows() {
    let mut app = login_app_provider();
    for query in ["", "open", "zzz"] {
        app.overlays.key_onboarding.as_mut().expect("open").query = query.to_string();
        let onboarding = app.overlays.key_onboarding.as_ref().expect("open");
        let texts = page_rows(onboarding, 78);
        for window in texts.windows(2) {
            assert!(
                !(window[0].is_empty() && window[1].is_empty()),
                "query {query:?} produced two blank rows in a row: {texts:?}"
            );
        }
    }
}

#[test]
fn env_path_hint_wraps_on_narrow_terminals() {
    // The path is the tail of "Keys are saved to {path}", so a narrow screen
    // used to lose it. The row sits under the search line, so wrapping it
    // moves nothing above.
    let mut app = login_app_provider();
    let onboarding = app.overlays.key_onboarding.as_mut().unwrap();
    onboarding.env_path = "~/.config/zeroth/deeply/nested/credentials.env".into();
    let lines = crate::ui::login_view::key_onboarding_lines(onboarding, 40, 200);
    for line in &lines {
        assert!(
            crate::ui::wrap::cols(plain(line).trim_end()) <= 40,
            "a row exceeded the width: {:?}",
            plain(line)
        );
    }
    // A path is a single long token, so the wrap hard-breaks it. Dropping
    // spaces reassembles the pieces wherever the break landed.
    let joined = lines
        .iter()
        .map(plain)
        .collect::<Vec<_>>()
        .join("")
        .replace(' ', "");
    assert!(
        joined.contains("credentials.env"),
        "the path's tail disappeared: {lines:#?}"
    );
}

#[test]
fn provider_name_cut_at_the_width_ends_with_an_ellipsis() {
    let mut app = login_app_provider();
    let onboarding = app.overlays.key_onboarding.as_mut().unwrap();
    onboarding.providers[0].name = "An Extremely Long Provider Display Name".into();
    let lines = crate::ui::login_view::key_onboarding_lines(onboarding, 30, 200);

    // 38 columns of name in a 30-column row: the marker and check keep their
    // seats, and the name shows where it was cut.
    let line = lines
        .iter()
        .map(plain)
        .find(|text| text.contains("An E"))
        .expect("the provider row");
    assert!(line.contains('…'), "the cut should be marked: {line:?}");
    assert!(
        crate::ui::wrap::cols(line.trim_end()) <= 30,
        "the row should still fit: {line:?}"
    );
}

#[test]
fn method_root_is_a_titled_question_without_a_filter() {
    // A title, a gap, the ways in with the usual `→` inset, a gap, the hint.
    // No `❯` filter: a handful of rows is a question, not a search list.
    let app = login_app();
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    let lines = crate::ui::login_view::key_onboarding_lines(onboarding, 70, 200);
    let texts: Vec<String> = lines
        .iter()
        .map(|line| plain(line).trim_end().to_string())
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
fn method_root_hides_the_caret_like_any_question() {
    let app = login_app();
    assert!(!cursor_visible(&app), "a question is not a text field");
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    let rows = crate::ui::login_view::key_onboarding_lines(onboarding, 70, 200).len() as u16;
    let (_, y) = cursor_position(Rect::new(0, 0, 70, rows), &app);
    assert_eq!(
        y, DEVICE_CURSOR_ROW,
        "the hidden caret belongs on the title"
    );
}

#[test]
fn tiny_terminal_keeps_the_root_question_and_caret_on_its_title() {
    // A terminal too short sheds rows like the compact pages do (rules, rows
    // down to the highlight, hint) but never the title, which names what the
    // rows answer. Without the top rule the title becomes row zero, and the
    // hidden caret follows it instead of landing on an answer.
    let app = login_app();
    for height in 1..=12_u16 {
        let texts = page_at_height(&app, 70, height);
        assert!(texts.len() <= usize::from(height), "{height}: {texts:#?}");
        let title = texts
            .iter()
            .position(|text| text == "  Select login method")
            .unwrap_or_else(|| panic!("{height}: the title should survive: {texts:#?}"));
        if height >= 2 {
            assert!(
                texts
                    .iter()
                    .any(|text| text == "  → Sign in with an API key"),
                "{height}: the highlighted way in should survive: {texts:#?}"
            );
        }
        let area = Rect::new(0, 0, 70, u16::try_from(texts.len()).expect("row count"));
        let (_, y) = cursor_position(area, &app);
        assert_eq!(
            usize::from(y),
            title,
            "{height}: caret on the title: {texts:#?}"
        );
    }
}

#[test]
fn short_terminal_keeps_both_ways_in_without_flowing() {
    // On seven rows the title and gaps yield before a method row does, and the
    // whole page still fits — nothing scrolls into the flow.
    let app = login_app();
    for height in 1..=12_u16 {
        let texts = page_at_height(&app, 70, height);
        assert!(texts.len() <= usize::from(height), "{height}: {texts:#?}");
        if height >= 2 {
            assert!(
                texts
                    .iter()
                    .any(|text| text == "  → Sign in with an API key"),
                "{height}: the highlighted row should survive: {texts:#?}"
            );
        }
        assert!(
            crate::ui::view_flow(&app, 70, height, 1000).is_none(),
            "{height}: the page should not flow"
        );
    }
    let seven = page_at_height(&app, 70, 7);
    for way in ["an API key", "a local model"] {
        assert!(
            seven
                .iter()
                .any(|text| text.ends_with(&format!("Sign in with {way}"))),
            "seven rows should keep both ways in: {seven:#?}"
        );
    }
}

#[test]
fn countdown_pads_seconds_but_not_minutes() {
    use crate::ui::login_view::countdown;
    use std::time::Duration;
    assert_eq!(countdown(Duration::from_secs(851)), "14:11");
    assert_eq!(countdown(Duration::from_secs(65)), "1:05");
    assert_eq!(countdown(Duration::from_secs(9)), "0:09");
}

#[test]
fn provider_row_states_whether_its_key_is_configured() {
    // Previously a bare row meant "no key yet", a fact readable only from the
    // absence of a check. Both states are now spelled out, so the list answers
    // "which of these can I use?" at a glance.
    //
    // Only the ✔ takes the colour: it is the mark worth finding down a list,
    // and it wears the same green as the `/model` picker's check. The word
    // beside it is a plain fact and stays dim, keeping the list a column of
    // statuses rather than a column of alerts.
    use crate::ui::theme::{
        LOGIN_CONFIGURED_LABEL, LOGIN_CONFIGURED_MARK, LOGIN_UNCONFIGURED_LABEL,
        LOGIN_UNCONFIGURED_MARK, model_active_color,
    };
    let app = login_app_provider();
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();

    let keyed = row_with(onboarding, 60, "OpenRouter");
    assert_eq!(
        plain(&keyed).trim_end(),
        format!("  → OpenRouter · {LOGIN_CONFIGURED_MARK}{LOGIN_CONFIGURED_LABEL}")
    );
    assert_eq!(
        ink_of(&keyed, LOGIN_CONFIGURED_MARK),
        Some(model_active_color()),
        "the check should be green"
    );
    assert_eq!(
        ink_of(&keyed, LOGIN_CONFIGURED_LABEL),
        Some(model_meta_color()),
        "the label should stay dim"
    );

    let bare = row_with(onboarding, 60, "Together AI");
    assert_eq!(
        plain(&bare).trim_end(),
        format!("    Together AI · {LOGIN_UNCONFIGURED_MARK}{LOGIN_UNCONFIGURED_LABEL}")
    );
    // A row without a key has nothing to find: both the circle and its label
    // stay dim, leaving green as the only thing that stands out.
    assert_eq!(
        ink_of(&bare, LOGIN_UNCONFIGURED_MARK),
        Some(model_meta_color())
    );
    assert_eq!(
        ink_of(&bare, LOGIN_UNCONFIGURED_LABEL),
        Some(model_meta_color())
    );
}

#[test]
fn method_root_rows_have_no_configured_status() {
    // The two ways in are the question, not an answer: neither can be
    // configured, so neither wears a status.
    let app = login_app();
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    for name in ["Sign in with an API key", "Sign in with a local model"] {
        let text = plain(&row_with(onboarding, 70, name));
        assert!(!text.contains("configured"), "{text:?}");
    }
}

#[test]
fn key_step_explains_the_provider_and_links_its_key_page() {
    // "Enter your OpenRouter API key" tells an existing user nothing and a new
    // one even less — above all, not where the key comes from.
    let app = described_key_app();
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    let lines = crate::ui::login_view::key_onboarding_lines(onboarding, 70, 200);
    let text = lines.iter().map(plain).collect::<Vec<_>>().join("\n");
    assert!(
        text.contains("every major lab"),
        "description missing: {text}"
    );
    assert!(
        text.contains("Create a key at https://openrouter.ai/workspaces/default/keys"),
        "the key page is missing: {text}"
    );
    assert_eq!(
        urls_in(&lines),
        vec!["https://openrouter.ai/workspaces/default/keys".to_string()],
        "the URL should be a real hyperlink"
    );

    // The description sits between the title and the field, so the field stays
    // the last thing above the hint.
    let texts = page_rows(onboarding, 70);
    let title = texts.iter().position(|t| t.contains("Enter your")).unwrap();
    let about = texts.iter().position(|t| t.contains("major lab")).unwrap();
    let field = texts.iter().position(|t| t.contains('❯')).unwrap();
    assert!(title < about && about < field, "{texts:?}");
}

#[test]
fn narrow_key_page_wraps_description_and_link() {
    // Every part of the block must survive: a clipped description stops
    // mid-word, and a clipped URL becomes a dead link.
    let app = described_key_app();
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    let lines = crate::ui::login_view::key_onboarding_lines(onboarding, 40, 200);
    for line in &lines {
        assert!(
            crate::ui::wrap::cols(plain(line).trim_end()) <= 40,
            "a row exceeded the width: {:?}",
            plain(line)
        );
    }
    let joined = lines.iter().map(plain).collect::<Vec<_>>().join(" ");
    assert!(
        joined.contains("single balance."),
        "the description's tail disappeared: {joined}"
    );
    assert!(
        joined
            .replace(' ', "")
            .contains("openrouter.ai/workspaces/default/keys"),
        "the URL's tail disappeared: {joined}"
    );
    assert!(
        urls_in(&lines)
            .iter()
            .all(|url| url == "https://openrouter.ai/workspaces/default/keys"),
        "every URL fragment should open the whole page"
    );
}

#[test]
fn provider_with_no_description_keeps_the_bare_key_page() {
    // The block disappears whole — never as a blank band under the title.
    let app = key_step_app();
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    let texts = page_rows(onboarding, 70);
    assert_eq!(texts.len(), usize::from(KEY_STEP_HEIGHT), "{texts:?}");
    for window in texts.windows(2) {
        assert!(
            !(window[0].is_empty() && window[1].is_empty()),
            "blank rows stacked: {texts:?}"
        );
    }
}

#[test]
fn caret_follows_the_key_field_below_a_description() {
    // A description above the field makes the row non-constant, so the seat is
    // found in the painted page.
    let mut app = described_key_app();
    app.overlays.key_onboarding.as_mut().unwrap().key_input = "abcd".into();
    let area = Rect::new(0, 0, 70, key_onboarding_height(&app, 70, 40).unwrap());
    let (x, y) = cursor_position(area, &app);
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    let field = page_rows(onboarding, 70)
        .iter()
        .position(|text| text.contains('❯'))
        .unwrap() as u16;
    assert_eq!(y, field, "the caret should sit on the field row");
    assert_eq!(x, 8, "indent(2) + `❯ `(2) + four mask glyphs");
}

#[test]
fn short_terminal_keeps_the_provider_choices_visible() {
    // The whole provider page is 15 rows: seven providers, counter, env note,
    // hint. At 12 the filter and highlighted provider used to flow into
    // scrollback; now the counter and note yield, leaving three providers.
    let app = seven_provider_app();
    assert_eq!(page_at_height(&app, 70, 200).len(), 15, "the full page");

    let texts = page_at_height(&app, 70, 12);
    assert_eq!(texts.len(), 9, "{texts:#?}");
    assert!(list_is_rule(&texts[0]), "{texts:#?}");
    assert_eq!(texts[SEARCH_LINE as usize], "  ❯", "the filter: {texts:#?}");
    assert_eq!(texts[2], "", "{texts:#?}");
    assert!(texts[3].starts_with("  → Provider 0"), "{texts:#?}");
    assert!(texts[4].starts_with("    Provider 1"), "{texts:#?}");
    assert!(texts[5].starts_with("    Provider 2"), "{texts:#?}");
    assert_eq!(texts[6], "  ↓ 4 more below", "{texts:#?}");
    assert!(texts[7].contains("esc back"), "the hint: {texts:#?}");
    assert!(list_is_rule(&texts[8]), "{texts:#?}");
    assert!(
        !texts.iter().any(|text| text.contains("Keys are saved to")),
        "the env note should yield: {texts:#?}"
    );
    assert!(
        !texts.iter().any(|text| text.contains("(1/7)")),
        "the counter should yield: {texts:#?}"
    );
}

#[test]
fn compact_provider_window_follows_the_selection() {
    let mut app = seven_provider_app();
    app.overlays.key_onboarding.as_mut().expect("open").selected = 6;
    let texts = page_at_height(&app, 70, 12);
    assert_eq!(texts[2], "  ↑ 4 more above", "{texts:#?}");
    assert!(texts[5].starts_with("  → Provider 6"), "{texts:#?}");
    assert_eq!(texts[6], "", "nothing follows the last row: {texts:#?}");

    let whole = u16::try_from(page_at_height(&app, 70, 200).len()).expect("row count");
    let notes_env = |page: &[String]| page.iter().any(|text| text.contains("Keys are saved to"));
    assert!(
        notes_env(&page_at_height(&app, 70, whole)),
        "whole at natural height"
    );
    assert!(
        !notes_env(&page_at_height(&app, 70, whole - 1)),
        "one row short is compact"
    );
}

#[test]
fn caret_sits_on_the_compact_provider_filter() {
    let app = seven_provider_app();
    let height = key_onboarding_height(&app, 70, 12).expect("open");
    assert_eq!(height, 9, "the compact page");
    let area = Rect::new(0, 1, 70, height);
    let (_, y) = cursor_position(area, &app);
    assert_eq!(y, 1 + SEARCH_LINE, "caret on the filter line");
    assert!(
        crate::ui::view_flow(&app, 70, 12, 1000).is_none(),
        "the compact page should not flow"
    );
}

#[test]
fn tiny_terminal_keeps_the_login_filter_line() {
    let app = login_app_provider();
    assert_sheds_to_its_search_line(
        |height| page_at_height(&app, 70, height),
        "",
        "→ OpenRouter",
        "enter select",
    );
    for height in 1..=10 {
        assert_caret_on_search_line(&app, &page_at_height(&app, 70, height), 70, "");
    }

    let app = seven_provider_app();
    assert_sheds_to_its_search_line(
        |height| page_at_height(&app, 70, height),
        "",
        "→ Provider 0",
        "esc back",
    );
    for height in 1..=10 {
        assert_caret_on_search_line(&app, &page_at_height(&app, 70, height), 70, "");
    }

    let mut app = seven_provider_app();
    app.overlays.key_onboarding.as_mut().expect("open").query = "zzz".to_string();
    assert_sheds_to_its_search_line(
        |height| page_at_height(&app, 70, height),
        "zzz",
        "No matching providers",
        "esc back",
    );
}

#[test]
fn key_field_caret_follows_the_bottom_anchor() {
    // The key step has no ladder: its field already sits at the foot, which
    // the anchor keeps. A terminal shorter than the page skips rows from the
    // top, and the caret must land on the painted field, not its page row
    // (docs/ui/view-flow.md).
    let app = described_key_app();
    let onboarding = app.overlays.key_onboarding.as_ref().expect("open");
    let page = page_rows(onboarding, 70);
    let field = page
        .iter()
        .position(|text| text.trim_start().starts_with('❯'))
        .expect("the field");
    let height = u16::try_from(page.len() - 2).expect("row count");
    let (_, y) = cursor_position(Rect::new(0, 0, 70, height), &app);
    assert_eq!(
        usize::from(y),
        field - 2,
        "two rows should be skipped: {page:#?}"
    );
}

#[test]
fn local_list_names_each_server_and_its_state() {
    use crate::ui::theme::{
        LOGIN_CONFIGURED_LABEL, LOGIN_CONFIGURED_MARK, LOGIN_UNCONFIGURED_LABEL,
        LOGIN_UNCONFIGURED_MARK,
    };
    let app = local_step_app();
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    let texts = page_rows(onboarding, 70);

    assert!(texts[1].contains('❯'), "filter first: {texts:?}");
    assert_eq!(
        texts[3],
        format!("  → LM Studio · {LOGIN_UNCONFIGURED_MARK}{LOGIN_UNCONFIGURED_LABEL}")
    );
    assert_eq!(
        texts[4],
        format!("    Ollama · {LOGIN_CONFIGURED_MARK}{LOGIN_CONFIGURED_LABEL}")
    );
    assert!(texts.iter().any(|text| text.trim() == "(1/2)"), "{texts:?}");
    let hint = texts.iter().rev().nth(1).unwrap();
    assert!(
        hint.contains("enter connect") && hint.contains("esc back"),
        "{hint:?}"
    );
    assert!(
        !texts
            .iter()
            .any(|text| text.contains("Sign in with a local model")),
        "no heading should repeat the root row: {texts:?}"
    );
    assert_frame_hugs_content(
        "the local list",
        &crate::ui::login_view::key_onboarding_lines(onboarding, 70, 200),
    );
}

#[test]
fn local_filter_with_no_match_says_so() {
    let mut app = local_step_app();
    app.overlays.key_onboarding.as_mut().unwrap().query = "zzz".into();
    let texts = page_rows(app.overlays.key_onboarding.as_ref().unwrap(), 70);
    assert!(
        texts
            .iter()
            .any(|text| text.contains("No matching servers")),
        "{texts:?}"
    );
}

#[test]
fn server_page_asks_for_address_and_offers_the_current_one() {
    let app = server_page_app("lmstudio");
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    let lines = crate::ui::login_view::key_onboarding_lines(onboarding, 70, 200);
    let texts = page_rows(onboarding, 70);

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
        urls_in(&lines),
        vec!["https://lmstudio.ai/download".to_string()]
    );

    // The empty field offers the address in force in dim ink — what a bare
    // Enter tests.
    let field = row_with(onboarding, 70, "❯");
    assert_eq!(plain(&field).trim_end(), "  ❯ http://127.0.0.1:1234");
    assert_eq!(
        ink_of(&field, "http://127.0.0.1:1234"),
        Some(model_meta_color())
    );
    let hint = texts.iter().rev().nth(1).unwrap();
    assert_eq!(hint.trim(), "Enter to test and save · Esc to go back");
    let about = texts
        .iter()
        .position(|text| text.contains("LM Studio on"))
        .unwrap();
    let at = texts.iter().position(|text| text.contains('❯')).unwrap();
    assert!(1 < about && about < at, "{texts:?}");
}

#[test]
fn typed_address_is_shown_as_typed() {
    // A URL typed blind gets typed wrong: no mask, just the field's own ink.
    let mut app = server_page_app("lmstudio");
    page_mut(&mut app).address = "gpu-box:1234".into();
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    let field = row_with(onboarding, 70, "❯");
    assert_eq!(plain(&field).trim_end(), "  ❯ gpu-box:1234");
    assert_ne!(
        ink_of(&field, "gpu-box:1234"),
        Some(model_meta_color()),
        "a typed address is not a placeholder"
    );
}

#[test]
fn running_connection_test_reports_under_the_field() {
    let mut app = server_page_app("lmstudio");
    page_mut(&mut app).testing = Some(zeroth_app::app::ServerTest {
        host: "http://127.0.0.1:1234".into(),
        token: None,
    });
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    let texts = page_rows(onboarding, 70);
    let field = texts.iter().position(|text| text.contains('❯')).unwrap();
    assert_eq!(texts[field + 1], "", "{texts:?}");
    assert_eq!(
        texts[field + 2].trim(),
        "Testing the connection…",
        "{texts:?}"
    );
    let hint = texts.iter().rev().nth(1).unwrap();
    assert_eq!(hint.trim(), "Esc to stop the test");
    assert!(!cursor_visible(&app), "a waiting page takes no input");
}

#[test]
fn failed_test_reads_red_under_the_field() {
    let mut app = server_page_app("lmstudio");
    page_mut(&mut app).failure =
        Some("Nothing is answering at 127.0.0.1:1234 — is LM Studio's server running?".into());
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    let texts = page_rows(onboarding, 70);
    let field = texts.iter().position(|text| text.contains('❯')).unwrap();
    let failure = row_with(onboarding, 70, "Nothing is answering");

    // The reason wraps into word-sized spans; the first word carries the ink.
    assert_eq!(ink_of(&failure, "Nothing"), Some(error_color()));
    assert!(
        texts[field + 2].starts_with("  Nothing is answering"),
        "the failure belongs under the field: {texts:?}"
    );
    // Wrapped, never cut: the question at the end survives.
    let joined = page_rows(onboarding, 40).join(" ");
    assert!(joined.contains("running?"), "{joined}");
    let hint = texts.iter().rev().nth(1).unwrap();
    assert_eq!(hint.trim(), "Enter to test and save · Esc to go back");
    assert!(cursor_visible(&app), "the field still takes typing");
}

#[test]
fn token_step_asks_for_a_masked_token() {
    let mut app = server_page_app("lmstudio");
    page_mut(&mut app).token_for = Some(zeroth_app::app::TokenAsk {
        host: "gpu-box:1234".into(),
        reason: "LM Studio at gpu-box:1234 wants an API token.".into(),
    });
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    let texts = page_rows(onboarding, 70);

    assert_eq!(
        texts[1].trim(),
        "Enter your LM Studio API token",
        "{texts:?}"
    );
    assert!(
        texts.iter().any(|text| text.contains("wants an API token")),
        "the server's ask is the page's subject: {texts:?}"
    );
    assert!(
        !texts.iter().any(|text| text.contains("Install it from")),
        "the install link belongs to the address step: {texts:?}"
    );
    let empty = row_with(onboarding, 70, "❯");
    assert!(plain(&empty).contains("paste the token, then press Enter"));

    page_mut(&mut app).token = "secret".into();
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    let field = plain(&row_with(onboarding, 70, "❯"));
    assert_eq!(field.trim_end(), "  ❯ ••••••", "masked field: {field:?}");
    assert!(!field.contains("secret"));
}

#[test]
fn server_with_a_fixed_address_shows_it_as_the_value() {
    let mut app = local_step_app();
    {
        let onboarding = app.overlays.key_onboarding.as_mut().unwrap();
        onboarding.locals.push(fixed_host_choice());
        onboarding.step = KeyStep::Server;
        onboarding.chosen_local = Some(2);
        onboarding.server = Some(zeroth_app::app::ServerPage::default());
    }
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    let field = row_with(onboarding, 70, "❯");
    assert_eq!(plain(&field).trim_end(), "  ❯ http://localhost:8000/v1");
    assert_ne!(
        ink_of(&field, "http://localhost:8000/v1"),
        Some(model_meta_color()),
        "a real address should not look like a placeholder"
    );
    let texts = page_rows(onboarding, 70);
    let hint = texts.iter().rev().nth(1).unwrap();
    assert_eq!(hint.trim(), "Enter to test · Esc to go back");
    assert!(!cursor_visible(&app), "nothing to type means no caret");
}

#[test]
fn caret_follows_typed_address_then_token() {
    let mut app = server_page_app("lmstudio");
    page_mut(&mut app).address = "gpu-box".into();
    let area = Rect::new(0, 0, 70, key_onboarding_height(&app, 70, 40).unwrap());
    let (x, y) = cursor_position(area, &app);
    let field = page_rows(app.overlays.key_onboarding.as_ref().unwrap(), 70)
        .iter()
        .position(|text| text.contains('❯'))
        .unwrap() as u16;
    assert_eq!(y, field, "caret on the field row");
    assert_eq!(x, 11, "indent(2) + `❯ `(2) + `gpu-box`(7)");
    assert!(cursor_visible(&app));

    {
        let page = page_mut(&mut app);
        page.token_for = Some(zeroth_app::app::TokenAsk {
            host: "gpu-box".into(),
            reason: "LM Studio at gpu-box:1234 wants an API token.".into(),
        });
        page.token = "abc".into();
    }
    let area = Rect::new(0, 0, 70, key_onboarding_height(&app, 70, 40).unwrap());
    let (x, _) = cursor_position(area, &app);
    assert_eq!(x, 7, "one mask glyph per token character");
}

#[test]
fn every_server_page_hugs_its_frame_and_never_stacks_blanks() {
    let mut testing = server_page_app("lmstudio");
    page_mut(&mut testing).testing = Some(zeroth_app::app::ServerTest::default());
    let mut failed = server_page_app("lmstudio");
    page_mut(&mut failed).failure = Some("it went wrong".into());
    let mut token = server_page_app("lmstudio");
    page_mut(&mut token).token_for = Some(zeroth_app::app::TokenAsk {
        host: "h".into(),
        reason: "LM Studio at h wants an API token.".into(),
    });
    let mut bare = server_page_app("lmstudio");
    {
        let onboarding = bare.overlays.key_onboarding.as_mut().unwrap();
        onboarding.locals[0].description.clear();
        onboarding.locals[0].install_url.clear();
    }

    for (what, app) in [
        ("the address step", server_page_app("lmstudio")),
        ("a running test", testing),
        ("a failed test", failed),
        ("the token step", token),
        ("a server with no description", bare),
    ] {
        let onboarding = app.overlays.key_onboarding.as_ref().expect("open");
        let lines = crate::ui::login_view::key_onboarding_lines(onboarding, 70, 200);
        assert_frame_hugs_content(what, &lines);
        let texts: Vec<String> = lines
            .iter()
            .map(|line| plain(line).trim_end().to_string())
            .collect();
        for window in texts.windows(2) {
            assert!(
                !(window[0].is_empty() && window[1].is_empty()),
                "{what} stacked two blank rows: {texts:?}"
            );
        }
    }
}
