//! File-system side of subagent definitions (`docs/agents/subagents.md`):
//! locate the `agents/*.md` files, and install the shipped defaults on first
//! use.
//!
//! It is the counterpart of `zeroth_providers::skill`. All of the rules sit in
//! the side-effect-free [`crate::subagents`] module; this file is only the
//! adapter that reads and writes directories.

use std::path::{Path, PathBuf};

use crate::subagents::{
    AGENT_FILE_EXT, AGENTS_DIR_NAME, AgentDefinition, AgentFileError, parse_agent,
};

/// Environment variable that relocates the whole agents search.
const AGENTS_DIR_ENV: &str = "ZEROTH_AGENTS_DIR";

/// The shipped kinds, compiled into the binary so they are available before
/// anything has been written to disk. Both the seeded files and the fallback
/// definitions (used when a walk finds no file bearing the same name) come
/// from these bytes.
///
/// The sources live in `prompts/agents/`, next to the other markdown this
/// crate embeds (`prompts/zeroth.md`, `prompts/subagent.md`, and so on).
/// Users edit the copy in their own agents directory; this array is merely
/// what ships inside the executable.
///
/// `general-purpose` comes first because it is the schema default of the
/// `agent` tool, which also makes it the first row in the listing shown to the
/// model.
const BUILTIN_FILES: [(&str, &str); 2] = [
    (
        "general-purpose.md",
        include_str!("../../../prompts/agents/general-purpose.md"),
    ),
    (
        "explore.md",
        include_str!("../../../prompts/agents/explore.md"),
    ),
];

/// Directories to search for definitions, most specific first. The first root
/// that supplies a name owns it, letting a project shadow a personal agent of
/// the same name.
///
/// `override_dir` (the `ZEROTH_AGENTS_DIR` variable) discards the computed
/// list entirely. That matches the other `*_DIR` overrides in this tree, and
/// it is the only way to give a test run a self-contained set of agents.
///
/// `project_root`, when known (the nearest `.git`), is searched after the
/// working directory. It is skipped if it equals the cwd: starting a session
/// in `repo/src` should still discover the repo's agents via the `AGENTS.md`
/// walk-up, while the narrower directory keeps priority.
///
/// There is deliberately no `.claude/agents` root, unlike
/// [`super::skill::skill_roots`]. A `SKILL.md` is inert text, whereas an agent
/// file chooses a model and a tool allowlist; quietly adopting another
/// product's agents would alter which model a task uses and what it can touch
/// (`docs/agents/subagents.md`).
#[must_use]
pub fn agent_roots(
    cwd: &Path,
    project_root: Option<&Path>,
    config_home: Option<&Path>,
    home: Option<&Path>,
    override_dir: Option<&Path>,
) -> Vec<PathBuf> {
    if let Some(dir) = override_dir {
        return vec![dir.to_path_buf()];
    }
    let is_home = |dir: &Path| home == Some(dir);
    let mut roots = Vec::with_capacity(3);
    // Home is not a project (same rule as skills, see
    // `docs/state/project-config.md`). Without this guard, launching in `~`
    // would read the config home's `agents/` twice, once as a project root.
    if !is_home(cwd) {
        roots.push(local_agents_dir(cwd));
    }
    if let Some(root) = project_root {
        if root != cwd && !is_home(root) {
            roots.push(local_agents_dir(root));
        }
    }
    roots.extend(config_home.map(|base| base.join(AGENTS_DIR_NAME)));
    roots
}

/// A single project-style agent directory: `{dir}/.zeroth/agents`.
fn local_agents_dir(dir: &Path) -> PathBuf {
    dir.join(".zeroth").join(AGENTS_DIR_NAME)
}

/// The roots for the current process: [`agent_roots`] after reading
/// `ZEROTH_AGENTS_DIR` and walking up to the nearest `.git`. Both the seeding
/// target and the walk go through here, so they cannot disagree.
#[must_use]
pub fn resolved_agent_roots(
    cwd: &Path,
    config_home: Option<&Path>,
    home: Option<&Path>,
) -> Vec<PathBuf> {
    let project = zeroth_fs::project_doc::find_project_root(cwd);
    let override_dir = env_override();
    agent_roots(
        cwd,
        project.as_deref(),
        config_home,
        home,
        override_dir.as_deref(),
    )
}

/// Where the shipped defaults get installed for the user: the override if one
/// is set (a hermetic run seeds its own directory), otherwise
/// `{config_home}/agents`.
#[must_use]
pub fn user_agents_dir(config_home: Option<&Path>) -> Option<PathBuf> {
    env_override().or_else(|| config_home.map(|base| base.join(AGENTS_DIR_NAME)))
}

/// Read `ZEROTH_AGENTS_DIR`; an empty value means "not set".
fn env_override() -> Option<PathBuf> {
    let value = std::env::var_os(AGENTS_DIR_ENV)?;
    let path = PathBuf::from(value);
    if path.as_os_str().is_empty() {
        None
    } else {
        Some(path)
    }
}

/// Put the shipped definitions into `dir`, leaving any file that already
/// exists untouched. A fresh install therefore has editable copies on disk;
/// an edited default is preserved; and a release that adds a default installs
/// it on the following launch (`docs/agents/subagents.md`).
///
/// Failures are returned rather than raised: an unwritable directory or file
/// becomes a startup toast, never a failed launch. The compiled-in copies
/// still back the types through [`with_builtins`].
#[must_use]
pub fn seed_default_agents(dir: &Path) -> Vec<AgentFileError> {
    if let Err(err) = std::fs::create_dir_all(dir) {
        return vec![AgentFileError {
            path: dir.to_path_buf(),
            message: err.to_string(),
        }];
    }
    BUILTIN_FILES
        .iter()
        .filter(|&&(name, _)| !dir.join(name).exists())
        .filter_map(|&(name, contents)| {
            let path = dir.join(name);
            // Atomic like the skill seeds: several bootstraps in one process
            // may target this directory at the same time
            // (`docs/architecture/multithread-core.md`).
            zeroth_fs::fsutil::write_atomic(&path, contents)
                .err()
                .map(|err| AgentFileError {
                    path,
                    message: err.to_string(),
                })
        })
        .collect()
}

/// The compiled-in definitions, parsed. Their `path` stays empty: no file was
/// read, and inventing one would point at a file that might not exist
/// ([`AgentDefinition::is_builtin`]).
#[must_use]
pub fn builtin_agents() -> Vec<AgentDefinition> {
    let mut agents = Vec::with_capacity(BUILTIN_FILES.len());
    for (file, contents) in BUILTIN_FILES {
        if let Ok(agent) = parse_agent(contents, &stem_of(Path::new(file))) {
            agents.push(agent);
        }
    }
    agents
}

/// The stem of a definition filename. When a file omits the frontmatter
/// `name`, this is the name it gets.
fn stem_of(path: &Path) -> String {
    let Some(stem) = path.file_stem().and_then(|value| value.to_str()) else {
        return String::new();
    };
    stem.to_owned()
}

/// List the definition files directly inside `root`, sorted.
///
/// `read_dir` returns entries in filesystem order; sorting keeps a session's
/// listing — and therefore its prompt-cache prefix — stable between runs.
fn definition_files(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| is_definition_file(path))
        .collect();
    files.sort();
    files
}

/// Whether `path` is a regular file with the agents extension (case aside).
fn is_definition_file(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case(AGENT_FILE_EXT))
}

/// Read and parse one definition, stamping it with the file it came from —
/// the path errors name and a browser opens.
fn read_definition(path: &Path) -> Result<AgentDefinition, AgentFileError> {
    let file_error = |err: &dyn std::fmt::Display| AgentFileError {
        path: path.to_path_buf(),
        message: err.to_string(),
    };
    let contents = std::fs::read_to_string(path).map_err(|err| file_error(&err))?;
    let mut agent = parse_agent(&contents, &stem_of(path)).map_err(|err| file_error(&err))?;
    agent.path = Some(path.to_path_buf());
    Ok(agent)
}

/// Split a name-collision test out of the walk for readability.
fn already_named(agents: &[AgentDefinition], name: &str) -> bool {
    agents.iter().any(|agent| agent.name == name)
}

/// Scan `roots` for `<root>/<name>.md` and parse every hit.
///
/// This never fails a session. An unreadable root is ignored, and a file that
/// will not parse is gathered into an [`AgentFileError`] for the toast:
/// staying silent would leave "why is my agent type missing?" unanswerable.
#[must_use]
pub fn discover_agents(roots: &[PathBuf]) -> (Vec<AgentDefinition>, Vec<AgentFileError>) {
    let mut agents: Vec<AgentDefinition> = Vec::new();
    let mut errors = Vec::new();
    for root in roots {
        for path in definition_files(root) {
            match read_definition(&path) {
                // The first root to claim a name wins; a later duplicate is
                // shadowed rather than shown as a second row.
                Ok(agent) if already_named(&agents, &agent.name) => {}
                Ok(agent) => agents.push(agent),
                Err(error) => errors.push(error),
            }
        }
    }
    (agents, errors)
}

/// Add the [`builtin_agents`] the walk did not see, at the **end** — the
/// lowest priority, so any file beats the copy compiled into the binary.
///
/// `general-purpose` is the default type named by the `agent` tool's schema,
/// and the tool relies on it existing. A read-only home, an unwritable
/// `ZEROTH_AGENTS_DIR`, or a file deleted mid-session must not leave the model
/// pointing at a default type that errors.
#[must_use]
pub fn with_builtins(
    found: (Vec<AgentDefinition>, Vec<AgentFileError>),
) -> (Vec<AgentDefinition>, Vec<AgentFileError>) {
    let (mut agents, errors) = found;
    for builtin in builtin_agents() {
        if !already_named(&agents, &builtin.name) {
            agents.push(builtin);
        }
    }
    (agents, errors)
}

/// The definitions available in this environment: the walk over
/// [`resolved_agent_roots`], topped up with the embedded defaults. Both the
/// bootstrap and the per-turn rescan call this.
#[must_use]
pub fn load_agents(
    cwd: &Path,
    config_home: Option<&Path>,
    home: Option<&Path>,
) -> (Vec<AgentDefinition>, Vec<AgentFileError>) {
    let roots = resolved_agent_roots(cwd, config_home, home);
    with_builtins(discover_agents(&roots))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subagents::{AgentModel, AgentTools};

    /// Call [`agent_roots`] with string literals and flatten the result into
    /// display strings, which keeps the assertions compact.
    fn resolve(
        cwd: &str,
        project: Option<&str>,
        config: Option<&str>,
        home: Option<&str>,
        override_dir: Option<&str>,
    ) -> Vec<String> {
        agent_roots(
            Path::new(cwd),
            project.map(Path::new),
            config.map(Path::new),
            home.map(Path::new),
            override_dir.map(Path::new),
        )
        .into_iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect()
    }

    /// Write a definition file under `dir`.
    fn write_definition(dir: &Path, name: &str, contents: &str) {
        std::fs::write(dir.join(name), contents).unwrap();
    }

    #[test]
    fn the_roots_run_cwd_then_project_then_config_home() {
        assert_eq!(
            resolve(
                "/repo/src",
                Some("/repo"),
                Some("/home/u/.zeroth"),
                None,
                None
            ),
            [
                "/repo/src/.zeroth/agents",
                "/repo/.zeroth/agents",
                "/home/u/.zeroth/agents",
            ]
        );
    }

    #[test]
    fn the_home_directory_is_never_a_project_agent_root() {
        assert_eq!(
            resolve(
                "/home/u",
                Some("/home/u"),
                Some("/home/u/.zeroth"),
                Some("/home/u"),
                None
            ),
            ["/home/u/.zeroth/agents"]
        );
    }

    #[test]
    fn the_project_root_is_skipped_when_it_is_the_cwd() {
        assert_eq!(
            resolve("/repo", Some("/repo"), None, None, None),
            ["/repo/.zeroth/agents"]
        );
    }

    #[test]
    fn no_claude_agents_root_is_ever_searched() {
        let searched = resolve("/repo", None, Some("/home/u/.zeroth"), None, None);
        assert!(
            searched.iter().all(|root| !root.contains(".claude")),
            "{searched:?}"
        );
    }

    #[test]
    fn the_override_replaces_the_whole_list() {
        assert_eq!(
            resolve(
                "/repo",
                Some("/repo"),
                Some("/home/u/.zeroth"),
                None,
                Some("/tmp/agents")
            ),
            ["/tmp/agents"]
        );
    }

    #[test]
    fn discovery_parses_each_file_and_the_first_root_wins_a_name() {
        let tmp = tempfile::tempdir().unwrap();
        let (first, second) = (tmp.path().join("first"), tmp.path().join("second"));
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        write_definition(
            &first,
            "explore.md",
            "---\ndescription: The project's own.\ntools: Read\n---\nbody\n",
        );
        write_definition(
            &second,
            "explore.md",
            "---\ndescription: The user's.\n---\n",
        );
        write_definition(
            &second,
            "reviewer.md",
            "---\ndescription: Reviews.\nmodel: kimi-k3\n---\n",
        );
        // A README next to the definitions is not itself a definition.
        write_definition(&second, "README.txt", "hello");

        let (agents, errors) = discover_agents(&[first.clone(), second]);
        assert!(errors.is_empty(), "{errors:?}");
        let names: Vec<&str> = agents.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["explore", "reviewer"]);

        let project_copy = &agents[0];
        assert_eq!(project_copy.description, "The project's own.");
        assert_eq!(project_copy.tools, AgentTools::parse("Read"));
        assert_eq!(
            project_copy.path.as_deref(),
            Some(first.join("explore.md").as_path()),
            "the walk stamps the file it read"
        );
        assert!(!project_copy.is_builtin());
        assert_eq!(agents[1].model, AgentModel::Named("kimi-k3".to_string()));
    }

    #[test]
    fn a_file_that_will_not_parse_is_collected_not_thrown() {
        let tmp = tempfile::tempdir().unwrap();
        write_definition(tmp.path(), "broken.md", "no frontmatter here");
        write_definition(tmp.path(), "good.md", "---\ndescription: ok\n---\n");

        let (agents, errors) = discover_agents(&[tmp.path().to_path_buf()]);
        assert_eq!(agents.len(), 1, "the good one still loads");
        assert_eq!(errors.len(), 1);
        assert!(errors[0].path.ends_with("broken.md"));
        assert!(!errors[0].message.is_empty());
    }

    #[test]
    fn a_missing_root_is_skipped_silently() {
        let (agents, errors) = discover_agents(&[PathBuf::from("/definitely/not/here")]);
        assert!(agents.is_empty());
        assert!(errors.is_empty(), "an absent root is not an error");
    }

    #[test]
    fn seeding_writes_the_builtins_once_and_never_overwrites_an_edit() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("agents");

        let first_run = seed_default_agents(&dir);
        assert!(first_run.is_empty(), "{first_run:?}");
        assert!(dir.join("explore.md").is_file());
        assert!(dir.join("general-purpose.md").is_file());

        // After an edit the file belongs to the user; a second launch must
        // leave it alone.
        write_definition(&dir, "explore.md", "---\ndescription: Mine.\n---\n");
        let second_run = seed_default_agents(&dir);
        assert!(second_run.is_empty(), "{second_run:?}");

        let (agents, _) = discover_agents(&[dir]);
        let explore = agents.iter().find(|a| a.name == "explore").unwrap();
        assert_eq!(explore.description, "Mine.");
    }

    #[test]
    fn the_builtins_parse_and_carry_the_documented_shape() {
        let builtins = builtin_agents();
        assert_eq!(builtins.len(), 2);
        let names: Vec<&str> = builtins.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, [crate::agents::GENERAL_PURPOSE, "explore"]);

        let general = &builtins[0];
        assert!(
            general.is_builtin(),
            "no file backs a compiled-in definition"
        );
        assert_eq!(
            general.model,
            AgentModel::Inherit,
            "general-purpose inherits the session's model"
        );
        assert_eq!(
            general.tools,
            AgentTools::All,
            "general-purpose gets every tool"
        );
        assert_eq!(
            general.system_prompt, None,
            "no body: general-purpose keeps the session's persona"
        );

        let explore = &builtins[1];
        assert!(explore.tools.allows("bash"));
        assert!(explore.tools.allows("read"));
        assert!(
            !explore.tools.allows("write") && !explore.tools.allows("edit"),
            "explore is read-only"
        );
        assert!(explore.tools.allows("skill"));
        assert!(
            explore.system_prompt.is_some(),
            "explore's body is its own system prompt"
        );
    }

    #[test]
    fn the_builtins_fill_in_for_a_type_the_walk_did_not_find() {
        let tmp = tempfile::tempdir().unwrap();
        write_definition(tmp.path(), "explore.md", "---\ndescription: Mine.\n---\n");

        let (agents, _) = with_builtins(discover_agents(&[tmp.path().to_path_buf()]));
        let names: Vec<&str> = agents.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(
            names,
            ["explore", crate::agents::GENERAL_PURPOSE],
            "the found one keeps precedence; the missing one is appended"
        );
        assert_eq!(agents[0].description, "Mine.");
    }
}
