//! Filesystem-facing half of the `Skill` tool (`docs/tools/skills.md`): it
//! locates skill directories and executes a single `skill` call.
//!
//! This module mirrors `zeroth_providers::task`: the pure rules live in
//! [`crate::skills`], while this adapter owns the disk. It walks the roots
//! ([`discover_skills`]) and executes calls ([`run_skill_tool`]); a `SKILL.md`
//! body is read only when this agent has not already seen it ([`LoadedSkills`]).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::skills::{
    SKILL_FILE_NAME, SKILL_LOADED_DISPLAY, SkillError, SkillMetadata, SkillRegistry, parse_skill,
    render_skill_body,
};
use zeroth_tools::{ToolCallRequest, ToolOutcome};

/// Built-in skills shipped inside the binary, keyed by `<name>/<file>`.
///
/// `frontend-design` covers intentional UI work; `zeroth-project` explains this
/// project's identity and commands (`docs/tools/skills.md`). Web search is a
/// native tool pair, `web_search`/`web_fetch`, rather than a skill
/// (`docs/tools/web-search.md`). Because a skill is a directory, companion
/// files are seeded alongside its `SKILL.md`.
///
/// [`sync_builtin_skills`] writes this exact set, so a fresh install sees the
/// content authored under `prompts/skills/` and embedded with `include_str!` /
/// `include_bytes!`; users may edit the on-disk copies afterwards.
const BUILTIN_SKILL_FILES: [(&str, &[u8]); 4] = [
    (
        "frontend-design/SKILL.md",
        include_bytes!("../../../prompts/skills/frontend-design/SKILL.md"),
    ),
    // Apache-2.0, matching this crate; shipped so the notice accompanies the seed.
    (
        "frontend-design/LICENSE.txt",
        include_bytes!("../../../prompts/skills/frontend-design/LICENSE.txt"),
    ),
    (
        "zeroth-project/SKILL.md",
        include_bytes!("../../../prompts/skills/zeroth-project/SKILL.md"),
    ),
    // The project mark at 256 px: a few tens of KB instead of the original
    // 1254 px / 508 KB. Once seeded this is an ordinary file the skill body can
    // reference, not image bytes pushed into model context.
    (
        "zeroth-project/logo.png",
        include_bytes!("../../../prompts/skills/zeroth-project/logo.png"),
    ),
];

/// Skill roots in precedence order. The first root that offers a name wins, so
/// project skills can override personal ones.
///
/// When `override_dir` (`ZEROTH_SKILLS_DIR`) is set it replaces the entire
/// list, matching the convention used by `ZEROTH_CHECKPOINTS_DIR` and
/// `ZEROTH_HOOKS_FILE`. Replacement is also what makes a test run hermetic: a
/// prepended root would still expose the developer's personal skills.
#[must_use]
pub fn skill_roots(
    cwd: &Path,
    project_root: Option<&Path>,
    config_home: Option<&Path>,
    user_home: Option<&Path>,
    override_dir: Option<&Path>,
) -> Vec<PathBuf> {
    if let Some(dir) = override_dir {
        return vec![dir.to_path_buf()];
    }
    let home_is_cwd = user_home.is_some_and(|user_home| user_home == cwd);
    let home_matches = |candidate: &Path| user_home.is_some_and(|user_home| user_home == candidate);

    let mut search_roots = Vec::new();
    // `~` is never a project. The `trust::is_project_root` rule and the config
    // home agree here: treating `~` as a project would expose
    // `~/.zeroth/skills` to unrelated questions, where a forceful description
    // could hijack the agent. Personal skills therefore come only from
    // `config_home`.
    if !home_is_cwd {
        search_roots.extend(project_skill_dirs(cwd));
    }
    if let Some(base) = project_root.filter(|base| *base != cwd && !home_matches(base)) {
        search_roots.extend(project_skill_dirs(base));
    }
    if let Some(config_home) = config_home {
        search_roots.push(config_home.join("skills"));
    }
    search_roots
}

/// The project-local skill root beneath one directory.
fn project_skill_dirs(dir: &Path) -> Vec<PathBuf> {
    vec![dir.join(".zeroth").join("skills")]
}

/// Where [`sync_builtin_skills`] seeds: `{config_home}/skills`, the personal
/// root also walked by [`skill_roots`]. Returns `None` when
/// `ZEROTH_SKILLS_DIR` replaces the root list.
///
/// The refusal matters: built-in agent definitions seed into their override
/// (`subagent::user_agents_dir`), because `general-purpose` must resolve as the
/// `agent` schema default, whereas skills are optional. An override literally
/// says "use these skills and no others"; writing ours into a curated
/// directory would both modify the user's set and spoil hermetic runs that
/// point the variable at an empty temp directory.
#[must_use]
pub fn builtin_skills_dir(
    config_home: Option<&Path>,
    override_dir: Option<&Path>,
) -> Option<PathBuf> {
    if override_dir.is_some() {
        return None;
    }
    config_home.map(|user_home| user_home.join("skills"))
}

/// [`builtin_skills_dir`] with `ZEROTH_SKILLS_DIR` already read. Shares the
/// override lookup with [`resolved_skill_roots`] so the environment variable is
/// consulted in one place.
#[must_use]
pub fn resolved_builtin_skills_dir(config_home: Option<&Path>) -> Option<PathBuf> {
    builtin_skills_dir(config_home, override_dir().as_deref())
}

/// Manifest under the sync root listing the skill directories written by the
/// previous sync; it is how a later sync distinguishes our leftovers from
/// skills owned by the user (see [`sync_builtin_skills`]).
const BUILTIN_MANIFEST: &str = ".zeroth-builtin-skills";

/// Directory names of every shipped skill, de-duplicated and sorted.
fn shipped_skill_dirs() -> BTreeSet<&'static str> {
    BUILTIN_SKILL_FILES
        .iter()
        .filter_map(|(relative, _)| relative.split('/').next())
        .collect()
}

/// Parse the manifest written by an earlier sync: one `path<TAB>sha256:...`
/// row per built-in file, holding the fingerprint of the exact bytes written.
///
/// A missing or unreadable manifest yields an empty map. A first run has no
/// records to compare, and corruption must never authorize a deletion. The
/// fingerprint distinguishes our untouched copy (refreshable) from a user edit
/// (never overwritten), the contract in `docs/tools/skills.md`.
fn manifest_entries(base: &Path) -> BTreeMap<String, String> {
    let Ok(manifest) = std::fs::read_to_string(base.join(BUILTIN_MANIFEST)) else {
        return BTreeMap::new();
    };
    manifest
        .lines()
        .filter_map(|line| {
            let (path, hash) = line.split_once('\t')?;
            match path.trim() {
                "" => None,
                path => Some((path.to_owned(), hash.trim().to_owned())),
            }
        })
        .collect()
}

fn file_fingerprint(bytes: &[u8]) -> String {
    zeroth_model::trust::fingerprint(bytes)
}

fn io_problem(path: &Path, err: &std::io::Error) -> SkillError {
    SkillError {
        path: path.to_path_buf(),
        message: err.to_string(),
    }
}

/// Seed the built-in skills into `base`, idempotently
/// (`docs/tools/skills.md`, *Built-in skills*):
///
/// - refresh a shipped file the user has not modified, so improved skills
///   arrive with a release;
/// - leave a modified built-in alone — the user's copy wins;
/// - delete a file an earlier sync created that this binary no longer ships,
///   but only when its fingerprint still matches ours;
/// - append this binary's file table to the manifest.
///
/// Files the manifest does not name are never touched. A skill the user edits
/// can therefore become the user's own even though it started as a seed.
#[must_use]
pub fn sync_builtin_skills(base: &Path) -> Vec<SkillError> {
    let mut faults = Vec::new();
    let previous = manifest_entries(base);
    let mut manifest = String::new();

    for (relative, payload) in BUILTIN_SKILL_FILES {
        let target = base.join(relative);
        let recorded = previous.get(relative).map(String::as_str);
        if let Err(err) = refresh_shipped_file(&target, payload, recorded) {
            faults.push(err);
            continue;
        }
        // Fingerprint what is on disk now: our fresh write, or the user's edit,
        // so later launches keep seeing the edit as theirs.
        let digest = std::fs::read(&target)
            .map(|bytes| file_fingerprint(&bytes))
            .unwrap_or_else(|_| file_fingerprint(payload));
        manifest.push_str(&format!("{relative}\t{digest}\n"));
    }

    faults.extend(retire_vanished_skills(base, &previous));

    let manifest_path = base.join(BUILTIN_MANIFEST);
    if let Err(err) = zeroth_fs::fsutil::write_atomic(&manifest_path, &manifest) {
        faults.push(io_problem(&manifest_path, &err));
    }
    faults
}

/// Write one shipped file unless the on-disk copy is missing or still ours.
fn refresh_shipped_file(
    target: &Path,
    payload: &[u8],
    recorded: Option<&str>,
) -> Result<(), SkillError> {
    let current = std::fs::read(target).ok();
    let untouched = match current.as_deref() {
        None => true,
        Some(_) if recorded.is_none() => true,
        Some(bytes) => recorded.is_some_and(|digest| file_fingerprint(bytes) == digest),
    };
    if !untouched {
        return Ok(());
    }
    if let Some(parent) = target.parent()
        && let Err(err) = std::fs::create_dir_all(parent)
    {
        return Err(io_problem(parent, &err));
    }
    zeroth_fs::fsutil::write_atomic(target, payload).map_err(|err| io_problem(target, &err))
}

/// Remove files recorded in the previous manifest whose skill directory this
/// binary no longer ships, provided the bytes still match what we wrote.
fn retire_vanished_skills(base: &Path, previous: &BTreeMap<String, String>) -> Vec<SkillError> {
    let shipped = shipped_skill_dirs();
    let mut faults = Vec::new();
    for (relative, digest) in previous {
        let owner = relative.split('/').next().unwrap_or(relative);
        if shipped.contains(owner) {
            continue;
        }
        let path = base.join(relative);
        let ours = std::fs::read(&path).is_ok_and(|bytes| file_fingerprint(&bytes) == *digest);
        if !ours {
            continue;
        }
        if let Err(err) = std::fs::remove_file(&path) {
            faults.push(io_problem(&path, &err));
        }
        // Drop the skill directory too once the retired file left it empty.
        if let Some(dir) = path.parent()
            && std::fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_none())
            && let Err(err) = std::fs::remove_dir(dir)
        {
            faults.push(io_problem(dir, &err));
        }
    }
    faults
}

/// Visit each `<root>/<name>/SKILL.md` under `search_roots` and parse its
/// frontmatter.
///
/// Discovery never aborts a session. Unreadable roots are skipped, while a
/// `SKILL.md` that fails to parse becomes a [`SkillError`] surfaced at startup;
/// silence is what would make "my skill was ignored" impossible to diagnose.
#[must_use]
pub fn discover_skills(search_roots: &[PathBuf]) -> (Vec<SkillMetadata>, Vec<SkillError>) {
    let mut skills: Vec<SkillMetadata> = Vec::new();
    let mut faults = Vec::new();
    for base in search_roots {
        let Ok(entries) = std::fs::read_dir(base) else {
            continue;
        };
        let mut dirs = directory_children(entries);
        dirs.sort();
        for dir in dirs {
            let path = dir.join(SKILL_FILE_NAME);
            if !path.is_file() {
                continue;
            }
            let fallback = dir
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default()
                .to_owned();
            let Ok(source) = std::fs::read_to_string(&path) else {
                if let Err(err) = std::fs::read(&path) {
                    faults.push(io_problem(&path, &err));
                }
                continue;
            };
            let parsed = match parse_skill(&source, &fallback) {
                Ok(parsed) => parsed,
                Err(err) => {
                    faults.push(SkillError {
                        path: path.clone(),
                        message: err.to_string(),
                    });
                    continue;
                }
            };
            // Earlier roots shadow later ones instead of duplicating rows.
            if skills.iter().any(|known| known.name == parsed.name) {
                continue;
            }
            skills.push(SkillMetadata {
                name: parsed.name,
                description: parsed.description,
                dir,
                path,
            });
        }
    }
    (skills, faults)
}

/// Collect the subdirectories in one `read_dir` stream. `read_dir` order is
/// filesystem-defined; callers sort so the listing, and the prompt-cache prefix
/// derived from it, is stable between runs.
fn directory_children(entries: std::fs::ReadDir) -> Vec<PathBuf> {
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect()
}

/// Discover skills under the roots [`resolved_skill_roots`] reports.
#[must_use]
pub fn load_skills(
    cwd: &Path,
    config_home: Option<&Path>,
) -> (Vec<SkillMetadata>, Vec<SkillError>) {
    discover_skills(&resolved_skill_roots(cwd, config_home))
}

/// [`skill_roots`] with `ZEROTH_SKILLS_DIR`, `ZEROTH_PROJECT_ROOT`,
/// `ZEROTH_CONFIG_HOME` and the home directory read in. The repository root is
/// located through `zeroth_providers::paths::project_root`, the same helper the
/// rest of the runtime trusts.
#[must_use]
pub fn resolved_skill_roots(cwd: &Path, config_home: Option<&Path>) -> Vec<PathBuf> {
    let home = zeroth_model::paths::home_dir();
    let project_root = zeroth_fs::project_doc::find_project_root(cwd);
    let override_dir = override_dir();
    skill_roots(
        cwd,
        project_root.as_deref(),
        config_home,
        home.as_deref(),
        override_dir.as_deref(),
    )
}

/// `ZEROTH_SKILLS_DIR`, when it names a non-empty path.
fn override_dir() -> Option<PathBuf> {
    std::env::var_os("ZEROTH_SKILLS_DIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// Arguments accepted by the `skill` tool. `args` was removed from the schema
/// but is tolerated when replayed from an older rollout (see
/// [`run_skill_tool`]).
#[derive(Debug, serde::Deserialize)]
struct SkillArgs {
    skill: String,
}

/// Skill bodies already present in one agent's context.
///
/// Reconstructed from incoming messages each turn and reused across that turn's
/// calls. The shared registry cannot hold this: subagents have separate
/// contexts, and compaction or a rewind can drop a body.
#[derive(Debug, Default)]
pub struct LoadedSkills {
    directories: BTreeSet<PathBuf>,
}

/// A message reduced to the fields a skill-load reconstruction needs.
///
/// The kernel adapts its provider-specific history into this type, keeping the
/// tool crate independent of message formats.
pub enum SkillHistory<'a> {
    /// An assistant turn together with the calls it made, as (id, name).
    Assistant { calls: Vec<(&'a str, &'a str)> },
    /// The tool result answering `call_id`.
    Tool { call_id: &'a str, text: &'a str },
    /// Anything else: prose, other roles, unrelated results.
    Other,
}

impl LoadedSkills {
    /// Rebuild loads from native skill call/result pairs, including resumed
    /// history. Only a successfully rendered body counts — never an error, a
    /// duplicate reminder, or user prose. The full directory header is matched
    /// rather than the requested name because a hook may have loaded a
    /// different skill.
    #[must_use]
    pub fn from_history<'a>(
        catalogue: &SkillRegistry,
        messages: impl IntoIterator<Item = SkillHistory<'a>>,
        secrets: Option<&zeroth_model::secrets::SecretRegistry>,
    ) -> Self {
        let headers: Vec<_> = catalogue
            .snapshot()
            .into_iter()
            .map(|skill| {
                let header = render_skill_body(&skill.dir, "");
                let redacted = secrets.map(|secrets| secrets.redact(&header));
                (skill.dir, header, redacted)
            })
            .collect();
        let mut seen = Self::default();
        let mut awaiting = BTreeSet::new();
        for message in messages {
            match message {
                SkillHistory::Assistant { calls } => {
                    awaiting = calls
                        .into_iter()
                        .filter(|(_, name)| crate::skills::is_skill_tool(name))
                        .map(|(id, _)| id)
                        .collect();
                }
                SkillHistory::Tool { call_id, text } => {
                    if !awaiting.remove(call_id) {
                        continue;
                    }
                    for (dir, header, redacted) in &headers {
                        // The executor masks secrets before recording results.
                        // The raw header is also accepted for loads that predate
                        // the secret being added.
                        if redacted
                            .as_ref()
                            .is_some_and(|masked| text.starts_with(masked))
                            || text.starts_with(header)
                        {
                            seen.directories.insert(dir.clone());
                        }
                    }
                }
                SkillHistory::Other => {}
            }
        }
        seen
    }
}

/// Execute one `skill` call: hand the model the skill's body as context and
/// resolve the cell with the one-line `Successfully loaded skill` message.
///
/// That separation uses [`ToolOutcome::context`], so the downstream behaviour
/// follows the ask tool: the green `ToolAnswered` event, `context_output` in
/// the rollout, context replay and the round-trip. See `docs/tools/skills.md`.
///
/// Unknown names resolve **red but recoverable**, listing the available names
/// so the model can correct itself within the same turn. A repeated successful
/// load returns a short reminder without touching the file.
#[must_use]
pub fn run_skill_tool(
    catalogue: &SkillRegistry,
    seen: &mut LoadedSkills,
    tool_req: &ToolCallRequest,
) -> ToolOutcome {
    let args: SkillArgs = match zeroth_tools::parse_args(&tool_req.arguments) {
        Ok(args) => args,
        Err(err) => return ToolOutcome::error(format!("Invalid skill arguments: {err}")),
    };
    let Some(skill) = catalogue.find(&args.skill) else {
        return ToolOutcome::error(missing_skill_error(&args.skill, &catalogue.names()));
    };
    if seen.directories.contains(&skill.dir) {
        return ToolOutcome::ok(format!(
            "Skill {} is already loaded. Follow its instructions; do not load it again.",
            skill.name
        ));
    }
    let source = match std::fs::read_to_string(&skill.path) {
        Ok(source) => source,
        Err(err) => {
            return ToolOutcome::error(format!(
                "Could not read skill {}: {err}",
                skill.path.display()
            ));
        }
    };
    // Read on each first load into a context. Failures stay retryable: a load
    // is recorded only after a body renders successfully.
    let body = match parse_skill(&source, &skill.name) {
        Ok(parsed) => parsed.body,
        Err(err) => {
            return ToolOutcome::error(format!("Skill {} could not be loaded: {err}", skill.name));
        }
    };
    let rendered = render_skill_body(&skill.dir, &body);
    seen.directories.insert(skill.dir);
    ToolOutcome::ok(SKILL_LOADED_DISPLAY).with_context(rendered)
}

/// The recoverable message returned for a name that is not in the registry.
fn missing_skill_error(wanted: &str, available: &[String]) -> String {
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

    fn seed_skill(base: &Path, name: &str, text_bytes: &str) {
        let dir = base.join(name);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(dir.join(SKILL_FILE_NAME), text_bytes).expect("write");
    }

    fn skill_doc(description: &str, body: &str) -> String {
        format!("---\ndescription: {description}\n---\n\n{body}\n")
    }

    fn tool_req(arguments: &str) -> ToolCallRequest {
        ToolCallRequest {
            id: "c".to_string(),
            name: crate::skills::SKILL_TOOL_NAME.to_string(),
            arguments: arguments.to_string(),
        }
    }

    #[test]
    fn roots_put_the_project_ahead_of_personal() {
        // The personal `.zeroth/skills` hangs off the **config home**, not
        // raw $HOME, so it follows ZEROTH_CONFIG_DIR like every other
        // per-user file here (hooks.json, permissions.json, settings.json).
        let search_roots = skill_roots(
            Path::new("/work"),
            None,
            Some(Path::new("/cfg/.zeroth")),
            Some(Path::new("/home/u")),
            None,
        );
        assert_eq!(
            search_roots,
            vec![
                PathBuf::from("/work/.zeroth/skills"),
                PathBuf::from("/cfg/.zeroth/skills"),
            ]
        );
        assert!(
            search_roots
                .iter()
                .all(|base| !base.to_string_lossy().contains(".claude")),
            "skill roots must not be scanned: {search_roots:?}"
        );
    }

    #[test]
    fn a_home_cwd_contributes_no_project_root() {
        // The persona-skill incident: launched in `~`, the cwd rule used to
        // walk `~/.zeroth/skills` — the personal root — so a SKILL.md there
        // could hijack an unrelated question. Personal skills come from
        // `config_home` only.
        let user_home = Path::new("/home/u");
        let search_roots = skill_roots(
            user_home,
            Some(user_home),
            Some(Path::new("/cfg/.zeroth")),
            Some(user_home),
            None,
        );
        assert!(
            !search_roots.contains(&PathBuf::from("/home/u/.zeroth/skills")),
            "{search_roots:?}"
        );
        assert_eq!(search_roots, vec![PathBuf::from("/cfg/.zeroth/skills")]);
    }

    #[test]
    fn the_env_override_supplants_all_default_roots() {
        // `*_DIR` overrides REPLACE here (ZEROTH_CHECKPOINTS_DIR,
        // ZEROTH_HOOKS_FILE) — and only a replacing override gives the
        // smoke suite a hermetic run, since a merely-prepended one still
        // leaves the developer's own ~/.zeroth/skills in every session.
        let search_roots = skill_roots(
            Path::new("/work"),
            Some(Path::new("/work/..")),
            Some(Path::new("/cfg/.zeroth")),
            Some(Path::new("/home/u")),
            Some(Path::new("/override")),
        );
        assert_eq!(search_roots, vec![PathBuf::from("/override")]);
    }

    #[test]
    fn without_home_project_roots_remain() {
        let search_roots = skill_roots(Path::new("/work"), None, None, None, None);
        assert_eq!(search_roots, vec![PathBuf::from("/work/.zeroth/skills")]);
    }

    #[test]
    fn a_nested_cwd_finds_the_repo_root() {
        // Launched in `repo/src`, the repo's own `.zeroth/skills` is still
        // the project's — the same walk-up `project_doc` does to the nearest
        // `.git`. The cwd's root stays in front so a more specific root
        // shadows a more general one.
        let search_roots = skill_roots(
            Path::new("/work/repo/src"),
            Some(Path::new("/work/repo")),
            None,
            None,
            None,
        );
        assert_eq!(
            search_roots,
            vec![
                PathBuf::from("/work/repo/src/.zeroth/skills"),
                PathBuf::from("/work/repo/.zeroth/skills"),
            ]
        );
    }

    #[test]
    fn cwd_equal_to_project_root_is_not_duplicated() {
        // The common case — launched at the repo root — must read its own
        // `.zeroth/skills` once, not twice.
        let search_roots = skill_roots(
            Path::new("/work"),
            Some(Path::new("/work")),
            None,
            None,
            None,
        );
        assert_eq!(search_roots, vec![PathBuf::from("/work/.zeroth/skills")]);
    }

    #[test]
    fn the_zeroth_project_skill_supplies_identity_beyond_the_prompt() {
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

        let scratch = tempfile::tempdir().expect("tempdir");
        let skills_dir = scratch.path().join("skills");
        let sync_errors = sync_builtin_skills(&skills_dir);
        assert!(sync_errors.is_empty(), "{sync_errors:?}");
        let (skills, faults) = discover_skills(&[skills_dir]);
        assert!(faults.is_empty(), "{faults:?}");
        let catalogue = SkillRegistry::new(skills);
        let tool_req = ToolCallRequest {
            id: "call_self".into(),
            name: "skill".into(),
            arguments: r#"{"skill":"zeroth-project"}"#.into(),
        };
        let mut seen = LoadedSkills::default();
        let result = run_skill_tool(&catalogue, &mut seen, &tool_req);
        let body = result.context.as_deref().unwrap_or(&result.output);
        assert!(result.ok, "{}", result.output);
        assert!(body.contains("yxxbc"), "{body}");
        assert!(body.contains("Black Cat"), "{body}");
        assert!(body.contains("https://zeroth.yxxbc.bid"), "{body}");
    }

    #[test]
    fn every_skill_md_in_a_root_is_discovered() {
        let scratch = tempfile::tempdir().expect("tempdir");
        seed_skill(scratch.path(), "commit", &skill_doc("Make a commit.", "Do it."));
        seed_skill(scratch.path(), "pdf", &skill_doc("Read PDFs.", "Open it."));
        // A directory with no SKILL.md is not a skill — skipped in silence.
        std::fs::create_dir_all(scratch.path().join("not-a-skill")).expect("mkdir");

        let (skills, faults) = discover_skills(&[scratch.path().to_path_buf()]);
        assert!(faults.is_empty(), "{faults:?}");
        let names: Vec<&str> = skills.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["commit", "pdf"], "sorted, so the listing is stable");
        assert_eq!(skills[0].description, "Make a commit.");
        assert_eq!(skills[0].dir, scratch.path().join("commit"));
    }

    #[test]
    fn earlier_roots_shadow_later_names() {
        let project = tempfile::tempdir().expect("tempdir");
        let user_home = tempfile::tempdir().expect("tempdir");
        seed_skill(project.path(), "commit", &skill_doc("Project one.", "P"));
        seed_skill(user_home.path(), "commit", &skill_doc("Personal one.", "H"));

        let (skills, _) =
            discover_skills(&[project.path().to_path_buf(), user_home.path().to_path_buf()]);
        assert_eq!(skills.len(), 1, "shadowed, not duplicated");
        assert_eq!(skills[0].description, "Project one.");
    }

    #[test]
    fn one_bad_skill_is_reported_without_blocking_others() {
        let scratch = tempfile::tempdir().expect("tempdir");
        seed_skill(scratch.path(), "good", &skill_doc("Fine.", "Body."));
        seed_skill(scratch.path(), "broken", "no frontmatter here\n");

        let (skills, faults) = discover_skills(&[scratch.path().to_path_buf()]);
        assert_eq!(skills.len(), 1, "one bad skill does not cost the rest");
        assert_eq!(skills[0].name, "good");
        assert_eq!(faults.len(), 1);
        assert!(faults[0].path.ends_with("broken/SKILL.md"), "{faults:?}");
        assert!(faults[0].message.contains("frontmatter"), "{faults:?}");
    }

    #[test]
    fn absent_roots_are_skipped_quietly() {
        let (skills, faults) = discover_skills(&[PathBuf::from("/nope/does/not/exist")]);
        assert!(skills.is_empty());
        assert!(faults.is_empty(), "an absent root is normal: {faults:?}");
    }

    #[test]
    fn a_second_load_yields_a_reminder_not_a_reread() {
        let scratch = tempfile::tempdir().expect("tempdir");
        seed_skill(
            scratch.path(),
            "dataviz",
            &skill_doc("Charts.", "Use the palette."),
        );
        let (skills, _) = discover_skills(&[scratch.path().to_path_buf()]);
        let catalogue = SkillRegistry::new(skills);

        let mut seen = LoadedSkills::default();
        let first = run_skill_tool(&catalogue, &mut seen, &tool_req(r#"{"skill":"dataviz"}"#));
        assert!(
            first
                .context
                .expect("first load")
                .contains("Use the palette.")
        );
        std::fs::remove_file(scratch.path().join("dataviz/SKILL.md")).expect("rm");
        let repeated = run_skill_tool(&catalogue, &mut seen, &tool_req(r#"{"skill":" /DATAVIZ "}"#));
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
    fn a_repaired_skill_can_be_loaded_again() {
        let scratch = tempfile::tempdir().expect("tempdir");
        seed_skill(scratch.path(), "x", &skill_doc("X.", "body"));
        let (skills, _) = discover_skills(&[scratch.path().to_path_buf()]);
        let catalogue = SkillRegistry::new(skills);
        let mut seen = LoadedSkills::default();
        let req = tool_req(r#"{"skill":"x"}"#);

        for arguments in ["not json", r#"{"skill":"missing"}"#] {
            assert!(!run_skill_tool(&catalogue, &mut seen, &tool_req(arguments)).ok);
        }
        std::fs::remove_file(scratch.path().join("x/SKILL.md")).expect("rm");
        assert!(!run_skill_tool(&catalogue, &mut seen, &req).ok);
        seed_skill(scratch.path(), "x", "broken frontmatter");
        assert!(!run_skill_tool(&catalogue, &mut seen, &req).ok);
        seed_skill(scratch.path(), "x", &skill_doc("X.", "repaired instructions"));
        let repaired = run_skill_tool(&catalogue, &mut seen, &req);
        assert!(repaired.ok);
        assert!(
            repaired
                .context
                .expect("body")
                .contains("repaired instructions")
        );
        assert!(
            run_skill_tool(&catalogue, &mut seen, &req)
                .context
                .is_none()
        );
    }

    #[test]
    fn only_matching_call_result_pairs_restore_loads() {
        let scratch = tempfile::tempdir().expect("tempdir");
        seed_skill(scratch.path(), "x", &skill_doc("X.", "instructions"));
        let (skills, _) = discover_skills(&[scratch.path().to_path_buf()]);
        let catalogue = SkillRegistry::new(skills);
        let req = tool_req(r#"{"skill":"x"}"#);
        let body = render_skill_body(&scratch.path().join("x"), "instructions");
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
            let mut seen = LoadedSkills::from_history(&catalogue, messages, None);
            let result = run_skill_tool(&catalogue, &mut seen, &req);
            assert!(result.ok && result.context.is_some());
        }
        let messages = vec![assistant("skill"), tool(&body)];
        let mut seen = LoadedSkills::from_history(&catalogue, messages, None);
        assert!(
            run_skill_tool(&catalogue, &mut seen, &req)
                .context
                .is_none()
        );
    }

    #[test]
    fn redacted_headers_still_restore_loads() {
        use zeroth_model::secrets::{SecretDraft, SecretRegistry, SecretStore, SecretValue};

        let scratch = tempfile::tempdir().expect("tempdir");
        let base = scratch.path().join("private-skill-root");
        seed_skill(&base, "x", &skill_doc("X.", "instructions"));
        let (skills, _) = discover_skills(&[base]);
        let catalogue = SkillRegistry::new(skills);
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
        let req = tool_req(r#"{"skill":"x"}"#);
        let first = zeroth_tools::secrets::run_with_secrets(
            Some(&secrets),
            &req,
            &mut |_| {},
            |tool_req, _| run_skill_tool(&catalogue, &mut LoadedSkills::default(), tool_req),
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
        let mut seen = LoadedSkills::from_history(&catalogue, messages, Some(&secrets));
        let repeated = run_skill_tool(&catalogue, &mut seen, &req);
        assert!(
            repeated.ok && repeated.context.is_none(),
            "a masked path must not cause a reload"
        );
        // A secret added since the first load must not hide an earlier raw
        // header from the same reconstruction either.
        let unmasked_body =
            render_skill_body(&catalogue.find("x").expect("skill").dir, "instructions");
        let unmasked = vec![
            SkillHistory::Assistant {
                calls: vec![("c", "skill")],
            },
            SkillHistory::Tool {
                call_id: "c",
                text: &unmasked_body,
            },
        ];
        let mut seen = LoadedSkills::from_history(&catalogue, unmasked, Some(&secrets));
        assert!(
            run_skill_tool(&catalogue, &mut seen, &req)
                .context
                .is_none()
        );
    }

    #[test]
    fn load_state_is_per_context_and_respects_gates() {
        let scratch = tempfile::tempdir().expect("tempdir");
        seed_skill(scratch.path(), "x", &skill_doc("X.", "instructions"));
        let (skills, _) = discover_skills(&[scratch.path().to_path_buf()]);
        let catalogue = SkillRegistry::new(skills);
        let shared = catalogue.clone();
        let mut lead = LoadedSkills::default();
        let req = tool_req(r#"{"skill":"x"}"#);
        assert!(
            run_skill_tool(&catalogue, &mut lead, &req)
                .context
                .is_some()
        );
        let mut child = LoadedSkills::from_history(&shared, std::iter::empty(), None);
        assert!(
            run_skill_tool(&shared, &mut child, &req)
                .context
                .is_some()
        );
        catalogue.replace(catalogue.snapshot());
        assert!(
            run_skill_tool(&catalogue, &mut lead, &req)
                .context
                .is_none()
        );

        assert!(!catalogue.toggle("x"));
        let disabled = run_skill_tool(&catalogue, &mut lead, &req);
        assert!(!disabled.ok && disabled.output.contains("Unknown skill"));
        assert!(catalogue.toggle("x"));
        let enabled = run_skill_tool(&catalogue, &mut lead, &req);
        assert!(enabled.ok && enabled.context.is_none());
    }

    #[test]
    fn a_call_returns_body_context_and_one_line_cell() {
        let scratch = tempfile::tempdir().expect("tempdir");
        seed_skill(
            scratch.path(),
            "dataviz",
            &skill_doc("Charts.", "# Charts\n\nUse the palette."),
        );
        let (skills, _) = discover_skills(&[scratch.path().to_path_buf()]);
        let catalogue = SkillRegistry::new(skills);

        let result = run_skill_tool(
            &catalogue,
            &mut LoadedSkills::default(),
            &tool_req(r#"{"skill":"dataviz"}"#),
        );
        assert!(result.ok);
        assert_eq!(result.output, SKILL_LOADED_DISPLAY, "the cell's one row");
        let body = result.context.expect("the model reads the body");
        assert!(
            body.starts_with("Base directory for this skill: "),
            "{body}"
        );
        assert!(body.contains("# Charts\n\nUse the palette."), "{body}");
        assert!(result.tasks.is_none() && result.background.is_none());
    }

    #[test]
    fn dollar_signs_in_bodies_survive_rendering() {
        // The executor renders the body with no substitution pass at all
        // (docs/tools/skills.md), so a skill whose instructions *talk about*
        // `$ARGUMENTS` hands the model those words rather than a blank.
        let scratch = tempfile::tempdir().expect("tempdir");
        seed_skill(
            scratch.path(),
            "review-pr",
            &skill_doc("Review a PR.", "Review PR $ARGUMENTS carefully."),
        );
        let (skills, _) = discover_skills(&[scratch.path().to_path_buf()]);
        let result = run_skill_tool(
            &SkillRegistry::new(skills),
            &mut LoadedSkills::default(),
            &tool_req(r#"{"skill":"review-pr"}"#),
        );
        assert!(
            result
                .context
                .expect("body")
                .contains("Review PR $ARGUMENTS carefully."),
            "the body is handed over verbatim"
        );
    }

    #[test]
    fn legacy_args_field_is_tolerated() {
        // The parameter is gone from the schema, but a resumed rollout can
        // still replay a call recorded when it existed. Ignoring the field
        // keeps that load working; refusing it would break `/resume`.
        let scratch = tempfile::tempdir().expect("tempdir");
        seed_skill(scratch.path(), "dataviz", &skill_doc("Charts.", "# Charts"));
        let (skills, _) = discover_skills(&[scratch.path().to_path_buf()]);
        let result = run_skill_tool(
            &SkillRegistry::new(skills),
            &mut LoadedSkills::default(),
            &tool_req(r#"{"skill":"dataviz","args":"revenue"}"#),
        );
        assert!(result.ok, "{}", result.output);
        let body = result.context.expect("body");
        assert!(body.contains("# Charts"), "{body}");
        assert!(
            !body.contains("revenue"),
            "the stray args never reach it: {body}"
        );
    }

    #[test]
    fn unknown_names_fail_red_but_recoverable() {
        // Red, with the names listed — so the model can correct itself in the
        // same turn rather than ending the round on an error.
        let catalogue = SkillRegistry::new(Vec::new());
        let result = run_skill_tool(
            &catalogue,
            &mut LoadedSkills::default(),
            &tool_req(r#"{"skill":"nope"}"#),
        );
        assert!(!result.ok);
        assert!(
            result.output.contains("Unknown skill: nope"),
            "{}",
            result.output
        );
        assert!(
            result.context.is_none(),
            "no split: the cell says what the model reads"
        );
    }

    #[test]
    fn unknown_names_are_listed_beside_available_ones() {
        let scratch = tempfile::tempdir().expect("tempdir");
        seed_skill(scratch.path(), "commit", &skill_doc("Commit.", "b"));
        let (skills, _) = discover_skills(&[scratch.path().to_path_buf()]);
        let result = run_skill_tool(
            &SkillRegistry::new(skills),
            &mut LoadedSkills::default(),
            &tool_req(r#"{"skill":"pdf"}"#),
        );
        assert!(
            result.output.contains("Available skills: commit."),
            "{}",
            result.output
        );
    }

    #[test]
    fn bad_json_returns_red_without_panic() {
        let result = run_skill_tool(
            &SkillRegistry::new(Vec::new()),
            &mut LoadedSkills::default(),
            &tool_req("not json"),
        );
        assert!(!result.ok);
        assert!(
            result.output.starts_with("Invalid skill arguments"),
            "{}",
            result.output
        );
    }

    #[test]
    fn a_deleted_skill_file_fails_red() {
        let scratch = tempfile::tempdir().expect("tempdir");
        seed_skill(scratch.path(), "gone", &skill_doc("Gone.", "b"));
        let (skills, _) = discover_skills(&[scratch.path().to_path_buf()]);
        std::fs::remove_file(scratch.path().join("gone").join(SKILL_FILE_NAME)).expect("rm");

        let result = run_skill_tool(
            &SkillRegistry::new(skills),
            &mut LoadedSkills::default(),
            &tool_req(r#"{"skill":"gone"}"#),
        );
        assert!(!result.ok);
        assert!(
            result.output.starts_with("Could not read skill"),
            "{}",
            result.output
        );
    }

    #[test]
    fn edits_after_discovery_are_read_at_load_time() {
        // Discovery does not freeze the body: an edit before this context
        // first loads the skill must reach the model.
        let scratch = tempfile::tempdir().expect("tempdir");
        seed_skill(scratch.path(), "x", &skill_doc("X.", "old body"));
        let (skills, _) = discover_skills(&[scratch.path().to_path_buf()]);
        let catalogue = SkillRegistry::new(skills);
        seed_skill(scratch.path(), "x", &skill_doc("X.", "new body"));

        let result = run_skill_tool(
            &catalogue,
            &mut LoadedSkills::default(),
            &tool_req(r#"{"skill":"x"}"#),
        );
        assert!(result.context.expect("body").contains("new body"));
    }

    // ===== built-in skills (docs/tools/skills.md) =====

    #[test]
    fn sync_retains_edits_and_rewrites_missing_files() {
        let scratch = tempfile::tempdir().expect("tempdir");
        let base = scratch.path().join("skills");
        assert!(sync_builtin_skills(&base).is_empty());
        let dir = base.join("frontend-design");
        let skill = dir.join(SKILL_FILE_NAME);
        let reference = dir.join("LICENSE.txt");
        assert!(skill.is_file(), "frontend-design must be seeded");
        let original_skill = std::fs::read_to_string(&skill).expect("skill");
        let original_reference = std::fs::read_to_string(&reference).expect("license");
        seed_skill(
            &base,
            "frontend-design",
            &skill_doc("Mine.", "custom design workflow"),
        );
        std::fs::write(&reference, "custom license").expect("edit license");
        assert!(sync_builtin_skills(&base).is_empty());
        // An edited built-in is the user's to keep (Phase 102's contract, and
        // `docs/tools/skills.md`): a release never clobbers an edit.
        assert_eq!(
            std::fs::read_to_string(&skill).expect("read"),
            skill_doc("Mine.", "custom design workflow")
        );
        assert_eq!(
            std::fs::read_to_string(&reference).expect("read"),
            "custom license"
        );
        std::fs::remove_file(&reference).expect("delete license");
        assert!(sync_builtin_skills(&base).is_empty());
        assert_eq!(
            std::fs::read_to_string(&reference).expect("restored"),
            original_reference
        );
        std::fs::remove_file(&skill).expect("delete skill");
        assert!(sync_builtin_skills(&base).is_empty());
        assert_eq!(
            std::fs::read_to_string(&skill).expect("restored"),
            original_skill
        );
    }

    #[test]
    fn stale_builtins_are_removed_on_sync() {
        // The manifest names what an earlier sync wrote; a name it lists that
        // this binary no longer ships is a retired built-in, and the directory
        // goes with it.
        let scratch = tempfile::tempdir().expect("tempdir");
        let base = scratch.path().join("skills");
        assert!(sync_builtin_skills(&base).is_empty());
        let retired = base.join("retired-skill");
        std::fs::create_dir_all(&retired).expect("mkdir");
        let body = "old";
        std::fs::write(retired.join(SKILL_FILE_NAME), body).expect("write");
        let manifest = base.join(BUILTIN_MANIFEST);
        let mut names = std::fs::read_to_string(&manifest).expect("manifest");
        // Record the retired file **as we wrote it** (its fingerprint), so the
        // sync recognises the copy as ours and removes it.
        names.push_str(&format!(
            "retired-skill/SKILL.md\t{}\n",
            zeroth_model::trust::fingerprint(body.as_bytes())
        ));
        std::fs::write(&manifest, names).expect("record the retired name");

        assert!(sync_builtin_skills(&base).is_empty());

        assert!(!retired.exists(), "a retired built-in is removed");
        let manifest = std::fs::read_to_string(&manifest).expect("manifest");
        assert!(!manifest.contains("retired-skill"), "{manifest}");
    }

    #[test]
    fn unlisted_skills_survive_sync() {
        // The whole reason the manifest exists: `~/.zeroth/skills` is where a
        // user writes their own skills too, and a mirror would delete them.
        let scratch = tempfile::tempdir().expect("tempdir");
        let base = scratch.path().join("skills");
        assert!(sync_builtin_skills(&base).is_empty());
        seed_skill(&base, "my-own-skill", &skill_doc("Mine.", "my own body"));

        assert!(sync_builtin_skills(&base).is_empty());

        let path = base.join("my-own-skill").join(SKILL_FILE_NAME);
        assert_eq!(
            std::fs::read_to_string(&path).expect("kept"),
            skill_doc("Mine.", "my own body")
        );
    }

    #[test]
    fn builtin_names_are_reclaimed_by_sync() {
        // A directory we ship *is* ours, whatever was there before: the sync
        // owns that name. Turning it off is `/skills`, not a local edit.
        let scratch = tempfile::tempdir().expect("tempdir");
        let base = scratch.path().to_path_buf();
        seed_skill(&base, "zeroth-project", &skill_doc("Mine.", "my own body"));

        assert!(sync_builtin_skills(&base).is_empty());

        let seeded = std::fs::read_to_string(base.join("zeroth-project").join(SKILL_FILE_NAME))
            .expect("read");
        assert!(
            !seeded.contains("my own body"),
            "the built-in wins its name"
        );
        assert!(seeded.contains("zeroth-project"));
    }

    #[test]
    fn the_seeded_zeroth_project_loads_when_asked() {
        let scratch = tempfile::tempdir().expect("tempdir");
        let base = scratch.path().join("skills");
        assert!(sync_builtin_skills(&base).is_empty());
        let (skills, faults) = discover_skills(std::slice::from_ref(&base));
        assert!(faults.is_empty(), "{faults:?}");
        let catalogue = SkillRegistry::new(skills);
        let listing = catalogue.listing(crate::skills::listing_budget(None));
        assert!(listing.contains("zeroth-project"), "{listing}");
        assert!(
            !listing.contains("Use this skill for factual questions"),
            "body stays on demand"
        );

        let tool_req = ToolCallRequest {
            id: "project".into(),
            name: "skill".into(),
            arguments: serde_json::json!({"skill": "zeroth-project"}).to_string(),
        };
        let result = run_skill_tool(&catalogue, &mut LoadedSkills::default(), &tool_req);
        assert!(result.ok, "{}", result.output);
        let body = result.context.expect("loaded body");
        assert!(body.contains("zeroth.yxxbc.bid"));
    }

    #[test]
    fn sync_repairs_the_zeroth_project_skill() {
        let scratch = tempfile::tempdir().expect("tempdir");
        let base = scratch.path().join("skills");
        seed_skill(&base, "zeroth-project", &skill_doc("Mine.", "custom notes"));
        assert!(sync_builtin_skills(&base).is_empty());
        let path = base.join("zeroth-project").join(SKILL_FILE_NAME);
        assert!(
            !std::fs::read_to_string(&path)
                .expect("read")
                .contains("custom notes")
        );
        std::fs::remove_file(&path).expect("delete");
        assert!(sync_builtin_skills(&base).is_empty());
        let (skills, faults) = discover_skills(&[base]);
        assert!(faults.is_empty(), "{faults:?}");
        assert!(skills.iter().any(|skill| skill.name == "zeroth-project"));
    }

    #[test]
    fn frontend_design_arrives_with_its_license() {
        let scratch = tempfile::tempdir().expect("tempdir");
        let base = scratch.path().join("skills");
        assert!(sync_builtin_skills(&base).is_empty());
        let (skills, faults) = discover_skills(std::slice::from_ref(&base));
        assert!(faults.is_empty(), "{faults:?}");
        let catalogue = SkillRegistry::new(skills);
        let listing = catalogue.listing(crate::skills::listing_budget(None));
        assert!(listing.contains("- frontend-design: "), "{listing}");
        assert!(!listing.contains("design lead"), "body stays on demand");

        let tool_req = ToolCallRequest {
            id: "design".into(),
            name: "skill".into(),
            arguments: serde_json::json!({"skill": "frontend-design"}).to_string(),
        };
        let result = run_skill_tool(&catalogue, &mut LoadedSkills::default(), &tool_req);
        assert!(result.ok, "{}", result.output);
        let body = result.context.expect("loaded body");
        assert!(body.contains(&format!(
            "Base directory for this skill: {}",
            base.join("frontend-design").display()
        )));
        assert!(body.contains("design lead"));
        let license = std::fs::read_to_string(base.join("frontend-design").join("LICENSE.txt"))
            .expect("seeded license");
        assert!(license.contains("Apache License"));
    }

    #[test]
    fn builtin_skills_parse_with_this_crates_loader() {
        // The seeded bytes are what a session then discovers, so a built-in
        // that will not parse ships a startup toast to every user.
        let mut skills = 0;
        for (path, text_bytes) in BUILTIN_SKILL_FILES {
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
            let text = std::str::from_utf8(text_bytes).expect("a text skill");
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
    fn each_authored_builtin_file_is_embedded() {
        // A file authored under `prompts/skills/` ships only when it is
        // listed in `BUILTIN_SKILL_FILES`: one added there and forgotten here
        // passes every other test and is missing from every install. The
        // scripts' unit tests (`test_*`) stay in the repository on purpose,
        // and a bytecode cache is a local leftover of running them.
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../prompts/skills");
        let mut authored = Vec::new();
        let mut dirs = vec![base.clone()];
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
                    || (dir == base && name == "README.md")
                {
                    continue;
                }
                let path = entry.path();
                if path.is_dir() {
                    dirs.push(path);
                } else {
                    let relative = path.strip_prefix(&base).expect("under the root");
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
    fn every_extra_file_is_referenced_by_its_skill() {
        // A skill is a directory, so a built-in may seed reference files
        // beside its SKILL.md — but only the body can send the model to one.
        // A file nothing names is a file nothing reads, and the pointer's
        // other direction (the named file is really written) is
        // `seeded_files_are_discoverable_by_the_walk`.
        for (path, _) in BUILTIN_SKILL_FILES {
            let (dir, file) = path.split_once('/').expect("a <name>/<file> path");
            if file == SKILL_FILE_NAME {
                continue;
            }
            let body = BUILTIN_SKILL_FILES
                .iter()
                .find(|(other, _)| *other == format!("{dir}/{SKILL_FILE_NAME}"))
                .map(|(_, text_bytes)| *text_bytes)
                .expect("the skill it belongs to");
            let body = std::str::from_utf8(body).expect("a text skill body");
            assert!(
                body.contains(file),
                "{path} is seeded but {dir}/{SKILL_FILE_NAME} never names it"
            );
        }
    }

    #[test]
    fn builtin_bodies_have_no_expandable_placeholders() {
        // A skill body is rendered through the `${…SKILL_DIR}` expansion
        // before the model ever sees it, so a body that *documents* those
        // tokens has them rewritten out from under it: a live run read the
        // sentence naming both spellings as the same path twice, explaining
        // nothing. Detail that has to survive verbatim belongs in a sibling
        // file the model *reads* — which is also the multi-file pattern this
        // skill teaches. (`$ARGUMENTS` used to be the other half of this trap;
        // the `args` parameter that fed it is gone, so that token is ordinary
        // prose now.)
        for (path, text_bytes) in BUILTIN_SKILL_FILES {
            if !path.ends_with(SKILL_FILE_NAME) {
                continue;
            }
            let dir = path.split('/').next().unwrap_or_default();
            let text = std::str::from_utf8(text_bytes).expect("a text skill");
            let body = parse_skill(text, dir).expect("the built-in parses").body;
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
    fn builtin_root_sits_under_the_config_home() {
        assert_eq!(
            builtin_skills_dir(Some(Path::new("/cfg/.zeroth")), None),
            Some(PathBuf::from("/cfg/.zeroth/skills")),
        );
    }

    #[test]
    fn env_override_disables_builtin_seeding() {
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
    fn seeded_files_are_discoverable_by_the_walk() {
        let scratch = tempfile::tempdir().expect("tempdir");
        let base = scratch.path().join("skills");

        assert!(sync_builtin_skills(&base).is_empty(), "seeding succeeds");

        let (skills, faults) = discover_skills(std::slice::from_ref(&base));
        assert!(faults.is_empty(), "{faults:?}");
        assert!(
            skills.iter().any(|skill| skill.name == "frontend-design"),
            "the first launch's walk finds the seeded skill: {skills:?}"
        );
        // Every file of the skill, not just its SKILL.md: the body sends the
        // model to its sibling reference, and a pointer at a file the seed
        // skipped is worse than no pointer.
        for (relative, _) in BUILTIN_SKILL_FILES {
            assert!(
                base.join(relative).is_file(),
                "{relative} was seeded beside its SKILL.md"
            );
        }
    }

    #[test]
    fn a_repeat_sync_changes_nothing() {
        // Every launch runs it, so a second pass must change nothing —
        // neither a byte on disk nor a single error.
        let scratch = tempfile::tempdir().expect("tempdir");
        let base = scratch.path().join("skills");
        assert!(sync_builtin_skills(&base).is_empty());
        // 字节而非字符串：skill 目录里现在有 logo.png，它不是 UTF-8。
        let snapshot = |base: &Path| -> Vec<(String, Vec<u8>)> {
            let mut files = Vec::new();
            let mut dirs = vec![base.to_path_buf()];
            while let Some(dir) = dirs.pop() {
                for entry in std::fs::read_dir(&dir).expect("read").flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        dirs.push(path);
                    } else {
                        let relative = path.strip_prefix(base).expect("under root");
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
        let first = snapshot(&base);
        assert!(sync_builtin_skills(&base).is_empty());
        assert_eq!(snapshot(&base), first);
    }
}
