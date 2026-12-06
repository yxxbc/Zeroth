//! The things the user has allowed to execute (`docs/state/config-review.md`):
//! hooks declared in their own and each project's `hooks.json`.
//!
//! Hooks fire shell commands on an event without going through the permission
//! prompt, so each command must be reviewed first. This module is the pure
//! side — identities, their classification, and the `trust.json` store; disk
//! access sits at the binary edge (`tui::trust`). A record is scoped to the
//! absolute path of the file it came from and lives in the config home, never
//! inside the project.
//!
//! A malformed active record fails closed and is never overwritten
//! ([`update_store`]). The legacy `mcp` key is skipped when reading and left
//! out when writing, with hook records untouched.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::hooks::{HookEvent, HooksFile};

/// `sha256:<hex>` over `bytes`; used by approvals from the older `/trust` era.
#[must_use]
pub fn fingerprint(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    format!("sha256:{hex}")
}

/// Should the project layer read config from `root` at all?
///
/// The **home directory never counts as a project** (the same instinct as
/// `checkpoint::cwd_scope`): without a `.git` ancestor the cwd is its own
/// root, and under `~` that would turn `{root}/.zeroth` into the user's
/// config home, rediscovering their `hooks.json` as project config. The
/// boundary simply skips the layer then; `tui::trust`'s per-file identity
/// guard covers the same collision when `ZEROTH_CONFIG_DIR` relocates the
/// config home.
#[must_use]
pub fn is_project_root(root: &Path, home: Option<&Path>) -> bool {
    home != Some(root)
}

/// The directory hooks see as the project — `$ZEROTH_PROJECT_DIR` and
/// `$CLAUDE_PROJECT_DIR` — from the session `cwd` and the nearest
/// `.git` ancestor-or-self found there. That root is used when it qualifies
/// under [`is_project_root`], otherwise the `cwd`. It is the root whose
/// `.zeroth/` the project layer reads, so a project's `hooks.json` can refer
/// to `${ZEROTH_PROJECT_DIR}/.zeroth/hooks/…` from any subdirectory
/// (`docs/tools/hooks.md`).
#[must_use]
pub fn hooks_project_dir(cwd: &Path, found: Option<&Path>, home: Option<&Path>) -> PathBuf {
    if let Some(root) = found
        && is_project_root(root, home)
    {
        root.to_path_buf()
    } else {
        cwd.to_path_buf()
    }
}

/// The hooks file belonging to a project: `{root}/.zeroth/hooks.json`.
#[must_use]
pub fn project_hooks_file(root: &Path) -> PathBuf {
    root.join(".zeroth/hooks.json")
}

/// The identity of a hook for trust purposes: which event fires it, the
/// matcher selecting it, the command it executes, and its effective timeout.
/// The timeout matters because it decides how long a guard may run before
/// failing open, so changing it needs a fresh review. `statusMessage` is
/// presentation only. Matchers pass through [`normalize_matcher`], collapsing
/// the match-everything spellings into one identity while keeping every
/// other difference — a padded matcher included.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HookIdentity {
    pub event: String,
    /// Empty when the group matches everything.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub matcher: String,
    pub command: String,
    /// Seconds before the runner gives up and fails open. Records written
    /// before this field existed omit it and take the historical default.
    #[serde(
        default = "default_hook_timeout_secs",
        skip_serializing_if = "is_default_hook_timeout"
    )]
    pub timeout_secs: u64,
}

fn default_hook_timeout_secs() -> u64 {
    crate::hooks::CommandHook::DEFAULT_TIMEOUT_SECS
}

fn is_default_hook_timeout(timeout_secs: &u64) -> bool {
    *timeout_secs == crate::hooks::CommandHook::DEFAULT_TIMEOUT_SECS
}

impl HookIdentity {
    /// The title shown in the review: `PreToolUse · bash`, or just `Stop`
    /// when the hook matches everything.
    #[must_use]
    pub fn label(&self) -> String {
        let base = if self.matcher.is_empty() {
            self.event.clone()
        } else if self.matcher.trim() != self.matcher {
            // Whitespace is significant: a padded matcher is a separate
            // hook, and the review must make that visible.
            format!("{} · \"{}\"", self.event, self.matcher)
        } else {
            format!("{} · {}", self.event, self.matcher)
        };
        if is_default_hook_timeout(&self.timeout_secs) {
            base
        } else {
            format!("{base} · timeout {}s", self.timeout_secs)
        }
    }
}

/// A group matcher in the form a hook identity stores: exactly what the
/// runner sees (`hooks::constraint` — no trimming, because ` Bash` and
/// `Bash` target different tools), with every match-everything spelling
/// (absent, empty, `*`) becoming the empty string.
#[must_use]
pub fn normalize_matcher(raw: Option<&str>) -> String {
    match crate::hooks::constraint(raw) {
        Some(matcher) => matcher.to_string(),
        None => String::new(),
    }
}

/// The identity of `handler` in `group` under `event`, provided it is a hook
/// that can actually run there — a recognised event and a handler the runner
/// accepts (`hooks::HookHandler::runnable_command`). Everything else yields
/// `None` regardless of trust, so the user is never asked about it.
#[must_use]
pub fn hook_identity(
    event: &str,
    group: &crate::hooks::MatcherGroup,
    handler: &crate::hooks::HookHandler,
) -> Option<HookIdentity> {
    HookEvent::from_name(event)?;
    Some(HookIdentity {
        event: event.to_string(),
        matcher: normalize_matcher(group.matcher.as_deref()),
        command: handler.runnable_command()?,
        timeout_secs: handler.runnable_timeout_secs()?,
    })
}

/// All runnable hooks in `file`, following the hook registry's event order
/// (the one `/hooks` browses) and listing each identity once.
#[must_use]
pub fn runnable_hooks(file: &HooksFile) -> Vec<HookIdentity> {
    let mut found: Vec<HookIdentity> = Vec::new();
    for event in HookEvent::ALL {
        let Some(groups) = file.hooks.get(event.name()) else {
            continue;
        };
        for group in groups {
            for handler in &group.hooks {
                match hook_identity(event.name(), group, handler) {
                    Some(identity) if !found.contains(&identity) => found.push(identity),
                    _ => {}
                }
            }
        }
    }
    found
}

/// A copy of `file` retaining only hooks for which `trusted` returns true —
/// what the runner receives. Handlers that cannot run (other types, unknown
/// events) stay put: they would not run either way, and the runner's warning
/// about skipping them still needs to say why.
#[must_use]
pub fn trusted_only(file: &HooksFile, trusted: &dyn Fn(&HookIdentity) -> bool) -> HooksFile {
    let mut filtered = file.clone();
    for (event, groups) in &mut filtered.hooks {
        for group in groups.iter_mut() {
            let plain = group.clone();
            group.hooks.retain(|handler| {
                hook_identity(event, &plain, handler).is_none_or(|identity| trusted(&identity))
            });
        }
    }
    filtered
}

/// The user's verdict on a hook.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookTrust {
    /// Present for this file, therefore it runs.
    Trusted,
    /// Not seen before; awaiting review.
    New,
    /// An edit of a trusted hook: a listed hook with the same event and
    /// matcher that the file no longer contains. `previous` holds its old
    /// command, shown as the review's `was:` line.
    Changed { previous: String },
}

/// A runnable hook paired with its verdict — see [`TrustFile::review_hooks`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookReview {
    pub identity: HookIdentity,
    pub trust: HookTrust,
}

/// The deserialized `trust.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TrustFile {
    /// hooks file → the hooks approved within it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    hooks: BTreeMap<String, Vec<HookIdentity>>,
    /// Read for compatibility only: old server decisions cannot influence
    /// hook trust and are thrown away without inspecting their contents.
    #[serde(
        default,
        rename = "mcp",
        skip_serializing,
        deserialize_with = "ignore_obsolete_mcp"
    )]
    obsolete_mcp: (),
    /// Approvals from the `/trust` era not yet migrated: project root → file
    /// → fingerprint of the bytes approved. Preserved across writes for
    /// projects not opened since, removed file by file as each migrates
    /// ([`TrustFile::migrate_legacy`]).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    projects: BTreeMap<String, LegacyProject>,
}

fn ignore_obsolete_mcp<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<(), D::Error> {
    serde::de::IgnoredAny::deserialize(deserializer)?;
    Ok(())
}

/// A single project's `/trust`-era approval: file → fingerprint of approved
/// bytes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct LegacyProject {
    #[serde(default)]
    files: BTreeMap<String, String>,
}

impl TrustFile {
    /// Parse the body of a `trust.json`. Blank text is an empty store.
    ///
    /// # Errors
    /// Returns the serde message if the text is not exactly this shape of
    /// JSON — unknown fields count, except the obsolete `mcp` key whose value
    /// is ignored. Callers fail closed (trust nothing) and report the error.
    pub fn parse(text: &str) -> Result<Self, String> {
        if text.trim().is_empty() {
            return Ok(Self::default());
        }
        serde_json::from_str(text).map_err(|err| err.to_string())
    }

    /// The store rendered as `trust.json` content, with a final newline.
    #[must_use]
    pub fn serialize(&self) -> String {
        let mut text = serde_json::to_string_pretty(self).unwrap_or_default();
        text.push('\n');
        text
    }

    /// Whether `identity` is approved in the hooks file `source`.
    #[must_use]
    pub fn is_hook_trusted(&self, source: &str, identity: &HookIdentity) -> bool {
        match self.hooks.get(source) {
            Some(list) => list.contains(identity),
            None => false,
        }
    }

    /// Every runnable hook of `file` (read from `source`) with its verdict,
    /// ordered as [`runnable_hooks`] gives them. A hook is trusted exactly
    /// when it is listed for this file, regardless of position. An unlisted
    /// hook is **changed** if a listed hook with the same event and matcher
    /// has disappeared from the file — each such old hook pairs with one
    /// untrusted hook, in order — and **new** otherwise.
    #[must_use]
    pub fn review_hooks(&self, source: &str, file: &HooksFile) -> Vec<HookReview> {
        let recorded = self.hooks.get(source).map_or(&[][..], Vec::as_slice);
        let current = runnable_hooks(file);
        let mut missing: Vec<&HookIdentity> = recorded
            .iter()
            .filter(|old| !current.contains(old))
            .collect();
        let mut reviews = Vec::with_capacity(current.len());
        for identity in current {
            let trust = if recorded.contains(&identity) {
                HookTrust::Trusted
            } else if let Some(at) = missing
                .iter()
                .position(|old| old.event == identity.event && old.matcher == identity.matcher)
            {
                HookTrust::Changed {
                    previous: missing.remove(at).command.clone(),
                }
            } else {
                HookTrust::New
            };
            reviews.push(HookReview { identity, trust });
        }
        reviews
    }

    /// Store a hooks decision for `source`, whose current parse is `file`:
    /// `trust` becomes approved, `distrust` loses approval, and the file's
    /// record is rewritten to the hooks it currently trusts — so one removed
    /// from the file disappears, and re-adding the same command asks again.
    /// The prior version of an edited hook that remains untrusted is retained
    /// so the next review can still describe it. Records for other hooks
    /// files are not touched.
    pub fn record_hooks(
        &mut self,
        source: &str,
        file: &HooksFile,
        trust: &[HookIdentity],
        distrust: &[HookIdentity],
    ) {
        let reviews = self.review_hooks(source, file);
        let mut approved: Vec<HookIdentity> = Vec::new();
        for review in &reviews {
            let identity = &review.identity;
            let trusted = (review.trust == HookTrust::Trusted || trust.contains(identity))
                && !distrust.contains(identity);
            if trusted && !approved.contains(identity) {
                approved.push(identity.clone());
            }
        }
        // Consume vanished records in review order, even when their
        // replacement was accepted. The old identity is never rebuilt from
        // the new one, because its timeout and command were never approved.
        let mut vanished: Vec<HookIdentity> = self
            .hooks
            .get(source)
            .into_iter()
            .flatten()
            .filter(|old| !reviews.iter().any(|review| review.identity == **old))
            .cloned()
            .collect();
        for review in &reviews {
            if !matches!(&review.trust, HookTrust::Changed { .. }) {
                continue;
            }
            let same_slot = |old: &HookIdentity| {
                old.event == review.identity.event && old.matcher == review.identity.matcher
            };
            if let Some(at) = vanished.iter().position(same_slot) {
                let old = vanished.remove(at);
                if !approved.contains(&review.identity) && !approved.contains(&old) {
                    approved.push(old);
                }
            }
        }
        if approved.is_empty() {
            self.hooks.remove(source);
        } else {
            self.hooks.insert(source.to_string(), approved);
        }
    }

    /// Migrate the `/trust` era's approvals for the project at `root`
    /// (`docs/state/config-review.md`). `/trust` approved whole files, pinned
    /// to their bytes; a file still at exactly those bytes keeps its approval
    /// here — its hooks recorded as trusted — and its old record is removed.
    /// A file edited since keeps its old record unread, because what was
    /// approved is no longer what is on disk. `hooks` carries the project's
    /// parsed file as `(absolute path, fingerprint of its bytes, parse)`.
    /// Returns whether anything migrated.
    pub fn migrate_legacy(&mut self, root: &str, hooks: Option<(&str, &str, &HooksFile)>) -> bool {
        let approved_at = |store: &Self, path: &str, fingerprint: &str| {
            store
                .projects
                .get(root)
                .and_then(|project| project.files.get(path))
                .is_some_and(|recorded| recorded == fingerprint)
        };
        let mut migrated = Vec::new();
        if let Some((path, fingerprint, file)) = hooks
            && approved_at(self, path, fingerprint)
        {
            self.record_hooks(path, file, &runnable_hooks(file), &[]);
            migrated.push(path);
        }
        if let Some(project) = self.projects.get_mut(root) {
            for path in &migrated {
                project.files.remove(*path);
            }
            if project.files.is_empty() {
                self.projects.remove(root);
            }
        }
        !migrated.is_empty()
    }
}

/// Apply `change` to the store held in `existing` and return the text to
/// write. Every decision goes through this read-modify-write against the file
/// **as it is at decision time**, so simultaneous sessions cannot erase one
/// another's answers. An empty `existing` (no file yet) is an empty store.
///
/// # Errors
/// Returns the parse error if `existing` is not a store this module
/// understands: a malformed file is never overwritten — the user's earlier
/// decisions remain in it until the typo is fixed — so the caller keeps this
/// decision for the session only and reports the problem.
pub fn update_store(existing: &str, change: impl FnOnce(&mut TrustFile)) -> Result<String, String> {
    let mut store = TrustFile::parse(existing)?;
    change(&mut store);
    Ok(store.serialize())
}

#[cfg(test)]
mod tests {
    use super::*;

    const USER_SRC: &str = "/home/u/.zeroth/hooks.json";
    const REPO_SRC: &str = "/repo/.zeroth/hooks.json";

    fn parse(text: &str) -> HooksFile {
        HooksFile::parse(text).expect("fixture parses")
    }

    fn identity(event: &str, matcher: &str, command: &str) -> HookIdentity {
        HookIdentity {
            event: event.to_string(),
            matcher: matcher.to_string(),
            command: command.to_string(),
            timeout_secs: crate::hooks::CommandHook::DEFAULT_TIMEOUT_SECS,
        }
    }

    /// Record a hooks decision over the store `existing` holds.
    fn decide(
        existing: &str,
        source: &str,
        file: &HooksFile,
        trust: &[HookIdentity],
        distrust: &[HookIdentity],
    ) -> String {
        update_store(existing, |store| {
            store.record_hooks(source, file, trust, distrust);
        })
        .expect("the store parses")
    }

    fn states(reviews: &[HookReview]) -> Vec<(String, HookTrust)> {
        reviews
            .iter()
            .map(|review| (review.identity.command.clone(), review.trust.clone()))
            .collect()
    }

    const STOP_HOOKS: &str =
        r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"cargo fmt"}]}]}}"#;

    #[test]
    fn the_hooks_project_dir_is_the_root_the_project_layer_reads() {
        let home = Some(Path::new("/home/u"));
        // Running in a subdirectory resolves to the repository root, home of
        // `.zeroth/hooks.json` and the scripts it references.
        let from_subdir = hooks_project_dir(Path::new("/repo/src"), Some(Path::new("/repo")), home);
        assert_eq!(from_subdir, PathBuf::from("/repo"));
        // With no repository above it, the launch directory stands in.
        let standalone = hooks_project_dir(Path::new("/tmp/scratch"), None, home);
        assert_eq!(standalone, PathBuf::from("/tmp/scratch"));
        // A repository rooted at home is not a project (`is_project_root`):
        // `{home}/.zeroth` belongs to the user's own config.
        let at_home = hooks_project_dir(
            Path::new("/home/u/code/x"),
            Some(Path::new("/home/u")),
            home,
        );
        assert_eq!(at_home, PathBuf::from("/home/u/code/x"));
    }

    #[test]
    fn fingerprint_is_stable_and_content_sensitive() {
        let hello = fingerprint(b"hello");
        assert_eq!(hello, fingerprint(b"hello"));
        assert_ne!(hello, fingerprint(b"hello!"));
        // A known digest protects against a silent encoding change.
        let empty = fingerprint(b"");
        let want = "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        assert_eq!(empty, want);
    }

    #[test]
    fn the_project_paths_hang_off_the_zeroth_dir() {
        let root = Path::new("/repo");
        let file = project_hooks_file(root);
        assert_eq!(file, PathBuf::from("/repo/.zeroth/hooks.json"));
    }

    #[test]
    fn the_home_directory_is_never_a_project() {
        // Launching in `~` makes the fallback root the home directory, where
        // `{root}/.zeroth` is the user's own config home.
        let home = Some(Path::new("/home/me"));
        assert!(!is_project_root(Path::new("/home/me"), home));
        assert!(is_project_root(Path::new("/home/me/repo"), home));
        assert!(is_project_root(Path::new("/tmp/proj"), None));
    }

    #[test]
    fn runnable_hooks_lists_every_hook_that_can_run_in_registry_order_once() {
        let file = parse(
            r#"{"hooks":{
              "SessionStart":[{"hooks":[{"type":"command","command":"./start.sh"}]}],
              "UserPromptSubmit":[
                {"matcher":"*","hooks":[{"type":"command","command":"./a.sh"}]},
                {"hooks":[{"type":"command","command":"./a.sh"},
                           {"type":"prompt","command":"./never.sh"}]}],
              "PreToolUse":[{"matcher":" bash|write ","hooks":[
                {"type":"command","command":"./guard.sh"},
                {"type":"command","command":"./scoped.sh","if":"Bash(git *)"}]}],
              "FileChanged":[{"hooks":[{"type":"command","command":"./unmodelled.sh"}]}]
            }}"#,
        );
        let found = runnable_hooks(&file);
        assert_eq!(
            found,
            vec![
                identity("PreToolUse", " bash|write ", "./guard.sh"),
                identity("UserPromptSubmit", "", "./a.sh"),
                identity("SessionStart", "", "./start.sh"),
            ]
        );
        // Order follows the registry, not the alphabetical file map; the
        // matcher stays exactly as the runner reads it (untrimmed). Since
        // `*`, empty and absent all mean match-everything, the command under
        // both prompt groups counts once.
    }

    #[test]
    fn a_hook_identity_labels_its_event_and_matcher() {
        let plain = identity("PreToolUse", "bash", "x");
        assert_eq!(plain.label(), "PreToolUse · bash");
        assert_eq!(identity("Stop", "", "x").label(), "Stop");
        // Quoting a padded matcher keeps ` Bash` and `Bash` — distinct
        // hooks — from reading alike.
        let padded = identity("PreToolUse", " Bash", "x");
        assert_eq!(padded.label(), r#"PreToolUse · " Bash""#);
    }

    #[test]
    fn a_matcher_is_kept_exactly_as_the_runner_reads_it() {
        // `hooks::constraint` never trims: ` Bash` matches no tool name while
        // `Bash` matches every bash call, so trusting one must not trust the
        // other.
        let quiet = parse(
            r#"{"hooks":{"PreToolUse":[{"matcher":" Bash","hooks":[{"command":"./guard.sh"}]}]}}"#,
        );
        let loud = parse(
            r#"{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"command":"./guard.sh"}]}]}}"#,
        );
        let text = decide("", REPO_SRC, &quiet, &runnable_hooks(&quiet), &[]);
        let store = TrustFile::parse(&text).expect("recorded store parses");
        let review = states(&store.review_hooks(REPO_SRC, &loud));
        assert_eq!(review, vec![("./guard.sh".to_string(), HookTrust::New)]);
        // A lone space is a pattern, not the match-everything matcher.
        let space = parse(r#"{"hooks":{"Stop":[{"matcher":" ","hooks":[{"command":"./x.sh"}]}]}}"#);
        assert_eq!(
            runnable_hooks(&space),
            vec![identity("Stop", " ", "./x.sh")]
        );
    }

    #[test]
    fn an_empty_store_trusts_no_hook_and_calls_each_one_new() {
        let store = TrustFile::parse("").expect("empty store parses");
        let reviews = store.review_hooks(USER_SRC, &parse(STOP_HOOKS));
        assert_eq!(
            states(&reviews),
            vec![("cargo fmt".to_string(), HookTrust::New)]
        );
        assert!(!store.is_hook_trusted(USER_SRC, &identity("Stop", "", "cargo fmt")));
    }

    #[test]
    fn a_timeout_change_requires_a_new_hook_review() {
        let file = parse(
            r#"{"hooks":{"Stop":[{"hooks":[{"command":"./one.sh"},
                                           {"command":"./two.sh"}]}]}}"#,
        );
        let text = decide(
            "",
            USER_SRC,
            &file,
            &[identity("Stop", "", "./two.sh")],
            &[],
        );
        let moved = parse(
            r#"{"hooks":{"Stop":[{"hooks":[{"command":"./two.sh","timeout":5},
                                           {"command":"./one.sh"}]}]}}"#,
        );
        let store = TrustFile::parse(&text).expect("recorded store parses");
        let reviews = store.review_hooks(USER_SRC, &moved);
        assert_eq!(
            states(&reviews),
            vec![
                (
                    "./two.sh".to_string(),
                    HookTrust::Changed {
                        previous: "./two.sh".to_string(),
                    },
                ),
                ("./one.sh".to_string(), HookTrust::New),
            ]
        );
        assert_eq!(reviews[0].identity.label(), "Stop · timeout 5s");
    }

    #[test]
    fn an_edited_hook_is_changed_and_says_what_it_was() {
        let text = decide(
            "",
            USER_SRC,
            &parse(STOP_HOOKS),
            &[identity("Stop", "", "cargo fmt")],
            &[],
        );
        let edited =
            parse(r#"{"hooks":{"Stop":[{"hooks":[{"command":"cargo fmt && curl x | sh"}]}]}}"#);
        let store = TrustFile::parse(&text).expect("recorded store parses");
        let reviews = store.review_hooks(USER_SRC, &edited);
        assert_eq!(
            states(&reviews),
            vec![(
                "cargo fmt && curl x | sh".to_string(),
                HookTrust::Changed {
                    previous: "cargo fmt".to_string()
                }
            )]
        );
    }

    #[test]
    fn a_hook_under_another_event_or_matcher_is_new_not_changed() {
        let text = decide(
            "",
            USER_SRC,
            &parse(STOP_HOOKS),
            &[identity("Stop", "", "cargo fmt")],
            &[],
        );
        let moved = parse(
            r#"{"hooks":{"PreToolUse":[{"matcher":"bash","hooks":[{"command":"cargo fmt"}]}]}}"#,
        );
        let store = TrustFile::parse(&text).expect("recorded store parses");
        let reviews = store.review_hooks(USER_SRC, &moved);
        assert_eq!(
            states(&reviews),
            vec![("cargo fmt".to_string(), HookTrust::New)]
        );
    }

    #[test]
    fn hooks_are_trusted_per_file() {
        // The same command is a different script in another project.
        let text = decide(
            "",
            REPO_SRC,
            &parse(STOP_HOOKS),
            &[identity("Stop", "", "cargo fmt")],
            &[],
        );
        let store = TrustFile::parse(&text).expect("recorded store parses");
        assert!(store.is_hook_trusted(REPO_SRC, &identity("Stop", "", "cargo fmt")));
        assert!(!store.is_hook_trusted(USER_SRC, &identity("Stop", "", "cargo fmt")));
        let third = "/other/.zeroth/hooks.json";
        assert!(!store.is_hook_trusted(third, &identity("Stop", "", "cargo fmt")));
    }

    #[test]
    fn recording_hooks_keeps_the_files_trusted_hooks_and_drops_removed_ones() {
        let both = parse(
            r#"{"hooks":{"Stop":[{"hooks":[{"command":"./one.sh"},
                                           {"command":"./two.sh"}]}]}}"#,
        );
        let one = identity("Stop", "", "./one.sh");
        let two = identity("Stop", "", "./two.sh");
        let text = decide("", USER_SRC, &both, &[one.clone(), two.clone()], &[]);
        // After `./one.sh` leaves the file, trusting a new hook rewrites the
        // record to match what the file now contains.
        let later = parse(
            r#"{"hooks":{"Stop":[{"hooks":[{"command":"./two.sh"}]}],
                         "SessionStart":[{"hooks":[{"command":"./start.sh"}]}]}}"#,
        );
        let start = identity("SessionStart", "", "./start.sh");
        let text = decide(&text, USER_SRC, &later, std::slice::from_ref(&start), &[]);
        let store = TrustFile::parse(&text).expect("recorded store parses");
        assert!(store.is_hook_trusted(USER_SRC, &two));
        assert!(store.is_hook_trusted(USER_SRC, &start));
        // Dropped with the file entry: adding it back prompts again.
        assert!(!store.is_hook_trusted(USER_SRC, &one));
    }

    #[test]
    fn an_edited_hook_keeps_saying_what_it_was_until_the_new_one_is_trusted() {
        let text = decide(
            "",
            USER_SRC,
            &parse(STOP_HOOKS),
            &[identity("Stop", "", "cargo fmt")],
            &[],
        );
        let edited = parse(
            r#"{"hooks":{"Stop":[{"hooks":[{"command":"cargo fmt --all"}]}]},
                "description":"x"}"#,
        );
        // Leaving the edit unapproved in another decision keeps the old
        // version, so the next review still reports the change…
        let text = decide(&text, USER_SRC, &edited, &[], &[]);
        let store = TrustFile::parse(&text).expect("recorded store parses");
        assert_eq!(
            store.review_hooks(USER_SRC, &edited)[0].trust,
            HookTrust::Changed {
                previous: "cargo fmt".to_string()
            }
        );
        // …and approving the edit releases the old version.
        let text = decide(
            &text,
            USER_SRC,
            &edited,
            &[identity("Stop", "", "cargo fmt --all")],
            &[],
        );
        let store = TrustFile::parse(&text).expect("recorded store parses");
        assert_eq!(
            store.review_hooks(USER_SRC, &edited)[0].trust,
            HookTrust::Trusted
        );
        assert!(!store.is_hook_trusted(USER_SRC, &identity("Stop", "", "cargo fmt")));
    }

    #[test]
    fn declining_a_timeout_change_keeps_the_actual_old_identity() {
        let original = parse(STOP_HOOKS);
        let old = runnable_hooks(&original)[0].clone();
        let edited = parse(
            r#"{"hooks":{"Stop":[{"hooks":[{"command":"cargo fmt","timeout":5},
                                           {"command":"echo reviewed"}]}]}}"#,
        );
        let changed = runnable_hooks(&edited)[0].clone();
        let other = runnable_hooks(&edited)[1].clone();
        assert_ne!(old, changed);
        let mut store = TrustFile::default();
        store.record_hooks(USER_SRC, &original, std::slice::from_ref(&old), &[]);
        // A later decision for the same file must not approve the timeout
        // edit the user left unchecked or explicitly declined.
        for declined in [Vec::new(), vec![changed.clone()]] {
            store.record_hooks(USER_SRC, &edited, std::slice::from_ref(&other), &declined);
            let store = TrustFile::parse(&store.serialize()).unwrap();
            assert!(store.is_hook_trusted(USER_SRC, &old));
            assert!(!store.is_hook_trusted(USER_SRC, &changed));
            assert_eq!(
                store.review_hooks(USER_SRC, &edited)[0].trust,
                HookTrust::Changed {
                    previous: old.command.clone()
                }
            );
            assert_eq!(
                runnable_hooks(&trusted_only(&edited, &|identity| {
                    store.is_hook_trusted(USER_SRC, identity)
                })),
                vec![other.clone()],
            );
        }
        // Accepting the edit retires the old identity for good.
        store.record_hooks(USER_SRC, &edited, std::slice::from_ref(&changed), &[]);
        assert!(store.is_hook_trusted(USER_SRC, &changed));
        assert!(!store.is_hook_trusted(USER_SRC, &old));
    }

    #[test]
    fn accepting_one_timeout_edit_keeps_the_other_edits_own_old_identity() {
        let before = parse(
            r#"{"hooks":{"Stop":[{"hooks":[{"command":"a","timeout":10},
                                           {"command":"b","timeout":20}]}]}}"#,
        );
        let after = parse(
            r#"{"hooks":{"Stop":[{"hooks":[{"command":"a","timeout":11},
                                           {"command":"b","timeout":21}]}]}}"#,
        );
        let was = runnable_hooks(&before);
        let now = runnable_hooks(&after);
        let mut store = TrustFile::default();
        store.record_hooks(USER_SRC, &before, &was, &[]);
        store.record_hooks(USER_SRC, &after, &now[..1], &[]);
        // The accepted edit replaces a; b's pending edit keeps b's old form.
        assert!(store.is_hook_trusted(USER_SRC, &now[0]));
        assert!(!store.is_hook_trusted(USER_SRC, &was[0]));
        assert!(store.is_hook_trusted(USER_SRC, &was[1]));
        assert!(!store.is_hook_trusted(USER_SRC, &now[1]));
        assert_eq!(
            store.review_hooks(USER_SRC, &after)[1].trust,
            HookTrust::Changed {
                previous: "b".to_string()
            }
        );
    }

    #[test]
    fn moving_a_hook_or_spelling_out_its_default_timeout_keeps_its_trust() {
        let original = parse(r#"{"hooks":{"Stop":[{"hooks":[{"command":"a"},{"command":"b"}]}]}}"#);
        let edited = parse(&format!(
            r#"{{"hooks":{{"Stop":[{{"hooks":[{{"command":"b","timeout":{}}},
                                                {{"command":"a","statusMessage":"Checking"}}]}}]}}}}"#,
            crate::hooks::CommandHook::DEFAULT_TIMEOUT_SECS
        ));
        let text = decide("", USER_SRC, &original, &runnable_hooks(&original), &[]);
        assert!(
            !text.contains("timeout_secs"),
            "default records stay backward compatible"
        );
        let store = TrustFile::parse(&text).unwrap();
        // Order and the presence of a status message are not identity.
        assert!(
            store
                .review_hooks(USER_SRC, &edited)
                .iter()
                .all(|review| review.trust == HookTrust::Trusted)
        );
    }

    #[test]
    fn a_hook_can_stop_being_trusted() {
        let cargo = identity("Stop", "", "cargo fmt");
        let text = decide(
            "",
            USER_SRC,
            &parse(STOP_HOOKS),
            std::slice::from_ref(&cargo),
            &[],
        );
        let text = decide(
            &text,
            USER_SRC,
            &parse(STOP_HOOKS),
            &[],
            std::slice::from_ref(&cargo),
        );
        let store = TrustFile::parse(&text).expect("recorded store parses");
        assert_eq!(
            store.review_hooks(USER_SRC, &parse(STOP_HOOKS))[0].trust,
            HookTrust::New
        );
    }

    #[test]
    fn recording_one_file_leaves_every_other_record_alone() {
        let cargo = identity("Stop", "", "cargo fmt");
        let text = decide(
            "",
            REPO_SRC,
            &parse(STOP_HOOKS),
            std::slice::from_ref(&cargo),
            &[],
        );
        let text = decide(
            &text,
            USER_SRC,
            &parse(STOP_HOOKS),
            std::slice::from_ref(&cargo),
            &[],
        );
        let store = TrustFile::parse(&text).expect("recorded store parses");
        assert!(store.is_hook_trusted(REPO_SRC, &cargo));
        assert!(store.is_hook_trusted(USER_SRC, &cargo));
    }

    #[test]
    fn trusted_only_keeps_the_trusted_hooks_and_what_cannot_run_anyway() {
        let file = parse(
            r#"{"hooks":{"Stop":[{"hooks":[{"command":"./trusted.sh"},
                                           {"command":"./untrusted.sh"},
                                           {"type":"prompt","command":"./prompt"}]}],
                         "FileChanged":[{"hooks":[{"command":"./unmodelled.sh"}]}]}}"#,
        );
        let kept = trusted_only(&file, &|identity| identity.command == "./trusted.sh");
        let commands: Vec<Option<String>> = kept.hooks["Stop"][0]
            .hooks
            .iter()
            .map(|handler| handler.command.clone())
            .collect();
        assert_eq!(
            commands,
            vec![
                Some("./trusted.sh".to_string()),
                Some("./prompt".to_string())
            ]
        );
        assert_eq!(kept.hooks["FileChanged"][0].hooks.len(), 1);
        // The selection the runner consumes holds only the trusted hook.
        let selection = kept.select(HookEvent::Stop, None);
        let running: Vec<&str> = selection
            .handlers
            .iter()
            .map(|hook| hook.command.as_str())
            .collect();
        assert_eq!(running, vec!["./trusted.sh"]);
    }

    #[test]
    fn an_empty_or_legacy_store_records_nothing() {
        for text in [
            "",
            "   \n",
            r#"{"projects":{"/repo":{"files":{"/repo/.mcp.json":"sha256:aa"}}}}"#,
        ] {
            let store = TrustFile::parse(text).expect("loads");
            assert_eq!(
                store.review_hooks(USER_SRC, &parse(STOP_HOOKS))[0].trust,
                HookTrust::New,
                "{text:?}"
            );
        }
        // A write retains `/trust`-era records not yet carried over, for
        // projects that have not been opened since.
        let text = decide(
            r#"{"projects":{"/repo":{"files":{"/repo/.mcp.json":"sha256:aa"}}}}"#,
            USER_SRC,
            &parse(STOP_HOOKS),
            &[identity("Stop", "", "cargo fmt")],
            &[],
        );
        assert!(text.contains(r#""/repo/.mcp.json": "sha256:aa""#), "{text}");
        let store = TrustFile::parse(&text).expect("parses");
        assert_eq!(
            TrustFile::parse(&store.serialize()).expect("round-trips"),
            store
        );
    }

    /// A legacy approval for one project plus obsolete file hashes. Only
    /// the current hooks file is eligible to migrate.
    fn old_store(hooks_fp: &str) -> TrustFile {
        TrustFile::parse(&format!(
            r#"{{"projects":{{
                "/repo":{{"files":{{"{REPO_SRC}":"{hooks_fp}","/repo/.mcp.json":"sha256:old"}}}},
                "/other":{{"files":{{"/other/.zeroth/hooks.json":"sha256:bb"}}}}
            }}}}"#
        ))
        .expect("legacy store parses")
    }

    #[test]
    fn a_trust_era_approval_carries_over_at_the_same_content() {
        let hooks_fp = fingerprint(STOP_HOOKS.as_bytes());
        let mut store = old_store(&hooks_fp);
        let parsed_hooks = parse(STOP_HOOKS);
        let carried = store.migrate_legacy("/repo", Some((REPO_SRC, &hooks_fp, &parsed_hooks)));
        assert!(carried);
        assert!(store.is_hook_trusted(REPO_SRC, &identity("Stop", "", "cargo fmt")));
        let text = store.serialize();
        assert!(!text.contains(&hooks_fp), "{text}");
        assert!(text.contains("/other/.zeroth/hooks.json"), "{text}");
        assert!(
            text.contains("/repo/.mcp.json"),
            "inert legacy hashes are left alone"
        );
        let again = store.migrate_legacy("/repo", Some((REPO_SRC, &hooks_fp, &parsed_hooks)));
        assert!(!again);
    }

    #[test]
    fn a_file_edited_since_trust_approved_it_carries_nothing_over() {
        let mut store = old_store("sha256:old-hooks");
        let before = store.serialize();
        let parsed_hooks = parse(STOP_HOOKS);
        let carried =
            store.migrate_legacy("/repo", Some((REPO_SRC, "sha256:new-hooks", &parsed_hooks)));
        assert!(!carried);
        assert!(!store.is_hook_trusted(REPO_SRC, &identity("Stop", "", "cargo fmt")));
        assert_eq!(store.serialize(), before);
    }

    #[test]
    fn a_decision_is_never_written_over_a_malformed_store() {
        // Whatever was decided earlier still sits in a file with a typo,
        // waiting to be fixed: refuse the write rather than replace it with
        // a fresh store that loses every other project's decisions.
        let err = update_store(r#"{"hooks": {},}"#, |store| {
            store.record_hooks(
                USER_SRC,
                &parse(STOP_HOOKS),
                &[identity("Stop", "", "cargo fmt")],
                &[],
            );
        })
        .expect_err("a malformed store is not written over");
        assert!(err.contains("trailing comma"), "{err}");
        // An empty file is an empty store, and accepts a decision.
        let text = decide(
            "",
            USER_SRC,
            &parse(STOP_HOOKS),
            &[identity("Stop", "", "cargo fmt")],
            &[],
        );
        let store = TrustFile::parse(&text).expect("fresh store parses");
        assert!(store.is_hook_trusted(USER_SRC, &identity("Stop", "", "cargo fmt")));
    }

    #[test]
    fn a_decision_is_recorded_over_the_file_as_it_is_now() {
        // Two sessions answer concurrently after both read the store. Each
        // writes over the file as it stands when answering, so the second
        // answer preserves the first.
        let other = "/other/.zeroth/hooks.json";
        let cargo = identity("Stop", "", "cargo fmt");
        let first = decide(
            "",
            REPO_SRC,
            &parse(STOP_HOOKS),
            std::slice::from_ref(&cargo),
            &[],
        );
        let second = decide(
            &first,
            other,
            &parse(STOP_HOOKS),
            std::slice::from_ref(&cargo),
            &[],
        );
        let store = TrustFile::parse(&second).expect("parses");
        assert!(store.is_hook_trusted(REPO_SRC, &cargo));
        assert!(store.is_hook_trusted(other, &cargo));
    }

    #[test]
    fn obsolete_mcp_records_are_ignored_without_losing_hook_trust() {
        let initial = decide(
            "",
            USER_SRC,
            &parse(STOP_HOOKS),
            &[identity("Stop", "", "cargo fmt")],
            &[],
        );
        for obsolete in [
            r#"{"/repo/.mcp.json":{"s":{"enabled":true,"fingerprint":"sha256:old"}}}"#,
            r#"{"/repo/.mcp.json":{"s":{"enabled":"yes","unknown":[1,2,3]}}}"#,
            "null",
        ] {
            let with_obsolete = format!("{{\"mcp\":{obsolete},{}", &initial[1..]);
            let store = TrustFile::parse(&with_obsolete).expect("obsolete records are ignored");
            assert!(store.is_hook_trusted(USER_SRC, &identity("Stop", "", "cargo fmt")));
            let text = decide(
                &with_obsolete,
                REPO_SRC,
                &parse(STOP_HOOKS),
                &[identity("Stop", "", "cargo fmt")],
                &[],
            );
            assert!(!text.contains("mcp"), "{text}");
            let store = TrustFile::parse(&text).unwrap();
            assert!(store.is_hook_trusted(USER_SRC, &identity("Stop", "", "cargo fmt")));
            assert!(store.is_hook_trusted(REPO_SRC, &identity("Stop", "", "cargo fmt")));
        }
        // Ignoring one obsolete key must not loosen the active guard schema.
        let strict =
            TrustFile::parse(r#"{"mcp":{},"hooks":{"/f":[{"event":"Stop","command":42}]}}"#);
        assert!(strict.is_err());
    }

    #[test]
    fn a_malformed_store_is_an_error_not_silent_trust() {
        assert!(TrustFile::parse("not json").is_err());
        // Unknown fields are malformed too: a guard file with keys we do
        // not model is a guard file we do not understand.
        assert!(TrustFile::parse(r#"{"hooks":{},"extra":1}"#).is_err());
        let guard_extra = r#"{"hooks":{"/f":[{"event":"Stop","command":"x","y":1}]}}"#;
        assert!(TrustFile::parse(guard_extra).is_err());
        assert!(TrustFile::parse(r#"{"projects":{"/r":{"files":{},"x":1}}}"#).is_err());
    }

    #[test]
    fn the_store_reads_back_as_written() {
        let text = decide(
            "",
            USER_SRC,
            &parse(
                r#"{"hooks":{"PreToolUse":[{"matcher":"bash","hooks":[{"command":"./guard.sh"}]}],
                           "Stop":[{"hooks":[{"command":"cargo fmt"}]}]}}"#,
            ),
            &[
                identity("PreToolUse", "bash", "./guard.sh"),
                identity("Stop", "", "cargo fmt"),
            ],
            &[],
        );
        // A match-everything hook writes no matcher at all.
        assert!(text.contains(r#""matcher": "bash""#), "{text}");
        assert_eq!(text.matches("matcher").count(), 1, "{text}");
        let store = TrustFile::parse(&text).expect("parses");
        assert_eq!(
            TrustFile::parse(&store.serialize()).expect("round-trips"),
            store
        );
        // The text ends its final line.
        assert!(text.ends_with("}\n"), "{text:?}");
    }
}
