//! Work the event loop hands to short-lived threads and then forgets about.
//!
//! Anything that could stall for a visible moment belongs here rather than in
//! the loop body: encoding a pasted clipboard image, listing a provider's
//! models over the network, or walking a large working tree each cost enough
//! milliseconds that running them inline would stop the spinner and lose
//! keystrokes. Once moved off-thread the loop carries on drawing, and the
//! answer comes back through a channel the `select!` already watches.
//!
//! The jobs below cover the `@` picker's directory walk and ranking
//! ([`spawn_file_search_worker`], driven by [`dispatch_file_search`]), one
//! clipboard read per Ctrl+V ([`spawn_image_paste`]), a provider's model list
//! for `/model` and the startup probe ([`spawn_model_fetch`]), and opening a
//! `file://` or web target through the desktop
//! ([`spawn_open`]) — the opener chain waits on each candidate, so doing that
//! inline would have frozen the loop for as long as the desktop took to start
//! the file manager.
//!
//! Workers are senders only. None of them touches stdin, which leaves the
//! `EventStream` as the one reader of the terminal.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;

use zeroth::app::{App, ServerTest, ToastKind};
use zeroth::clipboard;
use zeroth::file_search::{FileMatch, rank_files, sibling_order};
use zeroth::llm::{self, ModelConfig, ModelEntry};
use zeroth::stream::CancelToken;

use super::Session;

/// One provider's finished model lookup: the label shown to the user if the
/// lookup failed, and either the models or a single-line error. Every
/// configured provider is fetched at once and the picker merges the replies
/// as they arrive. See `docs/providers/llm.md`.
pub(crate) type ModelFetch = (String, Result<Vec<ModelEntry>, String>);

/// Messages the `/login` page receives from its background threads.
#[derive(Debug)]
pub(crate) enum DeviceEvent {
    /// A local endpoint was tested. `test` identifies the request so a late
    /// reply to an abandoned test can be ignored.
    Tested {
        /// The address/token pair that was tried.
        test: ServerTest,
        /// The outcome, already phrased for display.
        verdict: llm::local::Verdict,
    },
}

/// List a local endpoint's models on a worker thread, exactly as `/model`
/// would, and send back the verdict from `llm::local::verdict`. If `cancel`
/// fired while the request was in flight — Esc on the page, or the page
/// closed — no message is produced. `name` and `label` are the identifiers
/// the verdict text refers to. See `docs/providers/local-models.md`.
pub(crate) fn spawn_server_test(
    config: ModelConfig,
    name: String,
    label: String,
    test: ServerTest,
    stop: CancelToken,
    tx: tokio::sync::mpsc::UnboundedSender<DeviceEvent>,
) {
    std::thread::spawn(move || {
        let outcome = llm::models::fetch_models(&config, &stop);
        if stop.is_cancelled() {
            return;
        }
        let verdict = llm::local::verdict(&name, &label, &outcome);
        let _ = tx.send(DeviceEvent::Tested { test, verdict });
    });
}

/// Check the release channel in the background, forwarding only the version
/// string when a newer release exists. The loop records it itself.
pub(crate) fn spawn_update_check(
    repo: String,
    version: String,
    channel: zeroth::update::UpdateChannel,
    api_base: Option<String>,
    tx: tokio::sync::mpsc::UnboundedSender<String>,
) {
    std::thread::spawn(move || {
        if let Ok(latest) =
            zeroth::update::fetch_channel(&repo, &version, channel, api_base.as_deref())
        {
            let _ = tx.send(latest);
        }
    });
}

/// Summarize a new session on a helper thread and append the result to its
/// rollout file, telling the loop only after the write succeeded.
pub(crate) fn spawn_session_title(
    cfg: ModelConfig,
    path: PathBuf,
    user_text: String,
    assistant_text: String,
    tx: tokio::sync::mpsc::UnboundedSender<super::conversation::WorkerEvent>,
) {
    std::thread::spawn(move || {
        let cancel = CancelToken::new();
        let Some(headline) =
            zeroth::session::summarize_session_title(&cfg, &user_text, &assistant_text, &cancel)
        else {
            return;
        };
        let stamp = super::host::utc_stamp();
        if zeroth::session::append_session_title(&path, &headline, &stamp).is_ok() {
            let _ = tx.send(super::conversation::WorkerEvent::SessionTitle {
                path,
                title: headline,
            });
        }
    });
}

/// Fill in titles for old sessions one at a time. Each pass reads at most the
/// first 64 KiB of a file and then waits 50 ms, so a long history neither
/// hammers the provider nor causes a burst of disk reads.
pub(crate) fn spawn_backfill_titles(
    cfg: ModelConfig,
    paths: Vec<PathBuf>,
    cancel: CancelToken,
    tx: tokio::sync::mpsc::UnboundedSender<super::conversation::WorkerEvent>,
) {
    if paths.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        const BACKFILL_CAP: usize = 20;
        for path in paths.into_iter().take(BACKFILL_CAP) {
            if cancel.is_cancelled() {
                break;
            }
            let Some(head) = super::resume::read_head_for_title(&path) else {
                continue;
            };
            let Some((_, items)) = zeroth::session::parse_session(&head) else {
                continue;
            };
            let Some((question, answer)) = zeroth::session::first_turn_texts(&items) else {
                continue;
            };
            let generated =
                zeroth::session::summarize_session_title(&cfg, &question, &answer, &cancel);
            let Some(headline) = generated else {
                if cancel.is_cancelled() {
                    break;
                }
                continue;
            };
            let stamp = super::host::utc_stamp();
            if zeroth::session::append_session_title(&path, &headline, &stamp).is_ok() {
                let _ = tx.send(super::conversation::WorkerEvent::SessionTitle {
                    path,
                    title: headline,
                });
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    });
}

/// Upper bound on entries indexed for the `@` picker. It limits both the walk
/// and the number of matches the picker can show; a walk that hits the limit
/// reports that fact so the count can be labelled honestly.
const FILE_INDEX_CAP: usize = 10_000;
/// Extra directory names to skip, besides every dot-prefixed entry.
const FILE_WALK_DENYLIST: &[&str] = &["target", "node_modules"];

/// The answer of one file-search job: the query it belongs to (so the picker
/// can discard a reply for an older query), the complete ranked list of hits,
/// and whether the underlying walk was cut off at its cap.
pub(crate) struct FileSearchResult {
    query: String,
    matches: Vec<FileMatch>,
    truncated: bool,
}

/// The raw output of a workspace walk: relative paths and a flag saying the
/// cap prevented some entries from being listed.
struct Walk {
    paths: Vec<String>,
    truncated: bool,
}

/// Walk `root` breadth-first, gathering at most `cap` entries. Dotfiles and
/// the names in [`FILE_WALK_DENYLIST`] are skipped; directories are recorded
/// with a trailing `/`. The `truncated` flag means an entry that would have
/// been listed was passed over, so a tree that fills the cap exactly is still
/// complete. Breadth-first order means truncation removes the deepest entries
/// first. No `.gitignore` parsing: the agreed design is dependency-free. See
/// `docs/input/file-search.md`.
///
/// Paths are assembled once, from the folder prefix plus the entry name, with
/// a `/` between them and after a directory name. This costs one allocation
/// per entry, whereas building an absolute path and then shortening it would
/// allocate several times. Building the string by hand also preserves a
/// backslash that is genuinely part of a file name on Linux and macOS. Each
/// folder's entries are collected before any is emitted, and never beyond the
/// room the cap leaves, so one enormous folder cannot overshoot the limit.
fn walk_files(root: &Path, cap: usize) -> Walk {
    let mut listed: Vec<String> = Vec::new();
    // Pending folders are held as their already-listed relative prefix
    // (ending in `/`); the root is the empty prefix.
    let mut pending: VecDeque<String> = VecDeque::new();
    pending.push_back(String::new());
    // Scratch list for one folder: relative path, and whether it is a folder.
    let mut batch: Vec<(String, bool)> = Vec::new();
    while let Some(prefix) = pending.pop_front() {
        let Ok(reader) = std::fs::read_dir(root.join(&prefix)) else {
            continue;
        };
        let mut overflowed = false;
        for item in reader.flatten() {
            let name = item.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') || FILE_WALK_DENYLIST.contains(&name.as_ref()) {
                continue;
            }
            if listed.len() + batch.len() >= cap {
                overflowed = true;
                break;
            }
            let is_dir = item.file_type().is_ok_and(|kind| kind.is_dir());
            let mut rel = String::with_capacity(prefix.len() + name.len() + 1);
            rel.push_str(&prefix);
            rel.push_str(&name);
            if is_dir {
                rel.push('/');
            }
            batch.push((rel, is_dir));
        }
        // Sort within the folder so the whole breadth-first result matches
        // what a bare `@` shows (`file_search::sibling_order`); comparing only
        // each entry's own name keeps the prefix out of the sort.
        batch.sort_by(|(a, a_dir), (b, b_dir)| {
            sibling_order(
                name_tail(a, &prefix, *a_dir),
                *a_dir,
                name_tail(b, &prefix, *b_dir),
                *b_dir,
            )
        });
        for (rel, is_dir) in batch.drain(..) {
            if is_dir {
                pending.push_back(rel.clone());
            }
            listed.push(rel);
        }
        if overflowed {
            return Walk {
                paths: listed,
                truncated: true,
            };
        }
    }
    Walk {
        paths: listed,
        truncated: false,
    }
}

/// The name portion of a walked `path`, given the `prefix` of its containing
/// folder. A trailing `/` is dropped for directories, matching how
/// `FileMatch::name` presents them, so both sorts compare identical text.
fn name_tail<'a>(path: &'a str, prefix: &str, is_dir: bool) -> &'a str {
    let tail = &path[prefix.len()..];
    if is_dir {
        tail.strip_suffix('/').unwrap_or(tail)
    } else {
        tail
    }
}

/// Start the `@` picker's search thread. It receives queries on a blocking
/// channel, discards all but the newest queued query (the debounce), and for
/// each one walks `root` from scratch and ranks the result with
/// [`rank_files`]. Every match is returned, since the picker scrolls and
/// counts the whole list. Walking per query rather than caching at startup
/// means freshly created files show up immediately; the walk is still bounded
/// by [`FILE_INDEX_CAP`]. The thread ends when the request side closes at app
/// exit. It never reads stdin (invariant 1).
pub(crate) fn spawn_file_search_worker(
    root: PathBuf,
    req_rx: std::sync::mpsc::Receiver<String>,
    res_tx: tokio::sync::mpsc::UnboundedSender<super::conversation::WorkerEvent>,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        while let Ok(mut query) = req_rx.recv() {
            // Keep only the latest query if the user typed while we worked.
            while let Ok(newer) = req_rx.try_recv() {
                query = newer;
            }
            let Walk { paths, truncated } = walk_files(&root, FILE_INDEX_CAP);
            let matches = rank_files(&query, paths);
            let result = FileSearchResult {
                truncated,
                matches,
                query,
            };
            if res_tx
                .send(super::conversation::WorkerEvent::FileMatches(result))
                .is_err()
            {
                break; // the loop has gone away
            }
        }
    })
}

/// If the active `@token` has a different query than `last`, send it to the
/// search thread and remember it. Repeated calls for an unchanged query, or a
/// key that performs no edit, therefore do nothing.
pub(crate) fn dispatch_file_search(
    app: &App,
    req_tx: &std::sync::mpsc::Sender<String>,
    last: &mut Option<String>,
) {
    match app.file_search_query() {
        Some(q) if last.as_deref() != Some(q.as_str()) => {
            let _ = req_tx.send(q.clone());
            *last = Some(q);
        }
        None => *last = None,
        Some(_) => {}
    }
}

/// Perform one clipboard image read on its own thread and post the outcome to
/// the image channel polled by `select!`. The thread is detached: if the app
/// quits first, it merely finishes writing a temporary file (the same is true
/// of shell pipe readers), and it never reads stdin (invariant 1). Each Ctrl+V
/// starts a fresh worker, so a double press yields two placeholders in
/// completion order — the synchronous behaviour, without the freeze.
pub(crate) fn spawn_image_paste(
    dir: PathBuf,
    tx: tokio::sync::mpsc::UnboundedSender<super::conversation::WorkerEvent>,
) {
    std::thread::spawn(move || {
        // The receiver lives until shutdown, so a failed send only means the
        // image no longer has anywhere to go.
        let _ = tx.send(super::conversation::WorkerEvent::ImagePaste(
            clipboard::read_clipboard_image(&dir),
        ));
    });
}

/// Fetch one provider's model list on a background thread. One worker runs per
/// configured provider, so the requests overlap; a lookup cancelled while in
/// flight (the picker closed) is dropped. A provider block's static catalog
/// wins for the ids it names — DeepSeek's endpoint omits reasoning, vision and
/// context details — while ids not in the catalog remain visible. If the
/// network listing fails but a static catalog exists, the catalog is still
/// delivered because it came from the file, not the server. See
/// `docs/providers/llm.md`.
pub(crate) fn spawn_model_fetch(
    label: String,
    cfg: Option<ModelConfig>,
    statics: Vec<ModelEntry>,
    cancel: CancelToken,
    tx: tokio::sync::mpsc::UnboundedSender<ModelFetch>,
) {
    std::thread::spawn(move || {
        let result: Result<Vec<ModelEntry>, String> = match cfg {
            Some(cfg) => match llm::models::fetch_models(&cfg, &cancel) {
                Ok(listed) => Ok(llm::models::merge_static(listed, statics)),
                Err(_) if !statics.is_empty() => Ok(statics),
                Err(error) => Err(error.to_string()),
            },
            None => Err(zeroth::i18n::tui::no_provider_configured().to_string()),
        };
        // A result nobody is waiting for any more is not delivered.
        if !cancel.is_cancelled() {
            let _ = tx.send((label, result));
        }
    });
}

/// Hand a link or local path to the desktop's opener on a helper thread. Only
/// failures come back; the loop turns them into a one-line notice.
pub(crate) fn spawn_open(
    target: zeroth::open::Target,
    opener: Option<PathBuf>,
    tx: tokio::sync::mpsc::UnboundedSender<super::conversation::WorkerEvent>,
) {
    std::thread::spawn(move || {
        if let Err(failure) = zeroth::open::launch(&target, opener.as_deref()) {
            // `OpenError::reason` localizes the two common cases (missing file,
            // no handler); anything the opener printed on stderr is passed
            // through untouched.
            let _ = tx.send(super::conversation::WorkerEvent::OpenFailed(
                failure.reason(),
            ));
        }
    });
}

impl Session<'_> {
    /// Route a finished background job to its handler.
    pub(crate) fn on_worker_event(
        &mut self,
        event: super::conversation::WorkerEvent,
    ) -> std::io::Result<()> {
        match event {
            super::conversation::WorkerEvent::FileMatches(result) => self.on_file_matches(result),
            super::conversation::WorkerEvent::ImagePaste(result) => self.on_image_paste(result),
            super::conversation::WorkerEvent::DiffResult(result) => {
                self.on_diff_result(result)?;
            }
            super::conversation::WorkerEvent::OpenFailed(reason) => {
                self.toast(zeroth::i18n::open_failed(&reason), ToastKind::Error);
                // `toast` schedules the expiry tick; the caller still owns the
                // frame that paints the row, as with every other worker.
                self.frame.schedule_frame();
            }
            super::conversation::WorkerEvent::SessionTitle { path, title } => {
                if self.conversation.app.update_resume_title(&path, title) {
                    self.frame.schedule_frame();
                }
            }
        }
        Ok(())
    }

    /// Take a search result into the active `@` picker. A result for a query
    /// that has since changed is ignored by `set_file_matches`; then repaint.
    pub(crate) fn on_file_matches(&mut self, result: FileSearchResult) {
        self.conversation
            .app
            .set_file_matches(&result.query, result.matches, result.truncated);
        self.frame.schedule_frame();
    }

    /// Accept a finished clipboard read: either attach the image to the
    /// composer or report the failure. The error path is gated on whether
    /// committing is allowed (invariant 4); with an overlay up it is recorded
    /// as history and painted on return. See `docs/input/image-paste.md`.
    pub(crate) fn on_image_paste(&mut self, result: Result<PathBuf, String>) {
        match result {
            Ok(path) => {
                self.conversation.app.attach_image(path);
                // A model known not to accept images is warned about right
                // away, though the attachment still travels as a text note so
                // the model can mention it too (docs/tools/tools.md).
                if self.conversation.models.is_blind() {
                    let model = self.conversation.models.active_model().to_string();
                    self.toast(
                        zeroth::i18n::tui::image_input_unsupported(&model),
                        ToastKind::Error,
                    );
                }
            }
            Err(reason) => {
                let text = zeroth::i18n::tui::paste_image_failed(&reason);
                if self.commits_allowed() {
                    self.commit_error_notice(&text);
                } else {
                    self.conversation.app.record_error_message(&text);
                }
            }
        }
        // The new placeholder may sit inside an `@token`, so re-evaluate the
        // picker as for any other composer edit.
        self.conversation.dispatch_file_search();
        self.frame.schedule_frame();
    }
}

/// Read an image's dimensions from its header only, avoiding a full decode —
/// a 12-megapixel screenshot costs a few hundred bytes of I/O.
pub(crate) fn image_dimensions(path: &std::path::Path) -> Option<(u32, u32)> {
    let reader = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?;
    reader.into_dimensions().ok()
}

impl super::conversation::Conversation {
    /// Send a file search if the active `@token` query changed, using the last
    /// query this conversation sent as the comparison point.
    pub(crate) fn dispatch_file_search(&mut self) {
        dispatch_file_search(&self.app, &self.file_req_tx, &mut self.last_file_query);
    }
}

#[cfg(test)]
mod tests {
    use super::walk_files;

    /// A temporary tree holding two top-level files and a directory with one
    /// more, plus a hidden file and a denylisted directory. Only the first
    /// four entries are ever visible to the walk.
    fn tree() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("a temp dir");
        for (path, is_dir) in [
            ("a.txt", false),
            ("b.txt", false),
            (".hidden", false),
            ("sub", true),
            ("sub/inner.txt", false),
            ("target", true),
            ("target/inner.txt", false),
        ] {
            let full = dir.path().join(path);
            if is_dir {
                std::fs::create_dir(full).expect("a dir");
            } else {
                std::fs::write(full, "").expect("a file");
            }
        }
        dir
    }

    #[test]
    fn the_walk_lists_the_workspace_and_says_it_saw_all_of_it() {
        let dir = tree();
        let walk = walk_files(dir.path(), 100);
        assert!(!walk.truncated, "nothing was left out");
        let mut paths = walk.paths;
        paths.sort();
        assert_eq!(paths, ["a.txt", "b.txt", "sub/", "sub/inner.txt"]);
    }

    #[test]
    fn the_walk_says_when_its_cap_left_entries_unlisted() {
        // The picker's count is only honest if a capped walk says so.
        let dir = tree();
        let exact = walk_files(dir.path(), 4);
        assert!(!exact.truncated, "a cap the tree exactly fills cut nothing");
        assert_eq!(exact.paths.len(), 4);
        let short = walk_files(dir.path(), 3);
        assert!(short.truncated, "a fourth entry went unlisted");
        assert_eq!(short.paths.len(), 3);
    }

    #[cfg(unix)]
    #[test]
    fn a_backslash_in_a_name_stays_part_of_the_name() {
        // On macOS and Linux a backslash is a normal file-name character:
        // rewriting `a\b.txt` as `a/b.txt` would invent a folder and make Enter
        // insert a path that points nowhere.
        let dir = tempfile::tempdir().expect("a temp dir");
        let folder = dir.path().join("x\\y");
        std::fs::create_dir(&folder).expect("a dir");
        std::fs::write(folder.join("z.txt"), "").expect("a file");
        std::fs::write(dir.path().join("a\\b.txt"), "").expect("a file");
        let mut paths = walk_files(dir.path(), 100).paths;
        paths.sort();
        assert_eq!(paths, ["a\\b.txt", "x\\y/", "x\\y/z.txt"]);
    }

    #[test]
    fn the_walk_reads_each_folder_into_listing_order() {
        // Sorting each folder as it is read (directories first, names
        // case-insensitively) makes the breadth-first output identical to a
        // bare `@` listing, whatever order the filesystem reported.
        let dir = tempfile::tempdir().expect("a temp dir");
        let root = dir.path();
        // Parents first: `create_dir` is not recursive, so `c` must exist before
        // `c/X` can be made.
        for folder in ["c", "B", "Z", "c/X"] {
            std::fs::create_dir(root.join(folder)).expect("a dir");
        }
        for file in ["b.txt", "A.txt", "a.md", "c/y.txt", "B/q", "c/X/w"] {
            std::fs::write(root.join(file), "").expect("a file");
        }
        let walk = walk_files(root, 100);
        assert_eq!(
            walk.paths,
            [
                "B/", "c/", "Z/", "a.md", "A.txt", "b.txt", "B/q", "c/X/", "c/y.txt", "c/X/w",
            ]
        );
        let listed: Vec<String> = zeroth::file_search::rank_files("", walk.paths.clone())
            .into_iter()
            .map(|m| m.path)
            .collect();
        assert_eq!(listed, walk.paths, "the listing found nothing to move");
    }
}
