//! The `Skill` tool's boundary half (`docs/tools/skills.md`): find the skills on
//! disk, and run one `skill` call against them.
//!
//! `zeroth_providers::task`'s sibling — every rule lives in the pure
//! [`crate::skills`] module and this is the adapter that touches the
//! filesystem: the root walk ([`discover_skills`]) and the executor
//! ([`run_skill_tool`]), which reads a `SKILL.md` only when its instructions
//! are not already in this agent's context ([`LoadedSkills`]).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::skills::{
    SKILL_FILE_NAME, SKILL_LOADED_DISPLAY, SkillError, SkillMetadata, SkillRegistry, parse_skill,
    render_skill_body,
};
use zeroth_tools::{ToolCallRequest, ToolOutcome};

/// The built-in skills the binary carries, as `<name>/SKILL.md` → its bytes.
///
/// `frontend-design` teaches a distinctive, intentional approach to UI work;
/// `zeroth-project` teaches this project's own identity and commands
/// (`docs/tools/skills.md`). Search is **not** a skill: it is the native
/// `web_search`/`web_fetch` tools (`docs/tools/web-search.md`).
/// A skill is a *directory*, so extra files
/// are seeded too.
///
/// [`sync_builtin_skills`] writes exactly these, so what a session discovers
/// on a fresh install is what is authored in `prompts/skills/` — beside every
/// other `include_str!`'d markdown this crate embeds, and editable on disk
/// once it is there.
const BUILTIN_SKILL_FILES: [(&str, &[u8]); 4] = [
    (
        "frontend-design/SKILL.md",
        include_bytes!("../../../prompts/skills/frontend-design/SKILL.md"),
    ),
    // Apache-2.0 like this crate; carried so the attribution travels with
    // the seeded copy.
    (
        "frontend-design/LICENSE.txt",
        include_bytes!("../../../prompts/skills/frontend-design/LICENSE.txt"),
    ),
    (
        "zeroth-project/SKILL.md",
        include_bytes!("../../../prompts/skills/zeroth-project/SKILL.md"),
    ),
    // The project's own mark, at 256 px so the embed costs tens of kilobytes
    // rather than the 508 KB of the 1254 px original. A skill is a directory
    // on disk once seeded, so this is a file the body can point at rather
    // than a blob the model reads.
    (
        "zeroth-project/logo.png",
        include_bytes!("../../../prompts/skills/zeroth-project/logo.png"),
    ),
];

/// The skill directories, in precedence order — the **first** root to claim a
/// name wins, so a project can shadow a personal skill of the same name.
///
/// `override_dir` (`ZEROTH_SKILLS_DIR`) **replaces** the whole list, the
/// convention every other `*_DIR`/`*_FILE` override here follows
/// (`ZEROTH_CHECKPOINTS_DIR`, `ZEROTH_HOOKS_FILE`) — and the only
/// shape that gives a test run a hermetic set, since a merely-prepended root
/// would still leave the developer's own `~/.zeroth/skills` in every session.
///
/// `project_root` (the nearest `.git`, from
/// [`zeroth_fs::project_doc::find_project_root`]) is searched **after** the cwd
/// and skipped when it *is* the cwd: launching in `repo/src` must still find
/// the repo's own skills — the same walk-up `AGENTS.md` discovery does — while
/// the more specific directory keeps precedence over the more general one.
///
/// The personal `.zeroth/skills` hangs off `config_home` rather than
/// `$HOME` directly, so it follows `ZEROTH_CONFIG_DIR` like `hooks.json`,
/// `permissions.json` and `settings.json` do. Zeroth only discovers its own
/// `.zeroth/skills` roots (no `.claude/skills` compatibility). See
/// `docs/tools/skills.md`.
#[must_use]
pub fn skill_roots(
    cwd: &Path,
    project_root: Option<&Path>,
    config_home: Option<&Path>,
    home: Option<&Path>,
    override_dir: Option<&Path>,
) -> Vec<PathBuf> {
    if let Some(dir) = override_dir {
        return vec![dir.to_path_buf()];
    }
    let mut roots = Vec::new();
    // The home directory is **never a project** (the `trust::is_project_root`
    // rule, and the config home's own): launched in `~`, treating it as one
    // would read `~/.zeroth/skills` as "project skills" — a place a skill with
    // a forceful description can hijack the agent on an unrelated question.
    // Personal skills come from `config_home` only, not from the cwd rule.
    if home.is_none_or(|home| home != cwd) {
        roots.extend(project_dirs(cwd));
    }
    if let Some(root) =
        project_root.filter(|root| *root != cwd && home.is_none_or(|home| home != *root))
    {
        roots.extend(project_dirs(root));
    }
    if let Some(config_home) = config_home {
        roots.push(config_home.join("skills"));
    }
    roots
}

/// The per-directory skill root for a project.
fn project_dirs(dir: &Path) -> Vec<PathBuf> {
    vec![dir.join(".zeroth").join("skills")]
}

/// The root [`sync_builtin_skills`] writes into: `{config_home}/skills`, the
/// personal root the walk reads at row 5 — and **`None`** whenever
/// `ZEROTH_SKILLS_DIR` replaced the root list.
///
/// That refusal is the difference from the agent definitions, which seed into
/// their override (`subagent::user_agents_dir` in the kernel): a built-in agent
/// type *must* resolve, because `general-purpose` is the `agent` schema's
/// default, while a built-in skill is a convenience the session works without.
/// So the override is honoured literally — it says "these are the skills, and
/// only these", and writing one of ours into a directory the user curates
/// would both edit their set and un-hermetic every run that points the
/// variable at an empty temp dir.
#[must_use]
pub fn builtin_skills_dir(
    config_home: Option<&Path>,
    override_dir: Option<&Path>,
) -> Option<PathBuf> {
    if override_dir.is_some() {
        return None;
    }
    config_home.map(|home| home.join("skills"))
}

/// [`builtin_skills_dir`] with the `ZEROTH_SKILLS_DIR` read applied — the
/// boundary's entry point, sharing `override_dir` with
/// [`resolved_skill_roots`] so the variable is still read in one place.
#[must_use]
pub fn resolved_builtin_skills_dir(config_home: Option<&Path>) -> Option<PathBuf> {
    builtin_skills_dir(config_home, override_dir().as_deref())
}

/// The manifest under `root` naming the skill directories the last sync wrote
/// — the one fact that lets a later sync tell **our** leftovers from the
/// user's own skills (see [`sync_builtin_skills`]).
const BUILTIN_MANIFEST: &str = ".zeroth-builtin-skills";

/// Every built-in skill's directory name, sorted and de-duplicated.
fn builtin_skill_names() -> BTreeSet<&'static str> {
    BUILTIN_SKILL_FILES
        .iter()
        .filter_map(|(relative, _)| relative.split('/').next())
        .collect()
}

/// What the manifest says an earlier sync wrote: one `path<TAB>sha256:…`
/// line per built-in file, the fingerprint of the exact bytes we wrote.
///
/// A missing or unreadable manifest is empty: a first run has nothing of ours
/// to compare against, and a damaged one must never license a deletion. The
/// fingerprint is what lets a later launch tell **our untouched copy** (safe
/// to refresh) from **a copy the user edited** (never to be clobbered) — the
/// contract `docs/tools/skills.md` and Phase 102 both hold.
fn recorded_builtin_files(root: &Path) -> BTreeMap<String, String> {
    std::fs::read_to_string(root.join(BUILTIN_MANIFEST))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let (path, hash) = line.split_once('\t')?;
            let path = path.trim();
            (!path.is_empty()).then(|| (path.to_string(), hash.trim().to_string()))
        })
        .collect()
}

/// Sync the built-in skills into `root` idempotently
/// (`docs/tools/skills.md` *Built-in skills*):
///
/// - **Refresh** a built-in file the user has not edited, so a release that
///   improves a skill ships the improvement;
/// - **Keep** a built-in file the user *has* edited — their copy is theirs to
///   keep, and this is the difference from the old "write it if absent" seed;
/// - **Remove** a file an earlier sync wrote and this binary no longer carries
///   — a retired built-in — but only while the copy on disk is still ours;
/// - **Never touch** a directory the manifest does not name: a skill the user
///   wrote here is theirs.
///
/// The manifest (`BUILTIN_MANIFEST`) records each file's fingerprint, which is
/// what tells our untouched copy (safe to refresh) from an edited one (not).
/// Turning a built-in skill *off* is `/skills`, which persists — deleting the
/// folder only lasts until the next launch.
///
/// Failures are collected, never thrown: a read-only config home costs the
/// built-in skill, not the session.
pub fn sync_builtin_skills(root: &Path) -> Vec<SkillError> {
    let mut errors = Vec::new();
    let previous = recorded_builtin_files(root);
    // Files first: a crash between the two halves leaves every built-in
    // present, never a path recorded as ours that was not written.
    let mut manifest = String::new();
    for (relative, contents) in BUILTIN_SKILL_FILES {
        let path = root.join(relative);
        let written = previous.get(relative).map(String::as_str);
        let want = zeroth_model::trust::fingerprint(contents);
        // The three-way rule (`docs/tools/skills.md`): refresh our **untouched**
        // copy so a release's improvement lands; leave a copy the user **edited**
        // alone; write a file that is missing. "Untouched" is the fingerprint
        // matching what we wrote last time — the one fact that tells our copy
        // from the user's.
        let current = std::fs::read(&path).ok();
        // Write when the file is missing, when it is our untouched copy (a
        // refresh), or when it is a name we ship that the manifest never
        // recorded (the sync owns its names — a same-named hand-written skill
        // is replaced by the built-in). Leave it alone only when the manifest
        // recorded bytes that differ from what is on disk: a copy the user
        // edited, which is theirs to keep.
        let untouched = match &current {
            None => true,
            Some(bytes) => match written {
                None => true,
                Some(hash) => zeroth_model::trust::fingerprint(bytes) == hash,
            },
        };
        if untouched {
            if let Some(dir) = path.parent()
                && let Err(err) = std::fs::create_dir_all(dir)
            {
                errors.push(SkillError {
                    path: dir.to_path_buf(),
                    message: err.to_string(),
                });
                continue;
            }
            // Atomic: another session may be syncing the same built-ins in this
            // process, and a reader in between must never see half a `SKILL.md`
            // (`docs/architecture/multithread-core.md`).
            if let Err(err) = zeroth_fs::fsutil::write_atomic(&path, contents) {
                errors.push(SkillError {
                    path,
                    message: err.to_string(),
                });
                continue;
            }
        }
        // Record what is on disk now: our fresh write, or the user's edit (so a
        // later launch keeps recognising it as edited rather than ours).
        let hash = std::fs::read(&path)
            .map(|bytes| zeroth_model::trust::fingerprint(&bytes))
            .unwrap_or(want);
        manifest.push_str(relative);
        manifest.push('\t');
        manifest.push_str(&hash);
        manifest.push('\n');
    }
    // Then retire the files we wrote last time and no longer ship — only where
    // the copy on disk is still ours, so a retired built-in the user edited
    // survives as their own.
    let names = builtin_skill_names();
    for stale in previous.keys() {
        let first = stale.split('/').next().unwrap_or(stale);
        if names.contains(first) {
            continue;
        }
        let path = root.join(stale);
        let Some(hash) = previous.get(stale) else {
            continue;
        };
        let ours = std::fs::read(&path)
            .map(|bytes| zeroth_model::trust::fingerprint(&bytes) == *hash)
            .unwrap_or(false);
        if !ours {
            continue;
        }
        if let Err(err) = std::fs::remove_file(&path) {
            errors.push(SkillError {
                path: path.clone(),
                message: err.to_string(),
            });
        }
        // Remove the directory too when it is now empty (a retired single-file
        // skill), but never a directory that still holds the user's files.
        if let Some(dir) = path.parent()
            && std::fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_none())
            && let Err(err) = std::fs::remove_dir(dir)
        {
            errors.push(SkillError {
                path: dir.to_path_buf(),
                message: err.to_string(),
            });
        }
    }
    // Last the manifest, so it only ever names files that are present.
    if let Err(err) = zeroth_fs::fsutil::write_atomic(&root.join(BUILTIN_MANIFEST), &manifest) {
        errors.push(SkillError {
            path: root.join(BUILTIN_MANIFEST),
            message: err.to_string(),
        });
    }
    errors
}

/// Walk `roots` for `<root>/<name>/SKILL.md`, parsing each one's frontmatter.
///
/// Never fails a session: an unreadable root is skipped, and a `SKILL.md`
/// that will not parse is collected as a [`SkillError`] for the startup toast
/// — going quiet is what makes "my skill isn't being used" unanswerable.
#[must_use]
pub fn discover_skills(roots: &[PathBuf]) -> (Vec<SkillMetadata>, Vec<SkillError>) {
    let mut skills: Vec<SkillMetadata> = Vec::new();
    let mut errors = Vec::new();
    for root in roots {
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        // `read_dir` order is filesystem-defined; sort so a session's listing
        // (and so its prompt-cache prefix) is stable across runs.
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect();
        dirs.sort();
        for dir in dirs {
            let path = dir.join(SKILL_FILE_NAME);
            if !path.is_file() {
                continue;
            }
            let default_name = dir
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default()
                .to_string();
            let contents = match std::fs::read_to_string(&path) {
                Ok(contents) => contents,
                Err(err) => {
                    errors.push(SkillError {
                        path,
                        message: err.to_string(),
                    });
                    continue;
                }
            };
            match parse_skill(&contents, &default_name) {
                Ok(parsed) => {
                    // First root wins: a later root's same-named skill is
                    // shadowed, not a duplicate row in the listing.
                    if skills.iter().any(|skill| skill.name == parsed.name) {
                        continue;
                    }
                    skills.push(SkillMetadata {
                        name: parsed.name,
                        description: parsed.description,
                        dir,
                        path,
                    });
                }
                Err(err) => errors.push(SkillError {
                    path,
                    message: err.to_string(),
                }),
            }
        }
    }
    (skills, errors)
}

/// [`discover_skills`] over the roots this environment resolves to —
/// `ZEROTH_SKILLS_DIR` alone when it is set, else the project's, the
/// config home's, and `$HOME`'s. `config_home` is passed in rather than read
/// here so the override that moves it (`ZEROTH_CONFIG_DIR`) resolves once,
/// at the boundary, the way `llm::hooks::hooks_file_path` takes it.
#[must_use]
pub fn load_skills(
    cwd: &Path,
    config_home: Option<&Path>,
) -> (Vec<SkillMetadata>, Vec<SkillError>) {
    discover_skills(&resolved_skill_roots(cwd, config_home))
}

/// The roots this environment resolves to — [`skill_roots`] with the two
/// environment reads (`$HOME`, `ZEROTH_SKILLS_DIR`) and the `.git`
/// walk-up applied.
///
/// The **one** place those reads happen, so the `/skills` menu can name
/// exactly the roots the walk used: two call sites resolving them separately
/// is how a menu comes to advertise a directory nothing was ever read from.
#[must_use]
pub fn resolved_skill_roots(cwd: &Path, config_home: Option<&Path>) -> Vec<PathBuf> {
    let home = zeroth_model::paths::home_dir();
    let override_dir = override_dir();
    let project_root = zeroth_fs::project_doc::find_project_root(cwd);
    skill_roots(
        cwd,
        project_root.as_deref(),
        config_home,
        home.as_deref(),
        override_dir.as_deref(),
    )
}

/// `ZEROTH_SKILLS_DIR`, empty read as unset — the **one** place the
/// variable is read, shared by [`resolved_skill_roots`] (which it replaces the
/// roots of) and [`resolved_builtin_skills_dir`] (which it switches off).
fn override_dir() -> Option<PathBuf> {
    std::env::var_os("ZEROTH_SKILLS_DIR")
        .map(PathBuf::from)
        .filter(|dir| !dir.as_os_str().is_empty())
}

/// One `skill` call's arguments — the skill name, and nothing else.
///
/// Unknown fields are ignored rather than refused (serde's default), which is
/// what lets a `/resume` replay a call recorded back when the schema still
/// carried an `args` string: the field is dropped, the skill still loads.
#[derive(Debug, serde::Deserialize)]
struct SkillArgs {
    skill: String,
}

/// Successful skill loads still present in one agent's context.
///
/// Rebuild from the incoming messages at each turn, then reuse for every
/// call in that turn. The shared registry cannot own this state: subagents
/// have independent contexts, and compaction or a rewind can remove a body.
#[derive(Debug, Default)]
pub struct LoadedSkills {
    directories: BTreeSet<PathBuf>,
}

/// One message reduced to what a skill-load reconstruction needs.
///
/// The kernel adapts its wire history into this; the tool crate stays free of
/// provider message types.
pub enum SkillHistory<'a> {
    /// An assistant turn and the tool calls it asked for (id, name).
    Assistant { calls: Vec<(&'a str, &'a str)> },
    /// A tool result answering `call_id`.
    Tool { call_id: &'a str, text: &'a str },
    /// Anything else — prose, a different role, a non-text result.
    Other,
}

impl LoadedSkills {
    /// Recover loads from native skill call/result pairs, including resumed
    /// history. Only a rendered body counts, never a failure, a duplicate
    /// reminder, or user prose. Match the full directory header rather than
    /// the requested name: a hook may have loaded a different skill.
    #[must_use]
    pub fn from_history<'a>(
        registry: &SkillRegistry,
        messages: impl IntoIterator<Item = SkillHistory<'a>>,
        secrets: Option<&zeroth_model::secrets::SecretRegistry>,
    ) -> Self {
        let headers: Vec<_> = registry
            .snapshot()
            .into_iter()
            .map(|skill| {
                let header = render_skill_body(&skill.dir, "");
                let redacted = secrets.map(|secrets| secrets.redact(&header));
                (skill.dir, header, redacted)
            })
            .collect();
        let mut loaded = Self::default();
        let mut pending = BTreeSet::new();
        for message in messages {
            match message {
                SkillHistory::Assistant { calls } => {
                    pending = calls
                        .into_iter()
                        .filter(|(_, name)| crate::skills::is_skill_tool(name))
                        .map(|(id, _)| id)
                        .collect();
                }
                SkillHistory::Tool { call_id, text } => {
                    if !pending.remove(call_id) {
                        continue;
                    }
                    for (dir, header, redacted) in &headers {
                        // The executor masks results before recording them. Keep
                        // the raw form too, for loads predating a secret's addition.
                        if text.starts_with(header)
                            || redacted
                                .as_ref()
                                .is_some_and(|header| text.starts_with(header))
                        {
                            loaded.directories.insert(dir.clone());
                        }
                    }
                }
                SkillHistory::Other => {}
            }
        }
        loaded
    }
}

/// Run one `skill` call: load the named skill's body for the model, and
/// resolve the *cell* as the one-line `Successfully loaded skill`.
///
/// That split is [`ToolOutcome::context`] — the seam built for the ask tool —
/// so everything downstream is inherited: the green `ToolAnswered` event, the
/// recorded `context_output`, the context replay, the rollout round-trip.
/// See `docs/tools/skills.md`.
///
/// An unknown name resolves **red and recoverable** with the available names
/// listed, so the model can correct itself in the same turn.
/// Repeated successful loads return a short reminder without reading the file.
#[must_use]
pub fn run_skill_tool(
    registry: &SkillRegistry,
    loaded: &mut LoadedSkills,
    call: &ToolCallRequest,
) -> ToolOutcome {
    let args: SkillArgs = match zeroth_tools::parse_args(&call.arguments) {
        Ok(args) => args,
        Err(err) => return ToolOutcome::error(format!("Invalid skill arguments: {err}")),
    };
    let Some(skill) = registry.find(&args.skill) else {
        return ToolOutcome::error(unknown_skill_message(&args.skill, &registry.names()));
    };
    if loaded.directories.contains(&skill.dir) {
        return ToolOutcome::ok(format!(
            "Skill {} is already loaded. Follow its instructions; do not load it again.",
            skill.name
        ));
    }
    let contents = match std::fs::read_to_string(&skill.path) {
        Ok(contents) => contents,
        Err(err) => {
            return ToolOutcome::error(format!(
                "Could not read skill {}: {err}",
                skill.path.display()
            ));
        }
    };
    // Read fresh on the first load into this context. A failed read or parse
    // must remain retryable; only a successfully rendered body marks a load.
    let body = match parse_skill(&contents, &skill.name) {
        Ok(parsed) => parsed.body,
        Err(err) => {
            return ToolOutcome::error(format!("Skill {} could not be loaded: {err}", skill.name));
        }
    };
    let rendered = render_skill_body(&skill.dir, &body);
    loaded.directories.insert(skill.dir);
    ToolOutcome::ok(SKILL_LOADED_DISPLAY).with_context(rendered)
}

/// The recoverable error an unknown skill name resolves with.
fn unknown_skill_message(wanted: &str, available: &[String]) -> String {
    if available.is_empty() {
        return format!("Unknown skill: {wanted}. No skills are available in this session.");
    }
    format!(
        "Unknown skill: {wanted}. Available skills: {}.",
        available.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_skill(root: &Path, name: &str, contents: &str) {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(dir.join(SKILL_FILE_NAME), contents).expect("write");
    }

    fn skill_md(description: &str, body: &str) -> String {
        format!("---\ndescription: {description}\n---\n\n{body}\n")
    }

    fn call(arguments: &str) -> ToolCallRequest {
        ToolCallRequest {
            id: "c".to_string(),
            name: crate::skills::SKILL_TOOL_NAME.to_string(),
            arguments: arguments.to_string(),
        }
    }

    #[test]
    fn the_roots_run_project_first_then_personal() {
        // The personal `.zeroth/skills` hangs off the **config home**, not
        // raw $HOME, so it follows ZEROTH_CONFIG_DIR like every other
        // per-user file here (hooks.json, permissions.json, settings.json).
        let roots = skill_roots(
            Path::new("/work"),
            None,
            Some(Path::new("/cfg/.zeroth")),
            Some(Path::new("/home/u")),
            None,
        );
        assert_eq!(
            roots,
            vec![
                PathBuf::from("/work/.zeroth/skills"),
                PathBuf::from("/cfg/.zeroth/skills"),
            ]
        );
        assert!(
            roots
                .iter()
                .all(|root| !root.to_string_lossy().contains(".claude")),
            "Claude Code skill roots must not be scanned: {roots:?}"
        );
    }

    #[test]
    fn the_home_directory_is_never_a_project_root() {
        // The persona-skill incident: launched in `~`, the cwd rule used to
        // walk `~/.zeroth/skills` — the personal root — so a SKILL.md there
        // could hijack an unrelated question. Personal skills come from
        // `config_home` only.
        let home = Path::new("/home/u");
        let roots = skill_roots(
            home,
            Some(home),
            Some(Path::new("/cfg/.zeroth")),
            Some(home),
            None,
        );
        assert!(
            !roots.contains(&PathBuf::from("/home/u/.zeroth/skills")),
            "{roots:?}"
        );
        assert_eq!(roots, vec![PathBuf::from("/cfg/.zeroth/skills")]);
    }

    #[test]
    fn an_explicit_skills_dir_replaces_every_default_root() {
        // `*_DIR` overrides REPLACE here (ZEROTH_CHECKPOINTS_DIR,
        // ZEROTH_HOOKS_FILE) — and only a replacing override gives the
        // smoke suite a hermetic run, since a merely-prepended one still
        // leaves the developer's own ~/.zeroth/skills in every session.
        let roots = skill_roots(
            Path::new("/work"),
            Some(Path::new("/work/..")),
            Some(Path::new("/cfg/.zeroth")),
            Some(Path::new("/home/u")),
            Some(Path::new("/override")),
        );
        assert_eq!(roots, vec![PathBuf::from("/override")]);
    }

    #[test]
    fn a_homeless_environment_still_has_project_roots() {
        let roots = skill_roots(Path::new("/work"), None, None, None, None);
        assert_eq!(roots, vec![PathBuf::from("/work/.zeroth/skills")]);
    }

    #[test]
    fn the_project_root_is_searched_from_a_subdirectory() {
        // Launched in `repo/src`, the repo's own `.zeroth/skills` is still
        // the project's — the same walk-up `project_doc` does to the nearest
        // `.git`. The cwd's root stays in front so a more specific root
        // shadows a more general one.
        let roots = skill_roots(
            Path::new("/work/repo/src"),
            Some(Path::new("/work/repo")),
            None,
            None,
            None,
        );
        assert_eq!(
            roots,
            vec![
                PathBuf::from("/work/repo/src/.zeroth/skills"),
                PathBuf::from("/work/repo/.zeroth/skills"),
            ]
        );
    }

    #[test]
    fn a_project_root_that_is_the_cwd_adds_no_second_pass() {
        // The common case — launched at the repo root — must read its own
        // `.zeroth/skills` once, not twice.
        let roots = skill_roots(
            Path::new("/work"),
            Some(Path::new("/work")),
            None,
            None,
            None,
        );
        assert_eq!(roots, vec![PathBuf::from("/work/.zeroth/skills")]);
    }

    #[test]
    fn zeroth_project_skill_carries_self_identity_outside_main_prompt() {
        let main_prompt = include_str!("../../../prompts/zeroth.md");
        assert!(
            !main_prompt.contains("Black Cat"),
            "main coding prompt should stay lean without persona noise"
        );
        // The site URL belongs to the attribution templates the prompt asks the
        // agent to append, not to the prompt's own voice: it may appear only on
        // a "Generated with [Zeroth]" line.
        for line in main_prompt.lines() {
            if line.contains("https://zeroth.yxxbc.bid") {
                assert!(
                    line.contains("Generated with [Zeroth]"),
                    "the site URL may only appear in an attribution template: {line}"
                );
            }
        }
        assert!(main_prompt.contains("zeroth-project"));

        // `remember` can be turned off (`Settings::project_memory`,
        // `docs/state/agent-memory.md`), so the prompt must not order a call to
        // a tool the request may not offer: the instruction is conditional.
        for line in main_prompt.lines().filter(|l| l.contains("`remember`")) {
            assert!(
                line.contains("If a `remember` tool is offered")
                    || line.contains("remember` (save durable"),
                "the prompt may only ask for `remember` when it is offered: {line}"
            );
        }

        let tmp = tempfile::tempdir().expect("tempdir");
        let skills_dir = tmp.path().join("skills");
        let sync_errors = sync_builtin_skills(&skills_dir);
        assert!(sync_errors.is_empty(), "{sync_errors:?}");
        let (skills, errors) = discover_skills(&[skills_dir]);
        assert!(errors.is_empty(), "{errors:?}");
        let registry = SkillRegistry::new(skills);
        let call = ToolCallRequest {
            id: "call_self".into(),
            name: "skill".into(),
            arguments: r#"{"skill":"zeroth-project"}"#.into(),
        };
        let mut loaded = LoadedSkills::default();
        let outcome = run_skill_tool(&registry, &mut loaded, &call);
        let body = outcome.context.as_deref().unwrap_or(&outcome.output);
        assert!(outcome.ok, "{}", outcome.output);
        assert!(body.contains("yxxbc"), "{body}");
        assert!(body.contains("Black Cat"), "{body}");
        assert!(body.contains("https://zeroth.yxxbc.bid"), "{body}");
    }

    #[test]
    fn discovery_reads_every_skill_md_under_a_root() {
        let tmp = tempfile::tempdir().expect("tempdir");
        write_skill(tmp.path(), "commit", &skill_md("Make a commit.", "Do it."));
        write_skill(tmp.path(), "pdf", &skill_md("Read PDFs.", "Open it."));
        // A directory with no SKILL.md is not a skill — skipped in silence.
        std::fs::create_dir_all(tmp.path().join("not-a-skill")).expect("mkdir");

        let (skills, errors) = discover_skills(&[tmp.path().to_path_buf()]);
        assert!(errors.is_empty(), "{errors:?}");
        let names: Vec<&str> = skills.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["commit", "pdf"], "sorted, so the listing is stable");
        assert_eq!(skills[0].description, "Make a commit.");
        assert_eq!(skills[0].dir, tmp.path().join("commit"));
    }

    #[test]
    fn the_first_root_wins_a_name_collision() {
        let project = tempfile::tempdir().expect("tempdir");
        let home = tempfile::tempdir().expect("tempdir");
        write_skill(project.path(), "commit", &skill_md("Project one.", "P"));
        write_skill(home.path(), "commit", &skill_md("Personal one.", "H"));

        let (skills, _) =
            discover_skills(&[project.path().to_path_buf(), home.path().to_path_buf()]);
        assert_eq!(skills.len(), 1, "shadowed, not duplicated");
        assert_eq!(skills[0].description, "Project one.");
    }

    #[test]
    fn a_broken_skill_is_collected_and_the_rest_still_load() {
        let tmp = tempfile::tempdir().expect("tempdir");
        write_skill(tmp.path(), "good", &skill_md("Fine.", "Body."));
        write_skill(tmp.path(), "broken", "no frontmatter here\n");

        let (skills, errors) = discover_skills(&[tmp.path().to_path_buf()]);
        assert_eq!(skills.len(), 1, "one bad skill does not cost the rest");
        assert_eq!(skills[0].name, "good");
        assert_eq!(errors.len(), 1);
        assert!(errors[0].path.ends_with("broken/SKILL.md"), "{errors:?}");
        assert!(errors[0].message.contains("frontmatter"), "{errors:?}");
    }

    #[test]
    fn a_missing_root_is_not_an_error() {
        let (skills, errors) = discover_skills(&[PathBuf::from("/nope/does/not/exist")]);
        assert!(skills.is_empty());
        assert!(errors.is_empty(), "an absent root is normal: {errors:?}");
    }

    #[test]
    fn repeated_skill_loads_return_a_reminder_without_reading_the_file_again() {
        let tmp = tempfile::tempdir().expect("tempdir");
        write_skill(
            tmp.path(),
            "dataviz",
            &skill_md("Charts.", "Use the palette."),
        );
        let (skills, _) = discover_skills(&[tmp.path().to_path_buf()]);
        let registry = SkillRegistry::new(skills);

        let mut loaded = LoadedSkills::default();
        let first = run_skill_tool(&registry, &mut loaded, &call(r#"{"skill":"dataviz"}"#));
        assert!(
            first
                .context
                .expect("first load")
                .contains("Use the palette.")
        );
        std::fs::remove_file(tmp.path().join("dataviz/SKILL.md")).expect("rm");
        let repeated = run_skill_tool(&registry, &mut loaded, &call(r#"{"skill":" /DATAVIZ "}"#));
        assert!(
            repeated.ok,
            "a duplicate must not reread the file: {}",
            repeated.output
        );
        assert!(repeated.context.is_none(), "no second copy of the body");
        assert_eq!(
            repeated.output,
            "Skill dataviz is already loaded. Follow its instructions; do not load it again."
        );
    }

    #[test]
    fn failed_skill_loads_can_be_retried_after_the_file_is_repaired() {
        let tmp = tempfile::tempdir().expect("tempdir");
        write_skill(tmp.path(), "x", &skill_md("X.", "body"));
        let (skills, _) = discover_skills(&[tmp.path().to_path_buf()]);
        let registry = SkillRegistry::new(skills);
        let mut loaded = LoadedSkills::default();
        let request = call(r#"{"skill":"x"}"#);

        for arguments in ["not json", r#"{"skill":"missing"}"#] {
            assert!(!run_skill_tool(&registry, &mut loaded, &call(arguments)).ok);
        }
        std::fs::remove_file(tmp.path().join("x/SKILL.md")).expect("rm");
        assert!(!run_skill_tool(&registry, &mut loaded, &request).ok);
        write_skill(tmp.path(), "x", "broken frontmatter");
        assert!(!run_skill_tool(&registry, &mut loaded, &request).ok);
        write_skill(tmp.path(), "x", &skill_md("X.", "repaired instructions"));
        let repaired = run_skill_tool(&registry, &mut loaded, &request);
        assert!(repaired.ok);
        assert!(
            repaired
                .context
                .expect("body")
                .contains("repaired instructions")
        );
        assert!(
            run_skill_tool(&registry, &mut loaded, &request)
                .context
                .is_none()
        );
    }

    #[test]
    fn only_a_paired_skill_body_marks_a_load_in_incoming_context() {
        let tmp = tempfile::tempdir().expect("tempdir");
        write_skill(tmp.path(), "x", &skill_md("X.", "instructions"));
        let (skills, _) = discover_skills(&[tmp.path().to_path_buf()]);
        let registry = SkillRegistry::new(skills);
        let request = call(r#"{"skill":"x"}"#);
        let body = render_skill_body(&tmp.path().join("x"), "instructions");
        let assistant = |tool| SkillHistory::Assistant {
            calls: vec![("c", tool)],
        };
        let tool = |text| SkillHistory::Tool { call_id: "c", text };
        let cases = [
            vec![SkillHistory::Other],
            vec![tool(&body)],
            vec![assistant("read"), tool(&body)],
            vec![assistant("skill"), tool("other")],
            vec![assistant("skill"), SkillHistory::Other],
            vec![assistant("skill"), assistant("read"), tool(&body)],
            vec![assistant("skill"), tool("Could not read skill")],
            vec![assistant("skill"), tool(SKILL_LOADED_DISPLAY)],
            vec![
                assistant("skill"),
                tool("Skill x is already loaded. Follow its instructions; do not load it again."),
            ],
        ];
        for messages in cases {
            let mut loaded = LoadedSkills::from_history(&registry, messages, None);
            let outcome = run_skill_tool(&registry, &mut loaded, &request);
            assert!(outcome.ok && outcome.context.is_some());
        }
        let messages = vec![assistant("skill"), tool(&body)];
        let mut loaded = LoadedSkills::from_history(&registry, messages, None);
        assert!(
            run_skill_tool(&registry, &mut loaded, &request)
                .context
                .is_none()
        );
    }

    #[test]
    fn a_skill_body_with_a_secret_redacted_directory_still_counts_as_loaded() {
        use zeroth_model::secrets::{SecretDraft, SecretRegistry, SecretStore, SecretValue};

        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("private-skill-root");
        write_skill(&root, "x", &skill_md("X.", "instructions"));
        let (skills, _) = discover_skills(&[root]);
        let registry = SkillRegistry::new(skills);
        let mut store = SecretStore::new();
        store
            .apply(&SecretDraft {
                original: None,
                name: "SKILL_ROOT".into(),
                value: Some(SecretValue::new("private-skill-root")),
                context: String::new(),
            })
            .expect("secret");
        let secrets = SecretRegistry::new(store);
        let request = call(r#"{"skill":"x"}"#);
        let first = zeroth_tools::secrets::run_with_secrets(
            Some(&secrets),
            &request,
            &mut |_| {},
            |call, _| run_skill_tool(&registry, &mut LoadedSkills::default(), call),
        );
        let body = first.context.expect("body");
        assert!(body.contains("<secret:SKILL_ROOT>"));
        assert!(!body.contains("private-skill-root"));
        let messages = vec![
            SkillHistory::Assistant {
                calls: vec![("c", "skill")],
            },
            SkillHistory::Tool {
                call_id: "c",
                text: &body,
            },
        ];
        let mut loaded = LoadedSkills::from_history(&registry, messages, Some(&secrets));
        let repeated = run_skill_tool(&registry, &mut loaded, &request);
        assert!(
            repeated.ok && repeated.context.is_none(),
            "a masked path must not cause a reload"
        );
        // A secret added since the first load must not hide an earlier raw
        // header from the same reconstruction either.
        let unmasked_body =
            render_skill_body(&registry.find("x").expect("skill").dir, "instructions");
        let unmasked = vec![
            SkillHistory::Assistant {
                calls: vec![("c", "skill")],
            },
            SkillHistory::Tool {
                call_id: "c",
                text: &unmasked_body,
            },
        ];
        let mut loaded = LoadedSkills::from_history(&registry, unmasked, Some(&secrets));
        assert!(
            run_skill_tool(&registry, &mut loaded, &request)
                .context
                .is_none()
        );
    }

    #[test]
    fn skill_loads_are_independent_per_context_and_preserve_registry_gates() {
        let tmp = tempfile::tempdir().expect("tempdir");
        write_skill(tmp.path(), "x", &skill_md("X.", "instructions"));
        let (skills, _) = discover_skills(&[tmp.path().to_path_buf()]);
        let registry = SkillRegistry::new(skills);
        let shared = registry.clone();
        let mut lead = LoadedSkills::default();
        let request = call(r#"{"skill":"x"}"#);
        assert!(
            run_skill_tool(&registry, &mut lead, &request)
                .context
                .is_some()
        );
        let mut child = LoadedSkills::from_history(&shared, std::iter::empty(), None);
        assert!(
            run_skill_tool(&shared, &mut child, &request)
                .context
                .is_some()
        );
        registry.replace(registry.snapshot());
        assert!(
            run_skill_tool(&registry, &mut lead, &request)
                .context
                .is_none()
        );

        assert!(!registry.toggle("x"));
        let disabled = run_skill_tool(&registry, &mut lead, &request);
        assert!(!disabled.ok && disabled.output.contains("Unknown skill"));
        assert!(registry.toggle("x"));
        let enabled = run_skill_tool(&registry, &mut lead, &request);
        assert!(enabled.ok && enabled.context.is_none());
    }

    #[test]
    fn a_call_resolves_with_the_body_for_the_model_and_one_line_for_the_cell() {
        let tmp = tempfile::tempdir().expect("tempdir");
        write_skill(
            tmp.path(),
            "dataviz",
            &skill_md("Charts.", "# Charts\n\nUse the palette."),
        );
        let (skills, _) = discover_skills(&[tmp.path().to_path_buf()]);
        let registry = SkillRegistry::new(skills);

        let outcome = run_skill_tool(
            &registry,
            &mut LoadedSkills::default(),
            &call(r#"{"skill":"dataviz"}"#),
        );
        assert!(outcome.ok);
        assert_eq!(outcome.output, SKILL_LOADED_DISPLAY, "the cell's one row");
        let body = outcome.context.expect("the model reads the body");
        assert!(
            body.starts_with("Base directory for this skill: "),
            "{body}"
        );
        assert!(body.contains("# Charts\n\nUse the palette."), "{body}");
        assert!(outcome.tasks.is_none() && outcome.background.is_none());
    }

    #[test]
    fn a_body_documenting_dollar_arguments_reaches_the_model_intact() {
        // The executor renders the body with no substitution pass at all
        // (docs/tools/skills.md), so a skill whose instructions *talk about*
        // `$ARGUMENTS` hands the model those words rather than a blank.
        let tmp = tempfile::tempdir().expect("tempdir");
        write_skill(
            tmp.path(),
            "review-pr",
            &skill_md("Review a PR.", "Review PR $ARGUMENTS carefully."),
        );
        let (skills, _) = discover_skills(&[tmp.path().to_path_buf()]);
        let outcome = run_skill_tool(
            &SkillRegistry::new(skills),
            &mut LoadedSkills::default(),
            &call(r#"{"skill":"review-pr"}"#),
        );
        assert!(
            outcome
                .context
                .expect("body")
                .contains("Review PR $ARGUMENTS carefully."),
            "the body is handed over verbatim"
        );
    }

    #[test]
    fn a_stray_args_field_is_ignored_rather_than_refused() {
        // The parameter is gone from the schema, but a resumed rollout can
        // still replay a call recorded when it existed. Ignoring the field
        // keeps that load working; refusing it would break `/resume`.
        let tmp = tempfile::tempdir().expect("tempdir");
        write_skill(tmp.path(), "dataviz", &skill_md("Charts.", "# Charts"));
        let (skills, _) = discover_skills(&[tmp.path().to_path_buf()]);
        let outcome = run_skill_tool(
            &SkillRegistry::new(skills),
            &mut LoadedSkills::default(),
            &call(r#"{"skill":"dataviz","args":"revenue"}"#),
        );
        assert!(outcome.ok, "{}", outcome.output);
        let body = outcome.context.expect("body");
        assert!(body.contains("# Charts"), "{body}");
        assert!(
            !body.contains("revenue"),
            "the stray args never reach it: {body}"
        );
    }

    #[test]
    fn an_unknown_skill_is_red_and_recoverable() {
        // Red, with the names listed — so the model can correct itself in the
        // same turn rather than ending the round on an error.
        let registry = SkillRegistry::new(Vec::new());
        let outcome = run_skill_tool(
            &registry,
            &mut LoadedSkills::default(),
            &call(r#"{"skill":"nope"}"#),
        );
        assert!(!outcome.ok);
        assert!(
            outcome.output.contains("Unknown skill: nope"),
            "{}",
            outcome.output
        );
        assert!(
            outcome.context.is_none(),
            "no split: the cell says what the model reads"
        );
    }

    #[test]
    fn an_unknown_skill_lists_the_ones_there_are() {
        let tmp = tempfile::tempdir().expect("tempdir");
        write_skill(tmp.path(), "commit", &skill_md("Commit.", "b"));
        let (skills, _) = discover_skills(&[tmp.path().to_path_buf()]);
        let outcome = run_skill_tool(
            &SkillRegistry::new(skills),
            &mut LoadedSkills::default(),
            &call(r#"{"skill":"pdf"}"#),
        );
        assert!(
            outcome.output.contains("Available skills: commit."),
            "{}",
            outcome.output
        );
    }

    #[test]
    fn malformed_arguments_resolve_red_rather_than_panicking() {
        let outcome = run_skill_tool(
            &SkillRegistry::new(Vec::new()),
            &mut LoadedSkills::default(),
            &call("not json"),
        );
        assert!(!outcome.ok);
        assert!(
            outcome.output.starts_with("Invalid skill arguments"),
            "{}",
            outcome.output
        );
    }

    #[test]
    fn a_skill_whose_file_vanished_resolves_red() {
        let tmp = tempfile::tempdir().expect("tempdir");
        write_skill(tmp.path(), "gone", &skill_md("Gone.", "b"));
        let (skills, _) = discover_skills(&[tmp.path().to_path_buf()]);
        std::fs::remove_file(tmp.path().join("gone").join(SKILL_FILE_NAME)).expect("rm");

        let outcome = run_skill_tool(
            &SkillRegistry::new(skills),
            &mut LoadedSkills::default(),
            &call(r#"{"skill":"gone"}"#),
        );
        assert!(!outcome.ok);
        assert!(
            outcome.output.starts_with("Could not read skill"),
            "{}",
            outcome.output
        );
    }

    #[test]
    fn a_skill_edited_since_discovery_loads_its_new_body() {
        // Discovery does not freeze the body: an edit before this context
        // first loads the skill must reach the model.
        let tmp = tempfile::tempdir().expect("tempdir");
        write_skill(tmp.path(), "x", &skill_md("X.", "old body"));
        let (skills, _) = discover_skills(&[tmp.path().to_path_buf()]);
        let registry = SkillRegistry::new(skills);
        write_skill(tmp.path(), "x", &skill_md("X.", "new body"));

        let outcome = run_skill_tool(
            &registry,
            &mut LoadedSkills::default(),
            &call(r#"{"skill":"x"}"#),
        );
        assert!(outcome.context.expect("body").contains("new body"));
    }

    // ===== built-in skills (docs/tools/skills.md) =====

    #[test]
    fn skill_sync_keeps_edits_and_restores_each_deleted_file() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("skills");
        assert!(sync_builtin_skills(&root).is_empty());
        let dir = root.join("frontend-design");
        let skill = dir.join(SKILL_FILE_NAME);
        let reference = dir.join("LICENSE.txt");
        assert!(skill.is_file(), "frontend-design must be seeded");
        let original_skill = std::fs::read_to_string(&skill).expect("skill");
        let original_reference = std::fs::read_to_string(&reference).expect("license");
        write_skill(
            &root,
            "frontend-design",
            &skill_md("Mine.", "custom design workflow"),
        );
        std::fs::write(&reference, "custom license").expect("edit license");
        assert!(sync_builtin_skills(&root).is_empty());
        // An edited built-in is the user's to keep (Phase 102's contract, and
        // `docs/tools/skills.md`): a release never clobbers an edit.
        assert_eq!(
            std::fs::read_to_string(&skill).expect("read"),
            skill_md("Mine.", "custom design workflow")
        );
        assert_eq!(
            std::fs::read_to_string(&reference).expect("read"),
            "custom license"
        );
        std::fs::remove_file(&reference).expect("delete license");
        assert!(sync_builtin_skills(&root).is_empty());
        assert_eq!(
            std::fs::read_to_string(&reference).expect("restored"),
            original_reference
        );
        std::fs::remove_file(&skill).expect("delete skill");
        assert!(sync_builtin_skills(&root).is_empty());
        assert_eq!(
            std::fs::read_to_string(&skill).expect("restored"),
            original_skill
        );
    }

    #[test]
    fn a_sync_retires_a_built_in_this_binary_no_longer_carries() {
        // The manifest names what an earlier sync wrote; a name it lists that
        // this binary no longer ships is a retired built-in, and the directory
        // goes with it.
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("skills");
        assert!(sync_builtin_skills(&root).is_empty());
        let retired = root.join("retired-skill");
        std::fs::create_dir_all(&retired).expect("mkdir");
        let body = "old";
        std::fs::write(retired.join(SKILL_FILE_NAME), body).expect("write");
        let manifest = root.join(BUILTIN_MANIFEST);
        let mut names = std::fs::read_to_string(&manifest).expect("manifest");
        // Record the retired file **as we wrote it** (its fingerprint), so the
        // sync recognises the copy as ours and removes it.
        names.push_str(&format!(
            "retired-skill/SKILL.md\t{}\n",
            zeroth_model::trust::fingerprint(body.as_bytes())
        ));
        std::fs::write(&manifest, names).expect("record the retired name");

        assert!(sync_builtin_skills(&root).is_empty());

        assert!(!retired.exists(), "a retired built-in is removed");
        let manifest = std::fs::read_to_string(&manifest).expect("manifest");
        assert!(!manifest.contains("retired-skill"), "{manifest}");
    }

    #[test]
    fn a_sync_never_removes_a_skill_the_manifest_does_not_name() {
        // The whole reason the manifest exists: `~/.zeroth/skills` is where a
        // user writes their own skills too, and a mirror would delete them.
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("skills");
        assert!(sync_builtin_skills(&root).is_empty());
        write_skill(&root, "my-own-skill", &skill_md("Mine.", "my own body"));

        assert!(sync_builtin_skills(&root).is_empty());

        let path = root.join("my-own-skill").join(SKILL_FILE_NAME);
        assert_eq!(
            std::fs::read_to_string(&path).expect("kept"),
            skill_md("Mine.", "my own body")
        );
    }

    #[test]
    fn a_user_skill_that_shadows_a_built_in_name_is_overwritten_by_the_sync() {
        // A directory we ship *is* ours, whatever was there before: the sync
        // owns that name. Turning it off is `/skills`, not a local edit.
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().to_path_buf();
        write_skill(&root, "zeroth-project", &skill_md("Mine.", "my own body"));

        assert!(sync_builtin_skills(&root).is_empty());

        let seeded = std::fs::read_to_string(root.join("zeroth-project").join(SKILL_FILE_NAME))
            .expect("read");
        assert!(
            !seeded.contains("my own body"),
            "the built-in wins its name"
        );
        assert!(seeded.contains("zeroth-project"));
    }

    #[test]
    fn seeded_zeroth_project_is_listed_and_loads_on_demand() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("skills");
        assert!(sync_builtin_skills(&root).is_empty());
        let (skills, errors) = discover_skills(std::slice::from_ref(&root));
        assert!(errors.is_empty(), "{errors:?}");
        let registry = SkillRegistry::new(skills);
        let listing = registry.listing(crate::skills::listing_budget(None));
        assert!(listing.contains("zeroth-project"), "{listing}");
        assert!(
            !listing.contains("Use this skill for factual questions"),
            "body stays on demand"
        );

        let call = ToolCallRequest {
            id: "project".into(),
            name: "skill".into(),
            arguments: serde_json::json!({"skill": "zeroth-project"}).to_string(),
        };
        let outcome = run_skill_tool(&registry, &mut LoadedSkills::default(), &call);
        assert!(outcome.ok, "{}", outcome.output);
        let body = outcome.context.expect("loaded body");
        assert!(body.contains("zeroth.yxxbc.bid"));
    }

    #[test]
    fn zeroth_project_sync_overwrites_edits_and_restores_deleted_files() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("skills");
        write_skill(&root, "zeroth-project", &skill_md("Mine.", "custom notes"));
        assert!(sync_builtin_skills(&root).is_empty());
        let path = root.join("zeroth-project").join(SKILL_FILE_NAME);
        assert!(
            !std::fs::read_to_string(&path)
                .expect("read")
                .contains("custom notes")
        );
        std::fs::remove_file(&path).expect("delete");
        assert!(sync_builtin_skills(&root).is_empty());
        let (skills, errors) = discover_skills(&[root]);
        assert!(errors.is_empty(), "{errors:?}");
        assert!(skills.iter().any(|skill| skill.name == "zeroth-project"));
    }

    #[test]
    fn seeded_frontend_design_is_listed_and_carries_its_license() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("skills");
        assert!(sync_builtin_skills(&root).is_empty());
        let (skills, errors) = discover_skills(std::slice::from_ref(&root));
        assert!(errors.is_empty(), "{errors:?}");
        let registry = SkillRegistry::new(skills);
        let listing = registry.listing(crate::skills::listing_budget(None));
        assert!(listing.contains("- frontend-design: "), "{listing}");
        assert!(!listing.contains("design lead"), "body stays on demand");

        let call = ToolCallRequest {
            id: "design".into(),
            name: "skill".into(),
            arguments: serde_json::json!({"skill": "frontend-design"}).to_string(),
        };
        let outcome = run_skill_tool(&registry, &mut LoadedSkills::default(), &call);
        assert!(outcome.ok, "{}", outcome.output);
        let body = outcome.context.expect("loaded body");
        assert!(body.contains(&format!(
            "Base directory for this skill: {}",
            root.join("frontend-design").display()
        )));
        assert!(body.contains("design lead"));
        let license = std::fs::read_to_string(root.join("frontend-design").join("LICENSE.txt"))
            .expect("seeded license");
        assert!(license.contains("Apache License"));
    }

    #[test]
    fn the_built_in_skill_is_a_skill_this_crate_can_load() {
        // The seeded bytes are what a session then discovers, so a built-in
        // that will not parse ships a startup toast to every user.
        let mut skills = 0;
        for (path, contents) in BUILTIN_SKILL_FILES {
            let (dir, file) = path.split_once('/').expect("a <name>/<file> path");
            if file != SKILL_FILE_NAME {
                // A skill's other files (references, templates, scripts) ride
                // along; only the SKILL.md is parsed frontmatter.
                assert!(
                    BUILTIN_SKILL_FILES
                        .iter()
                        .any(|(other, _)| *other == format!("{dir}/{SKILL_FILE_NAME}")),
                    "{path} belongs to a skill that is seeded too"
                );
                continue;
            }
            skills += 1;
            let text = std::str::from_utf8(contents).expect("a text skill");
            let parsed = parse_skill(text, dir).expect("the built-in parses");
            assert_eq!(parsed.name, dir, "the frontmatter name matches its folder");
            assert!(
                !parsed.description.is_empty() && !parsed.description.ends_with('…'),
                "the listing carries the description whole, uncut: {}",
                parsed.description
            );
        }
        assert!(skills > 0, "the binary carries at least one built-in skill");
    }

    #[test]
    fn every_authored_built_in_file_is_embedded() {
        // A file authored under `prompts/skills/` ships only when it is
        // listed in `BUILTIN_SKILL_FILES`: one added there and forgotten here
        // passes every other test and is missing from every install. The
        // scripts' unit tests (`test_*`) stay in the repository on purpose,
        // and a bytecode cache is a local leftover of running them.
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../prompts/skills");
        let mut authored = Vec::new();
        let mut dirs = vec![root.clone()];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir)
                .expect("read prompts/skills")
                .flatten()
            {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.')
                    || name.starts_with("test_")
                    || name == "__pycache__"
                    || name.ends_with(".pyc")
                    || (dir == root && name == "README.md")
                {
                    continue;
                }
                let path = entry.path();
                if path.is_dir() {
                    dirs.push(path);
                } else {
                    let relative = path.strip_prefix(&root).expect("under the root");
                    authored.push(relative.to_string_lossy().into_owned());
                }
            }
        }
        assert!(!authored.is_empty(), "the walk found the authored skills");
        for relative in authored {
            assert!(
                BUILTIN_SKILL_FILES
                    .iter()
                    .any(|(path, _)| *path == relative),
                "prompts/skills/{relative} is authored but not in BUILTIN_SKILL_FILES"
            );
        }
    }

    #[test]
    fn every_extra_built_in_file_is_one_its_skill_points_at() {
        // A skill is a directory, so a built-in may seed reference files
        // beside its SKILL.md — but only the body can send the model to one.
        // A file nothing names is a file nothing reads, and the pointer's
        // other direction (the named file is really written) is
        // `seeding_writes_the_built_in_where_the_walk_finds_it`.
        for (path, _) in BUILTIN_SKILL_FILES {
            let (dir, file) = path.split_once('/').expect("a <name>/<file> path");
            if file == SKILL_FILE_NAME {
                continue;
            }
            let body = BUILTIN_SKILL_FILES
                .iter()
                .find(|(other, _)| *other == format!("{dir}/{SKILL_FILE_NAME}"))
                .map(|(_, contents)| *contents)
                .expect("the skill it belongs to");
            let body = std::str::from_utf8(body).expect("a text skill body");
            assert!(
                body.contains(file),
                "{path} is seeded but {dir}/{SKILL_FILE_NAME} never names it"
            );
        }
    }

    #[test]
    fn no_built_in_body_carries_a_placeholder_the_loader_would_eat() {
        // A skill body is rendered through the `${…SKILL_DIR}` expansion
        // before the model ever sees it, so a body that *documents* those
        // tokens has them rewritten out from under it: a live run read the
        // sentence naming both spellings as the same path twice, explaining
        // nothing. Detail that has to survive verbatim belongs in a sibling
        // file the model *reads* — which is also the multi-file pattern this
        // skill teaches. (`$ARGUMENTS` used to be the other half of this trap;
        // the `args` parameter that fed it is gone, so that token is ordinary
        // prose now.)
        for (path, contents) in BUILTIN_SKILL_FILES {
            if !path.ends_with(SKILL_FILE_NAME) {
                continue;
            }
            let dir = path.split('/').next().unwrap_or_default();
            let text = std::str::from_utf8(contents).expect("a text skill");
            let body = parse_skill(text, dir)
                .expect("the built-in parses")
                .body;
            let rendered = render_skill_body(Path::new("/seeded"), &body);
            // The body has to survive the render **verbatim** — a rewrite
            // anywhere inside it breaks this equality.
            assert_eq!(
                rendered,
                format!(
                    "Base directory for this skill: /seeded\n\n{}\n\n{body}",
                    crate::skills::SKILL_CONTENT_BOUNDARY
                ),
                "{path}: the loader rewrote the body's own text"
            );
        }
    }

    #[test]
    fn the_built_in_root_is_the_config_homes_skills_dir() {
        assert_eq!(
            builtin_skills_dir(Some(Path::new("/cfg/.zeroth")), None),
            Some(PathBuf::from("/cfg/.zeroth/skills")),
        );
    }

    #[test]
    fn an_override_root_is_never_seeded_into() {
        // ZEROTH_SKILLS_DIR means "these are the skills, and only these":
        // writing one of ours into it would both edit a directory the user
        // curates and un-hermetic every run that points the variable at an
        // empty temp dir.
        assert_eq!(
            builtin_skills_dir(
                Some(Path::new("/cfg/.zeroth")),
                Some(Path::new("/tmp/mine"))
            ),
            None,
        );
    }

    #[test]
    fn seeding_writes_the_built_in_where_the_walk_finds_it() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("skills");

        assert!(sync_builtin_skills(&root).is_empty(), "seeding succeeds");

        let (skills, errors) = discover_skills(std::slice::from_ref(&root));
        assert!(errors.is_empty(), "{errors:?}");
        assert!(
            skills.iter().any(|skill| skill.name == "frontend-design"),
            "the first launch's walk finds the seeded skill: {skills:?}"
        );
        // Every file of the skill, not just its SKILL.md: the body sends the
        // model to its sibling reference, and a pointer at a file the seed
        // skipped is worse than no pointer.
        for (relative, _) in BUILTIN_SKILL_FILES {
            assert!(
                root.join(relative).is_file(),
                "{relative} was seeded beside its SKILL.md"
            );
        }
    }

    #[test]
    fn a_second_sync_is_idempotent() {
        // Every launch runs it, so a second pass must change nothing —
        // neither a byte on disk nor a single error.
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("skills");
        assert!(sync_builtin_skills(&root).is_empty());
        // 字节而非字符串：skill 目录里现在有 logo.png，它不是 UTF-8。
        let snapshot = |root: &Path| -> Vec<(String, Vec<u8>)> {
            let mut files = Vec::new();
            let mut dirs = vec![root.to_path_buf()];
            while let Some(dir) = dirs.pop() {
                for entry in std::fs::read_dir(&dir).expect("read").flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        dirs.push(path);
                    } else {
                        let relative = path.strip_prefix(root).expect("under root");
                        files.push((
                            relative.to_string_lossy().into_owned(),
                            std::fs::read(&path).expect("read"),
                        ));
                    }
                }
            }
            files.sort();
            files
        };
        let first = snapshot(&root);
        assert!(sync_builtin_skills(&root).is_empty());
        assert_eq!(snapshot(&root), first);
    }
}
