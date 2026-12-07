//! `inbox.json`: the task list on disk (`docs/integrations/github-inbox.md` §2).
//!
//! The file is the durability story for a decision the user made. It is written
//! atomically (a sibling temp file, `0o600`, then rename) and a failed write is
//! an error, never a silent "saved": a lost approval is worse than a toast.
//!
//! Re-polling merges through [`Task::outcome`] / [`Task::apply`], so a restart
//! or a second poll cannot reorder a task or reset a confirmation. A corrupt
//! file is an error, not an empty inbox — treating it as empty would quietly
//! forget approvals and drop the record of what was already run.

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::poller::Issue;
use crate::{Task, TaskKey, TaskState};

/// What `inbox.json` holds. `version` is written from the first release so a
/// later reader can refuse a shape it does not understand instead of guessing.
#[derive(Debug, Serialize, Deserialize)]
struct File {
    version: u32,
    tasks: Vec<Task>,
}

const VERSION: u32 = 1;

/// The inbox as loaded from disk, plus where to write it back.
#[derive(Debug)]
pub struct Store {
    path: PathBuf,
    tasks: Vec<Task>,
    dirty: bool,
}

impl Store {
    /// Read `path`. A missing file is an empty inbox; anything else that goes
    /// wrong — permissions, a broken JSON body, a future `version` — is an
    /// error the caller must show, not paper over.
    ///
    /// # Errors
    ///
    /// The file exists but cannot be read, parsed, or is a newer version.
    pub fn open(path: impl Into<PathBuf>) -> std::io::Result<Self> {
        let path = path.into();
        let tasks = match std::fs::read_to_string(&path) {
            Ok(text) => {
                let file: File = serde_json::from_str(&text).map_err(|err| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!("{}: {err}", path.display()),
                    )
                })?;
                if file.version != VERSION {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!(
                            "{}: inbox version {} is not {VERSION}",
                            path.display(),
                            file.version
                        ),
                    ));
                }
                file.tasks
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(err) => return Err(err),
        };
        Ok(Self {
            path,
            tasks,
            dirty: false,
        })
    }

    /// Every task, in the order it was first received.
    #[must_use]
    pub fn tasks(&self) -> &[Task] {
        &self.tasks
    }

    /// The task for `key`, if it has ever been seen.
    #[must_use]
    pub fn get(&self, key: &TaskKey) -> Option<&Task> {
        self.tasks.iter().find(|task| &task.key == key)
    }

    /// The task for `key`, for a state change the page asked for.
    pub fn get_mut(&mut self, key: &TaskKey) -> Option<&mut Task> {
        self.dirty = true;
        self.tasks.iter_mut().find(|task| &task.key == key)
    }

    /// Merge what a poll found: a new key is received, a known one only changes
    /// if the **title or body** changed (comments move `updated_at`, not the
    /// hash, and must not re-queue anything). Returns the task afterwards.
    pub fn ingest(&mut self, key: TaskKey, issue: &Issue, stamp: &str) -> &Task {
        if let Some(index) = self.tasks.iter().position(|task| task.key == key) {
            let task = &mut self.tasks[index];
            let outcome = task.outcome(&issue.title, &issue.body, stamp);
            if outcome != crate::PollOutcome::Unchanged {
                task.apply(&outcome);
                self.dirty = true;
            }
            task.last_polled = Some(stamp.to_owned());
            if task.global_id.is_none() {
                task.global_id = Some(issue.global_id);
            }
            return &self.tasks[index];
        }
        let mut task = Task::received(key, &issue.author, &issue.title, &issue.body, stamp);
        task.global_id = Some(issue.global_id);
        task.last_polled = Some(stamp.to_owned());
        self.tasks.push(task);
        self.dirty = true;
        self.tasks.last().expect("just pushed")
    }

    /// Write the file if anything changed since the last write. Safe to call
    /// after every poll and every approval.
    ///
    /// # Errors
    ///
    /// The directory or the temporary file cannot be written, or the rename
    /// fails. The temporary file is removed on failure.
    pub fn save(&mut self) -> std::io::Result<()> {
        if !self.dirty {
            return Ok(());
        }
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let body = serde_json::to_vec_pretty(&File {
            version: VERSION,
            tasks: self.tasks.clone(),
        })
        .map_err(std::io::Error::other)?;
        let temp = temp_path(&self.path);
        let write = || -> std::io::Result<()> {
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create(true).truncate(true);
            #[cfg(unix)]
            options.mode(0o600);
            {
                use std::io::Write;
                let mut file = options.open(&temp)?;
                file.write_all(&body)?;
                file.sync_all()?;
            }
            std::fs::rename(&temp, &self.path)
        };
        let result = write();
        if result.is_err() {
            let _ = std::fs::remove_file(&temp);
        } else {
            self.dirty = false;
        }
        result
    }

    /// Tasks in states that still need the user (a fresh mention, or a failure
    /// that may be retried) — what the confirmation page lists.
    pub fn awaiting_review(&self) -> impl Iterator<Item = &Task> {
        self.tasks
            .iter()
            .filter(|task| matches!(task.state, TaskState::Received | TaskState::Failed))
    }
}

/// A sibling path in the same directory, so `rename` stays atomic (same file
/// system). The pid keeps two processes from sharing the temporary file; the
/// store itself is still the inbox's only writer.
fn temp_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map_or_else(|| "inbox.json".into(), |name| name.to_os_string());
    let mut temp = name;
    temp.push(format!(".{}.tmp", std::process::id()));
    path.with_file_name(temp)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn issue(number: u64, title: &str, body: &str) -> Issue {
        Issue {
            number,
            global_id: number * 10,
            title: title.to_owned(),
            body: body.to_owned(),
            author: "someone".to_owned(),
            updated_at: "2026-12-07T00:00:00Z".to_owned(),
            is_pull_request: false,
        }
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "zeroth-inbox-{name}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or_default()
            ));
            std::fs::create_dir_all(&path).expect("temp dir");
            Self(path)
        }

        fn file(&self) -> PathBuf {
            self.0.join("inbox.json")
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_missing_file_is_an_empty_inbox() {
        let dir = TempDir::new("missing");
        let store = Store::open(dir.file()).expect("missing is empty");
        assert!(store.tasks().is_empty());
        assert!(store.awaiting_review().next().is_none());
    }

    #[test]
    fn a_confirmation_survives_a_round_trip() {
        let dir = TempDir::new("roundtrip");
        let mut store = Store::open(dir.file()).expect("empty");
        let key = TaskKey::new("yxxbc/Zeroth", 4);
        store.ingest(key.clone(), &issue(4, "Inbox", "@zeroth do it"), "t0");
        let task = store.get_mut(&key).expect("ingested");
        task.confirm().expect("received is confirmable");
        store.save().expect("saved");

        let reopened = Store::open(dir.file()).expect("loads what was saved");
        let task = reopened.get(&key).expect("the task is there");
        assert_eq!(task.state, TaskState::Confirmed);
        assert!(task.confirmed.is_some());
        assert_eq!(task.global_id, Some(40));
    }

    #[test]
    fn a_body_change_rebuts_and_a_comment_does_not() {
        let mut store = Store::open(TempDir::new("rebut").file()).expect("empty");
        let key = TaskKey::new("yxxbc/Zeroth", 4);
        store.ingest(key.clone(), &issue(4, "Inbox", "old"), "t0");
        store.get_mut(&key).unwrap().confirm().expect("confirmed");
        // Same title/body at a later poll: nothing moves.
        store.ingest(key.clone(), &issue(4, "Inbox", "old"), "t1");
        assert_eq!(store.get(&key).unwrap().state, TaskState::Confirmed);
        // One character: the approval is void.
        store.ingest(key.clone(), &issue(4, "Inbox", "old!"), "t2");
        let task = store.get(&key).unwrap();
        assert_eq!(task.state, TaskState::Received);
        assert!(task.confirmed.is_none());
    }

    #[test]
    fn a_corrupt_file_is_an_error_not_an_empty_inbox() {
        let dir = TempDir::new("corrupt");
        std::fs::write(dir.file(), "{ not json").expect("write");
        assert!(Store::open(dir.file()).is_err());
        // A future version is refused rather than half-read.
        std::fs::write(dir.file(), r#"{"version": 99, "tasks": []}"#).expect("write");
        assert!(Store::open(dir.file()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_private_and_no_temp_file_is_left() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new("mode");
        let mut store = Store::open(dir.file()).expect("empty");
        store.ingest(TaskKey::new("a/b", 1), &issue(1, "t", "b"), "t0");
        store.save().expect("saved");
        let mode = std::fs::metadata(dir.file())
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "the inbox holds approvals");
        let leftovers: Vec<_> = std::fs::read_dir(&dir.0)
            .expect("list")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "temp file removed: {leftovers:?}");
    }

    #[test]
    fn save_is_a_no_op_until_something_changes() {
        let dir = TempDir::new("dirty");
        let mut store = Store::open(dir.file()).expect("empty");
        store.save().expect("nothing to write");
        assert!(!dir.file().exists(), "no file for an untouched inbox");
        store.ingest(TaskKey::new("a/b", 1), &issue(1, "t", "b"), "t0");
        store.save().expect("saved");
        let first = std::fs::read(dir.file()).expect("read");
        store.save().expect("unchanged");
        assert_eq!(std::fs::read(dir.file()).expect("read"), first);
    }
}
