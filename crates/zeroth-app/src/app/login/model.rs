//! The inline `/login` onboarding: pick how you connect — an **API key**
//! (pick a provider, paste its key) or a **local model** (pick a server —
//! Ollama, LM Studio — enter its address, and the connection is tested before
//! anything is saved). See `docs/providers/llm.md` and
//! `docs/providers/local-models.md`.

pub use zeroth_model::types::LoginMethod;

use super::super::views::TOOL_VIEW_PAGE;
pub use zeroth_model::catalog::Verdict;

/// How many rows PageUp/PageDown move the `/login` lists.
pub(super) const LOGIN_PAGE: usize = TOOL_VIEW_PAGE;

/// Which step of the inline `/login` onboarding flow is showing
/// (`docs/providers/llm.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeyStep {
    /// The root: which way in — an API key or a local model. A titled
    /// two-row question, not a searchable list.
    #[default]
    Method,
    /// Choosing which provider to set a key for (a filterable list).
    Provider,
    /// Entering (pasting) the API key for the chosen provider.
    Key,
    /// Choosing which local model server to connect (a filterable list —
    /// Ollama, LM Studio, and any keyless server of the user's own).
    Local,
    /// The chosen server's page: its address, tested before it is saved —
    /// and its API token, when the server turns out to want one
    /// ([`ServerPage`], `docs/providers/local-models.md`).
    Server,
    /// Connected API keys, shared by `/login` and `/logout`.
    Connections,
    /// Confirm local removal of the pinned connection; Cancel is selected.
    ConfirmLogout,
}

/// One connected provider. Only its label reaches the UI, never a credential
/// value. The boundary resolves which connections exist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionChoice {
    /// The configured provider id.
    pub provider: String,
    /// The human-readable provider name.
    pub name: String,
}

impl ConnectionChoice {
    /// The action shown in the confirmation question.
    #[must_use]
    pub fn action_label(&self) -> &'static str {
        zeroth_state::i18n::app::login_remove_api_key()
    }
}

/// One selectable provider row in the `/login` API-key flow — plain data
/// injected by the boundary (the `configured` flag needs boundary key
/// resolution, like the `/model` list). See `docs/providers/llm.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderChoice {
    /// The provider id (e.g. `openrouter`).
    pub id: String,
    /// The human-readable label (the `providers.toml` `name`).
    pub name: String,
    /// The environment variable the key is stored under
    /// (`OPENROUTER_API_KEY`).
    pub env_var: String,
    /// Whether the provider is already configured (the row's `✔ configured`):
    /// a key resolves — or, for a keyless server, it is pointed at.
    pub configured: bool,
    /// One line saying what the provider is, shown on the key step above the
    /// field (`providers.toml`'s `description`). Empty when the file names
    /// none, which drops the block rather than printing a blank.
    pub description: String,
    /// Where this provider's keys are created (`providers.toml`'s
    /// `api_key_url`), linked under the description. Empty when unnamed.
    pub key_url: String,
}

/// One selectable row of `/login`'s **local model** list — a provider whose
/// key is optional (`auth = "optional_key"`): a server the user runs, which
/// is configured by its **address** rather than a secret. Plain data
/// injected by the boundary, which resolves what is in force now. See
/// `docs/providers/local-models.md`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LocalChoice {
    /// The provider id (e.g. `lmstudio`).
    pub id: String,
    /// The human-readable label (e.g. `LM Studio`).
    pub name: String,
    /// What the server is — the file's `description`, shown on its page.
    /// Empty when the file names none.
    pub description: String,
    /// Where the server comes from (the file's `api_key_url`), linked as
    /// `Install it from …`. Empty when unnamed.
    pub install_url: String,
    /// Whether the server is pointed at already (the row's `✔ configured`).
    pub configured: bool,
    /// The variable the address is saved under (`OLLAMA_HOST`,
    /// `LMSTUDIO_HOST` — the file's `api_base_env`), or `None` for a server
    /// its provider block fixes in place: there is nothing to save, and the
    /// page only tests it.
    pub host_env: Option<String>,
    /// The address in force — the variable's value, else the block's own —
    /// which the empty field shows and an empty Enter tests and saves.
    pub host: String,
    /// The variable an API token is saved under (the file's `api_key_env`:
    /// `LM_API_TOKEN`, `OLLAMA_HOST_API_KEY`), should the server want one.
    pub token_env: String,
}

/// One connection test of a local server: the address tried, and the token
/// tried with it — the boundary's answer is matched against the test in
/// flight by these, so an answer to a test the user moved on from is
/// dropped rather than applied to the next one.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ServerTest {
    /// The address as typed (or the one in force, for an empty field).
    pub host: String,
    /// The token typed on the token step; `None` before the server asked for
    /// one (a stored token still rides — the boundary resolves it).
    pub token: Option<String>,
}

/// The server answered `unauthorized`: the token step's subject.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TokenAsk {
    /// The address the server answered at — what is saved once a token
    /// passes.
    pub host: String,
    /// The sentence saying so (`LM Studio at 127.0.0.1:1234 wants an API
    /// token.`), shown above the token field.
    pub reason: String,
}

/// The `/login` local server page ([`KeyStep::Server`]): an address field
/// whose Enter **tests** the server before anything is saved, and — when the
/// server refuses the test as unauthorized — a masked token field for the
/// same address. See `docs/providers/local-models.md`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ServerPage {
    /// The address being typed; empty means the one in force
    /// ([`LocalChoice::host`]).
    pub address: String,
    /// The token being typed, on the token step.
    pub token: String,
    /// Asking for a token — the server at this address wants one. `None`
    /// while the address is being asked for.
    pub token_for: Option<TokenAsk>,
    /// The test in flight, when one is: the field waits, Esc stops it.
    pub testing: Option<ServerTest>,
    /// Why the last test failed, shown under the field until it is edited.
    pub failure: Option<String>,
}

impl ServerPage {
    /// Is the page asking for a token (rather than an address)?
    #[must_use]
    pub fn asks_for_token(&self) -> bool {
        self.token_for.is_some()
    }
}

/// What a passed connection test saves, for the boundary to write: the
/// provider, the `.env` entries in order (the address, then a token typed
/// for it), and how many models the server offered. See
/// `docs/providers/local-models.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerSave {
    /// The provider id.
    pub provider: String,
    /// Its label, for the confirmation.
    pub name: String,
    /// `(variable, value)` pairs to store — empty for a server its block
    /// fixes, tested with no token typed.
    pub env: Vec<(String, String)>,
    /// How many models the server lists to chat with.
    pub models: usize,
}

impl ServerSave {
    /// The toast confirming the connection: how many models there are, and
    /// where to pick one — or that there is none to pick yet.
    #[must_use]
    pub fn confirmation(&self) -> String {
        let name = &self.name;
        match self.models {
            0 => zeroth_state::i18n::app::login_connected_no_models(name),
            1 => zeroth_state::i18n::app::login_connected_one_model(name),
            n => zeroth_state::i18n::app::login_connected_many_models(name, n),
        }
    }

    /// The toast in [`confirmation`](Self::confirmation)'s place when a
    /// variable exported in the environment overrides what was just saved:
    /// the process env is read before `.env`, so the session keeps using the
    /// exported address (or token) until it is unset. `overridden` names the
    /// variables the boundary found exported with another value; only those
    /// this save wrote are named, in the order it wrote them. `None` when
    /// nothing overrides the save.
    #[must_use]
    pub fn overridden_notice(&self, overridden: &[String]) -> Option<String> {
        let vars: Vec<&str> = self
            .env
            .iter()
            .map(|(var, _)| var.as_str())
            .filter(|var| overridden.iter().any(|o| o == var))
            .collect();
        let (last, rest) = vars.split_last()?;
        Some(if rest.is_empty() {
            zeroth_state::i18n::app::login_saved_override_one(last)
        } else {
            zeroth_state::i18n::app::login_saved_override_many(&rest.join(", "), last)
        })
    }
}

/// The inline `/login` onboarding flow's state (`None` on [`App`] when closed).
/// Like the `/model` picker it **replaces the composer** in the bottom live
/// region; unlike it, it's a multi-step flow rooted at [`KeyStep::Method`] —
/// an API key ([`KeyStep::Provider`] → [`KeyStep::Key`]), or a local model
/// server ([`KeyStep::Local`] → [`KeyStep::Server`]). The chosen key is
/// persisted to `.env` by the boundary ([`Action::SaveApiKey`]); a server's
/// address only once its connection test passes ([`App::finish_server_test`]).
/// See `docs/providers/llm.md` and `docs/providers/local-models.md`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KeyOnboarding {
    /// Active connections injected by the boundary for the logout page.
    pub connections: Vec<ConnectionChoice>,
    /// Index pinned before entering confirmation, independent of filtering.
    pub chosen_connection: Option<usize>,
    /// The API-key providers to choose from, injected at open
    /// ([`App::open_key_onboarding`]).
    pub providers: Vec<ProviderChoice>,
    /// The local model servers to choose from, injected at the same time.
    pub locals: Vec<LocalChoice>,
    /// Which step is showing.
    pub step: KeyStep,
    /// Index of the highlighted row within the current step's filtered
    /// matches. The list steps share it — only one list shows at a time,
    /// and every step change resets it.
    pub selected: usize,
    /// The current list step's filter query — shared for the same reason as
    /// [`selected`](Self::selected).
    pub query: String,
    /// The provider being keyed (an index into `providers`), set when the key
    /// step opens so the key entry keeps its provider even as the (unused)
    /// filter would otherwise reorder matches.
    pub chosen: Option<usize>,
    /// The local server whose page is open (an index into `locals`), pinned
    /// like [`chosen`](Self::chosen) so a filter cannot reorder it away.
    pub chosen_local: Option<usize>,
    /// The API key being typed / pasted (the key step). Rendered masked.
    pub key_input: String,
    /// The open local server page ([`KeyStep::Server`]); `None` otherwise.
    pub server: Option<ServerPage>,
    /// Where saved keys land (the `~`-relative `.env` path), injected at open by
    /// the boundary so the provider-step hint names the real file even under an
    /// `ZEROTH_ENV_FILE` override. See `docs/providers/llm.md`.
    pub env_path: String,
}

impl KeyOnboarding {
    /// Connections matching the current search, in provider order.
    #[must_use]
    pub fn connection_matches(&self) -> Vec<&ConnectionChoice> {
        let query = self.query.to_lowercase();
        self.connections
            .iter()
            .filter(|c| {
                c.name.to_lowercase().contains(&query) || c.provider.to_lowercase().contains(&query)
            })
            .collect()
    }

    /// The connection the confirmation page is asking about.
    #[must_use]
    pub fn logout_choice(&self) -> Option<&ConnectionChoice> {
        self.connections.get(self.chosen_connection?)
    }

    pub(super) fn return_to_connections(&mut self) {
        let target = self.logout_choice().map(|c| c.provider.clone());
        self.step = KeyStep::Connections;
        self.selected = self
            .connection_matches()
            .iter()
            .position(|c| Some(&c.provider) == target.as_ref())
            .unwrap_or(0);
    }

    /// The method rows in list order — every one, always: the root is a
    /// question with two answers, so it has no filter to narrow them.
    #[must_use]
    pub fn methods(&self) -> &'static [LoginMethod] {
        &LoginMethod::ALL
    }

    /// The method labels, for tests and the renderer.
    #[must_use]
    pub fn method_labels(&self) -> Vec<&'static str> {
        self.methods().iter().map(|m| m.label()).collect()
    }

    /// The highlighted method (the method step).
    #[must_use]
    pub fn highlighted_method(&self) -> Option<LoginMethod> {
        self.methods().get(self.selected).copied()
    }

    /// Providers whose id, name or description contains the query
    /// (case-insensitive substring; every provider for an empty query),
    /// keeping the injected order. The description is matched because the row
    /// shows a name, and a user hunting for `claude` or `local` is describing
    /// what they want rather than naming it.
    #[must_use]
    pub fn matches(&self) -> Vec<&ProviderChoice> {
        let query = self.query.to_lowercase();
        self.providers
            .iter()
            .filter(|p| {
                query.is_empty()
                    || p.id.to_lowercase().contains(&query)
                    || p.name.to_lowercase().contains(&query)
                    || p.description.to_lowercase().contains(&query)
            })
            .collect()
    }

    /// The highlighted provider in the current filtered view (the provider
    /// step).
    #[must_use]
    pub fn highlighted(&self) -> Option<&ProviderChoice> {
        self.matches().get(self.selected).copied()
    }

    /// The provider chosen for key entry (the key step), if any.
    #[must_use]
    pub fn chosen_provider(&self) -> Option<&ProviderChoice> {
        self.chosen.and_then(|i| self.providers.get(i))
    }

    /// Local servers whose id, name or description contains the query
    /// (case-insensitive substring; every one for an empty query), keeping
    /// the injected order — so `ollama`, `studio` and `local` all find
    /// theirs.
    #[must_use]
    pub fn local_matches(&self) -> Vec<&LocalChoice> {
        let query = self.query.to_lowercase();
        self.locals
            .iter()
            .filter(|l| {
                query.is_empty()
                    || l.id.to_lowercase().contains(&query)
                    || l.name.to_lowercase().contains(&query)
                    || l.description.to_lowercase().contains(&query)
            })
            .collect()
    }

    /// The highlighted local server (the local list).
    #[must_use]
    pub fn highlighted_local(&self) -> Option<&LocalChoice> {
        self.local_matches().get(self.selected).copied()
    }

    /// The local server whose page is open, if any.
    #[must_use]
    pub fn chosen_local(&self) -> Option<&LocalChoice> {
        self.chosen_local.and_then(|i| self.locals.get(i))
    }

    /// Does the server page's field take typing right now? Not while its test
    /// runs, and not for an address the provider block fixes — the page is
    /// then a wait or a button, and the caret hides.
    #[must_use]
    pub fn server_takes_typing(&self) -> bool {
        let Some(page) = &self.server else {
            return false;
        };
        page.testing.is_none()
            && (page.asks_for_token() || self.chosen_local().is_some_and(|c| c.host_env.is_some()))
    }

    /// How many rows the current list step offers — the wrap/clamp bound the
    /// key handling shares across the lists.
    pub(super) fn list_len(&self) -> usize {
        match self.step {
            KeyStep::Method => self.methods().len(),
            KeyStep::Provider => self.matches().len(),
            KeyStep::Local => self.local_matches().len(),
            KeyStep::Connections => self.connection_matches().len(),
            KeyStep::ConfirmLogout => 2,
            KeyStep::Key | KeyStep::Server => 0,
        }
    }

    /// Move to `step`, resetting the shared filter and selection — every list
    /// step opens at the top with a clean query.
    pub(super) fn go(&mut self, step: KeyStep) {
        self.step = step;
        self.selected = 0;
        self.query.clear();
    }
}
