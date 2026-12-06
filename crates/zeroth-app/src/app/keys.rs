//! Keyboard dispatch: [`App::on_key`](super::App::on_key) chooses a handler by
//! [`View`](super::View), and the conversation handler holds the composer's
//! whole key map.
//!
//! Each binding is described next to the feature that owns it: cursor motion
//! and editing in `docs/input/textarea.md`, the newline chords in
//! `docs/input/shift-enter.md`, Esc in `docs/input/interrupt.md` and
//! `docs/input/backtrack.md`, and the `?` panel in `docs/ui/shortcuts.md`.

use super::*;

/// The three inline bands the conversation handler can show above the
/// composer. They are mutually exclusive by construction, but each has its
/// own open flag, so they travel together as one value.
struct Bands {
    palette: bool,
    files: bool,
    skills: bool,
}

impl App {
    pub fn on_key(&mut self, key: KeyEvent) -> Action {
        let conversation = self.nav.view == View::Conversation;

        if self.nav.view == View::DiffReview {
            return self.on_key_diff_review(key);
        }

        // Modals that block a worker thread take precedence over every band
        // and picker below; only one of them is ever open at a time.
        if conversation {
            // `AskUserQuestion`: the turn's thread waits for these answers.
            if self.interactions.ask.is_some() {
                return self.on_key_ask(key);
            }
            // A tool asking for permission: also modal, also with a blocked
            // tool thread. See `docs/state/permissions.md`.
            if self.interactions.permission.is_some() {
                return self.on_key_permission(key);
            }
            // The first-run review of hooks and project MCP servers, which has
            // to be settled before either can run. See
            // `docs/state/config-review.md`.
            if self.menus.config_review.is_some() {
                return self.on_key_config_review(key);
            }
            // Ctrl+R reverse search swallows every key, and redefines the
            // ordinary globals: Ctrl+C abandons the search rather than the
            // draft or the app, Ctrl+O abandons it before the overlay opens.
            if self.overlays.history_search.is_some() {
                return self.on_key_search(key);
            }
            // The `/model` picker is modal for the same reason: it cannot be
            // open while a turn runs, it only exists in this view, and it
            // takes Ctrl+C for closing. See `docs/providers/llm.md`.
            if self.overlays.model_picker.is_some() {
                return self.on_key_model_picker(key);
            }
            // Same contract for the `/login` flow (`docs/providers/llm.md`)…
            if self.overlays.key_onboarding.is_some() {
                return self.on_key_key_onboarding(key);
            }
            // …the `/settings` menu (`docs/state/settings.md`)…
            if self.menus.settings_picker.is_some() {
                return self.on_key_settings(key);
            }
            // …the `/spinner` picker (`docs/ui/spinner.md`)…
            if self.menus.spinner_picker.is_some() {
                return self.on_key_spinner_picker(key);
            }
            // …the `/theme` picker (`docs/ui/theme.md`)…
            if self.menus.theme_picker.is_some() {
                return self.on_key_theme_picker(key);
            }
            // …the read-only `/donate` page (`docs/ui/donate.md`)…
            if self.menus.donate_picker.is_some() {
                return self.on_key_donate_picker(key);
            }
            // …the read-only `/export` page (`docs/ui/export.md`)…
            if self.menus.export_picker.is_some() {
                return self.on_key_export_picker(key);
            }
            // …the read-only `/context` page
            // (`docs/architecture/context-usage.md`)…
            if self.menus.context_usage.is_some() {
                return self.on_key_context_usage(key);
            }
            // …the `/secrets` form, which edits its own text rather than the
            // composer's (`docs/state/secrets.md`)…
            if self.secrets_page.is_some() {
                return self.on_key_secrets_page(key);
            }
            // …the `/skills` menu (`docs/tools/skills.md`)…
            if self.menus.skills_menu.is_some() {
                return self.on_key_skills(key);
            }
            // …the read-only `/hooks` menu (`docs/tools/hooks-menu.md`)…
            if self.menus.hooks_menu.is_some() {
                return self.on_key_hooks(key);
            }
            // …the ↓ background manager (`docs/tools/background.md`)…
            if self.panels.background_view.is_some() {
                return self.on_key_background(key);
            }
            // …the full-screen mode's session bar, which only claims its own
            // keys and otherwise clears itself and lets the key through. It
            // replies above the manager so a search can sit over the bar, and
            // above Ctrl+C so a press can cancel that search.
            // See `docs/ui/workspace.md`.
            if self.session_bar.is_some()
                && let Some(action) = self.on_key_session_bar(key)
            {
                return action;
            }
            // A highlighted shell indicator in the footer (↓ was pressed, the
            // manager is not open yet) owns Enter, Esc, ↑ and Ctrl+C, then
            // clears itself for every other key. Being above the global
            // Ctrl+C means a lit indicator consumes that press. See
            // `docs/tools/background.md`.
            if self.background_focus
                && let Some(action) = self.on_key_background_focus(key)
            {
                return action;
            }
            // The footer roster's `❯` selection claims ↑/↓/Enter/x/Esc in the
            // same way, clearing itself for anything else. See
            // `docs/agents/agent-tool.md`.
            if self.agent_selection.is_some()
                && let Some(action) = self.on_key_agent_selection(key)
            {
                return action;
            }
        }

        // Ctrl+C clears a non-empty conversation draft first (the composer
        // clear in docs/design.md) and only then quits; on every other screen
        // it quits right away, since no input box is on display there.
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            // The /resume picker maps Ctrl+C to leaving itself, never the app
            // — only its startup form quits. See docs/state/resume.md.
            if self.nav.view == View::ResumePicker {
                self.close_resume_picker();
                return Action::CloseResumePicker;
            }
            if self.nav.view == View::Conversation {
                if self.editor.input.is_empty() {
                    return Action::Quit;
                }
                // Keep the discarded draft for ↑ recall (matching
                // clear_for_ctrl_c). A shell draft gets its `!` back so the
                // recall restores the mode. The record is ephemeral, so an
                // abandoned draft lives in local_history only and is never
                // persisted (docs/input/history-persistence.md). Masked
                // secrets are not announced here: nothing is being sent
                // (docs/state/secrets.md).
                let (mut text, _never_sent) = self.take_draft();
                if self.shell_mode {
                    self.shell_mode = false;
                    text = format!("!{text}");
                }
                self.composer.input_history.record_ephemeral(&text);
                self.command_menu = None; // the emptied text is no longer a /token
                self.overlays.file_search = None; // nor an @token
                self.overlays.skill_picker = None; // nor a $mention
                return Action::None;
            }
            return Action::Quit;
        }

        // Ctrl+O and Ctrl+D switch the two full-screen views from either
        // screen, streaming or not. The modals above reach this same path
        // from inside their own handlers, which is why it is the only route
        // through a blocked turn — see
        // [`on_key_overlay_toggle`](Self::on_key_overlay_toggle).
        if let Some(action) = self.on_key_overlay_toggle(key) {
            return action;
        }

        match self.nav.view {
            View::Conversation => self.on_key_conversation(key),
            View::ToolOutput => self.on_key_tool_view(key),
            View::ResumePicker => self.on_key_resume_picker(key),
            View::ContextDebug => self.on_key_context_debug(key),
            View::DiffReview => self.on_key_diff_review(key),
        }
    }

    /// Composer keys inside the inline conversation.
    ///
    /// With the slash palette open, ↑/↓ move its selection, Tab/Enter run the
    /// selected row and Esc closes it, while ordinary typing still edits the
    /// input and filters the rows. Nothing open means every key keeps its
    /// usual meaning.
    fn on_key_conversation(&mut self, key: KeyEvent) -> Action {
        // A primed backtrack expires on any key other than Esc; that key
        // then continues to its normal job. See docs/input/backtrack.md.
        if self.composer.backtrack.primed && key.code != KeyCode::Esc {
            self.composer.backtrack.primed = false;
        }

        // `?` toggles the shortcuts panel (docs/ui/shortcuts.md) only from an
        // empty composer; SHIFT is tolerated because terminals disagree about
        // Shift+/. In shell mode `?` is part of the command syntax. Any other
        // key dismisses an open panel first and then behaves normally, except
        // Esc, which only dismisses — idle Esc would otherwise quit.
        let question_free = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        if key.code == KeyCode::Char('?')
            && question_free
            && self.editor.input.is_empty()
            && !self.shell_mode
        {
            self.shortcuts_open = !self.shortcuts_open;
            return Action::None;
        }

        // Snapshot before clearing: ↓ behaves differently when the panel was
        // on screen for this very keypress.
        let panel_was_open = std::mem::take(&mut self.shortcuts_open);
        if panel_was_open && key.code == KeyCode::Esc {
            return Action::None;
        }

        let bands = Bands {
            palette: self.command_menu.is_some(),
            files: self.overlays.file_search.is_some(),
            skills: self.skill_band_active(),
        };

        // Each helper claims only the keys it knows, and the first match wins.
        // The order below is the dispatch order: closing bands, scrolling,
        // Tab, Enter, paste/newline, edits, motion, then plain text.
        if let Some(action) = self.escape_key(&key, &bands) {
            return action;
        }
        if let Some(action) = self.scroll_key(&key, &bands) {
            return action;
        }
        if let Some(action) = self.tab_key(&key, &bands) {
            return action;
        }
        if let Some(action) = self.enter_key(&key, &bands) {
            return action;
        }
        if let Some(action) = self.clipboard_key(&key, &bands) {
            return action;
        }
        if let Some(action) = self.delete_key(&key, &bands) {
            return action;
        }
        if let Some(action) = self.horizontal_key(&key, &bands) {
            return action;
        }
        if let Some(action) = self.vertical_key(&key, &bands, panel_was_open) {
            return action;
        }
        if let Some(action) = self.background_key(&key, &bands) {
            return action;
        }
        if let Some(action) = self.line_motion_key(&key, &bands) {
            return action;
        }
        if let Some(action) = self.kill_key(&key, &bands) {
            return action;
        }
        // The remaining arms do not consult the bands at all.
        if let Some(action) = self.misc_key(&key) {
            return action;
        }
        if let Some(action) = self.insert_key(&key) {
            return action;
        }
        Action::None
    }

    /// Esc: dismiss whatever is open, otherwise interrupt, prime or quit.
    fn escape_key(&mut self, key: &KeyEvent, bands: &Bands) -> Option<Action> {
        if key.code != KeyCode::Esc {
            return None;
        }
        // Popup wins: the palette, then the `@` picker, then the `$` picker.
        // Each stays sticky while its token is being edited (see
        // refresh_file_search / refresh_skill_picker).
        if bands.palette {
            self.command_menu = None;
            return Some(Action::None);
        }
        if bands.files {
            self.overlays.file_search = None;
            return Some(Action::None);
        }
        if bands.skills {
            self.overlays.skill_picker = None;
            return Some(Action::None);
        }
        // An empty shell-mode composer leaves the mode on Esc, before the
        // interrupt and quit rules. A draft keeps Esc inert.
        if self.shell_mode && self.editor.input.is_empty() {
            self.shell_mode = false;
            return Some(Action::None);
        }
        // Leaving an agent view does not touch the lead's turn, so this runs
        // before the interrupt arm. A typed draft keeps Esc a no-op.
        if self.overlays.agent_view.is_some() && self.editor.input.is_empty() {
            self.close_agent_view();
            return Some(Action::LeaveAgentView);
        }
        if self.turn_active() && self.overlays.agent_view.is_none() {
            return Some(Action::Interrupt);
        }
        // Esc-Esc backtrack (docs/input/backtrack.md): the second press opens
        // the transcript preview, the first primes only with an empty composer
        // and a message to return to. With nowhere to go, idle Esc still
        // quits.
        if self.composer.backtrack.primed && self.editor.input.is_empty() {
            self.open_backtrack_preview();
            return Some(Action::ToggleToolView);
        }
        if self.editor.input.is_empty() && self.has_backtrack_target() {
            self.composer.backtrack.primed = true;
            return Some(Action::None);
        }
        // A draft makes Esc a no-op so typing is never lost: Ctrl+C clears and
        // `/quit` exits.
        if !self.editor.input.is_empty() {
            return Some(Action::None);
        }
        Some(Action::Quit)
    }

    /// PageUp/PageDown and Ctrl+Home/End scroll the full-screen viewport.
    fn scroll_key(&mut self, key: &KeyEvent, bands: &Bands) -> Option<Action> {
        if !self.fullscreen {
            return None;
        }
        let panel_free = !(bands.palette || bands.files || bands.skills);
        match key.code {
            KeyCode::PageUp if panel_free => Some(Action::ScrollPageUp),
            KeyCode::PageDown if panel_free => Some(Action::ScrollPageDown),
            KeyCode::Home if key.modifiers.contains(KeyModifiers::CONTROL) && panel_free => {
                Some(Action::ScrollTop)
            }
            KeyCode::End if key.modifiers.contains(KeyModifiers::CONTROL) && panel_free => {
                Some(Action::ScrollBottom)
            }
            _ => None,
        }
    }

    /// Tab and Shift+Tab: palette tabs, permission mode, band acceptance,
    /// agent queueing, and ordinary follow-up queueing.
    fn tab_key(&mut self, key: &KeyEvent, bands: &Bands) -> Option<Action> {
        match key.code {
            // On the command page Tab walks its tabs; Enter runs the row.
            KeyCode::Tab if bands.palette => {
                self.cycle_command_tab(1);
                Some(Action::None)
            }
            KeyCode::BackTab if bands.palette => {
                self.cycle_command_tab(-1);
                Some(Action::None)
            }
            // Shift+Tab toggles the permission mode. Legacy terminals report
            // BackTab (ESC[Z); the kitty protocol sends Tab+SHIFT. Both bind,
            // and the shifted arm precedes every plain-Tab arm.
            KeyCode::BackTab => Some(self.toggle_permission_mode()),
            KeyCode::Tab if key.modifiers.contains(KeyModifiers::SHIFT) => {
                Some(self.toggle_permission_mode())
            }
            KeyCode::Tab if bands.palette => Some(self.run_selected_command()),
            // Tab/Enter accept a highlighted file, replacing the `@token`.
            // With no match they fall through to ordinary queueing, so an
            // unmatched query is still sendable.
            KeyCode::Tab if bands.files && self.highlighted_file().is_some() => {
                Some(self.accept_file_selection())
            }
            KeyCode::Tab if bands.skills && self.highlighted_skill_match().is_some() => {
                Some(self.accept_skill_selection())
            }
            // In an agent view Tab queues for that agent, over its own
            // backlog. This must come before the lead's arm, which excludes
            // the view so a subagent draft never queues on the main session.
            KeyCode::Tab
                if self.overlays.agent_view.is_some()
                    && self.viewed_agent_running()
                    && !self.editor.input.text().trim().is_empty() =>
            {
                self.queue_agent_draft();
                Some(Action::None)
            }
            // While the lead streams, Tab queues the draft as a separate
            // follow-up batch instead of steering into the current turn.
            // Empty drafts, and settled agent views still fall through to a
            // no-op.
            KeyCode::Tab
                if self.overlays.agent_view.is_none()
                    && self.is_streaming()
                    && !self.editor.input.text().trim().is_empty() =>
            {
                self.queue_draft(/*new_batch*/ true);
                Some(Action::None)
            }
            _ => None,
        }
    }

    /// Enter (plain, modified, Ctrl+Enter, Ctrl+G): run a row, accept a band
    /// entry, insert a newline, steer, queue or submit.
    fn enter_key(&mut self, key: &KeyEvent, bands: &Bands) -> Option<Action> {
        if key.code == KeyCode::Char('g') && key.modifiers.contains(KeyModifiers::CONTROL) {
            // Ctrl+G is the portable spelling of Ctrl+Enter: Apple Terminal
            // cannot report Ctrl+Enter at all, while Ctrl+G is an ordinary
            // control byte (the same trick as Ctrl+J for Shift+Enter). It
            // acts exactly like Enter when steering does not apply.
            if self.overlays.agent_view.is_none()
                && !self.editor.input.text().trim().is_empty()
                && self.turn_steerable()
            {
                self.queue_draft(/*new_batch*/ true);
                return Some(Action::Interrupt);
            }
            return Some(self.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
        }
        if key.code != KeyCode::Enter {
            return None;
        }
        if bands.palette {
            return Some(if self.highlighted_palette_item().is_some() {
                self.run_selected_command()
            } else {
                // A query with no rows is not a message; don't submit "/typo".
                Action::None
            });
        }
        if bands.files && self.highlighted_file().is_some() {
            return Some(self.accept_file_selection());
        }
        if bands.skills && self.highlighted_skill_match().is_some() {
            return Some(self.accept_skill_selection());
        }
        // Alt/Shift+Enter insert a newline so the box grows; plain Enter
        // submits. Shift+Enter needs keyboard enhancement (from `term::init`);
        // Ctrl+J below works everywhere. See docs/input/shift-enter.md.
        if key
            .modifiers
            .intersects(KeyModifiers::ALT | KeyModifiers::SHIFT)
        {
            self.editor.input.insert_newline();
            return Some(Action::None);
        }
        // Ctrl+Enter sends now: the draft becomes the next turn and the
        // current one is interrupted, with the send dispatched at the
        // boundary (`docs/ui/redesign.md` §1.13). The current tool is killed,
        // a price the waiting line already shows. Turns that cannot be
        // steered (`!` shell, `/compact`) fall back to plain Enter.
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && self.overlays.agent_view.is_none()
            && !self.editor.input.text().trim().is_empty()
            && self.turn_steerable()
        {
            self.queue_draft(/*new_batch*/ true);
            return Some(Action::Interrupt);
        }
        Some(self.submit_enter())
    }

    /// Plain Enter's submission ladder, shared by Ctrl+G's fallback.
    fn submit_enter(&mut self) -> Action {
        if self.shell_mode && self.editor.input.text().trim().is_empty() {
            // A bare `!` runs nothing and posts the help notice.
            return Action::Notice(SHELL_EMPTY_NOTICE.to_string());
        }
        if self.editor.input.text().trim().is_empty() {
            return Action::None;
        }
        if !self.shell_mode
            && self.overlays.agent_view.is_none()
            && let Some(action) = self.try_slash_command_input()
        {
            return action;
        }
        if let Some(id) = self.overlays.agent_view.clone() {
            // In an agent view the draft belongs to that agent; the registry
            // decides whether it queues behind a running loop or continues an
            // idle chat (docs/agents/agent-tool.md, docs/input/queue.md).
            let text = self.take_input();
            self.overlays.file_search = None;
            self.overlays.skill_picker = None;
            self.composer.input_history.record(&text);
            return Action::AgentChat { id, text };
        }
        if self.turn_steerable() {
            // Hand the draft to the current turn; it reaches the model at the
            // next round boundary, after that round's tool results. Tab is
            // the other intent — a separate turn — and `!` commands and
            // attachments fall back to queueing (steer_draft routes both).
            return match self.steer_draft() {
                Some(text) => Action::Steer(text),
                None => Action::None,
            };
        }
        if self.is_streaming() {
            // A `!` shell turn has no reader, so the draft queues as a
            // follow-up (docs/input/shell-command.md).
            self.queue_draft(/*new_batch*/ false);
            return Action::None;
        }
        if self.shell_mode {
            // Run the shell command locally, recording the full `!command`
            // so ↑ recall restores the bang.
            let raw = self.take_input();
            self.shell_mode = false;
            self.overlays.file_search = None;
            self.overlays.skill_picker = None;
            self.composer.input_history.record(&format!("!{raw}"));
            return Action::RunShell(raw.trim().to_string());
        }
        // Move any Ctrl+V images to the side channel before take_input wipes
        // the composer; the placeholder stays and the images travel beside
        // the text (docs/input/image-paste.md).
        self.submission_images = std::mem::take(&mut self.images);
        let text = self.take_input();
        self.overlays.file_search = None;
        self.overlays.skill_picker = None;
        self.composer.input_history.record(&text);
        Action::Submit(text)
    }

    /// Ctrl+J newline and Ctrl+V clipboard paste.
    fn clipboard_key(&mut self, key: &KeyEvent, _bands: &Bands) -> Option<Action> {
        // Ctrl+J arrives as an ordinary control byte in every terminal, so it
        // is the universal newline (docs/input/shift-enter.md).
        if key.code == KeyCode::Char('j') && key.modifiers.contains(KeyModifiers::CONTROL) {
            self.editor.input.insert_newline();
            return Some(Action::None);
        }
        // Ctrl+V asks for a clipboard image; the pure decision lives here and
        // the loop does the I/O and calls `attach_image`
        // (docs/input/image-paste.md). SUPER is included for macOS's Cmd+V:
        // terminals usually swallow it, but one that forwards it must not
        // insert a literal `v` through the character arm, which only excludes
        // CONTROL and ALT. Binding it costs nothing.
        if let KeyCode::Char(c) = key.code
            && key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER)
            && c.eq_ignore_ascii_case(&'v')
        {
            return Some(Action::PasteImage);
        }
        None
    }

    /// Backspace and Delete, including their Ctrl/Alt word-kill forms.
    fn delete_key(&mut self, key: &KeyEvent, _bands: &Bands) -> Option<Action> {
        let word_mod = key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        match key.code {
            // On an empty shell composer Backspace removes the absorbed `!`
            // and so leaves the mode.
            KeyCode::Backspace if self.shell_mode && self.editor.input.is_empty() => {
                self.shell_mode = false;
                Some(Action::None)
            }
            // Alt/Ctrl+Backspace kills the previous readline word,
            // Alt/Ctrl+Delete the next; the plain arms stay grapheme-wise.
            KeyCode::Backspace if word_mod => {
                let span = self.editor.input.prev_word_boundary()..self.editor.input.cursor();
                Some(self.kill_then_resync(span))
            }
            KeyCode::Delete if word_mod => {
                let span = self.editor.input.cursor()..self.editor.input.next_word_boundary();
                Some(self.kill_then_resync(span))
            }
            KeyCode::Backspace => Some(self.backspace_then_resync()),
            KeyCode::Delete => {
                let before = self.band_snapshot();
                if !self.delete_placeholder(/*backward*/ false) {
                    self.editor.input.delete_forward();
                }
                self.resync_bands(before);
                Some(Action::None)
            }
            _ => None,
        }
    }

    /// Left/Right, plain and by word.
    fn horizontal_key(&mut self, key: &KeyEvent, _bands: &Bands) -> Option<Action> {
        let word_mod = key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        match key.code {
            KeyCode::Left if word_mod => {
                self.editor.input.move_word_left();
                Some(Action::None)
            }
            KeyCode::Right if word_mod => {
                self.editor.input.move_word_right();
                Some(Action::None)
            }
            KeyCode::Left => {
                self.editor.input.move_left();
                Some(Action::None)
            }
            KeyCode::Right => {
                self.editor.input.move_right();
                Some(Action::None)
            }
            _ => None,
        }
    }

    /// ↑/↓ and Ctrl+P/Ctrl+N: band selection, history, footer walk, cursor.
    fn vertical_key(
        &mut self,
        key: &KeyEvent,
        _bands: &Bands,
        panel_was_open: bool,
    ) -> Option<Action> {
        match key.code {
            // Alt+Up in an agent view edits that agent's pending messages
            // only — never the lead's backlog, which belongs to a
            // conversation the user cannot see here.
            KeyCode::Up
                if key.modifiers.contains(KeyModifiers::ALT)
                    && self.editor.input.is_empty()
                    && self.overlays.agent_view.is_some() =>
            {
                Some(self.recall_agent_pending())
            }
            // Alt+Up with an empty composer pulls the latest queued batch
            // into it as one newline-joined draft. The empty-composer guard
            // keeps it from clobbering a draft.
            KeyCode::Up
                if key.modifiers.contains(KeyModifiers::ALT)
                    && self.editor.input.is_empty()
                    && !self.composer.queued.is_empty() =>
            {
                self.recall_last_queued();
                Some(Action::None)
            }
            // Otherwise Alt+Up asks the boundary's shared queue for messages
            // already handed to the running turn; the boundary decides
            // whether any can still be reclaimed (docs/input/queue.md).
            KeyCode::Up
                if key.modifiers.contains(KeyModifiers::ALT)
                    && self.editor.input.is_empty()
                    && !self.steered.is_empty() =>
            {
                Some(Action::ReclaimSteered)
            }
            KeyCode::Up => Some(self.history_or_cursor_up()),
            KeyCode::Down => Some(self.history_or_cursor_down(
                !self.fullscreen || (!panel_was_open && key.modifiers == KeyModifiers::NONE),
            )),
            KeyCode::Char('p') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                Some(self.history_or_cursor_up())
            }
            KeyCode::Char('n') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                Some(self.history_or_cursor_down(/*footer_walk*/ false))
            }
            _ => None,
        }
    }

    /// Ctrl+B backgrounds the running command, or moves the cursor left.
    fn background_key(&mut self, key: &KeyEvent, _bands: &Bands) -> Option<Action> {
        if key.code != KeyCode::Char('b') || !key.modifiers.contains(KeyModifiers::CONTROL) {
            return None;
        }
        // The runner's poll loop consumes the registry request raised by the
        // loop (docs/tools/background.md). With nothing to background this is
        // readline's Ctrl+B cursor-left.
        if self.can_move_to_background() {
            Some(Action::MoveToBackground)
        } else {
            self.editor.input.move_left();
            Some(Action::None)
        }
    }

    /// Select-all and the readline line/word motion keys.
    fn line_motion_key(&mut self, key: &KeyEvent, _bands: &Bands) -> Option<Action> {
        // Cmd+A (where Super is forwarded) and Ctrl+Shift+A (everywhere) both
        // select all; plain Ctrl+A stays readline's line start
        // (docs/input/textarea.md).
        let select_all = key.modifiers.contains(KeyModifiers::SUPER)
            || (key.modifiers.contains(KeyModifiers::CONTROL)
                && key.modifiers.contains(KeyModifiers::SHIFT));
        if matches!(key.code, KeyCode::Char('a' | 'A')) && select_all {
            self.editor.input.select_all();
            return Some(Action::None);
        }
        match key.code {
            // Ctrl+A/Ctrl+E are Home/End of the logical line; Ctrl+F steps
            // right (Ctrl+B steps left when idle).
            KeyCode::Char('a') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.editor.input.move_home();
                Some(Action::None)
            }
            KeyCode::Char('e') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.editor.input.move_end();
                Some(Action::None)
            }
            KeyCode::Char('f') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.editor.input.move_right();
                Some(Action::None)
            }
            // Alt+B/Alt+F are readline's word motion.
            KeyCode::Char('b') if key.modifiers.contains(KeyModifiers::ALT) => {
                self.editor.input.move_word_left();
                Some(Action::None)
            }
            KeyCode::Char('f') if key.modifiers.contains(KeyModifiers::ALT) => {
                self.editor.input.move_word_right();
                Some(Action::None)
            }
            _ => None,
        }
    }

    /// The kill ring: Ctrl+W/U/K and Alt+D.
    fn kill_key(&mut self, key: &KeyEvent, _bands: &Bands) -> Option<Action> {
        // Ctrl+W removes the previous whitespace-delimited word (the shell's
        // notion); Ctrl+U/K kill to the logical line's start/end, with Ctrl+K
        // taking the newline at the end (Emacs' join); Alt+D kills the next
        // readline word. A pasted placeholder is removed whole rather than
        // split (kill_span), and the bands are re-derived afterwards
        // (docs/input/textarea.md).
        let span = match key.code {
            KeyCode::Char('w') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.editor.input.prev_unix_word_boundary()..self.editor.input.cursor()
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.editor.input.cursor_line_start()..self.editor.input.cursor()
            }
            KeyCode::Char('k') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.editor.input.cursor()..self.editor.input.cursor_kill_end()
            }
            KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::ALT) => {
                self.editor.input.cursor()..self.editor.input.next_word_boundary()
            }
            _ => return None,
        };
        Some(self.kill_then_resync(span))
    }

    /// Ctrl+H (Backspace's oldest alias), Ctrl+T (thinking mode), Home/End,
    /// Ctrl+R (history search).
    fn misc_key(&mut self, key: &KeyEvent) -> Option<Action> {
        // Under the kitty protocol Ctrl+H arrives as Char('h')+CONTROL; a
        // legacy terminal sends 0x08. Shell-mode parity matches Backspace.
        if key.code == KeyCode::Char('h') && key.modifiers.contains(KeyModifiers::CONTROL) {
            if self.shell_mode && self.editor.input.is_empty() {
                self.shell_mode = false;
                return Some(Action::None);
            }
            return Some(self.backspace_then_resync());
        }
        if key.code == KeyCode::Char('t') && key.modifiers.contains(KeyModifiers::CONTROL) {
            // Ctrl+T cycles the thinking mode for the *next* request; a
            // running turn is untouched (docs/providers/reasoning.md).
            return Some(self.cycle_thinking());
        }
        match key.code {
            KeyCode::Home => {
                self.editor.input.move_home();
                Some(Action::None)
            }
            KeyCode::End => {
                self.editor.input.move_end();
                Some(Action::None)
            }
            // Opening the search reroutes every later key to on_key_search,
            // where Ctrl+R steps to older matches
            // (docs/input/history-search.md).
            KeyCode::Char('r') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.begin_history_search();
                Some(Action::None)
            }
            _ => None,
        }
    }

    /// Plain character insertion into the composer.
    fn insert_key(&mut self, key: &KeyEvent) -> Option<Action> {
        // CONTROL, ALT and SUPER chords are commands, never text; SHIFT is
        // how uppercase text arrives, so it stays. Excluding SUPER keeps a
        // forwarded Cmd+X from typing an `x`.
        let KeyCode::Char(c) = key.code else {
            return None;
        };
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER)
        {
            return None;
        }
        let before = self.band_snapshot();
        self.editor.input.insert_char(c);
        self.resync_bands(before);
        Some(Action::None)
    }

    /// ↑ / Ctrl+P: open band, then history, then cursor.
    fn history_or_cursor_up(&mut self) -> Action {
        if self.command_menu.is_some() {
            self.move_command_selection(-1);
        } else if self.overlays.file_search.is_some() {
            self.move_file_selection(-1);
        } else if self.skill_band_active() {
            self.move_skill_selection(-1);
        } else if self.should_browse_history()
            && let Some(text) = self.composer.input_history.up()
        {
            self.recall_input(&text);
        } else {
            self.editor.input.move_up();
        }
        Action::None
    }

    /// ↓ / Ctrl+N, [`history_or_cursor_up`](Self::history_or_cursor_up)'s
    /// mirror. `footer_walk` is what a real ↓ adds: from an idle composer it
    /// steps onto the running shell's footer indicator
    /// (docs/tools/background.md), otherwise it opens the agent roster's
    /// selection on `● main` or on the last agent the user picked
    /// (docs/agents/agent-tool.md). Ctrl+N skips all of that.
    fn history_or_cursor_down(&mut self, footer_walk: bool) -> Action {
        if self.command_menu.is_some() {
            self.move_command_selection(1);
        } else if self.overlays.file_search.is_some() {
            self.move_file_selection(1);
        } else if self.skill_band_active() {
            self.move_skill_selection(1);
        } else if self.should_browse_history()
            && let Some(text) = self.composer.input_history.down()
        {
            self.recall_input(&text);
        } else if !(footer_walk && self.walk_footer()) {
            self.editor.input.move_down();
        }
        Action::None
    }

    /// The footer walk itself; returns whether a target was claimed.
    fn walk_footer(&mut self) -> bool {
        // The footer/bar walk, in the order the rows are stacked
        // (docs/ui/redesign.md §1.11): the session bar first, then the shell
        // indicator it carries, then the inline-only roster.
        if self.fullscreen {
            // With no agent tabs the bar holds one item, `● main · N shells`,
            // and that count is the only thing on it to act on: ↓ lights it and
            // Enter opens the manager, exactly as the inline footer did. Without
            // this the manager would be unreachable from the keyboard in the one
            // screen mode the program ships. Checked BEFORE the bar, because
            // focusing the bar with nothing to switch to would claim the press
            // and do nothing.
            if self.sessions().is_empty() && self.background_focusable() {
                self.background_focus = true;
                return true;
            }
            if self.editor.input.is_empty() && !self.shell_mode && self.session_tabs_available() {
                self.focus_session_bar();
                return true;
            }
        } else if self.background_focusable() {
            self.background_focus = true;
            return true;
        }
        if !self.fullscreen && self.agent_selectable() {
            self.agent_selection = Some(self.agent_selection_start());
            return true;
        }
        false
    }

    /// The band flags as they were before an edit.
    fn band_snapshot(&self) -> [bool; 3] {
        [
            command_query(self.editor.input.text()).is_some(),
            self.in_at_token(),
            self.in_skill_mention(),
        ]
    }

    /// Re-derive the bands and shell mode after an edit, given the snapshot
    /// taken before it.
    fn resync_bands(&mut self, before: [bool; 3]) {
        self.refresh_command_menu(before[0]);
        self.sync_shell_mode();
        self.refresh_file_search(before[1]);
        self.refresh_skill_picker(before[2]);
    }

    /// Backspace: a large-paste placeholder goes whole, otherwise one
    /// grapheme, then the bands are re-derived.
    fn backspace_then_resync(&mut self) -> Action {
        let before = self.band_snapshot();
        if !self.delete_placeholder(/*backward*/ true) {
            self.editor.input.delete_backward();
        }
        self.resync_bands(before);
        Action::None
    }

    /// Remove a byte span placeholder-atomically ([`kill_span`](Self::kill_span)),
    /// then re-derive the bands. An empty span is a quiet no-op.
    fn kill_then_resync(&mut self, span: std::ops::Range<usize>) -> Action {
        if span.start >= span.end {
            return Action::None;
        }
        let before = self.band_snapshot();
        self.kill_span(span);
        self.resync_bands(before);
        Action::None
    }
}

/// Whether a key edits composer text rather than moving a highlight. Exactly
/// these keys get an **urgent** frame from the TUI boundary, so a keystroke
/// never waits behind the 120 fps floor while a reply streams or the status
/// line animates (docs/architecture/input-latency.md). Navigation, function
/// and modified keys keep the ordinary floor, so a held key or an
/// unrecognised paste cannot saturate the pty.
///
/// The decision is pure so that injected `KeyEvent`s can unit-test it. A
/// Ctrl/Alt/Super chord is a shortcut even when its code is a `Char`; Shift is
/// how uppercase text is typed, so it is allowed.
#[must_use]
pub fn edits_composer(key: &KeyEvent) -> bool {
    if key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER)
    {
        return false;
    }
    matches!(
        key.code,
        KeyCode::Char(_) | KeyCode::Backspace | KeyCode::Delete | KeyCode::Enter
    )
}
