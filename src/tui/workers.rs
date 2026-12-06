//! The loop's off-thread workers: three jobs that must not run on the event
//! loop, each on a short-lived `std::thread` reporting back over a channel the
//! `select!` polls.
//!
//! They exist for one reason: every one of them blocks for long enough to be
//! *seen*. A clipboard image's PNG encode, a `/v1/models` round trip, and a
//! walk of the working directory all take tens to hundreds of milliseconds —
//! inline, that freezes the spinner and swallows keystrokes. Off-thread, the
//! loop keeps animating and the result arrives as just another event.
//!
//! - [`spawn_file_search_worker`] — the `@` picker's walk + rank
//!   (`docs/input/file-search.md`), fed by [`dispatch_file_search`].
//! - [`spawn_image_paste`] — one Ctrl+V clipboard read (`docs/input/image-paste.md`).
//! - [`spawn_model_fetch`] — one provider's model list, for the `/model`
//!   picker and the startup capability probe (`docs/providers/llm.md`).
//! - [`spawn_open`] — one `file://` / URL target through the desktop's opener
//!   (`docs/ui/links.md` *Opening a link*) — off-thread because the opener
//!   chain **waits** for each candidate, and inline it would freeze the loop for
//!   as long as the desktop took to launch the file manager.
//!
//! **Invariant 1:** a worker only ever *sends*. None of them reads stdin, so
//! the `EventStream` stays the single stdin reader.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;

use zeroth::app::{App, ServerTest, ToastKind};
use zeroth::clipboard;
use zeroth::file_search::{FileMatch, rank_files, sibling_order};
use zeroth::llm::{self, ModelConfig, ModelEntry};
use zeroth::stream::CancelToken;

use super::Session;

/// A finished `/model` fetch from one provider: its human label (for a failure
/// note) and either the provider's models or a one-line error. The picker
/// fetches every configured provider in parallel and merges these as they land.
/// Carried on the model-fetch worker's channel. See `docs/providers/llm.md`.
pub(crate) type ModelFetch = (String, Result<Vec<ModelEntry>, String>);

/// What the `/login` workers report back: a local server's connection test
/// sends one message, its verdict (`docs/providers/local-models.md`).
#[derive(Debug)]
pub(crate) enum DeviceEvent {
    /// A local server's connection test finished: the test it answers (the
    /// page drops an answer to one it moved on from) and what it found.
    Tested {
        /// The address and token tried.
        test: ServerTest,
        /// The listing's outcome, worded for the page.
        verdict: llm::local::Verdict,
    },
}

/// Test a local server's connection on a worker thread: list its models the
/// way `/model` will (`llm::models::fetch_models`, over `cfg`), and report
/// the verdict — unless `cancel` tripped meanwhile (Esc stopped the test, or
/// the page went away), when nothing is sent. `name` and `label` are what
/// the verdict's sentences call the server. See `docs/providers/local-models.md`.
pub(crate) fn spawn_server_test(
    cfg: ModelConfig,
    name: String,
    label: String,
    test: ServerTest,
    cancel: CancelToken,
    tx: tokio::sync::mpsc::UnboundedSender<DeviceEvent>,
) {
    std::thread::spawn(move || {
        let listed = llm::models::fetch_models(&cfg, &cancel);
        if cancel.is_cancelled() {
            return;
        }
        let verdict = llm::local::verdict(&name, &label, &listed);
        let _ = tx.send(DeviceEvent::Tested { test, verdict });
    });
}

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

/// 在后台线程为当前会话生成简短标题并追加写入 rollout 文件末尾。
pub(crate) fn spawn_session_title(
    cfg: ModelConfig,
    path: PathBuf,
    user_text: String,
    assistant_text: String,
    tx: tokio::sync::mpsc::UnboundedSender<super::conversation::WorkerEvent>,
) {
    std::thread::spawn(move || {
        let cancel = CancelToken::new();
        let Some(title) =
            zeroth::session::summarize_session_title(&cfg, &user_text, &assistant_text, &cancel)
        else {
            return;
        };
        let stamp = super::host::utc_stamp();
        if zeroth::session::append_session_title(&path, &title, &stamp).is_ok() {
            let _ = tx.send(super::conversation::WorkerEvent::SessionTitle { path, title });
        }
    });
}

/// 串行后台补全还没有 `title` 记录的历史会话（每次只读文件头 64 KiB + 间隔 50ms，
/// 防止大量历史同时触发限流或磁盘峰值）。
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
            let Some((user_text, assistant_text)) = zeroth::session::first_turn_texts(&items)
            else {
                continue;
            };
            let Some(title) = zeroth::session::summarize_session_title(
                &cfg,
                &user_text,
                &assistant_text,
                &cancel,
            ) else {
                if cancel.is_cancelled() {
                    break;
                }
                continue;
            };
            let stamp = super::host::utc_stamp();
            if zeroth::session::append_session_title(&path, &title, &stamp).is_ok() {
                let _ = tx.send(super::conversation::WorkerEvent::SessionTitle { path, title });
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    });
}

/// Max entries the `@` picker's worker indexes — bounds each walk's
/// memory/time, and so how many matches the picker can ever hold, since
/// every match goes back . A walk
/// that reaches it says so, and the band's count owns up to it.
const FILE_INDEX_CAP: usize = 10_000;
/// Directory names the walk skips, on top of every hidden (dotfile) entry.
const FILE_WALK_DENYLIST: &[&str] = &["target", "node_modules"];

/// A file-search result for the `@` picker: the `query` it answers (for the
/// staleness guard in `App::set_file_matches`), **every** match the walk
/// found for it, ranked — what the picker scrolls through and counts — and
/// whether that walk stopped at its cap.
pub(crate) struct FileSearchResult {
    query: String,
    matches: Vec<FileMatch>,
    truncated: bool,
}

/// What one walk of the workspace found: the relative paths, and whether it
/// stopped at its cap with entries left unlisted.
struct Walk {
    paths: Vec<String>,
    truncated: bool,
}

/// Walk `root` breadth-first collecting up to `cap` relative paths, skipping
/// hidden entries (dotfiles — so `.git` too) and [`FILE_WALK_DENYLIST`]
/// directories; directories are listed with a trailing `/`. A walk is
/// `truncated` only when an entry it would have listed is left out: it reads
/// on past the cap until it meets one, so a tree that exactly fills the cap is
/// complete. Breadth-first, so a cut drops the deepest entries. Dependency-free
/// (the agreed design — no `.gitignore` parsing). See `docs/input/file-search.md`.
///
/// Each path is built **once**, as its folder's path plus its name joined by
/// `/`: one allocation per entry beside the name `read_dir` hands back, where
/// a full path, a copy relative to the root and a copy with the folder's `/`
/// appended each used to be allocated and thrown away. Joining by hand is
/// also what keeps a name's own `\` — an ordinary character on Linux and
/// macOS — rather than rewriting it into a separator. A folder's entries are
/// gathered before any is listed, never more than the cap has room for (the
/// one more that proves the walk short is noticed, not kept), so a huge last
/// folder costs no more than the cap allows.
fn walk_files(root: &Path, cap: usize) -> Walk {
    let mut paths: Vec<String> = Vec::new();
    // The folders still to read, each as the index of its own entry in
    // `paths` — its path from the root, closing `/` included — or `None` for
    // the root, so an entry's path is that text followed by its name.
    let mut queue: VecDeque<Option<usize>> = VecDeque::from([None]);
    // One folder's listable entries, gathered before any is listed: each
    // one's path from the root and whether it is a folder.
    let mut found: Vec<(String, bool)> = Vec::new();
    while let Some(dir) = queue.pop_front() {
        let folder = dir.map_or("", |i| paths[i].as_str());
        let Ok(entries) = std::fs::read_dir(root.join(folder)) else {
            continue;
        };
        let mut more = false;
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') || FILE_WALK_DENYLIST.contains(&name.as_ref()) {
                continue;
            }
            if paths.len() + found.len() == cap {
                more = true;
                break;
            }
            let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
            let mut path = String::with_capacity(folder.len() + name.len() + 1);
            path.push_str(folder);
            path.push_str(&name);
            if is_dir {
                path.push('/');
            }
            found.push((path, is_dir));
        }
        // In listing order, so the walk as a whole reads like a bare `@`'s
        // list (`file_search::sibling_order`) and that list's sort finds
        // nothing to move. Only a folder's own entries are compared here, by
        // their names alone.
        let start = folder.len();
        found.sort_by(|(a, a_dir), (b, b_dir)| {
            sibling_order(
                own_name(a, start, *a_dir),
                *a_dir,
                own_name(b, start, *b_dir),
                *b_dir,
            )
        });
        for (path, is_dir) in found.drain(..) {
            if is_dir {
                queue.push_back(Some(paths.len()));
            }
            paths.push(path);
        }
        if more {
            return Walk {
                paths,
                truncated: true,
            };
        }
    }
    Walk {
        paths,
        truncated: false,
    }
}

/// An entry's own name inside a walked `path` whose folder's part is the
/// first `start` bytes — a folder's closing `/` left off, as
/// `FileMatch::name` leaves it off, so the walk's sort and the listing's
/// compare the same text.
fn own_name(path: &str, start: usize, is_dir: bool) -> &str {
    let own = &path[start..];
    if is_dir {
        own.strip_suffix('/').unwrap_or(own)
    } else {
        own
    }
}

/// Spawn the `@` file-search worker: a background thread that, for each query —
/// coalescing any that queued while it worked (the debounce) — walks `root`
/// **afresh** and ranks the result ([`rank_files`]), sending a
/// [`FileSearchResult`] back with every match in it, not just the first
/// screenful: the picker scrolls through and counts them all, five rows at a
/// time (`docs/input/file-search.md`). The walk is per-query (bounded by
/// [`FILE_INDEX_CAP`]) rather than cached at startup, so a file the agent just
/// created — or anything else new on disk — appears in the picker immediately;
/// gets the same freshness by starting a new walk per `@`-token session.
/// Exits when the request channel closes (app exit).
/// It only *sends* on the tokio channel; it never reads stdin (invariant 1).
pub(crate) fn spawn_file_search_worker(
    root: PathBuf,
    req_rx: std::sync::mpsc::Receiver<String>,
    res_tx: tokio::sync::mpsc::UnboundedSender<super::conversation::WorkerEvent>,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        while let Ok(mut query) = req_rx.recv() {
            // Coalesce: if the user kept typing, only serve the newest query.
            while let Ok(newer) = req_rx.try_recv() {
                query = newer;
            }
            // Walk fresh every time — a startup-cached list went stale the
            // moment the agent (or anyone) created a file, so `@` in a fresh
            // dir only ever showed the boot-time contents. The walk's list
            // moves into the ranking, so its paths are never copied, and
            // every match comes back.
            let walk = walk_files(&root, FILE_INDEX_CAP);
            let matches = rank_files(&query, walk.paths);
            let result = FileSearchResult {
                query,
                matches,
                truncated: walk.truncated,
            };
            if res_tx
                .send(super::conversation::WorkerEvent::FileMatches(result))
                .is_err()
            {
                break; // the loop is gone
            }
        }
    })
}

/// Dispatch a file search when the active `@token` query changes —
/// `StartFileSearch` on every token change. `last` is the boundary's record of
/// the query last sent, so an unchanged query (or a non-edit key) sends nothing.
pub(crate) fn dispatch_file_search(
    app: &App,
    req_tx: &std::sync::mpsc::Sender<String>,
    last: &mut Option<String>,
) {
    let query = app.file_search_query();
    if query.as_deref() != last.as_deref() {
        if let Some(q) = &query {
            let _ = req_tx.send(q.clone());
        }
        *last = query;
    }
}

/// Run one Ctrl+V clipboard read ([`clipboard::read_clipboard_image`]) on a
/// short-lived background thread, delivering the result on the loop's image
/// channel (`select!` branch 5). Detached: at quit a straggler finishes
/// writing a temp file harmlessly (like the shell pipe readers); it only
/// *sends* — never a stdin reader (invariant 1). Each Ctrl+V spawns its own
/// worker, so a double-press attaches two placeholders in completion order —
/// what synchronous handler does too, minus the UI freeze.
pub(crate) fn spawn_image_paste(
    dir: PathBuf,
    tx: tokio::sync::mpsc::UnboundedSender<super::conversation::WorkerEvent>,
) {
    std::thread::spawn(move || {
        // The receiver only closes at shutdown — a failed send just means
        // there is nothing left to attach to.
        let _ = tx.send(super::conversation::WorkerEvent::ImagePaste(
            clipboard::read_clipboard_image(&dir),
        ));
    });
}

/// Fetch one provider's `/models` list on a background thread (the image-paste
/// pattern), sending the labelled result to the loop. One of these is spawned
/// per configured provider so they fetch in parallel; a cancelled fetch (the
/// picker closed) is dropped. See `docs/providers/llm.md`.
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
                // A provider block's static catalog is the authoritative row
                // for the ids it names (DeepSeek's `/models` carries none of
                // its reasoning/vision/window facts); an extra id the catalog
                // does not name still shows (`docs/research/deepseek-adaptation.md`).
                Ok(listed) => Ok(llm::models::merge_static(listed, statics)),
                // A listing the server refuses still shows a static catalog:
                // those rows came from the file, not the network.
                Err(_) if !statics.is_empty() => Ok(statics),
                Err(e) => Err(e.to_string()),
            },
            None => Err(zeroth::i18n::tui::no_provider_configured().to_string()),
        };
        // Don't deliver a result the picker no longer wants.
        if !cancel.is_cancelled() {
            let _ = tx.send((label, result));
        }
    });
}

/// Read one subscription's usage on a background thread (the `/model` fetch's
/// pattern), sending the result — tagged with the page's `round` and the
/// provider it read — to the loop. One of these runs per signed-in
/// subscription, so they read in parallel; a cancelled read (the page closed,
/// a newer round began) sends nothing. See `docs/providers/usage.md`.
pub(crate) fn spawn_open(
    target: zeroth::open::Target,
    opener: Option<PathBuf>,
    tx: tokio::sync::mpsc::UnboundedSender<super::conversation::WorkerEvent>,
) {
    std::thread::spawn(move || {
        if let Err(error) = zeroth::open::launch(&target, opener.as_deref()) {
            // 本地文件缺失/没有打开程序这两种最常见的失败由 `OpenError` 给出
            // 本地化的一句话；打开程序自身的 stderr 原样保留（那是它的原文）。
            let _ = tx.send(super::conversation::WorkerEvent::OpenFailed(error.reason()));
        }
    });
}

impl Session<'_> {
    /// Dispatch a coalesced one-shot background worker result.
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
                // `toast` only arms the *expiry* frame; the frame that paints
                // the row is the caller's (every other worker does the same).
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
    /// A file-search result from the worker: feed it into the open `@` picker
    /// (stale results — the token moved on — are dropped by `set_file_matches`),
    /// then repaint. See `docs/input/file-search.md`.
    pub(crate) fn on_file_matches(&mut self, result: FileSearchResult) {
        self.conversation
            .app
            .set_file_matches(&result.query, result.matches, result.truncated);
        self.frame.schedule_frame();
    }

    /// A finished Ctrl+V clipboard read: attach the temp image to the composer, or
    /// surface the red failure notice. Committing is view-gated (invariant 4) —
    /// the result may arrive with an overlay up, where the notice is recorded only
    /// and the return repaints it from history. See `docs/input/image-paste.md`.
    pub(crate) fn on_image_paste(&mut self, result: Result<PathBuf, String>) {
        match result {
            Ok(path) => {
                self.conversation.app.attach_image(path);
                // A known non-vision model can't see the paste: warn at once with
                // a toast — the attachment still rides the request as a text note
                // the model reads, so it can tell the user too (docs/tools/tools.md).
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
        // The inserted placeholder may sit in an `@token` — re-derive the picker
        // like any other composer edit.
        self.conversation.dispatch_file_search();
        self.frame.schedule_frame();
    }
}

/// The pixel size of the image at `path`, read from its header — no full
/// decode, so a 12-megapixel screenshot costs a few hundred bytes of I/O.
pub(crate) fn image_dimensions(path: &std::path::Path) -> Option<(u32, u32)> {
    image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
}

impl super::conversation::Conversation {
    /// Kick off a file search when the active `@token` query changed —
    /// `StartFileSearch` on every token change. The last query sent is the
    /// boundary's own record, so an unchanged query (or a non-edit key) sends
    /// nothing.
    pub(crate) fn dispatch_file_search(&mut self) {
        dispatch_file_search(&self.app, &self.file_req_tx, &mut self.last_file_query);
    }
}

#[cfg(test)]
mod tests {
    use super::walk_files;

    /// A temp tree of four listable entries — two files at the top, a
    /// directory holding a third — beside a hidden file and a denylisted
    /// directory the walk never lists.
    fn tree() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("a temp dir");
        let root = dir.path();
        for file in ["a.txt", "b.txt", ".hidden"] {
            std::fs::write(root.join(file), "").expect("a file");
        }
        for sub in ["sub", "target"] {
            std::fs::create_dir(root.join(sub)).expect("a dir");
            std::fs::write(root.join(sub).join("inner.txt"), "").expect("a file");
        }
        dir
    }

    #[test]
    fn the_walk_lists_the_workspace_and_says_it_saw_all_of_it() {
        let dir = tree();
        let walk = walk_files(dir.path(), 100);
        let mut paths = walk.paths.clone();
        paths.sort();
        assert_eq!(paths, ["a.txt", "b.txt", "sub/", "sub/inner.txt"]);
        assert!(!walk.truncated, "nothing was left out");
    }

    #[test]
    fn the_walk_says_when_its_cap_left_entries_unlisted() {
        // The picker counts what the walk found, so a walk cut short by its
        // cap must say so — or the count would claim the whole workspace.
        let dir = tree();
        let exact = walk_files(dir.path(), 4);
        assert_eq!(exact.paths.len(), 4);
        assert!(!exact.truncated, "a cap the tree exactly fills cut nothing");
        let short = walk_files(dir.path(), 3);
        assert_eq!(short.paths.len(), 3);
        assert!(short.truncated, "a fourth entry went unlisted");
    }

    #[cfg(unix)]
    #[test]
    fn a_backslash_in_a_name_stays_part_of_the_name() {
        // On Linux and macOS `\` is an ordinary character in a file name, so
        // `a\b.txt` is one file at the top — listed as `a/b.txt`, it would
        // show under a folder `a` that does not exist, and Enter would
        // insert a path that names nothing.
        let dir = tempfile::tempdir().expect("a temp dir");
        std::fs::write(dir.path().join("a\\b.txt"), "").expect("a file");
        std::fs::create_dir(dir.path().join("x\\y")).expect("a dir");
        std::fs::write(dir.path().join("x\\y").join("z.txt"), "").expect("a file");
        let mut paths = walk_files(dir.path(), 100).paths;
        paths.sort();
        assert_eq!(paths, ["a\\b.txt", "x\\y/", "x\\y/z.txt"]);
    }

    #[test]
    fn the_walk_reads_each_folder_into_listing_order() {
        // Each folder's entries are sorted as they are read — folders first,
        // names without regard to case — so the breadth-first walk comes out
        // in exactly the order a bare `@` lists, whatever order the
        // filesystem returned them in, and the listing's own sort finds
        // nothing to move.
        let dir = tempfile::tempdir().expect("a temp dir");
        let root = dir.path();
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
