//! Where a session keeps its background output and its image cache, plus the
//! display-only recognition of scratchpad paths from older sessions
//! (`docs/tools/scratchpad.md`).
//!
//! No new session creates or advertises an agent scratchpad. The helpers that
//! describe the old layout stay, pure, because a saved conversation still has
//! to render the paths it contains.

use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

/// The scratchpad leaf, under a session root.
const SCRATCHPAD_LEAF: &str = "scratchpad";
/// The background-task leaf, under a session root.
const TASKS_LEAF: &str = "tasks";
/// The image-payload leaf, under a session root.
const IMAGES_LEAF: &str = "images";

/// This session's temp root, `{temp}/zeroth-{uid}/{session}`: one stable
/// directory per user, holding one directory per live session.
#[must_use]
pub fn session_root(temp: &Path, uid: u32, session: &str) -> PathBuf {
    temp.join(format!("zeroth-{uid}")).join(session)
}

/// The historical scratchpad directory, `{root}/scratchpad`. Nothing creates it
/// any more; the saved-record renderer still needs the path.
#[must_use]
pub fn scratchpad_dir(root: &Path) -> PathBuf {
    root.join(SCRATCHPAD_LEAF)
}

/// The interim-output directory for background shells, `{root}/tasks`, holding
/// one `{id}.output` per launched task (`docs/tools/background.md`).
#[must_use]
pub fn tasks_dir(root: &Path) -> PathBuf {
    root.join(TASKS_LEAF)
}

/// The backend's image-payload cache, `{root}/images`. It holds the downscaled
/// copy of every picture sent to the model, so re-sending an attachment reads a
/// small file instead of decoding the original again
/// (`docs/ui/images.md`, *Memory*).
#[must_use]
pub fn images_dir(root: &Path) -> PathBuf {
    root.join(IMAGES_LEAF)
}

/// `path` made absolute and lexically cleaned, or `None` when it cannot be:
/// a relative path would resolve against the user's project, and a `..` is
/// refused rather than resolved, so nothing can climb out of a root.
fn lexical_absolute(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let mut cleaned = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => return None,
            Component::CurDir => {}
            keep => cleaned.push(keep),
        }
    }
    Some(cleaned)
}

/// Is `path` a file **strictly inside** `root`?
///
/// Display only, for the paths of historical scratchpads
/// (`docs/tools/scratchpad.md`). The answer is lexical and strict; it confers
/// no permission and never touches the filesystem. Three rules, each with a
/// reason:
///
/// - both paths must be absolute — a relative target resolves against the cwd,
///   which is the user's project and never this root;
/// - a `..` anywhere refuses outright rather than being resolved, so
///   `{root}/../../etc/passwd` is not a scratchpad path;
/// - the comparison is component-wise, which is why `{root}-elsewhere` is not
///   inside `{root}` and why a root is not inside itself.
#[must_use]
pub fn contains(root: &Path, path: &Path) -> bool {
    let (Some(root), Some(path)) = (lexical_absolute(root), lexical_absolute(path)) else {
        return false;
    };
    path != root && path.starts_with(&root)
}

/// Does `path` name a file inside **some** session's scratchpad — whichever
/// session wrote it?
///
/// The layout is the one [`session_root`] and [`scratchpad_dir`] describe:
/// `{tmp}/zeroth-{uid}/{session}/scratchpad/…`. Display only
/// (`docs/ui/tool-groups.md`, *Scratchpad edits*): a conversation resumed in a
/// new process can still hold paths from an earlier one. Like [`contains`] it
/// is lexical, absolute-only, and refuses any `..`; it grants no permission and
/// creates no directory.
#[must_use]
pub fn is_session_scratchpad(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    let mut names: Vec<&OsStr> = Vec::new();
    for component in path.components() {
        match component {
            Component::ParentDir => return false,
            Component::Normal(name) => names.push(name),
            _ => {}
        }
    }
    // Four consecutive names: our per-user root, a session, the leaf, then
    // something inside it. The root is `zeroth-` plus a decimal uid.
    names.windows(4).any(|window| {
        let uid = window[0]
            .to_str()
            .and_then(|name| name.strip_prefix("zeroth-"));
        let ours = uid
            .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()));
        ours && window[2] == SCRATCHPAD_LEAF
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SESSION: &str = "18cea7cc0aee22c0-5d77f";
    /// A root at uid 1000 — the shape every expectation below uses.
    fn root() -> PathBuf {
        session_root(Path::new("/tmp"), 1000, SESSION)
    }

    #[test]
    fn the_session_root_is_per_user_and_per_session() {
        assert_eq!(
            root(),
            PathBuf::from("/tmp/zeroth-1000/18cea7cc0aee22c0-5d77f")
        );
    }

    #[test]
    fn the_root_holds_a_scratchpad_beside_a_tasks_dir() {
        let base = "/tmp/zeroth-1000/18cea7cc0aee22c0-5d77f";
        assert_eq!(
            scratchpad_dir(&root()),
            PathBuf::from(format!("{base}/scratchpad"))
        );
        assert_eq!(tasks_dir(&root()), PathBuf::from(format!("{base}/tasks")));
        // The downscaled payloads re-sent each turn sit beside them
        // (docs/ui/images.md "Memory").
        assert_eq!(images_dir(&root()), PathBuf::from(format!("{base}/images")));
    }

    #[test]
    fn contains_covers_only_absolute_paths_strictly_inside() {
        let pad = Path::new("/tmp/zeroth-1000/s1/scratchpad");
        let inside = [
            "/tmp/zeroth-1000/s1/scratchpad/notes.md",
            "/tmp/zeroth-1000/s1/scratchpad/a/b.txt",
        ];
        for path in inside {
            assert!(contains(pad, Path::new(path)), "{path}");
        }
        let outside = [
            // The root itself, a sibling leaf, a relative path…
            "/tmp/zeroth-1000/s1/scratchpad",
            "/tmp/zeroth-1000/s1/tasks/x.output",
            "notes.md",
            // …a climb out, and a path that only shares a prefix
            "/tmp/zeroth-1000/s1/scratchpad/../../../etc/passwd",
            "/tmp/zeroth-1000/s1/scratchpad-elsewhere/x",
        ];
        for path in outside {
            assert!(!contains(pad, Path::new(path)), "{path}");
        }
    }

    #[test]
    fn any_sessions_scratchpad_is_recognised_by_its_layout() {
        for path in [
            "/tmp/zeroth-1000/18cea7cc0aee22c0-5d77f/scratchpad/notes.md",
            "/var/folders/x1/T/zeroth-501/a-1/scratchpad/sub/b.py",
        ] {
            assert!(is_session_scratchpad(Path::new(path)), "{path}");
        }
        for path in [
            // The directory itself, a sibling leaf, no session segment.
            "/tmp/zeroth-1000/s1/scratchpad",
            "/tmp/zeroth-1000/s1/tasks/x.output",
            "/tmp/zeroth-1000/scratchpad/notes.md",
            // Not this app's per-user root.
            "/tmp/zeroth-me/s1/scratchpad/notes.md",
            "/tmp/claude-1000/s1/scratchpad/notes.md",
            // Relative, or climbing out.
            "zeroth-1000/s1/scratchpad/notes.md",
            "/tmp/zeroth-1000/s1/scratchpad/../../../../etc/passwd",
        ] {
            assert!(!is_session_scratchpad(Path::new(path)), "{path}");
        }
    }
}
