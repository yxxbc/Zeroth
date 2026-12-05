//! Provider configuration — the pure parse of `providers.toml`, the user's own
//! file laid over the shipped one ([`ProvidersFile::with_user_layer`],
//! `docs/providers/user-providers.md`), and the resolution of a chosen
//! provider/model/key into a [`ModelConfig`] the
//! [`crate::openai::OpenAiClient`] consumes.
//!
//! Pure and unit-tested: env reads and the file read happen at the boundary
//! (`tui::config`), which hands the file's text and the resolved
//! [`Selection`] in. See `docs/providers/llm.md`.

use std::collections::BTreeMap;

use serde::Deserialize;

use super::reasoning::ThinkingMode;

/// The default `providers.toml` shipped in the repo root, embedded so the app
/// always has the reference providers even when no file is found.
const DEFAULT_PROVIDERS_TOML: &str = include_str!("../../../providers.toml");

/// How a provider authenticates — which decides what rides the request's
/// `Authorization` header.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthScheme {
    /// A key that is **accepted but not required** — a model server the user
    /// runs. Ollama's or LM Studio's local server takes no credential unless
    /// it was set to, while a hosted one (or a proxy in front of one) takes
    /// an ordinary bearer — so a stored key rides as `Authorization: Bearer`
    /// exactly as [`Self::ApiKey`]'s does, and none stored is not a reason to
    /// fall back to the dummy. Such a provider is `/login`'s **Use a local
    /// model** list, its requests carry no cache breakpoints, and a refusal
    /// from this machine is advice rather than the offline wait. See
    /// `docs/providers/ollama.md` and `docs/providers/local-models.md`.
    OptionalKey,
    /// `Authorization: Bearer {api_key}` — a key the user pastes, and the
    /// scheme every OpenAI-compatible provider uses. The **fallback** for an
    /// unrecognised `auth` value too (`#[serde(other)]`, which serde requires
    /// on the last variant): a provider file written against a newer build
    /// must degrade, not fail the whole parse.
    #[default]
    #[serde(other)]
    ApiKey,
}

impl AuthScheme {
    /// Can a request go out with no credential stored at all? Only
    /// [`Self::OptionalKey`] — every other scheme's request is unauthenticated
    /// without one, which the boundary answers with the dummy backend.
    #[must_use]
    pub fn key_optional(self) -> bool {
        matches!(self, Self::OptionalKey)
    }
}

/// Which request/response wire format a provider speaks. Kept apart from
/// [`AuthScheme`] on purpose: how you *authenticate* and what shape the
/// request takes are two questions, and an OpenAI API key can reach the
/// Responses API just as a ChatGPT sign-in can. See `docs/providers/chatgpt.md`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireApi {
    /// OpenAI's **Responses** API: `{api_base}/responses`, an `input` array of
    /// typed items under a top-level `instructions`, and its own SSE event
    /// vocabulary. See `docs/providers/chatgpt.md`.
    Responses,
    /// Anthropic's **Messages** API: `{api_base}/messages`, a top-level
    /// `system` beside a `messages` array of typed content blocks, and its own
    /// SSE event vocabulary. Reached by a pasted key *or* by a Claude
    /// subscription — which is exactly why it is a `wire_api` and not a
    /// consequence of [`AuthScheme`]. See `docs/providers/claude.md`.
    Anthropic,
    /// Ollama's **native** chat API: `{api_base}/api/chat`, an NDJSON stream
    /// rather than SSE, tool-call arguments as objects, images as bare
    /// base64, and — the reason it exists beside Ollama's own OpenAI-compatible
    /// `/v1` — an `options.num_ctx` the session sets the context window with.
    /// See `docs/providers/ollama.md`.
    Ollama,
    /// **Chat Completions**: `{api_base}/chat/completions` with `messages`.
    /// The default, and the **fallback** for an unrecognised value
    /// (`#[serde(other)]`, which serde requires on the last variant) — a
    /// provider file written against a newer build must degrade, not fail the
    /// whole parse, exactly as [`AuthScheme`] does.
    #[default]
    #[serde(other)]
    Chat,
}

/// Which request field a chat-completions server reads the Ctrl+T thinking
/// mode from (`docs/providers/reasoning.md`). A server publishing a reasoning ladder is
/// most often OpenRouter-shaped and reads the `reasoning` object; one that
/// reads OpenAI's own top-level `reasoning_effort` string instead — OmniRoute's
/// route to Claude models, which ignores the object — says so in its block
/// (`docs/providers/user-providers.md`). Only the chat-completions wire reads it: every
/// other wire spells the mode its own API's way, and GitHub Copilot's is
/// decided by its sign-in (`docs/providers/copilot.md`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningParam {
    /// OpenAI's top-level `reasoning_effort` string: the level as it is,
    /// `"none"` for Off, nothing for On
    /// ([`super::reasoning::reasoning_effort_value`]).
    ReasoningEffort,
    /// DeepSeek's own `thinking` object — `{"type":"enabled"}` /
    /// `{"type":"disabled"}` — with `reasoning_effort` beside it only when
    /// the mode names an effort. Native DeepSeek's Chat Completions endpoint
    /// does not read OpenRouter's `reasoning` object
    /// (`docs/research/deepseek-adaptation.md`).
    #[serde(rename = "deepseek")]
    DeepSeek,
    /// OpenRouter's `reasoning` object: `{"effort": …}`, `{"enabled": false}`
    /// for Off, nothing for On ([`super::reasoning::reasoning_body`]). The
    /// default, and — like [`WireApi::Chat`] — the fallback for a value this
    /// build doesn't know (`#[serde(other)]`, which serde requires on the last
    /// variant).
    #[default]
    #[serde(other)]
    Reasoning,
}

/// One `[providers.<id>]` block. Unknown keys are ignored so the file can carry
/// provider-specific extras without breaking the parse.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Provider {
    /// Human-readable label shown in `/login`, the picker footer and logs.
    /// Optional in a user's file: a block that names none is called by its
    /// id, so a local server can be its base and nothing else
    /// (`docs/providers/user-providers.md`). Every shipped block names one.
    #[serde(default)]
    pub name: String,
    /// How this provider authenticates — a pasted key by default.
    #[serde(default)]
    pub auth: AuthScheme,
    /// The wire format its requests take — Chat Completions by default.
    #[serde(default)]
    pub wire_api: WireApi,
    /// One line saying what this provider *is*. A subscription's says what
    /// signing in means; a pasted-key provider's introduces it on `/login`'s
    /// key step, above the field and the page its keys are made on — "Enter
    /// your OpenRouter API key" being an instruction, not an explanation.
    /// Either way it also steers `/login`'s type-to-search, so a provider is
    /// findable by what it does and not only by what it is called.
    #[serde(default)]
    pub description: Option<String>,
    /// Where this provider's API keys are created — linked under the
    /// description on `/login`'s key step, so a user who hasn't got a key can
    /// go and make one instead of leaving the flow to search for the page. A
    /// provider that takes no key (Ollama) names where the **server** comes
    /// from instead; the field is the link, the wording is the view's.
    #[serde(default)]
    pub api_key_url: Option<String>,
    /// Endpoint whose `/models` the picker lists. Falls back to
    /// [`Kwargs::api_base`] when unset.
    #[serde(default)]
    pub api_model_base: Option<String>,
    /// Environment variable the API key is read from. Defaults to
    /// `<ID_UPPERCASE>_API_KEY` (see [`Provider::key_env`]).
    #[serde(default)]
    pub api_key_env: Option<String>,
    /// An environment variable whose value **replaces** [`Kwargs::api_base`]
    /// when set — Ollama's own `OLLAMA_HOST`, in Ollama's own grammar
    /// (`docs/providers/ollama.md`). Resolved at the boundary like the key (process
    /// env, then the `.env` store) and handed in as [`Selection::api_base`].
    /// `None` for a provider whose base only the file names.
    #[serde(default)]
    pub api_base_env: Option<String>,
    /// Static request headers merged into every call (e.g. OpenRouter's
    /// `HTTP-Referer` / `X-Title`). Empty by default.
    #[serde(default)]
    pub extra_headers: BTreeMap<String, String>,
    /// The pass-through client kwargs: `api_base` (the chat-completions base)
    /// plus any provider-specific extras (e.g. `venice_parameters`) forwarded
    /// verbatim in the request body.
    #[serde(default)]
    pub kwargs: Kwargs,
    /// Top-level request fields this provider's server refuses, taken out of
    /// every request after everything else is set (`docs/providers/user-providers.md`).
    /// Every request carries `stream_options` and `prompt_cache_key`, and a
    /// strict server answers a field it does not know with an error — while
    /// TOML has no null, so a kwarg can replace such a field but never remove
    /// it. Empty for every shipped provider.
    #[serde(default)]
    pub drop_params: Vec<String>,
    /// The request field the server reads the thinking mode from — the
    /// `reasoning` object by default (see [`ReasoningParam`]).
    #[serde(default)]
    pub reasoning_param: ReasoningParam,
    /// A **static model catalog** for a provider whose `/models` does not say
    /// enough — DeepSeek publishes ids but no reasoning ladder, image support or
    /// window, so its block lists them here (`docs/research/deepseek-adaptation.md`).
    /// Empty for every provider whose listing is the whole truth.
    #[serde(default)]
    pub models: Vec<ProviderModel>,
    /// Every top-level key of the block this build does not read. Kept rather
    /// than dropped so a user's own file can be told about a typo — a misspelt
    /// key otherwise reads as configuration while changing nothing
    /// (`docs/providers/user-providers.md`). Always empty for a shipped provider, which
    /// a test pins.
    #[serde(flatten)]
    pub unread: BTreeMap<String, toml::Value>,
}

/// One `[[providers.<id>.models]]` row: the facts a provider's own listing does
/// not carry. The picker merges these over the fetched list by id.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct ProviderModel {
    /// The model id sent to the API.
    pub id: String,
    /// The friendly name, when the id isn't what to show.
    #[serde(default)]
    pub name: Option<String>,
    /// The reasoning levels the model accepts, as ladder labels (`low`,
    /// `high`, `max`, …). Empty = it does not reason.
    #[serde(default)]
    pub reasoning: Vec<String>,
    /// Whether it accepts image input.
    #[serde(default)]
    pub vision: Option<bool>,
    /// Its context window in tokens.
    #[serde(default)]
    pub context: Option<u64>,
    /// The output cap its API takes in `max_tokens` — the model's **upper
    /// bound**. A request asks for `min(this, the wire's conservative
    /// default)`, never for the whole cap; see [`ModelConfig::output_cap`].
    #[serde(default)]
    pub max_output: Option<u64>,
}

/// The `[providers.<id>.kwargs]` table: the chat base plus arbitrary extras.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Kwargs {
    /// The chat-completions base URL (`{api_base}/chat/completions`).
    #[serde(default)]
    pub api_base: String,
    /// Everything else under `kwargs` — forwarded into the request body as-is
    /// (nested tables like `venice_parameters` round-trip).
    #[serde(flatten)]
    pub extra: BTreeMap<String, toml::Value>,
}

/// The default environment variable a provider's API key is read from:
/// `<ID_UPPERCASE>_API_KEY`, with any character that isn't valid in an
/// env-var name (`-`, `.`, …) mapped to `_` — `EnvFile::parse` (rightly)
/// skips invalid keys, so an unsanitized name would let `/login` write a key
/// that never resolves again. The one place this rule lives (`main.rs`'s
/// unknown-provider fallback shares it).
#[must_use]
pub fn default_key_env(id: &str) -> String {
    let sanitized: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    format!("{sanitized}_API_KEY")
}

impl Provider {
    /// The environment variable this provider's API key is read from: the
    /// explicit `api_key_env`, else [`default_key_env`].
    #[must_use]
    pub fn key_env(&self, id: &str) -> String {
        self.api_key_env
            .clone()
            .unwrap_or_else(|| default_key_env(id))
    }

    /// Where the picker lists models from: `api_model_base` if set — resolved
    /// against the chat base when it is relative (`../api/v1`, `./x`, `/x`)
    /// — else the chat `api_base`. Trailing slash trimmed.
    #[must_use]
    pub fn models_base(&self) -> String {
        match self.api_model_base.as_deref().filter(|s| !s.is_empty()) {
            Some(relative) if is_relative_base(relative) => {
                resolve_relative_base(&self.kwargs.api_base, relative)
            }
            Some(explicit) => explicit.trim_end_matches('/').to_string(),
            None => self.kwargs.api_base.trim_end_matches('/').to_string(),
        }
    }

    /// Is this provider configured by its definition alone? One whose key is
    /// optional and that names no host variable has nothing left to set: the
    /// block pointing at it *is* the configuration — a local LM Studio,
    /// llama.cpp or vLLM server described in a user's own file
    /// (`docs/providers/user-providers.md`). Ollama names `OLLAMA_HOST`, so it is
    /// configured by being pointed at instead (`docs/providers/ollama.md`), and no
    /// shipped provider qualifies — otherwise every `/model` open would fetch
    /// from a server the user never asked for.
    #[must_use]
    pub fn configured_by_definition(&self) -> bool {
        self.auth.key_optional() && self.api_base_env.is_none()
    }

    /// The pass-through kwargs (minus `api_base`) as a JSON object to merge into
    /// the request body. Empty when the provider adds nothing.
    #[must_use]
    pub fn extra_body(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut out = serde_json::Map::new();
        for (k, v) in &self.kwargs.extra {
            if let Ok(json) = serde_json::to_value(v) {
                out.insert(k.clone(), json);
            }
        }
        out
    }
}

/// The parsed `providers.toml`: id → provider. A `BTreeMap` so iteration is
/// deterministic (alphabetical by id), which the picker and default-provider
/// pick both rely on.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProvidersFile {
    #[serde(default)]
    pub providers: BTreeMap<String, Provider>,
    /// **Model-level** facts shared by every provider that serves the id —
    /// `[[models]]` at the top of the file. A provider block's own
    /// [`Provider::models`] rows override these for that provider. This is how
    /// a DeepSeek model keeps its reasoning ladder, vision and window on
    /// OpenRouter or OpenCode, not only on the native block
    /// (`docs/research/deepseek-adaptation.md`).
    #[serde(default)]
    pub models: Vec<ProviderModel>,
}

impl ProvidersFile {
    /// The static catalog for one provider: the shared model-level rows first,
    /// then the block's own rows, so a provider-specific row with the same id
    /// wins in [`crate::models::static_entries`]'s last-wins dedupe.
    #[must_use]
    pub fn catalog(&self, provider: &Provider) -> Vec<ProviderModel> {
        let mut out = self.models.clone();
        out.extend(provider.models.iter().cloned());
        out
    }

    /// Static models for the actual runtime route. Model-global rows are
    /// never copied onto arbitrary gateways. On the verified native endpoint
    /// the existing offline DeepSeek list remains available.
    #[must_use]
    pub fn route_catalog(&self, config: &ModelConfig) -> Vec<ProviderModel> {
        use crate::route::Endpoint;
        let mut models = Vec::new();
        if let Some(route) = config.chat_route()
            && Endpoint::verified(route.endpoint) == Some(Endpoint::DeepSeek)
        {
            models.extend(
                self.models
                    .iter()
                    .filter(|m| {
                        crate::route::ChatRoute {
                            model: &m.id,
                            ..route
                        }
                        .known_model()
                        .is_some()
                    })
                    .cloned(),
            );
        }
        if let Some(provider) = self.get(&config.provider_id) {
            models.extend(provider.models.iter().cloned());
        }
        models
    }
}

impl ProvidersFile {
    /// Parse a `providers.toml` string.
    ///
    /// # Errors
    /// Returns the toml error message when the document is malformed.
    pub fn parse(text: &str) -> Result<Self, String> {
        toml::from_str(text).map_err(|e| e.to_string())
    }

    /// The built-in providers (the repo's `providers.toml`), used when no file
    /// is found. Panics only if the embedded file is malformed — a build-time
    /// guarantee, covered by a test.
    #[must_use]
    pub fn builtin() -> Self {
        Self::parse(DEFAULT_PROVIDERS_TOML).expect("embedded providers.toml parses")
    }

    /// The built-in providers with a user's own `providers.toml` laid over
    /// them (`docs/providers/user-providers.md`), and what was wrong with it — one row
    /// per problem, worded for the toast that reports it.
    ///
    /// The file **adds**: a block whose id is new is a new provider, beside
    /// every shipped one. A block naming a shipped provider **patches** it,
    /// key by key — a table meeting a table merges, anything else replaces —
    /// so `[providers.venice.kwargs.venice_parameters]` can add one body
    /// parameter without restating the rest.
    ///
    /// A problem costs only the block it is in: that block is skipped (or the
    /// shipped provider it patched is kept as shipped) and the rest of the
    /// file still loads.
    ///
    /// `in_use` is the provider a running session is on, by id, with the
    /// definition its backend was built from — `None` as a session starts.
    /// When the file no longer gives a usable definition of it (its block
    /// can't be used, or is gone), that definition stays in the table: every
    /// later rebuild of the running model resolves its provider again, and a
    /// half-saved edit must neither strand it nor quietly change what it
    /// talks to. A usable edit of it applies.
    ///
    /// # Errors
    /// Why the file could not be read at all — it is not TOML, or its
    /// `providers` is not a table — as one row. Nothing in it is used, and
    /// what stands instead is the caller's to decide: the built-ins as a
    /// session starts, the session's own table on a re-read.
    pub fn with_user_layer(
        text: &str,
        in_use: Option<(&str, &Provider)>,
    ) -> Result<(Self, Vec<String>), String> {
        Self::layered(&builtin_blocks(), text, in_use)
    }

    /// A provider file standing **alone** — only its providers, none of the
    /// built-ins (`ZEROTH_PROVIDERS_FILE`, which is what keeps a smoke run
    /// from fetching every shipped provider beside its stub). Its blocks are
    /// checked, and `in_use` kept, as [`Self::with_user_layer`] does.
    ///
    /// # Errors
    /// As [`Self::with_user_layer`]'s.
    pub fn standalone(
        text: &str,
        in_use: Option<(&str, &Provider)>,
    ) -> Result<(Self, Vec<String>), String> {
        Self::layered(&toml::Table::new(), text, in_use)
    }

    /// `text`'s blocks laid over `base` (shipped blocks as written, by id).
    fn layered(
        base: &toml::Table,
        text: &str,
        in_use: Option<(&str, &Provider)>,
    ) -> Result<(Self, Vec<String>), String> {
        let mut layer: toml::Table =
            toml::from_str(text).map_err(|err| syntax_issue(text, &err))?;
        let blocks = match layer.remove("providers") {
            None => toml::Table::new(),
            Some(toml::Value::Table(blocks)) => blocks,
            Some(_) => return Err("providers is not a table".to_string()),
        };
        let user_models = layer.remove("models");
        // Whatever sits beside `providers` is read by nothing — most often a
        // provider written without its `providers.` prefix, or a table of
        // them under another name (`[provider.groq]`, codex's
        // `[model_providers.groq]`), which is no provider called `provider`.
        let mut issues: Vec<String> = layer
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
                _ if key == "model" => format!("model is not a known key{MODEL_FIX}"),
                _ => format!("{key} is not a known key"),
            })
            .collect();
        // The shared `[[models]]` catalog: a user's rows add to (and override
        // by id) the shipped ones, so a model fact can be fixed without
        // restating a provider block (`docs/research/deepseek-adaptation.md`).
        let mut catalog: BTreeMap<String, ProviderModel> = Self::builtin()
            .models
            .into_iter()
            .map(|model| (model.id.clone(), model))
            .collect();
        if let Some(models) = user_models {
            match models.try_into::<Vec<ProviderModel>>() {
                Ok(models) => {
                    for model in models {
                        catalog.insert(model.id.clone(), model);
                    }
                }
                Err(err) => issues.push(format!("models: {err}")),
            }
        }
        let mut providers: BTreeMap<String, Provider> = base
            .iter()
            .filter_map(|(id, block)| Some((id.clone(), block.clone().try_into().ok()?)))
            .collect();
        for (id, block) in blocks {
            let shipped = base.get(&id).and_then(toml::Value::as_table);
            let kept = in_use.filter(|(in_use, _)| *in_use == id);
            // What becomes of a block that cannot be used.
            let dropped = match (kept, shipped) {
                (Some(_), _) => KEPT_IN_USE,
                (None, Some(_)) => "kept the built-in",
                (None, None) => "skipped",
            };
            match layer_block(&id, shipped, block, dropped, &mut issues) {
                Some(provider) => {
                    providers.insert(id, provider);
                }
                None => {
                    if let Some((_, provider)) = kept {
                        providers.insert(id, provider.clone());
                    }
                }
            }
        }
        if let Some((id, provider)) = in_use
            && !providers.contains_key(id)
        {
            issues.push(format!("providers.{id} is not in the file — {KEPT_IN_USE}"));
            providers.insert(id.to_string(), provider.clone());
        }
        Ok((
            Self {
                providers,
                models: catalog.into_values().collect(),
            },
            issues,
        ))
    }

    /// Provider ids in deterministic (alphabetical) order.
    #[must_use]
    pub fn ids(&self) -> Vec<String> {
        self.providers.keys().cloned().collect()
    }

    /// The provider to use by default: `openrouter` when present (the most
    /// common OpenAI-compatible aggregator), else the first id alphabetically,
    /// else `None` when the file is empty.
    #[must_use]
    pub fn default_provider(&self) -> Option<String> {
        if self.providers.contains_key("openrouter") {
            return Some("openrouter".to_string());
        }
        self.providers.keys().next().cloned()
    }

    /// Look up one provider by id.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&Provider> {
        self.providers.get(id)
    }

    /// Resolve a [`Selection`] into a [`ModelConfig`], or `None` when the
    /// selected provider isn't in the file.
    #[must_use]
    pub fn model_config(&self, sel: &Selection) -> Option<ModelConfig> {
        let provider = self.providers.get(&sel.provider_id)?;
        // The boundary's resolved `api_base_env` value outranks the file's
        // base — and on the Ollama wire both are spelled in `OLLAMA_HOST`'s
        // grammar, so both go through it (a full URL comes out unchanged).
        let override_base = sel
            .api_base
            .as_deref()
            .map(str::trim)
            .filter(|base| !base.is_empty());
        let api_base = match (provider.wire_api, override_base) {
            (WireApi::Ollama, base) => {
                crate::ollama::host_url(base.unwrap_or(&provider.kwargs.api_base))
            }
            // Any other wire: a bare host is a server, completed from the
            // file's own base — `localhost:1234` is LM Studio's `/v1` there —
            // and a URL with a path is the base itself (docs/providers/local-models.md).
            (_, Some(base)) => crate::local::base_from_host(base, &provider.kwargs.api_base),
            (_, None) => provider.kwargs.api_base.clone(),
        };
        // The listing follows the chat base wherever the file doesn't name a
        // separate one — an overridden host lists from that host too — and a
        // relative one is resolved against it, so it follows the chat base
        // to any host it is pointed at.
        let api_model_base = match provider
            .api_model_base
            .as_deref()
            .filter(|base| !base.is_empty())
        {
            Some(relative) if is_relative_base(relative) => {
                resolve_relative_base(&api_base, relative)
            }
            Some(explicit) if override_base.is_none() => explicit.trim_end_matches('/').to_string(),
            _ => api_base.trim_end_matches('/').to_string(),
        };
        let extra_headers = headers_for(provider, &api_base, sel.cache_key.as_deref());
        // The runtime discovery (a `/models` record) wins; a static row is
        // the fallback for a provider whose listing does not publish its
        // output cap. Provider-specific rows win over shared `[[models]]`
        // rows, the same last-wins rule `static_entries` uses.
        let max_output = sel.max_output.or_else(|| {
            provider
                .models
                .iter()
                .rev()
                .chain(self.models.iter().rev())
                .find(|model| model.id == sel.model)
                .and_then(|model| model.max_output)
        });
        Some(ModelConfig {
            provider_id: sel.provider_id.clone(),
            provider_name: provider.name.clone(),
            model: sel.model.clone(),
            api_base,
            api_model_base,
            api_key: sel.api_key.clone(),
            auth: provider.auth,
            wire_api: provider.wire_api,
            temperature: sel.temperature,
            thinking: sel.thinking,
            vision: sel.vision,
            context: sel.context,
            max_output,
            cache_key: sel.cache_key.clone(),
            service_tier: sel.service_tier.clone(),
            extra_headers,
            extra_body: provider.extra_body(),
            drop_params: provider.drop_params.clone(),
            reasoning_param: provider.reasoning_param,
        })
    }
}

/// The static and credential-less per-request headers a resolved config
/// carries: the block's `extra_headers` plus whatever the base itself asks
/// for. OpenCode Go is the one backend that needs the latter — a named
/// `User-Agent` and the session's routing id (`docs/providers/opencode.md`) —
/// and a header the user already spelled in the block wins, so a custom
/// client identity stays the user's to choose. Pure.
fn headers_for(
    provider: &Provider,
    api_base: &str,
    cache_key: Option<&str>,
) -> Vec<(String, String)> {
    let mut headers: Vec<(String, String)> = provider
        .extra_headers
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    for (name, value) in crate::opencode::request_headers(api_base, cache_key) {
        if headers
            .iter()
            .any(|(existing, _)| existing.eq_ignore_ascii_case(&name))
        {
            continue;
        }
        headers.push((name, value));
    }
    headers
}

/// The shipped file's `[providers.*]` blocks as written — what a user's own
/// blocks are merged into, key by key, before either is read as a
/// [`Provider`].
fn builtin_blocks() -> toml::Table {
    let mut file: toml::Table =
        toml::from_str(DEFAULT_PROVIDERS_TOML).expect("embedded providers.toml parses");
    match file.remove("providers") {
        Some(toml::Value::Table(blocks)) => blocks,
        _ => toml::Table::new(),
    }
}

/// One block of a user's file, merged over the shipped block of the same id
/// when there is one and read as a [`Provider`] — or `None`, the reason
/// pushed onto `issues`, ending on `dropped`: what becomes of a block that
/// cannot be used. Warnings (a key nothing reads, a scheme or wire format
/// this build doesn't know) are pushed too, but cost the block nothing.
fn layer_block(
    id: &str,
    shipped: Option<&toml::Table>,
    block: toml::Value,
    dropped: &str,
    issues: &mut Vec<String>,
) -> Option<Provider> {
    let toml::Value::Table(block) = block else {
        issues.push(format!("providers.{id} is not a table — {dropped}"));
        return None;
    };
    let mut merged = shipped.cloned().unwrap_or_default();
    merge_tables(&mut merged, block);
    // The schemes' own spellings, for the unknown-value warnings below: the
    // parse folds an unknown one into the default, which is right for a file
    // from a newer build and wrong to do in silence for a user's typo.
    let spelled = |key: &str| {
        merged
            .get(key)
            .and_then(toml::Value::as_str)
            .map(str::to_string)
    };
    let (auth, wire, effort_param) = (
        spelled("auth"),
        spelled("wire_api"),
        spelled("reasoning_param"),
    );
    let mut provider: Provider = match toml::Value::Table(merged).try_into() {
        Ok(provider) => provider,
        Err(err) => {
            issues.push(format!(
                "providers.{id}: {} — {dropped}",
                one_line(&err.to_string())
            ));
            return None;
        }
    };
    // A local server can be its base and nothing else: the id is the label
    // a `/login` row and the footer need.
    if provider.name.trim().is_empty() {
        provider.name = id.to_string();
    }
    issues.extend(provider.unread.keys().map(|key| unread_key_issue(id, key)));
    if provider.auth == AuthScheme::ApiKey
        && let Some(auth) = auth.filter(|auth| auth != "api_key")
    {
        issues.push(format!(
            "providers.{id}.auth = {auth:?} is not known — using a pasted key"
        ));
    }
    if provider.wire_api == WireApi::Chat
        && let Some(wire) = wire.filter(|wire| wire != "chat")
    {
        issues.push(format!(
            "providers.{id}.wire_api = {wire:?} is not known — using chat completions"
        ));
    }
    if provider.reasoning_param == ReasoningParam::Reasoning
        && let Some(param) = effort_param.filter(|param| param != "reasoning")
    {
        issues.push(format!(
            "providers.{id}.reasoning_param = {param:?} is not known — using the reasoning object"
        ));
    }
    issues.extend(
        provider
            .drop_params
            .iter()
            .filter(|field| REQUIRED_FIELDS.contains(&field.as_str()))
            .map(|field| {
                format!("providers.{id}.drop_params cannot drop {field:?} — every request needs it")
            }),
    );
    let base = provider.kwargs.api_base.trim();
    if base.is_empty() && provider.api_base_env.is_none() {
        issues.push(format!(
            "providers.{id} has no api_base under [providers.{id}.kwargs] — {dropped}"
        ));
        return None;
    }
    // Ollama's bases are hosts in its own grammar (`gpu-box:11434`,
    // `docs/providers/ollama.md`); every other wire needs the URL itself — or, for the
    // listing, a path relative to the chat base (`../api/v1`).
    if provider.wire_api != WireApi::Ollama {
        let listing = provider
            .api_model_base
            .as_deref()
            .filter(|listing| !is_relative_base(listing.trim()));
        let bases = [("kwargs.api_base", Some(base)), ("api_model_base", listing)];
        for (key, url) in bases {
            if let Some(url) = url.map(str::trim).filter(|url| !url.is_empty())
                && !is_http_url(url)
            {
                issues.push(format!(
                    "providers.{id}.{key} {url:?} is not an http(s) URL — {dropped}"
                ));
                return None;
            }
        }
    }
    Some(provider)
}

/// Merge `over` into `base`, key by key: a table meeting a table merges
/// recursively, anything else replaces what was there.
fn merge_tables(base: &mut toml::Table, over: toml::Table) {
    for (key, value) in over {
        match (base.get_mut(&key), value) {
            (Some(toml::Value::Table(into)), toml::Value::Table(from)) => merge_tables(into, from),
            (_, value) => {
                base.insert(key, value);
            }
        }
    }
}

/// The issue a key nothing reads raises — with what this file calls it, for
/// the spellings other tools' provider files use, since a key that is merely
/// ignored is a provider that silently never works.
fn unread_key_issue(id: &str, key: &str) -> String {
    let fix = match key {
        "api_base" | "base_url" => format!(" — set api_base under [providers.{id}.kwargs]"),
        "env_key" => " — name the key's variable with api_key_env".to_string(),
        "headers" | "http_headers" => {
            format!(" — set headers under [providers.{id}.extra_headers]")
        }
        // Keys live in the `.env` store `/login` writes, never in a file
        // meant to be read, shared and copied between machines.
        "api_key" => " — keys are not read from this file: use /login".to_string(),
        "model" | "models" => MODEL_FIX.to_string(),
        _ => String::new(),
    };
    format!("providers.{id}.{key} is not a known key{fix}")
}

/// The fix a `model` key is told, in a block or beside them: the model is
/// the picker's to choose (or `ZEROTH_MODEL`'s), never the file's.
const MODEL_FIX: &str = " — choose a model with /model";

/// What becomes of the running session's provider when a re-read can't give
/// a usable definition of it ([`ProvidersFile::with_user_layer`]'s `in_use`):
/// the definition its backend was built from stays.
const KEPT_IN_USE: &str = "kept the one in use";

/// Does `url` name the scheme every non-Ollama wire needs?
fn is_http_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// Is an `api_model_base` written **relative** to the chat base — `../api/v1`,
/// `./models-api`, `/api/v1`? Only those spellings: a host that lost its
/// scheme (`lab:1234/api/v1`) is no URL at all, and is said to be.
fn is_relative_base(base: &str) -> bool {
    base.starts_with('.') || base.starts_with('/')
}

/// A relative listing base resolved against the chat base the way a browser
/// resolves a link, the chat base read as a directory — `../api/v1` against
/// `http://127.0.0.1:1234/v1` is `http://127.0.0.1:1234/api/v1`, and under a
/// reverse proxy's `https://proxy/lms/v1` it is `https://proxy/lms/api/v1`.
/// A chat base that is no URL leaves the listing on the chat base itself.
fn resolve_relative_base(chat_base: &str, relative: &str) -> String {
    let directory = format!("{}/", chat_base.trim().trim_end_matches('/'));
    url::Url::parse(&directory)
        .and_then(|base| base.join(relative))
        .map_or_else(
            |_| chat_base.trim_end_matches('/').to_string(),
            |url| url.as_str().trim_end_matches('/').to_string(),
        )
}

/// Where a file that does not parse went wrong, as one row —
/// `line 3, column 10: …`, toml's own message after the colon.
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

/// A toml error, which runs over several lines (the key path it happened in
/// sits on a line of its own), joined into the one row a toast has.
fn one_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .filter(|row| !row.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

/// A chosen provider/model/key, assembled at the boundary from env vars and the
/// `/model` picker's selection, then resolved via [`ProvidersFile::model_config`].
#[derive(Debug, Clone, Default)]
pub struct Selection {
    pub provider_id: String,
    pub model: String,
    pub api_key: Option<String>,
    pub temperature: Option<f32>,
    /// The model's active thinking mode, when it supports reasoning — rides
    /// into the request payload. `None` sends no reasoning parameter at all.
    /// See `docs/providers/reasoning.md`.
    pub thinking: Option<ThinkingMode>,
    /// Whether the model accepts image input, when known (from the same
    /// `/v1/models` records the picker lists — `ModelEntry::vision`).
    /// `Some(false)` makes the backend degrade attachments gracefully instead
    /// of letting the provider fail the turn; `None` attaches optimistically.
    /// See `docs/tools/tools.md`.
    pub vision: Option<bool>,
    /// The context window the session gauges against, when known — the
    /// same number the footer's `{used}/{window}` reads. It rides the config
    /// because the Ollama wire **sends** it (`options.num_ctx`): the window
    /// the server holds must be the one the gauge claims (`docs/providers/ollama.md`).
    /// Every other wire ignores it. `None` = unknown.
    pub context: Option<u64>,
    /// The model's output-token cap, when known. It is an upper bound: the
    /// request asks for `min(this, the wire's conservative default)`, never
    /// for the whole cap. See [`ModelConfig::output_cap`].
    pub max_output: Option<u64>,
    /// The boundary's resolved [`Provider::api_base_env`] value, replacing the
    /// file's base when set (Ollama's `OLLAMA_HOST`). `None` or empty leaves
    /// the file's base in force.
    pub api_base: Option<String>,
    /// A stable per-session cache-affinity key, sent as the request's
    /// `prompt_cache_key` (and, for OpenRouter, `session_id`) so repeated
    /// requests land on the same provider/server and hit its warm prompt
    /// cache. The boundary mints one per process. See `docs/providers/prompt-caching.md`.
    pub cache_key: Option<String>,
    /// The selected **speed tier**'s wire id (`priority` for codex's fast
    /// mode) — the `/fast` choice, riding the request as `service_tier`.
    /// `None` is standard: no field at all. Only ever set to a tier the
    /// model's own record listed (`docs/providers/fast-mode.md`).
    pub service_tier: Option<String>,
}

/// The identity of one **route** to a model: the provider configuration
/// instance, its endpoint and wire protocol, plus the model id exactly as it
/// is sent. This is the key capability decisions and caches use — the same
/// model string through two routes is two models (`docs/providers/llm.md`,
/// GitHub issue #9).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RouteKey {
    /// The provider config instance (`providers.toml` id).
    pub provider_id: String,
    /// Its base URL, so two entries pointing at different deployments never
    /// share a capability row.
    pub api_base: String,
    /// The request/response dialect.
    pub wire_api: WireApi,
    /// The original model id — never normalized, never rewritten.
    pub model: String,
}

/// The fully-resolved config one [`crate::openai::OpenAiClient`] talks with.
#[derive(Debug, Clone, Default)]
pub struct ModelConfig {
    pub provider_id: String,
    pub provider_name: String,
    pub model: String,
    /// Chat-completions base (`{api_base}/chat/completions`).
    pub api_base: String,
    /// Models-listing base (`{api_model_base}/models`).
    pub api_model_base: String,
    pub api_key: Option<String>,
    /// How [`api_key`](Self::api_key) authenticates the request — a bearer as
    /// stored, a key on its own header, or no credential at all for a local
    /// server that takes none.
    pub auth: AuthScheme,
    /// The wire format the request takes (see [`WireApi`]).
    pub wire_api: WireApi,
    pub temperature: Option<f32>,
    /// The active thinking mode (see [`Selection::thinking`]).
    pub thinking: Option<ThinkingMode>,
    /// The model's image-input support (see [`Selection::vision`]).
    pub vision: Option<bool>,
    /// The session's context window (see [`Selection::context`]) — sent as
    /// `options.num_ctx` on the Ollama wire, ignored by every other.
    pub context: Option<u64>,
    /// The model's output-token cap (see [`Selection::max_output`]) — the
    /// upper bound [`Self::output_cap`] clamps a request to.
    pub max_output: Option<u64>,
    /// The per-session cache-affinity key (see [`Selection::cache_key`]).
    pub cache_key: Option<String>,
    /// The selected speed tier's wire id (see [`Selection::service_tier`]).
    pub service_tier: Option<String>,
    pub extra_headers: Vec<(String, String)>,
    /// Provider kwargs merged into the request body (e.g. `venice_parameters`).
    pub extra_body: serde_json::Map<String, serde_json::Value>,
    /// Request fields the provider's server refuses (see
    /// [`Provider::drop_params`]), taken out by [`Self::drop_refused`].
    pub drop_params: Vec<String>,
    /// The request field the thinking mode rides in on the chat-completions
    /// wire (see [`Provider::reasoning_param`]).
    pub reasoning_param: ReasoningParam,
}

/// The fields no request goes without, which [`ModelConfig::drop_refused`]
/// never takes out — a body with no model or no stream is no request to make.
const REQUIRED_FIELDS: [&str; 2] = ["model", "stream"];

impl ModelConfig {
    /// The route this config actually calls. Two configs with the same
    /// `model` and different providers/endpoints produce different keys, so
    /// capability or cache state can never cross routes.
    #[must_use]
    pub fn route_key(&self) -> RouteKey {
        RouteKey {
            provider_id: self.provider_id.clone(),
            api_base: self.api_base.clone(),
            wire_api: self.wire_api,
            model: self.model.clone(),
        }
    }

    /// Take the fields the provider's server refuses out of a request body —
    /// the last step of every wire's request, after the kwargs and the
    /// thinking mode have been merged in, so whatever put a field there it
    /// does not leave (`docs/providers/user-providers.md`). The model and the stream
    /// flag are never taken out.
    pub fn drop_refused(&self, fields: &mut serde_json::Map<String, serde_json::Value>) {
        for field in &self.drop_params {
            if !REQUIRED_FIELDS.contains(&field.as_str()) {
                fields.remove(field);
            }
        }
    }

    /// A bare config pointing at OpenAI itself — the test/`fallback` shape.
    #[must_use]
    pub fn fallback() -> Self {
        Self {
            provider_id: "openai".to_string(),
            provider_name: "OpenAI".to_string(),
            model: "gpt-4o-mini".to_string(),
            api_base: "https://api.openai.com/v1".to_string(),
            api_model_base: "https://api.openai.com/v1".to_string(),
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

    /// The Chat Completions route used to resolve per-endpoint capabilities.
    #[must_use]
    pub fn chat_route(&self) -> Option<crate::route::ChatRoute<'_>> {
        // Subscription auth may replace the configured base with a different
        // upstream. The verified DeepSeek/OpenRouter routes use API keys.
        (self.wire_api == WireApi::Chat
            && self.auth == AuthScheme::ApiKey
            && !self.extra_body.contains_key("model"))
        .then_some(crate::route::ChatRoute {
            provider: &self.provider_id,
            endpoint: self.api_base.trim_end_matches('/'),
            model: &self.model,
        })
    }

    /// Local capability fallback for verified routes when their listing is
    /// sparse or hasn't arrived. A deliberately overridden wire format uses
    /// the user's own capability configuration.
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

    /// Drop an unsupported request mode instead of mapping it to another.
    #[must_use]
    pub fn effective_chat_thinking(&self) -> Option<super::reasoning::ThinkingMode> {
        let requested = self.thinking?;
        match self.known_chat_model() {
            Some(model) => model.wire_mode(requested),
            None => Some(requested),
        }
    }

    /// Whether a verified Chat Completions route expects native DeepSeek's
    /// assistant reasoning field. Never infer it from a model-name substring.
    #[must_use]
    pub fn needs_reasoning_content(&self) -> bool {
        self.chat_route()
            .and_then(|route| route.known_model())
            .is_some()
    }

    /// The output cap a request asks for: the model's known upper bound
    /// clamped to the wire's conservative `default`. The cap is an upper
    /// bound, not a target — asking a gateway for the model's full 384K makes
    /// it reserve (and sometimes refuse) credits for a reply that will never
    /// be that long (`experiments/provider-matrix/report.md`). `None` or `0`
    /// means unknown, so the default stands.
    #[must_use]
    pub fn output_cap(&self, default: u64) -> u64 {
        self.max_output
            .filter(|cap| *cap > 0)
            .map_or(default, |cap| cap.min(default))
    }

    /// Is there enough here to talk to a real endpoint? A non-empty base, and
    /// a key — unless the scheme says a key is optional (a local Ollama
    /// server). The boundary falls back to the dummy backend when this is
    /// false.
    #[must_use]
    pub fn is_usable(&self) -> bool {
        let keyed = self.api_key.as_ref().is_some_and(|k| !k.is_empty());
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
        let (file, issues) = layer(&format!(
            r#"
[providers.groq]
name = "Groq"
descripton = "typo"

[providers.groq.kwargs]
api_base = "https://api.groq.com/openai/v1"
"#
        ));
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
