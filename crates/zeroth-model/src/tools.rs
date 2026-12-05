use std::path::PathBuf;
use std::time::Duration;

use zeroth_text::links;

use crate::events::ToolRun;
use crate::tool_names::{BASH_SEND_DISPLAY, BASH_SESSION_TOOL_DISPLAY, BASH_WAIT_DISPLAY};
/// The output recorded on a tool that was still running when the user
/// interrupted: it resolves as [`ToolStatus::Failed`] with this explanation
/// (codex: an aborted tool "may have partially executed").
pub const INTERRUPT_TOOL_OUTPUT: &str = "Interrupted by user";

/// The output recorded on a tool that was still running when the backend
/// reported a `stream::StreamEvent::Error` — the turn died before the
/// tool's `ToolEnd` could arrive, so it resolves as [`ToolStatus::Failed`]
/// with this explanation ([`INTERRUPT_TOOL_OUTPUT`]'s error-path twin).
pub const ERROR_TOOL_OUTPUT: &str = "Interrupted by a backend error";

/// How long after the **newest** change a live row still counts as moving
/// ([`LiveTail::anchor`]): a row redrawn within this span of the latest
/// redraw keeps the running cell's window on it; one that has sat still for
/// longer — a download that finished while its siblings go on — has nothing
/// left to show, and gives the window up to the rows that do. Measured from
/// the newest change rather than the clock, so a stall holds the window where
/// it is instead of bouncing it (`docs/ui/tool-streaming.md` *The window follows
/// what is still moving*). Two seconds covers every progress display that
/// updates at least once a second.
pub const LIVE_ACTIVE_SPAN: Duration = Duration::from_secs(2);

/// The running call's **live rows**: the tail of its `output` that the next
/// screen update replaces (`App::push_tool_screen`,
/// `docs/tools/interactive-shell.md`), and — per row — the command clock's reading
/// when its text last changed. The bookkeeping [`apply_tool_screen`] alone
/// leaves out, kept beside the queue rather than on the call because it is
/// live-only: a resolved cell has no moving rows.
///
/// It exists for one question the running cell asks every frame: which rows
/// are **still moving**? A terminal program that redraws in place — pacman's
/// parallel downloads, `docker pull`'s layers — leaves its finished rows
/// *below* the ones still changing, all within the screen's reach and so
/// all `live`, and a window pinned to the output's end showed exactly the
/// rows that had stopped while the motion hid behind `+N lines`
/// ([`anchor`](LiveTail::anchor), `docs/ui/tool-streaming.md`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveTail {
    /// How many bytes at the end of the output are the live rows.
    len: usize,
    /// One stamp per live row, in order: when its text last changed.
    changed: Vec<Duration>,
}

/// The empty tail a call that has streamed no screen update reads — a shared
/// reference, so `App::live_tail` and `App::live_tail_for` can answer
/// without materializing one per call per frame.
pub static EMPTY_LIVE_TAIL: LiveTail = LiveTail {
    len: 0,
    changed: Vec::new(),
};

impl LiveTail {
    /// Fold one screen update into `output` ([`apply_tool_screen`]) and
    /// stamp the rows: a row whose text differs from the row it replaces is
    /// stamped `now`, one that reads the same keeps its stamp. `settled`
    /// lines shift the comparison — they are the old live block's first
    /// rows, out of reach now, so each new row is matched against the old
    /// row that many places down. A row with no counterpart (new, or past a
    /// shift the sender did not make) counts as changed, which at worst
    /// makes every row look live and the window the plain tail it always
    /// was.
    pub fn apply(&mut self, output: &mut String, settled: &str, live: &str, now: Duration) {
        let keep = output.len().saturating_sub(self.len);
        let old: Vec<&str> = if self.len > 0 && output.is_char_boundary(keep) {
            live_rows(&output[keep..])
        } else {
            Vec::new()
        };
        let shift = settled.matches('\n').count();
        let changed: Vec<Duration> = live_rows(live)
            .iter()
            .enumerate()
            .map(
                |(i, row)| match (old.get(i + shift), self.changed.get(i + shift)) {
                    (Some(was), Some(&stamp)) if was == row => stamp,
                    _ => now,
                },
            )
            .collect();
        self.len = apply_tool_screen(output, self.len, settled, live);
        self.changed = changed;
    }

    /// Forget the live rows: a call started or resolved, or appended text
    /// made them final.
    pub fn reset(&mut self) {
        self.len = 0;
        self.changed.clear();
    }

    /// When each live row last changed, in row order — the last
    /// `changed().len()` display lines of the output.
    #[must_use]
    pub fn changed(&self) -> &[Duration] {
        &self.changed
    }

    /// The display line the running cell's window **ends at**, of `lines`
    /// display lines of the output: the lowest live row still moving — one
    /// changed within [`LIVE_ACTIVE_SPAN`] of the newest change — and the
    /// last line when none is (no live rows, or every one of them stopped).
    /// A command whose newest output is at its end — nearly every command —
    /// gets the tail it always had; one redrawing rows above finished ones
    /// gets the rows that move. The newest change itself is always within
    /// the span, so with any live row the answer is a live row.
    #[must_use]
    pub fn anchor(&self, lines: usize) -> usize {
        let last = lines.saturating_sub(1);
        let Some(&latest) = self.changed.iter().max() else {
            return last;
        };
        let rows = self.changed.len().min(lines);
        let base = lines - rows;
        (0..rows)
            .rev()
            .find(|&row| latest.saturating_sub(self.changed[row]) <= LIVE_ACTIVE_SPAN)
            .map_or(last, |row| base + row)
    }
}

/// The rows of a live block as the display splits them: none for an empty
/// block, else one per line, a trailing newline (which no sender adds)
/// closing the last row rather than opening an empty one.
fn live_rows(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    text.strip_suffix('\n')
        .unwrap_or(text)
        .split('\n')
        .collect()
}

/// The lifecycle of a tool call — selects its bullet colour when rendered:
/// waiting is dim, running is blue, success green, failure red.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolStatus {
    /// Queued in a parallel batch but not yet started — shown live as a dim
    /// `⎿ Waiting…` cell alongside the running call, until its own `ToolStart`
    /// flips it to [`Running`](ToolStatus::Running). Only a batched sibling is
    /// ever `Waiting`; a lone tool (the `!` shell, the dummy's single calls)
    /// starts `Running`. See `docs/tools/parallel-tools.md`.
    Waiting,
    /// Executing — shown live (blue) in the bottom region while it runs.
    Running,
    /// Finished successfully (green).
    Ok,
    /// Finished with an error (red).
    Failed,
    /// Resolved by moving to the **background** (a `run_in_background` bash
    /// call, or Ctrl+B on a running command): the process keeps running under
    /// the `App::background` registry while the cell resolves with a green
    /// bullet and the fixed `⎿ Running in the background (↓ to manage)` row —
    /// the stored `output` is the model-facing text (interim-output
    /// path), never displayed. See `docs/tools/background.md`.
    Backgrounded,
}

/// One tool invocation: its `name`, a short `args` summary, its lifecycle
/// `status`, and the (possibly multi-line) `output` it produced.
///
/// While running, `output` is empty/partial and `status` is
/// [`ToolStatus::Running`]; once finished it is recorded in `App::history` so
/// it repaints on resize and is listed in full in the Ctrl+O tool-output view.
/// Inline it renders collapsed (a one-line peek); the full `output` is only shown
/// in that separate view.
/// One tool call the model asked for, accumulated from the streamed
/// `tool_calls` deltas. `arguments` is the raw JSON string the model emitted —
/// parsed per-tool. Lives here so a provider can hand a parsed call back
/// without depending on the tool executor (`docs/architecture/workspace-crates.md`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCallRequest {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCall {
    pub name: String,
    pub args: String,
    pub status: ToolStatus,
    pub output: String,
    /// Wall-clock stamp of when the call finished (set in `App::end_tool`).
    /// Recorded but not currently displayed — only user-message stamps show.
    /// Empty while running and when no clock is injected. See
    /// `docs/ui/timestamps.md`.
    pub timestamp: String,
    /// Whether this is a `!` shell command (set by `App::begin_shell`). A
    /// shell call renders **headerless** — just its `⎿` output lines, flush
    /// under the `Role::Shell` header message recorded with it — instead of
    /// the `● name(args)` bullet header. See `docs/input/shell-command.md`.
    pub shell: bool,
    /// Set when a `!` shell command's output **exceeded the in-memory cap** and
    /// was cut: `output` holds only the retained head, and the cell appends a
    /// dim `…` marker at the end of the expanded output (`ui::tool_full_lines`)
    /// to show more was dropped. `false` for output kept in full. See
    /// `docs/input/shell-command.md`.
    pub truncated: bool,
    /// The **model-facing** tool result, when it differs from the displayed
    /// `output`. Set only by a permission rejection (`docs/state/permissions.md`):
    /// the cell shows the short `User rejected write to hello.py` (plus the
    /// amended instructions) while the model reads the full stop-and-wait
    /// text. `context::context_messages` replays *this* — via
    /// [`context_text`](ToolCall::context_text) — so a later turn's context
    /// carries exactly what the live loop sent, Tab's amend feedback
    /// included.
    ///
    /// `None` for every ordinary call, whose display *is* what the model read.
    /// (A [`ToolStatus::Backgrounded`] call splits the same way from the other
    /// side: its `output` holds the model-facing launch text and the cell's
    /// row is synthesized from the status.)
    pub context_output: Option<String>,
    /// How the call came to run **without the user's approval** — the auto
    /// mode classifier's `Allowed by auto mode classifier`
    /// (`docs/state/permissions.md`). Set by `App::set_tool_note` right after
    /// the call starts; the resolved cell appends it as a dim `⎿` row (the
    /// example transcript's last line), and a `/resume` restores it. `None`
    /// for every call the user approved (or that needed no approval).
    pub approval_note: Option<String>,
    /// The model's **verbatim** JSON arguments for this call, beside the
    /// derived one-line `args` summary. This is what
    /// `context::context_messages` replays on the assistant
    /// `tool_calls` entry, so a later turn sees the call the model really
    /// made: a `write`'s whole `content`, an `edit`'s two strings, a `bash`
    /// call's `timeout`. The summary alone was lossy — a `write` replayed as
    /// `{"path": …}` — which is why the executor could not collapse its
    /// result to one line before (`docs/architecture/context.md`, `docs/tools/tools.md`).
    ///
    /// `None` for a `!` shell cell, a call the app synthesized itself, and
    /// every record written before the field existed — the summary
    /// reconstruction stays the fallback for those.
    pub arguments: Option<String>,
    /// The **parallel batch** this call was announced in
    /// (`App::start_tool_batch`), or `None` for a lone call. Every call of
    /// one round's batch shares the id, which is what lets the renderer
    /// collapse a run of MCP cells that really ran *in parallel* into one
    /// `Called deepwiki 2 times (ctrl+o to expand)` line without also
    /// collapsing two sequential calls that happen to sit next to each other
    /// in history. Round-trips through the rollout (`docs/tools/mcp.md`).
    pub batch: Option<u64>,
    /// The provider's own id for this call — the `tool_calls[].id` the
    /// model's round carried and the wire echoed back with its result — so
    /// the next request's derived context can send the id the provider
    /// already cached rather than a synthesized `call_N`
    /// (`docs/providers/prompt-caching.md`). `None` on a record made before the field
    /// existed, a `!` shell run, or a call no round announced.
    pub call_id: Option<String>,
    /// The call's index in its round as the model made it (0-based) —
    /// `batch`'s companion, and what lets the derived context replay a
    /// round in the wire's order when its records landed in another: a
    /// subagent group resolves before the round's ordinary calls run, so
    /// `[bash, agent, read]` records as `[agent, bash, read]`
    /// (`docs/providers/prompt-caching.md`). `None` wherever `call_id` is.
    pub position: Option<usize>,
    /// How the call ran — its exit code, how long it ran, and why it failed
    /// (`docs/state/rollout-records.md`). Stated by the event that resolved it
    /// (`App::set_tool_run`), or stamped here when the app resolves the
    /// call itself (an Esc, a backend error); recorded on the rollout's
    /// `tool` line. All `None` for a call nothing measured: the offline
    /// demo's, and a record from before the field.
    pub run: ToolRun,
}

/// 打断一个正在运行的工具的代价（`docs/ui/redesign.md` §1.13）。
///
/// 回合进行中按 Enter 是注入本回合（steer），消息要等到下一个轮次边界才被读到；
/// 用户若想立刻送达，就得打断当前工具。这个分类回答的就是「打断会损失什么」，
/// 由工具自己声明，界面不猜——同一句等待里跑的是 `grep` 还是 `cargo build`，
/// 代价差三个数量级。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InterruptCost {
    /// 只读工具：取消即丢弃，没有副作用。
    Free,
    /// 会写盘或长时间运行：杀掉进程组会留下半写产物（增量缓存、改了一半的文件、
    /// 跑了一半的测试）。
    Costly,
    /// 正在等用户回答：打断等于否掉自己的回答，用户得重来一遍。
    Stuck,
    /// 整个回合不可注入（`!` shell 回合）。界面不该给这条等待行配 steer。
    Blocking,
}

impl InterruptCost {
    /// 该分级下的英文短句，供界面与测试共用；中文译文在 `i18n::ui`。
    #[must_use]
    pub const fn is_destructive(self) -> bool {
        matches!(self, Self::Costly)
    }
}

impl ToolCall {
    /// 打断这个调用要付的代价。`!` shell 回合不可注入，永远是 [`Blocking`]；
    /// 只读工具 [`Free`]；等待用户回答的 [`Stuck`]；其余一律按 [`Costly`] 处理
    /// ——未知的工具不该被承诺「随便打断」。
    ///
    /// [`Blocking`]: InterruptCost::Blocking
    /// [`Free`]: InterruptCost::Free
    /// [`Stuck`]: InterruptCost::Stuck
    /// [`Costly`]: InterruptCost::Costly
    #[must_use]
    pub fn interrupt_cost(&self) -> InterruptCost {
        if self.shell {
            return InterruptCost::Blocking;
        }
        match self.name.as_str() {
            "Read" | "Grep" | "Glob" | "WebSearch" | "WebFetch" | "Skill" | "ToolSearch"
            | "Remember" | "Memory" | "AgentList" | "BashList" => InterruptCost::Free,
            "AskUserQuestion" => InterruptCost::Stuck,
            _ => InterruptCost::Costly,
        }
    }

    /// Whether Ctrl+B has something to hand to the background for this call:
    /// a model `bash`, a `!` shell run, or a wait on a session (the wait ends
    /// — the session already runs there). The same set the live cell draws
    /// the hint on (`ui::tool::ctrl_b_hint`); the renderer asks per cell, and
    /// `App::background_target` picks the first running one.
    #[must_use]
    pub fn backgroundable(&self) -> bool {
        if self.shell {
            return true;
        }
        matches!(
            self.name.as_str(),
            "Bash" | BASH_WAIT_DISPLAY | BASH_SEND_DISPLAY | BASH_SESSION_TOOL_DISPLAY
        )
    }

    /// Add a provenance note after any this call already carries: one call
    /// can collect several — its approval, a `PreToolUse` hook's, a
    /// `PostToolUse` hook's — and its cell's one dim row shows them all, in
    /// the order they came, rather than the last alone.
    pub fn add_note(&mut self, note: &str) {
        match &mut self.approval_note {
            Some(notes) => {
                notes.push_str(" · ");
                notes.push_str(note);
            }
            None => self.approval_note = Some(note.to_string()),
        }
    }

    /// What the **model** read as this call's result — [`context_output`]
    /// when the display diverged from it, else the displayed `output`. The
    /// one seam `context::context_messages` and the token tally read,
    /// so a rejection's replay can never drift from what was actually sent.
    ///
    /// [`context_output`]: ToolCall::context_output
    #[must_use]
    pub fn context_text(&self) -> &str {
        self.context_output.as_deref().unwrap_or(&self.output)
    }
}

/// How a file tool's path reads on the screen (`docs/tools/tools.md` *Path
/// display*): a `Read`/`Write`/`Edit` argument under the session's cwd shows
/// **relative** to it (`hello.py`, `src/app.rs`), one outside the cwd but
/// under the home directory shows **`~`-relative** (`~/hello.py`), and
/// anything else shows **absolute** (`/tmp/x.py`; another user's home is not
/// `~`). The `● Write({path})` header applies it at render time — inline, in
/// the live strip and in the Ctrl+O transcript alike, as do the permission
/// prompt's target row and the agent rows that name a file — while the
/// `Wrote N lines to {path}` / `Updated {path} (+A -D)` corner head under it
/// stays what the executor recorded: its own cwd-relative form
/// (`llm::tools::display_path`, a `../` climb outside the cwd). The record
/// underneath keeps the model's own absolute argument, which is what the
/// derived context (Ctrl+D), the rollout, the classifier's action log and
/// the permission rules read.
///
/// The rule itself is [`llm::tools::header_path`](header_path),
/// the corner row's `display_path`'s sibling (pure and lexical: `.`/`..`
/// collapse, a relative input resolves against the cwd first, symlinks are
/// never consulted, containment is component-wise so `/home/user2` is not
/// under `/home/user`); this is the session policy that carries the two
/// directories to it. Injected at the I/O boundary
/// (`App::set_path_display`) like the clock; the [`VERBATIM`](Self::VERBATIM)
/// default — no cwd — leaves every path exactly as recorded, which is what
/// every unit test renders with.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PathDisplay {
    /// The absolute working directory, or `None` for the verbatim policy.
    cwd: Option<PathBuf>,
    /// The absolute home directory, when one is known.
    home: Option<PathBuf>,
    /// The session's scratchpad, when it has one (`docs/tools/scratchpad.md`).
    scratchpad: Option<PathBuf>,
}

impl PathDisplay {
    /// The policy that shortens nothing — the unit-test default, and what a
    /// session whose cwd is unreadable falls back to.
    pub const VERBATIM: Self = Self {
        cwd: None,
        home: None,
        scratchpad: None,
    };

    /// The policy for a session launched in `cwd` with the user's `home`. A
    /// relative `cwd` has nothing to relate a path to and yields the verbatim
    /// policy; a relative `home` is dropped, leaving no `~` rule.
    #[must_use]
    pub fn new(cwd: impl Into<PathBuf>, home: Option<PathBuf>) -> Self {
        let cwd: PathBuf = cwd.into();
        Self {
            cwd: cwd.is_absolute().then_some(cwd),
            home: home.filter(|home| home.is_absolute()),
            scratchpad: None,
        }
    }

    /// The same policy, knowing the session's scratchpad `dir` — an absolute
    /// one; a relative directory is no scratchpad at all.
    #[must_use]
    pub fn with_scratchpad(mut self, dir: Option<PathBuf>) -> Self {
        self.scratchpad = dir.filter(|dir| dir.is_absolute());
        self
    }

    /// Whether `path` names a file in a session's scratchpad — this
    /// session's own, wherever `ZEROTH_SCRATCHPAD_DIR` put it, or any
    /// session's by the layout, so a resumed conversation still knows the
    /// files an earlier process wrote there
    /// ([`scratchpad::is_session_scratchpad`](zeroth_fs::scratchpad::is_session_scratchpad)).
    /// What folds a `write`/`edit` into the collapsed group as a scratchpad
    /// edit (`docs/ui/tool-groups.md`).
    #[must_use]
    pub fn in_scratchpad(&self, path: &str) -> bool {
        let path = std::path::Path::new(path);
        self.scratchpad
            .as_deref()
            .is_some_and(|root| zeroth_fs::scratchpad::contains(root, path))
            || zeroth_fs::scratchpad::is_session_scratchpad(path)
    }

    /// `path` as the screen shows it — `header_path`
    /// against the session's cwd and home: relative under the cwd (`.` for
    /// the cwd itself), `~`-relative under home (`~` for home itself),
    /// absolute otherwise — or unchanged under the verbatim policy.
    #[must_use]
    pub fn display(&self, path: &str) -> String {
        match &self.cwd {
            Some(cwd) => header_path(path, cwd, self.home.as_deref()),
            None => path.to_string(),
        }
    }

    /// The `file://` target the header's shown path **links** to
    /// (`links::file_url`, `docs/ui/links.md`): the
    /// file's absolute URI whatever short form [`display`](Self::display)
    /// painted, a relative argument resolved against the session's cwd.
    /// `None` when there is nothing to resolve a relative path against — the
    /// verbatim policy, whose absolute paths still link — or for an empty
    /// one; the header then paints the path plain.
    #[must_use]
    pub fn file_url(&self, path: &str) -> Option<String> {
        if path == "~" {
            let home = self.home.as_deref()?;
            return links::file_url(home.to_str()?, self.cwd.as_deref());
        }
        if let Some(rest) = path.strip_prefix("~/") {
            let home = self.home.as_deref()?;
            let joined = home.join(rest);
            return links::file_url(joined.to_str()?, self.cwd.as_deref());
        }
        links::file_url(path, self.cwd.as_deref())
    }
}

/// Fold a running command's live update into its call's
/// `output` (`docs/tools/interactive-shell.md`): drop the `live_len` bytes of live
/// rows appended last time, append the `settled` text, then the new `live`
/// rows — whose length is returned for the next update. Shared by the main
/// session's `App::push_tool_screen` and a subagent's run.
pub fn apply_tool_screen(output: &mut String, live_len: usize, settled: &str, live: &str) -> usize {
    let keep = output.len().saturating_sub(live_len);
    if output.is_char_boundary(keep) {
        output.truncate(keep);
    }
    output.push_str(settled);
    output.push_str(live);
    live.len()
}

/// An absolute path split lexically into its root prefix (empty on Unix, the
/// drive on Windows) and its normal components, `.` dropped and `..` collapsed
/// (saturating at the root). `None` for a relative path.
pub fn absolute_parts(p: &std::path::Path) -> Option<(String, Vec<String>)> {
    use std::path::Component;
    let mut root = String::new();
    let mut absolute = false;
    let mut parts: Vec<String> = Vec::new();
    for component in p.components() {
        match component {
            Component::Prefix(prefix) => {
                root.push_str(&prefix.as_os_str().to_string_lossy());
            }
            Component::RootDir => absolute = true,
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop();
            }
            Component::Normal(seg) => parts.push(seg.to_string_lossy().into_owned()),
        }
    }
    absolute.then_some((root, parts))
}

/// The `● Read/Write/Edit({path})` **header's** form of a file tool's path —
/// where the file *is*, the way a person at that terminal reads it (Claude
/// Code's look, `docs/tools/tools.md` *Path display*): under `cwd` by its relative
/// path (`hello.py`, `hello/hello.py`; the cwd itself is `.`), outside it but
/// under `home` by its `~` form (`~/hello.py`; home itself is `~`), anything
/// else by its absolute path (`/tmp/hello.py`; another user's home is not
/// `~`). The corner row beneath keeps `display_path`'s cwd-relative `../`
/// climb — the two answer different questions: the header says *which
/// file*, the corner row says where it is from here.
///
/// Display only: the tool schemas ask the model for **absolute** paths and
/// the record keeps them — the call's verbatim `arguments` and `args`
/// summary, the executor's acks and the derived context never go through
/// here; `app::PathDisplay` is the session policy that calls it at render
/// time. Purely lexical like `display_path` — `.`/`..` collapse,
/// containment is component-wise (`/home/userx` is not under `/home/user`),
/// symlinks are never consulted — but a **relative** input resolves against
/// `cwd` first, so `../sib/f.txt` reads as where it lands rather than as the
/// climb the model spelled; a relative `cwd`, an empty path and a path on a
/// different root than `cwd` (a Windows drive mismatch) stay as given.
#[must_use]
pub fn header_path(path: &str, cwd: &std::path::Path, home: Option<&std::path::Path>) -> String {
    if path.is_empty() {
        return String::new();
    }
    let Some((cwd_root, cwd_parts)) = absolute_parts(cwd) else {
        return path.to_string(); // a relative cwd — nothing to relate to
    };
    let given = std::path::Path::new(path);
    let resolved = if given.is_absolute() {
        given.to_path_buf()
    } else {
        cwd.join(given)
    };
    let Some((root, parts)) = absolute_parts(&resolved) else {
        return path.to_string();
    };
    if root != cwd_root {
        return path.to_string(); // different roots: keep the absolute path
    }
    if let Some(rest) = parts.strip_prefix(cwd_parts.as_slice()) {
        return if rest.is_empty() {
            ".".to_string()
        } else {
            rest.join("/")
        };
    }
    if let Some((home_root, home_parts)) = home.and_then(absolute_parts)
        && home_root == root
        && let Some(rest) = parts.strip_prefix(home_parts.as_slice())
    {
        return if rest.is_empty() {
            "~".to_string()
        } else {
            format!("~/{}", rest.join("/"))
        };
    }
    format!("{root}/{}", parts.join("/"))
}

#[cfg(test)]
mod interrupt_cost_tests {
    use super::*;

    /// 一个只有名字的最小调用；其余字段无关，用默认值。
    fn call(name: &str) -> ToolCall {
        ToolCall {
            name: name.to_string(),
            args: String::new(),
            status: ToolStatus::Running,
            output: String::new(),
            timestamp: String::new(),
            shell: false,
            truncated: false,
            context_output: None,
            approval_note: None,
            arguments: None,
            batch: None,
            call_id: None,
            position: None,
            run: ToolRun::default(),
        }
    }

    #[test]
    fn read_only_tools_are_free_to_interrupt() {
        for name in ["Read", "Grep", "Glob", "WebSearch", "WebFetch", "Skill"] {
            assert_eq!(
                call(name).interrupt_cost(),
                InterruptCost::Free,
                "{name} reads only, so cancelling it loses nothing"
            );
        }
    }

    #[test]
    fn writers_and_long_runners_cost_their_half_written_state() {
        for name in ["Bash", "Write", "Edit", "Task", "Agent"] {
            assert_eq!(call(name).interrupt_cost(), InterruptCost::Costly, "{name}");
        }
        // 未知工具按代价处理：不承诺「随便打断」。
        assert_eq!(call("SomeNewTool").interrupt_cost(), InterruptCost::Costly);
    }

    #[test]
    fn a_question_waiting_on_the_user_is_stuck_not_costly() {
        // 打断它等于否掉自己的回答，用户得重来一遍——界面反过来劝他先答。
        assert_eq!(
            call("AskUserQuestion").interrupt_cost(),
            InterruptCost::Stuck
        );
    }

    #[test]
    fn a_shell_turn_is_blocking_because_it_never_steers() {
        let mut shell = call("Bash");
        shell.shell = true;
        assert_eq!(shell.interrupt_cost(), InterruptCost::Blocking);
    }

    #[test]
    fn only_the_costly_class_is_destructive() {
        assert!(InterruptCost::Costly.is_destructive());
        for cost in [
            InterruptCost::Free,
            InterruptCost::Stuck,
            InterruptCost::Blocking,
        ] {
            assert!(!cost.is_destructive(), "{cost:?}");
        }
    }
}
