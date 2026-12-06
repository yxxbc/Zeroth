//! The [`App`] side of the `resume` overlay. The pure state and its
//! helpers live in [`super::model`].

use super::model::*;
use crate::app::*;

impl App {
    /// 打开 `/resume` 选择器（兼容旧签名的便捷入口，从 `cwd` 推导项目名）。
    pub fn open_resume_picker(&mut self, sessions: Vec<SessionSummary>, cwd: String) {
        let project_name = zeroth_model::session::project_name_from_cwd(&cwd);
        let project_id = if cwd.is_empty() {
            String::new()
        } else {
            format!("path:{cwd}")
        };
        self.open_resume_picker_for_project(sessions, cwd, project_id, project_name);
    }

    /// 打开 `/resume` 选择器并传入当前项目的稳定指纹与名称，支持跨路径归类。
    pub fn open_resume_picker_for_project(
        &mut self,
        sessions: Vec<SessionSummary>,
        cwd: String,
        project_id: String,
        project_name: String,
    ) {
        self.shortcuts_open = false;
        self.composer.backtrack = Backtrack::default();
        self.overlays.resume_picker = Some(ResumePicker {
            sessions,
            cwd,
            project_id,
            project_name,
            ..ResumePicker::default()
        });
        self.nav.view = View::ResumePicker;
    }

    /// Resume the highlighted (filtered) row — Enter's action, shared with a
    /// click on a row so the two can never pick different sessions. An empty
    /// list has nothing to resume and the picker stays up.
    pub(crate) fn resume_selected_session(&mut self) -> Action {
        let Some(picker) = self.overlays.resume_picker.as_ref() else {
            return Action::None;
        };
        match picker.matches().get(picker.selected) {
            Some(selected) => Action::ResumeSession(selected.path.clone()),
            None => Action::None,
        }
    }

    /// A click on a session row: highlight it, or resume it when it is
    /// already highlighted — the permission prompt's two-step rule, for the
    /// same reason (a stray click on a picker should not load a session).
    pub fn click_resume_row(&mut self, index: usize) -> Action {
        let Some(picker) = self.overlays.resume_picker.as_mut() else {
            return Action::None;
        };
        if index >= picker.matches().len() {
            return Action::None;
        }
        if picker.selected == index {
            return self.resume_selected_session();
        }
        picker.selected = index;
        Action::None
    }

    /// Dismiss the `/resume` picker (Esc/Ctrl+C, a failed load, or right
    /// after a successful one): back to the conversation view. The loop
    /// leaves the alternate screen and repaints, the Ctrl+O return.
    pub fn close_resume_picker(&mut self) {
        self.overlays.resume_picker = None;
        self.nav.view = View::Conversation;
    }

    /// 后台生成完某条会话的自动标题后，实时更新仍打开的 `/resume` 列表行。
    pub fn update_resume_title(&mut self, path: &std::path::Path, title: String) -> bool {
        let Some(picker) = self.overlays.resume_picker.as_mut() else {
            return false;
        };
        let mut updated = false;
        for row in &mut picker.sessions {
            if row.path == path {
                row.preview = title.clone();
                updated = true;
            }
        }
        updated
    }

    /// Install a loaded session as the conversation — the `/resume` swap.
    /// The `/clear` reset shape (`clear_conversation`: wipe the streaming
    /// buffer/tool/status, drain the queue into discarded images) with
    /// `items` as the new history, and the picker closed. A turn can't be
    /// *active* here (`/resume` is rejected mid-task) — the wipes are
    /// belt-and-braces. The composer draft, its attachments, and the ↑-recall
    /// history survive, like `/clear`. See `docs/state/resume.md`.
    ///
    pub fn load_session(&mut self, items: Vec<HistoryItem>) {
        self.clear_conversation();
        self.conversation.history = items;
        // The task list comes back with the conversation: the last task
        // record's snapshot is the state it had (docs/tools/task-tools.md).
        self.reset_tasks_from_history();
        // A rollout cut short mid-turn ends with its user message; that tail
        // belongs to the resumed conversation, not to any new turn — fence it
        // off from the interrupt-undo (docs/input/interrupt.md).
        self.undo_floor = self.conversation.history.len();
        // The gauge re-seats on the loaded conversation (docs/architecture/compact.md).
        self.refresh_context_used();
        self.close_resume_picker();
    }

    /// Keys while the `/resume` session picker is showing — picker
    /// key handling, sized down: ↑/↓ move the highlight (wrapping at the
    /// ends), PageUp/PageDown jump by [`RESUME_PAGE`] (clamped), Home/End
    /// jump to the ends, Enter resumes the highlighted session, and Esc
    /// clears a non-empty search before it closes anything. Any plain printable character types
    /// into the search (Backspace pops) — navigation lives on the
    /// non-printable keys, `allow_plain_char_navigation`. Ctrl+C and
    /// Ctrl+O are handled globally in [`on_key`] (close / inert).
    ///
    /// [`on_key`]: App::on_key
    pub(crate) fn on_key_resume_picker(&mut self, key: KeyEvent) -> Action {
        let Some(picker) = self.overlays.resume_picker.as_mut() else {
            return Action::None;
        };
        let len = picker.matches().len();
        let last = len.saturating_sub(1);
        match key.code {
            KeyCode::Up => picker.selected = wrap_step(picker.selected, len, -1),
            KeyCode::Down => picker.selected = wrap_step(picker.selected, len, 1),
            KeyCode::PageUp => picker.selected = picker.selected.saturating_sub(RESUME_PAGE),
            KeyCode::PageDown => picker.selected = (picker.selected + RESUME_PAGE).min(last),
            KeyCode::Home => picker.selected = 0,
            KeyCode::End => picker.selected = last,
            KeyCode::Enter => return self.resume_selected_session(),
            KeyCode::Esc => {
                if picker.query.is_empty() {
                    self.close_resume_picker();
                    return Action::CloseResumePicker;
                }
                // Esc clears the search first ; the next Esc closes.
                picker.query.clear();
                picker.selected = 0;
            }
            KeyCode::Backspace => {
                picker.query.pop();
                picker.selected = 0;
            }
            // The Filter/Sort toolbar : Tab moves the focus between
            // the two controls (BackTab too — prev == next with two), and
            // ←/→ toggle the focused control's value, reseating the
            // selection like a query edit (the rows re-derive).
            KeyCode::Tab | KeyCode::BackTab => {
                picker.focus = match picker.focus {
                    ResumeControl::Filter => ResumeControl::Sort,
                    ResumeControl::Sort => ResumeControl::Filter,
                };
            }
            KeyCode::Left | KeyCode::Right => {
                match picker.focus {
                    ResumeControl::Filter => {
                        picker.filter = match picker.filter {
                            ResumeFilter::Cwd => ResumeFilter::All,
                            ResumeFilter::All => ResumeFilter::Cwd,
                        };
                    }
                    ResumeControl::Sort => {
                        picker.sort = match picker.sort {
                            ResumeSort::Updated => ResumeSort::Created,
                            ResumeSort::Created => ResumeSort::Updated,
                        };
                    }
                }
                picker.selected = 0;
            }
            // Plain printable characters are search input, never navigation
            // .
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                picker.query.push(c);
                picker.selected = 0;
            }
            _ => {}
        }
        Action::None
    }

    /// A bracketed paste while the `/resume` picker is up: the text joins the
    /// type-to-search query — `normalize_pasted_search_query` —
    /// whitespace runs collapsed to single spaces (so a multiline paste stays
    /// one query), a non-empty query gaining a separating space, and a
    /// whitespace-only paste ignored. Reseats the selection like typed input.
    pub fn paste_into_resume_search(&mut self, pasted: &str) {
        let flat = pasted.split_whitespace().collect::<Vec<_>>().join(" ");
        if flat.is_empty() {
            return;
        }
        let Some(picker) = self.overlays.resume_picker.as_mut() else {
            return;
        };
        if !picker.query.is_empty() {
            picker.query.push(' ');
        }
        picker.query.push_str(&flat);
        picker.selected = 0;
    }
}
