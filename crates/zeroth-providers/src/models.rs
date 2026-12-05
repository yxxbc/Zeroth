//! The `/v1/models` listing: the pure response parse ([`parse_models`], the
//! [`ModelEntry`] row the `/model` picker shows) and the boundary
//! [`fetch_models`] that GETs it. See `docs/providers/llm.md`.

use std::io::Read;

use serde::Deserialize;

use super::reasoning::{ReasoningEffort, ReasoningSupport};
use super::service_tier::ServiceTier;
use super::{LlmError, Result};
use crate::config::ModelConfig;
use zeroth_model::cancel::CancelToken;
pub use zeroth_model::catalog::ModelEntry;

/// The OpenAI `/models` envelope: `{ "data": [ { "id", "name"? } ] }`. Each
/// record stays an **unparsed** [`RawValue`] slice borrowed from the body, so
/// the envelope parse costs one fat pointer per record: materializing every
/// record as a [`serde_json::Value`] at once cost ~10x the body's size in
/// small heap blocks the allocator then kept — +6.6 MB RSS per `/model` open
/// against a real 668 KB OpenRouter list, where the rows the picker keeps
/// ([`ModelEntry`]) total ~47 KB (`examples/mem_probe.rs`). [`parse_models`]
/// builds one record's tree at a time and drops it before the next, so the
/// peak is a single record — and one malformed aggregator entry (a
/// missing/null/non-string id, a non-object row) is still skipped per-record
/// instead of failing the whole list into a Decode error.
///
/// Both arrays are optional so that a body carrying **neither** is told apart
/// from an empty list: that body said nothing about its models
/// ([`not_a_listing`]).
///
/// [`RawValue`]: serde_json::value::RawValue
#[derive(Debug, Deserialize)]
struct ModelsResponse<'a> {
    #[serde(default, borrow)]
    data: Option<Vec<&'a serde_json::value::RawValue>>,
    /// The ChatGPT backend names the same array `models` and its records
    /// `slug` (`docs/providers/chatgpt.md`). One extra field costs nothing and keeps a
    /// second parse function from existing.
    #[serde(default, borrow)]
    models: Option<Vec<&'a serde_json::value::RawValue>>,
}

/// Does `body` carry a models list at all — a bare array, or an object with a
/// `data` or `models` array? A server that answers a path it does not serve
/// with 200 and an error object (LM Studio does) has not.
fn is_listing(body: &str) -> bool {
    body.trim_start().starts_with('[')
        || serde_json::from_str::<ModelsResponse>(body)
            .is_ok_and(|parsed| parsed.data.is_some() || parsed.models.is_some())
}

/// The failure for a body with no models list in it: not an empty catalog —
/// a server with nothing to chat with still says so with an empty list — but
/// a server that said nothing about its models at all, whose own words lead
/// the message (`Unexpected endpoint or method. (GET /api/tags)`).
pub fn not_a_listing(body: &str) -> LlmError {
    let flat = body.split_whitespace().collect::<Vec<_>>().join(" ");
    LlmError::Decode(format!(
        "no models list in the response: {}",
        crate::util::truncate_chars(&flat, 120)
    ))
}

/// Parse a `/models` response body into rows tagged with `provider`, sorted by
/// id (the picker lists alphabetically, matching the mock). Records without a
/// usable string id are skipped; `name` (OpenRouter and some aggregators send
/// one, OpenAI does not) falls back to the id.
///
/// # Errors
/// Returns a decode error when the body is neither the envelope nor a bare
/// array of records.
pub fn parse_models(body: &str, provider: &str) -> Result<Vec<ModelEntry>> {
    parse_models_for_route(body, provider, None)
}

fn parse_models_for_route(
    body: &str,
    provider: &str,
    route: Option<crate::route::ChatRoute<'_>>,
) -> Result<Vec<ModelEntry>> {
    let decode = |e: serde_json::Error| LlmError::Decode(e.to_string());
    // Most servers wrap the records in an envelope; Together AI answers with
    // the bare array (`docs/providers/user-providers.md`). Either way the records stay
    // borrowed slices, read one at a time below.
    let bare: Vec<&serde_json::value::RawValue>;
    let parsed: ModelsResponse;
    let records: &[&serde_json::value::RawValue] = if body.trim_start().starts_with('[') {
        bare = serde_json::from_str(body).map_err(decode)?;
        &bare
    } else {
        parsed = serde_json::from_str(body).map_err(decode)?;
        match (parsed.data.as_deref(), parsed.models.as_deref()) {
            (None, None) => return Err(not_a_listing(body)),
            (Some(data), _) if !data.is_empty() => data,
            (_, Some(models)) => models,
            (Some(data), None) => data,
        }
    };
    let mut out: Vec<ModelEntry> = records
        .iter()
        .filter_map(|raw| {
            // One record's tree at a time (see ModelsResponse); the syntax was
            // validated by the envelope parse, so the re-parse can only fail
            // on a shape the per-record skip covers anyway.
            let record: serde_json::Value = serde_json::from_str(raw.get()).ok()?;
            let mut entry = entry_of(&record, provider)?;
            if let Some(route) = route
                && let Some(known) = (crate::route::ChatRoute {
                    model: &entry.id,
                    ..route
                })
                .known_model()
            {
                let verified = known.reasoning();
                let reported = record.get("reasoning").filter(|r| r.is_object());
                let full_ladder = reported
                    .and_then(|r| r.get("supported_efforts"))
                    .is_some_and(serde_json::Value::is_array);
                if full_ladder {
                    // An exact advertised ladder outranks the local fallback.
                    // Do not add levels from the fallback or offer On when the
                    // advertised set and the encoder have nothing in common.
                    entry.reasoning = entry.reasoning.and_then(|mut support| {
                        support
                            .efforts
                            .retain(|effort| verified.efforts.contains(effort));
                        support.can_disable &= verified.can_disable;
                        (!support.efforts.is_empty()).then_some(support)
                    });
                } else {
                    let mut support = verified;
                    if reported
                        .and_then(|r| r.get("mandatory"))
                        .and_then(serde_json::Value::as_bool)
                        == Some(true)
                    {
                        support.can_disable = false;
                    }
                    entry.reasoning = Some(support);
                }
            }
            Some(entry)
        })
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}

/// A provider block's **static** `[[providers.<id>.models]]` rows as picker
/// entries (`docs/research/deepseek-adaptation.md`). A provider whose own
/// listing carries the ids but not the facts — DeepSeek's `/models` says
/// nothing about its reasoning ladder, image support or window — declares them
/// here, and [`merge_static`] lays them over the fetched list.
#[must_use]
pub fn static_entries(provider: &str, models: &[crate::config::ProviderModel]) -> Vec<ModelEntry> {
    let mut out: Vec<ModelEntry> = Vec::new();
    for model in models {
        // Canonical ladder order, whatever the file listed: the Ctrl+T
        // cycle reads efforts in this order, and a duplicate label would
        // otherwise repeat a rung.
        let mut efforts: Vec<ReasoningEffort> = model
            .reasoning
            .iter()
            .filter_map(|label| ReasoningEffort::parse(label))
            .collect();
        efforts.sort_by_key(|effort| ladder_index(*effort));
        efforts.dedup();
        let reasoning = (!efforts.is_empty()).then_some(ReasoningSupport {
            efforts,
            can_disable: true,
            default_effort: None,
        });
        let entry = ModelEntry {
            id: model.id.clone(),
            provider: provider.to_string(),
            display_name: model.name.clone().unwrap_or_else(|| model.id.clone()),
            reasoning,
            vision: model.vision,
            context: model.context,
            max_output: model.max_output,
            service_tiers: Vec::new(),
        };
        // Shared `[[models]]` rows come first and a provider block's own rows
        // after (`ProvidersFile::catalog`); the later row wins for the same
        // id, so a provider can correct one model without restating the rest.
        match out.iter_mut().find(|existing| existing.id == entry.id) {
            Some(existing) => *existing = entry,
            None => out.push(entry),
        }
    }
    out
}

fn ladder_index(effort: ReasoningEffort) -> usize {
    ReasoningEffort::LADDER
        .iter()
        .position(|rung| *rung == effort)
        .unwrap_or(usize::MAX)
}

/// Lay a provider's static entries over its fetched listing: a static row
/// **replaces** the fetched row with the same id (its facts are the
/// authoritative ones), and every fetched id the catalog does not name stays
/// (`docs/research/deepseek-adaptation.md`).
#[must_use]
pub fn merge_static(listed: Vec<ModelEntry>, statics: Vec<ModelEntry>) -> Vec<ModelEntry> {
    if statics.is_empty() {
        return listed;
    }
    let mut out: Vec<ModelEntry> = listed
        .into_iter()
        .filter(|model| {
            !statics
                .iter()
                .any(|static_model| static_model.id == model.id)
        })
        .collect();
    out.extend(statics);
    out
}

/// One `/models` record's [`ModelEntry`], or `None` for a record without a
/// usable string id (skipped, never fatal — aggregator lists carry the odd
/// malformed row).
fn entry_of(record: &serde_json::Value, provider: &str) -> Option<ModelEntry> {
    let id = record
        .get("id")
        .or_else(|| record.get("slug"))
        // LM Studio's native listing names a model by its `key`.
        .or_else(|| record.get("key").filter(|_| is_lmstudio_record(record)))
        .and_then(serde_json::Value::as_str)?;
    if id.is_empty() {
        return None;
    }
    if !is_callable(record) {
        return None;
    }
    let display_name = record
        .get("name")
        .or_else(|| record.get("display_name"))
        .and_then(serde_json::Value::as_str)
        .filter(|n| !n.trim().is_empty())
        .unwrap_or(id);
    Some(ModelEntry {
        id: id.to_string(),
        provider: provider.to_string(),
        display_name: display_name.to_string(),
        reasoning: reasoning_support_of(record),
        vision: vision_support_of(record),
        context: context_window_of(record),
        max_output: output_cap_of(record),
        service_tiers: service_tiers_of(record),
    })
}

/// Read one `/models` record's **speed tiers** (`docs/providers/fast-mode.md`) — the
/// ChatGPT backend's `service_tiers`, each `{id, name, description}` in the
/// record's order (a tier without a string id is skipped; a nameless one is
/// named by its id). With no such list, the older `additional_speed_tiers:
/// ["fast"]` marker still means the fast tier, as codex's own parse reads it
/// (`ModelPreset::supports_fast_mode`). Every other provider's record says
/// nothing about tiers and reads as none.
fn service_tiers_of(record: &serde_json::Value) -> Vec<ServiceTier> {
    let listed: Vec<ServiceTier> = record
        .get("service_tiers")
        .and_then(serde_json::Value::as_array)
        .map(|tiers| {
            tiers
                .iter()
                .filter_map(|tier| {
                    let id = tier.get("id")?.as_str()?.trim();
                    if id.is_empty() {
                        return None;
                    }
                    let text = |key: &str| {
                        tier.get(key)
                            .and_then(serde_json::Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    };
                    Some(ServiceTier::new(
                        id,
                        text("name").unwrap_or(id),
                        text("description").unwrap_or(""),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    if !listed.is_empty() {
        return listed;
    }
    let legacy_fast = record
        .get("additional_speed_tiers")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|tiers| {
            tiers
                .iter()
                .any(|t| t.as_str().is_some_and(|s| s.eq_ignore_ascii_case("fast")))
        });
    if legacy_fast {
        vec![ServiceTier::fast()]
    } else {
        Vec::new()
    }
}

/// Is this a record of **LM Studio's** native listing (`GET /api/v1/models`,
/// `docs/providers/local-models.md`)? Its shape is its own: a model is named by its
/// `key`, and every record lists the instances loaded from it — the pair no
/// other provider's list sends.
fn is_lmstudio_record(record: &serde_json::Value) -> bool {
    record.get("key").is_some_and(serde_json::Value::is_string)
        && record
            .get("loaded_instances")
            .is_some_and(serde_json::Value::is_array)
}

/// The context length an LM Studio model is **loaded** with — the window the
/// server actually holds, which is the load setting (often 4096) and not the
/// most the model could take; the **smallest**, when several instances are
/// loaded, since a request may land on any of them. `None` for a model not
/// loaded (the first request loads it, at a saved setting the listing does
/// not report), or a record that is not LM Studio's.
fn lmstudio_loaded_context(record: &serde_json::Value) -> Option<u64> {
    if !is_lmstudio_record(record) {
        return None;
    }
    record
        .get("loaded_instances")?
        .as_array()?
        .iter()
        .filter_map(|instance| instance.get("config")?.get("context_length")?.as_u64())
        .filter(|&n| n > 0)
        .min()
}

/// One record's `capabilities` object, when it is GitHub Copilot's — the
/// nested `{family, type, tokenizer, limits, supports}` shape none of the
/// other providers send. Every Copilot-specific sniff hangs off this, so a
/// bare OpenAI-style list is untouched by all of them — and so is any other
/// server's `capabilities` object: a gateway's flat booleans (OmniRoute's)
/// sit beside a `supported_endpoints` naming the **upstream's** API, which
/// [`is_callable`]'s Copilot rule would have read as a model this client
/// cannot call.
fn copilot_capabilities(record: &serde_json::Value) -> Option<&serde_json::Value> {
    let caps = record.get("capabilities").filter(|c| c.is_object())?;
    let has = |key: &str, shape: fn(&serde_json::Value) -> bool| caps.get(key).is_some_and(shape);
    let copilots = has("type", serde_json::Value::is_string)
        || has("supports", serde_json::Value::is_object)
        || has("limits", serde_json::Value::is_object);
    copilots.then_some(caps)
}

/// One record's `capabilities` object, when it is **Anthropic's** — the
/// `{image_input, thinking, effort, …}` tree of `{supported: bool}` leaves
/// that only the Messages API's `/v1/models` sends. Told apart by the
/// **leaf**, not the key: Copilot's same-named object has neither key, and a
/// gateway's flat object of booleans (OmniRoute's `thinking: true`) has the
/// key without the leaf — read as this tree, its `true` was "unsupported"
/// and its missing `image_input` a model that cannot see. See
/// `docs/providers/claude.md`.
fn anthropic_capabilities(record: &serde_json::Value) -> Option<&serde_json::Value> {
    let caps = record.get("capabilities").filter(|c| c.is_object())?;
    let is_leaf = |key: &str| {
        caps.get(key)
            .and_then(|leaf| leaf.get("supported"))
            .is_some_and(serde_json::Value::is_boolean)
    };
    (is_leaf("image_input") || is_leaf("thinking")).then_some(caps)
}

/// Is one `{ "supported": bool }` leaf on?
fn supported(node: Option<&serde_json::Value>) -> bool {
    node.and_then(|n| n.get("supported"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

/// An Anthropic record's reasoning capability.
///
/// The `effort` sub-object **is the Ctrl+T ladder** — a per-model list of
/// which rungs the model accepts, the third provider to name one natively
/// (`docs/providers/reasoning.md`). Where it says nothing but `thinking` is supported,
/// the model takes the older token-budget form instead, which has no levels:
/// that is an on/off-only reasoner, and [`ThinkingMode::On`] is what drives
/// it (`crate::anthropic::thinking_body` reads the same distinction from the
/// other end).
///
/// `None` when the record advertises no thinking at all.
///
/// [`ThinkingMode`]: super::reasoning::ThinkingMode
fn anthropic_reasoning(caps: &serde_json::Value) -> Option<ReasoningSupport> {
    let thinking = caps.get("thinking")?;
    if !supported(Some(thinking)) {
        return None;
    }
    let effort = caps.get("effort").filter(|e| supported(Some(e)));
    let efforts: Vec<ReasoningEffort> = effort.map_or_else(Vec::new, |effort| {
        ReasoningEffort::LADDER
            .iter()
            .copied()
            .filter(|level| supported(effort.get(level.as_str())))
            .collect()
    });
    Some(ReasoningSupport {
        efforts,
        // Most Anthropic models can be asked to stop thinking, but the ones
        // whose thinking is always on answer `{"type": "disabled"}` with a
        // 400 — so where the record names the leaf, it decides. Absent, the
        // permissive answer stands: an explicit disable on a model that takes
        // one, or (on the budgeted family) simply no `thinking` field.
        can_disable: thinking
            .get("types")
            .and_then(|types| types.get("disabled"))
            .is_none_or(|leaf| supported(Some(leaf))),
        default_effort: None,
    })
}

/// One record's flat `capabilities.{key}` boolean — the shape an
/// OpenAI-compatible gateway (OmniRoute) sends, every capability a bare
/// `true`/`false` (`docs/providers/user-providers.md`). `None` when the key is absent or
/// not a boolean, so Anthropic's `{supported}` leaves never read as one.
fn flat_capability(record: &serde_json::Value, key: &str) -> Option<bool> {
    record.get("capabilities")?.get(key)?.as_bool()
}

/// A gateway record's reasoning capability, for a model its flat
/// `capabilities.thinking` doesn't say cannot think: `effort_tiers` **is the
/// Ctrl+T ladder** — the levels the gateway passes on for this model,
/// canonically ordered here like every other provider's list. The gateway
/// counts `"none"` as a tier, so the explicit disable `Off` sends is offered
/// only where the list names it. A list naming no level — or none at all —
/// is the gateway saying the level isn't adjustable, and offers no Ctrl+T:
/// not even Off, which it would pass upstream unchecked as the effort `none`
/// to a model that never listed it.
fn flat_reasoning(record: &serde_json::Value) -> Option<ReasoningSupport> {
    let tiers: Vec<&str> = record
        .get("capabilities")
        .and_then(|caps| caps.get("effort_tiers"))
        .and_then(serde_json::Value::as_array)
        .map(|list| list.iter().filter_map(serde_json::Value::as_str).collect())
        .unwrap_or_default();
    let mut efforts: Vec<ReasoningEffort> = tiers
        .iter()
        .filter_map(|t| ReasoningEffort::parse(t))
        .collect();
    efforts.sort_by_key(|e| ReasoningEffort::LADDER.iter().position(|l| l == e));
    efforts.dedup();
    if efforts.is_empty() {
        return None;
    }
    Some(ReasoningSupport {
        can_disable: tiers.iter().any(|t| t.trim().eq_ignore_ascii_case("none")),
        efforts,
        default_effort: None,
    })
}

/// Can this client actually call the model? Copilot's list carries records
/// this one can't use, and offering them puts models in the picker that fail
/// every turn:
///
/// - **embeddings / completion** models (`capabilities.type`), which have no
///   chat surface at all;
/// - models served **only** from `/responses` (`supported_endpoints`) — most
///   of the current GPT-5 reasoning family — which answer a
///   `/chat/completions` request with a 400.
///
/// An absent endpoint list means chat completions (the legacy GPT records
/// omit it), and a record whose `capabilities` object isn't Copilot's
/// ([`copilot_capabilities`]) — or that has none at all — passes untouched:
/// another server's endpoint list says nothing about what this one serves.
fn is_callable(record: &serde_json::Value) -> bool {
    // LM Studio lists its embedding models beside the ones that chat — and
    // ships one with every install (`docs/providers/local-models.md`).
    if is_lmstudio_record(record) {
        return matches!(
            record.get("type").and_then(serde_json::Value::as_str),
            None | Some("llm" | "vlm")
        );
    }
    // The ChatGPT backend marks a record it does not want offered at all
    // (`docs/providers/chatgpt.md`). `hide` only means "not a headline model" — it is
    // still selectable, so only `none` is filtered.
    if record.get("visibility").and_then(serde_json::Value::as_str) == Some("none") {
        return false;
    }
    let Some(capabilities) = copilot_capabilities(record) else {
        return true;
    };
    if let Some(kind) = capabilities.get("type").and_then(serde_json::Value::as_str)
        && kind != "chat"
    {
        return false;
    }
    match record
        .get("supported_endpoints")
        .and_then(serde_json::Value::as_array)
    {
        Some(list) => list.iter().any(|e| e.as_str() == Some("/chat/completions")),
        None => true,
    }
}

/// Read only explicitly advertised effort levels from a model listing.
/// Boolean reasoning flags are not an effort ladder.
fn reasoning_support_of(record: &serde_json::Value) -> Option<ReasoningSupport> {
    // LM Studio names its own reasoning switch (`capabilities.reasoning`),
    // which the chat wire's `reasoning` parameter does not drive — a Ctrl+T
    // mode the server would ignore is a footer that lies
    // (`docs/providers/local-models.md`).
    if is_lmstudio_record(record) {
        return None;
    }
    if let Some(caps) = anthropic_capabilities(record) {
        return anthropic_reasoning(caps);
    }
    // models.dev's `capabilities.reasoning` object — the catalog the OpenCode
    // catalogs publish (`docs/providers/opencode.md`): `supported` plus the
    // exact `effort` ladder the model takes. A gateway's flat
    // `capabilities.reasoning: true` is a boolean, not this object, and never
    // reaches here; nor does LM Studio's (handled above).
    if let Some(reasoning) = record
        .get("capabilities")
        .and_then(|caps| caps.get("reasoning"))
        .filter(|r| r.is_object())
    {
        if !reasoning
            .get("supported")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
        {
            return None;
        }
        let mut efforts: Vec<ReasoningEffort> = reasoning
            .get("effort")
            .and_then(serde_json::Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(serde_json::Value::as_str)
                    .filter_map(ReasoningEffort::parse)
                    .collect()
            })
            .unwrap_or_default();
        efforts.sort_by_key(|e| ReasoningEffort::LADDER.iter().position(|l| l == e));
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
            .filter_map(|l| ReasoningEffort::parse(l))
            .collect();
        efforts.sort_by_key(|e| ReasoningEffort::LADDER.iter().position(|l| l == e));
        efforts.dedup();
        let offers_none = labels.iter().any(|l| l.eq_ignore_ascii_case("none"));
        if efforts.is_empty() {
            return None;
        }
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
    // GitHub Copilot's `capabilities.supports`. Uniquely among the providers
    // it publishes the **exact** effort levels the model accepts, so the
    // Ctrl+T cycle offers what the API will take instead of the default
    // ladder — and never sends a level this model would reject.
    if let Some(supports) = copilot_capabilities(record)
        .and_then(|c| c.get("supports"))
        .filter(|s| s.is_object())
    {
        let flag = |name: &str| {
            supports
                .get(name)
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false)
        };
        let ladder = supports
            .get("reasoning_effort")
            .and_then(serde_json::Value::as_array);
        let budgeted = supports.get("max_thinking_budget").is_some() || flag("adaptive_thinking");
        let Some(levels) = ladder else {
            // No ladder: an Anthropic-shaped model that takes a thinking
            // *budget* instead. It still reasons, so Ctrl+T must offer On.
            return budgeted.then(|| ReasoningSupport {
                efforts: Vec::new(),
                can_disable: true,
                default_effort: None,
            });
        };
        let mut efforts: Vec<ReasoningEffort> = levels
            .iter()
            .filter_map(|l| l.as_str())
            .filter_map(ReasoningEffort::parse)
            .collect();
        efforts.sort_by_key(|e| ReasoningEffort::LADDER.iter().position(|l| l == e));
        efforts.dedup();
        if efforts.is_empty() && !budgeted {
            return None;
        }
        return Some(ReasoningSupport {
            // Reasoning is opt-in on Copilot — omitting the parameter is
            // always allowed, so Off is always a rung.
            can_disable: true,
            efforts,
            default_effort: None,
        });
    }
    // The ChatGPT backend's `supported_reasoning_levels` — like Copilot it
    // publishes the **exact** rungs the model takes, so Ctrl+T offers what the
    // API will accept. Entries are objects (`{effort, description}`) on the
    // live endpoint and bare strings in some fixtures; both are read.
    if let Some(levels) = record
        .get("supported_reasoning_levels")
        .and_then(serde_json::Value::as_array)
    {
        let labels = |value: &serde_json::Value| -> Option<String> {
            value
                .as_str()
                .or_else(|| value.get("effort")?.as_str())
                .map(str::to_string)
        };
        let named: Vec<String> = levels.iter().filter_map(labels).collect();
        let mut efforts: Vec<ReasoningEffort> = named
            .iter()
            .filter_map(|l| ReasoningEffort::parse(l))
            .collect();
        efforts.sort_by_key(|e| ReasoningEffort::LADDER.iter().position(|l| l == e));
        efforts.dedup();
        if efforts.is_empty() {
            return None;
        }
        return Some(ReasoningSupport {
            // An offered `"none"` is the off switch, not a rung — and
            // omitting the parameter is always allowed here besides.
            can_disable: true,
            efforts,
            default_effort: record
                .get("default_reasoning_level")
                .and_then(serde_json::Value::as_str)
                .and_then(ReasoningEffort::parse),
        });
    }
    // A gateway's flat `capabilities` (OmniRoute's). Its `effort_tiers` is the
    // ladder whether or not a `thinking` key stands beside it: the gateway
    // writes `thinking` only for a model one of its capability sources knows,
    // and lists the levels discovery or its own runtime learning found for
    // the rest. `thinking: false` is an answer that overrules a list — one
    // the gateway left there and never cleared — and `thinking: true` with
    // no level listed is no ladder either. The `reasoning` flag is not read:
    // the gateway writes a guess there for every model.
    let thinks = flat_capability(record, "thinking");
    let lists_levels = record
        .get("capabilities")
        .and_then(|caps| caps.get("effort_tiers"))
        .is_some_and(serde_json::Value::is_array);
    if thinks.is_some() || lists_levels {
        return thinks
            .unwrap_or(true)
            .then(|| flat_reasoning(record))
            .flatten();
    }
    // Venice's model_spec.capabilities booleans.
    let capabilities = record.get("model_spec")?.get("capabilities")?;
    let flag = |name: &str| {
        capabilities
            .get(name)
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    };
    if !flag("supportsReasoning") {
        return None;
    }
    Some(ReasoningSupport {
        // Venice's separately verified on/off switch is not a numeric ladder.
        efforts: Vec::new(),
        can_disable: true,
        default_effort: None,
    })
}

/// Read one `/models` record's **image-input** (vision) capability, sniffing
/// both provider shapes like [`reasoning_support_of`]:
///
/// - **OpenRouter**: `architecture.input_modalities` — an array; `"image"` in
///   it means vision. Absent that, the older combined `architecture.modality`
///   string (`"text+image->text"`) decides by its **input** side only — an
///   image *generator* (`"text->image"`) is not image input.
/// - **Venice**: `model_spec.capabilities.supportsVision`.
///
/// `None` when the record says nothing either way (a bare OpenAI-style list) —
/// the backend then attaches images optimistically, exactly as before.
fn vision_support_of(record: &serde_json::Value) -> Option<bool> {
    // LM Studio's own `capabilities.vision`, an explicit bool on every model
    // that chats.
    if is_lmstudio_record(record) {
        return record.get("capabilities")?.get("vision")?.as_bool();
    }
    // Anthropic's own `capabilities.image_input.supported`. Every leaf here
    // is present with an explicit `true`/`false`, so absence of the key is
    // "no vision" rather than "unknown".
    if let Some(caps) = anthropic_capabilities(record) {
        return Some(supported(caps.get("image_input")));
    }
    if let Some(arch) = record.get("architecture").filter(|a| a.is_object()) {
        if let Some(inputs) = arch
            .get("input_modalities")
            .and_then(serde_json::Value::as_array)
        {
            return Some(inputs.iter().any(|m| m.as_str() == Some("image")));
        }
        if let Some(modality) = arch.get("modality").and_then(serde_json::Value::as_str) {
            let input_side = modality.split("->").next().unwrap_or("");
            return Some(
                input_side
                    .split('+')
                    .any(|token| token.trim().eq_ignore_ascii_case("image")),
            );
        }
    }
    // GitHub Copilot's `capabilities.supports.vision`. It never sends a
    // `false` — an unsupported capability is simply absent — so once the
    // object exists, absence *is* the answer rather than "unknown".
    if let Some(supports) = copilot_capabilities(record)
        .and_then(|c| c.get("supports"))
        .filter(|s| s.is_object())
    {
        return Some(
            supports
                .get("vision")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
        );
    }
    // The ChatGPT backend's `input_modalities` — a bare top-level array,
    // where OpenRouter nests the same idea under `architecture`. A gateway
    // flattening its capabilities (OmniRoute) sends the same array.
    if let Some(inputs) = record
        .get("input_modalities")
        .and_then(serde_json::Value::as_array)
    {
        return Some(inputs.iter().any(|m| m.as_str() == Some("image")));
    }
    // models.dev's top-level `modalities.input` — the shape the OpenCode
    // catalogs use (`docs/providers/opencode.md`). It spells an image as a
    // MIME type (`image/jpeg`) rather than the word, so the test is a prefix.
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
    // That gateway names modalities only for a model whose modalities it
    // knows; its flat `capabilities.vision` still answers for the rest.
    if let Some(sees) = flat_capability(record, "vision") {
        return Some(sees);
    }
    record
        .get("model_spec")?
        .get("capabilities")?
        .get("supportsVision")?
        .as_bool()
}

/// 读取一条 `/models` 记录里的**输出 token 上限**，识别真正会发布它的形状：
///
/// - **models.dev / OpenCode**：`limit.output`（OpenCode 的 live 目录给
///   DeepSeek V4.1 Flash `384000`）。
/// - **Anthropic**：`max_tokens`，与输入窗口 `max_input_tokens` 并列。
/// - **OpenAI 兼容聚合器**：`max_completion_tokens`，或 OpenRouter 的
///   `top_provider.max_completion_tokens`。
///
/// 没有 `max_input_tokens` 的裸 `max_tokens` 刻意**不读**：在多数 OpenAI
/// 兼容列表里那个字段是上下文窗口，不是输出上限。记录没说时返回 `None`。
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
            positive(
                record
                    .get("top_provider")
                    .and_then(|provider| provider.get("max_completion_tokens")),
            )
        })
        .or_else(|| {
            // Anthropic 的列表没有 `context_length`/`limit`；`max_tokens`
            // 与 `max_input_tokens` 并列时才是输出上限。
            record
                .get("max_input_tokens")
                .and_then(|_| positive(record.get("max_tokens")))
        })
}

/// Read one `/models` record's context-window size, sniffing both provider
/// shapes (per record, like the vision sniff):
///
/// - **OpenRouter** (and most aggregators): a top-level `context_length`.
/// - **Self-hosted servers**: vLLM's `max_model_len`, and Mistral's (or LM
///   Studio's) `max_context_length` — what a user's own OpenAI-compatible
///   provider most often names it (`docs/providers/user-providers.md`).
/// - **Venice**: `model_spec.availableContextTokens`.
/// - **GitHub Copilot**: `capabilities.limits.max_prompt_tokens`, falling back
///   to `max_context_window_tokens` (`docs/providers/copilot.md`).
///
/// `None` when the record doesn't say, or reports a non-positive size (a
/// meaningless window would divide the gauge by zero). See `docs/architecture/compact.md`.
fn context_window_of(record: &serde_json::Value) -> Option<u64> {
    // An LM Studio model is served at its load setting, not its maximum, and
    // one not loaded yet will be loaded at a setting the listing does not
    // name: its window is unknown — never `max_context_length`, which a
    // gauge would claim right up to the server's refusal.
    if is_lmstudio_record(record) {
        return lmstudio_loaded_context(record);
    }
    let raw = record
        .get("context_length")
        .and_then(serde_json::Value::as_u64)
        .or_else(|| {
            ["max_model_len", "max_context_length"]
                .iter()
                .find_map(|key| record.get(key)?.as_u64())
        })
        .or_else(|| {
            // Anthropic names the window `max_input_tokens` — there is no
            // `context_length` and no `context_window` on this list at all,
            // and `max_tokens` beside it is the *output* cap, so reading the
            // wrong one gauges a 1M window against 128K.
            record
                .get("max_input_tokens")
                .and_then(serde_json::Value::as_u64)
        })
        .or_else(|| {
            // models.dev's `limit` tree (`limit.context`, with `limit.output`
            // beside it) — the shape the OpenCode catalogs publish
            // (`docs/providers/opencode.md`). Not a gateway's
            // `context_length`, and not `max_tokens`, which is the *output*
            // cap beside it.
            record.get("limit")?.get("context")?.as_u64()
        })
        .or_else(|| {
            record
                .get("model_spec")?
                .get("availableContextTokens")?
                .as_u64()
        })
        .or_else(|| {
            // The ChatGPT backend's own window, scaled by the share of it the
            // backend will actually accept a prompt in
            // (`effective_context_window_percent`, 95 by default). Same rule
            // as Copilot's `max_prompt_tokens` below: gauge against the limit
            // the API *enforces*, not the nominal one.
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
        })
        .or_else(|| {
            // GitHub Copilot's `capabilities.limits`. Its **prompt** cap is
            // what to gauge against, not the nominal window: Copilot sets the
            // two apart (gpt-4o windows 128000 but accepts a 63997-token
            // prompt), and the gauge exists to keep a turn inside the limit
            // the API enforces.
            let limits = copilot_capabilities(record)?.get("limits")?;
            limits
                .get("max_prompt_tokens")
                .and_then(serde_json::Value::as_u64)
                .or_else(|| {
                    limits
                        .get("max_context_window_tokens")
                        .and_then(serde_json::Value::as_u64)
                })
        })?;
    (raw > 0).then_some(raw)
}

/// The share of a ChatGPT model's nominal window the backend actually accepts
/// a prompt in, when the record doesn't say. Codex's own default — and the
/// live listing does *not* send the field, so this is the value in force.
const DEFAULT_EFFECTIVE_CONTEXT_PERCENT: u64 = 95;

/// A parsed catalog, or the reason an **empty** one is a failure rather than
/// a fact.
///
/// For an ordinary provider an empty list is just an empty list. For a
/// signed-in ChatGPT account it never is: the request authenticated, so
/// listing nothing means either the plan reaches no models or the backend's
/// per-record client-version gate has moved past what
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
/// each listing's required query parameter is added.
///
/// The two that need one need it for opposite reasons, which is why they read
/// different fields: the ChatGPT backend's `client_version` is a property of
/// the **credential's** backend, while Anthropic's page size is a property of
/// the **listing**, and its pasted-key provider is an ordinary
/// `AuthScheme::ApiKey`.
#[must_use]
fn models_url(base: &str, auth: crate::config::AuthScheme, wire: crate::config::WireApi) -> String {
    let base = base.trim_end_matches('/');
    if wire == crate::config::WireApi::Anthropic {
        return format!("{base}/models?limit={ANTHROPIC_PAGE_SIZE}");
    }
    // Ollama's native listing — its `/v1/models` names the models and
    // nothing else, where `/api/tags` (and each `/api/show`) carries the
    // window and the capabilities (`docs/providers/ollama.md`).
    if wire == crate::config::WireApi::Ollama {
        return format!("{base}/api/tags");
    }
    let _ = auth;
    format!("{base}/models")
}

/// The page size the Anthropic listing asks for. Its default is **20**, which
/// silently truncates the catalog to whichever models happen to sort first —
/// a `/model` picker missing half the models with no error anywhere. 1000 is
/// the endpoint's own maximum and comfortably one page.
const ANTHROPIC_PAGE_SIZE: u32 = 1000;

/// GET the provider's model list (boundary — real HTTP). Polls `cancel` so a
/// closed picker doesn't leave the worker running.
///
/// # Errors
/// HTTP/decoding failures and non-2xx responses become an [`LlmError`].
pub fn fetch_models(cfg: &ModelConfig, cancel: &CancelToken) -> Result<Vec<ModelEntry>> {
    if cancel.is_cancelled() {
        return Err(LlmError::Cancelled);
    }
    // A one-shot GET on the session's **shared** HTTP client — the chat
    // stream's own per-operation stall deadline, on purpose: `http_client`
    // caches one client per timeout, so a models-only deadline paid a second
    // full client stack (blocking-runtime thread, pool, TLS config) for the
    // life of the process (see `openai::NET_OP_TIMEOUT`).
    let client = crate::util::http_client(crate::openai::NET_OP_TIMEOUT)?;
    // The same auth seam the chat request uses: a subscription's stored token
    // is exchanged for the bearer the API takes, the account's own host
    // outranks the configured one (`docs/providers/copilot.md`), and the credential's
    // own identity headers ride along (`docs/providers/chatgpt.md`).
    let auth = crate::auth::request_auth(cfg)?;
    let url = auth.base.as_ref().map_or_else(
        || models_endpoint(cfg),
        |base| models_url(base, cfg.auth, cfg.wire_api),
    );
    let get = |url: &str| -> Result<String> {
        let mut req = client.get(url).header("accept", "application/json");
        if let Some(key) = &auth.bearer {
            req = req.bearer_auth(key);
        }
        for (k, v) in &cfg.extra_headers {
            req = req.header(k, v);
        }
        for (k, v) in &auth.headers {
            req = req.header(k, v);
        }
        let mut resp = req.send().map_err(|e| LlmError::transport(&e))?;
        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let mut body = String::new();
            let _ = (&mut resp)
                .take(MODELS_BODY_MAX_BYTES)
                .read_to_string(&mut body);
            return Err(LlmError::Api { status, body });
        }
        if cancel.is_cancelled() {
            return Err(LlmError::Cancelled);
        }
        let mut body = String::new();
        (&mut resp)
            .take(MODELS_BODY_MAX_BYTES)
            .read_to_string(&mut body)
            .map_err(|e| LlmError::Http(e.to_string()))?;
        Ok(body)
    };
    // A listing of its own that the server does not have stands down for the
    // chat base's `/models`, which every chat-completions server answers
    // (`docs/providers/local-models.md`): a server answers such a path 404 — or, as
    // LM Studio before 0.4 answers its native `/api/v1/models`, 200 and an
    // error object with no models list in it.
    let chat_listing = (cfg.wire_api == crate::config::WireApi::Chat
        && auth.base.is_none()
        && cfg.api_model_base.trim_end_matches('/') != cfg.api_base.trim_end_matches('/'))
    .then(|| models_url(&cfg.api_base, cfg.auth, cfg.wire_api));
    let body = match (get(&url), chat_listing) {
        (Err(LlmError::Api { status: 404, .. }), Some(chat)) => get(&chat)?,
        (Ok(body), Some(chat)) if !is_listing(&body) => get(&chat)?,
        (listed, _) => listed?,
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

/// The Ollama catalog (boundary — real HTTP): the `/api/tags` body already
/// in hand names the models, and one `POST /api/show` per model fills in
/// what the listing may not say — the window, the capabilities, and the
/// Modelfile's own `num_ctx`, which only the show carries and which the
/// window rule must honour (`docs/providers/ollama.md`). A show that fails keeps the
/// tags record as it was rather than dropping the model. Sequential, the
/// cancel polled between calls: a closed picker stops the walk.
///
/// The server's configured default window is read off this process's
/// `OLLAMA_CONTEXT_LENGTH`, a mirror of the server's own; the cloud, which
/// serves every model at its maximum, is told by its host.
fn ollama_catalog(
    client: &reqwest::blocking::Client,
    cfg: &ModelConfig,
    auth: &crate::auth::RequestAuth,
    base: &str,
    tags: &str,
    cancel: &CancelToken,
) -> Result<Vec<ModelEntry>> {
    use super::ollama;
    let server_default = std::env::var(ollama::CONTEXT_LENGTH_ENV)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&n| n > 0);
    let uncapped = ollama::is_cloud_host(base);
    let show_url = format!("{}/api/show", base.trim_end_matches('/'));
    let mut out = Vec::new();
    for record in ollama::tags_records(tags)? {
        if cancel.is_cancelled() {
            return Err(LlmError::Cancelled);
        }
        let shown = ollama_show(client, cfg, auth, &show_url, &record.name)
            .and_then(|body| ollama::show_record(&record.name, &body))
            .ok();
        let record = match shown {
            // The show is the fuller account, but a listing that already
            // said something is not contradicted by a show that says nothing.
            Some(mut shown) => {
                if shown.capabilities.is_none() {
                    shown.capabilities = record.capabilities;
                }
                if shown.context_length.is_none() {
                    shown.context_length = record.context_length;
                }
                if shown.family.is_empty() {
                    shown.family = record.family;
                }
                shown.remote |= record.remote;
                shown
            }
            None => record,
        };
        if let Some(entry) = ollama::entry_of(&record, &cfg.provider_id, server_default, uncapped) {
            out.push(entry);
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}

/// One `POST /api/show` for `model`, its body bounded like the listing's.
fn ollama_show(
    client: &reqwest::blocking::Client,
    cfg: &ModelConfig,
    auth: &crate::auth::RequestAuth,
    url: &str,
    model: &str,
) -> Result<String> {
    let mut req = client
        .post(url)
        .header("accept", "application/json")
        .json(&serde_json::json!({"model": model}));
    if let Some(key) = &auth.bearer {
        req = req.bearer_auth(key);
    }
    for (k, v) in &cfg.extra_headers {
        req = req.header(k, v);
    }
    for (k, v) in &auth.headers {
        req = req.header(k, v);
    }
    let mut resp = req.send().map_err(|e| LlmError::transport(&e))?;
    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let mut body = String::new();
        let _ = (&mut resp)
            .take(MODELS_BODY_MAX_BYTES)
            .read_to_string(&mut body);
        return Err(LlmError::Api { status, body });
    }
    let mut body = String::new();
    (&mut resp)
        .take(MODELS_BODY_MAX_BYTES)
        .read_to_string(&mut body)
        .map_err(|e| LlmError::Http(e.to_string()))?;
    Ok(body)
}

/// The most a `/models` response body may buffer — the `SHELL_OUTPUT_MAX_BYTES`
/// posture: an unbounded `read_to_string` off the network lets one broken (or
/// hostile) endpoint balloon resident memory without limit. Generous — the
/// largest real list (OpenRouter's whole catalog) is under 1 MiB; a body cut
/// at the cap fails the parse as an ordinary decode error.
const MODELS_BODY_MAX_BYTES: u64 = 8 * 1024 * 1024;

#[cfg(test)]
mod tests {
    use super::*;

    fn static_model(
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
    fn openrouter_deepseek_capabilities_follow_exact_listing_routes() {
        let body = r#"{"data":[
            {"id":"deepseek/deepseek-v4.1-flash","reasoning":{"mandatory":true,"supported_efforts":["low","high"]}},
            {"id":"unrelated","supported_parameters":["reasoning_effort"]}
        ]}"#;
        let mut cfg = ModelConfig::fallback();
        cfg.provider_id = "openrouter".to_string();
        cfg.api_base = "https://openrouter.ai/api/v1".to_string();
        let known = parse_models_for_route(body, &cfg.provider_id, cfg.chat_route()).unwrap();
        let flash = known
            .iter()
            .find(|m| m.id == "deepseek/deepseek-v4.1-flash")
            .unwrap();
        let support = flash.reasoning.as_ref().unwrap();
        assert_eq!(
            support.efforts,
            [ReasoningEffort::Low, ReasoningEffort::High]
        );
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
        let rows = parse_models_for_route(sparse, &cfg.provider_id, cfg.chat_route()).unwrap();
        assert_eq!(
            rows[0].reasoning.as_ref().unwrap().efforts,
            [
                ReasoningEffort::Low,
                ReasoningEffort::High,
                ReasoningEffort::Max
            ]
        );

        cfg.api_base = "https://router.example/api/v1".to_string();
        let rows = parse_models_for_route(sparse, &cfg.provider_id, cfg.chat_route()).unwrap();
        assert!(rows[0].reasoning.is_none());
    }

    #[test]
    fn a_static_catalog_turns_into_picker_entries_in_ladder_order() {
        let entries = static_entries(
            "deepseek",
            &[static_model(
                "deepseek-flash",
                &["max", "low", "high"],
                Some(true),
                Some(1_000_000),
            )],
        );
        let entry = &entries[0];
        assert_eq!(entry.id, "deepseek-flash");
        assert_eq!(entry.provider, "deepseek");
        assert_eq!(entry.display_name, "deepseek-flash friendly");
        let support = entry.reasoning.as_ref().expect("it reasons");
        assert_eq!(
            support.efforts,
            vec![
                ReasoningEffort::Low,
                ReasoningEffort::High,
                ReasoningEffort::Max
            ],
            "the file's order is re-sorted onto the canonical ladder"
        );
        assert!(support.can_disable, "DeepSeek's thinking can be turned off");
        assert_eq!(entry.vision, Some(true));
        assert_eq!(entry.context, Some(1_000_000));
        assert!(entry.service_tiers.is_empty());
    }

    #[test]
    fn a_static_model_with_no_ladder_does_not_reason() {
        let entries = static_entries("p", &[static_model("plain", &[], None, None)]);
        assert!(entries[0].reasoning.is_none());
    }

    #[test]
    fn a_later_static_row_replaces_an_earlier_one_with_the_same_id() {
        // `ProvidersFile::catalog` puts shared `[[models]]` rows first and a
        // provider block's own rows after, and this last-wins dedupe is what
        // lets a block correct one field without restating the rest
        // (`docs/research/deepseek-adaptation.md`).
        let entries = static_entries(
            "p",
            &[
                static_model("deepseek-flash", &["high"], Some(true), Some(1_000_000)),
                static_model("deepseek-flash", &[], Some(false), None),
            ],
        );
        assert_eq!(entries.len(), 1, "one row per id");
        assert_eq!(entries[0].vision, Some(false), "the later row wins whole");
        assert!(entries[0].reasoning.is_none());
    }

    #[test]
    fn static_rows_replace_fetched_rows_by_id_and_keep_the_rest() {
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
            &[static_model(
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
    fn anthropic_record(extra: &str) -> String {
        format!(
            r#"{{"data":[{{"id":"claude-opus-5","type":"model",
                "display_name":"Claude Opus 5","created_at":"2026-07-24T00:00:00Z",
                "max_input_tokens":1000000,"max_tokens":128000,
                "capabilities":{{{extra}}}}}]}}"#
        )
    }

    #[test]
    fn an_anthropic_record_reports_its_window_from_max_input_tokens() {
        // There is no `context_length` and no `context_window` on this list,
        // and the `max_tokens` beside it is the *output* cap — reading the
        // wrong one gauges a 1M window against 128K.
        let body = anthropic_record(r#""image_input":{"supported":true}"#);
        let models = parse_models(&body, "anthropic").unwrap();
        assert_eq!(models[0].context, Some(1_000_000));
        assert_eq!(models[0].max_output, Some(128_000), "max_tokens");
        assert_eq!(models[0].display_name, "Claude Opus 5");
    }

    #[test]
    fn an_anthropic_record_reports_vision_from_image_input() {
        let seeing = anthropic_record(r#""image_input":{"supported":true}"#);
        assert_eq!(
            parse_models(&seeing, "anthropic").unwrap()[0].vision,
            Some(true)
        );
        // Every leaf here is explicit, so `false` is an answer, not a silence.
        let blind = anthropic_record(r#""image_input":{"supported":false}"#);
        assert_eq!(
            parse_models(&blind, "anthropic").unwrap()[0].vision,
            Some(false)
        );
    }

    #[test]
    fn an_anthropic_effort_object_is_the_ctrl_t_ladder_itself() {
        // The third provider to name the ladder natively (docs/providers/reasoning.md).
        let body = anthropic_record(
            r#""image_input":{"supported":true},
               "thinking":{"supported":true,"types":{"adaptive":{"supported":true}}},
               "effort":{"supported":true,
                 "low":{"supported":true},"medium":{"supported":true},
                 "high":{"supported":true},"xhigh":{"supported":true},
                 "max":{"supported":true}}"#,
        );
        let reasoning = parse_models(&body, "anthropic").unwrap()[0]
            .reasoning
            .clone()
            .expect("a reasoning-capable model");
        assert_eq!(
            reasoning.efforts,
            vec![
                ReasoningEffort::Low,
                ReasoningEffort::Medium,
                ReasoningEffort::High,
                ReasoningEffort::XHigh,
                ReasoningEffort::Max,
            ]
        );
        assert!(reasoning.can_disable);
    }

    #[test]
    fn an_anthropic_effort_object_offers_only_the_rungs_it_names() {
        let body = anthropic_record(
            r#""thinking":{"supported":true},
               "effort":{"supported":true,
                 "low":{"supported":true},"medium":{"supported":true},
                 "high":{"supported":true},
                 "xhigh":{"supported":false},"max":{"supported":false}}"#,
        );
        let reasoning = parse_models(&body, "anthropic").unwrap()[0]
            .reasoning
            .clone()
            .expect("reasoning");
        assert_eq!(
            reasoning.efforts,
            vec![
                ReasoningEffort::Low,
                ReasoningEffort::Medium,
                ReasoningEffort::High
            ]
        );
    }

    #[test]
    fn an_anthropic_model_that_cannot_stop_thinking_is_not_offered_the_off_rung() {
        // `thinking: {"type": "disabled"}` is a 400 on the models whose
        // thinking is always on. Ctrl+T must not be able to reach a mode that
        // fails every request — so where the record says so, `Off` goes away.
        let body = anthropic_record(
            r#""thinking":{"supported":true,
                 "types":{"adaptive":{"supported":true},"disabled":{"supported":false}}},
               "effort":{"supported":true,"high":{"supported":true},"max":{"supported":true}}"#,
        );
        let reasoning = parse_models(&body, "anthropic").unwrap()[0]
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
        let quiet = anthropic_record(r#""thinking":{"supported":true}"#);
        assert!(
            parse_models(&quiet, "anthropic").unwrap()[0]
                .reasoning
                .as_ref()
                .unwrap()
                .can_disable
        );
    }

    #[test]
    fn an_anthropic_model_with_thinking_but_no_efforts_is_an_on_off_reasoner() {
        // The older budgeted family: it thinks, but takes no effort level —
        // which is the mode `anthropic::thinking_body` maps to `budget_tokens`.
        let body = anthropic_record(
            r#""thinking":{"supported":true,"types":{"enabled":{"supported":true}}}"#,
        );
        let reasoning = parse_models(&body, "anthropic").unwrap()[0]
            .reasoning
            .clone()
            .expect("reasoning");
        assert!(reasoning.efforts.is_empty());
        assert_eq!(reasoning.modes().len(), 2, "just Off and On");
    }

    #[test]
    fn an_anthropic_model_that_says_it_cannot_think_offers_no_ctrl_t() {
        let body = anthropic_record(r#""thinking":{"supported":false}"#);
        assert_eq!(parse_models(&body, "anthropic").unwrap()[0].reasoning, None);
        let silent = anthropic_record(r#""image_input":{"supported":true}"#);
        assert_eq!(
            parse_models(&silent, "anthropic").unwrap()[0].reasoning,
            None
        );
    }

    #[test]
    fn a_flat_capabilities_object_never_reaches_the_anthropic_sniffs() {
        // Another server's `capabilities` object is nothing like Anthropic's;
        // telling them apart by shape — not by key name — is what keeps each
        // sniff to its own form.
        let flat = r#"{"data":[{"id":"gpt-4o","capabilities":{"type":"chat",
            "limits":{"max_prompt_tokens":63997},"supports":{"vision":true}}}]}"#;
        let models = parse_models(flat, "gateway").unwrap();
        assert_eq!(models[0].context, Some(63_997), "the flat rule stands");
        assert_eq!(models[0].vision, Some(true));
    }

    #[test]
    fn only_a_supported_leaf_marks_the_anthropic_capability_tree() {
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
            let body = format!(r#"{{"data":[{{"id":"m","capabilities":{{{caps}}}}}]}}"#);
            assert_eq!(parse_models(&body, "p").unwrap()[0].vision, None, "{caps}");
        }
    }

    // --- a gateway's flat capabilities (OmniRoute — docs/providers/user-providers.md) ---

    /// One record of a gateway's `/v1/models` in the shape OmniRoute sends
    /// for every model it routes: a flat `capabilities` object of booleans
    /// beside a top-level `input_modalities` list. Its `thinking` shares a
    /// name with a key of Anthropic's tree, but is a bare boolean rather than
    /// a `{supported: …}` leaf.
    fn gateway_record(capabilities: &str, extra: &str) -> String {
        format!(
            r#"{{"object":"list","data":[{{"id":"codex/gpt-6-astra","object":"model",
                "owned_by":"codex","capabilities":{{{capabilities}}}{extra}}}]}}"#
        )
    }

    #[test]
    fn a_gateways_boolean_thinking_flag_is_not_read_as_an_anthropic_leaf() {
        // `thinking: true` used to mark the record as Anthropic's, whose
        // leaves read a bare boolean as unsupported and the absent
        // `image_input` as a model that cannot see: every image refused on a
        // model the gateway serves pictures to. The record's own modalities
        // decide.
        let body = gateway_record(
            r#""vision":true,"tool_calling":true,"reasoning":true,"thinking":true"#,
            r#","input_modalities":["text","image"]"#,
        );
        let models = parse_models(&body, "omniroute").unwrap();
        assert_eq!(models[0].vision, Some(true));
    }

    #[test]
    fn a_gateways_effort_tiers_are_the_reported_records_ctrl_t_ladder() {
        // The reported record in full: read as Anthropic's tree, it was blind
        // and offered Ctrl+T nothing to cycle, though it names its levels.
        let body = gateway_record(
            r#""vision":true,"tool_calling":true,"reasoning":true,"thinking":true,
               "supportsThinking":true,
               "effort_tiers":["low","medium","high","xhigh","max","ultra"]"#,
            r#","input_modalities":["text","image"],"output_modalities":["text"]"#,
        );
        let model = &parse_models(&body, "omniroute").unwrap()[0];
        assert_eq!(model.vision, Some(true));
        let reasoning = model.reasoning.clone().expect("a reasoning model");
        assert_eq!(
            reasoning.efforts,
            vec![
                ReasoningEffort::Low,
                ReasoningEffort::Medium,
                ReasoningEffort::High,
                ReasoningEffort::XHigh,
                ReasoningEffort::Max,
                ReasoningEffort::Ultra,
            ]
        );
    }

    #[test]
    fn a_gateways_effort_tiers_are_ordered_and_offer_no_off_without_none() {
        // The levels the gateway passes on for this model, canonically
        // re-ordered like every other provider's list, a label off the ladder
        // skipped. The gateway counts `none` among its tiers, so a list
        // without it offers no way to turn the thinking off — and Ctrl+T
        // offers no explicit disable either.
        let body = gateway_record(
            r#""tool_calling":true,"reasoning":true,"thinking":true,
               "effort_tiers":["max","low","turbo","high","low"]"#,
            "",
        );
        let reasoning = parse_models(&body, "p").unwrap()[0]
            .reasoning
            .clone()
            .expect("reasoning");
        assert_eq!(
            reasoning.efforts,
            vec![
                ReasoningEffort::Low,
                ReasoningEffort::High,
                ReasoningEffort::Max
            ]
        );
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
    fn models_dev_record(id: &str, context: u64, modalities: &str, reasoning: &str) -> String {
        format!(
            r#"{{"object":"list","data":[{{"id":"{id}","object":"model",
                "owned_by":"opencode","name":"A Model",
                "modalities":{{"input":{modalities},"output":["text"]}},
                "capabilities":{{{reasoning}}},
                "limit":{{"context":{context},"output":384000}}}}]}}"#
        )
    }

    #[test]
    fn a_models_dev_record_reports_its_window_vision_and_ctrl_t_ladder() {
        let body = models_dev_record(
            "deepseek-v4.1-flash",
            1_000_000,
            r#"["text","image/jpeg","image/png"]"#,
            r#""tools":{"supported":true},"reasoning":{"supported":true,"effort":["low","high","max"]}"#,
        );
        let model = &parse_models(&body, "opencode_go").unwrap()[0];
        assert_eq!(model.context, Some(1_000_000), "limit.context");
        assert_eq!(model.max_output, Some(384_000), "limit.output");
        assert_eq!(model.vision, Some(true), "modalities.input MIME types");
        let reasoning = model.reasoning.clone().expect("a reasoning model");
        assert_eq!(
            reasoning.efforts,
            vec![
                ReasoningEffort::Low,
                ReasoningEffort::High,
                ReasoningEffort::Max
            ]
        );
        assert!(reasoning.can_disable, "omitting reasoning_effort is Off");
    }

    #[test]
    fn a_models_dev_text_only_record_says_so() {
        let body = models_dev_record(
            "longcat-2.0",
            128_000,
            r#"["text"]"#,
            r#""tools":{"supported":true},"reasoning":{"supported":false}"#,
        );
        let model = &parse_models(&body, "opencode_go").unwrap()[0];
        assert_eq!(model.vision, Some(false));
        assert!(model.reasoning.is_none());
    }

    #[test]
    fn a_gateways_none_tier_is_the_off_switch() {
        // The gateway's fallback list for a model whose own levels it doesn't
        // know: `none` is reasoning off, not a rung.
        let body = gateway_record(
            r#""tool_calling":true,"reasoning":true,"thinking":true,
               "effort_tiers":["none","low","medium","high","xhigh","max"]"#,
            "",
        );
        let reasoning = parse_models(&body, "p").unwrap()[0]
            .reasoning
            .clone()
            .expect("reasoning");
        assert_eq!(
            reasoning.efforts,
            vec![
                ReasoningEffort::Low,
                ReasoningEffort::Medium,
                ReasoningEffort::High,
                ReasoningEffort::XHigh,
                ReasoningEffort::Max,
            ]
        );
        assert!(reasoning.can_disable);
        assert_eq!(
            reasoning.default_mode(),
            crate::reasoning::ThinkingMode::Effort(ReasoningEffort::Low)
        );
    }

    #[test]
    fn a_gateway_model_that_thinks_without_tiers_offers_no_ctrl_t() {
        // No level listed — no `effort_tiers` at all (the gateway's built-in
        // Codex rows), the empty list it sends for a family that takes none,
        // or a list naming no level this client knows — is the gateway saying
        // the level isn't adjustable. Not even Off: the gateway turns Off
        // into the effort `none` and passes it upstream unchecked, to a model
        // that never listed it.
        for caps in [
            r#""tool_calling":true,"reasoning":true,"thinking":true"#,
            r#""tool_calling":true,"reasoning":true,"thinking":true,"effort_tiers":[]"#,
            r#""tool_calling":true,"reasoning":true,"thinking":true,"effort_tiers":["none"]"#,
            r#""tool_calling":true,"reasoning":true,"thinking":true,"effort_tiers":["turbo"]"#,
        ] {
            let body = gateway_record(caps, "");
            assert_eq!(
                parse_models(&body, "p").unwrap()[0].reasoning,
                None,
                "{caps}"
            );
        }
    }

    #[test]
    fn a_gateways_levels_are_read_where_it_names_no_thinking_flag() {
        // The gateway writes `thinking` only for a model one of its capability
        // sources knows. A model it discovered upstream arrives with the
        // levels that discovery, or the gateway's own runtime learning, found
        // — and no `thinking` key at all. The levels still say what it takes.
        let body = gateway_record(
            r#""effort_tiers":["high","low","medium"],"tool_calling":true,"reasoning":true"#,
            r#","input_modalities":["text"]"#,
        );
        let reasoning = parse_models(&body, "omniroute").unwrap()[0]
            .reasoning
            .clone()
            .expect("the listed levels are a ladder");
        assert_eq!(
            reasoning.efforts,
            vec![
                ReasoningEffort::Low,
                ReasoningEffort::Medium,
                ReasoningEffort::High
            ]
        );
        assert!(!reasoning.can_disable, "no `none` is listed");
    }

    #[test]
    fn a_gateway_model_that_does_not_think_offers_no_ctrl_t() {
        // `thinking: false` is an answer, and `effort_tiers` beside it is a
        // leftover the gateway never cleared, not a ladder. `reasoning` alone
        // is a guess the gateway writes for every model, which no Ctrl+T mode
        // can act on.
        for caps in [
            r#""tool_calling":true,"reasoning":true,"thinking":false,
               "effort_tiers":["low","medium","high"]"#,
            r#""tool_calling":true,"reasoning":true"#,
        ] {
            let body = gateway_record(caps, "");
            assert_eq!(
                parse_models(&body, "p").unwrap()[0].reasoning,
                None,
                "{caps}"
            );
        }
    }

    #[test]
    fn a_gateways_vision_flag_decides_where_it_names_no_modalities() {
        // The gateway writes `input_modalities` only for a model whose
        // modalities it knows; its `vision` flag still answers for the rest,
        // so a blind model degrades an image instead of failing the turn.
        let seeing = gateway_record(r#""tool_calling":true,"vision":true"#, "");
        assert_eq!(parse_models(&seeing, "p").unwrap()[0].vision, Some(true));
        let blind = gateway_record(r#""tool_calling":true,"vision":false"#, "");
        assert_eq!(parse_models(&blind, "p").unwrap()[0].vision, Some(false));
        // Where both are sent, the modalities lead, as on every record that
        // carries the top-level array.
        let both = gateway_record(
            r#""tool_calling":true,"vision":true"#,
            r#","input_modalities":["text"]"#,
        );
        assert_eq!(parse_models(&both, "p").unwrap()[0].vision, Some(false));
    }

    #[test]
    fn a_gateways_upstream_endpoints_never_take_its_models_off_the_list() {
        // OmniRoute lists a Codex model it discovered under the upstream's own
        // endpoints, `["responses"]`, and serves it over chat completions all
        // the same, translating each request. Only Copilot's record names the
        // endpoints a model answers on *there*; read as Copilot's, the
        // gateway's list took every such model out of the picker.
        let body = gateway_record(
            r#""vision":true,"effort_tiers":["low","medium","high","xhigh"],
               "tool_calling":true,"reasoning":true,"thinking":true,"supportsThinking":true"#,
            r#","api_format":"responses","supported_endpoints":["responses"],
               "visibility":"list","input_modalities":["text","image"]"#,
        );
        let models = parse_models(&body, "omniroute").unwrap();
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["codex/gpt-6-astra"]);
    }

    // --- context window (docs/architecture/compact.md: the footer gauge + auto-compact) ---

    #[test]
    fn context_length_parses_from_an_openrouter_record() {
        let body = r#"{"data":[{"id":"m","context_length":262144}]}"#;
        let models = parse_models(body, "openrouter").unwrap();
        assert_eq!(models[0].context, Some(262_144));
    }

    #[test]
    fn context_window_sniffs_venice_and_defaults_to_unknown() {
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
    fn the_window_spellings_self_hosted_servers_use_are_read() {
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
    fn a_listing_that_is_a_bare_array_reads_like_the_envelope() {
        // Together AI answers `/models` with the records themselves, no
        // `{"data": …}` around them — which used to fail the whole listing
        // as a decode error, leaving the provider with no models to pick.
        let body = r#"[
            {"id":"meta-llama/Llama-3.3-70B-Instruct-Turbo","object":"model","type":"chat",
             "display_name":"Llama 3.3 70B Instruct Turbo","context_length":131072},
            {"id":"deepseek-ai/DeepSeek-V3"},
            {"object":"model"}
        ]"#;
        let models = parse_models(body, "together").unwrap();
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            [
                "deepseek-ai/DeepSeek-V3",
                "meta-llama/Llama-3.3-70B-Instruct-Turbo"
            ],
            "sorted, and the id-less record skipped as in an envelope"
        );
        assert_eq!(models[1].display_name, "Llama 3.3 70B Instruct Turbo");
        assert_eq!(models[1].context, Some(131_072));
        assert_eq!(models[1].provider, "together");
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
    fn a_non_string_name_falls_back_to_the_id() {
        let models = parse_models(r#"{"data":[{"id":"m","name":42}]}"#, "p").unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].display_name, "m");
    }

    #[test]
    fn a_non_numeric_context_length_reads_as_unknown() {
        let body = r#"{"data":[{"id":"m","context_length":"262144"}]}"#;
        let models = parse_models(body, "p").unwrap();
        assert_eq!(models.len(), 1, "the model is still listed");
        assert_eq!(models[0].context, None);
    }

    #[test]
    fn a_misshapen_capability_block_reads_as_no_capability() {
        // `reasoning` as a string, `supported_parameters` as a string, and
        // `architecture` as an array — none is the shape the sniffs expect.
        let body = r#"{"data":[
            {"id":"a","reasoning":"high"},
            {"id":"b","supported_parameters":"reasoning"},
            {"id":"c","architecture":[]},
            {"id":"d","model_spec":"none"}
        ]}"#;
        let models = parse_models(body, "p").unwrap();
        assert_eq!(models.len(), 4, "every record is still listed");
        assert!(models.iter().all(|m| m.reasoning.is_none()));
        assert!(models.iter().all(|m| m.vision.is_none()));
    }

    #[test]
    fn a_misshapen_reasoning_field_does_not_invent_a_ladder() {
        let body = r#"{"data":[{"id":"m","reasoning":{"mandatory":"no","supported_efforts":"low","default_effort":7}}]}"#;
        let models = parse_models(body, "p").unwrap();
        assert!(models[0].reasoning.is_none());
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
    fn an_lm_studio_listing_offers_its_language_models_by_key() {
        // LM Studio names a model by its `key` — there is no `id` — and lists
        // embedding models beside the ones that chat; picking one of those
        // would fail every turn.
        let models = parse_models(LMSTUDIO_MODELS, "lmstudio").unwrap();
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["qwen/qwen3-8b"]);
        assert_eq!(models[0].display_name, "Qwen3 8B");
        assert_eq!(models[0].vision, Some(false));
    }

    #[test]
    fn a_loaded_lm_studio_model_reports_the_window_it_was_loaded_with() {
        // LM Studio serves a model at the context length it was loaded with,
        // not the most it could hold — and 4096 is a common load setting. The
        // gauge reads what the server holds.
        let models = parse_models(LMSTUDIO_MODELS, "lmstudio").unwrap();
        assert_eq!(models[0].context, Some(4096));
    }

    #[test]
    fn an_unloaded_lm_studio_models_window_is_unknown() {
        // The first request loads it at its saved setting — commonly 4096 —
        // which the listing does not report. Its `max_context_length` is what
        // it could take, not what the server will hold, and a gauge claiming
        // that would never warn before the server refuses.
        let body = LMSTUDIO_MODELS.replace(
            r#"[{"id":"qwen/qwen3-8b","config":{"context_length":4096,"eval_batch_size":512}}]"#,
            "[]",
        );
        let models = parse_models(&body, "lmstudio").unwrap();
        assert_eq!(models[0].context, None);
    }

    #[test]
    fn a_model_loaded_twice_reports_the_smaller_window() {
        // A request may land on either instance, so only the smaller window
        // is one the server always holds.
        let body = LMSTUDIO_MODELS.replace(
            r#"[{"id":"qwen/qwen3-8b","config":{"context_length":4096,"eval_batch_size":512}}]"#,
            r#"[{"id":"qwen/qwen3-8b","config":{"context_length":32768}},
                {"id":"qwen/qwen3-8b:2","config":{"context_length":8192}}]"#,
        );
        let models = parse_models(&body, "lmstudio").unwrap();
        assert_eq!(models[0].context, Some(8192));
    }

    #[test]
    fn an_lm_studio_record_says_whether_the_model_sees() {
        let body = LMSTUDIO_MODELS.replace(r#""vision":false"#, r#""vision":true"#);
        let models = parse_models(&body, "lmstudio").unwrap();
        assert_eq!(models[0].vision, Some(true));
    }

    #[test]
    fn an_lm_studio_model_offers_no_thinking_mode_of_ours() {
        // LM Studio names its own reasoning switch, which the chat wire's
        // `reasoning` parameter does not drive — so Ctrl+T offers nothing
        // rather than a mode the server would ignore (docs/providers/local-models.md).
        let models = parse_models(LMSTUDIO_MODELS, "lmstudio").unwrap();
        assert_eq!(models[0].reasoning, None);
    }

    /// A loopback server answering each request by its path through
    /// `answer` (a status line and a body), and logging the paths asked for.
    fn serve(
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
                let (status, body) = answer(&path);
                let mut stream = reader.into_inner();
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\n\
                     content-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        (port, seen)
    }

    #[test]
    fn a_body_with_no_models_list_is_not_an_empty_listing() {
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
    fn an_lm_studio_without_its_native_listing_is_listed_from_the_chat_base() {
        // LM Studio before 0.4 has no `/api/v1`, and answers its native
        // listing as it answers every path it does not serve: 200 and an
        // error object. The OpenAI-compatible `/v1/models` stands in.
        let (port, seen) = serve(|path| match path {
            "/v1/models" => (
                "200 OK",
                r#"{"object":"list","data":[{"id":"qwen3-8b","object":"model"}]}"#,
            ),
            _ => (
                "200 OK",
                r#"{"error":"Unexpected endpoint or method. (GET /api/v1/models)"}"#,
            ),
        });
        let mut cfg = ModelConfig::fallback();
        cfg.provider_id = "lmstudio".to_string();
        cfg.auth = crate::config::AuthScheme::OptionalKey;
        cfg.api_base = format!("http://127.0.0.1:{port}/v1");
        cfg.api_model_base = format!("http://127.0.0.1:{port}/api/v1");
        let models = fetch_models(&cfg, &CancelToken::new()).expect("listed");
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["qwen3-8b"]);
        assert_eq!(*seen.lock().unwrap(), ["/api/v1/models", "/v1/models"]);
    }

    #[test]
    fn a_server_without_its_native_listing_is_listed_from_the_chat_base() {
        // A server with no listing of its own at the model base answers 404
        // there, and the OpenAI-compatible `/models` on the chat base stands
        // in — ids alone, but a picker with models in it.
        let (port, seen) = serve(|path| match path {
            "/v1/models" => (
                "200 OK",
                r#"{"object":"list","data":[{"id":"qwen3-8b","object":"model"}]}"#,
            ),
            _ => (
                "404 Not Found",
                r#"{"error":"Unexpected endpoint or method."}"#,
            ),
        });
        let mut cfg = ModelConfig::fallback();
        cfg.provider_id = "lmstudio".to_string();
        cfg.auth = crate::config::AuthScheme::OptionalKey;
        cfg.api_base = format!("http://127.0.0.1:{port}/v1");
        cfg.api_model_base = format!("http://127.0.0.1:{port}/api/v1");
        let models = fetch_models(&cfg, &CancelToken::new()).expect("listed");
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["qwen3-8b"]);
        assert_eq!(*seen.lock().unwrap(), ["/api/v1/models", "/v1/models"]);
    }

    #[test]
    fn a_listing_at_the_chat_base_that_answers_404_is_asked_once() {
        let (port, seen) = serve(|_| ("404 Not Found", "{}"));
        let mut cfg = ModelConfig::fallback();
        cfg.api_base = format!("http://127.0.0.1:{port}/v1");
        cfg.api_model_base = cfg.api_base.clone();
        let err = fetch_models(&cfg, &CancelToken::new()).unwrap_err();
        assert!(matches!(err, LlmError::Api { status: 404, .. }), "{err:?}");
        assert_eq!(*seen.lock().unwrap(), ["/v1/models"]);
    }
}
