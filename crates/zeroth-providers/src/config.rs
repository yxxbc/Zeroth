//! The provider side of settings: the pure reading of `providers.toml`, the
//! layering of the user's own file onto the shipped one
//! ([`ProvidersFile::with_user_layer`], `docs/providers/user-providers.md`),
//! and the turn of a [`Selection`] into a [`ModelConfig`] that a client can
//! call with.
//!
//! Nothing here touches the environment or the disk. The TUI boundary reads
//! both and passes in the file's text plus a resolved [`Selection`]; see
//! `docs/providers/user-providers.md`.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::reasoning::ThinkingMode;

const DEFAULT_PROVIDERS_TOML: &str = include_str!("../../../providers.toml");

/// How a provider authenticates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthScheme {
    /// A key is accepted but not required: a model server on the user's own
    /// machine. A stored key still rides as a bearer token, so a hosted
    /// server or proxy keeps working; with none, requests go out bare. This
    /// is also the scheme behind `/login`'s local-model list, and such a
    /// provider sends no cache breakpoints. See `docs/providers/local-models.md`.
    OptionalKey,
    /// `Authorization: Bearer {key}` for a pasted key — the shape almost
    /// every compatible provider uses, and the fallback for an `auth` value
    /// this build does not know (`#[serde(other)]`).
    #[default]
    #[serde(other)]
    ApiKey,
}

impl AuthScheme {
    /// Can a request go out with no credential at all? Only
    /// [`Self::OptionalKey`]; the boundary turns the other case into its
    /// dummy backend.
    #[must_use]
    pub fn key_optional(self) -> bool {
        matches!(self, Self::OptionalKey)
    }
}

/// The request/response shape a provider speaks. Deliberately separate from
/// [`AuthScheme`]: authentication and body format are independent, and an
/// ordinary API key reaches more than one shape.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireApi {
    /// OpenAI's Responses API: `{api_base}/responses`, typed `input` items and
    /// its own events (`docs/providers/chatgpt.md`).
    Responses,
    /// Anthropic's Messages API: `{api_base}/messages`, typed content blocks
    /// and its own events (`docs/providers/claude.md`).
    Anthropic,
    /// Ollama's native `/api/chat`: NDJSON, object arguments and
    /// `options.num_ctx` (`docs/providers/ollama.md`).
    Ollama,
    /// Chat Completions, the default and the fallback for an unknown value
    /// (`#[serde(other)]`).
    #[default]
    #[serde(other)]
    Chat,
}

/// Which field a chat server reads the thinking mode from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningParam {
    /// OpenAI's top-level `reasoning_effort` string.
    ReasoningEffort,
    /// Native DeepSeek's `thinking` object, with `reasoning_effort` beside
    /// it only for an explicit level.
    #[serde(rename = "deepseek")]
    DeepSeek,
    /// OpenRouter's `reasoning` object — the default and the fallback for
    /// anything unknown (`#[serde(other)]`).
    #[default]
    #[serde(other)]
    Reasoning,
}

/// One `[providers.<id>]` block.
#[derive(Debug, Clone, Deserialize)]
pub struct Provider {
    /// Human-facing label; falls back to the table id.
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    /// Where a user obtains a key, shown by `/login`.
    #[serde(default)]
    pub api_key_url: Option<String>,
    /// The variable to read the key from; derived from the id when absent.
    #[serde(default)]
    pub api_key_env: Option<String>,
    /// A host variable that may supply the base (Ollama's `OLLAMA_HOST`).
    #[serde(default)]
    pub api_base_env: Option<String>,
    /// A separate listing base, absolute or relative to the chat base.
    #[serde(default)]
    pub api_model_base: Option<String>,
    /// Extra request headers, appended verbatim.
    #[serde(default)]
    pub extra_headers: BTreeMap<String, String>,
    /// Body fields a server rejects; removed from every request.
    #[serde(default)]
    pub drop_params: Vec<String>,
    #[serde(default)]
    pub auth: AuthScheme,
    #[serde(default)]
    pub wire_api: WireApi,
    #[serde(default)]
    pub reasoning_param: ReasoningParam,
    /// Provider-specific body parameters and the base, untyped until used.
    #[serde(default)]
    pub kwargs: Kwargs,
    /// This provider's own catalog rows, overriding the shared ones by id.
    #[serde(default)]
    pub models: Vec<ProviderModel>,
    /// Keys the parser did not recognise, kept so the toast can name them.
    #[serde(flatten)]
    pub unread: BTreeMap<String, toml::Value>,
}

/// The free-form half of a provider block.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Kwargs {
    /// The chat endpoint, in whatever grammar the wire expects.
    #[serde(default)]
    pub api_base: String,
    /// Everything except `api_base`, forwarded into request bodies.
    #[serde(flatten)]
    pub extra: BTreeMap<String, toml::Value>,
}

/// One `[[models]]` row, or one of a provider's `models` rows.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ProviderModel {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub vision: Option<bool>,
    #[serde(default)]
    pub reasoning: Vec<String>,
    #[serde(default)]
    pub context: Option<u64>,
    #[serde(default)]
    pub max_output: Option<u64>,
}

/// The key variable for a provider id: upper-cased, non-alphanumerics folded
/// to `_`, suffixed `_API_KEY`.
#[must_use]
pub fn default_key_env(id: &str) -> String {
    let mut name: String = id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    name.push_str("_API_KEY");
    name
}

impl Provider {
    /// The variable this provider's key comes from.
    #[must_use]
    pub fn key_env(&self, id: &str) -> String {
        self.api_key_env
            .clone()
            .unwrap_or_else(|| default_key_env(id))
    }

    /// The base used for the model listing: its own when set, otherwise the
    /// chat base with any trailing slash removed.
    #[must_use]
    pub fn models_base(&self) -> String {
        match self
            .api_model_base
            .as_deref()
            .filter(|base| !base.is_empty())
        {
            Some(path) if is_relative_base(path) => {
                resolve_relative_base(&self.kwargs.api_base, path)
            }
            Some(fixed) => fixed.trim_end_matches('/').to_string(),
            None => self.kwargs.api_base.trim_end_matches('/').to_string(),
        }
    }

    /// A keyless local server that needs no host variable: nothing outside
    /// the block has to be found for it to work.
    #[must_use]
    pub fn configured_by_definition(&self) -> bool {
        self.auth.key_optional() && self.api_base_env.is_none()
    }

    /// The kwargs minus `api_base`, as a JSON object ready to merge into a
    /// request body.
    #[must_use]
    pub fn extra_body(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut body = serde_json::Map::new();
        for (key, raw) in &self.kwargs.extra {
            if let Ok(value) = serde_json::to_value(raw) {
                body.insert(key.clone(), value);
            }
        }
        body
    }
}

/// The whole file: providers by id, plus the shared model facts.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProvidersFile {
    #[serde(default)]
    pub providers: BTreeMap<String, Provider>,
    /// Rows under the top-level `[[models]]`, shared by every provider that
    /// serves the id. A provider's own row with the same id wins. This lets a
    /// model keep its window, vision and reasoning ladder through a gateway
    /// (`docs/research/deepseek-adaptation.md`).
    #[serde(default)]
    pub models: Vec<ProviderModel>,
}

impl ProvidersFile {
    /// The static catalog for one provider: shared rows first, then the
    /// provider's own, whose duplicates win downstream.
    #[must_use]
    pub fn catalog(&self, provider: &Provider) -> Vec<ProviderModel> {
        let mut rows = self.models.clone();
        rows.extend(provider.models.iter().cloned());
        rows
    }

    /// The static rows relevant to the route `config` actually calls. Shared
    /// rows are never handed to arbitrary gateways; on the verified native
    /// endpoint they remain the offline fallback list.
    #[must_use]
    pub fn route_catalog(&self, config: &ModelConfig) -> Vec<ProviderModel> {
        use crate::route::Endpoint;
        let mut rows = Vec::new();
        let native = config
            .chat_route()
            .filter(|route| Endpoint::verified(route.endpoint) == Some(Endpoint::DeepSeek));
        if let Some(route) = native {
            rows.extend(
                self.models
                    .iter()
                    .filter(|row| {
                        crate::route::ChatRoute {
                            model: &row.id,
                            ..route
                        }
                        .known_model()
                        .is_some()
                    })
                    .cloned(),
            );
        }
        if let Some(entry) = self.providers.get(&config.provider_id) {
            rows.extend(entry.models.iter().cloned());
        }
        rows
    }

    /// Parse a `providers.toml` document.
    ///
    /// # Errors
    ///
    /// The TOML error, as one string, when the text does not parse.
    pub fn parse(text: &str) -> Result<Self, String> {
        toml::from_str(text).map_err(|err| err.to_string())
    }

    /// The providers compiled into the binary, used when no file exists.
    /// Panics only if the embedded document is broken, which a test covers.
    #[must_use]
    pub fn builtin() -> Self {
        Self::parse(DEFAULT_PROVIDERS_TOML).expect("embedded providers.toml parses")
    }

    /// The built-ins with the user's file laid over them
    /// (`docs/providers/user-providers.md`), alongside one message per
    /// problem encountered.
    ///
    /// New ids add providers; a shipped id is patched key by key — tables
    /// merge recursively and every other value replaces — so a single kwargs
    /// entry can be added without restating the block.
    ///
    /// An unusable block costs only itself: it is skipped, or the shipped
    /// version it patched stays as shipped. `in_use` names the provider a
    /// live session runs on, with the definition its backend was built from.
    /// If the file loses a usable definition of it, that definition is kept,
    /// so a half-saved edit can neither strand the session nor silently
    /// redirect it; a usable edit does apply.
    ///
    /// # Errors
    ///
    /// Why the document is unusable as a whole — malformed TOML, or a
    /// `providers` key that is not a table.
    pub fn with_user_layer(
        text: &str,
        in_use: Option<(&str, &Provider)>,
    ) -> Result<(Self, Vec<String>), String> {
        Self::layered(&builtin_blocks(), text, in_use)
    }

    /// A file standing alone, with none of the shipped providers — what
    /// `ZEROTH_PROVIDERS_FILE` selects, keeping a smoke run to its stub.
    ///
    /// # Errors
    ///
    /// As [`Self::with_user_layer`].
    pub fn standalone(
        text: &str,
        in_use: Option<(&str, &Provider)>,
    ) -> Result<(Self, Vec<String>), String> {
        Self::layered(&toml::Table::new(), text, in_use)
    }

    fn layered(
        base: &toml::Table,
        text: &str,
        in_use: Option<(&str, &Provider)>,
    ) -> Result<(Self, Vec<String>), String> {
        let (blocks, user_models) = split_document(text)?;

        // Anything not inside `providers` or `models` is read by nothing.
        // Usually it is a provider missing its `providers.` prefix, or a
        // table of providers under another tool's name.
        let stray = blocks.stray;
        let mut issues: Vec<String> = stray
            .iter()
            .map(|(key, value)| match value {
                toml::Value::Table(block)
                    if block.contains_key("name") || block.contains_key("kwargs") =>
                {
                    format!("[{key}] is not read — a provider goes under [providers.{key}]")
                }
                toml::Value::Table(_) => {
                    format!("[{key}] is not read — providers go under [providers.<id>]")
                }
                _ if key == "model" => format!("model is not a known key{MODEL_HINT}"),
                _ => format!("{key} is not a known key"),
            })
            .collect();

        let catalog = shared_catalog(user_models, &mut issues);

        let mut providers: BTreeMap<String, Provider> = base
            .iter()
            .filter_map(|(id, raw)| Some((id.clone(), raw.clone().try_into().ok()?)))
            .collect();
        for (id, raw) in blocks.entries {
            let shipped = base.get(&id).and_then(toml::Value::as_table);
            let active = in_use.filter(|(name, _)| *name == id);
            let fate = match (active, shipped) {
                (Some(_), _) => KEPT_IN_USE,
                (None, Some(_)) => "kept the built-in",
                (None, None) => "skipped",
            };
            match read_block(&id, shipped, raw, fate, &mut issues) {
                Some(provider) => {
                    providers.insert(id, provider);
                }
                None => {
                    if let Some((_, running)) = active {
                        providers.insert(id, running.clone());
                    }
                }
            }
        }

        if let Some((id, running)) = in_use
            && !providers.contains_key(id)
        {
            issues.push(format!("providers.{id} is not in the file — {KEPT_IN_USE}"));
            providers.insert(id.to_string(), running.clone());
        }

        Ok((
            Self {
                providers,
                models: catalog,
            },
            issues,
        ))
    }

    /// Provider ids, alphabetically.
    #[must_use]
    pub fn ids(&self) -> Vec<String> {
        self.providers.keys().cloned().collect()
    }

    /// The default provider: `openrouter` if present, otherwise the first id
    /// alphabetically, otherwise none.
    #[must_use]
    pub fn default_provider(&self) -> Option<String> {
        self.providers
            .contains_key("openrouter")
            .then(|| "openrouter".to_string())
            .or_else(|| self.providers.keys().next().cloned())
    }

    #[must_use]
    pub fn get(&self, id: &str) -> Option<&Provider> {
        self.providers.get(id)
    }

    /// Resolve a choice into a callable config, or `None` when the provider
    /// is not in the file (or was dropped for a problem).
    #[must_use]
    pub fn model_config(&self, selection: &Selection) -> Option<ModelConfig> {
        let provider = self.providers.get(&selection.provider_id)?;
        let override_base = selection
            .api_base
            .as_deref()
            .map(str::trim)
            .filter(|base| !base.is_empty());
        let api_base = chat_base(provider, override_base);
        let api_model_base = listing_base(provider, &api_base, override_base);
        let extra_headers = request_headers(provider, &api_base, selection.cache_key.as_deref());

        Some(ModelConfig {
            provider_id: selection.provider_id.clone(),
            provider_name: provider.name.clone(),
            model: selection.model.clone(),
            api_base,
            api_model_base,
            api_key: selection.api_key.clone(),
            auth: provider.auth,
            wire_api: provider.wire_api,
            temperature: selection.temperature,
            thinking: selection.thinking,
            vision: selection.vision,
            context: selection.context,
            max_output: selection
                .max_output
                .or_else(|| static_max_output(provider, &self.models, &selection.model)),
            cache_key: selection.cache_key.clone(),
            service_tier: selection.service_tier.clone(),
            extra_headers,
            extra_body: provider.extra_body(),
            drop_params: provider.drop_params.clone(),
            reasoning_param: provider.reasoning_param,
        })
    }
}

/// The chat base, applying a boundary override through the wire's own
/// grammar. On Ollama both spellings are hosts; elsewhere a bare host is
/// completed from the provider's base (`localhost:1234` → LM Studio's `/v1`)
/// and a path-bearing URL stands as given.
fn chat_base(provider: &Provider, override_base: Option<&str>) -> String {
    match (provider.wire_api, override_base) {
        (WireApi::Ollama, base) => {
            crate::ollama::host_url(base.unwrap_or(&provider.kwargs.api_base))
        }
        (_, Some(base)) => crate::local::base_from_host(base, &provider.kwargs.api_base),
        (_, None) => provider.kwargs.api_base.clone(),
    }
}

/// The listing follows the chat base unless a separate one is named. A
/// relative one resolves against the chat base, so following an overridden
/// host follows that host.
fn listing_base(provider: &Provider, api_base: &str, override_base: Option<&str>) -> String {
    match provider
        .api_model_base
        .as_deref()
        .filter(|base| !base.is_empty())
    {
        Some(path) if is_relative_base(path) => resolve_relative_base(api_base, path),
        Some(fixed) if override_base.is_none() => fixed.trim_end_matches('/').to_string(),
        _ => api_base.trim_end_matches('/').to_string(),
    }
}

/// The output ceiling from static rows: runtime discovery already won in the
/// selection, so this only fills providers whose listing is silent. Provider
/// rows beat shared rows, mirroring the catalog's last-wins rule.
fn static_max_output(provider: &Provider, shared: &[ProviderModel], model: &str) -> Option<u64> {
    provider
        .models
        .iter()
        .rev()
        .chain(shared.iter().rev())
        .find(|row| row.id == model)
        .and_then(|row| row.max_output)
}

/// The block's own headers plus any the base itself demands. OpenCode Go is
/// the backend that needs the latter — a named `User-Agent` with the
/// session's routing id (`docs/providers/opencode.md`); a header the user
/// already wrote wins, so the client identity stays theirs.
fn request_headers(
    provider: &Provider,
    api_base: &str,
    cache_key: Option<&str>,
) -> Vec<(String, String)> {
    let mut headers: Vec<(String, String)> = provider
        .extra_headers
        .iter()
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    for (name, value) in crate::opencode::request_headers(api_base, cache_key) {
        let already = headers
            .iter()
            .any(|(existing, _)| existing.eq_ignore_ascii_case(&name));
        if !already {
            headers.push((name, value));
        }
    }
    headers
}

/// The shipped `[providers.*]` tables exactly as written, before any user
/// block is merged in.
fn builtin_blocks() -> toml::Table {
    let mut document: toml::Table =
        toml::from_str(DEFAULT_PROVIDERS_TOML).expect("embedded providers.toml parses");
    match document.remove("providers") {
        Some(toml::Value::Table(blocks)) => blocks,
        _ => toml::Table::new(),
    }
}

struct SplitDocument {
    entries: toml::Table,
    stray: toml::Table,
}

/// Separate the top-level `providers` and `models` from everything else.
fn split_document(text: &str) -> Result<(SplitDocument, Option<toml::Value>), String> {
    let mut document: toml::Table = toml::from_str(text).map_err(|err| syntax_issue(text, &err))?;
    let entries = match document.remove("providers") {
        None => toml::Table::new(),
        Some(toml::Value::Table(blocks)) => blocks,
        Some(_) => return Err("providers is not a table".to_string()),
    };
    let models = document.remove("models");
    Ok((
        SplitDocument {
            entries,
            stray: document,
        },
        models,
    ))
}

/// The shared catalog after the user's `[[models]]` rows are applied: they
/// add to the shipped rows and replace them by id.
fn shared_catalog(
    user_models: Option<toml::Value>,
    issues: &mut Vec<String>,
) -> Vec<ProviderModel> {
    let mut rows: BTreeMap<String, ProviderModel> = ProvidersFile::builtin()
        .models
        .into_iter()
        .map(|row| (row.id.clone(), row))
        .collect();
    let Some(raw) = user_models else {
        return rows.into_values().collect();
    };
    match raw.try_into::<Vec<ProviderModel>>() {
        Ok(models) => {
            for row in models {
                rows.insert(row.id.clone(), row);
            }
        }
        Err(err) => issues.push(format!("models: {err}")),
    }
    rows.into_values().collect()
}

/// Read one user block, merged over `shipped` when it patches one.
fn read_block(
    id: &str,
    shipped: Option<&toml::Table>,
    raw: toml::Value,
    fate: &str,
    issues: &mut Vec<String>,
) -> Option<Provider> {
    let toml::Value::Table(user) = raw else {
        issues.push(format!("providers.{id} is not a table — {fate}"));
        return None;
    };
    let mut merged = shipped.cloned().unwrap_or_default();
    overlay(&mut merged, user);

    // The spellings as written, so an unknown value can be reported even
    // though the parse folded it into the default.
    let spelling = |key: &str| {
        merged
            .get(key)
            .and_then(toml::Value::as_str)
            .map(str::to_string)
    };
    let (auth_text, wire_text, param_text) = (
        spelling("auth"),
        spelling("wire_api"),
        spelling("reasoning_param"),
    );

    let mut provider: Provider = match toml::Value::Table(merged).try_into() {
        Ok(parsed) => parsed,
        Err(err) => {
            issues.push(format!(
                "providers.{id}: {} — {fate}",
                one_line(&err.to_string())
            ));
            return None;
        }
    };

    // A local server may be nothing but its base; the id is the label the
    // footer and `/login` show.
    if provider.name.trim().is_empty() {
        provider.name = id.to_string();
    }

    report_keys(id, &provider, issues);
    report_folded_values(id, &provider, (auth_text, wire_text, param_text), issues);
    report_required_fields(id, &provider, issues);
    if !base_is_usable(id, &provider, fate, issues) {
        return None;
    }
    Some(provider)
}

/// Unknown keys and unknown-value warnings that do not cost the block.
fn report_keys(id: &str, provider: &Provider, issues: &mut Vec<String>) {
    issues.extend(provider.unread.keys().map(|key| unknown_key_issue(id, key)));
}

fn report_folded_values(
    id: &str,
    provider: &Provider,
    spellings: (Option<String>, Option<String>, Option<String>),
    issues: &mut Vec<String>,
) {
    let (auth_text, wire_text, param_text) = spellings;
    if provider.auth == AuthScheme::ApiKey
        && let Some(auth) = auth_text.filter(|auth| auth != "api_key")
    {
        issues.push(format!(
            "providers.{id}.auth = {auth:?} is not known — using a pasted key"
        ));
    }
    if provider.wire_api == WireApi::Chat
        && let Some(wire) = wire_text.filter(|wire| wire != "chat")
    {
        issues.push(format!(
            "providers.{id}.wire_api = {wire:?} is not known — using chat completions"
        ));
    }
    if provider.reasoning_param == ReasoningParam::Reasoning
        && let Some(param) = param_text.filter(|param| param != "reasoning")
    {
        issues.push(format!(
            "providers.{id}.reasoning_param = {param:?} is not known — using the reasoning object"
        ));
    }
}

fn report_required_fields(id: &str, provider: &Provider, issues: &mut Vec<String>) {
    issues.extend(
        provider
            .drop_params
            .iter()
            .filter(|field| REQUIRED_FIELDS.contains(&field.as_str()))
            .map(|field| {
                format!("providers.{id}.drop_params cannot drop {field:?} — every request needs it")
            }),
    );
}

/// Check the bases: one must exist, and unless this is Ollama it must be an
/// http(s) URL (a listing may instead be a path relative to the chat base).
fn base_is_usable(id: &str, provider: &Provider, fate: &str, issues: &mut Vec<String>) -> bool {
    let base = provider.kwargs.api_base.trim();
    if base.is_empty() && provider.api_base_env.is_none() {
        issues.push(format!(
            "providers.{id} has no api_base under [providers.{id}.kwargs] — {fate}"
        ));
        return false;
    }
    if provider.wire_api == WireApi::Ollama {
        return true;
    }
    let listing = provider
        .api_model_base
        .as_deref()
        .filter(|listing| !is_relative_base(listing.trim()));
    for (key, url) in [("kwargs.api_base", Some(base)), ("api_model_base", listing)] {
        let Some(url) = url.map(str::trim).filter(|url| !url.is_empty()) else {
            continue;
        };
        if !is_http_url(url) {
            issues.push(format!(
                "providers.{id}.{key} {url:?} is not an http(s) URL — {fate}"
            ));
            return false;
        }
    }
    true
}

/// Recursive table merge: tables merge, other values replace.
fn overlay(base: &mut toml::Table, user: toml::Table) {
    for (key, value) in user {
        match (base.get_mut(&key), value) {
            (Some(toml::Value::Table(into)), toml::Value::Table(from)) => overlay(into, from),
            (_, value) => {
                base.insert(key, value);
            }
        }
    }
}

/// The hint for a key nothing reads, in this file's own spelling and in the
/// spellings other tools use — an ignored key is a provider that silently
/// never works.
fn unknown_key_issue(id: &str, key: &str) -> String {
    let advice = match key {
        "api_base" | "base_url" => format!(" — set api_base under [providers.{id}.kwargs]"),
        "env_key" => " — name the key's variable with api_key_env".to_string(),
        "headers" | "http_headers" => {
            format!(" — set headers under [providers.{id}.extra_headers]")
        }
        "api_key" => " — keys are not read from this file: use /login".to_string(),
        "model" | "models" => MODEL_HINT.to_string(),
        _ => String::new(),
    };
    format!("providers.{id}.{key} is not a known key{advice}")
}

/// Why a `model` key is refused: the picker or `ZEROTH_MODEL` chooses it,
/// never the file.
const MODEL_HINT: &str = " — choose a model with /model";

/// What happens to the running provider when a re-read cannot produce a
/// usable definition: keep the one the backend was built with.
const KEPT_IN_USE: &str = "kept the one in use";

fn is_http_url(url: &str) -> bool {
    let lowered = url.to_ascii_lowercase();
    lowered.starts_with("http://") || lowered.starts_with("https://")
}

/// Is this listing written relative to the chat base — `../api/v1`,
/// `./models-api`, `/api/v1`? A host missing its scheme is not relative, and
/// is reported as the bad URL it is.
fn is_relative_base(base: &str) -> bool {
    base.starts_with('.') || base.starts_with('/')
}

/// Resolve a relative listing against the chat base as a browser resolves a
/// link, treating the chat base as a directory. An unparsable chat base
/// leaves the listing on the chat base itself.
fn resolve_relative_base(chat_base: &str, relative: &str) -> String {
    let directory = format!("{}/", chat_base.trim().trim_end_matches('/'));
    url::Url::parse(&directory)
        .and_then(|base| base.join(relative))
        .map_or_else(
            |_| chat_base.trim_end_matches('/').to_string(),
            |joined| joined.as_str().trim_end_matches('/').to_string(),
        )
}

/// A TOML syntax error as one row: `line N, column M: message`.
fn syntax_issue(text: &str, err: &toml::de::Error) -> String {
    let message = one_line(err.message());
    let Some(span) = err.span() else {
        return message;
    };
    let mut start = span.start.min(text.len());
    while !text.is_char_boundary(start) {
        start -= 1;
    }
    let before = &text[..start];
    let line = before.matches('\n').count() + 1;
    let column = before
        .rsplit('\n')
        .next()
        .map_or(0, |row| row.chars().count())
        + 1;
    format!("line {line}, column {column}: {message}")
}

/// Collapse a multi-line TOML error (the key path sits on its own line) into
/// the single row a toast has space for.
fn one_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .filter(|row| !row.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

/// The provider/model/key chosen at the boundary, later resolved by
/// [`ProvidersFile::model_config`].
#[derive(Debug, Clone, Default)]
pub struct Selection {
    pub provider_id: String,
    pub model: String,
    pub api_key: Option<String>,
    pub temperature: Option<f32>,
    /// The active thinking mode, when the model reasons. `None` sends no
    /// reasoning field at all (`docs/providers/reasoning.md`).
    pub thinking: Option<ThinkingMode>,
    /// Whether images are accepted, when known; `Some(false)` makes the
    /// backend degrade an attachment instead of failing the turn.
    pub vision: Option<bool>,
    /// The context window the session gauges against. Only the Ollama wire
    /// transmits it (`options.num_ctx`), so the server's window and the
    /// gauge's number agree (`docs/providers/ollama.md`).
    pub context: Option<u64>,
    /// The model's output ceiling, when known — an upper bound the request
    /// is clamped to (see [`ModelConfig::output_cap`]).
    pub max_output: Option<u64>,
    /// A base resolved at the boundary from a host variable (Ollama's
    /// `OLLAMA_HOST`), replacing the file's when non-empty.
    pub api_base: Option<String>,
    /// A per-session cache-affinity key, sent as `prompt_cache_key` (and
    /// OpenRouter's `session_id`) so requests reuse one warm cache
    /// (`docs/providers/prompt-caching.md`).
    pub cache_key: Option<String>,
    /// The chosen speed tier's wire id, sent as `service_tier`; `None` is
    /// standard and sends nothing.
    pub service_tier: Option<String>,
}

/// The identity of one route to a model: provider instance, base, dialect
/// and the exact model id. Two routes to the same string are two models.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RouteKey {
    pub provider_id: String,
    /// Distinguishes deployments that share a provider id.
    pub api_base: String,
    pub wire_api: WireApi,
    /// The id as sent — never normalized.
    pub model: String,
}

/// Everything a client needs to make a request.
#[derive(Debug, Clone, Default)]
pub struct ModelConfig {
    pub provider_id: String,
    pub provider_name: String,
    pub model: String,
    /// Base for chat requests (`{api_base}/chat/completions`).
    pub api_base: String,
    /// Base for listings (`{api_model_base}/models`).
    pub api_model_base: String,
    pub api_key: Option<String>,
    /// How the key is presented (see [`AuthScheme`]).
    pub auth: AuthScheme,
    /// The dialect the request uses (see [`WireApi`]).
    pub wire_api: WireApi,
    pub temperature: Option<f32>,
    pub thinking: Option<ThinkingMode>,
    pub vision: Option<bool>,
    pub context: Option<u64>,
    pub max_output: Option<u64>,
    pub cache_key: Option<String>,
    pub service_tier: Option<String>,
    pub extra_headers: Vec<(String, String)>,
    /// Provider kwargs merged into the body (e.g. `venice_parameters`).
    pub extra_body: serde_json::Map<String, serde_json::Value>,
    /// Fields the server refuses, removed by [`Self::drop_refused`].
    pub drop_params: Vec<String>,
    /// The object a thinking mode rides in on the chat wire.
    pub reasoning_param: ReasoningParam,
}

/// Fields every request needs; [`ModelConfig::drop_refused`] never removes
/// them, because a body without a model or stream is no request.
const REQUIRED_FIELDS: [&str; 2] = ["model", "stream"];

impl ModelConfig {
    /// The route these settings call, for capability and cache identity.
    #[must_use]
    pub fn route_key(&self) -> RouteKey {
        RouteKey {
            provider_id: self.provider_id.clone(),
            api_base: self.api_base.clone(),
            wire_api: self.wire_api,
            model: self.model.clone(),
        }
    }

    /// Remove the fields the provider's server rejects. Called last on every
    /// wire, after kwargs and thinking have been merged, so no earlier step
    /// can reintroduce them. The model and stream flag always stay.
    pub fn drop_refused(&self, fields: &mut serde_json::Map<String, serde_json::Value>) {
        for field in &self.drop_params {
            if !REQUIRED_FIELDS.contains(&field.as_str()) {
                fields.remove(field);
            }
        }
    }

    /// A bare OpenAI config, used by tests and as the fallback shape.
    #[must_use]
    pub fn fallback() -> Self {
        Self {
            provider_id: "openai".into(),
            provider_name: "OpenAI".into(),
            model: "gpt-4o-mini".into(),
            api_base: "https://api.openai.com/v1".into(),
            api_model_base: "https://api.openai.com/v1".into(),
            api_key: None,
            auth: AuthScheme::ApiKey,
            wire_api: WireApi::Chat,
            temperature: None,
            thinking: None,
            vision: None,
            context: None,
            max_output: None,
            cache_key: None,
            service_tier: None,
            extra_headers: Vec::new(),
            extra_body: serde_json::Map::new(),
            drop_params: Vec::new(),
            reasoning_param: ReasoningParam::Reasoning,
        }
    }

    /// The chat route used to look up per-endpoint capabilities, if this is
    /// one. Subscription auth may swap in a different builtin base; the
    /// verified DeepSeek/OpenRouter routes use keys.
    #[must_use]
    pub fn chat_route(&self) -> Option<crate::route::ChatRoute<'_>> {
        let plain = self.wire_api == WireApi::Chat
            && self.auth == AuthScheme::ApiKey
            && !self.extra_body.contains_key("model");
        plain.then_some(crate::route::ChatRoute {
            provider: &self.provider_id,
            endpoint: self.api_base.trim_end_matches('/'),
            model: &self.model,
        })
    }

    /// The local capability row for a verified route, used while its listing
    /// is sparse or pending. An overridden wire format means the user's own
    /// configuration decides.
    #[must_use]
    pub fn known_chat_model(&self) -> Option<crate::route::KnownChatModel> {
        let model = self.chat_route()?.known_model()?;
        use crate::route::Endpoint;
        match (model.endpoint, self.reasoning_param) {
            (Endpoint::DeepSeek, ReasoningParam::DeepSeek)
            | (Endpoint::OpenRouter, ReasoningParam::Reasoning) => Some(model),
            _ => None,
        }
    }

    /// The thinking mode actually sent: an unsupported one is dropped, not
    /// translated into a different mode.
    #[must_use]
    pub fn effective_chat_thinking(&self) -> Option<ThinkingMode> {
        let requested = self.thinking?;
        match self.known_chat_model() {
            Some(model) => model.wire_mode(requested),
            None => Some(requested),
        }
    }

    /// Whether this verified route expects native DeepSeek's separate
    /// assistant reasoning field. Never guessed from a model name.
    #[must_use]
    pub fn needs_reasoning_content(&self) -> bool {
        self.chat_route()
            .and_then(|route| route.known_model())
            .is_some()
    }

    /// The output cap to ask for: the known ceiling clamped to the wire's
    /// conservative default. Asking a gateway for the full 384K would make
    /// it reserve credits for a reply that cannot happen. `None` or `0`
    /// means unknown and leaves the default.
    #[must_use]
    pub fn output_cap(&self, default: u64) -> u64 {
        self.max_output
            .filter(|cap| *cap > 0)
            .map_or(default, |cap| cap.min(default))
    }

    /// Whether this can talk to a real endpoint: a base and, unless the
    /// scheme makes it optional, a non-empty key.
    #[must_use]
    pub fn is_usable(&self) -> bool {
        let keyed = self.api_key.as_ref().is_some_and(|key| !key.is_empty());
        !self.api_base.is_empty() && (keyed || self.auth.key_optional())
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    /// The smallest complete provider a user writes.
    const GROQ: &str = r#"
[providers.groq]
name = "Groq"
description = "Fast inference on open models."
api_key_url = "https://console.groq.com/keys"

[providers.groq.kwargs]
api_base = "https://api.groq.com/openai/v1"
"#;

    /// A user file laid over the built-ins, the way a session reads it.
    fn layer(text: &str) -> (ProvidersFile, Vec<String>) {
        ProvidersFile::with_user_layer(text, None).expect("a TOML document")
    }

    fn deepseek() -> ProvidersFile {
        ProvidersFile::builtin()
    }

    // ---- the shipped file ----

    #[test]
    fn the_shipped_table_reads_its_providers_and_catalog() {
        let file = deepseek();
        let ids = file.ids();
        assert!(ids.contains(&"openrouter".to_string()));
        assert!(!ids.contains(&"venice".to_string()), "a0 rows are gone");

        let native = file.get("deepseek").expect("shipped");
        assert_eq!(native.kwargs.api_base, "https://api.deepseek.com");
        assert_eq!(native.reasoning_param, ReasoningParam::DeepSeek);
        assert!(native.models.is_empty());

        assert_eq!(file.models.len(), 2);
        let flash = &file.models[0];
        assert_eq!(flash.id, "deepseek-flash");
        assert_eq!(flash.reasoning, ["low", "high", "max"]);
        assert_eq!(flash.vision, Some(true));
        assert_eq!(file.models[1].id, "deepseek-v4-pro");
        assert_eq!(file.models[1].max_output, Some(384_000));
        assert_eq!(file.catalog(native).len(), 2);
    }

    #[test]
    fn a_shipped_block_carries_its_name_and_bases() {
        let file = deepseek();
        let openrouter = file.get("openrouter").expect("shipped");
        assert_eq!(openrouter.name, "OpenRouter");
        assert_eq!(openrouter.kwargs.api_base, "https://openrouter.ai/api/v1");
        assert_eq!(openrouter.models_base(), "https://openrouter.ai/api/v1");
    }

    #[test]
    fn openrouter_ships_the_attribution_headers() {
        let file = deepseek();
        let headers = &file.get("openrouter").unwrap().extra_headers;
        let at = |key: &str| headers.get(key).map(String::as_str);
        assert_eq!(at("HTTP-Referer"), Some("https://github.com/yxxbc/zeroth"));
        assert_eq!(at("X-OpenRouter-Title"), Some("Zeroth"));
        assert_eq!(at("X-OpenRouter-Categories"), Some("cli-agent"));
    }

    #[test]
    fn cline_uses_the_public_compatible_endpoint_and_a_private_listing() {
        let file = deepseek();
        let cline = file.get("cline").expect("shipped");
        assert_eq!(cline.name, "Cline");
        assert_eq!(cline.kwargs.api_base, "https://api.cline.bot/api/v1");
        assert_eq!(cline.models_base(), "https://api.cline.bot/api/v1/ai/cline");
        assert_eq!(cline.key_env("cline"), "CLINE_API_KEY");
        assert_eq!(cline.auth, AuthScheme::ApiKey);
        assert_eq!(cline.wire_api, WireApi::Chat);
        assert_eq!(
            cline.api_key_url.as_deref(),
            Some("https://app.cline.bot/dashboard/account")
        );
    }

    // ---- keys, bases, bodies ----

    #[test]
    fn a_key_variable_defaults_from_the_id_and_may_be_named() {
        let file = deepseek();
        let openrouter = file.get("openrouter").unwrap();
        assert_eq!(openrouter.key_env("openrouter"), "OPENROUTER_API_KEY");
        assert_eq!(openrouter.key_env("sambanova"), "SAMBANOVA_API_KEY");

        let custom = ProvidersFile::parse(
            "[providers.custom]\nname = \"C\"\napi_key_env = \"MY_SECRET\"\n[providers.custom.kwargs]\napi_base = \"https://x/v1\"\n",
        )
        .unwrap();
        assert_eq!(custom.get("custom").unwrap().key_env("custom"), "MY_SECRET");
    }

    #[test]
    fn punctuation_in_an_id_cannot_reach_an_env_var_name() {
        assert_eq!(default_key_env("my-provider.v2"), "MY_PROVIDER_V2_API_KEY");
        let file = ProvidersFile::parse(
            "[providers.my-provider]\nname = \"X\"\n[providers.my-provider.kwargs]\napi_base = \"https://x/v1\"\n",
        )
        .unwrap();
        assert_eq!(
            file.get("my-provider").unwrap().key_env("my-provider"),
            "MY_PROVIDER_API_KEY"
        );
    }

    #[test]
    fn the_listing_base_prefers_its_own_and_trims_the_slash() {
        let split = ProvidersFile::parse(
            "[providers.split]\nname = \"S\"\napi_model_base = \"https://models.example/v1\"\n[providers.split.kwargs]\napi_base = \"https://chat.example/v1\"\n",
        )
        .unwrap();
        let split = split.get("split").unwrap();
        assert_eq!(split.models_base(), "https://models.example/v1");
        assert_eq!(split.kwargs.api_base, "https://chat.example/v1");

        let single = ProvidersFile::parse(
            "[providers.single]\nname = \"S\"\n[providers.single.kwargs]\napi_base = \"https://one.example/v1/\"\n",
        )
        .unwrap();
        let single = single.get("single").unwrap();
        assert!(single.api_model_base.is_none());
        assert_eq!(single.models_base(), "https://one.example/v1");
    }

    #[test]
    fn nested_kwargs_become_body_parameters_but_the_base_does_not() {
        let file = ProvidersFile::parse(
            r#"
[providers.custom]
name = "C"
[providers.custom.kwargs]
api_base = "https://custom.example/v1"
[providers.custom.kwargs.venice_parameters]
include_venice_system_prompt = false
"#,
        )
        .unwrap();
        let body = file.get("custom").unwrap().extra_body();
        assert_eq!(
            body["venice_parameters"]["include_venice_system_prompt"],
            serde_json::json!(false)
        );
        assert!(body["venice_parameters"].get("disable_thinking").is_none());
        assert!(!body.contains_key("api_base"));
    }

    // ---- wire formats and auth ----

    #[test]
    fn the_wire_defaults_to_chat_and_each_known_value_is_read() {
        let file = deepseek();
        assert_eq!(file.get("openrouter").unwrap().wire_api, WireApi::Chat);
        assert_eq!(ModelConfig::fallback().wire_api, WireApi::Chat);

        for (spelling, wire) in [
            ("responses", WireApi::Responses),
            ("anthropic", WireApi::Anthropic),
            ("ollama", WireApi::Ollama),
        ] {
            let text = format!(
                "[providers.p]\nname = \"P\"\nwire_api = \"{spelling}\"\n[providers.p.kwargs]\napi_base = \"https://x/v1\"\n"
            );
            let parsed = ProvidersFile::parse(&text).unwrap();
            assert_eq!(parsed.get("p").unwrap().wire_api, wire, "{spelling}");
        }
        let unknown = ProvidersFile::parse(
            "[providers.p]\nname = \"P\"\nwire_api = \"telepathy\"\n[providers.p.kwargs]\napi_base = \"https://x/v1\"\n",
        )
        .unwrap();
        assert_eq!(unknown.get("p").unwrap().wire_api, WireApi::Chat);
    }

    #[test]
    fn an_unknown_auth_scheme_becomes_a_pasted_key() {
        let file = ProvidersFile::parse(
            "[providers.x]\nname = \"X\"\nauth = \"retina-scan\"\n[providers.x.kwargs]\napi_base = \"https://x/v1\"\n",
        )
        .expect("still parses");
        assert_eq!(file.get("x").unwrap().auth, AuthScheme::ApiKey);
    }

    #[test]
    fn the_shipped_file_sets_no_key_the_parse_ignores() {
        let file = deepseek();
        assert!(!file.ids().is_empty());
        for id in file.ids() {
            let provider = file.get(&id).unwrap();
            assert!(
                provider.unread.is_empty(),
                "providers.{id} sets {:?}",
                provider.unread.keys().collect::<Vec<_>>()
            );
            assert!(!provider.name.trim().is_empty(), "providers.{id}");
        }
    }

    #[test]
    fn an_unread_key_survives_the_parse_for_reporting() {
        let file = ProvidersFile::parse(
            "[providers.p]\nname = \"P\"\ndescripton = \"typo\"\n[providers.p.kwargs]\napi_base = \"https://x/v1\"\n",
        )
        .unwrap();
        let provider = file.get("p").unwrap();
        assert!(provider.description.is_none());
        assert_eq!(provider.unread.keys().collect::<Vec<_>>(), ["descripton"]);
        assert!(!provider.unread.contains_key("api_base"));
    }

    #[test]
    fn the_default_provider_is_openrouter_else_alphabetical() {
        assert_eq!(deepseek().default_provider().as_deref(), Some("openrouter"));
        let file = ProvidersFile::parse(
            "[providers.zzz]\nname = \"Z\"\n[providers.zzz.kwargs]\napi_base = \"https://z/v1\"\n[providers.aaa]\nname = \"A\"\n[providers.aaa.kwargs]\napi_base = \"https://a/v1\"\n",
        )
        .unwrap();
        assert_eq!(file.default_provider().as_deref(), Some("aaa"));
    }

    // ---- resolving a selection ----

    fn pick(provider: &str, model: &str) -> Selection {
        Selection {
            provider_id: provider.to_string(),
            model: model.to_string(),
            ..Selection::default()
        }
    }

    #[test]
    fn a_selection_resolves_into_a_usable_config() {
        let file = deepseek();
        let cfg = file
            .model_config(&Selection {
                api_key: Some("sk-test".to_string()),
                temperature: Some(0.7),
                ..pick("openrouter", "anthropic/claude-3.5-haiku")
            })
            .expect("resolves");
        assert_eq!(cfg.model, "anthropic/claude-3.5-haiku");
        assert_eq!(cfg.api_base, "https://openrouter.ai/api/v1");
        assert_eq!(cfg.provider_name, "OpenRouter");
        assert!(cfg.is_usable());
    }

    #[test]
    fn an_unknown_provider_resolves_to_nothing() {
        assert!(
            deepseek()
                .model_config(&Selection {
                    provider_id: "nope".to_string(),
                    ..Selection::default()
                })
                .is_none()
        );
    }

    #[test]
    fn vision_context_and_tier_ride_along() {
        let file = deepseek();
        let vision = file
            .model_config(&Selection {
                api_key: Some("k".to_string()),
                vision: Some(false),
                ..pick("openrouter", "openai/gpt-oss-120b")
            })
            .unwrap();
        assert_eq!(vision.vision, Some(false));
        assert_eq!(ModelConfig::fallback().vision, None);

        let window = file
            .model_config(&Selection {
                context: Some(32_768),
                ..pick("ollama", "qwen3:8b")
            })
            .unwrap();
        assert_eq!(window.context, Some(32_768));
        assert_eq!(ModelConfig::fallback().context, None);

        let tier = file
            .model_config(&Selection {
                service_tier: Some("priority".to_string()),
                ..pick("openrouter", "openai/gpt-5.5")
            })
            .unwrap();
        assert_eq!(tier.service_tier.as_deref(), Some("priority"));
        let standard = file
            .model_config(&Selection {
                service_tier: None,
                ..pick("openrouter", "openai/gpt-5.5")
            })
            .unwrap();
        assert_eq!(standard.service_tier, None);
    }

    #[test]
    fn the_static_output_cap_is_the_model_ceiling_not_the_request() {
        let file = deepseek();
        let cfg = file
            .model_config(&pick("deepseek", "deepseek-flash"))
            .expect("resolves");
        assert_eq!(cfg.max_output, Some(384_000));
        assert_eq!(
            cfg.output_cap(zeroth_model::limits::DEFAULT_MAX_OUTPUT_TOKENS),
            zeroth_model::limits::DEFAULT_MAX_OUTPUT_TOKENS
        );
        assert_eq!(cfg.output_cap(8_000), 8_000);

        let runtime = file
            .model_config(&Selection {
                max_output: Some(8_000),
                ..pick("deepseek", "deepseek-flash")
            })
            .unwrap();
        assert_eq!(runtime.max_output, Some(8_000));
        assert_eq!(runtime.output_cap(16_000), 8_000);
    }

    #[test]
    fn a_cache_affinity_key_rides_along() {
        let file = deepseek();
        let cfg = file
            .model_config(&Selection {
                api_key: Some("k".to_string()),
                cache_key: Some("zeroth-42".to_string()),
                ..pick("openrouter", "openai/gpt-4o-mini")
            })
            .unwrap();
        assert_eq!(cfg.cache_key.as_deref(), Some("zeroth-42"));
        assert_eq!(ModelConfig::fallback().cache_key, None);
    }

    #[test]
    fn a_config_needs_a_base_and_a_key_unless_the_key_is_optional() {
        let mut cfg = ModelConfig::fallback();
        assert!(!cfg.is_usable());
        cfg.api_key = Some(String::new());
        assert!(!cfg.is_usable());
        cfg.api_key = Some("k".to_string());
        assert!(cfg.is_usable());
    }

    #[test]
    fn malformed_toml_is_an_error() {
        assert!(ProvidersFile::parse("this is not = = toml").is_err());
    }

    #[test]
    fn a_client_identity_of_the_users_owns_the_user_agent() {
        let text = r#"
[providers.opencode_go]
name = "OpenCode Go"

[providers.opencode_go.extra_headers]
User-Agent = "my-agent/2.0"

[providers.opencode_go.kwargs]
api_base = "https://opencode.ai/inference/go/openai/v1"
"#;
        let cfg = layer(text)
            .0
            .model_config(&Selection {
                api_key: Some("k".to_string()),
                cache_key: Some("zeroth-42".to_string()),
                ..pick("opencode_go", "m")
            })
            .unwrap();
        let header = |name: &str| {
            cfg.extra_headers
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
        };
        assert_eq!(header("user-agent"), Some("my-agent/2.0"));
        assert_eq!(header("x-opencode-session"), Some("zeroth-42"));
    }

    // ---- the local wires ----

    #[test]
    fn two_providers_never_share_a_key_variable() {
        let file = deepseek();
        let mut owner: std::collections::BTreeMap<String, String> = Default::default();
        for id in file.ids() {
            let var = file.get(&id).unwrap().key_env(&id);
            assert!(
                owner.insert(var.clone(), id.clone()).is_none(),
                "{var} is read twice"
            );
        }
    }

    #[test]
    fn ollama_ships_as_a_local_server_and_a_cloud_one() {
        let file = deepseek();
        let local = file.get("ollama").unwrap();
        assert_eq!(local.wire_api, WireApi::Ollama);
        assert_eq!(local.auth, AuthScheme::OptionalKey);
        assert_eq!(local.key_env("ollama"), "OLLAMA_HOST_API_KEY");
        assert_eq!(local.api_base_env.as_deref(), Some("OLLAMA_HOST"));
        assert_eq!(local.kwargs.api_base, "http://127.0.0.1:11434");

        let cloud = file.get("ollama_cloud").unwrap();
        assert_eq!(cloud.wire_api, WireApi::Ollama);
        assert_eq!(cloud.auth, AuthScheme::ApiKey);
        assert_eq!(cloud.key_env("ollama_cloud"), "OLLAMA_API_KEY");
        assert_eq!(cloud.api_base_env, None);
        assert_eq!(cloud.kwargs.api_base, "https://ollama.com");
    }

    #[test]
    fn lm_studio_is_a_keyless_chat_server_with_a_native_listing() {
        let file = deepseek();
        let local = file.get("lmstudio").unwrap();
        assert_eq!(local.name, "LM Studio");
        assert_eq!(local.auth, AuthScheme::OptionalKey);
        assert_eq!(local.wire_api, WireApi::Chat);
        assert_eq!(local.key_env("lmstudio"), "LM_API_TOKEN");
        assert_eq!(local.api_base_env.as_deref(), Some("LMSTUDIO_HOST"));
        assert_eq!(local.kwargs.api_base, "http://127.0.0.1:1234/v1");
        assert_eq!(local.api_model_base.as_deref(), Some("../api/v1"));
        assert_eq!(local.models_base(), "http://127.0.0.1:1234/api/v1");
    }

    #[test]
    fn llama_cpp_is_a_keyless_server_that_follows_a_host_override() {
        let file = deepseek();
        let local = file.get("llamacpp").unwrap();
        assert_eq!(local.name, "llama.cpp");
        assert_eq!(local.auth, AuthScheme::OptionalKey);
        assert_eq!(local.wire_api, WireApi::Chat);
        assert_eq!(local.key_env("llamacpp"), "LLAMA_API_KEY");
        assert_eq!(local.api_base_env.as_deref(), Some("LLAMACPP_HOST"));
        assert!(!local.configured_by_definition());
        assert_eq!(local.models_base(), "http://127.0.0.1:8080/v1");

        let remote = file
            .model_config(&Selection {
                api_base: Some("gpu-box:9931".into()),
                ..pick("llamacpp", "local-gguf")
            })
            .expect("resolves without a key");
        assert_eq!(remote.api_base, "http://gpu-box:9931/v1");
        assert_eq!(remote.api_model_base, remote.api_base);
    }

    #[test]
    fn a_relative_listing_follows_the_chat_base_it_is_given() {
        let file = deepseek();
        let at = |host: Option<&str>| {
            file.model_config(&Selection {
                api_base: host.map(str::to_string),
                ..pick("lmstudio", "m")
            })
            .unwrap()
        };
        let local = at(None);
        assert_eq!(local.api_base, "http://127.0.0.1:1234/v1");
        assert_eq!(local.api_model_base, "http://127.0.0.1:1234/api/v1");

        let remote = at(Some("http://gpu-box:1234/v1"));
        assert_eq!(remote.api_base, "http://gpu-box:1234/v1");
        assert_eq!(remote.api_model_base, "http://gpu-box:1234/api/v1");

        let proxied = at(Some("https://proxy.example/lmstudio/v1"));
        assert_eq!(proxied.api_base, "https://proxy.example/lmstudio/v1");
        assert_eq!(
            proxied.api_model_base,
            "https://proxy.example/lmstudio/api/v1"
        );
    }

    #[test]
    fn a_bare_host_override_is_completed_on_a_chat_wire() {
        let file = deepseek();
        let at = |host: &str| {
            file.model_config(&Selection {
                api_base: Some(host.to_string()),
                ..pick("lmstudio", "m")
            })
            .unwrap()
        };
        let typed = at("localhost:1234");
        assert_eq!(typed.api_base, "http://localhost:1234/v1");
        assert_eq!(typed.api_model_base, "http://localhost:1234/api/v1");
        assert_eq!(at("gpu-box").api_base, "http://gpu-box:1234/v1");
        assert_eq!(
            at("https://lms.example.com/openai").api_base,
            "https://lms.example.com/openai"
        );
    }

    #[test]
    fn a_relative_listing_must_be_a_path_and_a_bare_host_is_refused() {
        let ok = layer(
            "[providers.lab]\nname = \"Lab\"\napi_model_base = \"../api/v1\"\n[providers.lab.kwargs]\napi_base = \"http://lab:1234/v1\"\n",
        );
        assert!(ok.1.is_empty(), "{:?}", ok.1);
        assert_eq!(
            ok.0.get("lab").unwrap().models_base(),
            "http://lab:1234/api/v1"
        );

        let bad = layer(
            "[providers.lab]\nname = \"Lab\"\napi_model_base = \"lab:1234/api/v1\"\n[providers.lab.kwargs]\napi_base = \"http://lab:1234/v1\"\n",
        );
        assert!(bad.0.get("lab").is_none());
        assert!(
            bad.1
                .iter()
                .any(|issue| issue.contains("is not an http(s) URL")),
            "{:?}",
            bad.1
        );
    }

    #[test]
    fn an_ollama_override_is_read_in_ollamas_host_grammar() {
        let file = deepseek();
        let cfg = file
            .model_config(&Selection {
                api_base: Some("myhost:11434".to_string()),
                ..pick("ollama", "qwen3:8b")
            })
            .unwrap();
        assert_eq!(cfg.api_base, "http://myhost:11434");
        assert_eq!(cfg.api_model_base, "http://myhost:11434");

        let plain = file.model_config(&pick("ollama", "qwen3:8b")).unwrap();
        assert_eq!(plain.api_base, "http://127.0.0.1:11434");

        let empty = file
            .model_config(&Selection {
                api_base: Some(String::new()),
                ..pick("ollama", "qwen3:8b")
            })
            .unwrap();
        assert_eq!(empty.api_base, "http://127.0.0.1:11434");

        let other = file
            .model_config(&Selection {
                api_base: Some("https://proxy.example/v1/".to_string()),
                ..pick("openrouter", "m")
            })
            .unwrap();
        assert_eq!(other.api_base, "https://proxy.example/v1");
        assert_eq!(other.api_model_base, "https://proxy.example/v1");
    }

    // ---- the user layer ----

    #[test]
    fn a_user_block_is_added_beside_every_shipped_one() {
        let (file, issues) = layer(GROQ);
        assert!(issues.is_empty(), "{issues:?}");
        let groq = file.get("groq").expect("added");
        assert_eq!(groq.name, "Groq");
        assert_eq!(groq.kwargs.api_base, "https://api.groq.com/openai/v1");
        assert!(file.get("openrouter").is_some());
    }

    #[test]
    fn an_empty_layer_is_the_shipped_table_unchanged() {
        let (file, issues) = layer("");
        assert!(issues.is_empty());
        assert_eq!(file.ids(), deepseek().ids());
        assert_eq!(file.models, deepseek().models);
    }

    #[test]
    fn a_block_naming_a_shipped_provider_patches_it() {
        let (file, issues) =
            layer("[providers.openrouter.kwargs]\napi_base = \"https://proxy.example/v1\"\n");
        assert!(issues.is_empty(), "{issues:?}");
        let openrouter = file.get("openrouter").expect("patched");
        assert_eq!(openrouter.kwargs.api_base, "https://proxy.example/v1");
        assert!(
            openrouter.description.is_some(),
            "the shipped keys it did not restate survive"
        );
        assert_eq!(
            openrouter.api_model_base.as_deref(),
            Some("https://openrouter.ai/api/v1")
        );
        assert_eq!(openrouter.key_env("openrouter"), "OPENROUTER_API_KEY");
    }

    #[test]
    fn a_patch_of_a_shipped_provider_keeps_its_bases() {
        let (file, issues) =
            layer("[providers.deepseek.kwargs]\napi_base = \"https://deepseek-proxy/v1\"\n");
        assert!(issues.is_empty(), "{issues:?}");
        let deepseek = file.get("deepseek").unwrap();
        assert_eq!(deepseek.kwargs.api_base, "https://deepseek-proxy/v1");
        assert_eq!(
            deepseek.api_model_base.as_deref(),
            Some("https://api.deepseek.com")
        );
        assert_eq!(deepseek.reasoning_param, ReasoningParam::DeepSeek);
    }

    #[test]
    fn a_scalar_replaces_the_shipped_value_instead_of_merging() {
        let (file, issues) = layer("[providers.openrouter]\nname = \"OR\"\n");
        assert!(issues.is_empty());
        let openrouter = file.get("openrouter").unwrap();
        assert_eq!(openrouter.name, "OR");
        assert_eq!(openrouter.kwargs.api_base, "https://openrouter.ai/api/v1");
    }

    #[test]
    fn a_toml_error_is_one_row_with_its_location() {
        let text = "[providers.groq]\nname = \"Groq\"\napi_base https://x\n";
        let reason = ProvidersFile::with_user_layer(text, None).expect_err("not TOML");
        assert!(reason.starts_with("line 3, column "), "{reason}");
        assert!(!reason.contains('\n'));
        assert!(!reason.contains(" — "), "no fallback named: {reason}");
    }

    #[test]
    fn a_blank_or_missing_name_falls_back_to_the_id() {
        let (file, issues) =
            layer("[providers.customlocal.kwargs]\napi_base = \"http://localhost:8080/v1\"\n");
        assert!(issues.is_empty());
        assert_eq!(file.get("customlocal").unwrap().name, "customlocal");

        let (file, issues) = layer(
            "[providers.customlocal]\nname = \"  \"\n[providers.customlocal.kwargs]\napi_base = \"http://localhost:8080/v1\"\n",
        );
        assert!(issues.is_empty());
        assert_eq!(file.get("customlocal").unwrap().name, "customlocal");
    }

    #[test]
    fn a_new_block_without_a_chat_base_is_skipped_with_a_reason() {
        let (file, issues) = layer("[providers.groq]\nname = \"Groq\"\n");
        assert!(file.get("groq").is_none());
        assert_eq!(
            issues,
            ["providers.groq has no api_base under [providers.groq.kwargs] — skipped"]
        );
    }

    #[test]
    fn a_host_variable_completes_a_block_with_no_base() {
        let (file, issues) =
            layer("[providers.lab]\nname = \"Lab\"\napi_base_env = \"LAB_HOST\"\n");
        assert!(issues.is_empty(), "{issues:?}");
        assert!(file.get("lab").is_some());
    }

    #[test]
    fn a_base_at_the_wrong_level_is_told_where_it_belongs() {
        for key in ["api_base", "base_url"] {
            let text = format!(
                "[providers.groq]\nname = \"Groq\"\n{key} = \"https://api.groq.com/openai/v1\"\n"
            );
            let (file, issues) = layer(&text);
            assert!(file.get("groq").is_none(), "{key}");
            assert_eq!(
                issues,
                [
                    format!(
                        "providers.groq.{key} is not a known key — set api_base under [providers.groq.kwargs]"
                    ),
                    "providers.groq has no api_base under [providers.groq.kwargs] — skipped"
                        .to_string(),
                ]
            );
        }
    }

    #[test]
    fn an_unknown_key_is_reported_without_losing_the_provider() {
        let (file, issues) = layer(
            r#"
[providers.groq]
name = "Groq"
descripton = "typo"

[providers.groq.kwargs]
api_base = "https://api.groq.com/openai/v1"
"#,
        );
        assert!(file.get("groq").is_some());
        assert_eq!(issues, ["providers.groq.descripton is not a known key"]);
    }

    #[test]
    fn keys_other_tools_spell_differently_get_a_pointed_hint() {
        let cases = [
            (
                "env_key = \"GROQ_KEY\"",
                "providers.groq.env_key is not a known key — name the key's variable with api_key_env",
            ),
            (
                "http_headers = { X-Team = \"a\" }",
                "providers.groq.http_headers is not a known key — set headers under [providers.groq.extra_headers]",
            ),
            (
                "headers = { X-Team = \"a\" }",
                "providers.groq.headers is not a known key — set headers under [providers.groq.extra_headers]",
            ),
            (
                "api_key = \"gsk_live\"",
                "providers.groq.api_key is not a known key — keys are not read from this file: use /login",
            ),
            (
                "model = \"llama-3.3-70b-versatile\"",
                "providers.groq.model is not a known key — choose a model with /model",
            ),
        ];
        for (line, expected) in cases {
            let text = format!(
                "[providers.groq]\nname = \"Groq\"\n{line}\n[providers.groq.kwargs]\napi_base = \"https://api.groq.com/openai/v1\"\n"
            );
            let (file, issues) = layer(&text);
            assert!(file.get("groq").is_some(), "{line}");
            assert_eq!(issues, [expected]);
            assert!(!issues[0].contains("gsk_live"), "a key is never echoed");
        }
    }

    #[test]
    fn a_wrongly_typed_block_costs_only_itself() {
        let text = format!(
            r#"
[providers.broken]
name = "Broken"
extra_headers = "not a table"

[providers.broken.kwargs]
api_base = "https://broken.example/v1"
{GROQ}"#
        );
        let (file, issues) = layer(&text);
        assert!(file.get("broken").is_none());
        assert!(file.get("groq").is_some(), "the next block still loads");
        assert_eq!(issues.len(), 1, "{issues:?}");
        assert!(issues[0].starts_with("providers.broken: "), "{issues:?}");
        assert!(issues[0].contains("extra_headers"), "{issues:?}");
        assert!(issues[0].ends_with(" — skipped"), "{issues:?}");
        assert!(!issues[0].contains('\n'));
    }

    #[test]
    fn a_broken_patch_leaves_the_shipped_provider_alone() {
        let (file, issues) = layer("[providers.openrouter]\nextra_headers = \"x\"\n");
        let builtin = deepseek();
        assert_eq!(
            file.get("openrouter").unwrap().extra_headers,
            builtin.get("openrouter").unwrap().extra_headers
        );
        assert_eq!(issues.len(), 1, "{issues:?}");
        assert!(issues[0].starts_with("providers.openrouter: "));
        assert!(issues[0].ends_with(" — kept the built-in"));
    }

    #[test]
    fn a_provider_that_is_not_a_table_is_refused() {
        let (file, issues) = layer("[providers]\ngroq = \"x\"\n");
        assert!(file.get("groq").is_none());
        assert_eq!(issues, ["providers.groq is not a table — skipped"]);
    }

    #[test]
    fn a_base_without_a_scheme_is_refused_on_every_field() {
        let chat = layer(
            "[providers.groq]\nname = \"Groq\"\n[providers.groq.kwargs]\napi_base = \"api.groq.com/openai/v1\"\n",
        );
        assert!(chat.0.get("groq").is_none());
        assert_eq!(
            chat.1,
            [
                "providers.groq.kwargs.api_base \"api.groq.com/openai/v1\" is not an http(s) URL — skipped"
            ]
        );

        let listing = layer(
            "[providers.groq]\nname = \"Groq\"\napi_model_base = \"models.example\"\n[providers.groq.kwargs]\napi_base = \"https://x/v1\"\n",
        );
        assert!(listing.0.get("groq").is_none());
        assert_eq!(
            listing.1,
            ["providers.groq.api_model_base \"models.example\" is not an http(s) URL — skipped"]
        );
    }

    #[test]
    fn an_ollama_host_may_be_written_without_a_scheme() {
        let (file, issues) = layer(
            "[providers.gpu]\nname = \"GPU box\"\nwire_api = \"ollama\"\nauth = \"optional_key\"\n[providers.gpu.kwargs]\napi_base = \"gpu-box:11434\"\n",
        );
        assert!(issues.is_empty(), "{issues:?}");
        assert!(file.get("gpu").is_some());
    }

    #[test]
    fn an_unknown_auth_or_wire_value_is_reported_and_degrades() {
        let (file, issues) = layer(
            r#"
[providers.groq]
name = "Groq"
auth = "bearer"
wire_api = "chat_completions"

[providers.groq.kwargs]
api_base = "https://api.groq.com/openai/v1"
"#,
        );
        let groq = file.get("groq").expect("loads on the defaults");
        assert_eq!(groq.auth, AuthScheme::ApiKey);
        assert_eq!(groq.wire_api, WireApi::Chat);
        assert_eq!(
            issues,
            [
                "providers.groq.auth = \"bearer\" is not known — using a pasted key",
                "providers.groq.wire_api = \"chat_completions\" is not known — using chat completions",
            ]
        );
    }

    #[test]
    fn a_provider_can_pick_the_reasoning_parameter_its_server_reads() {
        let (file, issues) = layer(
            r#"
[providers.omniroute]
name = "OmniRoute"
reasoning_param = "reasoning_effort"

[providers.omniroute.kwargs]
api_base = "http://localhost:20128/v1"
"#,
        );
        assert!(issues.is_empty());
        let cfg = file
            .model_config(&pick("omniroute", "cc/claude-opus-4-7"))
            .unwrap();
        assert_eq!(cfg.reasoning_param, ReasoningParam::ReasoningEffort);

        let shipped = deepseek();
        for (id, provider) in &shipped.providers {
            let expected = match id.as_str() {
                "opencode_go" => ReasoningParam::ReasoningEffort,
                "deepseek" => ReasoningParam::DeepSeek,
                _ => ReasoningParam::Reasoning,
            };
            assert_eq!(provider.reasoning_param, expected, "{id}");
        }
        assert_eq!(
            ModelConfig::fallback().reasoning_param,
            ReasoningParam::Reasoning
        );
    }

    #[test]
    fn an_unknown_reasoning_parameter_is_reported_and_keeps_the_object() {
        let (file, issues) = layer(
            "[providers.p]\nname = \"P\"\nreasoning_param = \"effort\"\n[providers.p.kwargs]\napi_base = \"https://x/v1\"\n",
        );
        assert_eq!(
            file.get("p").unwrap().reasoning_param,
            ReasoningParam::Reasoning
        );
        assert_eq!(
            issues,
            ["providers.p.reasoning_param = \"effort\" is not known — using the reasoning object"]
        );

        let (_, quiet) = layer(
            "[providers.p]\nname = \"P\"\nreasoning_param = \"reasoning\"\n[providers.p.kwargs]\napi_base = \"https://x/v1\"\n",
        );
        assert!(quiet.is_empty());
    }

    #[test]
    fn the_defaults_own_spellings_are_accepted_quietly() {
        let (file, issues) = layer(
            "[providers.groq]\nname = \"Groq\"\nauth = \"api_key\"\nwire_api = \"chat\"\n[providers.groq.kwargs]\napi_base = \"https://x/v1\"\n",
        );
        assert!(issues.is_empty());
        assert_eq!(file.get("groq").unwrap().auth, AuthScheme::ApiKey);
    }

    #[test]
    fn a_block_outside_the_providers_table_is_told_where_it_goes() {
        let (file, issues) = layer(
            "model = \"x\"\n[groq]\nname = \"Groq\"\n[groq.kwargs]\napi_base = \"https://api.groq.com/openai/v1\"\n",
        );
        assert!(file.get("groq").is_none());
        assert_eq!(
            issues,
            [
                "[groq] is not read — a provider goes under [providers.groq]",
                "model is not a known key — choose a model with /model",
            ]
        );
    }

    #[test]
    fn a_table_of_providers_under_another_name_is_pointed_at_the_right_table() {
        for table in ["provider", "model_providers"] {
            let text = format!(
                "[{table}.groq]\nname = \"Groq\"\n[{table}.groq.kwargs]\napi_base = \"https://x/v1\"\n"
            );
            let (file, issues) = layer(&text);
            assert!(file.get("groq").is_none());
            assert_eq!(
                issues,
                [format!(
                    "[{table}] is not read — providers go under [providers.<id>]"
                )]
            );
        }
    }

    #[test]
    fn a_providers_key_that_is_not_a_table_refuses_the_file() {
        assert_eq!(
            ProvidersFile::with_user_layer("providers = 3\n", None).expect_err("not a table"),
            "providers is not a table"
        );
    }

    #[test]
    fn a_shared_model_row_applies_everywhere_and_a_block_row_overrides_it() {
        let (file, issues) = layer(
            r#"
[[models]]
id = "deepseek-flash"
context = 500

[providers.mine]
name = "Mine"
[providers.mine.kwargs]
api_base = "https://mine/v1"

[[providers.mine.models]]
id = "deepseek-flash"
vision = false
"#,
        );
        assert!(issues.is_empty());
        assert_eq!(
            file.models
                .iter()
                .find(|m| m.id == "deepseek-flash")
                .and_then(|m| m.context),
            Some(500)
        );

        let mine = file.get("mine").unwrap();
        let flash = file
            .catalog(mine)
            .into_iter()
            .find(|m| m.id == "deepseek-flash")
            .expect("shared row");
        assert_eq!(flash.context, Some(500));

        let entries = crate::models::static_entries("mine", &file.catalog(mine));
        let entry = entries
            .iter()
            .find(|m| m.id == "deepseek-flash")
            .expect("one row");
        assert_eq!(entry.vision, Some(false));
        assert_eq!(
            entry.context, None,
            "the block's row replaces the shared one whole"
        );
    }

    #[test]
    fn a_route_catalog_uses_the_effective_base_and_keeps_explicit_rows() {
        let (file, issues) = layer(
            r#"
[providers.proxy.kwargs]
api_base = "https://proxy.example/v1"

[[providers.proxy.models]]
id = "default"
context = 1234
"#,
        );
        assert!(issues.is_empty(), "{issues:?}");
        let at = |provider: &str, base: Option<&str>| {
            file.model_config(&Selection {
                api_base: base.map(str::to_string),
                ..pick(provider, "deepseek-flash")
            })
            .unwrap()
        };
        assert!(
            file.route_catalog(&at("deepseek", None))
                .iter()
                .any(|m| m.id == "deepseek-flash")
        );
        assert!(
            file.route_catalog(&at("deepseek", Some("https://gateway.example/v1")))
                .is_empty()
        );
        assert!(file.route_catalog(&at("openrouter", None)).is_empty());
        let gateway = file.route_catalog(&at("proxy", None));
        assert_eq!(gateway.len(), 1);
        assert_eq!(gateway[0].id, "default");
        assert_eq!(gateway[0].context, Some(1234));
    }

    // ---- a standalone file (ZEROTH_PROVIDERS_FILE) ----

    #[test]
    fn a_standalone_file_has_only_its_own_providers() {
        let (file, issues) = ProvidersFile::standalone(GROQ, None).unwrap();
        assert!(issues.is_empty());
        assert_eq!(file.ids(), ["groq"]);

        let (file, issues) =
            ProvidersFile::standalone("[providers.groq]\nname = \"Groq\"\n", None).unwrap();
        assert!(file.ids().is_empty());
        assert_eq!(
            issues,
            ["providers.groq has no api_base under [providers.groq.kwargs] — skipped"]
        );
    }

    #[test]
    fn a_standalone_file_that_does_not_parse_is_refused() {
        let reason = ProvidersFile::standalone("this is not = = toml", None).expect_err("not TOML");
        assert!(reason.starts_with("line 1, column "), "{reason}");
    }

    // ---- a re-read under a running session ----

    #[test]
    fn a_reread_keeps_the_running_provider_when_its_block_breaks() {
        let (before, _) = layer(GROQ);
        let in_use = before.get("groq").unwrap();
        let half = GROQ.replace("https://api.groq.com/openai/v1", "api.groq");
        let (file, issues) = ProvidersFile::with_user_layer(&half, Some(("groq", in_use))).unwrap();
        assert_eq!(
            file.get("groq").expect("kept").kwargs.api_base,
            "https://api.groq.com/openai/v1"
        );
        assert_eq!(
            issues,
            [
                "providers.groq.kwargs.api_base \"api.groq\" is not an http(s) URL — kept the one in use"
            ]
        );
    }

    #[test]
    fn a_reread_keeps_the_running_provider_when_its_block_is_gone() {
        let (before, _) = layer(GROQ);
        let in_use = before.get("groq").unwrap();
        let (file, issues) = ProvidersFile::with_user_layer("", Some(("groq", in_use))).unwrap();
        assert_eq!(file.get("groq").expect("kept").name, "Groq");
        assert_eq!(
            issues,
            ["providers.groq is not in the file — kept the one in use"]
        );

        let (file, issues) = ProvidersFile::standalone("", Some(("groq", in_use))).unwrap();
        assert_eq!(file.ids(), ["groq"]);
        assert_eq!(issues.len(), 1, "{issues:?}");
    }

    #[test]
    fn a_reread_keeps_a_patched_builtin_rather_than_reverting_to_the_shipped_one() {
        let (before, _) =
            layer("[providers.openrouter.kwargs]\napi_base = \"https://proxy.example/v1\"\n");
        let in_use = before.get("openrouter").unwrap();
        let (file, issues) = ProvidersFile::with_user_layer(
            "[providers.openrouter]\nextra_headers = \"x\"\n",
            Some(("openrouter", in_use)),
        )
        .unwrap();
        assert_eq!(
            file.get("openrouter").unwrap().kwargs.api_base,
            "https://proxy.example/v1"
        );
        assert_eq!(issues.len(), 1, "{issues:?}");
        assert!(
            issues[0].starts_with("providers.openrouter: "),
            "{issues:?}"
        );
        assert!(issues[0].ends_with(" — kept the one in use"), "{issues:?}");
    }

    #[test]
    fn a_reread_takes_a_usable_edit_of_the_running_provider() {
        let (before, _) = layer(GROQ);
        let in_use = before.get("groq").unwrap();
        let moved = GROQ.replace("https://api.groq.com/openai/v1", "https://proxy.example/v1");
        let (file, issues) =
            ProvidersFile::with_user_layer(&moved, Some(("groq", in_use))).unwrap();
        assert!(issues.is_empty(), "{issues:?}");
        assert_eq!(
            file.get("groq").unwrap().kwargs.api_base,
            "https://proxy.example/v1"
        );

        let (before, _) =
            layer("[providers.openrouter.kwargs]\napi_base = \"https://proxy.example/v1\"\n");
        let in_use = before.get("openrouter").unwrap();
        let (file, issues) =
            ProvidersFile::with_user_layer("", Some(("openrouter", in_use))).unwrap();
        assert!(issues.is_empty(), "{issues:?}");
        assert_eq!(
            file.get("openrouter").unwrap().kwargs.api_base,
            "https://openrouter.ai/api/v1"
        );
    }

    #[test]
    fn a_reread_takes_nothing_but_the_running_provider() {
        let text = format!(
            "{GROQ}\n[providers.other]\nname = \"Other\"\n[providers.other.kwargs]\napi_base = \"https://other.example/v1\"\n"
        );
        let (before, _) = layer(&text);
        let in_use = before.get("groq").unwrap();
        let (file, issues) = ProvidersFile::with_user_layer(GROQ, Some(("groq", in_use))).unwrap();
        assert!(issues.is_empty());
        assert!(file.get("other").is_none());
        assert!(file.get("groq").is_some());
    }

    // ---- configured by definition, not by a key ----

    #[test]
    fn a_keyless_provider_with_no_host_variable_is_configured_by_its_block() {
        let (file, issues) = layer(
            r#"
[providers.customlocal]
name = "llama.cpp"
auth = "optional_key"

[providers.customlocal.kwargs]
api_base = "http://localhost:8080/v1"
"#,
        );
        assert!(issues.is_empty());
        assert!(file.get("customlocal").unwrap().configured_by_definition());
        assert!(!file.get("openrouter").unwrap().configured_by_definition());
        assert!(!file.get("ollama").unwrap().configured_by_definition());
        assert!(!file.get("lmstudio").unwrap().configured_by_definition());
    }

    #[test]
    fn no_shipped_provider_is_configured_by_its_block() {
        let file = deepseek();
        for id in file.ids() {
            assert!(
                !file.get(&id).unwrap().configured_by_definition(),
                "{id} would be fetched without being asked"
            );
        }
    }

    // ---- fields a strict server refuses ----

    #[test]
    fn a_provider_can_name_the_fields_its_server_refuses() {
        let (file, issues) = layer(
            r#"
[providers.mistral]
name = "Mistral"
drop_params = ["prompt_cache_key", "stream_options"]

[providers.mistral.kwargs]
api_base = "https://api.mistral.ai/v1"
"#,
        );
        assert!(issues.is_empty());
        let cfg = file
            .model_config(&pick("mistral", "mistral-large-latest"))
            .unwrap();
        assert_eq!(cfg.drop_params, ["prompt_cache_key", "stream_options"]);
        assert!(ModelConfig::fallback().drop_params.is_empty());

        let builtin = deepseek();
        for id in builtin.ids() {
            assert!(builtin.get(&id).unwrap().drop_params.is_empty(), "{id}");
        }
    }

    #[test]
    fn dropping_removes_only_the_named_fields_and_never_a_required_one() {
        let mut fields = serde_json::Map::new();
        for key in ["model", "stream", "prompt_cache_key", "tools"] {
            fields.insert(key.to_string(), serde_json::json!(true));
        }
        let mut cfg = ModelConfig::fallback();
        cfg.drop_params = ["prompt_cache_key", "model", "stream", "absent"]
            .map(str::to_string)
            .to_vec();
        cfg.drop_refused(&mut fields);
        assert_eq!(
            fields.keys().collect::<Vec<_>>(),
            ["model", "stream", "tools"]
        );
    }

    #[test]
    fn dropping_a_required_field_is_reported() {
        let (file, issues) = layer(
            "[providers.x]\nname = \"X\"\ndrop_params = [\"stream\", \"prompt_cache_key\"]\n[providers.x.kwargs]\napi_base = \"https://x/v1\"\n",
        );
        assert!(file.get("x").is_some(), "the rest of the list applies");
        assert!(
            issues.contains(
                &"providers.x.drop_params cannot drop \"stream\" — every request needs it"
                    .to_string()
            ),
            "{issues:?}"
        );
    }

    // ---- the route key ----

    #[test]
    fn the_same_model_on_two_routes_has_two_keys() {
        let direct = ModelConfig::fallback();
        let mut gateway = direct.clone();
        gateway.provider_id = "openrouter".to_string();
        gateway.api_base = "https://openrouter.ai/api/v1".to_string();
        assert_ne!(direct.route_key(), gateway.route_key());
        assert_eq!(direct.route_key().model, direct.model);
        assert_eq!(gateway.route_key().model, gateway.model);
    }

    #[test]
    fn the_route_key_keeps_the_id_exactly_as_it_will_be_sent() {
        let mut config = ModelConfig::fallback();
        config.model = "deepseek/deepseek-v4.1-flash".to_string();
        assert_eq!(config.route_key().model, "deepseek/deepseek-v4.1-flash");
    }
}
