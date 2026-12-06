//! Parsing and fetching the provider's `/v1/models` listing.
//!
//! [`parse_models`] turns a body into [`ModelEntry`] rows and [`fetch_models`]
//! performs the request; `docs/providers/llm.md` describes the endpoint.

use std::io::Read;

use serde::Deserialize;

use super::reasoning::{ReasoningEffort, ReasoningSupport};
use super::service_tier::ServiceTier;
use super::{LlmError, Result};
use crate::config::ModelConfig;
use zeroth_model::cancel::CancelToken;
pub use zeroth_model::catalog::ModelEntry;

/// The wire shape of a listing response.
///
/// Records are borrowed [`RawValue`]s rather than materialized values: an
/// envelope parse then costs only a fat pointer per record. Deserializing the
/// whole list up front used to cost roughly ten times the body in small heap
/// blocks that the allocator kept around — about +6.6 MB RSS for opening
/// `/model` against a real 668 KB OpenRouter list, while the rows the picker
/// actually keeps ([`ModelEntry`]) come to ~47 KB (`examples/mem_probe.rs`).
/// [`parse_models`] therefore parses one record's tree at a time and drops it
/// before moving on; the peak is that one record. A malformed aggregator entry
/// (missing, null or non-string id; a row that is not an object) is skipped on
/// its own rather than failing the entire list as a decode error.
///
/// Neither array is required, so a body containing neither is
/// distinguishable from an empty catalog: such a body never mentioned its
/// models at all ([`not_a_listing`]).
///
/// A record arrives as `serde_json::value::RawValue`.
#[derive(Debug, Deserialize)]
struct ModelsResponse<'a> {
    /// The ChatGPT backend calls the array `models` and its records use `slug`
    /// (`docs/providers/chatgpt.md`). Carrying one extra field costs less than
    /// a second parser.
    #[serde(default, borrow)]
    models: Option<Vec<&'a serde_json::value::RawValue>>,
    #[serde(default, borrow)]
    data: Option<Vec<&'a serde_json::value::RawValue>>,
}

/// Whether `body` says anything about a models list: a bare array, or an object
/// with a `data` or `models` array. A server that answers an unknown path with
/// a 200 and an error object — LM Studio's habit — does not.
fn is_listing(body: &str) -> bool {
    body.trim_start().starts_with('[')
        || serde_json::from_str::<ModelsResponse>(body)
            .is_ok_and(|parsed| parsed.data.is_some() || parsed.models.is_some())
}

/// Build the error for a body that contains no list. This is not an empty
/// catalog — a server with no models still says so with an empty array — but a
/// server that said nothing about them, quoted in its own words (for example
/// `Unexpected endpoint or method. (GET /api/tags)`).
pub fn not_a_listing(body: &str) -> LlmError {
    let flat = body.split_whitespace().collect::<Vec<_>>().join(" ");
    LlmError::Decode(format!(
        "no models list in the response: {}",
        crate::util::truncate_chars(&flat, 120)
    ))
}

/// Parse a `/models` response into rows labelled with `provider`, ordered by
/// id — the picker's alphabetical order. A record lacking a usable string id
/// is skipped. A record's `name`, which OpenRouter and some aggregators send
/// and OpenAI does not, stands in for the display name when it is non-blank.
///
/// # Errors
/// A decode error is returned if the body matches neither the envelope nor a
/// bare array of records.
pub fn parse_models(body: &str, provider: &str) -> Result<Vec<ModelEntry>> {
    parse_models_for_route(body, provider, None)
}

/// The parser behind [`parse_models`], with the chat route that can supply a
/// local reasoning ladder when the listing itself is incomplete.
fn parse_models_for_route(
    body: &str,
    provider: &str,
    route: Option<crate::route::ChatRoute<'_>>,
) -> Result<Vec<ModelEntry>> {
    let decode = |e: serde_json::Error| LlmError::Decode(e.to_string());
    // Servers usually wrap the records in an envelope; Together AI returns the
    // bare array instead (`docs/providers/user-providers.md`). In both cases
    // the slices are borrowed and visited one by one below.
    let bare_records: Vec<&serde_json::value::RawValue>;
    let envelope: ModelsResponse;
    let records: &[&serde_json::value::RawValue] = if body.trim_start().starts_with('[') {
        bare_records = serde_json::from_str(body).map_err(decode)?;
        &bare_records
    } else {
        envelope = serde_json::from_str(body).map_err(decode)?;
        match (envelope.data.as_deref(), envelope.models.as_deref()) {
            (None, None) => return Err(not_a_listing(body)),
            (Some(rows), _) if !rows.is_empty() => rows,
            (_, Some(rows)) => rows,
            (Some(rows), None) => rows,
        }
    };

    let mut rows: Vec<ModelEntry> = records
        .iter()
        .filter_map(|raw| {
            // One record's tree lives at a time (see `ModelsResponse`). The
            // envelope parse already validated the syntax, so a failed
            // re-parse is just another row shape the skip below covers.
            let record: serde_json::Value = serde_json::from_str(raw.get()).ok()?;
            let mut row = entry_of(&record, provider)?;
            let Some(route) = route else {
                return Some(row);
            };
            let Some(local) = (crate::route::ChatRoute {
                model: &row.id,
                ..route
            })
            .known_model() else {
                return Some(row);
            };
            let advertised = record.get("reasoning").filter(|r| r.is_object());
            let has_full_ladder = advertised
                .and_then(|r| r.get("supported_efforts"))
                .is_some_and(serde_json::Value::is_array);
            let verified = local.reasoning();
            if has_full_ladder {
                // A ladder the server advertises beats the local fallback:
                // keep only levels both sides know, and do not offer On when
                // neither side can disable reasoning.
                row.reasoning = row.reasoning.and_then(|mut support| {
                    support.efforts.retain(|e| verified.efforts.contains(e));
                    support.can_disable &= verified.can_disable;
                    (!support.efforts.is_empty()).then_some(support)
                });
            } else {
                let mut support = verified;
                let mandatory = advertised
                    .and_then(|r| r.get("mandatory"))
                    .and_then(serde_json::Value::as_bool);
                if mandatory == Some(true) {
                    support.can_disable = false;
                }
                row.reasoning = Some(support);
            }
            Some(row)
        })
        .collect();
    rows.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(rows)
}

/// Convert a provider block's static `[[providers.<id>.models]]` rows into
/// picker entries (`docs/research/deepseek-adaptation.md`). Some providers list
/// their ids without the facts: DeepSeek's `/models` says nothing about the
/// reasoning ladder, vision or context window, so those live in the config and
/// [`merge_static`] overlays them onto the fetched rows.
#[must_use]
pub fn static_entries(provider: &str, models: &[crate::config::ProviderModel]) -> Vec<ModelEntry> {
    let mut entries: Vec<ModelEntry> = Vec::new();
    for model in models {
        // The ladder is put in canonical order regardless of the file's order:
        // Ctrl+T walks efforts in this order, and a repeated label would
        // otherwise offer the same rung twice.
        let ladder = ladder_of(model);
        let entry = ModelEntry {
            id: model.id.clone(),
            provider: provider.to_string(),
            display_name: model.name.clone().unwrap_or_else(|| model.id.clone()),
            reasoning: (!ladder.is_empty()).then_some(ReasoningSupport {
                efforts: ladder,
                can_disable: true,
                default_effort: None,
            }),
            vision: model.vision,
            context: model.context,
            max_output: model.max_output,
            service_tiers: Vec::new(),
        };
        // Shared `[[models]]` rows come first and each provider block's own
        // rows after (`ProvidersFile::catalog`). The later row wins for a
        // duplicate id, letting a provider adjust one model without restating
        // all the others.
        match entries.iter_mut().find(|existing| existing.id == entry.id) {
            Some(existing) => *existing = entry,
            None => entries.push(entry),
        }
    }
    entries
}

/// A model's reasoning labels as a canonical ladder: parsed, ordered by the
/// shared ladder, and deduplicated.
fn ladder_of(model: &crate::config::ProviderModel) -> Vec<ReasoningEffort> {
    let mut efforts: Vec<ReasoningEffort> = model
        .reasoning
        .iter()
        .filter_map(|label| ReasoningEffort::parse(label))
        .collect();
    efforts.sort_by_key(|effort| ladder_rank(*effort));
    efforts.dedup();
    efforts
}

/// Where `effort` sits on the shared ladder.
fn ladder_rank(effort: ReasoningEffort) -> usize {
    ReasoningEffort::LADDER
        .iter()
        .position(|rung| *rung == effort)
        .unwrap_or(usize::MAX)
}

/// Lay static entries over a fetched listing. A static row **replaces** the
/// fetched row with the same id, since its facts are authoritative; every
/// fetched id the static catalog does not mention is kept as-is
/// (`docs/research/deepseek-adaptation.md`).
#[must_use]
pub fn merge_static(listed: Vec<ModelEntry>, statics: Vec<ModelEntry>) -> Vec<ModelEntry> {
    if statics.is_empty() {
        return listed;
    }
    let replaced: std::collections::HashSet<&str> =
        statics.iter().map(|row| row.id.as_str()).collect();
    let mut out: Vec<ModelEntry> = listed
        .into_iter()
        .filter(|row| !replaced.contains(row.id.as_str()))
        .collect();
    out.extend(statics);
    out
}

/// Convert one listing record into a [`ModelEntry`], or `None` when it has no
/// usable string id — skipped, never fatal, because aggregator lists contain
/// the occasional malformed row.
fn entry_of(record: &serde_json::Value, provider: &str) -> Option<ModelEntry> {
    let id = record_id(record)?;
    if !is_callable(record) {
        return None;
    }
    let display_name = record_name(record).unwrap_or(id);
    let reasoning = reasoning_support_of(record);
    Some(ModelEntry {
        id: id.to_string(),
        provider: provider.to_string(),
        display_name: display_name.to_string(),
        reasoning,
        vision: vision_support_of(record),
        context: context_window_of(record),
        max_output: output_cap_of(record),
        service_tiers: service_tiers_of(record),
    })
}

/// The id a record is known by, or `None` when it has no non-empty string
/// one. LM Studio's native listing uses `key` instead.
fn record_id(record: &serde_json::Value) -> Option<&str> {
    let id = record
        .get("id")
        .or_else(|| record.get("slug"))
        .or_else(|| record.get("key").filter(|_| is_lmstudio_record(record)))?
        .as_str()?;
    (!id.is_empty()).then_some(id)
}

/// A record's human-readable name, when it sends one that is not blank.
fn record_name(record: &serde_json::Value) -> Option<&str> {
    let name = record
        .get("name")
        .or_else(|| record.get("display_name"))
        .and_then(serde_json::Value::as_str)?;
    (!name.trim().is_empty()).then_some(name)
}

/// Read a record's **speed tiers** (`docs/providers/fast-mode.md`): the ChatGPT
/// backend sends `service_tiers`, each `{id, name, description}`, in its own
/// order. A tier without a string id is dropped; a tier without a name is named
/// by its id. When no such list exists, the older
/// `additional_speed_tiers: ["fast"]` marker still means the fast tier, matching
/// `ModelPreset::supports_fast_mode`. Records from other providers say nothing
/// about tiers and therefore have none.
fn service_tiers_of(record: &serde_json::Value) -> Vec<ServiceTier> {
    let listed: Vec<ServiceTier> = record
        .get("service_tiers")
        .and_then(serde_json::Value::as_array)
        .map(|tiers| tiers.iter().filter_map(service_tier_of).collect())
        .unwrap_or_default();
    if listed.is_empty() && names_fast_tier(record) {
        vec![ServiceTier::fast()]
    } else {
        listed
    }
}

/// A non-blank string field of a tier entry, trimmed.
fn tier_text<'v>(tier: &'v serde_json::Value, key: &str) -> Option<&'v str> {
    tier.get(key)
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

/// One entry of a `service_tiers` array, or `None` for an entry without an id.
fn service_tier_of(tier: &serde_json::Value) -> Option<ServiceTier> {
    let id = tier.get("id")?.as_str()?.trim();
    if id.is_empty() {
        return None;
    }
    Some(ServiceTier::new(
        id,
        tier_text(tier, "name").unwrap_or(id),
        tier_text(tier, "description").unwrap_or(""),
    ))
}

/// Does the older marker name `["fast"]` as an additional speed tier?
fn names_fast_tier(record: &serde_json::Value) -> bool {
    let tiers = record
        .get("additional_speed_tiers")
        .and_then(serde_json::Value::as_array);
    tiers.is_some_and(|list| {
        list.iter().any(|tier| {
            tier.as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case("fast"))
        })
    })
}

/// Whether a record belongs to **LM Studio's** native listing
/// (`GET /api/v1/models`, `docs/providers/local-models.md`). That shape is
/// distinctive: the model is named by `key`, and every record lists the loaded
/// instances — a combination no other provider sends.
fn is_lmstudio_record(record: &serde_json::Value) -> bool {
    let named_by_key = record.get("key").is_some_and(serde_json::Value::is_string);
    let has_instances = record
        .get("loaded_instances")
        .is_some_and(serde_json::Value::is_array);
    named_by_key && has_instances
}

/// The context length an LM Studio model is **loaded** with: the window the
/// server currently holds, which is a load setting (often 4096) rather than the
/// largest window the model supports. With several loaded instances the
/// smallest wins, since a request can land on any of them. `None` for a model
/// that is not loaded (the first request loads it at a saved setting the
/// listing does not report), and for any record that is not LM Studio's.
fn lmstudio_loaded_context(record: &serde_json::Value) -> Option<u64> {
    if !is_lmstudio_record(record) {
        return None;
    }
    let instances = record.get("loaded_instances")?.as_array()?;
    instances
        .iter()
        .filter_map(|instance| instance.get("config")?.get("context_length")?.as_u64())
        .filter(|&window| window > 0)
        .reduce(u64::min)
}

/// A record's `capabilities` object if it is GitHub Copilot's — the nested
/// `{family, type, tokenizer, limits, supports}` shape no other provider sends.
/// All Copilot-specific probing hangs off this test, so a plain OpenAI-style
/// list is unaffected, as is any other server's `capabilities` object: a
/// gateway's flat booleans (OmniRoute's) sit next to a `supported_endpoints`
/// naming the Responses API, which [`is_callable`]'s Copilot rule would
/// otherwise treat as a model this client cannot call.
fn copilot_capabilities(record: &serde_json::Value) -> Option<&serde_json::Value> {
    let caps = record.get("capabilities").filter(|c| c.is_object())?;
    let has = |key: &str, shape: fn(&serde_json::Value) -> bool| caps.get(key).is_some_and(shape);
    let looks_like_copilot = has("type", serde_json::Value::is_string)
        || has("supports", serde_json::Value::is_object)
        || has("limits", serde_json::Value::is_object);
    looks_like_copilot.then_some(caps)
}

/// A record's `capabilities` object if it is **Anthropic's**: the
/// `{image_input, thinking, effort, …}` tree of `{supported: bool}` leaves sent
/// only by the Messages API's `/v1/models`. The deciding feature is the leaf,
/// not the key: Copilot's object of the same name has neither key, while a
/// gateway's flat boolean object (OmniRoute's `thinking: true`) has the key but
/// no leaf. Reading one as this tree turned its `true` into "unsupported" and
/// its missing `image_input` into a model that cannot see. See
/// `docs/providers/claude.md`.
fn anthropic_capabilities(record: &serde_json::Value) -> Option<&serde_json::Value> {
    let caps = record.get("capabilities").filter(|c| c.is_object())?;
    let has_leaf = |key: &str| {
        caps.get(key)
            .and_then(|leaf| leaf.get("supported"))
            .is_some_and(serde_json::Value::is_boolean)
    };
    (has_leaf("image_input") || has_leaf("thinking")).then_some(caps)
}

/// Copilot's `capabilities.supports` object, when present.
fn copilot_supports(record: &serde_json::Value) -> Option<&serde_json::Value> {
    copilot_capabilities(record)?
        .get("supports")
        .filter(|supports| supports.is_object())
}

/// One boolean in a Copilot `supports` object; a missing flag is off.
fn support_flag(supports: &serde_json::Value, name: &str) -> bool {
    supports
        .get(name)
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

/// Whether one `{ "supported": bool }` leaf is on.
fn supported(node: Option<&serde_json::Value>) -> bool {
    node.and_then(|n| n.get("supported"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

/// An Anthropic record's reasoning support.
///
/// The `effort` sub-object **is** the Ctrl+T ladder: it lists, per model, the
/// rungs the model accepts — the third provider to name a ladder directly
/// (`docs/providers/reasoning.md`). If it names nothing while `thinking` is
/// supported, the model uses the older token-budget form, which has no levels;
/// that is an on/off-only reasoner driven by [`ThinkingMode::On`]
/// (`crate::anthropic::thinking_body` reads the same distinction from the other
/// side).
///
/// `None` if the record advertises no thinking.
///
/// [`ThinkingMode`]: super::reasoning::ThinkingMode
fn anthropic_reasoning(caps: &serde_json::Value) -> Option<ReasoningSupport> {
    let thinking = caps.get("thinking")?;
    if !supported(Some(thinking)) {
        return None;
    }
    // Everything below assumes thinking is on.
    let efforts: Vec<ReasoningEffort> = caps
        .get("effort")
        .filter(|e| supported(Some(e)))
        .map(|effort| {
            ReasoningEffort::LADDER
                .iter()
                .copied()
                .filter(|level| supported(effort.get(level.as_str())))
                .collect()
        })
        .unwrap_or_default();
    // Most Anthropic models can be told to stop thinking, but those whose
    // thinking is always on answer `{"type": "disabled"}` with a 400. Where the
    // record names that leaf it decides; where it does not, the permissive
    // answer stands — an explicit disable on a model that accepts one, or (on
    // the budgeted family) no `thinking` field at all.
    let can_disable = thinking
        .get("types")
        .and_then(|types| types.get("disabled"))
        .is_none_or(|leaf| supported(Some(leaf)));
    Some(ReasoningSupport {
        efforts,
        can_disable,
        default_effort: None,
    })
}

/// One record's flat `capabilities.{key}` boolean, the shape an
/// OpenAI-compatible gateway (OmniRoute) sends where every capability is a bare
/// `true`/`false` (`docs/providers/user-providers.md`). `None` if the key is
/// missing or not a boolean, so Anthropic's `{supported}` leaves never read as
/// one of these.
fn flat_capability(record: &serde_json::Value, key: &str) -> Option<bool> {
    record.get("capabilities")?.get(key)?.as_bool()
}

/// The string tiers a gateway lists under `capabilities.effort_tiers`.
fn effort_tiers(record: &serde_json::Value) -> Vec<&str> {
    let tiers = record
        .get("capabilities")
        .and_then(|caps| caps.get("effort_tiers"))
        .and_then(serde_json::Value::as_array);
    tiers
        .map(|list| list.iter().filter_map(serde_json::Value::as_str).collect())
        .unwrap_or_default()
}

/// A gateway record's reasoning support, for a model whose flat
/// `capabilities.thinking` does not say it cannot think. `effort_tiers` **is**
/// the Ctrl+T ladder: the levels the gateway passes along for this model,
/// canonically ordered here like every other provider's list. The gateway
/// counts `"none"` as a tier, so the explicit disable `Off` is offered only
/// when the list names it. A list naming no known level — or no list at all —
/// means the level is not adjustable, so there is no Ctrl+T; not even Off,
/// which the gateway would pass to a model that never listed it as the effort
/// `none`, unchecked.
fn flat_reasoning(record: &serde_json::Value) -> Option<ReasoningSupport> {
    let tiers = effort_tiers(record);
    let mut efforts: Vec<ReasoningEffort> = tiers
        .iter()
        .filter_map(|tier| ReasoningEffort::parse(tier))
        .collect();
    efforts.sort_by_key(|e| ladder_rank(*e));
    efforts.dedup();
    if efforts.is_empty() {
        return None;
    }
    let can_disable = tiers
        .iter()
        .any(|tier| tier.trim().eq_ignore_ascii_case("none"));
    Some(ReasoningSupport {
        efforts,
        can_disable,
        default_effort: None,
    })
}

/// Whether this client can actually call the model. Copilot's list includes
/// records this client cannot use, and offering them fills the picker with
/// models that fail every turn:
///
/// - **embedding / completion** models (`capabilities.type`), which have no
///   chat surface;
/// - models served **only** from `/responses` (`supported_endpoints`) — most of
///   the current GPT-5 reasoning family — which reject `/chat/completions` with
///   a 400.
///
/// A missing endpoint list means chat completions (legacy GPT records omit it).
/// A record whose `capabilities` object is not Copilot's
/// ([`copilot_capabilities`]), or that has none, passes through: another
/// server's endpoint list says nothing about what this one serves.
fn is_callable(record: &serde_json::Value) -> bool {
    // LM Studio lists embedding models next to the chat ones, and every
    // install ships one (`docs/providers/local-models.md`).
    if is_lmstudio_record(record) {
        let kind = record.get("type").and_then(serde_json::Value::as_str);
        return matches!(kind, None | Some("llm" | "vlm"));
    }
    // The ChatGPT backend flags a record it does not want offered at all
    // (`docs/providers/chatgpt.md`). `hide` only means "not a headline model"
    // and stays selectable, so only `none` filters out.
    let visibility = record.get("visibility").and_then(serde_json::Value::as_str);
    if matches!(visibility, Some("none")) {
        return false;
    }
    let Some(capabilities) = copilot_capabilities(record) else {
        return true;
    };
    if let Some(kind) = capabilities.get("type").and_then(serde_json::Value::as_str) {
        if kind != "chat" {
            return false;
        }
    }
    let endpoints = record
        .get("supported_endpoints")
        .and_then(serde_json::Value::as_array);
    endpoints.is_none_or(|list| {
        list.iter()
            .any(|entry| entry.as_str() == Some("/chat/completions"))
    })
}

/// Read only explicitly advertised effort levels from a listing; boolean
/// reasoning flags are not a ladder.
fn reasoning_support_of(record: &serde_json::Value) -> Option<ReasoningSupport> {
    // LM Studio names a reasoning switch of its own
    // (`capabilities.reasoning`) which the chat wire's `reasoning` parameter
    // does not drive. A Ctrl+T mode the server ignores is a footer that lies
    // (`docs/providers/local-models.md`).
    if is_lmstudio_record(record) {
        return None;
    }
    if let Some(caps) = anthropic_capabilities(record) {
        return anthropic_reasoning(caps);
    }
    // models.dev's `capabilities.reasoning` object, as published by the OpenCode
    // catalogs (`docs/providers/opencode.md`): `supported` plus the exact
    // `effort` ladder. A gateway's flat `capabilities.reasoning: true` is a
    // boolean rather than this object and never reaches this branch, and LM
    // Studio's record was handled above.
    if let Some(reasoning) = record
        .get("capabilities")
        .and_then(|caps| caps.get("reasoning"))
        .filter(|reasoning| reasoning.is_object())
    {
        if !supported(Some(reasoning)) {
            return None;
        }
        let mut efforts: Vec<ReasoningEffort> = reasoning
            .get("effort")
            .and_then(serde_json::Value::as_array)
            .map(|levels| {
                levels
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .filter_map(ReasoningEffort::parse)
                    .collect()
            })
            .unwrap_or_default();
        efforts.sort_by_key(|e| ladder_rank(*e));
        efforts.dedup();
        if efforts.is_empty() {
            return None;
        }
        return Some(ReasoningSupport {
            efforts,
            can_disable: true,
            default_effort: None,
        });
    }
    // The OpenRouter `reasoning` object.
    if let Some(reasoning) = record.get("reasoning").filter(|r| r.is_object()) {
        let mandatory = reasoning
            .get("mandatory")
            .and_then(serde_json::Value::as_bool);
        let list = reasoning
            .get("supported_efforts")
            .and_then(serde_json::Value::as_array)?;
        let labels: Vec<&str> = list.iter().filter_map(|v| v.as_str()).collect();
        let mut efforts: Vec<ReasoningEffort> = labels
            .iter()
            .filter_map(|label| ReasoningEffort::parse(label))
            .collect();
        efforts.sort_by_key(|e| ladder_rank(*e));
        efforts.dedup();
        if efforts.is_empty() {
            return None;
        }
        let offers_none = labels.iter().any(|l| l.eq_ignore_ascii_case("none"));
        let default_effort = reasoning
            .get("default_effort")
            .and_then(serde_json::Value::as_str)
            .and_then(ReasoningEffort::parse);
        return Some(ReasoningSupport {
            efforts,
            can_disable: mandatory == Some(false) || offers_none,
            default_effort,
        });
    }
    // GitHub Copilot's `capabilities.supports`. Alone among the providers it
    // publishes the **exact** effort levels the model accepts, so Ctrl+T can
    // offer what the API will take rather than the default ladder — and never
    // send a level this model would reject.
    if let Some(supports) = copilot_supports(record) {
        let flag = |name: &str| support_flag(supports, name);
        let ladder = supports
            .get("reasoning_effort")
            .and_then(serde_json::Value::as_array);
        let budgeted = supports.get("max_thinking_budget").is_some() || flag("adaptive_thinking");
        let Some(levels) = ladder else {
            // Without a ladder this is an Anthropic-shaped model that takes a
            // thinking *budget*. It still reasons, so Ctrl+T has to offer On.
            return budgeted.then(|| ReasoningSupport {
                efforts: Vec::new(),
                can_disable: true,
                default_effort: None,
            });
        };
        let mut efforts: Vec<ReasoningEffort> = levels
            .iter()
            .filter_map(|level| level.as_str())
            .filter_map(ReasoningEffort::parse)
            .collect();
        efforts.sort_by_key(|e| ladder_rank(*e));
        efforts.dedup();
        if efforts.is_empty() && !budgeted {
            return None;
        }
        return Some(ReasoningSupport {
            // Reasoning is opt-in on Copilot: omitting the parameter is always
            // allowed, so Off is always a rung.
            can_disable: true,
            efforts,
            default_effort: None,
        });
    }
    // The ChatGPT backend's `supported_reasoning_levels` publishes the **exact**
    // rungs too, so Ctrl+T offers what the API accepts. Entries are
    // `{effort, description}` objects on the live endpoint and bare strings in
    // some fixtures; both are read.
    if let Some(levels) = record
        .get("supported_reasoning_levels")
        .and_then(serde_json::Value::as_array)
    {
        let named: Vec<String> = levels
            .iter()
            .filter_map(|level| {
                level
                    .as_str()
                    .or_else(|| level.get("effort")?.as_str())
                    .map(str::to_string)
            })
            .collect();
        let mut efforts: Vec<ReasoningEffort> = named
            .iter()
            .filter_map(|label| ReasoningEffort::parse(label))
            .collect();
        efforts.sort_by_key(|e| ladder_rank(*e));
        efforts.dedup();
        if efforts.is_empty() {
            return None;
        }
        return Some(ReasoningSupport {
            // An offered `"none"` is the off switch, not a rung; and omitting
            // the parameter is always allowed here anyway.
            can_disable: true,
            efforts,
            default_effort: record
                .get("default_reasoning_level")
                .and_then(serde_json::Value::as_str)
                .and_then(ReasoningEffort::parse),
        });
    }
    // A gateway's flat `capabilities` (OmniRoute's). Its `effort_tiers` is the
    // ladder whether or not a `thinking` key sits beside it: the gateway writes
    // `thinking` only for a model known to one of its capability sources, and
    // lists the levels discovery or its runtime learning found for the rest.
    // `thinking: false` is an answer that overrules a list the gateway left
    // behind and never cleared, and `thinking: true` with no listed level is no
    // ladder either. The `reasoning` flag is ignored: the gateway writes a
    // guess there for every model.
    let thinks = flat_capability(record, "thinking");
    let has_tier_list = record
        .get("capabilities")
        .and_then(|caps| caps.get("effort_tiers"))
        .is_some_and(serde_json::Value::is_array);
    if thinks.is_some() || has_tier_list {
        return match thinks {
            Some(false) => None,
            _ => flat_reasoning(record),
        };
    }
    venice_reasoning(record)
}

/// Venice's `model_spec.capabilities` booleans. An on/off switch it verified on
/// its own is not a numeric ladder.
fn venice_reasoning(record: &serde_json::Value) -> Option<ReasoningSupport> {
    let capabilities = record.get("model_spec")?.get("capabilities")?;
    let enabled = capabilities
        .get("supportsReasoning")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    enabled.then(|| ReasoningSupport {
        efforts: Vec::new(),
        can_disable: true,
        default_effort: None,
    })
}

/// OpenRouter's `architecture` tree: the modality array first, and the older
/// `modality` string's input side otherwise.
fn architecture_vision(arch: &serde_json::Value) -> Option<bool> {
    if let Some(inputs) = arch
        .get("input_modalities")
        .and_then(serde_json::Value::as_array)
    {
        return Some(inputs.iter().any(|m| m.as_str() == Some("image")));
    }
    let modality = arch.get("modality").and_then(serde_json::Value::as_str)?;
    let input_side = modality.split("->").next().unwrap_or("");
    Some(
        input_side
            .split('+')
            .any(|token| token.trim().eq_ignore_ascii_case("image")),
    )
}

/// Read a record's **image-input** (vision) capability, probing both provider
/// shapes as [`reasoning_support_of`] does:
///
/// - **OpenRouter**: `architecture.input_modalities`; `"image"` in it means
///   vision. Without that array, the older combined `architecture.modality`
///   string (`"text+image->text"`) decides by its **input** side only — an image
///   *generator* (`"text->image"`) is not image input.
/// - **Venice**: `model_spec.capabilities.supportsVision`.
///
/// `None` when the record says nothing either way (a bare OpenAI-style list);
/// the backend then attaches images optimistically, as it always has.
fn vision_support_of(record: &serde_json::Value) -> Option<bool> {
    // LM Studio's own `capabilities.vision`, an explicit boolean on every model
    // that chats.
    if is_lmstudio_record(record) {
        return record.get("capabilities")?.get("vision")?.as_bool();
    }
    // Anthropic's `capabilities.image_input.supported`. Every leaf is present
    // with an explicit boolean, so a missing key means "no vision" rather than
    // "unknown".
    if let Some(caps) = anthropic_capabilities(record) {
        return Some(supported(caps.get("image_input")));
    }
    if let Some(arch) = record.get("architecture").filter(|a| a.is_object()) {
        if let Some(answer) = architecture_vision(arch) {
            return Some(answer);
        }
    }
    // GitHub Copilot's `capabilities.supports.vision`. It never sends `false` —
    // an unsupported capability is simply absent — so once the object exists,
    // absence *is* the answer rather than "unknown".
    if let Some(supports) = copilot_supports(record) {
        return Some(support_flag(supports, "vision"));
    }
    // The ChatGPT backend's `input_modalities` is a bare top-level array, where
    // OpenRouter nests the same idea under `architecture`. A gateway that
    // flattens its capabilities (OmniRoute) sends the same array.
    if let Some(inputs) = record
        .get("input_modalities")
        .and_then(serde_json::Value::as_array)
    {
        return Some(inputs.iter().any(|m| m.as_str() == Some("image")));
    }
    // models.dev's top-level `modalities.input`, used by the OpenCode catalogs
    // (`docs/providers/opencode.md`). It spells an image as a MIME type
    // (`image/jpeg`) rather than the word, so the check is a prefix match.
    if let Some(inputs) = record
        .get("modalities")
        .and_then(|m| m.get("input"))
        .and_then(serde_json::Value::as_array)
    {
        return Some(
            inputs
                .iter()
                .filter_map(serde_json::Value::as_str)
                .any(|m| {
                    m.eq_ignore_ascii_case("image") || m.to_ascii_lowercase().starts_with("image/")
                }),
        );
    }
    // That gateway names modalities only for models whose modalities it knows;
    // its flat `capabilities.vision` still answers for the rest.
    if let Some(sees) = flat_capability(record, "vision") {
        return Some(sees);
    }
    record
        .get("model_spec")?
        .get("capabilities")?
        .get("supportsVision")?
        .as_bool()
}

/// Read a record's **output-token cap**, recognizing the shapes that really
/// publish one:
///
/// - **models.dev / OpenCode**: `limit.output` (the live catalog reports
///   `384000` for DeepSeek V4.1 Flash).
/// - **Anthropic**: `max_tokens`, which sits beside the input window
///   `max_input_tokens`.
/// - **OpenAI-compatible aggregators**: `max_completion_tokens`, or
///   OpenRouter's `top_provider.max_completion_tokens`.
///
/// A bare `max_tokens` without `max_input_tokens` is deliberately **not** read:
/// on most OpenAI-compatible listings that field is the context window, not the
/// output cap. `None` when the record does not say.
fn output_cap_of(record: &serde_json::Value) -> Option<u64> {
    let positive = |value: Option<&serde_json::Value>| {
        value
            .and_then(serde_json::Value::as_u64)
            .filter(|cap| *cap > 0)
    };
    positive(record.get("limit").and_then(|limit| limit.get("output")))
        .or_else(|| positive(record.get("max_completion_tokens")))
        .or_else(|| positive(record.get("max_output_tokens")))
        .or_else(|| {
            let top = record
                .get("top_provider")
                .and_then(|provider| provider.get("max_completion_tokens"));
            positive(top)
        })
        .or_else(|| {
            // Anthropic's listing has neither `context_length` nor `limit`;
            // `max_tokens` is the output cap only next to `max_input_tokens`.
            record
                .get("max_input_tokens")
                .and_then(|_| positive(record.get("max_tokens")))
        })
}

/// Read a record's context-window size, probing both provider shapes per record
/// like the vision probe:
///
/// - **OpenRouter** (and most aggregators): a top-level `context_length`.
/// - **Self-hosted servers**: vLLM's `max_model_len`, plus Mistral's and LM
///   Studio's `max_context_length` — the names a user's own OpenAI-compatible
///   provider most often uses (`docs/providers/user-providers.md`).
/// - **Venice**: `model_spec.availableContextTokens`.
/// - **GitHub Copilot**: `capabilities.limits.max_prompt_tokens`, falling back
///   to `max_context_window_tokens` (`docs/providers/copilot.md`).
///
/// `None` when the record does not say, or reports a non-positive size — a
/// meaningless window would divide the gauge by zero. See
/// `docs/architecture/compact.md`.
fn context_window_of(record: &serde_json::Value) -> Option<u64> {
    // An LM Studio model is served at its load setting, not its maximum, and a
    // model that is not loaded yet will load at a setting the listing does not
    // name: its window is unknown. Never `max_context_length`, which a gauge
    // would trust right up to the server's refusal.
    if is_lmstudio_record(record) {
        return lmstudio_loaded_context(record);
    }
    let raw = direct_window(record)
        .or_else(|| chatgpt_scaled_window(record))
        .or_else(|| copilot_prompt_window(record))?;
    (raw > 0).then_some(raw)
}

/// A window that a record states outright, under any of the names the
/// OpenAI-compatible ecosystem uses for it.
fn direct_window(record: &serde_json::Value) -> Option<u64> {
    if let Some(size) = record
        .get("context_length")
        .and_then(serde_json::Value::as_u64)
    {
        return Some(size);
    }
    if let Some(size) = ["max_model_len", "max_context_length"]
        .iter()
        .find_map(|key| record.get(key)?.as_u64())
    {
        return Some(size);
    }
    // Anthropic calls the window `max_input_tokens`: its listing has neither
    // `context_length` nor `context_window`, and the `max_tokens` beside it is
    // the *output* cap, so reading the wrong one would gauge a 1M window as
    // 128K.
    if let Some(size) = record
        .get("max_input_tokens")
        .and_then(serde_json::Value::as_u64)
    {
        return Some(size);
    }
    // models.dev's `limit.context` (with `limit.output` beside it), the shape
    // the OpenCode catalogs publish (`docs/providers/opencode.md`) — not a
    // gateway's `context_length`, and not `max_tokens`.
    if let Some(size) = record
        .get("limit")
        .and_then(|limit| limit.get("context"))
        .and_then(serde_json::Value::as_u64)
    {
        return Some(size);
    }
    record
        .get("model_spec")
        .and_then(|spec| spec.get("availableContextTokens"))
        .and_then(serde_json::Value::as_u64)
}

/// The ChatGPT backend's nominal window, reduced by the share of it the backend
/// accepts a prompt in (`effective_context_window_percent`, 95 by default) —
/// the same rule as Copilot's `max_prompt_tokens`: gauge against the limit the
/// API *enforces*, not the nominal one.
fn chatgpt_scaled_window(record: &serde_json::Value) -> Option<u64> {
    let window = record
        .get("context_window")
        .and_then(serde_json::Value::as_u64)
        .or_else(|| {
            record
                .get("max_context_window")
                .and_then(serde_json::Value::as_u64)
        })?;
    let percent = record
        .get("effective_context_window_percent")
        .and_then(serde_json::Value::as_u64)
        .filter(|p| (1..=100).contains(p))
        .unwrap_or(DEFAULT_EFFECTIVE_CONTEXT_PERCENT);
    Some(window.saturating_mul(percent) / 100)
}

/// GitHub Copilot's `capabilities.limits`. Its **prompt** cap is what to gauge
/// against rather than the nominal window: Copilot sets the two apart (a gpt-4o
/// window is 128000 while it accepts a 63997-token prompt), and the gauge
/// exists to keep a turn inside the limit the API enforces.
fn copilot_prompt_window(record: &serde_json::Value) -> Option<u64> {
    let limits = copilot_capabilities(record)?.get("limits")?;
    limits
        .get("max_prompt_tokens")
        .and_then(serde_json::Value::as_u64)
        .or_else(|| {
            limits
                .get("max_context_window_tokens")
                .and_then(serde_json::Value::as_u64)
        })
}

/// The share of a ChatGPT model's nominal window the backend accepts a prompt
/// in when the record does not say: our own default, which is the value in
/// force because the live listing does *not* send the field.
const DEFAULT_EFFECTIVE_CONTEXT_PERCENT: u64 = 95;

/// The `/models` endpoint for a config: `{api_model_base}/models`.
///
/// The ChatGPT backend additionally **requires** a `client_version` query
/// parameter; without it the listing is refused rather than defaulted
/// (`docs/providers/chatgpt.md`).
#[must_use]
pub fn models_endpoint(cfg: &ModelConfig) -> String {
    models_url(&cfg.api_model_base, cfg.auth, cfg.wire_api)
}

/// The `/models` URL for a base, auth scheme and wire format — the one place
/// that adds each listing's required query parameter.
///
/// The two listings that need one need it for opposite reasons, which is why
/// they read different fields: the ChatGPT backend's `client_version` belongs
/// to the **credential's** backend, while Anthropic's page size belongs to the
/// **listing**, whose pasted-key provider is an ordinary `AuthScheme::ApiKey`.
#[must_use]
fn models_url(base: &str, auth: crate::config::AuthScheme, wire: crate::config::WireApi) -> String {
    let base = base.trim_end_matches('/');
    match wire {
        crate::config::WireApi::Anthropic => format!("{base}/models?limit={ANTHROPIC_PAGE_SIZE}"),
        // Ollama's native listing: its `/v1/models` gives the names and
        // nothing else, while `/api/tags` (and each `/api/show`) carries the
        // window and capabilities (`docs/providers/ollama.md`).
        crate::config::WireApi::Ollama => format!("{base}/api/tags"),
        _ => {
            let _ = auth;
            format!("{base}/models")
        }
    }
}

/// The page size the Anthropic listing requests. Its default is **20**, which
/// silently truncates the catalog to whichever models happen to sort first — a
/// `/model` picker missing half its models with no error anywhere. 1000 is the
/// endpoint's own maximum and fits comfortably in one page.
const ANTHROPIC_PAGE_SIZE: u32 = 1000;

/// GET the provider's model list (boundary — real HTTP). `cancel` is polled so
/// that closing the picker does not leave the worker running.
///
/// # Errors
/// HTTP and decoding failures, and non-2xx responses, become an [`LlmError`].
pub fn fetch_models(cfg: &ModelConfig, cancel: &CancelToken) -> Result<Vec<ModelEntry>> {
    if cancel.is_cancelled() {
        return Err(LlmError::Cancelled);
    }
    // A one-shot GET on the session's **shared** HTTP client, using the chat
    // stream's per-operation stall deadline on purpose: `http_client` caches
    // one client per timeout, so giving models their own deadline paid for a
    // second full client stack (blocking-runtime thread, pool, TLS config) for
    // the life of the process (see `openai::NET_OP_TIMEOUT`).
    let client = crate::util::http_client(crate::openai::NET_OP_TIMEOUT)?;
    // The same auth seam as the chat request: a subscription token is exchanged
    // for the bearer the API takes, the account's own host outranks the
    // configured one (`docs/providers/copilot.md`), and the credential's own
    // identity headers come along (`docs/providers/chatgpt.md`).
    let auth = crate::auth::request_auth(cfg)?;
    let url = auth.base.as_ref().map_or_else(
        || models_endpoint(cfg),
        |base| models_url(base, cfg.auth, cfg.wire_api),
    );
    let listing = request_listing(&client, cfg, &auth, &url, cancel);
    // A native listing the server does not have steps aside for the chat
    // base's `/models`, which every chat-completions server answers
    // (`docs/providers/local-models.md`): such a path gets a 404 — or, as LM
    // Studio before 0.4 answers its native `/api/v1/models`, a 200 with an
    // error object that holds no models list.
    let chat_listing = (cfg.wire_api == crate::config::WireApi::Chat
        && auth.base.is_none()
        && cfg.api_model_base.trim_end_matches('/') != cfg.api_base.trim_end_matches('/'))
    .then(|| models_url(&cfg.api_base, cfg.auth, cfg.wire_api));
    let body = match listing {
        Err(LlmError::Api { status: 404, .. }) if chat_listing.is_some() => {
            let chat = chat_listing.as_deref().unwrap_or_default();
            request_listing(&client, cfg, &auth, chat, cancel)?
        }
        Ok(body) if chat_listing.is_some() && !is_listing(&body) => {
            let chat = chat_listing.as_deref().unwrap_or_default();
            request_listing(&client, cfg, &auth, chat, cancel)?
        }
        Ok(body) => body,
        Err(err) => return Err(err),
    };
    if cfg.wire_api == crate::config::WireApi::Ollama {
        let base = auth
            .base
            .clone()
            .unwrap_or_else(|| cfg.api_model_base.clone());
        return ollama_catalog(&client, cfg, &auth, &base, &body, cancel);
    }
    parse_models_for_route(&body, &cfg.provider_id, cfg.chat_route())
}

/// Perform one listing GET and return its body, with the caller's identity
/// applied.
fn request_listing(
    client: &reqwest::blocking::Client,
    cfg: &ModelConfig,
    auth: &crate::auth::RequestAuth,
    url: &str,
    cancel: &CancelToken,
) -> Result<String> {
    let request = client.get(url).header("accept", "application/json");
    let mut resp = apply_identity(request, cfg, auth)
        .send()
        .map_err(|e| LlmError::transport(&e))?;
    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        return Err(LlmError::Api {
            status,
            body: read_lossy(&mut resp),
        });
    }
    if cancel.is_cancelled() {
        return Err(LlmError::Cancelled);
    }
    read_bounded(&mut resp)
}

/// Add the bearer token and the extra/identity headers to a request.
fn apply_identity(
    mut request: reqwest::blocking::RequestBuilder,
    cfg: &ModelConfig,
    auth: &crate::auth::RequestAuth,
) -> reqwest::blocking::RequestBuilder {
    if let Some(key) = &auth.bearer {
        request = request.bearer_auth(key);
    }
    for (k, v) in &cfg.extra_headers {
        request = request.header(k, v);
    }
    for (k, v) in &auth.headers {
        request = request.header(k, v);
    }
    request
}

/// Read a body cap's worth of text, ignoring read failures (an error body is
/// best-effort by design).
fn read_lossy(resp: &mut reqwest::blocking::Response) -> String {
    let mut body = String::new();
    let _ = resp.take(MODELS_BODY_MAX_BYTES).read_to_string(&mut body);
    body
}

/// Read a response body with the models cap applied.
fn read_bounded(resp: &mut reqwest::blocking::Response) -> Result<String> {
    let mut body = String::new();
    resp.take(MODELS_BODY_MAX_BYTES)
        .read_to_string(&mut body)
        .map_err(|e| LlmError::Http(e.to_string()))?;
    Ok(body)
}

/// The Ollama catalog (boundary — real HTTP). The `/api/tags` body already in
/// hand names the models; one `POST /api/show` per model supplies what the
/// listing may omit — the context window, the capabilities, and the
/// Modelfile's own `num_ctx`, which only the show carries and the window rule
/// must honor (`docs/providers/ollama.md`). A failed show keeps the tags record
/// unchanged instead of dropping the model. The walk is sequential, polling
/// cancellation between calls, so a closed picker stops it.
///
/// The server's configured default window is read from this process's
/// `OLLAMA_CONTEXT_LENGTH`, mirroring the server's own; the cloud, which serves
/// every model at its maximum, is identified by its host.
fn ollama_catalog(
    client: &reqwest::blocking::Client,
    cfg: &ModelConfig,
    auth: &crate::auth::RequestAuth,
    base: &str,
    native: &str,
    cancel: &CancelToken,
) -> Result<Vec<ModelEntry>> {
    use super::ollama;
    let default_window = std::env::var(ollama::CONTEXT_LENGTH_ENV)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|&window| window > 0);
    let cloud = ollama::is_cloud_host(base);
    let show_url = format!("{}/api/show", base.trim_end_matches('/'));
    let mut entries = Vec::new();
    for tag in ollama::tags_records(native)? {
        if cancel.is_cancelled() {
            return Err(LlmError::Cancelled);
        }
        let detail = ollama_show(client, cfg, auth, &show_url, &tag.name)
            .and_then(|body| ollama::show_record(&tag.name, &body))
            .ok();
        let model = match detail {
            Some(detail) => merge_show(tag, detail),
            None => tag,
        };
        if let Some(entry) = ollama::entry_of(&model, &cfg.provider_id, default_window, cloud) {
            entries.push(entry);
        }
    }
    entries.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(entries)
}

/// Fold a `/api/show` record over its `/api/tags` record. The show is the
/// fuller account, but something the listing already said is not contradicted
/// by a show that says nothing.
fn merge_show(
    tag: super::ollama::CatalogRecord,
    mut detail: super::ollama::CatalogRecord,
) -> super::ollama::CatalogRecord {
    detail.capabilities = detail.capabilities.or(tag.capabilities);
    detail.context_length = detail.context_length.or(tag.context_length);
    if detail.family.is_empty() {
        detail.family = tag.family;
    }
    detail.remote |= tag.remote;
    detail
}

/// One `POST /api/show` for `model`, its body bounded like the listing's.
fn ollama_show(
    client: &reqwest::blocking::Client,
    cfg: &ModelConfig,
    auth: &crate::auth::RequestAuth,
    url: &str,
    model: &str,
) -> Result<String> {
    let request = client
        .post(url)
        .header("accept", "application/json")
        .json(&serde_json::json!({"model": model}));
    let mut resp = apply_identity(request, cfg, auth)
        .send()
        .map_err(|e| LlmError::transport(&e))?;
    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        return Err(LlmError::Api {
            status,
            body: read_lossy(&mut resp),
        });
    }
    read_bounded(&mut resp)
}

/// The most a `/models` response body may buffer — the
/// `SHELL_OUTPUT_MAX_BYTES` posture: an unbounded `read_to_string` from the
/// network lets one broken (or hostile) endpoint balloon resident memory
/// without limit. Generous: the largest real list (OpenRouter's whole catalog)
/// is under 1 MiB, and a body cut off at the cap fails the parse as an ordinary
/// decode error.
const MODELS_BODY_MAX_BYTES: u64 = 8 * 1024 * 1024;

#[cfg(test)]
mod tests {
    use super::*;
    use ReasoningEffort::{High, Low, Max, Medium, Ultra, XHigh};

    fn config_model(
        id: &str,
        efforts: &[&str],
        vision: Option<bool>,
        context: Option<u64>,
    ) -> crate::config::ProviderModel {
        crate::config::ProviderModel {
            id: id.to_string(),
            name: Some(format!("{id} friendly")),
            reasoning: efforts.iter().map(|e| (*e).to_string()).collect(),
            vision,
            context,
            max_output: Some(384_000),
        }
    }

    #[test]
    fn listing_openrouter_deepseek_capabilities_follow_exact_listing_routes() {
        let payload = r#"{"data":[
              {"id":"deepseek/deepseek-v4.1-flash","reasoning":{"mandatory":true,"supported_efforts":["low","high"]}},
              {"id":"unrelated","supported_parameters":["reasoning_effort"]}
          ]}"#;
        let mut config = ModelConfig::fallback();
        config.provider_id = "openrouter".to_string();
        config.api_base = "https://openrouter.ai/api/v1".to_string();
        let known =
            parse_models_for_route(payload, &config.provider_id, config.chat_route()).unwrap();
        let flash = known
            .iter()
            .find(|m| m.id == "deepseek/deepseek-v4.1-flash")
            .unwrap();
        let support = flash.reasoning.as_ref().unwrap();
        assert_eq!(support.efforts, [Low, High]);
        assert!(!support.can_disable);
        assert!(
            known
                .iter()
                .find(|m| m.id == "unrelated")
                .unwrap()
                .reasoning
                .is_none()
        );

        let sparse = r#"{"data":[{"id":"deepseek/deepseek-v4.1-flash"}]}"#;
        let rows =
            parse_models_for_route(sparse, &config.provider_id, config.chat_route()).unwrap();
        assert_eq!(
            rows[0].reasoning.as_ref().unwrap().efforts,
            [Low, High, Max]
        );

        config.api_base = "https://router.example/api/v1".to_string();
        let rows =
            parse_models_for_route(sparse, &config.provider_id, config.chat_route()).unwrap();
        assert!(rows[0].reasoning.is_none());
    }

    #[test]
    fn listing_a_static_catalog_turns_into_picker_entries_in_ladder_order() {
        let items = static_entries(
            "deepseek",
            &[config_model(
                "deepseek-flash",
                &["max", "low", "high"],
                Some(true),
                Some(1_000_000),
            )],
        );
        let item = &items[0];
        assert_eq!(item.id, "deepseek-flash");
        assert_eq!(item.provider, "deepseek");
        assert_eq!(item.display_name, "deepseek-flash friendly");
        let support = item.reasoning.as_ref().expect("it reasons");
        assert_eq!(
            support.efforts,
            vec![Low, High, Max],
            "the file's order is re-sorted onto the canonical ladder"
        );
        assert!(support.can_disable, "DeepSeek's thinking can be turned off");
        assert_eq!(item.vision, Some(true));
        assert_eq!(item.context, Some(1_000_000));
        assert!(item.service_tiers.is_empty());
    }

    #[test]
    fn listing_a_static_model_with_no_ladder_does_not_reason() {
        let items = static_entries("p", &[config_model("plain", &[], None, None)]);
        assert!(items[0].reasoning.is_none());
    }

    #[test]
    fn listing_a_later_static_row_replaces_an_earlier_one_with_the_same_id() {
        // `ProvidersFile::catalog` puts shared `[[models]]` rows first and a
        // provider block's own rows after, and this last-wins dedupe is what
        // lets a block correct one field without restating the rest
        // (`docs/research/deepseek-adaptation.md`).
        let items = static_entries(
            "p",
            &[
                config_model("deepseek-flash", &["high"], Some(true), Some(1_000_000)),
                config_model("deepseek-flash", &[], Some(false), None),
            ],
        );
        assert_eq!(items.len(), 1, "one row per id");
        assert_eq!(items[0].vision, Some(false), "the later row wins whole");
        assert!(items[0].reasoning.is_none());
    }

    #[test]
    fn listing_static_rows_replace_fetched_rows_by_id_and_keep_the_rest() {
        let listed = vec![
            ModelEntry {
                id: "deepseek-flash".to_string(),
                provider: "deepseek".to_string(),
                display_name: "fetched name".to_string(),
                reasoning: None,
                vision: None,
                context: None,
                max_output: None,
                service_tiers: Vec::new(),
            },
            ModelEntry {
                id: "extra".to_string(),
                provider: "deepseek".to_string(),
                display_name: "extra".to_string(),
                reasoning: None,
                vision: None,
                context: None,
                max_output: None,
                service_tiers: Vec::new(),
            },
        ];
        let statics = static_entries(
            "deepseek",
            &[config_model(
                "deepseek-flash",
                &["high"],
                Some(false),
                Some(1_000),
            )],
        );
        let merged = merge_static(listed, statics);
        assert_eq!(merged.len(), 2, "the fetched extra stays");
        let flash = merged
            .iter()
            .find(|m| m.id == "deepseek-flash")
            .expect("the static row");
        assert_eq!(flash.display_name, "deepseek-flash friendly");
        assert_eq!(flash.context, Some(1_000));
        assert!(merged.iter().any(|m| m.id == "extra"));
        // No static catalog is the identity.
        let listed = vec![ModelEntry {
            id: "one".to_string(),
            provider: "p".to_string(),
            display_name: "one".to_string(),
            reasoning: None,
            vision: None,
            context: None,
            max_output: None,
            service_tiers: Vec::new(),
        }];
        assert_eq!(merge_static(listed.clone(), Vec::new()), listed);
    }

    // --- Anthropic's `/v1/models` (docs/providers/claude.md) ---

    /// One record in the shape Anthropic's listing actually sends.
    fn anthropic_body(extra: &str) -> String {
        format!(
            r#"{{"data":[{{"id":"claude-opus-5","type":"model",
                  "display_name":"Claude Opus 5","created_at":"2026-07-24T00:00:00Z",
                  "max_input_tokens":1000000,"max_tokens":128000,
                  "capabilities":{{{extra}}}}}]}}"#
        )
    }

    #[test]
    fn listing_an_anthropic_record_reports_its_window_from_max_input_tokens() {
        // There is no `context_length` and no `context_window` on this list,
        // and the `max_tokens` beside it is the *output* cap — reading the
        // wrong one gauges a 1M window against 128K.
        let payload = anthropic_body(r#""image_input":{"supported":true}"#);
        let rows = parse_models(&payload, "anthropic").unwrap();
        assert_eq!(rows[0].context, Some(1_000_000));
        assert_eq!(rows[0].max_output, Some(128_000), "max_tokens");
        assert_eq!(rows[0].display_name, "Claude Opus 5");
    }

    #[test]
    fn listing_an_anthropic_record_reports_vision_from_image_input() {
        let seeing = anthropic_body(r#""image_input":{"supported":true}"#);
        assert_eq!(
            parse_models(&seeing, "anthropic").unwrap()[0].vision,
            Some(true)
        );
        // Every leaf here is explicit, so `false` is an answer, not a silence.
        let blind = anthropic_body(r#""image_input":{"supported":false}"#);
        assert_eq!(
            parse_models(&blind, "anthropic").unwrap()[0].vision,
            Some(false)
        );
    }

    #[test]
    fn listing_an_anthropic_effort_object_is_the_ctrl_t_ladder_itself() {
        // The third provider to name the ladder natively (docs/providers/reasoning.md).
        let payload = anthropic_body(
            r#""image_input":{"supported":true},
                 "thinking":{"supported":true,"types":{"adaptive":{"supported":true}}},
                 "effort":{"supported":true,
                   "low":{"supported":true},"medium":{"supported":true},
                   "high":{"supported":true},"xhigh":{"supported":true},
                   "max":{"supported":true}}"#,
        );
        let reasoning = parse_models(&payload, "anthropic").unwrap()[0]
            .reasoning
            .clone()
            .expect("a reasoning-capable model");
        assert_eq!(reasoning.efforts, vec![Low, Medium, High, XHigh, Max,]);
        assert!(reasoning.can_disable);
    }

    #[test]
    fn listing_an_anthropic_effort_object_offers_only_the_rungs_it_names() {
        let payload = anthropic_body(
            r#""thinking":{"supported":true},
                 "effort":{"supported":true,
                   "low":{"supported":true},"medium":{"supported":true},
                   "high":{"supported":true},
                   "xhigh":{"supported":false},"max":{"supported":false}}"#,
        );
        let reasoning = parse_models(&payload, "anthropic").unwrap()[0]
            .reasoning
            .clone()
            .expect("reasoning");
        assert_eq!(reasoning.efforts, vec![Low, Medium, High]);
    }

    #[test]
    fn listing_an_anthropic_model_that_cannot_stop_thinking_is_not_offered_the_off_rung() {
        // `thinking: {"type": "disabled"}` is a 400 on the models whose
        // thinking is always on. Ctrl+T must not be able to reach a mode that
        // fails every request — so where the record says so, `Off` goes away.
        let payload = anthropic_body(
            r#""thinking":{"supported":true,
                   "types":{"adaptive":{"supported":true},"disabled":{"supported":false}}},
                 "effort":{"supported":true,"high":{"supported":true},"max":{"supported":true}}"#,
        );
        let reasoning = parse_models(&payload, "anthropic").unwrap()[0]
            .reasoning
            .clone()
            .expect("reasoning");
        assert!(!reasoning.can_disable);
        assert!(
            !reasoning
                .modes()
                .contains(&crate::reasoning::ThinkingMode::Off),
            "{:?}",
            reasoning.modes()
        );
        // A record that says nothing keeps the old, permissive answer.
        let quiet = anthropic_body(r#""thinking":{"supported":true}"#);
        assert!(
            parse_models(&quiet, "anthropic").unwrap()[0]
                .reasoning
                .as_ref()
                .unwrap()
                .can_disable
        );
    }

    #[test]
    fn listing_an_anthropic_model_with_thinking_but_no_efforts_is_an_on_off_reasoner() {
        // The older budgeted family: it thinks, but takes no effort level —
        // which is the mode `anthropic::thinking_body` maps to `budget_tokens`.
        let payload = anthropic_body(
            r#""thinking":{"supported":true,"types":{"enabled":{"supported":true}}}"#,
        );
        let reasoning = parse_models(&payload, "anthropic").unwrap()[0]
            .reasoning
            .clone()
            .expect("reasoning");
        assert!(reasoning.efforts.is_empty());
        assert_eq!(reasoning.modes().len(), 2, "just Off and On");
    }

    #[test]
    fn listing_an_anthropic_model_that_says_it_cannot_think_offers_no_ctrl_t() {
        let payload = anthropic_body(r#""thinking":{"supported":false}"#);
        assert_eq!(
            parse_models(&payload, "anthropic").unwrap()[0].reasoning,
            None
        );
        let silent = anthropic_body(r#""image_input":{"supported":true}"#);
        assert_eq!(
            parse_models(&silent, "anthropic").unwrap()[0].reasoning,
            None
        );
    }

    #[test]
    fn listing_a_flat_capabilities_object_never_reaches_the_anthropic_sniffs() {
        // Another server's `capabilities` object is nothing like Anthropic's;
        // telling them apart by shape — not by key name — is what keeps each
        // sniff to its own form.
        let flat = r#"{"data":[{"id":"gpt-4o","capabilities":{"type":"chat",
              "limits":{"max_prompt_tokens":63997},"supports":{"vision":true}}}]}"#;
        let rows = parse_models(flat, "gateway").unwrap();
        assert_eq!(rows[0].context, Some(63_997), "the flat rule stands");
        assert_eq!(rows[0].vision, Some(true));
    }

    #[test]
    fn listing_only_a_supported_leaf_marks_the_anthropic_capability_tree() {
        // Anthropic's leaves are `{supported: bool}` objects, and that shape —
        // not the key's name — is what tells its tree apart. A bare value
        // under the same name is another server's flat shape (a gateway's
        // `thinking: true` turned every model behind it blind), which says
        // nothing about image input: unknown, never Anthropic's explicit "no".
        for caps in [
            r#""thinking":true"#,
            r#""image_input":true"#,
            r#""thinking":"enabled""#,
            r#""thinking":{"type":"enabled"}"#,
        ] {
            let payload = format!(r#"{{"data":[{{"id":"m","capabilities":{{{caps}}}}}]}}"#);
            assert_eq!(
                parse_models(&payload, "p").unwrap()[0].vision,
                None,
                "{caps}"
            );
        }
    }

    // --- a gateway's flat capabilities (OmniRoute — docs/providers/user-providers.md) ---

    /// One record of a gateway's `/v1/models` in the shape OmniRoute sends
    /// for every model it routes: a flat `capabilities` object of booleans
    /// beside a top-level `input_modalities` list. Its `thinking` shares a
    /// name with a key of Anthropic's tree, but is a bare boolean rather than
    /// a `{supported: …}` leaf.
    fn omniroute_body(capabilities: &str, extra: &str) -> String {
        format!(
            r#"{{"object":"list","data":[{{"id":"codex/gpt-6-astra","object":"model",
                  "owned_by":"codex","capabilities":{{{capabilities}}}{extra}}}]}}"#
        )
    }

    #[test]
    fn listing_a_gateways_boolean_thinking_flag_is_not_read_as_an_anthropic_leaf() {
        // `thinking: true` used to mark the record as Anthropic's, whose
        // leaves read a bare boolean as unsupported and the absent
        // `image_input` as a model that cannot see: every image refused on a
        // model the gateway serves pictures to. The record's own modalities
        // decide.
        let payload = omniroute_body(
            r#""vision":true,"tool_calling":true,"reasoning":true,"thinking":true"#,
            r#","input_modalities":["text","image"]"#,
        );
        let rows = parse_models(&payload, "omniroute").unwrap();
        assert_eq!(rows[0].vision, Some(true));
    }

    #[test]
    fn listing_a_gateways_effort_tiers_are_the_reported_records_ctrl_t_ladder() {
        // The reported record in full: read as Anthropic's tree, it was blind
        // and offered Ctrl+T nothing to cycle, though it names its levels.
        let payload = omniroute_body(
            r#""vision":true,"tool_calling":true,"reasoning":true,"thinking":true,
                 "supportsThinking":true,
                 "effort_tiers":["low","medium","high","xhigh","max","ultra"]"#,
            r#","input_modalities":["text","image"],"output_modalities":["text"]"#,
        );
        let model = &parse_models(&payload, "omniroute").unwrap()[0];
        assert_eq!(model.vision, Some(true));
        let reasoning = model.reasoning.clone().expect("a reasoning model");
        assert_eq!(
            reasoning.efforts,
            vec![Low, Medium, High, XHigh, Max, Ultra,]
        );
    }

    #[test]
    fn listing_a_gateways_effort_tiers_are_ordered_and_offer_no_off_without_none() {
        // The levels the gateway passes on for this model, canonically
        // re-ordered like every other provider's list, a label off the ladder
        // skipped. The gateway counts `none` among its tiers, so a list
        // without it offers no way to turn the thinking off — and Ctrl+T
        // offers no explicit disable either.
        let payload = omniroute_body(
            r#""tool_calling":true,"reasoning":true,"thinking":true,
                 "effort_tiers":["max","low","turbo","high","low"]"#,
            "",
        );
        let reasoning = parse_models(&payload, "p").unwrap()[0]
            .reasoning
            .clone()
            .expect("reasoning");
        assert_eq!(reasoning.efforts, vec![Low, High, Max]);
        assert!(!reasoning.can_disable);
        assert!(
            !reasoning
                .modes()
                .contains(&crate::reasoning::ThinkingMode::Off),
            "{:?}",
            reasoning.modes()
        );
    }

    // --- models.dev's catalog (OpenCode Go — docs/providers/opencode.md) ---

    /// One record in the shape `https://opencode.ai/inference/go/v1/models`
    /// (and models.opencode.ai) sends: the window under `limit.context`, the
    /// modalities under `modalities.input` as MIME types, and the Ctrl+T
    /// ladder under `capabilities.reasoning.effort`.
    fn models_dev_body(id: &str, context: u64, modalities: &str, reasoning: &str) -> String {
        format!(
            r#"{{"object":"list","data":[{{"id":"{id}","object":"model",
                  "owned_by":"opencode","name":"A Model",
                  "modalities":{{"input":{modalities},"output":["text"]}},
                  "capabilities":{{{reasoning}}},
                  "limit":{{"context":{context},"output":384000}}}}]}}"#
        )
    }

    #[test]
    fn listing_a_models_dev_record_reports_its_window_vision_and_ctrl_t_ladder() {
        let payload = models_dev_body(
            "deepseek-v4.1-flash",
            1_000_000,
            r#"["text","image/jpeg","image/png"]"#,
            r#""tools":{"supported":true},"reasoning":{"supported":true,"effort":["low","high","max"]}"#,
        );
        let model = &parse_models(&payload, "opencode_go").unwrap()[0];
        assert_eq!(model.context, Some(1_000_000), "limit.context");
        assert_eq!(model.max_output, Some(384_000), "limit.output");
        assert_eq!(model.vision, Some(true), "modalities.input MIME types");
        let reasoning = model.reasoning.clone().expect("a reasoning model");
        assert_eq!(reasoning.efforts, vec![Low, High, Max]);
        assert!(reasoning.can_disable, "omitting reasoning_effort is Off");
    }

    #[test]
    fn listing_a_models_dev_text_only_record_says_so() {
        let payload = models_dev_body(
            "longcat-2.0",
            128_000,
            r#"["text"]"#,
            r#""tools":{"supported":true},"reasoning":{"supported":false}"#,
        );
        let model = &parse_models(&payload, "opencode_go").unwrap()[0];
        assert_eq!(model.vision, Some(false));
        assert!(model.reasoning.is_none());
    }

    #[test]
    fn listing_a_gateways_none_tier_is_the_off_switch() {
        // The gateway's fallback list for a model whose own levels it doesn't
        // know: `none` is reasoning off, not a rung.
        let payload = omniroute_body(
            r#""tool_calling":true,"reasoning":true,"thinking":true,
                 "effort_tiers":["none","low","medium","high","xhigh","max"]"#,
            "",
        );
        let reasoning = parse_models(&payload, "p").unwrap()[0]
            .reasoning
            .clone()
            .expect("reasoning");
        assert_eq!(reasoning.efforts, vec![Low, Medium, High, XHigh, Max,]);
        assert!(reasoning.can_disable);
        assert_eq!(
            reasoning.default_mode(),
            crate::reasoning::ThinkingMode::Effort(Low)
        );
    }

    #[test]
    fn listing_a_gateway_model_that_thinks_without_tiers_offers_no_ctrl_t() {
        // No level listed — no `effort_tiers` at all (the gateway's built-in
        // rows), the empty list it sends for a family that takes none,
        // or a list naming no level this client knows — is the gateway saying
        // the level isn't adjustable. Not even Off: the gateway turns Off
        // into the effort `none` and passes it builtin unchecked, to a model
        // that never listed it.
        for caps in [
            r#""tool_calling":true,"reasoning":true,"thinking":true"#,
            r#""tool_calling":true,"reasoning":true,"thinking":true,"effort_tiers":[]"#,
            r#""tool_calling":true,"reasoning":true,"thinking":true,"effort_tiers":["none"]"#,
            r#""tool_calling":true,"reasoning":true,"thinking":true,"effort_tiers":["turbo"]"#,
        ] {
            let payload = omniroute_body(caps, "");
            assert_eq!(
                parse_models(&payload, "p").unwrap()[0].reasoning,
                None,
                "{caps}"
            );
        }
    }

    #[test]
    fn listing_a_gateways_levels_are_read_where_it_names_no_thinking_flag() {
        // The gateway writes `thinking` only for a model one of its capability
        // sources knows. A model it discovered builtin arrives with the
        // levels that discovery, or the gateway's own runtime learning, found
        // — and no `thinking` key at all. The levels still say what it takes.
        let payload = omniroute_body(
            r#""effort_tiers":["high","low","medium"],"tool_calling":true,"reasoning":true"#,
            r#","input_modalities":["text"]"#,
        );
        let reasoning = parse_models(&payload, "omniroute").unwrap()[0]
            .reasoning
            .clone()
            .expect("the listed levels are a ladder");
        assert_eq!(reasoning.efforts, vec![Low, Medium, High]);
        assert!(!reasoning.can_disable, "no `none` is listed");
    }

    #[test]
    fn listing_a_gateway_model_that_does_not_think_offers_no_ctrl_t() {
        // `thinking: false` is an answer, and `effort_tiers` beside it is a
        // leftover the gateway never cleared, not a ladder. `reasoning` alone
        // is a guess the gateway writes for every model, which no Ctrl+T mode
        // can act on.
        for caps in [
            r#""tool_calling":true,"reasoning":true,"thinking":false,
                 "effort_tiers":["low","medium","high"]"#,
            r#""tool_calling":true,"reasoning":true"#,
        ] {
            let payload = omniroute_body(caps, "");
            assert_eq!(
                parse_models(&payload, "p").unwrap()[0].reasoning,
                None,
                "{caps}"
            );
        }
    }

    #[test]
    fn listing_a_gateways_vision_flag_decides_where_it_names_no_modalities() {
        // The gateway writes `input_modalities` only for a model whose
        // modalities it knows; its `vision` flag still answers for the rest,
        // so a blind model degrades an image instead of failing the turn.
        let seeing = omniroute_body(r#""tool_calling":true,"vision":true"#, "");
        assert_eq!(parse_models(&seeing, "p").unwrap()[0].vision, Some(true));
        let blind = omniroute_body(r#""tool_calling":true,"vision":false"#, "");
        assert_eq!(parse_models(&blind, "p").unwrap()[0].vision, Some(false));
        // Where both are sent, the modalities lead, as on every record that
        // carries the top-level array.
        let both = omniroute_body(
            r#""tool_calling":true,"vision":true"#,
            r#","input_modalities":["text"]"#,
        );
        assert_eq!(parse_models(&both, "p").unwrap()[0].vision, Some(false));
    }

    #[test]
    fn listing_a_gateways_upstream_endpoints_never_take_its_models_off_the_list() {
        // OmniRoute lists a model it discovered under the own
        // endpoints, `["responses"]`, and serves it over chat completions all
        // the same, translating each request. Only Copilot's record names the
        // endpoints a model answers on *there*; read as Copilot's, the
        // gateway's list took every such model out of the picker.
        let payload = omniroute_body(
            r#""vision":true,"effort_tiers":["low","medium","high","xhigh"],
                 "tool_calling":true,"reasoning":true,"thinking":true,"supportsThinking":true"#,
            r#","api_format":"responses","supported_endpoints":["responses"],
                 "visibility":"list","input_modalities":["text","image"]"#,
        );
        let rows = parse_models(&payload, "omniroute").unwrap();
        let names: Vec<&str> = rows.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(names, ["codex/gpt-6-astra"]);
    }

    // --- context window (docs/architecture/compact.md: the footer gauge + auto-compact) ---

    #[test]
    fn listing_context_length_parses_from_an_openrouter_record() {
        let payload = r#"{"data":[{"id":"m","context_length":262144}]}"#;
        let rows = parse_models(payload, "openrouter").unwrap();
        assert_eq!(rows[0].context, Some(262_144));
    }

    #[test]
    fn listing_context_window_sniffs_venice_and_defaults_to_unknown() {
        let venice = r#"{"data":[{"id":"m","model_spec":{"availableContextTokens":131072}}]}"#;
        assert_eq!(
            parse_models(venice, "venice").unwrap()[0].context,
            Some(131_072)
        );
        let bare = r#"{"data":[{"id":"m"}]}"#;
        assert_eq!(parse_models(bare, "openai").unwrap()[0].context, None);
        // A zero/negative length is meaningless — treat as unknown.
        let zero = r#"{"data":[{"id":"m","context_length":0}]}"#;
        assert_eq!(parse_models(zero, "p").unwrap()[0].context, None);
    }

    #[test]
    fn listing_the_window_spellings_self_hosted_servers_use_are_read() {
        // A user's own OpenAI-compatible provider (docs/providers/user-providers.md)
        // gets its gauge and auto-compaction from whatever the server names:
        // vLLM's `max_model_len`, Mistral's (and LM Studio's)
        // `max_context_length`.
        let vllm = r#"{"object":"list","data":[{"id":"Qwen/Qwen2.5-7B-Instruct",
              "object":"model","owned_by":"vllm","max_model_len":32768}]}"#;
        assert_eq!(parse_models(vllm, "vllm").unwrap()[0].context, Some(32_768));
        let mistral = r#"{"object":"list","data":[{"id":"mistral-medium-2505",
              "object":"model","max_context_length":131072}]}"#;
        assert_eq!(
            parse_models(mistral, "mistral").unwrap()[0].context,
            Some(131_072)
        );
        // A window the record names twice is the conventional field's.
        let both = r#"{"data":[{"id":"m","context_length":8192,"max_model_len":4096}]}"#;
        assert_eq!(parse_models(both, "p").unwrap()[0].context, Some(8192));
    }

    #[test]
    fn listing_a_listing_that_is_a_bare_array_reads_like_the_envelope() {
        // Together AI answers `/models` with the records themselves, no
        // `{"data": …}` around them — which used to fail the whole listing
        // as a decode error, leaving the provider with no models to pick.
        let payload = r#"[
              {"id":"meta-llama/Llama-3.3-70B-Instruct-Turbo","object":"model","type":"chat",
               "display_name":"Llama 3.3 70B Instruct Turbo","context_length":131072},
              {"id":"deepseek-ai/DeepSeek-V3"},
              {"object":"model"}
          ]"#;
        let rows = parse_models(payload, "together").unwrap();
        assert_eq!(
            rows.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            [
                "deepseek-ai/DeepSeek-V3",
                "meta-llama/Llama-3.3-70B-Instruct-Turbo"
            ],
            "sorted, and the id-less record skipped as in an envelope"
        );
        assert_eq!(rows[1].display_name, "Llama 3.3 70B Instruct Turbo");
        assert_eq!(rows[1].context, Some(131_072));
        assert_eq!(rows[1].provider, "together");
        // Leading whitespace is still an array, and an empty one is no models.
        assert!(parse_models("  \n[]", "together").unwrap().is_empty());
        // Anything else is still a decode error.
        assert!(parse_models("\"models\"", "p").is_err());
    }

    // --- lenient fields: one odd field must not cost the whole record ---
    //
    // The parse reads a handful of fields out of records it otherwise ignores,
    // and aggregators are loose about types. A record whose `name`,
    // `context_length` or capability block arrives in an unexpected shape
    // still names a real, selectable model, so it stays in the list with that
    // one field unread — it is never dropped, and it never fails the body.

    #[test]
    fn listing_a_non_string_name_falls_back_to_the_id() {
        let rows = parse_models(r#"{"data":[{"id":"m","name":42}]}"#, "p").unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].display_name, "m");
    }

    #[test]
    fn listing_a_non_numeric_context_length_reads_as_unknown() {
        let payload = r#"{"data":[{"id":"m","context_length":"262144"}]}"#;
        let rows = parse_models(payload, "p").unwrap();
        assert_eq!(rows.len(), 1, "the model is still listed");
        assert_eq!(rows[0].context, None);
    }

    #[test]
    fn listing_a_misshapen_capability_block_reads_as_no_capability() {
        // `reasoning` as a string, `supported_parameters` as a string, and
        // `architecture` as an array — none is the shape the sniffs expect.
        let payload = r#"{"data":[
              {"id":"a","reasoning":"high"},
              {"id":"b","supported_parameters":"reasoning"},
              {"id":"c","architecture":[]},
              {"id":"d","model_spec":"none"}
          ]}"#;
        let rows = parse_models(payload, "p").unwrap();
        assert_eq!(rows.len(), 4, "every record is still listed");
        assert!(rows.iter().all(|m| m.reasoning.is_none()));
        assert!(rows.iter().all(|m| m.vision.is_none()));
    }

    #[test]
    fn listing_a_misshapen_reasoning_field_does_not_invent_a_ladder() {
        let payload = r#"{"data":[{"id":"m","reasoning":{"mandatory":"no","supported_efforts":"low","default_effort":7}}]}"#;
        let rows = parse_models(payload, "p").unwrap();
        assert!(rows[0].reasoning.is_none());
    }

    // --- LM Studio's native listing (docs/providers/local-models.md) ---

    /// LM Studio's `GET /api/v1/models` in the shape its docs show: a
    /// language model loaded at 4096 tokens, and the embedding model every
    /// install ships with.
    const LMSTUDIO_MODELS: &str = r#"{"models":[
        {"type":"llm","publisher":"qwen","key":"qwen/qwen3-8b","display_name":"Qwen3 8B",
         "architecture":"qwen3","quantization":{"name":"Q4_K_M","bits_per_weight":4},
         "size_bytes":5027783488,"params_string":"8B",
         "loaded_instances":[{"id":"qwen/qwen3-8b","config":{"context_length":4096,"eval_batch_size":512}}],
         "max_context_length":131072,"format":"gguf",
         "capabilities":{"vision":false,"trained_for_tool_use":true,
           "reasoning":{"allowed_options":["off","on"],"default":"on"}},
         "description":null},
        {"type":"embedding","publisher":"nomic-ai","key":"text-embedding-nomic-embed-text-v1.5",
         "display_name":"Nomic Embed Text v1.5","quantization":{"name":"Q4_K_M","bits_per_weight":4},
         "size_bytes":84106624,"params_string":null,"loaded_instances":[],
         "max_context_length":2048,"format":"gguf"}]}"#;

    #[test]
    fn listing_an_lm_studio_listing_offers_its_language_models_by_key() {
        // LM Studio names a model by its `key` — there is no `id` — and lists
        // embedding models beside the ones that chat; picking one of those
        // would fail every turn.
        let rows = parse_models(LMSTUDIO_MODELS, "lmstudio").unwrap();
        let names: Vec<&str> = rows.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(names, ["qwen/qwen3-8b"]);
        assert_eq!(rows[0].display_name, "Qwen3 8B");
        assert_eq!(rows[0].vision, Some(false));
    }

    #[test]
    fn listing_a_loaded_lm_studio_model_reports_the_window_it_was_loaded_with() {
        // LM Studio serves a model at the context length it was loaded with,
        // not the most it could hold — and 4096 is a common load setting. The
        // gauge reads what the server holds.
        let rows = parse_models(LMSTUDIO_MODELS, "lmstudio").unwrap();
        assert_eq!(rows[0].context, Some(4096));
    }

    #[test]
    fn listing_an_unloaded_lm_studio_models_window_is_unknown() {
        // The first request loads it at its saved setting — commonly 4096 —
        // which the listing does not report. Its `max_context_length` is what
        // it could take, not what the server will hold, and a gauge claiming
        // that would never warn before the server refuses.
        let payload = LMSTUDIO_MODELS.replace(
            r#"[{"id":"qwen/qwen3-8b","config":{"context_length":4096,"eval_batch_size":512}}]"#,
            "[]",
        );
        let rows = parse_models(&payload, "lmstudio").unwrap();
        assert_eq!(rows[0].context, None);
    }

    #[test]
    fn listing_a_model_loaded_twice_reports_the_smaller_window() {
        // A request may land on either instance, so only the smaller window
        // is one the server always holds.
        let payload = LMSTUDIO_MODELS.replace(
            r#"[{"id":"qwen/qwen3-8b","config":{"context_length":4096,"eval_batch_size":512}}]"#,
            r#"[{"id":"qwen/qwen3-8b","config":{"context_length":32768}},
                  {"id":"qwen/qwen3-8b:2","config":{"context_length":8192}}]"#,
        );
        let rows = parse_models(&payload, "lmstudio").unwrap();
        assert_eq!(rows[0].context, Some(8192));
    }

    #[test]
    fn listing_an_lm_studio_record_says_whether_the_model_sees() {
        let payload = LMSTUDIO_MODELS.replace(r#""vision":false"#, r#""vision":true"#);
        let rows = parse_models(&payload, "lmstudio").unwrap();
        assert_eq!(rows[0].vision, Some(true));
    }

    #[test]
    fn listing_an_lm_studio_model_offers_no_thinking_mode_of_ours() {
        // LM Studio names its own reasoning switch, which the chat wire's
        // `reasoning` parameter does not drive — so Ctrl+T offers nothing
        // rather than a mode the server would ignore (docs/providers/local-models.md).
        let rows = parse_models(LMSTUDIO_MODELS, "lmstudio").unwrap();
        assert_eq!(rows[0].reasoning, None);
    }

    /// A loopback server answering each request by its path through
    /// `answer` (a status line and a body), and logging the paths asked for.
    fn loopback_server(
        answer: fn(&str) -> (&'static str, &'static str),
    ) -> (u16, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = std::sync::Arc::clone(&seen);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(stream);
                let mut request = String::new();
                if reader.read_line(&mut request).is_err() {
                    continue;
                }
                loop {
                    let mut header = String::new();
                    match reader.read_line(&mut header) {
                        Ok(n) if n > 0 && header != "\r\n" => {}
                        _ => break,
                    }
                }
                let path = request.split_whitespace().nth(1).unwrap_or("").to_string();
                log.lock().unwrap().push(path.clone());
                let (status, payload) = answer(&path);
                let mut stream = reader.into_inner();
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\n\
                     content-length: {}\r\nconnection: close\r\n\r\n{payload}",
                    payload.len()
                );
            }
        });
        (port, seen)
    }

    #[test]
    fn listing_a_body_with_no_models_list_is_not_an_empty_listing() {
        // LM Studio answers a path it does not serve with 200 and an error
        // object: a server that said nothing about its models, which read as
        // one with none — a `/login` test that passed and a `/model` with no
        // rows (docs/providers/local-models.md).
        let err = parse_models(
            r#"{"error":"Unexpected endpoint or method. (GET /api/v1/models)"}"#,
            "lmstudio",
        )
        .unwrap_err();
        assert!(
            matches!(&err, LlmError::Decode(m) if m.contains("Unexpected endpoint")),
            "{err:?}"
        );
        // An empty list is still a list.
        assert!(parse_models(r#"{"data":[]}"#, "x").unwrap().is_empty());
        assert!(parse_models(r#"{"models":[]}"#, "x").unwrap().is_empty());
        assert!(parse_models("[]", "x").unwrap().is_empty());
    }

    #[test]
    fn listing_an_lm_studio_without_its_native_listing_is_listed_from_the_chat_base() {
        // LM Studio before 0.4 has no `/api/v1`, and answers its native
        // listing as it answers every path it does not serve: 200 and an
        // error object. The OpenAI-compatible `/v1/models` stands in.
        let (port, seen) = loopback_server(|path| match path {
            "/v1/models" => (
                "200 OK",
                r#"{"object":"list","data":[{"id":"qwen3-8b","object":"model"}]}"#,
            ),
            _ => (
                "200 OK",
                r#"{"error":"Unexpected endpoint or method. (GET /api/v1/models)"}"#,
            ),
        });
        let mut config = ModelConfig::fallback();
        config.provider_id = "lmstudio".to_string();
        config.auth = crate::config::AuthScheme::OptionalKey;
        config.api_base = format!("http://127.0.0.1:{port}/v1");
        config.api_model_base = format!("http://127.0.0.1:{port}/api/v1");
        let rows = fetch_models(&config, &CancelToken::new()).expect("listed");
        let names: Vec<&str> = rows.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(names, ["qwen3-8b"]);
        assert_eq!(*seen.lock().unwrap(), ["/api/v1/models", "/v1/models"]);
    }

    #[test]
    fn listing_a_server_without_its_native_listing_is_listed_from_the_chat_base() {
        // A server with no listing of its own at the model base answers 404
        // there, and the OpenAI-compatible `/models` on the chat base stands
        // in — ids alone, but a picker with models in it.
        let (port, seen) = loopback_server(|path| match path {
            "/v1/models" => (
                "200 OK",
                r#"{"object":"list","data":[{"id":"qwen3-8b","object":"model"}]}"#,
            ),
            _ => (
                "404 Not Found",
                r#"{"error":"Unexpected endpoint or method."}"#,
            ),
        });
        let mut config = ModelConfig::fallback();
        config.provider_id = "lmstudio".to_string();
        config.auth = crate::config::AuthScheme::OptionalKey;
        config.api_base = format!("http://127.0.0.1:{port}/v1");
        config.api_model_base = format!("http://127.0.0.1:{port}/api/v1");
        let rows = fetch_models(&config, &CancelToken::new()).expect("listed");
        let names: Vec<&str> = rows.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(names, ["qwen3-8b"]);
        assert_eq!(*seen.lock().unwrap(), ["/api/v1/models", "/v1/models"]);
    }

    #[test]
    fn listing_a_listing_at_the_chat_base_that_answers_404_is_asked_once() {
        let (port, seen) = loopback_server(|_| ("404 Not Found", "{}"));
        let mut config = ModelConfig::fallback();
        config.api_base = format!("http://127.0.0.1:{port}/v1");
        config.api_model_base = config.api_base.clone();
        let err = fetch_models(&config, &CancelToken::new()).unwrap_err();
        assert!(matches!(err, LlmError::Api { status: 404, .. }), "{err:?}");
        assert_eq!(*seen.lock().unwrap(), ["/v1/models"]);
    }
}
