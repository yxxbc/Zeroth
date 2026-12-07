//! Polling public issues (`docs/integrations/github-inbox.md` §1, "轮询").
//!
//! The schedule lives here; the socket does not. A [`Transport`] performs one
//! conditional `GET` and hands back the response, which lets the ETag rules,
//! the backoff and the filtering be tested without a network — and lets the
//! binary decide how to authenticate (unauthenticated, or a read-only token
//! from the environment; this crate never sees the token).
//!
//! Rules the spec pins down, each with a test below:
//!
//! - a conditional request is mandatory: the last `ETag` goes back as
//!   `If-None-Match`, and `304 Not Modified` costs nothing and changes nothing;
//! - `429`/`403` back off to the header's reset when there is one, otherwise
//!   exponentially, and one repository's backoff never delays another;
//! - a successful poll returns only issues that [`wants_task`] accepts —
//!   pull requests and `@code` inside code or quotes are dropped.

use crate::{TaskKey, wants_task};
use serde::Deserialize;

/// Seconds between polls when nothing goes wrong.
pub const DEFAULT_INTERVAL: u64 = 300;
/// Ceiling for the exponential backoff after failures.
pub const MAX_BACKOFF: u64 = 3_600;

/// One issue, reduced to what the inbox needs. Comment bodies and labels are
/// not part of it: `@` in a comment never routes, and a label is never
/// authorization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    /// The issue number inside its repository.
    pub number: u64,
    /// GitHub's global id, kept so a transferred issue is still recognised.
    pub global_id: u64,
    /// The title as the content hash sees it.
    pub title: String,
    /// The body; an issue without one becomes the empty string.
    pub body: String,
    /// The author login, for the local allowlist.
    pub author: String,
    /// GitHub's `updated_at`, only ever shown — changes are judged by the hash.
    pub updated_at: String,
    /// The `pull_request` field was present: a PR, never a task.
    pub is_pull_request: bool,
}

/// What one conditional request came back with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Response {
    /// `304`: the body is unchanged. The cached ETag stays.
    NotModified,
    /// The current page of issues; `etag` replaces the cached one when present.
    Issues {
        /// The response's `ETag` header, when the server sent one.
        etag: Option<String>,
        /// The issues in the order the server returned them.
        issues: Vec<Issue>,
    },
}

/// Why a request produced no page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    /// `429`, or `403` with `x-ratelimit-remaining: 0`. `retry_at` is the
    /// absolute unix second from `retry-after`/`x-ratelimit-reset`.
    RateLimited {
        /// When the server says the limit lifts, if it said.
        retry_at: Option<u64>,
    },
    /// Anything else — DNS, TLS, a 5xx, malformed JSON.
    Other(String),
}

/// One repository's conditional `GET /repos/{repo}/issues`.
///
/// The implementation is the binary's: it decides the base URL, the token, and
/// the pointer to the headers. Implementations must send `If-None-Match` when
/// `etag` is `Some`, and must never treat a transport error as "no issues".
pub trait Transport {
    /// Fetch one page. The poller calls this at most once per due feed per
    /// poll, in `repos` order.
    fn fetch(&self, repo: &str, etag: Option<&str>) -> Result<Response, FetchError>;
}

/// The polling state of one repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Feed {
    /// `owner/name`.
    pub repo: String,
    /// The last `ETag` seen, replayed as `If-None-Match`.
    pub etag: Option<String>,
    /// Consecutive failures, the backoff exponent.
    pub failures: u32,
    /// The unix second before which this feed is not polled again.
    pub next_at: u64,
}

/// The poller: one [`Feed`] per configured repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Poller {
    feeds: Vec<Feed>,
    interval: u64,
    max_backoff: u64,
}

impl Poller {
    /// A poller for `repos`, all due at once, at [`DEFAULT_INTERVAL`].
    ///
    /// An empty list is the default install: nothing is ever due, so a build
    /// with no inbox configuration sends no request at all.
    #[must_use]
    pub fn new(repos: impl IntoIterator<Item = String>) -> Self {
        Self::with_timing(repos, DEFAULT_INTERVAL, MAX_BACKOFF)
    }

    /// [`Poller::new`] with explicit timings (tests use short ones).
    #[must_use]
    pub fn with_timing(
        repos: impl IntoIterator<Item = String>,
        interval: u64,
        max_backoff: u64,
    ) -> Self {
        Self {
            feeds: repos
                .into_iter()
                .map(|repo| Feed {
                    repo,
                    etag: None,
                    failures: 0,
                    next_at: 0,
                })
                .collect(),
            interval,
            max_backoff,
        }
    }

    /// The feeds, for the confirmation page and for saving the ETags.
    #[must_use]
    pub fn feeds(&self) -> &[Feed] {
        &self.feeds
    }

    /// Repos whose next poll is due at `now`, in configuration order.
    /// Duplicates are collapsed: one request per repository per poll.
    #[must_use]
    pub fn due(&self, now: u64) -> Vec<&str> {
        let mut seen: Vec<&str> = Vec::new();
        self.feeds
            .iter()
            .filter(|feed| feed.next_at <= now)
            .map(|feed| feed.repo.as_str())
            .filter(|repo| {
                if seen.contains(repo) {
                    false
                } else {
                    seen.push(repo);
                    true
                }
            })
            .collect()
    }

    /// Poll every due feed once, and return the accepted issues as tasks.
    ///
    /// Failure handling is per feed: a rate limit or an error moves only that
    /// feed's `next_at`, so a broken repository cannot stall the others. The
    /// returned keys are *this poll's* matches; a task the store already knows
    /// is deduplicated there (the create-or-update rule in the next section of
    /// the spec), not here.
    pub fn poll<T: Transport>(
        &mut self,
        transport: &T,
        now: u64,
        code: &str,
    ) -> Vec<(TaskKey, Issue)> {
        let due: Vec<String> = self.due(now).into_iter().map(str::to_owned).collect();
        let interval = self.interval;
        let max_backoff = self.max_backoff;
        let mut found = Vec::new();
        for repo in due {
            let etag = self
                .feeds
                .iter()
                .find(|feed| feed.repo == repo)
                .and_then(|feed| feed.etag.clone());
            let result = transport.fetch(&repo, etag.as_deref());
            // One `repo/…` entry may be configured twice; update both.
            for feed in self.feeds.iter_mut().filter(|feed| feed.repo == repo) {
                match &result {
                    Ok(Response::NotModified) => {
                        feed.failures = 0;
                        feed.next_at = now.saturating_add(self.interval);
                    }
                    Ok(Response::Issues { etag, .. }) => {
                        feed.failures = 0;
                        feed.next_at = now.saturating_add(self.interval);
                        if etag.is_some() {
                            feed.etag.clone_from(etag);
                        }
                    }
                    Err(FetchError::RateLimited { retry_at }) => {
                        feed.failures = feed.failures.saturating_add(1);
                        feed.next_at = retry_at.unwrap_or_else(|| {
                            now.saturating_add(backoff(interval, max_backoff, feed.failures))
                        });
                    }
                    Err(FetchError::Other(_)) => {
                        feed.failures = feed.failures.saturating_add(1);
                        feed.next_at =
                            now.saturating_add(backoff(interval, max_backoff, feed.failures));
                    }
                }
            }
            if let Ok(Response::Issues { issues, .. }) = result {
                found.extend(issues.into_iter().filter_map(|issue| {
                    wants_task(&issue.body, issue.is_pull_request, code).then(|| {
                        let key = TaskKey::new(repo.clone(), issue.number);
                        (key, issue)
                    })
                }));
            }
        }
        found
    }
}

/// The wait after `failures` consecutive failures: `interval * 2^n`, capped.
fn backoff(interval: u64, max: u64, failures: u32) -> u64 {
    let shift = failures.min(16);
    interval.saturating_mul(1u64 << shift).min(max)
}

/// The JSON subset of one entry of `GET /repos/{repo}/issues`.
#[derive(Deserialize)]
struct RawIssue {
    id: u64,
    number: u64,
    title: String,
    body: Option<String>,
    user: RawUser,
    updated_at: String,
    #[serde(default)]
    pull_request: Option<serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
struct RawUser {
    login: String,
}

/// Parse the issues API's array into [`Issue`]s.
///
/// GitHub returns pull requests through this endpoint too; the `pull_request`
/// field is what marks them, and [`wants_task`] is what finally drops them.
///
/// # Errors
///
/// The body is not a JSON array of the fields above.
pub fn parse_issues(json: &str) -> Result<Vec<Issue>, String> {
    let raw: Vec<RawIssue> =
        serde_json::from_str(json).map_err(|err| format!("issues JSON: {err}"))?;
    Ok(raw
        .into_iter()
        .map(|issue| Issue {
            number: issue.number,
            global_id: issue.id,
            title: issue.title,
            body: issue.body.unwrap_or_default(),
            author: issue.user.login,
            updated_at: issue.updated_at,
            is_pull_request: issue.pull_request.is_some(),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mention;
    use std::cell::RefCell;

    /// A transport that answers from a script and records the ETag it was sent.
    struct Fake {
        answers: RefCell<Vec<Result<Response, FetchError>>>,
        seen: RefCell<Vec<(String, Option<String>)>>,
    }

    impl Fake {
        fn new(answers: Vec<Result<Response, FetchError>>) -> Self {
            Self {
                answers: RefCell::new(answers),
                seen: RefCell::new(Vec::new()),
            }
        }
    }

    impl Transport for Fake {
        fn fetch(&self, repo: &str, etag: Option<&str>) -> Result<Response, FetchError> {
            self.seen
                .borrow_mut()
                .push((repo.to_owned(), etag.map(str::to_owned)));
            let mut answers = self.answers.borrow_mut();
            assert!(!answers.is_empty(), "polled more times than scripted");
            answers.remove(0)
        }
    }

    fn issue(number: u64, body: &str) -> Issue {
        Issue {
            number,
            global_id: number * 10,
            title: format!("issue {number}"),
            body: body.to_owned(),
            author: "someone".to_owned(),
            updated_at: "2026-12-07T00:00:00Z".to_owned(),
            is_pull_request: false,
        }
    }

    fn page(etag: &str, issues: Vec<Issue>) -> Result<Response, FetchError> {
        Ok(Response::Issues {
            etag: Some(etag.to_owned()),
            issues,
        })
    }

    #[test]
    fn nothing_is_due_without_a_repository() {
        let mut poller = Poller::new([]);
        assert!(poller.due(0).is_empty());
        let fake = Fake::new(Vec::new());
        assert!(poller.poll(&fake, 0, "zeroth").is_empty());
        assert!(
            fake.seen.borrow().is_empty(),
            "no configuration, no request"
        );
    }

    #[test]
    fn a_success_waits_one_interval_and_replays_the_etag() {
        let mut poller = Poller::with_timing(["yxxbc/Zeroth".to_owned()], 300, 3_600);
        let fake = Fake::new(vec![
            page("etag-1", vec![issue(4, "@zeroth do it")]),
            Ok(Response::NotModified),
        ]);
        let first = poller.poll(&fake, 0, "zeroth");
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].0, TaskKey::new("yxxbc/Zeroth", 4));
        assert_eq!(poller.feeds()[0].etag.as_deref(), Some("etag-1"));
        assert!(poller.due(299).is_empty(), "not before the interval");
        let second = poller.poll(&fake, 300, "zeroth");
        assert!(second.is_empty(), "304 carries no body");
        assert_eq!(
            *fake.seen.borrow(),
            vec![
                ("yxxbc/Zeroth".to_owned(), None),
                ("yxxbc/Zeroth".to_owned(), Some("etag-1".to_owned())),
            ]
        );
        assert_eq!(
            poller.feeds()[0].etag.as_deref(),
            Some("etag-1"),
            "a 304 keeps the cached ETag"
        );
    }

    #[test]
    fn only_wanted_issues_are_returned() {
        let mut poller = Poller::with_timing(["yxxbc/Zeroth".to_owned()], 300, 3_600);
        let mut pr = issue(2, "@zeroth please");
        pr.is_pull_request = true;
        let fake = Fake::new(vec![page(
            "e",
            vec![
                pr,
                issue(3, "```\n@zeroth in code\n```"),
                issue(4, "> @zeroth quoted"),
                issue(5, "@zeroth yes"),
            ],
        )]);
        let found: Vec<u64> = poller
            .poll(&fake, 0, "zeroth")
            .into_iter()
            .map(|(key, _)| key.number)
            .collect();
        assert_eq!(found, vec![5], "PRs, code and quotes never route");
    }

    #[test]
    fn a_failure_backs_off_exponentially_and_one_repo_does_not_block_another() {
        let mut poller = Poller::with_timing(["a/one".to_owned(), "b/two".to_owned()], 100, 10_000);
        let fake = Fake::new(vec![
            Err(FetchError::Other("boom".to_owned())),
            page("ok", vec![issue(1, "@zeroth go")]),
            Err(FetchError::Other("boom".to_owned())),
            Ok(Response::NotModified),
        ]);
        // t=0: both due; "a" fails, "b" succeeds.
        let found = poller.poll(&fake, 0, "zeroth");
        assert_eq!(found.len(), 1, "the healthy repo still delivers");
        assert_eq!(poller.feeds()[0].failures, 1);
        assert_eq!(poller.feeds()[0].next_at, 200, "100 × 2¹");
        assert_eq!(poller.feeds()[1].next_at, 100);
        // t=100: only "b" is due.
        let due = poller.due(100);
        assert_eq!(due, vec!["b/two"]);
        // t=200: "a" retries and fails again → 400 s.
        let error = poller.poll(&fake, 200, "zeroth");
        assert!(error.is_empty());
        assert_eq!(poller.feeds()[0].failures, 2);
        assert_eq!(poller.feeds()[0].next_at, 600, "200 + 100 × 2²");
    }

    #[test]
    fn a_rate_limit_waits_for_the_reset_it_was_given() {
        let mut poller = Poller::with_timing(["a/one".to_owned()], 100, 10_000);
        let fake = Fake::new(vec![Err(FetchError::RateLimited {
            retry_at: Some(5_000),
        })]);
        poller.poll(&fake, 0, "zeroth");
        assert_eq!(poller.feeds()[0].next_at, 5_000);
        // Without a reset the exponential backoff is the fallback.
        let mut poller = Poller::with_timing(["a/one".to_owned()], 100, 10_000);
        let fake = Fake::new(vec![Err(FetchError::RateLimited { retry_at: None })]);
        poller.poll(&fake, 0, "zeroth");
        assert_eq!(poller.feeds()[0].next_at, 200);
    }

    #[test]
    fn backoff_is_capped() {
        let mut poller = Poller::with_timing(["a/one".to_owned()], 1_000, 3_600);
        let fake = Fake::new(vec![Err(FetchError::Other("boom".to_owned()))]);
        poller.poll(&fake, 0, "zeroth");
        assert_eq!(
            poller.feeds()[0].next_at,
            2_000,
            "the first failure already doubles"
        );
        // A long outage cannot overflow into years.
        poller.feeds[0].failures = 40;
        poller.feeds[0].next_at = 0;
        let fake = Fake::new(vec![Err(FetchError::Other("boom".to_owned()))]);
        poller.poll(&fake, 0, "zeroth");
        assert_eq!(poller.feeds()[0].next_at, 3_600);
    }

    #[test]
    fn a_duplicate_repository_gets_one_request() {
        let mut poller = Poller::with_timing(["a/one".to_owned(), "a/one".to_owned()], 100, 1_000);
        let fake = Fake::new(vec![page("e", vec![])]);
        poller.poll(&fake, 0, "zeroth");
        assert_eq!(fake.seen.borrow().len(), 1);
        assert_eq!(poller.feeds()[0].next_at, 100);
        assert_eq!(poller.feeds()[1].next_at, 100);
    }

    #[test]
    fn the_github_payload_reduces_to_issues_and_prs() {
        let json = r#"[
            {"id": 11, "number": 4, "title": "Inbox", "body": null,
             "user": {"login": "someone"}, "updated_at": "2026-12-07T03:40:52Z"},
            {"id": 12, "number": 5, "title": "A PR", "body": "@zeroth",
             "user": {"login": "someone"}, "updated_at": "2026-12-07T03:41:00Z",
             "pull_request": {"url": "https://api.github.com/…"}}
        ]"#;
        let issues = parse_issues(json).expect("the payload parses");
        assert_eq!(issues.len(), 2);
        assert_eq!(issues[0].number, 4);
        assert_eq!(issues[0].body, "", "a null body is empty, not absent");
        assert!(!issues[0].is_pull_request);
        assert!(issues[1].is_pull_request);
        assert!(parse_issues("{}").is_err());
    }

    #[test]
    fn the_matcher_is_shared_with_discovery() {
        // Not a second regex: the poller calls the same `wants_task`.
        assert!(mention::mentions("hey @zeroth", "zeroth"));
        assert!(wants_task("hey @zeroth", false, "zeroth"));
    }
}
