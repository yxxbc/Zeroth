//! The [`App`] side of `/login`: opening the onboarding, testing a local
//! server, and closing on save. The pure state and its vocabulary live in
//! [`super::model`].

use super::model::*;
use crate::app::*;

impl App {
    /// Open the inline `/login` onboarding flow with the given API-key
    /// provider and local server choices (built at the boundary so the
    /// `configured` ✓ reflects real key resolution) and the `~`-relative
    /// `.env` path the provider-step hint names. Starts on the method step;
    /// abandons any band / palette / file picker / model picker it shares the
    /// composer with, staying in [`View::Conversation`]. See
    /// `docs/providers/llm.md`.
    pub fn open_key_onboarding(
        &mut self,
        providers: Vec<ProviderChoice>,
        locals: Vec<LocalChoice>,
        env_path: impl Into<String>,
    ) {
        self.shortcuts_open = false;
        self.command_menu = None;
        self.overlays.file_search = None;
        self.overlays.skill_picker = None;
        self.overlays.model_picker = None;
        self.composer.backtrack = Backtrack::default();
        self.overlays.key_onboarding = Some(KeyOnboarding {
            providers,
            locals,
            env_path: env_path.into(),
            ..KeyOnboarding::default()
        });
    }

    /// Open the shared connection page using a fresh boundary snapshot.
    pub fn open_connection_manager(&mut self, connections: Vec<ConnectionChoice>) {
        if self.overlays.key_onboarding.is_none() {
            self.open_key_onboarding(Vec::new(), Vec::new(), "");
        }
        if let Some(page) = self.overlays.key_onboarding.as_mut() {
            page.connections = connections;
            page.chosen_connection = None;
            page.go(KeyStep::Connections);
        }
    }

    fn on_key_logout_confirm(&mut self, key: KeyEvent) -> Action {
        let Some(page) = self.overlays.key_onboarding.as_mut() else {
            return Action::None;
        };
        match key.code {
            KeyCode::Up | KeyCode::Down => page.selected = 1 - page.selected.min(1),
            KeyCode::Home => page.selected = 0,
            KeyCode::End => page.selected = 1,
            KeyCode::Esc => page.return_to_connections(),
            KeyCode::Enter if page.selected == 0 => page.return_to_connections(),
            KeyCode::Enter => {
                if let Some(choice) = page.logout_choice() {
                    return Action::LogoutProvider(choice.provider.clone());
                }
            }
            _ => {}
        }
        Action::None
    }

    /// Is a local server's connection test in flight? Ctrl+C then cancels it
    /// with the flow, and the boundary feeds only an answer still awaited.
    #[must_use]
    pub fn server_test_active(&self) -> bool {
        self.overlays
            .key_onboarding
            .as_ref()
            .and_then(|o| o.server.as_ref())
            .is_some_and(|page| page.testing.is_some())
    }

    /// The boundary's answer to a connection test ([`Action::TestLocalServer`],
    /// `docs/providers/local-models.md`). Applied only when it answers the test still in
    /// flight — one the user stopped, or moved on from, is dropped:
    ///
    /// - **passed** closes the flow and hands back what to save — the address
    ///   (unless the provider block fixes it) and the token typed for it;
    /// - **unauthorized** asks for a token for the same address — or, when
    ///   a token was just tried, says it was refused;
    /// - **failed** keeps the page, the reason under the field.
    pub fn finish_server_test(
        &mut self,
        test: &ServerTest,
        verdict: Verdict,
    ) -> Option<ServerSave> {
        let onboarding = self.overlays.key_onboarding.as_mut()?;
        let choice = onboarding.chosen_local()?.clone();
        let page = onboarding.server.as_mut()?;
        if page.testing.as_ref() != Some(test) {
            return None;
        }
        page.testing = None;
        match verdict {
            Verdict::Passed(models) => {
                let mut env = Vec::new();
                if let Some(var) = &choice.host_env {
                    env.push((var.clone(), test.host.clone()));
                }
                if let Some(token) = &test.token {
                    env.push((choice.token_env.clone(), token.clone()));
                }
                self.close_key_onboarding();
                Some(ServerSave {
                    provider: choice.id,
                    name: choice.name,
                    env,
                    models,
                })
            }
            // The token just tried was the wrong one: say so where it was
            // typed, and keep it there to fix.
            Verdict::Unauthorized(_) if test.token.is_some() => {
                page.failure = Some(format!(
                    "{} refused that token — check it, then test again.",
                    choice.name
                ));
                None
            }
            Verdict::Unauthorized(reason) => {
                page.token_for = Some(TokenAsk {
                    host: test.host.clone(),
                    reason,
                });
                page.token.clear();
                None
            }
            Verdict::Failed(reason) => {
                page.failure = Some(reason);
                None
            }
        }
    }

    /// Dismiss the inline `/login` flow (Esc on the empty method filter,
    /// Ctrl+C, or right after saving a key): the composer returns. No view
    /// change — it was never an overlay.
    pub fn close_key_onboarding(&mut self) {
        self.overlays.key_onboarding = None;
    }

    /// Keys while the inline `/login` flow is open. The steps have distinct
    /// grammars:
    ///
    /// - **The lists** (method / provider / local): ↑/↓ move wrapping at the
    ///   ends, PageUp/PageDown/Home/End jump (clamped), type-to-filter with
    ///   Backspace, `Enter` activates the highlighted row, `Esc` clears a
    ///   non-empty filter then steps *back* (the method step, being the root,
    ///   closes instead), `Ctrl+C` closes. The method step has no filter — a
    ///   few rows are a question, not a list to search — so typing there
    ///   does nothing.
    /// - **Key** (masked entry): printable keys and Backspace edit the field,
    ///   `Enter` saves a non-empty value ([`Action::SaveApiKey`]) and closes,
    ///   `Esc` steps *back* to the provider list, `Ctrl+C` closes.
    /// - **Server** (a local address, then its token when it asked for one):
    ///   the same editing grammar, `Enter` tests the connection, `Esc` steps
    ///   back to the local list, `Ctrl+C` closes.
    ///
    /// Owns **every** key while open (routed at the top of [`on_key`]).
    ///
    /// [`on_key`]: App::on_key
    pub(crate) fn on_key_key_onboarding(&mut self, key: KeyEvent) -> Action {
        // Ctrl+C closes the whole flow (like the /model picker), from any step
        // — and stops whatever worker the page it was on had running.
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            let testing = self.server_test_active();
            self.close_key_onboarding();
            return if testing {
                Action::CancelServerTest
            } else {
                Action::CloseKeyOnboarding
            };
        }
        let Some(step) = self.overlays.key_onboarding.as_ref().map(|o| o.step) else {
            return Action::None;
        };
        match step {
            KeyStep::Method | KeyStep::Provider | KeyStep::Local | KeyStep::Connections => {
                self.on_key_login_list(key)
            }
            KeyStep::ConfirmLogout => self.on_key_logout_confirm(key),
            KeyStep::Key => self.on_key_login_key(key),
            KeyStep::Server => self.on_key_server(key),
        }
    }

    /// The shared grammar of the three list steps — navigation and
    /// type-to-filter are identical; only `Enter` and `Esc` differ, and both
    /// are one match on the step.
    fn on_key_login_list(&mut self, key: KeyEvent) -> Action {
        let Some(onboarding) = self.overlays.key_onboarding.as_mut() else {
            return Action::None;
        };
        let len = onboarding.list_len();
        let last = len.saturating_sub(1);
        match key.code {
            KeyCode::Up => onboarding.selected = wrap_step(onboarding.selected, len, -1),
            KeyCode::Down => onboarding.selected = wrap_step(onboarding.selected, len, 1),
            KeyCode::PageUp => onboarding.selected = onboarding.selected.saturating_sub(LOGIN_PAGE),
            KeyCode::PageDown => onboarding.selected = (onboarding.selected + LOGIN_PAGE).min(last),
            KeyCode::Home => onboarding.selected = 0,
            KeyCode::End => onboarding.selected = last,
            KeyCode::Enter => return self.activate_login_row(),
            KeyCode::Esc => {
                if !onboarding.query.is_empty() {
                    onboarding.query.clear();
                    onboarding.selected = 0;
                    return Action::None;
                }
                // The method step is the root: Esc there closes the flow; the
                // two lists below it step back to it.
                if onboarding.step == KeyStep::Method {
                    self.close_key_onboarding();
                    return Action::CloseKeyOnboarding;
                }
                onboarding.go(KeyStep::Method);
            }
            // The root shows no filter, so typing there opens none.
            KeyCode::Backspace if onboarding.step != KeyStep::Method => {
                onboarding.query.pop();
                onboarding.selected = 0;
            }
            KeyCode::Char(c)
                if onboarding.step != KeyStep::Method
                    && !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                onboarding.query.push(c);
                onboarding.selected = 0;
            }
            _ => {}
        }
        Action::None
    }

    /// `Enter` on a list step: descend into what the highlighted row names.
    fn activate_login_row(&mut self) -> Action {
        let Some(onboarding) = self.overlays.key_onboarding.as_mut() else {
            return Action::None;
        };
        match onboarding.step {
            KeyStep::Method => {
                match onboarding.highlighted_method() {
                    Some(LoginMethod::ApiKey) => onboarding.go(KeyStep::Provider),
                    Some(LoginMethod::Local) => onboarding.go(KeyStep::Local),
                    Some(LoginMethod::Connections) => return Action::OpenLogout,
                    None => {}
                }
                Action::None
            }
            KeyStep::Provider => {
                // Pin the highlighted provider's index in the *unfiltered*
                // list (the filter can reorder/shrink the matches), then
                // switch to masked key entry for it.
                let chosen = onboarding
                    .highlighted()
                    .map(|c| c.id.clone())
                    .and_then(|id| onboarding.providers.iter().position(|p| p.id == id));
                if let Some(idx) = chosen {
                    onboarding.go(KeyStep::Key);
                    onboarding.chosen = Some(idx);
                    onboarding.key_input.clear();
                }
                Action::None
            }
            KeyStep::Local => {
                // Pinned in the unfiltered list, the provider step's rule.
                let chosen = onboarding
                    .highlighted_local()
                    .map(|l| l.id.clone())
                    .and_then(|id| onboarding.locals.iter().position(|l| l.id == id));
                if let Some(idx) = chosen {
                    onboarding.go(KeyStep::Server);
                    onboarding.chosen_local = Some(idx);
                    onboarding.server = Some(ServerPage::default());
                }
                Action::None
            }
            KeyStep::Connections => {
                let id = onboarding
                    .connection_matches()
                    .get(onboarding.selected)
                    .map(|c| c.provider.clone());
                onboarding.chosen_connection =
                    id.and_then(|id| onboarding.connections.iter().position(|c| c.provider == id));
                if onboarding.chosen_connection.is_some() {
                    onboarding.step = KeyStep::ConfirmLogout;
                    onboarding.selected = 0;
                }
                Action::None
            }
            KeyStep::ConfirmLogout | KeyStep::Key | KeyStep::Server => Action::None,
        }
    }

    /// Keys on the (masked) key-entry step.
    fn on_key_login_key(&mut self, key: KeyEvent) -> Action {
        let Some(onboarding) = self.overlays.key_onboarding.as_mut() else {
            return Action::None;
        };
        match key.code {
            KeyCode::Enter => {
                let Some(choice) = onboarding.chosen_provider() else {
                    return Action::None;
                };
                // An empty key is nothing to save.
                let typed = onboarding.key_input.trim();
                if typed.is_empty() {
                    return Action::None;
                }
                let action = Action::SaveApiKey {
                    provider: choice.id.clone(),
                    env_var: choice.env_var.clone(),
                    key: typed.to_string(),
                };
                self.close_key_onboarding();
                action
            }
            KeyCode::Esc => {
                // Step back to the provider list rather than closing outright.
                onboarding.go(KeyStep::Provider);
                onboarding.key_input.clear();
                onboarding.chosen = None;
                Action::None
            }
            KeyCode::Backspace => {
                onboarding.key_input.pop();
                Action::None
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                onboarding.key_input.push(c);
                Action::None
            }
            _ => Action::None,
        }
    }

    /// Keys on a local server's page ([`KeyStep::Server`],
    /// `docs/providers/local-models.md`):
    ///
    /// - **Testing**: the page waits — `Esc` stops the test
    ///   ([`Action::CancelServerTest`]) and keeps the page; everything else
    ///   is swallowed.
    /// - **The address**: printable keys and Backspace edit it (unless the
    ///   provider block fixes the address), clearing a failure they no longer
    ///   describe; `Enter` tests what was typed — or, typed nothing, the
    ///   address in force — ([`Action::TestLocalServer`]); `Esc` steps back
    ///   to the server list with that row still highlighted.
    /// - **The token** (the server asked for one): the same editing, masked;
    ///   `Enter` tests a typed token at the address the server asked from;
    ///   `Esc` returns to the address.
    fn on_key_server(&mut self, key: KeyEvent) -> Action {
        let Some(onboarding) = self.overlays.key_onboarding.as_mut() else {
            return Action::None;
        };
        let Some(choice) = onboarding.chosen_local().cloned() else {
            return Action::None;
        };
        let Some(page) = onboarding.server.as_mut() else {
            return Action::None;
        };
        if page.testing.is_some() {
            if key.code == KeyCode::Esc {
                page.testing = None;
                return Action::CancelServerTest;
            }
            return Action::None;
        }
        let typing = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        let editable = choice.host_env.is_some();
        let test = match (page.token_for.clone(), key.code) {
            (Some(ask), KeyCode::Enter) => {
                let token = page.token.trim();
                if token.is_empty() {
                    return Action::None;
                }
                ServerTest {
                    host: ask.host,
                    token: Some(token.to_string()),
                }
            }
            (None, KeyCode::Enter) => {
                let typed = page.address.trim();
                ServerTest {
                    host: if typed.is_empty() {
                        choice.host.clone()
                    } else {
                        typed.to_string()
                    },
                    token: None,
                }
            }
            (Some(_), KeyCode::Esc) => {
                page.token_for = None;
                page.token.clear();
                page.failure = None;
                return Action::None;
            }
            (None, KeyCode::Esc) => {
                // Back to the list, the row just left still highlighted.
                let left = onboarding.chosen_local.take();
                onboarding.server = None;
                onboarding.go(KeyStep::Local);
                onboarding.selected = left.unwrap_or(0);
                return Action::None;
            }
            (token_for, KeyCode::Backspace) => {
                let field = match token_for {
                    Some(_) => &mut page.token,
                    None if editable => &mut page.address,
                    None => return Action::None,
                };
                field.pop();
                page.failure = None;
                return Action::None;
            }
            (token_for, KeyCode::Char(c)) if typing => {
                let field = match token_for {
                    Some(_) => &mut page.token,
                    None if editable => &mut page.address,
                    None => return Action::None,
                };
                field.push(c);
                page.failure = None;
                return Action::None;
            }
            _ => return Action::None,
        };
        page.failure = None;
        page.testing = Some(test.clone());
        Action::TestLocalServer {
            provider: choice.id,
            test,
        }
    }

    /// A bracketed paste while the `/login` flow is open. On the key step the
    /// pasted text is the API key — interior whitespace and control characters
    /// (a trailing newline from the paste, say) are dropped and the rest
    /// appended; a server page's address or token field takes it the same
    /// way, unless its test is running or its address is fixed. On a list
    /// step it extends the filter query like a [`paste_into_resume_search`],
    /// whitespace collapsed; the method root, the sign-in method choice and
    /// the device page have no field, so a paste there is ignored.
    ///
    /// [`paste_into_resume_search`]: App::paste_into_resume_search
    pub fn paste_into_key_onboarding(&mut self, pasted: &str) {
        let Some(onboarding) = self.overlays.key_onboarding.as_mut() else {
            return;
        };
        match onboarding.step {
            KeyStep::Key => {
                let cleaned: String = pasted
                    .chars()
                    .filter(|c| !c.is_whitespace() && !c.is_control())
                    .collect();
                onboarding.key_input.push_str(&cleaned);
            }
            KeyStep::Server => {
                let editable = onboarding
                    .chosen_local()
                    .is_some_and(|choice| choice.host_env.is_some());
                let Some(page) = onboarding.server.as_mut() else {
                    return;
                };
                if page.testing.is_some() {
                    return;
                }
                let cleaned: String = pasted
                    .chars()
                    .filter(|c| !c.is_whitespace() && !c.is_control())
                    .collect();
                let field = if page.asks_for_token() {
                    &mut page.token
                } else if editable {
                    &mut page.address
                } else {
                    return;
                };
                field.push_str(&cleaned);
                page.failure = None;
            }
            KeyStep::Method | KeyStep::ConfirmLogout => {}
            KeyStep::Provider | KeyStep::Local | KeyStep::Connections => {
                let flat = pasted.split_whitespace().collect::<Vec<_>>().join(" ");
                if flat.is_empty() {
                    return;
                }
                if !onboarding.query.is_empty() {
                    onboarding.query.push(' ');
                }
                onboarding.query.push_str(&flat);
                onboarding.selected = 0;
            }
        }
    }
}
