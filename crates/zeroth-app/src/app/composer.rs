//! Editing seams of the composer that live next to
//! [`TextArea`](zeroth_text::textarea::TextArea): placeholders for bracketed
//! pastes, Ctrl+V image attachments, and the `!` shell mode. See
//! `docs/input/paste.md`, `docs/input/image-paste.md` and
//! `docs/input/shell-command.md`.

use super::*;
use crate::app::IMAGE_INPUT_TOKENS;

/// Notice shown when Enter is pressed on a lone `!`, i.e.
/// `Type a command after ! to run it locally (e.g. !ls)`.
pub const SHELL_EMPTY_NOTICE: &str = "Type a command after ! to run it locally (e.g. !ls)";

/// The command in `input` when the line is **`!`-prefixed**: everything after
/// a leading bang, spaces included (`command_query` is stricter because a
/// shell command is full of whitespace). A bare `!` yields `Some("")`.
///
/// A `Some` is what puts the composer into "shell mode" (red footer hint) and
/// what Enter, from an idle composer, runs locally. Ported from
/// `is_bash_shell_command`; see `docs/input/shell-command.md`.
#[must_use]
pub fn shell_query(input: &str) -> Option<&str> {
    input.strip_prefix('!')
}

/// Which occurrence of the placeholder covering `span` this is — how many
/// copies of the same string sit before it. That count is the ordinal tying a
/// placeholder in the text to its `(placeholder, value)` entry in the list,
/// because text order and list order agree (see
/// `paste::distribute_images`).
fn occurrence_ordinal(text: &str, span: &Range<usize>) -> usize {
    let placeholder = &text[span.clone()];
    text[..span.start].matches(placeholder).count()
}

/// Every `(placeholder, ordinal)` occurrence that `span` covers completely,
/// returned **highest ordinal first**. Removing in that order keeps the
/// remaining ordinals valid: an ordinal counts only occurrences ahead of it,
/// and those are untouched by a later removal.
fn swallowed_placeholders<T>(
    text: &str,
    span: &Range<usize>,
    pairs: &[(String, T)],
) -> Vec<(String, usize)> {
    let mut hits: Vec<(String, usize)> = zeroth_text::paste::placeholder_spans(text, pairs)
        .into_iter()
        .filter(|ph| span.start <= ph.start && ph.end <= span.end)
        .map(|ph| {
            let ordinal = occurrence_ordinal(text, &ph);
            (text[ph].to_string(), ordinal)
        })
        .collect();
    hits.reverse();
    hits
}

/// Take the value backing the `ordinal`-th occurrence of `placeholder` out of
/// `pairs`, or `None` if no pair sits at that ordinal (an unbacked marker that
/// was recalled as ordinary text).
fn remove_nth_pair<V>(
    pairs: &mut Vec<(String, V)>,
    placeholder: &str,
    ordinal: usize,
) -> Option<V> {
    let mut seen = 0;
    let mut found = None;
    for (i, (ph, _)) in pairs.iter().enumerate() {
        if ph != placeholder {
            continue;
        }
        if seen == ordinal {
            found = Some(i);
            break;
        }
        seen += 1;
    }
    found.map(|i| pairs.remove(i).1)
}

impl App {
    /// Handle one key press and report what the event loop should do.
    ///
    /// Sending is disabled while a reply streams; quitting (Ctrl+C) and the
    /// tool-view toggle (Ctrl+O) always work, from either screen. Other keys are
    /// dispatched to the active [`View`].
    /// Handle a bracketed-paste event.
    ///
    /// A paste longer than [`zeroth_text::paste::LARGE_PASTE_CHAR_THRESHOLD`]
    /// characters becomes a compact `[Pasted Content N chars]` placeholder in
    /// the composer, with the real text kept in [`pasted`] until `take_input`
    /// splices it back on send. A shorter paste goes in verbatim, exactly as if
    /// typed. The loop calls this only in the conversation view — the Ctrl+O
    /// overlay has no composer. See `docs/input/paste.md`.
    ///
    /// [`pasted`]: App::pasted
    pub fn on_paste(&mut self, pasted: &str) {
        self.focus_workspace_composer();
        // While a Ctrl+R search is open it owns *every* key (see [`on_key`]),
        // and a paste is input: it extends the query, readline-style, rather
        // than editing the preview below (which the next rerun or cancel would
        // overwrite anyway). Control characters would spoil the one-line
        // search field, so they become spaces. See
        // `docs/input/history-search.md`.
        //
        // [`on_key`]: App::on_key
        if self.overlays.history_search.is_some() {
            let clean = pasted.replace(|c: char| c.is_control(), " ");
            self.edit_search_query(|query| query.push_str(&clean));
            return;
        }
        // The `/secrets` page takes a paste just as it takes every key: into
        // its focused field, never into the draft beneath. A secret pasted by
        // mistake must not become a message (`docs/state/secrets.md`).
        if self.nav.view == View::Conversation && self.secrets_page.is_some() {
            self.paste_into_secrets_page(pasted);
            return;
        }
        // Every edit re-derives the active /command, @token and $mention, so
        // remember what was active before inserting.
        let query_before = command_query(self.editor.input.text()).is_some();
        let token_before = self.in_at_token();
        let mention_before = self.in_skill_mention();
        self.insert_paste_at_cursor(pasted);
        self.refresh_command_menu(query_before);
        self.sync_shell_mode();
        self.refresh_file_search(token_before);
        self.refresh_skill_picker(mention_before);
    }

    /// The insertion itself, shared with the ask modal's entry fields
    /// (`docs/tools/ask.md`). Line endings are normalised first; then the text
    /// is either collapsed into a `[Pasted Content N chars]` placeholder (its
    /// body stored in [`pasted`](App::pasted)) or inserted as-is with control
    /// characters sanitised.
    pub(super) fn insert_paste_at_cursor(&mut self, pasted: &str) {
        // iTerm2 and friends send CR or CRLF for pasted newlines. Normalise
        // to LF so the length and the stored text agree with the display.
        let pasted = pasted.replace("\r\n", "\n").replace('\r', "\n");
        let chars = pasted.chars().count();
        if chars > zeroth_text::paste::LARGE_PASTE_CHAR_THRESHOLD {
            let placeholder = zeroth_text::paste::next_paste_placeholder(chars, &self.pasted);
            self.editor.input.insert_str(&placeholder);
            self.pasted.push((placeholder, pasted));
            return;
        }
        // Other control characters (tabs especially) arrive only through a
        // paste, and they desynchronise the cursor: unicode-width gives '\t'
        // one column while ratatui draws zero cells, so the hardware cursor
        // drifts to the right of the text. Sanitise what the composer will
        // render. The large-paste branch needs no cleaning: only its
        // placeholder is displayed and its payload is kept verbatim.
        let clean = pasted.replace(|c: char| c.is_control() && c != '\n', " ");
        self.editor.input.insert_str(&clean);
    }

    /// Consume the composer draft. Large-paste placeholders are spliced back
    /// to their real text and [`pasted`] is emptied, since the composer is now
    /// empty. Every send and queue path takes its text here rather than from a
    /// bare `self.editor.input.take()`, so the model — and the record of what
    /// was sent — sees real content, never a `[Pasted Content N chars]` marker.
    /// See `docs/input/paste.md`.
    ///
    /// Stored secret values are replaced too: the spliced text comes back with
    /// each one swapped for its placeholder ([`redact_typed`]), so the bubble,
    /// ↑ recall, the rollout and every request all read the placeholder, and
    /// the masked names are collected for the toast that reports them
    /// (`docs/state/secrets.md`, *What the user types*).
    ///
    /// [`pasted`]: App::pasted
    /// [`redact_typed`]: App::redact_typed
    pub(super) fn take_input(&mut self) -> String {
        let (text, masked) = self.take_draft();
        self.note_masked(&masked);
        text
    }

    /// [`take_input`](App::take_input) with no announcement: the draft is
    /// spliced and masked in exactly the same way — no draft ever leaves the
    /// composer holding a value — but the masked names are returned instead of
    /// shown. Used by Ctrl+C's clear, where the draft will never be sent.
    pub(super) fn take_draft(&mut self) -> (String, Vec<String>) {
        let text = self.editor.input.take();
        // Taking the draft also consumes its attachments; the idle submit and
        // queue paths stage image paths out beforehand, so anything still
        // attached now is *dropped*: remember it for the boundary to delete.
        // Image placeholders are left in `text` — only paths travel the
        // separate channel. See `docs/input/image-paste.md`.
        self.discard_attachments();
        // Splice before masking, so a value pasted wholesale is redacted as
        // well.
        let text = if self.pasted.is_empty() {
            text
        } else {
            let expanded = zeroth_text::paste::expand_pastes(&text, &self.pasted);
            self.pasted.clear();
            expanded
        };
        self.mask_typed(text)
    }

    /// When the cursor sits on an atomic placeholder — either a large-paste
    /// `[Pasted Content N chars]` or a Ctrl+V `[Image #N]` — delete the
    /// **whole** marker in one keystroke and forget its remembered text or
    /// path, returning `true`. Text pastes are checked before images; both
    /// match by string. `backward` selects Backspace rather than Delete (see
    /// [`zeroth_text::paste::placeholder_to_delete`] for the cursor rules).
    ///
    /// Returns `false` when the cursor is not on a placeholder, letting the
    /// ordinary per-grapheme edit have the key. See `docs/input/paste.md` and
    /// `docs/input/image-paste.md`.
    pub(super) fn delete_placeholder(&mut self, backward: bool) -> bool {
        if let Some(span) = zeroth_text::paste::placeholder_to_delete(
            self.editor.input.text(),
            self.editor.input.cursor(),
            &self.pasted,
            backward,
        ) {
            let ordinal = occurrence_ordinal(self.editor.input.text(), &span);
            let placeholder = self.delete_span(span);
            remove_nth_pair(&mut self.pasted, &placeholder, ordinal);
            return true;
        }
        if let Some(span) = zeroth_text::paste::placeholder_to_delete(
            self.editor.input.text(),
            self.editor.input.cursor(),
            &self.images,
            backward,
        ) {
            let ordinal = occurrence_ordinal(self.editor.input.text(), &span);
            let placeholder = self.delete_span(span);
            // Only this occurrence's own pair goes: text order pairs with
            // list order, so a merged batch's same-named pairs still back
            // their other occurrences. The deleted attachment's temp file is
            // now orphaned; hand the path to the boundary (docs/input/
            // image-paste.md).
            if let Some(path) = remove_nth_pair(&mut self.images, &placeholder, ordinal) {
                self.discarded_images.push(path);
            }
            return true;
        }
        false
    }

    /// Cut the byte `span` out of the composer and return the text it held.
    /// Shared by both halves of [`delete_placeholder`].
    fn delete_span(&mut self, span: Range<usize>) -> String {
        let removed = self.editor.input.text()[span.clone()].to_string();
        self.editor.input.replace_range(span, "");
        removed
    }

    /// A kill-key deletion (Ctrl+W/U/K, Alt+D, Alt+Backspace, and the same
    /// keys inside the amend and ask fields). The span is first **widened** to
    /// cover any paste or image placeholder it touches, so a kill stays as
    /// atomic as Backspace on a placeholder (`docs/input/paste.md`) and never
    /// leaves half a `[Pasted Content N chars]` backed by a live pair. The
    /// pairs for swallowed occurrences are dropped as in
    /// [`delete_placeholder`], and a killed image's temp file is queued in
    /// `discarded_images`. The cursor ends at the start of the span.
    pub(super) fn kill_span(&mut self, span: Range<usize>) {
        let span = self.widen_over_placeholders(span);
        if span.start >= span.end {
            return;
        }
        let text = self.editor.input.text();
        let pastes = swallowed_placeholders(text, &span, &self.pasted);
        let images = swallowed_placeholders(text, &span, &self.images);
        self.editor.input.replace_range(span, "");
        for (placeholder, ordinal) in pastes {
            remove_nth_pair(&mut self.pasted, &placeholder, ordinal);
        }
        for (placeholder, ordinal) in images {
            if let Some(path) = remove_nth_pair(&mut self.images, &placeholder, ordinal) {
                self.discarded_images.push(path);
            }
        }
    }

    /// Expand `span` until it covers every placeholder occurrence it touches.
    /// Placeholder spans never overlap, so a single ordered sweep is enough:
    /// covering one span cannot reach back over an earlier one already checked.
    fn widen_over_placeholders(&self, mut span: Range<usize>) -> Range<usize> {
        let text = self.editor.input.text();
        let mut spans = zeroth_text::paste::placeholder_spans(text, &self.pasted);
        spans.extend(zeroth_text::paste::placeholder_spans(text, &self.images));
        spans.sort_by_key(|r| r.start);
        for ph in spans {
            if ph.start < span.end && ph.end > span.start {
                span.start = span.start.min(ph.start);
                span.end = span.end.max(ph.end);
            }
        }
        span
    }

    /// Attach an image pasted with Ctrl+V: put an `[Image #N]` placeholder at
    /// the cursor and record its temp-PNG `path` in [`images`] (`attach_image`).
    /// The placeholder remains in the message text when sent; the path goes by
    /// its own channel (see [`take_submission_images`]). The loop calls this at
    /// the I/O boundary after `zeroth_media::clipboard` has read the image.
    /// See `docs/input/image-paste.md`.
    ///
    /// [`images`]: App::images
    /// [`take_submission_images`]: App::take_submission_images
    pub fn attach_image(&mut self, path: PathBuf) {
        self.focus_workspace_composer();
        // As with `on_paste`, inserting beside a `/command`, `@token` or
        // `$mention` re-derives the menu, shell mode and picker exactly like
        // any other composer edit.
        let query_before = command_query(self.editor.input.text()).is_some();
        let token_before = self.in_at_token();
        let mention_before = self.in_skill_mention();
        let placeholder = zeroth_text::paste::next_image_placeholder(&self.images);
        self.editor.input.insert_str(&placeholder);
        self.images.push((placeholder, path));
        self.refresh_command_menu(query_before);
        self.sync_shell_mode();
        self.refresh_file_search(token_before);
        self.refresh_skill_picker(mention_before);
    }

    /// Take the image attachments staged by the last idle submit
    /// (`take_recent_submission_images`) as `(placeholder, path)` pairs. The
    /// loop passes them to `start_turn`, which notes each path on the message
    /// that carries its placeholder and gives the bare paths to
    /// [`zeroth_kernel::stream::ReplySource::spawn`]. See
    /// `docs/input/image-paste.md`.
    pub fn take_submission_images(&mut self) -> Vec<(String, PathBuf)> {
        std::mem::take(&mut self.submission_images)
    }

    /// Move all still-attached images to the discarded list — the common tail
    /// of the drop paths (a `take_input` that staged nothing out first).
    pub(super) fn discard_attachments(&mut self) {
        let dropped: Vec<PathBuf> = self.images.drain(..).map(|(_, path)| path).collect();
        self.discarded_images.extend(dropped);
    }

    /// Drain the temp-PNG paths of attachments dropped since the previous
    /// drain: the boundary deletes those files after each key event. The pure
    /// core only records drops; file I/O stays in `main.rs`. See
    /// `docs/input/image-paste.md`.
    pub fn take_discarded_images(&mut self) -> Vec<PathBuf> {
        std::mem::take(&mut self.discarded_images)
    }

    /// Charge `count` attached images to the live token tally as uploaded
    /// input (arrow ↑), the way [`count_user_input`] does for text, so the
    /// status includes them during the backend's pre-stream pause. Does
    /// nothing when no turn is in flight. See `docs/input/image-paste.md`.
    ///
    /// [`count_user_input`]: App::count_user_input
    pub fn count_input_images(&mut self, count: usize) {
        let Some(status) = self.turn.status.as_mut() else {
            return;
        };
        status.tokens += count * IMAGE_INPUT_TOKENS;
        status.arrow = TokenArrow::Up;
    }

    /// Move a leading `!` out of the textarea and into [`shell_mode`] —
    /// `sync_bash_mode_from_text`, run after any edit that could produce one.
    /// The bang lives in the flag (drawn as the `! ` prompt), never in the
    /// text. The mode is only ever *entered* here; leaving it takes an
    /// explicit gesture (Backspace or Esc on empty, or submitting). Does
    /// nothing when already in the mode or when the text does not start with
    /// `!`.
    ///
    /// [`shell_mode`]: App::shell_mode
    pub(super) fn sync_shell_mode(&mut self) {
        if self.shell_mode {
            return;
        }
        // An agent session view has no `!` shell: the draft talks to the
        // agent, so a leading bang is literal text
        // (docs/agents/agent-tool.md).
        if self.overlays.agent_view.is_some() {
            return;
        }
        let Some(rest) = shell_query(self.editor.input.text()) else {
            return;
        };
        let rest = rest.to_string();
        self.shell_mode = true;
        // Only the one-byte bang leaves the text. Move the cursor back with
        // it rather than letting a plain set_text jump to the end.
        let cursor = self.editor.input.cursor().saturating_sub(1);
        self.editor.input.set_text_with_cursor(&rest, cursor);
        self.command_menu = None; // the draft is a literal command now
    }

    /// Forget image pairs that no longer have a placeholder occurrence in the
    /// composer, keeping at most one pair per occurrence and preserving order.
    /// A search-snapshot restore needs this when an async Ctrl+V completed
    /// while the Ctrl+R search owned the composer: the placeholder vanished
    /// with the preview text, and the lingering pair would otherwise ride
    /// invisibly on the next submission. Orphaned temp files go to the
    /// boundary's discard list (docs/input/image-paste.md).
    pub(super) fn reconcile_images_with_input(&mut self) {
        let text = self.editor.input.text().to_string();
        let mut kept: Vec<(String, PathBuf)> = Vec::new();
        for (placeholder, path) in std::mem::take(&mut self.images) {
            let available = text.matches(placeholder.as_str()).count();
            let already = kept.iter().filter(|(ph, _)| *ph == placeholder).count();
            if already < available {
                kept.push((placeholder, path));
            } else {
                self.discarded_images.push(path);
            }
        }
        self.images = kept;
    }
}
