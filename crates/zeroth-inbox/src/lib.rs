//! The GitHub issue inbox, pure logic (`docs/integrations/github-inbox.md`).
//!
//! Nothing here touches the network or the clock: a poller hands in what it
//! found and the wall-clock stamp, and this module decides what changed. That
//! split is what lets the seven security properties in the spec be tested
//! offline, and it is the same shape as `zeroth-model`'s trust store — a
//! decision is data first, a file second.
//!
//! The one rule worth stating up front: **a confirmation is a one-shot
//! credential, not a flag.** It is keyed by the content hash it was granted
//! for, so editing an issue's title or body by a single character invalidates
//! it without anyone having to remember to clear anything. A run that has
//! already started keeps the frozen snapshot it began with.

use serde::{Deserialize, Serialize};

mod mention;
mod poller;
mod store;

pub use self::mention::{mentions, wants_task};
pub use self::poller::{
    DEFAULT_INTERVAL, Feed, FetchError, Issue, MAX_BACKOFF, Poller, Response, Transport,
    parse_issues,
};
pub use self::store::Store;

/// Which issue a task came from. The pair is the identity GitHub itself uses
/// for the same issue inside one repository.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct TaskKey {
    /// `owner/name`, as the configuration spells it.
    pub repo: String,
    /// The issue number inside that repository.
    pub number: u64,
}

impl TaskKey {
    /// The key for `repo`'s issue `number`.
    #[must_use]
    pub fn new(repo: impl Into<String>, number: u64) -> Self {
        Self {
            repo: repo.into(),
            number,
        }
    }

    /// `owner/name#12` — what a log line or a toast shows.
    #[must_use]
    pub fn label(&self) -> String {
        format!("{}#{}", self.repo, self.number)
    }
}

/// Where a task is in its life (`docs/integrations/github-inbox.md` §5).
///
/// The order matters: `Received` is deliberately earlier than `Confirmed`, so a
/// hash change can only ever move a task *back*.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    /// The `@code` matched and the issue is queued, but nobody has approved it.
    Received,
    /// A human on this machine approved this exact content.
    Confirmed,
    /// A turn is running against the frozen snapshot.
    Running,
    /// The turn finished.
    Done,
    /// The turn failed; the task may be confirmed again.
    Failed,
}

impl TaskState {
    /// Whether the state may be confirmed right now: only a task that has not
    /// started can be approved.
    #[must_use]
    pub fn confirmable(self) -> bool {
        matches!(self, Self::Received | Self::Failed)
    }

    /// Whether the state is finished, one way or the other.
    #[must_use]
    pub fn settled(self) -> bool {
        matches!(self, Self::Done | Self::Failed)
    }
}

/// The title and body a confirmation was granted for. Kept so an executing turn
/// reads exactly what was approved, even if the issue changed underneath it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub title: String,
    pub body: String,
}

/// The content hash of a task: `sha256(title ‖ "\n" ‖ body)`.
///
/// Byte for byte — no whitespace folding, no Unicode normalisation. The spec
/// says changing one character must revoke a confirmation, and two different
/// normalisations of the same text hashing alike is exactly how that guarantee
/// would quietly fail.
#[must_use]
pub fn content_hash(title: &str, body: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(title.as_bytes());
    hasher.update(b"\n");
    hasher.update(body.as_bytes());
    format!("{:x}", hasher.finalize())
}

/// One task as it is stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub key: TaskKey,
    /// GitHub's global issue id, so an issue that moves between repositories
    /// can still be recognised.
    #[serde(default)]
    pub global_id: Option<u64>,
    /// Who wrote it — what the local allowlist is checked against.
    pub author: String,
    /// The title and body as last seen by a poll.
    pub title: String,
    pub body: String,
    /// Hash of the pair above.
    pub hash: String,
    pub state: TaskState,
    /// The content a human approved; `None` until someone does.
    #[serde(default)]
    pub confirmed: Option<Snapshot>,
    /// How many turns have been attempted.
    #[serde(default)]
    pub attempts: u32,
    /// The last failure, for the log and the confirmation page.
    #[serde(default)]
    pub last_error: Option<String>,
    /// First time this task was seen, as the poller's stamp.
    pub first_seen: String,
    /// Last time a poll looked at it, as the poller's stamp.
    #[serde(default)]
    pub last_polled: Option<String>,
}

impl Task {
    /// A task seen for the first time, in [`TaskState::Received`].
    #[must_use]
    pub fn received(
        key: TaskKey,
        author: impl Into<String>,
        title: impl Into<String>,
        body: impl Into<String>,
        stamp: impl Into<String>,
    ) -> Self {
        let title = title.into();
        let body = body.into();
        Self {
            hash: content_hash(&title, &body),
            key,
            global_id: None,
            author: author.into(),
            title,
            body,
            state: TaskState::Received,
            confirmed: None,
            attempts: 0,
            last_error: None,
            first_seen: stamp.into(),
            last_polled: None,
        }
    }

    /// What a poll reports back after looking at this task.
    #[must_use]
    pub fn outcome(&self, title: &str, body: &str, stamp: &str) -> PollOutcome {
        if content_hash(title, body) == self.hash {
            return PollOutcome::Unchanged;
        }
        match self.state {
            // Approved but not started: the approval was for the old text, so it
            // no longer means anything. This is the guarantee the spec asks for.
            TaskState::Received | TaskState::Confirmed | TaskState::Failed => {
                PollOutcome::Rebutted {
                    title: title.to_owned(),
                    body: body.to_owned(),
                    stamp: stamp.to_owned(),
                }
            }
            // A run that already started finishes on the snapshot it began with;
            // swapping the text mid-turn would make one turn say two things.
            TaskState::Running | TaskState::Done => PollOutcome::RunningUntouched,
        }
    }

    /// Apply what a poll saw. Idempotent: applying the same outcome twice leaves
    /// the same task behind, which is what makes a restart safe.
    pub fn apply(&mut self, outcome: &PollOutcome) {
        match outcome {
            PollOutcome::Unchanged => {}
            PollOutcome::Rebutted { title, body, stamp } => {
                self.title = title.clone();
                self.body = body.clone();
                self.hash = content_hash(title, body);
                self.state = TaskState::Received;
                self.confirmed = None;
                self.last_error = Some(
                    "the issue changed after it was approved; approve the new text".to_owned(),
                );
                self.last_polled = Some(stamp.clone());
            }
            PollOutcome::RunningUntouched => {}
        }
    }

    /// Approve the *current* content. Refused unless the task has not started;
    /// the store turns that `None` into an error for the page to show.
    pub fn confirm(&mut self) -> Option<&Snapshot> {
        if !self.state.confirmable() {
            return None;
        }
        self.confirmed = Some(Snapshot {
            title: self.title.clone(),
            body: self.body.clone(),
        });
        self.state = TaskState::Confirmed;
        self.last_error = None;
        self.confirmed.as_ref()
    }

    /// Begin a turn. `None` when the task is not confirmed, which is the only
    /// state that may start one.
    pub fn start(&mut self) -> Option<&Snapshot> {
        if self.state != TaskState::Confirmed {
            return None;
        }
        self.state = TaskState::Running;
        self.attempts = self.attempts.saturating_add(1);
        self.confirmed.as_ref()
    }

    /// The turn finished.
    pub fn finish(&mut self) {
        if self.state == TaskState::Running {
            self.state = TaskState::Done;
        }
    }

    /// The turn failed; the task can be confirmed again.
    pub fn fail(&mut self, error: impl Into<String>) {
        if self.state == TaskState::Running {
            self.state = TaskState::Failed;
            self.last_error = Some(error.into());
        }
    }
}

/// What a poll found when it looked at a task it already knew.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PollOutcome {
    /// Same title and body: nothing to do, and notably **not** a reason to ask
    /// again just because comments changed the issue's `updated_at`.
    Unchanged,
    /// The content changed while the task had not started: the approval is void.
    Rebutted {
        title: String,
        body: String,
        stamp: String,
    },
    /// The content changed while a turn was running; the turn keeps its snapshot.
    RunningUntouched,
}

#[cfg(test)]
mod tests;
