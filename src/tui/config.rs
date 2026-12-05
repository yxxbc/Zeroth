//! What the boundary reads out of the environment before anything runs: the
//! provider table, the API-key store, the persisted `/model` selection,
//! `/settings` knobs and `/mascot`/`/spinner` looks (each per working
//! directory, `docs/state/per-directory-state.md`), the per-project permission
//! rules, and where each of those files lives.
//!
//! Everything here is a *lookup* — resolve a path, read a file, merge the
//! process environment over it — with no state of its own, so the loop can
//! call any of it at any time. The rule the whole module follows is
//! dotenv's: a real process env var wins over a stored value, and an empty
//! value counts as unset (see [`resolve_env`]).
//!
//! The formats themselves are pure and live in the library (`llm::config`'s
//! `ProvidersFile`/`EnvFile`/`Settings`, `settings::SettingsFile`,
//! `permission::PermissionsFile`); this module owns only the filesystem and
//! `std::env` side of them. Writes are best-effort by design: a read-only home
//! must never kill the TUI, so [`save_selection`] / [`save_setting`] /
//! [`save_permissions`] swallow their errors.
//!
//! See `docs/providers/llm.md`, `docs/state/permissions.md`, `docs/state/checkpoint.md`.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use zeroth::app::{LocalChoice, Look, LookFile, ProviderChoice};
use zeroth::checkpoint;
use zeroth::llm::config::Provider;
use zeroth::llm::{
    self, AuthScheme, EnvFile, ModelConfig, ModelSelection, ProvidersFile, ReasoningSupport,
    Selection, Settings, ThinkingMode, ThinkingSettings, backend::DEFAULT_SYSTEM_PROMPT,
};
use zeroth::permission::{PermissionMode, PermissionRules, PermissionsFile};
use zeroth::scratchpad;
use zeroth::settings::{SessionSettings, SettingKey, SettingsFile};
use zeroth::stream;
use zeroth::ui;

use super::host::{self, local_date, os_context, user_context};

/// Is the built-in dummy backend forced on? (`ZEROTH_DUMMY` set to a truthy
/// value). Keeps `smoke.sh` — which sets nothing — on the dummy, and lets a
/// developer force it even with a key configured. See `docs/providers/llm.md`.
pub(crate) fn dummy_forced() -> bool {
    std::env::var("ZEROTH_DUMMY").ok().is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

/// The user's own provider file — `{config_home}/providers.toml`, beside the
/// `.env` store its keys go to (`docs/providers/user-providers.md`). `None` with no
/// config home: the built-ins alone.
pub(crate) fn user_providers_path() -> Option<PathBuf> {
    config_home().map(|dir| dir.join("providers.toml"))
}

/// Read the provider table, and what was wrong with the file it came from —
/// one row per problem, each led by the file (`~`-relative), for the toast
/// that says so (`docs/providers/user-providers.md`):
///
/// - `ZEROTH_PROVIDERS_FILE` names a file that stands **alone**: its
///   providers and none of the built-ins, which is what keeps a smoke run
///   hermetic.
/// - Otherwise the built-in providers with the user's own
///   [`user_providers_path`] laid over them: new ids added, shipped ones
///   patched key by key. No such file is the normal case, and no issue.
///
/// `in_use` is a running session's provider, kept when a re-read no longer
/// gives a usable definition of it — `ProvidersFile::with_user_layer`'s rule.
///
/// Never `./providers.toml`. The working directory is a checkout the user may
/// not have written, and a provider block there could send a stored key to a
/// host of its choosing before the first frame — the startup capability probe
/// lists models unasked. That is the risk the startup review exists for
/// (`docs/state/project-config.md`), so the file is read from the config home only.
///
/// # Errors
/// Why the file could not be used at all — unreadable, not TOML, no table of
/// providers — led by the file. What stands instead is the caller's:
/// [`startup_providers`] at launch, the session's own table on a re-read.
///
/// Boundary code — env + filesystem; the layering is
/// `ProvidersFile::with_user_layer`'s.
pub(crate) fn load_providers(
    home: Option<&Path>,
    in_use: Option<(&str, &Provider)>,
) -> Result<(ProvidersFile, Vec<String>), String> {
    let standalone = std::env::var_os("ZEROTH_PROVIDERS_FILE").filter(|path| !path.is_empty());
    let Some(path) = standalone
        .clone()
        .map(PathBuf::from)
        .or_else(user_providers_path)
    else {
        // No config home: no file of the user's own to lay over the
        // built-ins.
        return ProvidersFile::with_user_layer("", in_use);
    };
    let shown = ui::display_cwd(&path, home);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        // Most sessions have no file of their own: the built-ins, nothing
        // said — and a file deleted mid-session is no file.
        Err(err) if err.kind() == io::ErrorKind::NotFound && standalone.is_none() => String::new(),
        Err(err) => {
            return Err(zeroth::i18n::tui::providers_file_error(
                &shown,
                &err.to_string(),
            ));
        }
    };
    let read = if standalone.is_some() {
        ProvidersFile::standalone(&text, in_use)
    } else {
        ProvidersFile::with_user_layer(&text, in_use)
    };
    match read {
        Ok((table, issues)) => {
            let issues = issues
                .into_iter()
                .map(|issue| zeroth::i18n::tui::providers_file_error(&shown, &issue))
                .collect();
            Ok((table, issues))
        }
        Err(reason) => Err(zeroth::i18n::tui::providers_file_error(&shown, &reason)),
    }
}

/// The provider table a session starts on — [`load_providers`]'s, or the
/// built-ins when the file can't be used at all, its row saying so.
pub(crate) fn startup_providers(home: Option<&Path>) -> (ProvidersFile, Vec<String>) {
    load_providers(home, None).unwrap_or_else(|reason| {
        let issue = zeroth::i18n::tui::builtin_providers(&reason);
        (ProvidersFile::builtin(), vec![issue])
    })
}

/// The environment variable a provider's API key is read from (its `api_key_env`
/// or the sanitized `<ID>_API_KEY` default), for both the key lookup and the
/// "set X" hint.
pub(crate) fn key_env_name(providers: &ProvidersFile, provider: &str) -> String {
    providers.get(provider).map_or_else(
        || zeroth::llm::config::default_key_env(provider),
        |p| p.key_env(provider),
    )
}

/// A value from the real process environment (which wins, dotenv-style) or the
/// loaded `.env` store, ignoring empty values.
pub(crate) fn resolve_env(env_file: &EnvFile, name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(|| {
            env_file
                .get(name)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        })
}

/// Resolve a provider's API key: its own env var (process env then `.env`),
/// else the name that variable had before a rename (a token stored under
/// `OPENAI_CHATGPT_REFRESH_TOKEN` still signs in — `docs/providers/chatgpt.md`), else
/// the generic `ZEROTH_API_KEY`. Empty values count as unset.
pub(crate) fn resolve_api_key(
    providers: &ProvidersFile,
    env_file: &EnvFile,
    provider: &str,
) -> Option<String> {
    let key_env = key_env_name(providers, provider);
    if env_file.is_disabled(provider) || env_file.key_disabled(&key_env) {
        return None;
    }
    resolve_env(env_file, &key_env).or_else(|| resolve_env(env_file, "ZEROTH_API_KEY"))
}

/// Build the resolved [`ModelConfig`] for a provider/model (with the resolved
/// key + temperature + thinking mode + vision support + context window
/// merged in), or `None` when the provider isn't in the file. `thinking` is
/// the mode riding the request payload — `None` for a model with no
/// reasoning (or a fetch that doesn't care, like the `/models` listing). See
/// `docs/providers/reasoning.md`. `vision` is the model's known image-input support —
/// `Some(false)` makes the backend degrade attachments instead of letting
/// the provider fail the turn; `None` = unknown, attach optimistically. See
/// `docs/tools/tools.md`. `context` is the window the session gauges against,
/// which the Ollama wire sends as `options.num_ctx` (`docs/providers/ollama.md`).
///
/// A provider whose base is environment-configurable (`api_base_env` —
/// Ollama's `OLLAMA_HOST`) has that variable resolved here, the way the key
/// is: the process env first, then the `.env` store.
#[allow(clippy::too_many_arguments)] // the capability trio plus the window, resolved together
pub(crate) fn model_config_for(
    providers: &ProvidersFile,
    env_file: &EnvFile,
    provider: &str,
    model: &str,
    temperature: Option<f32>,
    thinking: Option<ThinkingMode>,
    vision: Option<bool>,
    context: Option<u64>,
    max_output: Option<u64>,
    service_tier: Option<String>,
) -> Option<ModelConfig> {
    let sel = Selection {
        provider_id: provider.to_string(),
        model: model.to_string(),
        api_key: resolve_api_key(providers, env_file, provider),
        temperature,
        thinking,
        vision,
        context,
        max_output,
        api_base: resolve_api_base(providers, env_file, provider),
        cache_key: Some(session_cache_key().to_string()),
        service_tier,
    };
    providers.model_config(&sel)
}

/// A provider's environment-configured base (`api_base_env`), when the file
/// names such a variable and it resolves (process env, then `.env`). `None`
/// leaves the file's base in force.
pub(crate) fn resolve_api_base(
    providers: &ProvidersFile,
    env_file: &EnvFile,
    provider: &str,
) -> Option<String> {
    let var = providers.get(provider)?.api_base_env.as_deref()?;
    resolve_env(env_file, var)
}

/// The per-session cache-affinity key every backend build shares, minted once
/// per process (pid + startup time — unique enough for a routing hint whose
/// caches live minutes). Sent as `prompt_cache_key` (and OpenRouter's
/// `session_id`) so this session's requests keep landing on the same
/// provider/server and hitting its warm prompt cache; a fresh key on the next
/// run just means one cold request. Boundary code — the time read stays out
/// of the pure core (see `docs/providers/prompt-caching.md`).
pub(crate) fn session_cache_key() -> &'static str {
    static KEY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    KEY.get_or_init(|| {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        format!("zeroth-{}-{now}", std::process::id())
    })
}

/// The **API-key** rows the `/login` flow shows: every provider whose key is
/// pasted, tagged with its env var and whether one already resolves (the ✓).
/// A subscription provider is excluded — it is signed in to, not keyed, and
/// listing it beside the others would offer a key field for a flow that has
/// none — and so is a server whose key is optional: it is pointed at, under
/// **Sign in with a local model** ([`local_choices`]). See `docs/providers/llm.md`,
/// `docs/providers/copilot.md` and `docs/providers/local-models.md`.
pub(crate) fn provider_choices(
    providers: &ProvidersFile,
    env_file: &EnvFile,
) -> Vec<ProviderChoice> {
    choices_where(providers, env_file, |p| p.auth == AuthScheme::ApiKey)
}

/// **Every** provider, however it authenticates — what the `/model` picker
/// fetches from. Deliberately not [`provider_choices`]: that one answers
/// "which providers does `/login` offer a key field for?", and a signed-in
/// GitHub Copilot is exactly the provider that has models and no key field.
pub(crate) fn all_provider_choices(
    providers: &ProvidersFile,
    env_file: &EnvFile,
) -> Vec<ProviderChoice> {
    choices_where(providers, env_file, |_| true)
}

/// The shared build behind both: one row per provider the predicate keeps.
fn choices_where(
    providers: &ProvidersFile,
    env_file: &EnvFile,
    keep: impl Fn(&Provider) -> bool,
) -> Vec<ProviderChoice> {
    providers
        .ids()
        .into_iter()
        .filter(|id| providers.get(id).is_some_and(&keep))
        .map(|id| {
            let provider = providers.get(&id);
            let name = provider.map_or_else(|| id.clone(), |p| p.name.clone());
            let configured = is_configured(providers, env_file, &id);
            // What the key step introduces the provider with, and where its
            // keys are made: both come from the file, so adding a provider is
            // still one `[providers.<id>]` block (`docs/providers/llm.md`).
            let description = provider
                .and_then(|p| p.description.clone())
                .unwrap_or_default();
            let key_url = provider
                .and_then(|p| p.api_key_url.clone())
                .unwrap_or_default();
            ProviderChoice {
                env_var: key_env_name(providers, &id),
                id,
                name,
                configured,
                description,
                key_url,
            }
        })
        .collect()
}

/// Is a provider configured — the `/login` row's ✓, and whether `/model`
/// fetches from it? A key resolving, for any provider. A provider that needs
/// no key is configured by being *pointed at* instead: its host variable
/// resolving (`OLLAMA_HOST`, `LMSTUDIO_HOST`, which `/login` writes once the
/// connection test passes), or the environment naming it the active provider
/// outright (`docs/providers/local-models.md`). Without that rule every `/model` open
/// would fetch from a server most users don't run and paint its refusal in
/// red. And a keyless provider naming no host variable at all — a local
/// llama.cpp or vLLM server a user described in their own file — is
/// configured by that description alone (`docs/providers/user-providers.md`).
fn is_configured(providers: &ProvidersFile, env_file: &EnvFile, id: &str) -> bool {
    if env_file.is_disabled(id) || env_file.key_disabled(&key_env_name(providers, id)) {
        return false;
    }
    let provider = providers.get(id);
    let keyed = resolve_api_key(providers, env_file, id).is_some();
    let host_var = provider
        .filter(|p| p.auth.key_optional())
        .and_then(|p| p.api_base_env.as_deref());
    let pointed_at = host_var.is_some_and(|var| resolve_env(env_file, var).is_some());
    let defined = provider.is_some_and(Provider::configured_by_definition);
    keyed || pointed_at || defined
}

/// The **local model** rows the `/login` flow shows: every provider whose key
/// is optional — a server the user runs (Ollama, LM Studio, a keyless one of
/// their own) — with what its page needs: the variable its address is saved
/// under, the address in force (that variable's value, else the file's own
/// server address, the API path left for the config to add back), and the
/// variable a token would go to. See `docs/providers/local-models.md`.
pub(crate) fn local_choices(providers: &ProvidersFile, env_file: &EnvFile) -> Vec<LocalChoice> {
    providers
        .providers
        .iter()
        .filter(|(_, p)| p.auth.key_optional())
        .map(|(id, p)| {
            let host = match &p.api_base_env {
                // Shown as stored: it is what the user (or `/login`) wrote.
                Some(var) => resolve_env(env_file, var).unwrap_or_else(|| own_address(p)),
                // Fixed by the block: the base itself, which is what is tested.
                None => p.kwargs.api_base.trim().trim_end_matches('/').to_string(),
            };
            LocalChoice {
                id: id.clone(),
                name: p.name.clone(),
                description: p.description.clone().unwrap_or_default(),
                install_url: p.api_key_url.clone().unwrap_or_default(),
                configured: is_configured(providers, env_file, id),
                host_env: p.api_base_env.clone(),
                host,
                token_env: key_env_name(providers, id),
            }
        })
        .collect()
}

/// A local server's own address, as its block names it — the server, without
/// the API path the config adds back (`http://127.0.0.1:1234` for LM Studio's
/// `…/v1`); Ollama's base, in its own grammar, is its address already. What
/// the `/login` field offers when nothing is stored, and the example a typo
/// is answered with (`docs/providers/local-models.md`).
pub(crate) fn own_address(provider: &Provider) -> String {
    let base = provider.kwargs.api_base.trim();
    if provider.wire_api == llm::WireApi::Ollama {
        base.to_string()
    } else {
        llm::local::server_address(base, base)
    }
}

/// The **subscription** rows the `/login` flow shows: every provider whose
/// `auth` names a sign-in flow, described by the file and tagged with whether
/// a token already resolves. See `docs/providers/copilot.md`.
/// The app's config home — where the `.env` key store and `config.json` live:
/// `ZEROTH_CONFIG_DIR`, else
/// `~/.zeroth`, else `None` (no HOME and no override, so file persistence is
/// disabled). Every per-user file resolves under it — `providers.toml`, the
/// `.env` key store, the checkpoints root and the sessions root
/// (`resume::sessions_root`) alike — so moving it moves the whole state dir.
/// See `docs/providers/llm.md`.
pub(crate) fn config_home() -> Option<PathBuf> {
    zeroth_model::paths::config_home()
}

/// The `.env` key store path: `ZEROTH_ENV_FILE`, else `{config_home}/.env`,
/// else `./.env` when there's no config home. Written by the `/login` flow.
pub(crate) fn env_file_path() -> PathBuf {
    if let Some(path) = std::env::var_os("ZEROTH_ENV_FILE") {
        return PathBuf::from(path);
    }
    config_home().map_or_else(|| PathBuf::from(".env"), |dir| dir.join(".env"))
}

/// Load the `.env` key store; an absent or unreadable file yields an empty one.
pub(crate) fn load_env_file(path: &Path) -> EnvFile {
    std::fs::read_to_string(path)
        .map(|text| EnvFile::parse(&text))
        .unwrap_or_default()
}

/// The persisted `/model` selections' path (`{config_home}/config.json`), or
/// `None` when there's no config home — persistence is then disabled. See
/// `docs/providers/llm.md`.
pub(crate) fn settings_file_path() -> Option<PathBuf> {
    config_home().map(|dir| dir.join("config.json"))
}

/// The persisted per-project permissions path
/// (`{config_home}/permissions.json`) — the "don't ask again" command rules
/// and the manual/edit mode, keyed by project directory — or `None` when
/// there's no config home (persistence is then disabled, and every session
/// starts asking afresh). See `docs/state/permissions.md`.
pub(crate) fn permissions_file_path() -> Option<PathBuf> {
    config_home().map(|dir| dir.join("permissions.json"))
}

/// Load the permissions file; an absent, unreadable, or corrupt file yields
/// the empty one (the `load_settings` posture — never block startup).
pub(crate) fn load_permissions(path: Option<&Path>) -> PermissionsFile {
    path.and_then(|p| std::fs::read_to_string(p).ok())
        .map(|text| PermissionsFile::parse(&text))
        .unwrap_or_default()
}

/// Persist the session's command allowlist as this project's, keeping the
/// mode its entry saves (`PermissionsFile::record_commands`) — the live rules
/// carry the run's `ZEROTH_PERMISSION_MODE` seed, which is never saved.
pub(crate) fn save_permission_commands(
    path: Option<&Path>,
    project: &str,
    rules: &PermissionRules,
) {
    save_permissions(path, |file| file.record_commands(project, rules));
}

/// Persist `mode` — one the user picked — as this project's saved mode,
/// keeping its allowlist (`PermissionsFile::record_mode`).
pub(crate) fn save_permission_mode(path: Option<&Path>, project: &str, mode: PermissionMode) {
    save_permissions(path, |file| file.record_mode(project, mode));
}

/// The write both of those make: a read-modify-write — the file is re-read
/// first, so entries other projects wrote meanwhile survive, and `change`
/// moves across only what changed in this project's — best-effort like
/// `save_settings`: a write failure is swallowed (a read-only home must never
/// kill the TUI). See `docs/state/permissions.md`.
fn save_permissions(path: Option<&Path>, change: impl FnOnce(&mut PermissionsFile)) {
    let Some(path) = path else {
        return;
    };
    let mut file = load_permissions(Some(path));
    change(&mut file);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, file.to_json());
}

/// Load the user's `hooks.json` (`docs/tools/hooks.md`).
///
/// Returns the parsed file and, when something was wrong with it, the message
/// to raise. Deliberately **not** the `load_permissions` best-effort posture:
/// silently reading a typo'd hooks file as "no hooks" is how a user comes to
/// believe a guard is running when it is not, so a parse failure yields the
/// empty config *and* an error the boundary shows.
///
/// An absent file is not an error — most sessions have none.
pub(crate) fn load_hooks(path: Option<&Path>) -> (zeroth::hooks::HooksFile, Option<String>) {
    let empty = zeroth::hooks::HooksFile::default;
    let Some(path) = path else {
        return (empty(), None);
    };
    match std::fs::read_to_string(path) {
        Ok(text) => match zeroth::hooks::HooksFile::parse(&text) {
            // Every handler remembers this file, so a verdict can name it.
            Ok(file) => (file.with_source(path), None),
            Err(err) => (
                empty(),
                Some(zeroth::i18n::tui::hooks_file_error(&err.to_string())),
            ),
        },
        // Missing is the normal case; unreadable is worth saying out loud.
        Err(err) if err.kind() == io::ErrorKind::NotFound => (empty(), None),
        Err(err) => (
            empty(),
            Some(zeroth::i18n::tui::hooks_file_error(&err.to_string())),
        ),
    }
}

/// Whether the project-level `.zeroth` config layer is discovered at all
/// (`docs/state/project-config.md`) — `ZEROTH_PROJECT_CONFIG`, default on.
/// Falsy = no project hooks discovery and so nothing of a project's in
/// the startup review — and the smoke suite's hermeticity switch, since its
/// phases run with cwd inside a real checkout.
pub(crate) fn project_config_enabled() -> bool {
    env_flag("ZEROTH_PROJECT_CONFIG")
}

/// `{config_home}/trust.json` — what the user trusted to run
/// (`docs/state/config-review.md`). No override var of its own (the
/// `permissions.json` posture): `ZEROTH_CONFIG_DIR` moves it.
pub(crate) fn trust_json_path() -> Option<PathBuf> {
    config_home().map(|dir| dir.join("trust.json"))
}

/// The user's `hooks.json` (`ZEROTH_HOOKS_FILE`, else
/// `{config_home}/hooks.json`) as an **absolute** path — the file's key in
/// `trust.json` (`docs/state/config-review.md`). A relative override kept as
/// written would be one key for a different file in every directory, so a
/// hook trusted in one would be trusted wherever the same relative path
/// named another file.
pub(crate) fn user_hooks_path() -> Option<PathBuf> {
    zeroth::llm::hooks::hooks_file_path(config_home().as_deref())
        .map(|path| std::path::absolute(&path).unwrap_or(path))
}

/// Load `trust.json` — the [`load_hooks`] posture, for the same reason: a
/// guard file that silently reads as something other than what the user
/// decided must say so. Missing is the normal case; malformed/unreadable
/// **fails closed** (nothing trusted) with the message to raise — and is
/// never written over (`tui::trust`'s `persist`).
pub(crate) fn load_trust_file(path: Option<&Path>) -> (zeroth::trust::TrustFile, Option<String>) {
    let closed = |err: String| {
        (
            zeroth::trust::TrustFile::default(),
            Some(zeroth::i18n::tui::trust_file_error(&err)),
        )
    };
    let Some(path) = path else {
        return (zeroth::trust::TrustFile::default(), None);
    };
    match std::fs::read_to_string(path) {
        Ok(text) => match zeroth::trust::TrustFile::parse(&text) {
            Ok(file) => (file, None),
            Err(err) => closed(err),
        },
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            (zeroth::trust::TrustFile::default(), None)
        }
        Err(err) => closed(err.to_string()),
    }
}

/// The checkpoints root — `ZEROTH_CHECKPOINTS_DIR` (the smoke test points
/// it at a temp dir, the `ZEROTH_SESSIONS_DIR` pattern), else
/// `~/.zeroth/checkpoints`. `None` (no HOME and no override) disables
/// checkpoints. Each working directory gets one isolated store under this root
/// ([`checkpoint::store_git_dir`]). See `docs/state/checkpoint.md`.
pub(crate) fn checkpoints_root() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("ZEROTH_CHECKPOINTS_DIR") {
        return Some(PathBuf::from(dir));
    }
    config_home().map(|dir| dir.join("checkpoints"))
}

/// The platform temp directory (`$TMPDIR`) — `/tmp` under another name, and
/// on macOS a per-user path (`/var/folders/xx/yyy/T`) no fixed list can
/// predict. Fed to [`checkpoint::cwd_scope`] so launching *in* it is refused
/// while a `mktemp -d` project inside it still checkpoints.
pub(crate) fn tmp_dir() -> Option<PathBuf> {
    std::env::var_os("TMPDIR").map(PathBuf::from)
}

// ===== the session's temp layout (docs/tools/scratchpad.md) =====

/// This session's temp root — `{temp}/zeroth-{uid}/{session}`, the parent
/// of background output and image caches. The
/// uid and session id are the boundary's (`host::process_uid`/`session_id`),
/// the shape is the pure [`scratchpad::session_root`]; `TMPDIR` moves the
/// whole tree, since [`std::env::temp_dir`] honours it.
pub(crate) fn session_tmp_root(session: &str) -> PathBuf {
    scratchpad::session_root(&std::env::temp_dir(), host::process_uid(), session)
}

/// Where this session's **pasted images** are saved: `{config_home}/image-cache/{session}`
/// (`clipboard::paste_store_dir`, docs/input/image-paste.md) — under the config
/// home rather than `/tmp`, so a picture pasted today is still there for a
/// `/resume` tomorrow. With no config home at all (no `HOME`, no override)
/// the same layout under the system temp dir. Created by the paste worker,
/// not here: a session that never pastes never makes the folder.
pub(crate) fn paste_store_dir(session: &str) -> PathBuf {
    match config_home() {
        Some(home) => zeroth::clipboard::paste_store_dir(&home, session),
        None => std::env::temp_dir()
            .join("zeroth-image-cache")
            .join(session),
    }
}

/// Read `ZEROTH_IMAGE_CACHE_MAX_BYTES`, else
/// [`clipboard::IMAGE_CACHE_MAX_BYTES`]; `0` means no limit.
fn image_cache_cap() -> u64 {
    std::env::var("ZEROTH_IMAGE_CACHE_MAX_BYTES")
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .unwrap_or(zeroth::clipboard::IMAGE_CACHE_MAX_BYTES)
}

/// Delete the paste folders the image cache can no longer afford
/// (`clipboard::evictable_paste_dirs` — oldest first, empty ones always,
/// never the live session's `keep`), so the store a `/resume` reads from
/// stays bounded without an age rule that would drop a conversation still
/// worth resuming (`docs/input/image-paste.md`).
///
/// Best-effort and **stat-only**: it sums each folder's file sizes without
/// reading a byte, so a store of a few hundred sessions costs milliseconds
/// at startup. A root that isn't there yet is nothing to sweep.
pub(crate) fn sweep_image_cache(keep: &Path) {
    let Some(root) = keep.parent() else {
        return;
    };
    let Ok(read) = std::fs::read_dir(root) else {
        return;
    };
    let entries: Vec<(PathBuf, u64, std::time::SystemTime)> = read
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| {
            let dir = entry.path();
            let bytes = folder_bytes(&dir);
            let modified = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            (dir, bytes, modified)
        })
        .collect();
    for stale in zeroth::clipboard::evictable_paste_dirs(&entries, image_cache_cap(), keep) {
        let _ = std::fs::remove_dir_all(stale);
    }
}

/// The bytes `dir`'s own files occupy — one `read_dir` and a `stat` each, no
/// recursion (a paste folder holds pictures, not a tree).
fn folder_bytes(dir: &Path) -> u64 {
    std::fs::read_dir(dir).map_or(0, |read| {
        read.filter_map(Result::ok)
            .filter_map(|entry| entry.metadata().ok())
            .filter(std::fs::Metadata::is_file)
            .map(|meta| meta.len())
            .sum()
    })
}

/// The session's image-payload cache, **created**: `{session_root}/images`,
/// where the backend keeps the downscaled copy of every picture it sends so a
/// later turn re-sending an attachment reads a small file instead of decoding
/// the original again (`docs/ui/images.md` "Memory"). `None` when it could not
/// be created — payloads are then rebuilt per turn, exactly as before the
/// cache existed. It is the backend's own
/// working space, never something the model is told about.
pub(crate) fn prepare_image_cache(session_root: &Path) -> Option<PathBuf> {
    let dir = scratchpad::images_dir(session_root);
    std::fs::create_dir_all(&dir).ok().map(|()| dir)
}

/// What one checkpoint snapshot may cost before the feature switches itself
/// off for the session — `ZEROTH_CHECKPOINT_MAX_FILES` /
/// `ZEROTH_CHECKPOINT_MAX_BYTES` over the defaults, each accepting a
/// plain count or a `k`/`m`/`g` suffix and each taking `0` as *no limit*.
/// See `docs/state/checkpoint.md`.
pub(crate) fn checkpoint_budget() -> checkpoint::SnapshotBudget {
    let limit = |name: &str, default: u64| {
        checkpoint::parse_size_limit(std::env::var(name).ok().as_deref(), default)
    };
    checkpoint::SnapshotBudget {
        max_files: limit("ZEROTH_CHECKPOINT_MAX_FILES", checkpoint::DEFAULT_MAX_FILES),
        max_bytes: limit("ZEROTH_CHECKPOINT_MAX_BYTES", checkpoint::DEFAULT_MAX_BYTES),
        max_time: checkpoint::DEFAULT_PROBE_TIME,
    }
}

/// Load the persisted `/model` selections (`config.json`); an absent,
/// unreadable, or corrupt file yields the default (all-unset) settings.
pub(crate) fn load_settings(path: Option<&Path>) -> Settings {
    path.and_then(|p| std::fs::read_to_string(p).ok())
        .map(|text| Settings::parse(&text))
        .unwrap_or_default()
}

// ===== agent memory (docs/state/agent-memory.md) =====

/// The user memory file: `{config_home}/memory.md`, this machine only. `None`
/// with no config home — memory is then simply off, like every other
/// per-user file. Takes the config home explicitly so a test can drive it
/// without moving the process environment.
fn user_memory_file_in(config_home: Option<&Path>) -> Option<PathBuf> {
    config_home.map(zeroth::agent_memory::user_memory_path)
}

/// The project memory file for `cwd`: `{project root}/.zeroth/memory.md`,
/// where the root is the nearest `.git` ancestor — **and never the home
/// directory**, so launched in `~` only the user file is read
/// (`zeroth::trust::is_project_root`, `docs/state/agent-memory.md` *Launched
/// in the home directory*). `None` when `cwd` is in no repository. `home` is a
/// seam so `~` being skipped is provable without touching the process
/// environment (the `project_doc` pattern).
fn project_memory_file_at(cwd: &Path, home: Option<&Path>) -> Option<PathBuf> {
    zeroth::agent_memory::project_memory_file_for(cwd, home)
}

/// The budget from the environment (`ZEROTH_MEMORY_MAX_BYTES`).
fn memory_budget() -> usize {
    zeroth::agent_memory::memory_budget(std::env::var("ZEROTH_MEMORY_MAX_BYTES").ok().as_deref())
}

/// Read one memory file, capped to `budget`; `None` when the file is absent,
/// empty, unreadable, or memory is disabled. Best-effort like every read here
/// — a broken file never blocks a session.
fn read_memory(path: Option<&Path>, budget: usize) -> Option<String> {
    if budget == 0 {
        return None;
    }
    let text = std::fs::read_to_string(path?).ok()?;
    // 保留头尾：最新条目在文件末尾，只砍头部会先丢掉它们；截断处正文里有标记。
    let capped = zeroth::agent_memory::capped_for_context(&text, budget);
    (!capped.trim().is_empty()).then_some(capped)
}

/// 两个文件都在各自预算内（共两份，所以是每份预算的两倍）时内联；超过则只给路径索引。
/// 阈值跟随预算，`ZEROTH_MEMORY_MAX_BYTES` 才诚实：调大预算不能反而把文件挤出上下文。
fn memory_inline_threshold(budget: usize) -> usize {
    budget.saturating_mul(2)
}

/// Load the rendered memory section for `cwd` — the project file and the user
/// file, project first (`zeroth::agent_memory::memory_sections`). `None` when
/// neither says anything, so a session with no memory sends no section.
///
/// Load memory on demand: inline when compact, or emit a short path index
/// when larger than [`memory_inline_threshold`] so the model reads it with
/// `read` only when relevant.
pub(crate) fn load_memory_on_demand(cwd: &Path) -> Option<String> {
    let home = zeroth_model::paths::home_dir();
    let config_home = config_home();
    let budget = memory_budget();
    let full = load_memory_in(cwd, home.as_deref(), config_home.as_deref(), budget)?;
    if full.len() <= memory_inline_threshold(budget) {
        return Some(full);
    }
    let project = project_memory_file_at(cwd, home.as_deref());
    let user = user_memory_file_in(config_home.as_deref());
    let mut lines = vec![
        "# Agent memory (load on demand)\nUse the `read` tool on these memory files when past decisions or preferences matter:".to_string(),
    ];
    for (label, path_opt) in [("project", project.as_deref()), ("user", user.as_deref())] {
        if let Some(path) = path_opt
            && let Some(text) = read_memory(Some(path), budget)
        {
            lines.push(format!(
                "- {label}: {} ({} bytes)",
                path.display(),
                text.len()
            ));
        }
    }
    Some(lines.join("\n"))
}

/// [`load_memory`] against explicit paths and budget — the pure-ish core the
/// tests drive.
fn load_memory_in(
    cwd: &Path,
    home: Option<&Path>,
    config_home: Option<&Path>,
    budget: usize,
) -> Option<String> {
    use zeroth::agent_memory::{Scope, memory_section, memory_sections};
    let project = project_memory_file_at(cwd, home);
    let user = user_memory_file_in(config_home);
    let project_section = read_memory(project.as_deref(), budget)
        .zip(project.as_deref())
        .and_then(|(text, path)| memory_section(Scope::Project, path, &text));
    let user_section = read_memory(user.as_deref(), budget)
        .zip(user.as_deref())
        .and_then(|(text, path)| memory_section(Scope::User, path, &text));
    let joined = memory_sections(&[project_section, user_section]);
    (!joined.trim().is_empty()).then_some(joined)
}

/// Append one `/remember` entry to `scope`'s file — the project file when the
/// session is in a repository, else the user file — creating the skeleton on
/// the first write. Returns the path written, or the reason nothing was.
///
/// The entry passed [`zeroth::agent_memory::check_entry`] already (the pure
/// command path refused it otherwise). Best-effort: a write failure is a red
/// toast, never a crash.
pub(crate) fn remember(
    cwd: &Path,
    scope: Option<zeroth::agent_memory::Scope>,
    entry: &str,
) -> Result<(PathBuf, Option<String>), String> {
    let home = zeroth_model::paths::home_dir();
    remember_in(
        cwd,
        home.as_deref(),
        config_home().as_deref(),
        memory_budget(),
        scope,
        entry,
    )
}

/// [`remember`] against explicit paths and budget — the seam-reduced form the
/// tests drive.
fn remember_in(
    cwd: &Path,
    home: Option<&Path>,
    config_home: Option<&Path>,
    budget: usize,
    scope: Option<zeroth::agent_memory::Scope>,
    entry: &str,
) -> Result<(PathBuf, Option<String>), String> {
    use zeroth::agent_memory::{
        Scope, append_entry, backup_before_compaction, check_entry, fit_budget, write_atomic,
    };
    let entry = check_entry(entry).map_err(|refusal| refusal.reason().to_string())?;
    // The scope: an explicit `--global` (User) wins; otherwise the project
    // file when there is one, else the user file (launched in `~` or outside a
    // repo). This is the "`/remember` in `~` writes the user file" rule.
    let scope = match scope {
        Some(scope) => scope,
        None if project_memory_file_at(cwd, home).is_some() => Scope::Project,
        None => Scope::User,
    };
    let path = match scope {
        Scope::Project => project_memory_file_at(cwd, home)
            .ok_or_else(|| zeroth::i18n::tui::memory_not_in_project().to_string())?,
        Scope::User => user_memory_file_in(config_home)
            .ok_or_else(|| zeroth::i18n::tui::memory_no_config_home().to_string())?,
    };
    // The project file's title names its root, not the cwd it was written from
    // (`repo/src` and `repo` share one file).
    let subject = match scope {
        Scope::Project => path.parent().and_then(Path::parent).map_or_else(
            || cwd.display().to_string(),
            |root| root.display().to_string(),
        ),
        Scope::User => String::new(),
    };
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let section = scope.free_form_section();
    let updated = append_entry(&existing, scope, &subject, section, entry);
    // 与 `remember` 工具同一套：越过触发线就压缩而不是拒绝，并把压缩前的文件留作备份。
    let fitted = fit_budget(&updated, scope, &subject, budget);
    // 压缩只能靠丢“更老”的事腾地方：如果刚写的这条都没活下来，
    // 就拒绝写入，而不是一边丢掉刚说的话一边报告成功。
    if budget != 0 && (fitted.text.len() > budget || !fitted.text.contains(entry.trim())) {
        return Err(zeroth::i18n::tui::memory_full().to_string());
    }
    let note = if fitted.dropped > 0 {
        let backup = backup_before_compaction(&path, &existing)
            .ok()
            .map(|backup| backup.display().to_string());
        Some(zeroth::i18n::tui::memory_compacted(
            fitted.dropped,
            backup.as_deref(),
        ))
    } else {
        None
    };
    write_atomic(&path, &fitted.text).map_err(|error| error.to_string())?;
    Ok((path, note))
}

/// Write `config.json` whole, creating the config home first. Best-effort — a
/// write failure is swallowed (like the session recorder) so it can never
/// kill the TUI; a `None` path (no config home) no-ops. See `docs/providers/llm.md`.
fn write_settings(path: Option<&Path>, settings: &Settings) {
    let Some(path) = path else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, settings.to_json());
}

/// The `/model` selection a session in `project` (the cwd, as `config.json`
/// keys it) starts with — the directory's own entry, or, launched in for the
/// first time, the last selection made anywhere, **pinned** as the
/// directory's own right here (`Settings::adopt`, the file written only when
/// that changed) so a later switch elsewhere never moves it. `None` when
/// nothing was ever chosen. See `docs/state/per-directory-state.md`.
pub(crate) fn adopt_selection(path: Option<&Path>, project: &str) -> Option<ModelSelection> {
    let mut saved = load_settings(path);
    if saved.adopt(project) {
        write_settings(path, &saved);
    }
    saved.project(project).cloned()
}

/// Persist a `/model` choice made in `project` — the pair plus the model's
/// reasoning state, so the Ctrl+T cycle needs no refetch next run
/// (`docs/providers/reasoning.md`), its image-input support, so the attachment gate
/// needs no re-probe (`docs/tools/tools.md`), and its context window
/// (`docs/architecture/compact.md`) — as the directory's entry **and** the last selection
/// made anywhere. A read-modify-write ([`save_permissions`]' pattern): the
/// file is re-read first, so entries other directories wrote meanwhile
/// survive. Best-effort like every write here.
pub(crate) fn save_selection(path: Option<&Path>, project: &str, selection: &ModelSelection) {
    let Some(path) = path else {
        return;
    };
    let mut saved = load_settings(Some(path));
    saved.record(project, selection);
    write_settings(Some(path), &saved);
}

/// Persist what Ctrl+T or the capability probe learned about the model
/// `project` already records (`Settings::record_capabilities` — the entry is
/// touched only when it names that same pair, so an env-overridden selection
/// never writes back: env always wins, never sticks). The same
/// read-modify-write as [`save_selection`].
pub(crate) fn save_capabilities(path: Option<&Path>, project: &str, selection: &ModelSelection) {
    let Some(path) = path else {
        return;
    };
    let mut saved = load_settings(Some(path));
    if saved.record_capabilities(project, selection) {
        write_settings(Some(path), &saved);
    }
}

/// The [`ThinkingSettings`] blob recording a *definitively known* reasoning
/// state — a real state, or the "no thinking" marker for a model whose record
/// said so (so startup doesn't re-probe it). Use only when the support is
/// known; an unknown (probe pending/failed) should persist `None` instead.
pub(crate) fn thinking_settings_of(
    thinking: Option<&(ReasoningSupport, Option<ThinkingMode>)>,
) -> ThinkingSettings {
    match thinking {
        Some((support, mode)) => ThinkingSettings::from_selection(support, *mode),
        None => ThinkingSettings::unsupported(),
    }
}

/// Does this session ask before a `write`/`edit`/`bash` runs? On by default;
/// disabled by a falsy `ZEROTH_PERMISSIONS` (`0`/`false`/`no`/`off`), which
/// starts the session with no gate so every tool runs unasked — the pre-feature
/// behaviour. See `docs/state/permissions.md`.
pub(crate) fn permissions_enabled() -> bool {
    env_flag("ZEROTH_PERMISSIONS")
}

/// The mode `ZEROTH_PERMISSION_MODE` seeds this run with — outranking the
/// project's saved mode, never saved (`permission::mode_by_env` decides,
/// `docs/state/permissions.md`).
pub(crate) fn permission_mode_seed() -> Option<PermissionMode> {
    let value = std::env::var("ZEROTH_PERMISSION_MODE").ok();
    zeroth::permission::mode_by_env(value.as_deref())
}

/// A feature toggle read from the environment: **on** unless `name` is set to
/// one of `0`/`false`/`no`/`off` (case- and whitespace-insensitive). The one
/// grammar every `ZEROTH_*` on/off flag uses.
fn env_flag(name: &str) -> bool {
    match std::env::var(name) {
        Ok(v) => !matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "no" | "off"
        ),
        Err(_) => true,
    }
}

/// An **explicitly set** `ZEROTH_*` on/off flag, or `None` when the
/// variable is absent. The `/settings` seed needs the distinction [`env_flag`]
/// erases: an unset variable must leave the saved value alone, where a set one
/// overrides it for this run. See `docs/state/settings.md`.
fn env_flag_set(name: &str) -> Option<bool> {
    std::env::var(name).ok().map(|v| {
        !matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "no" | "off"
        )
    })
}

// ===== the `/settings` menu's persisted knobs (docs/state/settings.md) =====

/// The `/settings` file path (`{config_home}/settings.json`) — its own file
/// beside `config.json` (the `/model` selections) and `permissions.json` (the
/// per-project rules), so one feature's write can never clobber another's;
/// like both of those it is keyed by working directory inside
/// (`docs/state/per-directory-state.md`). `None` when there's no config home;
/// persistence is then disabled.
pub(crate) fn settings_json_path() -> Option<PathBuf> {
    config_home().map(|dir| dir.join("settings.json"))
}

/// The per-project skill on/off file — `{config_home}/skills.json`
/// (`docs/tools/skills.md`). `None` (no config home) disables persistence: the
/// session's toggles still work, they just don't survive a restart.
pub(crate) fn skills_json_path() -> Option<PathBuf> {
    config_home().map(|dir| dir.join("skills.json"))
}

/// The secrets file — `{config_home}/secrets.json`, per **user** like the
/// `.env` key store (a credential belongs to the person, not the directory)
/// and written owner-only (`docs/state/secrets.md`). `None` (no config home)
/// disables persistence: the page still works for the session.
pub(crate) fn secrets_json_path() -> Option<PathBuf> {
    config_home().map(|dir| dir.join(zeroth::secrets::SECRETS_FILE_NAME))
}

/// The spinner-style file — `{config_home}/spinner.json`, its own file like
/// `spinner.json` (one file per feature that owns it, `docs/ui/spinner.md`) and
/// keyed by working directory the same way. `None` (no config home) disables
/// persistence: the `/spinner` switch still works, it just doesn't survive a
/// restart.
pub(crate) fn spinner_json_path() -> Option<PathBuf> {
    config_home().map(|dir| dir.join("spinner.json"))
}

/// Read one look's file whole — every directory's entry over the last choice
/// (`app::LookFile`). Best-effort like [`load_permissions`]: an absent,
/// unreadable or corrupt file reads as nothing chosen, and the session keeps
/// the catalog's default rather than failing startup.
fn load_look_file<T: Look>(path: Option<&Path>) -> LookFile<T> {
    path.and_then(|p| std::fs::read_to_string(p).ok())
        .map(|text| LookFile::parse(&text))
        .unwrap_or_default()
}

/// Write a look's file whole, creating the config home first. Best-effort
/// like [`save_settings`] — a read-only home must never kill the TUI.
fn write_look_file<T: Look>(path: &Path, file: &LookFile<T>) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, file.to_json());
}

/// The look (a spinner style, a theme) a session in `project` (the cwd, as
/// the file keys it) starts with — the directory's own entry, or, launched
/// in for the first time, the last choice made anywhere, **pinned** as the
/// directory's own right here (`LookFile::adopt`, the file written only when
/// that changed) so a later choice elsewhere never moves it — the
/// [`adopt_selection`] rule. `None` when nothing was ever chosen: the
/// catalog's default. See `docs/state/per-directory-state.md`.
pub(crate) fn adopt_look<T: Look>(path: Option<&Path>, project: &str) -> Option<T> {
    let mut file = load_look_file::<T>(path);
    if file.adopt(project)
        && let Some(path) = path
    {
        write_look_file(path, &file);
    }
    file.choice_for(project)
}

/// Persist a look chosen in `project` as the directory's entry **and** the
/// last choice made anywhere. A read-modify-write ([`save_selection`]'s
/// pattern): the file is re-read first, so entries other directories wrote
/// meanwhile survive. Best-effort like every write here, and a `None` path
/// (no config home) no-ops.
pub(crate) fn save_look<T: Look>(path: Option<&Path>, project: &str, look: T) {
    let Some(path) = path else {
        return;
    };
    let mut file = load_look_file::<T>(Some(path));
    file.record(project, look);
    write_look_file(path, &file);
}

/// The colour-theme file — `{config_home}/theme.json`, its own file like
/// `spinner.json` (one file per feature that owns it,
/// `docs/ui/theme.md`). `None` (no config home) disables persistence: the
/// `/theme` switch still works, it just doesn't survive a restart.
pub(crate) fn theme_json_path() -> Option<PathBuf> {
    config_home().map(|dir| dir.join("theme.json"))
}

/// A trimmed, non-empty environment value, or `None` — the shape every
/// override reader in this module keeps.
fn nonempty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// The update-check file — `{config_home}/update.json`, its own per-user
/// file (`docs/ops/update.md`).
pub(crate) fn update_json_path() -> Option<PathBuf> {
    config_home().map(|dir| dir.join(zeroth::update::UPDATE_FILE_NAME))
}

/// Early-access release caches never affect the user's global on/off switch.
pub(crate) fn update_cache_path(channel: zeroth::update::UpdateChannel) -> Option<PathBuf> {
    config_home().map(|dir| dir.join(channel.cache_filename()))
}

pub(crate) fn update_channel() -> Result<zeroth::update::UpdateChannel, &'static str> {
    zeroth::update::UpdateChannel::resolve(
        env!("CARGO_PKG_VERSION"),
        nonempty_env(zeroth::update::CHANNEL_ENV).as_deref(),
    )
}

pub(crate) fn update_api_base() -> Option<String> {
    nonempty_env(zeroth::update::API_BASE_ENV)
}

/// Read `update.json`. Best-effort like [`load_theme`]: an absent,
/// unreadable or corrupt file reads as the defaults (on, nothing known yet).
pub(crate) fn load_update_file(path: Option<&Path>) -> zeroth::update::UpdateFile {
    path.and_then(|p| std::fs::read_to_string(p).ok())
        .map(|text| zeroth::update::UpdateFile::parse(&text))
        .unwrap_or_default()
}

/// Change `update.json` through `edit`, as a **read-modify-write** over the
/// file itself — a read-modify-write: every writer (the check's
/// day, the version it found, the notice's day, the `/settings` toggle) goes
/// through here on the loop thread, a failed write is swallowed, and a
/// `None` path edits nothing.
pub(crate) fn update_update_file(
    path: Option<&Path>,
    edit: impl FnOnce(&mut zeroth::update::UpdateFile),
) -> zeroth::update::UpdateFile {
    let before = load_update_file(path);
    let mut file = before.clone();
    edit(&mut file);
    if let Some(path) = path
        && file != before
    {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(path, file.to_json());
    }
    file
}

/// The repository whose releases the check reads: `ZEROTH_UPDATE_URL`
/// when set and non-empty (a fork, the smoke suite's stand-in server), else
/// the manifest's own (`update::DEFAULT_REPO_URL`).
pub(crate) fn update_repo_url() -> String {
    std::env::var(zeroth::update::REPO_URL_ENV)
        .ok()
        .map(|url| url.trim().to_string())
        .filter(|url| !url.is_empty())
        .unwrap_or_else(|| zeroth::update::DEFAULT_REPO_URL.to_string())
}

/// Whether the environment **forbids** the update check this run — a falsy
/// `ZEROTH_UPDATE_CHECK`. A forbidding environment:
/// the `/settings` row reports itself unavailable, so a "send nothing"
/// stated in the environment cannot be cycled around from inside the app.
pub(crate) fn update_check_forbidden_by_env() -> bool {
    let value = std::env::var(zeroth::update::UPDATE_ENV).ok();
    zeroth::update::enabled_by_env(value.as_deref()) == Some(false)
}

/// The spinner-tips file — `{config_home}/tips.json`, its own per-user file
/// like `update.json`: the **Show tips** switch and where the walk through
/// the catalog left off (`docs/ui/tips.md`).
pub(crate) fn tips_json_path() -> Option<PathBuf> {
    config_home().map(|dir| dir.join(zeroth::tips::TIPS_FILE_NAME))
}

/// Read `tips.json`. Best-effort like [`load_update_file`]: an absent,
/// unreadable or corrupt file reads as the defaults (on, from the first tip).
pub(crate) fn load_tips_file(path: Option<&Path>) -> zeroth::tips::TipsFile {
    path.and_then(|p| std::fs::read_to_string(p).ok())
        .map(|text| zeroth::tips::TipsFile::parse(&text))
        .unwrap_or_default()
}

/// Change `tips.json` through `edit`, as a **read-modify-write** over the
/// file itself — [`update_update_file`]'s twin — so the loop's cursor write
/// never clobbers a switch another session just flipped, and the other way
/// round. A failed write is swallowed (a read-only home must never kill the
/// TUI), an unchanged file is not rewritten, and a `None` path edits nothing.
pub(crate) fn update_tips_file(
    path: Option<&Path>,
    edit: impl FnOnce(&mut zeroth::tips::TipsFile),
) -> zeroth::tips::TipsFile {
    let before = load_tips_file(path);
    let mut file = before.clone();
    edit(&mut file);
    if let Some(path) = path
        && file != before
    {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(path, file.to_json());
    }
    file
}

/// Read the saved theme. Best-effort like [`load_spinner`] — an absent,
/// unreadable, or corrupt file reads as `None` and the session keeps the
/// default theme rather than failing startup.
pub(crate) fn load_theme(path: Option<&Path>) -> Option<zeroth::app::Theme> {
    path.and_then(|p| std::fs::read_to_string(p).ok())
        .as_deref()
        .and_then(zeroth::app::parse_theme_file)
}

/// Persist the chosen theme. Best-effort like [`save_spinner`] — a
/// read-only home must never kill the TUI — and a `None` path no-ops.
pub(crate) fn save_theme(path: Option<&Path>, theme: zeroth::app::Theme) {
    let Some(path) = path else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, zeroth::app::theme_file_json(theme));
}

/// Read the skill on/off file. Best-effort like [`load_permissions`] — a
/// corrupt file reads as "nothing disabled" rather than costing the session
/// its skills.
pub(crate) fn load_skills_file(path: Option<&Path>) -> zeroth::skills::SkillsFile {
    path.and_then(|p| std::fs::read_to_string(p).ok())
        .map(|text| zeroth::skills::SkillsFile::parse(&text))
        .unwrap_or_default()
}

/// Persist this project's turned-off skills. A read-modify-write — the file is
/// re-read first, so entries other projects wrote meanwhile survive — and
/// best-effort like [`save_permissions`]: a write failure is swallowed, since
/// a read-only home must never kill the TUI.
pub(crate) fn save_skills_file(
    path: Option<&Path>,
    project: &str,
    disabled: &std::collections::BTreeSet<String>,
) {
    let Some(path) = path else {
        return;
    };
    let mut file = load_skills_file(Some(path));
    file.record(project, disabled);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, file.to_json());
}

/// The `settings.json` file **as it holds them** — every directory's entry
/// over the seed, no environment merged in (`settings::SettingsFile`,
/// `docs/state/per-directory-state.md`). The caller picks the cwd's entry
/// (`SettingsFile::settings_for`) and merges the overrides over that
/// ([`apply_setting_overrides`]). An absent, unreadable or corrupt file yields
/// the defaults (`load_settings`'s posture — never block startup).
pub(crate) fn load_settings_file(path: Option<&Path>) -> SettingsFile {
    path.and_then(|p| std::fs::read_to_string(p).ok())
        .map(|text| SettingsFile::parse(&text))
        .unwrap_or_default()
}

/// The saved knobs with the `ZEROTH_*` overrides applied on top — the
/// app's standing precedence rule: **the environment wins**, per setting, and
/// only when it is actually set. This is what the session *runs* with;
/// [`load_saved_settings`]'s blob is what it *writes back* to.
pub(crate) fn apply_setting_overrides(mut settings: SessionSettings) -> SessionSettings {
    // `ZEROTH_SHOW_THINKING` names the *shown* side; the row is its
    // inverse (docs/ui/thinking-stream.md).
    if let Some(show) = env_flag_set("ZEROTH_SHOW_THINKING") {
        settings.hide_thinking = !show;
    }
    if let Some(on) = env_flag_set("ZEROTH_TOOLS") {
        settings.tools = on;
    }
    // The **Verbose output** row: every tool call its own cell for the run
    // (docs/ui/tool-groups.md) — the smoke suite exports it so its phases keep
    // the per-call cells they assert on.
    if let Some(on) = env_flag_set("ZEROTH_VERBOSE") {
        settings.verbose = on;
    }
    // `ZEROTH_HOOKS` seeds the **Hooks** row the way `ZEROTH_TOOLS`
    // seeds Tools — an override for this run, never saved (docs/tools/hooks.md).
    // It used to be ANDed over the row instead, which could only ever turn
    // hooks *off*; with the row off by default it has to turn them on too.
    if let Some(on) = env_flag_set("ZEROTH_HOOKS") {
        settings.hooks = on;
    }
    // Checkpoints keep their own (identical) pure predicate, so the one
    // grammar stays in the module that owns the feature.
    if let Ok(value) = std::env::var("ZEROTH_CHECKPOINTS") {
        settings.checkpoints = zeroth::checkpoint::enabled_by_env(Some(&value));
    }
    // The project-doc knob's env form is a byte budget, whose documented off
    // switch is `0` (docs/state/project-doc.md).
    if let Some(budget) = std::env::var("ZEROTH_PROJECT_DOC_MAX_BYTES")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
    {
        settings.project_docs = budget > 0;
    }
    if let Some(on) = env_flag_set("ZEROTH_SKILLS") {
        settings.skills = on;
    }
    if let Some(t) = temperature() {
        settings.temperature = Some(t);
    }
    // The Ask timeout row: `ZEROTH_ASK_TIMEOUT_SECS` seeds it for the
    // run, `0` meaning never — a wait the menu doesn't list still reads whole
    // (`1m 30s`), which is how the smoke suite sits one out (docs/tools/ask.md).
    if let Some(secs) = std::env::var("ZEROTH_ASK_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
    {
        settings.ask_timeout_secs = secs;
    }
    // The Show tips row: `ZEROTH_TIPS` seeds it for the run over the
    // value `tips.json` supplied, the `ZEROTH_TOOLS` grammar — not a
    // privacy switch, so it never withdraws the row (`docs/ui/tips.md`).
    if let Some(on) = env_flag_set(zeroth::tips::TIPS_ENV) {
        settings.tips = on;
    }
    settings
}

/// Persist one cycled `/settings` knob for `project` (the cwd, as the file
/// keys it): a read-modify-write over the file itself — re-read, the
/// directory's entry (else the seed) taking only `key`'s value from the
/// `live` blob (`SettingsFile::record_value`), written back — so an
/// `ZEROTH_*` override merged in at startup never sticks and entries
/// other directories wrote meanwhile survive. Best-effort like
/// [`save_permissions`]: a write failure is swallowed (a read-only home must
/// never kill the TUI) and a `None` path (no config home) no-ops. See
/// `docs/state/settings.md`, `docs/state/per-directory-state.md`.
pub(crate) fn save_setting(
    path: Option<&Path>,
    project: &str,
    key: SettingKey,
    live: &SessionSettings,
) {
    let Some(path) = path else {
        return;
    };
    let mut file = load_settings_file(Some(path));
    file.record_value(project, key, live);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, file.to_json());
}

/// The dummy's pre-stream pause, so the status indicator is visibly working
/// before the first chunk: [`stream::STARTUP_DELAY`] unless
/// `ZEROTH_STARTUP_DELAY_MS` overrides it (the smoke test runs with a short
/// delay; one phase uses a longer one). A real backend's own first-token
/// latency replaces it.
pub(crate) fn startup_delay() -> Duration {
    std::env::var("ZEROTH_STARTUP_DELAY_MS")
        .ok()
        .and_then(|ms| ms.parse::<u64>().ok())
        .map_or(stream::STARTUP_DELAY, Duration::from_millis)
}

/// The dummy's pause after every streamed piece of reply text:
/// [`stream::CHUNK_DELAY`] unless `ZEROTH_CHUNK_DELAY_MS` overrides it —
/// the startup delay's twin, and how the offline backend mimics a model
/// streaming a few tokens a second (`docs/ui/slow-stream.md`; the smoke suite's
/// slow-stream phase drives the inline pipeline at that pace).
pub(crate) fn chunk_delay() -> Duration {
    std::env::var("ZEROTH_CHUNK_DELAY_MS")
        .ok()
        .and_then(|ms| ms.parse::<u64>().ok())
        .map_or(stream::CHUNK_DELAY, Duration::from_millis)
}

/// The sampling temperature every request carries (`ZEROTH_TEMPERATURE`),
/// or `None` to leave it to the provider's default.
pub(crate) fn temperature() -> Option<f32> {
    std::env::var("ZEROTH_TEMPERATURE")
        .ok()
        .and_then(|t| t.trim().parse::<f32>().ok())
}

/// `ZEROTH_STALL_MS` selects a test-only backend that ignores the cancel
/// for N ms — modelling a real network backend wedged in a blocking read
/// during the pre-first-token pause — so `scripts/smoke.sh` can prove an Esc
/// interrupt stays responsive even then. Never used in normal operation (it
/// preempts the real/dummy backend only when the env var is set). See
/// `docs/input/interrupt.md`.
pub(crate) fn stall_ms() -> Option<u64> {
    std::env::var("ZEROTH_STALL_MS")
        .ok()
        .and_then(|ms| ms.parse::<u64>().ok())
}

/// `ZEROTH_CONTEXT_WINDOW`: the model's context window, overriding
/// whatever the provider reports (and the only way to get a footer gauge on
/// the dummy). Zero — a window that would divide by nothing — is ignored. See
/// `docs/architecture/compact.md`.
pub(crate) fn context_window_override() -> Option<u64> {
    std::env::var("ZEROTH_CONTEXT_WINDOW")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .filter(|&w| w > 0)
}

/// The real backend's system prompt: the "Zeroth" persona
/// (`prompts/zeroth.md`) unless `ZEROTH_SYSTEM_PROMPT` overrides it
/// (an empty value sends no system prompt at all — `with_system_prompt` drops
/// blanks). Either way we fold in the runtime environment — date, os, user,
/// cwd — so the agent has context awareness (`docs/architecture/environment.md`).
/// Resolved once at startup, so
/// every backend the loop rebuilds (a `/model` switch, a Ctrl+T thinking
/// change, the capability probe) inherits it by clone.
pub(crate) fn system_prompt(cwd: &Path) -> Option<String> {
    std::env::var("ZEROTH_SYSTEM_PROMPT")
        .ok()
        .or_else(|| Some(DEFAULT_SYSTEM_PROMPT.to_string()))
        .map(|base| {
            let base = append_user_prompt_note(base, config_home().as_deref());
            llm::backend::augment_with_environment(
                &base,
                &local_date(),
                &os_context(),
                &user_context(),
                &cwd.display().to_string(),
            )
        })
}

/// Optional per-user note (`~/.zeroth/USER.md`, or `$ZEROTH_CONFIG_DIR/USER.md`)
/// appended to a non-empty system prompt so local developer/personal context
/// stays out of the shared binary and repo.
fn append_user_prompt_note(base: String, home: Option<&Path>) -> String {
    const MAX_USER_NOTE_BYTES: usize = 16 * 1024;
    if base.trim().is_empty() {
        return base;
    }
    let Some(home) = home else {
        return base;
    };
    let Ok(raw) = std::fs::read_to_string(home.join("USER.md")) else {
        return base;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return base;
    }
    let note = if trimmed.len() > MAX_USER_NOTE_BYTES {
        let mut end = MAX_USER_NOTE_BYTES;
        while !trimmed.is_char_boundary(end) {
            end -= 1;
        }
        &trimmed[..end]
    } else {
        trimmed
    };
    format!("{base}\n\n{note}")
}

/// The runtime environment without the persona, for custom subagent bodies.
/// Uses the same renderer as [`system_prompt`].
pub(crate) fn prompt_context(cwd: &Path) -> Option<String> {
    Some(llm::backend::render_environment(
        &local_date(),
        &os_context(),
        &user_context(),
        &cwd.display().to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeroth::agent_memory::MEMORY_MAX_BYTES as MEMORY_MAX;

    #[test]
    fn logout_masks_specific_and_generic_credentials_and_login_restores_resolution() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".env");
        std::fs::write(&path, "OPENROUTER_API_KEY=old\nZEROTH_API_KEY=generic\n").unwrap();
        let text = EnvFile::disconnect(&path, "openrouter", "OPENROUTER_API_KEY", &[]).unwrap();
        let providers = ProvidersFile::builtin();
        assert_eq!(
            resolve_api_key(&providers, &EnvFile::parse(&text), "openrouter"),
            None
        );
        assert!(!is_configured(
            &providers,
            &EnvFile::parse(&text),
            "openrouter"
        ));
        let text = EnvFile::activate(&path, "openrouter", "OPENROUTER_API_KEY", "fresh").unwrap();
        assert_eq!(
            resolve_api_key(&providers, &EnvFile::parse(&text), "openrouter").as_deref(),
            Some("fresh")
        );
    }

    // ===== agent memory (docs/state/agent-memory.md) =====

    fn git_repo(root: &Path) -> PathBuf {
        let repo = root.join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        repo
    }

    #[test]
    fn in_a_repo_remember_writes_the_project_file_and_load_reads_it_back() {
        let root = tempfile::tempdir().unwrap();
        let repo = git_repo(root.path());
        let home = root.path().join("home");
        let cfg = root.path().join("cfg");

        let path = remember_in(
            &repo,
            Some(&home),
            Some(&cfg),
            MEMORY_MAX,
            None,
            "make test needs RUSTFLAGS",
        )
        .unwrap()
        .0;
        assert_eq!(path, repo.join(".zeroth/memory.md"), "the project file");
        let body = std::fs::read_to_string(&path).unwrap();
        assert!(body.starts_with("# Project memory — "), "{body}");
        assert!(body.contains("- [u] make test needs RUSTFLAGS"), "{body}");

        // The section names the file and carries the fact.
        let section = load_memory_in(&repo, Some(&home), Some(&cfg), MEMORY_MAX).unwrap();
        assert!(section.contains("project memory"));
        assert!(section.contains(".zeroth/memory.md"));
        assert!(section.contains("make test needs RUSTFLAGS"));
    }

    #[test]
    fn launched_in_home_only_the_user_file_is_read_and_written() {
        // Home is never a project (trust::is_project_root): in `~` there is no
        // project file even when `~` happens to contain a `.git`.
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        std::fs::create_dir_all(home.join(".git")).unwrap();
        let cfg = home.join(".zeroth");

        assert_eq!(project_memory_file_at(&home, Some(&home)), None);

        let path = remember_in(
            &home,
            Some(&home),
            Some(&cfg),
            MEMORY_MAX,
            None,
            "prefers diffs",
        )
        .unwrap()
        .0;
        assert_eq!(path, cfg.join("memory.md"), "the user file, not project");
        let body = std::fs::read_to_string(&path).unwrap();
        assert!(body.starts_with("# User memory"), "{body}");

        let section = load_memory_in(&home, Some(&home), Some(&cfg), MEMORY_MAX).unwrap();
        assert!(section.contains("the user's memory"), "{section}");
        assert!(!section.contains("project memory"), "{section}");
    }

    #[test]
    fn a_repo_under_home_keeps_its_own_project_file() {
        // The rule is `.git`, not "under home": ~/code/app writes its own file.
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let repo = home.join("code/app");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let cfg = home.join(".zeroth");

        let path = remember_in(
            &repo,
            Some(&home),
            Some(&cfg),
            MEMORY_MAX,
            None,
            "cargo build first",
        )
        .unwrap()
        .0;
        assert_eq!(path, repo.join(".zeroth/memory.md"));
    }

    #[test]
    fn global_writes_the_user_file_even_inside_a_repo() {
        let root = tempfile::tempdir().unwrap();
        let repo = git_repo(root.path());
        let home = root.path().join("home");
        let cfg = root.path().join("cfg");

        let path = remember_in(
            &repo,
            Some(&home),
            Some(&cfg),
            MEMORY_MAX,
            Some(zeroth::agent_memory::Scope::User),
            "terse answers",
        )
        .unwrap()
        .0;
        assert_eq!(path, cfg.join("memory.md"));
        assert!(
            !repo.join(".zeroth/memory.md").exists(),
            "project untouched"
        );
    }

    #[test]
    fn a_project_file_from_another_repo_is_never_loaded_here() {
        // Scope is structural: `repo_a/.zeroth/memory.md` must not appear when
        // the session is in `repo_b`.
        let root = tempfile::tempdir().unwrap();
        let a = root.path().join("a");
        let b = root.path().join("b");
        for repo in [&a, &b] {
            std::fs::create_dir_all(repo.join(".git")).unwrap();
        }
        let home = root.path().join("home");
        let cfg = root.path().join("cfg");
        remember_in(
            &a,
            Some(&home),
            Some(&cfg),
            MEMORY_MAX,
            None,
            "fact about a",
        )
        .unwrap();

        assert_eq!(
            load_memory_in(&b, Some(&home), Some(&cfg), MEMORY_MAX),
            None
        );
        let in_a = load_memory_in(&a, Some(&home), Some(&cfg), MEMORY_MAX).unwrap();
        assert!(in_a.contains("fact about a"));
    }

    #[test]
    fn the_project_and_user_files_join_project_first() {
        let root = tempfile::tempdir().unwrap();
        let repo = git_repo(root.path());
        let home = root.path().join("home");
        let cfg = root.path().join("cfg");
        remember_in(
            &repo,
            Some(&home),
            Some(&cfg),
            MEMORY_MAX,
            None,
            "project fact",
        )
        .unwrap();
        remember_in(
            &repo,
            Some(&home),
            Some(&cfg),
            MEMORY_MAX,
            Some(zeroth::agent_memory::Scope::User),
            "user fact",
        )
        .unwrap();

        let section = load_memory_in(&repo, Some(&home), Some(&cfg), MEMORY_MAX).unwrap();
        let project = section.find("project memory").unwrap();
        let user = section.find("the user's memory").unwrap();
        assert!(project < user, "project first: {section}");
    }

    #[test]
    fn a_remember_refusal_never_touches_the_file() {
        let root = tempfile::tempdir().unwrap();
        let repo = git_repo(root.path());
        let home = root.path().join("home");
        let cfg = root.path().join("cfg");

        let err = remember_in(
            &repo,
            Some(&home),
            Some(&cfg),
            MEMORY_MAX,
            None,
            "https://x.test",
        )
        .unwrap_err();
        assert!(err.contains("URL"), "{err}");
        assert!(!repo.join(".zeroth/memory.md").exists());
    }

    #[test]
    fn a_full_file_compacts_keeps_the_new_entry_and_saves_a_backup() {
        let root = tempfile::tempdir().unwrap();
        let repo = git_repo(root.path());
        let home = root.path().join("home");
        let cfg = root.path().join("cfg");
        // 预算刚好放骨架加一条：第二条会越界。
        remember_in(&repo, Some(&home), Some(&cfg), 480, None, &"a".repeat(150)).unwrap();
        let (_, note) = remember_in(&repo, Some(&home), Some(&cfg), 480, None, &"b".repeat(150))
            .expect("the write compacts instead of refusing");
        let note = note.expect("compaction reports what it dropped");
        assert!(
            note.contains("最老条目") || note.contains("oldest"),
            "{note}"
        );
        let path = repo.join(".zeroth/memory.md");
        let body = std::fs::read_to_string(&path).unwrap();
        assert!(body.len() <= 480, "{}", body.len());
        assert!(body.contains(&"b".repeat(150)), "新条目已写入");
        assert!(!body.contains(&"a".repeat(150)), "最老条目让出了空间");
        let backup = std::fs::read_to_string(repo.join(".zeroth/memory.md.bak")).unwrap();
        assert!(backup.contains(&"a".repeat(150)), "旧文件已备份");
    }

    #[test]
    fn a_zero_budget_disables_memory_entirely() {
        let root = tempfile::tempdir().unwrap();
        let repo = git_repo(root.path());
        let home = root.path().join("home");
        let cfg = root.path().join("cfg");
        remember_in(&repo, Some(&home), Some(&cfg), MEMORY_MAX, None, "fact").unwrap();
        assert_eq!(
            load_memory_in(&repo, Some(&home), Some(&cfg), 0),
            None,
            "budget 0 reads nothing"
        );
    }

    #[test]
    fn reading_caps_at_the_budget_on_a_char_boundary() {
        let root = tempfile::tempdir().unwrap();
        let repo = git_repo(root.path());
        let home = root.path().join("home");
        let cfg = root.path().join("cfg");
        // Write a file over the cap directly, then read it under a small budget.
        let path = repo.join(".zeroth/memory.md");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            format!(
                "# Project memory

- {}\n",
                "😀".repeat(100)
            ),
        )
        .unwrap();
        let section = load_memory_in(&repo, Some(&home), Some(&cfg), 60).unwrap();
        assert!(
            section.contains("memory truncated for context"),
            "截断处有标记：{section}"
        );
        assert!(
            section.len() <= 60 + zeroth::agent_memory::TRUNCATION_NOTE.len() + 300,
            "正文已被截断：{}",
            section.len()
        );
    }

    #[test]
    fn append_user_prompt_note_reads_user_md_without_affecting_missing_home() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            append_user_prompt_note("base".into(), Some(dir.path())),
            "base"
        );
        std::fs::write(dir.path().join("USER.md"), "  Developer: BlackCat  \n").unwrap();
        assert_eq!(
            append_user_prompt_note("base".into(), Some(dir.path())),
            "base\n\nDeveloper: BlackCat"
        );
        assert_eq!(
            append_user_prompt_note("   ".into(), Some(dir.path())),
            "   "
        );
    }
}
