//! Startup-time lookups: provider tables, the key store, remembered model
//! choices, `/settings` values, look-and-feel files, permission rules, and
//! the paths all of them live at.
//!
//! Nothing here holds session state. Each function resolves a path, reads a
//! file, and layers the real process environment on top, following dotenv's
//! precedence: a process variable beats a stored one, and an empty value is
//! treated as absent ([`resolve_env`]). That statelessness is what lets the
//! event loop call any of these at any time.
//!
//! File formats themselves (`ProvidersFile`, `EnvFile`, `Settings`,
//! `PermissionsFile`, …) are pure and live in the `zeroth` library; this
//! module only owns the I/O and the environment. Writes are best-effort —
//! a read-only home must never take the UI down.
//!
//! Related docs: `docs/providers/llm.md`, `docs/state/permissions.md`,
//! `docs/state/checkpoint.md`.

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

// ===== providers and model configuration =====

/// Whether `ZEROTH_DUMMY` forces the offline backend regardless of a stored
/// key. `smoke.sh` leaves it unset (so its phases get the dummy anyway when no
/// key is present); a developer can set it to test the demo side by side with
/// a real account. See `docs/providers/llm.md`.
pub(crate) fn dummy_forced() -> bool {
    std::env::var("ZEROTH_DUMMY")
        .ok()
        .is_some_and(|raw| truthy_word(&raw))
}

/// The user's provider file: `{config_home}/providers.toml`, sitting beside
/// the `.env` its keys go to (`docs/providers/user-providers.md`). With no
/// config home there is no file — only the built-in table.
pub(crate) fn user_providers_path() -> Option<PathBuf> {
    config_home().map(|dir| dir.join("providers.toml"))
}

/// Read the provider table and report whatever was wrong with its file.
///
/// `ZEROTH_PROVIDERS_FILE` points at a **stand-alone** file: its providers
/// only, no built-ins mixed in — the hermetic mode the smoke suite relies on.
/// Otherwise the built-ins are read first and the user's
/// [`user_providers_path`] is layered over them: unknown ids are added, known
/// ones patched. Having no user file is ordinary and produces no issue.
///
/// `in_use` is the provider of a running session. If a re-read can't define it
/// any more, the old definition is kept (`ProvidersFile::with_user_layer`).
///
/// The working directory is deliberately never consulted (`./providers.toml`
/// is not read): it may be an untrusted checkout, and a provider block there
/// could redirect a stored key to another host before the first frame — the
/// startup capability probe lists models without asking. That is exactly what
/// the startup review guards against (`docs/state/project-config.md`).
///
/// Each issue row starts with the `~`-relative file name so the toast can say
/// where it came from (`docs/providers/user-providers.md`).
///
/// # Errors
/// The file cannot be used at all — unreadable, invalid TOML, or no provider
/// table — with the file name in front. Callers substitute their own fallback:
/// [`startup_providers`] at launch, the current table on a re-read.
pub(crate) fn load_providers(
    home: Option<&Path>,
    in_use: Option<(&str, &Provider)>,
) -> Result<(ProvidersFile, Vec<String>), String> {
    let override_path = std::env::var_os("ZEROTH_PROVIDERS_FILE").filter(|p| !p.is_empty());
    let stand_alone = override_path.is_some();
    let Some(path) = override_path
        .map(PathBuf::from)
        .or_else(user_providers_path)
    else {
        // No config home means no user layer: the built-ins alone.
        return ProvidersFile::with_user_layer("", in_use);
    };
    let shown = ui::display_cwd(&path, home);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        // Missing is the usual state. If the user did point at a file, though,
        // a missing one is still an error worth reporting.
        Err(err) if err.kind() == io::ErrorKind::NotFound && !stand_alone => String::new(),
        Err(err) => {
            return Err(zeroth::i18n::tui::providers_file_error(
                &shown,
                &err.to_string(),
            ));
        }
    };
    let parsed = if stand_alone {
        ProvidersFile::standalone(&text, in_use)
    } else {
        ProvidersFile::with_user_layer(&text, in_use)
    };
    parsed
        .map(|(table, issues)| {
            let issues = issues
                .iter()
                .map(|issue| zeroth::i18n::tui::providers_file_error(&shown, issue))
                .collect();
            (table, issues)
        })
        .map_err(|reason| zeroth::i18n::tui::providers_file_error(&shown, &reason))
}

/// The table a fresh session boots with: [`load_providers`]'s, or the built-ins
/// plus a toast row when that failed.
pub(crate) fn startup_providers(home: Option<&Path>) -> (ProvidersFile, Vec<String>) {
    match load_providers(home, None) {
        Ok(loaded) => loaded,
        Err(reason) => (
            ProvidersFile::builtin(),
            vec![zeroth::i18n::tui::builtin_providers(&reason)],
        ),
    }
}

/// The variable holding a provider's API key: its configured `api_key_env`,
/// or the sanitized `<ID>_API_KEY` form. Used both to look the key up and to
/// render the "set X" hint.
pub(crate) fn key_env_name(providers: &ProvidersFile, provider: &str) -> String {
    match providers.get(provider) {
        Some(entry) => entry.key_env(provider),
        None => zeroth::llm::config::default_key_env(provider),
    }
}

/// Look a setting up in the process environment first, then in the loaded
/// `.env` store. Empty strings count as missing in both layers.
pub(crate) fn resolve_env(env_file: &EnvFile, name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .filter(|value| !value.is_empty())
        .or_else(|| {
            env_file
                .get(name)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        })
}

/// Find a provider's key: disabled providers and disabled keys resolve to
/// nothing; otherwise its own variable (process env, then `.env`), falling
/// back to the generic `ZEROTH_API_KEY`. Renamed variables are handled inside
/// the env file, so a token stored under an old name still signs in
/// (`docs/providers/chatgpt.md`).
pub(crate) fn resolve_api_key(
    providers: &ProvidersFile,
    env_file: &EnvFile,
    provider: &str,
) -> Option<String> {
    let key_var = key_env_name(providers, provider);
    if env_file.is_disabled(provider) || env_file.key_disabled(&key_var) {
        return None;
    }
    match resolve_env(env_file, &key_var) {
        Some(key) => Some(key),
        None => resolve_env(env_file, "ZEROTH_API_KEY"),
    }
}

/// Build the fully resolved [`ModelConfig`] for one provider/model pair, or
/// `None` when the provider isn't in the table.
///
/// `thinking` rides the request payload; pass `None` for a model without
/// reasoning, or when the caller doesn't care (the `/models` list). `vision`
/// is the known image-input capability: `Some(false)` makes the backend
/// degrade attachments up front rather than let the provider reject the turn,
/// while `None` means "unknown, attach optimistically"
/// (`docs/tools/tools.md`). `context` is the window the footer gauges against;
/// the Ollama wire also sends it as `options.num_ctx`
/// (`docs/providers/ollama.md`).
///
/// A provider may let the environment set its base (`api_base_env`, e.g.
/// Ollama's `OLLAMA_HOST`); that variable is resolved the same way as a key —
/// process env first, then `.env`.
#[allow(clippy::too_many_arguments)] // the capability trio and the window travel together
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
    providers.model_config(&Selection {
        provider_id: provider.to_owned(),
        model: model.to_owned(),
        api_key: resolve_api_key(providers, env_file, provider),
        temperature,
        thinking,
        vision,
        context,
        max_output,
        api_base: resolve_api_base(providers, env_file, provider),
        cache_key: Some(session_cache_key().to_owned()),
        service_tier,
    })
}

/// A provider's environment-supplied base, when its block names such a
/// variable and the variable resolves (process env, then `.env`). `None` keeps
/// whatever base the file itself gives.
pub(crate) fn resolve_api_base(
    providers: &ProvidersFile,
    env_file: &EnvFile,
    provider: &str,
) -> Option<String> {
    let var_name = providers.get(provider)?.api_base_env.as_deref()?;
    resolve_env(env_file, var_name)
}

/// A cache-affinity key shared by every backend this process builds, minted
/// once. It combines the pid with the start time — precise enough for a
/// routing hint whose caches live for minutes.
///
/// Sent as `prompt_cache_key` (and OpenRouter's `session_id`), so all requests
/// from this run tend to hit the same provider server and its warm prompt
/// cache. A new run gets a new key, costing at most one cold request.
/// Reading the clock is boundary work, which is why it lives here and not in
/// the pure core (`docs/providers/prompt-caching.md`).
pub(crate) fn session_cache_key() -> &'static str {
    static KEY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    KEY.get_or_init(|| {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs());
        format!("zeroth-{}-{secs}", std::process::id())
    })
}

/// The `/login` rows for **pasteable keys**: providers authenticated with an
/// API key, each tagged with its variable and whether one resolves. Excluded:
/// subscription providers (signed in to, no key field) and local servers whose
/// key is optional (they appear under local models instead). See
/// `docs/providers/copilot.md` and `docs/providers/local-models.md`.
pub(crate) fn provider_choices(
    providers: &ProvidersFile,
    env_file: &EnvFile,
) -> Vec<ProviderChoice> {
    choices_where(providers, env_file, |p| p.auth == AuthScheme::ApiKey)
}

/// **All** providers, regardless of auth — the `/model` picker's list. This is
/// intentionally not [`provider_choices`]: a signed-in GitHub Copilot has
/// models but no key field, and must still be selectable.
pub(crate) fn all_provider_choices(
    providers: &ProvidersFile,
    env_file: &EnvFile,
) -> Vec<ProviderChoice> {
    choices_where(providers, env_file, |_| true)
}

/// Shared body for both choice lists: keep the ids the predicate accepts and
/// turn each into one row.
fn choices_where(
    providers: &ProvidersFile,
    env_file: &EnvFile,
    keep: impl Fn(&Provider) -> bool,
) -> Vec<ProviderChoice> {
    let mut rows = Vec::new();
    for id in providers.ids() {
        if !providers.get(&id).is_some_and(&keep) {
            continue;
        }
        let entry = providers.get(&id);
        rows.push(ProviderChoice {
            configured: is_configured(providers, env_file, &id),
            description: entry
                .and_then(|p| p.description.clone())
                .unwrap_or_default(),
            key_url: entry
                .and_then(|p| p.api_key_url.clone())
                .unwrap_or_default(),
            name: entry.map_or_else(|| id.clone(), |p| p.name.clone()),
            env_var: key_env_name(providers, &id),
            id,
        });
    }
    rows
}

/// Whether `/login` should show a ✓ and `/model` should fetch from a
/// provider. A resolving key always counts. A keyless provider instead counts
/// when its host variable resolves (`OLLAMA_HOST`, `LMSTUDIO_HOST` — what
/// `/login` writes after a successful connection test) or when the environment
/// names it the active provider; otherwise every `/model` open would hit a
/// server most users don't run and paint its failure red. Finally, a keyless
/// provider with no host variable at all — a llama.cpp or vLLM entry in a
/// user's own file — is configured by its definition alone.
fn is_configured(providers: &ProvidersFile, env_file: &EnvFile, id: &str) -> bool {
    if env_file.is_disabled(id) || env_file.key_disabled(&key_env_name(providers, id)) {
        return false;
    }
    let entry = providers.get(id);
    let keyed = resolve_api_key(providers, env_file, id).is_some();
    let host_var = entry
        .filter(|p| p.auth.key_optional())
        .and_then(|p| p.api_base_env.as_deref());
    let pointed_at = host_var.is_some_and(|var| resolve_env(env_file, var).is_some());
    keyed || pointed_at || entry.is_some_and(Provider::configured_by_definition)
}

/// The `/login` rows for **local servers**: key-optional providers, carrying
/// the variable their address is stored under, the address currently in force
/// (the variable if set, otherwise the block's own server address with the API
/// path left for the config to append), and the variable a token would go to.
/// See `docs/providers/local-models.md`.
pub(crate) fn local_choices(providers: &ProvidersFile, env_file: &EnvFile) -> Vec<LocalChoice> {
    let mut rows = Vec::new();
    for (id, entry) in &providers.providers {
        if !entry.auth.key_optional() {
            continue;
        }
        let host = match &entry.api_base_env {
            // Show what was stored: the user's (or `/login`'s) own text.
            Some(var) => resolve_env(env_file, var).unwrap_or_else(|| own_address(entry)),
            // Fixed in the block — test exactly this.
            None => entry
                .kwargs
                .api_base
                .trim()
                .trim_end_matches('/')
                .to_string(),
        };
        rows.push(LocalChoice {
            configured: is_configured(providers, env_file, id),
            description: entry.description.clone().unwrap_or_default(),
            install_url: entry.api_key_url.clone().unwrap_or_default(),
            host_env: entry.api_base_env.clone(),
            token_env: key_env_name(providers, id),
            host,
            name: entry.name.clone(),
            id: id.clone(),
        });
    }
    rows
}

/// A local server's address as its own block spells it: the server only, with
/// the API path removed that the config adds back (`http://127.0.0.1:1234`
/// for LM Studio's `…/v1`). Ollama's base already uses its own grammar and is
/// returned untouched. This is what the `/login` field offers when nothing is
/// stored, and the example shown after a typo
/// (`docs/providers/local-models.md`).
pub(crate) fn own_address(provider: &Provider) -> String {
    let base = provider.kwargs.api_base.trim();
    if provider.wire_api == llm::WireApi::Ollama {
        base.to_owned()
    } else {
        llm::local::server_address(base, base)
    }
}

// ===== files, keys and guards =====

/// The config directory: `ZEROTH_CONFIG_DIR`, else `~/.zeroth`, else `None`
/// when neither exists. Persistence is off in the `None` case. Every per-user
/// file lives below it — `providers.toml`, `.env`, checkpoints, sessions — so
/// relocating the directory relocates all state with it
/// (`docs/providers/llm.md`).
pub(crate) fn config_home() -> Option<PathBuf> {
    zeroth_model::paths::config_home()
}

/// The `.env` key store: `ZEROTH_ENV_FILE`, else `{config_home}/.env`, else
/// `./.env` when no config home exists. The `/login` flow writes it.
pub(crate) fn env_file_path() -> PathBuf {
    if let Some(custom) = std::env::var_os("ZEROTH_ENV_FILE") {
        return PathBuf::from(custom);
    }
    match config_home() {
        Some(dir) => dir.join(".env"),
        None => PathBuf::from(".env"),
    }
}

/// Load the `.env` key store. A missing file is simply empty; an unreadable
/// one is too — keys are not important enough to block startup.
pub(crate) fn load_env_file(path: &Path) -> EnvFile {
    EnvFile::parse(&std::fs::read_to_string(path).unwrap_or_default())
}

/// `{config_home}/config.json`: the persisted `/model` selections. `None`
/// without a config home, which disables persistence. See
/// `docs/providers/llm.md`.
pub(crate) fn settings_file_path() -> Option<PathBuf> {
    config_home().map(|dir| dir.join("config.json"))
}

/// `{config_home}/permissions.json`: per-project command rules and the
/// manual/edit mode, keyed by project directory. `None` without a config home
/// (persistence off, every session asks fresh). See
/// `docs/state/permissions.md`.
pub(crate) fn permissions_file_path() -> Option<PathBuf> {
    config_home().map(|dir| dir.join("permissions.json"))
}

/// Load the permissions file. Absent, unreadable, or corrupt reads as the empty
/// file — startup is never blocked (the `load_settings` posture).
pub(crate) fn load_permissions(path: Option<&Path>) -> PermissionsFile {
    path.and_then(|p| std::fs::read_to_string(p).ok())
        .map(|text| PermissionsFile::parse(&text))
        .unwrap_or_default()
}

/// Persist this session's command allowlist as the project's, preserving the
/// saved mode (`PermissionsFile::record_commands`). The live rules carry the
/// run's `ZEROTH_PERMISSION_MODE` seed, which must not be written.
pub(crate) fn save_permission_commands(
    path: Option<&Path>,
    project: &str,
    rules: &PermissionRules,
) {
    save_permissions(path, |file| file.record_commands(project, rules));
}

/// Persist a user-picked `mode` as this project's saved mode, preserving its
/// allowlist (`PermissionsFile::record_mode`).
pub(crate) fn save_permission_mode(path: Option<&Path>, project: &str, mode: PermissionMode) {
    save_permissions(path, |file| file.record_mode(project, mode));
}

/// The shared read-modify-write behind both savers: re-read first so other
/// projects' entries survive, then apply only this project's change. Failures
/// are swallowed — a read-only home must never kill the UI. See
/// `docs/state/permissions.md`.
fn save_permissions(path: Option<&Path>, change: impl FnOnce(&mut PermissionsFile)) {
    let Some(path) = path else {
        return;
    };
    let mut file = load_permissions(Some(path));
    change(&mut file);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // 0600: the allowlist says which commands run unasked, which is worth
    // keeping to the owner (recorder::write_private owns that mode).
    let _ = super::recorder::write_private(path, file.to_json().as_bytes());
}

/// `{config_home}/trust.json`: what the user has allowed to execute
/// (`docs/state/config-review.md`). No override variable of its own;
/// `ZEROTH_CONFIG_DIR` moves it with the rest of the state.
pub(crate) fn trust_json_path() -> Option<PathBuf> {
    config_home().map(|dir| dir.join("trust.json"))
}

/// The user-level `hooks.json` as an **absolute** path: `ZEROTH_HOOKS_FILE`
/// when set, else `{config_home}/hooks.json`.
///
/// It must be absolute because this path keys `trust.json`. A relative override
/// kept verbatim would point at a different file in each directory, so a hook
/// trusted once would be trusted wherever that relative path led next.
/// See `docs/state/config-review.md`.
pub(crate) fn user_hooks_path() -> Option<PathBuf> {
    zeroth::llm::hooks::hooks_file_path(config_home().as_deref())
        .map(|path| std::path::absolute(&path).unwrap_or(path))
}

/// Load `trust.json`.
///
/// **Fail closed**, unlike the permission loader: a guard file that silently
/// reads as something other than what the user decided must not be trusted.
/// A missing file is normal (nothing trusted, no message). A malformed or
/// unreadable one yields an empty file *and* an error to surface; it is never
/// overwritten (the `persist` path in `tui::trust` refuses while the error
/// stands).
pub(crate) fn load_trust_file(path: Option<&Path>) -> (zeroth::trust::TrustFile, Option<String>) {
    fn refuse(err: String) -> (zeroth::trust::TrustFile, Option<String>) {
        (
            zeroth::trust::TrustFile::default(),
            Some(zeroth::i18n::tui::trust_file_error(&err)),
        )
    }
    let Some(path) = path else {
        return (zeroth::trust::TrustFile::default(), None);
    };
    match std::fs::read_to_string(path) {
        Ok(text) => match zeroth::trust::TrustFile::parse(&text) {
            Ok(file) => (file, None),
            Err(err) => refuse(err),
        },
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            (zeroth::trust::TrustFile::default(), None)
        }
        Err(err) => refuse(err.to_string()),
    }
}

/// Load the user's `hooks.json` (`docs/tools/hooks.md`).
///
/// Returns the parsed file plus, when applicable, a message to raise. This is
/// deliberately **not** the lenient permissions posture: treating a typo'd
/// hooks file as "no hooks" is how someone comes to believe a guard is active
/// when it isn't. A parse failure therefore yields the empty config and an
/// error. A missing file, by contrast, is ordinary — most sessions have none.
pub(crate) fn load_hooks(path: Option<&Path>) -> (zeroth::hooks::HooksFile, Option<String>) {
    let empty = zeroth::hooks::HooksFile::default;
    fn broken(err: &str) -> (zeroth::hooks::HooksFile, Option<String>) {
        (
            zeroth::hooks::HooksFile::default(),
            Some(zeroth::i18n::tui::hooks_file_error(err)),
        )
    }
    let Some(path) = path else {
        return (empty(), None);
    };
    match std::fs::read_to_string(path) {
        Ok(text) => match zeroth::hooks::HooksFile::parse(&text) {
            // Remember the source path so a verdict can name the file.
            Ok(file) => (file.with_source(path), None),
            Err(err) => broken(&err.to_string()),
        },
        Err(err) if err.kind() == io::ErrorKind::NotFound => (empty(), None),
        Err(err) => broken(&err.to_string()),
    }
}

/// Whether project-level `.zeroth` discovery is on (`ZEROTH_PROJECT_CONFIG`,
/// default on). Turning it off disables project hooks and keeps anything from
/// a checkout out of the startup review; it is also the smoke suite's
/// hermeticity switch, because its phases run inside a real checkout.
pub(crate) fn project_config_enabled() -> bool {
    env_flag("ZEROTH_PROJECT_CONFIG")
}

// ===== scratch space =====

/// This session's temp root: `{temp}/zeroth-{uid}/{session}`. Background
/// output and image caches live below it. The uid and session id come from the
/// boundary (`host::process_uid`/`session_id`), while the layout itself is the
/// pure [`scratchpad::session_root`]; `TMPDIR` relocates the whole tree because
/// [`std::env::temp_dir`] honours it. See `docs/tools/scratchpad.md`.
pub(crate) fn session_tmp_root(session: &str) -> PathBuf {
    scratchpad::session_root(&std::env::temp_dir(), host::process_uid(), session)
}

/// Where pasted images go for this session:
/// `{config_home}/image-cache/{session}` (`clipboard::paste_store_dir`). The
/// config home is chosen over `/tmp` so an image pasted today survives into a
/// `/resume` tomorrow; without a config home the same layout sits under the
/// temp dir. The paste worker creates the directory — a session that never
/// pastes never pays for it. See `docs/input/image-paste.md`.
pub(crate) fn paste_store_dir(session: &str) -> PathBuf {
    match config_home() {
        Some(home) => zeroth::clipboard::paste_store_dir(&home, session),
        None => std::env::temp_dir()
            .join("zeroth-image-cache")
            .join(session),
    }
}

/// Image-cache cap: `ZEROTH_IMAGE_CACHE_MAX_BYTES`, else
/// [`clipboard::IMAGE_CACHE_MAX_BYTES`]; `0` means unlimited.
fn image_cache_cap() -> u64 {
    std::env::var("ZEROTH_IMAGE_CACHE_MAX_BYTES")
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .unwrap_or(zeroth::clipboard::IMAGE_CACHE_MAX_BYTES)
}

/// Drop paste directories until the image cache fits its cap, oldest first.
/// Empty directories always go, and the live session's directory (`keep`) is
/// never touched (`clipboard::evictable_paste_dirs`). This keeps the store
/// `/resume` reads from bounded without an age rule that could discard a
/// conversation still worth resuming (`docs/input/image-paste.md`).
///
/// Stat-only and best-effort: it sums file sizes without reading contents, so
/// hundreds of sessions cost milliseconds at startup. A missing root is
/// nothing to sweep.
pub(crate) fn sweep_image_cache(keep: &Path) {
    let Some(root) = keep.parent() else {
        return;
    };
    let Ok(listing) = std::fs::read_dir(root) else {
        return;
    };
    let mut found = Vec::new();
    for entry in listing.filter_map(Result::ok) {
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let dir = entry.path();
        let modified = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        found.push((dir.clone(), folder_bytes(&dir), modified));
    }
    let cap = image_cache_cap();
    for stale in zeroth::clipboard::evictable_paste_dirs(&found, cap, keep) {
        let _ = std::fs::remove_dir_all(stale);
    }
}

/// Total size of `dir`'s regular files. One directory read and one `stat` per
/// entry, no recursion: a paste folder holds pictures flat, not a tree.
fn folder_bytes(dir: &Path) -> u64 {
    let Ok(listing) = std::fs::read_dir(dir) else {
        return 0;
    };
    listing
        .filter_map(Result::ok)
        .filter_map(|entry| entry.metadata().ok())
        .filter(std::fs::Metadata::is_file)
        .map(|meta| meta.len())
        .sum()
}

/// Create (and return) the session's image-payload cache at
/// `{session_root}/images`, where the backend stores downscaled copies of sent
/// pictures. A later turn re-sending an attachment can then read a small file
/// instead of decoding the original again (`docs/ui/images.md`, "Memory").
/// `None` if creation failed — payloads are simply rebuilt each turn, as
/// before the cache existed. This workspace is the backend's own and is never
/// mentioned to the model.
pub(crate) fn prepare_image_cache(session_root: &Path) -> Option<PathBuf> {
    let dir = scratchpad::images_dir(session_root);
    std::fs::create_dir_all(&dir).ok().map(|()| dir)
}

/// The checkpoints root: `ZEROTH_CHECKPOINTS_DIR` (the smoke suite points it
/// at a temp directory, mirroring `ZEROTH_SESSIONS_DIR`), else
/// `~/.zeroth/checkpoints`. `None` disables checkpoints (no HOME and no
/// override). Each working directory gets its own isolated store under this
/// root ([`checkpoint::store_git_dir`]). See `docs/state/checkpoint.md`.
pub(crate) fn checkpoints_root() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("ZEROTH_CHECKPOINTS_DIR") {
        return Some(PathBuf::from(dir));
    }
    config_home().map(|dir| dir.join("checkpoints"))
}

/// The platform temp directory (`$TMPDIR`). On macOS this is a per-user path
/// (`/var/folders/xx/yyy/T`) no static list can anticipate. It is passed to
/// [`checkpoint::cwd_scope`] so launching *inside* the temp dir is refused,
/// while a `mktemp -d` project beneath it still checkpoints.
pub(crate) fn tmp_dir() -> Option<PathBuf> {
    std::env::var_os("TMPDIR").map(PathBuf::from)
}

/// What a single checkpoint snapshot may cost before checkpoints switch off
/// for the session. `ZEROTH_CHECKPOINT_MAX_FILES` and
/// `ZEROTH_CHECKPOINT_MAX_BYTES` override the defaults; each accepts a plain
/// number or a `k`/`m`/`g` suffix, with `0` meaning no limit. The probe time
/// stays at its default. See `docs/state/checkpoint.md`.
pub(crate) fn checkpoint_budget() -> checkpoint::SnapshotBudget {
    let read = |name: &str, fallback: u64| {
        checkpoint::parse_size_limit(std::env::var(name).ok().as_deref(), fallback)
    };
    checkpoint::SnapshotBudget {
        max_bytes: read("ZEROTH_CHECKPOINT_MAX_BYTES", checkpoint::DEFAULT_MAX_BYTES),
        max_files: read("ZEROTH_CHECKPOINT_MAX_FILES", checkpoint::DEFAULT_MAX_FILES),
        max_time: checkpoint::DEFAULT_PROBE_TIME,
    }
}

// ===== persisted model selections =====

/// Read the saved `/model` table (`config.json`). A missing, unreadable, or
/// corrupt file reads as defaults, each directory unset.
pub(crate) fn load_settings(path: Option<&Path>) -> Settings {
    path.and_then(|p| std::fs::read_to_string(p).ok())
        .as_deref()
        .map(Settings::parse)
        .unwrap_or_default()
}

/// Write `config.json` in full, creating the config home on the way. Errors
/// are swallowed (as with the session recorder) so a read-only home can't kill
/// the UI; no path means nothing to do. See `docs/providers/llm.md`.
fn write_settings(path: Option<&Path>, settings: &Settings) {
    let Some(path) = path else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, settings.to_json());
}

/// The `/model` selection a session in `project` starts with. The directory's
/// own entry wins; when there isn't one, the last selection made anywhere is
/// **pinned** as this directory's own (`Settings::adopt`, written only if that
/// changed something), so a later switch elsewhere can't move it. `None` when
/// nothing was ever chosen. See `docs/state/per-directory-state.md`.
pub(crate) fn adopt_selection(path: Option<&Path>, project: &str) -> Option<ModelSelection> {
    let mut saved = load_settings(path);
    if saved.adopt(project) {
        write_settings(path, &saved);
    }
    saved.project(project).cloned()
}

/// Persist a `/model` choice made in `project`: the provider/model pair plus
/// its reasoning state (so Ctrl+T needs no refetch next run,
/// `docs/providers/reasoning.md`), image-input support (so the attachment gate
/// needs no re-probe, `docs/tools/tools.md`), and context window
/// (`docs/architecture/compact.md`). It becomes both the directory's entry and
/// the last choice anywhere. Like [`save_permissions`], the file is re-read
/// first so other directories' entries survive. Best-effort.
pub(crate) fn save_selection(path: Option<&Path>, project: &str, selection: &ModelSelection) {
    let Some(path) = path else {
        return;
    };
    let mut saved = load_settings(Some(path));
    saved.record(project, selection);
    write_settings(Some(path), &saved);
}

/// Persist what Ctrl+T or the capability probe learned about the model
/// `project` already records. `Settings::record_capabilities` only touches an
/// entry that names the same pair, so an env-overridden selection never gets
/// written back — environment wins but doesn't stick. Same read-modify-write
/// as [`save_selection`].
pub(crate) fn save_capabilities(path: Option<&Path>, project: &str, selection: &ModelSelection) {
    let Some(path) = path else {
        return;
    };
    let mut saved = load_settings(Some(path));
    if saved.record_capabilities(project, selection) {
        write_settings(Some(path), &saved);
    }
}

/// Build the [`ThinkingSettings`] blob for a **definitively known** reasoning
/// state: a real mode, or the "no thinking" marker for a model whose record
/// said so (startup then skips re-probing). Pass `None` when support is still
/// unknown (probe pending or failed) and the caller wants nothing persisted.
pub(crate) fn thinking_settings_of(
    thinking: Option<&(ReasoningSupport, Option<ThinkingMode>)>,
) -> ThinkingSettings {
    match thinking {
        Some((support, mode)) => ThinkingSettings::from_selection(support, *mode),
        None => ThinkingSettings::unsupported(),
    }
}

/// Should this session ask before `write`/`edit`/`bash`? On by default; a
/// falsy `ZEROTH_PERMISSIONS` (`0`, `false`, `no`, `off`) disables the gate for
/// the run, restoring the pre-feature behaviour where every tool ran unasked.
/// See `docs/state/permissions.md`.
pub(crate) fn permissions_enabled() -> bool {
    env_flag("ZEROTH_PERMISSIONS")
}

/// The mode `ZEROTH_PERMISSION_MODE` seeds this run with. It outranks the
/// project's saved mode and is never written back
/// (`permission::mode_by_env` decides). See `docs/state/permissions.md`.
pub(crate) fn permission_mode_seed() -> Option<PermissionMode> {
    zeroth::permission::mode_by_env(std::env::var("ZEROTH_PERMISSION_MODE").ok().as_deref())
}

/// The universal `ZEROTH_*` on/off grammar: **on** unless the variable's
/// trimmed, lowercased value is one of `0`/`false`/`no`/`off`. An absent
/// variable also means on.
fn env_flag(name: &str) -> bool {
    match std::env::var(name) {
        Ok(raw) => !falsy_word(&raw),
        Err(_) => true,
    }
}

/// Like [`env_flag`], but distinguishes "explicitly set" from "absent". The
/// `/settings` seed needs that difference: absent must leave the saved value
/// untouched, while present overrides it for this run. See
/// `docs/state/settings.md`.
fn env_flag_set(name: &str) -> Option<bool> {
    std::env::var(name).ok().map(|raw| !falsy_word(&raw))
}

/// Does `raw` read as one of the off words (`0`/`false`/`no`/`off`), ignoring
/// case and surrounding whitespace?
fn falsy_word(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "0" | "false" | "no" | "off"
    )
}

/// Does `raw` read as one of the on words (`1`/`true`/`yes`/`on`)?
fn truthy_word(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

// ===== per-directory UI files =====

/// The `/settings` file: `{config_home}/settings.json`. It lives beside
/// `config.json` and `permissions.json` so each feature writes only its own
/// file, and it is keyed by working directory inside
/// (`docs/state/per-directory-state.md`). No config home means no persistence.
/// See `docs/state/settings.md`.
pub(crate) fn settings_json_path() -> Option<PathBuf> {
    config_home().map(|dir| dir.join("settings.json"))
}

/// The per-project skill toggle file: `{config_home}/skills.json`
/// (`docs/tools/skills.md`). Without a config home toggles still work for the
/// session but vanish on restart.
pub(crate) fn skills_json_path() -> Option<PathBuf> {
    config_home().map(|dir| dir.join("skills.json"))
}

/// The secrets file: `{config_home}/secrets.json`. Per **user** like the
/// `.env` store — a credential belongs to a person, not a directory — and
/// written owner-only (`docs/state/secrets.md`). Without a config home the
/// page still works for this session only.
pub(crate) fn secrets_json_path() -> Option<PathBuf> {
    config_home().map(|dir| dir.join(zeroth::secrets::SECRETS_FILE_NAME))
}

/// The spinner-style file: `{config_home}/spinner.json`, its own file (the
/// one-file-per-feature rule) keyed by working directory. No config home means
/// the `/spinner` switch works this session but doesn't survive a restart.
/// See `docs/ui/spinner.md`.
pub(crate) fn spinner_json_path() -> Option<PathBuf> {
    config_home().map(|dir| dir.join("spinner.json"))
}

/// The theme file: `{config_home}/theme.json`, again one file per feature.
/// No config home means `/theme` is session-only. See `docs/ui/theme.md`.
pub(crate) fn theme_json_path() -> Option<PathBuf> {
    config_home().map(|dir| dir.join("theme.json"))
}

/// Read a look file whole: all directory entries plus the last choice
/// (`app::LookFile`). Best-effort — absent, unreadable, or corrupt reads as
/// nothing chosen, leaving the catalog default in place.
fn load_look_file<T: Look>(path: Option<&Path>) -> LookFile<T> {
    let Some(path) = path else {
        return LookFile::default();
    };
    match std::fs::read_to_string(path) {
        Ok(text) => LookFile::parse(&text),
        Err(_) => LookFile::default(),
    }
}

/// Write a look file whole, creating the config home first. Best-effort: a
/// read-only home must not kill the UI.
fn write_look_file<T: Look>(path: &Path, file: &LookFile<T>) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, file.to_json());
}

/// The look a session in `project` starts with. The directory's own choice
/// wins; if there isn't one, the last choice elsewhere is **pinned** here
/// (`LookFile::adopt`, written only when it changed), matching
/// [`adopt_selection`]. `None` means nothing was ever chosen, so the catalog
/// default applies. See `docs/state/per-directory-state.md`.
pub(crate) fn adopt_look<T: Look>(path: Option<&Path>, project: &str) -> Option<T> {
    let mut file = load_look_file::<T>(path);
    if file.adopt(project)
        && let Some(path) = path
    {
        write_look_file(path, &file);
    }
    file.choice_for(project)
}

/// Persist a look chosen in `project` as both the directory's entry and the
/// last choice anywhere. Re-reads first ([`save_selection`]'s pattern) so other
/// directories' entries survive; best-effort, and a `None` path no-ops.
pub(crate) fn save_look<T: Look>(path: Option<&Path>, project: &str, look: T) {
    let Some(path) = path else {
        return;
    };
    let mut file = load_look_file::<T>(Some(path));
    file.record(project, look);
    write_look_file(path, &file);
}

/// Read the saved theme. Best-effort: absent, unreadable, or corrupt means
/// `None`, and the session keeps the default theme instead of failing startup.
pub(crate) fn load_theme(path: Option<&Path>) -> Option<zeroth::app::Theme> {
    path.and_then(|p| std::fs::read_to_string(p).ok())
        .as_deref()
        .and_then(zeroth::app::parse_theme_file)
}

/// Persist the chosen theme. Best-effort, and a `None` path no-ops.
pub(crate) fn save_theme(path: Option<&Path>, theme: zeroth::app::Theme) {
    let Some(path) = path else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, zeroth::app::theme_file_json(theme));
}

/// Read the skill on/off file. Best-effort: a corrupt file means "nothing
/// disabled" rather than costing the session its skills.
pub(crate) fn load_skills_file(path: Option<&Path>) -> zeroth::skills::SkillsFile {
    path.and_then(|p| std::fs::read_to_string(p).ok())
        .map(|text| zeroth::skills::SkillsFile::parse(&text))
        .unwrap_or_default()
}

/// Persist which skills this project has turned off. Read-modify-write, so
/// other projects' entries survive; a write failure is swallowed, because a
/// read-only home must never kill the UI.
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

/// The `settings.json` **as stored**: every directory entry over the seed,
/// with no environment merged in (`settings::SettingsFile`). The caller selects
/// the cwd's entry and applies [`apply_setting_overrides`] on top. Absent,
/// unreadable, or corrupt gives the defaults — startup is never blocked.
/// See `docs/state/per-directory-state.md`.
pub(crate) fn load_settings_file(path: Option<&Path>) -> SettingsFile {
    path.and_then(|p| std::fs::read_to_string(p).ok())
        .map(|text| SettingsFile::parse(&text))
        .unwrap_or_default()
}

/// Merge the `ZEROTH_*` overrides over saved settings, per knob, and only when
/// the variable is actually set — the standing rule that **the environment
/// wins**. The result is what the session runs with; the stored blob remains
/// what gets written back. See `docs/state/settings.md`.
pub(crate) fn apply_setting_overrides(mut settings: SessionSettings) -> SessionSettings {
    // `ZEROTH_SHOW_THINKING` names the visible side; the stored row is its
    // inverse (`docs/ui/thinking-stream.md`).
    if let Some(show) = env_flag_set("ZEROTH_SHOW_THINKING") {
        settings.hide_thinking = !show;
    }
    if let Some(on) = env_flag_set("ZEROTH_TOOLS") {
        settings.tools = on;
    }
    // Verbose output: one cell per call for this run. The smoke suite exports
    // it so its phases keep the per-call cells they assert on
    // (`docs/ui/tool-groups.md`).
    if let Some(on) = env_flag_set("ZEROTH_VERBOSE") {
        settings.verbose = on;
    }
    // `ZEROTH_HOOKS` seeds the Hooks row the way `ZEROTH_TOOLS` seeds Tools:
    // an override for this run, never saved. It has to be able to turn hooks
    // on as well as off — the row itself defaults off (`docs/tools/hooks.md`).
    if let Some(on) = env_flag_set("ZEROTH_HOOKS") {
        settings.hooks = on;
    }
    // Checkpoints keep their own pure predicate so the on/off grammar stays
    // with the feature that owns it.
    if let Ok(raw) = std::env::var("ZEROTH_CHECKPOINTS") {
        settings.checkpoints = zeroth::checkpoint::enabled_by_env(Some(&raw));
    }
    // The project-doc knob maps to a byte budget whose documented off value is
    // zero (`docs/state/project-doc.md`).
    if let Some(budget) = std::env::var("ZEROTH_PROJECT_DOC_MAX_BYTES")
        .ok()
        .and_then(|raw| raw.trim().parse::<usize>().ok())
    {
        settings.project_docs = budget > 0;
    }
    if let Some(on) = env_flag_set("ZEROTH_SKILLS") {
        settings.skills = on;
    }
    if let Some(t) = temperature() {
        settings.temperature = Some(t);
    }
    // Ask timeout: `ZEROTH_ASK_TIMEOUT_SECS` with `0` meaning forever. A value
    // the menu doesn't list still displays whole (`1m 30s`), which is how the
    // smoke suite waits one out (`docs/tools/ask.md`).
    if let Some(secs) = std::env::var("ZEROTH_ASK_TIMEOUT_SECS")
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
    {
        settings.ask_timeout_secs = secs;
    }
    // Show tips: `ZEROTH_TIPS` seeds the run over `tips.json`'s value, using the
    // `ZEROTH_TOOLS` grammar. It is not a privacy switch and never removes the
    // row (`docs/ui/tips.md`).
    if let Some(on) = env_flag_set(zeroth::tips::TIPS_ENV) {
        settings.tips = on;
    }
    settings
}

/// Persist one cycled `/settings` knob for `project`. The file is re-read and
/// only the directory's entry for `key` is taken from the live values
/// (`SettingsFile::record_value`), then written back — so an env override
/// merged at startup never sticks, and entries written by other directories
/// survive. Best-effort, and a `None` path no-ops. See
/// `docs/state/settings.md` and `docs/state/per-directory-state.md`.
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

/// A trimmed, non-empty environment value — the shape all override readers
/// here share.
fn nonempty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

// ===== update check and tips =====

/// `{config_home}/update.json`, the per-user update state
/// (`docs/ops/update.md`).
pub(crate) fn update_json_path() -> Option<PathBuf> {
    config_home().map(|dir| dir.join(zeroth::update::UPDATE_FILE_NAME))
}

/// Where an update channel caches its release data. Channel choice never
/// affects the user's global on/off switch.
pub(crate) fn update_cache_path(channel: zeroth::update::UpdateChannel) -> Option<PathBuf> {
    config_home().map(|dir| dir.join(channel.cache_filename()))
}

/// Resolve the update channel from the build version and `CHANNEL_ENV`.
pub(crate) fn update_channel() -> Result<zeroth::update::UpdateChannel, &'static str> {
    zeroth::update::UpdateChannel::resolve(
        env!("CARGO_PKG_VERSION"),
        nonempty_env(zeroth::update::CHANNEL_ENV).as_deref(),
    )
}

/// An override for the update API endpoint, when set and non-empty.
pub(crate) fn update_api_base() -> Option<String> {
    nonempty_env(zeroth::update::API_BASE_ENV)
}

/// Read `update.json`. Best-effort: absent, unreadable, or corrupt reads as
/// defaults (check on, nothing known yet).
pub(crate) fn load_update_file(path: Option<&Path>) -> zeroth::update::UpdateFile {
    path.and_then(|p| std::fs::read_to_string(p).ok())
        .map(|text| zeroth::update::UpdateFile::parse(&text))
        .unwrap_or_default()
}

/// Change `update.json` through `edit`, as a read-modify-write over the file.
/// Every writer (the check's day, the version found, the notice's day, the
/// `/settings` toggle) runs on the loop thread, so this is the one entry
/// point. Failures are swallowed and a `None` path edits nothing.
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

/// The repository releases are read from: `ZEROTH_UPDATE_URL` when set and
/// non-empty (a fork, or the smoke suite's stub server), else the manifest's
/// `update::DEFAULT_REPO_URL`.
pub(crate) fn update_repo_url() -> String {
    nonempty_env(zeroth::update::REPO_URL_ENV)
        .unwrap_or_else(|| zeroth::update::DEFAULT_REPO_URL.to_string())
}

/// Whether this run is **forbidden** to check for updates — a falsy
/// `ZEROTH_UPDATE_CHECK`. The `/settings` row then reports itself unavailable,
/// so an environment-level "send nothing" can't be cycled around from inside
/// the app.
pub(crate) fn update_check_forbidden_by_env() -> bool {
    let raw = std::env::var(zeroth::update::UPDATE_ENV).ok();
    zeroth::update::enabled_by_env(raw.as_deref()) == Some(false)
}

/// `{config_home}/tips.json`: the **Show tips** switch and the walk's cursor
/// through the catalog (`docs/ui/tips.md`).
pub(crate) fn tips_json_path() -> Option<PathBuf> {
    config_home().map(|dir| dir.join(zeroth::tips::TIPS_FILE_NAME))
}

/// Read `tips.json`. Best-effort like the other state files: absent,
/// unreadable, or corrupt reads as defaults (on, at the first tip).
pub(crate) fn load_tips_file(path: Option<&Path>) -> zeroth::tips::TipsFile {
    path.and_then(|p| std::fs::read_to_string(p).ok())
        .map(|text| zeroth::tips::TipsFile::parse(&text))
        .unwrap_or_default()
}

/// Change `tips.json` through `edit`, mirroring [`update_update_file`]: a
/// read-modify-write so the loop's cursor update never clobbers a switch
/// flipped by another session. A failed write is swallowed, an unchanged file
/// is left alone, and a `None` path edits nothing.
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

// ===== agent memory =====

/// The user memory file, `{config_home}/memory.md`, local to this machine.
/// `None` with no config home: memory is off, like every per-user file. The
/// config home is a parameter so tests can drive it without touching the
/// process environment.
fn user_memory_file_in(config_home: Option<&Path>) -> Option<PathBuf> {
    config_home.map(zeroth::agent_memory::user_memory_path)
}

/// The project memory file for `cwd`: `{project root}/.zeroth/memory.md`,
/// where the root is the nearest `.git` ancestor. The home directory itself is
/// **never** a project, so launching in `~` only reads the user file
/// (`zeroth::trust::is_project_root`,
/// `docs/state/agent-memory.md`, "Launched in the home directory"). `None`
/// when `cwd` is outside any repository. `home` is injectable so the "home is
/// skipped" rule is testable without moving the environment.
fn project_memory_file_at(cwd: &Path, home: Option<&Path>) -> Option<PathBuf> {
    zeroth::agent_memory::project_memory_file_for(cwd, home)
}

/// The budget from `ZEROTH_MEMORY_MAX_BYTES`.
fn memory_budget() -> usize {
    zeroth::agent_memory::memory_budget(std::env::var("ZEROTH_MEMORY_MAX_BYTES").ok().as_deref())
}

/// Read one memory file capped to `budget`. `None` when memory is disabled,
/// or the file is missing, empty, or unreadable — a broken file never blocks
/// a session.
fn read_memory(path: Option<&Path>, budget: usize) -> Option<String> {
    if budget == 0 {
        return None;
    }
    let text = std::fs::read_to_string(path?).ok()?;
    // Keep head and tail: the newest entries sit at the end, so cutting only
    // the head would discard them first. The cut itself is marked in the text.
    let capped = zeroth::agent_memory::capped_for_context(&text, budget);
    (!capped.trim().is_empty()).then_some(capped)
}

/// Inline memory only while both files fit their budgets — two files, so
/// twice one budget. Above that, callers get a short path index instead. The
/// threshold tracks the budget so `ZEROTH_MEMORY_MAX_BYTES` stays honest:
/// raising the budget must not push a file out of context.
fn memory_inline_threshold(budget: usize) -> usize {
    budget.saturating_mul(2)
}

/// Render the memory section for `cwd`: project file first, then user file
/// (`zeroth::agent_memory::memory_sections`). `None` when neither has
/// anything, so a session without memory sends no section.
///
/// Memory is load-on-demand: inline it while compact, or emit a path index
/// when it exceeds [`memory_inline_threshold`] so the model can `read` it only
/// if relevant.
pub(crate) fn load_memory_on_demand(cwd: &Path) -> Option<String> {
    let home = zeroth_model::paths::home_dir();
    let cfg = config_home();
    let budget = memory_budget();
    let full = load_memory_in(cwd, home.as_deref(), cfg.as_deref(), budget)?;
    if full.len() <= memory_inline_threshold(budget) {
        return Some(full);
    }
    let project = project_memory_file_at(cwd, home.as_deref());
    let user = user_memory_file_in(cfg.as_deref());
    let mut lines = vec![
        "# Agent memory (load on demand)\nUse the `read` tool on these memory files when past decisions or preferences matter:".to_string(),
    ];
    for (label, path) in [("project", project.as_deref()), ("user", user.as_deref())] {
        if let Some(path) = path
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

/// [`load_memory_on_demand`] with explicit paths and budget — the reduced seam
/// the tests drive.
fn load_memory_in(
    cwd: &Path,
    home: Option<&Path>,
    config_home: Option<&Path>,
    budget: usize,
) -> Option<String> {
    use zeroth::agent_memory::{Scope, memory_section, memory_sections};
    let project_path = project_memory_file_at(cwd, home);
    let user_path = user_memory_file_in(config_home);
    let project = read_memory(project_path.as_deref(), budget)
        .zip(project_path.as_deref())
        .and_then(|(text, path)| memory_section(Scope::Project, path, &text));
    let user = read_memory(user_path.as_deref(), budget)
        .zip(user_path.as_deref())
        .and_then(|(text, path)| memory_section(Scope::User, path, &text));
    let joined = memory_sections(&[project, user]);
    (!joined.trim().is_empty()).then_some(joined)
}

/// Append one `/remember` entry to `scope`'s file — project when the session is
/// in a repository, user otherwise — creating the skeleton on first write.
/// Returns the written path, or why nothing was written.
///
/// The entry has already passed `zeroth::agent_memory::check_entry` (the
/// command path refuses otherwise). A write failure becomes a red toast, never
/// a crash.
pub(crate) fn remember(
    cwd: &Path,
    scope: Option<zeroth::agent_memory::Scope>,
    entry: &str,
) -> Result<(PathBuf, Option<String>), String> {
    remember_in(
        cwd,
        zeroth_model::paths::home_dir().as_deref(),
        config_home().as_deref(),
        memory_budget(),
        scope,
        entry,
    )
}

/// [`remember`] with explicit paths and budget — the seam the tests drive.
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
    // Scope: an explicit `--global` (User) wins; otherwise the project file if
    // one exists, else the user file (launched in `~` or outside a repo). This
    // is the "`/remember` in `~` writes the user file" rule.
    let chosen = match scope {
        Some(explicit) => explicit,
        None if project_memory_file_at(cwd, home).is_some() => Scope::Project,
        None => Scope::User,
    };
    let path = match chosen {
        Scope::Project => project_memory_file_at(cwd, home)
            .ok_or_else(|| zeroth::i18n::tui::memory_not_in_project().to_string())?,
        Scope::User => user_memory_file_in(config_home)
            .ok_or_else(|| zeroth::i18n::tui::memory_no_config_home().to_string())?,
    };
    // A project file is titled by its root, not by the cwd that wrote it
    // (`repo/src` and `repo` share one file).
    let subject = if chosen == Scope::User {
        String::new()
    } else {
        path.parent().and_then(Path::parent).map_or_else(
            || cwd.display().to_string(),
            |root| root.display().to_string(),
        )
    };
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let upgraded = append_entry(
        &existing,
        chosen,
        &subject,
        chosen.free_form_section(),
        entry,
    );
    // Same policy as the `remember` tool: crossing the trigger compacts instead
    // of refusing, and keeps the pre-compaction file as a backup.
    let fitted = fit_budget(&upgraded, chosen, &subject, budget);
    // Compaction can only make room by dropping older items. If the entry just
    // written didn't survive, refuse the write — reporting success while
    // discarding what was just said would be a lie.
    if budget != 0 && (fitted.text.len() > budget || !fitted.text.contains(entry.trim())) {
        return Err(zeroth::i18n::tui::memory_full().to_string());
    }
    let note = if fitted.dropped > 0 {
        let backup = backup_before_compaction(&path, &existing)
            .ok()
            .map(|saved| saved.display().to_string());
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

// ===== timing and prompt knobs =====

/// The dummy's pre-stream pause, letting the status indicator show work before
/// the first chunk. Defaults to [`stream::STARTUP_DELAY`], overridden by
/// `ZEROTH_STARTUP_DELAY_MS` (the smoke suite runs short, one phase long). A
/// real backend's first-token latency replaces it.
pub(crate) fn startup_delay() -> Duration {
    std::env::var("ZEROTH_STARTUP_DELAY_MS")
        .ok()
        .and_then(|ms| ms.parse::<u64>().ok())
        .map_or(stream::STARTUP_DELAY, Duration::from_millis)
}

/// The dummy's pause between streamed reply pieces: [`stream::CHUNK_DELAY`],
/// overridden by `ZEROTH_CHUNK_DELAY_MS`. This is how the offline backend
/// imitates a model producing only a few tokens per second; the smoke suite's
/// slow-stream phase drives the inline pipeline at that pace. See
/// `docs/ui/slow-stream.md`.
pub(crate) fn chunk_delay() -> Duration {
    std::env::var("ZEROTH_CHUNK_DELAY_MS")
        .ok()
        .and_then(|ms| ms.parse::<u64>().ok())
        .map_or(stream::CHUNK_DELAY, Duration::from_millis)
}

/// The sampling temperature each request carries (`ZEROTH_TEMPERATURE`), or
/// `None` to leave the provider default.
pub(crate) fn temperature() -> Option<f32> {
    std::env::var("ZEROTH_TEMPERATURE")
        .ok()
        .and_then(|t| t.trim().parse::<f32>().ok())
}

/// `ZEROTH_STALL_MS` selects a test-only backend that ignores cancellation for
/// N milliseconds, mimicking a real network backend stuck in a blocking read
/// before its first token. The smoke suite uses it to prove Esc remains
/// responsive even then. In normal operation it is unset and changes nothing.
/// See `docs/input/interrupt.md`.
pub(crate) fn stall_ms() -> Option<u64> {
    std::env::var("ZEROTH_STALL_MS")
        .ok()
        .and_then(|ms| ms.parse::<u64>().ok())
}

/// `ZEROTH_CONTEXT_WINDOW` overrides the model's context window (and is the
/// only way to get a footer gauge on the dummy). Zero is ignored since it
/// would divide by nothing. See `docs/architecture/compact.md`.
pub(crate) fn context_window_override() -> Option<u64> {
    std::env::var("ZEROTH_CONTEXT_WINDOW")
        .ok()
        .and_then(|raw| raw.trim().parse().ok())
        .filter(|window| *window > 0)
}

/// The real backend's system prompt: the "Zeroth" persona
/// (`prompts/zeroth.md`), unless `ZEROTH_SYSTEM_PROMPT` replaces it. An empty
/// override means no system prompt at all — `with_system_prompt` drops blanks.
/// Either way the runtime environment (date, os, user, cwd) is folded in so the
/// agent has context awareness (`docs/architecture/environment.md`). Resolved
/// once at startup, so every backend the loop rebuilds (a `/model` switch, a
/// Ctrl+T thinking change, the capability probe) inherits it by clone.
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

/// An optional per-user note (`~/.zeroth/USER.md`, or
/// `$ZEROTH_CONFIG_DIR/USER.md`) appended to a non-empty system prompt, so
/// local developer/personal context stays out of the shared binary and repo.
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

    /// A throwaway checkout plus home/config dirs, with the memory seams
    /// already bound to it.
    struct Layout {
        _root: tempfile::TempDir,
        repo: PathBuf,
        home: PathBuf,
        cfg: PathBuf,
    }

    impl Layout {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let repo = root.path().join("repo");
            std::fs::create_dir_all(repo.join(".git")).unwrap();
            Self {
                repo,
                home: root.path().join("home"),
                cfg: root.path().join("cfg"),
                _root: root,
            }
        }

        fn remember(
            &self,
            scope: Option<zeroth::agent_memory::Scope>,
            entry: &str,
        ) -> Result<(PathBuf, Option<String>), String> {
            self.remember_with(MEMORY_MAX, scope, entry)
        }

        fn remember_with(
            &self,
            budget: usize,
            scope: Option<zeroth::agent_memory::Scope>,
            entry: &str,
        ) -> Result<(PathBuf, Option<String>), String> {
            remember_in(
                &self.repo,
                Some(&self.home),
                Some(&self.cfg),
                budget,
                scope,
                entry,
            )
        }

        fn load(&self, budget: usize) -> Option<String> {
            load_memory_in(&self.repo, Some(&self.home), Some(&self.cfg), budget)
        }

        fn project_file(&self) -> PathBuf {
            self.repo.join(".zeroth/memory.md")
        }
    }

    #[test]
    fn logout_masks_specific_and_generic_credentials_and_login_restores_resolution() {
        let dir = tempfile::tempdir().unwrap();
        let env_path = dir.path().join(".env");
        std::fs::write(
            &env_path,
            "OPENROUTER_API_KEY=old\nZEROTH_API_KEY=generic\n",
        )
        .unwrap();
        let providers = ProvidersFile::builtin();
        let after_logout =
            EnvFile::disconnect(&env_path, "openrouter", "OPENROUTER_API_KEY", &[]).unwrap();
        assert!(!is_configured(
            &providers,
            &EnvFile::parse(&after_logout),
            "openrouter"
        ));
        assert_eq!(
            resolve_api_key(&providers, &EnvFile::parse(&after_logout), "openrouter"),
            None
        );

        let after_login =
            EnvFile::activate(&env_path, "openrouter", "OPENROUTER_API_KEY", "fresh").unwrap();
        let resolved = resolve_api_key(&providers, &EnvFile::parse(&after_login), "openrouter");
        assert_eq!(resolved.as_deref(), Some("fresh"));
    }

    #[test]
    fn in_a_repo_remember_writes_the_project_file_and_load_reads_it_back() {
        let fixture = Layout::new();
        let (written, note) = fixture.remember(None, "make test needs RUSTFLAGS").unwrap();
        assert_eq!(note, None);
        assert_eq!(written, fixture.project_file(), "the project file");
        let body = std::fs::read_to_string(&written).unwrap();
        assert!(body.starts_with("# Project memory — "), "{body}");
        assert!(body.contains("- [u] make test needs RUSTFLAGS"), "{body}");

        let section = fixture.load(MEMORY_MAX).unwrap();
        assert!(section.contains(".zeroth/memory.md"));
        assert!(section.contains("project memory"));
        assert!(section.contains("make test needs RUSTFLAGS"));
    }

    #[test]
    fn launched_in_home_only_the_user_file_is_read_and_written() {
        // The home directory is never a project, even if it happens to hold a
        // `.git` (trust::is_project_root).
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        std::fs::create_dir_all(home.join(".git")).unwrap();
        let cfg = home.join(".zeroth");
        assert_eq!(project_memory_file_at(&home, Some(&home)), None);

        let (written, _) = remember_in(
            &home,
            Some(&home),
            Some(&cfg),
            MEMORY_MAX,
            None,
            "prefers diffs",
        )
        .unwrap();
        assert_eq!(written, cfg.join("memory.md"), "the user file, not project");
        let body = std::fs::read_to_string(&written).unwrap();
        assert!(body.starts_with("# User memory"), "{body}");

        let section = load_memory_in(&home, Some(&home), Some(&cfg), MEMORY_MAX).unwrap();
        assert!(!section.contains("project memory"), "{section}");
        assert!(section.contains("the user's memory"), "{section}");
    }

    #[test]
    fn a_repo_under_home_keeps_its_own_project_file() {
        // The deciding marker is `.git`, not being beneath home: ~/code/app
        // gets its own file.
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let repo = home.join("code/app");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let cfg = home.join(".zeroth");

        let (written, _) = remember_in(
            &repo,
            Some(&home),
            Some(&cfg),
            MEMORY_MAX,
            None,
            "cargo build first",
        )
        .unwrap();
        assert_eq!(written, repo.join(".zeroth/memory.md"));
    }

    #[test]
    fn global_writes_the_user_file_even_inside_a_repo() {
        let fixture = Layout::new();
        let (written, _) = fixture
            .remember(Some(zeroth::agent_memory::Scope::User), "terse answers")
            .unwrap();
        assert_eq!(written, fixture.cfg.join("memory.md"));
        assert!(
            !fixture.project_file().exists(),
            "the project file stays untouched"
        );
    }

    #[test]
    fn a_project_file_from_another_repo_is_never_loaded_here() {
        // Scope is structural: a fact written in repo_a must not surface in
        // repo_b.
        let root = tempfile::tempdir().unwrap();
        let repo_a = root.path().join("a");
        let repo_b = root.path().join("b");
        for repo in [&repo_a, &repo_b] {
            std::fs::create_dir_all(repo.join(".git")).unwrap();
        }
        let home = root.path().join("home");
        let cfg = root.path().join("cfg");
        remember_in(
            &repo_a,
            Some(&home),
            Some(&cfg),
            MEMORY_MAX,
            None,
            "fact about a",
        )
        .unwrap();

        assert_eq!(
            load_memory_in(&repo_b, Some(&home), Some(&cfg), MEMORY_MAX),
            None
        );
        let seen_in_a = load_memory_in(&repo_a, Some(&home), Some(&cfg), MEMORY_MAX).unwrap();
        assert!(seen_in_a.contains("fact about a"));
    }

    #[test]
    fn the_project_and_user_files_join_project_first() {
        let fixture = Layout::new();
        fixture.remember(None, "project fact").unwrap();
        fixture
            .remember(Some(zeroth::agent_memory::Scope::User), "user fact")
            .unwrap();

        let section = fixture.load(MEMORY_MAX).unwrap();
        let project = section.find("project memory").unwrap();
        let user = section.find("the user's memory").unwrap();
        assert!(project < user, "project comes first: {section}");
    }

    #[test]
    fn a_remember_refusal_never_touches_the_file() {
        let fixture = Layout::new();
        let err = fixture.remember(None, "https://x.test").unwrap_err();
        assert!(err.contains("URL"), "{err}");
        assert!(!fixture.project_file().exists());
    }

    #[test]
    fn a_full_file_compacts_keeps_the_new_entry_and_saves_a_backup() {
        let fixture = Layout::new();
        // The budget fits the skeleton plus one entry; a second one overflows.
        fixture.remember_with(480, None, &"a".repeat(150)).unwrap();
        let (_, note) = fixture
            .remember_with(480, None, &"b".repeat(150))
            .expect("the second write compacts rather than refuses");
        let note = note.expect("compaction reports what it dropped");
        assert!(
            note.contains("最老条目") || note.contains("oldest"),
            "{note}"
        );

        let seen = std::fs::read_to_string(fixture.project_file()).unwrap();
        assert!(seen.len() <= 480, "{}", seen.len());
        assert!(
            !seen.contains(&"a".repeat(150)),
            "the oldest entry made room"
        );
        assert!(seen.contains(&"b".repeat(150)), "新条目已写入");
        let backup = std::fs::read_to_string(fixture.repo.join(".zeroth/memory.md.bak")).unwrap();
        assert!(backup.contains(&"a".repeat(150)), "旧文件已备份");
    }

    #[test]
    fn a_zero_budget_disables_memory_entirely() {
        let fixture = Layout::new();
        fixture.remember(None, "fact").unwrap();
        assert_eq!(fixture.load(0), None, "a zero budget reads nothing at all");
    }

    #[test]
    fn reading_caps_at_the_budget_on_a_char_boundary() {
        let fixture = Layout::new();
        // Put an over-cap file in place directly, then read it small.
        let path = fixture.project_file();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            format!("# Project memory\n\n- {}\n", "😀".repeat(100)),
        )
        .unwrap();

        let section = fixture.load(60).unwrap();
        assert!(
            section.contains("memory truncated for context"),
            "the cut is marked: {section}"
        );
        assert!(
            section.len() <= 60 + zeroth::agent_memory::TRUNCATION_NOTE.len() + 300,
            "the body was cut down: {}",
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
            append_user_prompt_note("   ".into(), Some(dir.path())),
            "   "
        );
        assert_eq!(
            append_user_prompt_note("base".into(), Some(dir.path())),
            "base\n\nDeveloper: BlackCat"
        );
    }
}
