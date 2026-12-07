//! Inline API-key onboarding behind `/login` (`docs/providers/llm.md`).

use super::*;
use zeroth_model::catalog::Verdict;

/// The onboarding page, which every test here expects to be open.
fn onboarding(app: &App) -> &KeyOnboarding {
    app.overlays
        .key_onboarding
        .as_ref()
        .expect("the onboarding page is open")
}

/// One stored `(variable, value)` pair.
fn pair(name: &str, value: &str) -> (String, String) {
    (name.to_owned(), value.to_owned())
}

/// What was typed into the server page, as the connection test will carry it.
fn wanted_test(host: &str, token: Option<&str>) -> ServerTest {
    ServerTest {
        host: host.to_owned(),
        token: token.map(ToOwned::to_owned),
    }
}

/// Press Enter on the server page and check that it started a test of `host`
/// with `token`; the posted test is also what the page remembers as running.
fn press_enter_to_test(
    app: &mut App,
    provider: &str,
    host: &str,
    token: Option<&str>,
) -> ServerTest {
    let expected = wanted_test(host, token);
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::TestLocalServer {
            provider: provider.to_owned(),
            test: expected.clone(),
        }
    );
    assert_eq!(server_page(app).testing.as_ref(), Some(&expected));
    expected
}

/// A save record for LM Studio with `env` to store and `models` listed.
fn lm_studio_save(env: Vec<(String, String)>, models: usize) -> ServerSave {
    ServerSave {
        provider: "lmstudio".into(),
        name: "LM Studio".into(),
        env,
        models,
    }
}

#[test]
fn login_root_offers_connection_management() {
    assert!(
        onboarding(&login_app())
            .method_labels()
            .contains(&"Manage connections / sign out")
    );
}

#[test]
fn slash_logout_opens_the_shared_connection_manager() {
    let mut app = App::new();
    type_chars(&mut app, "/logout");
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::OpenLogout);
}

#[test]
fn logout_requires_confirmation() {
    let mut app = login_app();
    app.open_connection_manager(vec![ConnectionChoice {
        provider: "openrouter".into(),
        name: "OpenRouter".into(),
    }]);
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::None);

    let page = onboarding(&app);
    assert_eq!(page.step, KeyStep::ConfirmLogout);
    assert_eq!(
        page.logout_choice()
            .expect("a choice to confirm")
            .action_label(),
        "Remove API key"
    );

    // Enter on the confirmation as it opens cancels: the safe choice is
    // focused first.
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::None,
        "Cancel is the default"
    );
    assert_eq!(onboarding(&app).step, KeyStep::Connections);

    // Re-open the confirmation, move down to the destructive choice, confirm.
    app.on_key(key(KeyCode::Enter));
    app.on_key(key(KeyCode::Down));
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::LogoutProvider("openrouter".into())
    );
    // Closing is the boundary's job once the save succeeds.
    assert!(app.overlays.key_onboarding.is_some());
}

#[test]
fn enter_on_use_a_local_model_opens_the_local_server_list() {
    let mut app = login_app();
    app.on_key(key(KeyCode::Down)); // "Sign in with a local model"
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::None);

    let page = onboarding(&app);
    assert_eq!(page.step, KeyStep::Local);
    let listed: Vec<&str> = page
        .local_matches()
        .iter()
        .map(|l| l.name.as_str())
        .collect();
    assert_eq!(listed, ["LM Studio", "Ollama", "vLLM"]);
}

#[test]
fn the_local_list_filters_and_steps_back_to_the_root() {
    let mut app = local_app();
    type_chars(&mut app, "olla");
    assert_eq!(onboarding(&app).local_matches().len(), 1);
    assert_eq!(onboarding(&app).highlighted_local().unwrap().id, "ollama");

    // The first Esc drops the filter and nothing else; the second leaves the
    // list for the root — never out of the flow.
    assert_eq!(app.on_key(key(KeyCode::Esc)), Action::None);
    assert_eq!(onboarding(&app).local_matches().len(), 3);
    assert_eq!(app.on_key(key(KeyCode::Esc)), Action::None);
    assert_eq!(onboarding(&app).step, KeyStep::Method);
}

/// Move the highlight down `rows` times from the top of the local list.
fn choose_local_server(app: &mut App, rows: usize) {
    for _ in 0..rows {
        app.on_key(key(KeyCode::Down));
    }
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::None);
}

#[test]
fn opening_a_chosen_local_server_shows_an_empty_address_field() {
    let mut app = local_app();
    choose_local_server(&mut app, 1); // Ollama

    let flow = onboarding(&app);
    assert_eq!(flow.step, KeyStep::Server);
    assert_eq!(flow.chosen_local().unwrap().id, "ollama");

    let shown = server_page(&app);
    assert!(shown.address.is_empty(), "the field opens empty");
    assert!(shown.testing.is_none() && shown.failure.is_none());
    assert!(!shown.asks_for_token());
}

#[test]
fn an_empty_address_tests_the_one_in_force() {
    // With the field showing the server in force — the environment variable
    // if set, otherwise the address in the file — Enter alone re-tests it.
    let mut app = server_app("ollama");
    press_enter_to_test(&mut app, "ollama", "gpu-box:11434", None);

    let mut app = server_app("lmstudio");
    press_enter_to_test(&mut app, "lmstudio", "http://127.0.0.1:1234", None);
}

#[test]
fn a_typed_address_is_tested_as_typed() {
    // The address grammar is the config's, so a bare `localhost:4321` counts
    // as a server (docs/providers/local-models.md), and the field keeps the trimmed
    // input.
    let mut app = server_app("lmstudio");
    type_chars(&mut app, " localhost:4321 ");
    press_enter_to_test(&mut app, "lmstudio", "localhost:4321", None);
}

#[test]
fn a_passed_test_closes_the_flow_and_saves_the_address() {
    let mut app = server_app("lmstudio");
    type_chars(&mut app, "localhost:4321");
    let test = press_enter_to_test(&mut app, "lmstudio", "localhost:4321", None);

    let saved = app.finish_server_test(&test, Verdict::Passed(3));
    assert_eq!(
        saved,
        Some(lm_studio_save(
            vec![pair("LMSTUDIO_HOST", "localhost:4321")],
            3
        ))
    );
    assert!(
        app.overlays.key_onboarding.is_none(),
        "a passed test closes the flow"
    );
}

#[test]
fn a_failed_test_keeps_the_page_and_says_why() {
    let mut app = server_app("lmstudio");
    type_chars(&mut app, "localhost:4321");
    let test = press_enter_to_test(&mut app, "lmstudio", "localhost:4321", None);
    let reason = "Nothing is answering at localhost:4321 — is LM Studio's server running?";

    assert_eq!(
        app.finish_server_test(&test, Verdict::Failed(reason.into())),
        None,
        "nothing is saved"
    );
    let shown = server_page(&app);
    assert_eq!(shown.failure.as_deref(), Some(reason));
    assert!(shown.testing.is_none());
    assert_eq!(shown.address, "localhost:4321", "the address stays to fix");

    // The reason described the old address, so editing the address clears it.
    app.on_key(key(KeyCode::Backspace));
    let shown = server_page(&app);
    assert_eq!(shown.failure, None);
    assert_eq!(shown.address, "localhost:432");
}

/// Backspace away a whole address, one key per character.
fn clear_address(app: &mut App, address: &str) {
    for _ in 0..address.len() {
        app.on_key(key(KeyCode::Backspace));
    }
}

#[test]
fn an_answer_to_a_test_no_longer_running_is_dropped() {
    let mut app = server_app("lmstudio");
    type_chars(&mut app, "first:1234");
    let first = press_enter_to_test(&mut app, "lmstudio", "first:1234", None);

    // Esc cancels the test but leaves the page open…
    assert_eq!(app.on_key(key(KeyCode::Esc)), Action::CancelServerTest);
    assert_eq!(onboarding(&app).step, KeyStep::Server);
    assert!(server_page(&app).testing.is_none());

    // …so a late answer for the cancelled test saves nothing.
    assert_eq!(app.finish_server_test(&first, Verdict::Passed(1)), None);
    assert!(
        app.overlays.key_onboarding.is_some(),
        "a dropped answer saves nothing"
    );

    // Retry with another address: the old test's answer must not land on the
    // new test either.
    clear_address(&mut app, "first:1234");
    type_chars(&mut app, "second:1234");
    let second = press_enter_to_test(&mut app, "lmstudio", "second:1234", None);
    assert_eq!(
        app.finish_server_test(&first, Verdict::Failed("old".into())),
        None
    );
    let shown = server_page(&app);
    assert_eq!(shown.testing.as_ref(), Some(&second));
    assert_eq!(shown.failure, None);
}

#[test]
fn the_field_waits_while_its_test_runs() {
    let mut app = server_app("lmstudio");
    press_enter_to_test(&mut app, "lmstudio", "http://127.0.0.1:1234", None);

    // Typing, Backspace, another Enter and a paste all do nothing meanwhile.
    type_chars(&mut app, "x");
    app.on_key(key(KeyCode::Backspace));
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::None);
    app.paste_into_key_onboarding("gpu-box:1234");
    let shown = server_page(&app);
    assert!(shown.address.is_empty());
    assert!(shown.testing.is_some());
}

#[test]
fn ctrl_c_while_a_test_runs_closes_the_flow_and_stops_it() {
    let mut app = server_app("lmstudio");
    press_enter_to_test(&mut app, "lmstudio", "http://127.0.0.1:1234", None);
    assert_eq!(app.on_key(ctrl('c')), Action::CancelServerTest);
    assert!(app.overlays.key_onboarding.is_none());
}

#[test]
fn esc_on_the_address_steps_back_to_the_local_list() {
    let mut app = server_app("ollama");
    type_chars(&mut app, "half-typed");
    assert_eq!(app.on_key(key(KeyCode::Esc)), Action::None);

    let flow = onboarding(&app);
    assert_eq!(flow.step, KeyStep::Local);
    assert!(flow.server.is_none(), "the page and its draft go");
    assert!(flow.chosen_local.is_none());
}

#[test]
fn a_pasted_address_keeps_its_punctuation_and_loses_its_newline() {
    let mut app = server_app("ollama");
    app.paste_into_key_onboarding("http://192.168.1.5:11434/\n");
    assert_eq!(server_page(&app).address, "http://192.168.1.5:11434/");
}

#[test]
fn an_unauthorized_answer_asks_for_a_token_for_the_same_address() {
    // LM Studio's "Require Authentication" mode: the server answers, and the
    // page asks for the token instead of reporting a failure.
    let mut app = server_app("lmstudio");
    type_chars(&mut app, "gpu-box");
    let test = press_enter_to_test(&mut app, "lmstudio", "gpu-box", None);
    let reason = "LM Studio at gpu-box:1234 wants an API token.";
    assert_eq!(
        app.finish_server_test(&test, Verdict::Unauthorized(reason.into())),
        None
    );

    let shown = server_page(&app);
    assert!(shown.asks_for_token());
    assert_eq!(
        shown.token_for,
        Some(TokenAsk {
            host: "gpu-box".into(),
            reason: reason.into(),
        })
    );
    assert_eq!(shown.failure, None, "a request for a token is no failure");

    // An empty token is not worth testing.
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::None);

    type_chars(&mut app, "sk-lm-1");
    let with_token = press_enter_to_test(&mut app, "lmstudio", "gpu-box", Some("sk-lm-1"));
    let saved = app
        .finish_server_test(&with_token, Verdict::Passed(2))
        .expect("saved");
    assert_eq!(
        saved.env,
        vec![
            pair("LMSTUDIO_HOST", "gpu-box"),
            pair("LM_API_TOKEN", "sk-lm-1"),
        ]
    );
    assert!(app.overlays.key_onboarding.is_none());
}

#[test]
fn a_refused_token_says_so_on_the_token_page() {
    let mut app = server_app("lmstudio");
    let test = press_enter_to_test(&mut app, "lmstudio", "http://127.0.0.1:1234", None);
    let reason = "LM Studio at 127.0.0.1:1234 wants an API token.";
    app.finish_server_test(&test, Verdict::Unauthorized(reason.into()));

    type_chars(&mut app, "wrong");
    let tried = press_enter_to_test(&mut app, "lmstudio", "http://127.0.0.1:1234", Some("wrong"));
    assert_eq!(
        app.finish_server_test(&tried, Verdict::Unauthorized(reason.into())),
        None
    );

    let shown = server_page(&app);
    assert!(shown.asks_for_token(), "still asking");
    let complaint = shown.failure.as_deref().expect("the refusal is said");
    assert!(complaint.contains("refused"), "{complaint}");
    assert_eq!(shown.token, "wrong", "kept to fix");

    // As on the address field, typing clears the old reason.
    app.on_key(key(KeyCode::Backspace));
    assert_eq!(server_page(&app).failure, None);
}

#[test]
fn esc_on_the_token_page_returns_to_the_address() {
    let mut app = server_app("lmstudio");
    type_chars(&mut app, "gpu-box");
    let test = press_enter_to_test(&mut app, "lmstudio", "gpu-box", None);
    app.finish_server_test(&test, Verdict::Unauthorized("wants one".into()));
    type_chars(&mut app, "sk");

    assert_eq!(app.on_key(key(KeyCode::Esc)), Action::None);
    let shown = server_page(&app);
    assert!(!shown.asks_for_token());
    assert!(shown.token.is_empty(), "the token draft goes");
    assert_eq!(shown.address, "gpu-box", "the address stays");
    assert_eq!(onboarding(&app).step, KeyStep::Server);
}

#[test]
fn a_server_its_block_fixes_is_tested_and_nothing_is_saved() {
    // A keyless server from the user's own providers.toml with no host
    // variable: only the file may change its address, so the field accepts no
    // typing at all — Enter tests the fixed address and a pass saves nothing.
    let mut app = server_app("vllm");
    type_chars(&mut app, "ignored");
    app.paste_into_key_onboarding("ignored");
    assert!(server_page(&app).address.is_empty());

    let test = press_enter_to_test(&mut app, "vllm", "http://localhost:8000/v1", None);
    let saved = app
        .finish_server_test(&test, Verdict::Passed(1))
        .expect("the pass still closes the flow");
    assert!(saved.env.is_empty());
}

#[test]
fn the_confirmation_counts_what_there_is_to_pick() {
    let (three, one, none) = (
        lm_studio_save(Vec::new(), 3),
        lm_studio_save(Vec::new(), 1),
        lm_studio_save(Vec::new(), 0),
    );
    assert_eq!(
        three.confirmation(),
        "Connected to LM Studio — 3 models · run /model to pick one"
    );
    assert_eq!(
        one.confirmation(),
        "Connected to LM Studio — 1 model · run /model to use it"
    );
    assert_eq!(
        none.confirmation(),
        "Connected to LM Studio, but it has no models to chat with yet"
    );
}

#[test]
fn a_save_the_environment_overrides_says_which_variable_to_unset() {
    // Process env beats `.env`, so a variable exported in the shell can leave
    // the session pointed away from the address whose test just passed; the
    // confirmation says so rather than hiding it
    // (docs/providers/local-models.md).
    let save = lm_studio_save(
        vec![
            pair("LMSTUDIO_HOST", "127.0.0.1:1234"),
            pair("LM_API_TOKEN", "sk-lm"),
        ],
        1,
    );
    let unset = |names: &[&str]| -> Vec<String> { names.iter().map(|n| n.to_string()).collect() };

    assert_eq!(save.overridden_notice(&[]), None, "nothing overrides it");
    assert_eq!(
        save.overridden_notice(&unset(&["LMSTUDIO_HOST"]))
            .as_deref(),
        Some("Saved — unset LMSTUDIO_HOST in your environment, which overrides it")
    );

    // Saved order decides the names, and only saved variables count.
    assert_eq!(
        save.overridden_notice(&unset(&["LM_API_TOKEN", "LMSTUDIO_HOST", "PATH"]))
            .as_deref(),
        Some(
            "Saved — unset LMSTUDIO_HOST and LM_API_TOKEN in your environment, which override them"
        )
    );
    assert_eq!(save.overridden_notice(&unset(&["PATH"])), None);
}
